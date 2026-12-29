// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright 2026 The OPY format authors

//! Unused low bits, per piece of 160 samples (section 5.3).

use std::ops::Range;

use crate::block::StreamError;
use crate::model::Model;
use crate::range_coder::Coder;

/// Samples per step block.
pub const STEP_SIZE: usize = 160;

/// The step of every piece of one element in one unit.
#[derive(Clone)]
pub struct Steps {
    /// `step_phase` of the unit, F.
    phase: usize,
    /// Entry 0 is the piece before F, which may be empty. -1: all zero;
    /// otherwise the number of low bits that are zero.
    values: Vec<i8>,
}

impl Steps {
    /// Measures the steps of `samples`.
    pub fn measure(samples: &[i32], phase: usize) -> Steps {
        let values = pieces(samples.len(), phase)
            .map(
                |piece| match samples[piece].iter().fold(0, |all, s| all | s) {
                    0 => -1,
                    bits => bits.trailing_zeros() as i8,
                },
            )
            .collect();
        Steps { phase, values }
    }

    /// Step of the piece that holds sample `t`.
    #[inline]
    pub fn at(&self, t: usize) -> i8 {
        self.values[(t + STEP_SIZE - self.phase) / STEP_SIZE]
    }

    /// The pieces that are not all zero, with their step.
    pub fn active(&self, length: usize) -> impl Iterator<Item = (Range<usize>, u32)> + '_ {
        pieces(length, self.phase)
            .zip(&self.values)
            .filter(|(piece, &step)| step >= 0 && !piece.is_empty())
            .map(|(piece, &step)| (piece, step as u32))
    }

    /// The samples of `block`, cut where the step may change, with the step
    /// of each part.
    pub fn parts(&self, block: Range<usize>) -> impl Iterator<Item = (Range<usize>, i8)> + '_ {
        let mut start = block.start;
        std::iter::from_fn(move || {
            if start >= block.end {
                return None;
            }
            let piece = (start + STEP_SIZE - self.phase) / STEP_SIZE;
            let part = start..(piece * STEP_SIZE + self.phase).min(block.end);
            start = part.end;
            Some((part, self.values[piece]))
        })
    }

    pub fn is_silent(&self) -> bool {
        self.values.iter().all(|&step| step < 0)
    }

    /// Whether a prediction block carries coefficients (section 5.4).
    pub fn block_is_active(&self, start: usize, end: usize) -> bool {
        (start..end)
            .step_by(STEP_SIZE)
            .chain([end - 1])
            .any(|t| self.at(t) >= 0)
    }

    /// Codes the steps; a decoder passes `None`.
    pub fn code<C: Coder>(
        coder: &mut C,
        known: Option<&Steps>,
        length: usize,
        phase: usize,
    ) -> Result<Steps, StreamError> {
        let mut same = [Model::EVEN; 25];
        let mut tree = [[Model::EVEN; 32]; 25];
        // Steps are coded shifted by one, so that -1 becomes 0.
        let mut previous = 0usize;
        let mut values = Vec::with_capacity(length / STEP_SIZE + 2);
        for (i, piece) in pieces(length, phase).enumerate() {
            if piece.is_empty() {
                values.push(-1);
                continue;
            }
            let wanted = known.map_or(0, |steps| (steps.values[i] + 1) as usize);
            if !same[previous].code(coder, wanted == previous) {
                let mut node = 1;
                for bit in (0..5).rev() {
                    let set = tree[previous][node].code(coder, wanted >> bit & 1 == 1);
                    node = 2 * node + usize::from(set);
                }
                previous = node - 32;
                if previous > 24 {
                    return Err(StreamError::Invalid("impossible step"));
                }
            }
            values.push(previous as i8 - 1);
        }
        Ok(Steps { phase, values })
    }
}

/// The pieces of a unit of `length` samples. The first one, and it alone, may
/// be empty.
fn pieces(length: usize, phase: usize) -> impl Iterator<Item = Range<usize>> {
    let first = 0..phase.min(length);
    let others = (phase..length)
        .step_by(STEP_SIZE)
        .map(move |start| start..(start + STEP_SIZE).min(length));
    std::iter::once(first).chain(others)
}
