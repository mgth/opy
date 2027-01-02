// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright 2026 The OPY format authors

//! Bytes in, samples out: any cut, any start, any damage.

mod common;

use bridge_api::{FormatBridgeBox, RChannelLabel, RDecodedFrame, RInputTransport, RProbeVerdict};
use common::format::writer::*;
use common::format::*;
use common::*;
use opy_bridge::SLICES_PER_SECOND;
use opy_decoder::{BlockType, Codes, Event, GainCode, Grid, Reader, System};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Once;

/// A vector with a PROGRAMME, which says nothing of its elements.
fn with_programme(name: &str) -> Vec<u8> {
    let file = vector(name);
    let cut = cuts(&file)[1];
    let elements = vec![&[0, 0, 0, 24, 0][..]; head_of(&file).elements()];
    [&file[..cut], &block(2, &programme(&elements, &[], &[])), &file[cut..]].concat()
}

/// The samples from unit `first` on.
fn from_unit(samples: &Samples, first: usize, unit_size: usize) -> Samples {
    samples.iter().map(|samples| samples[first * unit_size..].to_vec()).collect()
}

#[test]
fn samples_are_those_of_the_reference_decoder() {
    for name in playable() {
        let frames = play(&vector(name));
        assert_eq!(fnv1a(&samples_of(&frames)), VECTOR_HASH, "{name}");
        let rate = frames[0].sampling_frequency;
        assert!(frames.iter().all(|frame| frame.sample_count <= rate / 100));
        // Nothing is said of these elements, so nothing is made up.
        assert!(frames.iter().all(|frame| frame.metadata.is_empty()));
        let labels = frames.iter().flat_map(|frame| frame.channel_labels.iter());
        assert!(labels.copied().all(|label| label == RChannelLabel::Unknown));
    }
}

#[test]
fn the_cuts_change_nothing() {
    let file = vector("plain");
    let whole = text(&play(&file));
    for size in [1, 2, 3, 7, 40, 1000, 4096, 65_536, 65_537] {
        assert!(text(&play_by(&mut new_bridge(true), &file, size)) == whole, "by {size} bytes");
    }
    let mut random = Random(11);
    let mut bridge = new_bridge(true);
    let (mut frames, mut rest) = (Vec::new(), &file[..]);
    while !rest.is_empty() {
        let (piece, after) = rest.split_at(rest.len().min(random.below(3000) as usize));
        frames.extend(push(&mut bridge, piece).frames);
        rest = after;
    }
    assert!(text(&frames) == whole);
}

/// The header blocks in one packet, then one unit in each, from any unit, on
/// a new bridge and after a reset.
#[test]
fn packets_of_a_container_start_anywhere() {
    let file = vector("plain");
    let expected = decode(&file).unwrap();
    let unit_size = head_of(&file).unit_size;
    let cuts = cuts(&file);
    let units: Vec<&[u8]> = cuts[1..].windows(2).map(|cut| &file[cut[0]..cut[1]]).collect();
    assert!(units.len() > 2);
    let mut used = new_bridge(true);
    for header in [&file[..cuts[1]], &file[4..cuts[1]]] {
        for first in 0..units.len() {
            let mut fresh = new_bridge(true);
            for bridge in [&mut fresh, &mut used] {
                bridge.reset();
                let mut frames = play_by(bridge, header, header.len());
                assert!(frames.is_empty());
                units[first..]
                    .iter()
                    .for_each(|unit| frames.extend(play_by(bridge, unit, unit.len())));
                assert!(samples_of(&frames) == from_unit(&expected, first, unit_size));
            }
            // A host may keep the header to itself after a seek.
            used.reset();
            let frames = play_by(&mut used, units[first], 100);
            assert!(
                !frames.is_empty()
                    && samples_of(&frames)[0][..]
                        == expected[0][first * unit_size..][..samples_of(&frames)[0].len()]
            );
        }
    }
}

/// A byte position is as good as another to seek to.
#[test]
fn a_seek_into_a_unit_plays_from_the_next_one() {
    let file = vector("filters");
    let expected = decode(&file).unwrap();
    let unit_size = head_of(&file).unit_size;
    let cuts = cuts(&file);
    let mut bridge = new_bridge(true);
    play_by(&mut bridge, &file[..cuts[1]], 100);
    for (unit, cut) in cuts[1..cuts.len() - 2].windows(2).enumerate() {
        for start in [cut[0] + 1, (cut[0] + cut[1]) / 2, cut[1] - 1] {
            bridge.reset();
            let frames = play_by(&mut bridge, &file[start..], 5000);
            assert!(samples_of(&frames) == from_unit(&expected, unit + 1, unit_size));
        }
    }
}

#[test]
fn a_file_after_another_is_a_new_segment() {
    let (first, second) = (vector("plain"), vector("filters"));
    let mut bridge = new_bridge(true);
    let one = play_by(&mut bridge, &first, 1000);
    for file in [&second, &second] {
        let two = play_by(&mut bridge, file, 1000);
        assert!(!one.iter().any(|frame| frame.is_new_segment));
        assert!(two[0].is_new_segment);
        assert!(!two[1..].iter().any(|frame| frame.is_new_segment));
        assert!(samples_of(&two) == decode(file).unwrap());
    }
}

/// Section 11: time does not move, and only what is lost is silent.
#[test]
fn only_what_is_lost_is_silent() {
    let file = with_programme("plain");
    let expected = decode(&file).unwrap();
    let unit_size = head_of(&file).unit_size;
    let cuts = cuts(&file);
    let mut damaged = file.clone();
    damaged[(cuts[3] + cuts[4]) / 2] ^= 0x10;
    let kept = |frames: &[bridge_api::RDecodedFrame]| {
        assert!(!frames.iter().any(|frame| frame.is_new_segment));
        let samples = samples_of(frames);
        let silent = without(&expected, 1..2, unit_size);
        let lost = (0..expected.len()).filter(|&e| samples[e] != expected[e]);
        let lost: Vec<_> = lost.inspect(|&e| assert!(samples[e] == silent[e])).collect();
        assert_eq!(lost.len(), 1);
    };

    // One block after the other, all at once, and cut anywhere.
    let mut bridge = new_bridge(false);
    let frames: Vec<_> = cuts
        .windows(2)
        .flat_map(|cut| play_by(&mut bridge, &damaged[cut[0]..cut[1]], 1 << 20))
        .collect();
    // `OPY1` was left out of it: the first packet of a container.
    kept(&frames);
    for size in [100, 5000, damaged.len()] {
        kept(&play_by(&mut new_bridge(false), &damaged, size));
    }

    // Strict: said, and the rest is played just the same.
    let result = push(&mut new_bridge(true), &damaged);
    assert!(result.error_message.contains("samples 7000 to 13999 are damaged: silence for"));
    kept(&result.frames);
}

/// Whether nothing is lost that the reference decoder keeps, and nothing given that
/// is not of the stream, at any sample. If nothing is left of the first unit, the
/// bridge does not know that there was one.
fn keeps(got: &[i32], recovered: &[i32], original: &[i32]) -> bool {
    [0, 7000].into_iter().any(|first| {
        let recovered = &recovered[first.min(recovered.len())..];
        let original = &original[first..];
        let fits = |(t, &sample): (usize, &i32)| {
            recovered.get(t) == Some(&sample) || original.get(t) == Some(&sample) || sample == 0
        };
        let kept = |(t, &sample): (usize, &i32)| sample == 0 || got.get(t) == Some(&sample);
        got.iter().enumerate().all(fits) && recovered.iter().enumerate().all(kept)
    })
}

/// The same however the bytes are cut. Then the bridge may know less than a reader
/// of the whole file of where a unit ends, and more of what follows.
#[test]
fn damage_is_recovered_from_however_the_bytes_are_cut() {
    let mut random = Random(53);
    let mut compared = 0;
    for name in ["plain", "filters"] {
        let file = with_programme(name);
        let original = decode(&file).unwrap();
        let units = cuts(&file)[2];
        for round in 0..150 {
            let mut bytes = file.clone();
            let at = units + random.below((bytes.len() - units) as u64) as usize;
            match random.below(3) {
                0 => bytes[at] ^= 1 << random.below(8),
                1 => {
                    let count = 1 + random.pick(&[3, 20, 5000]) as usize;
                    drop(bytes.drain(at..bytes.len().min(at + count)));
                }
                _ => {
                    let noise = random.bytes(1 + random.0 % 200);
                    bytes.splice(at..at, noise);
                }
            }
            let recovered = recover(&bytes).unwrap();
            let largest = random.pick(&[5, 100, 3000, 60_000]);
            let mut bridge = new_bridge(false);
            let (mut rest, mut frames) = (&bytes[..], Vec::new());
            while !rest.is_empty() {
                let (piece, after) =
                    rest.split_at(rest.len().min(1 + random.below(largest) as usize));
                let result = push(&mut bridge, piece);
                assert_eq!(result.error_message.as_str(), "", "{name}, round {round}");
                frames.extend(result.frames);
                rest = after;
            }
            let samples = samples_of(&frames);
            if recovered[0].is_empty() {
                continue;
            }
            compared += 1;
            for ((got, recovered), original) in samples.iter().zip(&recovered).zip(&original) {
                assert!(keeps(got, recovered, original), "{name}, round {round}, {largest}");
            }
        }
    }
    assert!(compared > 200, "{compared}");
}

/// A unit cut just after its first fields: too few bytes for a check are left.
#[test]
fn a_unit_cut_short_is_only_lost() {
    let good = with_programme("plain");
    let expected = decode(&good).unwrap();
    let unit_size = head_of(&good).unit_size;
    let cuts = cuts(&good);
    let (_, fields, _) = unit_fields(&good[cuts[3]..cuts[4]]).unwrap();
    for left in 0..12 {
        let end = cuts[3] + fields + left - 2;
        let bytes = [&good[..end], &good[cuts[4]..]].concat();
        for size in [1, 100, bytes.len()] {
            let frames = play_by(&mut new_bridge(false), &bytes, size);
            let silent = without(&expected, 1..2, unit_size);
            assert!(samples_of(&frames) == silent, "{left} bytes left, by {size}");
        }
    }
}

/// A piece that ends where a wrong length says proves nothing.
#[test]
fn the_end_of_a_piece_is_not_that_of_a_unit() {
    let good = with_programme("plain");
    let expected = decode(&good).unwrap();
    let unit_size = head_of(&good).unit_size;
    let cuts = cuts(&good);
    let last = cuts.len() - 2;
    for unit in [3, last] {
        // Ten bytes are lost inside.
        let at = cuts[unit] + 1000;
        let bytes = [&good[..at], &good[at + 10..], &good].concat();
        for end in [cuts[unit + 1] - 1, cuts[unit + 1], cuts[unit + 1] + 1] {
            let mut bridge = new_bridge(false);
            let mut frames = push(&mut bridge, &bytes[..end]).frames.into_vec();
            frames.extend(push(&mut bridge, &bytes[end..]).frames);
            let samples = samples_of(&frames);
            let total = expected[0].len();
            assert_eq!(samples[0].len(), 2 * total, "unit {unit}, cut at {end}");
            for ((got, all), silent) in
                samples.iter().zip(&expected).zip(without(&expected, unit - 2..unit - 1, unit_size))
            {
                assert!(got[..total] == all[..] || got[..total] == silent[..]);
                assert!(got[total..] == all[..]);
            }
        }
    }
}

/// A stream that claims a level, and a SOURCE whose length is damaged.
#[test]
fn a_wrong_length_is_not_a_level_exceeded() {
    let mut parts = Parts::of(&vector("plain"));
    *parts.head.last_mut().unwrap() = 1;
    let units = parts.write();
    let good = with_programme("plain");
    let cut = cuts(&units)[1];
    let mut source = block(10, &uvs(&[0, 1, 120, 0]));
    lengthen(&mut source, 0, 2_000_000);
    let programme = &good[cuts(&good)[1]..cuts(&good)[2]];
    let bytes = [&units[..cut], programme, &source, &units[cut..]].concat();
    let (samples, _) = play_to_the_end(&mut new_bridge(false), &bytes, 5000);
    assert!(samples == decode(&good).unwrap());
}

/// The header of a container has no `OPY1`: it is found after damage too.
#[test]
fn a_header_alone_is_found_after_damage() {
    let first = with_programme("plain");
    let expected = decode(&first).unwrap();
    let cuts = cuts(&first);
    let mut broken = first[cuts[2]..cuts[3]].to_vec();
    broken[5] ^= 0xFF;
    // Another stream with the same units: only its programme differs.
    let other = |grid: Grid| {
        let events = vec![vec![]];
        Scene { grid, total: 960, events, curves: vec![] }.write(480)
    };
    let grid = Grid { system: System::Polar, position: [1; 3], size: 1, gain: 1, scalar: 1 };
    let one = other(grid);
    let two = other(Grid { system: System::Cartesian, ..grid });
    let mut version = first.clone();
    version[6] = 0;
    let check = opy_decoder::crc16(&version[4..cuts[1] - 2]).to_le_bytes();
    version[cuts[1] - 2..cuts[1]].copy_from_slice(&check);

    // After a header that is refused.
    let mut bridge = new_bridge(false);
    assert!(push(&mut bridge, &version[4..cuts[1]]).error_message.contains("version"));
    push(&mut bridge, &first[cuts[2]..cuts[3]]);
    let frames: Vec<_> =
        first[4..].chunks(3000).flat_map(|p| push(&mut bridge, p).frames).collect();
    assert!(samples_of(&frames) == expected);

    // After a unit that is, in the stream with the same header.
    let place = |frames: &[bridge_api::RDecodedFrame]| frames[0].metadata[0].events[0].pos;
    let mut bridge = new_bridge(false);
    let before = push(&mut bridge, &one).frames;
    push(&mut bridge, &broken);
    let after = push(&mut bridge, &two[4..]).frames;
    assert!(place(&before) != place(&after));
    assert!(after[0].is_new_segment);
    assert_eq!(samples_of(&after)[0].len(), 960);
}

/// Another file whose first bytes are damaged is not taken for the last one.
#[test]
fn after_a_damaged_start_the_last_header_does_not_serve() {
    let scene = |system, total| {
        let grid = Grid { system, position: [1; 3], size: 1, gain: 1, scalar: 1 };
        Scene { grid, total, events: vec![vec![]], curves: vec![] }.write(480)
    };
    let (first, second) = (scene(System::Polar, 960), scene(System::Cartesian, 4800));
    // The type of HEAD: nothing plays until a good header.
    let mut damaged = second.clone();
    damaged[4] ^= 0x10;
    let mut bridge = new_bridge(false);
    assert!(!push(&mut bridge, &first).frames.is_empty());
    let result = push(&mut bridge, &damaged);
    assert!(result.frames.is_empty() && !result.error_message.is_empty());
    // `OPY1`: the header is right.
    damaged = second.clone();
    damaged[1] ^= 0x10;
    let mut bridge = new_bridge(false);
    push(&mut bridge, &first);
    let frames = push(&mut bridge, &damaged).frames;
    assert!(frames[0].is_new_segment);
    assert_eq!(samples_of(&frames)[0].len(), 4800);
}

/// A unit longer than the whole stream that HEAD states.
#[test]
fn a_unit_beyond_the_total_is_an_error() {
    let grid = Grid { system: System::Cartesian, position: [1; 3], size: 1, gain: 1, scalar: 1 };
    let codes = Codes { gain: Some(GainCode::Level(-3)), ..Codes::default() };
    let events = vec![vec![(300, Event { time: 300, ramp: 0, codes })]];
    let good = Scene { grid, total: 480, events, curves: vec![] }.write(480);
    let cuts = cuts(&good);
    let head = head_payload(0, 480, 64, 100, 1);
    let mut unit = good[cuts[2]..].to_vec();
    seal(&mut unit, &identity(&head).unwrap());
    let bytes = [&file(&head, &[])[..], &good[cuts[1]..cuts[2]], &unit].concat();
    let result = push(&mut new_bridge(false), &bytes);
    assert!(!result.did_reset && result.frames.is_empty());
    assert!(result.error_message.contains("sample count"), "{}", result.error_message);
}

/// Any damage: the same samples as those of the reference decoder, and the same
/// silences.
#[test]
fn damage_is_recovered_from_as_by_the_decoder() {
    let mut random = Random(17);
    let mut compared = 0;
    for name in playable() {
        for file in [vector(name), with_programme(name)] {
            let cuts = cuts(&file);
            let units = cuts.len() - head_of(&file).total.div_ceil(7000) as usize - 1;
            for round in 0..60 {
                let mut bytes = file.clone();
                for _ in 0..1 + random.below(3) {
                    let from = if round % 6 == 0 { 4 } else { cuts[units] };
                    let at = from + random.below((bytes.len() - from) as u64) as usize;
                    match random.below(4) {
                        0 => bytes[at] ^= 1 << random.below(8),
                        1 => drop(bytes.drain(at..bytes.len().min(at + 5000))),
                        2 => {
                            let noise = random.bytes(200);
                            bytes.splice(at..at, noise);
                        }
                        _ => bytes[at..].iter_mut().take(20).for_each(|byte| *byte = 0xFF),
                    }
                }
                let Some(expected) = recover(&bytes) else { continue };
                // Only the end shows that a wrong length leads beyond it.
                let (samples, _) = play_to_the_end(&mut new_bridge(false), &bytes, bytes.len());
                if expected[0].is_empty() {
                    continue;
                }
                compared += 1;
                for (got, expected) in samples.iter().zip(&expected) {
                    // If nothing is left of the first unit, the bridge does not
                    // know that there was one.
                    let late = &expected[expected.len().min(7000)..];
                    let same = got.starts_with(expected) || got.starts_with(late);
                    assert!(same, "{name}, round {round}");
                }
            }
        }
    }
    assert!(compared > 100, "{compared}");
}

/// The bridge survives a panic, so a test must look for them. For the whole
/// program: another test that fails counts too.
fn count_panics() -> impl Fn() -> usize {
    static PANICS: AtomicUsize = AtomicUsize::new(0);
    static HOOK: Once = Once::new();
    HOOK.call_once(|| {
        let before = std::panic::take_hook();
        std::panic::set_hook(Box::new(move |info| {
            PANICS.fetch_add(1, Ordering::Relaxed);
            before(info);
        }));
    });
    || PANICS.load(Ordering::Relaxed)
}

/// Whether these samples are those of the stream from some unit on, or silence.
fn are_in_time(got: &Samples, expected: &Samples, unit_size: usize) -> bool {
    let fits = |first: usize| {
        got.iter().zip(expected).all(|(got, all)| {
            let all = &all[first..];
            got.len() <= all.len() && got.iter().zip(all).all(|(got, all)| got == all || *got == 0)
        })
    };
    got.is_empty() || (0..expected[0].len()).step_by(unit_size).any(fits)
}

/// Damage of any kind, in any place: never a panic, never a sample that is not
/// of the stream, and the next stream plays.
#[test]
fn damaged_bytes_do_no_harm() {
    let panics = count_panics();
    let file = vector("filters");
    let expected = decode(&file).unwrap();
    let unit_size = head_of(&file).unit_size;
    let mut random = Random(3);
    for round in 0..200 {
        let mut bytes = file.clone();
        for _ in 0..1 + random.below(4) {
            let at = random.below(bytes.len() as u64) as usize;
            match random.below(5) {
                0 => bytes.truncate(at.max(1)),
                1 => bytes[at] = random.next() as u8,
                2 => drop(bytes.drain(at..bytes.len().min(at + 50))),
                3 => {
                    let noise = random.bytes(200);
                    bytes.splice(at..at, noise);
                }
                _ => bytes[at..].iter_mut().take(20).for_each(|byte| *byte = 0xFF),
            }
        }
        let mut bridge = new_bridge(false);
        let mut frames = Vec::new();
        for piece in bytes.chunks(1 + random.below(5000) as usize) {
            frames.extend(push(&mut bridge, piece).frames);
        }
        assert!(are_in_time(&samples_of(&frames), &expected, unit_size), "round {round}");
        bridge.reset();
        let frames = play_by(&mut bridge, &file, 10_000);
        assert!(samples_of(&frames) == expected, "round {round}");
    }
    assert_eq!(panics(), 0);
}

/// Right checks around wrong metadata.
#[test]
fn wrong_metadata_does_no_harm() {
    let panics = count_panics();
    let mut random = Random(29);
    let (mut played, mut refused) = (0, 0);
    for round in 0..1500 {
        let system = if round % 2 == 0 { System::Polar } else { System::Cartesian };
        let grid = Grid { system, position: [100; 3], size: 10, gain: 4, scalar: 10 };
        let mut object = || {
            let mut time = 0;
            let mut event = || {
                time += random.below(200) as usize;
                let codes = Codes {
                    position: Some([0; 3].map(|_| random.below(199) as i64 - 99)),
                    gain: Some(GainCode::Level(random.below(400) as i64 - 300)),
                    size: Some([0; 3].map(|_| random.below(19) as i64)),
                    ..Codes::default()
                };
                (time, Event { time, ramp: random.below(900) as u32, codes })
            };
            (0..5).map(|_| event()).collect()
        };
        let events = vec![object(), object()];
        let file = Scene { grid, total: 1000, events, curves: vec![] }.write(500);
        let mut reader = Reader::open(&file).unwrap();
        let mut rebuilt = file[..cuts(&file)[2]].to_vec();
        let identity = identity_of(&file);
        while let Some(read) = reader.next_unit().unwrap() {
            let mut inside = Vec::new();
            let mut blocks = read.blocks();
            while let Some(found) = blocks.next_block().unwrap() {
                let mut payload = found.payload.to_vec();
                if found.kind == BlockType::Motion {
                    for _ in 0..random.below(3) {
                        let at = random.below(payload.len() as u64) as usize;
                        payload[at] = random.pick(&[0, 1, 2, 0x7F, 0x80, 0xFF, 37]) as u8;
                    }
                }
                inside.push(block(found.code, &payload));
            }
            let mut unit = unit(read.index, read.start, read.count as u64, 0, &inside);
            seal(&mut unit, &identity);
            rebuilt.extend(unit);
        }
        let result = push(&mut new_bridge(false), &rebuilt);
        refused += usize::from(result.frames.is_empty());
        played += usize::from(!result.frames.is_empty());
        for event in result.frames.iter().flat_map(|f| &f.metadata).flat_map(|m| &m.events) {
            assert!(event.pos.iter().all(|x| x.abs() < 10.0));
            assert!(event.size.iter().all(|x| (0.0..=1.0).contains(x)));
            assert!(event.sample_pos <= 1000);
        }
    }
    assert!(played > 500 && refused > 100, "{played} played, {refused} refused");
    assert_eq!(panics(), 0);
}

/// Units that announce the rest of the stream, before many good ones: the
/// work is in proportion to what is received.
#[test]
fn false_starts_have_a_price_limit() {
    let head = head_payload(0, 64, 64, 1 << 40, 255);
    let mut bytes = file(&head, &[]);
    let mut good = unit(0, 0, 64, 0, &[]);
    seal(&mut good, &identity(&head).unwrap());
    let fields = &good[2..2 + 4 + 2];
    let total = 400_000;
    while bytes.len() + 100 < total {
        let mut lure = uvs(&[3, (total - bytes.len() - 50) as u64]);
        lure.extend(fields);
        bytes.extend(lure);
        bytes.extend(&good);
    }
    bytes.resize(total, 0);
    let start = std::time::Instant::now();
    push(&mut new_bridge(false), &bytes);
    // 4 ms; without a limit, 10 s.
    assert!(start.elapsed().as_secs() < 5);
}

/// The same with units that hold a block with a wrong check, which costs its own
/// length: in a right block, and after damage.
#[test]
fn false_blocks_have_a_price_limit() {
    let good = vector("plain");
    let cut = cuts(&good)[1];
    let (start, end, _) = unit_fields(&good[cut..]).unwrap();
    let mut lures = Vec::new();
    while lures.len() < 2_000_000 {
        // Longer than its first block, which ends before what is there.
        lures.extend(uvs(&[3, 300_000]));
        lures.extend(&good[cut + start..cut + end + 2]);
        lures.extend(uvs(&[5, 250_000]));
    }
    lures.resize(lures.len() + 300_000, 0);
    let inside = [&good[..cut], &block(8, &lures), &good[cut..]].concat();
    let after = [&good[..cut], &[0xFF; 9], &lures, &good].concat();
    let start = std::time::Instant::now();
    for bytes in [inside, after] {
        let mut bridge = new_bridge(false);
        let pieces = bytes.chunks(65_536);
        let frames: Vec<_> = pieces.flat_map(|piece| push(&mut bridge, piece).frames).collect();
        assert!(samples_of(&frames) == decode(&good).unwrap());
    }
    // Without a limit, minutes.
    assert!(start.elapsed().as_secs() < 5, "{:?}", start.elapsed());
}

/// The first fields of the UNIT at the start of `unit`, in one of another length.
fn start_of_a_unit(unit: &[u8], length: u64) -> Vec<u8> {
    let (start, end, _) = unit_fields(unit).unwrap();
    [&uvs(&[3, length]), &unit[start..end + 2]].concat()
}

/// Two right blocks that hold the start of a UNIT as well: a row of such pairs is the
/// inside of as many false units.
fn pair_with_a_false_unit(good: &[u8]) -> Vec<u8> {
    // Two right blocks. The first one holds the start of a UNIT, then that of a block
    // that ends with the second one, and whose check is right if two bytes are well
    // chosen.
    let false_unit = [start_of_a_unit(good, 1_100_000), uvs(&[8, 6])].concat();
    let second = block(8, &[0; 2]);
    (0..=u16::MAX)
        .map(|chosen| {
            let first = block(8, &[&chosen.to_le_bytes()[..], &false_unit].concat());
            (first.len() - 4, [first, second.clone()].concat())
        })
        .find(|(inner, pair)| {
            let (checked, check) = pair[*inner..].split_at(pair.len() - inner - 2);
            opy_decoder::crc16(checked).to_le_bytes() == check
        })
        .unwrap()
        .1
}

/// The most that false units may cost: the blocks inside each one are all those that
/// follow it, and they are right.
#[test]
fn shared_blocks_have_a_price_limit() {
    let good = with_programme("plain");
    let cut = cuts(&good)[2];
    let pair = pair_with_a_false_unit(&good[cut..]);
    let bytes = [&good[..cut], &[0xFF; 9], &pair.repeat(40_000), &vec![0; 1_200_000], &good[cut..]];
    let start = std::time::Instant::now();
    let (samples, _) = play_to_the_end(&mut new_bridge(false), &bytes.concat(), 65_536);
    assert!(samples == decode(&good).unwrap());
    assert!(start.elapsed().as_secs() < 10, "{:?}", start.elapsed());
}

/// However many false units there are, the first good one is found, wherever the
/// packets are cut: after a seek into a block, and after a block that is damaged.
#[test]
fn false_units_do_not_hide_the_next_unit() {
    let good = with_programme("plain");
    let cut = cuts(&good)[2];
    let expected = decode(&good).unwrap();
    for inside in [&[5, 40_000][..], &[5, 300], &[8, 49_000], &[]] {
        let false_unit = [start_of_a_unit(&good[cut..], 50_000), uvs(inside)].concat();
        let mut lures = false_unit.repeat(300);
        lures.resize(51_000, 0);
        let mut damaged = block(8, &lures);
        *damaged.last_mut().unwrap() ^= 1;
        for size in [1000, 4096, 16_384, 65_536, 1 << 20] {
            let mut bridge = new_bridge(false);
            assert!(play_by(&mut bridge, &good[..cut], size).is_empty());
            bridge.reset();
            let after_a_seek = [&block(8, &lures)[4..], &good[cut..]].concat();
            let (samples, _) = play_to_the_end(&mut bridge, &after_a_seek, size);
            assert!(samples == expected, "{inside:?}, by {size}");
            let bytes = [&good[..cut], &damaged, &good[cut..]].concat();
            let (samples, _) = play_to_the_end(&mut new_bridge(false), &bytes, size);
            assert!(samples == expected, "{inside:?}, by {size}, damaged");
        }
    }
}

/// What a host gets of a stream that starts badly and goes on well.
#[test]
fn frames_never_come_with_an_error_unless_strict() {
    let file = described();
    let late = [b"xyz", &file[..]].concat();
    let result = push(&mut new_bridge(false), &late);
    assert!(result.error_message.is_empty());
    assert_eq!(result.frames[0].metadata[0].object_channels.len(), 2);

    // A host drops the frames of an error: the objects are declared again.
    let mut bridge = new_bridge(true);
    let result = push(&mut bridge, &late);
    assert!(!result.error_message.is_empty());
    let again = play_by(&mut bridge, &file[4..], 1000);
    assert_eq!(again[0].metadata[0].object_channels.len(), 2);
}

/// The header may come again at any time.
#[test]
fn a_repeated_header_changes_nothing() {
    let file = vector("plain");
    let cuts = cuts(&file);
    let mut repeated = Vec::new();
    for cut in cuts[1..].windows(2) {
        repeated.extend(&file[..cuts[1]]);
        repeated.extend(&file[cut[0]..cut[1]]);
    }
    assert!(text(&play(&repeated)) == text(&play(&file)));
}

/// Section 2: unknown even blocks are passed over, and nothing bounds them.
#[test]
fn large_blocks_of_no_use_are_passed_over() {
    let file = vector("plain");
    let cut = cuts(&file)[1];
    for code in [8, 100] {
        let large = block(code, &vec![1; (1 << 20) + 100]);
        let bytes = [&file[..cut], &large, &file[cut..]].concat();
        for size in [777, bytes.len()] {
            let frames = play_by(&mut new_bridge(true), &bytes, size);
            assert!(text(&frames) == text(&play(&file)));
        }
    }
}

/// A stream that is refused between two others does not hide that the last one
/// is new.
#[test]
fn a_stream_after_a_refused_one_is_a_new_segment() {
    let good = with_programme("plain");
    let refused = file(
        &head_payload(0, 480, 64, 480, 1),
        &[
            block(2, &programme(&[&[2, 0, 0, 0, 0, 0]], &[], &[])),
            unit(0, 0, 480, 0, &[audio(0, &[])]),
        ],
    );
    let mut bridge = new_bridge(false);
    assert!(!push(&mut bridge, &good).frames.is_empty());
    assert!(push(&mut bridge, &refused).frames.is_empty());
    let frames = push(&mut bridge, &good).frames;
    assert!(frames[0].is_new_segment);
    assert!(samples_of(&frames) == decode(&good).unwrap());
}

#[test]
fn a_stream_that_cannot_be_played_says_why() {
    let mut version = head_payload(0, 480, 64, 4800, 2);
    version[0] = 0;
    let grid = Grid { system: System::Polar, position: [1; 3], size: 1, gain: 1, scalar: 1 };
    let moving = Scene { grid, total: 960, events: vec![vec![]], curves: vec![] }.write(480);
    let refused = [
        file(&version, &[unit(0, 0, 480, 0, &[])]),
        // 255 seconds of audio in one unit.
        file(&head_payload(0, 960_000, 64, 1 << 30, 255), &[unit(0, 0, 960_000, 0, &[])]),
        // An ambisonic component.
        file(
            &head_payload(0, 480, 64, 480, 1),
            &[
                block(2, &programme(&[&[2, 0, 0, 0, 0, 0]], &[], &[])),
                unit(0, 0, 480, 0, &[audio(0, &[])]),
            ],
        ),
        // Motion without the grids that say what it is worth.
        [&moving[..cuts(&moving)[1]], &moving[cuts(&moving)[2]..]].concat(),
        b"This is not a stream of the format".to_vec(),
    ];
    for bytes in refused {
        let mut bridge = new_bridge(false);
        let result = push(&mut bridge, &bytes);
        assert!(result.frames.is_empty() && !result.error_message.is_empty());
        assert!(!bridge.is_ready());
        bridge.reset();
        // The same reason, for a host that goes on without the header.
        let again = push(&mut bridge, &unit(0, 0, 480, 0, &[]));
        let same = again.error_message == result.error_message;
        // But only the units that hold a motion need the grids.
        assert_eq!(
            same,
            !result.error_message.contains("metadata without"),
            "{}",
            again.error_message
        );
        bridge.reset();
        let good = vector("plain");
        assert!(samples_of(&play_by(&mut bridge, &good, 999)) == decode(&good).unwrap());
    }
    // The frames that come before hide the reason: it is told again.
    let mut bridge = new_bridge(false);
    let result = push(&mut bridge, &[vector("plain"), file(&version, &[])].concat());
    assert!(!result.frames.is_empty() && result.error_message.is_empty());
    for _ in 0..2 {
        assert!(push(&mut bridge, &[1; 100]).error_message.contains("version"));
    }
}

/// A file of another version is claimed, and refused for its version, whatever the packets:
/// also if only its signature says so. A good file plays after it.
#[test]
fn another_version_is_refused_by_its_number() {
    let refused = |name| {
        let path = concat!(env!("CARGO_MANIFEST_DIR"), "/../vectors/v1/refused/");
        std::fs::read(format!("{path}{name}.opy")).unwrap()
    };
    let mut signed = vector("plain");
    signed[3] = b'2';
    let good = vector("plain");
    let expected = decode(&good).unwrap();
    for (file, says) in [
        (refused("draft"), "version 0"),
        (refused("head-version-0"), "version 0"),
        (refused("head-version-2"), "version 2"),
        (refused("signature-later"), "version 2"),
        (signed, "version 2"),
    ] {
        let probed = opy_bridge::probe(file[..].into(), RInputTransport::Raw, 0);
        assert_eq!((probed.verdict, probed.offset), (RProbeVerdict::Claim, 0));
        for size in [1, 7, file.len()] {
            if file.len() / size > 10_000 {
                continue;
            }
            let mut bridge = new_bridge(false);
            let told: Vec<_> = file.chunks(size).map(|part| push(&mut bridge, part)).collect();
            assert!(told.iter().all(|result| result.frames.is_empty()));
            let told: Vec<_> = told.iter().map(|result| result.error_message.to_string()).collect();
            assert!(told.iter().any(|told| told.contains(says)), "{size}: {told:?}");
            assert!(samples_of(&play_by(&mut bridge, &good, 999)) == expected);
            // In one packet, the good one alone is heard.
            let frames = push(&mut new_bridge(false), &[&file[..], &good].concat()).frames;
            assert!(samples_of(&frames) == expected);
        }
    }
}

#[test]
fn bursts_are_refused_quietly() {
    let file = vector("plain");
    for strict in [false, true] {
        let mut bridge = new_bridge(strict);
        let result = bridge.push_packet(file[..].into(), RInputTransport::Iec61937, 21);
        assert!(result.frames.is_empty() && !result.did_reset);
        assert_eq!(result.error_message.is_empty(), !strict);
    }
}

#[test]
fn the_probe_finds_the_start() {
    let probe = |bytes: &[u8]| opy_bridge::probe(bytes.into(), RInputTransport::Raw, 0);
    let file = vector("plain");
    let header = cuts(&file)[1];
    for bytes in [&file[..], &file[4..]] {
        let end = header - (file.len() - bytes.len());
        // Every answer before the last asks for more, and is given it.
        let mut shown = 1;
        while shown < end {
            let answer = probe(&bytes[..shown]);
            assert_eq!((answer.verdict, answer.offset), (RProbeVerdict::Pending, 0));
            assert!(answer.needed as usize > shown && answer.needed as usize <= end);
            shown = answer.needed as usize;
        }
        assert_eq!(probe(&bytes[..shown]).verdict, RProbeVerdict::Claim);
    }
    let noise: Vec<u8> = Random(9).bytes(5000);
    let late = [&noise[..], b"OPY", &file].concat();
    let answer = probe(&late);
    assert_eq!((answer.verdict, answer.offset), (RProbeVerdict::Claim, 5003));
    let answer = probe(&noise);
    assert_eq!((answer.verdict, answer.offset), (RProbeVerdict::None, 5000));
    // An integer may be longer than it needs.
    for tools in 0..=1 {
        let mut head = head_payload(tools, 480, 64, 4800, 2);
        head.splice(1..2, [0x80 | tools as u8, 0]);
        let bytes = format::file(&head, &[]);
        for start in [0, 4] {
            for shown in start + 1..bytes.len() {
                assert_eq!(probe(&bytes[start..shown]).verdict, RProbeVerdict::Pending);
            }
            assert_eq!(probe(&bytes[start..]).verdict, RProbeVerdict::Claim);
        }
    }
    let mut wrong = file.clone();
    wrong[header - 1] ^= 1;
    assert_eq!(probe(&wrong).verdict, RProbeVerdict::None);
    let burst = opy_bridge::probe(file[..].into(), RInputTransport::Iec61937, 21);
    assert_eq!(burst.verdict, RProbeVerdict::None);
}

/// A PROGRAMME payload without grids: its elements, groups and presentations.
fn programme(elements: &[&[u8]], groups: &[Vec<u8>], presentations: &[Vec<u8>]) -> Vec<u8> {
    // One grid, for those that need one.
    let mut out = vec![0, 0, 0, 0, 1];
    out.extend(sized(&uvs(&[0, 1, 1, 1, 1, 1, 1])));
    elements.iter().for_each(|element| out.extend(sized(element)));
    for list in [groups, presentations] {
        put_uv(&mut out, list.len() as u64);
        list.iter().for_each(|entry| out.extend(sized(entry)));
    }
    out.push(0); // sources
    out
}

/// Four elements that have a sample of their own each, in this order: object,
/// left channel with a pose, unknown label, object.
fn described() -> Vec<u8> {
    described_in("fr-CA")
}

/// `language`: that of the second presentation.
fn described_in(language: &str) -> Vec<u8> {
    let object = |name: &str| {
        let mut out = vec![1, 0];
        put_str(&mut out, name);
        out
    };
    let mut left = vec![0, 0, 0, 0, 1];
    put_sv(&mut left, -3000);
    put_sv(&mut left, 1000);
    let mut dialogue = vec![1];
    put_str(&mut dialogue, "fr");
    put_str(&mut dialogue, "Voices");
    dialogue.extend([0, 0, 2, 3, 1]);
    let presentation = |language: &str, elements: &[u8], loudness: i64| {
        let mut out = vec![0];
        put_str(&mut out, language);
        out.push(elements.len() as u8);
        out.extend(elements);
        out.extend([1, 1]);
        put_sv(&mut out, loudness);
        out
    };
    let programme = programme(
        &[&object("Bird"), &left, &[0, 0, 0, 24, 0], &object("")],
        &[dialogue],
        &[presentation("en", &[3, 1, 0], -2740), presentation(language, &[2], -3100)],
    );
    let silent: Vec<_> = (0..4).map(|element| audio(element, &[])).collect();
    file(&head_payload(0, 480, 64, 480, 4), &[block(2, &programme), unit(0, 0, 480, 0, &silent)])
}

/// Another encapsulation uses the stream without the interface of the hosts.
#[test]
fn a_presentation_is_chosen_from_outside() {
    use opy_bridge::choice::Choice;
    let mut stream = opy_bridge::stream::Stream::default();
    stream.choose_presentation(Some(1));
    stream.choose_presentation(None);
    stream.choose_presentation(Choice::parse("fr").unwrap());
}

/// The level stated by the source is that of the dialogue, unless that was measured.
#[test]
fn the_level_stated_by_the_source() {
    for (measurements, expected) in [
        (&[(5, -2740)][..], Some(-27)),
        (&[(5, -3100), (1, -2450)], Some(-25)),
        (&[(0, -1800), (4, -2000)], None),
    ] {
        let mut presentation = vec![0, 0, 1, 0, measurements.len() as u8];
        for &(kind, value) in measurements {
            presentation.push(kind);
            put_sv(&mut presentation, value);
        }
        let programme = programme(&[&[1, 0, 0]], &[], &[presentation]);
        let sound = unit(0, 0, 480, 0, &[audio(0, &[])]);
        let file = file(&head_payload(0, 480, 64, 480, 1), &[block(2, &programme), sound]);
        let frames = play_by(&mut new_bridge(true), &file, file.len());
        assert_eq!(frames[0].dialogue_level.into_option(), expected, "{measurements:?}");
    }
}

#[test]
fn elements_are_what_the_programme_says() {
    use RChannelLabel::*;
    let file = described();
    let mut bridge = new_bridge(true);
    let frames = play_by(&mut bridge, &file, file.len());
    // The first presentation: the channels first, each in the order of the elements.
    assert_eq!(frames[0].channel_labels[..], [L, Object, Object]);
    assert_eq!(frames[0].dialogue_level.into_option(), Some(-27));
    assert!(bridge.has_objects() && bridge.is_ready());
    let metadata = &frames[0].metadata[0];
    let objects: Vec<_> = metadata.object_channels.iter().map(|o| (o.id, o.channel)).collect();
    assert_eq!(objects, [(0, 1), (3, 2)]);
    let names: Vec<_> = metadata.name_updates.iter().map(|n| (n.id, n.name.as_str())).collect();
    assert_eq!(names, [(0, "Bird")]);
    let poses = bridge.fixed_channel_poses();
    assert_eq!(poses.len(), 1);
    assert_eq!((poses[0].label, poses[0].azimuth_deg, poses[0].elevation_deg), (L, -30.0, 10.0));
    let tags = bridge.channel_tags();
    assert_eq!(tags.len(), 1);
    assert_eq!((tags[0].kind.as_str(), tags[0].language.as_str()), ("dialogue", "fr"));
    assert_eq!((tags[0].label.as_str(), &tags[0].channels[..]), ("Voices", &[0, 2][..]));

    for (wanted, labels) in [
        ("1", &[Unknown][..]),
        ("best", &[L, Object, Object]),
        ("fr", &[Unknown]),
        ("7", &[L, Object, Object]),
        ("fr-FR", &[Unknown]),
        ("de", &[L, Object, Object]),
    ] {
        assert!(bridge.configure("presentation".into(), wanted.into()));
        bridge.reset();
        let frames = play_by(&mut bridge, &file, 10);
        assert_eq!(frames[0].channel_labels[..], *labels, "presentation {wanted}");
        assert_eq!(bridge.has_objects(), labels.len() > 1);
    }
    assert!(!bridge.configure("presentation".into(), "x".into()));
    // A registered tag that no rule describes.
    assert!(bridge.configure("presentation".into(), "I-Mingo".into()));
    let frames = play_by(&mut bridge, &described_in("i-mingo"), 10);
    assert_eq!(frames[0].channel_labels[..], [Unknown]);
    assert!(!bridge.configure("nothing".into(), "x".into()));
    assert!(bridge.configure("input_codec".into(), "opy".into()));
    assert!(!bridge.configure("input_codec".into(), "other".into()));
}

/// What cannot be played of a programme says nothing of another presentation of it.
#[test]
fn another_presentation_lifts_the_refusal() {
    let presentation = |element: u8| {
        let mut out = vec![0];
        put_str(&mut out, "en");
        out.extend([1, element, 0]);
        out
    };
    let ambisonic = [2, 0, 0, 0, 0, 0];
    let programme =
        programme(&[&ambisonic, &[0, 0, 0, 24, 0]], &[], &[presentation(0), presentation(1)]);
    let units = [silent_unit(0, 0, 480, 2), silent_unit(1, 480, 480, 2)];
    let described = [&[block(2, &programme)], &units[..]].concat();
    let bytes = file(&head_payload(0, 480, 64, 960, 2), &described);
    let second = cuts(&bytes)[3];
    let mut bridge = new_bridge(false);
    let result = push(&mut bridge, &bytes[..second]);
    assert!(result.frames.is_empty());
    assert!(result.error_message.contains("ambisonic"), "{}", result.error_message);
    assert!(bridge.configure("presentation".into(), "1".into()));
    let result = push(&mut bridge, &bytes[second..]);
    assert_eq!((result.frames.len(), result.error_message.as_str()), (1, ""));
}

/// A unit of silence: nothing is coded.
fn silent_unit(index: u64, start: u64, count: u64, elements: u64) -> Vec<u8> {
    let blocks: Vec<_> = (0..elements).map(|element| audio(element, &[])).collect();
    unit(index, start, count, 0, &blocks)
}

/// Silence takes a few bytes a second: a packet of 64 KiB may hold hours of it.
#[test]
fn what_one_packet_gives_is_bounded() {
    const COUNT: u64 = 960_000;
    const UNITS: u64 = 6;
    let head = head_payload(0, COUNT, 4800, COUNT * UNITS, 17);
    let units: Vec<_> =
        (0..UNITS).map(|index| silent_unit(index, index * COUNT, COUNT, 17)).collect();
    let bytes = file(&head, &units);
    let mut bridge = new_bridge(true);
    let (mut length, mut packets) = (0, 0);
    let mut next = &bytes[..];
    while length < COUNT * UNITS {
        let result = push(&mut bridge, std::mem::take(&mut next));
        assert_eq!(result.error_message.as_str(), "");
        assert!(result.frames.iter().all(|frame| !frame.is_new_segment));
        let samples: usize = result.frames.iter().map(|frame| frame.pcm.len()).sum();
        assert!(samples > 0 && samples <= (1 << 25) + (1 << 24), "{samples} samples");
        length += samples as u64 / 17;
        packets += 1;
    }
    assert_eq!((length, packets), (COUNT * UNITS, 2));
    assert!(push(&mut bridge, &[]).frames.is_empty());

    // A host that has no more packets gives empty ones.
    let head = head_payload(0, COUNT, 4800, COUNT * 4, 12);
    let units: Vec<_> = (0..4).map(|index| silent_unit(index, index * COUNT, COUNT, 12)).collect();
    let mut bridge = new_bridge(true);
    let first = push(&mut bridge, &file(&head, &units)).frames;
    let rest = push(&mut bridge, &[]).frames;
    let length = |frames: &[RDecodedFrame]| samples_of(frames)[0].len() as u64;
    assert_eq!((length(&first), length(&rest)), (COUNT * 3, COUNT));
    assert!(push(&mut bridge, &[]).frames.is_empty());

    // What waits is bounded too.
    let waiting = vec![block(8, &vec![0; 1 << 20]); 66].concat();
    let bytes = [&bytes[..], &waiting].concat();
    // Bytes thrown away are always told.
    for strict in [false, true] {
        let result = push(&mut new_bridge(strict), &bytes);
        assert!(result.error_message.contains("too much"), "{}", result.error_message);
    }
}

/// The header of a new stream is damaged: that of the last one does not serve.
#[test]
fn a_damaged_header_does_not_leave_the_last_one() {
    let first = vector("plain");
    let mut second = Parts::of(&first);
    // Another rate; unit counts agree with the first stream.
    let rate = uvs(&[48_000]);
    let at = second.head.windows(rate.len()).position(|bytes| bytes == rate).unwrap();
    second.head.splice(at..at + rate.len(), uvs(&[44_100]));
    let good = second.write();
    let mut damaged = good.clone();
    let end = cuts(&good)[1];
    damaged[end - 1] ^= 1;
    for (strict, reset) in [(false, false), (false, true), (true, false), (true, true)] {
        let mut bridge = new_bridge(strict);
        play_by(&mut bridge, &first, 1000);
        if reset {
            bridge.reset();
        }
        let result = push(&mut bridge, &damaged);
        assert!(result.frames.is_empty() && !result.error_message.is_empty());
        let frames = play_by(&mut bridge, &good, 1000);
        assert!(frames.iter().all(|frame| frame.sampling_frequency == 44_100));
        assert!(samples_of(&frames) == decode(&good).unwrap());
    }
}

/// A block that announces more than it has hides nothing but itself. A UNIT is
/// known by what it holds; for the others, the stream has to go on or to end.
#[test]
fn a_wrong_length_does_not_hide_what_follows() {
    let good = with_programme("plain");
    let expected = decode(&good).unwrap();
    let unit_size = head_of(&good).unit_size;
    let first = cuts(&good)[2];
    let mut unit = good.clone();
    lengthen(&mut unit, first, 250_000);
    let mut skipped = [&good[..first], &block(8, &[7; 3000]), &good[first..]].concat();
    lengthen(&mut skipped, first, 50_000_000);
    for (damaged, lost) in [(&unit, 1), (&skipped, 0)] {
        for size in [100, 5000, 1 << 20] {
            for strict in [false, true] {
                let mut bridge = new_bridge(strict);
                let (samples, told) = play_to_the_end(&mut bridge, damaged, size);
                assert_eq!(told > 0, strict);
                assert!(samples == without(&expected, 0..lost, unit_size));
                assert!(samples_of(&play_by(&mut bridge, &good, size)) == expected);
            }
        }
    }
    // Without an end, a UNIT does as well, and another block once it is over.
    let frames = play_by(&mut new_bridge(false), &skipped[..first], 100);
    assert!(frames.is_empty());
    let mut skipped = [&good[..first], &block(8, &[7; 3000]), &good[first..]].concat();
    lengthen(&mut skipped, first, good.len() as u64 + 100);
    for (damaged, lost) in [(&unit, 1), (&skipped, 0)] {
        let mut bridge = new_bridge(false);
        let bytes = [&damaged[..], &good].concat();
        let frames: Vec<_> =
            bytes.chunks(3000).flat_map(|piece| push(&mut bridge, piece).frames).collect();
        let samples = samples_of(&frames);
        let all = without(&expected, 0..lost, unit_size);
        assert_eq!(samples[0].len(), 2 * expected[0].len(), "{lost} lost");
        assert!((0..all.len()).all(|i| samples[i] == [&all[i][..], &expected[i]].concat()));
    }
    // The last unit of a file, and then another file.
    let mut last = good.clone();
    let units = cuts(&good);
    lengthen(&mut last, units[units.len() - 2], 262_144);
    let mut bridge = new_bridge(false);
    let before = push(&mut bridge, &last).frames;
    let total = expected[0].len();
    let count = total.div_ceil(unit_size);
    assert_eq!(samples_of(&before)[0].len(), (count - 1) * unit_size);
    let after = push(&mut bridge, &good).frames;
    let start = after.iter().position(|frame| frame.is_new_segment).unwrap();
    assert!(samples_of(&after[start..]) == expected);
    let whole = samples_of(before.iter().chain(&after[..start]));
    assert!(whole == without(&expected, count - 1..count, unit_size));
}

/// Claims no level, and units of up to 1 MB.
fn allow_large_units(parts: &mut Parts) {
    *parts.head.last_mut().unwrap() = 0;
    set_head_field(&mut parts.head, 8, 1 << 20);
}

/// What a right block holds is data, even if it looks like a stream, wherever the
/// packets are cut.
#[test]
fn copies_inside_a_right_block_are_not_played() {
    let mut parts = Parts::of(&vector("plain"));
    allow_large_units(&mut parts);
    let good = parts.write();
    let expected = decode(&good).unwrap();
    let cuts = cuts(&good);
    let zeros = vec![0; 18_000];
    let copies = [&good[cuts[1]..cuts[2]], &good[cuts[2]..], &good[..], &good[..cuts[1]]];
    for copy in copies {
        for payload in [[copy, &zeros].concat(), [&zeros, copy].concat()] {
            let elements = vec![&[0, 0, 0, 24, 0][..]; expected.len()];
            let described = block(2, &programme(&elements, &[], &[])); // SOURCE needs it
            let mut files: Vec<_> = [block(8, &payload), [described, block(10, &payload)].concat()]
                .iter()
                .map(|middle| [&good[..cuts[1]], middle, &good[cuts[1]..]].concat())
                .collect();
            for place in [0, parts.units[0].audio.len()] {
                let first = &parts.units[0];
                let mut blocks: Vec<_> = first.audio.iter().map(|(e, d)| audio(*e, d)).collect();
                blocks.insert(place, block(8, &payload));
                let mut units =
                    vec![unit(first.index, first.start, first.count, first.phase, &blocks)];
                units.extend(parts.units[1..].iter().map(UnitParts::write));
                files.push(format::file(&parts.head, &units));
            }
            for file in files {
                assert!(decode(&file).unwrap() == expected);
                for size in [97, 16_384, file.len()] {
                    let (samples, told) = play_to_the_end(&mut new_bridge(true), &file, size);
                    assert!(samples == expected && told == 0, "by {size}");
                }
                // The reader does not know where it is, but a unit comes first.
                if file[cuts[1]] == 3 {
                    let mut bridge = new_bridge(false);
                    play_by(&mut bridge, &file[..cuts[1]], 1000);
                    bridge.reset();
                    push(&mut bridge, &[1; 50]);
                    let (samples, _) = play_to_the_end(&mut bridge, &file[cuts[1]..], 97);
                    assert!(samples == expected);
                }
            }
        }
    }
}

/// The size of the block that these bytes start with.
fn block_size(bytes: &[u8]) -> usize {
    let (code, length, start) = opy_bridge::framing::block_header(bytes).unwrap().unwrap();
    start + length as usize + if code == 3 { 4 } else { 2 }
}

/// Files that this bridge refuses, with these blocks after their header and right checks,
/// what it says of them, and where their header ends.
fn refused_files(blocks: &[Vec<u8>]) -> Vec<(&'static str, Vec<u8>, usize)> {
    refused_files_with(&[], blocks)
}

/// The same with these bytes at the end of their header, after the fields.
fn refused_files_with(trailing: &[u8], blocks: &[Vec<u8>]) -> Vec<(&'static str, Vec<u8>, usize)> {
    let head = |version: u8, tools: u64, unit_size: u64, elements: u64| {
        let mut head = head_payload(tools, unit_size, 64, 0, elements);
        head[0] = version;
        // The level.
        head.push(1);
        head
    };
    let signed = |digit: u8, head: &[u8]| {
        let mut file = file(head, blocks);
        file[3] = digit;
        file
    };
    let signed = |digit: u8, head: &[u8]| signed(digit, &[head, trailing].concat());
    let mut no_level = head(1, 0, 4800, 1);
    *no_level.last_mut().unwrap() = 0;
    let no_signature = |head: &[u8]| signed(b'1', head)[4..].to_vec();
    let mut files = vec![
        ("version 0", signed(b'0', &head(0, 0, 4800, 1))),
        ("version 2", signed(b'2', &head(2, 0, 4800, 1))),
        // The signature and HEAD do not agree.
        ("version 0", signed(b'1', &head(0, 0, 4800, 1))),
        ("version 0", signed(b'0', &head(1, 0, 4800, 1))),
        ("version 0", no_signature(&head(0, 0, 4800, 1))),
        ("version 2", no_signature(&head(2, 0, 4800, 1))),
        ("level", signed(b'1', &no_level)),
        ("tools", signed(b'1', &head(1, 2, 4800, 1))),
        ("unit_size", signed(b'1', &head(1, 0, 5_000_000, 1))),
        ("tools", no_signature(&head(1, 2, 4800, 1))),
        ("unit_size", no_signature(&head(1, 0, 5_000_000, 1))),
    ];
    // A header is there even if it is empty, or stops in its first fields.
    let short = |digit: u8, head: &[u8]| {
        let mut file = [&b"OPY"[..], &[digit], &block(1, head)].concat();
        for block in blocks {
            let mut block = block.clone();
            let fields = unit_fields(&block).filter(|_| block[0] == 3);
            match fields.is_some_and(|(start, end, _)| {
                block[end..end + 2] == opy_decoder::crc16(&block[start..end]).to_le_bytes()
            }) {
                true => seal(&mut block, &identity_of_any(head)),
                false if block[0] == 3 => seal_block(&mut block, &identity_of_any(head)),
                false => {}
            }
            file.extend(block);
        }
        file
    };
    if trailing.is_empty() {
        let first_fields = &head(1, 0, 4800, 1)[..4];
        files.extend([
            ("version 0", short(b'0', &[])),
            ("version 2", short(b'2', &[])),
            ("version 2", short(b'2', &[2])),
            ("the data ends too early", short(b'1', &[])),
            ("the data ends too early", short(b'1', first_fields)),
        ]);
    }
    if !cfg!(feature = "cross-prediction") {
        files.push(("prediction", signed(b'1', &head(1, 1, 4800, 1))));
        files.push(("prediction", no_signature(&head(1, 1, 4800, 1))));
        files.push(("prediction", no_signature(&head(1, 3, 4800, 1))));
    }
    let with_the_end = |(says, file): (_, Vec<u8>)| {
        let from = if file[0] == 1 { 0 } else { 4 };
        let end = from + block_size(&file[from..]);
        (says, file, end)
    };
    files.into_iter().map(with_the_end).collect()
}

/// Gives a refused file in pieces: nothing plays, and each packet says why, from the one
/// that ends its header on.
#[track_caller]
fn stays_refused(bridge: &mut FormatBridgeBox, file: &[u8], says: &str, end: usize, size: usize) {
    for (index, piece) in file.chunks(size).enumerate() {
        let result = push(bridge, piece);
        let told = result.error_message.as_str();
        assert!(result.frames.is_empty(), "{says}, by {size}, piece {index}");
        assert!(index * size + piece.len() < end || told.contains(says), "{says}: {told:?}");
    }
}

/// What may look like a stream inside the blocks of a refused one.
fn copies_of(good: &[u8]) -> [Vec<u8>; 3] {
    let zeros = [0; 3000];
    [good.to_vec(), good[4..].to_vec(), [&zeros[..], good, &zeros].concat()]
}

/// The blocks of a refused stream are opaque: what they hold is never played nor taken for
/// a header, whatever the packets. The next stream plays.
#[test]
fn nothing_inside_a_refused_stream_is_played() {
    let good = vector("plain");
    let expected = decode(&good).unwrap();
    for copy in copies_of(&good) {
        let holds =
            |index: u64| unit(index, index * 4800, 4800, 0, &[audio(0, &[]), block(8, &copy)]);
        let silent = unit(0, 0, 4800, 0, &[audio(0, &[])]);
        let contents = [
            vec![holds(0)],
            vec![holds(0), holds(1), silent.clone()],
            // Another version may write its units in another way, or know these types.
            vec![raw_unit(&[&[0xEE; 40][..], &copy].concat()), silent.clone()],
            vec![block(2, &copy), silent.clone(), block(7, &copy), block(10, &copy)],
            vec![silent, block(8, &copy), block(5, &copy), block(2, &copy)],
        ];
        for blocks in contents {
            for (says, refused, end) in refused_files(&blocks) {
                // Not at the copy: the host would start there.
                let probed = opy_bridge::probe(refused[..].into(), RInputTransport::Raw, 0);
                assert_eq!((probed.verdict, probed.offset), (RProbeVerdict::Claim, 0));
                for size in [61, 16_384, refused.len()] {
                    for strict in [false, true] {
                        let mut bridge = opy_bridge::new_bridge(strict);
                        stays_refused(&mut bridge, &refused, says, end, size);
                        // The next one starts at a block, with its signature or without.
                        let next = if strict { &good[..] } else { &good[4..] };
                        assert!(samples_of(&play_by(&mut bridge, next, size)) == expected);
                    }
                    let mut bridge = opy_bridge::new_bridge(false);
                    let both = [&refused[..], &good].concat();
                    let (samples, _) = play_to_the_end(&mut bridge, &both, size);
                    assert!(samples == expected, "{says}, by {size}");
                }
            }
        }
    }
}

/// So it is if the reader was looking for a place to start from when that stream came.
#[test]
fn nothing_inside_a_refused_stream_is_played_after_damage() {
    let good = vector("plain");
    let units = cuts(&good);
    let noise = Random(11).bytes(700);
    let length = |samples: Samples| samples.first().map_or(0, Vec::len);
    for copy in copies_of(&good) {
        let holds = unit(0, 0, 4800, 0, &[audio(0, &[]), block(8, &copy)]);
        let silent = unit(1, 4800, 4800, 0, &[audio(0, &[])]);
        let other = raw_unit(&[&[0xEE; 40][..], &copy].concat());
        let contents = [
            vec![holds.clone(), silent.clone()],
            vec![holds],
            vec![other],
            vec![block(2, &copy), silent.clone()],
            vec![block(8, &copy), silent],
        ];
        for blocks in contents {
            for (says, refused, _) in refused_files(&blocks) {
                let before = [
                    good[..good.len() - 8].to_vec(),
                    good[..units[2] - 8].to_vec(),
                    noise.clone(),
                    [&good[..], &noise].concat(),
                ];
                for before in before {
                    let play = |bytes: &[u8], size| {
                        let mut bridge = opy_bridge::new_bridge(false);
                        let (samples, _) = play_to_the_end(&mut bridge, bytes, size);
                        (length(samples), bridge)
                    };
                    let bytes = [&before[..], &refused].concat();
                    for size in [61, 16_384, bytes.len()] {
                        let (heard, mut bridge) = play(&bytes, size);
                        assert!(heard <= play(&before, size).0, "{says}, by {size}: {heard}");
                        let told = push(&mut bridge, &refused).error_message;
                        assert!(told.contains(says), "{says}: {told:?}");
                    }
                }
            }
        }
    }
}

/// The same file or stream, with the type of its HEAD on `size` bytes.
fn with_a_long_type(file: &[u8], size: usize) -> Vec<u8> {
    let from = if file.starts_with(b"OPY") { 4 } else { 0 };
    let end = from + block_size(&file[from..]);
    let mut head = vec![0x81];
    head.resize(size - 1, 0x80);
    head.push(0);
    head.extend(&file[from + 1..end - 2]);
    let check = opy_decoder::crc16(&head).to_le_bytes();
    [&file[..from], &head, &check, &file[end..]].concat()
}

/// So it is after damage wherever the input is cut, whatever the size of the first block
/// and however the type of HEAD is written.
#[test]
fn a_refused_stream_is_found_whatever_its_first_block() {
    let good = vector("plain");
    let noise = Random(11).bytes(700);
    let silent = unit(0, 0, 4800, 0, &[audio(0, &[])]);
    let padding = vec![0; 1_100_000];
    let large = [&good[..], &padding].concat();
    let contents = [
        vec![unit(0, 0, 4800, 0, &[audio(0, &[]), block(8, &good)])],
        vec![unit(0, 0, 4800, 0, &[audio(0, &[]), block(8, &good), block(8, &padding)])],
        vec![block(8, &large), silent.clone()],
        vec![block(2, &large), silent.clone()],
        vec![raw_unit(&[&[0xEE; 40][..], &large].concat()), silent],
    ];
    for blocks in contents {
        for (says, refused, _) in refused_files(&blocks) {
            for refused in [refused.clone(), with_a_long_type(&refused, 2)] {
                let from = if refused.starts_with(b"OPY") { 4 } else { 0 };
                let head = from + block_size(&refused[from..]);
                let bytes = [&noise[..], &refused].concat();
                // From the start of HEAD to the first fields of the unit.
                for cut in (0..head + 20).chain([bytes.len() - noise.len() - 1]) {
                    let mut bridge = opy_bridge::new_bridge(false);
                    let (first, last) = bytes.split_at(noise.len() + cut);
                    let mut told = String::new();
                    for piece in [first, last, &[]] {
                        let result = push(&mut bridge, piece);
                        assert!(result.frames.is_empty(), "{says}, cut at {cut} of {head}");
                        told.push_str(&result.error_message);
                    }
                    assert!(told.contains(says), "{says}, cut at {cut}: {told}");
                }
            }
        }
    }
}

/// A small stream that can be played: silence.
fn small_file() -> Vec<u8> {
    let mut head = head_payload(0, 480, 64, 0, 1);
    head.push(1);
    let units: Vec<_> = (0..4).map(|index| silent_unit(index, index * 480, 480, 1)).collect();
    file(&head, &units)
}

/// The header of a refused stream may be long, with fields that are not known: they are
/// data, and so are its blocks. The next stream plays, and so does the last one after a
/// seek.
#[test]
fn nothing_plays_of_a_refused_stream_with_a_long_header() {
    let good = vector("plain");
    let expected = decode(&good).unwrap();
    let small = small_file();
    assert_eq!(play_by(&mut opy_bridge::new_bridge(true), &small, 99).len(), 4);
    let blocks = [
        unit(0, 0, 4800, 0, &[audio(0, &[]), block(8, &good)]),
        block(8, &good),
        unit(1, 4800, 4800, 0, &[audio(0, &[])]),
    ];
    for size in [2048, 5000, 65_000, 65_536, 70_000, 200_000] {
        let mut trailing = [&[0; 700][..], &small, &small[4..]].concat();
        trailing.resize(size, 0);
        for (says, refused, end) in refused_files_with(&trailing, &blocks) {
            // What this version could not play for another reason is not read so far.
            let read = end < 65_536 || says.contains("version") || says == "prediction";
            let says = if read { says } else { "more than 65536 bytes" };
            for shown in [40, 1000, 4096, 65_536, refused.len()] {
                let probed = opy_bridge::probe(refused[..shown].into(), RInputTransport::Raw, 0);
                let whole = shown.min(65_536) >= end || shown == refused.len();
                assert!(probed.offset == 0 && probed.verdict != RProbeVerdict::None);
                assert!(!whole || probed.verdict == RProbeVerdict::Claim, "{says}, {shown}");
            }
            for size in [61, 16_384, refused.len()] {
                let mut bridge = opy_bridge::new_bridge(false);
                stays_refused(&mut bridge, &refused, says, end, size);
                bridge.reset();
                stays_refused(&mut bridge, &refused, says, end, size);
                assert!(samples_of(&play_by(&mut bridge, &good, size)) == expected);
                // Another one was played, which the header holds too.
                let mut bridge = opy_bridge::new_bridge(false);
                play_by(&mut bridge, &small, 99);
                bridge.reset();
                stays_refused(&mut bridge, &refused, says, end, size);
                let both = [&refused[..], &good].concat();
                let (samples, _) = play_to_the_end(&mut opy_bridge::new_bridge(false), &both, size);
                assert!(samples == expected, "{says}, by {size}");
            }
        }
    }
}

/// What follows the fields of a header is ignored (section 2).
#[test]
fn a_long_header_of_this_version_plays() {
    let mut parts = Parts::of(&vector("plain"));
    parts.head.extend(small_file());
    parts.head.resize(3000, 0);
    let good = parts.write();
    let expected = decode(&good).unwrap();
    let noise = Random(11).bytes(700);
    for stream in [&good[..], &good[4..]] {
        for size in [61, 16_384, stream.len()] {
            assert!(samples_of(&play_by(&mut new_bridge(true), stream, size)) == expected);
            let bytes = [&noise[..], stream].concat();
            let (samples, _) = play_to_the_end(&mut new_bridge(false), &bytes, size);
            assert!(samples == expected, "by {size}");
        }
        let probed = opy_bridge::probe(stream.into(), RInputTransport::Raw, 0);
        assert_eq!((probed.verdict, probed.offset), (RProbeVerdict::Claim, 0));
    }
}

/// More than what the reader holds: 64 MiB and one byte, with this stream at both ends.
fn huge_payload(copy: &[u8]) -> Vec<u8> {
    let mut payload = copy.to_vec();
    payload.resize((1 << 26) + 1 - copy.len(), 0);
    payload.extend(copy);
    payload
}

/// A block of a refused stream may be larger than what the reader holds.
#[test]
fn nothing_inside_a_huge_block_of_a_refused_stream_is_played() {
    let good = vector("plain");
    let expected = decode(&good).unwrap();
    let payload = huge_payload(&good);
    let files = refused_files(&[]);
    for (index, code) in [8, 3, 2, 7].into_iter().enumerate() {
        // With a signature and without, and for another reason each time.
        for (says, mut file, end) in [files[index].clone(), files[4 + index].clone()] {
            match code {
                3 => {
                    let mut huge = raw_unit(&payload);
                    let head = [if file[0] == 1 { &b"OPY1"[..] } else { &[] }, &file].concat();
                    seal_block(&mut huge, &identity_of(&head));
                    file.extend(huge);
                }
                _ => file.extend(block(code, &payload)),
            }
            let probed = opy_bridge::probe(file[..].into(), RInputTransport::Raw, 0);
            assert_eq!((probed.verdict, probed.offset), (RProbeVerdict::Claim, 0));
            for size in [16_384, file.len()] {
                let mut bridge = opy_bridge::new_bridge(false);
                stays_refused(&mut bridge, &file, says, end, size);
                assert!(samples_of(&play_by(&mut bridge, &good, 16_384)) == expected);
            }
        }
    }
}

/// So may one of a stream that plays.
#[test]
fn nothing_inside_a_huge_block_is_played() {
    let head = head_payload(0, 480, 64, 0, 1);
    let units: Vec<_> = (0..3).map(|index| silent_unit(index, index * 480, 480, 1)).collect();
    for copy in [vector("plain"), file(&head, &units)] {
        let huge = block(8, &huge_payload(&copy));
        let blocks = [units[0].clone(), huge, units[1].clone(), units[2].clone()];
        let bytes = file(&head, &blocks);
        let expected = decode(&bytes).unwrap();
        for size in [16_384, bytes.len()] {
            assert!(samples_of(&play_by(&mut new_bridge(true), &bytes, size)) == expected);
        }
    }
}

/// Even if it holds a PROGRAMME before the other stream, or starts like a unit of this one.
/// A PROGRAMME does not say whose it is.
#[test]
fn a_huge_block_may_start_like_the_stream_itself() {
    let head = head_payload(0, 480, 64, 0, 1);
    let units: Vec<_> = (0..3).map(|index| silent_unit(index, index * 480, 480, 1)).collect();
    let own = file(&head, &units);
    let start_of = |unit: usize| {
        let unit = &own[cuts(&own)[1 + unit]..];
        let (start, end, _) = unit_fields(unit).unwrap();
        unit[start..end + 2].to_vec()
    };
    let other = vector("plain");
    let described = block(2, &programme(&[&[2, 0, 0, 0, 0, 0]], &[], &[]));
    for start in [described.clone(), start_of(0), start_of(1), [start_of(0), described].concat()] {
        let mut payload = [&start[..], &other].concat();
        payload.resize((1 << 26) + 1, 0);
        for at in [0, 1] {
            let mut blocks = units.clone();
            blocks.insert(at, block(8, &payload));
            let bytes = file(&head, &blocks);
            let expected = decode(&bytes).unwrap();
            for size in [4096, 65_536, bytes.len()] {
                let samples = samples_of(&play_by(&mut new_bridge(true), &bytes, size));
                assert!(samples == expected, "at {at}, by {size}");
            }
        }
    }
}

/// So may a header that is too long to be read, after a stream that plays.
#[test]
fn a_long_header_after_a_stream_may_hold_another_one() {
    let head = head_payload(0, 480, 64, 0, 1);
    let units: Vec<_> = (0..3).map(|index| silent_unit(index, index * 480, 480, 1)).collect();
    let before = file(&head, &units);
    let other = vector("plain");
    let described = block(2, &programme(&[&[2, 0, 0, 0, 0, 0]], &[], &[]));
    for inside in [other.clone(), [&described[..], &other].concat()] {
        let mut long = [&head[..], &inside].concat();
        long.resize(70_000, 0);
        let bytes = [&before[..], &block(1, &long), &units[0]].concat();
        for size in [61, 4096, 65_536, bytes.len()] {
            let mut bridge = new_bridge(false);
            let (samples, _) = play_to_the_end(&mut bridge, &bytes, size);
            assert!(samples == decode(&before).unwrap(), "by {size}");
        }
    }
}

/// A length that is wrong may announce more than will ever come: the units of the stream
/// show it.
#[test]
fn a_huge_wrong_length_does_not_hide_the_stream() {
    let good = with_programme("plain");
    let expected = decode(&good).unwrap();
    let cuts = cuts(&good);
    // Before PROGRAMME, before the units, between them, and before the last one.
    let places = [cuts[1], cuts[2], cuts[4], cuts[cuts.len() - 2]];
    let head = &good[4..cuts[1]];
    for (at, code) in places.into_iter().flat_map(|at| [(at, 8), (at, 1)]) {
        // A HEAD before PROGRAMME would be that of another stream.
        if code == 1 && at == cuts[1] {
            continue;
        }
        for more in [1 << 27, 1 << 40, (1 << 63) - 10_000] {
            let mut damaged = if code == 1 { head.to_vec() } else { block(8, &[7; 3000]) };
            lengthen(&mut damaged, 0, more);
            let bytes = [&good[..at], &damaged, &good[at..]].concat();
            for size in [61, 5000, bytes.len()] {
                let mut bridge = new_bridge(false);
                let (samples, _) = play_to_the_end(&mut bridge, &bytes, size);
                assert!(samples == expected, "type {code} at {at}, {more} more, by {size}");
            }
        }
    }
}

#[test]
fn a_header_with_a_long_type_is_found_after_damage() {
    let good = vector("plain");
    let expected = decode(&good).unwrap();
    let noise = Random(11).bytes(700);
    for size in [2, 3, 9] {
        let file = with_a_long_type(&good, size);
        for stream in [&file[..], &file[4..]] {
            let bytes = [&noise[..], stream].concat();
            for cut in noise.len()..noise.len() + 40 {
                let mut bridge = opy_bridge::new_bridge(false);
                let mut frames = Vec::new();
                for piece in [&bytes[..cut], &bytes[cut..], &[]] {
                    frames.extend(push(&mut bridge, piece).frames);
                }
                assert!(samples_of(&frames) == expected, "{size}, cut at {cut}");
            }
        }
    }
}

/// So it is after a seek in it, to a unit or anywhere, and after damage.
#[test]
fn a_refused_stream_stays_opaque_after_a_seek_or_damage() {
    let good = vector("plain");
    let expected = decode(&good).unwrap();
    for copy in copies_of(&good) {
        let holds =
            |index: u64| unit(index, index * 4800, 4800, 0, &[audio(0, &[]), block(8, &copy)]);
        let small = unit(0, 0, 4800, 0, &[audio(0, &[]), block(8, &[9; 300])]);
        for (says, refused, end) in refused_files(&[small, holds(1), holds(2)]) {
            let first = end + block_size(&refused[end..]);
            let mut damaged = refused.clone();
            damaged[first - 100] ^= 1;
            let mut longer = refused.clone();
            lengthen(&mut longer, end, 1000);
            let mut cut = refused.clone();
            cut.drain(first - 100..first - 50);
            for size in [61, 16_384, refused.len()] {
                for strict in [false, true] {
                    for bytes in [&damaged, &longer, &cut] {
                        let mut bridge = opy_bridge::new_bridge(strict);
                        stays_refused(&mut bridge, bytes, says, end, size);
                        assert!(samples_of(&play_by(&mut bridge, &good, size)) == expected);
                    }
                    for from in [first, first - 200, end] {
                        let mut bridge = opy_bridge::new_bridge(strict);
                        stays_refused(&mut bridge, &refused[..end], says, end, end);
                        bridge.reset();
                        stays_refused(&mut bridge, &refused[from..], says, 0, size);
                        assert!(samples_of(&play_by(&mut bridge, &good, size)) == expected);
                    }
                }
            }
        }
    }
}

/// Nothing is heard of a refused stream given in these parts, and each one after its header
/// says why.
#[track_caller]
fn says_only(bridge: &mut FormatBridgeBox, parts: &[&[u8]], says: &str, what: &str) {
    for part in parts.iter().filter(|part| !part.is_empty()) {
        let result = push(bridge, part);
        let told = result.error_message.as_str();
        assert!(result.frames.is_empty(), "{says}, {what}");
        assert!(told.contains(says), "{says}, {what}: {told:?}");
    }
}

/// A unit of a refused stream is known by its first fields, whatever its length, its number
/// and what it holds, and wherever they are cut: after a seek to it, and after damage.
#[test]
fn a_unit_of_a_refused_stream_is_opaque_whatever_its_size() {
    let good = vector("plain");
    let small = unit(3, 14_400, 4800, 0, &[audio(0, &[]), block(8, &[9; 300])]);
    let held = [audio(0, &[]), block(8, &good)];
    // The one that comes next, one that goes back, and some of another version.
    let units = [
        unit(4, 19_200, 4800, 0, &held),
        unit(1, 4800, 4800, 0, &held),
        unit(4, 19_200, 4800, 0, &[vec![0xEE; 40], good.clone()]),
        unit(4, 19_200, 4800, 1000, &held),
        unit(4, 19_200, 0, 0, &held),
        unit(4, 1 << 60, 4800, 0, &held),
    ];
    for holds in units {
        for (says, whole, end) in refused_files(&[small.clone(), holds]) {
            let at = end + block_size(&whole[end..]);
            for more in [0, 1 << 26, 1 << 40] {
                let mut refused = whole.clone();
                lengthen(&mut refused, at, more);
                let (before, last) = refused.split_at(at);
                for cut in 0..40 {
                    let (first, rest) = last.split_at(cut);
                    let what = format!("{more} more, cut at {cut}");
                    let mut bridge = opy_bridge::new_bridge(false);
                    says_only(&mut bridge, &[before], says, &what);
                    bridge.reset();
                    says_only(&mut bridge, &[first, rest], says, &format!("{what}, seek"));
                    let first = [&[0xFF; 12], first].concat();
                    let mut bridge = opy_bridge::new_bridge(false);
                    says_only(&mut bridge, &[before, &first, rest], says, &what);
                }
            }
        }
    }
}

/// Its other blocks are opaque too after a seek to them, even if they do not come at once.
#[test]
fn a_seek_to_any_block_of_a_refused_stream_plays_nothing() {
    let good = vector("plain");
    let copy = [&[0; 200][..], &good].concat();
    let blocks = [
        block(8, &copy),
        block(2, &copy),
        block(20, &copy),
        block(7, &copy),
        raw_unit(&[&[0xEE; 40][..], &good].concat()),
    ];
    for (says, refused, end) in refused_files(&blocks) {
        let mut from = end;
        for block in &blocks {
            for size in [61, 4096] {
                let mut bridge = opy_bridge::new_bridge(false);
                says_only(&mut bridge, &[&refused[..end]], says, "the header");
                bridge.reset();
                let parts: Vec<_> = refused[from..].chunks(size).collect();
                says_only(&mut bridge, &parts, says, &format!("from {from} on, by {size}"));
            }
            from += block.len();
        }
    }
    // Nor of one that is too long to be held, after a right one.
    for (says, mut refused, end) in refused_files(&[block(8, &[1; 9]), block(8, &copy)]) {
        let second = end + block_size(&refused[end..]);
        lengthen(&mut refused, second, 1 << 26);
        let mut bridge = opy_bridge::new_bridge(false);
        says_only(&mut bridge, &[&refused[..end]], says, "the header");
        bridge.reset();
        let parts: Vec<_> = refused[end..].chunks(61).collect();
        says_only(&mut bridge, &parts, says, "a huge block");
    }
}

/// So they are after one that is damaged, even if its type has become that of a header, and
/// even if its wrong length leads right to the stream that the next one holds.
#[test]
fn a_damaged_block_of_a_refused_stream_does_not_open_the_next_one() {
    let good = vector("plain");
    let small = unit(0, 0, 4800, 0, &[audio(0, &[]), block(8, &[9; 300])]);
    let holds = unit(1, 4800, 4800, 0, &[audio(0, &[]), block(8, &good)]);
    let opaque = block(8, &good);
    let last = unit(2, 9600, 4800, 0, &[audio(0, &[])]);
    for (says, refused, end) in refused_files(&[small.clone(), opaque.clone(), last]) {
        let mut damaged = refused.clone();
        damaged[end + 100] ^= 1;
        let mut a_head = refused.clone();
        a_head[end] = 1;
        let next = end + small.len();
        for size in [61, 4096, refused.len()] {
            for bytes in [&damaged, &a_head] {
                let mut bridge = opy_bridge::new_bridge(false);
                says_only(&mut bridge, &[&bytes[..end]], says, "the header");
                let parts: Vec<_> = bytes[end..].chunks(size).collect();
                says_only(&mut bridge, &parts, says, &format!("by {size}"));
                // The host seeks after the damage.
                let mut bridge = opy_bridge::new_bridge(false);
                says_only(&mut bridge, &[&bytes[..next + 100]], says, "before the seek");
                bridge.reset();
                let parts: Vec<_> = bytes[next..].chunks(size).collect();
                says_only(&mut bridge, &parts, says, &format!("after a seek, by {size}"));
            }
        }
    }
    for (says, mut refused, end) in refused_files(&[small.clone(), holds]) {
        let next = end + small.len();
        let copy = refused.windows(good.len()).position(|bytes| bytes == good).unwrap();
        lengthen(&mut refused, end, (copy - next) as u64);
        for size in [61, 4096, refused.len()] {
            let mut bridge = opy_bridge::new_bridge(false);
            says_only(&mut bridge, &[&refused[..end]], says, "the header");
            let parts: Vec<_> = refused[end..].chunks(size).collect();
            says_only(&mut bridge, &parts, says, &format!("by {size}"));
        }
    }
}

/// A copy of a header in a damaged block, or of what may follow it, does not hide the unit
/// after that block, which shows that a length leading into it is wrong.
#[test]
fn a_header_in_a_damaged_block_does_not_hide_the_next_unit() {
    let good = vector("plain");
    let holds = unit(1, 4800, 4800, 0, &[audio(0, &[]), block(8, &good)]);
    let last = unit(2, 9600, 4800, 0, &[audio(0, &[])]);
    for (says, refused, end) in refused_files(&[holds, last]) {
        let head = &refused[..end];
        let named = [if head.starts_with(b"OPY") { &[][..] } else { b"OPY1" }, head].concat();
        let programme = block(2, b"not one");
        let copies = [
            named.clone(),
            [&named[..], &programme].concat(),
            [&named[..], &[0xEE; 20], &named].concat(),
            [&programme[..], head].concat(),
            named[4..named.len() - 1].to_vec(),
        ];
        let copy = refused.windows(good.len()).position(|bytes| bytes == good).unwrap();
        for (which, held) in copies.iter().enumerate() {
            let held = [&[0xEE; 30][..], held, &[0xEE; 30]].concat();
            for (mut damaged, more) in [block(8, &held), raw_unit(&held)]
                .into_iter()
                .flat_map(|block| [(block.clone(), 0), (block, 1 << 26)])
            {
                let mut next = refused[end..].to_vec();
                let before = next.len();
                lengthen(&mut next, 0, more);
                let added = next.len() - before;
                // It leads to the stream that the next unit holds.
                lengthen(&mut damaged, 0, (copy - end + added) as u64);
                let bytes = [&damaged[..], &next].concat();
                for size in [1, 61, 4096, bytes.len()] {
                    let mut bridge = opy_bridge::new_bridge(false);
                    says_only(&mut bridge, &[head], says, "the header");
                    let heard: usize =
                        bytes.chunks(size).map(|part| push(&mut bridge, part).frames.len()).sum();
                    assert_eq!(heard, 0, "{says}, copy {which}, by {size}, {more} more");
                }
            }
        }
    }
}

/// Bytes added before a unit may be read as one type with its own: it ends where it says all
/// the same, even if it is too long to be held. So does a right block of such a type, and a
/// unit that is damaged further on.
#[test]
fn what_follows_a_huge_block_that_ends_like_a_unit_is_opaque() {
    let good = vector("plain");
    let huge = unit(0, 0, 4800, 0, &[audio(0, &[]), block(8, &vec![0; 1 << 26])]);
    let mut head = head_payload(0, 4800, 64, 0, 1);
    head[0] = 2;
    let mut added = file(&head, &[huge, block(8, &good)]);
    let end = 4 + block_size(&added[4..]);
    // The same bytes in a block of another type, whose check is right.
    let (_, _, start) = opy_bridge::framing::block_header(&added[end..]).unwrap().unwrap();
    let payload = &added[end + start..][..(1 << 26) + 20];
    let copy = [&added[..end], &block(0x182, payload), &block(8, &good)].concat();
    let mut damaged = added.clone();
    damaged[end + 1000] ^= 1;
    added.splice(end..end, [0x85, 0x99]);
    for bytes in [added, copy, damaged] {
        for (size, seek) in [(1 << 20, false), (1 << 24, false), (1 << 20, true)] {
            let mut bridge = opy_bridge::new_bridge(false);
            says_only(&mut bridge, &[&bytes[..end]], "version 2", "the header");
            if seek {
                bridge.reset();
            }
            let parts: Vec<_> = bytes[end..].chunks(size).collect();
            says_only(&mut bridge, &parts, "version 2", &format!("by {size}, seek {seek}"));
        }
    }
}

/// After damage, a refused header without its signature is known as soon as the block after it
/// is there, even a unit of another version that is shorter than the first fields. If it is
/// huge, they are enough, whatever their values.
#[test]
fn a_refused_header_is_known_by_the_unit_after_it() {
    let units = [0, 1, 2].map(|index| unit(index, index * 4800, 4800, 0, &[audio(0, &[])]));
    let head = head_payload(0, 4800, 64, 0, 1);
    let played = file(&head, &units);
    let start = 4 + block_size(&played[4..]);
    let mut other = head;
    other[0] = 2;
    let short = file(&other, &[raw_unit(&[9; 2])]);
    let mut huge = file(&other, &[unit(0, 0, 4800, 1000, &[audio(0, &[])])]);
    lengthen(&mut huge, start, 1 << 26);
    for refused in [short, huge] {
        let first = &played[..start + units[0].len()];
        let mut bridge = opy_bridge::new_bridge(false);
        push(&mut bridge, &[first, &[0xFF; 20], &refused[4..]].concat());
        bridge.reset();
        let held = block(8, &played[start..]);
        let parts: Vec<_> = held.chunks(20).collect();
        says_only(&mut bridge, &parts, "version 2", "after the seek");
    }
}

/// The end of a packet after a seek is not taken for the start of a file, which would say
/// nothing yet, if it is inside what looks like a block.
#[test]
fn a_refused_stream_says_why_after_a_seek_whatever_the_last_byte() {
    for (says, refused, end) in refused_files(&[]) {
        let mut bridge = opy_bridge::new_bridge(false);
        push(&mut bridge, &refused[..end]);
        bridge.reset();
        // The first byte of its check, which has two.
        says_only(&mut bridge, &[&[&[8, 9][..], &[1; 9], b"O"].concat()], says, "a cut check");
    }
}

/// After such a seek, a damaged unit that is found while the end of what looks like a block is
/// awaited is found again once that one is known to be none, wherever the packets are cut.
#[test]
fn a_damaged_unit_found_after_a_seek_does_not_depend_on_the_cuts() {
    let good = vector("plain");
    for (says, refused, end) in refused_files(&[unit(1, 4800, 4800, 0, &[audio(0, &[])])]) {
        let mut damaged = refused[end..].to_vec();
        *damaged.last_mut().unwrap() ^= 1;
        let held = [&[0xFF; 10][..], &damaged, &block(7, &[1; 3])].concat();
        // Two false blocks, then a length that hides all the rest.
        let false_ones = [&[8, 20][..], &[0xFF; 22], &[8, held.len() as u8], &held].concat();
        let bytes = [&false_ones[..], &uvs(&[26, 1 << 40]), &good].concat();
        let mut first = None;
        for size in [1, 61, 4096, bytes.len()] {
            let mut bridge = opy_bridge::new_bridge(false);
            push(&mut bridge, &refused[..end]);
            bridge.reset();
            let frames = bytes.chunks(size).flat_map(|part| push(&mut bridge, part).frames);
            let heard = samples_of(&frames.collect::<Vec<_>>());
            assert!(*first.get_or_insert_with(|| heard.clone()) == heard, "{says}, by {size}");
        }
    }
}

/// A block whose type has become that of a header does not make a refused stream forget that
/// it is refused, even if the host seeks before anything has told that it was no header.
#[test]
fn a_seek_after_a_damaged_type_in_a_refused_stream_plays_nothing() {
    let good = vector("plain");
    let blocks = [block(8, &[1; 40]), block(8, &good)];
    for (says, mut refused, end) in refused_files(&blocks) {
        refused[end] = 1;
        let next = end + blocks[0].len();
        let mut bridge = opy_bridge::new_bridge(false);
        says_only(&mut bridge, &[&refused[..end], &refused[end..]], says, "before the seek");
        bridge.reset();
        says_only(&mut bridge, &[&refused[next..]], says, "after the seek");
    }
}

/// After a seek into a refused stream, bytes that look like a large block give way to two of
/// its units, even after a damaged one: the next stream does not wait.
#[test]
fn a_seek_into_a_refused_stream_does_not_hide_the_next_one() {
    let good = vector("plain");
    let expected = decode(&good).unwrap();
    let one = |index: u64| unit(index, index * 4800, 4800, 0, &[audio(0, &[0; 200])]);
    for (says, refused, end) in refused_files(&[one(0), one(1), one(2)]) {
        let mut bytes = [&[8, 0x80, 0x80, 0x80, 16][..], &refused[end..], &good].concat();
        bytes[5 + 100] ^= 1;
        for size in [61, 4096, bytes.len()] {
            let mut bridge = opy_bridge::new_bridge(false);
            push(&mut bridge, &refused[..end]);
            bridge.reset();
            let frames = bytes.chunks(size).flat_map(|part| push(&mut bridge, part).frames);
            assert!(samples_of(&frames.collect::<Vec<_>>()) == expected, "{says}, by {size}");
        }
    }
}

/// A damaged unit at the end of a refused stream does not hide the next one.
#[test]
fn a_stream_plays_after_a_damaged_refused_one() {
    let good = vector("plain");
    let expected = decode(&good).unwrap();
    let last = unit(0, 0, 4800, 0, &[audio(0, &[]), block(8, &[9; 300])]);
    for (says, refused, end) in refused_files(&[last]) {
        let mut damaged = refused.clone();
        damaged[end + 100] ^= 1;
        let mut longer = refused.clone();
        lengthen(&mut longer, end, 1000);
        for bytes in [&damaged[..], &longer, &refused[..end + 200], &refused[..end + 1]] {
            for size in [1, 61, 16_384, bytes.len() + good.len()] {
                let mut bridge = opy_bridge::new_bridge(false);
                let (samples, _) = play_to_the_end(&mut bridge, &[bytes, &good].concat(), size);
                assert!(samples == expected, "{says}, by {size}");
            }
        }
    }
}

/// False units do not use up what it takes to find a real start.
#[test]
fn false_units_do_not_hide_the_next_file() {
    let good = vector("plain");
    let expected = decode(&good).unwrap();
    let head = head_payload(0, 480, 64, 480, 1);
    let mut false_unit = unit(0, 0, 480, 0, &[]);
    seal(&mut false_unit, &identity(&head).unwrap());
    let (start, end, _) = unit_fields(&false_unit).unwrap();
    let fields = &false_unit[start..end + 2];
    let prefix =
        |length: u64, inside: &[u64]| [&uvs(&[3, length])[..], fields, &uvs(inside)].concat();
    let lures: [&[u64]; 3] = [&[], &[5, 40_000], &[8, 49_990]];
    for lure in lures {
        for count in [1, 15, 300] {
            let mut bytes = file(&head, &[]);
            bytes.extend(prefix(900_000, &[]));
            (0..count).for_each(|_| bytes.extend(prefix(50_000, lure)));
            bytes.extend(vec![0; 51_000]);
            bytes.extend(&good);
            for size in [1000, 16_384, bytes.len()] {
                let mut bridge = new_bridge(true);
                let (frames, told) = frames_to_the_end(&mut bridge, &bytes, size);
                // What is left of the first false unit is silent.
                let next = frames.iter().position(|frame| frame.is_new_segment).unwrap();
                assert!(samples_of(&frames[..next]) == vec![vec![0; 480]]);
                assert!(samples_of(&frames[next..]) == expected, "{lure:?} {count} by {size}");
                assert!(told > 0);
            }
        }
    }
}

/// Damage before anything was played is recovered from too.
#[test]
fn the_first_unit_may_be_damaged() {
    let good = with_programme("plain");
    let expected = decode(&good).unwrap();
    let unit_size = head_of(&good).unit_size;
    let cuts = cuts(&good);
    let mut bytes = good.clone();
    bytes[cuts[3] - 1] ^= 1;
    for packets in [vec![0, cuts[2], cuts[3], bytes.len()], vec![0, cuts[3], bytes.len()]] {
        let mut bridge = new_bridge(false);
        let packets = packets.windows(2).map(|packet| &bytes[packet[0]..packet[1]]);
        let frames: Vec<_> = packets.flat_map(|p| play_by(&mut bridge, p, p.len())).collect();
        assert!(samples_of(&frames) == without(&expected, 0..1, unit_size));
    }
}

/// HEAD or PROGRAMME lost: nothing plays (section 11).
#[test]
fn a_lost_description_is_not_done_without() {
    let good = with_programme("plain");
    let expected = decode(&good).unwrap();
    let cuts = cuts(&good);
    let mut other = block(8, &[1, 2, 3]);
    *other.last_mut().unwrap() ^= 1;
    let mut damaged = good[cuts[1]..cuts[2]].to_vec();
    *damaged.last_mut().unwrap() ^= 1;
    let (head, programme, units) = (&good[..cuts[1]], &good[cuts[1]..cuts[2]], &good[cuts[2]..]);
    for (header, plays) in [
        ([head, programme, &other], true),
        ([head, &other, programme], true),
        // It may have been the PROGRAMME.
        ([head, &other, &[]], false),
        ([head, &damaged, &[]], false),
    ] {
        let mut bridge = new_bridge(false);
        let result = push(&mut bridge, &[&header.concat(), units].concat());
        assert_eq!(result.error_message.is_empty(), plays, "{}", result.error_message);
        if plays {
            assert!(samples_of(&result.frames) == expected);
        } else {
            assert!(result.frames.is_empty());
            assert!(result.error_message.contains("description"));
            assert!(!push(&mut bridge, units).error_message.is_empty());
        }
        assert!(samples_of(&play_by(&mut bridge, &good, 5000)) == expected);
    }
}

/// Sections 2, 9 and 11: every check counts. A wrong one is damage, and what is not
/// allowed under a right one stops everything.
#[test]
fn blocks_that_are_not_read_are_verified() {
    let good = with_programme("plain");
    let whole = decode(&good).unwrap();
    let unit_size = head_of(&good).unit_size;
    let cuts = cuts(&good);
    let wrong = |mut block: Vec<u8>| {
        block[5] ^= 1;
        block
    };
    let source = block(10, &uvs(&[0, 1, 120, 0, 0, 0]));
    let programme = good[cuts[1]..cuts[2]].to_vec();
    let with = |at: usize, block: &[u8]| [&good[..at], block, &good[at..]].concat();
    #[derive(PartialEq)]
    enum Then {
        Plays,
        Tells,
        Stops,
    }
    let cases = [
        (with(cuts[2], &source), Then::Plays),
        (with(cuts[2], &wrong(block(8, &[1; 500]))), Then::Tells),
        (with(cuts[3], &wrong(block(8, &[1; 500]))), Then::Tells),
        (with(cuts[3], &wrong(source.clone())), Then::Tells),
        (with(cuts[3], &wrong(block(7, &[1; 500]))), Then::Tells),
        (with(cuts[3], &source), Then::Stops),
        (with(cuts[3], &programme), Then::Stops),
        (with(cuts[3], &block(4, &[1; 500])), Then::Stops),
        (with(cuts[3], &block(7, &[1; 500])), Then::Stops),
    ];
    for (case, (bytes, then)) in cases.iter().enumerate() {
        assert_eq!(decode(bytes).is_ok(), *then == Then::Plays);
        for size in [1, 90, bytes.len()] {
            for strict in [false, true] {
                let mut bridge = new_bridge(strict);
                let (mut frames, mut told) = (Vec::new(), false);
                for piece in bytes.chunks(size) {
                    let result = push(&mut bridge, piece);
                    told |= !result.error_message.is_empty();
                    frames.extend(result.frames);
                }
                let samples = samples_of(&frames);
                if *then == Then::Stops {
                    // There may be no other packet to say it with.
                    assert!(told, "case {case} by {size}");
                    assert_eq!(samples[0].len(), unit_size, "case {case} by {size}");
                    assert!(!push(&mut bridge, &[0]).error_message.is_empty());
                    bridge.reset();
                    let rest = play_by(&mut bridge, &good[cuts[4]..], 5000);
                    assert!(samples_of(&rest) == from_unit(&whole, 2, unit_size));
                } else {
                    assert_eq!(told, strict && *then == Then::Tells, "case {case} by {size}");
                    assert!(samples == whole);
                }
            }
        }
    }
}

/// What counts is what the units hold, not what they could.
#[test]
fn a_short_stream_may_announce_large_units() {
    let bytes = file(&head_payload(0, 960_000, 4800, 100, 20), &[silent_unit(0, 0, 100, 20)]);
    let frames = play(&bytes);
    assert!(samples_of(&frames) == vec![vec![0; 100]; 20]);
}

/// Strict: what is missing is said, and so is a damaged unit after a reset.
#[test]
fn strict_tells_of_every_loss() {
    let good = vector("plain");
    let expected = decode(&good).unwrap();
    let unit_size = head_of(&good).unit_size;
    let cuts = cuts(&good);
    let gap = [&good[..cuts[2]], &good[cuts[3]..]].concat();
    for strict in [false, true] {
        let mut bridge = new_bridge(strict);
        let result = push(&mut bridge, &gap);
        assert_eq!(result.error_message.contains("samples 7000 to 13999 are lost"), strict);
        assert!(samples_of(&result.frames) == without(&expected, 1..2, unit_size));
        assert!(!result.frames.iter().any(|frame| frame.is_new_segment));

        // The same unit again: a host that went back without a word.
        let result = push(&mut bridge, &good[cuts[2]..cuts[3]]);
        assert_eq!(result.error_message.contains("sample 7000 instead of 30000"), strict);
        assert!(result.frames[0].is_new_segment);

        bridge.reset();
        let mut unit = good[cuts[2]..cuts[3]].to_vec();
        *unit.last_mut().unwrap() ^= 1;
        assert_eq!(!push(&mut bridge, &unit).error_message.is_empty(), strict);

        // Bytes that never lead anywhere.
        bridge.reset();
        let noise = vec![1; 1 << 16];
        let told = (0..80).filter(|_| !push(&mut bridge, &noise).error_message.is_empty());
        assert_eq!(told.count(), usize::from(strict));
    }
}

/// Section 11: units are counted too. A number that the missing samples do not allow
/// is a defect in a good unit; a damaged one is lost.
#[test]
fn units_are_counted() {
    let good = Parts::of(&vector("plain"));
    let expected = decode(&good.write()).unwrap();
    let unit_size = head_of(&good.write()).unit_size;
    // Units left out, what is added to the number of the third one, and whether it is
    // possible: from 1 to 7000 samples in each missing unit.
    let cases = [(0, 0, true), (0, 1, false), (1, 0, true), (1, 6999, true), (1, 7000, false)];
    for (missing, more, possible) in cases {
        let mut parts = Parts::of(&vector("plain"));
        allow_large_units(&mut parts);
        parts.units[2..].iter_mut().for_each(|unit| unit.index += more);
        parts.units.drain(1..1 + missing);
        let file = parts.write();
        let third = cuts(&file)[3 - missing];
        let mut bridge = new_bridge(false);
        let (samples, told) = play_to_the_end(&mut bridge, &file, file.len());
        assert_eq!(told > 0, !possible, "{missing} {more}");
        if possible {
            assert!(samples == without(&expected, 1..1 + missing, unit_size));
        }

        // What follows is possible again.
        let mut damaged = file.clone();
        damaged[third + 2000] ^= 1;
        let (samples, told) = play_to_the_end(&mut new_bridge(false), &damaged, file.len());
        assert_eq!((samples[0].len(), told), (expected[0].len(), 0), "{missing} {more}");
    }
}

/// A long hole is given little by little; a longer one is another place.
#[test]
fn holes_are_filled_up_to_a_minute() {
    let head = head_payload(0, 48_000, 4800, 0, 40);
    // As few units are missing as can hold the samples.
    let last = |start: u64| silent_unit(start.div_ceil(48_000), start, 100, 40);
    let play = |start: u64| {
        let bytes = file(&head, &[silent_unit(0, 0, 48_000, 40), last(start)]);
        let mut bridge = new_bridge(false);
        let (mut frames, mut calls) = (Vec::new(), 0);
        let mut next = &bytes[..];
        loop {
            let result = push(&mut bridge, std::mem::take(&mut next));
            assert!(result.error_message.is_empty());
            if result.frames.is_empty() {
                break;
            }
            let samples: usize = result.frames.iter().map(|frame| frame.pcm.len()).sum();
            assert!(samples <= (1 << 25) + (1 << 24));
            frames.extend(result.frames);
            calls += 1;
        }
        let length: u64 = frames.iter().map(|frame| u64::from(frame.sample_count)).sum();
        (length, calls, frames.iter().filter(|frame| frame.is_new_segment).count())
    };
    let minute = 61 * 48_000;
    assert_eq!(play(minute), (minute + 100, 4, 0));
    assert_eq!(play(minute + 1), (48_000 + 100, 1, 1));

    // A seek leaves the silence, and the unit that waits.
    let bytes = file(&head, &[silent_unit(0, 0, 48_000, 40), last(minute)]);
    let mut bridge = new_bridge(false);
    push(&mut bridge, &bytes);
    bridge.reset();
    assert!(push(&mut bridge, &[]).frames.is_empty());
}

/// A defect under right checks is no damage: it stops everything, until a seek.
/// Such a block is data too, and so is what comes after it, up to the next stream.
#[test]
fn nothing_inside_a_forbidden_block_is_played() {
    let good = vector("plain");
    let expected = decode(&good).unwrap();
    let mut head = head_payload(0, 4800, 64, 0, 1);
    head.push(3);
    let silent = |index: u64| unit(index, index * 4800, 4800, 0, &[audio(0, &[])]);
    for copy in copies_of(&good) {
        let holds = unit(2, 9600, 4800, 0, &[audio(0, &[]), block(8, &copy)]);
        for code in [4, 5, 6, 14, 15, 301] {
            let stopped = file(&head, &[silent(0), block(code, &copy), silent(1), holds.clone()]);
            for size in [61, 16_384, stopped.len()] {
                for strict in [false, true] {
                    let mut bridge = opy_bridge::new_bridge(strict);
                    let (samples, _) = play_to_the_end(&mut bridge, &stopped, size);
                    let heard = samples.first().map_or(0, Vec::len);
                    assert!(samples.len() < 2 && heard <= 4800, "type {code}, by {size}");
                    let (samples, _) = play_to_the_end(&mut bridge, &good, size);
                    assert!(samples == expected, "after type {code}, by {size}");
                }
            }
        }
    }
}

#[test]
fn a_defect_under_right_checks_stops() {
    let good = with_programme("plain");
    let expected = decode(&good).unwrap();
    let unit_size = head_of(&good).unit_size;
    let cuts = cuts(&good);
    // The same element twice.
    let mut wrong = unit(1, 7000, 7000, 0, &[audio(0, &[]), audio(0, &[])]);
    seal(&mut wrong, &identity_of(&good));
    let bytes = [&good[..cuts[3]], &wrong, &good[cuts[4]..]].concat();
    let mut bridge = new_bridge(false);
    let frames = push(&mut bridge, &bytes).frames;
    assert!(samples_of(&frames)[0].len() == unit_size);
    assert!(!push(&mut bridge, &good[cuts[4]..cuts[5]]).error_message.is_empty());
    bridge.reset();
    let frames = play_by(&mut bridge, &good[cuts[4]..], 1000);
    assert!(samples_of(&frames) == from_unit(&expected, 2, unit_size));
}

/// One wrong bit after the header, wherever it is, costs one unit at most.
#[test]
fn one_wrong_bit_costs_one_unit() {
    let good = with_programme("plain");
    let expected = decode(&good).unwrap();
    let total = expected[0].len();
    let unit_size = head_of(&good).unit_size;
    let cuts = cuts(&good);
    let mut random = Random(5);
    // Every bit of what precedes the payload of each unit, and others.
    let starts = cuts[2..cuts.len() - 1].iter().flat_map(|&cut| cut..cut + 9);
    let mut bits: Vec<usize> = starts.flat_map(|at| 8 * at..8 * at + 8).collect();
    bits.extend(
        (0..60).map(|_| 8 * cuts[2] + random.below(8 * (good.len() - cuts[2]) as u64) as usize),
    );
    for bit in bits {
        let mut bytes = good.clone();
        bytes[bit / 8] ^= 1 << (bit % 8);
        // The next file is what shows that the last unit was the damaged one.
        bytes.extend(&good);
        let mut bridge = new_bridge(false);
        let size = 1 + random.below(3000) as usize;
        let (samples, _) = play_to_the_end(&mut bridge, &bytes, size);
        let first = samples[0].len() - total;
        assert!(first >= total - unit_size, "bit {bit}: {first} samples of {total}");
        assert!(samples.iter().zip(&expected).all(|(got, all)| got.ends_with(all)));
        // What comes before is in time, but for one unit at most.
        let silent = |unit: usize| without(&expected, unit..unit + 1, unit_size);
        let units = 0..total.div_ceil(unit_size);
        let fits = |unit: usize| {
            // The place of the first one is not known if nothing is left of it.
            let from = if unit == 0 && first < total { unit_size } else { 0 };
            let kept = |(got, (all, silent)): (&Vec<i32>, (&Vec<i32>, &Vec<i32>))| {
                all[from..].starts_with(&got[..first]) || silent[from..].starts_with(&got[..first])
            };
            samples.iter().zip(expected.iter().zip(&silent(unit))).all(kept)
        };
        assert!(units.into_iter().any(fits), "bit {bit}");
    }
}

/// A programme of one element, and one unit of 480 samples.
fn single(element: &[u8]) -> Vec<u8> {
    let blocks = [block(2, &programme(&[element], &[], &[])), silent_unit(0, 0, 480, 1)];
    file(&head_payload(0, 480, 64, 480, 1), &blocks)
}

/// A left channel.
const LEFT: &[u8] = &[0, 0, 0, 0, 0];

/// The host asks what the channels are after the packet, and applies the answer from
/// the first frame of a segment on.
#[test]
fn one_packet_gives_one_programme() {
    let (first, second) = (described(), single(LEFT));
    let mut bridge = new_bridge(true);
    let result = push(&mut bridge, &[&first[..], &second, &second].concat());
    assert_eq!(result.error_message.as_str(), "");
    assert_eq!(samples_of(&result.frames), vec![vec![0; 480]; 3]);
    assert!(bridge.has_objects());
    assert_eq!((bridge.fixed_channel_poses().len(), bridge.channel_tags().len()), (1, 1));
    // What waits comes with the next packet, even an empty one. The same programme
    // again needs no other.
    let result = push(&mut bridge, &[]);
    assert_eq!(samples_of(&result.frames), vec![vec![0; 960]; 1]);
    assert!(result.frames[0].is_new_segment);
    assert!(!bridge.has_objects() && bridge.channel_tags().is_empty());
    assert!(push(&mut bridge, &[]).frames.is_empty());

    // The last packet of a stream: the end of one programme, then all of another.
    // The interface does not tell that nothing follows.
    let head = head_payload(0, 480, 64, 960, 1);
    let object = block(2, &programme(&[&[1, 0, 0]], &[], &[]));
    let units = [silent_unit(0, 0, 480, 1), silent_unit(1, 480, 480, 1)];
    let long = file(&head, &[&[object][..], &units].concat());
    let last = long.len() - units[1].len();
    let mut bridge = new_bridge(false);
    assert_eq!(push(&mut bridge, &long[..last]).frames.len(), 1);
    assert!(bridge.has_objects());
    let frames = push(&mut bridge, &[&long[last..], &second].concat()).frames;
    let segments: Vec<_> = frames.iter().map(|frame| frame.is_new_segment).collect();
    assert_eq!(segments, [false, true]);
    assert!(!bridge.has_objects());
    // A third programme waits; so does the second one after a seek, since the host has
    // forgotten the first.
    let mut bridge = new_bridge(false);
    push(&mut bridge, &long[..last]);
    let result = push(&mut bridge, &[&long[last..], &second, &first].concat());
    assert_eq!(result.frames.len(), 2);
    assert_eq!(samples_of(&push(&mut bridge, &[]).frames).len(), 3);
    let mut bridge = new_bridge(false);
    push(&mut bridge, &long[..last]);
    bridge.reset();
    let result = push(&mut bridge, &[&long[last..], &first].concat());
    assert_eq!(result.frames.len(), 1);
    // Two programmes that the host cannot tell apart by its question need no other
    // packet.
    let right = single(&[0, 0, 0, 1, 0]);
    let frames = push(&mut new_bridge(false), &[&second[..], &right].concat()).frames;
    assert_eq!(frames.len(), 2);
    assert!(frames[1].is_new_segment && frames[0].channel_labels != frames[1].channel_labels);
    // Objects are seen in the frames.
    let object = single(&[1, 0, 0]);
    let frames = push(&mut new_bridge(false), &[&object[..], &second].concat()).frames;
    assert_eq!(frames.len(), 2);

    // A seek leaves it.
    push(&mut bridge, &[&first[..], &second].concat());
    bridge.reset();
    assert!(push(&mut bridge, &[]).frames.is_empty());
}

/// The host still has what it was told before the stream that could not be played.
#[test]
fn a_segment_begins_after_a_refused_programme() {
    let refused = single(&[2, 0, 0, 0, 0, 0]);
    let mut bridge = new_bridge(false);
    assert!(!push(&mut bridge, &described()).frames.is_empty());
    let result = push(&mut bridge, &[refused, single(LEFT)].concat());
    assert!(result.frames[0].is_new_segment);
    assert!(!result.frames[1..].iter().any(|frame| frame.is_new_segment));
}

/// What the channels of the frames are does not depend on what comes after them.
#[test]
fn a_refused_programme_leaves_the_last_declaration() {
    let refused = single(&[2, 0, 0, 0, 0, 0]);
    let mut bridge = new_bridge(false);
    let result = push(&mut bridge, &[described(), refused].concat());
    assert!(!result.frames.is_empty() && result.error_message.is_empty());
    assert!(bridge.has_objects());
    assert_eq!((bridge.fixed_channel_poses().len(), bridge.channel_tags().len()), (1, 1));
}

/// The same if only a unit shows that the stream cannot be played. It is told, and
/// the next stream comes with the next packet.
#[test]
fn a_segment_begins_after_a_refused_unit() {
    let motion = [audio(0, &[]), block(4, &[0])];
    let refused = file(&head_payload(0, 480, 64, 480, 1), &[unit(0, 0, 480, 0, &motion)]);
    for apart in [false, true] {
        let mut bridge = new_bridge(false);
        assert!(!push(&mut bridge, &described()).frames.is_empty());
        if apart {
            assert!(!push(&mut bridge, &refused).error_message.is_empty());
        }
        let result = push(&mut bridge, &[&refused[..], &single(LEFT)].concat());
        assert!(result.frames.is_empty() && !result.error_message.is_empty());
        let result = push(&mut bridge, &[]);
        assert!(!result.did_reset && result.error_message.is_empty());
        assert!(result.frames[0].is_new_segment);
        assert!(!result.frames[1..].iter().any(|frame| frame.is_new_segment));
    }
}

/// Section 6.2 has no bounds for the angles: two of them may say one direction.
#[test]
fn poses_are_the_same_direction_whatever_the_angles() {
    for (said, expected) in [
        ([-3000, 1000], (-30.0, 10.0)),
        ([0, 36_000], (0.0, 0.0)),
        ([3000, 9000], (30.0, 90.0)),
        ([3000, 10_000], (-150.0, 80.0)),
        ([-3000, -10_000], (150.0, -80.0)),
        ([3000, 18_000], (-150.0, 0.0)),
        ([36_000 * 5 + 100, -36_000 * 7 - 9000], (1.0, -90.0)),
    ] {
        let mut element = vec![0, 0, 0, 0, 1];
        said.iter().for_each(|&angle| put_sv(&mut element, angle));
        let mut bridge = new_bridge(true);
        push(&mut bridge, &single(&element));
        let poses = bridge.fixed_channel_poses();
        assert_eq!((poses[0].azimuth_deg, poses[0].elevation_deg), expected, "{said:?}");
    }
}

/// The names go with every new segment: they count too.
#[test]
fn long_names_are_bounded() {
    let mut element = vec![1, 0];
    put_str(&mut element, &"n".repeat(1_000_000));
    // Each unit goes back to the start, as after a seek.
    let units = vec![silent_unit(0, 0, 1, 1); 400];
    let blocks = [vec![block(2, &programme(&[&element], &[], &[]))], units].concat();
    let bytes = file(&head_payload(0, 1, 64, 800, 1), &blocks);
    let mut bridge = new_bridge(false);
    let (mut next, mut played) = (&bytes[..], 0);
    while played < 400 {
        let result = push(&mut bridge, std::mem::take(&mut next));
        let metadata = result.frames.iter().flat_map(|frame| &frame.metadata);
        let names = metadata.flat_map(|metadata| &metadata.name_updates);
        let bytes: usize = names.map(|update| update.name.len()).sum();
        assert!(bytes > 0 && bytes <= 4 * (1 << 25) + 1_000_000, "{bytes} bytes of names");
        played += result.frames.len();
    }
}

/// However much was read for nothing before, a unit is only believed once the blocks
/// inside are.
#[test]
fn the_blocks_inside_are_always_verified() {
    let good = with_programme("plain");
    let cuts = cuts(&good);
    let (cut, next) = (cuts[2], cuts[3]);
    let expected = decode(&good).unwrap();
    // A false unit under a right check holds the first one.
    let inside = [&[1, 1][..], &good[cut..next]].concat();
    let start = start_of_a_unit(&good[cut..], 0).split_off(2);
    let mut false_unit = block(3, &[&start[..], &inside].concat());
    false_unit.extend([0; 2]);
    seal_block(&mut false_unit, &identity_of(&good));
    let pairs = pair_with_a_false_unit(&good[cut..]).repeat(4000);
    let bytes = [&good[..cut], &[0xFF; 9], &pairs, &false_unit, &good[next..]].concat();
    for size in [4096, 65_536, bytes.len()] {
        let (samples, _) = play_to_the_end(&mut new_bridge(false), &bytes, size);
        assert!(samples == expected, "by {size}");
        let mut bridge = new_bridge(false);
        assert!(play_by(&mut bridge, &good[..cut], size).is_empty());
        bridge.reset();
        let (samples, _) = play_to_the_end(&mut bridge, &bytes[cut..], size);
        assert!(samples == expected, "by {size}, after a seek");
    }
}

/// Three units of silence, of five slices, five, and two and a bit.
fn long_units() -> Vec<u8> {
    let units = [(0, 0, 9600), (1, 9600, 9600), (2, 19_200, 3900)];
    let mut blocks = vec![block(2, &programme(&[&[1, 0, 0]], &[], &[]))];
    blocks.extend(units.map(|(index, start, count)| silent_unit(index, start, count, 1)));
    file(&head_payload(0, 9600, 64, 23_100, 1), &blocks)
}

#[test]
fn a_host_that_asks_gets_units_in_slices() {
    let files = playable().into_iter().map(vector).chain([long_units()]);
    for file in files {
        let (header, units) = header_and_units(&file);
        let (mut bridge, mut other) = (new_bridge(true), new_bridge(true));
        for _ in 0..2 {
            assert!(push(&mut bridge, header).frames.is_empty());
            assert!(push(&mut bridge, &[]).frames.is_empty());
            let slices = play_in_slices(&mut bridge, &units);
            for slice in &slices {
                let samples: u32 = slice.iter().map(|frame| frame.sample_count).sum();
                let rate = slice[0].sampling_frequency;
                assert!(samples < rate / SLICES_PER_SECOND + rate / 100);
            }
            let whole = play_by(&mut other, &file, file.len());
            assert!(text(&joined(slices)) == text(&whole));
            // What is left at a seek is not played after it.
            bridge.reset();
            push(&mut bridge, units[0]);
            bridge.reset();
            other.reset();
        }
        // The choice does not hold without the header: a unit comes whole.
        for unit in &units {
            let frames = push(&mut bridge, unit).frames;
            assert!(text(&frames) == text(&push(&mut other, unit).frames));
        }
    }
    let file = long_units();
    let (header, units) = header_and_units(&file);
    let mut bridge = new_bridge(true);
    push(&mut bridge, header);
    push(&mut bridge, &[]);
    assert_eq!(play_in_slices(&mut bridge, &units).len(), 5 + 5 + 3);
}

#[test]
fn a_host_that_does_not_ask_gets_whole_units() {
    let file = long_units();
    let (header, units) = header_and_units(&file);
    let mut bridge = new_bridge(true);
    push(&mut bridge, header);
    let mut frames = Vec::new();
    for unit in &units {
        frames.extend(push(&mut bridge, unit).frames);
        // Too late to mean that.
        assert!(push(&mut bridge, &[]).frames.is_empty());
    }
    assert_eq!(text(&frames), text(&play(&file)));
}

/// What the channels are is asked after each packet: it has to fit its frames.
#[test]
fn a_packet_before_the_end_of_the_last_one_waits() {
    let (first, second) = (long_units(), single(LEFT));
    let (header, units) = header_and_units(&first);
    let packets = [&units[..], &[&second], &units[..1], &[&second, &second]].concat();
    let mut whole = new_bridge(true);
    push(&mut whole, header);
    let expected: Vec<_> = [&units[..], &[&second]].concat();
    let expected: Vec<_> =
        expected.iter().flat_map(|packet| push(&mut whole, packet).frames).collect();

    // Asks after every so many packets, then until nothing is left.
    for every in 1..=packets.len() + 1 {
        let mut bridge = new_bridge(true);
        push(&mut bridge, header);
        push(&mut bridge, &[]);
        let mut frames = Vec::new();
        let mut take = |data: &[u8]| {
            let result = push(&mut bridge, data);
            assert_eq!(result.error_message.as_str(), "");
            for frame in &result.frames {
                let object = frame.channel_labels[0] == RChannelLabel::Object;
                assert_eq!(bridge.has_objects(), object, "every {every}");
            }
            let some = !result.frames.is_empty();
            frames.extend(result.frames);
            some
        };
        for (index, packet) in packets[..4].iter().enumerate() {
            take(packet);
            if (index + 1) % every == 0 {
                take(&[]);
            }
        }
        while take(&[]) {}
        assert_eq!(text(&frames), text(&expected), "every {every}");
    }
}

/// The host has the times of the container: silence from here would come twice.
#[test]
fn a_host_that_asks_fills_the_holes() {
    let file = with_programme("plain");
    let expected = decode(&file).unwrap();
    let unit_size = head_of(&file).unit_size;
    let (header, units) = header_and_units(&file);
    let left = [&units[..1], &units[2..]].concat();
    let mut bridge = new_bridge(false);
    push(&mut bridge, header);
    push(&mut bridge, &[]);
    let frames = joined(play_in_slices(&mut bridge, &left));
    let kept: Samples = expected
        .iter()
        .map(|samples| [&samples[..unit_size], &samples[2 * unit_size..]].concat())
        .collect();
    assert!(samples_of(&frames) == kept);
    let segments: Vec<_> = frames.iter().filter(|frame| frame.is_new_segment).collect();
    assert_eq!(segments.len(), 1);

    // Any other host hears the silence.
    let mut bridge = new_bridge(false);
    push(&mut bridge, header);
    let frames: Vec<_> = left.iter().flat_map(|unit| push(&mut bridge, unit).frames).collect();
    assert!(samples_of(&frames) == without(&expected, 1..2, unit_size));
}

/// A unit cut short ends with the empty packet: its frames come then.
#[test]
fn a_host_that_asks_gets_what_is_left_of_a_damaged_unit() {
    let file = with_programme("plain");
    let expected = decode(&file).unwrap();
    let unit_size = head_of(&file).unit_size;
    let (header, mut units) = header_and_units(&file);
    units[1] = &units[1][..units[1].len() / 2];
    let mut bridge = new_bridge(false);
    push(&mut bridge, header);
    push(&mut bridge, &[]);
    let samples = samples_of(&joined(play_in_slices(&mut bridge, &units)));
    for (samples, expected) in samples.iter().zip(&expected) {
        assert_eq!(samples.len(), expected.len());
        assert!(samples[..unit_size] == expected[..unit_size]);
        assert!(samples[2 * unit_size..] == expected[2 * unit_size..]);
    }
}

/// A host drops them: a slice alone would leave the rest without what it said.
#[test]
fn frames_that_come_with_an_error_are_not_cut() {
    let file = long_units();
    let (header, units) = header_and_units(&file);
    let mut bridge = new_bridge(true);
    push(&mut bridge, header);
    push(&mut bridge, &[]);
    play_in_slices(&mut bridge, &units[..1]);
    let result = push(&mut bridge, units[2]);
    assert!(result.error_message.contains("samples 9600 to 19199 are lost"));
    assert_eq!(samples_of(&result.frames)[0].len(), 3900);
    assert!(push(&mut bridge, &[]).frames.is_empty());
}

/// Without a whole header before it, an empty packet only ends the stream.
#[test]
fn the_end_of_a_stream_asks_for_nothing() {
    let file = long_units();
    let (header, units) = header_and_units(&file);
    let mut long = block(8, &[7; 3000]);
    lengthen(&mut long, 0, 1000);
    for start in [&header[..header.len() - 1], &[header, &long].concat()] {
        let mut bridge = new_bridge(false);
        push(&mut bridge, start);
        push(&mut bridge, &[]);
        push(&mut bridge, header);
        let samples = samples_of(&push(&mut bridge, units[0]).frames);
        assert_eq!(samples[0].len(), 9600);
    }
    // Nor does it after a seek.
    let mut bridge = new_bridge(false);
    push(&mut bridge, header);
    bridge.reset();
    push(&mut bridge, &[]);
    assert_eq!(samples_of(&push(&mut bridge, units[0]).frames)[0].len(), 9600);
}

/// What ends a unit is not what ends the stream: the next one is not the first.
#[test]
fn damage_is_the_same_in_slices() {
    let file = with_programme("plain");
    let (header, units) = header_and_units(&file);
    for index in 0..units.len() {
        for part in 1..8 {
            let mut unit = units[index].to_vec();
            let middle = unit.len() * part / 8;
            unit[middle] ^= 4;
            let mut damaged = units.clone();
            damaged[index] = &unit;
            let (mut asks, mut other) = (new_bridge(false), new_bridge(false));
            for bridge in [&mut asks, &mut other] {
                push(bridge, header);
            }
            push(&mut asks, &[]);
            for unit in damaged {
                let first = push(&mut asks, unit).frames;
                let whole = push(&mut other, unit).frames;
                assert_eq!(first.is_empty(), whole.is_empty(), "unit {index}, part {part}");
                let mut frames: Vec<_> = first.into_iter().collect();
                loop {
                    let rest = push(&mut asks, &[]).frames;
                    if rest.is_empty() {
                        break;
                    }
                    frames.extend(rest);
                }
                assert!(text(&frames) == text(&whole), "unit {index}, part {part}");
            }
        }
    }
}

#[test]
fn a_block_after_a_unit_in_slices_is_only_data() {
    let file = with_programme("plain");
    let (header, units) = header_and_units(&file);
    let mut data = vec![0; 3 << 20];
    data.extend(units[3]);
    let packet = [&block(8, &data), units[1]].concat();
    let (mut asks, mut other) = (new_bridge(true), new_bridge(true));
    push(&mut asks, header);
    push(&mut asks, &[]);
    push(&mut other, header);
    let slices = play_in_slices(&mut asks, &[units[0], &packet]);
    let whole = [units[0], &packet].map(|packet| push(&mut other, packet).frames);
    let whole: Vec<_> = whole.into_iter().flatten().collect();
    assert!(text(&joined(slices)) == text(&whole));
}

#[test]
fn the_end_after_a_damaged_first_unit_asks_for_nothing() {
    let file = long_units();
    let (header, units) = header_and_units(&file);
    for bit in 0..units[0].len() * 8 {
        let mut unit = units[0].to_vec();
        unit[bit / 8] ^= 1 << (bit % 8);
        let mut bridge = new_bridge(false);
        push(&mut bridge, header);
        push(&mut bridge, &unit);
        push(&mut bridge, &[]);
        bridge.reset();
        push(&mut bridge, header);
        let samples = samples_of(&push(&mut bridge, units[0]).frames);
        assert_eq!(samples[0].len(), 9600, "bit {bit}");
    }
}

/// No frames would mean that nothing is left.
#[test]
fn a_header_that_waited_does_not_hide_the_unit_after_it() {
    let file = long_units();
    let (header, units) = header_and_units(&file);
    let mut bridge = new_bridge(true);
    push(&mut bridge, header);
    push(&mut bridge, &[]);
    assert!(!push(&mut bridge, units[0]).frames.is_empty());
    assert!(!push(&mut bridge, header).frames.is_empty());
    assert!(!push(&mut bridge, units[1]).frames.is_empty());
}

/// The units before a hole count for the level, and what is lost is told.
#[test]
fn a_hole_left_to_the_host_changes_nothing_else() {
    let units: Vec<_> = (0..36).map(|index| silent_unit(index, index * 1200, 1200, 1)).collect();
    let mut head = head_payload(0, 1200, 64, 36 * 1200, 1);
    head.push(1); // the level: 20 units in a second
    let file = file(&head, &units);
    let (header, units) = header_and_units(&file);
    let told = |asks: bool| {
        let mut bridge = new_bridge(false);
        push(&mut bridge, header);
        if asks {
            push(&mut bridge, &[]);
        }
        let left = units.iter().enumerate().filter(|(index, _)| *index != 16);
        let mut told = Vec::new();
        for (index, unit) in left {
            let mut data = *unit;
            loop {
                let result = push(&mut bridge, data);
                if !result.error_message.is_empty() {
                    told.push((index, result.error_message.to_string()));
                }
                if result.frames.is_empty() || !asks {
                    break;
                }
                data = &[];
            }
        }
        told
    };
    assert!(!told(false).is_empty());
    assert_eq!(told(true), told(false));

    let file = with_programme("plain");
    let (header, units) = header_and_units(&file);
    let mut damaged = units[2].to_vec();
    let middle = damaged.len() / 2;
    damaged[middle] ^= 1;
    let mut bridge = new_bridge(true);
    push(&mut bridge, header);
    push(&mut bridge, &[]);
    play_in_slices(&mut bridge, &units[..1]);
    let result = push(&mut bridge, &damaged);
    assert!(result.error_message.contains("samples 7000 to 13999 are lost"));
}

/// Right after a header, an empty packet may ask for slices or end a file without any
/// unit. Only the second one in a row tells.
#[test]
fn a_header_without_units_is_told_at_the_second_empty_packet() {
    let file = long_units();
    let (header, _) = header_and_units(&file);
    let mut bridge = new_bridge(true);
    for _ in 0..2 {
        push(&mut bridge, header);
        assert_eq!(push(&mut bridge, &[]).error_message.as_str(), "");
        assert_ne!(push(&mut bridge, &[]).error_message.as_str(), "");
        assert_eq!(push(&mut bridge, &[]).error_message.as_str(), "");
        bridge.reset();
    }
}

/// What is held comes before what a header at the end of its packet could ask.
#[test]
fn a_header_after_a_unit_does_not_hide_what_is_held() {
    let file = long_units();
    let (header, units) = header_and_units(&file);
    let ends = |unit: &[u8]| [unit, header].concat();
    let mut bridge = new_bridge(true);
    push(&mut bridge, header);
    push(&mut bridge, &[]);
    let slices = play_in_slices(&mut bridge, &[&ends(units[0])]);
    assert_eq!(samples_of(&joined(slices))[0].len(), 9600);

    let mut bridge = new_bridge(false);
    push(&mut bridge, header);
    push(&mut bridge, &[]);
    let mut frames = Vec::new();
    for packet in [units[0], &ends(units[1])] {
        frames.extend(push(&mut bridge, packet).frames);
    }
    frames.extend(joined(play_in_slices(&mut bridge, &units[2..])));
    assert_eq!(samples_of(&frames)[0].len(), 23_100);
}

/// The empty packet after a unit ends the unit, not the stream: these bytes are damage,
/// and no new header cut short.
#[test]
fn bytes_after_a_unit_do_not_silence_the_next_ones() {
    let file = with_programme("plain");
    let expected = decode(&file).unwrap();
    let (header, units) = header_and_units(&file);
    let mut damaged = header[4..cuts(&file)[1]].to_vec();
    *damaged.last_mut().unwrap() ^= 1;
    let too_large = [1, 0xFF, 0xFF, 0x7F, 0];
    for added in [&[1][..], b"O", b"OPY", &header[4..12], &damaged, &too_large] {
        let mut bridge = new_bridge(false);
        push(&mut bridge, header);
        push(&mut bridge, &[]);
        let first = [units[0], added].concat();
        let mut frames = Vec::new();
        for unit in [&[&first[..]], &units[1..]].concat() {
            let mut data = unit;
            loop {
                let some = push(&mut bridge, data).frames;
                if some.is_empty() && data.is_empty() {
                    break;
                }
                frames.extend(some);
                data = &[];
            }
        }
        assert!(samples_of(&frames) == expected, "{added:?}");
    }
}

/// The end of a file without any unit may be taken for a host that asks. A reset or
/// the next header forgets it.
#[test]
fn a_file_without_units_changes_nothing_for_the_next_one() {
    let file = with_programme("plain");
    let unit_size = head_of(&file).unit_size;
    let (header, units) = header_and_units(&file);
    let left = [header, units[0], &units[2..].concat()].concat();
    let expected = without(&decode(&file).unwrap(), 1..2, unit_size);
    for resets in [false, true] {
        let mut bridge = new_bridge(false);
        push(&mut bridge, header);
        push(&mut bridge, &[]);
        if resets {
            bridge.reset();
        }
        let mut frames: Vec<_> = push(&mut bridge, &left).frames.into_iter().collect();
        loop {
            let rest = push(&mut bridge, &[]).frames;
            if rest.is_empty() {
                break;
            }
            frames.extend(rest);
        }
        assert!(samples_of(&frames) == expected, "resets: {resets}");
    }
}

#[test]
fn a_seek_forgets_a_packet_that_waits() {
    let file = long_units();
    let (header, units) = header_and_units(&file);
    let mut bridge = new_bridge(true);
    push(&mut bridge, header);
    push(&mut bridge, &[]);
    push(&mut bridge, units[0]);
    push(&mut bridge, units[1]);
    bridge.reset();
    assert!(push(&mut bridge, header).frames.is_empty());
    assert!(push(&mut bridge, &[]).frames.is_empty());
    let frames = joined(play_in_slices(&mut bridge, &units[2..]));
    assert_eq!(samples_of(&frames)[0].len(), 3900);
}

/// Wherever the empty packets are, and wherever the headers: the frames are those that
/// another host gets.
#[test]
fn empty_packets_anywhere_lose_nothing() {
    let files = [long_units(), described(), with_programme("plain")];
    let mut random = Random(17);
    let mut asked = 0;
    for round in 0..3000 {
        let mut packets: Vec<Vec<u8>> = Vec::new();
        for _ in 0..1 + random.below(3) {
            let (header, units) = header_and_units(&files[random.below(3) as usize]);
            // Alone, or at the end of the packet before.
            match packets.last_mut() {
                Some(last) if random.below(3) == 0 => last.extend(header),
                _ => packets.push(header.to_vec()),
            }
            packets.extend(units.iter().map(|unit| unit.to_vec()));
        }
        let mut other = new_bridge(false);
        let expected: Vec<_> =
            packets.iter().flat_map(|packet| push(&mut other, packet).frames).collect();
        let mut bridge = new_bridge(false);
        let mut frames = Vec::new();
        for packet in &packets {
            frames.extend(push(&mut bridge, packet).frames);
            let mut empty = random.below(4) * random.below(8);
            while empty > 0 {
                let some = push(&mut bridge, &[]).frames;
                asked += usize::from(!some.is_empty());
                frames.extend(some);
                empty -= 1;
            }
        }
        for _ in 0..100 {
            frames.extend(push(&mut bridge, &[]).frames);
        }
        assert!(samples_of_all(&frames) == samples_of_all(&expected), "round {round}");
    }
    assert!(asked > 1000);
}

/// The samples one after the other: the number of channels may change.
fn samples_of_all(frames: &[RDecodedFrame]) -> Vec<i32> {
    frames.iter().flat_map(|frame| frame.pcm.iter().copied()).collect()
}

/// A header lost at the end of a unit's packet is told once the unit is given, even if
/// nothing follows.
#[test]
fn a_header_lost_after_a_unit_is_told_after_its_slices() {
    let file = with_programme("plain");
    let (header, units) = header_and_units(&file);
    let mut lost = header[4..].to_vec();
    lost[cuts(&file)[1] - 5] ^= 1;
    // The PROGRAMME shows that it was a new one, or the number of the unit.
    for (magic, last) in [(&[][..], &[][..]), (&[], units[0]), (b"OPY1", &[]), (b"OPY1", units[0])]
    {
        let packet = [units[0], magic, &lost, last].concat();
        let (mut bridge, mut other) = (new_bridge(false), new_bridge(false));
        push(&mut bridge, header);
        push(&mut bridge, &[]);
        push(&mut other, header);
        let whole = push(&mut other, &packet);
        assert_eq!(whole.error_message.as_str(), "");
        let error = push(&mut other, &[]).error_message;
        assert_ne!(error.as_str(), "");
        let (mut frames, mut data) = (Vec::new(), &packet[..]);
        let told = loop {
            let result = push(&mut bridge, data);
            if result.frames.is_empty() {
                break result.error_message;
            }
            assert_eq!(result.error_message.as_str(), "");
            frames.extend(result.frames);
            data = &[];
        };
        assert!(samples_of(&frames) == samples_of(&whole.frames));
        assert_eq!(told, error);
    }
}
