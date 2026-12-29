// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright 2026 The OPY format authors

//! The prediction of a sample from the element's own past (section 5.5).
//!
//! The sum of products takes 64 bits in general. Here every past difference is
//! cut into its low 15 bits and the rest, both of 16 bits: with coefficients
//! that are not very large the two sums fit in 32 bits, and processors have an
//! instruction that does eight such products at a time.

use crate::coefficients::{MAX_ORDER, SCALE_BITS};
use crate::filter::LIMIT;

/// A decoder keeps the most recent differences out of the sum over the older
/// ones: a processor waits long to load as a whole what it has just stored in
/// pieces.
const RECENT: usize = 4;
/// Entries before the first sample of a block.
const PAST: usize = MAX_ORDER + RECENT;
/// Products done at a time.
const LANES: usize = 8;
const LOW_BITS: u32 = 15;

/// Predicts the samples of one block after the other.
pub struct Linear {
    /// Most recent first.
    own: Vec<i32>,
    /// The coefficients of the older differences, for one sample at a time.
    older: Row,
    /// All coefficients, for a whole block.
    all: Row,
    /// Whether the sums over the two parts fit in 32 bits.
    fits: bool,
    /// The last differences, most recent first.
    recent: [i32; RECENT],
    /// The low bits of the differences, and the rest. Entry `PAST` is the first
    /// sample of the block.
    low: Vec<i16>,
    high: Vec<i16>,
    /// Where the next difference goes.
    end: usize,
}

/// Coefficients, oldest difference first, with zeros before them to fill lanes.
#[derive(Default)]
struct Row {
    values: [i16; MAX_ORDER],
    /// Number of values that count, at the start of `values`.
    length: usize,
}

impl Row {
    /// For coefficients given most recent first, all of 16 bits.
    fn new(own: &[i32]) -> Row {
        let length = own.len().next_multiple_of(LANES);
        let mut values = [0; MAX_ORDER];
        for (value, &c) in values[..length].iter_mut().rev().zip(own) {
            *value = c as i16;
        }
        Row { values, length }
    }

    #[inline(always)]
    fn first<const N: usize>(&self) -> &[i16; N] {
        self.values.first_chunk().expect("at most MAX_ORDER")
    }
}

impl Linear {
    pub fn new(block_size: usize) -> Self {
        Linear {
            own: vec![],
            older: Row::default(),
            all: Row::default(),
            fits: true,
            recent: [0; RECENT],
            low: vec![0; PAST + block_size],
            high: vec![0; PAST + block_size],
            end: PAST,
        }
    }

    /// Starts a block with these coefficients, most recent first. The
    /// differences of the `past` samples before it are to be pushed first.
    pub fn begin(&mut self, own: &[i32], past: usize) {
        let size: u64 = own.iter().map(|c| u64::from(c.unsigned_abs())).sum();
        self.fits = size < 1 << 16 && own.iter().all(|&c| i16::try_from(c).is_ok());
        self.own.clear();
        self.own.extend(own);
        if self.fits {
            self.all = Row::new(own);
            self.older = Row::new(own.get(RECENT..).unwrap_or(&[]));
        }
        self.recent = [0; RECENT];
        self.end = PAST - past;
        self.low[..self.end].fill(0);
        self.high[..self.end].fill(0);
    }

    /// Adds the difference between a sample and its `mix`, below 2^30.
    #[inline(always)]
    pub fn push(&mut self, difference: i32) {
        self.low[self.end] = low(difference);
        self.high[self.end] = high(difference);
        self.end += 1;
        let [a, b, c, _] = self.recent;
        self.recent = [difference, a, b, c];
    }

    /// The prediction of the next sample.
    #[inline(always)]
    pub fn output(&self, mix: i32) -> i32 {
        if !self.fits {
            return self.wide_output(self.end, mix);
        }
        let end = self.end - RECENT;
        let older = match self.older.length {
            0 => 0,
            8 => self.sum::<8>(&self.older, end),
            16 => self.sum::<16>(&self.older, end),
            24 => self.sum::<24>(&self.older, end),
            _ => self.sum::<32>(&self.older, end),
        };
        let recent = self.own.iter().zip(&self.recent);
        let sum = recent.fold(older, |sum, (&c, &d)| sum + i64::from(c) * i64::from(d));
        rounded(sum, mix)
    }

    /// The predictions of a block whose `samples` are all known. Nothing more is
    /// to be pushed.
    pub fn outputs(&mut self, samples: &[i32], mix: &[i32], out: &mut [i32]) {
        let differences = || samples.iter().zip(mix).map(|(s, m)| s - m);
        for (entry, d) in self.low[PAST..].iter_mut().zip(differences()) {
            *entry = low(d);
        }
        for (entry, d) in self.high[PAST..].iter_mut().zip(differences()) {
            *entry = high(d);
        }
        let out = &mut out[..samples.len()];
        match self.all.length {
            _ if !self.fits => {
                for (i, (out, &mix)) in out.iter_mut().zip(mix).enumerate() {
                    *out = self.wide_output(PAST + i, mix);
                }
            }
            0 => self.fill::<0>(mix, out),
            8 => self.fill::<8>(mix, out),
            16 => self.fill::<16>(mix, out),
            24 => self.fill::<24>(mix, out),
            _ => self.fill::<32>(mix, out),
        }
    }

    /// [`Linear::outputs`] for `N` coefficients.
    fn fill<const N: usize>(&self, mix: &[i32], out: &mut [i32]) {
        for (i, (out, &mix)) in out.iter_mut().zip(mix).enumerate() {
            *out = rounded(self.sum::<N>(&self.all, PAST + i), mix);
        }
    }

    /// Sum of products of the first `N` of `row` with the differences just
    /// before entry `end`.
    #[inline(always)]
    fn sum<const N: usize>(&self, row: &Row, end: usize) -> i64 {
        let row = row.first::<N>();
        let window = |part: &[i16]| products(row, part[..end].last_chunk().expect("past kept"));
        (i64::from(window(&self.high)) << LOW_BITS) + i64::from(window(&self.low))
    }

    #[cold]
    fn wide_output(&self, end: usize, mix: i32) -> i32 {
        let past = self.low[..end].iter().zip(&self.high[..end]).rev();
        let sum = self.own.iter().zip(past).fold(0, |sum, (&c, (&l, &h))| {
            sum + i64::from(c) * ((i64::from(h) << LOW_BITS) + i64::from(l))
        });
        rounded(sum, mix)
    }
}

#[inline(always)]
fn low(difference: i32) -> i16 {
    (difference & ((1 << LOW_BITS) - 1)) as i16
}

#[inline(always)]
fn high(difference: i32) -> i16 {
    (difference >> LOW_BITS) as i16
}

#[inline(always)]
fn products<const N: usize>(a: &[i16; N], b: &[i16; N]) -> i32 {
    let mut sum = 0;
    for i in 0..N {
        sum += i32::from(a[i]) * i32::from(b[i]);
    }
    sum
}

#[inline(always)]
fn rounded(sum: i64, mix: i32) -> i32 {
    let limit = i64::from(LIMIT);
    let sum = (sum + (1 << (SCALE_BITS - 1))) >> SCALE_BITS;
    (sum + i64::from(mix)).clamp(-limit, limit) as i32
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Both ways to predict, against the sum written plainly.
    #[test]
    fn predictions_are_the_plain_sums() {
        let mut state = 1u64;
        let mut random = |bits: u32| {
            state = state
                .wrapping_mul(6_364_136_223_846_793_005)
                .wrapping_add(1);
            (state >> 32) as i32 >> (32 - bits)
        };
        let lists: [(usize, u32); 9] = [
            (0, 12),
            (4, 12),
            (8, 12),
            (12, 11),
            (16, 11),
            (20, 11),
            (24, 11),
            (32, 11),
            (32, 26),
        ];
        for past in [0, 7, MAX_ORDER] {
            for (order, bits) in lists {
                let own: Vec<i32> = (0..order).map(|_| random(bits)).collect();
                let samples: Vec<i32> = (0..past + 90).map(|_| random(24)).collect();
                let mix: Vec<i32> = samples.iter().map(|_| random(26)).collect();
                let differences: Vec<i32> = samples.iter().zip(&mix).map(|(s, m)| s - m).collect();
                let plain = |t: usize| {
                    let before = differences[..t].iter().rev();
                    let sum = own
                        .iter()
                        .zip(before)
                        .fold(512, |sum, (&c, &d)| sum + i64::from(c) * i64::from(d));
                    ((sum >> 10) + i64::from(mix[t])).clamp(-(1 << 25), 1 << 25) as i32
                };
                let expected: Vec<i32> = (past..samples.len()).map(plain).collect();

                let mut linear = Linear::new(90);
                linear.begin(&own, past);
                differences[..past].iter().for_each(|&d| linear.push(d));
                let mut out = vec![0; 90];
                linear.outputs(&samples[past..], &mix[past..], &mut out);
                assert_eq!(out, expected);

                let one = |t: usize| {
                    let output = linear.output(mix[t]);
                    linear.push(differences[t]);
                    output
                };
                let single: Vec<i32> = (past..samples.len()).map(one).collect();
                assert_eq!(single, expected);
            }
        }
    }
}
