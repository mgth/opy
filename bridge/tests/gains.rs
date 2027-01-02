// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright 2026 The OPY format authors

//! Dynamic range control (section 9a): what a host applies, sample by sample.

mod common;

use bridge_api::{RDecodedFrame, RPushResult};
use common::bursts::{all_whole, arrived, epoch, first_sound, play_bursts, Came, SLOT, USUAL};
use common::format::writer::*;
use common::format::*;
use common::*;
use opy_carrier::Settings;
use opy_decoder::{Grid, System};

const ROOM: Grid =
    Grid { system: System::Cartesian, position: [62, 62, 15], size: 31, gain: 1, scalar: 10 };
const UNIT: u64 = 1024;

/// A sequence in factors of 1/512: (sample, ramp, code).
type Words = &'static [(u64, u64, i64)];
const LIGHT: Words = &[(100, 300, 256), (900, 400, 1024), (2500, 0, 128), (2600, 1400, 512)];
const STRONG: Words = &[(0, 0, 64)];
/// Events on the first samples of units: after a ramp under way, with a ramp of their own, alone,
/// and just after the state of a ramp.
const ON_UNITS: Words = &[
    (900, 600, 128),
    (1024, 0, 1024),
    (1500, 0, 128),
    (2048, 600, 1024),
    (3000, 200, 256),
    (3072, 300, 512),
    (4000, 800, 64),
    (4097, 90, 700),
];

/// The gain on each sample of `count`, by the definition.
fn law(words: Words, count: u64) -> Vec<f64> {
    let mut gains: Vec<f64> = Vec::new();
    let (mut from, mut to, mut begin, mut ramp) = (1.0, 1.0, 0, 0);
    for t in 0..count {
        if let Some(&(time, length, code)) = words.iter().find(|word| word.0 == t) {
            from = gains.last().copied().unwrap_or(1.0);
            (to, begin, ramp) = (code as f64 / 512.0, time, length);
        }
        gains.push(match t - begin {
            i if i < ramp => from + (to - from) * (i + 1) as f64 / ramp as f64,
            _ => to,
        });
    }
    gains
}

/// The record of a sequence in the unit that starts at `start`.
fn record(sequence: u64, words: Words, start: u64) -> Vec<u8> {
    let before = words.iter().rev().find(|word| word.0 < start);
    let &(time, ramp, code) = before.unwrap_or(&(0, 0, 512));
    let mut out = uvs(&[3, 512]);
    put_sv(&mut out, code);
    if time + ramp > start {
        let from = (law(words, time).last().unwrap_or(&1.0) * (1 << 24) as f64).round();
        out.extend(uvs(&[ramp, start - time, from as u64]));
    } else {
        out.push(0);
    }
    let inside: Vec<_> = words.iter().filter(|w| (start..start + UNIT).contains(&w.0)).collect();
    put_uv(&mut out, inside.len() as u64);
    let mut last = start;
    for &&(time, ramp, code) in &inside {
        out.extend(uvs(&[time - last, ramp]));
        put_sv(&mut out, code);
        last = time;
    }
    out.push(77); // a field of later
    [uvs(&[sequence]), sized(&out)].concat()
}

/// Six units of one object, with the gains of a light sequence, and of a strong one.
fn stream(with_gains: bool) -> Vec<u8> {
    stream_of(LIGHT, with_gains)
}

fn stream_of(light: Words, with_gains: bool) -> Vec<u8> {
    let mut programme = programme_bytes(&ROOM, 1);
    programme.truncate(programme.len() - 2);
    let mut presentation = vec![0, 0, 1, 0, 0, 0];
    if with_gains {
        let entry = |fields: &[u64]| sized(&[uvs(fields), vec![0]].concat());
        // One of a part of the presentation, which is not for this player.
        let entries = [entry(&[7, 2, 1]), entry(&[4, 1, 0]), entry(&[9, 2, 0])].concat();
        presentation.extend([vec![3], entries].concat());
    }
    programme.push(1);
    programme.extend(sized(&presentation));
    programme.push(0);
    let units = (0..6).map(|index| {
        let start = index * UNIT;
        let mut blocks = vec![audio(0, &[])];
        if with_gains {
            let records = [record(4, light, start), record(9, STRONG, start)].concat();
            blocks.push(block(16, &[vec![2], records].concat()));
        }
        unit(index, start, UNIT, 0, &blocks)
    });
    let blocks: Vec<_> = [block(2, &programme)].into_iter().chain(units).collect();
    file(&head_payload(0, UNIT, 64, 6 * UNIT, 1), &blocks)
}

/// What the engine makes of the frames, in its arithmetic.
fn heard(frames: &[RDecodedFrame]) -> Vec<f64> {
    let (mut gains, mut now) = (vec![], 1f32);
    for frame in frames {
        let mut left = frame.drc_ramp_duration;
        for _ in 0..frame.sample_count {
            if left > 0 {
                now += (frame.drc_gain - now) / left as f32;
                left -= 1;
            } else {
                now = frame.drc_gain;
            }
            gains.push(f64::from(now));
        }
    }
    gains
}

fn play_as(mode: &str, data: &[u8]) -> Vec<RDecodedFrame> {
    let mut bridge = new_bridge(false);
    assert!(bridge.supported_drc_modes().iter().any(|known| known == mode));
    assert!(bridge.set_drc_mode(mode.into()));
    play_by(&mut bridge, data, data.len())
}

#[track_caller]
fn same(heard: &[f64], expected: &[f64]) {
    assert_eq!(heard.len(), expected.len());
    for (t, (got, expected)) in heard.iter().zip(expected).enumerate() {
        // That of the test vectors.
        assert!((got - expected).abs() < 2e-5, "sample {t}: {got}, not {expected}");
    }
}

#[test]
fn the_host_applies_what_is_stated() {
    let file = stream(true);
    same(&heard(&play_as("standard/line", &file)), &law(LIGHT, 6 * UNIT));
    same(&heard(&play_as("heavy/RF", &file)), &law(STRONG, 6 * UNIT));
    assert!(!new_bridge(false).set_drc_mode("other".into()));
}

/// The same frames, to the byte, as a stream without gains.
#[test]
fn nothing_changes_for_who_does_not_ask() {
    let frames = play_as("Off", &stream(true));
    assert_eq!(text(&frames), text(&play(&stream(false))));
    assert!(frames.iter().all(|frame| (frame.drc_gain, frame.drc_ramp_duration) == (1.0, 0)));
    let without = play_as("standard/line", &stream(false));
    assert!(heard(&without).iter().all(|&gain| gain == 1.0));
}

/// Each unit says where the gain is.
#[test]
fn a_player_may_begin_at_any_unit() {
    for words in [LIGHT, ON_UNITS] {
        let file = stream_of(words, true);
        same(&heard(&play_as("standard/line", &file)), &law(words, 6 * UNIT));
        let (header, units) = header_and_units(&file);
        for first in 1..6 {
            let data = [header, &units[first..].concat()].concat();
            let got = heard(&play_as("standard/line", &data));
            same(&got, &law(words, 6 * UNIT)[first * UNIT as usize..]);
        }
    }
}

/// The host has a gain that is not the one that the next unit starts from: of another
/// sequence, of another stream, or none.
#[test]
fn a_change_between_units_gives_the_gain_again() {
    let file = stream(true);
    let (header, units) = header_and_units(&file);
    let wanted = law(LIGHT, 6 * UNIT);
    for before in ["heavy/RF", "Off"] {
        let mut bridge = new_bridge(false);
        assert!(bridge.set_drc_mode(before.into()));
        let mut frames = play_by(&mut bridge, &[header, units[0]].concat(), usize::MAX);
        assert!(bridge.set_drc_mode("standard/line".into()));
        frames.extend(play_by(&mut bridge, &units[1..].concat(), usize::MAX));
        same(&heard(&frames)[UNIT as usize..], &wanted[UNIT as usize..]);
    }
    let other = stream_of(ON_UNITS, true);
    let joined = [header, header_and_units(&other).1[0], &units[1..].concat()].concat();
    let got = heard(&play_as("standard/line", &joined));
    same(&got[UNIT as usize..], &wanted[UNIT as usize..]);
}

/// The host drops the sound that comes with an error, and its gains.
#[test]
fn a_gain_that_was_dropped_is_given_again() {
    // Under way all along.
    let words: Words = &[(0, 6 * 1024, 1024)];
    let file = stream_of(words, true);
    let (header, units) = header_and_units(&file);
    let mut bridge = new_bridge(true);
    assert!(bridge.set_drc_mode("standard/line".into()));
    let mut damaged = block(20, &[0; 40]);
    damaged[9] ^= 1;
    let first = [header, units[0]].concat();
    let second = [&units[1..3].concat(), &damaged[..]].concat();
    let results =
        [first, second, units[3].into(), units[4..].concat()].map(|data| push(&mut bridge, &data));
    let heard_at_all = results.iter().map(|result| result.error_message.is_empty());
    assert_eq!(heard_at_all.collect::<Vec<_>>(), [true, false, false, true]);
    let [first, .., last] = results;
    let got = heard(&first.frames.into_iter().chain(last.frames).collect::<Vec<_>>());
    same(&got[UNIT as usize..], &law(words, 6 * UNIT)[4 * UNIT as usize..]);
}

/// The first steps of such a ramp are too small for the host to add them.
#[test]
fn a_long_ramp_moves() {
    let words: Words = &[(0, 1 << 25, 1024)];
    let got = heard(&play_as("standard/line", &stream_of(words, true)));
    same(&got, &law(words, 6 * UNIT));
}

/// Sound that a link passes over, a pause, and sound that the host drops, leave it with
/// another gain.
#[test]
fn a_link_gives_the_gain_again() {
    let file = stream_of(LIGHT, true);
    let light = law(LIGHT, 6 * UNIT);
    // The gain on each sample of the slots, `NAN` where the host has none.
    let play = |bursts: &[Came]| -> Vec<f64> {
        let mut bridge = new_bridge(true);
        assert!(bridge.set_drc_mode("standard/line".into()));
        let results = play_bursts(&mut bridge, bursts);
        // In strict mode, it drops the sound that comes with an error.
        let is_heard =
            |result: &&RPushResult| result.error_message.is_empty() && !result.frames.is_empty();
        let slots: Vec<_> = results.iter().flat_map(|result| [is_heard(&result); SLOT]).collect();
        let frames = results.into_iter().filter(|result| is_heard(&result));
        let frames: Vec<_> = frames.flat_map(|result| result.frames).collect();
        let (slots, mut gains) = (slots.into_iter(), heard(&frames).into_iter());
        slots.map(|is_heard| if is_heard { gains.next().unwrap() } else { f64::NAN }).collect()
    };
    let check = |got: &[f64], start: usize, bursts: &[Came]| {
        let samples = arrived(bursts).into_iter().flatten().filter(|&sample| sample >= start);
        let pairs = samples.map(|sample| (got[sample - start], light[sample]));
        let (got, wanted): (Vec<_>, Vec<_>) = pairs.filter(|pair| !pair.0.is_nan()).unzip();
        assert!(got.len() > 2000);
        same(&got, &wanted);
    };
    // From inside a ramp.
    let settings = Settings { start: (0, 250), flush: true, ..Settings::new(USUAL, 1) };
    let (sent, summary) = epoch(&file, settings);
    let sent = all_whole(&sent);
    check(&play(&sent)[first_sound(&summary)..], 250, &sent);
    let (sent, summary) = epoch(&file, Settings::new(USUAL, 1));
    let (sent, first) = (all_whole(&sent), first_sound(&summary));
    for n in first / SLOT..(first + light.len()) / SLOT {
        // A burst that comes twice: a slot of silence.
        let twice = [&sent[..=n], &sent[n..]].concat();
        let mut got = play(&twice);
        got.drain((n + 1) * SLOT..(n + 2) * SLOT);
        check(&got[first..], 0, &sent);
        // A damaged one: two errors.
        let mut damaged = sent.clone();
        let Came::Whole(burst) = damaged[n].clone() else { unreachable!() };
        damaged[n] = Came::Damaged(burst);
        check(&play(&damaged)[first..], 0, &damaged);
    }
}

/// A frame cut for the dates of a link keeps the end of its ramp, and silence the gain.
#[test]
fn a_link_changes_no_gain() {
    for words in [LIGHT, ON_UNITS] {
        let (sent, summary) = epoch(&stream_of(words, true), Settings::new(USUAL, 1));
        let bursts = all_whole(&sent);
        let mut bridge = new_bridge(true);
        assert!(bridge.set_drc_mode("standard/line".into()));
        let results = play_bursts(&mut bridge, &bursts);
        let frames: Vec<_> = results.into_iter().flat_map(|result| result.frames).collect();
        let got = heard(&frames);
        // Nothing is given before the configuration is whole.
        let begin = first_sound(&summary) - (sent.len() * SLOT - got.len());
        let law = law(words, 6 * UNIT);
        same(&got[begin..][..law.len()], &law);
        let last = *law.last().unwrap();
        assert!(got.len() > begin + law.len(), "silence follows");
        assert!(got[begin + law.len()..].iter().all(|gain| (gain - last).abs() < 1e-6));
    }
}

/// It has a place of its own, in the units.
#[test]
fn a_block_in_the_file_is_refused() {
    let path = concat!(env!("CARGO_MANIFEST_DIR"), "/../vectors/v1/refused/gains-in-file.opy");
    let result = push(&mut new_bridge(false), &std::fs::read(path).unwrap());
    assert!(result.error_message.contains("type 16"), "{}", result.error_message);
}

/// The ramp under way goes on over what is lost, then holds.
#[test]
fn a_lost_unit_keeps_the_gain() {
    let file = stream(true);
    let (header, units) = header_and_units(&file);
    // Nothing but the end of a ramp in unit 3, and two events in unit 2.
    let data = [header, units[0], units[1], units[2], units[4], units[5]].concat();
    same(&heard(&play_as("standard/line", &data)), &law(LIGHT, 6 * UNIT));
    let data = [header, units[0], units[1], units[3], units[4], units[5]].concat();
    let mut expected = law(LIGHT, 6 * UNIT);
    let (first, _) = LIGHT.split_at(2);
    expected[2048..3072].copy_from_slice(&law(first, 3072)[2048..]);
    same(&heard(&play_as("standard/line", &data)), &expected);
}
