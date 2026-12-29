// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright 2026 The OPY format authors

//! Signals of one prediction block, in floating point.

use std::ops::Range;

use crate::coefficients::{MAX_ORDER, SCALE_BITS};
use crate::steps::Steps;
use crate::wide::{wide, Width};

/// The real value of a coefficient or weight of the stream.
#[inline]
pub fn scale(coefficient: i32) -> f64 {
    f64::from(coefficient) / f64::from(1u32 << SCALE_BITS)
}

/// Samples before the block that [`padded`] keeps.
pub const HISTORY: usize = MAX_ORDER;

/// The samples of `block` after the [`HISTORY`] samples that come before it.
/// Samples before the start of the unit are zero, as for the decoder.
pub fn padded(samples: &[i32], block: Range<usize>) -> Vec<f64> {
    let missing = HISTORY.saturating_sub(block.start);
    let known = &samples[block.start + missing - HISTORY..block.end];
    let zeros = std::iter::repeat_n(0., missing);
    zeros.chain(known.iter().map(|&s| f64::from(s))).collect()
}

/// What the own coefficients leave of a padded signal, over the block.
pub fn whiten(padded: &[f64], own: &[i32]) -> Vec<f64> {
    // Lag and value of the coefficients that count.
    let own: Vec<(usize, f64)> = own
        .iter()
        .enumerate()
        .filter(|(_, &c)| c != 0)
        .map(|(i, &c)| (i + 1, scale(c)))
        .collect();
    let mut left = padded[HISTORY..].to_vec();
    subtract_past(Width::detect(), &mut left, padded, &own);
    left
}

wide! {
    /// Subtracts the past of `padded`, times the coefficients, from `left`.
    fn subtract_past(left: &mut [f64], padded: &[f64], own: &[(usize, f64)])
        = subtract_past_by::<2>, subtract_past_by::<4>, subtract_past_by::<6>;
}

/// Handles `N` times 8 samples at a time, so that they stay in registers while
/// all coefficients are applied. Each sample sees the coefficients in order.
#[inline(always)]
fn subtract_past_by<const N: usize>(left: &mut [f64], padded: &[f64], own: &[(usize, f64)]) {
    let (pieces, _) = left.as_chunks_mut::<8>();
    let (groups, _) = pieces.as_chunks_mut::<N>();
    let mut start = HISTORY;
    for group in groups {
        let mut kept = *group;
        for &(lag, c) in own {
            let (past, _) = padded[start - lag..][..8 * N].as_chunks::<8>();
            for (kept, past) in kept.iter_mut().zip(past) {
                for k in 0..8 {
                    kept[k] -= c * past[k];
                }
            }
        }
        *group = kept;
        start += 8 * N;
    }
    for (t, l) in left.iter_mut().enumerate().skip(start - HISTORY) {
        for &(lag, c) in own {
            *l -= c * padded[HISTORY + t - lag];
        }
    }
}

/// Samples that share one weight in the least-squares fits. The level of the
/// error changes little over so few, and equations over the past of a signal
/// cost far less when the weights rarely change.
pub const SEGMENT: usize = 32;

/// Weight of each sample in the least-squares fits: the inverse of the local
/// level of the prediction error, the same over each [`SEGMENT`].
///
/// The cost of a sample grows with the logarithm of the error around it, so a
/// loud passage must not outweigh the quiet ones of the same block. The level
/// is a running mean of about 64 samples on both sides. Samples that are not
/// coded at all (step -1) weigh nothing: a segment counts for the share of its
/// samples that are coded.
pub fn local_weights(error: &[f64], active: &Active) -> Vec<f64> {
    const RATE: f64 = 1. / 64.;
    let energies: Vec<f64> = error.chunks(SEGMENT).map(|e| dot(e, e)).collect();
    let mean = energies.iter().sum::<f64>() / active.count as f64 + 1.;
    // One step of the running mean over a whole segment.
    let keep = (0..SEGMENT).fold(1., |keep, _| keep * (1. - RATE));
    let gain = (1. - keep) / SEGMENT as f64;

    // On each side, the level of a segment is that halfway through it.
    let mut levels = vec![0.; energies.len()];
    let mut before = mean;
    for (level, energy) in levels.iter_mut().zip(&energies) {
        let next = before * keep + gain * energy;
        *level = 0.5 * (before + next);
        before = next;
    }
    let mut after = mean;
    for (level, energy) in levels.iter_mut().zip(&energies).rev() {
        let next = after * keep + gain * energy;
        *level += 0.5 * (after + next);
        after = next;
    }
    let weights = levels
        .iter()
        .map(|level| mean / (0.5 * level + 0.02 * mean + 1.));
    active.weigh(weights)
}

/// Which samples of a block are coded.
pub struct Active {
    pub samples: Vec<bool>,
    pub count: usize,
}

impl Active {
    pub fn new(steps: &Steps, block: Range<usize>) -> Self {
        let samples: Vec<bool> = block.map(|t| steps.at(t) >= 0).collect();
        let count = samples.iter().filter(|&&a| a).count();
        Active { samples, count }
    }

    /// The weights of the samples, given those of the segments.
    pub fn weigh(&self, segments: impl Iterator<Item = f64>) -> Vec<f64> {
        let mut weights = Vec::with_capacity(self.samples.len());
        for (samples, weight) in self.samples.chunks(SEGMENT).zip(segments) {
            let coded = samples.iter().filter(|&&a| a).count();
            let share = coded as f64 / samples.len() as f64;
            weights.extend(std::iter::repeat_n(share * weight, samples.len()));
        }
        weights
    }

    /// Too few samples to fit anything.
    pub fn is_sparse(&self) -> bool {
        self.count < 64
    }
}

/// Running sums of a scalar product. There are eight so that it can be
/// vectorised. The order of the additions is part of the encoder's behaviour:
/// it must not depend on the machine.
pub type Sums = [f64; 8];

/// Scalar product.
pub fn dot(a: &[f64], b: &[f64]) -> f64 {
    let ((a_groups, a_tail), (b_groups, b_tail)) = (a.as_chunks::<8>(), b.as_chunks::<8>());
    let sums = a_groups
        .iter()
        .zip(b_groups)
        .fold([0.; 8], |sums, (a, b)| add_products(sums, a, b));
    finish_dot(&sums, a_tail, b_tail)
}

/// Adds the products of eight samples to the sums. Apart, and by value: the
/// compiler then sees that this is one vector.
#[inline(always)]
pub fn add_products(mut sums: Sums, a: &[f64; 8], b: &[f64; 8]) -> Sums {
    for k in 0..8 {
        sums[k] += a[k] * b[k];
    }
    sums
}

/// The scalar product, given the sums over whole groups of 8 samples and the
/// samples after them.
pub fn finish_dot(sums: &Sums, a_tail: &[f64], b_tail: &[f64]) -> f64 {
    let tail: f64 = a_tail.iter().zip(b_tail).map(|(a, b)| a * b).sum();
    sums.iter().sum::<f64>() + tail
}

#[cfg(test)]
pub mod tests {
    use super::*;

    pub fn noise(length: usize, seed: u32) -> Vec<f64> {
        let mut state = seed;
        let next = |_| {
            state = state.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
            f64::from(state as i32 >> 9) / 7.
        };
        (0..length).map(next).collect()
    }

    /// Not only close: the stream must not depend on the processor.
    #[test]
    fn all_widths_subtract_the_same_past() {
        let own: Vec<(usize, f64)> = (1..=HISTORY)
            .filter(|lag| lag % 5 != 0)
            .map(|lag| (lag, 1.7 / lag as f64 - 0.3))
            .collect();
        for length in [1, 7, 64, 500, 4803] {
            let padded = noise(HISTORY + length, 3);
            let mut expected = padded[HISTORY..].to_vec();
            for &(lag, c) in &own {
                for (t, l) in expected.iter_mut().enumerate() {
                    *l -= c * padded[HISTORY + t - lag];
                }
            }
            for width in Width::all() {
                let mut left = padded[HISTORY..].to_vec();
                subtract_past(width, &mut left, &padded, &own);
                assert_eq!(left, expected, "{width:?} {length}");
            }
        }
    }

    /// The weights by segments stay close to the definition sample by sample:
    /// the inverse of the running mean of the squares on both sides. A last
    /// segment that is not whole counts as a whole one, so there only the shape
    /// is checked.
    #[test]
    fn local_weights_are_the_inverse_of_the_level_on_both_sides() {
        for length in [1024, 1003] {
            let error: Vec<f64> = noise(length, 5)
                .iter()
                .enumerate()
                .map(|(t, e)| if t < 512 { *e } else { e / 30. })
                .collect();
            let samples: Vec<bool> = (0..length).map(|t| !(160..336).contains(&t)).collect();
            let count = samples.iter().filter(|&&a| a).count();
            let active = Active { samples, count };
            let mean = error.iter().map(|e| e * e).sum::<f64>() / count as f64 + 1.;
            let level = |passed: &mut dyn Iterator<Item = &f64>| {
                passed.fold(mean, |m, e| m + (e * e - m) * (1. / 64.))
            };
            let weights = local_weights(&error, &active);
            assert_eq!(weights.len(), length);
            for (s, segment) in weights.chunks(SEGMENT).enumerate() {
                assert!(segment.iter().all(|w| *w == segment[0]), "segment {s}");
                let start = s * SEGMENT;
                let coded = &active.samples[start..start + segment.len()];
                let share = coded.iter().filter(|&&a| a).count() as f64 / coded.len() as f64;
                assert_eq!(segment[0] == 0., share == 0., "segment {s}");
                if length % SEGMENT == 0 {
                    let middle = start + SEGMENT / 2;
                    let before = level(&mut error[..middle].iter());
                    let after = level(&mut error[middle..].iter().rev());
                    let expected = share * mean / (0.5 * (before + after) + 0.02 * mean + 1.);
                    let near = (segment[0] - expected).abs() <= 0.1 * expected;
                    assert!(near, "segment {s}: {} {expected}", segment[0]);
                }
            }
        }
    }
}
