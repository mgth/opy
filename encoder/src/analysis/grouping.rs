// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright 2026 The OPY format authors

//! Choice of the joint-coding groups (INT-3).

use super::phase::step_phase;
use super::prediction::Fits;
use super::signal::{dot, local_weights, padded, whiten, Active};
use crate::steps::Steps;

/// Estimated bits that one element of a pair saves by referring to the other,
/// for all pairs.
pub struct Affinity {
    elements: usize,
    /// Row of the higher index, column of the lower one.
    saved: Vec<f64>,
}

impl Affinity {
    pub fn new(elements: usize) -> Self {
        Affinity {
            elements,
            saved: vec![0.; elements * elements],
        }
    }

    fn slot(&self, a: usize, b: usize) -> usize {
        a.max(b) * self.elements + a.min(b)
    }

    /// Measures one unit. The saving is estimated after the own prediction of
    /// the target, as in the real choice of the references. `spoken` marks the elements
    /// that do not count for the step phase, as when the unit is coded.
    pub fn measure(
        elements: &[Vec<i32>],
        spoken: &[bool],
        block_size: usize,
        order: usize,
    ) -> Self {
        let mut affinity = Affinity::new(elements.len());
        let phase = step_phase(elements, spoken);
        let steps: Vec<Steps> = elements.iter().map(|e| Steps::measure(e, phase)).collect();
        let fits: Vec<Fits> = elements
            .iter()
            .zip(&steps)
            .map(|(e, steps)| Fits::new(e, steps, block_size, order))
            .collect();
        let length = elements[0].len();
        for (index, start) in (0..length).step_by(block_size).enumerate() {
            let block = start..(start + block_size).min(length);
            let signals: Vec<Vec<f64>> =
                elements.iter().map(|e| padded(e, block.clone())).collect();
            for (target, signal) in signals.iter().enumerate() {
                let active = Active::new(&steps[target], block.clone());
                if active.is_sparse() {
                    continue;
                }
                let own = &fits[target].0[index];
                let error = whiten(signal, own);
                let weights = local_weights(&error, &active);
                let weigh = |v: &[f64]| -> Vec<f64> {
                    v.iter().zip(&weights).map(|(a, w)| a * w).collect()
                };
                let weighted = weigh(&error);
                let energy = dot(&weighted, &error) + 1.;
                for (other, signal) in signals.iter().enumerate() {
                    if other == target {
                        continue;
                    }
                    let candidate = whiten(signal, own);
                    let candidate_energy = dot(&weigh(&candidate), &candidate) + 1.;
                    let correlation =
                        dot(&weighted, &candidate).powi(2) / (energy * candidate_energy);
                    let saved = -0.5 * active.count as f64 * (1. - correlation).max(1e-6).log2();
                    // Cost of stating the reference and its weight.
                    const SIDE: f64 = 20.;
                    let slot = affinity.slot(target, other);
                    affinity.saved[slot] += (saved - SIDE).max(0.);
                }
            }
        }
        affinity
    }

    pub fn add(&mut self, other: &Affinity) {
        for (total, saved) in self.saved.iter_mut().zip(&other.saved) {
            *total += saved;
        }
    }

    /// Groups of at most `largest` elements: joins the two groups that hold
    /// the pair with the most to save, until nothing is left to save. Elements
    /// of different `kinds` never go together. Returns the group of each
    /// element.
    pub fn groups(&self, largest: usize, kinds: &[usize]) -> Vec<u8> {
        let mut groups: Vec<Vec<usize>> = (0..self.elements).map(|e| vec![e]).collect();
        loop {
            let mut best = (0., 0, 0);
            for i in 0..groups.len() {
                for j in 0..i {
                    // All members of a group are of one kind.
                    let kinds_differ = kinds[groups[i][0]] != kinds[groups[j][0]];
                    if kinds_differ || groups[i].len() + groups[j].len() > largest {
                        continue;
                    }
                    let pairs = groups[i]
                        .iter()
                        .flat_map(|&a| groups[j].iter().map(move |&b| (a, b)));
                    let saved = pairs
                        .map(|(a, b)| self.saved[self.slot(a, b)])
                        .fold(0., f64::max);
                    if saved > best.0 {
                        best = (saved, i, j);
                    }
                }
            }
            let (saved, i, j) = best;
            if saved <= 0. {
                break;
            }
            let joined = groups.remove(i);
            groups[j].extend(joined);
        }
        let mut result = vec![0; self.elements];
        for (group, members) in groups.iter().enumerate() {
            for &member in members {
                result[member] = group as u8;
            }
        }
        result
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The steps, which tell what is silent, are those of the coded unit: more voices, cut
    /// elsewhere, do not change what the rest is said to save.
    #[test]
    fn a_dialogue_does_not_move_the_steps_of_the_rest() {
        let stepped = |from: usize| -> Vec<i32> {
            let sample = |t: usize| {
                let piece = [1, 1 << 9, 1 << 4, 0][(t + 160 - from) / 160 % 4];
                (2 * (t * t % 5000) as i32 + 1) * piece
            };
            (0..2400).map(sample).collect()
        };
        let (music, voice) = (stepped(24), stepped(120));
        let saved = |elements: &[Vec<i32>], spoken: &[bool]| {
            let affinity = Affinity::measure(elements, spoken, 480, 8);
            affinity.saved[affinity.slot(0, 1)]
        };
        let rest = [music.clone(), music.clone()];
        let all = [music.clone(), music, voice.clone(), voice.clone(), voice];
        let alone = saved(&rest, &[]);
        assert!(alone > 0.);
        assert_eq!(saved(&all, &[false, false, true, true, true]), alone);
        assert_ne!(saved(&all, &[]), alone);
    }

    #[test]
    fn groups_respect_the_limit() {
        let mut affinity = Affinity::new(5);
        for (a, b, saved) in [(0, 1, 5.), (1, 2, 9.), (2, 3, 7.)] {
            let slot = affinity.slot(a, b);
            affinity.saved[slot] = saved;
        }
        // 1 and 2 join first; 0, 3 and the unrelated 4 stay out.
        let same = [0; 5];
        assert_eq!(affinity.groups(2, &same), [0, 1, 1, 2, 3]);
        assert_eq!(affinity.groups(4, &same), [0, 0, 0, 0, 1]);
        assert_eq!(affinity.groups(1, &same), [0, 1, 2, 3, 4]);
        // 2 is kept from both of its neighbours.
        assert_eq!(affinity.groups(4, &[0, 0, 1, 0, 0]), [0, 0, 1, 2, 3]);
    }
}
