// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright 2026 The OPY format authors

//! A scene made from the input, written as a stream by the tests of the
//! decoder, and read back: every value must be that of their model, which
//! follows the scene in one pass, and must not depend on the units. This
//! covers polar coordinates and curves, which the encoder does not read.

use crate::common::writer::{curve_by_definition, Model, Scene, NAMED};
use opy_decoder::{
    Codes, Curve, Event, Gain, GainCode, Grid, Path, Property, Reader, System, Values, ONE,
};

const MOST_EVENTS: usize = 40;
const MOST_CURVES: usize = 10;
/// In samples: their deviation is looked for at each one.
const LONGEST_CURVE: usize = 1024;

/// Numbers from the input, 0 once it has ended.
struct Input<'a>(&'a [u8]);

impl Input<'_> {
    fn byte(&mut self) -> usize {
        self.below(256)
    }

    fn below(&mut self, bound: usize) -> usize {
        self.wide(bound as u64) as usize
    }

    /// A number below `bound`, at most 2^32, from as many bytes as it needs. The
    /// same on a host of 32 bits.
    fn wide(&mut self, bound: u64) -> u64 {
        let (mut value, mut reach) = (0, 1);
        while reach < bound {
            let (&byte, rest) = self.0.split_first().unwrap_or((&0, &[]));
            self.0 = rest;
            value = value << 8 | u64::from(byte);
            reach <<= 8;
        }
        value % bound
    }

    fn pick<T: Copy>(&mut self, values: &[T]) -> T {
        values[self.below(values.len())]
    }

    /// From -(bound - 1) to bound - 1.
    fn signed(&mut self, bound: u64) -> i64 {
        self.wide(2 * bound - 1) as i64 - (bound as i64 - 1)
    }

    fn some<T>(&mut self, mask: usize, bit: u32, value: impl FnOnce(&mut Self) -> T) -> Option<T> {
        (mask >> bit & 1 == 1).then(|| value(self))
    }
}

fn denominator(input: &mut Input) -> u32 {
    input.pick(&[1, 2, 3, 7, 15, 31, 62, 100, 3600, 65_535, 1 << 24])
}

fn event(input: &mut Input, grid: &Grid) -> Event {
    let ramp = input.pick(&[0, 0, 1, 2, 3, 40, 41, 100, 255, 1 << 28]);
    let mask = input.byte();
    let more = if mask >> 7 == 1 { input.byte() } else { 0 };
    let codes = Codes {
        position: input.some(mask, 0, |i| grid.position.map(|d| i.signed(2 * u64::from(d)))),
        gain: input.some(mask, 1, |i| match i.byte() % 3 {
            0 => GainCode::Silence,
            _ => GainCode::Level(i.signed(128 * u64::from(grid.gain))),
        }),
        size: input.some(mask, 2, |i| [0; 3].map(|_| i.wide(2 * u64::from(grid.size)) as i64)),
        active: input.some(mask, 3, |i| i.byte() & 1 == 1),
        importance: input.some(mask, 4, |i| i.byte() as u64),
        snap: input.some(mask, 5, |i| i.byte() & 1 == 1),
        zones: input.some(mask, 6, |i| i.byte() as u64),
        screen: input.some(more, 0, |i| i.byte() as u64),
        depth: input.some(more, 1, |i| i.byte() as u64),
        decorrelation: input.some(more, 2, |i| i.byte() as u64),
        divergence: input.some(more, 3, |i| i.byte() as u64),
        content: input.some(more, 4, |i| i.byte() as u64),
        no_trim: input.some(more, 5, |i| i.byte() & 1 == 1),
    };
    Event { time: 0, ramp, codes }
}

/// A curve before its place and its ends are known: they come from the base.
struct Shape {
    element: usize,
    property: Property,
    /// Which of the places where it may begin, then end.
    ends: [usize; 2],
    /// Turns added to the azimuth of its ends.
    turns: [i64; 2],
    control: Option<[[i64; 3]; 2]>,
    progress: Option<[u16; 4]>,
}

fn shape(input: &mut Input, elements: usize) -> Shape {
    let element = input.below(elements);
    let property = input.pick(&[Property::Position, Property::Gain, Property::Size]);
    let ends = [input.byte(), input.byte()];
    let turns = input.pick(&[[0, 0], [0, 1], [-1, 0], [1, -1]]);
    let mut point = || {
        let mut point = [0; 3].map(|_| input.signed(1 << 31));
        if property == Property::Gain {
            point = [point[0], 0, 0];
        }
        point
    };
    let points = [point(), point()];
    let control = (input.byte() % 2 == 1).then_some(points);
    let progress = match input.byte() % 6 {
        0 | 1 => None,
        code @ 2..=4 => Some(NAMED[code - 2]),
        _ => Some([0; 4].map(|_| input.below(65_536) as u16)),
    };
    Shape { element, property, ends, turns, control, progress }
}

/// The base values of an element at these samples, in order.
fn base(grid: &Grid, events: &[(usize, Event)], times: &[usize]) -> Vec<[Vec<i64>; 3]> {
    let mut model = Model::new(grid);
    let mut events = events.iter().peekable();
    let at = |&t: &usize| {
        while let Some((time, event)) = events.next_if(|(time, _)| *time <= t) {
            model.event(*time, event);
        }
        model.moved(t).map(|value| value.to_vec())
    };
    times.iter().map(at).collect()
}

/// The curve that an encoder may write (section 8): it begins and ends where a ramp
/// of the property does, with the value of the base. `None` if there is no such one.
fn placed(shape: &Shape, grid: &Grid, events: &[(usize, Event)], total: usize) -> Option<Curve> {
    let property = shape.property;
    let given = |event: &Event| match property {
        Property::Position => event.codes.position.is_some(),
        Property::Gain => event.codes.gain.is_some(),
        Property::Size => event.codes.size.is_some(),
    };
    let ramps: Vec<_> = events.iter().filter(|(_, event)| given(event)).collect();
    let mut places = Vec::new();
    for (i, (time, event)) in ramps.iter().enumerate() {
        places.push(*time);
        let end = time + event.ramp as usize;
        if ramps.get(i + 1).is_none_or(|(next, _)| end <= *next) {
            places.push(end); // not cut by the next one
        }
    }
    places.sort_unstable();
    places.dedup();
    let choose = |places: &[usize], i: usize| places.get(i % places.len().max(1)).copied();
    let begins: Vec<_> = places.iter().copied().filter(|&t| t < total).collect();
    let begin = choose(&begins, shape.ends[0])?;
    places.retain(|&t| t > begin && t <= begin + LONGEST_CURVE);
    let end = choose(&places, shape.ends[1])?;

    // Nothing plays after `total`.
    let mut times: Vec<usize> = (begin..end.min(total)).collect();
    times.push(end);
    let values = base(grid, events, &times);
    if property == Property::Gain && values.iter().any(|value| value[1][1] != ONE) {
        return None;
    }
    let of = |values: &[Vec<i64>; 3], turns: i64| match property {
        Property::Position => {
            let turns = if grid.system == System::Polar { turns * ONE } else { 0 };
            [values[0][0] + turns, values[0][1], values[0][2]]
        }
        Property::Gain => [values[1][0], 0, 0],
        Property::Size => [values[2][0], values[2][1], values[2][2]],
    };
    let first = of(values.first()?, shape.turns[0]);
    let last = of(values.last()?, shape.turns[1]);
    let path = match shape.control {
        None => Path::Line([first, last]),
        Some([a, b]) => Path::Bezier([first, a, b, last]),
    };
    let (element, progress) = (shape.element, shape.progress);
    let (begin, duration) = (begin as i64, (end - begin) as i64);
    Some(Curve { element, property, begin, duration, deviation: 0, path, progress })
}

fn scene(input: &mut Input) -> (Scene, usize) {
    let grid = Grid {
        system: input.pick(&[System::Polar, System::Cartesian]),
        position: [0; 3].map(|_| denominator(input)),
        size: denominator(input),
        gain: denominator(input),
        scalar: denominator(input),
    };
    let total = 1 + input.below(256);
    let unit_size = 1 + input.below(total);
    let elements = 1 + input.below(3);
    let mut events = vec![Vec::new(); elements];
    let mut shapes = Vec::new();
    while !input.0.is_empty() {
        if input.byte().is_multiple_of(4) {
            if shapes.len() < MOST_CURVES {
                shapes.push(shape(input, elements));
            }
            continue;
        }
        let element = input.below(elements);
        // Often on the first sample of a unit.
        let time = input.below(total);
        let time = if input.byte().is_multiple_of(2) { time - time % unit_size } else { time };
        if events[element].len() < MOST_EVENTS {
            events[element].push((time, Event { time, ..event(input, &grid) }));
        }
    }
    events.iter_mut().for_each(|events| events.sort_by_key(|(time, _)| *time));
    let placed = |shape: &Shape| placed(shape, &grid, &events[shape.element], total);
    let mut curves: Vec<Curve> = shapes.iter().filter_map(placed).collect();
    let place = |curve: &Curve| (curve.element, curve.property as usize);
    curves.sort_by_key(|curve| (place(curve), curve.begin));
    curves.dedup_by(|next, last| {
        place(next) == place(last) && next.begin < last.begin + last.duration
    });
    (Scene { grid, total, events, curves }, unit_size)
}

/// Every value of an element, each unit read alone.
fn play(file: &[u8], element: usize, with_curves: bool) -> Vec<Values> {
    let mut reader = Reader::open(file).unwrap();
    let programme = reader.programme().unwrap();
    let mut values = Vec::new();
    while let Some(unit) = reader.next_unit().unwrap() {
        let motion = unit.motion(programme.as_ref()).unwrap().unwrap();
        let curves = unit.curves(reader.head()).unwrap();
        let mut track = match with_curves {
            true => motion.track_with_curves(element, &curves).unwrap(),
            false => motion.track(element).unwrap(),
        };
        values.extend((0..unit.count).map(|t| track.at(t)));
    }
    values
}

/// The curves of each unit are those that touch it, with their fields.
fn curves_as_written(file: &[u8], scene: &Scene) {
    let written = scene.curves.iter().map(|c| Curve { deviation: scene.deviation(c), ..*c });
    let written: Vec<_> = written.collect();
    let mut reader = Reader::open(file).unwrap();
    let mut first = 0;
    while let Some(unit) = reader.next_unit().unwrap() {
        let end = first + unit.count as i64;
        let touching = written.iter().filter(|c| c.begin < end && c.begin + c.duration > first);
        let expected = touching.map(|c| Curve { begin: c.begin - first, ..*c });
        assert!(unit.curves(reader.head()).unwrap().iter().eq(expected), "other curves");
        first = end;
    }
}

/// Returns how many curves there were.
pub fn check(data: &[u8]) -> usize {
    let (scene, unit_size) = scene(&mut Input(data));
    let (in_one, in_units) = (scene.write(scene.total), scene.write(unit_size));
    curves_as_written(&in_one, &scene);
    curves_as_written(&in_units, &scene);
    for element in 0..scene.events.len() {
        let mut model = Model::new(&scene.grid);
        let mut events = scene.events[element].iter().peekable();
        let base = play(&in_one, element, false);
        assert!(play(&in_units, element, false) == base, "it depends on the units");
        let curved = play(&in_one, element, true);
        assert!(play(&in_units, element, true) == curved, "it depends on the units");
        for (t, (base, curved)) in base.iter().zip(&curved).enumerate() {
            while let Some((_, event)) = events.next_if(|(time, _)| *time == t) {
                model.event(t, event);
            }
            compare(&scene, element, &model, t, base, curved);
        }
    }
    scene.curves.len()
}

fn compare(scene: &Scene, element: usize, model: &Model, t: usize, base: &Values, curved: &Values) {
    let codes = model.codes();
    let [position, gain, size] = model.moved(t);
    let three = |v: &[i64]| [v[0], v[1], v[2]];
    let mut expected = Values {
        position: three(&position),
        gain: Gain { level: gain[0], fade: gain[1] },
        size: three(&size),
        active: codes.active.unwrap_or(true),
        importance: codes.importance.unwrap_or(scene.grid.scalar.into()),
        snap: codes.snap.unwrap_or(false),
        zones: codes.zones.unwrap_or(0),
        screen: codes.screen.unwrap_or(0),
        depth: codes.depth.unwrap_or(0),
        decorrelation: codes.decorrelation.unwrap_or(0),
        divergence: codes.divergence.unwrap_or(0),
        content: codes.content.unwrap_or(0),
        no_trim: codes.no_trim.unwrap_or(false),
    };
    assert_eq!(*base, expected, "element {element}, sample {t}");
    for curve in scene.curves.iter().filter(|curve| curve.element == element) {
        let tau = t as i64 - curve.begin;
        if (0..curve.duration).contains(&tau) {
            let value = three(&curve_by_definition(curve, tau.into()));
            match curve.property {
                Property::Position => expected.position = value,
                Property::Gain => expected.gain.level = value[0],
                Property::Size => expected.size = value,
            }
            if (curve.property, scene.grid.system) == (Property::Position, System::Polar) {
                let azimuth = &mut expected.position[0];
                *azimuth = (*azimuth + ONE / 2).rem_euclid(ONE) - ONE / 2;
            }
        }
    }
    assert_eq!(*curved, expected, "element {element}, sample {t}, with curves");
}
