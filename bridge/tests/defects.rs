// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright 2026 The OPY format authors

//! What is damaged and what is wrong: a right check decides, not what the bytes
//! look like (sections 2, 10 and 11 of BITSTREAM.md).

mod common;

use bridge_api::FormatBridgeBox;
use common::format::*;
use common::*;

const UNIT: u64 = 100;

/// Silence for one element, in units of 100 samples.
fn silence(index: u64, start: u64) -> Vec<u8> {
    unit(index, start, UNIT, 0, &[audio(0, &[])])
}

fn head(total: u64) -> Vec<u8> {
    head_payload(0, UNIT, 64, total, 1)
}

/// How many samples are played of `bytes` and then at the end, and whether an error
/// was told.
fn length(bridge: &mut FormatBridgeBox, bytes: &[u8], size: usize) -> (usize, bool) {
    let (frames, told) = frames_to_the_end(bridge, bytes, size);
    (frames.iter().map(|frame| frame.sample_count as usize).sum(), told > 0)
}

/// `middle` between two units, the second of which has number `next`.
fn around(middle: &[u8], next: u64) -> Vec<u8> {
    let head = head(0);
    let whole = file(&head, &[silence(0, 0), silence(next, next * UNIT)]);
    let second = cuts(&whole)[2];
    [&whole[..second], middle, &whole[second..]].concat()
}

fn sealed(mut unit: Vec<u8>) -> Vec<u8> {
    seal(&mut unit, &identity(&head(0)).unwrap());
    unit
}

/// Section 1: a number may begin with groups of zeros, that of a type too.
#[test]
fn a_type_may_take_several_bytes() {
    let mut middle = silence(1, UNIT);
    middle.splice(..1, [0x83, 0x80, 0]);
    let bytes = around(&sealed(middle), 2);
    assert_eq!(decode(&bytes).unwrap()[0].len(), 300);
    for size in [1, 7, bytes.len()] {
        assert_eq!(length(&mut new_bridge(true), &bytes, size), (300, false), "by {size}");
    }
}

/// Fields that are not possible, or a wrong `fields_check`, are no damage in a unit
/// whose check is right.
#[test]
fn wrong_fields_under_a_right_check_stop() {
    let mut check = sealed(silence(1, UNIT));
    let (_, end, _) = unit_fields(&check).unwrap();
    check[end] ^= 1;
    seal_block(&mut check, &identity(&head(0)).unwrap());
    let silent = [audio(0, &[])];
    let wrong = [
        check,
        sealed(unit(1, UNIT, UNIT, 160, &silent)),
        sealed(unit(1, UNIT, 0, 0, &silent)),
        sealed(unit(1, UNIT, UNIT + 1, 0, &silent)),
        sealed(unit(1, 1 << 62, UNIT, 0, &silent)),
    ];
    for (case, middle) in wrong.iter().enumerate() {
        let bytes = around(middle, 2);
        assert!(decode(&bytes).is_err());
        for size in [1, bytes.len()] {
            let mut bridge = new_bridge(false);
            let (played, told) = length(&mut bridge, &bytes, size);
            assert!(played <= 100 && told, "{case}, by {size}: {played}");
        }
        // The same unit, damaged besides: only it is lost.
        let mut damaged = middle.clone();
        *damaged.last_mut().unwrap() ^= 1;
        let bytes = around(&damaged, 2);
        for size in [1, bytes.len()] {
            let result = length(&mut new_bridge(false), &bytes, size);
            assert_eq!(result, (300, false), "{case}, by {size}");
        }
    }
}

/// The first fields have their own check: a wrong length does not take them away,
/// nor the description of the stream.
#[test]
fn first_fields_do_not_depend_on_the_length() {
    let good = vector("plain");
    let (expected, unit_size) = (decode(&good).unwrap(), head_of(&good).unit_size);
    let first = cuts(&good)[1];
    let (_, _, start) = opy_bridge::framing::block_header(&good[first..]).unwrap().unwrap();
    for length in [0, 3, 1 << 25, 1 << 40, u64::from(u32::MAX), u64::MAX >> 1] {
        let mut bytes = good.clone();
        bytes.splice(first..first + start, uvs(&[3, length]));
        for size in [1, 1000, bytes.len()] {
            let (samples, told) = play_to_the_end(&mut new_bridge(false), &bytes, size);
            assert_eq!(told, 0, "{length}, by {size}");
            assert!(samples == without(&expected, 0..1, unit_size), "{length}, by {size}");
        }
        // The end of a packet does not say that they are not there.
        for cut in 1..12 {
            let mut bridge = new_bridge(false);
            let parts = [&bytes[..first], &bytes[first..first + cut], &bytes[first + cut..]];
            let frames: Vec<_> =
                parts.iter().flat_map(|part| push(&mut bridge, part).frames).collect();
            let samples = samples_of(&frames);
            let heard = without(&expected, 0..1, unit_size);
            assert!(heard.iter().zip(&samples).all(|(all, got)| all.starts_with(got)));
            assert!(samples[0].len() > 2 * unit_size, "{length}, cut at {cut}");
        }
    }
}

/// An even block is passed over, even if it begins like what a UNIT holds and comes
/// in pieces.
#[test]
fn an_even_block_may_look_like_a_unit() {
    let copy = sealed(silence(1, UNIT));
    let (start, _, _) = unit_fields(&copy).unwrap();
    for code in [8, 100] {
        let bytes = around(&block(code, &copy[start..]), 1);
        assert_eq!(decode(&bytes).unwrap()[0].len(), 200);
        for cut in 1..bytes.len() {
            let mut bridge = new_bridge(true);
            let mut frames = play_by(&mut bridge, &bytes[..cut], bytes.len());
            frames.extend(play_by(&mut bridge, &bytes[cut..], bytes.len()));
            let whole: u32 = frames.iter().map(|frame| frame.sample_count).sum();
            assert_eq!(whole, 200, "type {code}, cut at {cut}");
        }
    }
}

/// Once a new header is damaged, nothing is played with the last one, although the
/// checks of the units are the same.
#[test]
fn a_damaged_header_ends_the_last_stream() {
    let good = file(&head(0), &[silence(0, 0), silence(1, UNIT)]);
    let (start, units) = (cuts(&good)[0], cuts(&good)[1]);
    for wrong in start + 2..units {
        let mut again = good.clone();
        again[wrong] ^= 1;
        let bare = &again[start..];
        let noise = [&[0xFF; 50][..], &again].concat();
        for (case, bytes) in [bare, &again, &noise].into_iter().enumerate() {
            for (size, reset) in [(1, false), (bytes.len(), false), (bytes.len(), true)] {
                let mut bridge = new_bridge(false);
                assert_eq!(play_by(&mut bridge, &good, 1000).len(), 2);
                let header = bytes.len() - (good.len() - units);
                let mut frames = frames_to_the_end(&mut bridge, &bytes[..header], size).0;
                if reset {
                    bridge.reset();
                }
                let (more, told) = frames_to_the_end(&mut bridge, &bytes[header..], size);
                frames.extend(more);
                assert!(frames.is_empty() && told > 0, "{case}, byte {wrong}, by {size}");
                assert_eq!(length(&mut bridge, &good, 1000).0, 200);
            }
        }
    }
}

/// A file ends where its header says. In a container, that header may be the one of
/// a longer or a shorter stream.
#[test]
fn units_stay_within_the_total() {
    let units = [silence(0, 0), silence(1, UNIT)];
    for (total, right) in [(150, false), (200, true), (0, true)] {
        let bytes = file(&head(total), &units);
        assert_eq!(decode(&bytes).is_ok(), right);
        for size in [1, bytes.len()] {
            let mut bridge = new_bridge(false);
            let (played, told) = length(&mut bridge, &bytes, size);
            assert_eq!((played == 200, told), (right, !right), "{total}, by {size}");
        }
        let packets = &bytes[4..];
        assert_eq!(length(&mut new_bridge(false), packets, packets.len()), (200, false));
    }
    // A damaged one is not used, and brings no silence beyond the end.
    let mut bytes = file(&head(150), &units);
    *bytes.last_mut().unwrap() ^= 1;
    let (played, told) = length(&mut new_bridge(false), &bytes, bytes.len());
    assert_eq!((played, told), (100, false));
}

/// Two damaged units one after the other: the second one shows where the first one
/// ends, and its good blocks are played.
#[test]
fn a_damaged_unit_after_another_is_used() {
    let good = vector("plain");
    let cuts = cuts(&good);
    let mut bytes = good.clone();
    let (_, end, _) = unit_fields(&good[cuts[2]..]).unwrap();
    bytes[cuts[2] + end] ^= 1;
    bytes[cuts[3] + 1000] ^= 1;

    let expected = recover(&bytes).unwrap();
    let head = head_of(&good);
    let second = 2 * head.unit_size..3 * head.unit_size;
    assert!(expected.iter().any(|all| all[second.clone()].iter().any(|&sample| sample != 0)));
    for size in [1, 777, bytes.len()] {
        let (samples, _) = play_to_the_end(&mut new_bridge(false), &bytes, size);
        assert!(samples == expected, "by {size}");
    }
    // One packet for each unit, as a container gives them.
    let mut bridge = new_bridge(false);
    let mut frames = play_by(&mut bridge, &bytes[..cuts[1]], 1000);
    for unit in cuts[1..].windows(2) {
        frames.extend(play_by(&mut bridge, &bytes[unit[0]..unit[1]], good.len()));
    }
    assert!(samples_of(&frames) == expected);
}

/// Section 11: the length of a damaged unit is believed if a UNIT follows it. If the type
/// of that one is damaged too, it is passed over up to the next good one.
#[test]
fn a_damaged_type_does_not_show_where_a_unit_ends() {
    let good = vector("plain");
    let cuts = cuts(&good);
    let unit_size = head_of(&good).unit_size;
    let mut bytes = good.clone();
    bytes[cuts[3] - 1000] ^= 1;
    bytes[cuts[3]] = 20;
    bytes[cuts[3] + 1000] ^= 1; // else no inner check sees the damage
    let expected = recover(&bytes).unwrap();
    let heard = |unit: usize| {
        let of_unit = unit * unit_size..(unit + 1) * unit_size;
        expected.iter().any(|all| all[of_unit.clone()].iter().any(|&sample| sample != 0))
    };
    assert_eq!([0, 1, 2, 3].map(heard), [true, true, false, true]);
    for size in [1, 777, bytes.len()] {
        let (samples, _) = play_to_the_end(&mut new_bridge(false), &bytes, size);
        assert!(samples == expected, "by {size}");
    }
}

/// The blocks that describe the stream are counted each time, even if the header is
/// the same as before.
#[test]
fn a_repeated_header_may_come_with_too_much() {
    let good = vector("plain");
    assert_eq!(head_of(&good).level, 1);
    let cut = cuts(&good)[1];
    let large = [&good[..cut], &block(10, &[0; 70_000]), &good[cut..]].concat();
    for bytes in [&large[..], &large[4..]] {
        let mut bridge = new_bridge(false);
        assert!(!play_by(&mut bridge, &good, 5000).is_empty());
        let (frames, told) = frames_to_the_end(&mut bridge, bytes, bytes.len());
        assert!(frames.is_empty() && told > 0);
        assert!(!play_by(&mut bridge, &good, 5000).is_empty());
    }
}

/// A unit larger than its level allows is no damage if its check is right.
#[test]
fn a_right_unit_that_is_too_large_stops() {
    let mut parts = Parts::of(&vector("plain"));
    set_head_field(&mut parts.head, 8, 0);
    let sizes = [(1, false), (0, true)];
    for (level, allowed) in sizes {
        *parts.head.last_mut().unwrap() = level;
        let good = parts.write();
        let cuts = cuts(&good);
        let (start, _, end) = unit_fields(&good[cuts[2]..]).unwrap();
        let inside = &good[cuts[2] + start..cuts[2] + end - 4];
        let mut large = raw_unit(&[inside, &block(8, &vec![0; 3_100_000])].concat());
        seal(&mut large, &identity(&parts.head).unwrap());
        let bytes = [&good[..cuts[2]], &large, &good[cuts[3]..]].concat();
        assert_eq!(decode(&bytes).is_ok(), allowed);
        for size in [65_536, bytes.len()] {
            let (samples, told) = play_to_the_end(&mut new_bridge(false), &bytes, size);
            if allowed {
                assert!(told == 0 && samples == decode(&good).unwrap());
            } else {
                assert!(told > 0 && samples.first().is_none_or(|all| all.len() == 7000));
            }
        }
    }
}

/// `OPY1` begins with 79, which is also a type, odd and unknown.
#[test]
fn a_block_of_type_79_is_no_file() {
    for code in [77, 79] {
        let bytes = around(&block(code, b"abc"), 1);
        assert!(decode(&bytes).is_err());
        for size in [1, bytes.len()] {
            let (played, told) = length(&mut new_bridge(false), &bytes, size);
            assert!(played <= 100 && told, "type {code}, by {size}");
        }
        // Damaged, it is only lost.
        let mut damaged = block(code, b"abc");
        damaged[3] ^= 1;
        let bytes = around(&damaged, 1);
        assert_eq!(length(&mut new_bridge(false), &bytes, bytes.len()), (200, false));
    }
}

/// The damage of the last unit is told with the packet that has it. The unit itself
/// waits for the end of the stream, which an empty packet tells.
#[test]
fn damage_at_the_end_is_told_at_once() {
    let good = vector("plain");
    let expected = decode(&good).unwrap();
    let cuts = cuts(&good);
    let mut bytes = good.clone();
    bytes[cuts[cuts.len() - 2] + 1000] ^= 1;
    let result = push(&mut new_bridge(true), &bytes);
    assert!(result.error_message.contains("damaged"), "{}", result.error_message);

    let mut bridge = new_bridge(false);
    let before = samples_of(&push(&mut bridge, &bytes).frames);
    let unit_size = head_of(&good).unit_size;
    let last = expected[0].len().div_ceil(unit_size) - 1;
    assert_eq!(before[0].len(), last * unit_size);
    let after = samples_of(&push(&mut bridge, &[]).frames);
    for ((before, after), all) in before.iter().zip(&after).zip(&expected) {
        assert!(before[..] == all[..before.len()]);
        let rest = &all[before.len()..];
        assert!(after[..] == *rest || after.len() == rest.len() && after.iter().all(|&x| x == 0));
    }
    assert!(after.iter().flatten().any(|&sample| sample != 0));
}

/// Section 10: without a level, a stream may stop on the way. Whoever asks for it
/// gets it.
#[test]
fn a_stream_without_a_level_is_only_tried_if_asked_for() {
    let mut parts = Parts::of(&vector("plain"));
    let claimed = parts.write();
    *parts.head.last_mut().unwrap() = 0;
    let bytes = parts.write();
    let mut bridge = opy_bridge::new_bridge(false);
    assert!(!play_by(&mut bridge, &claimed, 5000).is_empty());
    let refused = push(&mut bridge, &bytes);
    assert!(refused.frames.is_empty() && refused.error_message.contains("without_level"));
    assert!(!bridge.configure("without_level".into(), "perhaps".into()));
    assert!(push(&mut bridge, &bytes).frames.is_empty());
    assert!(bridge.configure("without_level".into(), "try".into()));
    assert!(samples_of(&play_by(&mut bridge, &bytes, 5000)) == decode(&bytes).unwrap());
    assert!(bridge.configure("without_level".into(), "refuse".into()));
    assert!(push(&mut bridge, &bytes).frames.is_empty());
}

/// Section 6: MOTION and SOURCE need a PROGRAMME, wherever they are.
#[test]
fn metadata_needs_a_programme() {
    let source = || block(10, &[0, 1, b't', 0]);
    let with = |metadata| unit(1, UNIT, UNIT, 0, &[audio(0, &[]), metadata]);
    let first = file(&head(0), &[source(), silence(0, 0), silence(1, UNIT)]);
    let inside = |metadata| file(&head(0), &[silence(0, 0), with(metadata), silence(2, 2 * UNIT)]);
    let cases = [(first, 0), (inside(source()), 100), (inside(block(4, &[0])), 100)];
    for (case, (bytes, before)) in cases.into_iter().enumerate() {
        assert_eq!(decode(&bytes), Err(opy_decoder::Error::MissingProgramme));
        for size in [1, bytes.len()] {
            let mut bridge = new_bridge(false);
            let (played, told) = length(&mut bridge, &bytes, size);
            assert!(played <= before && told, "{case}, by {size}: {played}");
        }
    }
}

/// Section 2: a DIGEST has its place in a unit only.
#[test]
fn a_digest_outside_a_unit_is_refused() {
    for (place, before) in [(0, 0), (1, 100), (2, 200)] {
        let mut blocks = vec![silence(0, 0), silence(1, UNIT)];
        blocks.insert(place, digest(&[vec![0; UNIT as usize]]));
        let bytes = file(&head(0), &blocks);
        assert_eq!(decode(&bytes), Err(opy_decoder::Error::MisplacedBlock(14)));
        for size in [1, bytes.len()] {
            let (played, told) = length(&mut new_bridge(false), &bytes, size);
            assert!(played <= before && told, "{place}, by {size}: {played}");
        }
    }
}

/// Section 11: units that are missing count for the level, if they have no room.
#[test]
fn missing_units_need_room() {
    let mut head = head_payload(0, 4800, 64, 0, 1);
    head.push(1); // the level: 20 units in a second
    let silent = |index, start| unit(index, start, 4800, 0, &[audio(0, &[])]);
    for (next, room) in [(2, true), (10, true), (30, false)] {
        let bytes = file(&head, &[silent(0, 0), silent(next, 9600), silent(next + 1, 14_400)]);
        assert_eq!(recovers_to_the_end(&bytes), room, "{next}");
        for size in [7, bytes.len()] {
            let (played, told) = length(&mut new_bridge(false), &bytes, size);
            let expected = if room { 19_200 } else { 4800 };
            // The host drops the frames of a packet that has an error.
            assert!(
                told != room && (played == expected || told && played == 0),
                "{next}: {played}"
            );
        }
    }
}

fn recovers_to_the_end(bytes: &[u8]) -> bool {
    let mut recovery = opy_decoder::Recovery::open(bytes).unwrap();
    loop {
        match recovery.next_piece() {
            Ok(Some(_)) => {}
            end => return end.is_ok(),
        }
    }
}

/// A sound may be missing without a trace, beside other damage: what may refer to it
/// is silent too, and no more than for the reference decoder.
#[test]
fn a_sound_may_be_missing_without_a_trace() {
    for name in playable() {
        let good = vector(name);
        let cuts = cuts(&good);
        let (second, third) = (cuts[2], cuts[3]);
        let (_, fields, _) = unit_fields(&good[second..third]).unwrap();
        let mut blocks = vec![second + fields + 2];
        for _ in 0..head_of(&good).elements() {
            let at = blocks[blocks.len() - 1];
            let (_, length, start) =
                opy_bridge::framing::block_header(&good[at..]).unwrap().unwrap();
            blocks.push(at + start + length as usize + 2);
        }
        assert_eq!(blocks[blocks.len() - 1], third - 4);
        // The damage is in another sound, or in a block that no sound needs.
        let mut other = block(8, &[0; 5]);
        *other.last_mut().unwrap() ^= 1;
        for gone in 0..blocks.len() - 1 {
            for damaged in (0..blocks.len()).filter(|&damaged| damaged != gone) {
                let mut bytes = good.clone();
                match blocks.get(damaged + 1) {
                    Some(end) => bytes[end - 3] ^= 1,
                    None => drop(bytes.splice(third - 4..third - 4, other.iter().copied())),
                }
                bytes.drain(blocks[gone]..blocks[gone + 1]);
                let expected = recover(&bytes).unwrap();
                for size in [1000, bytes.len()] {
                    let (samples, _) = play_to_the_end(&mut new_bridge(false), &bytes, size);
                    assert!(samples == expected, "{name}, {gone} gone, {damaged} damaged");
                }
            }
        }
    }
}

/// Each unit of a file: its start, up to its first block, its blocks, its check.
fn split_units(file: &[u8]) -> (usize, Vec<Vec<Vec<u8>>>) {
    let cuts = cuts(file);
    let is_unit = |at: &&[usize]| file[at[0]] == 3;
    let first = cuts.windows(2).find(is_unit).unwrap()[0];
    let units = cuts.windows(2).filter(is_unit).map(|at| {
        let unit = &file[at[0]..at[1]];
        let (_, fields, end) = unit_fields(unit).unwrap();
        let mut parts = vec![unit[..fields + 2].to_vec()];
        let mut rest = &unit[fields + 2..end - 4];
        while !rest.is_empty() {
            let (_, length, start) = opy_bridge::framing::block_header(rest).unwrap().unwrap();
            let (block, after) = rest.split_at(start + length as usize + 2);
            parts.push(block.to_vec());
            rest = after;
        }
        parts.push(unit[end - 4..].to_vec());
        parts
    });
    (first, units.collect())
}

/// Whole blocks lost, copied, moved or exchanged between units, with blocks that are
/// skipped between units and bytes changed: they are right by themselves, and only a
/// check that depends on the unit tells that they are not its own. The same samples as
/// those of the reference decoder, and none that is not of its place.
#[test]
fn whole_blocks_of_another_unit() {
    let mut random = Random(42);
    let (mut same, mut silent) = (0, 0);
    for name in playable() {
        let good = vector(name);
        let original = decode(&good).unwrap();
        let (first, units) = split_units(&good);
        for round in 0..120 {
            let mut parts = units.clone();
            for _ in 0..1 + random.below(3) {
                // The first unit stays as it is: without it, nothing says when it began.
                let count = parts.len() as u64 - 1;
                if count < 2 {
                    break;
                }
                let one = random.below(count);
                let two = (one + 1 + random.below(count - 1)) % count;
                let (one, two) = (1 + one.min(two) as usize, 1 + one.max(two) as usize);
                if parts[one].len() < 4 || parts[two].len() < 4 {
                    continue;
                }
                let a = 1 + random.below(parts[one].len() as u64 - 2) as usize;
                let b = 1 + random.below(parts[two].len() as u64 - 2) as usize;
                match random.below(7) {
                    0 => {
                        let block = parts[one].remove(a);
                        parts[two].insert(b, block);
                    }
                    1 => parts[two][b] = parts[one][a].clone(),
                    2 => parts[one][a] = parts[two][b].clone(),
                    3 => drop(parts[one].remove(a)),
                    4 => {
                        let block = parts[one][a].clone();
                        parts[one][a] = std::mem::replace(&mut parts[two][b], block);
                    }
                    5 => {
                        // From a block of one to a block of the other, all is gone.
                        let end = parts[two].split_off(b);
                        parts[one].truncate(a);
                        parts[one].extend(end);
                        parts.drain(one + 1..=two);
                    }
                    _ => {
                        let byte = random.below(parts[one][a].len() as u64) as usize;
                        parts[one][a][byte] ^= 1 << random.below(8);
                    }
                }
            }
            for unit in &mut parts {
                if random.below(3) == 0 {
                    unit.push(block(20, b"later"));
                }
            }
            let bytes = [&good[..first], &parts.concat().concat()].concat();
            let (expected, end) = recover_to_the_end(&bytes).unwrap();
            for size in [1 + random.below(3000) as usize, bytes.len()] {
                let (samples, _) = play_to_the_end(&mut new_bridge(false), &bytes, size);
                for (got, expected) in samples.iter().zip(&expected) {
                    // Silence after the last unit found is not written.
                    let as_expected = expected.starts_with(got)
                        && got.len() >= end
                        && expected[got.len()..].iter().all(|&sample| sample == 0);
                    assert!(as_expected, "{name}, round {round}, by {size}");
                }
            }
            for (got, original) in expected.iter().zip(&original) {
                for (got, original) in got.iter().zip(original).filter(|(_, &o)| o != 0) {
                    assert!([0, *original].contains(got), "{name}, round {round}");
                    if got == original {
                        same += 1;
                    } else {
                        silent += 1;
                    }
                }
            }
        }
    }
    assert!(same > silent && silent > 0, "{same}, {silent}");
}

/// A unit in which no inner check sees the damage is lost, whatever shows where it ends;
/// and only then.
#[test]
fn unseen_damage_loses_the_whole_unit() {
    let good = vector("plain");
    let original = decode(&good).unwrap();
    let cuts = cuts(&good);
    let (start, end, next) = (cuts[2], cuts[3], cuts[4]);
    let unit_size = head_of(&good).unit_size;
    let lost = without(&original, 1..2, unit_size);
    let skipped = |length| block(20, &vec![0; length]);
    let mut wrong = skipped(40);
    wrong[9] = 1;
    let mut other_check = good[end..next].to_vec();
    *other_check.last_mut().unwrap() ^= 1;
    for between in [vec![], skipped(0), skipped(40), wrong] {
        let mut bytes = [&good[..end], &between, &good[end..]].concat();
        bytes[end - 1] ^= 1;
        assert!(recover(&bytes).unwrap() == lost);
        for size in [1, 777, bytes.len()] {
            let (samples, _) = play_to_the_end(&mut new_bridge(false), &bytes, size);
            assert!(samples == lost, "{} between, by {size}", between.len());
        }
    }
    // Bytes of the check are lost, or as many as the last block has: 5.
    for gone in 1..=6 {
        let bytes = [&good[..end - gone], &good[end..]].concat();
        let expected = recover(&bytes).unwrap();
        assert_eq!(expected == lost, gone < 6);
        for size in [1, 777, bytes.len()] {
            let (samples, _) = play_to_the_end(&mut new_bridge(false), &bytes, size);
            assert!(samples == expected, "{gone} gone, by {size}");
        }
    }
    // A wrong length, and what follows says where the unit ends.
    let mut length = good.clone();
    length[start + 1] ^= 1;
    let also = without(&lost, 2..3, unit_size);
    let after = [&length[..end], &other_check, &good[next..]].concat();
    for (bytes, expected) in [(length, &lost), (after, &also)] {
        assert!(recover(&bytes).unwrap() == *expected);
        for size in [1, 777, bytes.len()] {
            let (samples, _) = play_to_the_end(&mut new_bridge(false), &bytes, size);
            assert!(samples == *expected, "by {size}");
        }
    }
}

/// A bridge that has the header of the streams of this file, and was reset.
fn after_a_seek(header: &[u8]) -> FormatBridgeBox {
    let mut bridge = new_bridge(false);
    assert!(play_by(&mut bridge, header, 1000).is_empty());
    bridge.reset();
    bridge
}

/// The first block after a seek is judged by its check as any other, wherever the
/// packets are cut.
#[test]
fn the_first_block_after_a_seek_is_a_block() {
    let header = file(&head(0), &[]);
    let good = |index| sealed(silence(index, index * UNIT));
    let source = block(10, &[0, 1, b't', 0]);
    let stops: Vec<Vec<u8>> = vec![
        sealed(unit(1, UNIT, UNIT, 160, &[audio(0, &[])])),
        block(77, b"abc"),
        block(79, b"abc"),
        block(9, &[7; 60]),
    ];
    for (case, first) in stops.iter().enumerate() {
        let bytes = [&first[..], &good(2)].concat();
        for size in 1..=bytes.len() {
            let result = length(&mut after_a_seek(&header), &bytes, size);
            assert_eq!(result, (0, true), "{case}, by {size}");
        }
    }
    // A seek may lead to a block inside a unit: its check says that it is no other.
    let inside = |mut block: Vec<u8>| {
        seal_inside(&mut block, &[0xFFFF], 0x1234);
        block
    };
    // Or it is right by chance.
    for first in [inside(audio(0, &[])), audio(0, &[])] {
        let bytes = [first, good(2)].concat();
        for size in 1..=bytes.len() {
            let result = length(&mut after_a_seek(&header), &bytes, size);
            assert_eq!(result, (100, false), "by {size}");
        }
    }
    // So may others be, and what follows them.
    for inner in [source, block(8, b"abc")] {
        let inner = inside([inner, audio(0, &[])].concat());
        let bytes = [&inner[..], &[1, 2, 3, 4], &good(2), &good(3)].concat();
        for size in 1..=bytes.len() {
            let result = length(&mut after_a_seek(&header), &bytes, size);
            assert_eq!(result, (200, false), "by {size}");
        }
    }
    // What an even one holds is data: a unit, even in a file or before the start of one.
    let one = [good(5), file(&head(0), &[good(5)]), [&good(5), &b"OPY1"[..]].concat()];
    for (case, data) in one.iter().enumerate() {
        let bytes = [block(8, data), good(1), good(2)].concat();
        for size in 1..=bytes.len() {
            let result = length(&mut after_a_seek(&header), &bytes, size);
            assert_eq!(result, (200, false), "{case}, by {size}");
        }
    }
}

/// So is a large one, although much has to come before its check.
#[test]
fn a_large_first_block_after_a_seek_is_a_block() {
    let header = file(&head(0), &[]);
    let good = |index| sealed(silence(index, index * UNIT));
    let zeros = vec![0; 1_100_000];
    let phase = unit(1, UNIT, UNIT, 160, &[audio(0, &[]), block(8, &zeros)]);
    let cases = [
        (sealed(phase), (0, true)),
        (block(79, &zeros), (0, true)),
        (block(8, &[&zeros[..], &good(5)].concat()), (100, false)),
        (block(8, &[&good(5), &zeros[..]].concat()), (100, false)),
    ];
    for (case, (first, expected)) in cases.iter().enumerate() {
        let bytes = [&first[..], &good(2)].concat();
        for size in [10_007, 65_536, bytes.len()] {
            let result = length(&mut after_a_seek(&header), &bytes, size);
            assert_eq!(result, *expected, "{case}, by {size}");
        }
    }
    // Unless it only looks like one: the stream is not kept waiting.
    let units: Vec<_> = (1..4).map(good).collect();
    for start in [uvs(&[8, 60_000_000]), uvs(&[79, 60_000_000]), uvs(&[1, 1000])] {
        let bytes = [&start[..], &[7; 50], &good(0), &units.concat()].concat();
        for size in [1, bytes.len()] {
            let frames = play_by(&mut after_a_seek(&header), &bytes, size);
            let played: u32 = frames.iter().map(|frame| frame.sample_count).sum();
            assert_eq!(played, 400, "by {size}");
        }
    }
}

/// In a file that starts there, after bytes that announce more than there is.
#[test]
fn a_new_file_after_a_seek_is_not_kept_waiting() {
    let header = file(&head(0), &[]);
    let units: Vec<_> =
        (0..3).map(|index| unit(index, index * 200, 200, 0, &[audio(0, &[])])).collect();
    let new = file(&head_payload(0, 200, 64, 0, 1), &units);
    let bytes = [&uvs(&[8, 60_000_000])[..], &[7; 50], &new].concat();
    for size in [1, bytes.len()] {
        let frames = play_by(&mut after_a_seek(&header), &bytes, size);
        let played: u32 = frames.iter().map(|frame| frame.sample_count).sum();
        assert_eq!(played, 600, "by {size}");
    }
}

/// What is wrong inside a unit, under right checks, does not show that the unit is
/// damaged: nothing in it is played.
#[test]
fn a_defect_inside_a_unit_is_no_damage() {
    let copy = block(8, &sealed(silence(2, 2 * UNIT)));
    let odd = |code| unit(1, UNIT, UNIT, 0, &[audio(0, &[]), block(code, b"abc"), copy.clone()]);
    let phase = unit(1, UNIT, UNIT, 160, &[audio(0, &[]), copy.clone()]);
    let nested = unit(1, UNIT, UNIT, 0, &[audio(0, &[]), sealed(silence(2, 2 * UNIT))]);
    let mut check = unit(1, UNIT, UNIT, 0, &[audio(0, &[]), copy.clone()]);
    let (_, end, _) = unit_fields(&check).unwrap();
    check[end] ^= 1;
    seal_block(&mut check, &identity(&head(0)).unwrap());
    let sealed = [odd(9), odd(1), odd(2), phase, nested].map(sealed);
    for (case, wrong) in sealed.into_iter().chain([check]).enumerate() {
        let bytes = around(&wrong, 2);
        assert!(decode(&bytes).is_err());
        for size in [1, 7, bytes.len()] {
            let (played, told) = length(&mut new_bridge(false), &bytes, size);
            assert!(played <= 100 && told, "{case}, by {size}: {played}");
        }
    }
}

/// A unit whose type takes several bytes is damaged like any other.
#[test]
fn a_type_of_several_bytes_may_be_damaged() {
    let good = vector("plain");
    let cuts = cuts(&good);
    let expected = {
        let mut bytes = good.clone();
        bytes[cuts[3] - 100] ^= 1;
        recover(&bytes).unwrap()
    };
    let unit_size = head_of(&good).unit_size;
    assert!(expected.iter().any(|all| all[unit_size..2 * unit_size].iter().any(|&s| s != 0)));
    let mut bytes = good.clone();
    bytes.splice(cuts[2]..cuts[2] + 1, [0x83, 0x80, 0]);
    bytes[cuts[3] + 2 - 100] ^= 1;
    for size in [1, 777, bytes.len()] {
        let (samples, _) = play_to_the_end(&mut new_bridge(false), &bytes, size);
        assert!(samples == expected, "by {size}");
    }
}

/// After a seek too, a damaged header is a header, whatever is damaged in it.
#[test]
fn a_damaged_header_after_a_seek_ends_the_last_stream() {
    let good = file(&head(0), &[silence(0, 0), silence(1, UNIT)]);
    let (start, units) = (cuts(&good)[0], cuts(&good)[1]);
    for wrong in start + 2..units {
        let mut again = good[start..].to_vec();
        again[wrong - start] ^= 1;
        // The first unit may also be after a block that is not known.
        let mut other = again.clone();
        other.splice(units - start..units - start, block(8, b"abc"));
        for bytes in [&again, &other] {
            // A second seek does not bring the last stream back.
            for cut in [(wrong - start + 1).max(7), units - start] {
                let mut bridge = new_bridge(false);
                assert_eq!(play_by(&mut bridge, &good, 1000).len(), 2);
                bridge.reset();
                push(&mut bridge, &bytes[..cut]);
                bridge.reset();
                let (played, _) = length(&mut bridge, &good[units..], 1000);
                assert_eq!(played, 0, "byte {wrong}, cut at {cut}");
            }
            for size in [1, units - start, bytes.len()] {
                let mut bridge = new_bridge(false);
                assert_eq!(play_by(&mut bridge, &good, 1000).len(), 2);
                bridge.reset();
                let (played, told) = length(&mut bridge, bytes, size);
                assert!(played == 0 && told, "byte {wrong}, by {size}");
            }
        }
    }
}

/// Also if the block that follows it is a large one.
#[test]
fn a_damaged_header_may_be_known_by_a_large_block() {
    let good = file(&head(0), &[silence(0, 0), silence(1, UNIT)]);
    let (start, units) = (cuts(&good)[0], cuts(&good)[1]);
    let mut header = good[start..units].to_vec();
    *header.last_mut().unwrap() ^= 1;
    let bytes = [&header[..], &block(8, &vec![0; 1_100_000]), &good[units..]].concat();
    for size in [10_007, 65_536, bytes.len()] {
        let (played, told) = length(&mut after_a_seek(&good[..units]), &bytes, size);
        assert!(played == 0 && told, "by {size}");
    }
}

/// The total of a file does not bind the same header without `OPY1`.
#[test]
fn a_header_given_again_states_no_total() {
    for unit_size in [100, 1000] {
        let head = head_payload(0, unit_size, 64, 100, 1);
        let bytes = file(&head, &[silence(0, 0)]);
        let later = unit(1, 100, unit_size, 0, &[audio(0, &[])]);
        let again = file(&head, &[later])[4..].to_vec();
        for reset in [false, true] {
            let mut bridge = new_bridge(false);
            assert_eq!(length(&mut bridge, &bytes, 1000), (100, false));
            if reset {
                bridge.reset();
            }
            assert_eq!(length(&mut bridge, &again, 1000), (unit_size as usize, false));
        }
    }
}

/// The first unit after a seek shows where it ends, even with damaged fields.
#[test]
fn a_damaged_unit_after_a_seek_shows_the_next_one() {
    let good = vector("plain");
    let cuts = cuts(&good);
    let mut bytes = good.clone();
    let (_, end, _) = unit_fields(&good[cuts[2]..]).unwrap();
    bytes[cuts[2] + end] ^= 1;
    bytes[cuts[3] + 1000] ^= 1;
    let unit_size = head_of(&good).unit_size;
    let expected: Samples =
        recover(&bytes).unwrap().iter().map(|all| all[2 * unit_size..].to_vec()).collect();
    for size in [1, 777, bytes.len()] {
        let mut bridge = after_a_seek(&bytes[..cuts[1]]);
        let (samples, _) = play_to_the_end(&mut bridge, &bytes[cuts[2]..], size);
        assert!(samples == expected, "by {size}");
    }
}

/// However large it is.
#[test]
fn a_large_damaged_unit_after_a_seek_shows_the_next_one() {
    let head = head(0);
    let large = [audio(0, &[]), block(8, &vec![0; 1_400_000])];
    let mut first = sealed(unit(0, 0, UNIT, 0, &large));
    let (_, end, _) = unit_fields(&first).unwrap();
    first[end] ^= 1;
    let mut second = sealed(silence(1, UNIT));
    *second.last_mut().unwrap() ^= 1;
    let bytes = [first, second, sealed(silence(2, 2 * UNIT))].concat();
    for size in [10_007, 65_536, bytes.len()] {
        // The second one is given with its good elements, the first one is lost.
        let mut bridge = after_a_seek(&file(&head, &[]));
        assert_eq!(length(&mut bridge, &bytes, size), (200, false), "by {size}");
    }
}

/// A unit may be larger than any encoder makes it, also where the reader looks for
/// one. Its level is checked there too.
#[test]
fn a_large_unit_is_found_after_noise() {
    for (level, allowed) in [(0, true), (1, false)] {
        let mut head = head(0);
        head.push(level);
        let blocks = [audio(0, &[]), block(8, &vec![0; 3_100_000])];
        let mut large = unit(0, 0, UNIT, 0, &blocks);
        seal(&mut large, &identity(&head).unwrap());
        let bytes = [&[0xFF; 9][..], &large].concat();
        for size in [65_536, bytes.len()] {
            let mut bridge = after_a_seek(&file(&head, &[]));
            let (played, told) = length(&mut bridge, &bytes, size);
            assert_eq!((played, told), if allowed { (100, false) } else { (0, true) }, "{level}");
        }
    }
}

/// Section 6: a reader that starts later only judges the units that it reads.
#[test]
fn a_seek_leaves_a_wrong_unit_behind() {
    let source = block(10, &[0, 1, b't', 0]);
    let wrong = unit(1, UNIT, UNIT, 0, &[audio(0, &[]), source]);
    let mut bridge = new_bridge(false);
    let bytes = file(&head(0), &[silence(0, 0), wrong]);
    assert!(length(&mut bridge, &bytes, bytes.len()).1);
    assert_eq!(length(&mut bridge, &sealed(silence(2, 2 * UNIT)), 1000), (0, true));
    bridge.reset();
    assert_eq!(length(&mut bridge, &sealed(silence(2, 2 * UNIT)), 1000), (100, false));
}

/// From any byte on, the cuts change nothing, and every unit that follows is played.
#[test]
fn a_seek_to_any_byte_depends_on_no_cut() {
    // The one is like the start of a unit, the other holds a whole one.
    let like_a_unit = block(12, &[3, 40, 3, 1, 1, 200]);
    let others = [
        vec![block(8, &sealed(silence(0, 0))), like_a_unit],
        vec![block(12, &[7, 40, 9, 1, 1, 200, 5, 6, 7, 8, 9, 9, 1, 40])],
    ];
    for (case, other) in others.iter().enumerate() {
        let blocks = [&[audio(0, &[])], &other[..]].concat();
        let units: Vec<_> =
            (0..6).map(|index| unit(index, index * UNIT, UNIT, 0, &blocks)).collect();
        let bytes = file(&head(0), &units);
        let cuts = cuts(&bytes);
        let header = &bytes[..cuts[1]];
        for start in cuts[1]..cuts[5] {
            let whole = length(&mut after_a_seek(header), &bytes[start..], bytes.len());
            // The unit inside another is one too, if the block around it is not known.
            let next = cuts.iter().filter(|&&cut| cut >= start && cut < bytes.len()).count();
            assert!(whole.0 >= 100 * next, "{case}, from {start}: {}", whole.0);
            for size in 1..60 {
                let cut = length(&mut after_a_seek(header), &bytes[start..], size);
                assert_eq!(cut, whole, "{case}, from {start}, by {size}");
            }
        }
    }
}

/// Bytes that look like many blocks which announce more than there is cost no more
/// than others.
#[test]
fn false_blocks_cost_in_proportion() {
    let start = std::time::Instant::now();
    let header = file(&head(0), &[]);
    let good = |index| sealed(silence(index, index * UNIT));
    let ends = [good(1), good(2)].concat();

    // A header, then a unit that would hold all the rest.
    let whole = good(0);
    let (fields, end, _) = unit_fields(&whole).unwrap();
    let long = [&uvs(&[3, 60_000_000])[..], &whole[fields..end + 2], &[5, 1, 0, 0, 0]].concat();
    let headers = [&[&header[..], &long].concat().repeat(16_000)[..], &ends].concat();
    // Blocks that all end at the same place, far away.
    let nested = |code: u64| {
        let mut bytes = Vec::new();
        for index in 1..20_000 {
            bytes.extend(good(index));
            bytes.extend(uvs(&[code, 4_000_000 - bytes.len() as u64]));
        }
        bytes
    };
    for bytes in [headers, nested(77), nested(8)] {
        for reset in [false, true] {
            let mut bridge = new_bridge(false);
            push(&mut bridge, &header);
            if reset {
                bridge.reset();
            }
            frames_to_the_end(&mut bridge, &bytes, 65_536);
        }
    }
    // A damaged block is not verified again with every packet.
    let mut wrong = block(77, &vec![0; 2_000_000]);
    *wrong.last_mut().unwrap() ^= 1;
    let bytes = [&wrong[..], &uvs(&[2, 1_000_000]), &vec![0; 900_000]].concat();
    frames_to_the_end(&mut after_a_seek(&header), &bytes, 1000);
    // It took minutes.
    assert!(start.elapsed().as_secs() < 30, "{:?}", start.elapsed());
}

/// The start of a new header is enough to end the last stream, wherever the bytes end.
#[test]
fn a_cut_header_ends_the_last_stream() {
    let good = file(&head(0), &[0, 1, 2, 3].map(|index| silence(index, index * UNIT)));
    let cuts = cuts(&good);
    let bare = &good[cuts[0]..cuts[1]];
    let noise = [&[0xFF; 50][..], bare].concat();
    let stop = sealed(unit(2, 2 * UNIT, UNIT, 160, &[audio(0, &[])]));
    let stopped = [&stop[..], &good[..cuts[1]]].concat();
    let later = [&stop[..], &good[cuts[4]..], &good[..cuts[1]]].concat();
    // Where no block has to start, sound may be like the first bytes of a header.
    let fields = 2 + 4;
    // The new bytes, how many of them are needed, and whether a seek may come first.
    let cases = [
        (bare, 1, false),
        (&good[..cuts[1]], 1, false),
        (bare, fields, true),
        (&good[..cuts[1]], 4, true),
        (&noise[..], 50 + fields, false),
        (&noise[..], 50 + fields, true),
        (&stopped[..], stop.len() + 1, false),
        (&later[..], later.len() - cuts[1] + 1, false),
    ];
    for (case, (bytes, least, seek)) in cases.into_iter().enumerate() {
        for cut in least..bytes.len() {
            for end in [false, true] {
                let mut bridge = new_bridge(false);
                assert_eq!(play_by(&mut bridge, &good[..cuts[3]], 1000).len(), 2);
                if seek {
                    bridge.reset();
                }
                push(&mut bridge, &bytes[..cut]);
                if end {
                    push(&mut bridge, &[]);
                }
                bridge.reset();
                let (played, _) = length(&mut bridge, &good[cuts[3]..], 1000);
                assert_eq!(played, 0, "{case}, cut at {cut}, end {end}");
            }
        }
    }
}

/// The checks of the units do not depend on the length that a header states: the units
/// of another stream may be right with the last header, but not with its PROGRAMME.
#[test]
fn a_header_of_another_length_ends_the_last_stream() {
    let units: Vec<_> = (0..8).map(|index| silence(index, index * UNIT)).collect();
    let good = file(&head(0), &units);
    let other = &file(&head(8 * UNIT), &units);
    let (start, first) = (cuts(other)[0], cuts(other)[1]);
    let bare = &other[start..first];
    let mut wrong = bare.to_vec();
    *wrong.last_mut().unwrap() ^= 1;
    let mut programme = block(2, b"not one");
    *programme.last_mut().unwrap() ^= 1;
    let noise = [0xFF; 50];
    let stop = [&block(77, b"abc")[..], &other[..first - 1]].concat();
    // The bytes, and whether a seek comes before and after them.
    let cases = [
        (wrong.clone(), true, false),
        ([&wrong[..], &programme].concat(), true, false),
        ([&noise[..], &wrong].concat(), false, false),
        (bare[..bare.len() - 1].to_vec(), true, true),
        ([&noise[..], &bare[..bare.len() - 1]].concat(), false, true),
        (wrong.clone(), true, true),
        (stop, false, true),
    ];
    for (case, (bytes, before, after)) in cases.iter().enumerate() {
        for size in [1, 7, 1000] {
            let mut bridge = new_bridge(false);
            assert_eq!(play_by(&mut bridge, &good, 1000).len(), 8);
            if *before {
                bridge.reset();
            }
            if *after {
                bytes.chunks(size).for_each(|piece| drop(push(&mut bridge, piece)));
                bridge.reset();
                assert_eq!(length(&mut bridge, &other[first..], size).0, 0, "{case}, by {size}");
            } else {
                let bytes = [&bytes[..], &other[first..]].concat();
                assert_eq!(length(&mut bridge, &bytes, size).0, 0, "{case}, by {size}");
            }
        }
    }
}

/// Sound may be like the first bytes of a header. A good stream keeps its own, wherever
/// its bytes are cut.
#[test]
fn a_good_stream_keeps_its_header() {
    let mut random = Random(17);
    for name in ["plain", "accepted/motion-random-1", "accepted/source-data"] {
        let good = vector(name);
        let (cuts, end) = (cuts(&good), good.len());
        let units = *cuts.iter().find(|&&cut| good[cut] == 3).unwrap();
        let last = *cuts.iter().rev().find(|&&cut| cut < end).unwrap();
        let after = |bridge: &mut FormatBridgeBox| {
            bridge.reset();
            play_to_the_end(bridge, &good[last..], 1000).0
        };
        let expected = after(&mut after_a_seek(&good[..units]));
        assert!(!expected[0].is_empty(), "{name}");
        for round in 0..3000 {
            let from = units + random.below((end - units) as u64) as usize;
            let to = from + 1 + random.below((end - from).min(3000) as u64) as usize;
            let mut bridge = new_bridge(false);
            // From the start on, or after a seek.
            let from = if round % 3 == 0 { units } else { from };
            push(&mut bridge, &good[..units]);
            if from > units {
                bridge.reset();
            }
            push(&mut bridge, &good[from..to]);
            if round % 2 == 0 {
                push(&mut bridge, &[]);
            }
            assert!(after(&mut bridge) == expected, "{name}, {from}..{to}, round {round}");
        }
    }
}

/// After a seek, what may follow a damaged block does not keep the stream waiting.
#[test]
fn a_seek_waits_for_no_false_block() {
    let header = file(&head(0), &[]);
    let units: Vec<_> = (1..5).map(|index| sealed(silence(index, index * UNIT))).collect();
    let bytes = [&[8, 0, 0, 0][..], &uvs(&[2, 1_000_000]), &units.concat()].concat();
    for size in [1, bytes.len()] {
        let frames = play_by(&mut after_a_seek(&header), &bytes, size);
        let played: u32 = frames.iter().map(|frame| frame.sample_count).sum();
        assert_eq!(played, 400, "by {size}");
    }
}

/// How late a unit may come is counted in the stream, not in packets.
#[test]
fn an_older_unit_is_taken_at_the_same_place() {
    let good = |index| sealed(silence(index, index * UNIT));
    let first = file(&head(0), &[0, 1, 2, 3].map(|index| silence(index, index * UNIT)));
    let mut results = Vec::new();
    for noise in (1_050_000..1_200_000).step_by(10_000) {
        let bytes = [&first[..], &vec![0xFF; noise], &good(1), &good(2)].concat();
        let all =
            [100, 65_536, bytes.len()].map(|size| length(&mut new_bridge(false), &bytes, size));
        assert!(all.iter().all(|one| *one == all[0]), "{noise}: {all:?}");
        results.push(all[0].0);
    }
    assert!(results.contains(&400) && results.contains(&600), "{results:?}");
}

/// Any damage, then any seek: the cuts change neither the samples nor the errors.
#[test]
fn the_cuts_change_nothing_whatever_is_damaged() {
    let mut random = Random(41);
    let other = if cfg!(feature = "cross-prediction") { "cross" } else { "filters" };
    for name in ["plain", other] {
        let one = vector(name);
        let first = cuts(&one)[1];
        let good = [&one[..], &one].concat();
        for round in 0..160 {
            let mut bytes = good.clone();
            for _ in 0..1 + random.below(3) {
                let at = first + random.below((bytes.len() - first) as u64) as usize;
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
            let seek = round % 2 == 1;
            let from = if seek { first + random.below(one.len() as u64) as usize } else { 0 };
            let play = |size| {
                let mut bridge = if seek { after_a_seek(&one[..first]) } else { new_bridge(false) };
                play_to_the_end(&mut bridge, &bytes[from..], size).0
            };
            let whole = play(bytes.len());
            for size in [1 + random.below(40) as usize, 777, 10_007] {
                assert!(play(size) == whole, "{name}, round {round}, from {from}, by {size}");
            }
        }
    }
}
