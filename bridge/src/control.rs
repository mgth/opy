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

/// The gain goes in a straight line to `to`, from the value it has.
#[derive(Debug, Clone, Copy, Default)]
struct Step {
    /// Sample of the unit.
    time: u32,
    ramp: u32,
    to: f32,
}

#[derive(Debug, Default)]
pub struct Control {
    pub strength: Strength,
    /// The sequences of the presentation, light then strong.
    sequences: [Option<u64>; 2],
    /// Of the unit being played, in time order. The first one is at its start.
    steps: Vec<Step>,
    /// Where the last unit followed ends, if the host has its gain.
    told: Option<u64>,
    /// The samples of the unit being played.
    length: u32,
}

impl Control {
    pub fn new(presentation: Option<&Presentation>) -> Self {
        let of = |strength| {
            let mut all = presentation?.gains.iter();
            all.find(|gains| gains.strength == strength).map(|gains| gains.sequence)
        };
        Control { sequences: [of(1), of(2)], ..Control::default() }
    }

    /// Reads the gains of a unit, and adds to `cuts` where a frame must start.
    /// `position`: where the unit was expected.
    pub fn follow(
        &mut self,
        unit: &Unit,
        position: Option<u64>,
        cuts: &mut Vec<u32>,
    ) -> Result<(), Error> {
        cuts.clear();
        self.steps.clear();
        self.length = unit.count as u32;
        let [light, strong] = self.sequences;
        let sequence = match self.strength {
            Strength::Off => None,
            Strength::Light => light,
            Strength::Strong => strong.or(light),
        };
        let Some(sequence) = sequence else {
            self.told = None;
            return Ok(());
        };
        let follows = self.told.is_some() && position == Some(unit.start) && self.told == position;
        self.told = Some(unit.start + unit.count as u64);
        let Some(gains) = unit.gains(sequence)? else {
            self.steps.push(Step { time: 0, ramp: 0, to: 1.0 });
            return Ok(());
        };
        let to = factor(gains.scale, gains.code);
        let [total, elapsed, from] = gains.ramping.unwrap_or([1, 1, 0]);
        let mut start = Step { time: 0, ramp: (total - elapsed) as u32, to };
        // That of the sample before.
        let mut before = to;
        if start.ramp > 0 {
            let from = from as f32 / (1 << 24) as f32;
            before = from + (to - from) * elapsed as f32 / total as f32;
        }
        let mut events = gains
            .events()
            .map(|event| Step {
                time: event.time as u32,
                ramp: event.ramp,
                to: factor(gains.scale, event.code),
            })
            .peekable();
        // An event on sample 0 ends what the state says.
        if let Some(event) = events.next_if(|event| event.time == 0) {
            start = event;
        }
        if !follows && start.ramp > 0 {
            // The host takes a value at once only where no ramp leads to it.
            let now = before + (start.to - before) / start.ramp as f32;
            self.steps.push(Step { time: 0, ramp: 0, to: now });
            start = Step { time: 1, ramp: start.ramp - 1, ..start };
        }
        // An event on sample 1 comes after it, and counts.
        self.steps.push(start);
        self.steps.extend(events);
        cuts.extend(self.steps.iter().map(|step| step.time));
        Ok(())
    }

    /// What comes next may be from elsewhere.
    pub fn forget(&mut self) {
        self.steps.clear();
        self.told = None;
    }

    /// Nothing is known of the gains of the `count` samples that come: the ramp under way
    /// continues, then holds.
    pub fn hold(&mut self, count: u32, cuts: &mut Vec<u32>) {
        cuts.clear();
        let last = self.steps.last().copied().filter(|_| self.strength != Strength::Off);
        self.steps.clear();
        self.steps.extend(last.map(|step| Step {
            time: 0,
            ramp: (step.time + step.ramp).saturating_sub(self.length),
            ..step
        }));
        self.length = count;
        self.told = None;
    }

    /// Tells the host, with the frames of the unit followed last.
    pub fn apply(&self, frames: &mut [RDecodedFrame]) {
        let mut start = 0;
        for frame in frames {
            let step = self.steps.iter().rev().find(|step| step.time <= start);
            if let Some(step) = step {
                frame.drc_gain = step.to;
                frame.drc_ramp_duration = (step.time + step.ramp).saturating_sub(start);
            }
            start += frame.sample_count;
        }
    }
}

fn factor(scale: GainScale, code: i64) -> f32 {
    let value = |per: u32| code as f64 / f64::from(per);
    let factor = match scale {
        GainScale::Octaves(per) => value(per).exp2(),
        GainScale::Decibels(per) => 10f64.powf(value(per) / 20.0),
        GainScale::Factors(per) => value(per),
    };
    factor as f32
}
