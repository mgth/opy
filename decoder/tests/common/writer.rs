// SPDX-License-Identifier: Apache-2.0
// Copyright 2026 The OPY format authors

//! A small writer of metadata, for the tests only, and a second reading of
//! sections 7 and 8 to compare with: one pass over the whole programme, in
//! 128-bit integers, without units.

use super::*;
use opy_decoder::{Codes, Curve, Event, GainCode, Grid, Path, Property, System};

pub fn put_sv(out: &mut Vec<u8>, value: i64) {
    let twice = 2 * value.unsigned_abs();
    put_uv(out, if value < 0 { twice - 1 } else { twice });
}

pub fn put_str(out: &mut Vec<u8>, text: &str) {
    put_uv(out, text.len() as u64);
    out.extend_from_slice(text.as_bytes());
}

/// Bytes after their length.
pub fn sized(bytes: &[u8]) -> Vec<u8> {
    [&uvs(&[bytes.len() as u64]), bytes].concat()
}

pub fn grid_bytes(grid: &Grid) -> Vec<u8> {
    let [x, y, z] = grid.position.map(u64::from);
    let system = u64::from(grid.system == System::Polar);
    uvs(&[system, x, y, z, grid.size.into(), grid.gain.into(), grid.scalar.into()])
}

/// A PROGRAMME payload: objects without names, all on grid 0.
pub fn programme_bytes(grid: &Grid, elements: usize) -> Vec<u8> {
    let mut out = Vec::new();
    put_str(&mut out, "tests");
    out.extend(uvs(&[0, 0, 0, 1]));
    out.extend(sized(&grid_bytes(grid)));
    (0..elements).for_each(|_| out.extend(sized(&uvs(&[1, 0, 0]))));
    // No group, presentation or source.
    out.extend([0, 0, 0]);
    out
}

/// `mask` and values of 7.1. In a state, `ramps` gives what follows the value
/// of each ramping property.
fn put_codes(codes: &Codes, ramps: Option<[Option<Vec<u8>>; 3]>) -> Vec<u8> {
    let number = |value: Option<u64>| value.map(|value| uvs(&[value]));
    let flag = |value: Option<bool>| number(value.map(u64::from));
    let values: [Option<Vec<u8>>; 13] = [
        codes.position.map(|code| {
            let mut out = Vec::new();
            code.iter().for_each(|&c| put_sv(&mut out, c));
            out
        }),
        codes.gain.map(|code| match code {
            GainCode::Silence => vec![0],
            GainCode::Level(c) if c >= 0 => uvs(&[(2 * c) as u64 + 1]),
            GainCode::Level(c) => uvs(&[(-2 * c) as u64]),
        }),
        codes.size.map(|code| uvs(&code.map(|c| c as u64))),
        flag(codes.active),
        number(codes.importance),
        flag(codes.snap),
        number(codes.zones),
        number(codes.screen),
        number(codes.depth),
        number(codes.decorrelation),
        number(codes.divergence),
        number(codes.content),
        flag(codes.no_trim),
    ];
    let mask_of = |present: &mut dyn Iterator<Item = bool>| {
        present.enumerate().map(|(bit, present)| u64::from(present) << bit).sum::<u64>()
    };
    let mut out = uvs(&[mask_of(&mut values.iter().map(Option::is_some))]);
    if let Some(ramps) = &ramps {
        put_uv(&mut out, mask_of(&mut ramps.iter().map(Option::is_some)));
    }
    for (bit, value) in values.iter().enumerate() {
        out.extend(value.iter().flatten());
        if let Some(Some(ramp)) = ramps.as_ref().and_then(|ramps| ramps.get(bit)) {
            out.extend(ramp);
        }
    }
    out
}

pub fn event_bytes(delay: usize, event: &Event) -> Vec<u8> {
    let mut out = uvs(&[delay as u64, event.ramp.into()]);
    out.extend(put_codes(&event.codes, None));
    out
}

/// A ramping property: the law of 7.3, written again.
#[derive(Clone)]
struct Moving {
    from: Vec<i128>,
    to: Vec<i128>,
    begin: i128,
    length: i128,
}

impl Moving {
    fn new(value: &[i128]) -> Self {
        Moving { from: value.to_vec(), to: value.to_vec(), begin: 0, length: 0 }
    }

    fn ramping(&self, t: usize) -> bool {
        t as i128 - self.begin < self.length
    }
}

const TURN: i128 = 1 << 30;

fn law(from: i128, to: i128, tau: i128, l: i128) -> i128 {
    from + ((to - from) * tau * 2 + l).div_euclid(2 * l)
}

fn fixed(code: i64, denominator: u64) -> i128 {
    let d = i128::from(denominator);
    (i128::from(code) * (1 << 31) + d).div_euclid(2 * d)
}

/// An element followed over the whole programme.
#[derive(Clone)]
pub struct Model {
    grid: Grid,
    /// The last code given to each property, if any.
    codes: Codes,
    moving: [Moving; 3],
}

/// Position, gain (level and fade) and size.
pub type Moved = [Vec<i64>; 3];

impl Model {
    pub fn new(grid: &Grid) -> Self {
        let distance = if grid.system == System::Polar { TURN } else { 0 };
        Model {
            grid: *grid,
            codes: Codes::default(),
            moving: [
                Moving::new(&[0, 0, distance]),
                Moving::new(&[0, TURN]),
                Moving::new(&[0, 0, 0]),
            ],
        }
    }

    fn turn_back(&self, property: usize, mut value: Vec<i128>) -> Vec<i128> {
        if property == 0 && self.grid.system == System::Polar {
            while value[0] >= TURN / 2 {
                value[0] -= TURN;
            }
            while value[0] < -TURN / 2 {
                value[0] += TURN;
            }
        }
        value
    }

    fn value(&self, property: usize, t: usize) -> Vec<i128> {
        let m = &self.moving[property];
        if m.ramping(t) {
            let tau = t as i128 - m.begin;
            return m.from.iter().zip(&m.to).map(|(&a, &b)| law(a, b, tau, m.length)).collect();
        }
        if property == 1 && m.to[1] == 0 {
            return vec![0, 0];
        }
        self.turn_back(property, m.to.clone())
    }

    pub fn moved(&self, t: usize) -> Moved {
        [0, 1, 2].map(|p| self.value(p, t).iter().map(|&v| v as i64).collect())
    }

    pub fn codes(&self) -> &Codes {
        &self.codes
    }

    pub fn event(&mut self, t: usize, event: &Event) {
        let (codes, grid) = (&event.codes, self.grid);
        let mut to: [Option<Vec<i128>>; 3] = [None, None, None];
        to[0] =
            codes.position.map(|c| (0..3).map(|i| fixed(c[i], grid.position[i].into())).collect());
        to[2] = codes.size.map(|c| c.iter().map(|&c| fixed(c, grid.size.into())).collect());
        let mut from = [0, 1, 2].map(|p| self.turn_back(p, self.value(p, t)));
        to[1] = codes.gain.map(|code| match code {
            GainCode::Silence => vec![from[1][0], 0],
            GainCode::Level(c) => {
                let level = fixed(c, 256 * u64::from(grid.gain));
                if from[1][1] == 0 {
                    from[1][0] = level;
                }
                vec![level, TURN]
            }
        });
        for ((moving, from), to) in self.moving.iter_mut().zip(from).zip(to) {
            if let Some(to) = to {
                *moving = Moving { from, to, begin: t as i128, length: event.ramp.into() };
            }
        }
        let kept = &mut self.codes;
        kept.position = codes.position.or(kept.position);
        kept.gain = codes.gain.or(kept.gain);
        kept.size = codes.size.or(kept.size);
        kept.active = codes.active.or(kept.active);
        kept.importance = codes.importance.or(kept.importance);
        kept.snap = codes.snap.or(kept.snap);
        kept.zones = codes.zones.or(kept.zones);
        kept.screen = codes.screen.or(kept.screen);
        kept.depth = codes.depth.or(kept.depth);
        kept.decorrelation = codes.decorrelation.or(kept.decorrelation);
        kept.divergence = codes.divergence.or(kept.divergence);
        kept.content = codes.content.or(kept.content);
        kept.no_trim = codes.no_trim.or(kept.no_trim);
    }

    /// The state of 7.2 for a unit that starts at `t`, events at `t` not
    /// applied.
    pub fn state_bytes(&self, t: usize) -> Vec<u8> {
        let ramps = [0, 1, 2].map(|p| {
            let m = &self.moving[p];
            m.ramping(t).then(|| {
                let mut out = uvs(&[(t as i128 - m.begin) as u64, m.length as u64]);
                put_sv(&mut out, m.from[0] as i64);
                if p == 1 {
                    put_uv(&mut out, m.from[1] as u64);
                } else {
                    m.from[1..].iter().for_each(|&v| put_sv(&mut out, v as i64));
                }
                out
            })
        });
        put_codes(&self.codes, Some(ramps))
    }
}

/// The record of an element in the unit that holds samples `first` to
/// `end - 1`. `events` are those of the whole programme, in time order.
/// `model` has followed the units before, and follows this one.
pub fn record_bytes(
    element: usize,
    model: &mut Model,
    events: &[(usize, Event)],
    first: usize,
    end: usize,
) -> Vec<u8> {
    let mut record = sized(&model.state_bytes(first));
    let inside: Vec<_> = events.iter().filter(|(t, _)| (first..end).contains(t)).collect();
    put_uv(&mut record, inside.len() as u64);
    let mut last = first;
    for (t, event) in inside {
        record.extend(sized(&event_bytes(t - last, event)));
        model.event(*t, event);
        last = *t;
    }
    [uvs(&[element as u64]), sized(&record)].concat()
}

/// The points of the progress codes 1, 2 and 3.
pub const NAMED: [[u16; 4]; 3] =
    [[27_525, 0, 65_535, 65_535], [0, 0, 38_010, 65_535], [27_525, 0, 38_010, 65_535]];

/// A curve whose `begin` counts from the start of the programme, written for
/// the unit that starts at `first`.
pub fn curve_bytes(curve: &Curve, first: usize) -> Vec<u8> {
    let (property, coordinates) = match curve.property {
        Property::Position => (0, 3),
        Property::Gain => (1, 1),
        Property::Size => (2, 3),
    };
    let mut out = uvs(&[curve.element as u64, property]);
    put_sv(&mut out, curve.begin - first as i64);
    out.extend(uvs(&[curve.duration as u64, curve.deviation]));
    let (code, points) = match curve.path {
        Path::Line([p0, p3]) => (1, vec![p0, p3]),
        Path::Bezier([p0, p1, p2, p3]) => (2, vec![p0, p3, p1, p2]),
    };
    put_uv(&mut out, code);
    for point in points {
        point[..coordinates].iter().for_each(|&v| put_sv(&mut out, v));
    }
    match curve.progress {
        None => out.push(0),
        Some(points) if NAMED.contains(&points) => {
            out.push(1 + NAMED.iter().position(|&named| named == points).unwrap() as u8);
        }
        Some(points) => {
            out.push(15);
            points.iter().for_each(|x| out.extend(x.to_le_bytes()));
        }
    }
    out
}

/// The formulas of section 8 in 128 bits, with the search of the progress
/// written as its definition: the largest position not beyond w.
pub fn curve_by_definition(curve: &Curve, tau: i128) -> Vec<i64> {
    const T: i128 = 1 << 30;
    let mixto = |a: i128, b: i128, u: i128| a + (((b - a) * u + (1 << 29)) >> 30);
    let bez = |p: [i128; 4], u: i128| {
        let mut p = p.to_vec();
        while p.len() > 1 {
            p = p.windows(2).map(|w| mixto(w[0], w[1], u)).collect();
        }
        p[0]
    };
    let w = tau * T / i128::from(curve.duration);
    let s = match curve.progress {
        None => w,
        Some(points) => {
            let [x1, y1, x2, y2] = points.map(|k| (i128::from(k) * (1 << 31) + 65_535) / 131_070);
            let (mut low, mut high) = (0, T);
            while high - low > 1 {
                let middle = (low + high) / 2;
                if bez([0, x1, x2, T], middle) <= w {
                    low = middle;
                } else {
                    high = middle;
                }
            }
            bez([0, y1, y2, T], low)
        }
    };
    (0..3)
        .map(|i| match curve.path {
            _ if tau == 0 => match curve.path {
                Path::Line(p) => p[0][i],
                Path::Bezier(p) => p[0][i],
            },
            Path::Line([a, b]) => mixto(a[i].into(), b[i].into(), s) as i64,
            Path::Bezier(p) => bez(p.map(|p| p[i].into()), s) as i64,
        })
        .collect()
}

/// A programme of silent objects with metadata.
pub struct Scene {
    pub grid: Grid,
    pub total: usize,
    /// By element, in time order.
    pub events: Vec<Vec<(usize, Event)>>,
    /// In order of element, property and time, `begin` from the start. The
    /// deviations are found by `write`.
    pub curves: Vec<Curve>,
}

impl Scene {
    /// The deviation of section 8.
    pub fn deviation(&self, curve: &Curve) -> u64 {
        let mut model = Model::new(&self.grid);
        let mut events = self.events[curve.element].iter().peekable();
        let (property, coordinates) = match curve.property {
            Property::Position => (0, 3),
            Property::Gain => (1, 1),
            Property::Size => (2, 3),
        };
        let mut largest = 0;
        for t in curve.begin..curve.begin + curve.duration {
            while let Some((time, event)) = events.next_if(|(time, _)| *time as i64 <= t) {
                model.event(*time, event);
            }
            let base = &model.moved(t as usize)[property];
            let value = curve_by_definition(curve, (t - curve.begin).into());
            for i in 0..coordinates {
                let mut gap = i128::from(value[i] - base[i]).abs();
                if (property, i, self.grid.system) == (0, 0, System::Polar) {
                    gap %= TURN;
                    gap = gap.min(TURN - gap);
                }
                largest = largest.max(gap);
            }
        }
        (largest as u64).div_ceil(1 << 20)
    }

    /// Writes the scene in units of `unit_size` samples.
    pub fn write(&self, unit_size: usize) -> Vec<u8> {
        let elements = self.events.len();
        let size = unit_size as u64;
        let head = head_payload(0, size, 64, self.total as u64, elements as u64);
        let mut blocks = vec![block(2, &programme_bytes(&self.grid, elements))];
        let written: Vec<Curve> =
            self.curves.iter().map(|c| Curve { deviation: self.deviation(c), ..*c }).collect();
        let mut models = vec![Model::new(&self.grid); elements];
        for (index, first) in (0..self.total).step_by(unit_size).enumerate() {
            let end = (first + unit_size).min(self.total);
            let mut motion = uvs(&[elements as u64]);
            for (element, model) in models.iter_mut().enumerate() {
                motion.extend(record_bytes(element, model, &self.events[element], first, end));
            }
            let touching: Vec<_> = written
                .iter()
                .filter(|c| c.begin < end as i64 && c.begin + c.duration > first as i64)
                .collect();
            let mut curves = uvs(&[touching.len() as u64]);
            touching.iter().for_each(|c| curves.extend(sized(&curve_bytes(c, first))));

            let mut inside: Vec<_> = (0..elements).map(|e| audio(e as u64, &[])).collect();
            inside.push(block(4, &motion));
            if !touching.is_empty() {
                inside.push(block(6, &curves));
            }
            blocks.push(unit(index as u64, first as u64, (end - first) as u64, 0, &inside));
        }
        file(&head, &blocks)
    }
}
