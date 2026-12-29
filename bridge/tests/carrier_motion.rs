// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright 2026 The OPY format authors

//! Bursts of IEC 61937: the objects are where they should be, whatever is lost.

mod common;

use bridge_api::RPushResult;
use common::bursts::*;
use common::format::writer::*;
use common::format::*;
use common::*;
use opy_carrier::{Carrier, Settings};
use opy_decoder::{Codes, Event as Move, GainCode, Grid, System};

/// Events up to `apart` samples from each other. If `apart` is that of a slot, they
/// are on the bounds of slots.
fn scene(random: &mut Random, total: usize, apart: usize) -> Scene {
    let grid = Grid {
        system: [System::Cartesian, System::Polar][random.below(2) as usize],
        position: [60, 60, 60],
        size: 31,
        gain: 1,
        scalar: 10,
    };
    let mut events = Vec::new();
    for _ in 0..3 {
        let (mut time, mut own) = (0, Vec::new());
        while time < total {
            let position = [0; 3].map(|_| random.below(15) as i64);
            let gain = (random.below(3) == 0).then(|| GainCode::Level(-(random.below(20) as i64)));
            let codes = Codes { position: Some(position), gain, ..Codes::default() };
            own.push((
                time,
                Move { time, ramp: random.pick(&[0, 700, 4660, 5000, 9600]) as u32, codes },
            ));
            time += match apart {
                SLOT => SLOT * (1 + random.below(6) as usize),
                _ => 1 + random.below(apart as u64) as usize,
            };
        }
        events.push(own);
    }
    Scene { grid, total, events, curves: vec![] }
}

/// By object, where a host has it at each sample from the start of the first
/// slot, and its gain. `None` while nothing is known.
fn follow(results: &[RPushResult], moves_on: bool) -> Vec<Vec<Option<(Point, i8)>>> {
    let mut followers = vec![Follower::default(); 3];
    let (mut gains, mut declared) = ([0; 3], false);
    let mut trace = vec![Vec::new(); 3];
    let mut now = 0;
    for result in results {
        if result.frames.is_empty() {
            // The silence that the host makes itself: its ramps may stop.
            for (follower, trace) in followers.iter_mut().zip(&mut trace) {
                if moves_on {
                    for t in now..now + SLOT as u64 {
                        follower.step(t);
                    }
                } else {
                    follower.begin += SLOT as u64;
                    follower.waiting.iter_mut().for_each(|e| e.sample_pos += SLOT as u64);
                }
                trace.extend([None; SLOT]);
            }
            now += SLOT as u64;
        }
        for frame in &result.frames {
            if frame.is_new_segment {
                (followers, declared) = (vec![Follower::default(); 3], false);
            }
            for metadata in &frame.metadata {
                declared |= metadata.object_channels.len() == 3;
                assert!(declared);
                let mut told = [false; 3];
                for event in &metadata.events {
                    let mut event = event.clone();
                    // At most one sample after the frame.
                    let last = metadata.sample_pos + u64::from(frame.sample_count);
                    assert!((metadata.sample_pos..=last).contains(&event.sample_pos));
                    event.sample_pos = event.sample_pos - metadata.sample_pos + now;
                    let id = event.id as usize;
                    (gains[id], told[id]) = (event.gain_db, true);
                    followers[id].take(&event, now);
                }
                assert_eq!(told, [true; 3]);
            }
            for t in now..now + u64::from(frame.sample_count) {
                for (id, trace) in trace.iter_mut().enumerate() {
                    trace.push(declared.then(|| (followers[id].step(t).0, gains[id])));
                }
            }
            now += u64::from(frame.sample_count);
        }
    }
    // The host was never given more than it can hold.
    assert!(followers.iter().all(|follower| follower.early == 0));
    trace
}

/// The objects are where they are when the same units play without a carrier:
/// whole, after lost and damaged bursts, and after a seek into a unit.
#[test]
fn objects_keep_their_course() {
    let mut random = Random(7);
    let mut compared = 0;
    for round in 0..72 {
        let total = 20_000;
        let scene = scene(&mut random, total, [6000, SLOT, 90][round / 24]);
        let bytes = scene.write([700, 3000, 9600][round % 3]);
        // A ramp may start a sample late, and arcs are cut elsewhere into pieces
        // that are up to 0.01 away from them.
        let slack = if scene.grid.system == System::Polar { 0.03 } else { 0.002 };
        let unit = head_of(&bytes).unit_size;
        let raw = push(&mut new_bridge(true), &bytes);
        let raw = follow(&[raw], true);
        let start = random.below(total as u64) as usize;
        let narrow = Carrier { rate: 48_000, channels: 2 };
        let settings = match round % 4 {
            3 => Settings {
                start: ((start / unit) as u64, (start % unit) as u32),
                ..Settings::new(narrow, 1)
            },
            _ => Settings::new(narrow, 1),
        };
        let start = settings.start.0 as usize * unit + settings.start.1 as usize;
        let (sent, summary) = epoch(&bytes, settings);
        let at = first_sound(&summary);
        let mut bursts = all_whole(&sent);
        if round % 4 != 0 {
            let damaged = random.below(3) == 0;
            for _ in 0..3 {
                let n = 6 + random.below(sent.len() as u64 - 6) as usize;
                bursts[n] = if damaged { Came::Damaged(sent[n].clone()) } else { Came::Not };
            }
        }
        let results = play_bursts(&mut new_bridge(false), &bursts);
        let units = arrived(&bursts);
        for moves_on in [false, true] {
            let trace = follow(&results, moves_on);
            for (raw, trace) in raw.iter().zip(&trace) {
                for t in units.iter().cloned().flatten().filter(|&t| t >= start) {
                    // What was not given was not heard.
                    let Some((place, gain)) = trace[at + t - start] else { continue };
                    let (expected, wanted) = raw[t].unwrap();
                    let far = (0..3).map(|i| (place[i] - expected[i]).abs()).fold(0.0, f64::max);
                    assert!(far < slack, "round {round}, sample {t}: {place:?}, {expected:?}");
                    assert_eq!(gain, wanted, "round {round}, sample {t}");
                    compared += 1;
                }
            }
        }
    }
    assert!(compared > 2_000_000, "{compared}");
}

/// Three objects on the way from one place to another, then at rest.
fn one_ramp(time: usize, ramp: u32, total: usize) -> Scene {
    let mut scene = scene(&mut Random(1), total, total);
    scene.grid.system = System::Cartesian;
    let event = |time, ramp, position| {
        (time, Move { time, ramp, codes: Codes { position: Some(position), ..Codes::default() } })
    };
    scene.events = vec![vec![event(0, 0, [0; 3]), event(time, ramp, [14, 9, 5])]; 3];
    scene
}

/// A burst that is missing while a lost unit is silent, where nothing is passed
/// over: a host whose ramps stopped meanwhile hears it all the same.
#[test]
fn objects_arrive_after_a_loss_in_silence() {
    let bytes = one_ramp(4700, 4660, 14_400).write(4800);
    let raw = follow(&[push(&mut new_bridge(true), &bytes)], true);
    // Everything is sent before the first sound.
    let (sent, summary) =
        epoch(&bytes, Settings { delay: Some(30_000), ..Settings::new(USUAL, 1) });
    let at = first_sound(&summary);
    let mut lost = 0;
    for damaged in 5..at / SLOT {
        let mut bursts = all_whole(&sent);
        bursts[damaged] = Came::Damaged(sent[damaged].clone());
        if arrived(&bursts) != [0..4800, 9600..14_400] {
            continue;
        }
        lost += 1;
        for missing in (at + 4800) / SLOT..(at + 9600) / SLOT {
            let mut bursts = bursts.clone();
            bursts[missing] = Came::Not;
            let trace = follow(&play_bursts(&mut new_bridge(false), &bursts), false);
            for t in 9600..14_400 {
                let (place, expected) = (trace[0][at + t].unwrap().0, raw[0][t].unwrap().0);
                assert!(
                    distance(&place, &expected) < 1e-3,
                    "{missing}, sample {t}: {place:?}, {expected:?}"
                );
            }
        }
    }
    assert!(lost > 0);
}

/// As many events in a frame as the host can hold, right after a missing burst: what
/// is told again must not push one of them out before its time.
#[test]
fn what_is_told_again_leaves_room() {
    let mut scene = one_ramp(0, 0, 9600);
    for (time, own) in (0..9600).step_by(SLOT).map(|slot| (slot, 1..=6)) {
        for n in own {
            let position = Some([n, 14 - n, (time / SLOT) as i64]);
            let codes = Codes { position, ..Codes::default() };
            let time = time + 10 * n as usize;
            scene
                .events
                .iter_mut()
                .for_each(|events| events.push((time, Move { time, ramp: 2000, codes })));
        }
    }
    let bytes = scene.write(SLOT);
    let raw = follow(&[push(&mut new_bridge(true), &bytes)], true);
    let (sent, summary) =
        epoch(&bytes, Settings { delay: Some(14_400), ..Settings::new(USUAL, 1) });
    let at = first_sound(&summary);
    for missing in at / SLOT..at / SLOT + 9 {
        let mut bursts = all_whole(&sent);
        bursts[missing] = Came::Not;
        // It verifies that no event starts early.
        let trace = follow(&play_bursts(&mut new_bridge(true), &bursts), false);
        for t in (0..9600).filter(|&t| trace[0][at + t].is_some()) {
            let (place, expected) = (trace[0][at + t].unwrap().0, raw[0][t].unwrap().0);
            assert!(
                distance(&place, &expected) < 1e-3,
                "{missing}, sample {t}: {place:?}, {expected:?}"
            );
        }
    }
}

/// An epoch that goes on right where the units of the last one ended is a new one
/// all the same: the host has forgotten the objects.
#[test]
fn an_epoch_that_goes_on_declares_again() {
    let bytes = one_ramp(4700, 4660, 14_400).write(4800);
    let (sent, _) = epoch(&bytes, Settings::new(USUAL, 1));
    let mut joined = 0;
    for cut in 6..sent.len() {
        let before = all_whole(&sent[..cut]);
        let units = arrived(&before).len();
        if units == 0 || units == 3 {
            continue;
        }
        joined += 1;
        let settings = Settings { start: (units as u64, 0), ..Settings::new(USUAL, 2) };
        let (after, _) = epoch(&bytes, settings);
        let results = play_bursts(&mut new_bridge(true), &[before, all_whole(&after)].concat());
        // It verifies that the objects are declared before anything is said of them.
        follow(&results, true);
        let frames: Vec<_> = results.iter().flat_map(|result| &result.frames).collect();
        let segment = frames.iter().position(|frame| frame.is_new_segment);
        let after = &frames[segment.unwrap()..];
        assert!(after.iter().any(|frame| !frame.metadata.is_empty()), "{cut}");
    }
    assert!(joined > 1);
}

/// In strict mode the host drops the sound that comes with an error, and what it
/// said: it is said again.
#[test]
fn what_the_host_drops_is_told_again() {
    let bytes = scene(&mut Random(3), 20_000, 6000).write(3000);
    let raw = follow(&[push(&mut new_bridge(true), &bytes)], true);
    let (sent, summary) = epoch(&bytes, Settings::new(USUAL, 1));
    let at = first_sound(&summary);
    // The first sound, where the objects are declared.
    let mut bursts = all_whole(&sent);
    let first = at / SLOT;
    bursts[first] = Came::Damaged(sent[first].clone());
    let mut results = play_bursts(&mut new_bridge(true), &bursts);
    assert!(!results[first].error_message.is_empty());
    let dropped = results.iter_mut().filter(|result| !result.error_message.is_empty());
    dropped.for_each(|result| result.frames.clear());
    let trace = follow(&results, false);
    let units = arrived(&bursts);
    for (raw, trace) in raw.iter().zip(&trace) {
        for t in units.iter().cloned().flatten() {
            let Some((place, _)) = trace[at + t] else {
                assert!(results[(at + t) / SLOT].frames.is_empty());
                continue;
            };
            let expected = raw[t].unwrap().0;
            assert!((0..3).all(|i| (place[i] - expected[i]).abs() < 0.02), "sample {t}");
        }
    }
}

/// A file whose PROGRAMME is another one.
fn described_by(bytes: &[u8], programme: &[u8]) -> Vec<u8> {
    let cuts = cuts(bytes);
    [&bytes[..cuts[1]], &block(2, programme), &bytes[cuts[2]..]].concat()
}

/// Names, and gains of fixed channels and objects, after any burst that is missing.
#[test]
fn names_and_gains_are_told_again() {
    let scene = scene(&mut Random(21), 12_000, 1500);
    let object = |name: &str| {
        let mut out = vec![1, 0];
        put_str(&mut out, name);
        out
    };
    let mut left = vec![0, 0, 0, 0, 1];
    put_sv(&mut left, -3000);
    put_sv(&mut left, 1000);
    let mut programme = vec![0, 0, 0, 0, 1];
    programme.extend(sized(&grid_bytes(&scene.grid)));
    for element in [object("Bird"), left, object("Cat")] {
        programme.extend(sized(&element));
    }
    programme.extend([0, 0, 0]);
    let bytes = described_by(&scene.write(3000), &programme);
    // By sample, the names and the gains by channel that a host has.
    let told = |results: &[RPushResult]| {
        let (mut names, mut gains) = (Vec::new(), vec![None; 3]);
        let mut trace = Vec::new();
        for result in results {
            if result.frames.is_empty() {
                trace.extend(vec![None; SLOT]);
            }
            for frame in &result.frames {
                for metadata in &frame.metadata {
                    let updates = metadata.name_updates.iter();
                    names.extend(updates.map(|update| (update.id, update.name.to_string())));
                    for gain in &metadata.channel_gains {
                        gains[gain.channel as usize] = Some(gain.gain_db);
                    }
                }
                names.sort();
                names.dedup();
                let now = Some((names.clone(), gains.clone()));
                trace.extend(vec![now; frame.sample_count as usize]);
            }
        }
        trace
    };
    let raw = told(&[push(&mut new_bridge(true), &bytes)]);
    assert_eq!(raw[0].as_ref().unwrap().0, [(0, "Bird".into()), (2, "Cat".into())]);
    let (sent, summary) = epoch(&bytes, Settings::new(USUAL, 1));
    let at = first_sound(&summary);
    let mut changes = 0;
    for missing in 6..sent.len() {
        let mut bursts = all_whole(&sent);
        bursts[missing] = Came::Not;
        let trace = told(&play_bursts(&mut new_bridge(true), &bursts));
        for t in arrived(&bursts).into_iter().flatten() {
            if trace[at + t].is_some() {
                assert!(trace[at + t] == raw[t], "burst {missing}, sample {t}");
                changes += usize::from(t > 0 && raw[t] != raw[t - 1]);
            }
        }
    }
    assert!(changes > 50, "{changes}");
}

#[test]
fn hostile_bursts_that_move_do_no_harm() {
    let mut random = Random(12);
    let mut sources = Vec::new();
    for (number, unit) in [(1, 1000), (2, 3000)] {
        let bytes = scene(&mut random, 9000, 900).write(unit);
        let settings = Settings { flush: number == 2, ..Settings::new(USUAL, number) };
        sources.push(epoch(&bytes, settings).0);
    }
    play_hostile(&sources, &mut random);
}

/// A slot of sound that is too many, or missing without a trace: the rest of a unit
/// comes a slot late, and the objects with it.
#[test]
fn objects_stay_with_a_sound_that_is_late() {
    let bytes = one_ramp(4700, 9600, 19_200).write(19_200);
    let raw = follow(&[push(&mut new_bridge(true), &bytes)], true);
    let delay = Some(30_000);
    let (sent, summary) = epoch(&bytes, Settings { delay, ..Settings::new(USUAL, 1) });
    let at = first_sound(&summary);
    let n = (at + 6000) / SLOT;
    // A damaged burst that is none of the epoch.
    let mut too_many = all_whole(&sent);
    too_many.insert(n, Came::Damaged(sent[n].clone()));
    // The last burst of an epoch is missing before another one.
    let mut cut = [&all_whole(&sent)[..n], &[Came::Not]].concat();
    cut.extend(all_whole(
        &epoch(&vector("plain"), Settings { delay, ..Settings::new(USUAL, 2) }).0,
    ));
    for bursts in [too_many, cut] {
        let trace = follow(&play_bursts(&mut new_bridge(false), &bursts), true);
        for t in (n + 2) * SLOT..at + SLOT + 19_200 {
            let (place, expected) = (trace[0][t].unwrap().0, raw[0][t - at - SLOT].unwrap().0);
            assert!(distance(&place, &expected) < 1e-3, "{t}: {place:?}, {expected:?}");
        }
    }
}

/// The objects of a file are forgotten with it.
#[test]
fn the_next_file_has_no_objects_of_the_last() {
    let (first, _) = epoch(&one_ramp(4700, 4660, 14_400).write(4800), Settings::new(USUAL, 1));
    let (second, summary) = epoch(&vector("plain"), Settings::new(USUAL, 2));
    let mut bursts = [all_whole(&first), all_whole(&second)].concat();
    bursts[first.len() + first_sound(&summary) / SLOT + 3] = Came::Not;
    let results = play_bursts(&mut new_bridge(true), &bursts);
    let mut frames = results.iter().flat_map(|result| &result.frames);
    assert!(frames.any(|frame| frame.is_new_segment));
    assert!(frames.flat_map(|frame| &frame.metadata).all(|said| said.object_channels.is_empty()));
}
