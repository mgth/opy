// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright 2026 The OPY format authors

//! The HEAD block (section 3).

use crate::block::{put_uv, Reader, StreamError};
use crate::cross;
use crate::filter::FilterShape;
use crate::steps::STEP_SIZE;

/// Largest number of adaptive filters.
pub const MAX_FILTERS: usize = 4;
/// Largest number of elements.
pub const MAX_ELEMENTS: usize = 255;

/// The levels go from 1 to this one.
pub const HIGHEST_LEVEL: u64 = 3;

const VERSION: u8 = 1;
const BIT_DEPTH: u64 = 24;
/// Bit of `tools`: prediction between elements is used (INT-2d).
const TOOL_CROSS_PREDICTION: u64 = 1;

/// An `uv` of six bytes, with leading zero groups; more than 2^42 - 1, which no
/// unit reaches, is not stated.
fn put_wide(out: &mut Vec<u8>, value: u64) {
    const BYTES: u32 = 6;
    let value = if value >> (7 * BYTES) == 0 { value } else { 0 };
    for i in 0..BYTES {
        let more = if i + 1 < BYTES { 0x80 } else { 0 };
        out.push((value >> (7 * i)) as u8 & 0x7F | more);
    }
}

/// Everything a decoder must know before the first unit.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Header {
    /// Whether elements may be predicted from each other (INT-2d).
    pub cross_prediction: bool,
    pub sample_rate: u32,
    /// Samples per unit, U.
    pub unit_size: usize,
    /// Samples per prediction block, B.
    pub block_size: usize,
    /// Samples per element, N, or 0 if it is not stated.
    pub total: u64,
    /// Bytes of the largest UNIT block, or 0 if it is not stated.
    pub largest_unit: u64,
    /// Joint-coding group of each element (INT-3); its length is M.
    pub groups: Vec<u8>,
    pub filters: Vec<FilterShape>,
    /// The level claimed (section 10), or 0 for none.
    pub level: u8,
}

impl Header {
    pub fn elements(&self) -> usize {
        self.groups.len()
    }

    /// The payload of the HEAD block. Its length does not depend on
    /// `largest_unit`, which may be written after the units.
    pub fn write(&self) -> Vec<u8> {
        let mut out = vec![VERSION];
        let tools = if self.cross_prediction {
            TOOL_CROSS_PREDICTION
        } else {
            0
        };
        for value in [
            tools,
            u64::from(self.sample_rate),
            BIT_DEPTH,
            self.unit_size as u64,
            self.block_size as u64,
            STEP_SIZE as u64,
            self.total,
        ] {
            put_uv(&mut out, value);
        }
        put_wide(&mut out, self.largest_unit);
        put_uv(&mut out, self.elements() as u64);
        for &group in &self.groups {
            put_uv(&mut out, u64::from(group));
        }
        put_uv(&mut out, self.filters.len() as u64);
        for filter in &self.filters {
            put_uv(&mut out, filter.taps as u64);
            put_uv(&mut out, u64::from(filter.rate));
        }
        put_uv(&mut out, u64::from(self.level));
        out
    }

    /// Reads and checks the payload of a HEAD block. The refusal of INT-2d
    /// comes before anything else is looked at.
    pub fn read(payload: &[u8]) -> Result<Header, StreamError> {
        let mut reader = Reader::new(payload);
        if reader.bytes(1)?[0] != VERSION {
            return Err(StreamError::Invalid("unknown version"));
        }
        let tools = reader.uv()?;
        let cross_prediction = tools & TOOL_CROSS_PREDICTION != 0;
        if cross_prediction && !cross::AVAILABLE {
            return Err(StreamError::CrossPredictionAbsent);
        }
        if tools & !TOOL_CROSS_PREDICTION != 0 {
            return Err(StreamError::Invalid("unknown tool"));
        }
        let sample_rate = reader.uv_within(8_000, 192_000)? as u32;
        reader.uv_within(BIT_DEPTH, BIT_DEPTH)?;
        let unit_size = reader.uv_within(1, 960_000)? as usize;
        let block_size = reader.uv_within(64, 65_536)? as usize;
        reader.uv_within(STEP_SIZE as u64, STEP_SIZE as u64)?;
        let total = reader.uv_within(0, 1 << 40)?;
        let largest_unit = reader.uv()?;
        let elements = reader.uv_within(1, MAX_ELEMENTS as u64)?;
        let groups = (0..elements)
            .map(|_| Ok(reader.uv_within(0, elements - 1)? as u8))
            .collect::<Result<_, _>>()?;
        let count = reader.uv_within(0, MAX_FILTERS as u64)?;
        let filters = (0..count)
            .map(|_| {
                Ok(FilterShape {
                    taps: reader.uv_within(1, 1024)? as usize,
                    rate: reader.uv_within(1, 65_535)? as u16,
                })
            })
            .collect::<Result<_, _>>()?;
        // A header without this field claims no level.
        let level = match reader.rest() {
            [] => 0,
            _ => reader.uv_within(0, HIGHEST_LEVEL)? as u8,
        };
        Ok(Header {
            cross_prediction,
            sample_rate,
            unit_size,
            block_size,
            total,
            largest_unit,
            groups,
            filters,
            level,
        })
    }
}
