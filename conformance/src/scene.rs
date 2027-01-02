// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright 2026 The OPY format authors

//! Accepted streams of sections 6 to 9, over silent audio. The expected values
//! come from `Model`, which follows the whole programme in one pass, without
//! units and without reading the stream.

use crate::common::dump::{sequences, Output};
use crate::common::writer::*;
use crate::common::*;
use crate::gains::{gains_block, records, Sequence};
use crate::Accepted;
use opy_decoder::{
    Codes, Curve, Element, Event, Gain, GainCode, Grid, Group, Kind, Measurement, Normalisation,
    Path, Presentation, Programme, Property, Role, Source, SourceStream, System, Values, ONE,
};

pub const ROOM: Grid =
    Grid { system: System::Cartesian, position: [31, 31, 15], size: 31, gain: 1, scalar: 32 };
const POLAR: Grid =
    Grid { system: System::Polar, position: [3600, 3600, 100], size: 90, gain: 4, scalar: 100 };
/// Denominators that divide nothing, and the largest one.
const ODD: Grid =
    Grid { system: System::Cartesian, position: [3, 7, 1 << 24], size: 13, gain: 3, scalar: 9 };

pub fn at(time: usize, ramp: u32, codes: Codes) -> (usize, Event) {
    (time, Event { time, ramp, codes })
}

pub fn position(x: i64, y: i64, z: i64) -> Codes {
    Codes { position: Some([x, y, z]), ..Codes::default() }
}

pub fn gain(code: i64) -> Codes {
    Codes { gain: Some(GainCode::Level(code)), ..Codes::default() }
}

pub fn size(a: i64, b: i64, c: i64) -> Codes {
    Codes { size: Some([a, b, c]), ..Codes::default() }
}

const SILENCE: Codes = Codes {
    gain: Some(GainCode::Silence),
    position: None,
    size: None,
    active: None,
    importance: None,
    snap: None,
    zones: None,
    screen: None,
    depth: None,
    decorrelation: None,
    divergence: None,
    content: None,
    no_trim: None,
};

/// A PROGRAMME payload that says what `programme` holds, each structure with
/// `more` after its fields.
pub fn programme_payload(programme: &Programme, more: &[u8]) -> Vec<u8> {
    let mut out = Vec::new();
    put_str(&mut out, programme.tool);
    put_sv(&mut out, programme.start);
    out.extend(uvs(&programme.frame_rate.unwrap_or([0, 0])));
    let mut put_list = |items: Vec<Vec<u8>>, counted: bool| {
        if counted {
            put_uv(&mut out, items.len() as u64);
        }
        items.iter().for_each(|item| out.extend(sized(&[item, more].concat())));
    };
    put_list(programme.grids.iter().map(grid_bytes).collect(), true);
    let element = |element: &Element| {
        let (kind, rest) = match element.kind {
            Kind::Channel { label, pose } => {
                let mut rest = uvs(&[label.into(), u64::from(pose.is_some())]);
                pose.iter().flatten().for_each(|&angle| put_sv(&mut rest, angle));
                (0, rest)
            }
            Kind::Object => (1, vec![]),
            Kind::Ambisonic { order, component, normalisation } => {
                let norm = u64::from(normalisation == Normalisation::N3d);
                (2, uvs(&[order, component, norm]))
            }
        };
        let mut out = uvs(&[kind, element.grid as u64]);
        put_str(&mut out, element.name);
        [out, rest].concat()
    };
    put_list(programme.elements.iter().map(element).collect(), false);
    let members = |out: &mut Vec<u8>, elements: &[u8]| {
        put_uv(out, elements.len() as u64);
        elements.iter().for_each(|&element| put_uv(out, element.into()));
    };
    let group = |group: &Group| {
        let mut out = uvs(&[group.role as u64]);
        put_str(&mut out, group.language);
        put_str(&mut out, group.name);
        group.gain_range.iter().for_each(|&gain| put_sv(&mut out, gain));
        members(&mut out, &group.elements);
        out
    };
    put_list(programme.groups.iter().map(group).collect(), true);
    let presentation = |presentation: &Presentation| {
        let mut out = Vec::new();
        put_str(&mut out, presentation.name);
        put_str(&mut out, presentation.language);
        members(&mut out, &presentation.elements);
        put_uv(&mut out, presentation.measurements.len() as u64);
        for measurement in &presentation.measurements {
            put_uv(&mut out, measurement.kind);
            put_sv(&mut out, measurement.value);
        }
        put_uv(&mut out, presentation.level.into());
        // Later fields come after all the known ones.
        if !(more.is_empty() && presentation.gains.is_empty()) {
            put_uv(&mut out, presentation.gains.len() as u64);
        }
        for gains in &presentation.gains {
            let mut one = uvs(&[gains.sequence, gains.strength, 0]); // of the whole of it
            put_str(&mut one, gains.label);
            out.extend(sized(&[&one, more].concat()));
        }
        out
    };
    put_list(programme.presentations.iter().map(presentation).collect(), true);
    let origin = |origin: &SourceStream| {
        let mut out = Vec::new();
        put_str(&mut out, origin.format);
        out.push(u8::from(origin.lossy) | u8::from(origin.rounded) << 1);
        members(&mut out, &origin.elements);
        out
    };
    put_list(programme.sources.iter().map(origin).collect(), true);
    out.extend(more);
    out
}

/// Objects without names, by their grids.
pub fn objects(grids: Vec<Grid>, grid_of: &[usize]) -> Programme<'static> {
    let every = (0..grid_of.len() as u8).collect();
    let elements = grid_of.iter().map(|&grid| Element { kind: Kind::Object, grid, name: "" });
    Programme {
        tool: "opy-conformance",
        start: 0,
        frame_rate: None,
        elements: elements.collect(),
        grids,
        groups: vec![],
        presentations: vec![],
        sources: vec![SourceStream {
            format: "synthetic",
            lossy: false,
            rounded: false,
            elements: every,
        }],
    }
}

/// A programme of silent elements. All its times count from the start of a
/// longer one, of which the file holds the samples from `origin` on.
pub struct Film {
    pub programme: Programme<'static>,
    pub origin: usize,
    /// The payload of HEAD, if it is not the usual one.
    pub head: Option<Vec<u8>>,
    /// By unit, its AUDIO blocks, then all the samples. Silent if there is none.
    pub sound: Option<(Vec<Vec<Vec<u8>>>, Samples)>,
    /// Samples per unit.
    pub units: Vec<usize>,
    /// By element, in time order.
    pub events: Vec<Vec<(usize, Event)>>,
    /// In the order of section 8. The deviations are found when writing.
    pub curves: Vec<Curve>,
    /// Time from the start of the file, or `None` at file level; source, tag, bytes.
    pub sources: Vec<(Option<usize>, usize, &'static str, Vec<u8>)>,
    /// In the order of their numbers.
    pub gains: Vec<Sequence>,
    /// Bytes after the fields of every structure, 0 of them or some.
    pub more: &'static [u8],
}

impl Film {
    pub fn new(
        grid: Grid,
        total: usize,
        unit_size: usize,
        events: Vec<Vec<(usize, Event)>>,
    ) -> Self {
        let programme = objects(vec![grid], &vec![0; events.len()]);
        let (curves, sources) = (vec![], vec![]);
        let units = (0..total).step_by(unit_size).map(|first| unit_size.min(total - first));
        let units = units.collect();
        Film {
            programme,
            origin: 0,
            head: None,
            sound: None,
            units,
            events,
            curves,
            sources,
            gains: vec![],
            more: &[],
        }
    }

    pub fn total(&self) -> usize {
        self.units.iter().sum()
    }

    /// The unit that holds sample `t`, and its first sample.
    pub fn unit_of(&self, t: usize) -> (usize, usize) {
        let mut first = 0;
        for (unit, count) in self.units.iter().enumerate() {
            if t < first + count {
                return (unit, first);
            }
            first += count;
        }
        panic!("sample {t} is after the end");
    }

    fn grid(&self, element: usize) -> &Grid {
        &self.programme.grids[self.programme.elements[element].grid]
    }

    /// A curve in place of the ramp that event `index` of `element` starts,
    /// between the same ends; the control points stray from them by `bend`.
    pub fn bend(
        &mut self,
        (element, index): (usize, usize),
        property: Property,
        bend: Option<[[i64; 3]; 2]>,
        progress: Option<[u16; 4]>,
    ) {
        self.bend_all(element, index..=index, property, bend, progress);
    }

    /// The same for the ramps of several events, up to the end of the last, or
    /// to the event that interrupts it.
    fn bend_all(
        &mut self,
        element: usize,
        indices: std::ops::RangeInclusive<usize>,
        property: Property,
        bend: Option<[[i64; 3]; 2]>,
        progress: Option<[u16; 4]>,
    ) {
        let grid = *self.grid(element);
        let mut model = Model::new(&grid);
        let (index, last) = indices.into_inner();
        let (time, _) = self.events[element][index];
        let (start, event) = self.events[element][last];
        self.events[element][..index].iter().for_each(|(t, event)| model.event(*t, event));
        let given = |event: &Event| match property {
            Property::Position => event.codes.position.is_some(),
            Property::Gain => event.codes.gain.is_some(),
            Property::Size => event.codes.size.is_some(),
        };
        let of = |model: &Model, t| {
            let mut value = [0; 3];
            let moved = &model.moved(t)[property as usize];
            value.iter_mut().zip(moved).for_each(|(value, &moved)| *value = moved);
            if property == Property::Gain {
                value[1] = 0; // the fade
            }
            value
        };
        let p0 = of(&model, time);
        self.events[element][index..=last].iter().for_each(|(t, event)| model.event(*t, event));
        let mut after = self.events[element][last + 1..].iter();
        let next = after.find(|(_, event)| given(event)).map_or(usize::MAX, |(t, _)| *t);
        let end = next.min(start + event.ramp as usize);
        let mut p3 = of(&model, end);
        // The base is the same at the end with the events that come then.
        let events = self.events[element][last + 1..].iter().filter(|(t, _)| *t <= end);
        events.for_each(|(t, event)| model.event(*t, event));
        assert!(given(&self.events[element][index].1) && of(&model, end) == p3);
        if let (Property::Position, System::Polar, Some(code)) =
            (property, grid.system, event.codes.position)
        {
            p3[0] += (code[0] as f64 / f64::from(grid.position[0]) - p3[0] as f64 / ONE as f64)
                .round() as i64
                * ONE; // the way round that the code says
        }
        let path = match bend {
            None => Path::Line([p0, p3]),
            Some([a, b]) => {
                let add = |p: [i64; 3], b: [i64; 3]| [p[0] + b[0], p[1] + b[1], p[2] + b[2]];
                Path::Bezier([p0, add(p0, a), add(p3, b), p3])
            }
        };
        let (begin, duration) = (time as i64, (end - time) as i64);
        let mut curve = Curve { element, property, begin, duration, deviation: 0, path, progress };
        let alone = |element: usize| Scene {
            grid,
            total: 0,
            events: (0..=element).map(|_| self.events[element].clone()).collect(),
            curves: vec![],
        };
        curve.deviation = if duration > 1 << 20 {
            // Too long to follow. A straight line at an even speed, in steps that
            // are exact, is the ramp itself.
            let exact = (0..3).all(|i| (p3[i] - p0[i]) % duration == 0) && ONE % duration == 0;
            assert!(index == last && bend.is_none() && progress.is_none() && exact);
            0
        } else {
            alone(element).deviation(&curve)
        };
        self.curves.push(curve);
    }

    /// The values at sample `t` if only the events before sample `before` happen.
    pub fn value(&self, element: usize, before: usize, t: usize, with_curves: bool) -> Values {
        let mut model = Model::new(self.grid(element));
        let events = self.events[element].iter().take_while(|(time, _)| *time < before);
        events.for_each(|(time, event)| model.event(*time, event));
        self.values(element, &model, t, with_curves)
    }

    /// The values that a player finds at sample `t`.
    fn values(&self, element: usize, model: &Model, t: usize, with_curves: bool) -> Values {
        let (codes, grid) = (model.codes(), self.grid(element));
        let mut moved = model.moved(t);
        let covers = |c: &&Curve| {
            c.element == element && (c.begin..c.begin + c.duration).contains(&(t as i64))
        };
        for curve in self.curves.iter().filter(covers).filter(|_| with_curves) {
            let value = curve_by_definition(curve, (t as i64 - curve.begin).into());
            match curve.property {
                Property::Gain => moved[1][0] = value[0],
                property => moved[property as usize] = value,
            }
            if (curve.property, grid.system) == (Property::Position, System::Polar) {
                let azimuth = &mut moved[0][0];
                *azimuth = (*azimuth + ONE / 2).rem_euclid(ONE) - ONE / 2;
            }
        }
        let three = |v: &[i64]| [v[0], v[1], v[2]];
        Values {
            position: three(&moved[0]),
            gain: Gain { level: moved[1][0], fade: moved[1][1] },
            size: three(&moved[2]),
            active: codes.active.unwrap_or(true),
            importance: codes.importance.unwrap_or(grid.scalar.into()),
            snap: codes.snap.unwrap_or(false),
            zones: codes.zones.unwrap_or(0),
            screen: codes.screen.unwrap_or(0),
            depth: codes.depth.unwrap_or(0),
            decorrelation: codes.decorrelation.unwrap_or(0),
            divergence: codes.divergence.unwrap_or(0),
            content: codes.content.unwrap_or(0),
            no_trim: codes.no_trim.unwrap_or(false),
        }
    }

    pub fn write(&self) -> Vec<u8> {
        self.file(&[self.configuration(), self.unit_blocks(0, 0)].concat())
    }

    /// The blocks after a HEAD that suits this film alone.
    fn file(&self, blocks: &[Vec<u8>]) -> Vec<u8> {
        let (size, elements) = (*self.units.iter().max().unwrap(), self.events.len());
        let usual = || head_payload(0, size as u64, 64, self.total() as u64, elements as u64);
        file(&self.head.clone().unwrap_or_else(usual), blocks)
    }

    fn source(
        &self,
        (_, index, tag, data): &(Option<usize>, usize, &str, Vec<u8>),
        delay: usize,
    ) -> Vec<u8> {
        let mut out = uvs(&[*index as u64]);
        put_str(&mut out, tag);
        put_uv(&mut out, delay as u64);
        block(10, &[&out, &data[..]].concat())
    }

    /// PROGRAMME, and SOURCE at file level.
    fn configuration(&self) -> Vec<Vec<u8>> {
        let outside = self.sources.iter().filter(|(time, ..)| time.is_none());
        let outside = outside.map(|source| self.source(source, 0));
        let programme = block(2, &programme_payload(&self.programme, self.more));
        [programme].into_iter().chain(outside).collect()
    }

    /// The UNIT blocks, the first of which has this index and starts there.
    pub fn unit_blocks(&self, index_before: usize, before: usize) -> Vec<Vec<u8>> {
        let elements = self.events.len();
        let mut models: Vec<Model> = (0..elements).map(|e| Model::new(self.grid(e))).collect();
        for (model, events) in models.iter_mut().zip(&self.events) {
            let before = events.iter().filter(|(t, _)| *t < self.origin);
            before.for_each(|(t, event)| model.event(*t, event));
        }
        let gains = records(&self.gains, &self.units);
        let mut blocks = Vec::new();
        let mut start = 0;
        for (index, &count) in self.units.iter().enumerate() {
            let (first, end) = (self.origin + start, self.origin + start + count);
            let mut records = Vec::new();
            for (element, model) in models.iter_mut().enumerate() {
                let events = &self.events[element];
                let quiet = !events.iter().any(|(t, _)| (first..end).contains(t));
                // An element at its default values needs no record.
                if quiet && *model.codes() == Codes::default() {
                    continue;
                }
                records.push(record_bytes(element, model, events, first, end));
            }
            // They have no order: every other unit has them backwards.
            if index % 2 == 1 {
                records.reverse();
            }
            let mut inside: Vec<_> = match &self.sound {
                Some((blocks, _)) => blocks[index].clone(),
                None => (0..elements).map(|e| audio(e as u64, &[])).collect(),
            };
            let mut sources = self.sources.iter().filter_map(|source| {
                let delay = source.0?.checked_sub(start).filter(|&delay| delay < count)?;
                Some(self.source(source, delay))
            });
            inside.extend(sources.next());
            if !records.is_empty() {
                let count = uvs(&[records.len() as u64]);
                inside.push(block(4, &[&count, &records.concat(), self.more].concat()));
                inside.extend(sources.next());
            }
            let touching = |c: &&Curve| c.begin < end as i64 && c.begin + c.duration > first as i64;
            let curves = self.curves.iter().filter(touching).map(|c| sized(&curve_bytes(c, first)));
            let curves: Vec<_> = curves.collect();
            if !curves.is_empty() {
                let count = uvs(&[curves.len() as u64]);
                inside.push(block(6, &[&count, &curves.concat(), self.more].concat()));
            }
            inside.extend(sources);
            // Anywhere after the sounds.
            let at = if index % 2 == 0 { elements } else { inside.len() };
            if let Some(block) = gains_block(&gains[index], self.more) {
                inside.insert(at, block);
            }
            let (index, first) = ((index_before + index) as u64, (before + start) as u64);
            blocks.push(unit(index, first, count as u64, 0, &inside));
            start += count;
        }
        blocks
    }

    pub fn vector(
        &self,
        name: &'static str,
        rules: &'static [&'static str],
        about: &'static str,
    ) -> Accepted {
        // Where something starts or ends, and next to it.
        let changes = self.events.iter().flatten().flat_map(|(t, e)| [*t, *t + e.ramp as usize]);
        let units = (0..self.total()).filter(|&t| self.unit_of(t).1 == t).map(|t| t + self.origin);
        let middles = self.curves.iter().map(|c| (c.begin + c.duration / 3) as usize);
        let words = self.gains.iter().flat_map(|gains| &gains.words);
        let changes = changes.chain(words.flat_map(|(t, ramp, _)| [*t, *t + *ramp as usize]));
        let around = changes.chain(units).chain(middles).flat_map(|t| [t.saturating_sub(1), t]);
        let mut points: Vec<usize> = around
            .filter_map(|t| t.checked_sub(self.origin).filter(|&t| t < self.total()))
            .collect();
        points.push(self.total() - 1);
        points.sort_unstable();
        points.dedup();
        Accepted { name, rules, about, file: self.write(), output: self.output(), points }
    }

    /// What a decoder finds.
    pub fn output(&self) -> Output<'static> {
        let play = |with_curves| -> Vec<Vec<Values>> {
            let follow = |element: usize| {
                let mut model = Model::new(self.grid(element));
                let mut events = self.events[element].iter().peekable();
                let mut values = Vec::new();
                for t in self.origin..self.origin + self.total() {
                    while let Some((time, event)) = events.next_if(|(time, _)| *time <= t) {
                        model.event(*time, event);
                    }
                    values.push(self.values(element, &model, t, with_curves));
                }
                values
            };
            (0..self.events.len()).map(follow).collect()
        };
        let mut events = Vec::new();
        for (element, list) in self.events.iter().enumerate() {
            for (t, event) in list.iter().filter(|(t, _)| *t >= self.origin) {
                let t = t - self.origin;
                if t < self.total() {
                    let (unit, first) = self.unit_of(t);
                    events.push((unit as u64, element, Event { time: t - first, ..*event }));
                }
            }
        }
        events.sort_by_key(|&(unit, element, _)| (unit, element));
        let sources = self.sources.iter().map(|(time, source, tag, data)| {
            let place = time.map(|time| (time, self.unit_of(time)));
            let delay = place.map_or(0, |(time, (_, first))| time - first);
            // The vectors live as long as the program.
            let source = Source { source: *source, tag, delay, data: data.clone().leak() };
            (place.map(|(_, (unit, _))| unit as u64), source)
        });
        let gains = records(&self.gains, &self.units).into_iter().enumerate();
        let used = sequences(&self.programme);
        let gains =
            gains.flat_map(|(unit, of)| of.into_iter().map(move |r| (unit as u64, r.0, r.1)));
        let heard = self.gains.iter().filter(|gains| used.contains(&gains.number));
        Output {
            gains: gains.filter(|(_, number, _)| used.contains(number)).collect(),
            heard: heard
                .map(|gains| (gains.number, gains.heard(self.total(), self.total())))
                .collect(),
            units: self.units.clone(),
            samples: match &self.sound {
                Some((_, samples)) => samples.clone(),
                None => vec![vec![0; self.total()]; self.events.len()],
            },
            programme: Some(self.programme.clone()),
            sources: sources.collect(),
            events,
            base: play(false),
            curves: (!self.curves.is_empty()).then(|| play(true)),
        }
    }
}

pub fn vectors() -> Vec<Accepted> {
    let mut out = programmes();
    out.extend(ramps());
    out.extend(random_scenes());
    out.extend(curves());
    out.extend(others());
    out.push(joined());
    out
}

fn ramps() -> Vec<Accepted> {
    let mut out = Vec::new();
    let events = vec![
        // Ramps cut short by others, ended on a unit boundary, across several.
        vec![
            at(0, 100, position(31, 0, 0)),
            at(60, 90, position(-31, 31, 15)),
            at(150, 0, position(1, 2, 3)),
            at(200, 250, position(0, -31, -15)),
            at(300, 50, size(31, 0, 5)), // the position goes on
            at(460, 0, position(9, 9, 9)),
            at(460, 7, position(10, 9, 8)), // both apply, in order
            at(599, 1, position(0, 0, 0)),  // ends with the file
        ],
        // The same target again: while the ramp is under way, then at rest.
        vec![
            at(10, 100, position(31, 31, 0)),
            at(50, 100, position(31, 31, 0)),
            at(200, 100, position(31, 31, 0)),
            at(210, 0, Codes::default()), // empty, during the last
        ],
        vec![at(149, 1, size(1, 2, 3)), at(150, 2, size(30, 20, 10)), at(300, 300, size(0, 0, 0))],
    ];
    out.push(Film::new(ROOM, 600, 150, events).vector(
        "motion-ramps",
        &["7.state", "7.1-ramp", "7.1-untouched", "7.1-same-sample", "7.1-empty", "7.3-law"],
        "Jumps and ramps in room coordinates: restarted, interrupted, cut by units.",
    ));

    let events = vec![vec![
        at(0, 0, position(-2, -13, 3)),
        at(1, 7, position(5, 13, -(1 << 25) + 1)), // the largest codes
        at(5, 13, position(-5, -1, (1 << 25) - 1)),
        at(20, 3, gain(-383)),
        at(21, 9, gain(383)),
        at(31, 11, size(25, 12, 1)),
        at(33, 5, position(-1, -1, -1)),
    ]];
    out.push(Film::new(ODD, 50, 16, events).vector(
        "motion-rounding",
        &["6.1-denominators", "6.1-bounds", "7.3-fixed", "7.3-law"],
        "Codes that no power of two divides, positive and negative, up to the largest \
         allowed: how they and the ramps between them are rounded.",
    ));

    let turn = |quarters: i64| position(900 * quarters, 0, 100);
    let events = vec![
        vec![
            at(20, 100, turn(1)),
            at(120, 100, turn(3)),  // through the back; comes to rest at -1/4
            at(220, 100, turn(3)),  // again: one more turn
            at(270, 100, turn(-2)), // from the middle of it, reduced
            at(400, 0, turn(2)),    // half a turn is -1/2
            at(430, 0, position(1799, 900, 150)),
            at(450, 50, position(1801, -900, 0)),
        ],
        vec![at(30, 300, position(-7199, 0, 199))],
    ];
    out.push(Film::new(POLAR, 520, 130, events).vector(
        "motion-azimuth",
        &["6.1-system", "7.1-defaults", "7.3-azimuth"],
        "Polar coordinates: ramps through the back and round more than once, reduced only \
         when they end or when another starts.",
    ));

    let events = vec![vec![
        at(10, 40, SILENCE),
        at(50, 40, gain(-24)), // from silence at rest
        at(100, 60, SILENCE),
        at(130, 60, gain(40)), // from half way: level and fade both move
        at(200, 0, SILENCE),
        at(210, 0, gain(1)),
        at(220, 50, SILENCE),
        at(240, 50, SILENCE),
        at(270, 0, gain(-511)),
        at(280, 30, gain(511)),
        at(320, 0, SILENCE),
        at(320, 80, gain(-1)),
    ]];
    out.push(Film::new(POLAR, 450, 90, events).vector(
        "motion-gain",
        &["7.1-gain", "7.3-gain", "7.3-silence", "7.2-silence", "7.2-ramping"],
        "Gains in dB, fades to and from silence, interrupted and cut by units.",
    ));

    let all = |n: u64, flag: bool| Codes {
        active: Some(!flag),
        importance: Some(n),
        snap: Some(flag),
        zones: Some(n << 40),
        screen: Some(n + 1),
        depth: Some(n + 2),
        decorrelation: Some(n + 3),
        divergence: Some(n + 4),
        content: Some(n % 4),
        no_trim: Some(flag),
        ..Codes::default()
    };
    let events = vec![
        vec![
            at(60, 0, all(5, true)),
            at(70, 100, all(200, false)), // `ramp` changes nothing for these
            at(90, 0, Codes { depth: Some(1), ..Codes::default() }),
            at(100, 0, Codes { decorrelation: Some(2), ..Codes::default() }),
            at(110, 0, Codes { divergence: Some(3), ..Codes::default() }),
            at(120, 0, Codes { content: Some(2), ..Codes::default() }),
            at(125, 0, Codes { no_trim: Some(true), ..Codes::default() }),
            at(130, 0, Codes { active: Some(false), importance: Some(0), ..Codes::default() }),
        ],
        vec![at(199, 1 << 28, all(1, true))],
        vec![], // never a record
    ];
    out.push(Film::new(ROOM, 200, 50, events).vector(
        "motion-scalars",
        &["7.1-scalars", "7.1-defaults", "7.absent"],
        "The properties that do not ramp. The first unit, before any event, has no MOTION, and \
         the last element never has a record.",
    ));

    let events = vec![vec![at(
        7,
        1 << 28,
        Codes { gain: SILENCE.gain, size: Some([61, 0, 1]), ..position(-61, 61, 29) },
    )]];
    let mut film = Film::new(ROOM, 40, 12, events);
    film.origin = (1 << 28) - 20;
    out.push(film.vector(
        "motion-long-ramp",
        &["7.1-longest", "7.2-ramping", "7.2-elapsed", "7.3-law"],
        "The end of ramps of 2^28 samples, the longest, that began before the file.",
    ));
    out
}

fn some<T>(random: &mut Random, one_in: u64, value: impl FnOnce(&mut Random) -> T) -> Option<T> {
    (random.below(one_in) == 0).then(|| value(random))
}

fn random_codes(random: &mut Random, grid: &Grid) -> Codes {
    let signed =
        |random: &mut Random, bound: u64| random.below(2 * bound - 1) as i64 + 1 - bound as i64;
    Codes {
        position: some(random, 2, |r| grid.position.map(|d| signed(r, 2 * u64::from(d)))),
        gain: some(random, 2, |r| match r.below(3) {
            0 => GainCode::Silence,
            _ => GainCode::Level(signed(r, 128 * u64::from(grid.gain))),
        }),
        size: some(random, 3, |r| [0; 3].map(|_| r.below(2 * u64::from(grid.size)) as i64)),
        active: some(random, 6, |r| r.below(2) == 1),
        zones: some(random, 6, |r| r.below(200)),
        ..Codes::default()
    }
}

fn random_scenes() -> Vec<Accepted> {
    let names = ["motion-random-1", "motion-random-2", "motion-random-3"];
    let scenes = names.into_iter().enumerate().map(|(index, name)| {
        let mut random = Random(20 + index as u64);
        let grids = vec![ROOM, POLAR, ODD];
        let grid_of = [2, 1, 0, 1];
        let events = grid_of.map(|grid| {
            let mut times: Vec<_> = (0..14).map(|_| 25 * random.below(16) as usize).collect();
            times.iter_mut().for_each(|t| *t += random.pick(&[0, 0, 1, 24]) as usize);
            times.sort_unstable();
            let event = |t| {
                let ramp = random.pick(&[0, 1, 25, 26, 80, 300]) as u32;
                at(t, ramp, random_codes(&mut random, &grids[grid]))
            };
            times.into_iter().map(event).collect()
        });
        let mut film = Film::new(ROOM, 400, [25, 100, 170][index], events.into());
        film.programme = objects(grids, &grid_of);
        film.vector(
            name,
            &["6.2-grid", "7.state", "7.1-ramp", "7.1-same-sample", "7.3-law", "7.3-gain"],
            "Random events on elements of three grids, many of them where units start.",
        )
    });
    scenes.collect()
}

fn curves() -> Vec<Accepted> {
    let mut out = Vec::new();
    let quarter = ONE / 4;

    // One after the other, of every progress.
    let codes = [position(31, 0, 0), position(0, 31, 5), position(-20, 3, -15)];
    let events: Vec<_> = (0..10).map(|i| at(20 + 60 * i, 60, codes[i % 3])).collect();
    let mut film = Film::new(ROOM, 640, 170, vec![events]);
    let free = [[9000, 60_000, 20_000, 10_000], [65_535, 65_535, 0, 0]];
    let progress = [None, Some(NAMED[0]), Some(NAMED[1]), Some(NAMED[2]), Some(free[0])];
    for (i, progress) in progress.into_iter().chain([Some(free[1])]).enumerate() {
        film.bend((0, i), Property::Position, None, progress);
    }
    for (i, progress) in progress.into_iter().take(4).enumerate() {
        let bend = [[quarter, -quarter, 7], [0, quarter, -quarter]];
        film.bend((0, 6 + i), Property::Position, Some(bend), progress);
    }
    out.push(film.vector(
        "curves-paths",
        &["8.place", "8.path", "8.progress", "8.begin", "8.touching"],
        "Straight lines and Bezier curves one after the other, with every progress, cut by \
         units.",
    ));

    let events = vec![
        vec![],
        vec![
            at(0, 0, position(1500, 100, 100)),
            at(30, 90, position(2400, -300, 50)), // through the back
            at(120, 90, position(-1200, 0, 100)), // the same place
            at(150, 90, position(-3000, 0, 100)), // cuts the curve of the one before
            at(260, 0, gain(-40)),
            at(260, 50, gain(24)),
            at(300, 60, size(90, 45, 0)),
        ],
    ];
    let mut film = Film::new(POLAR, 400, 90, events);
    let bend = [[quarter, 0, 0], [quarter, ONE / 9, 0]];
    film.bend((1, 1), Property::Position, Some(bend), Some(NAMED[2]));
    film.bend((1, 3), Property::Position, None, Some(NAMED[1]));
    film.bend((1, 5), Property::Gain, Some([[-quarter, 0, 0], [0; 3]]), None);
    film.bend((1, 6), Property::Size, Some([[0; 3], [quarter, 5, 5]]), Some(free[0]));
    out.push(film.vector(
        "curves-properties",
        &["8.place", "8.azimuth", "8.gain", "8.order"],
        "Curves of an azimuth through the back, reduced in the result only, of a gain, whose \
         fade stays full, and of a size.",
    ));

    // Each curve stands for several base ramps, each of which is cut by the
    // next, so that its value depends on all those before. The last one is cut
    // at the end of the curve by a ramp that starts from the base value.
    let codes = |i: usize| match i % 3 {
        0 => position(6 * i as i64 - 20, 4, 3),
        1 => gain(5 - 4 * i as i64),
        _ => size(i as i64, 20, 7),
    };
    let ramps = [(10, 45), (40, 50), (70, 60), (115, 60), (145, 20)];
    let events = (0..3).map(|p| {
        let ramps = ramps.iter().enumerate();
        ramps.map(|(i, &(t, ramp))| at(t + 3 * p, ramp, codes(3 * i + p))).collect()
    });
    let mut film = Film::new(ROOM, 200, 100, events.collect());
    for (element, property) in
        [Property::Position, Property::Gain, Property::Size].into_iter().enumerate()
    {
        let bend = match property {
            Property::Gain => [[quarter / 9, 0, 0], [0; 3]],
            _ => [[quarter / 3, 0, 9], [0, quarter / 5, 0]],
        };
        film.bend_all(element, 0..=3, property, Some(bend), Some(NAMED[2]));
    }
    out.push(film.vector(
        "curves-over-ramps",
        &["8.place", "8.base-under", "8.begin"],
        "Curves of a position, a gain and a size that each replace four base ramps, each cut by \
         the next; then a ramp that starts from the value of the base, not of the curve.",
    ));

    let events = vec![vec![
        at(3, 8, position(31, 0, 0)),   // one sample in the second unit
        at(11, 1, position(-31, 0, 0)), // of one sample
        at(19, 5, position(0, 31, 0)),  // from the last sample of a unit
    ]];
    let mut film = Film::new(ROOM, 30, 10, events);
    for (index, points) in NAMED.into_iter().enumerate() {
        film.bend((0, index), Property::Position, None, Some(points));
    }
    out.push(film.vector(
        "curves-edges",
        &["8.touching", "8.duration", "8.place"],
        "Curves that have a single sample, or a single one in a unit.",
    ));

    let events =
        vec![vec![at(5, 1 << 28, position(31, 0, 0)), at((1 << 28) + 5, 0, size(1, 1, 1))]];
    let mut film = Film::new(ROOM, 30, 10, events);
    film.origin = (1 << 28) - 10;
    film.bend((0, 0), Property::Position, None, None);
    out.push(film.vector(
        "curves-longest",
        &["8.duration", "8.begin"],
        "The end of a curve of 2^28 samples, the longest, that began before the file.",
    ));
    out
}

/// Two films joined inside a ramp and a curve of both.
fn joined() -> Accepted {
    let bend = [[ONE / 4, 0, 3], [0, ONE / 5, 0]];
    let events = vec![
        vec![at(20, 70, position(31, 0, 0)), at(100, 200, position(-31, 31, 0))],
        vec![at(5, 0, gain(-20)), at(90, 47, size(31, 20, 1))], // ends on the join
        vec![at(10, 0, position(3, 2, 1))],
    ];
    let mut first = Film::new(ROOM, 137, 100, events);
    first.bend((0, 1), Property::Position, Some(bend), Some(NAMED[2]));
    first.bend((1, 1), Property::Size, None, Some(NAMED[0]));

    let events = vec![
        vec![at(0, 0, position(0, -31, 15)), at(40, 90, position(31, 31, 0))],
        vec![at(30, 60, gain(12)), at(120, 40, SILENCE)],
        vec![at(170, 20, position(9, 9, 9))], // no record in the unit after the join
    ];
    let mut second = Film::new(ROOM, 143, 100, events);
    second.origin = 57;
    second.bend((0, 1), Property::Position, Some(bend), Some(NAMED[1]));
    second.bend((1, 0), Property::Gain, None, Some(NAMED[2]));

    let mut out = first.vector(
        "join",
        &["3.level", "4.lengths", "7.state", "7.absent", "8.begin", "12.join"],
        "Two streams joined at sample 137, inside a ramp and a curve of both. The state of the \
         third unit is not what the second one leaves; element 2 has no record there, so \
         it is at its default values again.",
    );
    let blocks =
        [first.configuration(), first.unit_blocks(0, 0), second.unit_blocks(2, 137)].concat();
    out.file = file(&head_payload(0, 100, 64, 280, 3), &blocks);
    let Output { units, samples, events, base, curves, .. } = second.output();
    let joined = &mut out.output;
    joined.units.extend(units);
    joined.samples.iter_mut().zip(samples).for_each(|(all, part)| all.extend(part));
    joined
        .events
        .extend(events.into_iter().map(|(unit, element, event)| (unit + 2, element, event)));
    joined.base.iter_mut().zip(base).for_each(|(all, part)| all.extend(part));
    let all = joined.curves.as_mut().unwrap();
    all.iter_mut().zip(curves.unwrap()).for_each(|(all, part)| all.extend(part));
    out.points.extend([137, 138, 169, 170, 209, 210, 236, 237, 279]);
    out
}

/// The same scene with additions of later versions, and SOURCE.
fn others() -> Vec<Accepted> {
    let mut out = Vec::new();
    let two_ramps = || vec![vec![at(10, 80, position(31, 0, 0)), at(120, 40, position(0, 9, 0))]];
    let mut film = Film::new(ROOM, 200, 100, two_ramps());
    film.bend((0, 0), Property::Position, None, Some(NAMED[0]));
    film.bend((0, 1), Property::Position, None, None);
    film.more = &[0xEE, 0x81, 0x80];
    let mut vector = film.vector(
        "later-metadata-fields",
        &["2.later-fields", "6.lengths"],
        "Bytes after the known fields of PROGRAMME, MOTION and CURVES, and of the structures in \
         PROGRAMME.",
    );
    out.push(vector);

    // By hand: one unit of 100 samples, one element.
    let event = |delay: u64, ramp: u64, mask: u64, values: &[u64], more: &[u8]| {
        sized(&[&uvs(&[delay, ramp, mask]), &uvs(values)[..], more].concat())
    };
    // Importance at its default; gain ramping from silence, from another level
    // than that of its target; two unknown properties, one of which ramps.
    let mask = 1 << 1 | 1 << 4 | 1 << 30 | 1 << 31;
    let mut state = uvs(&[mask, 1 << 1 | 1 << 30, 24, 10, 60]);
    put_sv(&mut state, 777);
    state.extend(uvs(&[0, 32, 5, 6, 7, 8]));
    let events = [
        event(20, 30, 1 | 1 << 13, &[62, 0, 30], &[1, 2, 3]),
        event(5, 9, 1 << 50, &[], &[9; 200]),
        event(0, 0, 0, &[], &[]),
        event(35, 20, 1, &[0, 62, 0], &[]),
    ];
    let record = [sized(&state), uvs(&[4]), events.concat()].concat();
    let motion = [uvs(&[1, 0]), sized(&record)].concat();
    // Curves over the two ramps of the position, between their ends. Read as if
    // the unknown field were a known one, they do not follow those ramps.
    let [start, middle, end] = [[0; 3], [ONE, 0, ONE], [0, ONE, 0]];
    let curve =
        |property: u64, [begin, duration]: [i64; 2], path: u64, ends: [[i64; 3]; 2], progress| {
            let mut out = uvs(&[0, property]);
            put_sv(&mut out, begin);
            out.extend(uvs(&[duration as u64, 1024, path]));
            ends.as_flattened().iter().for_each(|&v| put_sv(&mut out, v));
            // P1 and P2 of a Bezier curve; of a straight line, the progress and more.
            out.extend([1, 2, 4, 6, 8, 10, progress]);
            sized(&out)
        };
    // They hold their place in the order.
    let unknown = [
        curve(0, [20, 30], 3, [start, middle], 0),
        curve(0, [60, 20], 2, [middle, end], 4),
        curve(9, [20, 30], 2, [start, middle], 0),
    ];
    let curves = [uvs(&[3]), unknown.concat()].concat();
    let inside = [audio(0, &[]), block(4, &motion), block(6, &curves)];
    let programme = objects(vec![ROOM], &[0]);
    let file = file(
        &head_payload(0, 100, 64, 100, 1),
        &[block(2, &programme_payload(&programme, &[])), unit(0, 0, 100, 0, &inside)],
    );
    // The model is given the ramp from silence as an event before the unit:
    // 24 as an `uv` is the code -12.
    let mut film = Film::new(ROOM, 100, 100, vec![vec![]]);
    film.origin = 11;
    let loud = Event { time: 1, ramp: 60, codes: gain(-12) };
    film.events[0] = vec![
        at(0, 0, SILENCE),
        (1, loud),
        at(31, 30, position(31, 0, 15)),
        at(36, 9, Codes::default()),
        at(36, 0, Codes::default()),
        at(71, 20, position(0, 31, 0)),
    ];
    vector = film.vector(
        "unknown-properties",
        &["7.1-unknown", "7.2-unknown", "7.2-default", "7.2-silence", "8.unknown"],
        "Properties of a later version in events and in a state, ramping or not, and curves \
         with an unknown property, path or progress. A property stated at its default value. A \
         ramp from silence whose level is not that of its target.",
    );
    vector.file = file;
    vector.output.curves = Some(vector.output.base.clone());
    out.push(vector);

    let mut film = Film::new(ROOM, 200, 100, two_ramps());
    film.sources = vec![
        (None, 0, "format/header", vec![1, 2, 3]),
        (None, 1, "", vec![]),
        (Some(0), 0, "format/message", vec![0; 5]),
        (Some(99), 1, "format/message", vec![0xFF, 0x80]),
        (Some(150), 0, "é", vec![]),
        (Some(120), 0, "format/message", (0..=255).collect()),
        (Some(199), 1, "format/message", vec![7]),
    ];
    let second = SourceStream { format: "other", lossy: true, rounded: false, elements: vec![] };
    film.programme.sources.push(second);
    film.bend((0, 0), Property::Position, None, None);
    out.push(film.vector(
        "source-data",
        &["9.fields", "9.source", "9.place"],
        "SOURCE blocks of two sources, in the file and in units, before MOTION, between it and \
         CURVES, and last. The delays of a source go back.",
    ));
    out
}

fn programmes() -> Vec<Accepted> {
    let film = |programme: Programme<'static>, more| Film {
        origin: 0,
        head: None,
        sound: None,
        units: vec![2],
        events: vec![vec![]; programme.elements.len()],
        curves: vec![],
        sources: vec![],
        gains: vec![],
        programme,
        more,
    };
    let mut out = Vec::new();

    let mut programme = objects(vec![ROOM, POLAR], &[]);
    let of = |format, lossy, elements| SourceStream { format, lossy, rounded: false, elements };
    programme.sources = vec![
        of("first", false, vec![0, 1, 1, 0]),
        of("", true, vec![]),
        of("troisième", true, vec![5, 2, 1]),
    ];
    programme.start = -96_000;
    programme.frame_rate = Some([24_000, 1001]);
    let element = |kind, grid, name| Element { kind, grid, name };
    let ambisonic =
        |order, component, normalisation| Kind::Ambisonic { order, component, normalisation };
    programme.elements = vec![
        element(Kind::Channel { label: 2, pose: Some([-3000, 1500]) }, 0, "Dialogue, centré"),
        element(Kind::Object, 1, "Objet 1"),
        element(ambisonic(0, 0, Normalisation::Sn3d), 0, ""),
        element(ambisonic(2, 4, Normalisation::N3d), 0, ""),
        element(ambisonic(2, 8, Normalisation::N3d), 0, ""),
        element(ambisonic(100, 10_200, Normalisation::Sn3d), 1, ""),
    ];
    let roles = [
        (Role::Unstated, "", [0, 0]),
        (Role::Dialogue, "fr-CA", [-24, 12]),
        (Role::MusicAndEffects, "zxx", [-400, -4]),
        (Role::AudioDescription, "en", [4, 8]),
        (Role::Commentary, "en_US", [0, 0]), // not a BCP 47 tag: given as written
    ];
    programme.groups = roles
        .into_iter()
        .enumerate()
        .map(|(i, (role, language, gain_range))| Group {
            role,
            language,
            name: ["", "Voix", "M&E", "AD", "Notes"][i],
            gain_range,
            elements: [vec![], vec![5, 0], vec![1, 2, 3, 4], vec![1], vec![1]][i].clone(),
        })
        .collect();
    let measured = |kind, value| Measurement { kind, value };
    programme.presentations = vec![
        Presentation {
            name: "Main",
            language: "fr",
            elements: (0..6).collect(),
            measurements: vec![
                measured(0, -2700),
                measured(1, -2650),
                measured(2, 1500),
                measured(3, -100),
                measured(0, 1),
            ],
            level: 2,
            gains: vec![],
        },
        Presentation {
            name: "",
            language: "",
            elements: vec![],
            measurements: vec![],
            level: 0,
            gains: vec![],
        },
    ];
    out.push(film(programme, &[0xEE]).vector(
        "programme-full",
        &[
            "6.fields",
            "6.lengths",
            "6.2-kinds",
            "6.2-pose",
            "6.2-ambisonic",
            "6.3-language",
            "6.3-groups",
            "6.3-presentations",
            "6.3-level",
            "6.4-sources",
            "6.4-members",
        ],
        "Every field of PROGRAMME, and bytes after the known fields of its structures.",
    ));

    // A presentation may have the level of the source that it plays whole and alone: one
    // of objects and one of channels.
    let mut programme = objects(vec![ROOM], &[0, 0]);
    let centre = Kind::Channel { label: 2, pose: None };
    programme.elements.push(element(centre, 0, ""));
    programme.sources = vec![of("objects", false, vec![0, 1]), of("channels", false, vec![2])];
    let stated = |name, elements, measurements| Presentation {
        name,
        language: "",
        elements,
        measurements,
        level: 0,
        gains: vec![],
    };
    programme.presentations = vec![
        stated("stated", vec![0, 1], vec![measured(5, -2700)]),
        stated("stated too", vec![2], vec![measured(5, -3100)]),
        stated("both sources", vec![0, 1, 2], vec![]),
    ];
    out.push(film(programme, &[]).vector(
        "programme-source-level",
        &["6.3-presentations", "6.3-source-level"],
        "The dialogue level that each of two sources states.",
    ));

    // Labels 0 to 31, 255 and 256; those that are not listed are read as
    // 255. A role and a kind of measurement of a later version.
    let label = |label| Element { kind: Kind::Channel { label, pose: None }, grid: 0, name: "" };
    let mut programme = objects(vec![ROOM], &[]);
    programme.elements = (0..32).chain([255, 32]).map(label).collect();
    programme.sources.clear();
    let mut written = programme_payload(&programme, &[]);
    written.truncate(written.len() - 3); // groups, presentations and sources
    let last = written.len() - 6;
    assert_eq!(written[last..], [5, 0, 0, 0, 32, 0]);
    written.splice(last.., [6, 0, 0, 0, 0x80, 0x02, 0]); // 256
    written.extend([1, 7, 5, 0, 0, 0, 0, 1, 3]);
    written.extend([1, 11, 0, 0, 0, 3, 4, 10, 3, 9, 200, 1, 2]);
    written.extend([1, 4, 1, b'x', 0x7E, 0]); // rounded, not lossy, and unknown flags
    programme.sources =
        vec![SourceStream { format: "x", lossy: false, rounded: true, elements: vec![] }];
    programme.elements = (0..34)
        .map(|written| match written {
            0..=23 | 25..=29 => label(written),
            _ => label(255),
        })
        .collect();
    programme.groups = vec![Group {
        role: Role::Unstated,
        language: "",
        name: "",
        gain_range: [0, 0],
        elements: vec![3],
    }];
    programme.presentations = vec![Presentation {
        name: "",
        language: "",
        elements: vec![],
        measurements: vec![Measurement { kind: 3, value: -5 }],
        level: 0,
        gains: vec![],
    }];
    let film = film(programme, &[]);
    let mut vector = film.vector(
        "programme-unknown",
        &["6.fields", "6.2-labels", "6.3-level", "6.3-unknown", "6.4-sources"],
        "Every label of the list, 255 included, and labels, flags, a role and kinds of \
         measurement that are not listed.",
    );
    let head = head_payload(0, 2, 64, 2, 34);
    let silent: Vec<_> = (0..34).map(|element| audio(element, &[])).collect();
    vector.file = file(&head, &[block(2, &written), unit(0, 0, 2, 0, &silent)]);
    out.push(vector);
    out
}
