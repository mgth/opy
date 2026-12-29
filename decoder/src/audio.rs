// SPDX-License-Identifier: Apache-2.0
// Copyright 2026 The OPY format authors

//! Section 5: one AUDIO block, which gives the samples of one element.

use crate::binary::BinaryDecoder;
#[cfg(feature = "cross-prediction")]
use crate::cross::{Cross, References};
use crate::filter::{Filter, BOUND};
use crate::head::{Head, STEP_SIZE};
#[cfg(feature = "cross-prediction")]
use crate::level;
use crate::memory::{filled, with_capacity};
use crate::models::{Model, NEW_NUMBER};
use crate::residual::{sample, InvalidResidual, Law, Laws, Residuals};
use crate::Error;
use alloc::vec::Vec;

/// Largest number of coefficients in `own`.
const MAX_ORDER: usize = 32;

/// Coded data that breaks a rule.
#[derive(Debug)]
pub(crate) enum InvalidData {
    /// Of section 5.
    Value,
    /// More references than the level allows.
    #[cfg(feature = "cross-prediction")]
    References,
}

impl From<InvalidResidual> for InvalidData {
    fn from(_: InvalidResidual) -> Self {
        InvalidData::Value
    }
}

/// The states of section 5. One is enough: they start afresh with every AUDIO
/// block.
pub(crate) struct ElementDecoder {
    block_size: usize,
    /// The step of each piece (5.3).
    steps: Vec<i8>,
    /// The law of each piece whose step is not -1.
    laws: Vec<Law>,
    /// `mix` and `d` of 5.5 for the current block and the 32 samples before
    /// it: index 0 is t = a - 32.
    mix: Vec<i64>,
    d: Vec<i32>,
    #[cfg(feature = "cross-prediction")]
    cross: Cross,
    /// Of the level, in one prediction block.
    #[cfg(feature = "cross-prediction")]
    most_references: usize,
    filters: Vec<Filter>,
}

/// The pieces of 5.3.
#[derive(Clone, Copy)]
struct Pieces {
    /// F, `step_phase`.
    phase: usize,
    /// K, the number of samples.
    count: usize,
}

impl Pieces {
    /// The piece that holds sample `t`.
    fn index(self, t: usize) -> usize {
        // Pieces end at F, F + 160...; the one before F exists only if F > 0.
        if t < self.phase {
            0
        } else {
            (t - self.phase) / STEP_SIZE + usize::from(self.phase > 0)
        }
    }

    /// First sample after the piece that holds `t`.
    fn end(self, t: usize) -> usize {
        let end =
            if t < self.phase { self.phase } else { t - (t - self.phase) % STEP_SIZE + STEP_SIZE };
        end.min(self.count)
    }

    fn len(self) -> usize {
        self.index(self.count - 1) + 1
    }
}

/// The two parts of the coded data: the first one is preceded by its length.
fn parts(data: &[u8]) -> Option<(&[u8], &[u8])> {
    let mut length = 0;
    for (i, &byte) in data.iter().take(9).enumerate() {
        length |= u64::from(byte & 0x7F) << (7 * i);
        if byte < 0x80 {
            let rest = &data[i + 1..];
            let length = usize::try_from(length).ok().filter(|&length| length <= rest.len())?;
            return Some(rest.split_at(length));
        }
    }
    None
}

impl ElementDecoder {
    pub fn new(head: &Head) -> Result<Self, Error> {
        let longest_unit = head.longest_unit();
        let longest_block = head.block_size.min(longest_unit);
        let mut filters = with_capacity(head.stages.len())?;
        for stage in &head.stages {
            filters.push(Filter::new(stage)?);
        }
        Ok(ElementDecoder {
            block_size: head.block_size,
            steps: with_capacity(longest_unit / STEP_SIZE + 2)?,
            laws: with_capacity(longest_unit / STEP_SIZE + 2)?,
            mix: filled(0, MAX_ORDER + longest_block)?,
            d: filled(0, MAX_ORDER + longest_block)?,
            #[cfg(feature = "cross-prediction")]
            cross: Cross::new(head.elements())?,
            #[cfg(feature = "cross-prediction")]
            most_references: level::bounds(head.level).map_or(usize::MAX, |b| b.references),
            filters,
        })
    }

    /// Decodes `data` into `x`, the K samples of the element.
    pub fn decode(
        &mut self,
        data: &[u8],
        step_phase: usize,
        #[cfg(feature = "cross-prediction")] references: References,
        x: &mut [i32],
    ) -> Result<(), InvalidData> {
        x.fill(0);
        let count = x.len();
        let pieces = Pieces { phase: step_phase, count };
        if data.is_empty() {
            return Ok(());
        }
        let (first, second) = parts(data).ok_or(InvalidData::Value)?;
        let mut input = BinaryDecoder::new(first);

        self.read_steps(&mut input, pieces.len())?;
        if self.steps.iter().all(|&step| step == -1) {
            return Ok(());
        }

        for filter in &mut self.filters {
            filter.reset();
        }
        // 5.7. The residuals take the place of the samples, then become them.
        self.laws.clear();
        let mut laws = Laws::new();
        for _ in self.steps.iter().filter(|&&step| step != -1) {
            self.laws.push(laws.read(&mut input)?);
        }
        let mut residuals = Residuals::new(second);
        let mut laws = self.laws.iter();
        let mut t = 0;
        while t < count {
            let end = pieces.end(t);
            if self.steps[pieces.index(t)] != -1 {
                let law = laws.next().ok_or(InvalidData::Value)?;
                residuals.read(*law, &mut x[t..end])?;
            }
            t = end;
        }
        // It stays so for an element without references.
        self.mix.fill(0);
        #[cfg(feature = "cross-prediction")]
        self.cross.reset();
        let mut own = [0i32; MAX_ORDER];
        let mut order = 0;
        let mut keep = Model::NEW;
        let mut c = [NEW_NUMBER; 4];

        for a in (0..count).step_by(self.block_size) {
            let z = (a + self.block_size).min(count);

            // 5.4
            let active =
                self.steps[pieces.index(a)..=pieces.index(z - 1)].iter().any(|&step| step != -1);
            if active && !input.abit(&mut keep) {
                order = [0, 4, 8, 12, 16, 20, 24, 32][input.raw(3) as usize];
                for (i, coefficient) in own[..order].iter_mut().enumerate() {
                    let class = match i {
                        0..=1 => 0,
                        2..=5 => 1,
                        6..=13 => 2,
                        _ => 3,
                    };
                    *coefficient = input.number(&mut c[class]);
                }
                #[cfg(feature = "cross-prediction")]
                if self.cross.read(&mut input, references) > self.most_references {
                    return Err(InvalidData::References);
                }
            }

            // 5.5
            #[cfg(feature = "cross-prediction")]
            if !references.elements.is_empty() {
                let past = a.min(MAX_ORDER);
                let mix = &mut self.mix[MAX_ORDER - past..MAX_ORDER + z - a];
                self.cross.mix(references, a - past, mix);
            }
            for i in 0..MAX_ORDER {
                self.d[i] = match (a + i).checked_sub(MAX_ORDER) {
                    Some(t) => x[t] - self.mix[i] as i32,
                    None => 0,
                };
            }

            let mut t = a;
            while t < z {
                let end = pieces.end(t).min(z);
                match u32::try_from(self.steps[pieces.index(t)]) {
                    Ok(step) => self.samples(&own[..order], step, a, t..end, x)?,
                    Err(_) => self.silence(a, t..end),
                }
                t = end;
            }
        }
        Ok(())
    }

    /// 5.3
    fn read_steps(&mut self, input: &mut BinaryDecoder, count: usize) -> Result<(), InvalidData> {
        let mut s = [[Model::NEW; 32]; 25];
        let mut same = [Model::NEW; 25];
        let mut prev = 0;
        self.steps.clear();
        for _ in 0..count {
            if !input.abit(&mut same[prev]) {
                let mut k = 1;
                for _ in 0..5 {
                    k = 2 * k + usize::from(input.abit(&mut s[prev][k]));
                }
                prev = k - 32;
                if prev > 24 {
                    return Err(InvalidData::Value);
                }
            }
            self.steps.push(prev as i8 - 1);
        }
        Ok(())
    }

    /// Samples `range` of the block that starts at `a`, all of one step.
    fn samples(
        &mut self,
        own: &[i32],
        step: u32,
        a: usize,
        range: core::ops::Range<usize>,
        x: &mut [i32],
    ) -> Result<(), InvalidData> {
        for t in range {
            let now = t - a + MAX_ORDER; // of t in `mix` and `d`
            let mix = self.mix[now];
            // Each product is below 2^25 x 2^26.
            let sum: i64 = own
                .iter()
                .zip(self.d[now - own.len()..now].iter().rev())
                .map(|(&weight, &d)| i64::from(weight) * i64::from(d))
                .sum();
            let q1 = (((512 + sum) >> 10) + mix).clamp(-BOUND, BOUND);

            let mut f = [0; 4];
            for (f, filter) in f.iter_mut().zip(&self.filters) {
                *f = filter.output();
            }
            let p = (q1 + f.iter().sum::<i64>()).clamp(-(1 << 23), (1 << 23) - 1);
            let sample = sample(x[t], p, step)?;

            // |r| <= 2^23 + 2^25, and each |f| <= 2^25: |e| stays below 2^28.
            let mut r = sample - q1;
            for (f, filter) in f.iter().zip(&mut self.filters) {
                let e = r - f;
                filter.learn(r, e);
                r = e;
            }
            x[t] = sample as i32;
            self.d[now] = (sample - mix) as i32;
        }
        Ok(())
    }

    /// Samples `range` of the block that starts at `a`, in a piece of step -1.
    /// They are already zero in the output.
    fn silence(&mut self, a: usize, range: core::ops::Range<usize>) {
        for t in range {
            let now = t - a + MAX_ORDER;
            self.d[now] = -self.mix[now] as i32;
            for filter in &mut self.filters {
                filter.learn(0, 0);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The definition of 5.3, sample by sample.
    #[test]
    fn pieces_follow_the_text() {
        for phase in [0, 1, 7, 159] {
            for count in [1, 6, 7, 8, 159, 160, 161, 500] {
                let pieces = Pieces { phase, count };
                let cut = |t: usize| t >= phase && (t - phase) % STEP_SIZE == 0;
                let mut index = 0;
                for t in 0..count {
                    if t > 0 && cut(t) {
                        index += 1;
                    }
                    assert_eq!(pieces.index(t), index);
                    let end = (t + 1..count).find(|&t| cut(t)).unwrap_or(count);
                    assert_eq!(pieces.end(t), end);
                }
                assert_eq!(pieces.len(), index + 1);
            }
        }
    }
}
