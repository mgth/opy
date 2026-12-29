// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright 2026 The OPY format authors

//! The levels of section 10: what a decoder must be able to do to play a stream.

use crate::header::{Header, HIGHEST_LEVEL};
use crate::units::Units;

/// What one level allows. One second is `sample_rate` samples.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Bounds {
    /// M.
    pub elements: u64,
    pub sample_rate: u64,
    /// Of a unit of full size, over all elements.
    pub unit_samples: u64,
    /// Elements of a coding group.
    pub group: u64,
    /// Of an element in one prediction block.
    pub references: u64,
    /// Sum over the filters.
    pub taps: u64,
    /// Units that begin in one second.
    pub units: u64,
    /// Of a UNIT block.
    pub unit_bytes: u64,
    /// Of one element, in one second.
    pub events: u64,
    /// Of PROGRAMME and the SOURCE blocks before the first unit.
    pub configuration: u64,
}

const LEVELS: [Bounds; HIGHEST_LEVEL as usize] = [
    Bounds {
        elements: 16,
        sample_rate: 48_000,
        unit_samples: 768_000,
        group: 8,
        references: 4,
        taps: 1024,
        units: 20,
        unit_bytes: 3_072_000,
        events: 250,
        configuration: 65_536,
    },
    Bounds {
        elements: 32,
        sample_rate: 96_000,
        unit_samples: 3_072_000,
        group: 8,
        references: 4,
        taps: 1024,
        units: 20,
        unit_bytes: 12_288_000,
        events: 250,
        configuration: 65_536,
    },
    Bounds {
        elements: 128,
        sample_rate: 192_000,
        unit_samples: 12_288_000,
        group: 16,
        references: 8,
        taps: 1024,
        units: MOST_UNITS,
        unit_bytes: 49_152_000,
        events: MOST_EVENTS,
        configuration: 1_048_576,
    },
];

const UNITS: &str = "units in one second";
const EVENTS: &str = "motion events of an element in one second";

/// Units and events in one second at the highest level: past them, a count says
/// nothing more.
const MOST_UNITS: u64 = 50;
pub(crate) const MOST_EVENTS: u64 = 1000;

/// `None` if there is no such level, 0 included: that one claims nothing.
pub fn bounds(level: u8) -> Option<&'static Bounds> {
    LEVELS.get(usize::from(level).checked_sub(1)?)
}

/// What a stream, or one of its presentations, asks of a decoder, as [`Bounds`] counts it.
pub(crate) struct Needs {
    counted: Bounds,
    unit_size: u64,
}

/// What the header and the units do not say.
pub(crate) struct Content<'a> {
    /// Most events of each element in one second, or nothing if there are none.
    pub events: &'a [usize],
    /// Bytes of the PROGRAMME block.
    pub configuration: usize,
    /// Most references of each element in one block, or nothing where the caller verifies
    /// them.
    pub references: &'a [usize],
    /// Of the largest unit. 0 where the caller verifies it.
    pub unit_bytes: u64,
}

impl Needs {
    /// Those of the whole stream.
    pub fn new(header: &Header, units: &Units, content: &Content) -> Self {
        Self::counted(header, units, content, |_| true)
    }

    /// Those of a presentation that plays these elements. It needs all those of their
    /// groups too.
    pub fn of_presentation(
        header: &Header,
        units: &Units,
        content: &Content,
        played: &[u8],
    ) -> Self {
        Self::counted(header, units, content, |element| {
            played.iter().map(|&p| usize::from(p)).any(|p| {
                p == element
                    || header.cross_prediction && header.groups[p] == header.groups[element]
            })
        })
    }

    fn counted(
        header: &Header,
        units: &Units,
        content: &Content,
        needed: impl Fn(usize) -> bool,
    ) -> Self {
        let needed: Vec<usize> = (0..header.elements()).filter(|&e| needed(e)).collect();
        let elements = needed.len() as u64;
        let size = |group: u8| {
            needed
                .iter()
                .filter(|&&e| header.groups[e] == group)
                .count()
        };
        // Groups have no effect without prediction between elements.
        let group = match header.cross_prediction {
            true => needed.iter().map(|&e| size(header.groups[e])).max(),
            false => None,
        };
        let group = group.unwrap_or(1);
        let most = |counts: &[usize]| {
            let counts = needed.iter().filter_map(|&e| counts.get(e));
            counts.copied().max().unwrap_or(0)
        };
        let unit_size = header.unit_size as u64;
        let enough = MOST_UNITS as usize + 1;
        let counted = Bounds {
            elements,
            sample_rate: header.sample_rate.into(),
            unit_samples: elements * unit_size,
            group: group as u64,
            references: most(content.references).min(group - 1) as u64,
            taps: header.filters.iter().map(|f| f.taps as u64).sum(),
            units: units.most_within(header.sample_rate.into(), enough) as u64,
            unit_bytes: content.unit_bytes,
            events: most(content.events) as u64,
            configuration: content.configuration as u64,
        };
        Needs { counted, unit_size }
    }

    /// The first bound of this level that the stream goes beyond, in words.
    pub fn beyond(&self, level: &Bounds) -> Option<String> {
        let needs = &self.counted;
        [
            ("elements", needs.elements, level.elements),
            ("Hz", needs.sample_rate, level.sample_rate),
            (
                "samples in a unit of one element",
                self.unit_size,
                needs.sample_rate,
            ),
            ("samples in a unit", needs.unit_samples, level.unit_samples),
            ("elements in a group", needs.group, level.group),
            (
                "references of an element",
                needs.references,
                level.references,
            ),
            ("filter taps", needs.taps, level.taps),
            (UNITS, needs.units, level.units),
            (EVENTS, needs.events, level.events),
            (
                "bytes of programme",
                needs.configuration,
                level.configuration,
            ),
            ("bytes in a unit", needs.unit_bytes, level.unit_bytes),
        ]
        .into_iter()
        .find(|(_, needed, allowed)| needed > allowed)
        .map(|(what, needed, allowed)| {
            // These two are counted no further.
            let counted =
                (what == UNITS && needed > MOST_UNITS) || (what == EVENTS && needed > MOST_EVENTS);
            let least = if counted { "at least " } else { "" };
            format!("{least}{needed} {what}, and it allows {allowed}")
        })
    }

    /// The lowest level that meets them, or 0.
    pub fn lowest(&self) -> u8 {
        let met = LEVELS.iter().position(|level| self.beyond(level).is_none());
        met.map_or(0, |index| index as u8 + 1)
    }
}

/// More than the coded sound of a unit takes: noise at full scale costs a little
/// over 24 bits per sample. The encoder verifies each unit all the same.
pub fn audio_bytes(elements: u64, samples: u64) -> u64 {
    samples * 25 / 8 + elements * 64 + 64
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::filter::FilterShape;

    /// The events of element 0.
    fn leaked(events: usize) -> &'static [usize] {
        Box::leak(Box::new([events]))
    }

    /// A stream at every bound of a level.
    fn at_the_bounds(level: u8) -> (Header, Units, Content<'static>) {
        let bounds = bounds(level).unwrap();
        let rate = bounds.sample_rate as usize;
        let elements = bounds.elements;
        let header = Header {
            cross_prediction: true,
            sample_rate: rate as u32,
            unit_size: (bounds.unit_samples / elements) as usize,
            block_size: 64,
            total: 10 * bounds.sample_rate,
            largest_unit: 0,
            groups: (0..elements).map(|e| (e / bounds.group) as u8).collect(),
            filters: vec![FilterShape {
                taps: bounds.taps as usize,
                rate: 1,
            }],
            level: 0,
        };
        // As many units as allowed in the first second: some of one sample, then
        // those of full size.
        let full = bounds.sample_rate.div_ceil(header.unit_size as u64) - 1;
        let cuts: Vec<u64> = (1..bounds.units - full).collect();
        let units = Units::with_cuts(header.unit_size, header.total, &cuts).unwrap();
        let content = Content {
            events: leaked(bounds.events as usize),
            configuration: bounds.configuration as usize,
            references: &[],
            unit_bytes: 0,
        };
        (header, units, content)
    }

    #[test]
    fn the_lowest_level_that_a_stream_meets() {
        for level in 1..=3 {
            let lowest = |change: &dyn Fn(&mut Header, &mut Units, &mut Content)| {
                let (mut header, mut units, mut content) = at_the_bounds(level);
                change(&mut header, &mut units, &mut content);
                Needs::new(&header, &units, &content).lowest()
            };
            assert_eq!(lowest(&|_, _, _| ()), level);
            let next = if level < 3 { level + 1 } else { 0 };
            assert_eq!(
                lowest(&|_, _, c| c.events = leaked(c.events[0] + 1)),
                if level == 1 { 3 } else { next }
            );
            assert_eq!(
                lowest(&|_, _, c| c.configuration += 1),
                if level == 1 { 3 } else { next }
            );
            // Sound alone stays within the bytes that a level allows.
            let bounds = bounds(level).unwrap();
            assert!(audio_bytes(bounds.elements, bounds.unit_samples) < bounds.unit_bytes);
            assert_eq!(lowest(&|h, _, _| h.sample_rate += 1), next);
            assert_eq!(lowest(&|h, _, _| h.filters[0].taps += 1), 0);
            assert_eq!(lowest(&|h, _, _| h.groups.push(200)), next);
            // The first element joins the second group.
            let last = |h: &mut Header, _: &mut Units, _: &mut Content| h.groups[0] = 1;
            assert_eq!(lowest(&last), if level == 1 { 3 } else { next });
            // Without prediction between elements, groups do not count.
            let plain = |h: &mut Header, u: &mut Units, c: &mut Content| {
                last(h, u, c);
                h.cross_prediction = false;
            };
            assert_eq!(lowest(&plain), level);
            let more = |h: &mut Header, u: &mut Units, _: &mut Content| {
                let cuts: Vec<u64> = (1..=bounds.units + 1).collect();
                *u = Units::with_cuts(h.unit_size, h.total, &cuts).unwrap();
            };
            assert_eq!(lowest(&more), if level == 1 { 3 } else { next });
        }
    }

    /// It counts what the presentation needs, and the units whole.
    #[test]
    fn the_level_of_a_presentation() {
        let (mut header, units, mut content) = at_the_bounds(3);
        let bounds = bounds(1).unwrap();
        (header.sample_rate, header.unit_size) = (48_000, 48_000);
        header.groups = (0..100).map(|e| (e / 20) as u8).collect();
        let units = Units::new(header.unit_size, units.total());
        content.configuration = 100;
        content.unit_bytes = bounds.unit_bytes;
        let level = |header: &Header, content: &Content, played: &[u8]| {
            Needs::of_presentation(header, &units, content, played).lowest()
        };
        // Element 0 has more events than level 1 allows, and it predicts nothing yet.
        header.cross_prediction = false;
        assert_eq!(Needs::new(&header, &units, &content).lowest(), 3);
        assert_eq!(level(&header, &content, &[0]), 3);
        assert_eq!(level(&header, &content, &[]), 1);
        let sixteen: Vec<u8> = (1..17).collect();
        assert_eq!(level(&header, &content, &sixteen), 1);
        assert_eq!(level(&header, &content, &[&sixteen[..], &[17]].concat()), 2);
        // The other elements of its group come with it.
        header.cross_prediction = true;
        assert_eq!(level(&header, &content, &[25]), 0);
        header.groups = (0..100).map(|e| (e / 6) as u8).collect();
        assert_eq!(level(&header, &content, &[3]), 3);
        assert_eq!(level(&header, &content, &[25]), 1);
        let used = [&[4; 30][..], &[5; 70]].concat();
        content.references = &used;
        assert_eq!(level(&header, &content, &[25]), 1);
        let used = [5; 100];
        content.references = &used;
        assert_eq!(level(&header, &content, &[25]), 3);
        header.groups = (0..100).map(|e| (e / 5) as u8).collect();
        assert_eq!(level(&header, &content, &[25]), 1); // four others at most
        content.unit_bytes += 1;
        assert_eq!(level(&header, &content, &[25]), 2);
    }

    /// The counts stop once they are beyond every level.
    #[test]
    fn counts_that_stop_are_told_as_such() {
        let reason = |level: u8, change: &dyn Fn(&mut Units, &mut Content)| {
            let (header, mut units, mut content) = at_the_bounds(level);
            change(&mut units, &mut content);
            let needs = Needs::new(&header, &units, &content);
            needs.beyond(bounds(level).unwrap()).unwrap()
        };
        let said = reason(1, &|_, c| c.events = leaked(c.events[0] + 1));
        assert!(said.starts_with("251 motion events"), "{said}");
        let said = reason(3, &|_, c| c.events = leaked(c.events[0] + 1));
        assert!(said.starts_with("at least 1001 motion events"), "{said}");
        let said = reason(3, &|u, _| *u = Units::new(480, u.total()));
        assert!(said.starts_with("at least 51 units"), "{said}");
    }

    /// Longer than one second: no level, even with few elements.
    #[test]
    fn long_units_have_no_level() {
        let (mut header, _, content) = at_the_bounds(3);
        header.groups.truncate(1);
        header.sample_rate = 48_000;
        for (size, level) in [(48_000, 3), (48_001, 0)] {
            header.unit_size = size;
            let units = Units::new(size, header.total);
            assert_eq!(Needs::new(&header, &units, &content).lowest(), level);
        }
    }
}
