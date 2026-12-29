// SPDX-License-Identifier: Apache-2.0
// Copyright 2026 The OPY format authors

//! The files of `vectors/v1`: right samples, from any unit, for any elements.

mod common;

use common::*;
use opy_decoder::{Decoder, Error, Reader};

#[test]
fn vectors_give_the_published_hash() {
    for name in playable() {
        assert_eq!(fnv1a(&decode(&vector(name)).unwrap()), VECTOR_HASH, "{name}");
    }
}

/// INT-2d: refused when the flag is read, with an error that names the reason.
#[cfg(not(feature = "cross-prediction"))]
#[test]
fn cross_prediction_is_refused_by_name() {
    for name in CROSS {
        let error = Reader::open(&vector(name)).unwrap_err();
        assert_eq!(error, Error::CrossPredictionLeftOut);
        assert!(error.to_string().contains("prediction between elements"));
    }
    // Before any later field is read: here there is none.
    let nothing_else = file(&[1, 1], &[]);
    assert_eq!(Reader::open(&nothing_else).unwrap_err(), Error::CrossPredictionLeftOut);
}

/// TR-2: a new decoder at any unit, and one decoder over units in any order.
#[test]
fn every_unit_decodes_alone() {
    for name in playable() {
        let file = vector(name);
        let expected = decode(&file).unwrap();
        let mut reader = Reader::open(&file).unwrap();
        let head = reader.head().clone();
        let units = Parts::of(&file).units.len() as u64;
        assert!(units > 1);
        let mut reused = Decoder::new(&head, &any_level()).unwrap();
        for index in (0..units).rev() {
            reader.seek(index).unwrap();
            let unit = reader.next_unit().unwrap().unwrap();
            assert_eq!(unit.index, index);
            let mut fresh = Decoder::new(&head, &any_level()).unwrap();
            let first = unit.start as usize;
            assert_eq!(first, index as usize * head.unit_size);
            for decoder in [&mut fresh, &mut reused] {
                let decoded = decoder.decode(&unit).unwrap();
                for (element, expected) in expected.iter().enumerate() {
                    let expected = &expected[first..first + unit.count];
                    assert_eq!(decoded.samples(element).unwrap(), expected);
                }
            }
        }
    }
}

/// INT-4: every subset of the elements gives the samples of a full decode.
#[test]
fn some_elements_only() {
    for name in playable() {
        let file = vector(name);
        let expected = decode(&file).unwrap();
        let head = head_of(&file);
        for subset in 0..1u32 << head.elements() {
            let wanted: Vec<usize> =
                (0..head.elements()).filter(|element| subset >> element & 1 == 1).collect();
            let mut decoder = Decoder::for_elements(&head, &any_level(), &wanted).unwrap();
            let mut reader = Reader::open(&file).unwrap();
            let mut first = 0;
            while let Some(unit) = reader.next_unit().unwrap() {
                let decoded = decoder.decode(&unit).unwrap();
                for (element, expected) in expected.iter().enumerate() {
                    let expected =
                        wanted.contains(&element).then(|| &expected[first..first + unit.count]);
                    assert_eq!(decoded.samples(element), expected);
                }
                first += unit.count;
            }
        }
    }
}

/// INT-4: what is not needed is not decoded. Its data is replaced by a step
/// code of 31, which is invalid.
#[test]
fn unneeded_audio_is_skipped() {
    for name in playable() {
        let file = vector(name);
        let expected = decode(&file).unwrap();
        let head = head_of(&file);
        for wanted in 0..head.elements() {
            let mut parts = Parts::of(&file);
            let mut replaced = 0;
            for unit in &mut parts.units {
                let position = unit.audio.iter().position(|(e, _)| *e == wanted as u64).unwrap();
                for (i, (element, data)) in unit.audio.iter_mut().enumerate() {
                    let element = *element as usize;
                    let same_group = head.coding_groups[element] == head.coding_groups[wanted];
                    let needed = head.cross_prediction && same_group && i < position;
                    if element != wanted && !needed {
                        *data = vec![4, 0x80, 0x00, 0x10, 0x00];
                        replaced += 1;
                    }
                }
            }
            assert!(replaced > 0);
            let changed = parts.write();
            assert!(matches!(decode(&changed), Err(Error::InvalidAudio(_))));

            let mut decoder = Decoder::for_elements(&head, &any_level(), &[wanted]).unwrap();
            let mut reader = Reader::open(&changed).unwrap();
            let mut samples = Vec::new();
            while let Some(unit) = reader.next_unit().unwrap() {
                let decoded = decoder.decode(&unit).unwrap();
                samples.extend_from_slice(decoded.samples(wanted).unwrap());
            }
            assert!(samples == expected[wanted], "{name}, element {wanted}");
        }
    }
}
