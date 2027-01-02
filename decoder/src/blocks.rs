// SPDX-License-Identifier: Apache-2.0
// Copyright 2026 The OPY format authors

//! Sections 1 and 2: integers of variable length, blocks and their check.

use crate::{Error, Head, UnitChecks};

const CRC_TABLE: [u16; 256] = {
    let mut table = [0u16; 256];
    let mut byte = 0;
    while byte < 256 {
        let mut crc = (byte as u16) << 8;
        let mut bit = 0;
        while bit < 8 {
            crc = if crc & 0x8000 != 0 { (crc << 1) ^ 0x1021 } else { crc << 1 };
            bit += 1;
        }
        table[byte] = crc;
        byte += 1;
    }
    table
};

/// Where the check of a block starts that is not inside a unit. Inside, it is the
/// `fields_check` of the unit (section 2).
const OUTSIDE: u16 = 0xFFFF;

/// `crc16` of section 1 (CRC-16/IBM-3740). It detects damage, not tampering.
pub fn crc16(data: &[u8]) -> u16 {
    crc16_from(OUTSIDE, data)
}

/// `crc16 from` of section 1: the same with another initial value.
pub fn crc16_from(initial: u16, data: &[u8]) -> u16 {
    data.iter()
        .fold(initial, |crc, &byte| (crc << 8) ^ CRC_TABLE[usize::from((crc >> 8) as u8 ^ byte)])
}

const CRC32_TABLE: [u32; 256] = {
    let mut table = [0u32; 256];
    let mut byte = 0;
    while byte < 256 {
        let mut crc = byte as u32;
        let mut bit = 0;
        while bit < 8 {
            crc = if crc & 1 != 0 { (crc >> 1) ^ 0xEDB8_8320 } else { crc >> 1 };
            bit += 1;
        }
        table[byte] = crc;
        byte += 1;
    }
    table
};

/// `crc32` of section 1 (IEEE 802.3). It detects damage, not tampering.
pub fn crc32(data: &[u8]) -> u32 {
    crc32_after(0, data)
}

/// The `crc32` of some bytes followed by `data`, from that of the first ones.
pub fn crc32_after(before: u32, data: &[u8]) -> u32 {
    !data.iter().fold(!before, |crc, &byte| (crc >> 8) ^ CRC32_TABLE[usize::from(crc as u8 ^ byte)])
}

/// The `crc32` of numbers of 32 bits, little-endian.
pub(crate) fn crc32_of_words(words: &[i32]) -> u32 {
    let [first, second, third, last] = &CRC32_OF_WORDS;
    !words.iter().fold(!0, |crc, &word| {
        let [a, b, c, d] = (crc ^ word as u32).to_le_bytes().map(usize::from);
        first[a] ^ second[b] ^ third[c] ^ last[d]
    })
}

/// What each byte of a word does to the crc32, once the whole word is read: the four at
/// once are faster than one after the other, and every sample is read.
const CRC32_OF_WORDS: [[u32; 256]; 4] = {
    let mut tables = [CRC32_TABLE; 4];
    let mut place = 3;
    while place > 0 {
        place -= 1;
        let mut byte = 0;
        while byte < 256 {
            let crc = tables[place + 1][byte];
            tables[place][byte] = (crc >> 8) ^ CRC32_TABLE[(crc & 0xFF) as usize];
            byte += 1;
        }
    }
    tables
};

/// Reads the fields of a structure, in order.
#[derive(Debug, Clone)]
pub(crate) struct Fields<'a> {
    rest: &'a [u8],
}

impl<'a> Fields<'a> {
    pub fn new(data: &'a [u8]) -> Self {
        Fields { rest: data }
    }

    /// What has not been read yet.
    pub fn rest(&self) -> &'a [u8] {
        self.rest
    }

    pub fn bytes(&mut self, count: u64) -> Result<&'a [u8], Error> {
        let count = usize::try_from(count).map_err(|_| Error::Truncated)?;
        let (taken, rest) = self.rest.split_at_checked(count).ok_or(Error::Truncated)?;
        self.rest = rest;
        Ok(taken)
    }

    pub fn u8(&mut self) -> Result<u8, Error> {
        let (&byte, rest) = self.rest.split_first().ok_or(Error::Truncated)?;
        self.rest = rest;
        Ok(byte)
    }

    pub fn u16(&mut self) -> Result<u16, Error> {
        Ok(u16::from_le_bytes([self.u8()?, self.u8()?]))
    }

    pub fn u32(&mut self) -> Result<u32, Error> {
        Ok(u32::from(self.u16()?) | u32::from(self.u16()?) << 16)
    }

    /// Nine groups of seven bits: the value is below 2^63.
    pub fn uv(&mut self) -> Result<u64, Error> {
        let mut value = 0;
        for group in 0..9 {
            let byte = self.u8()?;
            value |= u64::from(byte & 0x7F) << (7 * group);
            if byte & 0x80 == 0 {
                return Ok(value);
            }
        }
        Err(Error::IntegerTooLong)
    }

    /// The signed value of a `uv` read as `sv`.
    pub fn signed(written: u64) -> i64 {
        (written >> 1) as i64 ^ -((written & 1) as i64)
    }

    pub fn sv(&mut self) -> Result<i64, Error> {
        self.uv().map(Self::signed)
    }

    pub fn str(&mut self) -> Result<&'a str, Error> {
        let length = self.uv()?;
        core::str::from_utf8(self.bytes(length)?).map_err(|_| Error::InvalidText)
    }

    /// The fields of a structure preceded by its length in bytes.
    pub fn sized(&mut self) -> Result<Fields<'a>, Error> {
        let length = self.uv()?;
        self.bytes(length).map(Fields::new)
    }

    /// An element index, below `count`.
    pub fn element(&mut self, count: usize) -> Result<usize, Error> {
        match self.uv()? {
            element if element < count as u64 => Ok(element as usize),
            element => Err(Error::InvalidElement(element)),
        }
    }

    /// 0 or 1; `error` for any other value.
    pub fn flag(&mut self, error: Error) -> Result<bool, Error> {
        match self.uv()? {
            0 => Ok(false),
            1 => Ok(true),
            _ => Err(error),
        }
    }

    /// A value in the fixed point of 7.3; `error` if it is out of bounds.
    pub fn fixed(&mut self, error: Error) -> Result<i64, Error> {
        match self.sv()? {
            value if value.unsigned_abs() < 1 << 31 => Ok(value),
            _ => Err(error),
        }
    }
}

/// The type of a UNIT block.
pub(crate) const UNIT: u64 = 3;

/// The block types of section 2 that this decoder knows.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[allow(missing_docs)]
pub enum BlockType {
    Head,
    Programme,
    Unit,
    Motion,
    Audio,
    Curves,
    Source,
    Digest,
    Gains,
    /// An unknown even type, or a reserved one: to be skipped.
    Skipped,
}

/// A block whose check is right.
#[derive(Debug, Clone, Copy)]
pub struct Block<'a> {
    /// The type as written.
    pub code: u64,
    /// The meaning of `code`.
    pub kind: BlockType,
    /// The payload.
    pub payload: &'a [u8],
    /// Bytes of the whole block.
    pub size: usize,
}

/// The parts of a block as its length gives them, not verified.
pub(crate) struct RawBlock<'a> {
    pub code: u64,
    pub payload: &'a [u8],
    /// All the bytes before `check`.
    checked: &'a [u8],
    check: u32,
    /// What follows the block.
    pub after: &'a [u8],
}

impl<'a> RawBlock<'a> {
    pub fn read(data: &'a [u8]) -> Result<Self, Error> {
        let mut fields = Fields::new(data);
        let code = fields.uv()?;
        let length = fields.uv()?;
        let payload = fields.bytes(length)?;
        let checked = &data[..data.len() - fields.rest().len()];
        let check = if code == UNIT { fields.u32()? } else { fields.u16()?.into() };
        Ok(RawBlock { code, payload, checked, check, after: fields.rest() })
    }

    fn check_size(&self) -> usize {
        if self.code == UNIT {
            4
        } else {
            2
        }
    }

    /// Whether the check is right for a block of the file, after HEAD.
    pub fn is_right(&self, unit_checks: UnitChecks) -> bool {
        self.is_right_in(OUTSIDE, Some(unit_checks))
    }

    /// The same inside a unit with this `fields_check`. A UNIT never is right there.
    pub fn is_right_inside(&self, fields_check: u16) -> bool {
        self.is_right_in(fields_check, None)
    }

    fn is_right_in(&self, start: u16, unit_checks: Option<UnitChecks>) -> bool {
        match (self.code, unit_checks) {
            (UNIT, Some(checks)) => self.check == crc32_after(checks.crc32, self.checked),
            (UNIT, None) => false,
            _ => self.check == u32::from(crc16_from(start, self.checked)),
        }
    }
}

/// Reads blocks one after the other, up to the end of the data.
///
/// The check of a UNIT depends on HEAD (section 2): units are read by
/// [`Blocks::after_head`]. For [`Blocks::new`] a UNIT is misplaced. That of a block
/// inside a unit depends on the unit: see [`Unit::blocks`](crate::Unit::blocks).
#[derive(Debug, Clone)]
pub struct Blocks<'a> {
    fields: Fields<'a>,
    /// Of HEAD, for the check of a UNIT.
    unit_checks: Option<UnitChecks>,
    /// Where the other checks start.
    start: u16,
}

impl<'a> Blocks<'a> {
    /// Reads blocks from `data`, which starts at the first byte of a block: those at
    /// the start of a file.
    pub fn new(data: &'a [u8]) -> Self {
        Self::inside(data, OUTSIDE)
    }

    /// The same for blocks inside a unit with this `fields_check`.
    pub(crate) fn inside(data: &'a [u8], fields_check: u16) -> Self {
        Blocks { fields: Fields::new(data), unit_checks: None, start: fields_check }
    }

    /// The same for blocks that come after HEAD in a file, or in what carries
    /// the stream.
    pub fn after_head(data: &'a [u8], head: &Head) -> Self {
        Blocks { unit_checks: Some(head.unit_checks), ..Self::new(data) }
    }

    /// What has not been read yet.
    pub(crate) fn rest(&self) -> &'a [u8] {
        self.fields.rest()
    }

    /// Splits off the next block, without verifying it. The position does not move.
    fn split(&self) -> Result<Option<RawBlock<'a>>, Error> {
        match self.fields.rest() {
            [] => Ok(None),
            data => RawBlock::read(data).map(Some),
        }
    }

    /// The type of the next block, which may be damaged.
    pub(crate) fn next_code(&self) -> Result<Option<u64>, Error> {
        let mut fields = self.fields.clone();
        if fields.rest().is_empty() {
            Ok(None)
        } else {
            fields.uv().map(Some)
        }
    }

    /// Passes a block without verifying it, and gives its type and payload.
    pub(crate) fn pass(&mut self) -> Result<Option<(u64, &'a [u8])>, Error> {
        let Some(raw) = self.split()? else { return Ok(None) };
        self.fields = Fields::new(raw.after);
        Ok(Some((raw.code, raw.payload)))
    }

    /// The next block, or `None` at the end. After an error, the position is
    /// unchanged and the same error comes again.
    pub fn next_block(&mut self) -> Result<Option<Block<'a>>, Error> {
        let Some(raw) = self.split()? else { return Ok(None) };
        let (code, payload) = (raw.code, raw.payload);
        if code == UNIT && self.unit_checks.is_none() {
            return Err(Error::MisplacedBlock(code));
        }
        if !raw.is_right_in(self.start, self.unit_checks) {
            return Err(Error::Damaged(code));
        }
        let kind = match code {
            1 => BlockType::Head,
            2 => BlockType::Programme,
            UNIT => BlockType::Unit,
            4 => BlockType::Motion,
            5 => BlockType::Audio,
            6 => BlockType::Curves,
            10 => BlockType::Source,
            16 => BlockType::Gains,
            14 => BlockType::Digest,
            _ if code % 2 == 0 => BlockType::Skipped,
            _ => return Err(Error::UnknownBlock(code)),
        };
        self.fields = Fields::new(raw.after);
        Ok(Some(Block { code, kind, payload, size: raw.checked.len() + raw.check_size() }))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use alloc::vec::Vec;

    #[test]
    fn crc32_of_words_is_that_of_their_bytes() {
        let words: [i32; 40] =
            core::array::from_fn(|i| 0x9E37_79B9u32.wrapping_mul(i as u32 + 1) as i32);
        for count in 0..words.len() {
            let bytes: Vec<u8> = words[..count].iter().flat_map(|w| w.to_le_bytes()).collect();
            assert_eq!(crc32_of_words(&words[..count]), crc32(&bytes));
        }
    }

    #[test]
    fn crc_check_value() {
        assert_eq!(crc16(b"123456789"), 0x29B1);
        assert_eq!(crc32(b"123456789"), 0xCBF4_3926);
        assert_eq!(crc32_after(crc32(b"1234"), b"56789"), 0xCBF4_3926);
    }

    #[test]
    fn variable_length_integers() {
        assert_eq!(Fields::new(&[0x7F]).uv(), Ok(127));
        assert_eq!(Fields::new(&[0x80, 0x01]).uv(), Ok(128));
        assert_eq!(Fields::new(&[0x80, 0x00]).uv(), Ok(0));
        let mut nine = [0xFF; 9];
        nine[8] = 0x7F;
        assert_eq!(Fields::new(&nine).uv(), Ok((1 << 63) - 1));
        assert_eq!(Fields::new(&[0xFF; 10]).uv(), Err(Error::IntegerTooLong));
        assert_eq!(Fields::new(&[0xFF; 8]).uv(), Err(Error::Truncated));
        for (byte, value) in [(0, 0), (1, -1), (2, 1), (3, -2), (4, 2)] {
            assert_eq!(Fields::new(&[byte]).sv(), Ok(value));
        }
        assert_eq!(Fields::signed((1 << 63) - 1), -(1 << 62));
    }
}
