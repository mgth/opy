// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright 2026 The OPY format authors

//! The blocks that the bridge passes without reading them, and those whose length is wrong:
//! what they hold is played only if this stream must go on there, and wherever the packets
//! are cut.

mod common;

use common::format::writer::programme_bytes;
use common::format::*;
use common::*;
use opy_decoder::{Grid, System};
use std::sync::LazyLock;

/// More than the bridge holds.
const HUGE: usize = (1 << 26) + 1;

/// The payload of a HEAD; `mark` tells one stream from another.
fn head(mark: u8) -> Vec<u8> {
    [&head_payload(0, 100, 64, 0, 1)[..], &[0, mark]].concat()
}

/// The coded data of one sample, another one for each unit, and that sample.
static SOUNDS: LazyLock<Vec<(Vec<u8>, i32)>> = LazyLock::new(|| {
    let mut sounds: Vec<(Vec<u8>, i32)> = Vec::new();
    for last in 0..=u16::MAX {
        let [a, b] = last.to_le_bytes();
        let data = vec![4, 236, 14, 48, a, b];
        let one = file(&head(0), &[with_sound(&head(0), 0, &data, &[])]);
        let sample = decode(&one).map_or(0, |samples| samples[0][0]);
        if sample != 0 && sounds.iter().all(|(_, known)| *known != sample) {
            sounds.push((data, sample));
        }
        if sounds.len() == 12 {
            break;
        }
    }
    sounds
});

fn with_sound(head: &[u8], index: u64, sound: &[u8], blocks: &[Vec<u8>]) -> Vec<u8> {
    let mut unit = unit(index, index, 1, 0, &[&[audio(0, sound)], blocks].concat());
    seal(&mut unit, &identity(head).unwrap());
    unit
}

/// The unit of one sample with this number, which holds `blocks` too.
fn holding(head: &[u8], index: u64, blocks: &[Vec<u8>]) -> Vec<u8> {
    with_sound(head, index, &SOUNDS[index as usize].0, blocks)
}

fn units(head: &[u8], numbers: std::ops::Range<u64>) -> Vec<u8> {
    numbers.flat_map(|index| holding(head, index, &[])).collect()
}

/// The first fields of the unit with this number, under any length.
fn start_of(head: &[u8], index: u64, length: u64) -> Vec<u8> {
    let unit = holding(head, index, &[]);
    let (from, fields, _) = unit_fields(&unit).unwrap();
    [&uvs(&[3, length])[..], &unit[from..fields + 2]].concat()
}

fn description() -> Vec<u8> {
    let grid = Grid { system: System::Cartesian, position: [10; 3], size: 10, gain: 4, scalar: 10 };
    block(2, &programme_bytes(&grid, 1))
}

/// `OPY1`, HEAD and PROGRAMME.
fn start(head: &[u8]) -> Vec<u8> {
    [b"OPY1", &block(1, head)[..], &description()].concat()
}

/// The samples of these units.
fn sound(numbers: impl Iterator<Item = u64>) -> Vec<i32> {
    numbers.map(|index| SOUNDS[index as usize].1).collect()
}

/// What is heard of `bytes`, cut at these places, but for the silence.
fn heard(bytes: &[u8], cuts: &[usize]) -> Vec<i32> {
    let mut bridge = new_bridge(false);
    let mut heard = Vec::new();
    let ends = cuts.iter().copied().chain([bytes.len()]);
    let mut from = 0;
    for end in ends {
        let result = push(&mut bridge, &bytes[from..end]);
        result.frames.iter().for_each(|frame| heard.extend_from_slice(&frame.pcm));
        from = end;
    }
    for _ in 0..5 {
        let result = push(&mut bridge, &[]);
        result.frames.iter().for_each(|frame| heard.extend_from_slice(&frame.pcm));
    }
    heard.retain(|&sample| sample != 0);
    heard
}

/// The same units are heard in packets of these sizes from `near` on, after a first one up
/// to there.
#[track_caller]
fn plays(bytes: &[u8], near: usize, numbers: std::ops::Range<u64>) {
    let expected = sound(numbers);
    for size in [1, 7, 50, 4096, bytes.len()] {
        // Not much more than there is something to see.
        let ends = (near..bytes.len().min(near + 60_000)).step_by(size);
        let cuts: Vec<_> = ends.filter(|&end| end > 0).collect();
        assert_eq!(heard(bytes, &cuts), expected, "by {size}");
    }
    assert_eq!(heard(bytes, &[]), expected, "at once");
}

/// A block that says that it is longer than it is, by much more than what comes.
fn endless(code: u64) -> Vec<u8> {
    let mut block = block(code, &[7; 300]);
    lengthen(&mut block, 0, 1 << 40);
    block
}

/// It is one block: units of the stream before are data in it.
#[test]
fn a_long_header_is_opaque() {
    let own = head(0);
    for size in [70_000, 1 << 21] {
        for signature in [&b"OPY1"[..], b""] {
            let mut long = [&head(1)[..], &[0; 300], &units(&own, 2..5)].concat();
            long.resize(size, 0);
            let bytes = [start(&own), units(&own, 0..2), signature.to_vec(), block(1, &long)];
            plays(&bytes.concat(), start(&own).len(), 0..2);
        }
    }
}

/// Even one that starts like a unit of the stream before.
#[test]
fn a_long_header_may_start_like_a_unit() {
    let own = head(0);
    let next = holding(&own, 1, &[]);
    let (from, first, _) = unit_fields(&next).unwrap();
    let mut long = next[from..first + 2].to_vec();
    long.resize(70_000, 0);
    // Units of that stream in it are data too, even near its end.
    let copies = units(&own, 1..4);
    long.splice(68_000..68_000 + copies.len(), copies);
    for before in [start(&own), [start(&own), units(&own, 0..1)].concat()] {
        let bytes = [&before[..], &block(1, &long), &units(&own, 1..4)].concat();
        let played = 0..u64::from(before.len() > start(&own).len());
        plays(&bytes, before.len(), played.clone());
        plays(&bytes, before.len() + 69_900, played);
        let mut bridge = new_bridge(false);
        let mut told = String::new();
        for packet in bytes.chunks(4096) {
            told.push_str(&push(&mut bridge, packet).error_message);
        }
        // Its first fields are read all the same: this one asks for the prediction.
        let reason = match cfg!(feature = "cross-prediction") {
            true => "the header of the stream takes more than 65536 bytes",
            false => "prediction between elements",
        };
        assert!(told.contains(reason), "{told}");
    }
}

/// Two units of this stream at the end of a block that is too long to be held are played,
/// as they are anywhere in it, even if the check of the block comes with them.
#[test]
fn the_end_of_a_huge_block_is_seen_wherever_the_packets_are_cut() {
    let own = head(0);
    let mut inside = vec![0; HUGE];
    inside.extend(units(&own, 1..3));
    let before = [start(&own), units(&own, 0..1), block(8, &inside)].concat();
    let near = before.len() - 200;
    plays(&[&before[..], &units(&own, 3..5)].concat(), near, 0..5);
}

/// A length that is wrong hides PROGRAMME, and the first unit after it is damaged: the
/// others play all the same.
#[test]
fn a_description_after_a_wrong_length_is_kept() {
    let own = head(0);
    let mut first = holding(&own, 0, &[]);
    let last = first.len() - 1;
    first[last - 6] ^= 1;
    let before = [b"OPY1", &block(1, &own)[..]].concat();
    let bytes = [&before[..], &endless(8), &description(), &first, &units(&own, 1..6)].concat();
    let expected = sound(1..6);
    for size in [1, 50, 4096, bytes.len()] {
        let cuts: Vec<_> = (0..bytes.len()).step_by(size).skip(1).collect();
        assert!(heard(&bytes, &cuts).ends_with(&expected), "by {size}");
    }
}

/// A damaged block is passed whole if it is a whole packet, whatever its size: what it
/// holds is not played.
#[test]
fn a_large_damaged_packet_is_passed_whole() {
    let own = head(0);
    for size in [200, 300_000] {
        let mut inside = vec![0; size];
        inside.extend(units(&own, 1..4));
        inside.extend(vec![0; size]);
        let mut damaged = block(8, &inside);
        damaged[20] ^= 1;
        let mut bridge = new_bridge(false);
        push(&mut bridge, &[start(&own), units(&own, 0..1)].concat());
        // Nothing after it tells where it ends.
        for packet in [&damaged[..], &[0xFF; 40]] {
            let samples = samples_of(&push(&mut bridge, packet).frames);
            assert!(samples.iter().flatten().all(|&sample| sample == 0), "{size}");
        }
    }
}

/// After a damaged header, a PROGRAMME counts only if it comes soon.
#[test]
fn a_late_description_after_a_damaged_header_does_not_count() {
    let own = head(0);
    let mut damaged = block(1, &head(1));
    damaged[8] ^= 1;
    let before = [start(&own), units(&own, 0..1)].concat();
    let other = [description(), units(&own, 1..4)].concat();
    for space in [3000, 4000, 4050, 4096, 4120, 5000, 20_000] {
        let bytes = [&before[..], &damaged, &vec![0xFF; space], &other].concat();
        let expected = heard(&bytes, &[]);
        for size in [1, 50, 1000] {
            let cuts: Vec<_> = (0..bytes.len()).step_by(size).skip(1).collect();
            assert_eq!(heard(&bytes, &cuts), expected, "{space}, by {size}");
        }
    }
}

/// From another header on, all that a huge block holds is data, even if that one is long
/// and has no signature.
#[test]
fn a_header_in_a_huge_block_is_seen_wherever_the_packets_are_cut() {
    let own = head(0);
    for size in [100, 5000, 60_000] {
        let mut other = head(1);
        other.resize(size, 0);
        let mut inside = [block(1, &other), units(&own, 1..4)].concat();
        inside.resize(HUGE, 0);
        let before = [start(&own), units(&own, 0..1)].concat();
        let bytes = [&before[..], &block(8, &inside), &units(&own, 1..3)].concat();
        plays(&bytes, before.len(), 0..3);
    }
}

/// The end of the input after a wrong length: a unit that leads to another header before is
/// data, as if more came.
#[test]
fn a_unit_before_another_header_is_data_at_the_end_too() {
    let own = head(0);
    let before = [b"OPY1", &block(1, &own)[..]].concat();
    let other = [block(1, &head(1)), units(&head(1), 0..2)].concat();
    let late = uvs(&[8, 1 << 20]);
    let inside = [description(), late, units(&own, 0..1), vec![0xFF; 12], other].concat();
    let bytes = [&before[..], &endless(8), &inside].concat();
    plays(&bytes, before.len(), 0..0);
}

/// A huge block whose length is wrong by a few bytes ends inside the next unit, which is
/// not lost.
#[test]
fn a_unit_at_the_end_of_a_wrong_length_is_kept() {
    let own = head(0);
    let mut huge = block(8, &vec![0; HUGE]);
    let size = huge.len();
    lengthen(&mut huge, 0, 9);
    let before = [start(&own), units(&own, 0..1)].concat();
    let bytes = [&before[..], &huge, &units(&own, 1..4)].concat();
    plays(&bytes, before.len() + size - 50, 0..4);
}

/// After a reset, a host may give the description again without the header.
#[test]
fn a_reset_may_lead_to_the_description() {
    let own = head(0);
    let bytes = [start(&own), units(&own, 0..6)].concat();
    let described = b"OPY1".len() + block(1, &own).len();
    for size in [1, 50, bytes.len()] {
        let mut bridge = new_bridge(false);
        push(&mut bridge, &bytes);
        for from in [described, bytes.len() - units(&own, 0..6).len()] {
            bridge.reset();
            let (samples, told) = play_to_the_end(&mut bridge, &bytes[from..], size);
            assert_eq!((&samples[0], told), (&sound(0..6), 0), "from {from}, by {size}");
        }
        // Another one is that of another stream.
        bridge.reset();
        let other = [block(2, &[&description()[2..], &[0]].concat()), units(&own, 0..6)].concat();
        let (samples, told) = play_to_the_end(&mut bridge, &other, size);
        assert!(samples.concat().is_empty() && told > 0, "by {size}");
    }
}

/// The blocks that describe the sources may follow it, each time, and count once.
#[test]
fn a_reset_may_lead_to_the_sources_too() {
    let own = head(0);
    let described = [description(), block(10, &[0; 30_000])].concat();
    let bytes = [&described[..], &units(&own, 0..6)].concat();
    let mut bridge = new_bridge(false);
    push(&mut bridge, &[b"OPY1", &block(1, &own)[..], &bytes].concat());
    for size in [1, 50, bytes.len(), 50] {
        bridge.reset();
        let (samples, told) = play_to_the_end(&mut bridge, &bytes, size);
        assert_eq!((&samples[0], told), (&sound(0..6), 0), "by {size}");
    }
}

/// Once only: PROGRAMME comes once in a stream.
#[test]
fn a_reset_may_lead_to_one_description_only() {
    let own = head(0);
    let mut bridge = new_bridge(false);
    push(&mut bridge, &[start(&own), units(&own, 0..3)].concat());
    for size in [1, 50, 4096] {
        bridge.reset();
        let twice = [description(), description(), units(&own, 0..3)].concat();
        let (samples, told) = play_to_the_end(&mut bridge, &twice, size);
        assert!(samples.concat().is_empty() && told > 0, "by {size}");
    }
}

/// The input ends inside a block of more than 64 MiB: its length is wrong, and the first right
/// unit in there is the next one (section 11 of BITSTREAM.md), as in the decoder.
#[test]
fn the_end_of_the_input_shows_that_a_length_is_wrong() {
    let own = head(0);
    let before = [start(&own), units(&own, 0..1)].concat();
    let bytes = [&before[..], &endless(8), &units(&own, 1..2), &[0xFF; 30]].concat();
    let recovered = recover(&bytes).unwrap();
    let recovered: Vec<_> = recovered[0].iter().copied().filter(|&s| s != 0).collect();
    assert_eq!(recovered, sound(0..2));
    plays(&bytes, before.len(), 0..2);
}

/// What only has the type of a unit does not end the search for PROGRAMME, even if its length
/// is that of no unit.
#[test]
fn a_description_after_a_false_unit_is_kept() {
    let own = head(0);
    let before = [b"OPY1", &block(1, &own)[..]].concat();
    for length in [30, 5000, 1 << 21, 1 << 27] {
        let false_unit = [uvs(&[3, length]), vec![0xAF; 20]].concat();
        let bytes = [&before[..], &false_unit, &description(), &units(&own, 0..5)].concat();
        let recovered = recover(&bytes).unwrap();
        assert_eq!(recovered[0], sound(0..5), "{length}");
        plays(&bytes, before.len(), 0..5);
    }
}

/// Where a damaged block says that it ends, a packet may end by chance. That counts only if
/// the packets may be those of a container: no right block goes from one to the next.
#[test]
fn a_packet_may_end_with_a_wrong_length_by_chance() {
    let own = head(0);
    // It goes up to the middle of the second unit after it.
    let mut damaged = block(8, &[0xAF; 20]);
    let says = damaged.len() + 23 + 12;
    lengthen(&mut damaged, 0, 23 + 12);
    let before = [start(&own), units(&own, 0..2)].concat();
    let from = before.len();
    let bytes = [&before[..], &damaged, &units(&own, 2..6)].concat();
    assert_eq!(recover(&bytes).unwrap()[0], sound(0..6));
    assert_eq!(heard(&bytes, &[from - 30, from, from + says]), sound(0..6));
    plays(&bytes, 1, 0..6);
    // Or if what comes before the packet still waits, here in a false unit.
    let waits = [&[0xFF; 12][..], &start_of(&own, 0, 1000), &uvs(&[8, 100])].concat();
    let before = [start(&own), waits, units(&own, 0..2)].concat();
    let from = before.len();
    let bytes = [&before[..], &damaged, &units(&own, 2..6), &[0xFF; 1000]].concat();
    assert_eq!(heard(&bytes, &[from, from + says]), sound(0..6));
    plays(&bytes, 1, 0..6);
}

/// The length of a damaged unit that is larger than any may be is wrong, even if all of it is
/// there when it is looked at, and if something is right where it ends.
#[test]
fn a_length_that_no_unit_has_is_not_believed() {
    let own = head(0);
    let mut damaged = holding(&own, 2, &[]);
    damaged[4] ^= 1;
    let space = block(8, &[0; 70_000]);
    lengthen(&mut damaged, 0, (space.len() + 2 * 23) as u64);
    // All this is looked at once a false unit before it is known to be one.
    let false_unit = [&start_of(&own, 1, 200_000)[..], &uvs(&[8, 100_000])].concat();
    let before = [start(&own), units(&own, 0..1), vec![0xFF; 12], false_unit].concat();
    let after = [damaged, units(&own, 3..5), space, units(&own, 5..7), vec![0xFF; 50_000]];
    let bytes = [&before[..], &units(&own, 1..2), &after.concat()].concat();
    let expected = [sound(0..2), sound(3..7)].concat();
    for size in [50, 4096, bytes.len()] {
        let cuts: Vec<_> = (0..bytes.len()).step_by(size).skip(1).collect();
        assert_eq!(heard(&bytes, &cuts), expected, "by {size}");
    }
}

/// After a reset into what looks like a unit, two good units inside make it give way if they
/// come before the first wrong block, even if all came at once.
#[test]
fn what_gives_way_after_a_reset_does_not_depend_on_the_packets() {
    let own = head(0);
    let first = start_of(&own, 1, 80_000);
    let inside = units(&own, 2..4);
    let wrong = [uvs(&[37, 60]), vec![0xAF; 100]].concat();
    for (bytes, silent) in [
        ([&first[..], &uvs(&[8, 90]), &inside, &[0; 300]].concat(), 0),
        ([&first[..], &wrong, &inside].concat(), 1),
        // A type of several bytes, whose last one may be that of the unit.
        ([&[0xFF; 7][..], &start_of(&own, 1, 200), &inside, &[0; 300]].concat(), 0),
    ] {
        for size in [1, 7, 50, bytes.len()] {
            let mut bridge = new_bridge(false);
            push(&mut bridge, &start(&own));
            bridge.reset();
            let (samples, _) = play_to_the_end(&mut bridge, &bytes, size);
            let expected = [vec![0; silent], sound(2..4)].concat();
            assert_eq!(samples[0], expected, "by {size}");
        }
    }
}

/// After a reset, a few bytes may look like a HEAD that is too short to be one, and have a
/// right check by chance: the last header stays.
#[test]
fn a_short_false_header_after_a_reset_is_none() {
    let own = head(0);
    for payload in [&[0][..], &[1, 0, 0], &[2; 12], &[77; 40]] {
        let bytes = [block(1, payload), units(&own, 1..4)].concat();
        for size in [1, 50, bytes.len()] {
            let mut bridge = new_bridge(false);
            push(&mut bridge, &start(&own));
            bridge.reset();
            let (samples, _) = play_to_the_end(&mut bridge, &bytes, size);
            assert_eq!(samples.concat(), sound(1..4), "{payload:?}, by {size}");
        }
    }
}

/// Without `OPY1`, a refused header after damage is known by the first fields of its first
/// unit, whatever length that one says: they are awaited.
#[test]
fn the_first_unit_of_a_refused_stream_may_say_any_length() {
    let own = head(0);
    let mut refused = head(1);
    refused[0] = 2;
    let other = [start(&own), units(&own, 2..5)].concat();
    let before = [start(&own), units(&own, 0..2), vec![0xFF; 12]].concat();
    for more in [0, 1 << 26, 1 << 40] {
        let mut first = holding(&refused, 0, &[block(8, &other)]);
        lengthen(&mut first, 0, more);
        let bytes = [&before[..], &block(1, &refused), &first].concat();
        plays(&bytes, before.len(), 0..2);
        for cut in before.len()..before.len() + 80 {
            assert_eq!(heard(&bytes, &[cut]), sound(0..2), "{more}, cut at {cut}");
        }
    }
}

/// All of a huge block may be there when it is looked at, since what comes before it was in
/// doubt: a right unit in it that leads to nothing is lost with it, as if it came slowly.
#[test]
fn a_huge_block_that_was_held_is_like_one_that_comes() {
    let own = head(0);
    let before = [start(&own), units(&own, 0..1)].concat();
    // A damaged block hides a unit and the start of the huge one, which ends just after it.
    let mut hidden = [units(&own, 1..2), uvs(&[8, HUGE as u64])].concat();
    let from = hidden.len();
    hidden.extend(vec![0; 100]);
    hidden.extend(units(&own, 2..3));
    hidden.extend([0xFF; 12]);
    hidden.resize(from + HUGE + 200, 0xFF);
    let after = units(&own, 3..5);
    let bytes = [&before[..], &uvs(&[8, 1 << 26]), &hidden, &after].concat();
    let expected = [sound(0..2), sound(3..5)].concat();
    let end = before.len() + from + HUGE;
    let mut slow: Vec<_> = (0..bytes.len()).step_by(1 << 20).skip(1).collect();
    slow.retain(|&cut| cut < end - 50);
    slow.extend(end - 50..end + 50);
    for cuts in [slow, (0..bytes.len()).step_by(1 << 24).skip(1).collect()] {
        assert_eq!(heard(&bytes, &cuts), expected, "{} cuts", cuts.len());
    }
}

/// A damaged unit may look like a HEAD that is too long to be read. The header of another
/// version right after its first fields hides what follows, even if it comes before all that
/// has to be known of the long one.
#[test]
fn a_header_at_the_start_of_what_looks_like_a_long_one_does_not_depend_on_the_cuts() {
    let own = head(0);
    let (from, fields, _) = unit_fields(&holding(&own, 1, &[])).unwrap();
    let first = &holding(&own, 1, &[])[from..fields + 2];
    // Too long to be a damaged copy of the first header.
    let mut other = head(1);
    other[0] = 2;
    other.resize(50, 0);
    // What follows that header is damaged: nothing says that a stream starts there.
    let long = [&uvs(&[1, 1 << 38])[..], first, &block(1, &other), &[9, 1, 0, 0, 0]].concat();
    let bytes = [start(&own), units(&own, 0..1), long, units(&own, 2..5)].concat();
    for size in [bytes.len(), 61, 7, 1] {
        let cuts: Vec<_> = (0..bytes.len()).step_by(size).skip(1).collect();
        assert_eq!(heard(&bytes, &cuts), sound(0..1), "by {size}");
    }
}
