// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright 2026 The OPY format authors

//! How a stream is cut into units (section 4).

use std::collections::VecDeque;

/// Where a unit stands in the stream.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Place {
    pub index: u64,
    /// Its first sample.
    pub start: u64,
    /// Its samples, K; at least 1.
    pub count: usize,
}

impl Place {
    /// The sample after its last one.
    pub fn end(&self) -> u64 {
        self.start + self.count as u64
    }
}

/// The units of a stream: all of the same size, but for the last one before each
/// cut and before the end.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Units {
    size: u64,
    total: u64,
    /// The stream from its start or from a cut to the next one. Never empty.
    pieces: Vec<Piece>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Piece {
    /// Its first sample.
    start: u64,
    /// The number of its first unit.
    unit: u64,
}

impl Units {
    /// `total` samples in units of `size`, which is at least 1.
    pub fn new(size: usize, total: u64) -> Self {
        assert!(size > 0, "a unit holds at least one sample");
        Units {
            size: size as u64,
            total,
            pieces: vec![Piece { start: 0, unit: 0 }],
        }
    }

    /// The same, with a unit that begins at each of these samples, in any
    /// order. Refused, with the reason, if there is no sample on both sides, or
    /// for a size of 0. Two values are equal if their units are the same.
    pub fn with_cuts(size: usize, total: u64, cuts: &[u64]) -> Result<Self, String> {
        if size == 0 {
            return Err("a unit holds at least one sample".into());
        }
        let mut units = Units::new(size, total);
        let mut cuts = cuts.to_vec();
        cuts.sort_unstable();
        cuts.dedup();
        for start in cuts {
            if !(1..total).contains(&start) {
                return Err(format!(
                    "a cut at sample {start}; it must be from 1 to {}",
                    total.saturating_sub(1)
                ));
            }
            let last = units.pieces[units.pieces.len() - 1];
            if (start - last.start).is_multiple_of(units.size) {
                continue; // a unit begins there already
            }
            let unit = last.unit + (start - last.start).div_ceil(units.size);
            units.pieces.push(Piece { start, unit });
        }
        Ok(units)
    }

    /// Samples per unit, U.
    pub fn size(&self) -> usize {
        self.size as usize
    }

    /// Samples of the stream.
    pub fn total(&self) -> u64 {
        self.total
    }

    pub fn count(&self) -> u64 {
        let last = self.pieces[self.pieces.len() - 1];
        last.unit + (self.total - last.start).div_ceil(self.size)
    }

    /// Unit number `index`, if there is one.
    pub fn place(&self, index: u64) -> Option<Place> {
        let after = self.pieces.partition_point(|piece| piece.unit <= index);
        let piece = self.pieces[after - 1];
        let end = self.pieces.get(after).map_or(self.total, |next| next.start);
        let start = (index - piece.unit)
            .checked_mul(self.size)?
            .checked_add(piece.start)?;
        let left = end.checked_sub(start).filter(|&left| left > 0)?;
        Some(Place {
            index,
            start,
            count: left.min(self.size) as usize,
        })
    }

    /// The number of the unit that holds a sample of the stream.
    pub fn holding(&self, sample: u64) -> u64 {
        let after = self.pieces.partition_point(|piece| piece.start <= sample);
        let piece = self.pieces[after - 1];
        piece.unit + (sample - piece.start) / self.size
    }

    /// The most units that begin within `length` samples, wherever these
    /// start; counted no further than `enough`.
    pub fn most_within(&self, length: u64, enough: usize) -> usize {
        let mut recent = Recent::new(length, enough);
        let ends = self.pieces.iter().skip(1).map(|next| next.unit);
        // The units of a piece follow each other evenly, so its middle has no
        // more than its beginning.
        let edge = (enough as u64).min(self.count()) + 1;
        for (piece, end) in self.pieces.iter().zip(ends.chain([self.count()])) {
            let mut index = piece.unit;
            while index < end && recent.most() < enough {
                if index - piece.unit == edge {
                    index = index.max(end.saturating_sub(edge));
                }
                recent.add(piece.start + (index - piece.unit) * self.size);
                index += 1;
            }
        }
        recent.most()
    }
}

/// Counts the dates, in order, that fall within a length of time.
#[derive(Debug, Clone)]
pub struct Recent {
    length: u64,
    enough: usize,
    dates: VecDeque<u64>,
    most: usize,
}

impl Recent {
    /// Counts no further than `enough`.
    pub fn new(length: u64, enough: usize) -> Self {
        Recent {
            length,
            enough,
            dates: VecDeque::new(),
            most: 0,
        }
    }

    pub fn add(&mut self, date: u64) {
        if self.most >= self.enough || self.length == 0 {
            return;
        }
        while self.dates.front().is_some_and(|d| date - d >= self.length) {
            self.dates.pop_front();
        }
        self.dates.push_back(date);
        self.most = self.most.max(self.dates.len());
    }

    /// The most dates found within the length.
    pub fn most(&self) -> usize {
        self.most
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn units_follow_each_other() {
        let units = Units::new(600, 1500);
        assert_eq!(units.count(), 3);
        let place = |index, start, count| {
            Some(Place {
                index,
                start,
                count,
            })
        };
        assert_eq!(units.place(0), place(0, 0, 600));
        assert_eq!(units.place(2), place(2, 1200, 300));
        assert_eq!(units.place(3), None);
        assert_eq!(units.place(u64::MAX), None);
        assert_eq!([0, 599, 600, 1499].map(|t| units.holding(t)), [0, 0, 1, 2]);
        // The first sample of this unit does not fit in 64 bits.
        let long = Units::new(960_000, 1 << 40);
        assert_eq!(long.place(u64::MAX / 2), None);
        let last = long.place(long.count() - 1).unwrap();
        assert_eq!(
            (last.count as u64, last.end()),
            ((1 << 40) % 960_000, 1 << 40)
        );
    }
    #[test]
    fn units_begin_at_the_cuts() {
        let units = Units::with_cuts(600, 2000, &[1201, 600, 1200, 1201]).unwrap();
        let places: Vec<_> = (0..units.count())
            .map(|i| units.place(i).unwrap())
            .map(|place| (place.start, place.count))
            .collect();
        let expected = [(0, 600), (600, 600), (1200, 1), (1201, 600), (1801, 199)];
        assert_eq!(places, expected);
        assert_eq!(units.place(5), None);
        for sample in 0..2000 {
            let place = units.place(units.holding(sample)).unwrap();
            assert!((place.start..place.end()).contains(&sample));
        }
        assert_eq!(Units::with_cuts(600, 2000, &[]), Ok(Units::new(600, 2000)));
        for outside in [0, 2000, u64::MAX] {
            assert!(Units::with_cuts(600, 2000, &[outside]).is_err());
        }
        assert!(Units::with_cuts(0, 2000, &[]).is_err());
        assert!(Units::with_cuts(0, 2000, &[5]).is_err());
    }

    /// Cuts that change no unit change nothing else.
    #[test]
    fn cuts_where_units_begin() {
        let with = |cuts: &[u64]| Units::with_cuts(600, 2000, cuts).unwrap();
        assert_eq!(with(&[600]), Units::new(600, 2000));
        assert_eq!(with(&[600, 1200, 1800]), Units::new(600, 2000));
        assert_eq!(with(&[100, 700, 1300]), with(&[100]));
        assert_ne!(with(&[100, 600]), with(&[100]));
    }

    /// Against a count of all windows.
    #[test]
    fn units_within_a_second() {
        let slow = |units: &Units, length| {
            let starts: Vec<u64> = (0..units.count())
                .map(|i| units.place(i).unwrap().start)
                .collect();
            let within = |from: u64| {
                starts
                    .iter()
                    .filter(move |&&s| s >= from && s < from + length)
            };
            starts
                .iter()
                .map(|&from| within(from).count())
                .max()
                .unwrap()
        };
        let cuts: [&[u64]; 5] = [
            &[],
            &[5],
            &[995, 996, 997],
            &[40, 41, 990],
            &[333, 700, 705],
        ];
        for size in [1, 7, 10, 30, 100, 5000] {
            for cuts in cuts {
                let units = Units::with_cuts(size, 1000, cuts).unwrap();
                for length in [0, 1, 10, 95, 100, 2000] {
                    let right = slow(&units, length);
                    for enough in [1, 3, 8, 51, 5000, usize::MAX] {
                        let found = units.most_within(length, enough);
                        assert_eq!(found, right.min(enough), "{size} {cuts:?} {length}");
                    }
                }
            }
        }
        // Not one by one.
        let long = Units::new(24_000, 1 << 40);
        assert_eq!(long.most_within(48_000, 51), 2);
    }
}
