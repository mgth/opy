// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright 2026 The OPY format authors

//! A player that goes on after damage (section 11). What it gives is exact or
//! silent, and has its place in time.

use std::ops::Range;

use crate::common::{unit_fields, uv_at, Random, Samples};
use crate::file::LIMITS;
use opy_decoder::{crc16, crc32_after, Decoder, Error, Head, Piece, Recovery, UnitFields};

struct Recovered {
    samples: Samples,
    lost: Vec<Vec<bool>>,
    damaged: bool,
}

/// The most samples of one file, over all elements. Damage may hide units from the
/// count that is made before decoding.
const MOST_SAMPLES: u64 = 1 << 20;

fn recover(file: &[u8]) -> Result<Recovered, Error> {
    let mut recovery = Recovery::open(file)?;
    let head = recovery.head().clone();
    let mut decoder = Decoder::new(&head, &LIMITS)?;
    let mut samples = vec![Vec::new(); head.elements()];
    let mut lost = vec![Vec::new(); head.elements()];
    while let Some(piece) = recovery.next_piece()? {
        let count = match &piece {
            Piece::Unit(unit) => unit.count as u64,
            Piece::Damaged(unit) => unit.count as u64,
            Piece::Missing { count, .. } => *count,
        };
        let end = (samples[0].len() as u64).saturating_add(count);
        if end.saturating_mul(samples.len() as u64) > MOST_SAMPLES {
            return Err(Error::OutOfMemory); // of this program
        }
        let decoded = match &piece {
            Piece::Unit(unit) => decoder.decode(unit)?,
            Piece::Damaged(unit) => {
                unit.curves(&head).ok();
                decoder.decode_damaged(unit)?
            }
            Piece::Missing { start, .. } => {
                assert_eq!(*start, samples[0].len() as u64, "a hole in time");
                samples.iter_mut().for_each(|samples| samples.resize(end as usize, 0));
                lost.iter_mut().for_each(|lost| lost.resize(end as usize, true));
                continue;
            }
        };
        assert_eq!(decoded.start, samples[0].len() as u64, "a hole in time");
        for (element, (samples, lost)) in samples.iter_mut().zip(&mut lost).enumerate() {
            samples.extend(decoded.samples(element).unwrap());
            lost.resize(samples.len(), decoded.is_lost(element));
        }
    }
    let end = samples[0].len() as u64;
    assert!(head.total == 0 || head.total == end, "another length");
    for (samples, lost) in samples.iter().zip(&lost) {
        assert!(samples.iter().zip(lost).all(|(&sample, &lost)| !lost || sample == 0));
    }
    Ok(Recovered { samples, lost, damaged: recovery.is_damaged() })
}

/// Any file.
pub fn check(file: &[u8]) {
    recover(file).ok();
}

/// Whether something starts here that is right only outside a unit: a block whose check
/// starts from 0xFFFF, or a UNIT with possible first fields or a right check.
fn starts_outside(data: &[u8], head: &Head) -> bool {
    let read = || {
        let (at, code) = uv_at(data, 0)?;
        let (payload, length) = uv_at(data, at)?;
        if code == 3 && UnitFields::parse(&data[payload..], head).is_ok() {
            return Some(true);
        }
        let end = payload.checked_add(usize::try_from(length).ok()?)?;
        let (block, check) = (data.get(..end)?, &data[end..]);
        Some(match code {
            3 => check.starts_with(&crc32_after(head.unit_checks.crc32, block).to_le_bytes()),
            _ => check.starts_with(&crc16(block).to_le_bytes()),
        })
    };
    read().unwrap_or(false)
}

/// A valid file, and what it gives; then with one byte changed inside a block of a
/// unit, which the check of that block always sees.
pub fn check_valid(file: &[u8], all: &Samples, cross_prediction: bool) {
    let whole = recover(file).unwrap();
    assert!(!whole.damaged && whole.samples == *all, "not the same without damage");

    let places = places(file);
    if places.is_empty() {
        return;
    }
    let mut random =
        Random(file.iter().fold(1, |sum, &byte| sum * 31 % 1_000_003 + u64::from(byte)));
    let place = &places[random.below(places.len() as u64) as usize];
    let at = place.payload + random.below((place.check - place.payload) as u64) as usize;
    check_damaged(file, all, cross_prediction, place, at, 1 + random.below(255) as u8);
}

/// A block inside a unit.
struct Place {
    code: u64,
    start: usize,
    payload: usize,
    check: usize,
    /// The samples of its unit.
    unit: Range<usize>,
}

/// The blocks that are not empty, in the units whose length is believed when they are
/// damaged.
fn places(file: &[u8]) -> Vec<Place> {
    let mut places = Vec::new();
    let (mut at, mut time) = (4, 0);
    while at < file.len() {
        let (next, code) = uv_at(file, at).unwrap();
        let (payload, length) = uv_at(file, next).unwrap();
        let end = payload + length as usize;
        if code == 3 {
            let (first, fields, _) = unit_fields(&file[at..]).unwrap();
            let (count_at, _) = uv_at(file, uv_at(file, at + first).unwrap().0).unwrap();
            let count = uv_at(file, count_at).unwrap().1 as usize;
            let mut inside = at + fields + 2;
            // Only then is the length of a damaged unit believed. If not, the player may
            // find other blocks, or a unit, inside what follows it.
            let after = file.get(end + 4..).unwrap();
            let believed = after.first().is_none_or(|&code| code == 3);
            while believed && inside < end {
                let (next, code) = uv_at(file, inside).unwrap();
                let (payload, length) = uv_at(file, next).unwrap();
                let check = payload + length as usize;
                if check > payload {
                    places.push(Place {
                        code,
                        start: inside,
                        payload,
                        check,
                        unit: time..time + count,
                    });
                }
                inside = check + 2;
            }
            time += count;
        }
        at = end + if code == 3 { 4 } else { 2 };
    }
    places
}

/// Changes the byte `at`, in the payload of the block at `place`.
fn check_damaged(
    file: &[u8],
    all: &Samples,
    cross_prediction: bool,
    place: &Place,
    at: usize,
    change: u8,
) {
    let mut damaged = file.to_vec();
    damaged[at] ^= change;
    let found = recover(&damaged).unwrap();
    assert!(found.damaged);
    let mut silent = 0;
    for ((found, lost), all) in found.samples.iter().zip(&found.lost).zip(all) {
        assert_eq!(found.len(), all.len());
        for (t, ((found, &lost), all)) in found.iter().zip(lost).zip(all).enumerate() {
            assert!(if lost { place.unit.contains(&t) } else { found == all }, "sample {t}");
        }
        silent += usize::from(lost.contains(&true));
    }
    // Then the good blocks before this one seem to end the unit, and no inner check sees
    // the damage.
    if starts_outside(&damaged[place.start + 4..], Recovery::open(file).unwrap().head()) {
        assert_eq!(silent, all.len(), "the whole unit is lost");
        return;
    }
    match place.code {
        5 if cross_prediction => assert!(silent > 0),
        5 => assert_eq!(silent, 1, "one sound was damaged"),
        _ => assert_eq!(silent, 0, "no sound was damaged"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// One of its blocks looks, 4 bytes after its start, like a block outside a unit.
    #[test]
    fn every_block_is_damaged_in_turn() {
        let name = "/../vectors/v1/damaged/source-damaged-unseen.opy";
        let mut file = std::fs::read(format!("{}{name}", env!("CARGO_MANIFEST_DIR"))).unwrap();
        let source = places(&file).into_iter().find(|place| place.code == 10).unwrap();
        file[source.check - 1] ^= 0x10; // as it was before the damage
        let all = recover(&file).unwrap().samples;
        for place in places(&file) {
            check_damaged(&file, &all, false, &place, place.check - 1, 0x10);
        }
    }
}
