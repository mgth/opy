// SPDX-License-Identifier: Apache-2.0
// Copyright 2026 The OPY format authors

//! The expected output of a conformance vector as text, see
//! `vectors/v1/README.md`. The generator writes it from what it put in the
//! stream, the tests from what the decoder found in it.

use super::*;
use opy_decoder::{
    Event, Gain, GainCode, GainEvent, GainScale, Gains, Kind, Programme, Source, System, Values,
};
use std::collections::BTreeSet;
use std::fmt::Write;

/// Everything that a decoder gives for a file.
#[derive(Default)]
pub struct Output<'a> {
    /// Samples per unit.
    pub units: Vec<usize>,
    pub samples: Samples,
    pub programme: Option<Programme<'a>>,
    /// With the number of their unit.
    pub sources: Vec<(Option<u64>, Source<'a>)>,
    /// Unit and element of each event, whose time counts from that unit.
    pub events: Vec<(u64, usize, Event)>,
    /// The values of every element at every sample, base ramps alone.
    pub base: Vec<Vec<Values>>,
    /// The same with the curves, if the file has any.
    pub curves: Option<Vec<Vec<Values>>>,
    /// Unit and number of the sequences that a presentation has, where they are stated.
    pub gains: Vec<(u64, u64, Record)>,
    /// The gain of each of them at every sample.
    pub heard: Vec<(u64, Vec<f64>)>,
}

/// What GAINS says of a sequence in a unit.
pub struct Record {
    pub scale: GainScale,
    pub code: i64,
    pub ramping: Option<[u64; 3]>,
    pub events: Vec<GainEvent>,
}

impl From<Gains<'_>> for Record {
    fn from(gains: Gains) -> Self {
        let Gains { scale, code, ramping, .. } = gains;
        Record { scale, code, ramping, events: gains.events().collect() }
    }
}

/// The gain sequences that the presentations have.
pub fn sequences(programme: &Programme) -> BTreeSet<u64> {
    let gains = programme.presentations.iter().flat_map(|p| &p.gains);
    gains.map(|gains| gains.sequence).collect()
}

fn put_heard(out: &mut String, heard: &[(u64, Vec<f64>)], points: &[usize]) -> std::fmt::Result {
    for (sequence, values) in heard {
        for &t in points {
            writeln!(out, "gain {sequence} {t} {:.5}", values[t])?;
        }
    }
    Ok(())
}

pub fn hash(bytes: impl Iterator<Item = u8>) -> u64 {
    bytes.fold(0xcbf2_9ce4_8422_2325, |hash, byte| {
        (hash ^ u64::from(byte)).wrapping_mul(0x0100_0000_01b3)
    })
}

/// The 18 numbers of `vectors/v1/README.md`.
fn numbers(values: &Values) -> [i64; 18] {
    let Gain { level, fade } = values.gain;
    let ([x, y, z], [a, b, c]) = (values.position, values.size);
    let scalars = [
        u64::from(values.active),
        values.importance,
        u64::from(values.snap),
        values.zones,
        values.screen,
        values.depth,
        values.decorrelation,
        values.divergence,
        values.content,
        u64::from(values.no_trim),
    ];
    let mut out = [x, y, z, level, fade, a, b, c, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0];
    out[8..].iter_mut().zip(scalars).for_each(|(out, scalar)| *out = scalar as i64);
    out
}

fn list<T: ToString>(values: impl IntoIterator<Item = T>) -> String {
    values.into_iter().map(|value| format!(" {}", value.to_string())).collect()
}

impl Output<'_> {
    /// `points` are the samples whose values are written in full, all of them
    /// being in the hashes.
    pub fn text(&self, points: &[usize]) -> String {
        let mut out = String::new();
        self.put(&mut out, points).unwrap();
        out
    }

    fn put(&self, out: &mut String, points: &[usize]) -> std::fmt::Result {
        let mut start = 0;
        for (unit, count) in self.units.iter().enumerate() {
            writeln!(out, "unit {unit} {start} {count}")?;
            start += count;
        }
        for (element, samples) in self.samples.iter().enumerate() {
            let mut rest = &samples[..];
            for (unit, &count) in self.units.iter().enumerate() {
                let (samples, after) = rest.split_at(count);
                rest = after;
                let hash = hash(samples.iter().flat_map(|sample| sample.to_le_bytes()));
                writeln!(out, "samples {unit} {element} {hash:016x}")?;
            }
        }
        if let Some(programme) = &self.programme {
            put_programme(out, programme)?;
        }
        for (unit, source) in &self.sources {
            let unit = unit.map_or("-".into(), |unit| unit.to_string());
            let data: String = source.data.iter().map(|byte| format!("{byte:02x}")).collect();
            writeln!(
                out,
                "source {unit} {} {} {:?} {data}",
                source.source, source.delay, source.tag
            )?;
        }
        for (unit, element, event) in &self.events {
            put_event(out, *unit, *element, event)?;
        }
        let tracks = [("base", Some(&self.base)), ("curves", self.curves.as_ref())];
        for (name, elements) in tracks {
            for (element, values) in elements.into_iter().flatten().enumerate() {
                let all = values.iter().flat_map(numbers).flat_map(i64::to_le_bytes);
                writeln!(out, "{name} {element} hash {:016x}", hash(all))?;
                for &t in points {
                    writeln!(out, "{name} {element} {t}{}", list(numbers(&values[t])))?;
                }
            }
        }
        for (unit, sequence, Record { scale, code, ramping, events }) in &self.gains {
            let (measure, per) = match scale {
                GainScale::Octaves(per) => ("octaves", per),
                GainScale::Decibels(per) => ("decibels", per),
                GainScale::Factors(per) => ("factor", per),
            };
            let ramping = list(ramping.iter().flatten());
            write!(out, "gains {unit} {sequence} {measure} {per} {code}{ramping} :")?;
            events.iter().try_for_each(|e| write!(out, " {} {} {}", e.time, e.ramp, e.code))?;
            writeln!(out)?;
        }
        put_heard(out, &self.heard, points)
    }
}

/// What a player finds that goes on after damage (section 11).
pub struct Recovered {
    /// Units before the first defect, for a decoder that stops there.
    pub valid: usize,
    /// By element: what is lost is silent.
    pub samples: Samples,
    pub lost: Vec<Vec<bool>>,
    /// The values, or `None` where the motion is not known. Empty if there is no
    /// PROGRAMME.
    pub base: Vec<Vec<Option<Values>>>,
    pub curves: Vec<Vec<Option<Values>>>,
    /// The gain of each sequence that a presentation has.
    pub heard: Vec<(u64, Vec<f64>)>,
}

/// The runs of samples that are marked.
fn runs(marks: impl Iterator<Item = bool>) -> Vec<[usize; 2]> {
    let mut out: Vec<[usize; 2]> = Vec::new();
    for (t, _) in marks.enumerate().filter(|(_, marked)| *marked) {
        match out.last_mut() {
            Some([_, end]) if *end == t => *end += 1,
            _ => out.push([t, t + 1]),
        }
    }
    out
}

impl Recovered {
    pub fn text(&self, points: &[usize]) -> String {
        let mut out = String::new();
        self.put(&mut out, points).unwrap();
        out
    }

    fn put(&self, out: &mut String, points: &[usize]) -> std::fmt::Result {
        writeln!(out, "valid {}", self.valid)?;
        writeln!(out, "length {}", self.samples[0].len())?;
        for (element, lost) in self.lost.iter().enumerate() {
            for run in runs(lost.iter().copied()) {
                writeln!(out, "lost {element}{}", list(run))?;
            }
        }
        for run in runs(self.base.iter().take(1).flatten().map(Option::is_none)) {
            writeln!(out, "unknown{}", list(run))?;
        }
        for (element, samples) in self.samples.iter().enumerate() {
            let hash = hash(samples.iter().flat_map(|sample| sample.to_le_bytes()));
            writeln!(out, "samples {element} {hash:016x}")?;
        }
        for (name, elements) in [("base", &self.base), ("curves", &self.curves)] {
            for (element, values) in elements.iter().enumerate() {
                let known = values.iter().flatten().flat_map(numbers);
                let hash = hash(known.flat_map(i64::to_le_bytes));
                writeln!(out, "{name} {element} hash {hash:016x}")?;
                for &t in points {
                    if let Some(values) = &values[t] {
                        writeln!(out, "{name} {element} {t}{}", list(numbers(values)))?;
                    }
                }
            }
        }
        put_heard(out, &self.heard, points)
    }
}

/// The samples written in full in a text made by [`Output::text`].
pub fn points_of(text: &str) -> Vec<usize> {
    // Where the motion is not known, only a gain is written.
    let of = |line: &str| {
        let (name, fields) = line.split_once(' ')?;
        fields.split(' ').nth(1).filter(|_| ["base", "gain"].contains(&name))?.parse().ok()
    };
    text.lines().filter_map(of).collect::<BTreeSet<_>>().into_iter().collect()
}

fn put_programme(out: &mut String, programme: &Programme) -> std::fmt::Result {
    writeln!(out, "tool {:?}", programme.tool)?;
    writeln!(out, "start {}", programme.start)?;
    writeln!(out, "frame_rate{}", list(programme.frame_rate.unwrap_or([0, 0])))?;
    for grid in &programme.grids {
        let system = if grid.system == System::Polar { "polar" } else { "cartesian" };
        let [x, y, z] = grid.position;
        writeln!(out, "grid {system}{}", list([x, y, z, grid.size, grid.gain, grid.scalar]))?;
    }
    for element in &programme.elements {
        let kind = match element.kind {
            Kind::Channel { label, pose } => {
                format!("channel {label}{}", list(pose.into_iter().flatten()))
            }
            Kind::Object => "object".into(),
            Kind::Ambisonic { order, component, normalisation } => {
                format!("ambisonic {order} {component} {normalisation:?}")
            }
        };
        writeln!(out, "element {:?} grid {} {kind}", element.name, element.grid)?;
    }
    for group in &programme.groups {
        let (gains, elements) = (list(group.gain_range), list(&group.elements));
        let role = format!("{:?}", group.role);
        writeln!(out, "group {:?} {:?} {role}{gains} :{elements}", group.name, group.language)?;
    }
    for p in &programme.presentations {
        let (level, elements) = (p.level, list(&p.elements));
        write!(out, "presentation {:?} {:?} {level} :{elements} :", p.name, p.language)?;
        p.measurements.iter().try_for_each(|m| write!(out, " {}={}", m.kind, m.value))?;
        writeln!(out)?;
        for gains in &p.gains {
            writeln!(out, "sequence {} {} {:?}", gains.sequence, gains.strength, gains.label)?;
        }
    }
    for origin in &programme.sources {
        let (lossy, rounded) = (u8::from(origin.lossy), u8::from(origin.rounded));
        writeln!(out, "origin {:?} {lossy} {rounded} :{}", origin.format, list(&origin.elements))?;
    }
    Ok(())
}

fn put_event(out: &mut String, unit: u64, element: usize, event: &Event) -> std::fmt::Result {
    write!(out, "event {unit} {element} {} {}", event.time, event.ramp)?;
    let codes = &event.codes;
    if let Some(position) = codes.position {
        write!(out, " position{}", list(position))?;
    }
    match codes.gain {
        Some(GainCode::Silence) => write!(out, " gain silence")?,
        Some(GainCode::Level(code)) => write!(out, " gain {code}")?,
        None => {}
    }
    if let Some(size) = codes.size {
        write!(out, " size{}", list(size))?;
    }
    let others = [
        ("active", codes.active.map(u64::from)),
        ("importance", codes.importance),
        ("snap", codes.snap.map(u64::from)),
        ("zones", codes.zones),
        ("screen", codes.screen),
        ("depth", codes.depth),
        ("decorrelation", codes.decorrelation),
        ("divergence", codes.divergence),
        ("content", codes.content),
        ("no_trim", codes.no_trim.map(u64::from)),
    ];
    for (name, value) in others {
        if let Some(value) = value {
            write!(out, " {name} {value}")?;
        }
    }
    writeln!(out)
}
