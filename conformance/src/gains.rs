// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright 2026 The OPY format authors

//! Section 9a: the dynamic range control of a source. The expected gains come from
//! `Sequence::heard`, which follows the words of the source over the whole film.

use crate::common::dump::Record;
use crate::common::writer::*;
use crate::common::*;
use crate::damage::{self, left, units, with_blocks, Damaged, Left, GOOD, NOTHING};
use crate::scene::{objects, programme_payload, Film, ROOM};
use crate::Accepted;
use opy_decoder::{
    Element, GainEvent, GainScale, GainUse, Kind, Presentation, Programme, SourceStream,
};
use std::ops::Range;

/// Gains as a source states them.
pub struct Sequence {
    pub number: u64,
    pub scale: GainScale,
    /// Sample, ramp and code, in time order.
    pub words: Vec<(usize, u32, i64)>,
}

impl Sequence {
    fn new(number: u64, scale: GainScale, words: &[(usize, u32, i64)]) -> Self {
        Sequence { number, scale, words: words.to_vec() }
    }

    fn factor(&self, code: i64) -> f64 {
        let code = code as f64;
        match self.scale {
            GainScale::Octaves(per) => 2f64.powf(code / f64::from(per)),
            GainScale::Decibels(per) => 10f64.powf(code / f64::from(per) / 20.0),
            GainScale::Factors(per) => code / f64::from(per),
        }
    }

    /// The gain at every sample, by the words that come before sample `until`.
    pub fn heard(&self, until: usize, total: usize) -> Vec<f64> {
        let mut words = self.words.iter().take_while(|word| word.0 < until).peekable();
        let (mut value, mut way) = (1.0, None);
        let next = |t| {
            if let Some(&(_, ramp, code)) = words.next_if(|word| word.0 == t) {
                way = Some((t, f64::from(ramp), value, self.factor(code)));
            }
            if let Some((begin, ramp, from, to)) = way {
                let done = (t - begin + 1) as f64;
                value = if done < ramp { from + (to - from) * done / ramp } else { to };
            }
            value
        };
        (0..total).map(next).collect()
    }

    /// What GAINS holds of it in a unit, if it needs to.
    fn record(&self, first: usize, count: usize) -> Option<Record> {
        let before = self.words.iter().rev().find(|word| word.0 < first);
        let inside = self.words.iter().filter(|word| (first..first + count).contains(&word.0));
        let events = inside.map(|&(t, ramp, code)| GainEvent { time: t - first, ramp, code });
        let events: Vec<_> = events.collect();
        let rest = match self.scale {
            GainScale::Factors(per) => per.into(),
            _ => 0,
        };
        let code = before.map_or(rest, |word| word.2);
        let ramping =
            before.filter(|word| first < word.0 + word.1 as usize).map(|&(t, ramp, _)| {
                let from = t.checked_sub(1).map_or(1.0, |last| self.heard(t, t)[last]);
                [ramp.into(), (first - t) as u64, (from * f64::from(1 << 24)).round() as u64]
            });
        let quiet = code == rest && ramping.is_none() && events.is_empty();
        (!quiet).then_some(Record { scale: self.scale, code, ramping, events })
    }
}

fn record_bytes(record: &Record) -> Vec<u8> {
    let (measure, per) = match record.scale {
        GainScale::Octaves(per) => (1, per),
        GainScale::Decibels(per) => (2, per),
        GainScale::Factors(per) => (3, per),
    };
    let mut out = uvs(&[measure, per.into()]);
    put_sv(&mut out, record.code);
    match record.ramping {
        Some(fields) => out.extend(uvs(&fields)),
        None => out.push(0),
    }
    put_uv(&mut out, record.events.len() as u64);
    let mut last = 0;
    for event in &record.events {
        out.extend(uvs(&[(event.time - last) as u64, event.ramp.into()]));
        put_sv(&mut out, event.code);
        last = event.time;
    }
    out
}

/// By unit, the number and the record of each sequence that has one there.
pub fn records(sequences: &[Sequence], units: &[usize]) -> Vec<Vec<(u64, Record)>> {
    let mut first = 0;
    let mut of_unit = |&count: &usize| {
        let of = |s: &Sequence| Some((s.number, s.record(first, count)?));
        let records = sequences.iter().filter_map(of).collect();
        first += count;
        records
    };
    units.iter().map(&mut of_unit).collect()
}

/// The GAINS block of these records, with `more` after the fields of each and of the
/// block; `None` if there is no record.
pub fn gains_block(records: &[(u64, Record)], more: &[u8]) -> Option<Vec<u8>> {
    let mut out = uvs(&[records.len() as u64]);
    for (number, record) in records {
        put_uv(&mut out, *number);
        out.extend(sized(&[record_bytes(record), more.to_vec()].concat()));
    }
    out.extend(more);
    (!records.is_empty()).then(|| block(16, &out))
}

fn presentation(
    name: &'static str,
    elements: &[u8],
    gains: &[(u64, u64, &'static str)],
) -> Presentation<'static> {
    let of = |&(sequence, strength, label): &_| GainUse { sequence, strength, label };
    Presentation {
        name,
        language: "",
        elements: elements.to_vec(),
        measurements: vec![],
        level: 0,
        gains: gains.iter().map(of).collect(),
    }
}

pub fn accepted() -> [Accepted; 2] {
    let origin = |format, elements| SourceStream { format, lossy: false, rounded: false, elements };
    let mut film = Film::new(ROOM, 750, 200, vec![vec![]; 3]);
    film.more = &[0xEE];
    film.programme.elements[2] =
        Element { kind: Kind::Channel { label: 2, pose: None }, grid: 0, name: "" };
    film.programme.sources = vec![origin("objects", vec![0, 1]), origin("channel", vec![2])];
    film.programme.presentations = vec![
        presentation("objects", &[0, 1], &[(0, 1, ""), (1, 2, "Nuit"), (3, 0, "extrême")]),
        presentation("channel", &[2], &[(2, 2, "")]),
        presentation("both", &[0, 1, 2], &[]),
    ];
    film.gains = vec![
        // A ramp across two units, cut short by another one; back to 1 where a unit ends.
        Sequence::new(0, GainScale::Octaves(64), &[(40, 300, -18), (250, 100, -64), (360, 40, 0)]),
        // Ramps end to end, one of them where a unit begins.
        Sequence::new(
            1,
            GainScale::Factors(4096),
            &[(0, 200, 5120), (200, 256, 3968), (456, 50, 4096)],
        ),
        Sequence::new(2, GainScale::Decibels(4), &[(100, 0, -25), (132, 260, 24), (560, 40, 0)]),
        // The lowest and the highest gain, and the longest ramp.
        Sequence::new(
            3,
            GainScale::Factors(1),
            &[(10, 0, 0), (60, 0, 256), (199, 1 << 28, 1), (560, 40, 1)],
        ),
    ];
    let whole = film.vector(
        "gains",
        &[
            "2.later-fields",
            "6.lengths",
            "6.3-gains",
            "9a.fields",
            "9a.values",
            "9a.ramps",
            "9a.absent",
        ],
        "The dynamic range control of two sources: four sequences, in each of the three \
         measures. The last unit has no GAINS. The samples are those without it.",
    );
    [whole, unknown()]
}

/// A strength and a scope that version 1 does not know, and a sequence that no
/// presentation has.
fn unknown() -> Accepted {
    let mut film = Film::new(ROOM, 300, 200, vec![vec![]]);
    film.programme = Programme { sources: vec![], ..objects(vec![ROOM], &[0]) };
    let mut written = programme_payload(&film.programme, &[]);
    written.truncate(written.len() - 2); // no presentation, no source
    let uses = [&uvs(&[300, 3, 0, 0])[..], &[5, 1, 1, 0], &[7, 2, 0, 1, b'x']];
    let uses = uses.map(sized).concat();
    // No name, no language, one element, no measurement, no level, three gains.
    let of = [&[0, 0, 1, 0, 0, 0, 3][..], &uses].concat();
    written.extend([vec![1], sized(&of), vec![0]].concat());
    film.programme.presentations = vec![presentation("", &[0], &[(300, 0, ""), (7, 2, "x")])];
    film.gains = vec![
        Sequence::new(5, GainScale::Decibels(1), &[(0, 0, -6)]),
        Sequence::new(7, GainScale::Octaves(1_000_000), &[(250, 0, 1)]),
        Sequence::new(300, GainScale::Octaves(32), &[(0, 50, 1)]),
    ];
    let mut vector = film.vector(
        "gains-unknown",
        &["6.3-gains", "9a.absent"],
        "Gains of an unknown strength, and some for a part of the presentation only, which are \
         ignored.",
    );
    let blocks = [vec![block(2, &written)], film.unit_blocks(0, 0)].concat();
    vector.file = file(&head_payload(0, 200, 64, 300, 1), &blocks);
    vector
}

pub fn damaged() -> Vec<Damaged> {
    let mut film = damage::film(false);
    film.programme.presentations = vec![presentation("", &[0, 1, 2, 3], &[(0, 1, "")])];
    let words = [(100, 200, -64), (320, 30, 64), (640, 0, 0)];
    film.gains = vec![Sequence::new(0, GainScale::Octaves(64), &words)];
    let good = film.write();
    let inside = units(&good);
    let of = |code: u64| *inside[1].1.iter().find(|b| b.code == code).unwrap();
    let flip = |codes: &[u64]| {
        let mut file = good.clone();
        codes.iter().for_each(|&code| file[(of(code).payload + of(code).check) / 2] ^= 0x10);
        file
    };
    let add = |name, rules, about, file: Vec<u8>, second: Left| {
        let mut output = left(&film, 1, 750, &[GOOD, second, GOOD, GOOD]);
        output.heard = vec![(0, held(&film.gains[0], 200..400, 750))];
        let points = vec![0, 99, 100, 199, 200, 299, 300, 320, 349, 399, 400, 639, 640];
        Damaged { name, rules, about, file, output, points }
    };
    let gains = &good[of(16).start..of(16).check + 2];
    vec![
        add(
            "gains-damaged",
            &["11.gains"],
            "The GAINS of the second unit: the ramp under way goes on, then holds, and the gain \
             that comes later in the unit is not met. Nothing else is lost.",
            flip(&[16]),
            GOOD,
        ),
        add(
            "gains-beside-damage",
            &["11.gains"],
            "The SOURCE of the second unit: its GAINS, though right, is not read.",
            flip(&[10]),
            GOOD,
        ),
        add(
            "gains-twice",
            &["11.gains", "11.order"],
            "Two GAINS blocks in the second unit, whose SOURCE is damaged: no loss explains that.",
            with_blocks(&flip(&[10]), inside[1].0, of(16), &gains.repeat(2)),
            NOTHING,
        ),
    ]
}

/// What a player has that does not know the gains of the samples `lost`.
fn held(sequence: &Sequence, lost: Range<usize>, length: usize) -> Vec<f64> {
    let mut heard = sequence.heard(length, length);
    let without = sequence.heard(lost.start, lost.end);
    heard[lost.clone()].copy_from_slice(&without[lost]);
    heard
}
