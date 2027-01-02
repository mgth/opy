// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright 2026 The OPY format authors

//! Section 11: streams damaged after they were written, with what a player that
//! goes on finds. What is lost is stated here by hand, for each stream; the values
//! come from the scene and from the signals, not from a decoder.

use crate::common::dump::Recovered;
use crate::common::*;
use crate::level;
use crate::refuse::impossible_step;
use crate::scene::{at, gain, objects, position, size, Film, ROOM};
use crate::sound::{any_coefficients, tone, Sound};
use opy_decoder::{Property, Values, ONE};

/// A damaged stream.
pub struct Damaged {
    pub name: &'static str,
    pub rules: &'static [&'static str],
    pub about: &'static str,
    pub file: Vec<u8>,
    pub output: Recovered,
    pub points: Vec<usize>,
}

const ELEMENTS: usize = 4;
/// Samples per unit, but for the last one.
const U: usize = 200;
const ORDER: [usize; ELEMENTS] = [2, 0, 3, 1];

/// The motion of a unit, for a player.
#[derive(Clone, Copy, PartialEq)]
pub enum Motion {
    Whole,
    /// Its curves are lost.
    Base,
    /// It goes on from the unit before.
    GoesOn,
    Unknown,
}

/// What is left of a unit: the elements lost, and the motion.
pub type Left = (&'static [usize], Motion);

pub const GOOD: Left = (&[], Motion::Whole);
pub const NOTHING: Left = (&[0, 1, 2, 3], Motion::Unknown);

/// Two groups of two elements that move, with curves and source data.
pub fn film(cross_prediction: bool) -> Film {
    let mut random = Random(31);
    let mut sound = Sound::new((0..ELEMENTS).map(|_| tone(&mut random, 750, 14)).collect());
    sound.header.cross_prediction = cross_prediction;
    sound.header.unit_size = U;
    sound.header.groups = vec![0, 0, 1, 1];
    sound.units = vec![(0, ORDER.to_vec())];
    let mut chosen = Random(32);
    let file = sound.write(&mut |_, _, n, last| any_coefficients(&mut chosen, n, last));
    let units = Parts::of(&file).units;
    let blocks = units.iter().map(|unit| unit.audio.iter().map(|(e, data)| audio(*e, data)));

    let mut film = Film::new(ROOM, 750, U, vec![vec![]; ELEMENTS]);
    film.programme = objects(vec![ROOM], &[0; ELEMENTS]);
    film.sound = Some((blocks.map(Iterator::collect).collect(), sound.samples));
    film.head = Some(sound.header.write());
    film.events = vec![
        vec![at(20, 330, position(31, 0, 0)), at(390, 100, position(0, 31, 15))],
        vec![at(150, 300, size(20, 10, 0)), at(460, 0, size(1, 2, 3)), at(500, 220, size(9, 9, 9))],
        vec![at(210, 60, gain(-20)), at(395, 230, gain(6))],
        vec![at(0, 0, position(5, 6, 7)), at(405, 10, position(7, 6, 5))],
    ];
    film.bend((0, 0), Property::Position, Some([[ONE / 5, 0, 9], [0, ONE / 7, 0]]), None);
    film.bend((1, 0), Property::Size, None, Some(crate::common::writer::NAMED[1]));
    film.bend((1, 2), Property::Size, None, Some(crate::common::writer::NAMED[0]));
    film.sources = vec![(Some(260), 0, "format/message", vec![1, 2, 3])];
    film
}

/// What a player finds of `film` up to sample `length`; `valid` units come before
/// the first defect.
pub fn left(film: &Film, valid: usize, length: usize, units: &[Left]) -> Recovered {
    let elements = film.events.len();
    let silent = || vec![vec![0; film.total()]; elements];
    let mut samples = film.sound.as_ref().map_or_else(silent, |sound| sound.1.clone());
    let mut lost = vec![vec![false; length]; elements];
    for (element, (samples, lost)) in samples.iter_mut().zip(&mut lost).enumerate() {
        samples.truncate(length);
        for (t, (sample, lost)) in samples.iter_mut().zip(lost).enumerate() {
            if units[film.unit_of(t).0].0.contains(&element) {
                (*sample, *lost) = (0, true);
            }
        }
    }
    let play = |with_curves: bool| -> Vec<Vec<Option<Values>>> {
        let value = |element, t| {
            let (unit, first) = film.unit_of(t);
            let (before, curves) = match units[unit].1 {
                Motion::Whole => (t + 1, with_curves),
                Motion::Base => (t + 1, false),
                Motion::GoesOn => (first, false),
                Motion::Unknown => return None,
            };
            Some(film.value(element, before, t, curves))
        };
        (0..elements).map(|e| (0..length).map(|t| value(e, t)).collect()).collect()
    };
    let (base, curves) = (play(false), play(true));
    Recovered { valid, samples, lost, base, curves, heard: vec![] }
}

/// A block, by the places of its type, its payload and its check in the file.
#[derive(Clone, Copy, Debug)]
pub struct Span {
    pub code: u64,
    pub start: usize,
    pub payload: usize,
    pub check: usize,
}

fn spans(file: &[u8], mut at: usize, end: usize) -> Vec<Span> {
    let mut out = Vec::new();
    while at < end {
        let (next, code) = uv_at(file, at).unwrap();
        let (payload, length) = uv_at(file, next).unwrap();
        let check = payload + length as usize;
        out.push(Span { code, start: at, payload, check });
        at = check + if code == 3 { 4 } else { 2 };
    }
    out
}

/// The UNIT blocks of a file, and the blocks of each of them.
pub fn units(file: &[u8]) -> Vec<(Span, Vec<Span>)> {
    let units = spans(file, 4, file.len()).into_iter().filter(|span| span.code == 3);
    let inside = |unit: Span| {
        let (_, fields, _) = unit_fields(&file[unit.start..]).unwrap();
        (unit, spans(file, unit.start + fields + 2, unit.check))
    };
    units.map(inside).collect()
}

/// The file with another payload in this block of a unit. The check of the block is
/// right, and so is the length of the unit, but not the `check` of the unit.
pub fn with_payload(file: &[u8], unit: Span, old: Span, payload: &[u8]) -> Vec<u8> {
    with_blocks(file, unit, old, &block(old.code, payload))
}

/// The same with `new`, any blocks, in the place of this one. Their checks become
/// those of blocks of this unit.
pub fn with_blocks(file: &[u8], unit: Span, old: Span, new: &[u8]) -> Vec<u8> {
    let (_, fields, _) = unit_fields(&file[unit.start..]).unwrap();
    let check = &file[unit.start + fields..][..2];
    let mut new = new.to_vec();
    seal_inside(&mut new, &[0xFFFF], u16::from_le_bytes([check[0], check[1]]));
    let inside = [&file[unit.payload..old.start], &new, &file[old.check + 2..unit.check]].concat();
    let start = uvs(&[unit.code, inside.len() as u64]);
    [&file[..unit.start], &start, &inside, &file[unit.check..]].concat()
}

/// The file without this block of a unit, whose length is no longer right.
fn without(file: &[u8], gone: Span) -> Vec<u8> {
    [&file[..gone.start], &file[gone.check + 2..]].concat()
}

fn nth(unit: usize) -> &'static str {
    ["first", "second", "third", "last"][unit]
}

/// Coded sound that is invalid in any unit.
fn invalid_sound(element: u8) -> Vec<u8> {
    [vec![element], impossible_step()].concat()
}

pub fn vectors() -> Vec<Damaged> {
    use Motion::*;
    let mut out = Vec::new();
    let film = film(false);
    let good = film.write();
    let blocks = units(&good);
    // The first block of this type in a unit.
    let of = |unit: usize, code: u64| *blocks[unit].1.iter().find(|b| b.code == code).unwrap();
    let audio_of = |unit: usize, element: usize| {
        blocks[unit].1[ORDER.iter().position(|&e| e == element).unwrap()]
    };
    let flip = |places: &[usize]| {
        let mut file = good.clone();
        places.iter().for_each(|&at| file[at] ^= 0x10);
        file
    };
    let points = |length: usize| {
        let around = |t: usize| [t.saturating_sub(1), t, t + 57];
        let points = [0, U, 2 * U, 3 * U, length].into_iter().flat_map(around);
        let mut points: Vec<_> = points.filter(|&t| t < length).collect();
        points.dedup();
        points
    };
    let mut add = |name, rules, about, file: Vec<u8>, valid, length, units: &[Left]| {
        assert!(file != good);
        let output = left(&film, valid, length, units);
        out.push(Damaged { name, rules, about, file, output, points: points(length) });
    };

    let middle = |span: Span| (span.payload + span.check) / 2;
    add(
        "sound-damaged",
        &["11.element", "11.next", "11.time"],
        "One byte of the coded data of element 1, in the second unit.",
        flip(&[middle(audio_of(1, 1))]),
        1,
        750,
        &[GOOD, (&[1], Whole), GOOD, GOOD],
    );
    let mut file = good.clone();
    file[audio_of(1, 1).payload] ^= 1;
    add(
        "element-damaged",
        &["11.kind"],
        "The AUDIO block of element 1 in the second unit says that it is that of element 0, and \
         its check is wrong. The one of element 0 is right.",
        file,
        1,
        750,
        &[GOOD, (&[1], Whole), GOOD, GOOD],
    );
    add(
        "type-damaged",
        &["11.element", "11.kind"],
        "The type of the AUDIO block of element 0 in the second unit is that of a block that \
         is refused; its check is wrong too.",
        flip(&[audio_of(1, 0).start]),
        1,
        750,
        &[GOOD, (&[0], Whole), GOOD, GOOD],
    );
    add(
        "two-sounds-damaged",
        &["11.element"],
        "Two sounds of the second unit, one of the third.",
        flip(&[middle(audio_of(1, 2)), middle(audio_of(1, 3)), middle(audio_of(2, 0))]),
        1,
        750,
        &[GOOD, (&[2, 3], Whole), (&[0], Whole), GOOD],
    );
    add(
        "neighbour-sounds-damaged",
        &["11.length", "11.motion"],
        "Elements 2 and 0, the first two blocks of the second unit. Both lengths are right, but \
         no right block follows the first one: all that comes after it is lost.",
        flip(&[middle(audio_of(1, 2)), middle(audio_of(1, 0))]),
        1,
        750,
        &[GOOD, (&[0, 1, 2, 3], GoesOn), GOOD, GOOD],
    );
    add(
        "length-damaged",
        &["11.length", "11.motion"],
        "The length of the AUDIO block of element 0, the second of the third unit: the rest of \
         the unit is lost, its motion included.",
        flip(&[audio_of(2, 0).start + 1]),
        2,
        750,
        &[GOOD, GOOD, (&[0, 1, 3], GoesOn), GOOD],
    );
    add(
        "last-length-damaged",
        &["11.length", "11.motion"],
        "The length of the last AUDIO block of the third unit, of element 1. The rest \
         of the unit is lost with it: the MOTION.",
        flip(&[audio_of(2, 1).start + 1]),
        2,
        750,
        &[GOOD, GOOD, (&[1], GoesOn), GOOD],
    );
    add(
        "motion-damaged",
        &["11.motion", "11.next"],
        "The MOTION of the second unit, under way in ramps and curves: they go on as ramps, and \
         the events of the unit do not happen.",
        flip(&[middle(of(1, 4))]),
        1,
        750,
        &[GOOD, (&[], GoesOn), GOOD, GOOD],
    );
    add(
        "motion-damaged-twice",
        &["11.motion-unknown"],
        "The MOTION of the second and third units: in the third one, every element is silent.",
        flip(&[middle(of(1, 4)), middle(of(2, 4))]),
        1,
        750,
        &[GOOD, (&[], GoesOn), (&[], Unknown), GOOD],
    );
    add(
        "motion-damaged-first",
        &["11.motion-unknown"],
        "The MOTION of the first unit: nothing says where the elements are.",
        flip(&[middle(of(0, 4))]),
        0,
        750,
        &[(&[], Unknown), GOOD, GOOD, GOOD],
    );
    add(
        "motion-after-lost-unit",
        &["11.motion-unknown", "11.fields"],
        "The first fields of the second unit, then the MOTION of the third.",
        flip(&[blocks[1].0.payload + 4, middle(of(2, 4))]),
        1,
        750,
        &[GOOD, NOTHING, (&[], Unknown), GOOD],
    );
    add(
        "curves-damaged",
        &["11.curves"],
        "The CURVES of the second unit: the base ramps hold.",
        flip(&[middle(of(1, 6))]),
        1,
        750,
        &[GOOD, (&[], Base), GOOD, GOOD],
    );
    add(
        "source-damaged",
        &["11.source"],
        "The SOURCE of the second unit: nothing that plays is lost.",
        flip(&[middle(of(1, 10))]),
        1,
        750,
        &[GOOD; 4],
    );
    add(
        "fields-damaged",
        &["11.fields", "11.time"],
        "`step_phase` of the second unit: all its AUDIO blocks are right, and would give noise.",
        flip(&[blocks[1].0.payload + 5]),
        1,
        750,
        &[GOOD, NOTHING, GOOD, GOOD],
    );
    add(
        "place-unknown",
        &["11.unseen"],
        "The `check` of the second unit alone: the place of the damage is not known.",
        flip(&[blocks[1].0.check]),
        1,
        750,
        &[GOOD, NOTHING, GOOD, GOOD],
    );
    let twice = {
        // The sound of element 0 stands for that of element 1.
        let (from, to) = (audio_of(1, 0), audio_of(1, 1));
        let copy = &good[from.start..from.check + 2];
        [&good[..to.start], copy, &good[to.check + 2..]].concat()
    };
    add(
        "element-given-twice",
        &["11.unseen"],
        "In the second unit, the AUDIO block of element 1 is replaced by another one of element \
         0: a right one, and the unit is not damaged where its checks say.",
        twice.clone(),
        1,
        750,
        &[GOOD, NOTHING, GOOD, GOOD],
    );
    let mut file = twice;
    file[middle(audio_of(1, 2))] ^= 0x10; // before the blocks that were replaced
    add(
        "element-given-twice-damaged",
        &["11.unseen"],
        "As in element-given-twice, and the sound of element 2 is damaged: a loss does not explain that an element \
         is there twice.",
        file,
        1,
        750,
        &[GOOD, NOTHING, GOOD, GOOD],
    );
    // A whole block goes without a trace, here the first sound of the second unit.
    add(
        "sound-gone",
        &["11.element", "11.motion"],
        "The AUDIO block of element 2 is no longer in the second unit, whose length is thus wrong; \
         the sound of element 1 and all that follows are damaged. The motion goes on.",
        without(&flip(&[audio_of(1, 1), of(1, 10), of(1, 4), of(1, 6)].map(middle)), audio_of(1, 2)),
        1,
        750,
        &[GOOD, (&[1, 2], GoesOn), GOOD, GOOD],
    );
    add(
        "sound-gone-unexplained",
        &["11.order"],
        "The same block is gone, and only the MOTION and CURVES are damaged: no damaged block \
         before the SOURCE can be the sound that is missing.",
        without(&flip(&[middle(of(1, 4)), middle(of(1, 6))]), audio_of(1, 2)),
        1,
        750,
        &[GOOD, NOTHING, GOOD, GOOD],
    );
    add(
        "sound-gone-before-motion",
        &["11.order"],
        "The AUDIO block of element 2 is no longer in the third unit, which has no SOURCE, and only CURVES is \
         damaged: no damaged block before the MOTION can be the sound that is missing.",
        without(&flip(&[middle(of(2, 6))]), audio_of(2, 2)),
        2,
        750,
        &[GOOD, GOOD, NOTHING, GOOD],
    );
    add(
        "motion-gone",
        &["11.order"],
        "The MOTION is no longer in the second unit, and only the sound of element 2 is damaged: \
         there are CURVES, and no damaged block before them can be the MOTION.",
        without(&flip(&[middle(audio_of(1, 2))]), of(1, 4)),
        1,
        750,
        &[GOOD, NOTHING, GOOD, GOOD],
    );
    let (sound, motion) = (audio_of(1, 1), of(1, 4));
    let [sound, motion] = [sound, motion].map(|b| (b.start, b.check + 2));
    let swapped = flip(&[middle(audio_of(1, 2)), middle(of(1, 10))]);
    add(
        "sound-after-motion",
        &["11.order"],
        "The sound of element 2 and the SOURCE of the second unit are damaged, and the block of \
         element 1 comes after the MOTION: two sounds are missing before it, for two damaged blocks.",
        [
            &swapped[..sound.0],
            &swapped[sound.1..motion.1],
            &swapped[sound.0..sound.1],
            &swapped[motion.1..],
        ]
        .concat(),
        1,
        750,
        &[GOOD, NOTHING, GOOD, GOOD],
    );
    // Good blocks that no damage explains, in a unit where two others are damaged, so
    // that nothing else is wrong in it.
    let bytes = |span: Span| good[span.start..span.check + 2].to_vec();
    let (motion, curves) = (of(1, 4), of(1, 6));
    let unknown = audio_of(1, 0);
    let mut of_nobody = good[unknown.payload..unknown.check].to_vec();
    of_nobody[0] = 9;
    let twice = |span| [bytes(span), bytes(span)].concat();
    for (name, what, old, new) in [
        (
            "element-unknown",
            "a sound of element 9 in the place of that of element 0",
            unknown,
            block(5, &of_nobody),
        ),
        ("motion-given-twice", "the MOTION twice", motion, twice(motion)),
        ("curves-given-twice", "the CURVES twice", curves, twice(curves)),
        (
            "description-inside",
            "a PROGRAMME after the CURVES",
            curves,
            [bytes(curves), block(2, &[0; 7])].concat(),
        ),
        (
            "unknown-odd-inside",
            "a block of type 201 after the CURVES",
            curves,
            [bytes(curves), block(201, &[0; 7])].concat(),
        ),
    ] {
        let about = format!(
            "The sound of element 2 and the SOURCE of the second unit are damaged. It also holds, \
             with right checks, {what}."
        );
        let file = with_blocks(&swapped, blocks[1].0, old, &new);
        add(name, &["11.order"], about.leak(), file, 1, 750, &[GOOD, NOTHING, GOOD, GOOD]);
    }
    assert_eq!(motion.check + 2, curves.start);
    let file = [
        &swapped[..motion.start],
        &swapped[curves.start..curves.check + 2],
        &swapped[motion.start..curves.start],
        &swapped[curves.check + 2..],
    ];
    add(
        "motion-after-curves",
        &["11.order"],
        "The sound of element 2 and the SOURCE of the second unit are damaged, and the MOTION comes \
         after the CURVES.",
        file.concat(),
        1,
        750,
        &[GOOD, NOTHING, GOOD, GOOD],
    );
    let end = |unit: usize| blocks[unit].0.check + 4;
    add(
        "unit-missing",
        &["11.time"],
        "The second unit is not there; `start` of the next one tells how long it was.",
        [&good[..end(0)], &good[end(1)..]].concat(),
        1,
        750,
        &[GOOD, NOTHING, GOOD, GOOD],
    );
    add(
        "bytes-added",
        &["11.search"],
        "Twenty bytes between two units, which are no block: nothing is lost.",
        [&good[..end(1)], &[0xFF; 20], &good[end(1)..]].concat(),
        2,
        750,
        &[GOOD; 4],
    );
    for (name, bytes) in [("byte-added", &[0xFF][..]), ("two-bytes-added", &[0x81, 0xFF])] {
        add(
            name,
            &["11.search"],
            "Before the third unit, bytes that make one type with its own: its length and its first \
             fields read as they are, and the next unit starts where it ends. Nothing is lost.",
            [&good[..end(1)], bytes, &good[end(1)..]].concat(),
            2,
            750,
            &[GOOD; 4],
        );
    }
    let place = audio_of(1, 1).start;
    add(
        "byte-added-before-sound",
        &["11.length"],
        "Before the sound of element 1 in the second unit, a byte that makes one type with its own: the \
         block after it is right, but this one starts inside what was read. Nothing is lost.",
        [&good[..place], &[0xFF], &good[place..]].concat(),
        1,
        750,
        &[GOOD; 4],
    );
    let third = blocks[2].0.start;
    let fields = unit_fields(&good[third..]).unwrap().1 + 2;
    add(
        "false-start",
        &["11.search"],
        "The type, length and first fields of the third unit stand there twice, with a right \
         `fields_check`: the first ones are not used, as a unit starts before their end.",
        [&good[..third], &good[third..third + fields], &good[third..]].concat(),
        2,
        750,
        &[GOOD; 4],
    );
    add(
        "old-unit",
        &["11.search"],
        "Twenty bytes that are no block, then the second unit again, whole: units only go forward.",
        [&good[..third], &[0xFF; 20], &good[blocks[1].0.start..]].concat(),
        2,
        750,
        &[GOOD; 4],
    );
    let mut wrong = good[third..blocks[2].0.check + 4].to_vec();
    let index = blocks[2].0.payload - third;
    assert_eq!(wrong[index], 2);
    wrong[index] = 3;
    seal(&mut wrong, &identity(film.head.as_ref().unwrap()).unwrap());
    add(
        "impossible-index",
        &["11.search", "11.count"],
        "Twenty bytes that are no block, then the third unit, first with 3 as `index`, though \
         nothing is missing: the search passes over it.",
        [&good[..third], &[0xFF; 20], &wrong, &good[third..]].concat(),
        2,
        750,
        &[GOOD; 4],
    );
    let silence: Vec<_> = (0..ELEMENTS as u64).map(|element| audio(element, &[])).collect();
    let mut beyond = unit(3, 600, U as u64, 0, &silence);
    seal(&mut beyond, &identity(film.head.as_ref().unwrap()).unwrap());
    add(
        "unit-beyond-the-end",
        &["11.search"],
        "Twenty bytes that are no block, then a right and silent UNIT, the fourth one, which would \
         end after N, then the third unit: the search passes over the one before it.",
        [&good[..third], &[0xFF; 20], &beyond, &good[third..]].concat(),
        2,
        750,
        &[GOOD; 4],
    );
    let inner = {
        // The block seems to end just before the third of its sounds.
        let (unit, length_at) = (blocks[1].0, blocks[1].0.start + 1);
        let length = blocks[1].1[2].start - 4 - unit.payload;
        let length = uvs(&[length as u64]);
        assert_eq!(length.len(), unit.payload - length_at);
        [&good[..length_at], &length, &good[unit.payload..]].concat()
    };
    add(
        "unit-length-inside",
        &["11.search", "11.unseen"],
        "The length of the second UNIT leads to a right AUDIO block inside it: that does not make \
         the length right.",
        inner,
        1,
        750,
        &[GOOD, NOTHING, GOOD, GOOD],
    );
    add(
        "unit-type-damaged",
        &["11.search", "11.unseen"],
        "The type of the second UNIT block.",
        flip(&[blocks[1].0.start]),
        1,
        750,
        &[GOOD, NOTHING, GOOD, GOOD],
    );
    add(
        "search-past-damaged",
        &["11.search"],
        "The length and `step_phase` of the second UNIT, and one sound of the third unit: the \
         search only stops at a unit whose `check` is right.",
        flip(&[blocks[1].0.start + 1, blocks[1].0.payload + 5, middle(audio_of(2, 0))]),
        1,
        750,
        &[GOOD, NOTHING, NOTHING, GOOD],
    );
    add(
        "neighbours-damaged",
        &["11.extent"],
        "The length of the second UNIT and its SOURCE, and one sound of the third unit. The second \
         one goes up to the fourth: its other blocks are used, and the third is lost.",
        flip(&[blocks[1].0.start + 1, middle(of(1, 10)), middle(audio_of(2, 0))]),
        1,
        750,
        &[GOOD, GOOD, NOTHING, GOOD],
    );
    add(
        "neighbours-damaged-unseen",
        &["11.unseen", "11.extent"],
        "The length of the second UNIT, and one sound of the third unit. No inner check sees the \
         damage of the second one, whose blocks go up to its `check`: both are lost.",
        flip(&[blocks[1].0.start + 1, middle(audio_of(2, 0))]),
        1,
        750,
        &[GOOD, NOTHING, NOTHING, GOOD],
    );
    let later = block(200, &[7; 5]);
    add(
        "place-unknown-before-skipped",
        &["11.unseen"],
        "The `check` of the second unit alone, and a block that is skipped after this unit: it does \
         not count as damage inside the unit.",
        [&flip(&[blocks[1].0.check])[..end(1)], &later, &good[end(1)..]].concat(),
        1,
        750,
        &[GOOD, NOTHING, GOOD, GOOD],
    );
    let whole = |span: Span| span.start..span.check + 2;
    let (first, second) = (audio_of(1, 1), audio_of(2, 1));
    add(
        "sounds-exchanged",
        &["11.other-unit"],
        "The sounds of element 1 in the second and third units trade places, whole. The length of \
         the units is as wrong as these sounds have different ones, so the second unit goes up to the \
         fourth.",
        [
            &good[..first.start],
            &good[whole(second)],
            &good[first.check + 2..second.start],
            &good[whole(first)],
            &good[second.check + 2..],
        ]
        .concat(),
        1,
        750,
        &[GOOD, (&[1], Whole), NOTHING, GOOD],
    );
    // The same block of another unit in the place of one, which keeps its other blocks.
    // A SOURCE is only in the second unit: there it is one of its own, moved.
    for (name, what, (unit, from), code, left) in [
        ("sound-of-another-unit", "first sound, of element 2,", (1, 2), 5, (&[2][..], Whole)),
        ("motion-of-another-unit", "MOTION", (1, 2), 4, (&[], GoesOn)),
        ("curves-of-another-unit", "CURVES", (1, 2), 6, (&[], Base)),
        ("source-of-another-unit", "SOURCE", (2, 1), 10, (&[], Whole)),
    ] {
        let copy = &good[whole(of(from, code))];
        // The third unit has no SOURCE: it is added after its CURVES.
        let place = match code {
            10 => of(unit, 6).check + 2..of(unit, 6).check + 2,
            _ => whole(of(unit, code)),
        };
        let mut file = [&good[..place.start], copy, &good[place.end..]].concat();
        // The length of the unit is made right, so that only the check of the block tells.
        let start = blocks[unit].0;
        let length = (start.check - start.payload + copy.len() - place.len()) as u64;
        file.splice(start.start + 1..start.payload, uvs(&[length]));
        let about = format!(
            "The {what} of the {} unit is that of the {} one, whole.",
            nth(unit),
            nth(from)
        );
        let mut units = [GOOD; 4];
        units[unit] = left;
        add(name, &["11.other-unit"], about.leak(), file, unit, 750, &units);
    }
    // Same scene and same fields, but another `block_size`: H is not the same.
    let mut head = film.head.clone().unwrap();
    let field = (0..5).fold(0, |at, _| uv_at(&head, at).unwrap().0);
    let (after, size) = uv_at(&head, field).unwrap();
    head.splice(field..after, uvs(&[size + 1]));
    let mut other = good[blocks[1].0.start..end(1)].to_vec();
    seal(&mut other, &identity(&head).unwrap());
    let place = whole(audio_of(1, 1));
    let within = |at: usize| at - blocks[1].0.start;
    let mut file = good.clone();
    file[place.clone()].copy_from_slice(&other[within(place.start)..within(place.end)]);
    add(
        "sound-of-another-stream",
        &["11.other-unit"],
        "The sound of element 1 in the second unit comes from the same unit of a stream with another \
         `block_size`.",
        file,
        1,
        750,
        &[GOOD, (&[1], Whole), GOOD, GOOD],
    );
    let (first, second) = (audio_of(1, 0), audio_of(2, 0));
    add(
        "units-merged",
        &["11.other-unit"],
        "All is gone from the sound of element 0 in the second unit, its second block, up to that of the third \
         unit, and a block that is skipped follows. What is left looks like one unit, whose last \
         blocks are those of another.",
        [&good[..first.start], &good[second.start..end(2)], &later, &good[end(2)..]].concat(),
        1,
        750,
        &[GOOD, (&[0, 1, 3], GoesOn), NOTHING, GOOD],
    );
    // A block that is skipped, in the second unit, holds the whole fourth unit.
    let place = audio_of(1, 0).check + 2;
    let holder = block(200, &good[blocks[3].0.start..end(3)]);
    let mut file = [&good[..place], &holder, &good[place..]].concat();
    let start = blocks[1].0;
    let length = (start.check - start.payload + holder.len()) as u64;
    file.splice(start.start + 1..start.payload, uvs(&[length]));
    seal(&mut file[start.start..], &identity(film.head.as_ref().unwrap()).unwrap());
    for at in [start.start + 1, middle(units(&file)[1].1[0])] {
        file[at] ^= 0x10;
    }
    add(
        "unit-holds-another",
        &["11.search", "11.extent"],
        "The length and the first sound of the second UNIT, where a right block that is skipped holds a copy \
         of the fourth unit, after the sound of element 0. The search does not know that block: the \
         second unit goes up to the copy, which is played, and the third is lost.",
        file,
        1,
        750,
        &[GOOD, (&[1, 2, 3], GoesOn), NOTHING, GOOD],
    );
    // Damage in another block says that the place of the damage is known.
    let damaged = flip(&[middle(audio_of(1, 2))]);
    let half = |span: Span| good[span.payload..(span.payload + span.check) / 2].to_vec();
    let (sound, motion, curves) = (audio_of(1, 0), of(1, 4), of(1, 6));
    let invalid: [(_, _, _, _, Left); 3] = [
        ("sound-invalid", "an impossible step", sound, invalid_sound(0), (&[0, 2], Whole)),
        ("motion-invalid", "only half of the MOTION", motion, half(motion), (&[2], GoesOn)),
        ("curves-invalid", "only half of the CURVES", curves, half(curves), (&[2], Base)),
    ];
    for (name, what, block, payload, left) in invalid {
        let about = format!(
            "The sound of element 2 in the second unit is damaged, and another block, whose check \
             is right, holds {what}."
        );
        let file = with_payload(&damaged, blocks[1].0, block, &payload);
        add(name, &["11.invalid"], about.leak(), file, 1, 750, &[GOOD, left, GOOD, GOOD]);
    }
    add(
        "unit-length-damaged",
        &["11.search", "11.unseen"],
        "The length of the second UNIT block: the next unit has to be looked for.",
        flip(&[blocks[1].0.start + 1]),
        1,
        750,
        &[GOOD, NOTHING, GOOD, GOOD],
    );
    add(
        "file-cut",
        &["11.length", "11.motion", "11.time"],
        "The file ends inside the last unit, in the second of its sounds. N says how long the \
         silence lasts.",
        good[..middle(audio_of(3, 0))].to_vec(),
        3,
        750,
        &[GOOD, GOOD, GOOD, (&[0, 1, 3], GoesOn)],
    );
    let programme = spans(&good, 4, good.len())[1];
    assert_eq!(programme.code, 2);
    let mut skipped = block(200, &[7; 5]);
    skipped[4] ^= 0x10;
    add(
        "skipped-damaged-first",
        &["11.search"],
        "A block of a type that is skipped, before PROGRAMME, is damaged. Its length is believed, \
         as a right PROGRAMME follows: nothing is lost.",
        [&good[..programme.start], &skipped, &good[programme.start..]].concat(),
        0,
        750,
        &[GOOD; 4],
    );
    add(
        "description-damaged",
        &["11.programme"],
        "PROGRAMME: the samples can be decoded, but nothing says where they play.",
        flip(&[middle(programme)]),
        0,
        750,
        &[(&[][..], Unknown); 4],
    );
    for (name, bytes) in [
        ("byte-added-before-description", &[0xFF][..]),
        ("bytes-added-before-description", &[0xFF; 20]),
    ] {
        add(
            name,
            &["11.search", "11.programme"],
            "Between HEAD and PROGRAMME, bytes that are no block: PROGRAMME is looked for as a unit is, and nothing \
             is lost.",
            [&good[..programme.start], bytes, &good[programme.start..]].concat(),
            0,
            750,
            &[GOOD; 4],
        );
    }

    // From its delay of 0 on, 4 bytes after the last sound, this SOURCE holds an empty block of
    // type 0 with the check that it has outside a unit.
    let mut hiding = self::film(false);
    let data = [&block(0, &[])[1..], &[7; 3]].concat();
    hiding.sources = vec![(Some(U), 0, "", data)];
    let mut file = hiding.write();
    let source = units(&file)[1].1[ELEMENTS];
    assert_eq!((source.code, &file[source.start + 4..][..4]), (10, &block(0, &[])[..]));
    file[source.check - 1] ^= 0x10;
    let output = left(&hiding, 1, 750, &[GOOD, NOTHING, GOOD, GOOD]);
    out.push(Damaged {
        name: "source-damaged-unseen",
        rules: &["11.unseen"],
        about: "Only the SOURCE of the second unit is damaged, but 4 bytes after the sounds stands \
                a block whose check is right outside a unit only: the unit may end there, and all of it is lost.",
        file,
        output,
        points: points(750),
    });

    // The last unit holds another one, right and silent, which could stand for it.
    let mut nested = self::film(false);
    let mut copy = unit(3, 600, 150, 0, &silence);
    seal(&mut copy, &identity(nested.head.as_ref().unwrap()).unwrap());
    nested.sources.push((Some(600), 0, "", copy));
    let mut file = nested.write();
    let place = middle(units(&file)[3].1[1]);
    file[place] ^= 0x10;
    let output = left(&nested, 3, 750, &[GOOD, GOOD, GOOD, (&[ORDER[1]], Motion::Whole)]);
    out.push(Damaged {
        name: "last-unit-damaged",
        rules: &["11.search", "11.element"],
        about:
            "One sound of the last unit, which ends where the file does: its length is believed, \
                so there is nothing to look for. A SOURCE block of this unit holds a whole UNIT \
                with right checks, which is not to be played.",
        file,
        output,
        points: points(750),
    });

    // The same film, whose HEAD does not state the length, up to the third unit.
    let mut open = self::film(false);
    let mut head = open.head.clone().unwrap();
    let field = (0..7).fold(0, |at, _| uv_at(&head, at).unwrap().0);
    let after = uv_at(&head, field).unwrap().0;
    head.splice(field..after, [0]);
    open.head = Some(head);
    let file = open.write();
    let last = units(&file)[3].0;
    let output = left(&open, 3, 600, &[GOOD; 3]);
    out.push(Damaged {
        name: "file-cut-open",
        rules: &["11.open-end"],
        about: "`total` is 0, and the file ends inside the first fields of the last unit: the \
                sound ends with the unit before.",
        file: file[..last.payload + 2].to_vec(),
        output,
        points: points(600),
    });

    out.push(Damaged {
        name: "no-unit-open",
        rules: &["11.open-end"],
        about: "`total` is 0, and there is no unit: a stream has at least one.",
        file: file[..units(&file)[0].0.start].to_vec(),
        output: left(&open, 0, 0, &[GOOD]),
        points: vec![],
    });
    let samples = vec![vec![0; 48_200]];
    let mut lost = vec![vec![false; 48_200]];
    lost[0][100..48_100].fill(true);
    out.push(Damaged {
        name: "level-1-hole",
        rules: &["11.count"],
        about: "Twenty units are missing after the first one, as many as may begin in one second; \
                the next one begins one second after the first of them.",
        file: crate::level::hole(48_100),
        output: Recovered { valid: 1, samples, lost, base: vec![], curves: vec![], heard: vec![] },
        points: vec![],
    });
    let mut lost = vec![vec![false; 20]];
    lost[0][19] = true;
    out.push(Damaged {
        name: "level-1-cut",
        rules: &["11.count"],
        about: "19 units of one sample, and one sample is missing before N: it takes one unit, \
                the last that may begin in this second.",
        file: crate::level::cut(19),
        output: Recovered {
            valid: 19,
            samples: vec![vec![0; 20]],
            lost,
            base: vec![],
            curves: vec![],
            heard: vec![],
        },
        points: vec![],
    });

    // Nothing moves before the third unit, so the first two have no MOTION.
    let mut still = self::film(false);
    still.events = vec![vec![at(450, 90, position(1, 2, 3))], vec![], vec![], vec![]];
    still.curves.clear();
    still.sources.clear();
    let file = still.write();
    let first = &units(&file)[0].1;
    assert_eq!(first.len(), ELEMENTS);
    let mut known = file.clone();
    [0, 3].iter().for_each(|&i| known[middle(first[i])] ^= 0x10);
    let mut later = file.clone();
    later[middle(units(&file)[1].1[2])] ^= 0x10;
    let mut unknown = file.clone();
    unknown[first[3].start + 1] ^= 0x10;
    // No unit has a MOTION if nothing moves at all: then PROGRAMME can go too.
    let events = std::mem::replace(&mut still.events, vec![vec![]; ELEMENTS]);
    let mut alone = still.write();
    let programme = spans(&alone, 4, alone.len())[1];
    alone.drain(programme.start..programme.check + 2);
    let blocks = units(&alone);
    let first = blocks[0].0.start;
    out.push(Damaged {
        name: "byte-added-sounds-alone",
        rules: &["11.search", "11.programme", "11.no-programme"],
        about:
            "A stream without PROGRAMME: before the first unit, a byte that makes one type with \
                its own. That is no trace of a PROGRAMME, and nothing is lost.",
        file: [&alone[..first], &[0xFF], &alone[first..]].concat(),
        output: Recovered { base: vec![], curves: vec![], ..left(&still, 0, 750, &[GOOD; 4]) },
        points: vec![],
    });
    let places = [blocks[0].1[3].start + 1, middle(blocks[2].1[0]), blocks[2].0.start + 1];
    places.iter().for_each(|&at| alone[at] ^= 0x10);
    let output =
        left(&still, 0, 750, &[(&[1][..], Motion::Whole), GOOD, (&[2], Motion::Whole), GOOD]);
    out.push(Damaged {
        name: "sounds-alone-damaged",
        rules: &["11.length", "11.no-programme"],
        about: "A stream without PROGRAMME: the length of the last sound of the first unit, then \
                the length of the third unit and a byte of its first sound. No motion can be lost.",
        file: alone,
        output: Recovered { base: vec![], curves: vec![], ..output },
        points: vec![],
    });
    still.events = events;
    for (name, rules, about, file, first, second) in [
        (
            "still-sounds-damaged",
            &["11.motion-unknown"][..],
            "The first unit has no MOTION, and two of its sounds are damaged: a MOTION may be gone \
             without a trace, and no unit comes before.",
            known,
            (&[1, 2][..], Motion::Unknown),
            GOOD,
        ),
        (
            "still-sound-damaged-later",
            &["11.motion"],
            "The same film, with a damaged sound in the second unit, which has no MOTION either: \
             it goes on from the first one, whose elements are at their default values.",
            later,
            GOOD,
            (&[3][..], Motion::GoesOn),
        ),
        (
            "still-length-damaged",
            &["11.length", "11.motion-unknown"],
            "The same film, with a damaged length: that of the last sound of the first unit.",
            unknown,
            (&[1][..], Motion::Unknown),
            GOOD,
        ),
    ] {
        let valid = usize::from(first == GOOD);
        let output = left(&still, valid, 750, &[first, second, GOOD, GOOD]);
        out.push(Damaged { name, rules, about, file, output, points: points(750) });
    }

    let film = self::film(true);
    let mut file = film.write();
    let place = middle(units(&file)[1].1[1]);
    file[place] ^= 0x10;
    out.push(Damaged {
        name: "reference-damaged",
        rules: &["11.group"],
        about: "With prediction between elements, one byte of element 0 in the second unit, whose \
                blocks are those of elements 2, 0, 3 and 1: element 1, of the \
                same group, may refer to element 0.",
        file,
        output: left(&film, 1, 750, &[GOOD, (&[0, 1], Motion::Whole), GOOD, GOOD]),
        points: points(750),
    });
    let mut file = film.write();
    let blocks = units(&file);
    let (unit, sounds) = &blocks[1];
    let mut gone = file.clone();
    sounds[3..].iter().for_each(|&block| gone[middle(block)] ^= 0x10);
    out.push(Damaged {
        name: "reference-gone",
        rules: &["11.group"],
        about: "As in sound-gone, with prediction. Elements 0 and 3, of the groups of those that \
                are missing, are lost too, though they come before any damaged block.",
        file: without(&gone, sounds[0]),
        output: left(&film, 1, 750, &[GOOD, (&[0, 1, 2, 3], Motion::GoesOn), GOOD, GOOD]),
        points: points(750),
    });
    let mut invalid = file.clone();
    invalid[middle(sounds[4])] ^= 0x10; // SOURCE
    let elements = [
        (
            "reference-invalid",
            1,
            "One byte of SOURCE in the second unit, and an impossible step in the sound of element \
             0, whose check is right. Element 1 comes later, and is in its group.",
            &[0, 1][..],
        ),
        (
            "reference-invalid-last",
            3,
            "The same in the sound of element 1, the last one: element 0 comes before it, at a \
             place that is known, and is not lost.",
            &[1],
        ),
    ];
    for (name, sound, about, lost) in elements {
        let payload = invalid_sound(ORDER[sound] as u8);
        out.push(Damaged {
            name,
            rules: &["11.group", "11.invalid"],
            about,
            file: with_payload(&invalid, *unit, sounds[sound], &payload),
            output: left(&film, 1, 750, &[GOOD, (lost, Motion::Whole), GOOD, GOOD]),
            points: points(750),
        });
    }
    let mut later = file.clone();
    later[middle(sounds[3])] ^= 0x10;
    out.push(Damaged {
        name: "reference-damaged-later",
        rules: &["11.group"],
        about: "One byte of element 1, the last sound of the second unit. Element 0 comes before \
                it and is lost too: nothing says for sure where the sound of element 1 was.",
        file: later,
        output: left(&film, 1, 750, &[GOOD, (&[0, 1], Motion::Whole), GOOD, GOOD]),
        points: points(750),
    });
    [middle(blocks[1].1[1]), middle(blocks[2].1[0])].iter().for_each(|&at| file[at] ^= 0x10);
    out.push(Damaged {
        name: "references-damaged",
        rules: &["11.group"],
        about:
            "As in reference-damaged, then one byte of element 2 in the third unit: element 3 is \
                lost with it, elements 0 and 1 are there again.",
        file,
        output: left(
            &film,
            1,
            750,
            &[GOOD, (&[0, 1], Motion::Whole), (&[2, 3], Motion::Whole), GOOD],
        ),
        points: points(750),
    });
    out.extend(beyond_the_level());
    out
}

/// More than the level allows, in blocks with right checks of a damaged unit.
fn beyond_the_level() -> Vec<Damaged> {
    let mut out = Vec::new();
    let rules: &[_] = &["11.invalid"];
    let (events, curves) = level::most_motion(1);
    for (name, about, film, left_of_second) in [
        (
            "events-beyond-the-level",
            "The sound of element 1 in the second unit is damaged, and MOTION has one event more \
             than level 1 allows: it is lost.",
            level::busy(1, events + 1, curves),
            (&[1][..], Motion::GoesOn),
        ),
        (
            "curves-beyond-the-level",
            "The sound of element 1 in the second unit is damaged, and one curve more begins there \
             than level 1 allows: CURVES is lost.",
            level::busy(1, events, curves + 1),
            (&[1], Motion::Base),
        ),
    ] {
        let mut file = film.write();
        let sound = units(&file)[1].1[1];
        file[sound.check] ^= 0x10;
        let output = left(&film, 1, film.total(), &[GOOD, left_of_second]);
        let points = vec![0, 47_999, 48_000, 48_001, 48_004, 48_255, 48_256, 48_270, 49_299];
        out.push(Damaged { name, rules, about, file, output, points });
    }

    let most = level::most_references(1);
    let mut sound = level::referring(1);
    let file = sound.write(&mut level::first_references(most + 1));
    let (unit, blocks) = units(&file)[0].clone();
    let last = *blocks.last().unwrap();
    let mut skipped = block(200, &[7; 5]);
    skipped[4] ^= 0x10;
    let new = [&file[last.start..last.check + 2], &skipped].concat();
    let samples = &mut sound.samples;
    let mut lost = vec![vec![false; samples[0].len()]; samples.len()];
    // The first one with too many references comes after `most + 1` others.
    for element in most + 1..samples.len() {
        samples[element].fill(0);
        lost[element].fill(true);
    }
    out.push(Damaged {
        name: "references-beyond-the-level",
        rules: &["11.group", "11.invalid"],
        about:
            "A block that is skipped, the last one of the unit, is damaged. Elements 5 to 7 have \
                blocks with more references than level 1 allows: only they are lost.",
        file: with_blocks(&file, unit, last, &new),
        output: Recovered {
            valid: 0,
            samples: sound.samples,
            lost,
            base: vec![],
            curves: vec![],
            heard: vec![],
        },
        points: vec![],
    });
    out
}
