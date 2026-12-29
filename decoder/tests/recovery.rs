// SPDX-License-Identifier: Apache-2.0
// Copyright 2026 The OPY format authors

//! Section 11: what is left of a damaged stream is exact, the rest is silent and
//! reported, and nothing moves in time.

mod common;

use common::writer::*;
use common::*;
use opy_decoder::{Decoder, Error, Grid, Limit, Packet, Piece, Recovery, System};

const GRID: Grid =
    Grid { system: System::Cartesian, position: [10; 3], size: 10, gain: 4, scalar: 10 };

/// Samples, and for each element which of them are lost.
struct Recovered {
    samples: Samples,
    lost: Vec<Vec<bool>>,
    damaged: bool,
}

impl Recovered {
    fn lost_samples(&self, element: usize) -> usize {
        self.lost[element].iter().filter(|&&lost| lost).count()
    }
}

fn recover(file: &[u8]) -> Result<Recovered, Error> {
    let mut recovery = Recovery::open(file)?;
    let elements = recovery.head().elements();
    let mut decoder = Decoder::new(recovery.head(), &any_level())?;
    let mut out =
        Recovered { samples: vec![vec![]; elements], lost: vec![vec![]; elements], damaged: false };
    while let Some(piece) = recovery.next_piece()? {
        let decoded = match &piece {
            Piece::Unit(unit) => decoder.decode(unit)?,
            Piece::Damaged(unit) => decoder.decode_damaged(unit)?,
            Piece::Missing { start, count } => {
                assert_eq!(*start, out.samples[0].len() as u64);
                for element in 0..elements {
                    let end = out.samples[element].len() + *count as usize;
                    out.samples[element].resize(end, 0);
                    out.lost[element].resize(end, true);
                }
                continue;
            }
        };
        assert_eq!(decoded.start, out.samples[0].len() as u64);
        for element in 0..elements {
            let samples = decoded.samples(element).unwrap();
            assert_eq!(samples.len(), decoded.count);
            out.samples[element].extend(samples);
            let lost = decoded.is_lost(element);
            assert!(!lost || matches!(piece, Piece::Damaged(_)));
            out.lost[element].resize(out.samples[element].len(), lost);
        }
    }
    out.damaged = recovery.is_damaged();
    Ok(out)
}

/// The rule that matters: exact or silent.
fn check(found: &Recovered, expected: &Samples, what: &str) {
    for (element, expected) in expected.iter().enumerate() {
        let found = found.samples[element].iter().zip(&found.lost[element]);
        assert_eq!(found.len(), expected.len(), "{what}");
        for (t, ((&sample, &lost), &expected)) in found.zip(expected).enumerate() {
            let right = if lost { sample == 0 } else { sample == expected };
            assert!(right, "{what}: element {element}, sample {t}");
        }
    }
}

#[test]
fn nothing_is_lost_without_damage() {
    for name in playable() {
        let file = vector(name);
        let found = recover(&file).unwrap();
        assert!(!found.damaged);
        assert!(found.lost.iter().flatten().all(|lost| !lost));
        assert_eq!(fnv1a(&found.samples), VECTOR_HASH);
    }
}

fn head_length(file: &[u8]) -> usize {
    let (at, _) = uv_at(file, 4).unwrap();
    let (at, length) = uv_at(file, at).unwrap();
    at + length as usize + 2
}

/// One byte: at most one unit suffers, and mostly not all of it.
#[test]
fn one_damaged_byte() {
    for name in playable() {
        let file = vector(name);
        let expected = decode(&file).unwrap();
        let mut random = Random(11);
        let from = head_length(&file);
        let (mut runs, mut one_element, mut all_lost) = (0, 0, 0);
        // The start of the first unit, then some places.
        for position in (from..from + 40).chain((from + 40..file.len()).step_by(2003)) {
            let mut damaged = file.clone();
            damaged[position] ^= 1 + random.below(255) as u8;
            let found = recover(&damaged).unwrap();
            check(&found, &expected, &format!("{name}, byte {position}"));
            assert!(found.damaged);
            let lost: Vec<usize> = (0..5).map(|element| found.lost_samples(element)).collect();
            assert!(lost.iter().all(|&lost| lost <= 7000), "{name}, byte {position}: {lost:?}");
            let elements = lost.iter().filter(|&&lost| lost > 0).count();
            runs += 1;
            one_element += usize::from(elements == 1);
            all_lost += usize::from(elements == 5);
        }
        // With prediction between elements, the large sounds of these files come
        // first in their groups.
        let alone = one_element * 4 > runs;
        assert!(alone || CROSS.contains(&name), "{name}: {one_element} of {runs}");
        assert!(all_lost * 2 < runs, "{name}: {all_lost} of {runs}");
    }
}

/// What a unit starts with is not lost with the bytes added before it, even if they are
/// read as one block with it.
#[test]
fn bytes_added_before_a_unit() {
    let file = vector("plain");
    let expected = recover(&file).unwrap().samples;
    let places: Vec<_> = units(&file).iter().map(|unit| unit.0).collect();
    let mut random = Random(17);
    for (n, &place) in places.iter().enumerate() {
        let mut added: Vec<Vec<u8>> = (1..=20).map(|length| vec![0xFF; length]).collect();
        added.extend((0..100).map(|n| (0..n % 5 + 1).map(|_| random.below(256) as u8).collect()));
        for bytes in added {
            let found = recover(&[&file[..place], &bytes, &file[place..]].concat()).unwrap();
            assert!(found.damaged);
            check(&found, &expected, "bytes added");
            assert_eq!(found.lost_samples(0), 0, "{bytes:?} before unit {n}");
        }
    }
}

/// Nor is a PROGRAMME, or a block inside a unit. Without a PROGRAMME, bytes that make one
/// type with that of the first unit are no trace of one, and others may be.
#[test]
fn bytes_added_before_another_block() {
    let file = small(0, 300, &[block(8, b"later")]);
    let at = head_length(&file);
    let programme = block(2, &programme_bytes(&GRID, 4)).len();
    let expected = recover(&file).unwrap().samples;
    let added = [&[0xFF][..], &[0x81, 0xFF], &[8], &[8, 0x8D], &[1, 2, 3], &[0xFF; 20]];
    for bytes in added {
        let damaged = [&file[..at], bytes, &file[at..]].concat();
        assert!(Recovery::open(&damaged).unwrap().programme().unwrap().is_some(), "{bytes:?}");
        let found = recover(&damaged).unwrap();
        assert!(found.damaged && found.samples == expected, "{bytes:?}");
    }

    let alone = [&file[..at], &file[at + programme..]].concat();
    for (bytes, lost) in added.iter().zip([false, false, true, true, true, true]) {
        let damaged = [&alone[..at], bytes, &alone[at..]].concat();
        let recovery = Recovery::open(&damaged).unwrap();
        assert_eq!(recovery.programme().is_err(), lost, "{bytes:?}");
        assert_eq!(recover(&damaged).unwrap().lost_samples(0), 0, "{bytes:?}");
    }
    // The last bytes of a PROGRAMME look the same, but some unit needs it.
    let head = uvs(&[1, 0, 48_000, 24, 100, 64, 160, 300, 0, 4, 0, 0, 2, 2, 0, 0]);
    for needy in 0..3 {
        let one = |i: u64| {
            let mut blocks: Vec<_> = (0..4).map(|e| audio(e, &[0; 3])).collect();
            blocks.extend((i == needy).then(|| block(4, &[0])));
            unit(i, 100 * i, 100, 0, &blocks)
        };
        let damaged = common::file(&head, &[vec![0x91, 0xFF], one(0), one(1), one(2)]);
        let mut recovery = Recovery::open(&damaged).unwrap();
        assert_eq!(recovery.programme().is_err(), needy == 0);
        while recovery.next_piece().unwrap().is_some() {}
        assert!(recovery.programme().is_err(), "{needy}");
    }
    // Not before its check, where no inner check sees them.
    for place in places(&file).into_iter().rev().skip(1) {
        for bytes in [&[0xFF][..], &[0x81, 0xFF], &[8], &[8, 0x8D]] {
            let damaged = [&file[..place], bytes, &file[place..]].concat();
            assert_eq!(lost_in_second_unit(&damaged), [0usize; 0], "{bytes:?} at {place}");
        }
    }
}

/// Bytes changed, taken away and added, several times in a file.
#[test]
fn heavy_damage() {
    let mut random = Random(12);
    for name in playable() {
        let file = vector(name);
        let expected = decode(&file).unwrap();
        let from = head_length(&file);
        let mut saved = 0;
        for run in 0..60 {
            let mut damaged = file.clone();
            for _ in 0..1 + random.below(4) {
                let at = from + random.below((damaged.len() - from) as u64) as usize;
                let length = random.pick(&[1, 2, 30, 1000, 20_000]) as usize;
                let end = (at + length).min(damaged.len());
                match random.below(3) {
                    0 => drop(damaged.drain(at..end)),
                    1 => damaged[at..end].fill_with(|| random.next() as u8),
                    _ => {
                        let noise = random.bytes(length as u64);
                        damaged.splice(at..at, noise);
                    }
                }
            }
            let found = recover(&damaged).unwrap();
            check(&found, &expected, &format!("{name}, run {run}"));
            saved += found.lost.iter().flatten().filter(|&&lost| !lost).count();
        }
        assert!(saved > 60 * 5 * 30_000 / 4, "{name}: {saved}");
    }
}

/// A file cut short: the whole sounds before the cut are saved, and the end is
/// silent up to the stated length.
#[test]
fn a_file_cut_short() {
    for name in playable() {
        let file = vector(name);
        let expected = decode(&file).unwrap();
        for length in (head_length(&file)..file.len()).step_by(4001) {
            let found = recover(&file[..length]).unwrap();
            check(&found, &expected, &format!("{name} cut at {length}"));
            assert!(found.damaged);
        }
        assert!(recover(&file[..head_length(&file) - 1]).is_err());
    }
}

/// Three units of 100 samples, 4 elements with one impulse-free sound each: here
/// only which block is lost matters, so all are empty.
fn small(tools: u64, total: u64, inside: &[Vec<u8>]) -> Vec<u8> {
    let head = uvs(&[1, tools, 48_000, 24, 100, 64, 160, total, 0, 4, 0, 0, 2, 2, 0, 0]);
    let sounds = || (0..4).map(|e| audio(e, &[0; 3])).collect::<Vec<_>>();
    let units: Vec<_> = (0..3)
        .map(|i| {
            let mut blocks = sounds();
            if i == 1 {
                blocks.extend_from_slice(inside);
            }
            unit(i, 100 * i, 100, 0, &blocks)
        })
        .collect();
    let programme = block(2, &programme_bytes(&GRID, 4));
    file(&head, &[&[programme], units.as_slice()].concat())
}

/// The places of the blocks inside the second unit, then that of its check.
fn places(file: &[u8]) -> Vec<usize> {
    let mut at = head_length(file);
    let (after, _) = uv_at(file, at).unwrap();
    let (after, length) = uv_at(file, after).unwrap();
    at = after + length as usize + 2; // PROGRAMME
    at += unit_fields(&file[at..]).unwrap().2;
    let (_, end, block) = unit_fields(&file[at..]).unwrap();
    let (mut inner, end) = (at + end + 2, at + block - 4);
    let mut places = Vec::new();
    while inner < end {
        places.push(inner);
        let (after, _) = uv_at(file, inner).unwrap();
        let (after, length) = uv_at(file, after).unwrap();
        inner = after + length as usize + 2;
    }
    assert_eq!(inner, end);
    places.push(end);
    places
}

fn lost_in_second_unit(file: &[u8]) -> Vec<usize> {
    let found = recover(file).unwrap();
    for lost in &found.lost {
        assert_eq!(lost.len(), 300);
        assert!(lost[..100].iter().chain(&lost[200..]).all(|lost| !lost));
        assert!(lost[100..200].iter().all(|&l| l == lost[100]));
    }
    (0..4).filter(|&element| found.lost[element][100]).collect()
}

/// Any other sound of its coding group may refer to a lost one.
#[test]
fn groups_share_their_losses() {
    // Groups {0, 1} and {2, 3}.
    for (tools, expected) in [
        (0, [vec![0], vec![1], vec![2], vec![3]]),
        (1, [vec![0, 1], vec![0, 1], vec![2, 3], vec![2, 3]]),
    ] {
        if tools == 1 && !cfg!(feature = "cross-prediction") {
            continue;
        }
        let file = small(tools, 300, &[]);
        for (element, expected) in expected.iter().enumerate() {
            // The type, the length, the element, the sound, the check.
            for byte in [0, 2, 4, 6] {
                let mut damaged = file.clone();
                damaged[places(&file)[element] + byte] ^= 0x40;
                assert_eq!(lost_in_second_unit(&damaged), *expected, "byte {byte}");
            }
        }
    }
}

/// The sound of element 0 is not there any more. No check tells where it was, so
/// the element after it, which may refer to it, is not to be trusted.
#[cfg(feature = "cross-prediction")]
#[test]
fn a_sound_that_left_no_trace() {
    let whole = small(1, 300, &[]);
    let places = places(&whole);
    // What follows the unit makes up for the length of what is gone, or not.
    let gone = places[1] - places[0];
    for later in [vec![], vec![0; gone - 4], vec![0; 50]] {
        let mut file = whole.clone();
        // It is damaged: a right one would show where the unit ends.
        let mut later = block(8, &later);
        *later.last_mut().unwrap() ^= 1;
        file.splice(places[4] + 4..places[4] + 4, later.clone());
        file.drain(places[0]..places[1]);
        assert_eq!(lost_in_second_unit(&file), [0, 1], "{later:?}");

        let mut recovery = Recovery::open(&file).unwrap();
        let mut decoder = Decoder::for_elements(recovery.head(), &any_level(), &[1]).unwrap();
        let mut damaged = 0;
        while let Some(piece) = recovery.next_piece().unwrap() {
            if let Piece::Damaged(unit) = piece {
                assert!(decoder.decode_damaged(&unit).unwrap().is_lost(1));
                assert!(unit.motion_is_lost());
                damaged += 1;
            }
        }
        assert_eq!(damaged, 1);
    }
}

/// The same, where what follows the unit is as long as what is gone, and the check of
/// the unit looks like a damaged block of the right length: it stands where a sound
/// could have been.
#[cfg(feature = "cross-prediction")]
#[test]
fn a_damaged_block_that_is_not_the_missing_one() {
    let head = head_payload(1, 100, 64, 1, 2);
    let sounds = [audio(0, &[4, 236, 14, 48, 96, 176]), audio(1, &[4, 219, 60, 82, 55, 122])];
    let after = block(8, &[0; 7]);
    let mut file = file(&head, &[unit(0, 0, 1, 0, &sounds), after]);
    assert_eq!(decode(&file).unwrap()[1], [-6656]);
    // Without its check, which is not the same in a unit.
    let sound = &sounds[0][..sounds[0].len() - 2];
    let first = file.windows(sound.len()).position(|bytes| bytes == sound).unwrap();
    file.drain(first..first + sounds[0].len());
    *file.last_mut().unwrap() ^= 1; // a right block would show where the unit ends
    let found = recover(&file).unwrap();
    assert_eq!([0, 1].map(|element| found.lost_samples(element)), [1, 1]);
}

/// Section 4 orders the blocks of a unit. What damage does not explain means that
/// the damage is elsewhere too: nothing is used.
#[test]
fn an_order_that_damage_does_not_explain() {
    let head = head_payload(0, 100, 64, 200, 2);
    let programme = block(2, &programme_bytes(&GRID, 2));
    let (a, b) = (audio(0, &[0; 3]), audio(1, &[0; 3]));
    let source = block(10, &[0, 1, b't', 0]);
    let (motion, curves) = (block(4, &[0]), block(6, &[0]));
    // The blocks, the number of the damaged one, the elements lost.
    type Case<'a> = (&'a [&'a Vec<u8>], usize, [bool; 2]);
    let cases: [Case; 9] = [
        (&[&source, &a, &b, &motion], 3, [true; 2]),
        (&[&a, &source, &b], 0, [true; 2]),
        (&[&a, &b, &curves, &source], 3, [true; 2]),
        (&[&a, &curves, &b], 2, [true; 2]),
        (&[&a, &motion, &source], 2, [true; 2]),
        (&[&a, &b, &curves], 0, [true; 2]),
        (&[&a, &b, &motion, &curves], 2, [false; 2]),
        (&[&a, &b, &source, &motion], 0, [true, false]),
        (&[&a, &b, &motion, &curves], 1, [false, true]),
    ];
    for (number, (blocks, damaged, expected)) in cases.into_iter().enumerate() {
        let blocks: Vec<_> = blocks.iter().map(|&block| block.clone()).collect();
        let last = unit(1, 100, 100, 0, &blocks);
        let mut file =
            file(&head, &[programme.clone(), unit(0, 0, 100, 0, &[a.clone(), b.clone()]), last]);
        let inside: usize = blocks.iter().map(Vec::len).sum();
        let before: usize = blocks[..damaged].iter().map(Vec::len).sum();
        let at = file.len() - 4 - inside + before;
        file[at + 2] ^= 0x40;
        let found = recover(&file).unwrap();
        let lost = [0, 1].map(|element| found.lost_samples(element) == 100);
        assert_eq!(lost, expected, "case {number}");
    }
}

/// A stream has one unit at least: without any, some data is missing.
#[test]
fn no_unit_at_all() {
    let found = recover(&file(&head_payload(0, 100, 64, 0, 1), &[])).unwrap();
    assert!(found.damaged && found.samples[0].is_empty());
}

/// The length of a damaged block is not believed: all that follows is lost.
#[test]
fn a_damaged_length() {
    let file = small(0, 300, &[]);
    for element in 0..4 {
        let mut damaged = file.clone();
        damaged[places(&file)[element] + 1] ^= 1;
        assert_eq!(lost_in_second_unit(&damaged), (element..4).collect::<Vec<_>>());
    }
}

/// The checks inside are right: the damage has no place, all is lost.
#[test]
fn damage_that_no_inner_check_sees() {
    let file = small(0, 300, &[]);
    let everything: Vec<usize> = (0..4).collect();
    let mut damaged = file.clone();
    damaged[places(&file)[4]] ^= 1; // the check of the unit
    assert_eq!(lost_in_second_unit(&damaged), everything);

    // The polynomial of crc16 added to the sound: three bytes from its element.
    let mut damaged = file.clone();
    let at = places(&file)[1] + 3;
    for (byte, change) in damaged[at..].iter_mut().zip([0x01, 0x10, 0x21]) {
        *byte ^= change;
    }
    assert_eq!(lost_in_second_unit(&damaged), everything);
    assert_eq!(decode(&damaged).unwrap_err(), Error::Damaged(3));
}

/// Invalid sound under a right check, in a unit whose own check is wrong: its
/// element is lost, not the stream.
#[test]
fn invalid_sound_in_a_damaged_unit() {
    let tools = u64::from(cfg!(feature = "cross-prediction"));
    // Level 1: more than 4 references are an error as well.
    let head =
        uvs(&[&[1, tools, 48_000, 24, 100, 64, 160, 100, 0, 8][..], &[0; 8], &[0, 1]].concat());
    let mut random = Random(9);
    let (mut invalid, mut references) = (0, 0);
    for _ in 0..3000 {
        let mut blocks: Vec<_> = (0..8).map(|e| audio(e, &random.sound())).collect();
        blocks.push(block(8, b"later"));
        let good = file(&head, &[unit(0, 0, 100, 0, &blocks)]);
        let error = decode(&good).err();
        match error {
            None => continue,
            Some(Error::InvalidAudio(_)) => invalid += 1,
            Some(Error::LevelExceeded(Limit::References)) => references += 1,
            Some(error) => panic!("{error:?}"),
        }
        // Damage somewhere inside, and every sound is there.
        let mut damaged = good.clone();
        let end = damaged.len() - 7;
        damaged[end] ^= 1;
        assert!(matches!(decode(&damaged), Err(Error::Damaged(3))));
        let found = recover(&damaged).unwrap();
        assert!(found.lost.iter().any(|lost| lost[0]));
        if let Some(Error::InvalidAudio(first)) = error {
            assert!(!found.lost[..first].iter().any(|lost| lost[0]), "{first}");
            assert!(found.lost[first][0]);
            assert!(tools == 0 || found.lost[first..].iter().all(|lost| lost[0]), "{first}");
        }
        for (samples, lost) in found.samples.iter().zip(&found.lost) {
            assert!(!lost[0] || samples.iter().all(|&sample| sample == 0));
        }
    }
    assert!(invalid > 5, "{invalid}");
    assert!(tools == 0 || references > 5, "{references}");
}

/// A unit whose length is wrong goes up to the next good one: what stands in
/// between counts as damage at its end.
#[test]
fn a_damaged_length_before_another_damaged_unit() {
    let file = small(0, 300, &[]);
    let first = head_length(&file);
    let (after, _) = uv_at(&file, first).unwrap();
    let (after, length) = uv_at(&file, after).unwrap();
    let first = after + length as usize + 2; // after PROGRAMME
    let mut damaged = file.clone();
    damaged[first + 1] ^= 1; // the length of the first unit
    let alone = recover(&damaged).unwrap();
    // The damage is not located: the first unit is lost, the others are not.
    assert!(alone.lost.iter().all(|lost| lost[..100].iter().all(|&l| l)));
    assert!(alone.lost.iter().all(|lost| !lost[100..].iter().any(|&l| l)));

    damaged[places(&file)[1] + 3] ^= 1; // a sound of the second one
    let sound = first + unit_fields(&file[first..]).unwrap().1 + 2;
    for located in [false, true] {
        if located {
            damaged[sound + 3] ^= 1; // that of element 0 in the first one
        }
        let both = recover(&damaged).unwrap();
        for (element, lost) in both.lost.iter().enumerate() {
            assert!(lost[..100].iter().all(|&l| l != located || element == 0 && l), "{element}");
            assert!(lost[100..200].iter().all(|&l| l));
            assert!(!lost[200..].iter().any(|&l| l));
        }
    }
}

/// The places of the units of a file, and those of the blocks of each.
fn units(file: &[u8]) -> Vec<(usize, Vec<(usize, usize)>)> {
    let mut at = head_length(file);
    let mut out = Vec::new();
    while at < file.len() {
        let (_, fields, length) = unit_fields(&file[at..]).unwrap();
        let (mut inner, end) = (at + fields + 2, at + length - 4);
        let mut blocks = Vec::new();
        while inner < end {
            let (after, _) = uv_at(file, inner).unwrap();
            let (after, length) = uv_at(file, after).unwrap();
            blocks.push((inner, after + length as usize + 2));
            inner = after + length as usize + 2;
        }
        out.push((at, blocks));
        at += length;
    }
    out
}

/// Whole blocks of one unit in another are right by themselves: only a check that
/// depends on the unit tells that they are not its own.
#[test]
fn blocks_of_another_unit() {
    let skipped = block(20, b"later");
    for name in playable() {
        let good = vector(name);
        let expected = decode(&good).unwrap();
        let units = units(&good);
        let bytes = |(from, to): (usize, usize)| &good[from..to];
        let mut kept = 0;
        let mut verify = |file: &[u8], what: &str| {
            let found = recover(file).unwrap();
            assert!(found.damaged);
            check(&found, &expected, &format!("{name}, {what}"));
            kept += found.lost.iter().flatten().filter(|&&lost| !lost).count();
        };
        for (one, two) in [(0, 1), (1, 2), (1, 3), (2, 4)] {
            for i in 0..5 {
                let (a, b) = (units[one].1[i], units[two].1[i]);
                // They trade places.
                let parts = [&good[..a.0], bytes(b), &good[a.1..b.0], bytes(a), &good[b.1..]];
                verify(&parts.concat(), "exchanged");
                // All is gone from one to the other. What follows hides that no inner
                // check saw it: a block to be skipped, or another damaged unit.
                let end = units.get(two + 1).map_or(good.len(), |unit| unit.0);
                let parts = [&good[..a.0], &good[b.0..end], &skipped, &good[end..]];
                verify(&parts.concat(), "gone, then a skipped block");
                if let Some((_, blocks)) = units.get(two + 1) {
                    let mut file = good.clone();
                    file[blocks[0].0 + 9] ^= 1;
                    file.drain(a.0..b.0);
                    verify(&file, "gone, then a damaged unit");
                }
                // From inside a block, whose length is still right.
                let (from, length) = (a.0 + 50, (a.1 - a.0).saturating_sub(50));
                if length > 0 && b.1 - b.0 > length {
                    let parts = [&good[..from], &good[b.1 - length..end], &skipped, &good[end..]];
                    verify(&parts.concat(), "gone from inside");
                }
            }
        }
        assert!(kept > 0);
    }
}

/// Whole blocks moved, copied, taken away or exchanged between units, several times,
/// with blocks that are skipped between units and bytes changed: what comes out
/// is that of its place, or silent.
#[test]
fn whole_blocks_at_random() {
    let mut random = Random(21);
    for name in playable() {
        let good = vector(name);
        let expected = decode(&good).unwrap();
        let start = &good[..head_length(&good)];
        // Each unit: its start, its blocks, its check. A skipped block may follow.
        let split: Vec<Vec<Vec<u8>>> = units(&good)
            .iter()
            .map(|(at, blocks)| {
                let last = blocks[blocks.len() - 1].1;
                let inside = blocks.iter().map(|&(from, to)| good[from..to].to_vec());
                let fields = good[*at..blocks[0].0].to_vec();
                [vec![fields], inside.collect(), vec![good[last..last + 4].to_vec()]].concat()
            })
            .collect();
        let (mut kept, mut lost) = (0, 0);
        for run in 0..250 {
            let mut parts = split.clone();
            for _ in 0..1 + random.below(3) {
                let one = random.below(parts.len() as u64) as usize;
                // The order inside a unit has no check: never in the same one.
                let other = 1 + random.below(parts.len() as u64 - 1) as usize;
                let two = (one + other) % parts.len();
                let place = |unit: &Vec<_>, random: &mut Random| {
                    1 + random.below(unit.len() as u64 - 2) as usize
                };
                if parts[one].len() < 4 || parts[two].len() < 4 {
                    continue;
                }
                let (a, b) = (place(&parts[one], &mut random), place(&parts[two], &mut random));
                match random.below(6) {
                    0 => {
                        let block = parts[one].remove(a);
                        parts[two].insert(b, block);
                    }
                    1 => parts[two][b] = parts[one][a].clone(),
                    2 => drop(parts[one].remove(a)),
                    3 => {
                        let block = parts[one][a].clone();
                        parts[one][a] = std::mem::replace(&mut parts[two][b], block);
                    }
                    4 => {
                        // From a block of one to one of the other, all is gone.
                        let (one, two) = (one.min(two), one.max(two));
                        let (a, b) = (a.min(parts[one].len() - 2), b.min(parts[two].len() - 2));
                        let end = parts[two].split_off(b);
                        parts[one].truncate(a);
                        parts[one].extend(end);
                        parts.drain(one + 1..=two);
                    }
                    _ => {
                        let byte = random.below(parts[one][a].len() as u64) as usize;
                        parts[one][a][byte] ^= 1 + random.below(255) as u8;
                    }
                }
                if parts.len() < 2 {
                    break;
                }
            }
            for unit in &mut parts {
                if random.below(3) == 0 {
                    unit.push(block(20, b"later"));
                }
            }
            let file = [start, &parts.concat().concat()].concat();
            let found = recover(&file).unwrap();
            check(&found, &expected, &format!("{name}, run {run}"));
            let silent = found.lost.iter().flatten().filter(|&&lost| lost).count();
            lost += silent;
            kept += found.lost.iter().map(Vec::len).sum::<usize>() - silent;
        }
        assert!(kept > lost && lost > 0, "{name}: {kept}, {lost}");
    }
}

/// The same for MOTION.
#[test]
fn motion_of_another_unit() {
    let still = uvs(&[0]);
    let head = uvs(&[1, 0, 48_000, 24, 100, 64, 160, 300, 0, 1, 0, 0, 0]);
    let inside = [audio(0, &[]), block(4, &still)];
    let units: Vec<_> = (0..3).map(|i| unit(i, 100 * i, 100, 0, &inside)).collect();
    let file = file(&head, &[&[block(2, &programme_bytes(&GRID, 1))], &units[..]].concat());
    assert!(!recover(&file).unwrap().damaged);
    let length = units[0].len();
    let motion = |unit: usize| {
        let end = file.len() - (2 - unit) * length - 4;
        end - inside[1].len()..end
    };
    let mut changed = file.clone();
    changed[motion(1)].copy_from_slice(&file[motion(0)]);
    assert!(changed != file);
    let mut recovery = Recovery::open(&changed).unwrap();
    let mut lost = Vec::new();
    while let Some(piece) = recovery.next_piece().unwrap() {
        lost.push(matches!(&piece, Piece::Damaged(unit) if unit.motion_is_lost()));
    }
    assert_eq!(lost, [false, true, false]);
}

/// A file and a container say the same of a unit whose `check` alone is wrong,
/// whatever follows it.
#[test]
fn unseen_damage_before_a_skipped_block() {
    let good = small(0, 300, &[]);
    let end = places(&good)[4] + 4;
    // A damaged block does not hide it either: the length of the unit is right.
    let mut damaged = block(20, &[0; 40]);
    damaged[9] = 1;
    for after in [vec![], block(20, &[]), block(20, &[0; 40]), damaged] {
        let mut file = [&good[..end], &after, &good[end..]].concat();
        file[end - 1] ^= 1;
        assert_eq!(lost_in_second_unit(&file), [0, 1, 2, 3]);
    }
}

/// The first fields: only `fields_check` makes what follows usable.
#[test]
fn damaged_first_fields() {
    let file = small(0, 300, &[]);
    let first = places(&file)[0];
    for back in 1..=6 {
        let mut damaged = file.clone();
        damaged[first - back] ^= 1;
        assert_eq!(lost_in_second_unit(&damaged), [0, 1, 2, 3], "{back}");
    }
    // The type of the unit is not used.
    let mut damaged = file.clone();
    damaged[first - 8] ^= 0x40;
    damaged[places(&file)[2] + 3] ^= 1;
    assert_eq!(lost_in_second_unit(&damaged), [2]);
}

fn motion_is_lost(file: &[u8]) -> bool {
    let mut recovery = Recovery::open(file).unwrap();
    let programme = recovery.programme().unwrap();
    let mut answer = None;
    while let Some(piece) = recovery.next_piece().unwrap() {
        if let Piece::Damaged(unit) = piece {
            let motion = unit.motion(programme.as_ref()).unwrap();
            assert_eq!(motion.is_none(), unit.motion_is_lost());
            assert!(answer.replace(unit.motion_is_lost()).is_none());
        }
    }
    answer.unwrap()
}

#[test]
fn whether_the_motion_is_lost() {
    let damage = |file: &[u8], block: usize, byte: usize| {
        let mut damaged = file.to_vec();
        damaged[places(file)[block] + byte] ^= 1;
        damaged
    };
    let motion = small(0, 300, &[block(4, &[0]), block(8, b"later")]);
    assert!(!motion_is_lost(&damage(&motion, 1, 2))); // the MOTION is there
    assert!(motion_is_lost(&damage(&motion, 4, 2)));
    assert!(!motion_is_lost(&damage(&motion, 5, 2)));
    assert!(motion_is_lost(&damage(&motion, 1, 1))); // all after the sound is lost

    // Nothing tells whether there was one.
    let still = small(0, 300, &[block(8, b"later")]);
    assert!(motion_is_lost(&damage(&still, 3, 2)));
    assert!(motion_is_lost(&damage(&still, 4, 2)));
}

/// Without a stated length, the end of the stream cannot be known.
#[test]
fn losses_at_the_end_without_a_length() {
    let whole = small(0, 0, &[]);
    assert!(!recover(&whole).unwrap().damaged);
    let mut damaged = whole.clone();
    let length = damaged.len();
    damaged[length - unit(2, 200, 100, 0, &[]).len() - 30..].fill(0xFF);
    let found = recover(&damaged).unwrap();
    assert!(found.damaged);
    assert_eq!(found.samples[0].len(), 200);
}

/// A PROGRAMME that may have been lost is not taken for one that never was.
#[test]
fn damaged_programme() {
    let file = small(0, 300, &[]);
    let mut damaged = file.clone();
    damaged[head_length(&file) + 5] ^= 1;
    let recovery = Recovery::open(&damaged).unwrap();
    assert_eq!(recovery.programme().unwrap_err(), Error::Damaged(2));
    let found = recover(&damaged).unwrap();
    assert!(found.damaged && found.lost.iter().flatten().all(|lost| !lost));
}

/// Only damage is passed over: a defect under right checks is an error.
#[test]
fn defects_that_are_not_damage() {
    let head = head_payload(0, 600, 64, 1000, 1);
    let first = unit(0, 0, 600, 0, &[audio(0, &[])]);
    for (second, error) in [
        (unit(1, 599, 400, 0, &[audio(0, &[])]), Error::InvalidUnitStart(599)),
        (unit(1, 600, 401, 0, &[audio(0, &[])]), Error::InvalidUnitCount(401)),
        (unit(1, 600, 400, 0, &[]), Error::MissingElement(0)),
        (block(7, b""), Error::UnknownBlock(7)),
        (block(2, b""), Error::MisplacedBlock(2)),
    ] {
        let file = file(&head, &[first.clone(), second]);
        assert_eq!(recover(&file).err(), Some(error));
    }
    // A unit that is not there, without any wrong check, is missing.
    let last = unit(2, 700, 300, 0, &[audio(0, &[])]);
    let found = recover(&file(&head, &[first, last])).unwrap();
    assert!(found.damaged);
    assert_eq!(found.lost_samples(0), 100);
}

/// The last unit holds a copy of itself, with another sound, as source data. The
/// file ends just after it, so its length is believed and nothing is looked for
/// inside.
#[test]
fn a_unit_inside_the_last_one() {
    let head = uvs(&[1, 0, 48_000, 24, 100, 64, 160, 200, 0, 2, 0, 0, 0, 0]);
    let sounds = || [audio(0, &[0; 3]), audio(1, &[0; 3])];
    // Taken from a file, where its checks are right for this HEAD.
    let alone = file(&head, &[unit(1, 100, 100, 0, &sounds())]);
    let copy = &alone[head_length(&alone)..];
    let mut source = uvs(&[0]);
    put_uv(&mut source, 1);
    source.extend(b"t");
    put_uv(&mut source, 0);
    source.extend(copy);
    let [a, b] = sounds();
    let last = unit(1, 100, 100, 0, &[a, b, block(10, &source)]);
    let programme = block(2, &programme_bytes(&GRID, 2)); // source data needs one
    let good = file(&head, &[programme.clone(), unit(0, 0, 100, 0, &sounds()), last]);
    assert!(recover(&good).unwrap().lost.iter().flatten().all(|lost| !lost));

    let start = head_length(&good) + programme.len();
    let second = start + unit_fields(&good[start..]).unwrap().2;
    let (_, end, _) = unit_fields(&good[second..]).unwrap();
    let mut damaged = good.clone();
    damaged[second + end + 2 + 3] ^= 1; // the sound of element 0
    let found = recover(&damaged).unwrap();
    assert_eq!([found.lost_samples(0), found.lost_samples(1)], [100, 0]);
    assert!(found.lost[0][100..].iter().all(|&lost| lost));
}

/// `index` follows, or leaves room for the units that may be missing.
#[test]
fn units_are_counted() {
    let head = head_payload(0, 100, 64, 0, 1);
    let read = |units: &[(u64, u64)]| {
        let one = |&(index, start): &(u64, u64)| unit(index, start, 100, 0, &[audio(0, &[])]);
        let units: Vec<_> = units.iter().map(one).collect();
        recover(&file(&head, &units)).map(|found| found.lost_samples(0))
    };
    let wrong = |index| Err(Error::InvalidUnitIndex(index));
    assert_eq!(read(&[(0, 0), (1, 100)]), Ok(0));
    assert_eq!(read(&[(1, 0)]), wrong(1));
    assert_eq!(read(&[(0, 0), (0, 100)]), wrong(0));
    assert_eq!(read(&[(0, 0), (2, 100)]), wrong(2));
    // 150 samples are missing: from 2 to 150 units.
    assert_eq!(read(&[(0, 0), (1, 250)]), wrong(1));
    assert_eq!(read(&[(0, 0), (2, 250)]), wrong(2));
    assert_eq!(read(&[(0, 0), (3, 250), (4, 350)]), Ok(150));
    assert_eq!(read(&[(0, 0), (151, 250)]), Ok(150));
    assert_eq!(read(&[(0, 0), (152, 250)]), wrong(152));
    assert_eq!(read(&[(0, 0), (3, 250), (5, 350)]), wrong(5));
    assert_eq!(read(&[(2, 150)]), Ok(150));
    assert_eq!(read(&[(0, 0), (1 << 62, 100)]), wrong(1 << 62));
}

/// Noise never makes it panic, nor go back in time.
#[test]
fn noise() {
    let mut random = Random(13);
    let head = head_payload(0, 600, 64, 1000, 1);
    let good = unit(0, 0, 600, 0, &[audio(0, &[])]);
    for _ in 0..3000 {
        let length = random.below(80);
        let mut noise = random.bytes(length);
        noise.iter_mut().step_by(3).for_each(|byte| *byte &= 7);
        let found = recover(&file(&head, &[noise.clone(), good.clone(), noise])).unwrap();
        assert_eq!(found.samples[0].len(), 1000);
    }
}

/// What a container gives is a unit of its own: exact or silent, and never what
/// only the check of the unit sees.
#[test]
fn damaged_packets() {
    let file = vector("plain");
    let expected = decode(&file).unwrap();
    let head = head_of(&file);
    let mut decoder = Decoder::new(&head, &any_level()).unwrap();
    let parts = Parts::of(&file);
    let mut good = parts.units[1].write();
    seal(&mut good, &identity(&parts.head).unwrap());
    let filler = block(20, b"to be skipped");
    let last_check = good.len() - 4;

    let whole = [&good[..], &filler].concat();
    let packet = Packet::read(&whole, &head).unwrap();
    assert!(!packet.damaged && packet.size == good.len());
    assert!(matches!(packet.unit, Some((1, Piece::Unit(_)))));

    let mut random = Random(5);
    let (mut some, mut none, mut unknown) = (0, 0, 0);
    for position in (0..40).chain((40..whole.len()).step_by(211)).chain(last_check..whole.len()) {
        for end in [whole.len(), good.len(), position + 1] {
            let mut damaged = whole[..end.max(position + 1)].to_vec();
            damaged[position] ^= 1 + random.below(255) as u8;
            let packet = Packet::read(&damaged, &head).unwrap();
            assert!(packet.damaged, "byte {position}");
            let Some((index, piece)) = packet.unit else {
                unknown += 1;
                continue;
            };
            assert_eq!(index, 1);
            let decoded = match &piece {
                Piece::Unit(unit) => {
                    assert!(position >= good.len());
                    decoder.decode(unit).unwrap()
                }
                Piece::Damaged(unit) => {
                    // Not by damage in the check alone, nor after it.
                    assert!(position < last_check || damaged.len() < good.len());
                    some += 1;
                    decoder.decode_damaged(unit).unwrap()
                }
                Piece::Missing { start, count } => {
                    assert_eq!((*start, *count), (7000, 7000));
                    none += 1;
                    continue;
                }
            };
            for (element, expected) in expected.iter().enumerate() {
                let samples = decoded.samples(element).unwrap();
                if decoded.is_lost(element) {
                    assert!(samples.iter().all(|&sample| sample == 0));
                } else {
                    assert!(samples == &expected[7000..14_000], "byte {position}");
                }
            }
        }
    }
    assert!(some > 100 && none > 10 && unknown > 10, "{some}, {none}, {unknown}");

    // Under right checks, it is no damage.
    for wrong in [&[&good[..], &good].concat()[..], &[&filler[..], &good].concat(), &file[4..]] {
        assert!(matches!(Packet::read(wrong, &head), Err(Error::MisplacedBlock(_))));
    }
    // A damaged unit does not hide a second one.
    let mut two = [&good[..], &good].concat();
    two[100] ^= 1;
    assert!(matches!(Packet::read(&two, &head), Err(Error::MisplacedBlock(3))));
    assert!(Packet::read(&[], &head).unwrap().unit.is_none());
    // Nor is a good unit that goes past the end of the stream.
    let mut late = Parts::of(&file).units.swap_remove(1);
    late.start = head.total - late.count + 1;
    let mut late = late.write();
    seal(&mut late, &identity(&parts.head).unwrap());
    assert!(matches!(Packet::read(&late, &head), Err(Error::InvalidUnitCount(7000))));
}
