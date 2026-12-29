// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright 2026 The OPY format authors

//! Normalised adaptive filters, in integers (section 5.6).

use crate::wide::{wide, Width};

/// Length and adaptation rate of a filter, as stated in the header.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct FilterShape {
    pub taps: usize,
    pub rate: u16,
}

/// Inputs and outputs of the filters are kept within this size.
pub const LIMIT: i32 = 1 << 25;

pub struct AdaptiveFilter {
    taps: usize,
    rate: i64,
    weights: Vec<i32>,
    /// The last `taps` inputs, written twice so that they can always be read
    /// as one slice starting at `oldest`.
    inputs: Vec<i32>,
    oldest: usize,
    energy: i64,
    /// The products of the weights and inputs, if [`Self::learn`] added them
    /// up while it changed the weights.
    sum: Option<i64>,
    width: Width,
}

impl AdaptiveFilter {
    pub fn new(shape: FilterShape) -> Self {
        AdaptiveFilter {
            taps: shape.taps,
            rate: shape.rate.into(),
            weights: vec![0; shape.taps],
            inputs: vec![0; 2 * shape.taps],
            oldest: 0,
            energy: 0,
            sum: Some(0),
            width: Width::detect(),
        }
    }

    #[inline]
    pub fn output(&self) -> i32 {
        let sum = self.sum.unwrap_or_else(|| {
            let inputs = &self.inputs[self.oldest..self.oldest + self.taps];
            add_products(self.width, &self.weights, inputs)
        });
        let limit = i64::from(LIMIT);
        (sum.wrapping_add(1 << 23) >> 24).clamp(-limit, limit) as i32
    }

    /// Takes the true `value` in, given the `error` of the last output.
    #[inline]
    pub fn learn(&mut self, value: i32, error: i32) {
        let value = value.clamp(-LIMIT, LIMIT);
        let square = i64::from(value) * i64::from(value);

        // Gain = rate * error / energy, as a mantissa of at most 30 bits and
        // a shift. The energy is reduced to 16 bits first.
        let total = self.energy + square + 65_536;
        let bits = bit_length(total);
        let mantissa = total >> (bits - 16);
        let mut gain = (i64::from(error) * self.rate * 65_536) / mantissa;
        let excess = (bit_length(gain.abs().max(1)) - 30).max(0);
        gain >>= excess;
        let shift = bits - 8 - excess;

        let dropped = self.inputs[self.oldest];
        self.sum = if gain != 0 && shift > 0 {
            let inputs = &self.inputs[self.oldest..self.oldest + self.taps + 1];
            // At the end of `inputs`, `dropped` is still in the place of `value`.
            let sum = adapt(self.width, &mut self.weights, inputs, gain as i32, shift);
            let last = i64::from(self.weights[self.taps - 1]);
            Some(sum.wrapping_add(last * (i64::from(value) - i64::from(dropped))))
        } else {
            None
        };

        self.energy += square - i64::from(dropped) * i64::from(dropped);
        self.inputs[self.oldest] = value;
        self.inputs[self.oldest + self.taps] = value;
        self.oldest += 1;
        if self.oldest == self.taps {
            self.oldest = 0;
        }
    }
}

/// Runs a loop with the length known to the compiler for the usual filters.
macro_rules! by_length {
    ($length:expr, $loop:ident($($arg:expr),*)) => {
        match $length {
            16 => $loop::<16>($($arg),*),
            32 => $loop::<32>($($arg),*),
            256 => $loop::<256>($($arg),*),
            _ => $loop::<0>($($arg),*),
        }
    };
}

wide! {
    fn add_products(weights: &[i32], inputs: &[i32]) -> i64
        = add_products_any, add_products_any, add_products_any;
}

#[inline(always)]
fn add_products_any(weights: &[i32], inputs: &[i32]) -> i64 {
    by_length!(weights.len(), add_products_of(weights, inputs))
}

/// `N`: the number of weights, 0 for any.
#[inline(always)]
fn add_products_of<const N: usize>(weights: &[i32], inputs: &[i32]) -> i64 {
    let taps = if N > 0 { N } else { weights.len() };
    let (weights, inputs) = (&weights[..taps], &inputs[..taps]);
    weights.iter().zip(inputs).fold(0i64, |sum, (&w, &h)| {
        sum.wrapping_add(i64::from(w) * i64::from(h))
    })
}

wide! {
    /// Changes the weights by `gain` / 2^`shift` times the first inputs, and
    /// returns the sum of their products with the inputs from the second on.
    fn adapt(weights: &mut [i32], inputs: &[i32], gain: i32, shift: i32) -> i64
        = adapt_any, adapt_any, adapt_any;
}

#[inline(always)]
fn adapt_any(weights: &mut [i32], inputs: &[i32], gain: i32, shift: i32) -> i64 {
    by_length!(weights.len(), adapt_of(weights, inputs, gain, shift))
}

/// `N`: the number of weights, 0 for any.
#[inline(always)]
fn adapt_of<const N: usize>(weights: &mut [i32], inputs: &[i32], gain: i32, shift: i32) -> i64 {
    let taps = if N > 0 { N } else { weights.len() };
    let weights = &mut weights[..taps];
    let (now, next) = (&inputs[..taps], &inputs[1..][..taps]);
    // Only AVX-512 shifts signed 64-bit integers. The products are below 2^56,
    // so with 2^62 more they are positive.
    let offset = (1i64 << 62) + (1i64 << (shift - 1));
    let excess = ((1u64 << 62) >> shift) as i32;
    let mut sum = 0i64;
    for ((w, &h), &n) in weights.iter_mut().zip(now).zip(next) {
        let change = (i64::from(gain) * i64::from(h) + offset) as u64 >> shift;
        *w = w.wrapping_add((change as i32).wrapping_sub(excess));
        sum = sum.wrapping_add(i64::from(*w) * i64::from(n));
    }
    sum
}

/// Number of bits of a positive integer.
#[inline]
fn bit_length(value: i64) -> i32 {
    64 - value.leading_zeros() as i32
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Section 5.6 written plainly.
    struct Plain {
        weights: Vec<i32>,
        inputs: Vec<i32>,
    }

    impl Plain {
        fn output(&self) -> i32 {
            let products = self.weights.iter().zip(&self.inputs);
            let sum: i128 = products.map(|(&w, &h)| i128::from(w) * i128::from(h)).sum();
            let limit = i64::from(LIMIT);
            ((sum as i64).wrapping_add(1 << 23) >> 24).clamp(-limit, limit) as i32
        }

        fn learn(&mut self, rate: i64, value: i32, error: i32) {
            let value = value.clamp(-LIMIT, LIMIT);
            let energy: i64 = self.inputs.iter().map(|&h| i64::from(h).pow(2)).sum();
            let total = energy + i64::from(value).pow(2) + 65_536;
            let bits = bit_length(total);
            let gain = i64::from(error) * rate * 65_536 / (total >> (bits - 16));
            let excess = (bit_length(gain.abs().max(1)) - 30).max(0);
            let (gain, shift) = (gain >> excess, bits - 8 - excess);
            if gain != 0 && shift > 0 {
                for (w, &h) in self.weights.iter_mut().zip(&self.inputs) {
                    let change = (gain * i64::from(h) + (1 << (shift - 1))) >> shift;
                    *w = w.wrapping_add(change as i32);
                }
            }
            self.inputs.remove(0);
            self.inputs.push(value);
        }
    }

    #[test]
    fn all_widths_follow_the_format() {
        for width in Width::all() {
            for taps in [1, 2, 5, 16, 32, 37, 256] {
                for (rate, size) in [(330, 8), (330, 1), (65_535, 0), (1, 14)] {
                    let mut filter = AdaptiveFilter::new(FilterShape { taps, rate });
                    filter.width = width;
                    let mut plain = Plain {
                        weights: vec![0; taps],
                        inputs: vec![0; taps],
                    };
                    let mut state = 1u32;
                    for t in 0..1500 {
                        state = state.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
                        // Noise, with a silence that teaches nothing.
                        let silent = (700..1000).contains(&t);
                        let value = if silent { 0 } else { state as i32 >> size };
                        let output = filter.output();
                        assert_eq!(output, plain.output(), "{width:?} {taps} {rate} {t}");
                        let error = if silent {
                            0
                        } else {
                            (value.clamp(-LIMIT, LIMIT) - output).clamp(-(1 << 27), 1 << 27)
                        };
                        filter.learn(value, error);
                        plain.learn(rate.into(), value, error);
                    }
                    assert_eq!(filter.weights, plain.weights);
                }
            }
        }
    }
}
