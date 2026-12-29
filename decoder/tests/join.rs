// SPDX-License-Identifier: Apache-2.0
// Copyright 2026 The OPY format authors

//! Sections 2 and 3: the units belong to their HEAD. What a program that does not know
//! the format does to a stream, by cutting and joining it between blocks.

mod common;

use common::*;
use opy_decoder::{BlockType, Blocks, Decoder, Error, Head, Reader, Unit};

/// The blocks of a file, whole.
fn split(file: &[u8]) -> Vec<&[u8]> {
    let uv = |at: &mut usize| {
        let mut value = 0;
        for group in 0.. {
            let byte = file[*at];
            *at += 1;
            value |= usize::from(byte & 0x7F) << (7 * group);
            if byte < 0x80 {
                break;
            }
        }
        value
    };
    let (mut at, mut blocks) = (4, Vec::new());
    while at < file.len() {
        let start = at;
        uv(&mut at);
        // The check of a UNIT is longer.
        at += uv(&mut at) + if file[start] == 3 { 4 } else { 2 };
        blocks.push(&file[start..at]);
    }
    blocks
}

fn join(blocks: &[&[u8]]) -> Vec<u8> {
    [b"OPY1", blocks.concat().as_slice()].concat()
}

/// `file` with its unit `index` replaced: the units before it are given, and it
/// is refused.
fn refused_at(file: &[u8], index: usize, foreign: &[u8]) {
    let mut blocks = split(file);
    blocks[1 + index] = foreign;
    let joined = join(&blocks);
    let mut reader = Reader::open(&joined).unwrap();
    for _ in 0..index {
        reader.next_unit().unwrap().unwrap();
    }
    assert_eq!(reader.next_unit().unwrap_err(), Error::Damaged(3));
}

/// Same sample rate, elements, unit size and length; other filters.
#[test]
fn units_coded_with_other_settings_are_refused() {
    let (plain, filters) = (vector("plain"), vector("filters"));
    let units = split(&plain).len() - 1;
    assert_eq!(units, split(&filters).len() - 1);
    for index in 0..units {
        refused_at(&plain, index, split(&filters)[1 + index]);
        refused_at(&filters, index, split(&plain)[1 + index]);
    }
}

/// `total` is not in the check: it may be written afterwards, and a unit of a
/// stream that differs only by its length gives its own samples.
#[test]
fn units_do_not_depend_on_the_length_of_the_stream() {
    let units = [unit(0, 0, 600, 0, &[audio(0, &[])]), unit(1, 600, 400, 0, &[audio(0, &[])])];
    let short = file(&head_payload(0, 600, 64, 1000, 1), &units);
    // On more bytes, which changes the length of the HEAD block.
    let long = file(&head_payload(0, 600, 64, 1 << 40, 1), &units);
    assert_ne!(split(&short)[0].len(), split(&long)[0].len());
    assert_eq!(split(&short)[1..], split(&long)[1..]);
    let mut reader = Reader::open(&long).unwrap();
    assert_eq!(reader.next_unit().unwrap().unwrap().index, 0);
    assert_eq!(reader.next_unit().unwrap().unwrap().count, 400);
    // The other rules hold: samples are missing there.
    assert_eq!(reader.next_unit().unwrap_err(), Error::Truncated);
}

/// Every other byte of HEAD but those of `largest_unit` is, even when the values
/// are the same: a `level` left out is not the byte 0.
#[test]
fn units_depend_on_the_rest_of_the_header() {
    let silence = unit(0, 0, 600, 0, &[audio(0, &[])]);
    let payload = |rate: u64, block: u64, more: &[u64]| {
        uvs(&[&[1, 0, rate, 24, 600, block, 160, 600, 0, 1, 0, 0], more].concat())
    };
    let known = file(&payload(48_000, 64, &[]), std::slice::from_ref(&silence));
    // `tools`, the second byte, written on two bytes.
    let mut longer = payload(48_000, 64, &[]);
    longer.splice(1..2, [0x80, 0]);
    let others =
        [payload(44_100, 64, &[]), payload(48_000, 65, &[]), payload(48_000, 64, &[0]), longer];
    for other in others {
        let other = file(&other, std::slice::from_ref(&silence));
        assert!(decode(&known).is_ok() && decode(&other).is_ok());
        refused_at(&known, 0, split(&other)[1]);
        refused_at(&other, 0, split(&known)[1]);
    }
}

/// The limit of the check: identical headers are not told apart, whatever the
/// PROGRAMME, which the units do not depend on.
#[test]
fn units_under_an_identical_header_are_accepted() {
    let head = head_payload(0, 600, 64, 600, 1);
    let silence = unit(0, 0, 600, 0, &[audio(0, &[])]);
    let grid = opy_decoder::Grid {
        system: opy_decoder::System::Cartesian,
        position: [1; 3],
        size: 1,
        gain: 1,
        scalar: 1,
    };
    let programme = block(2, &writer::programme_bytes(&grid, 1));
    let bare = file(&head, std::slice::from_ref(&silence));
    let described = file(&head, &[programme, silence]);
    assert_eq!(split(&bare)[1], split(&described)[2]);
    assert_eq!(decode(&bare), decode(&described));
}

/// Without HEAD a unit is not verified, so it is not accepted either; nor is
/// one whose checks leave HEAD out.
#[test]
fn units_need_the_check_of_a_header() {
    let file = vector("plain");
    let mut first = split(&file)[1].to_vec();
    assert_eq!(Blocks::new(&first).next_block().unwrap_err(), Error::MisplacedBlock(3));
    seal(&mut first, &[]);
    refused_at(&file, 0, &first);
}

/// A cut leaves HEAD and a run of whole units: each run is read, by a decoder
/// that knows nothing else.
#[test]
fn every_run_of_units_is_readable() {
    for name in playable() {
        let file = vector(name);
        let expected = decode(&file).unwrap();
        let blocks = split(&file);
        let head = Blocks::new(blocks[0]).next_block().unwrap().unwrap();
        let head = Head::parse(head.payload).unwrap();
        for from in 1..blocks.len() {
            for to in from..blocks.len() {
                let run = blocks[from..=to].concat();
                let mut run = Blocks::after_head(&run, &head);
                let mut decoder = Decoder::new(&head, &any_level()).unwrap();
                let mut index = from - 1;
                while let Some(block) = run.next_block().unwrap() {
                    assert_eq!(block.kind, BlockType::Unit);
                    let unit = Unit::parse(block.payload, &head).unwrap();
                    assert_eq!(unit.index, index as u64);
                    let first = unit.start as usize;
                    let decoded = decoder.decode(&unit).unwrap();
                    for (element, expected) in expected.iter().enumerate() {
                        let expected = &expected[first..first + unit.count];
                        assert_eq!(decoded.samples(element).unwrap(), expected);
                    }
                    index += 1;
                }
                assert_eq!(index, to);
            }
        }
    }
}

/// Section 12, without its metadata: the units of two streams under one HEAD,
/// numbered again. The audio blocks are copied.
#[test]
fn a_join_copies_the_audio() {
    for name in playable() {
        let source = vector(name);
        let samples = decode(&source).unwrap();
        let mut parts = Parts::of(&source);
        // The last unit is shorter: it stands inside the joined stream.
        let more = Parts::of(&source).units;
        let (units, length) = (parts.units.len() as u64, samples[0].len() as u64);
        parts.units.extend(more.into_iter().map(|unit| UnitParts {
            index: unit.index + units,
            start: unit.start + length,
            ..unit
        }));
        let (before, total) = total_of(&parts.head);
        assert_eq!(total, length);
        let after = uv_at(&parts.head, before).unwrap().0;
        let after = uv_at(&parts.head, after).unwrap().0;
        // `largest_unit` too: `start` takes more bytes.
        parts.head.splice(before..after, uvs(&[2 * length, 0]));
        let joined = decode(&parts.write()).unwrap();
        for (joined, samples) in joined.iter().zip(&samples) {
            assert!(joined[..] == [samples.as_slice(), samples].concat());
        }
    }
}

/// Where `total` starts in the payload of HEAD, and its value.
fn total_of(head: &[u8]) -> (usize, u64) {
    let at = (0..7).fold(0, |at, _| uv_at(head, at).unwrap().0);
    (at, uv_at(head, at).unwrap().1)
}
