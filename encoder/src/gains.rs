// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright 2026 The OPY format authors

//! The GAINS block (section 9a): what a source states of its dynamic range control.

use crate::block::{put_block, put_sv, put_uv, GAINS};
use crate::units::{Place, Units};

/// What the codes of a sequence count. The decoder reads them alike.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Measure {
    /// Factors of two.
    Octave = 1,
    Decibel = 2,
    /// The gain itself.
    Factor = 3,
}

/// A gain stated by the source.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Word {
    /// Sample from which the gain goes to the new value.
    pub at: u64,
    /// Samples that it takes.
    pub ramp: u32,
    pub code: i64,
}

/// Gains for one use, over the whole stream, in the order of their dates.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Sequence {
    pub measure: Measure,
    /// Codes in one of the measure.
    pub per: u32,
    pub words: Vec<Word>,
}

/// Most sequences.
pub const MOST: u64 = 16;
/// Highest gain, as a factor.
const HIGHEST: f64 = 256.;
/// Closest two gains of a sequence, in samples.
pub const CLOSEST: u64 = 32;
/// Longest ramp, in samples.
const LONGEST: u32 = 1 << 28;
/// What stands for 1.0 in the start of a ramp under way.
const ONE: f64 = (1 << 24) as f64;

impl Sequence {
    fn factor(&self, code: i64) -> f64 {
        let value = code as f64 / f64::from(self.per);
        match self.measure {
            Measure::Octave => value.exp2(),
            Measure::Decibel => 10f64.powf(value / 20.),
            Measure::Factor => value,
        }
    }

    /// Whether the format can state it, if not why.
    pub fn check(&self) -> Result<(), String> {
        if !(1..=1_000_000).contains(&self.per) {
            return Err(format!("{} codes in one", self.per));
        }
        for word in &self.words {
            let factor = self.factor(word.code);
            if word.code.unsigned_abs() >= 1 << 31 || !(0. ..=HIGHEST).contains(&factor) {
                return Err(format!("a gain of {factor} at sample {}", word.at));
            }
            if word.ramp > LONGEST {
                return Err(format!("a ramp of {} samples", word.ramp));
            }
        }
        if let Some(two) = self.words.windows(2).find(|w| w[1].at < w[0].at + CLOSEST) {
            return Err(format!(
                "a gain at sample {} after one at sample {}: they must be {CLOSEST} samples apart",
                two[1].at, two[0].at
            ));
        }
        Ok(())
    }

    /// The code of a gain of 1.
    fn rest(&self) -> i64 {
        match self.measure {
            Measure::Factor => self.per.into(),
            _ => 0,
        }
    }
}

/// Where a sequence is.
#[derive(Debug, Clone, Copy)]
struct State {
    code: i64,
    /// Where its ramp began, from what factor, and how long it is.
    begin: u64,
    from: f64,
    ramp: u64,
}

impl State {
    fn is_ramping(&self, at: u64) -> bool {
        at < self.begin + self.ramp
    }

    fn value(&self, sequence: &Sequence, at: u64) -> f64 {
        let to = sequence.factor(self.code);
        if !self.is_ramping(at) {
            return to;
        }
        self.from + (to - self.from) * (at - self.begin) as f64 / self.ramp as f64
    }
}

/// The GAINS block of each unit, empty where every gain is 1 throughout. The number of
/// a sequence is its place in the list.
pub fn blocks(sequences: &[Sequence], units: &Units) -> Vec<Vec<u8>> {
    let mut states: Vec<_> = sequences
        .iter()
        .map(|sequence| State {
            code: sequence.rest(),
            begin: 0,
            from: 1.,
            ramp: 0,
        })
        .collect();
    let mut left: Vec<_> = sequences
        .iter()
        .map(|s| s.words.iter().peekable())
        .collect();
    let mut blocks = vec![];
    for unit in 0..units.count() {
        let Some(Place { start, count, .. }) = units.place(unit) else {
            break;
        };
        let end = start + count as u64;
        let mut records = vec![];
        let mut stated = 0;
        for (number, sequence) in sequences.iter().enumerate() {
            let state = &mut states[number];
            let mut record = vec![];
            put_uv(&mut record, sequence.measure as u64);
            put_uv(&mut record, sequence.per.into());
            put_sv(&mut record, state.code);
            let ramping = state.is_ramping(start);
            if ramping {
                put_uv(&mut record, state.ramp);
                put_uv(&mut record, start - state.begin);
                put_uv(&mut record, (state.from * ONE).round() as u64);
            } else {
                put_uv(&mut record, 0);
            }
            let is_at_rest = !ramping && state.code == sequence.rest();
            let mut events = vec![];
            let (mut number_of_events, mut last) = (0, start);
            while let Some(word) = left[number].next_if(|word| word.at < end) {
                // Repeated at rest, it says nothing.
                if !state.is_ramping(word.at) && word.code == state.code {
                    continue;
                }
                put_uv(&mut events, word.at - last);
                put_uv(&mut events, word.ramp.into());
                put_sv(&mut events, word.code);
                *state = State {
                    from: state.value(sequence, word.at),
                    code: word.code,
                    begin: word.at,
                    ramp: word.ramp.into(),
                };
                last = word.at;
                number_of_events += 1;
            }
            if is_at_rest && number_of_events == 0 {
                continue;
            }
            put_uv(&mut record, number_of_events);
            record.extend(events);
            put_uv(&mut records, number as u64);
            put_uv(&mut records, record.len() as u64);
            records.extend(record);
            stated += 1;
        }
        let mut block = vec![];
        if stated > 0 {
            let mut payload = vec![];
            put_uv(&mut payload, stated);
            payload.extend(records);
            put_block(&mut block, GAINS, &payload);
        }
        blocks.push(block);
    }
    blocks
}
