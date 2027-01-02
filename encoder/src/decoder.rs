// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright 2026 The OPY format authors

//! Reads back what the encoder writes. It checks every unit before it is
//! written, and serves the tests. It is not the reference decoder: it keeps the
//! whole result in memory. To check samples it reads only the audio, and of the
//! other blocks only the place and number; [`read_scene`] reads the metadata.
//! It does not verify that a stream keeps within the level it claims.

use crate::block::{self, Budget, Limit, Reader, StreamError, UnitChecks, MAX_METADATA_BYTES};
use crate::cross::{self, References};
use crate::element::{self, Layout};
use crate::header::Header;
use crate::motion::{self, Record};
use crate::programme::Programme;
use crate::scene::{SourceData, MAX_UNITS};
use crate::steps::STEP_SIZE;
use crate::units::Place;

/// Most samples in one unit, over all elements: that of the reference decoder,
/// 256 MB (PL-1).
pub const MAX_UNIT_SAMPLES: u64 = 1 << 26;
/// Most samples in a file given to [`decode_file`], over all elements: it
/// keeps them all, 1 GB.
pub const MAX_FILE_SAMPLES: u64 = 1 << 28;

/// Where a stream ends at the latest (section 4).
const MAX_TOTAL: u64 = 1 << 40;

struct Known<'a> {
    kind: u64,
    payload: &'a [u8],
    /// Bytes of the whole block.
    size: u64,
}

/// The next block of one of the `known` types, those allowed here. Unknown and
/// reserved even types are skipped. Unknown odd types, and known types that are
/// not allowed here, are an error (PL-4).
fn next_known<'a>(
    reader: &mut Reader<'a>,
    known: &[u64],
) -> Result<Option<Known<'a>>, StreamError> {
    let mut left = reader.rest().len();
    while let Some((kind, payload)) = reader.block()? {
        let size = left - reader.rest().len();
        left -= size;
        if known.contains(&kind) {
            return Ok(Some(Known {
                kind,
                payload,
                size: size as u64,
            }));
        }
        let even_known = [
            block::PROGRAMME,
            block::MOTION,
            block::CURVES,
            block::SOURCE,
            block::DIGEST,
            block::GAINS,
        ];
        if kind % 2 == 1 || even_known.contains(&kind) {
            return Err(StreamError::Invalid("unknown or misplaced block"));
        }
    }
    Ok(None)
}

/// Refuses `length` samples of every element if that is more than `most`.
fn check_size(header: &Header, length: u64, most: u64, limit: Limit) -> Result<(), StreamError> {
    match (header.elements() as u64).checked_mul(length) {
        Some(samples) if samples <= most => Ok(()),
        _ => Err(StreamError::LimitExceeded(limit)),
    }
}

/// Reads the fields at the start of the payload of a UNIT block (section 4): its
/// place, and the step phase.
fn unit_fields(
    header: &Header,
    checks: UnitChecks,
    reader: &mut Reader,
) -> Result<(Place, usize), StreamError> {
    let payload = reader.rest();
    let index = reader.uv()?;
    let start = reader.uv()?;
    let count = reader.uv()?;
    let phase = reader.uv()?;
    let fields = &payload[..payload.len() - reader.rest().len()];
    if reader.fields_check()? != checks.of_fields(fields) {
        return Err(StreamError::Invalid("wrong check of the fields of a unit"));
    }
    let long = !(1..=header.unit_size as u64).contains(&count);
    if long || start >= MAX_TOTAL || start + count > MAX_TOTAL || phase >= STEP_SIZE as u64 {
        return Err(StreamError::Invalid("value out of range"));
    }
    let place = Place {
        index,
        start,
        count: count as usize,
    };
    Ok((place, phase as usize))
}

/// Goes through the blocks of a unit, and checks their place and number. Each
/// AUDIO block gives `audio` its element and the coded data; each block after the
/// last of them goes to `other`. Returns whether there is a block that needs a
/// PROGRAMME.
fn walk_unit<'a>(
    header: &Header,
    mut reader: Reader<'a>,
    mut audio: impl FnMut(usize, &'a [u8]) -> Result<(), StreamError>,
    mut other: impl FnMut(u64, &'a [u8]) -> Result<(), StreamError>,
) -> Result<bool, StreamError> {
    let mut seen = vec![false; header.elements()];
    let mut missing = header.elements();
    let (mut motion, mut curves, mut source) = (false, false, false);
    let (mut digest, mut gains) = (false, false);
    let known = [
        block::AUDIO,
        block::MOTION,
        block::CURVES,
        block::SOURCE,
        block::DIGEST,
        block::GAINS,
    ];
    while let Some(Known { kind, payload, .. }) = next_known(&mut reader, &known)? {
        if kind != block::AUDIO {
            // The metadata comes after the audio of every element.
            if missing > 0 {
                return Err(StreamError::Invalid("block before the last audio"));
            }
            match kind {
                block::MOTION if !motion => motion = true,
                block::CURVES if motion && !curves => curves = true,
                block::SOURCE => source = true,
                block::DIGEST if !digest => digest = true,
                block::GAINS if !gains => gains = true,
                _ => return Err(StreamError::Invalid("misplaced block")),
            }
            other(kind, payload)?;
            continue;
        }
        let mut reader = Reader::new(payload);
        let element = reader.uv_within(0, header.elements() as u64 - 1)? as usize;
        if std::mem::replace(&mut seen[element], true) {
            return Err(StreamError::Invalid("element given twice"));
        }
        missing -= 1;
        audio(element, reader.rest())?;
    }
    if missing > 0 {
        return Err(StreamError::Invalid("element missing"));
    }
    Ok(motion || source || gains)
}

/// Decodes the payload of the UNIT block that stands at this place, for the header
/// that these checks come from.
pub fn decode_unit(
    header: &Header,
    checks: UnitChecks,
    place: Place,
    payload: &[u8],
) -> Result<Vec<Vec<i32>>, StreamError> {
    let unit = unit(header, checks, payload)?;
    if unit.place != place {
        return Err(StreamError::Invalid("unit out of place"));
    }
    Ok(unit.samples)
}

struct Decoded {
    place: Place,
    samples: Vec<Vec<i32>>,
    needs_programme: bool,
}

fn unit(header: &Header, checks: UnitChecks, payload: &[u8]) -> Result<Decoded, StreamError> {
    // A header may come from the caller, without the check of `Header::read`.
    if header.cross_prediction && !cross::AVAILABLE {
        return Err(StreamError::CrossPredictionAbsent);
    }
    let mut reader = Reader::new(payload);
    let (place, phase) = unit_fields(header, checks, &mut reader)?;
    let length = place.count;
    check_size(header, length as u64, MAX_UNIT_SAMPLES, Limit::UnitSamples)?;
    let mut decoded: Vec<Option<Vec<i32>>> = vec![None; header.elements()];
    let mut order = vec![];
    let audio = |element: usize, data| {
        let layout = Layout {
            phase,
            block_size: header.block_size,
            filters: &header.filters,
        };
        let references = possible_references(header, element, &order, &decoded);
        let samples = element::decode(data, length, &references, layout)?;
        decoded[element] = Some(samples);
        order.push(element);
        Ok(())
    };
    let mut digest = None;
    let needs_programme = walk_unit(header, reader, audio, |kind, payload| {
        if kind == block::DIGEST {
            digest = Some(payload);
        }
        Ok(())
    })?;
    let samples = decoded
        .into_iter()
        .collect::<Option<Vec<_>>>()
        .ok_or(StreamError::Invalid("element missing"))?;
    if let Some(digest) = digest {
        check_digest(digest, &samples)?;
    }
    Ok(Decoded {
        place,
        samples,
        needs_programme,
    })
}

/// Compares the samples of a unit with its DIGEST (5.8).
fn check_digest(payload: &[u8], samples: &[Vec<i32>]) -> Result<(), StreamError> {
    let mut reader = Reader::new(payload);
    if reader.uv()? != 0 {
        return Ok(()); // a method of a later version
    }
    for samples in samples {
        if reader.bytes(4)? != block::digest_value(samples).to_le_bytes() {
            return Err(StreamError::Invalid("other samples than the digest tells"));
        }
    }
    Ok(())
}

fn possible_references<'a>(
    header: &Header,
    element: usize,
    order: &[usize],
    decoded: &'a [Option<Vec<i32>>],
) -> References<'a> {
    if !header.cross_prediction {
        return References::default();
    }
    let same_group = |&&other: &&usize| header.groups[other] == header.groups[element];
    References::new(
        order
            .iter()
            .filter(same_group)
            .filter_map(|&e| decoded[e].as_deref()),
    )
}

/// The signature and the header of a file, and the blocks that follow.
fn open(data: &[u8]) -> Result<(Header, UnitChecks, Reader<'_>), StreamError> {
    let mut reader = Reader::new(data);
    let signature = reader.bytes(4)?;
    if signature != block::SIGNATURE {
        // The last byte is the version, as a digit (section 2).
        let ours = signature[..3] == block::SIGNATURE[..3] && signature[3].is_ascii_digit();
        return Err(StreamError::Invalid(if ours {
            "unknown version"
        } else {
            "unknown signature"
        }));
    }
    let Some((block::HEAD, payload)) = reader.block()? else {
        return Err(StreamError::Invalid("no header"));
    };
    Ok((Header::read(payload)?, UnitChecks::of(payload)?, reader))
}

/// A block of a file after its header.
enum Found<'a> {
    Programme(&'a [u8]),
    Source(&'a [u8]),
    Unit(&'a [u8]),
}

/// Goes through the blocks after the header (section 2), and checks their place
/// and number, that of the units included. `found` gives the place of each unit and
/// whether it needs a PROGRAMME; what it says of the other blocks does not matter.
fn walk_file<'a>(
    header: &Header,
    mut reader: Reader<'a>,
    mut found: impl FnMut(Found<'a>) -> Result<Option<(Place, bool)>, StreamError>,
) -> Result<(), StreamError> {
    let (mut programme, mut needed) = (false, false);
    let (mut index, mut end) = (0, 0);
    loop {
        // PROGRAMME and SOURCE stand between HEAD and the first UNIT.
        let known: &[u64] = if index == 0 {
            &[block::PROGRAMME, block::SOURCE, block::UNIT]
        } else {
            &[block::UNIT]
        };
        let Some(Known {
            kind,
            payload,
            size,
        }) = next_known(&mut reader, known)?
        else {
            break;
        };
        match kind {
            block::UNIT => {
                let Some((place, needs_programme)) = found(Found::Unit(payload))? else {
                    continue;
                };
                if (place.index, place.start) != (index, end) {
                    return Err(StreamError::Invalid("unit out of place"));
                }
                (index, end) = (index + 1, place.end());
                if header.total != 0 && end > header.total {
                    return Err(StreamError::Invalid("too many samples"));
                }
                if header.largest_unit != 0 && size > header.largest_unit {
                    return Err(StreamError::Invalid("unit larger than stated"));
                }
                needed |= needs_programme;
                if needed && !programme {
                    return Err(StreamError::Invalid("metadata without a programme"));
                }
            }
            block::PROGRAMME if programme => {
                return Err(StreamError::Invalid("programme given twice"));
            }
            block::PROGRAMME => {
                programme = true;
                found(Found::Programme(payload))?;
            }
            _ => {
                found(Found::Source(payload))?;
                needed = true;
            }
        }
    }
    if index == 0 || header.total != 0 && end != header.total {
        return Err(StreamError::Invalid("truncated"));
    }
    Ok(())
}

/// How much a file holds.
struct Extent {
    units: u64,
    /// Of each element.
    samples: u64,
}

/// Checks that all the blocks which the header announces are there, without
/// reading what they hold. The lengths in a header are only claims: this comes
/// before any memory whose size follows from them.
fn check_blocks(
    header: &Header,
    checks: UnitChecks,
    reader: Reader,
) -> Result<Extent, StreamError> {
    let mut extent = Extent {
        units: 0,
        samples: 0,
    };
    walk_file(header, reader, |found| {
        let Found::Unit(payload) = found else {
            return Ok(None);
        };
        let mut fields = Reader::new(payload);
        let (place, _) = unit_fields(header, checks, &mut fields)?;
        let length = place.count as u64;
        check_size(header, length, MAX_UNIT_SAMPLES, Limit::UnitSamples)?;
        let needs_programme = walk_unit(header, fields, |_, _| Ok(()), |_, _| Ok(()))?;
        extent.units += 1;
        extent.samples += length;
        Ok(Some((place, needs_programme)))
    })?;
    Ok(extent)
}

/// Decodes a whole file.
pub fn decode_file(data: &[u8]) -> Result<(Header, Vec<Vec<i32>>), StreamError> {
    decode_file_within(data, MAX_FILE_SAMPLES)
}

fn decode_file_within(data: &[u8], most: u64) -> Result<(Header, Vec<Vec<i32>>), StreamError> {
    let (header, checks, reader) = open(data)?;
    check_size(&header, header.total, most, Limit::FileSamples)?;
    let extent = check_blocks(&header, checks, reader)?;
    // The header may leave the length out.
    check_size(&header, extent.samples, most, Limit::FileSamples)?;
    let mut samples = vec![Vec::new(); header.elements()];
    for all in &mut samples {
        all.try_reserve_exact(extent.samples as usize)
            .map_err(|_| StreamError::OutOfMemory)?;
    }
    walk_file(&header, reader, |found| {
        let Found::Unit(payload) = found else {
            return Ok(None);
        };
        let unit = unit(&header, checks, payload)?;
        for (all, part) in samples.iter_mut().zip(unit.samples) {
            all.extend(part);
        }
        Ok(Some((unit.place, unit.needs_programme)))
    })?;
    Ok((header, samples))
}

/// The metadata of one unit.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct UnitMetadata<'a> {
    pub motion: Vec<Record>,
    pub data: Vec<SourceData<'a>>,
}

/// Reads the metadata of a whole file; `None` if it has no PROGRAMME. The
/// structure of sections 2 and 4 is checked, but the audio is not decoded.
/// Refuses more than [`MAX_UNITS`] units, and metadata that needs more than
/// [`MAX_METADATA_BYTES`].
pub fn read_scene(data: &[u8]) -> Result<Option<(Programme, Vec<UnitMetadata<'_>>)>, StreamError> {
    read_scene_within(data, Budget::new(MAX_METADATA_BYTES))
}

#[allow(clippy::type_complexity)]
fn read_scene_within(
    data: &[u8],
    mut budget: Budget,
) -> Result<Option<(Programme, Vec<UnitMetadata<'_>>)>, StreamError> {
    let (header, checks, reader) = open(data)?;
    let refused = StreamError::LimitExceeded(Limit::Units);
    if header.total.div_ceil(header.unit_size as u64) > MAX_UNITS {
        return Err(refused);
    }
    let count = check_blocks(&header, checks, reader)?.units;
    if count > MAX_UNITS {
        return Err(refused);
    }
    let mut programme: Option<Programme> = None;
    let mut preamble = vec![];
    let count = count as usize;
    budget.charge(count, size_of::<UnitMetadata>())?;
    let mut units = Vec::new();
    units
        .try_reserve_exact(count)
        .map_err(|_| StreamError::OutOfMemory)?;
    walk_file(&header, reader, |found| match found {
        Found::Programme(payload) => {
            programme = Some(Programme::read(payload, header.elements(), &mut budget)?);
            Ok(None)
        }
        Found::Source(payload) => {
            // It may stand before the programme.
            budget.charge(2, size_of::<&[u8]>())?;
            preamble
                .try_reserve(1)
                .map_err(|_| StreamError::OutOfMemory)?;
            preamble.push(payload);
            Ok(None)
        }
        Found::Unit(payload) => {
            let mut fields = Reader::new(payload);
            let (place, _) = unit_fields(&header, checks, &mut fields)?;
            let (start, length) = (place.start, place.count);
            let mut unit = UnitMetadata::default();
            let other = |kind, payload| {
                match (kind, &programme) {
                    (block::MOTION, Some(p)) => {
                        let elements = header.elements();
                        unit.motion =
                            motion::read(payload, elements, &p.grid, start, length, &mut budget)?;
                    }
                    (block::MOTION, None) => {
                        return Err(StreamError::Invalid("metadata without a programme"));
                    }
                    (block::SOURCE, None) => {
                        return Err(StreamError::Invalid("metadata without a programme"));
                    }
                    (block::SOURCE, Some(p)) => {
                        let read = SourceData::read(payload, start, length, p.sources.len())?;
                        // The list is at most twice as long as needed.
                        budget.charge(2, size_of::<SourceData>())?;
                        if unit.data.len() == unit.data.capacity() {
                            unit.data
                                .try_reserve_exact(unit.data.len().max(1))
                                .map_err(|_| StreamError::OutOfMemory)?;
                        }
                        unit.data.push(read);
                    }
                    _ => {}
                }
                Ok(())
            };
            let needs_programme = walk_unit(&header, fields, |_, _| Ok(()), other)?;
            units.push(unit);
            Ok(Some((place, needs_programme)))
        }
    })?;
    let sources = programme.as_ref().map_or(0, |p| p.sources.len());
    for payload in preamble {
        // At file level the delay is 0.
        SourceData::read(payload, 0, 1, sources)?;
    }
    Ok(programme.map(|programme| (programme, units)))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::block::{put_block, put_str, put_unit, put_uv, seal_blocks};
    use crate::encoder::{encode, Error, Settings};
    use crate::motion::{Flat, Values};
    use crate::programme::{Grid, Kind, SourceStream};
    use crate::scene::SceneWriter;
    use crate::source::MemorySource;
    use crate::units::Units;

    fn programme() -> Programme {
        let grid = Grid {
            position: [31, 31, 15],
            size: 31,
            gain: 1,
            scalar: 32,
        };
        let mut programme = Programme::new(grid, vec![Kind::Object.into()]);
        programme.sources = vec![SourceStream::new(String::new(), false, 0..1)];
        programme
    }

    /// A file of `units` units of one sample each, all with the same blocks
    /// after their audio. The audio is empty: it is not read.
    fn file(units: u64, blocks: &[(u64, &[u8])]) -> Vec<u8> {
        file_of(&programme(), units, blocks)
    }

    fn file_of(programme: &Programme, units: u64, blocks: &[(u64, &[u8])]) -> Vec<u8> {
        let header = Header {
            cross_prediction: false,
            sample_rate: 48_000,
            unit_size: 1,
            block_size: 64,
            total: units,
            largest_unit: 0,
            groups: vec![0],
            filters: vec![],
            level: 0,
        };
        let mut out = block::SIGNATURE.to_vec();
        put_block(&mut out, block::HEAD, &header.write());
        let checks = UnitChecks::of(&header.write()).unwrap();
        put_block(&mut out, block::PROGRAMME, &programme.write().unwrap());
        for index in 0..units.min(2000) {
            let mut unit = vec![];
            for value in [index, index, 1, 0] {
                put_uv(&mut unit, value);
            }
            let check = checks.of_fields(&unit);
            unit.extend(check.to_le_bytes());
            let fields = unit.len();
            put_block(&mut unit, block::AUDIO, &[0]);
            for &(kind, payload) in blocks {
                put_block(&mut unit, kind, payload);
            }
            seal_blocks(&mut unit[fields..], check);
            put_unit(&mut out, &unit, checks);
        }
        out
    }

    fn outcome(data: &[u8], bytes: u64) -> Result<usize, StreamError> {
        let read = read_scene_within(data, Budget::new(bytes))?;
        Ok(read.map_or(0, |(_, units)| units.len()))
    }

    const TOO_MUCH: Result<usize, StreamError> =
        Err(StreamError::LimitExceeded(Limit::MetadataBytes));

    #[test]
    fn memory_of_units_records_and_source_entries() {
        // One record of element 0: inactive, and no event.
        let motion: &[u8] = &[1, 0, 5, 3, 8, 0, 0, 0];
        let mut source = vec![0];
        put_str(&mut source, "t");
        put_uv(&mut source, 0);
        for blocks in [
            &[][..],
            &[(block::MOTION, motion)],
            &[(block::SOURCE, &source)],
        ] {
            let data = file(1000, blocks);
            assert_eq!(outcome(&data, 1 << 20), Ok(1000));
            let units = 1000 * size_of::<UnitMetadata>() as u64;
            assert_eq!(outcome(&data, units - 1), TOO_MUCH);
            let more = if blocks.is_empty() {
                Ok(1000)
            } else {
                TOO_MUCH
            };
            assert_eq!(outcome(&data, units + 1000), more);
        }
    }

    #[test]
    fn memory_of_the_programme() {
        let mut long = programme();
        long.sources[0].format = "a".repeat(1 << 16);
        let data = file_of(&long, 1, &[]);
        assert_eq!(outcome(&data, 1 << 10), TOO_MUCH);
        assert_eq!(outcome(&data, 1 << 17), Ok(1));
    }

    #[test]
    fn too_many_units() {
        let refused = Err(StreamError::LimitExceeded(Limit::Units));
        assert_eq!(outcome(&file(MAX_UNITS + 1, &[]), u64::MAX), refused);
    }

    /// Whether the header says how long the stream is or not.
    #[test]
    fn too_many_samples() {
        let data = file(1000, &[]);
        let mut open = Header::read(Reader::new(&data[4..]).block().unwrap().unwrap().1).unwrap();
        open.total = 0;
        let mut unstated = block::SIGNATURE.to_vec();
        put_block(&mut unstated, block::HEAD, &open.write());
        let mut stated = data[..4].to_vec();
        open.total = 1000;
        put_block(&mut stated, block::HEAD, &open.write());
        unstated.extend(&data[stated.len()..]);
        for data in [data, unstated] {
            assert!(decode_file_within(&data, 1000).is_ok());
            assert_eq!(
                decode_file_within(&data, 999).unwrap_err(),
                StreamError::LimitExceeded(Limit::FileSamples)
            );
        }
    }

    /// The least budget that writes a scene also reads it.
    #[test]
    fn what_is_written_is_read() {
        let written = |bytes| -> Result<Vec<u8>, Error> {
            let budget = Budget::new(bytes);
            let mut named = programme();
            named.sources[0].format = "a".repeat(100);
            let mut writer = SceneWriter::within(budget, named, 48_000, Units::new(100, 1000))?;
            for at in 0..500 {
                let mut values = Values::default();
                values.set(Flat::Active, at % 2);
                writer.state(0, at, 0, values)?;
                writer.data(0, "t", at, &[])?;
            }
            let scene = writer.finish()?;
            let mut source = MemorySource {
                sample_rate: 48_000,
                samples: vec![vec![0; 1000]],
            };
            let settings = Settings {
                unit_size: Some(100),
                ..Settings::default()
            };
            let mut out = vec![];
            encode(&mut source, Some(&scene), &mut out, &settings)?;
            Ok(out)
        };
        let (mut refused, mut accepted) = (0, 1 << 30);
        while accepted - refused > 1 {
            let middle = (refused + accepted) / 2;
            match written(middle) {
                Ok(_) => accepted = middle,
                Err(_) => refused = middle,
            }
        }
        assert_eq!(outcome(&written(accepted).unwrap(), accepted), Ok(10));
    }
}
