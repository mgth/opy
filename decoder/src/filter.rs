// SPDX-License-Identifier: Apache-2.0
// Copyright 2026 The OPY format authors

//! Section 5.6: adaptive filters.

use crate::memory::filled;
use crate::{Error, Stage};
use alloc::vec::Vec;

/// Largest prediction, filter output and filter input, in absolute value.
pub(crate) const BOUND: i64 = 1 << 25;

pub(crate) struct Filter {
    rate: i64,
    /// `w` in the text.
    weights: Vec<i32>,
    /// `h` in the text is `history[start..start + taps]`. The window slides
    /// through a buffer of twice its length, and goes back to the front once
    /// every `taps` samples.
    history: Vec<i32>,
    start: usize,
    /// `E` in the text: the sum of the squares of `h`, at most 1024 x 2^50.
    energy: i64,
}

impl Filter {
    pub fn new(stage: &Stage) -> Result<Self, Error> {
        Ok(Filter {
            rate: i64::from(stage.rate),
            weights: filled(0, stage.taps)?,
            history: filled(0, 2 * stage.taps)?,
            start: 0,
            energy: 0,
        })
    }

    pub fn reset(&mut self) {
        self.weights.fill(0);
        self.history.fill(0);
        self.start = 0;
        self.energy = 0;
    }

    fn window(&self) -> &[i32] {
        &self.history[self.start..self.start + self.weights.len()]
    }

    pub fn output(&self) -> i64 {
        let sum = self
            .weights
            .iter()
            .zip(self.window())
            .fold(0i64, |sum, (&w, &h)| sum.wrapping_add(i64::from(w) * i64::from(h)));
        (sum.wrapping_add(1 << 23) >> 24).clamp(-BOUND, BOUND)
    }

    /// `e` is below 2^28 in absolute value, see `ElementDecoder::samples`.
    pub fn learn(&mut self, v: i64, e: i64) {
        let v = v.clamp(-BOUND, BOUND);

        let t = self.energy + v * v + 65_536;
        let nb = 64 - t.leading_zeros() as i32; // 17 to 61
        let m = t >> (nb - 16); // 2^15 to 2^16 - 1
        let g = (e * self.rate * 65_536) / m; // e x rate x 65536 is below 2^60
        let mut sh = nb - 8;
        let bits = 64 - g.unsigned_abs().max(1).leading_zeros() as i32;
        let o = (bits - 30).max(0);
        let g = g >> o; // at most 2^30 in absolute value
        sh -= o;
        if g != 0 && sh > 0 {
            let half = 1i64 << (sh - 1);
            let window = &self.history[self.start..self.start + self.weights.len()];
            for (w, &h) in self.weights.iter_mut().zip(window) {
                *w = w.wrapping_add(((g * i64::from(h) + half) >> sh) as i32);
            }
        }

        let taps = self.weights.len();
        let oldest = i64::from(self.history[self.start]);
        self.energy += v * v - oldest * oldest;
        if self.start == taps {
            self.history.copy_within(taps.., 0);
            self.start = 0;
        }
        self.history[self.start + taps] = v as i32;
        self.start += 1;
    }
}
