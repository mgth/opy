// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright 2026 The OPY format authors

//! Choice of the decoding order inside a coding group.
//!
//! If two elements share a signal, either can refer to the other, but the two
//! ways do not cost the same: predicting a loud element from a faint copy also
//! multiplies the rounding error of the copy. On real material the order of a
//! unit is worth up to a few percent.

use super::linear::{rate, NormalEquations};
use super::prediction::{own_bits, Fits, Limits};
use super::signal::{local_weights, padded, whiten, Active};
use crate::cross::{self, Weights};
use crate::steps::Steps;

/// Largest group whose order is searched; the work doubles with each element.
const LARGEST_SEARCHED: usize = 8;

/// The elements of one unit, as the search needs them.
pub struct Unit<'a> {
    pub elements: &'a [Vec<i32>],
    pub steps: &'a [Steps],
    pub fits: &'a [Fits],
    pub block_size: usize,
}

/// Decoding order of the elements, group after group, and for each element the
/// best references of each block when its own coefficients are those of the
/// fits; an empty list if the search did not need them.
pub fn decoding_order(
    unit: &Unit,
    groups: &[u8],
    limits: Limits,
) -> (Vec<usize>, Vec<Vec<Weights>>) {
    let mut order = vec![];
    let mut references = vec![vec![]; groups.len()];
    for group in 0..groups.len() {
        let mut members: Vec<usize> = (0..groups.len())
            .filter(|&e| usize::from(groups[e]) == group)
            .collect();
        if limits.references > 0 && (2..=LARGEST_SEARCHED).contains(&members.len()) {
            let costs: Vec<Costs> = (0..members.len())
                .map(|m| Costs::new(unit, &members, m))
                .collect();
            let found = search(&costs);
            for (i, &m) in found.iter().enumerate() {
                references[members[m]] = costs[m].references(&found[..i], limits.references);
            }
            members = found.iter().map(|&m| members[m]).collect();
        } else {
            loudest_first(unit, &mut members);
        }
        order.extend(members);
    }
    (order, references)
}

/// A good order without a search: quiet elements often hold a trace of the
/// loud ones.
fn loudest_first(unit: &Unit, members: &mut [usize]) {
    let energy = |e: usize| {
        unit.elements[e]
            .iter()
            .map(|&s| f64::from(s).powi(2))
            .sum::<f64>()
    };
    members.sort_by_cached_key(|&e| std::cmp::Reverse(energy(e) as u128));
}

/// The order of the members with the lowest estimated cost over the unit.
///
/// The cost of an element depends on which ones come before it, not on their
/// order. So the best order for a set of elements is that of the set without
/// its last element, plus the last: sets are handled as bit masks, from the
/// smallest to the whole group.
fn search(costs: &[Costs]) -> Vec<usize> {
    let whole = (1usize << costs.len()) - 1;
    let mut best = vec![(f64::INFINITY, 0); whole + 1];
    best[0].0 = 0.;
    for set in 1..=whole {
        for last in (0..costs.len()).filter(|m| set >> m & 1 == 1) {
            let before = set & !(1 << last);
            let cost = best[before].0 + costs[last].after(before);
            if cost < best[set].0 {
                best[set] = (cost, last);
            }
        }
    }
    let mut order = vec![];
    let mut set = whole;
    while set != 0 {
        let last = best[set].1;
        order.push(last);
        set &= !(1 << last);
    }
    order.reverse();
    order
}

/// What one element costs, depending on the elements it can refer to.
struct Costs {
    /// The equations over all members of the group and the number of samples
    /// coded; `None` for a block with too few of them.
    blocks: Vec<Option<(NormalEquations, usize)>>,
}

impl Costs {
    fn new(unit: &Unit, members: &[usize], target: usize) -> Self {
        let element = members[target];
        let length = unit.elements[element].len();
        let mut blocks = vec![];
        for (start, own) in (0..length)
            .step_by(unit.block_size)
            .zip(&unit.fits[element].0)
        {
            let block = start..(start + unit.block_size).min(length);
            let active = Active::new(&unit.steps[element], block.clone());
            if active.is_sparse() {
                blocks.push(None);
                continue;
            }
            let left: Vec<Vec<f64>> = members
                .iter()
                .map(|&e| whiten(&padded(&unit.elements[e], block.clone()), own))
                .collect();
            let weights = local_weights(&left[target], &active);
            let columns: Vec<&[f64]> = left.iter().map(Vec::as_slice).collect();
            let equations = NormalEquations::new(&columns, columns[target], &weights);
            blocks.push(Some((equations, active.count)));
        }
        Costs { blocks }
    }

    /// Estimated bits when the members in the set `before` come first.
    fn after(&self, before: usize) -> f64 {
        let block_cost = |(equations, active): &(NormalEquations, usize)| {
            let alone = rate(equations.target_energy(), *active);
            let usable: Vec<usize> = (0..usize::BITS as usize)
                .filter(|m| before >> m & 1 == 1 && equations.column_energy(*m) > 0.)
                .collect();
            let Some(weights) = equations.solve(&usable) else {
                return alone;
            };
            let with = rate(equations.error(&usable, &weights), *active) + own_bits(&weights);
            with.min(alone)
        };
        self.blocks.iter().flatten().map(block_cost).sum()
    }

    /// The best references of each block among the `earlier` members, which are
    /// in decoding order.
    fn references(&self, earlier: &[usize], most: usize) -> Vec<Weights> {
        let choose = |block: &Option<(NormalEquations, usize)>| {
            block
                .as_ref()
                .map_or(Weights::default(), |(equations, active)| {
                    cross::choose_by(equations, earlier, *active, most)
                })
        };
        self.blocks.iter().map(choose).collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A faint copy carries the rounding error of the shift, so it must come
    /// after the loud element, whatever their numbers.
    #[test]
    fn faint_copies_come_last() {
        let mut state = 1u32;
        let loud: Vec<i32> = (0..4800)
            .map(|_| {
                state = state.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
                (state as i32) >> 10
            })
            .collect();
        let faint: Vec<i32> = loud.iter().map(|s| s >> 6).collect();
        for (elements, first) in [([faint.clone(), loud.clone()], 1), ([loud, faint], 0)] {
            let steps: Vec<Steps> = elements.iter().map(|e| Steps::measure(e, 0)).collect();
            let fits: Vec<Fits> = elements
                .iter()
                .zip(&steps)
                .map(|(e, s)| Fits::new(e, s, 4800, 24))
                .collect();
            let unit = Unit {
                elements: &elements,
                steps: &steps,
                fits: &fits,
                block_size: 4800,
            };
            let limits = Limits {
                order: 24,
                references: 4,
            };
            assert_eq!(decoding_order(&unit, &[0, 0], limits).0[0], first);
        }
    }
}
