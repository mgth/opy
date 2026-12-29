// SPDX-License-Identifier: Apache-2.0
// Copyright 2026 The OPY format authors

//! Helpers shared by the tests.
#![allow(dead_code)]

pub mod dump;
pub mod writer;

use opy_decoder::{
    crc16, crc16_from, crc32, BlockType, Blocks, Decoder, Error, Head, Limits, Reader,
};

/// Samples by element.
pub type Samples = Vec<Vec<i32>>;

/// The hash that `vectors/v1/README.md` gives for its four files.
pub const VECTOR_HASH: u64 = 0x3b59_4d83_3d77_289a;
/// Without and with prediction between elements.
pub const PLAIN: [&str; 2] = ["plain", "filters"];
pub const CROSS: [&str; 2] = ["cross", "cross-filters"];

pub fn vector(name: &str) -> Vec<u8> {
    let path = format!("{}/../vectors/v1/{name}.opy", env!("CARGO_MANIFEST_DIR"));
    std::fs::read(path).unwrap()
}

/// The vectors that this build can decode.
pub fn playable() -> Vec<&'static str> {
    let cross = if cfg!(feature = "cross-prediction") { &CROSS[..] } else { &[] };
    [&PLAIN[..], cross].concat()
}

/// Most test streams claim no level.
pub fn any_level() -> Limits {
    Limits { without_level: true, ..Limits::default() }
}

pub fn decode_with(file: &[u8], limits: &Limits) -> Result<Samples, Error> {
    let mut reader = Reader::open(file)?;
    let mut decoder = Decoder::new(reader.head(), limits)?;
    let mut samples = vec![Vec::new(); reader.head().elements()];
    while let Some(unit) = reader.next_unit()? {
        let decoded = decoder.decode(&unit)?;
        for (element, samples) in samples.iter_mut().enumerate() {
            samples.extend_from_slice(decoded.samples(element).unwrap());
        }
    }
    Ok(samples)
}

pub fn decode(file: &[u8]) -> Result<Samples, Error> {
    decode_with(file, &any_level())
}

pub fn fnv1a(samples: &Samples) -> u64 {
    dump::hash(samples.iter().flatten().flat_map(|sample| sample.to_le_bytes()))
}

pub fn put_uv(out: &mut Vec<u8>, mut value: u64) {
    while value > 0x7F {
        out.push(value as u8 | 0x80);
        value >>= 7;
    }
    out.push(value as u8);
}

pub fn uvs(values: &[u64]) -> Vec<u8> {
    let mut out = Vec::new();
    values.iter().for_each(|&value| put_uv(&mut out, value));
    out
}

/// A block of a file. Inside a unit its check becomes that of the unit when
/// [`seal`] writes those of the unit.
pub fn block(code: u64, payload: &[u8]) -> Vec<u8> {
    let mut out = uvs(&[code, payload.len() as u64]);
    out.extend_from_slice(payload);
    let check = crc16(&out);
    out.extend(check.to_le_bytes());
    out
}

/// The same with the check of a UNIT, that of an empty H until [`file`] puts the
/// unit after a HEAD.
fn unit_block(payload: &[u8]) -> Vec<u8> {
    let mut out = uvs(&[3, payload.len() as u64]);
    out.extend_from_slice(payload);
    let check = crc32(&out);
    out.extend(check.to_le_bytes());
    out
}

/// A HEAD payload: version, `tools`, then the other fields. Neither the size of the
/// units nor a level is stated.
pub fn head_payload(tools: u64, unit: u64, block: u64, total: u64, elements: u64) -> Vec<u8> {
    let mut fields = vec![1, tools, 48_000, 24, unit, block, 160, total, 0, elements];
    fields.extend((0..elements).map(|_| 0));
    fields.push(0);
    uvs(&fields)
}

pub fn audio(element: u64, data: &[u8]) -> Vec<u8> {
    let mut payload = uvs(&[element]);
    payload.extend_from_slice(data);
    block(5, &payload)
}

/// A DIGEST block (5.8) with the values of these samples, by element.
pub fn digest(samples: &[Vec<i32>]) -> Vec<u8> {
    let value = |samples: &Vec<i32>| {
        let bytes: Vec<u8> = samples.iter().flat_map(|sample| sample.to_le_bytes()).collect();
        crc32(&bytes).to_le_bytes()
    };
    block(14, &[&[0][..], &samples.iter().flat_map(value).collect::<Vec<_>>()].concat())
}

/// Its checks are those of an empty H until [`file`] puts the unit after a
/// HEAD.
pub fn unit(index: u64, start: u64, count: u64, phase: u64, blocks: &[Vec<u8>]) -> Vec<u8> {
    let mut payload = uvs(&[index, start, count, phase]);
    let check = crc16(&payload);
    payload.extend(check.to_le_bytes());
    let mut blocks = blocks.concat();
    seal_inside(&mut blocks, &[0xFFFF], check);
    payload.extend(blocks);
    unit_block(&payload)
}

/// H of section 3, taken apart from the decoder: the payload of HEAD without its
/// eighth and ninth fields. `None` if it has no such fields.
pub fn identity(head: &[u8]) -> Option<Vec<u8>> {
    // The version, on one byte, ends a field like the others while it is below 128.
    let mut ends = (0..head.len()).filter(|&i| head[i] < 0x80).map(|i| i + 1);
    let before = ends.nth(6)?;
    ends.next()?;
    let after = ends.next()?;
    Some([&head[..before], &head[after..]].concat())
}

/// Where a `uv` ends that starts at `at`, and its value.
pub fn uv_at(data: &[u8], at: usize) -> Option<(usize, u64)> {
    let length = data[at..].iter().position(|&byte| byte < 0x80)? + 1;
    let value = |sum, (i, byte): (usize, &u8)| sum | u64::from(byte & 0x7F) << (7 * i);
    let digits = data[at..at + length].iter().take(9).enumerate();
    Some((at + length, digits.fold(0, value)))
}

/// Where the first four fields of a UNIT block start and end, and the block.
pub fn unit_fields(unit: &[u8]) -> Option<(usize, usize, usize)> {
    let (at, _) = uv_at(unit, 0)?;
    let (start, length) = uv_at(unit, at)?;
    let mut end = start;
    for _ in 0..4 {
        end = uv_at(unit, end)?.0;
    }
    let block = start + length as usize + 4;
    (end + 2 <= block - 4 && block <= unit.len()).then_some((start, end, block))
}

/// Writes both checks of the UNIT block at the start of `unit`, for this H, and
/// those of its blocks. A block whose check is wrong keeps it.
pub fn seal(unit: &mut [u8], identity: &[u8]) {
    let (start, end, block) = unit_fields(unit).unwrap();
    let before = u16::from_le_bytes([unit[end], unit[end + 1]]);
    let check = crc16_from(crc16(identity), &unit[start..end]);
    unit[end..end + 2].copy_from_slice(&check.to_le_bytes());
    seal_inside(&mut unit[end + 2..block - 4], &[0xFFFF, before], check);
    seal_block(&mut unit[..block], identity);
}

/// Makes the checks of `blocks` start from `check`, if they are right from one of
/// the values in `before`.
pub fn seal_inside(mut blocks: &mut [u8], before: &[u16], check: u16) {
    while let Some(end) = block_end(blocks) {
        let (block, rest) = core::mem::take(&mut blocks).split_at_mut(end + 2);
        let (checked, written) = block.split_at_mut(end);
        if before.iter().any(|&start| *written == crc16_from(start, checked).to_le_bytes()) {
            written.copy_from_slice(&crc16_from(check, checked).to_le_bytes());
        }
        blocks = rest;
    }
}

/// Where the check starts of the block at the start of `data`, if all of it is there.
fn block_end(data: &[u8]) -> Option<usize> {
    let (at, _) = uv_at(data, 0)?;
    let (from, length) = uv_at(data, at)?;
    let end = from.checked_add(usize::try_from(length).ok()?)?;
    (end.checked_add(2)? <= data.len()).then_some(end)
}

/// The same for `check` alone.
pub fn seal_block(unit: &mut [u8], identity: &[u8]) {
    let (checked, check) = unit.split_at_mut(unit.len() - 4);
    check.copy_from_slice(&crc32(&[identity, checked].concat()).to_le_bytes());
}

/// Each of `blocks` is one block, or bytes that are none. The units are sealed;
/// one whose fields are not all there gets its `check` only.
pub fn file(head: &[u8], blocks: &[Vec<u8>]) -> Vec<u8> {
    let identity = identity(head);
    let mut out = [b"OPY1".to_vec(), block(1, head)].concat();
    for block in blocks {
        let mut block = block.clone();
        let is_unit = block.len() > 4 && block[0] == 3 && {
            let (checked, check) = block.split_at(block.len() - 4);
            check == crc32(checked).to_le_bytes()
        };
        if let (true, Some(identity)) = (is_unit, &identity) {
            let fields_right = unit_fields(&block).is_some_and(|(start, end, _)| {
                block[end..end + 2] == crc16(&block[start..end]).to_le_bytes()
            });
            if fields_right {
                seal(&mut block, identity);
            } else {
                seal_block(&mut block, identity);
            }
        }
        out.extend(block);
    }
    out
}

/// A UNIT block with any payload.
pub fn raw_unit(payload: &[u8]) -> Vec<u8> {
    unit_block(payload)
}

/// A file taken apart, to be put together again with changes and right checks.
pub struct Parts {
    pub head: Vec<u8>,
    pub units: Vec<UnitParts>,
}

pub struct UnitParts {
    pub index: u64,
    pub start: u64,
    pub count: u64,
    pub phase: u64,
    /// Element and coded data, in decoding order.
    pub audio: Vec<(u64, Vec<u8>)>,
}

impl Parts {
    pub fn of(file: &[u8]) -> Parts {
        let head_block = Blocks::new(&file[4..]).next_block().unwrap().unwrap();
        let mut reader = Reader::open(file).unwrap();
        let mut units = Vec::new();
        while let Some(unit) = reader.next_unit().unwrap() {
            let mut audio = Vec::new();
            let mut blocks = unit.blocks();
            while let Some(block) = blocks.next_block().unwrap() {
                assert_eq!(block.kind, BlockType::Audio);
                assert!(block.payload[0] < 128);
                audio.push((u64::from(block.payload[0]), block.payload[1..].to_vec()));
            }
            units.push(UnitParts {
                index: unit.index,
                start: unit.start,
                count: unit.count as u64,
                phase: unit.step_phase as u64,
                audio,
            });
        }
        Parts { head: head_block.payload.to_vec(), units }
    }

    pub fn write(&self) -> Vec<u8> {
        let units: Vec<Vec<u8>> = self.units.iter().map(UnitParts::write).collect();
        file(&self.head, &units)
    }
}

impl UnitParts {
    pub fn write(&self) -> Vec<u8> {
        let blocks: Vec<Vec<u8>> = self.audio.iter().map(|(e, data)| audio(*e, data)).collect();
        unit(self.index, self.start, self.count, self.phase, &blocks)
    }
}

pub fn head_of(file: &[u8]) -> Head {
    Reader::open(file).unwrap().head().clone()
}

/// A small generator of test data (xorshift64*): the tests are repeatable.
pub struct Random(pub u64);

impl Random {
    pub fn next(&mut self) -> u64 {
        self.0 ^= self.0 >> 12;
        self.0 ^= self.0 << 25;
        self.0 ^= self.0 >> 27;
        self.0.wrapping_mul(0x2545_F491_4F6C_DD1D) >> 16
    }

    pub fn below(&mut self, bound: u64) -> u64 {
        self.next() % bound
    }

    pub fn pick(&mut self, values: &[u64]) -> u64 {
        values[self.below(values.len() as u64) as usize]
    }

    /// Coded data of an element whose two parts are any bytes.
    #[allow(dead_code)]
    pub fn sound(&mut self) -> Vec<u8> {
        [vec![40], self.bytes(40), self.bytes(40)].concat()
    }

    pub fn bytes(&mut self, count: u64) -> Vec<u8> {
        (0..count).map(|_| self.next() as u8).collect()
    }
}
