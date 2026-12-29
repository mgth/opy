// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright 2026 The OPY format authors

//! The step grid of a unit.

use crate::steps::STEP_SIZE;

/// Finds `step_phase`: where the pieces of 160 samples start.
///
/// The number of unused low bits often changes on a grid set by the source.
/// With the right phase the two halves of a piece have the same step. Phases
/// are tried 8 samples apart; the first of equals is taken.
///
/// The elements marked in `apart` do not count, unless all are: the dialogue of one
/// language, so that the same film with another one has the same phases.
pub fn step_phase(elements: &[Vec<i32>], apart: &[bool]) -> usize {
    const HALF: usize = STEP_SIZE / 2;
    let is_apart = |element: usize| apart.get(element) == Some(&true);
    let all_are = (0..elements.len()).all(is_apart);
    let mismatch = |phase: usize| -> u64 {
        elements
            .iter()
            .enumerate()
            .filter(|(element, _)| all_are || !is_apart(*element))
            .filter_map(|(_, samples)| samples.get(phase..))
            .flat_map(|samples| samples.as_chunks::<STEP_SIZE>().0)
            .map(|piece| {
                let bits = |half: &[i32]| half.iter().fold(0, |all, s| all | s);
                let (first, second) = (bits(&piece[..HALF]), bits(&piece[HALF..]));
                if first == 0 || second == 0 {
                    0
                } else {
                    u64::from(first.trailing_zeros().abs_diff(second.trailing_zeros()))
                }
            })
            .sum()
    };
    (0..STEP_SIZE)
        .step_by(8)
        .min_by_key(|&phase| mismatch(phase))
        .unwrap_or(0)
}

#[cfg(test)]
mod tests {
    use super::step_phase;

    #[test]
    fn finds_the_grid_of_the_source() {
        let steps = [0, 4, 9, 2];
        let sample = |t: usize| (2 * t as i32 + 1) << steps[(t + 40) / 160 % 4];
        let samples: Vec<i32> = (0..5000).map(sample).collect();
        assert_eq!(step_phase(&[samples], &[]), 120);
        assert_eq!(step_phase(&[vec![0; 100]], &[]), 0);
    }
}
