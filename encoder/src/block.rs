// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright 2026 The OPY format authors

//! Integers, checksums and blocks (sections 1 and 2).

/// Block types of version 1 that this crate writes or reads.
pub const HEAD: u64 = 1;
pub const PROGRAMME: u64 = 2;
pub const UNIT: u64 = 3;
pub const MOTION: u64 = 4;
pub const AUDIO: u64 = 5;
pub const CURVES: u64 = 6;
pub const SOURCE: u64 = 10;
pub const GAINS: u64 = 16;
pub const DIGEST: u64 = 14;

/// First bytes of a file.
pub const SIGNATURE: &[u8; 4] = b"OPY1";

/// Most bytes held for the metadata of one file, read or written. A film of
/// three hours with 30 elements, every one of which changes in every message of
/// 1536 samples at 48 kHz, takes under 3.5 GiB of them; with a few percent of
/// such changes, as real streams have, under 1 GiB.
pub const MAX_METADATA_BYTES: u64 = 1 << 32;

/// What is left of a memory limit. Everything that is kept is charged before it
/// is allocated.
#[derive(Debug, Clone)]
pub struct Budget(u64);

impl Budget {
    pub fn new(bytes: u64) -> Self {
        Budget(bytes)
    }

    /// Takes `count` things of `size` bytes each.
    pub fn charge(&mut self, count: usize, size: usize) -> Result<(), StreamError> {
        let bytes = (count as u64).saturating_mul(size as u64);
        let left = self.0.checked_sub(bytes);
        self.0 = left.ok_or(StreamError::LimitExceeded(Limit::MetadataBytes))?;
        Ok(())
    }
}

/// An owned copy of a text of the input, if there is memory for it. It is
/// charged to the budget by the caller.
pub(crate) fn owned(text: &str) -> Result<String, StreamError> {
    let mut out = String::new();
    out.try_reserve_exact(text.len())
        .map_err(|_| StreamError::OutOfMemory)?;
    out.push_str(text);
    Ok(out)
}

/// Why a stream cannot be decoded.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StreamError {
    /// The stream breaks a rule of the format.
    Invalid(&'static str),
    /// The stream predicts elements from each other and this build leaves that
    /// tool out (INT-2d).
    CrossPredictionAbsent,
    /// The stream is larger than this decoder accepts (PL-1).
    LimitExceeded(Limit),
    /// The memory for the samples or the metadata could not be allocated.
    OutOfMemory,
}

/// What a stream has too much of.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Limit {
    /// Samples of one unit, over all elements.
    UnitSamples,
    /// Samples of the whole file, over all elements.
    FileSamples,
    /// Motion events of one unit.
    UnitEvents,
    /// Units of a file whose metadata is read.
    Units,
    /// Memory for the metadata of the whole file ([`MAX_METADATA_BYTES`]).
    MetadataBytes,
}

impl std::fmt::Display for StreamError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            StreamError::Invalid(reason) => write!(f, "invalid stream: {reason}"),
            StreamError::CrossPredictionAbsent => write!(
                f,
                "this stream uses prediction between elements, which this build leaves out"
            ),
            StreamError::LimitExceeded(Limit::UnitSamples) => {
                f.write_str("too many samples in one unit for this decoder")
            }
            StreamError::LimitExceeded(Limit::FileSamples) => {
                f.write_str("too many samples in the file for this decoder")
            }
            StreamError::LimitExceeded(Limit::UnitEvents) => {
                f.write_str("too many motion events in one unit for this decoder")
            }
            StreamError::LimitExceeded(Limit::Units) => {
                f.write_str("too many units to read the metadata of the file")
            }
            StreamError::LimitExceeded(Limit::MetadataBytes) => {
                f.write_str("the metadata of the file needs too much memory for this decoder")
            }
            StreamError::OutOfMemory => f.write_str("out of memory"),
        }
    }
}

impl std::error::Error for StreamError {}

/// Appends an unsigned integer of variable length (`uv`).
pub fn put_uv(out: &mut Vec<u8>, mut value: u64) {
    while value > 0x7F {
        out.push(value as u8 | 0x80);
        value >>= 7;
    }
    out.push(value as u8);
}

/// The unsigned integer that stands for a signed one in an `sv`.
pub fn signed_code(value: i64) -> u64 {
    ((value << 1) ^ (value >> 63)) as u64
}

/// Appends a signed integer (`sv`).
pub fn put_sv(out: &mut Vec<u8>, value: i64) {
    put_uv(out, signed_code(value));
}

/// Appends a text (`str`).
pub fn put_str(out: &mut Vec<u8>, text: &str) {
    put_uv(out, text.len() as u64);
    out.extend_from_slice(text.as_bytes());
}

/// The initial value of the check of every block but UNIT, outside the units.
const CHECK_START: u16 = 0xFFFF;

/// CRC-32 of IEEE 802.3, of some bytes followed by `data`, from that of the first
/// ones; 0 for none.
pub fn crc32_after(before: u32, data: &[u8]) -> u32 {
    const TABLE: [u32; 256] = {
        let mut table = [0u32; 256];
        let mut i = 0;
        while i < 256 {
            let mut c = i as u32;
            let mut bit = 0;
            while bit < 8 {
                c = if c & 1 != 0 {
                    (c >> 1) ^ 0xEDB8_8320
                } else {
                    c >> 1
                };
                bit += 1;
            }
            table[i] = c;
            i += 1;
        }
        table
    };
    !data.iter().fold(!before, |c, &byte| {
        (c >> 8) ^ TABLE[usize::from(c as u8 ^ byte)]
    })
}

/// CRC-16, polynomial 0x1021, from the given initial value. From 0xFFFF it is
/// CRC-16/IBM-3740.
pub fn crc16_from(initial: u16, data: &[u8]) -> u16 {
    const TABLE: [u16; 256] = {
        let mut table = [0u16; 256];
        let mut i = 0;
        while i < 256 {
            let mut c = (i as u16) << 8;
            let mut bit = 0;
            while bit < 8 {
                c = if c & 0x8000 != 0 {
                    (c << 1) ^ 0x1021
                } else {
                    c << 1
                };
                bit += 1;
            }
            table[i] = c;
            i += 1;
        }
        table
    };
    data.iter().fold(initial, |c, &byte| {
        (c << 8) ^ TABLE[usize::from((c >> 8) as u8 ^ byte)]
    })
}

/// Appends a whole block, other than a UNIT: type, length, payload, check. The
/// check is that of a block of the file; [`seal_blocks`] makes it that of a block
/// inside a unit.
pub fn put_block(out: &mut Vec<u8>, kind: u64, payload: &[u8]) {
    let start = put_unchecked(out, kind, payload);
    let check = crc16_from(CHECK_START, &out[start..]);
    out.extend_from_slice(&check.to_le_bytes());
}

/// Writes the checks of these whole blocks for a unit with this `fields_check`
/// (section 2). It stops at the end, or at what is no block.
pub fn seal_blocks(mut blocks: &mut [u8], fields_check: u16) {
    loop {
        let mut reader = Reader::new(blocks);
        if reader.uv().is_err() || reader.sized().is_err() {
            return;
        }
        let covered = blocks.len() - reader.rest().len();
        if reader.bytes(2).is_err() {
            return;
        }
        let check = crc16_from(fields_check, &blocks[..covered]);
        blocks[covered..covered + 2].copy_from_slice(&check.to_le_bytes());
        blocks = &mut blocks[covered + 2..];
    }
}

/// The value of an element in DIGEST (5.8): the crc32 of its samples in a unit.
pub fn digest_value(samples: &[i32]) -> u32 {
    let add = |crc, sample: &i32| crc32_after(crc, &sample.to_le_bytes());
    samples.iter().fold(0, add)
}

/// The DIGEST block of a unit, with the value of each element. Its check is to be
/// written with [`seal_blocks`].
pub fn put_digest(out: &mut Vec<u8>, values: impl IntoIterator<Item = u32>) {
    let mut payload = vec![0]; // crc32
    payload.extend(values.into_iter().flat_map(u32::to_le_bytes));
    put_block(out, DIGEST, &payload);
}

/// Appends a whole UNIT block, for the stream that these checks come from.
pub fn put_unit(out: &mut Vec<u8>, payload: &[u8], checks: UnitChecks) {
    let start = put_unchecked(out, UNIT, payload);
    let check = crc32_after(checks.crc32, &out[start..]);
    out.extend_from_slice(&check.to_le_bytes());
}

/// Returns where the block starts.
fn put_unchecked(out: &mut Vec<u8>, kind: u64, payload: &[u8]) -> usize {
    let start = out.len();
    put_uv(out, kind);
    put_uv(out, payload.len() as u64);
    out.extend_from_slice(payload);
    start
}

/// What the checks of the units take from HEAD: those of H (section 3), its
/// payload without `total` and `largest_unit`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct UnitChecks {
    crc16: u16,
    crc32: u32,
}

impl UnitChecks {
    /// From the payload of HEAD.
    pub fn of(head: &[u8]) -> Result<Self, StreamError> {
        let mut reader = Reader::new(head);
        reader.bytes(1)?; // version
        for _ in 0..6 {
            reader.uv()?; // tools to step_size
        }
        let before = &head[..head.len() - reader.rest().len()];
        reader.uv()?; // total
        reader.uv()?; // largest_unit
        let after = reader.rest();
        Ok(UnitChecks {
            crc16: crc16_from(crc16_from(CHECK_START, before), after),
            crc32: crc32_after(crc32_after(0, before), after),
        })
    }

    /// `fields_check` of a unit, from the bytes of the fields before it.
    pub fn of_fields(self, fields: &[u8]) -> u16 {
        crc16_from(self.crc16, fields)
    }
}

/// Reads fields from the front of a byte slice.
#[derive(Clone, Copy)]
pub struct Reader<'a> {
    data: &'a [u8],
    /// Once this reader has read HEAD.
    unit_checks: Option<UnitChecks>,
    /// Where the checks of blocks start, but that of a UNIT.
    check_start: u16,
}

impl<'a> Reader<'a> {
    pub fn new(data: &'a [u8]) -> Self {
        Reader {
            data,
            unit_checks: None,
            check_start: CHECK_START,
        }
    }

    /// Reads the `fields_check` of a unit, on which the checks of the blocks that
    /// follow depend.
    pub fn fields_check(&mut self) -> Result<u16, StreamError> {
        let bytes = self.bytes(2)?;
        self.check_start = u16::from_le_bytes([bytes[0], bytes[1]]);
        Ok(self.check_start)
    }

    /// What has not been read yet.
    pub fn rest(&self) -> &'a [u8] {
        self.data
    }

    pub fn bytes(&mut self, count: usize) -> Result<&'a [u8], StreamError> {
        if count > self.data.len() {
            return Err(StreamError::Invalid("truncated"));
        }
        let (taken, rest) = self.data.split_at(count);
        self.data = rest;
        Ok(taken)
    }

    pub fn uv(&mut self) -> Result<u64, StreamError> {
        let mut value = 0;
        for i in 0..9 {
            let byte = self.bytes(1)?[0];
            value |= u64::from(byte & 0x7F) << (7 * i);
            if byte < 0x80 {
                return Ok(value);
            }
        }
        Err(StreamError::Invalid("integer longer than nine bytes"))
    }

    /// An `uv` that must lie between `low` and `high`, both included.
    pub fn uv_within(&mut self, low: u64, high: u64) -> Result<u64, StreamError> {
        let value = self.uv()?;
        if (low..=high).contains(&value) {
            Ok(value)
        } else {
            Err(StreamError::Invalid("value out of range"))
        }
    }

    pub fn sv(&mut self) -> Result<i64, StreamError> {
        let value = self.uv()?;
        Ok((value >> 1) as i64 ^ -((value & 1) as i64))
    }

    /// A structure preceded by its length in bytes.
    pub fn sized(&mut self) -> Result<Reader<'a>, StreamError> {
        let length = self.uv()?;
        let length = usize::try_from(length).map_err(|_| StreamError::Invalid("truncated"))?;
        Ok(Reader::new(self.bytes(length)?))
    }

    pub fn str(&mut self) -> Result<&'a str, StreamError> {
        let text = self.sized()?.rest();
        std::str::from_utf8(text).map_err(|_| StreamError::Invalid("text is not UTF-8"))
    }

    /// The checks of the units, once this reader has read HEAD.
    pub fn unit_checks(&self) -> Option<UnitChecks> {
        self.unit_checks
    }

    /// The next block, as type and payload; `None` at the end of the data. A
    /// UNIT is refused unless this reader has read a HEAD before.
    pub fn block(&mut self) -> Result<Option<(u64, &'a [u8])>, StreamError> {
        if self.data.is_empty() {
            return Ok(None);
        }
        let whole = self.data;
        let kind = self.uv()?;
        let length = self.uv()?;
        let length = usize::try_from(length).map_err(|_| StreamError::Invalid("truncated"))?;
        let payload = self.bytes(length)?;
        let covered = &whole[..whole.len() - self.data.len()];
        let right = match (kind, self.unit_checks) {
            (UNIT, None) => return Err(StreamError::Invalid("unit without a header")),
            (UNIT, Some(checks)) => {
                self.bytes(4)? == crc32_after(checks.crc32, covered).to_le_bytes()
            }
            _ => self.bytes(2)? == crc16_from(self.check_start, covered).to_le_bytes(),
        };
        if !right {
            return Err(StreamError::Invalid(if kind == UNIT {
                "unit damaged, or from a stream with other settings"
            } else {
                "damaged block"
            }));
        }
        if kind == HEAD {
            // A malformed header is refused by who reads its fields.
            self.unit_checks = UnitChecks::of(payload).ok();
        }
        Ok(Some((kind, payload)))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn crc_reference_value() {
        assert_eq!(crc16_from(CHECK_START, b"123456789"), 0x29B1);
        let start = crc32_after(0, b"1234");
        assert_eq!(crc32_after(start, b"56789"), 0xCBF4_3926);
    }

    #[test]
    fn integers_come_back() {
        for value in [0, 1, 127, 128, 300, 1 << 40, (1 << 63) - 1] {
            let mut bytes = vec![];
            put_uv(&mut bytes, value);
            let mut reader = Reader::new(&bytes);
            assert_eq!(reader.uv(), Ok(value));
            assert!(reader.rest().is_empty());
        }
        assert!(Reader::new(&[0xFF; 10]).uv().is_err());
        for value in [0, 1, -1, 63, -64, 1 << 40, -(1 << 40)] {
            let mut bytes = vec![];
            put_sv(&mut bytes, value);
            assert_eq!(Reader::new(&bytes).sv(), Ok(value));
        }
    }

    #[test]
    fn damage_is_detected() {
        let mut bytes = vec![];
        put_block(&mut bytes, AUDIO, b"payload");
        assert_eq!(
            Reader::new(&bytes).block(),
            Ok(Some((AUDIO, &b"payload"[..])))
        );
        for i in 0..bytes.len() {
            let mut damaged = bytes.clone();
            damaged[i] ^= 0x10;
            assert!(Reader::new(&damaged).block().is_err(), "byte {i}");
        }
    }

    /// Section 3: the checks of a UNIT depend on every byte of HEAD but those of
    /// `total` and `largest_unit`.
    #[test]
    fn units_belong_to_their_header() {
        // Version, tools to step_size, the two, one element, no filter.
        let head = |free: &[u8], end: &[u8]| {
            let mut head = vec![0, 0];
            for value in [48_000, 24, 7000, 960, 160] {
                put_uv(&mut head, value);
            }
            [&head, free, &[1, 0, 0], end].concat()
        };
        let read = |head: &[u8], checks: UnitChecks| {
            let mut bytes = vec![];
            put_block(&mut bytes, HEAD, head);
            put_unit(&mut bytes, b"unit", checks);
            let mut reader = Reader::new(&bytes);
            reader.block().unwrap();
            reader.block().map(|block| block.unwrap().0)
        };
        let one = head(&[1, 2], &[]);
        let checks = UnitChecks::of(&one).unwrap();
        assert_eq!(read(&one, checks), Ok(UNIT));
        // Other values, on more bytes; the same written with leading zeros.
        assert_eq!(read(&head(&[0x80, 0x80, 1, 0], &[]), checks), Ok(UNIT));
        assert_eq!(read(&head(&[0x81, 0, 0x82, 0], &[]), checks), Ok(UNIT));
        // Any other byte counts, that of an unknown field included.
        for i in (0..one.len()).filter(|&i| !(one.len() - 5..one.len() - 3).contains(&i)) {
            let mut other = one.clone();
            other[i] ^= 1;
            assert!(read(&other, checks).is_err(), "byte {i}");
        }
        assert!(read(&head(&[1, 2], &[7]), checks).is_err());

        let mut alone = vec![];
        put_unit(&mut alone, b"unit", checks);
        assert!(Reader::new(&alone).block().is_err());
    }
}
