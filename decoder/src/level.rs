// SPDX-License-Identifier: Apache-2.0
// Copyright 2026 The OPY format authors

//! Section 10: what the level claimed by a stream allows.

use crate::{Error, Head, Limit, Unit, UnitFields};

/// The highest level of version 1.
pub(crate) const HIGHEST: u8 = 3;

/// The table of section 10. "One second" is `sample_rate` samples. For the level of a
/// presentation, elements are those of [`Head::counted`].
#[derive(Debug)]
pub(crate) struct Bounds {
    pub elements: usize,
    pub sample_rate: u32,
    /// M x U.
    pub unit_samples: u64,
    pub group_elements: usize,
    #[cfg_attr(not(feature = "cross-prediction"), allow(dead_code))]
    pub references: usize,
    pub taps: usize,
    /// UNIT blocks that begin in one second.
    pub units: usize,
    pub unit_bytes: u64,
    /// Of one element, in one second.
    pub events: u64,
    /// Of one property of one element, in one second.
    pub curves: u64,
    /// PROGRAMME and the SOURCE blocks before the first unit.
    pub configuration_bytes: u64,
}

const LEVELS: [Bounds; HIGHEST as usize] = [
    Bounds {
        elements: 16,
        sample_rate: 48_000,
        unit_samples: 768_000,
        group_elements: 8,
        references: 4,
        taps: 1024,
        units: 20,
        unit_bytes: 3_072_000,
        events: 250,
        curves: 50,
        configuration_bytes: 65_536,
    },
    Bounds {
        elements: 32,
        sample_rate: 96_000,
        unit_samples: 3_072_000,
        group_elements: 8,
        references: 4,
        taps: 1024,
        units: 20,
        unit_bytes: 12_288_000,
        events: 250,
        curves: 50,
        configuration_bytes: 65_536,
    },
    Bounds {
        elements: 128,
        sample_rate: 192_000,
        unit_samples: 12_288_000,
        group_elements: 16,
        references: 8,
        taps: 1024,
        units: MOST_UNITS,
        unit_bytes: 49_152_000,
        events: 1000,
        curves: 200,
        configuration_bytes: 1_048_576,
    },
];

/// The largest `units` of the table.
const MOST_UNITS: usize = 50;

/// `None` for a stream that claims no level.
pub(crate) fn bounds(level: u8) -> Option<&'static Bounds> {
    LEVELS.get(usize::from(level).checked_sub(1)?)
}

/// What HEAD alone shows.
pub(crate) fn check_head(head: &Head) -> Result<(), Error> {
    let Some(bounds) = bounds(head.level) else { return Ok(()) };
    let elements = head.counted().count();
    let groups = head.counted().map(|element| head.coding_groups[element]);
    let group_size = |group| groups.clone().filter(|&g| g == group).count();
    let largest_group = match head.cross_prediction {
        true => groups.clone().map(group_size).max().unwrap_or(0),
        false => 0,
    };
    let taps: usize = head.stages.iter().map(|stage| stage.taps).sum();
    let checks = [
        (elements > bounds.elements, Limit::Elements),
        (head.sample_rate > bounds.sample_rate, Limit::SampleRate),
        (head.unit_size > head.sample_rate as usize, Limit::UnitSize),
        ((elements * head.unit_size) as u64 > bounds.unit_samples, Limit::UnitSamples),
        (largest_group > bounds.group_elements, Limit::GroupElements),
        (taps > bounds.taps, Limit::Taps),
        (head.largest_unit > bounds.unit_bytes, Limit::UnitBytes),
    ];
    match checks.into_iter().find(|(beyond, _)| *beyond) {
        Some((_, limit)) => Err(Error::LevelExceeded(limit)),
        None => Ok(()),
    }
}

/// Checks what HEAD announces about the blocks of a stream: their size, and how
/// many units begin in one second. [`Reader`](crate::Reader) does it; a program
/// that takes units from a container does it with this.
#[derive(Debug, Clone)]
pub struct LevelCheck {
    bounds: Option<&'static Bounds>,
    largest_unit: u64,
    sample_rate: u64,
    unit_size: u64,
    /// `index` and `start` of the last units; the oldest one is at `seen % units`.
    recent: [(u64, u64); MOST_UNITS],
    seen: usize,
    /// The `index` after that of the last unit, and where that unit ended.
    next: Option<(u64, u64)>,
}

impl LevelCheck {
    /// For the units that follow each other from any place of the stream.
    pub fn new(head: &Head) -> Self {
        LevelCheck {
            bounds: bounds(head.level),
            largest_unit: head.largest_unit,
            sample_rate: head.sample_rate.into(),
            unit_size: head.unit_size as u64,
            recent: [(0, 0); MOST_UNITS],
            seen: 0,
            next: None,
        }
    }

    /// For the units from the first one of the stream.
    pub(crate) fn from_the_start(head: &Head) -> Self {
        Self::after(head, (0, 0))
    }

    /// For the units after one that is not counted: the `index` that follows it, and where
    /// it ended.
    pub(crate) fn after(head: &Head, unit: (u64, u64)) -> Self {
        LevelCheck { next: Some(unit), ..Self::new(head) }
    }

    /// `bytes` is the size of PROGRAMME and of the SOURCE blocks before the first
    /// unit, whole.
    pub fn configuration(&self, bytes: usize) -> Result<(), Error> {
        match self.bounds {
            Some(bounds) if bytes as u64 > bounds.configuration_bytes => {
                Err(Error::LevelExceeded(Limit::ConfigurationBytes))
            }
            _ => Ok(()),
        }
    }

    /// The next unit. `bytes` is the size of the whole block. Units that are
    /// missing before it count too: `index` says how many there are. After an
    /// error, it is as if the unit had not been given.
    pub fn unit(&mut self, unit: &Unit, bytes: usize) -> Result<(), Error> {
        self.place(unit.index, unit.start, unit.count, bytes)
    }

    /// The same for a program that only has the first fields of the unit. `bytes` is
    /// 0 for a damaged one, whose size is not known.
    pub fn unit_fields(&mut self, unit: &UnitFields, bytes: usize) -> Result<(), Error> {
        self.place(unit.index, unit.start, unit.count, bytes)
    }

    pub(crate) fn place(
        &mut self,
        index: u64,
        start: u64,
        count: usize,
        bytes: usize,
    ) -> Result<(), Error> {
        if self.largest_unit != 0 && bytes as u64 > self.largest_unit {
            return Err(Error::UnitLargerThanStated(bytes as u64));
        }
        let Some(bounds) = self.bounds else { return Ok(()) };
        if bytes as u64 > bounds.unit_bytes {
            return Err(Error::LevelExceeded(Limit::UnitBytes));
        }
        // The first missing unit begins where the last one ended.
        let missing = self.next.filter(|&(next, end)| next < index && end < start);
        let recent = &self.recent[..self.seen.min(bounds.units)];
        let room = |to| recent.iter().all(|&from| self.has_room(bounds.units, from, to));
        let unit = (index, start);
        if !missing
            .map_or(true, |missing| room(missing) && self.has_room(bounds.units, missing, unit))
            || !room(unit)
        {
            return Err(Error::LevelExceeded(Limit::UnitsPerSecond));
        }
        for place in missing.into_iter().chain([unit]) {
            self.recent[self.seen % bounds.units] = place;
            self.seen += 1;
        }
        self.next = Some((index + 1, start + count as u64));
        Ok(())
    }

    /// The end of the stream, at sample `total`. Units may be missing before it:
    /// at least as many as it takes to hold the samples that are.
    pub(crate) fn end(&self, total: u64) -> Result<(), Error> {
        let (Some(bounds), Some((next, end))) = (self.bounds, self.next) else { return Ok(()) };
        let units = total.saturating_sub(end).div_ceil(self.unit_size);
        // As few as possible, and as late as possible: all of the longest size but
        // for the last one. If the first ones have room, so have those that follow.
        let recent = &self.recent[..self.seen.min(bounds.units)];
        let have_room = (0..units.min(bounds.units as u64 + 1)).all(|i| {
            let unit = (next + i, end + i * self.unit_size);
            let mut before = recent.iter().copied().chain([(next, end)]);
            before.all(|from| self.has_room(bounds.units, from, unit))
        });
        match have_room {
            true => Ok(()),
            false => Err(Error::LevelExceeded(Limit::UnitsPerSecond)),
        }
    }

    /// Whether the units from one to another, given by `index` and `start`, can
    /// begin at places that respect the bound of `most` units in one second. Two
    /// units that are `most` apart are one second apart or more; neighbours are
    /// from 1 to U samples apart.
    fn has_room(&self, most: usize, from: (u64, u64), to: (u64, u64)) -> bool {
        let (Some(units), Some(samples)) = (to.0.checked_sub(from.0), to.1.checked_sub(from.1))
        else {
            return true; // not in order: it is not for this check to say
        };
        let most = most as u64;
        let (seconds, more) = (units / most, units % most);
        // `index` may be anything in 63 bits.
        let least = seconds.saturating_mul(self.sample_rate).saturating_add(more);
        // One second more, then back by units of the longest size.
        let back = (most - more) * self.unit_size;
        let over = match seconds > 0 && more > 0 {
            true => (seconds + 1).saturating_mul(self.sample_rate).saturating_sub(back),
            false => 0,
        };
        samples >= least.max(over)
    }
}
