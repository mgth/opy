// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright 2026 The OPY format authors

//! Rounding before the lossless coding (CQ-2a): the low bits that the rest of the
//! mix is expected to hide are set to zero. What is left is coded without loss.
//!
//! The rule was fitted to consumer streams whose encoder does the same: the bits
//! kept follow above all the level of the whole mix (without the voices, except for
//! themselves), and only a little that of the element. No listening test has confirmed it.

use std::f64::consts::TAU;
use std::io;

use crate::encoder::Error;
use crate::motion::{Event, State};
use crate::object_metadata::Described;
use crate::programme::{Grid, Kind, Label, Programme, Role};
use crate::source::Source;
use crate::steps::STEP_SIZE;

/// Low bits set to zero, at least and at most: 20 to 15 bits are kept.
const LEAST: f64 = 4.;
const MOST: f64 = 9.;
/// Low bits per bit of level (6 dB) of the whole mix, and of the element itself.
const PER_MIX: f64 = 0.596;
const PER_OWN: f64 = 0.167;
/// More of them for a bass channel.
const BASS: f64 = 1.228;
const OFFSET: f64 = -5.5535;
/// Levels are taken without what is below this frequency, in Hz: it hides little.
const LOW_CUT: usize = 150;

/// What decides how many bits are kept.
pub struct Rounding {
    sample_rate: u32,
    grid: Grid,
    elements: Vec<Heard>,
    /// The elements that play together, in each presentation.
    presentations: Vec<Vec<usize>>,
    meter: Meter,
}

/// A source whose samples are rounded.
///
/// What is read depends on the position only, not on how the source is cut into
/// reads.
pub struct Rounded<'a> {
    source: &'a mut (dyn Source + Send),
    rounding: Rounding,
}

/// How loud an element is played.
struct Heard {
    bass: bool,
    /// It belongs to one version of the programme: another one has other voices.
    voice: bool,
    /// Lowest and highest factor that a listener may apply (RE-4).
    listener: [f64; 2],
    gains: Gains,
}

impl<'a> Rounded<'a> {
    pub fn new(source: &'a mut (dyn Source + Send), rounding: Rounding) -> Result<Self, Error> {
        let given = (source.elements(), source.sample_rate());
        if given != (rounding.elements.len(), rounding.sample_rate) {
            return Err(Error::Refused(
                "the rounding was prepared for other elements or another sample rate".into(),
            ));
        }
        Ok(Rounded { source, rounding })
    }
}

impl Rounding {
    /// For the elements of `programme`. `kept` gives the number of each of them in
    /// `described`, the metadata if there is any.
    pub fn new(
        sample_rate: u32,
        programme: &Programme,
        described: Option<&Described>,
        kept: &[usize],
    ) -> Result<Self, Error> {
        let count = programme.elements.len();
        if kept.len() != count {
            return Err(Error::Refused(format!(
                "the programme has {count} elements and {} are kept",
                kept.len()
            )));
        }
        let mut stated = vec![false; count];
        for source in programme.sources.iter().filter(|s| s.rounded) {
            source
                .elements
                .iter()
                .for_each(|&e| stated[usize::from(e)] = true);
        }
        if stated.contains(&false) {
            return Err(Error::Refused(
                "every element that is rounded must have a source that says so".into(),
            ));
        }
        let (grid, gains) = match described {
            Some(described) => (described.programme.grid, described.gains(kept)?),
            None => (Grid::UNUSED, vec![vec![]; count]),
        };
        let elements = programme.elements.iter().zip(gains).enumerate();
        let elements = elements.map(|(number, (element, events))| Heard {
            bass: matches!(element.kind, Kind::Channel(label) if is_bass(label)),
            voice: is_voice(programme, number),
            listener: listener(programme, number),
            gains: Gains::new(&grid, events),
        });
        let elements = elements.collect();
        let lists = programme.presentations.iter();
        let lists = lists.map(|p| p.elements.iter().map(|&e| e.into()).collect());
        let mut presentations: Vec<Vec<usize>> = lists.collect();
        if presentations.is_empty() {
            presentations.push((0..count).collect());
        }
        Ok(Rounding {
            sample_rate,
            meter: Meter::new(sample_rate),
            grid,
            elements,
            presentations,
        })
    }

    /// The low bits to set to zero in each element, in the frame that starts at
    /// `start`, from the energy of each.
    fn steps(&mut self, start: u64, energies: &[f64]) -> Vec<u32> {
        let end = start + self.meter.frame as u64;
        let grid = &self.grid;
        let heard = self.elements.iter_mut().zip(energies);
        // What an element hides at least, and the most that its noise is amplified.
        let heard: Vec<(f64, f64)> = heard
            .map(|(element, energy)| {
                let [low, high] = element.gains.range(grid, start, end);
                let low = low * element.listener[0];
                (energy * low * low, high * element.listener[1])
            })
            .collect();
        let bits = |energy: f64| 0.5 * (energy + 1.).log2();
        // The voices are not counted on to hide the rest. What the versions of a
        // programme share is then rounded in the same way in each of them, and can be
        // stored once, even if they were encoded apart.
        let elements = &self.elements;
        let level = |p: &[usize], voices: bool| {
            let counted = p.iter().filter(|&&e| voices || !elements[e].voice);
            counted.map(|&e| heard[e].0).sum::<f64>()
        };
        let mixes = self.presentations.iter();
        let mixes: Vec<_> = mixes
            .map(|p| (p, [level(p, false), level(p, true)]))
            .collect();
        let elements = heard.iter().zip(elements).enumerate();
        elements
            .map(|(number, (&(hides, gain), element))| {
                let mixes = mixes.iter().filter(|(p, _)| p.contains(&number));
                let quietest = mixes
                    .map(|m| m.1[usize::from(element.voice)])
                    .fold(f64::INFINITY, f64::min);
                if gain == 0. || quietest.is_infinite() {
                    return LEAST as u32;
                }
                let bass = if element.bass { BASS } else { 0. };
                let step = PER_MIX * bits(quietest) + PER_OWN * bits(hides) + bass + OFFSET;
                (step - gain.log2()).round().clamp(LEAST, MOST) as u32
            })
            .collect()
    }
}

fn is_bass(label: Label) -> bool {
    matches!(label.name(), Some("LFE" | "LFE2"))
}

fn is_voice(programme: &Programme, element: usize) -> bool {
    programme.groups.iter().any(|group| {
        matches!(
            group.role,
            Role::Dialogue | Role::AudioDescription | Role::Commentary
        ) && group.elements.iter().any(|&e| usize::from(e) == element)
    })
}

/// The lowest and the highest factor that a listener may apply to an element, by
/// all its groups together.
fn listener(programme: &Programme, element: usize) -> [f64; 2] {
    let groups = programme.groups.iter();
    let groups = groups.filter(|g| g.elements.iter().any(|&e| usize::from(e) == element));
    let ranges = groups.map(|g| g.gain_range.map(|quarters| quarters as f64 / 4.));
    let [low, high] = ranges.fold([0.; 2], |sum, range| [sum[0] + range[0], sum[1] + range[1]]);
    [low, high].map(|decibels| 10f64.powf(decibels / 20.))
}

/// The nearest multiple of 2^`step` in 24 bits.
fn round(sample: i32, step: u32) -> i32 {
    let size = 1 << step;
    let nearest = (sample + size / 2) & -size;
    if nearest >= 1 << 23 {
        nearest - size
    } else {
        nearest
    }
}

impl Source for Rounded<'_> {
    fn elements(&self) -> usize {
        self.source.elements()
    }

    fn sample_rate(&self) -> u32 {
        self.source.sample_rate()
    }

    fn total(&self) -> u64 {
        self.source.total()
    }

    fn labels(&self) -> Vec<Option<Label>> {
        self.source.labels()
    }

    fn validate(&self) -> Result<(), String> {
        self.source.validate()
    }

    fn read(&mut self, start: u64, count: usize) -> io::Result<Vec<Vec<i32>>> {
        let rounding = &mut self.rounding;
        let frame = rounding.meter.frame;
        let margin = (frame / 2) as u64;
        let end = start + count as u64;
        let first = start / frame as u64 * frame as u64;
        // The windows go beyond the frames, and stop at the ends of the source.
        let from = first.saturating_sub(margin);
        let last = end.next_multiple_of(frame as u64) + margin;
        let to = last.min(self.source.total()).max(end);
        let around = self.source.read(from, (to - from) as usize)?;
        let short = |s: &Vec<i32>| s.len() as u64 != to - from;
        if around.len() != rounding.elements.len() || around.iter().any(short) {
            return Err(io::Error::other("the source returned too few samples"));
        }
        let wanted = (start - from) as usize..(end - from) as usize;
        let mut rounded: Vec<Vec<i32>> = around.iter().map(|s| s[wanted.clone()].into()).collect();
        for at in (first..end).step_by(frame) {
            let energies: Vec<f64> = around
                .iter()
                .map(|samples| rounding.meter.energy(samples, at as i64 - from as i64))
                .collect();
            let steps = rounding.steps(at, &energies);
            let here = at.max(start) - start..(at + frame as u64).min(end) - start;
            for (samples, step) in rounded.iter_mut().zip(steps) {
                for sample in &mut samples[here.start as usize..here.end as usize] {
                    *sample = round(*sample, step);
                }
            }
        }
        Ok(rounded)
    }
}

/// Measures the energy of a signal around a frame.
struct Meter {
    /// Samples between two decisions: about 10 ms, whole pieces of section 5.3.
    frame: usize,
    /// Twice as long as a frame.
    window: Vec<f64>,
    /// The window times the cosine and the sine of each frequency to leave out.
    low: Vec<[Vec<f64>; 2]>,
    /// Energy of the window itself.
    power: f64,
}

impl Meter {
    fn new(sample_rate: u32) -> Meter {
        let rate = sample_rate as usize;
        let frame = (rate + 50 * STEP_SIZE) / (100 * STEP_SIZE);
        let frame = frame.max(1) * STEP_SIZE;
        let length = 2 * frame;
        let turn = |k: usize, t: usize| TAU * (k * t % length) as f64 / length as f64;
        let window: Vec<f64> = (0..length).map(|t| 0.5 - 0.5 * turn(1, t).cos()).collect();
        // Frequencies k * rate / length below the cut. The first one is constant.
        let low = (0..(LOW_CUT * length).div_ceil(rate)).map(|k| {
            let times = |f: fn(f64) -> f64| {
                let window = window.iter().enumerate();
                window.map(|(t, w)| w * f(turn(k, t))).collect()
            };
            [times(f64::cos), times(f64::sin)]
        });
        Meter {
            frame,
            low: low.collect(),
            power: window.iter().map(|w| w * w).sum(),
            window,
        }
    }

    /// Mean square of the samples around the frame that starts at `at`; outside of
    /// `samples` there is silence.
    fn energy(&self, samples: &[i32], at: i64) -> f64 {
        let start = at - self.frame as i64 / 2;
        let skipped = (-start).max(0) as usize;
        let start = start.max(0) as usize;
        let length = (self.window.len() - skipped).min(samples.len() - start);
        let samples = &samples[start..start + length];
        let product = |weights: &[f64]| -> f64 {
            let pairs = samples.iter().zip(&weights[skipped..]);
            pairs.map(|(&s, w)| f64::from(s) * w).sum()
        };
        let pairs = samples.iter().zip(&self.window[skipped..]);
        let all: f64 = pairs.map(|(&s, w)| (f64::from(s) * w).powi(2)).sum();
        let low = self.low.iter().enumerate().map(|(k, waves)| {
            let twice = if k == 0 { 1. } else { 2. };
            twice * waves.iter().map(|w| product(w).powi(2)).sum::<f64>()
        });
        let low = low.sum::<f64>() / self.window.len() as f64;
        (all - low).max(0.) / self.power
    }
}

/// The gain that the metadata gives an element, as time goes.
struct Gains {
    events: Vec<Event>,
    /// At the start of the last range asked for.
    known: Reached,
    /// At the end of it.
    reached: Reached,
}

#[derive(Clone)]
struct Reached {
    at: u64,
    state: State,
    /// Events applied: those up to `at`.
    applied: usize,
}

impl Reached {
    fn beginning(grid: &Grid) -> Reached {
        Reached {
            at: 0,
            state: State::new(grid),
            applied: 0,
        }
    }

    fn apply(&mut self, grid: &Grid, event: &Event) {
        self.state.apply(grid, event);
        self.applied += 1;
        self.at = event.at;
    }
}

impl Gains {
    fn new(grid: &Grid, events: Vec<Event>) -> Gains {
        Gains {
            events,
            known: Reached::beginning(grid),
            reached: Reached::beginning(grid),
        }
    }

    /// Bounds of the factor from `from` to before `to`, which comes after it, as
    /// [`State::amplitude_bounds`] gives them. Quick if the ranges go forward, or if one comes again.
    fn range(&mut self, grid: &Grid, from: u64, to: u64) -> [f64; 2] {
        let mut now = if self.reached.at <= from {
            self.reached.clone()
        } else if self.known.at <= from {
            self.known.clone()
        } else {
            Reached::beginning(grid)
        };
        while let Some(event) = self.events.get(now.applied).filter(|e| e.at <= from) {
            now.apply(grid, event);
        }
        self.known = now.clone();
        let mut range = [f64::INFINITY, 0.];
        let mut start = from;
        loop {
            let next = self.events.get(now.applied).map(|e| e.at);
            let end = next.filter(|&at| at < to).unwrap_or(to);
            let [low, high] = now.state.amplitude_bounds(grid, start, end - 1);
            range = [range[0].min(low), range[1].max(high)];
            if end == to {
                break;
            }
            start = end;
            // Of what is stated for one sample, only the outcome is ever in force.
            while let Some(event) = self.events.get(now.applied).filter(|e| e.at == start) {
                now.apply(grid, event);
            }
        }
        self.reached = now;
        range
    }
}

#[cfg(test)]
#[path = "rounding_tests.rs"]
mod tests;
