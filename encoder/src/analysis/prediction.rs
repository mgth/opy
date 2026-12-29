// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright 2026 The OPY format authors

//! Choice of the prediction coefficients of a block.

use std::ops::Range;

use super::linear::{coefficient_bits, rate, NormalEquations};
use super::signal::{local_weights, padded, whiten, Active, HISTORY};
use crate::coefficients::{Coefficients, MAX_ORDER, ORDERS};
use crate::cross::{self, BlockReferences, References, Weights};
use crate::steps::Steps;

/// Bounds of the search.
#[derive(Debug, Clone, Copy)]
pub struct Limits {
    /// Most own coefficients per block; above [`MAX_ORDER`] it counts as that.
    pub order: usize,
    /// Most references per element and block.
    pub references: usize,
}

/// Where the search begins in a block.
#[derive(Debug, Clone, Copy)]
pub struct Start<'a> {
    /// The own coefficients found by [`fit_alone`].
    pub own: &'a [i32],
    /// The best references with them, if the search of the decoding order has
    /// found them already.
    pub cross: Option<&'a Weights>,
}

/// Rounds of the alternating search.
const ROUNDS: usize = 3;

/// Estimated bits to write the coefficients of a block.
fn side_bits(coefficients: &Coefficients) -> f64 {
    own_bits(&coefficients.own) + coefficients.cross.side_bits()
}

/// Estimated bits to write a list of coefficients.
pub fn own_bits(own: &[i32]) -> f64 {
    own.iter().map(|&c| coefficient_bits(c)).sum()
}

/// Chooses the coefficients of `block`, given those of the block before. The
/// search begins at `start`.
///
/// Own coefficients, references and sample weights depend on each other, so
/// each is fitted in turn with the others fixed, until nothing changes or for
/// [`ROUNDS`] rounds. The result is the best of all rounds and of the previous
/// coefficients, which cost nothing to keep.
pub fn choose(
    samples: &[i32],
    references: &References,
    block: Range<usize>,
    steps: &Steps,
    limits: Limits,
    start: Start,
    previous: &Coefficients,
) -> Coefficients {
    let active = Active::new(steps, block.clone());
    if active.is_sparse() {
        return previous.clone();
    }
    let order = limits.order.min(MAX_ORDER);
    let signal = padded(samples, block.clone());
    let references = BlockReferences::new(references, block);
    let choose_cross = |left: &[f64], left_references: &BlockReferences, weights: &[f64]| {
        let most = limits.references;
        cross::choose(left, left_references, weights, active.count, most)
    };

    // `left` is what the coefficients in force leave of the signal.
    let mut own = start.own.to_vec();
    let (mut cross, mut left, mut weights);
    if let Some(known) = start.cross {
        cross = known.clone();
        left = whiten(&cross.leave(&references, &signal), &own);
        weights = vec![];
    } else {
        let left_references = references.whiten(&own);
        left = whiten(&signal, &own);
        weights = local_weights(&left, &active);
        cross = choose_cross(&left, &left_references, &weights);
        left = cross.leave(&left_references, &left);
    }
    // The results of all rounds but the last, and what they leave.
    let mut tried = vec![];
    let fit = loop {
        let before = std::mem::replace(&mut weights, local_weights(&left, &active));
        let fit = OwnFit::new(cross.leave(&references, &signal), &weights, order);
        let found = fit
            .cheapest(&weights, active.count)
            .unwrap_or_else(|| own.clone());
        let settled = found == own && weights == before;
        own = found;
        if settled || tried.len() + 1 == ROUNDS {
            break fit;
        }
        // The filters are the bulk of the work: each signal passes once.
        left = whiten(&signal, &own);
        let left_references = references.whiten(&own);
        let next = choose_cross(&left, &left_references, &weights);
        let result = Coefficients {
            own: own.clone(),
            cross: std::mem::replace(&mut cross, next),
        };
        let result_left = result.cross.leave(&left_references, &left);
        tried.push((result, result_left));
        left = cross.leave(&left_references, &left);
    };

    // All candidates are compared with the same sample weights: those of the
    // last equations, which tell what any own coefficients leave.
    let mut best_cost = if previous.cross == cross {
        fit.energy_left(&weights, &previous.own)
    } else {
        let difference = previous.cross.leave(&references, &signal);
        energy(&whiten(&difference, &previous.own), &weights)
    };
    best_cost = rate(best_cost, active.count);
    let mut best = previous.clone();
    let last_energy = fit.energy_left(&weights, &own);
    let candidates = tried
        .into_iter()
        .map(|(result, left)| (result, energy(&left, &weights)))
        .chain([(Coefficients { own, cross }, last_energy)]);
    for (candidate, energy) in candidates {
        let cost = rate(energy, active.count) + side_bits(&candidate);
        if cost < best_cost {
            best_cost = cost;
            best = candidate;
        }
    }
    best
}

/// For each block of an element in a unit, the result of [`fit_alone`]; empty
/// where there is too little to fit.
pub struct Fits(pub Vec<Vec<i32>>);

impl Fits {
    pub fn new(samples: &[i32], steps: &Steps, block_size: usize, order: usize) -> Self {
        let order = order.min(MAX_ORDER);
        let fit = |start: usize| {
            let block = start..(start + block_size).min(samples.len());
            let active = Active::new(steps, block.clone());
            if active.is_sparse() {
                return vec![];
            }
            fit_alone(&padded(samples, block), &active, order)
        };
        Fits((0..samples.len()).step_by(block_size).map(fit).collect())
    }
}

/// Own coefficients of a block predicted from its own past only: a plain fit,
/// then one with the sample weights that the first one leads to.
fn fit_alone(signal: &[f64], active: &Active, order: usize) -> Vec<i32> {
    let mut weights = active.weigh(std::iter::repeat(1.));
    let mut own = vec![];
    for round in 0..2 {
        if round > 0 {
            weights = local_weights(&whiten(signal, &own), active);
        }
        let fit = OwnFit::new(signal, &weights, order);
        own = fit.cheapest(&weights, active.count).unwrap_or_default();
    }
    own
}

/// Below this share of the energy of the signal, what the equations leave is
/// mostly the rounding of their large terms. A loud tone or a constant level
/// gets there, since some orders predict it almost exactly.
const TRUSTED: f64 = 1e-9;

/// Prediction of the block of a padded signal from its last samples.
struct OwnFit<S> {
    signal: S,
    order: usize,
    equations: NormalEquations,
}

impl<S: AsRef<[f64]>> OwnFit<S> {
    fn new(signal: S, weights: &[f64], order: usize) -> Self {
        let equations = NormalEquations::of_past(signal.as_ref(), HISTORY, weights, order);
        OwnFit {
            signal,
            order,
            equations,
        }
    }

    /// Weighted energy that these coefficients leave, given the weights of the
    /// equations: from the equations where they can tell, else from the filter.
    fn energy_left(&self, weights: &[f64], own: &[i32]) -> f64 {
        let columns: Vec<usize> = (0..own.len()).collect();
        let left = self.equations.error(&columns, own);
        if left > TRUSTED * self.equations.target_energy() {
            left
        } else {
            energy(&whiten(self.signal.as_ref(), own), weights)
        }
    }

    /// The best coefficients over every order the format allows, up to the
    /// limit: the first with the lowest cost.
    fn cheapest(&self, weights: &[f64], active: usize) -> Option<Vec<i32>> {
        let columns: Vec<usize> = (0..self.order).collect();
        let allowed = ORDERS.iter().filter(|&&order| order <= self.order).count();
        self.equations
            .solve_leading(&columns, &ORDERS[..allowed])
            .into_iter()
            .map(|own| {
                let left = self.energy_left(weights, &own);
                (rate(left, active) + own_bits(&own), own)
            })
            .min_by(|a, b| a.0.total_cmp(&b.0))
            .map(|(_, own)| own)
    }
}

fn energy(error: &[f64], weights: &[f64]) -> f64 {
    error.iter().zip(weights).map(|(e, w)| e * e * w).sum()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn oversized_order_limits_count_as_the_longest_order() {
        let mut state = 1u32;
        let samples: Vec<i32> = (0..4800)
            .map(|_| {
                state = state.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
                (state as i32) >> 12
            })
            .collect();
        let steps = Steps::measure(&samples, 0);
        let search = |order| {
            let fits = Fits::new(&samples, &steps, 4800, order);
            let limits = Limits {
                order,
                references: 0,
            };
            let chosen = choose(
                &samples,
                &References::new([]),
                0..4800,
                &steps,
                limits,
                Start {
                    own: &fits.0[0],
                    cross: None,
                },
                &Coefficients::default(),
            );
            (fits.0, chosen.own)
        };
        let longest = search(MAX_ORDER);
        for order in [MAX_ORDER + 1, 40, usize::MAX] {
            assert_eq!(search(order), longest);
        }
    }

    /// Once a block has coefficients that predict a repeating signal exactly,
    /// the next blocks keep them, which costs nothing. The equations alone only
    /// know what is left up to the rounding of their large terms, and that
    /// rounding would choose.
    #[test]
    fn exact_coefficients_are_kept() {
        let mut state = 1u32;
        let mut random = || {
            state = state.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
            (state as i32) >> 8
        };
        let limits = Limits {
            order: MAX_ORDER,
            references: 0,
        };
        let references = References::new([]);
        for period in 1..=MAX_ORDER {
            let cycle: Vec<i32> = (0..period).map(|_| random()).collect();
            let samples: Vec<i32> = (0..6 * 4800).map(|t| cycle[t % period]).collect();
            let steps = Steps::measure(&samples, 0);
            let fits = Fits::new(&samples, &steps, 4800, limits.order);
            let mut chosen = vec![Coefficients::default()];
            for (n, own) in fits.0.iter().enumerate() {
                let block = n * 4800..(n + 1) * 4800;
                let start = Start { own, cross: None };
                let previous = &chosen[n];
                let next = choose(
                    &samples,
                    &references,
                    block.clone(),
                    &steps,
                    limits,
                    start,
                    previous,
                );
                if n > 0 {
                    let left = whiten(&padded(&samples, block), &next.own);
                    assert!(left.iter().all(|&l| l == 0.), "period {period} block {n}");
                }
                if n > 1 {
                    assert_eq!(next.own, previous.own, "period {period} block {n}");
                }
                chosen.push(next);
            }
        }
    }
}
