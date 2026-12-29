// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright 2026 The OPY format authors

//! What a host hears does not depend on where its packets are cut, and nothing is lost
//! without a word.

mod common;

use common::format::writer::*;
use common::format::*;
use common::*;
use opy_decoder::{Grid, System};

/// The files of a folder of vectors that this build can read.
fn vectors(folder: &str) -> Vec<(String, Vec<u8>)> {
    let path = format!("{}/../vectors/v1/{folder}", env!("CARGO_MANIFEST_DIR"));
    let mut names: Vec<_> = std::fs::read_dir(path)
        .unwrap()
        .map(|entry| entry.unwrap().path())
        .filter(|path| path.extension().is_some_and(|extension| extension == "opy"))
        .collect();
    names.sort();
    let read = |path: std::path::PathBuf| {
        let name = path.file_stem().unwrap().to_string_lossy().into_owned();
        (name, std::fs::read(path).unwrap())
    };
    names.into_iter().map(read).collect()
}

/// Plays `bytes` by packets of several sizes, and compares with the reference decoder.
/// Silence after the last unit found is not written.
#[track_caller]
fn plays_as_the_decoder(bytes: &[u8], what: &str) {
    let (expected, end) = recover_to_the_end(bytes).unwrap();
    for size in [1, 5, 60, 777, 4096, bytes.len()] {
        let (samples, _) = play_to_the_end(&mut new_bridge(false), bytes, size);
        assert_eq!(samples.len(), expected.len(), "{what}, by {size}");
        for (got, expected) in samples.iter().zip(&expected) {
            assert!(got.len() >= end, "{what}, by {size}: {} of {end}", got.len());
            let silent = expected.get(got.len()..).unwrap_or(&[]);
            let same = expected.starts_with(got) && silent.iter().all(|&sample| sample == 0);
            assert!(same, "{what}, by {size}");
        }
    }
}

/// One unit of `file`, and the block `inside` at its end; its checks are right.
fn with_a_block(file: &[u8], unit: std::ops::Range<usize>, inside: &[u8]) -> Vec<u8> {
    let (start, _, end) = unit_fields(&file[unit.clone()]).unwrap();
    let payload = [&file[unit.start + start..unit.start + end - 4], inside].concat();
    let mut larger = uvs(&[3, payload.len() as u64]);
    larger.extend(payload);
    larger.extend([0; 4]);
    seal(&mut larger, &identity_of(file));
    larger
}

#[test]
fn damaged_vectors_play_the_same_however_they_are_cut() {
    let mut compared = 0;
    for (name, bytes) in vectors("damaged") {
        if recover_to_the_end(&bytes).is_some_and(|(samples, _)| !samples[0].is_empty()) {
            plays_as_the_decoder(&bytes, &name);
            compared += 1;
        }
    }
    assert!(compared > 20, "{compared}");
}

/// A damaged unit may hold the copy of other units, even two in a row or the last one of
/// the file: they are no sign of its end.
#[test]
fn a_copy_inside_a_damaged_unit_does_not_end_it() {
    let mut good = vector("plain");
    // Without the size of the largest unit, which this one exceeds.
    let mut head = good[6..cuts(&good)[1] - 2].to_vec();
    assert_eq!((good[4], usize::from(good[5])), (1, head.len()));
    set_head_field(&mut head, 8, 0);
    good.splice(4..cuts(&good)[1], block(1, &head));
    let cuts = cuts(&good);
    let units = cuts.len();
    let copies = [cuts[units - 2]..cuts[units - 1], cuts[units - 3]..cuts[units - 1]];
    for copy in copies {
        for code in [0, 8] {
            let mut unit = with_a_block(&good, cuts[2]..cuts[3], &block(code, &good[copy.clone()]));
            unit[1000] ^= 1;
            let bytes = [&good[..cuts[2]], &unit, &good[cuts[3]..]].concat();
            plays_as_the_decoder(&bytes, "a copy");
        }
    }
}

/// A wrong length leads inside its unit, to the first fields of an earlier one: units only
/// go forward, so that says nothing.
#[test]
fn a_wrong_length_that_leads_to_an_earlier_unit_is_not_believed() {
    let head = head_payload(0, 100, 64, 0, 2);
    // One sample.
    let sound = |element| audio(element, &[4, 236, 14, 48, 96, 176]);
    let units = |copy: &[u8]| {
        let inside = [sound(0), block(8, copy), sound(1)];
        (0..4).map(|index| unit(index, index, 1, 0, &inside)).collect::<Vec<_>>()
    };
    let plain = file(&head, &units(&[0; 40]));
    let first = cuts(&plain)[1];
    // Without its check, which would be right.
    let good = file(&head, &units(&plain[first..first + 40]));
    let cuts = cuts(&good);
    let at = cuts[3];
    let copy = good[at..].windows(40).position(|bytes| *bytes == plain[first..first + 40]);
    let copy = copy.unwrap();
    let mut bytes = good.clone();
    assert!(bytes[at + 1] < 0x80);
    bytes[at + 1] = copy as u8 - 2 - 4;
    // So that a block inside is wrong too: else all of the unit is lost.
    bytes[at + copy + 39] ^= 1;
    let (expected, _) = recover_to_the_end(&bytes).unwrap();
    assert!(expected == decode(&good).unwrap());
    plays_as_the_decoder(&bytes, "an earlier unit");
}

/// The type of a damaged block is not to be believed: one that has become that of a HEAD
/// does not end the stream. What follows says so: its checks are right with the header.
#[test]
fn a_block_that_becomes_a_header_does_not_end_the_stream() {
    let good = vector("plain");
    let cuts = cuts(&good);
    for at in [cuts[2], cuts[4]] {
        let mut bytes = [&good[..at], &block(0, &[0; 20]), &good[at..]].concat();
        bytes[at] = 1;
        assert!(recover(&bytes).unwrap() == decode(&good).unwrap());
        plays_as_the_decoder(&bytes, "a skipped block");
    }
    // A SOURCE before the first unit.
    let mut bytes = std::fs::read(format!(
        "{}/../vectors/v1/accepted/source-data.opy",
        env!("CARGO_MANIFEST_DIR")
    ))
    .unwrap();
    assert_eq!(bytes[86], 10);
    bytes[86] = 1;
    plays_as_the_decoder(&bytes, "a SOURCE");
    let mut bytes = vector("accepted/motion-gain");
    bytes.drain(117..119);
    plays_as_the_decoder(&bytes, "bytes lost");
}

/// So may the type of a unit. Its length still says where the next one is, even if that
/// one is damaged too.
#[test]
fn a_unit_that_becomes_a_header_shows_the_next_one() {
    let good = vector("plain");
    let cuts = cuts(&good);
    let mut bytes = good.clone();
    bytes[cuts[2]] = 1;
    bytes[cuts[3] - 1000] ^= 1;
    bytes[cuts[3] + 1000] ^= 1;
    let heard = recover(&bytes).unwrap();
    for unit in [1, 2] {
        let of_unit = unit * 7000..(unit + 1) * 7000;
        assert!(heard.iter().any(|all| all[of_unit.clone()].iter().any(|&sample| sample != 0)));
    }
    plays_as_the_decoder(&bytes, "a unit");
}

/// If it was the header of another stream, nothing is played of that one, and the host
/// hears of it, wherever its packets are cut.
#[test]
fn a_lost_header_is_told() {
    let first = vector("plain");
    let same = first[4..].to_vec();
    let second = vector("filters")[4..].to_vec();
    let expected = decode(&first).unwrap();
    for mut other in [same, second] {
        other[4] ^= 1;
        let bytes = [&first[..], &other].concat();
        for size in [1, 60, 4096, bytes.len()] {
            let mut bridge = new_bridge(false);
            let (samples, told) = play_to_the_end(&mut bridge, &bytes, size);
            assert!(samples == expected && told > 0, "by {size}");
            let packets: Vec<_> = bytes.chunks(size).collect();
            let count = expected[0].len() as u32;
            assert_eq!(kept(&mut new_bridge(false), &packets).0, count, "by {size}");
            // A good one is enough to go on.
            assert!(play_to_the_end(&mut bridge, &first, size).0 == expected);
        }
    }
}

/// Units of 100 samples of silence: HEAD, PROGRAMME, then units.
/// `place` is where their object stands, and tells one stream from another.
fn stream_of(units: std::ops::Range<u64>, place: u32, total: u64) -> Vec<Vec<u8>> {
    let mut head = head_payload(0, 100, 64, total, 1);
    head.push(0); // no level
    let grid = Grid { system: System::Polar, position: [place; 3], size: 1, gain: 1, scalar: 1 };
    let mut blocks = vec![block(1, &head), block(2, &programme_bytes(&grid, 1))];
    let inside = [audio(0, &[]), block(4, &[0])];
    let write = |index| {
        let mut unit = unit(index, index * 100, 100, 0, &inside);
        seal(&mut unit, &identity_of(&[MAGIC, &blocks[0]].concat()));
        unit
    };
    let units: Vec<_> = units.map(write).collect();
    blocks.extend(units);
    blocks
}

const MAGIC: &[u8] = b"OPY1";

/// What a host plays that drops the frames of a packet that comes with an error: how
/// many samples. And how many packets have one.
fn kept(bridge: &mut bridge_api::FormatBridgeBox, packets: &[&[u8]]) -> (u32, usize) {
    let (mut samples, mut told) = (0, 0);
    let mut hear = |packet: &[u8]| {
        let result = push(bridge, packet);
        let count = result.frames.iter().map(|frame| frame.sample_count).sum::<u32>();
        match result.error_message.is_empty() {
            true => samples += count,
            false => told += 1,
        }
        count
    };
    for packet in packets {
        hear(packet);
    }
    while hear(&[]) > 0 {}
    (samples, told)
}

/// The header of another stream is damaged. Its units have the same checks, but nothing
/// of it plays as if it were the last one, and what came before is heard.
#[test]
fn another_stream_does_not_play_as_the_last_one() {
    let first = stream_of(0..3, 1, 0);
    let from_a_later_unit = stream_of(4..14, 7, 0);
    // The programme is damaged too, but the first unit tells.
    let mut without_a_programme = stream_of(0..10, 7, 0);
    without_a_programme[1][5] ^= 1;
    for other in [stream_of(0..10, 7, 0), from_a_later_unit, without_a_programme] {
        assert!(first[0] == other[0] && first[1] != other[1]);
        // Its length, which may be too small or too large for a HEAD, or its payload.
        let bits = [(1, 1), (1, 2), (1, 4), (1, 8), (1, 16), (1, 128), (1, 0), (4, 1), (16, 1)];
        for (at, bit) in bits {
            let mut other = other.clone();
            match bit {
                0 => drop(other[0].splice(1..2, [0x90, 0x10])),
                bit => other[0][at] ^= bit,
            }
            let bytes = [MAGIC, &first.concat(), &other.concat()].concat();
            for size in [1, 60, bytes.len()] {
                let packets: Vec<_> = bytes.chunks(size).collect();
                let (samples, told) = kept(&mut new_bridge(false), &packets);
                assert!(samples == 300 && told > 0, "byte {at}, bit {bit}, by {size}: {samples}");
            }
            // The same after a seek, if the header is still like the last one.
            let (head, rest) = (&other[0], other[1..].concat());
            if at > 1 {
                let mut bridge = new_bridge(false);
                push(&mut bridge, &[MAGIC, &first.concat()].concat());
                bridge.reset();
                assert_eq!(kept(&mut bridge, &[head, &rest]).0, 0, "byte {at}, bit {bit}");
            }
            // And with a seek after it.
            let mut bridge = new_bridge(false);
            push(&mut bridge, &[MAGIC, &first.concat()].concat());
            push(&mut bridge, &[&head[..], &other[1][..9]].concat());
            bridge.reset();
            let units = other[2..].concat();
            let (samples, told) = kept(&mut bridge, &[&units, &units]);
            assert!(samples == 0 && told >= 2, "byte {at}, bit {bit}: {samples}");
        }
    }
}

/// The error of a lost header comes at the end, after the frames that came before it in
/// the same packet, whether another file begins there or not, and whatever is damaged.
#[test]
fn a_header_lost_in_the_last_packet_is_told_at_the_end() {
    let first = stream_of(0..2, 1, 0);
    let other = stream_of(0..2, 1, 0);
    let last = other[0].len() - 1;
    let told_at_the_end = |start: &[u8], blocks: usize, at: usize, bit: u8, reset: bool| {
        let mut other = other[..blocks].concat();
        other[at] ^= bit;
        let mut bridge = new_bridge(false);
        push(&mut bridge, &[MAGIC, &first[..3].concat()].concat());
        let result = push(&mut bridge, &[&first[3], start, &other].concat());
        assert_eq!((result.frames.len(), result.error_message.as_str()), (1, ""));
        if reset {
            bridge.reset();
        }
        push(&mut bridge, &[]).error_message.to_string()
    };
    // A host that has reset asks of what comes next.
    for blocks in 1..=3 {
        assert_eq!(told_at_the_end(MAGIC, blocks, last, 1, true), "", "{blocks} blocks");
        assert_eq!(told_at_the_end(b"", blocks, last, 1, true), "", "{blocks} blocks");
    }
    let told_at_the_end = |start, blocks, at, bit| told_at_the_end(start, blocks, at, bit, false);
    let expected = "damaged block (type 1): wrong check";
    // Up to the header, its PROGRAMME or its first unit.
    for blocks in 1..=3 {
        assert_eq!(told_at_the_end(b"", blocks, last, 1), expected, "{blocks} blocks");
        for (at, bit) in (0..=last).flat_map(|at| (0..8).map(move |bit| (at, bit))) {
            let told = told_at_the_end(MAGIC, blocks, at, 1 << bit);
            assert_eq!(told, expected, "byte {at}, bit {bit}, {blocks} blocks");
        }
    }
}

/// A file whose HEAD is missing, after another one.
#[test]
fn a_file_without_a_header_does_not_end_too_early() {
    let blocks = stream_of(0..2, 1, 0);
    let without = [MAGIC, &blocks[1..3].concat()].concat();
    let expected = "the header of the stream is missing";
    // From a container, whose first block is damaged.
    let mut damaged = blocks.clone();
    damaged[0][4] ^= 1;
    let mut fresh = new_bridge(false);
    let told = |packet: &Vec<u8>| push(&mut fresh, packet).error_message.to_string();
    let told: Vec<_> = damaged[..4].iter().chain(&blocks[..1]).map(told).collect();
    assert!(told[1].contains("wrong check") && told[4].is_empty(), "{told:?}");
    assert_eq!(told[2..4], [expected; 2]);
    let mut bridge = new_bridge(false);
    push(&mut bridge, &[MAGIC, &blocks[..3].concat()].concat());
    for packet in [&without, &blocks[3], &blocks[3]] {
        let result = push(&mut bridge, packet);
        assert!(result.frames.is_empty());
        assert_eq!(result.error_message.as_str(), expected);
    }
    // In the last packet, after frames.
    let mut bridge = new_bridge(false);
    push(&mut bridge, &[MAGIC, &blocks[..3].concat()].concat());
    let result = push(&mut bridge, &[&blocks[3][..], &without].concat());
    assert_eq!((result.frames.len(), result.error_message.as_str()), (1, ""));
    assert_eq!(push(&mut bridge, &[]).error_message.as_str(), expected);
}

/// Without a header that serves, each packet says so.
#[test]
fn nothing_plays_after_a_damaged_start_and_each_packet_says_it() {
    let mut blocks = stream_of(0..8, 1, 0);
    blocks[0][4] ^= 1;
    // With its PROGRAMME, or from its first unit.
    for next in [1, 2] {
        let mut bridge = new_bridge(false);
        push(&mut bridge, MAGIC);
        push(&mut bridge, &blocks[0]);
        for packet in &blocks[next..] {
            let result = push(&mut bridge, packet);
            assert!(result.frames.is_empty() && !result.error_message.is_empty());
        }
    }
}

/// `OPY1` says that the length stated is that of the stream only for the header right
/// after it.
#[test]
fn a_file_begins_with_the_header_that_follows() {
    let mut damaged = stream_of(0..3, 1, 0);
    damaged[0][4] ^= 1;
    // It goes on past the end of the file that its header came from.
    let container = stream_of(0..6, 7, 300).concat();
    // The header may be damaged so that it is none.
    let mut unknown = stream_of(0..3, 1, 0);
    unknown[0][0] ^= 8;
    assert_eq!(kept(&mut new_bridge(false), &[MAGIC, &unknown.concat(), &container]).0, 600);
    let (damaged, start) = (damaged.concat(), [MAGIC, &damaged.concat()].concat());
    for packets in [&[&start[..], &container][..], &[MAGIC, &damaged, &container]] {
        assert_eq!(kept(&mut new_bridge(false), packets).0, 600);
    }
    let whole = [&start[..], &container].concat();
    let bytes: Vec<_> = whole.chunks(1).collect();
    assert_eq!(kept(&mut new_bridge(false), &bytes).0, 600);
    // Or the stream ends there.
    assert_eq!(kept(&mut new_bridge(false), &[MAGIC, &[], &container]).0, 600);
}

/// A damaged length does not hide many units, even if the header does not state the size
/// of the largest one, and even if the type is damaged too.
#[test]
fn a_wrong_length_hides_few_units() {
    let inside = |index: u64| [audio(0, &[]), block(20, &vec![index as u8; 5000])];
    let units: Vec<_> = (0..40).map(|i| unit(i, i * 4800, 4800, 0, &inside(i))).collect();
    // Bytes of the damaged unit may look like another one, and which ones do depends on the
    // checks, so on the header. A known defect: with 48 000 it takes 3 units where 2 are
    // enough, and up to 31 with some rates that are not here, stated or not.
    for (rate, stated, wait) in
        [(48_000, 0, 14), (48_000, 5100, 3), (48_001, 0, 14), (48_001, 5100, 2)]
    {
        let mut head = head_payload(0, 4800, 4800, 0, 1);
        head.push(0);
        set_head_field(&mut head, 2, rate);
        set_head_field(&mut head, 8, stated);
        let good = file(&head, &units);
        let cuts = cuts(&good);
        let at = cuts[11];
        for code in [3, 1] {
            // 8 KiB, 1 MiB, 4 MiB and 100 MiB more.
            for more in [&[][..], &[0x40], &[0x80, 2], &[0x80, 0x30]] {
                let mut bytes = good.clone();
                let length = &mut bytes[at..at + 3];
                assert!(length[0] == 3 && length[1] >= 0x80 && length[2] < 0x80);
                length[0] = code;
                match more {
                    [] => length[2] ^= 0x40,
                    more => {
                        length[2] |= 0x80;
                        bytes.splice(at + 3..at + 3, more.iter().copied());
                    }
                }
                let mut bridge = new_bridge(false);
                let (mut late, mut given) = (0, 0);
                for (packet, piece) in bytes.chunks(5000).enumerate() {
                    let frames = push(&mut bridge, piece).frames;
                    given += frames.iter().map(|frame| frame.sample_count as usize).sum::<usize>();
                    late = late.max((packet + 1).saturating_sub(given / 4800));
                }
                assert!(late <= wait, "{rate}, {stated}, type {code}, {more:?}: {late} units");
            }
        }
    }
}

/// The next good unit is far after a damaged one: the whole of this one is lost, however
/// the bytes come.
#[test]
fn a_unit_whose_end_is_far_is_lost_whole() {
    let good = vector("plain");
    let cuts = cuts(&good);
    let at = cuts[2];
    let mut unit = good[at..cuts[3]].to_vec();
    let last = unit.len() - 100;
    unit[last] ^= 1;
    let decoded = decode(&good).unwrap();
    let expected = without(&decoded, 1..2, 7000);
    // 2 MiB and 8 bytes for each sample of a unit, from its payload on.
    let bound = (2 << 20) + 8 * 7000 * decoded.len();
    let payload = unit.iter().skip(1).take_while(|&&byte| byte >= 0x80).count() + 2;
    for (beyond, lost) in [(-1, false), (0, false), (1, true), (500, true)] {
        let garbage = (payload + bound - unit.len()).strict_add_signed(beyond);
        let bytes = [&good[..at], &unit, &vec![0xFF; garbage], &good[cuts[3]..]].concat();
        for size in [4096, 50_000, bytes.len()] {
            let heard = play_to_the_end(&mut new_bridge(false), &bytes, size).0;
            assert_eq!(heard == expected, lost, "{beyond}, by {size}");
        }
    }
}

/// The end is told again if units have come since.
#[test]
fn each_end_is_told() {
    let blocks = stream_of(0..2, 1, 300);
    let mut bridge = new_bridge(true);
    let ends = |bridge: &mut _| [0; 2].map(|_| !push(bridge, &[]).error_message.is_empty());
    push(&mut bridge, &[MAGIC, &blocks[..3].concat()].concat());
    assert_eq!(ends(&mut bridge), [true, false]);
    push(&mut bridge, &blocks[3]);
    assert_eq!(ends(&mut bridge), [true, false]);
}

/// A few bytes ask for a new player, which takes the memory of a unit.
#[test]
fn headers_in_turn_have_a_price_limit() {
    let header = |unit_size| {
        let mut fields = vec![1, 0, 192_000, 24, unit_size, 4800, 160, 0, 0, 64];
        fields.extend([0; 65]);
        fields.push(3);
        let sounds: Vec<_> = (0..64).map(|element| audio(element, &[])).collect();
        file(&uvs(&fields), &[unit(0, 0, 1, 0, &sounds)])[4..].to_vec()
    };
    let pair = [header(192_000), header(191_999)].concat();
    let mut bridge = new_bridge(false);
    let mut frames = vec![push(&mut bridge, &pair.repeat(20)).frames.len()];
    while frames[frames.len() - 1] > 0 {
        frames.push(push(&mut bridge, &[]).frames.len());
    }
    assert_eq!(frames.iter().sum::<usize>(), 40);
    assert!(frames.iter().all(|&count| count <= 4), "{frames:?}");
}

/// The bound of the level comes before the description of the programme is read: the
/// memory that it takes is a large multiple of its size.
#[test]
fn a_description_beyond_the_level_is_refused_unread() {
    let mut head = head_payload(0, 100, 64, 0, 1);
    head.push(1); // the level
    let silence = unit(0, 0, 100, 0, &[audio(0, &[])]);
    // It is not one: to read it would give another error.
    let bytes = file(&head, &[block(2, &[0xFF; 70_000]), silence]);
    for size in [1000, bytes.len()] {
        let mut bridge = new_bridge(false);
        let mut errors = Vec::new();
        for piece in bytes.chunks(size) {
            let result = push(&mut bridge, piece);
            assert!(result.frames.is_empty());
            errors.push(result.error_message.to_string());
        }
        let expected = opy_decoder::Error::LevelExceeded(opy_decoder::Limit::ConfigurationBytes);
        assert_eq!(errors[errors.len() - 1], expected.to_string(), "by {size}");
    }
}

/// Bytes added right before a damaged unit, which look like the start of its type.
#[test]
fn bytes_before_a_damaged_unit_do_not_lose_it() {
    let good = vector("plain");
    let at = cuts(&good)[2];
    let mut damaged = good.clone();
    damaged[at + 500] ^= 1;
    let expected = recover(&damaged).unwrap();
    assert!(expected != without(&decode(&good).unwrap(), 1..2, 7000));
    for added in [&[0x80][..], &[0xFF, 0x91]] {
        let bytes = [&damaged[..at], added, &damaged[at..]].concat();
        for size in [1, 777, bytes.len()] {
            let (samples, _) = play_to_the_end(&mut new_bridge(false), &bytes, size);
            assert!(samples == expected, "{added:?}, by {size}");
        }
    }
    // Before the first unit, the description of the programme is there.
    let silence = vector("accepted/silence");
    let first = cuts(&silence).into_iter().find(|&at| silence[at] == 3).unwrap();
    let bytes = [&silence[..first], &[0x80], &silence[first..]].concat();
    let expected = decode(&silence).unwrap();
    for size in [1, bytes.len()] {
        assert!(play_to_the_end(&mut new_bridge(false), &bytes, size).0 == expected);
    }
}

/// Bytes added before a unit may be read as one block with it, whose length leads to a
/// later unit: the one that starts inside is played.
#[test]
fn a_length_made_with_added_bytes_is_not_believed() {
    let mut led = 0;
    for size in [100usize, 400, 450, 510] {
        let padding = block(8, &vec![7; size - 40]);
        let inside = [audio(0, &[]), audio(1, &[4, 236, 14, 48, 96, 176]), padding];
        let units: Vec<_> = (0..9).map(|n| unit(n, n, 1, 0, &inside)).collect();
        let good = file(&head_payload(0, 100, 64, 0, 2), &units);
        let expected = decode(&good).unwrap();
        let cuts = cuts(&good);
        for kind in [0, 8, 201] {
            for low in 0x80..=0xFF {
                // Three bytes of header, with the type of the unit, and two of check.
                let end = cuts[4] - 2 + 3 + usize::from(low & 0x7Fu8) + (3 << 7) + 2;
                if !cuts.contains(&end) {
                    continue;
                }
                led += 1;
                let bytes = [&good[..cuts[4]], &[kind, low], &good[cuts[4]..]].concat();
                assert_eq!(recover(&bytes).unwrap(), expected, "{size}: {kind}, {low}");
                for by in [1, 60, bytes.len()] {
                    let (samples, _) = play_to_the_end(&mut new_bridge(false), &bytes, by);
                    assert!(samples == expected, "{size}: {kind}, {low}, by {by}");
                }
            }
        }
    }
    assert!(led >= 12, "{led}");
}

/// PROGRAMME is looked for after damage, as units are, until the first unit.
#[test]
fn bytes_before_the_description_do_not_lose_it() {
    let grid = Grid { system: System::Cartesian, position: [10; 3], size: 10, gain: 4, scalar: 10 };
    let units: Vec<_> = (0..5)
        .map(|n| unit(n, n, 1, 0, &[audio(0, &[]), audio(1, &[4, 236, 14, 48, 96, 176])]))
        .collect();
    let programme = block(2, &programme_bytes(&grid, 2));
    let head = head_payload(0, 100, 64, 0, 2);
    let good = file(&head, &[&[programme], units.as_slice()].concat());
    let expected = decode(&good).unwrap();
    let at = cuts(&good)[1];
    assert_eq!(good[at], 2);
    for added in [&[0xFF][..], &[0x81, 0xFF], &[8], &[8, 0x8D], &[1, 2, 3], &[0xFF; 20]] {
        let bytes = [&good[..at], added, &good[at..]].concat();
        assert_eq!(recover(&bytes).unwrap(), expected, "{added:?}");
        for by in [1, 60, bytes.len()] {
            let mut bridge = new_bridge(false);
            let (samples, _) = play_to_the_end(&mut bridge, &bytes, by);
            assert!(samples == expected, "{added:?}, by {by}");
        }
    }
}

/// The type of a unit may be damaged, even that of the first one in a stream without
/// PROGRAMME: its first fields tell what it is, and that no description is lost.
#[test]
fn a_damaged_type_loses_one_unit() {
    let inside = [audio(0, &[]), audio(1, &[4, 236, 14, 48, 96, 176]), block(8, &[7; 400])];
    let units: Vec<_> = (0..4).map(|n| unit(n, n, 1, 0, &inside)).collect();
    let good = file(&head_payload(0, 100, 64, 0, 2), &units);
    let first = cuts(&good)[1];
    // The length takes two bytes: the type may have taken the first one.
    assert!(good[first + 1] >= 0x80 && good[first + 2] < 0x80);
    for new in [&[4][..], &[8], &[0x43], &[0x90, 0], &[0xFF, 1], &[0xC8, 0x25]] {
        let mut bytes = good.clone();
        bytes[first..first + new.len()].copy_from_slice(new);
        plays_as_the_decoder(&bytes, &format!("type {new:?}"));
        let (samples, _) = play_to_the_end(&mut new_bridge(false), &bytes, 60);
        assert_eq!(samples[1].iter().filter(|&&sample| sample != 0).count(), 3, "{new:?}");
    }
}

/// After a seek, sound that reads as another block with the first fields of a unit does
/// not hide the units that follow.
#[test]
fn a_false_unit_after_a_seek_hides_nothing() {
    let inside = [audio(0, &[]), audio(1, &[4, 236, 14, 48, 96, 176]), block(8, &[7; 400])];
    let units: Vec<_> = (0..14).map(|n| unit(n, n, 1, 0, &inside)).collect();
    let good = file(&head_payload(0, 100, 64, 0, 2), &units);
    let cuts = cuts(&good);
    // Those of a unit that no other one can follow here: each of them would come too soon.
    let false_one = file(&head_payload(0, 100, 64, 0, 2), &[unit(5, 6, 1, 0, &inside)]);
    let false_one = &false_one[cuts[1]..];
    let fields = unit_fields(false_one).unwrap();
    let like = &false_one[fields.0..fields.1 + 2];
    for kind in [&[5][..], &[8], &[0x90, 5], &[0x90, 8]] {
        let sound = [kind, &[60], like, &[0x55; 70]].concat();
        for size in [1, 60, 5000] {
            let mut bridge = new_bridge(false);
            play_by(&mut bridge, &good[..cuts[2]], size);
            bridge.reset();
            let after = [&sound, &good[cuts[9]..cuts[13]]].concat();
            let (samples, _) = play_to_the_end(&mut bridge, &after, size);
            let heard = samples[1].iter().filter(|&&sample| sample != 0).count();
            assert_eq!(heard, 4, "{kind:?}, by {size}");
        }
    }
}

/// Small files with some bytes changed or added at the start of a block, or a little
/// after, play as in the reference decoder.
#[test]
fn random_damage_plays_as_in_the_decoder() {
    let grid = Grid { system: System::Cartesian, position: [10; 3], size: 10, gain: 4, scalar: 10 };
    let mut random = Random(5);
    for run in 0..6000 {
        let size = random.pick(&[20, 60, 90, 160, 360, 410, 470, 860]) as usize;
        let inside =
            [audio(0, &[]), audio(1, &[4, 236, 14, 48, 96, 176]), block(8, &vec![111; size])];
        let mut blocks: Vec<_> = (0..6).map(|n| unit(n, n, 1, 0, &inside)).collect();
        if run % 2 == 0 {
            blocks.insert(0, block(2, &programme_bytes(&grid, 2)));
        }
        let mut bytes = file(&head_payload(0, 100, 64, 0, 2), &blocks);
        let cuts = cuts(&bytes);
        for _ in 0..1 + random.below(2) {
            let at = cuts[1 + random.below(cuts.len() as u64 - 2) as usize];
            let at = at + random.pick(&[0, 0, 1, 2, 5, 9, 14]) as usize;
            let new: Vec<_> = (0..1 + random.below(4))
                .map(|_| match random.below(3) {
                    0 => random.below(256) as u8,
                    1 => 0x80 | random.below(128) as u8,
                    _ => random.pick(&[0, 1, 2, 3, 4, 5, 8, 200, 255]) as u8,
                })
                .collect();
            let changed = if random.below(2) == 0 { 0 } else { new.len() };
            bytes.splice(at..at + changed, new);
        }
        // If nothing says where the sounds play, the bridge gives none.
        let expected = recover_to_the_end(&bytes).map_or(vec![vec![]; 2], |(samples, _)| samples);
        for by in [1, bytes.len()] {
            let (mut samples, _) = play_to_the_end(&mut new_bridge(false), &bytes, by);
            samples.resize(2, vec![]);
            // Neither the silence at the start nor that at the end is always given.
            let heard = |samples: &Samples| -> Vec<Vec<i32>> {
                let is_silent = |&sample: &i32| sample == 0;
                let ends = samples.iter().map(|all| all.iter().rposition(|s| !is_silent(s)));
                let parts = samples.iter().zip(ends);
                let part = |(all, end): (&Vec<i32>, Option<usize>)| {
                    let shown = all[..end.map_or(0, |end| end + 1)].iter();
                    shown.copied().skip_while(is_silent).collect()
                };
                parts.map(part).collect()
            };
            assert_eq!(heard(&samples), heard(&expected), "run {run}, by {by}: {bytes:?}");
        }
    }
}

/// They are told as damage: the stream is still one of this format, and goes on.
#[test]
fn added_bytes_are_told_as_damage() {
    let good = vector("plain");
    let at = cuts(&good)[2];
    for added in [&[0x80][..], &[0xFF, 0x91]] {
        for strict in [false, true] {
            let mut bridge = new_bridge(strict);
            assert_eq!(push(&mut bridge, &good[..at]).error_message.as_str(), "");
            let result = push(&mut bridge, &[added, &good[at..]].concat());
            assert!(!result.frames.is_empty());
            let told = if strict { "damage: bytes that belong to no block" } else { "" };
            assert_eq!(result.error_message.as_str(), told, "{added:?}");
        }
    }
}

/// A file that ends too early is said to, once, at the end.
#[test]
fn a_missing_end_is_told() {
    let silence = unit(0, 0, 960, 0, &[audio(0, &[])]);
    let head = |total| head_payload(0, 960, 64, total, 1);
    let cases = [
        (file(&head(1440), std::slice::from_ref(&silence)), 1),
        (file(&head(960), std::slice::from_ref(&silence)), 0),
        (file(&head(0), std::slice::from_ref(&silence)), 0),
        (file(&head(0), &[]), 1),
        (file(&head(960), &[]), 1),
    ];
    for (case, (bytes, expected)) in cases.iter().enumerate() {
        for size in [1, bytes.len()] {
            for strict in [false, true] {
                let mut bridge = new_bridge(strict);
                for piece in bytes.chunks(size) {
                    assert_eq!(push(&mut bridge, piece).error_message.as_str(), "");
                }
                let told = [0; 3].map(|_| push(&mut bridge, &[]).error_message);
                let told = told.iter().filter(|told| !told.is_empty()).count();
                assert_eq!(told, expected * usize::from(strict), "{case}, by {size}");
            }
        }
    }
    // A seek may lead anywhere, and a container states no length.
    let mut bridge = new_bridge(true);
    push(&mut bridge, &cases[0].0);
    bridge.reset();
    assert_eq!(push(&mut bridge, &[]).error_message.as_str(), "");
    push(&mut bridge, &cases[0].0[4..]);
    assert_eq!(push(&mut bridge, &[]).error_message.as_str(), "");
}

/// `OPY1` belongs to the header that follows it, not to one that comes after a seek.
#[test]
fn a_seek_forgets_that_a_file_began() {
    let units = [unit(0, 0, 100, 0, &[audio(0, &[])]), unit(1, 100, 100, 0, &[audio(0, &[])])];
    let whole = file(&head_payload(0, 100, 64, 100, 1), &units);
    let cuts = cuts(&whole);
    let mut bridge = new_bridge(false);
    push(&mut bridge, b"OPY1");
    bridge.reset();
    // A container keeps the header of the file it came from.
    let bytes = [&whole[cuts[0]..cuts[1]], &whole[cuts[2]..]].concat();
    let result = push(&mut bridge, &bytes);
    assert_eq!((result.frames.len(), result.error_message.as_str()), (1, ""));
}

/// A value that is not known changes nothing.
#[test]
fn an_unknown_value_keeps_the_option() {
    let bytes = file(&head_payload(0, 100, 64, 0, 1), &[unit(0, 0, 100, 0, &[audio(0, &[])])]);
    for (value, played) in [("try", 1), ("refuse", 0)] {
        let mut bridge = new_bridge(false);
        assert!(bridge.configure("without_level".into(), value.into()));
        assert!(!bridge.configure("without_level".into(), "yes".into()));
        assert_eq!(push(&mut bridge, &bytes).frames.len(), played, "{value}");
    }
}

/// Another file with the same description, whose first unit is lost: the motion of the
/// last one does not go on in it.
#[test]
fn the_motion_of_a_file_does_not_go_on_in_the_next() {
    let grid = Grid { system: System::Polar, position: [1; 3], size: 1, gain: 1, scalar: 1 };
    let mut head = head_payload(0, 100, 64, 0, 1);
    head.push(0); // no level
    let programme = block(2, &programme_bytes(&grid, 1));
    // One sample.
    let sound = audio(0, &[4, 236, 14, 48, 96, 176]);
    let still = block(4, &[0]);
    let units = |count: u64| -> Vec<Vec<u8>> {
        (0..count).map(|i| unit(i, i, 1, 0, &[sound.clone(), still.clone()])).collect()
    };
    let write =
        |count| file(&head, &[std::slice::from_ref(&programme), &units(count)[..]].concat());
    let (first, whole) = (write(1), write(3));
    let cuts = cuts(&whole);
    let mut second = [&whole[..cuts[2]], &whole[cuts[3]..]].concat();
    let motion = cuts[2] + (cuts[4] - cuts[3]) - 5;
    second[motion] ^= 1;
    for size in [1, second.len()] {
        let mut bridge = new_bridge(false);
        assert_eq!(play_by(&mut bridge, &first, first.len()).len(), 1);
        let frames = play_by(&mut bridge, &second, size);
        assert_eq!(frames.len(), 2);
        // Silent: nothing says where the object is.
        assert_eq!([0, 1].map(|i| frames[i].pcm[0] != 0), [false, true], "by {size}");
    }
}

/// After a seek too. In strict mode a host drops the frames that come with an error, so
/// that the next ones begin a segment: this alone depends on what else is in the packet.
#[test]
fn a_seek_leads_to_the_same_however_the_bytes_are_cut() {
    let mut random = Random(5);
    for name in playable() {
        let good = vector(name);
        let first = cuts(&good)[2];
        for round in 0..40 {
            let mut bytes = good.clone();
            for _ in 0..random.below(3) {
                let at = first + random.below((bytes.len() - first) as u64) as usize;
                match random.below(3) {
                    0 => bytes[at] ^= 4,
                    1 => drop(bytes.drain(at..bytes.len().min(at + 300))),
                    _ => drop(bytes.splice(at..at, random.bytes(50))),
                }
            }
            let from = first + random.below((bytes.len() - first) as u64) as usize;
            for strict in [false, true] {
                let heard = |size| {
                    let mut bridge = new_bridge(strict);
                    push(&mut bridge, &good[..first]);
                    bridge.reset();
                    let (frames, _) = frames_to_the_end(&mut bridge, &bytes[from..], size);
                    let segments = frames.iter().map(|frame| frame.is_new_segment && !strict);
                    let mut begun = 0;
                    let places = frames.iter().zip(segments).map(|(frame, is_new)| {
                        begun += frame.sample_count;
                        (begun, is_new)
                    });
                    (places.collect::<Vec<_>>(), samples_of(&frames))
                };
                let expected = heard(777);
                for size in [60, 5000, bytes.len()] {
                    assert!(heard(size) == expected, "{name}, round {round}, by {size}");
                }
            }
        }
    }
}
