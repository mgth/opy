// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright 2026 The OPY format authors

//! Bursts of IEC 61937: epochs after each other, whatever cuts them.

mod common;

use bridge_api::{RChannelLabel, RPushResult};
use common::bursts::*;
use common::format::writer::*;
use common::format::*;
use common::*;
use opy_carrier::{Carrier, Event, Header, Limits, Receiver, Settings};
use opy_decoder::{Grid, System};

/// Epochs cut anywhere, with or without FLUSH, from any sample, some of whose
/// bursts are lost: what is held keeps its time, and everything is on its date.
#[test]
fn epochs_follow_each_other() {
    let mut random = Random(5);
    let files: Vec<_> = playable().iter().map(|name| vector(name)).collect();
    let decoded: Vec<_> = files.iter().map(|bytes| decode(bytes).unwrap()).collect();
    let (mut flushed, mut trimmed, mut headless) = (0, 0, 0);
    let mut again = 0;
    for round in 0..150 {
        let (mut bursts, mut of): (Vec<Came>, Vec<usize>) = (Vec::new(), Vec::new());
        for number in 0..4 {
            let file = random.below(files.len() as u64) as usize;
            let settings = Settings {
                delay: Some(random.pick(&[9000, 14_000, 40_000])),
                lead_in: Some(random.below(3) as u32),
                start: (random.below(4), random.pick(&[0, 0, 1, 3333]) as u32),
                flush: random.below(3) == 0,
                ..Settings::new(USUAL, number)
            };
            let mut sent = all_whole(&epoch(&files[file], settings).0);
            sent.truncate(3 + random.below(sent.len() as u64) as usize);
            // The first burst, the last one, or one between them.
            let n = [0, sent.len() - 1, random.below(sent.len() as u64) as usize];
            let n = n[random.below(3) as usize];
            let Came::Whole(payload) = sent[n].clone() else { unreachable!() };
            match random.below(3) {
                0 => sent[n] = Came::Damaged(payload),
                // Nothing tells that the last ones are missing.
                1 if n < sent.len() - 1 => sent[n] = Came::Not,
                _ => {}
            }
            of.resize(of.len() + sent.len(), file);
            bursts.extend(sent);
            // An output may give its last ones again, whatever their epoch. What was
            // damaged on the way may then come whole.
            if random.below(3) == 0 {
                let end = bursts.len() - random.below(6) as usize % bursts.len();
                let from = end.saturating_sub(1 + random.below(6) as usize);
                let mut again = bursts[from..end].to_vec();
                for came in &mut again {
                    if let Came::Damaged(payload) = came {
                        *came = Came::Whole(payload.clone());
                    }
                }
                bursts.splice(end..end, again);
                of.splice(end..end, of[from..end].to_vec());
            }
        }
        // Side by side, nothing tells which came first (see above).
        let lost = |came: &Came| !matches!(came, Came::Whole(_));
        if bursts.windows(2).any(|pair| pair.iter().all(lost)) {
            continue;
        }
        let results = play_bursts(&mut new_bridge(false), &bursts);
        let total = bursts.len() * SLOT;
        let mut wanted = vec![vec![0; total + 400_000]; 5];
        let (mut receiver, mut origin, mut taken) = (Receiver::new(Limits::default()), 0, 0);
        let mut last = 0;
        for (n, came) in bursts.iter().enumerate() {
            let Came::Whole(payload) = came else { continue };
            let mut events = Vec::new();
            receiver.push(payload, &mut events);
            if events != [Event::Again] {
                last = Header::parse(payload).unwrap().0.sequence as usize;
            } else {
                again += 1;
            }
            let now = (n - last) * SLOT;
            let enters = matches!(events.first(), Some(Event::Epoch { .. }));
            if !enters && now > origin {
                // Its slot, and that of one damaged or missing since the first time.
                // What was due in that of a missing one has not been given.
                let at = (n - usize::from(matches!(bursts[n - 1], Came::Not))) * SLOT;
                for wanted in &mut wanted {
                    wanted.splice(at..at, vec![0; now - origin]);
                }
                taken += if taken > at { now - origin } else { 0 };
                origin = now;
            }
            for event in events {
                match event {
                    Event::Epoch { header } => {
                        origin = (n - header.sequence as usize) * SLOT;
                        headless += usize::from(header.sequence > 0);
                        if header.flags.flush {
                            flushed += usize::from(taken > n * SLOT);
                            wanted.iter_mut().for_each(|wanted| wanted[n * SLOT..].fill(0));
                            taken = 0;
                        }
                    }
                    Event::Unit(unit) => {
                        let first = origin as i64 + unit.due;
                        let from = (taken as i64 - first).max(unit.skip.into()) as usize;
                        trimmed += usize::from(from > unit.skip as usize);
                        for t in from..unit.count {
                            for (wanted, decoded) in wanted.iter_mut().zip(&decoded[of[n]]) {
                                wanted[(first + t as i64) as usize] =
                                    decoded[unit.start as usize + t];
                            }
                        }
                        taken = taken.max((first + unit.count as i64) as usize);
                    }
                    _ => {}
                }
            }
        }
        for (n, result) in results.iter().enumerate().filter(|(_, r)| r.frames.is_empty()) {
            assert!(result.error_message.is_empty());
            wanted.iter_mut().for_each(|wanted| wanted[n * SLOT..][..SLOT].fill(0));
        }
        wanted.iter_mut().for_each(|wanted| wanted.truncate(total));
        assert!(heard(&results, 5) == wanted, "round {round}");
    }
    assert!(flushed > 20 && trimmed > 20 && headless > 20, "{flushed}, {trimmed}, {headless}");
    assert!(again > 100, "{again}");
}

/// A burst that comes again and again, where a slot is no whole number of samples: the
/// silence is as long as its slots, to the sample, and the sound goes on as without it.
#[test]
fn repeated_bursts_do_not_drift() {
    for (sample_rate, rate, period) in [(44_100, 176_400, 882), (48_000, 44_160, 883)] {
        let bytes = vector_at("plain", sample_rate, &[]);
        let carrier = Carrier { rate, channels: 32 };
        let settings = Settings { period: Some(period), ..Settings::new(carrier, 1) };
        let (sent, _) = epoch(&bytes, settings);
        let play = |bursts: &[Vec<u8>]| {
            let mut bridge = new_bridge(true);
            let mut out = vec![Vec::new(); 5];
            for payload in bursts {
                let result = burst(&mut bridge, payload);
                assert!(result.error_message.is_empty());
                if !result.frames.is_empty() {
                    let given = samples_of(&result.frames);
                    out.iter_mut().zip(given).for_each(|(out, given)| out.extend(given));
                }
            }
            out
        };
        let whole = play(&sent);
        for last in [sent.len() / 2, sent.len() / 2 + 1, sent.len() / 2 + 2] {
            for times in [1, 2, 1000] {
                let mut bursts = sent[..=last].to_vec();
                bursts.extend(vec![sent[last].clone(); times]);
                let at = play(&sent[..=last])[0].len();
                let exact = times as u64 * u64::from(period) * sample_rate;
                let (exact, rate) = (exact as f64 / f64::from(rate), rate);
                bursts.extend_from_slice(&sent[last + 1..]);
                let got = play(&bursts);
                let more = got[0].len() - whole[0].len();
                assert!((more as f64 - exact).abs() <= 1.0, "{rate}, {last}, {times}: {more}");
                for (got, whole) in got.iter().zip(&whole) {
                    assert!(got[..at] == whole[..at] && got[at + more..] == whole[at..]);
                    assert!(got[at..at + more].iter().all(|&sample| sample == 0));
                }
            }
        }
    }
}

/// A file that ends between two frames of the carrier: the next one starts on a
/// whole frame, and nothing is put between them.
#[test]
fn joins_between_two_frames_leave_no_gap() {
    for (sample_rate, rate, period) in [
        (44_100, 48_000, None),
        (44_100, 96_000, None),
        (44_100, 192_000, None),
        (192_000, 48_000, None),
        (44_100, 48_000, Some(1217)),
        (48_000, 48_000, None),
    ] {
        let mut parts = Parts::of(&vector_at("plain", sample_rate, &[]));
        // One unit, since two of them would have to be whole frames apart. It ends
        // with the bursts of a period of 1217 frames, or not.
        parts.units.truncate(1);
        let bytes = file(
            &head_with(&parts.head, &[(TOTAL, 7000), (LARGEST_UNIT, 0)], 0),
            &[parts.units[0].write()],
        );
        let expected = decode(&bytes).unwrap();
        let (mut join, mut out) = (None, vec![Vec::new(); 5]);
        let mut bridge = new_bridge(true);
        for n in 0..6 {
            let carrier = Carrier { rate, channels: 8 };
            let settings = Settings {
                delay: Some(12_000),
                drain: n == 5,
                join,
                period,
                ..Settings::new(carrier, n)
            };
            let (sent, summary) = epoch(&bytes, settings);
            join = Some(summary.join());
            for payload in &sent {
                let result = burst(&mut bridge, payload);
                assert_eq!(result.error_message.as_str(), "");
                if !result.frames.is_empty() {
                    let given = samples_of(&result.frames);
                    out.iter_mut().zip(given).for_each(|(out, given)| out.extend(given));
                }
            }
        }
        // One that is no join is on its dates again.
        let (sent, summary) =
            epoch(&bytes, Settings { period, ..Settings::new(Carrier { rate, channels: 8 }, 6) });
        let (mut time, mut sound) = (0, None);
        for payload in &sent {
            let given = samples_of(&burst(&mut bridge, payload).frames);
            let first = given[0].iter().position(|&sample| sample != 0);
            sound = sound.or(first.map(|first| time + first));
            time += given[0].len();
        }
        let lead = (u64::from(rate) / 10).div_ceil(summary.period.into());
        let due = lead * u64::from(summary.period) + summary.delay;
        let due = (due * sample_rate).div_ceil(rate.into()) as usize;
        let first = |samples: &Samples| samples[0].iter().position(|&sample| sample != 0).unwrap();
        let at = first(&out) - first(&expected);
        let six: Samples = expected.iter().map(|samples| samples.repeat(6)).collect();
        assert!(out == placed(&six, at, out[0].len()), "{sample_rate}, {rate}");
        assert!(sound.unwrap().abs_diff(due + first(&expected)) <= 1, "{sample_rate}, {rate}");
    }
}

/// A date that is not possible, or a unit that is malformed, costs its unit, even the
/// first one, and moves no other.
#[test]
fn wrong_units_move_nothing() {
    let bytes = vector("filters");
    let expected = decode(&bytes).unwrap();
    let (sent, summary) = epoch(&bytes, Settings::new(USUAL, 1));
    let at = first_sound(&summary);
    let mut lost = [0; 6];
    for n in 0..sent.len() {
        let (header, data) = Header::parse(&sent[n]).unwrap();
        for (wrong, lost) in lost.iter_mut().enumerate() {
            let mut payload = sent[n][..sent[n].len() - 2].to_vec();
            let due: [i32; 5] = [0, -1, i32::MIN, i32::MAX, 4 * 48_000 + 1];
            match due.get(wrong) {
                Some(due) if header.flags.unit => {
                    payload[24..28].copy_from_slice(&due.to_le_bytes())
                }
                None if !data.is_empty() => {
                    let last = payload.len() - 1;
                    payload[last] ^= 0x10;
                }
                _ => continue,
            }
            let mut bursts = all_whole(&sent);
            bursts[n] = Came::Whole(sealed(payload));
            let units = arrived(&bursts);
            *lost += usize::from(!units.contains(&(0..7000)) && !units.is_empty());
            let mut wanted = vec![vec![0; sent.len() * SLOT]; 5];
            for (wanted, expected) in wanted.iter_mut().zip(&expected) {
                units.iter().cloned().flatten().for_each(|t| wanted[at + t] = expected[t]);
            }
            let results = play_bursts(&mut new_bridge(false), &bursts);
            assert!(heard(&results, 5) == wanted, "burst {n}, {wrong}");
        }
    }
    assert!(lost.iter().all(|&lost| lost > 0), "{lost:?}");
}

/// As many units in a second as the level allows, then missing bursts, repeated ones,
/// and epochs that start anywhere: none of that makes a stream go beyond its level.
#[test]
fn a_loss_does_not_exceed_the_level() {
    const UNIT: u64 = 2400;
    let silent = [audio(0, &[]), audio(1, &[])];
    let units: Vec<_> = (0..60).map(|n| unit(n, n * UNIT, UNIT, 0, &silent)).collect();
    let mut head = head_payload(0, UNIT, 64, 60 * UNIT, 2);
    head.push(1);
    let bytes = file(&head, &units);
    let mut random = Random(8);
    let mut lost = 0;
    for _ in 0..20 {
        let mut bridge = new_bridge(true);
        for number in 0..6 {
            let start = (random.below(60), random.below(UNIT) as u32);
            let flush = random.below(2) == 0;
            let (sent, _) =
                epoch(&bytes, Settings { start, flush, ..Settings::new(USUAL, number) });
            let from = random.below(sent.len() as u64) as usize / 2;
            let to = from + random.below((sent.len() - from) as u64) as usize + 1;
            for payload in &sent[from..to] {
                let times = random.pick(&[0, 1, 1, 1, 1, 1, 1, 2]);
                for _ in 0..times {
                    let error = burst(&mut bridge, payload).error_message;
                    assert!(!error.contains("level"), "{error}");
                    lost += usize::from(error.contains("missing"));
                }
            }
        }
    }
    assert!(lost > 100, "{lost}");
}

/// Two presentations that look the same: the loudness may differ, and a host takes
/// it once for a segment.
#[test]
fn a_presentation_that_looks_the_same_is_another() {
    let presentation = |elements: &[u8], loudness: i64| {
        let mut out = vec![0, 0, elements.len() as u8];
        out.extend(elements);
        out.extend([1, 1]);
        put_sv(&mut out, loudness);
        out
    };
    let mut payload = programme();
    payload.truncate(payload.len() - 2);
    payload.push(2);
    payload.extend(sized(&presentation(&[1, 2], -3100)));
    payload.extend(sized(&presentation(&[3, 4], -1700)));
    payload.push(0);
    let bytes = vector_at("plain", 48_000, &[block(2, &payload)]);
    let (sent, summary) = epoch(&bytes, Settings::new(USUAL, 1));
    let cut = first_sound(&summary) / SLOT;
    let mut bridge = new_bridge(true);
    play_bursts(&mut bridge, &all_whole(&sent[..cut]));
    assert!(bridge.configure("presentation".into(), "1".into()));
    let (mut level, mut segments) = (-31, 0);
    for payload in &sent[cut..] {
        for frame in burst(&mut bridge, payload).frames {
            if frame.is_new_segment {
                (level, segments) = (-17, segments + 1);
            }
            assert!(frame.dialogue_level.into_option().is_none_or(|said| said == level));
        }
    }
    assert_eq!(segments, 1);
}

/// In strict mode, a host that drops the frame that starts a segment is told of the
/// segment with the next one.
#[test]
fn a_segment_that_was_dropped_starts_again() {
    let (first, _) = epoch(&vector("plain"), Settings::new(USUAL, 1));
    let (second, _) = epoch(&vector("filters"), Settings::new(USUAL, 2));
    let mut bursts = [all_whole(&first), all_whole(&second)].concat();
    let starts = |results: &[RPushResult]| {
        let starts = |result: &RPushResult| result.frames.iter().any(|frame| frame.is_new_segment);
        (0..results.len()).filter(|&n| starts(&results[n])).collect::<Vec<_>>()
    };
    let slot = starts(&play_bursts(&mut new_bridge(true), &bursts))[0];
    let Came::Whole(payload) = bursts[slot].clone() else { unreachable!() };
    bursts[slot] = Came::Damaged(payload);
    let results = play_bursts(&mut new_bridge(true), &bursts);
    // The burst that tells of the lost unit comes with an error too.
    let kept = (slot..).find(|&n| results[n].error_message.is_empty()).unwrap();
    assert!(kept > slot);
    assert_eq!(starts(&results), (slot..=kept).collect::<Vec<_>>());
}

/// A presentation chosen while it plays: from the next unit decoded on.
#[test]
fn a_presentation_may_change() {
    let presentation = |elements: &[u8]| {
        let mut out = vec![0, 0, elements.len() as u8];
        out.extend(elements);
        out.push(0);
        out
    };
    let mut payload = programme();
    // The presentations are before the sources.
    payload.truncate(payload.len() - 2);
    payload.push(2);
    payload.extend(sized(&presentation(&[0, 1, 2, 3, 4])));
    payload.extend(sized(&presentation(&[1, 0])));
    payload.push(0);
    let bytes = vector_at("plain", 48_000, &[block(2, &payload)]);
    let expected = decode(&bytes).unwrap();
    let (sent, summary) = epoch(&bytes, Settings::new(USUAL, 1));
    let at = first_sound(&summary);
    let mut bridge = new_bridge(true);
    let cut = at / SLOT;
    play_bursts(&mut bridge, &all_whole(&sent[..cut]));
    assert!(bridge.configure("presentation".into(), "1".into()));
    let units = arrived(&all_whole(&sent[..cut])).len();
    let mut time = cut * SLOT;
    for payload in &sent[cut..] {
        let result = burst(&mut bridge, payload);
        assert!(result.error_message.is_empty() && !result.frames.is_empty());
        for frame in result.frames {
            let new = time >= at + units * 7000;
            assert_eq!(frame.channel_count, if new { 2 } else { 5 });
            assert_eq!(frame.is_new_segment, time == at + units * 7000);
            for (n, row) in frame.pcm.chunks(frame.channel_count as usize).enumerate() {
                let t = (time + n).wrapping_sub(at);
                let value = expected[0].get(t).copied().unwrap_or(0);
                assert_eq!(row[0], value);
            }
            time += frame.sample_count as usize;
        }
    }
    assert!((1..5).contains(&units));
}

/// The level bounds the PROGRAMME of its own epoch.
#[test]
fn a_level_bounds_its_own_configuration() {
    let bytes = vector("plain");
    let parts = Parts::of(&bytes);
    let units: Vec<_> = parts.units.iter().map(UnitParts::write).collect();
    let mut large = programme();
    // The name of the tool.
    large.remove(0);
    let mut name = Vec::new();
    put_str(&mut name, &"x".repeat(70_000));
    let large = [name, large].concat();
    let written = |level, programme: &[Vec<u8>]| {
        let head = head_with(&parts.head, &[(LARGEST_UNIT, 0)], level);
        file(&head, &[programme, &units].concat())
    };
    // The large one, without a level, says nothing of the next.
    let mut bridge = new_bridge(true);
    for (n, file) in [written(0, &[block(2, &large)]), written(1, &[])].into_iter().enumerate() {
        let (sent, _) = epoch(&file, Settings { flush: true, ..Settings::new(USUAL, n as u32) });
        let results = play_bursts(&mut bridge, &all_whole(&sent));
        assert!(results.iter().all(|result| result.error_message.is_empty()));
        assert!(samples_of(results.iter().flat_map(|r| &r.frames))[0].iter().any(|&s| s != 0));
    }
    // A sender refuses this one, so the bursts are made here.
    let refused = file(&head_with(&parts.head, &[(LARGEST_UNIT, 0)], 1), &[block(2, &large)]);
    let pieces: Vec<&[u8]> = refused[4..].chunks(15_000).collect();
    let mut bridge = new_bridge(true);
    for (n, piece) in pieces.iter().enumerate() {
        let first = if n == 0 { 0 } else { 0xFFFF };
        // The flag 2: there is a PROGRAMME.
        let payload = sealed([header(9, n as u32, first, 2), piece.to_vec()].concat());
        let result = burst(&mut bridge, &payload);
        assert_eq!(!result.error_message.is_empty(), n == pieces.len() - 1);
    }
}

/// A defect under a right check is no damage: it stops the stream (section 11 of
/// BITSTREAM.md), but not what came before it, nor the next epoch.
#[test]
fn a_defect_stops_the_stream() {
    let bytes = vector("plain");
    let expected = decode(&bytes).unwrap();
    let parts = Parts::of(&bytes);
    let blocks: Vec<Vec<u8>> = parts.units.iter().map(UnitParts::write).collect();
    for wrong in 0..blocks.len() {
        let mut blocks = blocks.clone();
        let UnitParts { index, start, count, phase, audio: ref coded } = parts.units[wrong];
        let mut inside: Vec<_> = coded.iter().map(|(e, data)| audio(*e, data)).collect();
        // A sender does not decode: it takes sound whose first part goes beyond its end.
        let longest = (0..coded.len()).max_by_key(|&n| coded[n].1.len()).unwrap();
        let (element, data) = &coded[longest];
        inside[longest] = audio(*element, &[&[0xFF, 0xFF, 0x7F], &data[..data.len() / 2]].concat());
        blocks[wrong] = unit(index, start, count, phase, &inside);
        let head = head_with(&parts.head, &[(LARGEST_UNIT, 0)], 0);
        let (sent, summary) = epoch(&file(&head, &blocks), Settings::new(USUAL, 1));
        let at = first_sound(&summary);
        let total = sent.len() * SLOT;
        let mut wanted = placed(&expected, at, total);
        let from = at + start as usize;
        wanted.iter_mut().for_each(|wanted| wanted[from..].fill(0));
        for strict in [false, true] {
            let mut bridge = new_bridge(strict);
            let results = play_bursts(&mut bridge, &all_whole(&sent));
            assert!(heard(&results, 5) == wanted, "unit {wrong}");
            // It is told as long as it lasts, to the hosts that do not drop the
            // sound for it.
            let told: Vec<_> = results.iter().map(|r| !r.error_message.is_empty()).collect();
            let first = told.iter().position(|&told| told).unwrap_or(sent.len());
            assert_eq!(first < sent.len(), strict);
            assert!(told[first..].iter().all(|&told| told));
            // The next epoch plays.
            let (next, second) = epoch(&bytes, Settings { flush: true, ..Settings::new(USUAL, 2) });
            let results = play_bursts(&mut bridge, &all_whole(&next));
            assert!(results.iter().all(|result| result.error_message.is_empty()));
            assert!(
                heard(&results, 5) == placed(&expected, first_sound(&second), next.len() * SLOT)
            );
        }
    }
}

/// What waits is bounded. A unit past that is refused, and no other; a seek makes
/// room again.
#[test]
fn what_waits_is_bounded() {
    // Silence: half a second of 255 elements at 96 kHz is 2^23.5 samples.
    const UNIT: u64 = 48_000;
    let silent: Vec<_> = (0..255).map(|element| audio(element, &[])).collect();
    let units: Vec<_> = (0..7).map(|n| unit(n, n * UNIT, UNIT, 0, &silent)).collect();
    let head = head_with(&head_payload(0, UNIT, 64, 7 * UNIT, 255), &[(2, 96_000)], 0);
    let bytes = file(&head, &units);
    let mut bridge = new_bridge(true);
    for number in 0..2 {
        let delay = Some(4 * 48_000);
        let settings = Settings { delay, flush: true, ..Settings::new(USUAL, number) };
        let (sent, _) = epoch(&bytes, settings);
        // All of them come before the first is due.
        let mut errors = 0;
        for payload in &sent[..180] {
            errors += usize::from(!burst(&mut bridge, payload).error_message.is_empty());
        }
        assert_eq!(errors, 2);
    }
    // What has been played makes room too.
    let (sent, _) = epoch(&bytes, Settings { flush: true, ..Settings::new(USUAL, 2) });
    for payload in &sent {
        assert_eq!(burst(&mut bridge, payload).error_message.as_str(), "");
    }
}

/// A file after another one that has been played to its end.
#[test]
fn a_next_file_starts_anew() {
    let (one, two) = (vector("plain"), vector("filters"));
    let expected = decode(&one).unwrap();
    let (first, a) = epoch(&one, Settings::new(USUAL, 1));
    let (second, b) = epoch(&two, Settings::new(USUAL, 2));
    let bursts = [all_whole(&first), all_whole(&second)].concat();
    let results = play_bursts(&mut new_bridge(true), &bursts);
    let total = bursts.len() * SLOT;
    let mut wanted = placed(&expected, first_sound(&a), total);
    let more = placed(&expected, first.len() * SLOT + first_sound(&b), total);
    for (wanted, more) in wanted.iter_mut().flatten().zip(more.into_iter().flatten()) {
        *wanted += more;
    }
    assert!(heard(&results, 5) == wanted);
}

/// Files that follow each other without a gap: the slot of the join has the end
/// of one and the start of the other, each described by its own.
#[test]
fn joins_leave_no_gap() {
    let objects = Grid { system: System::Cartesian, position: [1; 3], size: 1, gain: 1, scalar: 1 };
    let files = [
        vector_at("plain", 48_000, &[block(2, &programme())]),
        vector_at("filters", 48_000, &[block(2, &programme_bytes(&objects, 5))]),
        vector("plain"),
        vector("plain"),
    ];
    let expected = decode(&files[0]).unwrap();
    let (mut bursts, mut join) = (Vec::new(), None);
    let mut at = None;
    for (n, file) in files.iter().enumerate() {
        let settings = Settings {
            delay: Some(20_000),
            drain: n == files.len() - 1,
            join,
            ..Settings::new(USUAL, n as u32)
        };
        let (sent, summary) = epoch(file, settings);
        at.get_or_insert(first_sound(&summary));
        join = Some(summary.join());
        bursts.extend(all_whole(&sent));
    }
    let at = at.unwrap();
    let mut bridge = new_bridge(true);
    let (mut time, mut segments, mut out) = (0, Vec::new(), vec![Vec::new(); 5]);
    for came in &bursts {
        let result = &play_bursts(&mut bridge, std::slice::from_ref(came))[0];
        assert_eq!(result.error_message.as_str(), "");
        if result.frames.is_empty() {
            time += SLOT;
            out.iter_mut().for_each(|out: &mut Vec<i32>| out.resize(time, 0));
            continue;
        }
        for frame in &result.frames {
            if frame.is_new_segment {
                segments.push(time);
            }
            time += frame.sample_count as usize;
        }
        out.iter_mut().zip(samples_of(&result.frames)).for_each(|(out, more)| out.extend(more));
        // What the bridge says goes with the last frame.
        let last = &result.frames[result.frames.len() - 1];
        let file = (time - 1).saturating_sub(at) / 30_000;
        let labels = |label| last.channel_labels.iter().filter(|&&l| l == label).count();
        let (left, object) = (labels(RChannelLabel::L), labels(RChannelLabel::Object));
        let expected = [(1, 0), (0, 5), (0, 0), (0, 0)][file.min(3)];
        assert_eq!((left, object), expected);
        assert_eq!(bridge.fixed_channel_poses().len(), left);
        assert_eq!(bridge.has_objects(), object > 0);
    }
    assert_eq!(segments, [at + 30_000, at + 60_000, at + 90_000]);
    let four: Samples = expected.iter().map(|samples| samples.repeat(4)).collect();
    assert!(out == placed(&four, at, time));
}

/// What a host asks for is what it was given last, by whichever way. After a reset,
/// nothing is left of the carrier.
#[test]
fn a_bridge_forgets_the_carrier() {
    let bytes = vector_at("plain", 48_000, &[block(2, &programme())]);
    let expected = decode(&bytes).unwrap();
    let (sent, summary) = epoch(&bytes, Settings::new(USUAL, 1));
    let cut = first_sound(&summary) / SLOT + 2;
    let mut bridge = new_bridge(true);
    for payload in &sent {
        let given = !burst(&mut bridge, payload).frames.is_empty();
        assert_eq!((bridge.is_ready(), bridge.fixed_channel_poses().len()), (given, given.into()));
    }
    // Another stream without a carrier, which has no poses.
    let other = vector("filters");
    assert_eq!(play_by(&mut bridge, &other, other.len()).len(), 65);
    assert!(bridge.is_ready() && bridge.fixed_channel_poses().is_empty());
    // And back.
    let results = play_bursts(&mut bridge, &all_whole(&sent[..cut]));
    assert!(!results[cut - 1].frames.is_empty());
    assert_eq!(bridge.fixed_channel_poses().len(), 1);
    // Silence that has no configuration would still be sound.
    bridge.reset();
    assert!(!bridge.is_ready());
    for payload in &sent[..6] {
        assert!(burst(&mut bridge, payload).frames.is_empty());
    }
    let results = play_bursts(&mut bridge, &all_whole(&sent[6..]));
    let wanted = placed(&expected, first_sound(&summary) - 6 * SLOT, (sent.len() - 6) * SLOT);
    assert!(heard(&results, 5) == wanted);
}

/// Files whose end falls anywhere around the start of a slot, and a next one that
/// comes as late as it can: nothing is put between them.
#[test]
fn a_join_at_the_start_of_a_slot_leaves_no_gap() {
    let mut parts = Parts::of(&vector_at("plain", 44_100, &[]));
    parts.units.truncate(1);
    let head = head_with(&parts.head, &[(TOTAL, 7000), (LARGEST_UNIT, 0)], 0);
    let bytes = file(&head, &[parts.units[0].write()]);
    let expected = decode(&bytes).unwrap();
    let first = |samples: &Samples| samples[0].iter().position(|&sample| sample != 0).unwrap();
    let two: Samples = expected.iter().map(|samples| samples.repeat(2)).collect();
    let mut phases = Vec::new();
    for delay in 11_570..11_590 {
        let before = Settings { delay: Some(delay), drain: false, ..Settings::new(USUAL, 1) };
        let (before, summary) = epoch(&bytes, before);
        phases.push(summary.ends % SLOT as u64);
        let after = Settings { join: Some(summary.join()), ..Settings::new(USUAL, 2) };
        let least = epoch(&bytes, after.clone()).1.least_delay;
        for delay in [9000, least] {
            let (after, _) = epoch(&bytes, Settings { delay: Some(delay), ..after.clone() });
            let bursts = [&before[..], &after].concat();
            let mut bridge = new_bridge(true);
            let results: Vec<_> =
                bursts.iter().map(|payload| burst(&mut bridge, payload)).collect();
            assert!(results.iter().all(|result| result.error_message.is_empty()));
            let out = samples_of(results.iter().flat_map(|result| &result.frames));
            let at = first(&out) - first(&expected);
            assert!(out == placed(&two, at, out[0].len()), "{phases:?}, {delay}");
        }
    }
    assert!(phases.contains(&0) && phases.contains(&1), "{phases:?}");
}

/// A PROGRAMME with two presentations, of which this bridge cannot play the first.
fn half_playable() -> Vec<u8> {
    let mut out = programme();
    // The second element becomes ambisonic, and there are no presentations yet.
    let pose = sized(&[0, 0, 0, 24, 0]);
    let at = out.windows(pose.len()).position(|bytes| bytes == pose).unwrap();
    out.splice(at..at + pose.len(), sized(&[2, 0, 0, 0, 0, 0]));
    out.truncate(out.len() - 2);
    out.push(2);
    out.extend(sized(&[0, 0, 2, 1, 2, 0]));
    out.extend(sized(&[0, 0, 2, 0, 2, 0]));
    out.push(0);
    out
}

/// A stream that cannot be played as it is says so at every burst. Once another
/// presentation is asked for, the next unit plays, on its date, whatever the rate of
/// the file before.
#[test]
fn another_presentation_may_be_playable() {
    let bytes = vector_at("plain", 96_000, &[block(2, &half_playable()), block(8, &[7; 3000])]);
    let expected = decode(&bytes).unwrap();
    let settings = Settings { flush: true, lead_in: Some(20), ..Settings::new(USUAL, 2) };
    let (sent, summary) = epoch(&bytes, settings);
    let at = 2 * (20 * SLOT + summary.delay as usize);
    // Without a file before, and after one at 48 kHz.
    for before in [vec![], epoch(&vector("plain"), Settings::new(USUAL, 1)).0] {
        let mut bridge = new_bridge(true);
        before.iter().for_each(|payload| drop(burst(&mut bridge, payload)));
        let (mut heard, mut refused, mut last, mut chosen) = (0, 0, false, false);
        for (n, payload) in sent.iter().enumerate() {
            if !chosen && arrived(&all_whole(&sent[..=n])).len() == 1 {
                assert!(refused > 1 && last);
                chosen = bridge.configure("presentation".into(), "1".into());
            }
            let result = burst(&mut bridge, payload);
            last = !result.error_message.is_empty();
            refused += usize::from(last);
            let mut time = 2 * n * SLOT;
            for frame in result.frames.iter().filter(|frame| frame.channel_count == 2) {
                assert_eq!(frame.sampling_frequency, 96_000);
                for row in frame.pcm.chunks(2) {
                    let sample = |element: usize| {
                        let t = time.checked_sub(at)?;
                        expected[element].get(t).copied()
                    };
                    let wanted = [0, 2].map(|element| sample(element).unwrap_or(0));
                    assert_eq!(row, wanted, "burst {n}");
                    heard += usize::from(row[0] != 0);
                    time += 1;
                }
            }
            assert!(heard == 0 || time == 2 * (n + 1) * SLOT, "burst {n}");
        }
        assert!(heard > 20_000 && refused < sent.len() / 2, "{heard}, {refused}");
    }
}

/// The bursts of a file that no sender would take: a block for each, every other slot.
fn by_hand(number: u32, file: &[u8], starts: &[u64]) -> Vec<Vec<u8>> {
    by_hand_every(2, number, file, starts)
}

/// The same with a block every so many slots.
fn by_hand_every(slots: usize, number: u32, file: &[u8], starts: &[u64]) -> Vec<Vec<u8>> {
    let cuts = cuts(file);
    let mut out = Vec::new();
    for (n, cut) in cuts.windows(2).enumerate() {
        let mut header = header(number, (slots * n) as u32, 0, if n > 0 { 8 } else { 0 });
        if n > 0 {
            let due = 20 * SLOT as u64 + starts[n - 1] - (slots * n * SLOT) as u64;
            header[24..28].copy_from_slice(&(due as i32).to_le_bytes());
        }
        out.push(sealed([header, file[cut[0]..cut[1]].to_vec()].concat()));
        for empty in 1..slots {
            out.push(sealed(self::header(number, (slots * n + empty) as u32, 0xFFFF, 0)));
        }
    }
    // Until everything has been played.
    let empty = |n| sealed(self::header(number, n, 0xFFFF, 0));
    out.extend((out.len() as u32..100).map(empty));
    out
}

/// What is wrong under right checks stops the stream until the next epoch, wherever it
/// is seen: in the receiver, or by the level that has no room for missing units.
#[test]
fn a_defect_that_is_no_damage_stops() {
    const UNIT: u64 = 4800;
    let good = |n: u64, start: u64| unit(n, start, UNIT, 0, &[audio(0, &[])]);
    let wrong_inside = {
        let mut inner = audio(0, &[]);
        *inner.last_mut().unwrap() ^= 1;
        unit(1, UNIT, UNIT, 0, &[inner])
    };
    let twice = unit(1, UNIT, UNIT, 0, &[audio(0, &[]), audio(0, &[])]);
    let mut head = head_payload(0, UNIT, 64, 0, 1);
    head.push(1);
    let cases = [
        (good(1, UNIT), 1, UNIT, false),
        // Six units are missing, and as many samples as they hold.
        (good(7, 7 * UNIT), 7, 7 * UNIT, false),
        (wrong_inside, 1, UNIT, true),
        (twice, 1, UNIT, true),
        (unit(1, UNIT, UNIT, 0, &[]), 1, UNIT, true),
        (unit(1, UNIT, 0, 0, &[audio(0, &[])]), 1, UNIT, true),
        // 39 units in 40 samples.
        (good(40, UNIT + 40), 40, UNIT + 40, true),
    ];
    for (n, (second, index, start, stops)) in cases.into_iter().enumerate() {
        let units = [good(0, 0), second, good(index + 1, start + UNIT)];
        let mut bridge = new_bridge(true);
        for number in 0..2 {
            let sent = by_hand(number, &file(&head, &units), &[0, start, start + UNIT]);
            let told = |burst: &Vec<u8>| {
                !common::bursts::burst(&mut bridge, burst).error_message.is_empty()
            };
            let told: Vec<_> = sent.iter().map(told).collect();
            assert!(!told[..4].contains(&true), "case {n}: {told:?}");
            assert_eq!(told[told.len() - 1], stops, "case {n}: {told:?}");
        }
    }
}

/// Holes give no new allowance: the units before them still count, however many there are.
#[test]
fn the_level_counts_over_holes() {
    // Level 1 has room for 20 units in a second.
    for (size, allowed) in [(2400u64, true), (1200, false)] {
        let mut head = head_payload(0, size, 64, 0, 1);
        head.push(1);
        for missing in [&[][..], &[18], &[7, 14, 21, 28, 35], &[9, 10, 11, 30]] {
            let numbers: Vec<_> = (0..39).filter(|n| !missing.contains(n)).collect();
            let starts: Vec<_> = numbers.iter().map(|n| n * size).collect();
            let units: Vec<_> =
                numbers.iter().map(|&n| unit(n, n * size, size, 0, &[audio(0, &[])])).collect();
            let sent = by_hand_every(1, 0, &file(&head, &units), &starts);
            let mut bridge = new_bridge(true);
            let told: Vec<_> =
                sent.iter().map(|payload| burst(&mut bridge, payload).error_message).collect();
            let refused = told.iter().filter(|message| message.contains("level")).count();
            assert_eq!(refused == 0, allowed, "{size}, {missing:?}: {told:?}");
        }
    }
}

/// A host that goes from one way to the other without a reset hears of another stream.
#[test]
fn another_way_starts_a_segment() {
    let bytes = vector_at("plain", 48_000, &[block(2, &programme())]);
    let (sent, _) = epoch(&bytes, Settings::new(USUAL, 1));
    let mut bridge = new_bridge(true);
    let units = cuts(&bytes)[2..].to_vec();
    let mut starts = Vec::new();
    // The unit that comes after the bursts goes on from the last one before them.
    for unit in units.windows(2).take(2) {
        let from = if starts.is_empty() { 0 } else { unit[0] };
        let frames = push(&mut bridge, &bytes[from..unit[1]]).frames;
        let given = sent.iter().flat_map(|payload| burst(&mut bridge, payload).frames);
        starts.extend(frames.iter().take(2).map(|frame| frame.is_new_segment));
        starts.extend(given.take(2).map(|frame| frame.is_new_segment));
        sent.iter().for_each(|payload| drop(burst(&mut bridge, payload)));
    }
    assert_eq!(starts, [false, false, true, false, true, false, true, false]);
    // After a reset, the host has forgotten both.
    assert!(!push(&mut bridge, &bytes).frames.is_empty());
    bridge.reset();
    let frames: Vec<_> =
        sent.iter().flat_map(|payload| burst(&mut bridge, payload).frames).collect();
    assert!(!frames[0].is_new_segment);
}
