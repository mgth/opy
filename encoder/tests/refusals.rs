// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright 2026 The OPY format authors

//! What the check decoder refuses: blocks out of place, units that do not
//! exist, and streams too large for it. The files hold silence.

use opy_encoder::block::{
    put_block, put_unit, put_uv, seal_blocks, Limit, Reader, StreamError, UnitChecks, AUDIO,
    CURVES, HEAD, MOTION, PROGRAMME, SIGNATURE, SOURCE, UNIT,
};
use opy_encoder::cross;
use opy_encoder::decoder::{decode_file, decode_unit, read_scene, MAX_FILE_SAMPLES};
use opy_encoder::header::Header;
use opy_encoder::units::Place;

/// Reserved for GAINS, and a type that version 1 does not know: both skipped.
const SKIPPED: [u64; 2] = [12, 8];

fn header(elements: usize, unit_size: usize, total: u64) -> Header {
    Header {
        cross_prediction: false,
        sample_rate: 48_000,
        unit_size,
        block_size: 64,
        total,
        largest_unit: 0,
        groups: vec![0; elements],
        filters: vec![],
        level: 0,
    }
}

fn checks(header: &Header) -> UnitChecks {
    UnitChecks::of(&header.write()).unwrap()
}

/// The payload of a unit, with the check of its fields, which `unit` leaves out, and
/// those of its blocks. An empty one stays so.
fn sealed(checks: UnitChecks, payload: &[u8]) -> Vec<u8> {
    let mut fields = Reader::new(payload);
    if (0..4).any(|_| fields.uv().is_err()) {
        return payload.to_vec();
    }
    let (fields, blocks) = payload.split_at(payload.len() - fields.rest().len());
    let (check, mut blocks) = (checks.of_fields(fields), blocks.to_vec());
    seal_blocks(&mut blocks, check);
    [fields, &check.to_le_bytes(), &blocks].concat()
}

/// Decodes the payload of a unit of one sample, as the first one.
fn decode_first(header: &Header, payload: &[u8]) -> Result<Vec<Vec<i32>>, StreamError> {
    let place = Place {
        index: 0,
        start: 0,
        count: 1,
    };
    let checks = checks(header);
    decode_unit(header, checks, place, &sealed(checks, payload))
}

/// A file of the given header, then blocks of these types and payloads.
fn file(header: &Header, blocks: &[(u64, Vec<u8>)]) -> Vec<u8> {
    let mut file = SIGNATURE.to_vec();
    put_block(&mut file, HEAD, &header.write());
    let checks = checks(header);
    for (kind, payload) in blocks {
        if *kind == UNIT {
            put_unit(&mut file, &sealed(checks, payload), checks);
        } else {
            put_block(&mut file, *kind, payload);
        }
    }
    file
}

/// The payload of a silent unit of one sample. `AUDIO` stands for the next
/// element, whose data is empty; the other blocks are empty.
fn unit(index: u64, blocks: &[u64]) -> (u64, Vec<u8>) {
    let mut payload = vec![];
    for value in [index, index, 1, 0] {
        put_uv(&mut payload, value);
    }
    let mut element = 0;
    for &kind in blocks {
        if kind == AUDIO {
            put_block(&mut payload, AUDIO, &[element]);
            element += 1;
        } else {
            put_block(&mut payload, kind, &[]);
        }
    }
    (UNIT, payload)
}

fn empty(kind: u64) -> (u64, Vec<u8>) {
    (kind, vec![])
}

/// Two elements in two units of one sample.
fn decode(blocks: &[(u64, Vec<u8>)]) -> Result<Vec<Vec<i32>>, StreamError> {
    decode_file(&file(&header(2, 1, 2), blocks)).map(|(_, samples)| samples)
}

#[test]
fn allowed_layouts_are_accepted() {
    let silence = Ok(vec![vec![0; 2]; 2]);
    let plain = |index| unit(index, &[AUDIO, AUDIO]);
    assert_eq!(decode(&[plain(0), plain(1)]), silence);

    let [a, b] = SKIPPED;
    let full = |index| {
        unit(
            index,
            &[
                a, AUDIO, b, AUDIO, SOURCE, MOTION, SOURCE, CURVES, SOURCE, a, b,
            ],
        )
    };
    let blocks = [
        empty(a),
        empty(SOURCE),
        empty(PROGRAMME),
        empty(SOURCE),
        empty(b),
        full(0),
        empty(a),
        full(1),
        empty(b),
    ];
    assert_eq!(decode(&blocks), silence);
}

#[test]
fn misplaced_blocks_are_refused() {
    let plain = |index| unit(index, &[AUDIO, AUDIO]);
    let programme = || empty(PROGRAMME);

    // At file level: before the first unit, between units, after the last.
    for (before, between, after) in [
        (vec![PROGRAMME, PROGRAMME], vec![], vec![]),
        (vec![MOTION], vec![], vec![]),
        (vec![CURVES], vec![], vec![]),
        (vec![], vec![PROGRAMME], vec![]),
        (vec![], vec![SOURCE], vec![]),
        (vec![], vec![], vec![PROGRAMME]),
        (vec![], vec![], vec![SOURCE]),
        (vec![], vec![], vec![MOTION]),
        (vec![], vec![], vec![CURVES]),
    ] {
        let mut blocks: Vec<_> = before.iter().map(|&kind| empty(kind)).collect();
        blocks.push(plain(0));
        blocks.extend(between.iter().map(|&kind| empty(kind)));
        blocks.push(plain(1));
        blocks.extend(after.iter().map(|&kind| empty(kind)));
        assert!(
            matches!(decode(&blocks), Err(StreamError::Invalid(_))),
            "{before:?} {between:?} {after:?}"
        );
    }

    // Inside a unit.
    let header = header(2, 1, 1);
    for blocks in [
        &[AUDIO, AUDIO, PROGRAMME][..],
        &[SOURCE, AUDIO, AUDIO],
        &[AUDIO, SOURCE, AUDIO],
        &[AUDIO, MOTION, AUDIO],
        &[AUDIO, AUDIO, CURVES],
        &[AUDIO, AUDIO, CURVES, MOTION],
        &[AUDIO, AUDIO, MOTION, MOTION],
        &[AUDIO, AUDIO, MOTION, CURVES, CURVES],
        &[AUDIO, AUDIO, UNIT],
        &[AUDIO, AUDIO, HEAD],
    ] {
        let payload = unit(0, blocks).1;
        assert!(
            matches!(
                decode_first(&header, &payload),
                Err(StreamError::Invalid(_))
            ),
            "{blocks:?}"
        );
        assert!(
            decode_file(&file(&header, &[programme(), (UNIT, payload)])).is_err(),
            "{blocks:?}"
        );
    }

    // MOTION needs a PROGRAMME for its grids, and SOURCE for the sources.
    for kind in [MOTION, SOURCE] {
        let with = |index| unit(index, &[AUDIO, AUDIO, kind]);
        assert!(decode(&[with(0), plain(1)]).is_err());
        assert!(decode(&[plain(0), with(1)]).is_err());
        assert!(decode(&[programme(), plain(0), with(1)]).is_ok());
    }
    let source = || empty(SOURCE);
    assert!(decode(&[source(), plain(0), plain(1)]).is_err());
    for before in [[programme(), source()], [source(), programme()]] {
        assert!(decode(&[&before[..], &[plain(0), plain(1)]].concat()).is_ok());
    }
}

/// Fields of a unit: index, start, count, phase.
fn unit_at(fields: [u64; 4]) -> (u64, Vec<u8>) {
    let mut payload = vec![];
    fields.iter().for_each(|&field| put_uv(&mut payload, field));
    put_block(&mut payload, AUDIO, &[0]);
    (UNIT, payload)
}

#[test]
fn units_follow_each_other() {
    let read = |total, units: &[[u64; 4]]| {
        let units: Vec<_> = units.iter().copied().map(unit_at).collect();
        decode_file(&file(&header(1, 100, total), &units)).map(|(_, samples)| samples[0].len())
    };
    // Any length up to U, in a stream that says how long it is or not.
    let good = [[0, 0, 1, 0], [1, 1, 100, 0], [2, 101, 99, 0]];
    assert_eq!(read(200, &good), Ok(200));
    assert_eq!(read(0, &good), Ok(200));
    assert_eq!(read(0, &[]), Err(StreamError::Invalid("truncated")));
    for (total, units) in [
        (201, &good[..]),
        (199, &good),
        (200, &good[1..]),
        (0, &[[0, 1, 100, 0]]),
        (0, &[[1, 0, 100, 0]]),
        (0, &[[0, 0, 0, 0]]),
        (0, &[[0, 0, 101, 0]]),
        (0, &[[0, 0, 100, 0], [1, 101, 100, 0]]),
        (0, &[[0, 0, 100, 0], [1, 99, 100, 0]]),
        (0, &[[0, 0, 100, 0], [0, 100, 100, 0]]),
        (0, &[[0, 0, 100, 0], [1, (1 << 62) + 100, 100, 0]]),
        (0, &[[0, 1 << 40, 1, 0]]),
    ] {
        assert!(
            matches!(read(total, units), Err(StreamError::Invalid(_))),
            "{total} {units:?}"
        );
    }
}

#[test]
fn units_larger_than_stated_are_refused() {
    let (kind, payload) = unit(0, &[AUDIO]);
    let read = |largest_unit| {
        let mut header = header(1, 1, 1);
        header.largest_unit = largest_unit;
        decode_file(&file(&header, &[(kind, payload.clone())])).map(|_| ())
    };
    // Type, length, payload, the check of the fields and that of the unit.
    let size = 2 + payload.len() as u64 + 2 + 4;
    assert_eq!(read(0), Ok(()));
    assert_eq!(read(size), Ok(()));
    let refused = Err(StreamError::Invalid("unit larger than stated"));
    assert_eq!(read(size - 1), refused);
}

#[test]
fn the_fields_have_a_check_of_their_own() {
    let header = header(1, 1, 1);
    let checks = checks(&header);
    let mut payload = sealed(checks, &unit(0, &[AUDIO]).1);
    payload[4] ^= 1;
    let place = Place {
        index: 0,
        start: 0,
        count: 1,
    };
    assert!(matches!(
        decode_unit(&header, checks, place, &payload),
        Err(StreamError::Invalid(reason)) if reason.contains("fields")
    ));
}

/// Silence costs a few bytes per unit, so a small file may ask for any amount
/// of memory. It is refused before the units are looked at.
#[test]
fn streams_too_large_are_refused() {
    let file_limit = Err(StreamError::LimitExceeded(Limit::FileSamples));
    assert_eq!(
        decode_file(&file(&header(255, 960_000, 96_000_000), &[])).map(|_| ()),
        file_limit
    );
    assert_eq!(
        decode_file(&file(&header(1, 48_000, MAX_FILE_SAMPLES + 1), &[])).map(|_| ()),
        file_limit
    );
    assert_eq!(
        decode_file(&file(&header(255, 960_000, 1 << 40), &[])).map(|_| ()),
        file_limit
    );

    let unit_limit = Err(StreamError::LimitExceeded(Limit::UnitSamples));
    let large = header(255, 960_000, 960_000);
    let whole = unit_at([0, 0, 960_000, 0]);
    assert_eq!(
        decode_file(&file(&large, &[whole])).map(|(_, samples)| samples),
        unit_limit
    );
}

/// A header built by the caller does not get past the check of `Header::read`.
#[test]
fn a_unit_that_needs_cross_prediction_is_refused_without_it() {
    let mut flagged = header(2, 1, 1);
    flagged.cross_prediction = true;
    let payload = unit(0, &[AUDIO, AUDIO]).1;
    let expected = if cross::AVAILABLE {
        Ok(vec![vec![0]; 2])
    } else {
        Err(StreamError::CrossPredictionAbsent)
    };
    assert_eq!(decode_first(&flagged, &payload), expected);
}

/// Another version is told from another format (section 2), in the signature and in
/// the header.
#[test]
fn another_version_is_named_as_the_reason() {
    let silence = file(&header(1, 1, 1), &[unit(0, &[AUDIO])]);
    let read = |place: usize, byte: u8| {
        let mut changed = silence.clone();
        changed[place] = byte;
        let refusal = decode_file(&changed).unwrap_err();
        assert_eq!(read_scene(&changed).unwrap_err(), refusal);
        refusal
    };
    decode_file(&silence).unwrap();
    for digit in *b"029" {
        assert_eq!(read(3, digit), StreamError::Invalid("unknown version"));
    }
    for (place, byte) in [(3, b'F'), (3, 1), (0, b'X'), (2, b'1')] {
        assert_eq!(read(place, byte), StreamError::Invalid("unknown signature"));
    }

    // The first field of the header says it again.
    let mut fields = header(1, 1, 1).write();
    fields[0] = 2;
    let mut later = SIGNATURE.to_vec();
    put_block(&mut later, HEAD, &fields);
    let refusal = Some(StreamError::Invalid("unknown version"));
    assert_eq!(decode_file(&later).err(), refusal);
    assert_eq!(read_scene(&later).err(), refusal);
}
