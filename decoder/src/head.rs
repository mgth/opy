// SPDX-License-Identifier: Apache-2.0
// Copyright 2026 The OPY format authors

//! Section 3: HEAD, and the limits of a decoder (section 10).

use crate::blocks::{crc16, crc16_from, crc32, crc32_after, Fields};
use crate::level;
use crate::memory::with_capacity;
use crate::{Error, Limit, Presentation};
use alloc::vec::Vec;

/// The version of the format that this decoder reads.
pub const VERSION: u8 = 1;
/// The four bytes that a stream starts with; the last one is the version, as a digit.
pub const SIGNATURE: [u8; 4] = [b'O', b'P', b'Y', b'0' + VERSION];

/// The blocks of a file: what follows its signature. That of another version is told
/// from the start of another format.
pub fn after_signature(file: &[u8]) -> Result<&[u8], Error> {
    match file {
        [b'O', b'P', b'Y', digit @ b'0'..=b'9', blocks @ ..] => match digit - b'0' {
            VERSION => Ok(blocks),
            version => Err(Error::UnsupportedVersion(version)),
        },
        _ => Err(Error::NotThisFormat),
    }
}

/// `step_size`: samples per step block, the only value of version 1.
pub const STEP_SIZE: usize = 160;
/// Most samples of an element, and the last place where a stream may end.
pub(crate) const LONGEST_STREAM: u64 = 1 << 40;
/// The largest M.
pub(crate) const MAX_ELEMENTS: usize = 255;

/// One adaptive filter.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Stage {
    /// Length, 1 to 1024.
    pub taps: usize,
    /// Adaptation rate, 1 to 65535.
    pub rate: u16,
}

/// Some elements of a stream, by their index.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Elements([u64; 4]);

impl Elements {
    /// Every index, even those that a stream does not have.
    pub(crate) const ALL: Self = Elements([u64::MAX; 4]);

    /// Whether it is one of them.
    pub fn holds(&self, element: usize) -> bool {
        self.0.get(element / 64).is_some_and(|bits| bits >> (element % 64) & 1 != 0)
    }
}

/// The fields of HEAD, all within the ranges of version 1.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Head {
    /// `tools` bit 0: prediction between elements is used.
    pub cross_prediction: bool,
    /// Hz.
    pub sample_rate: u32,
    /// Always 24 in version 1.
    pub bit_depth: u32,
    /// Samples per unit, U.
    pub unit_size: usize,
    /// Samples per prediction block, B.
    pub block_size: usize,
    /// Samples per element in the file, N, or 0 if HEAD does not state it. What a
    /// container carries may hold units beyond it: set it to 0 there.
    pub total: u64,
    /// Bytes of the largest UNIT block, or 0 if HEAD does not state it.
    pub largest_unit: u64,
    /// Joint-coding group of each element. Its length is M.
    pub coding_groups: Vec<u8>,
    /// The adaptive filters.
    pub stages: Vec<Stage>,
    /// The level claimed, 1 to 3, or 0 for none (section 10).
    pub level: u8,
    /// The elements that `level` counts: all of them, or those that a presentation
    /// needs, see [`Head::for_presentation`].
    pub counted: Elements,
    /// What the checks of the units take from HEAD.
    pub unit_checks: UnitChecks,
}

/// The checks of H (section 3): the bytes of HEAD but those of `total` and
/// `largest_unit`, even what this version does not know. The checks of a UNIT go
/// on from them.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct UnitChecks {
    /// `crc16(H)`, for `fields_check`.
    pub crc16: u16,
    /// `crc32(H)`, for `check`.
    pub crc32: u32,
}

impl UnitChecks {
    /// From the payload of HEAD.
    fn of(payload: &[u8]) -> Result<Self, Error> {
        let mut fields = Fields::new(payload);
        fields.u8()?; // version
        for _ in 0..6 {
            fields.uv()?; // tools to step_size
        }
        let before = &payload[..payload.len() - fields.rest().len()];
        fields.uv()?; // total
        fields.uv()?; // largest_unit
        let after = fields.rest();
        Ok(UnitChecks {
            crc16: crc16_from(crc16(before), after),
            crc32: crc32_after(crc32(before), after),
        })
    }
}

impl Head {
    /// Reads the payload of a HEAD block.
    pub fn parse(payload: &[u8]) -> Result<Self, Error> {
        let mut fields = Fields::new(payload);
        let version = fields.u8()?;
        if version != VERSION {
            return Err(Error::UnsupportedVersion(version));
        }
        let tools = fields.uv()?;
        let cross_prediction = tools & 1 != 0;
        // Before anything else is read (INT-2d).
        if cross_prediction && !cfg!(feature = "cross-prediction") {
            return Err(Error::CrossPredictionLeftOut);
        }
        if tools > 1 {
            return Err(Error::InvalidHead("tools"));
        }

        let mut number = |name, low: u64, high: u64| match fields.uv()? {
            v if (low..=high).contains(&v) => Ok(v),
            _ => Err(Error::InvalidHead(name)),
        };
        let sample_rate = number("sample_rate", 8000, 192_000)? as u32;
        let bit_depth = number("bit_depth", 24, 24)? as u32;
        let unit_size = number("unit_size", 1, 960_000)? as usize;
        let block_size = number("block_size", 64, 65_536)? as usize;
        number("step_size", STEP_SIZE as u64, STEP_SIZE as u64)?;
        let total = number("total", 0, LONGEST_STREAM)?;
        let largest_unit = number("largest_unit", 0, u64::MAX)?;
        let elements = number("elements", 1, MAX_ELEMENTS as u64)?;
        let mut coding_groups = with_capacity(elements as usize)?;
        for _ in 0..elements {
            coding_groups.push(number("coding_group", 0, elements - 1)? as u8);
        }
        let count = number("stages", 0, 4)?;
        let mut stages = with_capacity(count as usize)?;
        for _ in 0..count {
            stages.push(Stage {
                taps: number("taps", 1, 1024)? as usize,
                rate: number("rate", 1, 65_535)? as u16,
            });
        }
        let level = match fields.rest() {
            [] => 0,
            _ => match fields.uv()? {
                level if level <= u64::from(level::HIGHEST) => level as u8,
                _ => return Err(Error::InvalidHead("level")),
            },
        };
        let head = Head {
            cross_prediction,
            sample_rate,
            bit_depth,
            unit_size,
            block_size,
            total,
            largest_unit,
            coding_groups,
            stages,
            level,
            counted: Elements::ALL,
            unit_checks: UnitChecks::of(payload)?,
        };
        level::check_head(&head)?;
        Ok(head)
    }

    /// Number of elements, M.
    pub fn elements(&self) -> usize {
        self.coding_groups.len()
    }

    /// For a decoder that goes by the level of this presentation, because that of the
    /// stream is 0 or too high for it ([`Limits::accept_level`]): the same HEAD, with the
    /// level that the presentation claims, which counts only the elements that it needs.
    /// These are those that it plays and, with prediction between elements, all those of
    /// their coding groups. An error if HEAD alone shows that they go beyond that level.
    ///
    /// [`Decoder`](crate::Decoder), [`LevelCheck`](crate::LevelCheck),
    /// [`Unit`](crate::Unit) and [`Packet`](crate::Packet) take it like any other one; a
    /// [`Reader`](crate::Reader) or a [`Recovery`](crate::Recovery) makes its own, see
    /// [`Reader::go_by`](crate::Reader::go_by).
    pub fn for_presentation(&self, presentation: &Presentation) -> Result<Head, Error> {
        let mut played = [false; MAX_ELEMENTS];
        for &element in &presentation.elements {
            match played.get_mut(..self.elements()).and_then(|p| p.get_mut(usize::from(element))) {
                Some(played) => *played = true,
                None => return Err(Error::InvalidElement(element.into())),
            }
        }
        let mut counted = Elements([0; 4]);
        for (element, group) in self.coding_groups.iter().enumerate() {
            // Without prediction between elements, `coding_group` has no effect.
            let needed = played[element]
                || self.cross_prediction
                    && self.coding_groups.iter().zip(&played).any(|(g, &p)| p && g == group);
            counted.0[element / 64] |= u64::from(needed) << (element % 64);
        }
        let head = Head { level: presentation.level, counted, ..self.clone() };
        level::check_head(&head)?;
        Ok(head)
    }

    /// The elements that the level counts.
    pub(crate) fn counted(&self) -> impl Iterator<Item = usize> + Clone + '_ {
        (0..self.elements()).filter(|&element| self.counted.holds(element))
    }

    /// The largest number of samples of a unit in the file.
    pub(crate) fn longest_unit(&self) -> usize {
        match self.total {
            0 => self.unit_size,
            total => total.min(self.unit_size as u64) as usize,
        }
    }
}

/// The largest stream that a decoder accepts (PL-1). A stream beyond a limit
/// is refused before any memory is reserved for it.
///
/// The default values accept every level, and every value allowed by section 3, but
/// for the memory of one unit: 2^26 samples, 256 MB. They refuse a stream that
/// claims no level, see [`Limits::without_level`].
#[derive(Debug, Clone, PartialEq, Eq)]
#[allow(missing_docs)]
pub struct Limits {
    /// Those that the level counts.
    pub elements: usize,
    pub sample_rate: u32,
    pub unit_size: usize,
    /// Samples held in memory for one unit, over the elements decoded.
    pub unit_samples: usize,
    pub taps: usize,
    /// The highest level.
    pub level: u8,
    /// Whether to accept a stream that claims no level. Nothing tells before the
    /// start that such a stream can be decoded to its end. So section 10 allows
    /// it in two cases only: the caller has read all of it through, for example
    /// with [`Reader::next_unit`](crate::Reader::next_unit), and found it within its
    /// limits; or its user asked to try, and is told that it may stop on the way.
    pub without_level: bool,
}

impl Default for Limits {
    fn default() -> Self {
        Limits {
            elements: 255,
            sample_rate: 192_000,
            unit_size: 960_000,
            unit_samples: 1 << 26,
            taps: 4 * 1024,
            level: level::HIGHEST,
            without_level: false,
        }
    }
}

impl Limits {
    /// Whether this level, of a stream or of a presentation, is claimed and not too high.
    pub fn accept_level(&self, level: u8) -> bool {
        level != 0 && level <= self.level
    }

    /// Checks everything but `unit_samples`.
    pub(crate) fn check(&self, head: &Head) -> Result<(), Error> {
        let taps: usize = head.stages.iter().map(|stage| stage.taps).sum();
        let refuse = |limit| Err(Error::LimitExceeded(limit));
        if head.elements() > MAX_ELEMENTS {
            Err(Error::InvalidHead("elements")) // not from `Head::parse`
        } else if head.counted().count() > self.elements {
            refuse(Limit::Elements)
        } else if head.sample_rate > self.sample_rate {
            refuse(Limit::SampleRate)
        } else if head.unit_size > self.unit_size {
            refuse(Limit::UnitSize)
        } else if taps > self.taps {
            refuse(Limit::Taps)
        } else if !self.accept_level(head.level) && !(head.level == 0 && self.without_level) {
            refuse(Limit::Level)
        } else {
            Ok(())
        }
    }
}
