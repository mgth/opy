// SPDX-License-Identifier: Apache-2.0
// Copyright 2026 The OPY format authors

//! Sections 2 to 4: what a decoder skips, and what it refuses.

mod common;

use common::*;
use opy_decoder::{Decoder, Error, Limit, Limits, Reader, Recovery};

/// One element of 1000 samples in units of 600, silent.
fn silent(units: &[Vec<u8>]) -> Vec<u8> {
    file(&head_payload(0, 600, 64, 1000, 1), units)
}

fn first_unit() -> Vec<u8> {
    unit(0, 0, 600, 0, &[audio(0, &[])])
}

fn last_unit() -> Vec<u8> {
    unit(1, 600, 400, 0, &[audio(0, &[])])
}

fn error_of(file: Vec<u8>) -> Error {
    decode(&file).unwrap_err()
}

#[test]
fn empty_audio_is_silence() {
    assert_eq!(decode(&silent(&[first_unit(), last_unit()])), Ok(vec![vec![0; 1000]]));
}

#[test]
fn unknown_even_blocks_are_skipped_everywhere() {
    let unknown = [block(8, b"later"), block(12, b"reserved"), block(1 << 40, b"")].concat();
    let units = [
        unknown.clone(),
        unit(0, 0, 600, 0, &[unknown.clone(), audio(0, &[]), unknown.clone()]),
        unknown.clone(),
        last_unit(),
        unknown,
    ];
    assert_eq!(decode(&silent(&units)), Ok(vec![vec![0; 1000]]));
}

#[test]
fn fields_added_to_head_are_ignored() {
    let mut head = head_payload(0, 600, 64, 1000, 1);
    head.extend([0, 1, 2, 3]); // the first one is `level`
    assert!(decode(&file(&head, &[first_unit(), last_unit()])).is_ok());
}

#[test]
fn unknown_odd_blocks_are_refused() {
    assert_eq!(error_of(silent(&[block(7, b"")])), Error::UnknownBlock(7));
    let inside = unit(0, 0, 600, 0, &[audio(0, &[]), block(9, b"")]);
    assert_eq!(error_of(silent(&[inside])), Error::UnknownBlock(9));
}

#[test]
fn blocks_out_of_place_are_refused() {
    let head = || block(1, &head_payload(0, 600, 64, 1000, 1));
    let file_level: [(Vec<Vec<u8>>, u64); 7] = [
        (vec![head()], 1),
        (vec![block(4, b"")], 4),
        (vec![audio(0, &[])], 5),
        (vec![block(6, b"")], 6),
        (vec![block(2, b""), block(2, b"")], 2),
        (vec![first_unit(), block(2, b"")], 2),
        (vec![first_unit(), block(10, b"")], 10),
    ];
    for (blocks, code) in file_level {
        assert_eq!(error_of(silent(&blocks)), Error::MisplacedBlock(code));
    }
    let in_unit: [(Vec<Vec<u8>>, u64); 10] = [
        (vec![audio(0, &[]), audio(0, &[])], 5),
        (vec![block(4, b""), audio(0, &[])], 4),
        (vec![block(6, b""), audio(0, &[])], 6),
        (vec![block(10, b""), audio(0, &[])], 10),
        (vec![audio(0, &[]), block(4, b""), block(4, b"")], 4),
        (vec![audio(0, &[]), block(4, b""), block(6, b""), block(6, b"")], 6),
        (vec![audio(0, &[]), block(6, b""), block(4, b"")], 6),
        (vec![audio(0, &[]), head()], 1),
        (vec![audio(0, &[]), block(2, b"")], 2),
        (vec![audio(0, &[]), last_unit()], 3),
    ];
    for (blocks, code) in in_unit {
        let file = silent(&[unit(0, 0, 600, 0, &blocks)]);
        assert_eq!(error_of(file), Error::MisplacedBlock(code));
    }
    // HEAD comes first, whatever the block before it.
    let late = [b"OPY1".to_vec(), block(8, b""), head()].concat();
    assert_eq!(error_of(late), Error::MisplacedBlock(8));
}

#[test]
fn unit_fields_are_checked() {
    let with = |index, start, count, phase| {
        error_of(silent(&[unit(index, start, count, phase, &[audio(0, &[])])]))
    };
    assert_eq!(with(1, 0, 600, 0), Error::InvalidUnitIndex(1));
    assert_eq!(with((1 << 63) - 1, 0, 600, 0), Error::InvalidUnitIndex((1 << 63) - 1));
    assert_eq!(with(0, 1, 600, 0), Error::InvalidUnitStart(1));
    assert_eq!(with(0, 1 << 40, 600, 0), Error::InvalidUnitStart(1 << 40));
    assert_eq!(with(0, (1 << 63) - 1, 600, 0), Error::InvalidUnitStart((1 << 63) - 1));
    assert_eq!(with(0, (1 << 40) - 599, 600, 0), Error::InvalidUnitCount(600));
    assert_eq!(with(0, 0, 0, 0), Error::InvalidUnitCount(0));
    assert_eq!(with(0, 0, 601, 0), Error::InvalidUnitCount(601));
    assert_eq!(with(0, 0, (1 << 63) - 1, 0), Error::InvalidUnitCount((1 << 63) - 1));
    assert_eq!(with(0, 0, 600, 160), Error::InvalidStepPhase(160));
    assert_eq!(error_of(silent(&[unit(0, 0, 600, 159, &[])])), Error::MissingElement(0));
    let element = silent(&[unit(0, 0, 600, 0, &[audio(1, &[])])]);
    assert_eq!(error_of(element), Error::InvalidElement(1));
    // One unit too many, one too few, the same twice.
    let again = silent(&[first_unit(), last_unit(), last_unit()]);
    assert_eq!(error_of(again), Error::InvalidUnitIndex(1));
    assert_eq!(error_of(silent(&[first_unit(), first_unit()])), Error::InvalidUnitIndex(0));
    assert_eq!(error_of(silent(&[first_unit()])), Error::Truncated);
}

/// A whole file of version 0, `header-lowest` as it was, and other starts.
#[test]
fn other_versions_are_told_from_other_formats() {
    let draft = b"OPY0\x01\x14\x00\x00\xc0\x3e\x18\x01\x40\xa0\x01\x01\x80\x80\x80\x80\x80\x00\
        \x01\x00\x00\x00\x97\x9b\x03\x1c\x00\x00\x01\x00\x75\x1a\x05\x12\x00\x06\xf0\x07\xa5\x4e\
        \x97\x57\xf0\xec\x07\x00\x00\x00\x01\x00\x01\x73\x9e\x04\x1f\xe0\x6c\x9f";
    let refused = |file: &[u8]| {
        let error = Reader::open(file).map(|_| ()).unwrap_err();
        assert_eq!(Recovery::open(file).map(|_| ()).unwrap_err(), error);
        error
    };
    assert_eq!(refused(draft), Error::UnsupportedVersion(0));
    assert_eq!(refused(&draft[..4]), Error::UnsupportedVersion(0));
    // The signature is changed, but not HEAD.
    assert_eq!(refused(&[b"OPY1", &draft[4..]].concat()), Error::UnsupportedVersion(0));
    assert_eq!(refused(b"OPY2 whatever follows"), Error::UnsupportedVersion(2));
    for other in [&b"OPY"[..], b"OPYX", b"OPA1", b"opy1", b"RIFF"] {
        assert_eq!(refused(other), Error::NotThisFormat);
    }
    let told = Error::UnsupportedVersion(0).to_string();
    assert_eq!(told, "unsupported format version 0, this program reads version 1");
}

#[test]
fn head_fields_are_checked() {
    let fields = |change: &dyn Fn(&mut Vec<u64>)| {
        let mut fields = vec![1, 0, 48_000, 24, 600, 64, 160, 1000, 0, 2, 0, 1, 1, 32, 100, 0];
        change(&mut fields);
        Reader::open(&file(&uvs(&fields), &[])).map(|_| ())
    };
    assert_eq!(fields(&|_| {}), Ok(()));
    assert_eq!(fields(&|f| f[0] = 0), Err(Error::UnsupportedVersion(0)));
    assert_eq!(fields(&|f| f[0] = 2), Err(Error::UnsupportedVersion(2)));
    let changes: [(usize, &[u64], &str); 13] = [
        (1, &[2, 4], "tools"),
        (2, &[0, 7999, 192_001], "sample_rate"),
        (3, &[16, 23, 25], "bit_depth"),
        (4, &[0, 960_001], "unit_size"),
        (5, &[63, 65_537], "block_size"),
        (6, &[0, 159, 161], "step_size"),
        (7, &[(1 << 40) + 1], "total"),
        (9, &[0, 256, 1 << 62], "elements"),
        (11, &[2], "coding_group"),
        (12, &[5], "stages"),
        (13, &[0, 1025], "taps"),
        (14, &[0, 65_536], "rate"),
        (15, &[4, 1 << 62], "level"),
    ];
    for (position, values, name) in changes {
        for &value in values {
            let result = fields(&|f| f[position] = value);
            assert_eq!(result, Err(Error::InvalidHead(name)), "{name} = {value}");
        }
    }
}

/// Section 4: units of any length up to U, that follow each other.
#[test]
fn units_of_any_length() {
    let lengths = [1u64, 600, 159, 160, 80];
    let mut units = Vec::new();
    let mut start = 0;
    for (index, length) in lengths.into_iter().enumerate() {
        units.push(unit(index as u64, start, length, 0, &[audio(0, &[])]));
        start += length;
    }
    assert_eq!(start, 1000);
    assert_eq!(decode(&silent(&units)), Ok(vec![vec![0; 1000]]));

    // A hole, an overlap, one sample too many, one too few.
    let ends_with = |start, count| {
        error_of(silent(&[first_unit(), unit(1, start, count, 0, &[audio(0, &[])])]))
    };
    assert_eq!(ends_with(601, 399), Error::InvalidUnitStart(601));
    assert_eq!(ends_with(599, 401), Error::InvalidUnitStart(599));
    assert_eq!(ends_with(600, 401), Error::InvalidUnitCount(401));
    assert_eq!(ends_with(600, 399), Error::Truncated);
}

/// What the fields of the units passed by a seek tell is not forgotten.
#[test]
fn a_seek_keeps_the_time() {
    let after = |file: &[u8], index: u64| {
        let mut reader = Reader::open(file)?;
        reader.seek(index)?;
        reader.next_unit().map(|unit| unit.map(|unit| unit.start))
    };
    let of = |units: &[Vec<u8>]| file(&head_payload(0, 600, 64, 1000, 1), units);
    let sound = || [audio(0, &[])];
    assert_eq!(after(&of(&[first_unit(), last_unit()]), 1), Ok(Some(600)));
    assert_eq!(after(&of(&[first_unit(), last_unit()]), 2), Ok(None));
    assert_eq!(after(&of(&[first_unit()]), 1), Err(Error::Truncated));
    for start in [0, 599, 601] {
        let units = [first_unit(), unit(1, start, 300, 0, &sound())];
        assert_eq!(after(&of(&units), 1), Err(Error::InvalidUnitStart(start)));
        assert_eq!(after(&of(&units), 2), Err(Error::InvalidUnitStart(start)));
    }
    let units = [first_unit(), unit(2, 600, 400, 0, &sound())];
    assert_eq!(after(&of(&units), 2), Err(Error::InvalidUnitIndex(2)));

    // The first fields of the first unit are damaged: it held 1 to 600 samples.
    let damaged = |units: &[Vec<u8>]| {
        let mut file = of(units);
        let first = file.len() - units.iter().map(Vec::len).sum::<usize>();
        let (_, end, _) = unit_fields(&file[first..]).unwrap();
        file[first + end] ^= 1;
        file
    };
    for (start, possible) in [(0, false), (1, true), (600, true), (601, false)] {
        let units = [first_unit(), unit(1, start, 300, 0, &sound())];
        let expected = if possible { Ok(Some(start)) } else { Err(Error::InvalidUnitStart(start)) };
        assert_eq!(after(&damaged(&units), 1), expected);
    }
    // At the end: too short for sure, then not sure.
    assert_eq!(after(&damaged(&[first_unit()]), 1), Err(Error::Truncated));
    let short = file(&head_payload(0, 600, 64, 300, 1), &[unit(0, 0, 300, 0, &sound())]);
    let mut damaged = short.clone();
    let first = short.len() - unit(0, 0, 300, 0, &sound()).len();
    damaged[first + unit_fields(&short[first..]).unwrap().1] ^= 1;
    assert_eq!(after(&short, 1), Ok(None));
    assert_eq!(after(&damaged, 1), Err(Error::Damaged(3)));
}

/// `total` = 0: the stream ends with the file, after a whole unit.
#[test]
fn the_length_may_be_left_out() {
    let open = |units: &[Vec<u8>]| file(&head_payload(0, 600, 64, 0, 1), units);
    let whole = open(&[first_unit(), last_unit()]);
    assert_eq!(decode(&whole), Ok(vec![vec![0; 1000]]));
    assert_eq!(decode(&open(&[first_unit()])), Ok(vec![vec![0; 600]]));
    assert_eq!(error_of(open(&[])), Error::Truncated);
    assert_eq!(error_of(whole[..whole.len() - 1].to_vec()), Error::Truncated);
    let mut reader = Reader::open(&whole).unwrap();
    reader.seek(2).unwrap();
    assert!(reader.next_unit().unwrap().is_none());
    assert_eq!(reader.seek(3).unwrap_err(), Error::InvalidUnitIndex(3));
}

#[test]
fn no_unit_is_larger_than_stated() {
    // Its numbers take more bytes than those of the first one.
    let size = last_unit().len() as u64;
    let with = |largest: u64| {
        let head = uvs(&[1, 0, 48_000, 24, 600, 64, 160, 1000, largest, 1, 0, 0]);
        decode(&file(&head, &[first_unit(), last_unit()]))
    };
    assert!(with(size).is_ok() && with(size + 1).is_ok());
    assert_eq!(with(size - 1), Err(Error::UnitLargerThanStated(size)));
}

/// With a right `check` around it.
#[test]
fn the_fields_have_a_check_of_their_own() {
    let good = silent(&[first_unit(), last_unit()]);
    let head_length = good.len() - first_unit().len() - last_unit().len();
    let mut bad = good.clone();
    let (_, end, block) = unit_fields(&bad[head_length..]).unwrap();
    bad[head_length + end] ^= 1;
    let identity = identity(&head_payload(0, 600, 64, 1000, 1)).unwrap();
    seal_block(&mut bad[head_length..head_length + block], &identity);
    assert_eq!(error_of(bad.clone()), Error::Damaged(3));
    bad[head_length + end] ^= 1;
    seal_block(&mut bad[head_length..head_length + block], &identity);
    assert_eq!(bad, good);
}

/// The example of section 4, bytes written there.
#[test]
fn the_example_of_the_text() {
    let text = include_str!("../../BITSTREAM.md");
    let hex = |from: &str| {
        let line = text.lines().find(|line| line.starts_with(from)).unwrap();
        let quoted = line.rsplit('`').nth(1).unwrap().replace(' ', "");
        let digits = quoted.as_bytes().chunks(2);
        let byte = |two: &[u8]| u8::from_str_radix(std::str::from_utf8(two).unwrap(), 16).unwrap();
        digits.map(byte).collect::<Vec<u8>>()
    };
    let head = hex("| payload of HEAD, `total` = 48000");
    assert_eq!(identity(&head).unwrap(), hex("| H |"));
    let unit = [hex("| the UNIT with one empty AUDIO block"), hex("| `check` |")].concat();
    let written = [b"OPY1".to_vec(), block(1, &head), unit.clone()].concat();
    assert_eq!(decode(&written), Ok(vec![vec![0; 48_000]]));
    assert_eq!(unit[2..8], hex("| `index`, `start`, `count`, `step_phase` of the first unit |"));
    assert_eq!(unit[8..10], hex("| `fields_check` |"));
}

/// PL-1: refused before any memory is reserved.
#[test]
fn limits_are_checked() {
    let head = head_of(&file(&head_payload(0, 960_000, 64, 1 << 40, 255), &[]));
    let refused = |limits: &Limits| Decoder::new(&head, limits).err();
    let of = |limit| Some(Error::LimitExceeded(limit));
    let default = any_level;
    assert_eq!(refused(&default()), of(Limit::UnitSamples));
    assert_eq!(refused(&Limits { elements: 254, ..default() }), of(Limit::Elements));
    assert_eq!(refused(&Limits { sample_rate: 44_100, ..default() }), of(Limit::SampleRate));
    assert_eq!(refused(&Limits { unit_size: 48_000, ..default() }), of(Limit::UnitSize));
    // One element of the same stream fits.
    assert!(Decoder::for_elements(&head, &default(), &[3]).is_ok());
    assert_eq!(
        Decoder::for_elements(&head, &default(), &[255]).err(),
        Some(Error::InvalidElement(255))
    );

    let filters = Reader::open(&vector("filters")).unwrap().head().clone();
    let limits = Limits { taps: 16, ..default() };
    assert_eq!(Decoder::new(&filters, &limits).err(), of(Limit::Taps));
    assert_eq!(filters.level, 1);
    assert!(Decoder::new(&filters, &Limits { level: 1, ..default() }).is_ok());
    let limits = Limits { level: 0, ..default() };
    assert_eq!(Decoder::new(&filters, &limits).err(), of(Limit::Level));
    // Section 10: a stream without a level is refused unless the caller says so.
    assert!(Decoder::new(&filters, &Limits::default()).is_ok());
    let refused = Decoder::for_elements(&head, &Limits::default(), &[3]).err();
    assert_eq!(refused, of(Limit::Level));
}
