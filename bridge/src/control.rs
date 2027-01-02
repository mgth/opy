// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright 2026 The OPY format authors

//! The dynamic range control of the source (section 9a), handed to the host, which
//! applies it.

use bridge_api::RDecodedFrame;
use opy_decoder::{Error, GainScale, Presentation, Unit};

/// What the listener wants.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum Strength {
    #[default]
    Off,
    Light,
    Strong,
}

impl Strength {
    /// By the names that the other bridges have for them.
    pub const NAMES: [(&'static str, Strength); 3] = [
        ("Off", Strength::Off),
        ("standard/line", Strength::Light),
        ("heavy/RF", Strength::Strong),
    ];
}

/// Longest frame during a ramp, in samples. The host adds small steps in `f32`: each frame
/// ends on the right gain, so that what it rounds does not add up.
const LONGEST: u32 = 256;

/// The gain from a sample of the unit on: `total` samples from `from` to `to`, of which
/// `over` are over there.
#[derive(Debug, Clone, Copy)]
struct Step {
    time: u32,
    from: f64,
    to: f64,
    total: u32,
    over: u32,
}

impl Step {
    fn rest(gain: f64) -> Self {
        Step { time: 0, from: gain, to: gain, total: 0, over: 0 }
    }

    /// The gain after `over` samples of the ramp.
    fn after(&self, over: u32) -> f64 {
        match over < self.total {
            true => self.from + (self.to - self.from) * f64::from(over) / f64::from(self.total),
            false => self.to,
        }
    }

    /// That of the sample before `time`, a sample of the unit.
    fn before(&self, time: u32) -> f64 {
        self.after(self.over.saturating_add(time - self.time))
    }

    /// Where its ramp ends.
    fn end(&self) -> u32 {
        self.time.saturating_add(self.total.saturating_sub(self.over))
    }
}

#[derive(Debug)]
pub struct Control {
    pub strength: Strength,
    /// The sequences of the presentation, light then strong.
    sequences: [Option<u64>; 2],
    /// Of the unit being played, in time order. The first one is at its start.
    steps: Vec<Step>,
    /// The first sample needs a frame of its own, which gives its gain at once.
    jumps: bool,
    /// What goes on after the unit being played.
    next: Step,
    /// The gain of the host after it, if it is known.
    told: Option<f64>,
}

impl Control {
    pub fn new(presentation: Option<&Presentation>) -> Self {
        let of = |strength| {
            let mut all = presentation?.gains.iter();
            all.find(|gains| gains.strength == strength).map(|gains| gains.sequence)
        };
        Control {
            strength: Strength::Off,
            sequences: [of(1), of(2)],
            steps: Vec::new(),
            jumps: false,
            next: Step::rest(1.0),
            told: None,
        }
    }

    /// Reads the gains of a unit, and adds to `cuts` where a frame must start.
    pub fn follow(&mut self, unit: &Unit, cuts: &mut Vec<u32>) -> Result<(), Error> {
        let [light, strong] = self.sequences;
        let sequence = match self.strength {
            Strength::Off => None,
            Strength::Light => light,
            Strength::Strong => strong.or(light),
        };
        let gains = sequence.map_or(Ok(None), |sequence| unit.gains(sequence))?;
        self.steps.clear();
        let mut last = Step::rest(1.0);
        if let Some(gains) = gains {
            last = Step::rest(factor(gains.scale, gains.code));
            if let Some([total, over, from]) = gains.ramping {
                let from = from as f64 / f64::from(1 << 24);
                last = Step { from, total: total as u32, over: over as u32, ..last };
            }
            for event in gains.events() {
                let (time, to) = (event.time as u32, factor(gains.scale, event.code));
                // One on sample 0 ends what the state says.
                if time > 0 {
                    self.steps.push(last);
                }
                last = Step { time, from: last.before(time), to, total: event.ramp, over: 0 };
            }
        }
        self.steps.push(last);
        self.plan(unit.count as u32, cuts);
        Ok(())
    }

    /// The host may have another gain than the one it was told.
    pub fn tell_again(&mut self) {
        self.told = None;
    }

    /// What comes next may be from elsewhere.
    pub fn forget(&mut self) {
        (self.next, self.told) = (Step::rest(1.0), None);
    }

    /// Nothing is known of the gains of the `count` samples that come: the ramp under way
    /// continues, then holds.
    pub fn hold(&mut self, count: u32, cuts: &mut Vec<u32>) {
        self.steps.clear();
        self.steps.push(match self.strength {
            Strength::Off => Step::rest(1.0),
            _ => self.next,
        });
        self.plan(count, cuts);
    }

    /// Where frames must start in a unit of `count` samples, and what comes after it.
    fn plan(&mut self, count: u32, cuts: &mut Vec<u32>) {
        cuts.clear();
        let first = self.steps[0];
        let before = first.before(0);
        // What is stated of a ramp is rounded.
        let has_it = self.told.is_some_and(|told| (told - before).abs() <= 1e-6 * told.max(1.0));
        self.jumps = !has_it && first.end() > 0;
        cuts.extend(self.jumps.then_some(1));
        let ends = self.steps.iter().skip(1).map(|step| step.time).chain([count]);
        for (step, end) in self.steps.iter().zip(ends) {
            let ramp = step.end().min(end);
            cuts.extend((step.time..ramp).step_by(LONGEST as usize));
            cuts.push(ramp);
        }
        let last = self.steps[self.steps.len() - 1];
        let over = last.over.saturating_add(count - last.time);
        self.next = Step { time: 0, over, ..last };
        self.told = Some(self.next.before(0));
    }

    /// Tells the host, with the frames of the unit followed last. It has the gain of a
    /// frame at the end of it.
    pub fn apply(&self, frames: &mut [RDecodedFrame]) {
        let (mut start, mut at) = (0, 0);
        for frame in frames {
            let end = start + frame.sample_count;
            while self.steps.get(at + 1).is_some_and(|next| next.time <= start) {
                at += 1;
            }
            let step = &self.steps[at];
            frame.drc_gain = step.before(end) as f32;
            let ramps = start < step.end() && !(self.jumps && start == 0);
            frame.drc_ramp_duration = if ramps { frame.sample_count } else { 0 };
            start = end;
        }
    }
}

fn factor(scale: GainScale, code: i64) -> f64 {
    let value = |per: u32| code as f64 / f64::from(per);
    match scale {
        GainScale::Octaves(per) => value(per).exp2(),
        GainScale::Decibels(per) => 10f64.powf(value(per) / 20.0),
        GainScale::Factors(per) => value(per),
    }
}
