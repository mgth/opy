// SPDX-License-Identifier: Apache-2.0
// Copyright 2026 The OPY format authors

//! Section 8: CURVES, read in place like MOTION.

use crate::blocks::Fields;
use crate::motion::{LONGEST, ONE};
use crate::{Elements, Error};

const CURVES: Error = Error::InvalidMetadata("CURVES");

/// What a curve moves.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[allow(missing_docs)]
pub enum Property {
    Position = 0,
    Gain = 1,
    Size = 2,
}

/// The control points of a path, in the fixed point of 7.3. For a gain, only
/// the first coordinate counts.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Path {
    /// From P0 to P3.
    Line([[i64; 3]; 2]),
    /// P0, P1, P2, P3.
    Bezier([[i64; 3]; 4]),
}

/// A curve.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Curve {
    /// Element index.
    pub element: usize,
    /// What it moves.
    pub property: Property,
    /// First sample, from the start of the unit; it may be negative.
    pub begin: i64,
    /// Samples.
    pub duration: i64,
    /// Largest gap between the curve and the base ramps on one coordinate, in
    /// 1/1024, rounded up.
    pub deviation: u64,
    /// The path.
    pub path: Path,
    /// x1, y1, x2, y2 of the progress, or `None` if it is linear.
    pub progress: Option<[u16; 4]>,
}

impl Curve {
    /// The value at sample `t` of the unit, with the azimuth not reduced, or
    /// `None` if the base ramps hold there.
    pub fn at(&self, t: i64) -> Option<[i64; 3]> {
        let tau = t - self.begin;
        if !(0..self.duration).contains(&tau) {
            return None;
        }
        if tau == 0 {
            return Some(match self.path {
                Path::Line([p0, _]) => p0,
                Path::Bezier([p0, ..]) => p0,
            });
        }
        let w = tau * ONE / self.duration;
        let s = match self.progress {
            None => w,
            Some(points) => progress(points.map(fix), w),
        };
        Some(core::array::from_fn(|i| match self.path {
            Path::Line([p0, p3]) => mixto(p0[i], p3[i], s),
            Path::Bezier(p) => bezier(p.map(|p| p[i]), s),
        }))
    }
}

fn mixto(a: i64, b: i64, u: i64) -> i64 {
    a + (((b - a) * u + (1 << 29)) >> 30)
}

/// Points are below 2^31; so is every value on the way.
fn bezier([a, b, c, d]: [i64; 4], u: i64) -> i64 {
    let (e, f, g) = (mixto(a, b, u), mixto(b, c, u), mixto(c, d, u));
    let (h, i) = (mixto(e, f, u), mixto(f, g, u));
    mixto(h, i, u)
}

fn fix(k: u16) -> i64 {
    (i64::from(k) * (1 << 31) + 65_535) / 131_070
}

fn progress([x1, y1, x2, y2]: [i64; 4], w: i64) -> i64 {
    let mut lo = 0;
    for n in (0..30).rev() {
        if bezier([0, x1, x2, ONE], lo + (1 << n)) <= w {
            lo += 1 << n;
        }
    }
    bezier([0, y1, y2, ONE], lo)
}

/// The fields that every curve has, known or not.
struct Start {
    element: usize,
    property: u64,
    begin: i64,
    duration: i64,
}

/// A CURVES block, entirely checked.
#[derive(Debug, Clone)]
pub struct Curves<'a> {
    /// Before the first curve.
    start: CurveIter<'a>,
}

impl<'a> Curves<'a> {
    /// Reads the payload of a CURVES block in a unit of `count` samples, in a
    /// stream of `elements` elements. Without a payload, there is no curve.
    pub fn parse(payload: Option<&'a [u8]>, count: usize, elements: usize) -> Result<Self, Error> {
        let mut fields = Fields::new(payload.unwrap_or(&[0]));
        let left = fields.uv()?;
        let start = CurveIter { fields, left, elements, count };
        let mut rest = start.clone();
        let mut last: Option<Start> = None;
        while let Some((start, _)) = rest.read()? {
            if let Some(last) = last {
                let (a, b) = ((last.element, last.property), (start.element, start.property));
                if a > b || a == b && last.begin + last.duration > start.begin {
                    return Err(CURVES);
                }
            }
            last = Some(start);
        }
        Ok(Curves { start })
    }

    /// The curves that this decoder knows, in order. Unknown ones are left
    /// out.
    pub fn iter(&self) -> CurveIter<'a> {
        self.start.clone()
    }

    /// The largest number of curves of one property of one of these elements that begin
    /// in the unit. In the first unit of a stream, one that began earlier counts too.
    pub(crate) fn most_begun(&self, first: bool, counted: &Elements) -> u64 {
        let mut rest = self.start.clone();
        let (mut most, mut count, mut last) = (0, 0, None);
        while let Some((start, _)) = rest.read().ok().flatten() {
            let of = Some((start.element, start.property));
            if last != of {
                (last, count) = (of, 0);
            }
            let begins = first || start.begin >= 0;
            count += u64::from(begins && counted.holds(start.element));
            most = most.max(count);
        }
        most
    }

    pub(crate) fn cursor(&self, element: usize, property: Property) -> CurveCursor<'a> {
        let mut cursor = CurveCursor { curves: self.iter(), element, property, current: None };
        cursor.step();
        cursor
    }
}

impl<'a> IntoIterator for &Curves<'a> {
    type Item = Curve;
    type IntoIter = CurveIter<'a>;

    fn into_iter(self) -> CurveIter<'a> {
        self.iter()
    }
}

/// The curves of a [`Curves`].
#[derive(Debug, Clone)]
pub struct CurveIter<'a> {
    fields: Fields<'a>,
    left: u64,
    elements: usize,
    /// Samples in the unit, K.
    count: usize,
}

impl CurveIter<'_> {
    /// The next curve, and its content if this decoder knows it.
    fn read(&mut self) -> Result<Option<(Start, Option<Curve>)>, Error> {
        if self.left == 0 {
            return Ok(None);
        }
        self.left -= 1;
        let mut fields = self.fields.sized()?;
        let element = fields.element(self.elements)?;
        let property = fields.uv()?;
        let begin = fields.sv()?;
        let duration = fields.uv()?;
        if !(1..=LONGEST).contains(&duration) {
            return Err(CURVES);
        }
        let duration = duration as i64;
        // The curve touches the unit.
        if !(1 - duration..self.count as i64).contains(&begin) {
            return Err(CURVES);
        }
        let start = Start { element, property, begin, duration };
        let curve = Self::content(&mut fields, &start)?;
        Ok(Some((start, curve)))
    }

    fn content(fields: &mut Fields, start: &Start) -> Result<Option<Curve>, Error> {
        let property = match start.property {
            0 => Property::Position,
            1 => Property::Gain,
            2 => Property::Size,
            _ => return Ok(None),
        };
        let coordinates = if property == Property::Gain { 1 } else { 3 };
        let point = |fields: &mut Fields| {
            let mut point = [0; 3];
            for coordinate in &mut point[..coordinates] {
                *coordinate = fields.fixed(CURVES)?;
            }
            Ok::<_, Error>(point)
        };
        let deviation = fields.uv()?;
        let path = match fields.uv()? {
            1 => Path::Line([point(fields)?, point(fields)?]),
            2 => {
                let (p0, p3) = (point(fields)?, point(fields)?);
                Path::Bezier([p0, point(fields)?, point(fields)?, p3])
            }
            _ => return Ok(None),
        };
        let progress = match fields.uv()? {
            0 => None,
            1 => Some([27_525, 0, 65_535, 65_535]),
            2 => Some([0, 0, 38_010, 65_535]),
            3 => Some([27_525, 0, 38_010, 65_535]),
            15 => Some([fields.u16()?, fields.u16()?, fields.u16()?, fields.u16()?]),
            _ => return Ok(None),
        };
        Ok(Some(Curve {
            element: start.element,
            property,
            begin: start.begin,
            duration: start.duration,
            deviation,
            path,
            progress,
        }))
    }
}

impl CurveIter<'_> {
    /// The next curve of a property. The order of the curves is known to be
    /// right: nothing is read past the first one that comes after them.
    fn next_of(&mut self, element: usize, property: Property) -> Option<Curve> {
        let wanted = (element, property as u64);
        while let Some((start, curve)) = self.read().ok().flatten() {
            let found = (start.element, start.property);
            if found > wanted {
                self.left = 0;
            } else if found == wanted && curve.is_some() {
                return curve;
            }
        }
        None
    }
}

impl Iterator for CurveIter<'_> {
    type Item = Curve;

    fn next(&mut self) -> Option<Curve> {
        loop {
            // No error: `Curves::parse` has read it all.
            if let (_, Some(curve)) = self.read().ok().flatten()? {
                return Some(curve);
            }
        }
    }
}

/// Goes through the curves of one property of one element.
#[derive(Debug, Clone)]
pub(crate) struct CurveCursor<'a> {
    curves: CurveIter<'a>,
    element: usize,
    property: Property,
    current: Option<Curve>,
}

impl CurveCursor<'_> {
    fn step(&mut self) {
        self.current = self.curves.next_of(self.element, self.property);
    }

    pub fn at(&mut self, t: i64) -> Option<[i64; 3]> {
        while self.current.is_some_and(|curve| curve.begin + curve.duration <= t) {
            self.step();
        }
        self.current?.at(t)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use alloc::vec::Vec;

    /// Element 1: a position, two gains, a size, each still over 10 samples.
    #[test]
    fn cursors_stop_after_their_property() {
        let mut payload = Vec::from([4]);
        for (property, begin, coordinates) in [(0, 0, 3), (1, 0, 1), (1, 20, 1), (2, 0, 3)] {
            let mut curve = Vec::from([1, property, 2 * begin, 10, 0, 1]);
            curve.resize(curve.len() + 2 * coordinates + 1, 0);
            payload.push(curve.len() as u8);
            payload.extend(curve);
        }
        let curves = Curves::parse(Some(&payload), 100, 3).unwrap();
        // Curves left unread once the cursor has started, then at its end.
        let unread = |cursor: &CurveCursor| {
            let (mut fields, mut count) = (cursor.curves.fields.clone(), 0);
            while fields.sized().is_ok() {
                count += 1;
            }
            count
        };
        let cases = [
            (0, Property::Size, 3, 3),
            (1, Property::Position, 3, 2),
            (1, Property::Gain, 2, 0),
            (1, Property::Size, 0, 0),
            (2, Property::Position, 0, 0),
        ];
        for (element, property, at_start, at_end) in cases {
            let mut cursor = curves.cursor(element, property);
            assert_eq!(unread(&cursor), at_start);
            let covered = (0..100).filter(|&t| cursor.at(t).is_some()).count();
            assert_eq!(
                covered,
                curves.iter().filter(|c| (c.element, c.property) == (element, property)).count()
                    * 10
            );
            assert_eq!(unread(&cursor), at_end);
        }
    }
}
