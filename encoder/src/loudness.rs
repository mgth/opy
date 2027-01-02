// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright 2026 The OPY format authors

//! Loudness of the presentations made of fixed channels (6.3, LD-1), on their
//! channels with their gains and nothing else: integrated loudness and true peak of ITU-R BS.1770-5,
//! loudness range of EBU Tech 3342 (2023).
//!
//! Presentations with objects wait for the reference renderer (O-11).

use std::collections::TryReserveError;
use std::f64::consts::PI;
use std::iter::Peekable;
use std::vec::IntoIter;

use crate::encoder::{plan, Error, Settings};
use crate::motion::{Event, State};
use crate::object_metadata::Described;
use crate::programme::{Grid, Kind, Label, Measure, Measurement, Presentation, Programme};
use crate::source::Source;

/// Steps of 100 ms in a gating block, and in a block of the loudness range.
const GATING_BLOCK: usize = 4;
const RANGE_BLOCK: usize = 30;
/// Below this, in LKFS, a block is silence.
const ABSOLUTE_GATE: f64 = -70.;
/// Largest sample, as a number: full scale is 1.
const FULL_SCALE: f64 = (1 << 23) as f64;

/// The weight of a channel in the loudness (section 6.3 of the format, after
/// tables 4 and 5 of BS.1770-5).
fn weight(label: Label) -> f64 {
    match label.name() {
        Some("LFE" | "LFE2") => 0.,
        Some("Ls" | "Rs" | "Lsd" | "Rsd" | "Lw" | "Rw") => 1.41,
        _ => 1.,
    }
}

/// Measures the presentations that can be, from the samples of the input.
pub struct Meters {
    presentations: Vec<Meter>,
    channels: Vec<Channel>,
    /// In the input.
    elements: usize,
    sample_rate: u64,
    /// Samples given so far.
    given: u64,
}

/// One presentation.
struct Meter {
    /// Its number. Past the last one: all elements, which no presentation says.
    index: usize,
    /// Index in [`Meters::channels`], and weight.
    channels: Vec<(usize, f64)>,
}

impl Meters {
    /// `described`: the metadata of the source, which may state gains. A programme
    /// without any presentation counts as one that plays everything. Refuses what
    /// the format cannot hold, before anything whose size follows from the sample
    /// rate, and a programme that is not that of the source.
    pub fn new(
        source: &dyn Source,
        settings: &Settings,
        programme: &Programme,
        described: Option<&Described>,
    ) -> Result<Meters, Error> {
        let header = plan(source, settings)?.header;
        let count = programme.elements.len();
        let others = [
            header.elements(),
            described.map_or(count, |d| d.programme.elements.len()),
        ];
        if others != [count; 2] {
            return Err(Error::Refused(format!(
                "the programme has {count} elements, the source {} and its metadata {}",
                others[0], others[1]
            )));
        }
        let mut meters = Self::at(header.sample_rate, programme);
        // They take a pass over the whole metadata.
        if let Some(described) = described.filter(|_| !meters.is_empty()) {
            let elements: Vec<_> = meters.channels.iter().map(|c| c.element).collect();
            let gains = described.gains(&elements)?;
            for (channel, events) in meters.channels.iter_mut().zip(gains) {
                channel.gains = Gains::new(described.programme.grid, events);
            }
        }
        Ok(meters)
    }

    fn at(sample_rate: u32, programme: &Programme) -> Meters {
        let mut meters = Meters {
            presentations: vec![],
            channels: vec![],
            elements: programme.elements.len(),
            sample_rate: sample_rate.into(),
            given: 0,
        };
        let all: Vec<u8> = (0..=u8::MAX).take(programme.elements.len()).collect();
        let mut lists: Vec<&[u8]> = vec![];
        lists.extend(programme.presentations.iter().map(|p| &p.elements[..]));
        if lists.is_empty() {
            lists.push(&all);
        }
        for (index, elements) in lists.into_iter().enumerate() {
            if !programme.measurable(elements) {
                continue;
            }
            let kinds = elements
                .iter()
                .map(|&e| programme.elements[usize::from(e)].kind);
            let weights = kinds.map(|kind| match kind {
                Kind::Channel(label) => weight(label),
                Kind::Object => unreachable!("measurable"),
            });
            let channels = elements.iter().zip(weights);
            let channels = channels.map(|(&element, weight)| (meters.channel(element), weight));
            let channels = channels.collect();
            meters.presentations.push(Meter { index, channels });
        }
        meters
    }

    /// Whole steps in so many samples: the most whose [`end_of`] is not after.
    fn steps_in(&self, samples: u64) -> usize {
        ((10 * samples + 4) / self.sample_rate) as usize
    }

    /// Where the measure of this element is.
    fn channel(&mut self, element: u8) -> usize {
        let element = usize::from(element);
        let known = self.channels.iter().position(|c| c.element == element);
        known.unwrap_or_else(|| {
            self.channels.push(Channel::new(element, self.sample_rate));
            self.channels.len() - 1
        })
    }

    /// There is nothing to measure.
    pub fn is_empty(&self) -> bool {
        self.presentations.is_empty()
    }

    /// Takes the next samples of every element of the input. Refuses another number
    /// of elements, or of samples in one of them, with nothing changed.
    pub fn add(&mut self, samples: &[Vec<i32>]) -> Result<(), Error> {
        let length = samples.first().map_or(0, Vec::len);
        if samples.len() != self.elements || samples.iter().any(|s| s.len() != length) {
            return Err(Error::Refused(format!(
                "samples to measure for {} elements out of {}, or not as many for each",
                samples.len(),
                self.elements
            )));
        }
        let (rate, given) = (self.sample_rate, self.given);
        for channel in &mut self.channels {
            channel
                .add(&samples[channel.element], given, rate)
                .map_err(|_| out_of_memory())?;
        }
        self.given += length as u64;
        Ok(())
    }

    /// Writes the measurements, in place of any other, in the programme that was given to
    /// [`Self::new`], or in one with the same presentations. A programme that
    /// had none gets one that plays every element, if these can be measured.
    pub fn finish(mut self, programme: &mut Programme) -> Result<(), Error> {
        let whole = self.steps_in(self.given);
        for channel in &mut self.channels {
            channel
                .finish(self.given, self.sample_rate)
                .map_err(|_| out_of_memory())?;
        }
        for meter in &self.presentations {
            let measurements = self.measure(meter, whole);
            if programme.presentations.is_empty() {
                programme.presentations.push(Presentation {
                    name: String::new(),
                    language: String::new(),
                    elements: (0..=u8::MAX).take(programme.elements.len()).collect(),
                    measurements: vec![],
                    level: 0,
                    gains: vec![],
                });
            }
            if let Some(presentation) = programme.presentations.get_mut(meter.index) {
                // What the source states is no measurement.
                let all = &mut presentation.measurements;
                all.retain(|m| m.kind == Measure::Stated);
                all.splice(0..0, measurements);
            }
        }
        Ok(())
    }

    /// `whole`: the steps of the signal itself, without the silence after it.
    fn measure(&self, meter: &Meter, whole: usize) -> Vec<Measurement> {
        let channels = || meter.channels.iter().map(|&(i, w)| (&self.channels[i], w));
        // Weighted energy of each step, all channels together.
        let steps = channels().map(|(c, _)| c.steps.len()).max().unwrap_or(0);
        let mut energies = vec![0.; steps];
        for (channel, weight) in channels() {
            for (sum, energy) in energies.iter_mut().zip(&channel.steps) {
                *sum += weight * energy;
            }
        }
        let rate = self.sample_rate;
        let range = if whole < RANGE_BLOCK {
            f64::NAN
        } else {
            range(&energies, rate)
        };
        let peak = channels().map(|(c, _)| c.peak.highest).fold(0., f32::max);
        let found = [
            (Measure::Integrated, integrated(&energies[..whole], rate)),
            (Measure::Range, range),
            (Measure::TruePeak, 20. * f64::from(peak).log10()),
        ];
        // Silence has no loudness, and what is too short no range.
        let found = found.into_iter().filter(|(_, value)| value.is_finite());
        found
            .map(|(kind, value)| Measurement {
                kind,
                value: (100. * value).round() as i64,
            })
            .collect()
    }
}

fn loudness(energy: f64) -> f64 {
    -0.691 + 10. * energy.log10()
}

fn out_of_memory() -> Error {
    Error::Refused("out of memory for the loudness".into())
}

/// Where the first `steps` steps end: at the sample nearest to each tenth of a
/// second.
fn end_of(steps: usize, sample_rate: u64) -> u64 {
    (steps as u64 * sample_rate + 5) / 10
}

/// Mean energies of the blocks of so many steps, one block per step.
fn blocks(steps: &[f64], length: usize, rate: u64) -> impl Iterator<Item = f64> + '_ {
    steps.windows(length).enumerate().map(move |(first, w)| {
        let samples = end_of(first + length, rate) - end_of(first, rate);
        w.iter().sum::<f64>() / samples as f64
    })
}

/// The blocks above the absolute gate, and then above the relative one, which is
/// so many LU below their mean.
fn gated(steps: &[f64], length: usize, rate: u64, relative: f64) -> Vec<f64> {
    let mut kept: Vec<f64> = blocks(steps, length, rate)
        .filter(|&energy| loudness(energy) > ABSOLUTE_GATE)
        .collect();
    let gate = loudness(mean(&kept)) + relative;
    kept.retain(|&energy| loudness(energy) > gate);
    kept
}

/// Not a number if there is nothing.
fn mean(values: &[f64]) -> f64 {
    values.iter().sum::<f64>() / values.len() as f64
}

/// Integrated loudness, in LKFS.
fn integrated(steps: &[f64], rate: u64) -> f64 {
    loudness(mean(&gated(steps, GATING_BLOCK, rate, -10.)))
}

/// Loudness range, in LU.
fn range(steps: &[f64], rate: u64) -> f64 {
    let mut kept = gated(steps, RANGE_BLOCK, rate, -20.);
    if kept.is_empty() {
        return f64::NAN;
    }
    kept.sort_by(f64::total_cmp);
    let percentile = |part: f64| loudness(kept[((kept.len() - 1) as f64 * part).round() as usize]);
    percentile(0.95) - percentile(0.1)
}

/// One element.
struct Channel {
    element: usize,
    gains: Gains,
    filters: [Filter; 2],
    /// Of the step under way.
    energy: f64,
    /// Energy of each step of 100 ms, all its samples together.
    steps: Vec<f64>,
    peak: Peak,
}

impl Channel {
    fn new(element: usize, sample_rate: u64) -> Channel {
        Channel {
            element,
            gains: Gains::new(Grid::UNUSED, vec![]),
            filters: k_weighting(sample_rate as f64),
            energy: 0.,
            steps: vec![],
            peak: Peak::new(sample_rate),
        }
    }

    /// `given` samples came before these ones.
    fn add(
        &mut self,
        samples: &[i32],
        mut given: u64,
        sample_rate: u64,
    ) -> Result<(), TryReserveError> {
        for chunk in samples.chunks(CHUNK) {
            let mut signal = [0.; CHUNK];
            let signal = &mut signal[..chunk.len()];
            for (to, &from) in signal.iter_mut().zip(chunk) {
                *to = f64::from(from) / FULL_SCALE;
            }
            self.gains.apply(given, signal);
            self.peak.add(signal);
            self.weigh(signal, given, sample_rate)?;
            given += signal.len() as u64;
        }
        Ok(())
    }

    fn weigh(
        &mut self,
        mut signal: &[f64],
        mut given: u64,
        sample_rate: u64,
    ) -> Result<(), TryReserveError> {
        while !signal.is_empty() {
            let end = end_of(self.steps.len() + 1, sample_rate);
            let (step, rest) = signal.split_at(signal.len().min((end - given) as usize));
            for &sample in step {
                let [shelf, high_pass] = &mut self.filters;
                let weighted = high_pass.next(shelf.next(sample));
                self.energy += weighted * weighted;
            }
            given += step.len() as u64;
            if given == end {
                self.steps.try_reserve(1)?;
                self.steps.push(std::mem::take(&mut self.energy));
            }
            signal = rest;
        }
        Ok(())
    }

    /// The signal is silent after its last sample. That gives the last peaks, and
    /// 1.5 s of it, up to the end of the step under way, belong to the loudness range
    /// of a file (Tech 3342, reference code).
    fn finish(&mut self, mut given: u64, sample_rate: u64) -> Result<(), TryReserveError> {
        self.peak.add(&[0.; TAPS]);
        let enough = given + (3 * sample_rate).div_ceil(2);
        while given < enough || given != end_of(self.steps.len(), sample_rate) {
            let end = end_of(self.steps.len() + 1, sample_rate);
            let silence = [0.; CHUNK];
            let silence = &silence[..CHUNK.min((end - given) as usize)];
            self.weigh(silence, given, sample_rate)?;
            given += silence.len() as u64;
        }
        Ok(())
    }
}

/// The gain of one element, as time goes.
struct Gains {
    grid: Grid,
    state: State,
    /// Those to come.
    events: Peekable<IntoIter<Event>>,
}

impl Gains {
    fn new(grid: Grid, events: Vec<Event>) -> Gains {
        Gains {
            state: State::new(&grid),
            grid,
            events: events.into_iter().peekable(),
        }
    }

    /// Applies it to the samples from `at` on.
    fn apply(&mut self, mut at: u64, mut signal: &mut [f64]) {
        while !signal.is_empty() {
            while let Some(event) = self.events.next_if(|e| e.at <= at) {
                self.state.apply(&self.grid, &event);
            }
            let next = self.events.peek().map_or(u64::MAX, |e| e.at);
            let length = (next - at).min(signal.len() as u64);
            let (now, rest) = signal.split_at_mut(length as usize);
            if self.state.gain_moves(at) {
                for (sample, at) in now.iter_mut().zip(at..) {
                    *sample *= self.state.amplitude(&self.grid, at);
                }
            } else {
                let amplitude = self.state.amplitude(&self.grid, at);
                now.iter_mut().for_each(|sample| *sample *= amplitude);
            }
            at += length;
            signal = rest;
        }
    }
}

/// A filter of the second order.
struct Filter {
    b: [f64; 3],
    a: [f64; 2],
    state: [f64; 2],
}

impl Filter {
    fn next(&mut self, input: f64) -> f64 {
        let output = self.b[0] * input + self.state[0];
        self.state[0] = self.b[1] * input - self.a[0] * output + self.state[1];
        self.state[1] = self.b[2] * input - self.a[1] * output;
        output
    }
}

/// The two filters of BS.1770, which gives them at 48 kHz only: here, from the
/// analogue filters that give the same at that rate.
fn k_weighting(sample_rate: f64) -> [Filter; 2] {
    let filter = |frequency: f64, q: f64, b: &dyn Fn(f64) -> [f64; 3]| {
        let k = (PI * frequency / sample_rate).tan();
        let a0 = 1. + k / q + k * k;
        Filter {
            b: b(k),
            a: [2. * (k * k - 1.) / a0, (1. - k / q + k * k) / a0],
            state: [0.; 2],
        }
    };
    let shelf_q = 0.707_175_236_955_419_6;
    let shelf = |k: f64| {
        let high = 10f64.powf(3.999_843_853_973_347 / 20.);
        let band = high.powf(0.499_666_774_154_541_6);
        let a0 = 1. + k / shelf_q + k * k;
        [
            (high + band * k / shelf_q + k * k) / a0,
            2. * (k * k - high) / a0,
            (high - band * k / shelf_q + k * k) / a0,
        ]
    };
    [
        filter(1_681.974_450_955_533, shelf_q, &shelf),
        filter(38.135_470_876_024_44, 0.500_327_037_323_877_3, &|_| {
            [1., -2., 1.]
        }),
    ]
}

/// Samples on either side of the instant that an interpolation filter looks at.
const REACH: usize = 16;
const TAPS: usize = 2 * REACH;
/// Samples worked on at once.
const CHUNK: usize = 512;

/// The highest value of the signal between its samples too, at 192 kHz or more
/// (annex 2 of BS.1770-5).
struct Peak {
    /// One filter for each instant between two samples.
    filters: Vec<[f32; TAPS]>,
    /// The most that a filter makes of samples no higher than 1.
    most: f32,
    /// The last samples of before, then room for a chunk.
    recent: [f32; TAPS - 1 + CHUNK],
    highest: f32,
}

impl Peak {
    fn new(sample_rate: u64) -> Peak {
        let factor = 192_000u64.div_ceil(sample_rate);
        let filters: Vec<[f32; TAPS]> = (1..factor)
            .map(|i| interpolation(i as f64 / factor as f64))
            .collect();
        let gain = |filter: &[f32; TAPS]| filter.iter().map(|c| c.abs()).sum::<f32>();
        Peak {
            most: filters.iter().map(gain).fold(1., f32::max),
            filters,
            recent: [0.; TAPS - 1 + CHUNK],
            highest: 0.,
        }
    }

    fn add(&mut self, signal: &[f64]) {
        for chunk in signal.chunks(CHUNK) {
            let length = chunk.len();
            for (to, &from) in self.recent[TAPS - 1..].iter_mut().zip(chunk) {
                *to = from as f32;
            }
            let recent = &self.recent[..TAPS - 1 + length];
            let sample = highest(recent);
            self.highest = self.highest.max(sample);
            // Most of the time nothing here can go above what was found.
            if sample * self.most > self.highest {
                for filter in &self.filters {
                    let mut between = [0f32; CHUNK];
                    for (tap, &c) in filter.iter().enumerate() {
                        for (sum, &x) in between.iter_mut().zip(&recent[tap..]) {
                            *sum += c * x;
                        }
                    }
                    self.highest = self.highest.max(highest(&between[..length]));
                }
            }
            self.recent.copy_within(length..length + TAPS - 1, 0);
        }
    }
}

fn highest(values: &[f32]) -> f32 {
    values.iter().fold(0., |highest, v| highest.max(v.abs()))
}

/// The value at `part` of the way between the samples [`REACH`] - 1 and
/// [`REACH`]: a sine cardinal under a Kaiser window.
fn interpolation(part: f64) -> [f32; TAPS] {
    const SHAPE: f64 = 6.;
    let bessel = |x: f64| {
        let terms = (1..30).scan(1., |term, k| {
            *term *= (x / 2. / f64::from(k)).powi(2);
            Some(*term)
        });
        1. + terms.sum::<f64>()
    };
    let raw: [f64; TAPS] = std::array::from_fn(|tap| {
        let x = tap as f64 - (REACH - 1) as f64 - part;
        let window = (1. - (x / REACH as f64).powi(2)).max(0.).sqrt();
        (PI * x).sin() / (PI * x) * bessel(SHAPE * window) / bessel(SHAPE)
    });
    // A constant stays what it is.
    let sum: f64 = raw.iter().sum();
    raw.map(|c| (c / sum) as f32)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::motion::{Flat, Gain, Values};
    use crate::source::MemorySource;

    /// A tone of 1 kHz, or so many samples of any other: peak level in dBFS, and
    /// phase at the first sample in degrees.
    fn tone(rate: u32, frequency: f64, seconds: f64, level: f64, phase: f64) -> Vec<i32> {
        let peak = 10f64.powf(level / 20.) * FULL_SCALE;
        let count = (seconds * f64::from(rate)).round() as u32;
        let angle = |t: u32| 2. * PI * frequency * f64::from(t) / f64::from(rate);
        (0..count)
            .map(|t| (peak * (angle(t) + phase.to_radians()).sin()).round() as i32)
            .collect()
    }

    /// Measurements of one presentation of all these channels.
    fn measured(rate: u32, channels: &[(&str, Vec<i32>)]) -> [Option<f64>; 3] {
        let kinds = channels.iter().map(|(label, _)| {
            let label = Label::from_name(label).unwrap_or(Label::UNKNOWN);
            Kind::Channel(label).into()
        });
        let mut programme = Programme::new(Grid::UNUSED, kinds.collect());
        let mut meters = Meters::at(rate, &programme);
        let samples: Vec<_> = channels.iter().map(|(_, samples)| samples).collect();
        // In pieces that fall anywhere.
        let mut start = 0;
        for length in [1, 700, 4799, 12_345].into_iter().cycle() {
            let end = samples[0].len().min(start + length);
            let piece: Vec<_> = samples.iter().map(|s| s[start..end].to_vec()).collect();
            meters.add(&piece).unwrap();
            start = end;
            if end == samples[0].len() {
                break;
            }
        }
        meters.finish(&mut programme).unwrap();
        let found = programme.presentations.first();
        let found = found.map_or(&[][..], |p| &p.measurements);
        [Measure::Integrated, Measure::Range, Measure::TruePeak].map(|kind| {
            let of_kind = found.iter().find(|m| m.kind == kind);
            of_kind.map(|m| m.value as f64 / 100.)
        })
    }

    fn stereo(rate: u32, samples: Vec<i32>) -> [Option<f64>; 3] {
        measured(rate, &[("L", samples.clone()), ("R", samples)])
    }

    /// Tones of 1 kHz one after the other: seconds, and level in dBFS.
    fn tones(rate: u32, parts: &[(f64, f64)]) -> Vec<i32> {
        let parts = parts.iter();
        let parts = parts.map(|&(seconds, level)| tone(rate, 1000., seconds, level, 0.));
        parts.flatten().collect()
    }

    #[track_caller]
    fn near(found: Option<f64>, expected: f64, below: f64, above: f64) {
        let error = found.expect("not measured") - expected;
        assert!((-below..=above).contains(&error), "{found:?}, {expected}");
    }

    /// BS.1770-5, tables 1 and 2.
    #[test]
    fn filters_at_48_khz() {
        let [shelf, high_pass] = k_weighting(48_000.);
        let found = [shelf.b.to_vec(), shelf.a.into(), high_pass.a.into()].concat();
        let expected = [
            1.53512485958697,
            -2.69169618940638,
            1.19839281085285,
            -1.69065929318241,
            0.73248077421585,
            -1.99004745483398,
            0.99007225036621,
        ];
        for (found, expected) in found.iter().zip(expected) {
            assert!((found - expected).abs() < 1e-8, "{found} {expected}");
        }
    }

    /// EBU Tech 3341, test signals 1 to 6.
    #[test]
    fn integrated_loudness() {
        for rate in [44_100, 48_000, 96_000] {
            let [found, _, peak] = stereo(rate, tones(rate, &[(20., -23.)]));
            near(found, -23., 0.1, 0.1);
            near(peak, -23., 0.1, 0.1);
        }
        let loudness = |parts: &[(f64, f64)]| stereo(48_000, tones(48_000, parts))[0];
        near(loudness(&[(20., -33.)]), -33., 0.1, 0.1);
        let three = [(10., -36.), (60., -23.), (10., -36.)];
        near(loudness(&three), -23., 0.1, 0.1);
        let five = [
            (10., -72.),
            (10., -36.),
            (60., -23.),
            (10., -36.),
            (10., -72.),
        ];
        near(loudness(&five), -23., 0.1, 0.1);
        let louder = [(20., -26.), (20.1, -20.), (20., -26.)];
        near(loudness(&louder), -23., 0.1, 0.1);

        let level = |level| tones(48_000, &[(20., level)]);
        let mut channels = vec![
            ("L", level(-28.)),
            ("R", level(-28.)),
            ("C", level(-24.)),
            ("Ls", level(-30.)),
            ("Rs", level(-30.)),
        ];
        near(measured(48_000, &channels)[0], -23., 0.1, 0.1);
        // The LFE channel counts for the peak only.
        channels.push(("LFE", level(-3.)));
        let [found, _, peak] = measured(48_000, &channels);
        near(found, -23., 0.1, 0.1);
        near(peak, -3., 0.1, 0.1);
        // Behind, the weight is that of the front.
        (channels[3].0, channels[4].0) = ("Lb", "Rb");
        let behind = measured(48_000, &channels)[0].unwrap();
        assert!(behind < found.unwrap() - 0.2, "{behind}");
    }

    /// EBU Tech 3342, test signals 1 to 4.
    #[test]
    fn loudness_range() {
        for (levels, expected) in [
            (&[-20., -30.][..], 10.),
            (&[-20., -15.], 5.),
            (&[-40., -20.], 20.),
            (&[-50., -35., -20., -35., -50.], 15.),
        ] {
            let parts: Vec<_> = levels.iter().map(|&level| (20., level)).collect();
            near(stereo(48_000, tones(48_000, &parts))[1], expected, 1., 1.);
        }
    }

    /// EBU Tech 3341, test signals 15 to 19, and other rates.
    #[test]
    fn true_peak() {
        let half = 20. * 0.5f64.log10();
        for rate in [44_100, 48_000, 88_200, 96_000, 176_400, 192_000] {
            for (part, phase, level) in [
                (4., 0., half),
                (4., 45., half),
                (6., 60., half),
                (8., 67.5, half),
                (4., 45., 20. * 1.41f64.log10()),
            ] {
                // With a slow start and end, as the test asks.
                let frequency = f64::from(rate) / part;
                let mut samples = tone(rate, frequency, 0.1, level, phase);
                let fade = rate as usize / 100;
                let last = samples.len() - 1;
                for i in 0..fade {
                    for at in [i, last - i] {
                        samples[at] = (samples[at] as f64 * i as f64 / fade as f64) as i32;
                    }
                }
                // From 192 kHz on, only the samples count.
                if rate < 192_000 {
                    near(stereo(rate, samples)[2], level, 0.4, 0.2);
                }
            }
        }
    }

    /// The highest point may be after the last sample, or before the first one.
    #[test]
    fn peaks_at_the_ends() {
        let high = 1 << 22;
        for (at, count) in [(0, 40_000), (39_998, 40_000), (511, 40_000)] {
            let mut samples = vec![0; count];
            samples[at..at + 2].fill(high);
            let peak = stereo(48_000, samples)[2].unwrap();
            assert!((-4.5..-3.).contains(&peak), "{at}: {peak}");
        }
    }

    /// Blocks of 400 ms have 4411 samples at 11 027 Hz, to the nearest one, and a
    /// tone has the same loudness whatever the rate.
    #[test]
    fn blocks_of_a_fraction_of_a_sample() {
        let of = |rate, count: usize| {
            let mut samples = tones(rate, &[(1., -20.)]);
            samples.truncate(count);
            stereo(rate, samples)[0]
        };
        assert_eq!(of(11_027, 4410), None);
        near(of(11_027, 4411), -20., 0.1, 0.1);
        for rate in [8_001, 11_025, 11_027, 22_055, 44_101] {
            let count = (4 * u64::from(rate) + 5) / 10;
            assert_eq!(of(rate, count as usize - 1), None, "{rate}");
            assert!(of(rate, count as usize).is_some(), "{rate}");
            near(stereo(rate, tones(rate, &[(20., -23.)]))[0], -23., 0.1, 0.1);
        }
    }

    /// Gains that metadata states are those of samples multiplied beforehand.
    #[test]
    fn gains_of_the_metadata() {
        let grid = Grid {
            gain: 4,
            ..Grid::UNUSED
        };
        let event = |at, ramp, gain: Option<Gain>, active: Option<u64>| {
            let mut values = Values {
                gain,
                ..Values::default()
            };
            values.flat[Flat::Active as usize] = active;
            Event { at, ramp, values }
        };
        let events = vec![
            event(0, 0, Some(Gain::Silence), None),
            // Linear in amplitude, then in dB, down to -10 dB.
            event(1000, 240_000, Some(Gain::Level(0)), None),
            event(300_000, 100_001, Some(Gain::Level(-40)), None),
            event(350_000, 0, None, Some(0)),
            event(370_000, 0, None, Some(1)),
        ];
        let gain = |t: usize| match t {
            0..1000 | 350_000..370_000 => 0.,
            1000..241_000 => (t - 1000) as f64 / 240_000.,
            241_000..300_000 => 1.,
            300_000..400_001 => 10f64.powf(-((t - 300_000) as f64) / 100_001. / 2.),
            _ => 10f64.powf(-0.5),
        };
        let samples = tones(48_000, &[(10., -12.)]);
        let expected = samples.iter().enumerate();
        let expected = expected.map(|(t, &s)| (f64::from(s) * gain(t)).round() as i32);
        let expected = measured(48_000, &[("C", expected.collect())]);

        let channel = Kind::Channel(Label::from_name("C").unwrap());
        let mut programme = Programme::new(Grid::UNUSED, vec![channel.into()]);
        let mut meters = Meters::at(48_000, &programme);
        meters.channels[0].gains = Gains::new(grid, events);
        for piece in samples.chunks(7001) {
            meters.add(&[piece.to_vec()]).unwrap();
        }
        meters.finish(&mut programme).unwrap();
        let found = &programme.presentations[0].measurements;
        assert_eq!(found.len(), 3);
        for (found, expected) in found.iter().zip(expected) {
            near(
                Some(found.value as f64 / 100.),
                expected.unwrap(),
                0.011,
                0.011,
            );
        }
    }

    #[test]
    fn samples_that_do_not_fit() {
        let elements = ["L", "R"].map(|l| Kind::Channel(Label::from_name(l).unwrap()).into());
        let programme = Programme::new(Grid::UNUSED, elements.into());
        let source = |elements| MemorySource {
            sample_rate: 48_000,
            samples: vec![vec![1000; 48_000]; elements],
        };
        let new = |elements| Meters::new(&source(elements), &Settings::default(), &programme, None);
        assert!(new(1).is_err());
        assert!(new(3).is_err());
        let mut meters = new(2).unwrap();
        let [some, more] = [100, 101].map(|length| vec![1000; length]);
        for wrong in [
            vec![],
            vec![some.clone()],
            vec![some.clone(); 3],
            vec![some.clone(), more.clone()],
            vec![more, some.clone()],
        ] {
            assert!(meters.add(&wrong).is_err());
        }
        meters.add(&[some.clone(), some]).unwrap();
        assert_eq!(meters.given, 100);
    }

    #[test]
    fn what_has_no_measurement() {
        assert_eq!(stereo(48_000, vec![0; 200_000]), [None; 3]);
        // The presentation is there all the same.
        let channel = Kind::Channel(Label::from_name("L").unwrap());
        let mut programme = Programme::new(Grid::UNUSED, vec![channel.into()]);
        let mut meters = Meters::at(48_000, &programme);
        meters.add(&[vec![0; 48_000]]).unwrap();
        meters.finish(&mut programme).unwrap();
        assert_eq!(programme.presentations.len(), 1);
        assert_eq!(programme.presentations[0].measurements, []);
        // Neither loudness nor range.
        let short = stereo(48_000, tones(48_000, &[(0.399, -20.)]));
        assert_eq!((short[0], short[1], short[2].is_some()), (None, None, true));
        // No range.
        let short = stereo(48_000, tones(48_000, &[(2.999, -20.)]));
        assert_eq!((short[0].is_some(), short[1]), (true, None));
        let long = stereo(48_000, tones(48_000, &[(3., -20.)]));
        // The silence after it counts.
        near(long[1], 2.32, 0.02, 0.02);
        // A channel that may be anywhere.
        let samples = tones(48_000, &[(5., -20.)]);
        assert_eq!(
            measured(48_000, &[("L", samples.clone()), ("?", samples)]),
            [None; 3]
        );
    }
}
