// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright 2026 The OPY format authors

//! Prediction between elements: everything the tool needs (INT-2c, INT-2d).
//!
//! `cross_absent.rs` replaces this module in builds that leave the tool out;
//! the two have the same interface.

use crate::analysis::linear::{coefficient_bits, rate, NormalEquations};
use crate::analysis::signal::{padded, scale, whiten};
use crate::coefficients::SCALE_BITS;
use crate::filter::LIMIT;
use crate::model::{Model, NumberModels};
use crate::range_coder::Coder;

/// Whether this build has the tool.
pub const AVAILABLE: bool = true;

/// Elements that the current one may be predicted from: those of its coding
/// group already coded in this unit, in decoding order.
#[derive(Default)]
pub struct References<'a>(Vec<&'a [i32]>);

impl<'a> References<'a> {
    pub fn new(elements: impl IntoIterator<Item = &'a [i32]>) -> Self {
        References(elements.into_iter().collect())
    }
}

/// The chosen references of a block, by position in [`References`] and in
/// increasing order, with their weights in 1/1024.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Weights(Vec<(usize, i32)>);

impl Weights {
    /// Position in [`References`] and weight of each reference, in increasing
    /// order of position. Not for the encoder: for test streams.
    pub fn new(weights: impl IntoIterator<Item = (usize, i32)>) -> Self {
        Weights(weights.into_iter().collect())
    }

    /// How many references are used.
    pub fn count(&self) -> usize {
        self.0.len()
    }

    /// `mix(t)` of section 5.5 for as many instants as `out` holds, from
    /// `start` on.
    pub fn mix(&self, references: &References, start: usize, out: &mut [i32]) {
        // Most blocks use no reference at all.
        if self.0.is_empty() {
            return out.fill(0);
        }
        let limit = i64::from(LIMIT);
        for (i, mixed) in out.iter_mut().enumerate() {
            let sum = self
                .0
                .iter()
                .fold(1i64 << (SCALE_BITS - 1), |sum, &(r, weight)| {
                    sum + i64::from(weight) * i64::from(references.0[r][start + i])
                });
            *mixed = (sum >> SCALE_BITS).clamp(-limit, limit) as i32;
        }
    }

    /// Estimated cost of writing the weights, in bits.
    pub fn side_bits(&self) -> f64 {
        self.0
            .iter()
            .map(|&(_, weight)| 2. + coefficient_bits(weight))
            .sum()
    }

    /// `signal` less the weighted references.
    pub fn leave(&self, references: &BlockReferences, signal: &[f64]) -> Vec<f64> {
        let mut signal = signal.to_vec();
        for &(r, weight) in &self.0 {
            let weight = scale(weight);
            for (s, v) in signal.iter_mut().zip(&references.0[r]) {
                *s -= weight * v;
            }
        }
        signal
    }
}

/// Models of the chosen references and of their weights.
pub struct WeightModels {
    /// Whether a reference is used; second one if the block before used it.
    used: [Model; 2],
    weight: NumberModels,
}

impl WeightModels {
    pub fn new() -> Self {
        WeightModels {
            used: [Model::EVEN; 2],
            weight: NumberModels::new(),
        }
    }

    pub fn code<C: Coder>(
        &mut self,
        coder: &mut C,
        wanted: &Weights,
        previous: &Weights,
        references: &References,
    ) -> Weights {
        let find = |list: &Weights, r: usize| list.0.iter().find(|w| w.0 == r).map(|w| w.1);
        let mut coded = vec![];
        for r in 0..references.0.len() {
            let weight = find(wanted, r);
            let before = usize::from(find(previous, r).is_some());
            if self.used[before].code(coder, weight.is_some()) {
                coded.push((r, self.weight.code(coder, weight.unwrap_or(0))));
            }
        }
        Weights(coded)
    }
}

impl Default for WeightModels {
    fn default() -> Self {
        Self::new()
    }
}

/// The references over one block and the samples before it, for the analysis.
pub struct BlockReferences(Vec<Vec<f64>>);

impl BlockReferences {
    pub fn new(references: &References, block: std::ops::Range<usize>) -> Self {
        BlockReferences(
            references
                .0
                .iter()
                .map(|r| padded(r, block.clone()))
                .collect(),
        )
    }

    /// What the own coefficients leave of each reference, over the block.
    pub fn whiten(&self, own: &[i32]) -> Self {
        BlockReferences(self.0.iter().map(|r| whiten(r, own)).collect())
    }
}

/// Chooses at most `most` references and their weights, given what the own
/// coefficients in force leave of the target and of the references.
///
/// Weights that minimise the energy of the plain difference make the stream
/// larger: what counts is what is left after the element's own prediction. So
/// target and references have gone through that prediction ("whitening"). The
/// search starts with every reference and drops the least useful one at a
/// time, keeping the best set seen.
pub fn choose(
    target: &[f64],
    references: &BlockReferences,
    sample_weights: &[f64],
    active: usize,
    most: usize,
) -> Weights {
    if references.0.is_empty() {
        return Weights::default();
    }
    let columns: Vec<&[f64]> = references.0.iter().map(Vec::as_slice).collect();
    let equations = NormalEquations::new(&columns, target, sample_weights);
    let all: Vec<usize> = (0..columns.len()).collect();
    choose_by(&equations, &all, active, most)
}

/// The search of [`choose`], given equations for the whitened signals.
/// `columns` holds the column of each reference in the equations.
pub fn choose_by(
    equations: &NormalEquations,
    columns: &[usize],
    active: usize,
    most: usize,
) -> Weights {
    let mut left: Vec<usize> = (0..columns.len())
        .filter(|&r| equations.column_energy(columns[r]) > 0.)
        .collect();
    let mut best = Weights::default();
    let mut best_cost = rate(equations.target_energy(), active);
    while !left.is_empty() {
        let used: Vec<usize> = left.iter().map(|&r| columns[r]).collect();
        let Some(weights) = equations.solve(&used) else {
            break;
        };
        let candidate = Weights(left.iter().copied().zip(weights.iter().copied()).collect());
        let cost = rate(equations.error(&used, &weights), active) + candidate.side_bits();
        if left.len() <= most && cost < best_cost {
            best_cost = cost;
            best = candidate;
        }
        let effect = |i: usize| scale(weights[i]).powi(2) * equations.column_energy(used[i]);
        let least = (0..left.len())
            .min_by(|&a, &b| effect(a).total_cmp(&effect(b)))
            .expect("list not empty");
        left.remove(least);
    }
    best.0.retain(|&(_, weight)| weight != 0);
    best
}
