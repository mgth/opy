// SPDX-License-Identifier: Apache-2.0
// Copyright 2026 The OPY format authors

//! Streams cut short, damaged, or made of noise under a right check: always
//! an error or samples of 24 bits, never a panic. In a debug build, an
//! arithmetic overflow is a panic too.

mod common;

use common::*;
use opy_decoder::{Decoder, Error, Reader};

#[test]
fn every_truncation_is_an_error() {
    for name in playable() {
        let file = vector(name);
        // Every length near the start, then some.
        for length in (0..600).chain((600..file.len()).step_by(997)) {
            let error = decode(&file[..length]).unwrap_err();
            let expected = if length < 4 { Error::NotThisFormat } else { Error::Truncated };
            assert_eq!(error, expected, "{name} cut at {length}");
        }
    }
}

/// The check finds every change of a single byte in a file. The first four
/// bytes have no check but are fixed.
#[test]
fn every_damaged_byte_is_found() {
    for name in playable() {
        let file = vector(name);
        let mut random = Random(1);
        for position in (0..400).chain((400..file.len()).step_by(1009)) {
            let mut damaged = file.clone();
            damaged[position] ^= 1 + random.below(255) as u8;
            assert!(decode(&damaged).is_err(), "{name}, byte {position}");
        }
    }
}

/// Units before the damaged one are given, the damaged one is not, and the
/// reader does not go past it by itself.
#[test]
fn a_damaged_unit_stops_the_reader() {
    let file = vector("plain");
    let mut damaged = file.clone();
    let last = damaged.len() - 100;
    damaged[last] ^= 1;
    let units = Parts::of(&file).units.len();
    let mut reader = Reader::open(&damaged).unwrap();
    for _ in 0..units - 1 {
        assert!(reader.next_unit().unwrap().is_some());
    }
    assert_eq!(reader.next_unit().unwrap_err(), Error::Damaged(3));
    assert_eq!(reader.next_unit().unwrap_err(), Error::Damaged(3));
}

/// Damage in one unit does not prevent the decoding of the next (TR-2).
#[test]
fn a_damaged_unit_can_be_passed() {
    let file = vector("plain");
    let expected = decode(&file).unwrap();
    let mut damaged = file.clone();
    damaged[200] ^= 1;
    let mut reader = Reader::open(&damaged).unwrap();
    assert_eq!(reader.next_unit().unwrap_err(), Error::Damaged(3));
    let mut decoder = Decoder::new(reader.head(), &any_level()).unwrap();
    let size = reader.head().unit_size;
    reader.seek(1).unwrap();
    let unit = reader.next_unit().unwrap().unwrap();
    let decoded = decoder.decode(&unit).unwrap();
    assert_eq!(decoded.samples(1).unwrap(), &expected[1][size..size + unit.count]);
    reader.seek(Parts::of(&file).units.len() as u64).unwrap();
    assert!(reader.next_unit().unwrap().is_none());
}

fn check_range(samples: &Samples) {
    let mut all = samples.iter().flatten();
    assert!(all.all(|sample| (-(1 << 23)..1 << 23).contains(sample)));
}

/// Real coded data with a few changed bytes, under right checks: the states of
/// the decoder go to places that an encoder does not visit.
#[test]
fn changed_audio_under_right_checks() {
    let mut random = Random(2);
    for name in playable() {
        for _ in 0..40 {
            let mut parts = Parts::of(&vector(name));
            for unit in &mut parts.units {
                for (_, data) in &mut unit.audio {
                    if data.is_empty() || random.below(3) > 0 {
                        continue;
                    }
                    // Mostly near the end, so that much is decoded before.
                    let from = random.below(data.len() as u64) as usize;
                    data[from] = random.next() as u8;
                }
            }
            if let Ok(samples) = decode(&parts.write()) {
                check_range(&samples);
            }
        }
    }
}

/// Streams of random shape filled with random data.
#[test]
fn noise_under_right_checks() {
    let mut random = Random(3);
    let (mut decoded, mut refused) = (0, 0);
    for _ in 0..1500 {
        let elements = 1 + random.below(6);
        let tools = random.below(if cfg!(feature = "cross-prediction") { 2 } else { 1 });
        let unit_size = random.pick(&[1, 5, 159, 160, 161, 700, 5000]);
        let block_size = random.pick(&[64, 65, 160, 1000, 65_536]);
        let total = 1 + random.below(2 * unit_size);
        let mut head = vec![1, tools, 48_000, 24, unit_size, block_size, 160, total, 0, elements];
        head.extend((0..elements).map(|_| random.below(elements)));
        let stages = random.below(5);
        head.push(stages);
        for _ in 0..stages {
            head.push(random.pick(&[1, 2, 16, 33, 1024]));
            head.push(random.pick(&[1, 20, 2000, 65_535]));
        }

        let mut units = Vec::new();
        for index in 0..total.div_ceil(unit_size) {
            let count = unit_size.min(total - index * unit_size);
            let mut blocks = Vec::new();
            for element in 0..elements {
                let length = random.pick(&[0, 3, 100, 20_000]);
                let mut data = random.bytes(length);
                if random.below(2) == 0 {
                    data.iter_mut().for_each(|byte| *byte &= 0x3F);
                }
                blocks.push(audio(element, &data));
            }
            units.push(unit(index, index * unit_size, count, random.below(160), &blocks));
        }
        match decode(&file(&uvs(&head), &units)) {
            Ok(samples) => {
                decoded += 1;
                assert!(samples.iter().all(|samples| samples.len() as u64 == total));
                check_range(&samples);
            }
            Err(Error::InvalidAudio(_)) => refused += 1,
            Err(error) => panic!("{error}"),
        }
    }
    // Both outcomes are exercised.
    assert!(decoded > 100 && refused > 100, "{decoded} decoded, {refused} refused");
}

/// Random bytes in place of whole structures.
#[test]
fn noise_in_every_structure() {
    let mut random = Random(4);
    for _ in 0..20_000 {
        let length = random.below(60);
        let noise = random.bytes(length);
        let mut head = vec![0, random.below(2) as u8];
        head.extend(&noise);
        let small_head = head_payload(0, 600, 64, 1000, 1);
        for file in [
            [b"OPY1".to_vec(), noise.clone()].concat(),
            file(&head, &[]),
            file(&small_head, std::slice::from_ref(&noise)),
            file(&small_head, &[raw_unit(&noise)]),
            file(&small_head, &[unit(0, 0, 600, 0, std::slice::from_ref(&noise))]),
            file(&small_head, &[unit(0, 0, 600, 0, &[block(5, &noise)])]),
        ] {
            assert!(decode(&file).is_err());
        }
    }
}
