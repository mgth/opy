// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright 2026 The OPY format authors

//! Weighted least squares and the cost estimates that guide the choices.

use super::signal::{add_products, dot, finish_dot, scale, Sums, SEGMENT};
use crate::coefficients::SCALE_BITS;
use crate::wide::{wide, Width};

/// Estimated bits to write one coefficient or weight.
pub fn coefficient_bits(value: i32) -> f64 {
    2. * (f64::from(value.unsigned_abs()) + 1.).log2() + 1.2
}

/// Estimated bits to write `active` samples whose errors have this weighted
/// energy, up to a constant.
pub fn rate(energy: f64, active: usize) -> f64 {
    let active = active as f64;
    0.5 * active * (energy / active).max(1e-6).log2()
}

/// Samples handled at a time, a multiple of 8: few enough for the level 1
/// cache to hold them for all columns.
const PIECE: usize = 512;

/// Eight samples.
type Group = [f64; 8];

/// The innermost loop, for one row and `C` columns.
trait Tile<const C: usize> {
    /// Adds the products of the row with the columns to their sums.
    fn add(sums: &mut [Sums; C], row: &[Group], columns: [&[Group]; C]);
}

/// Defines a [`Tile`]. Every step is written out, for the sums to stay in
/// registers: the compiler does not always unroll loops over them.
macro_rules! tile {
    ($name:ident, $columns:literal: $($c:literal)*) => {
        #[cfg_attr(not(target_arch = "x86_64"), allow(dead_code))]
        struct $name;

        impl Tile<$columns> for $name {
            #[inline(always)]
            fn add(sums: &mut [Sums; $columns], row: &[Group], columns: [&[Group]; $columns]) {
                let length = row.len();
                let columns = columns.map(|c| &c[..length]);
                let mut kept = *sums;
                for t in 0..length {
                    $(kept[$c] = add_products(kept[$c], &row[t], &columns[$c][t]);)*
                }
                *sums = kept;
            }
        }
    };
}
tile!(Tile2, 2: 0 1);
tile!(Tile6, 6: 0 1 2 3 4 5);

/// One piece of the signals.
struct Piece<'a> {
    /// The columns, then the target.
    columns: &'a [&'a [Group]],
    sample_weights: &'a [Group],
}

wide! {
    /// Adds the products over one piece to `sums`. `scratch` has room for
    /// one weighted column.
    fn add_piece(sums: &mut [Sums], piece: &Piece, scratch: &mut [Group])
        = add_piece_base, add_piece_avx2, add_piece_avx2;
}

#[inline(always)]
fn add_piece_base(sums: &mut [Sums], piece: &Piece, scratch: &mut [Group]) {
    add_tiles::<2, Tile2>(sums, piece, scratch);
}

#[inline(always)]
#[cfg_attr(not(target_arch = "x86_64"), allow(dead_code))]
fn add_piece_avx2(sums: &mut [Sums], piece: &Piece, scratch: &mut [Group]) {
    add_tiles::<6, Tile6>(sums, piece, scratch);
}

/// Handles one row and `C` columns at a time.
#[inline(always)]
fn add_tiles<const C: usize, T: Tile<C>>(sums: &mut [Sums], piece: &Piece, scratch: &mut [Group]) {
    let size = piece.columns.len() - 1;
    let weighted = &mut scratch[..piece.sample_weights.len()];
    for (i, sums) in sums.chunks_exact_mut(size + 1).enumerate() {
        let samples = piece.columns[i].iter().zip(piece.sample_weights);
        for (v, (c, w)) in weighted.iter_mut().zip(samples) {
            *v = multiply(c, w);
        }
        // The columns up to the diagonal, then the target.
        let last = i + 1;
        for start in (0..last + 1).step_by(C) {
            // Past the target, the target again: its sums are not kept.
            let place = |c: usize| if start + c < last { start + c } else { size };
            let mut kept: [Sums; C] = std::array::from_fn(|c| sums[place(c)]);
            let columns = std::array::from_fn(|c| piece.columns[place(c)]);
            T::add(&mut kept, weighted, columns);
            for (c, kept) in kept.iter().enumerate().take(last + 1 - start) {
                sums[place(c)] = *kept;
            }
        }
    }
}

#[inline(always)]
fn multiply(a: &Group, b: &Group) -> Group {
    std::array::from_fn(|k| a[k] * b[k])
}

/// The normal equations of a weighted least-squares problem: find weights such
/// that the weighted columns add up to the target.
pub struct NormalEquations {
    size: usize,
    /// Scalar products of the columns, `size` by `size`.
    products: Vec<f64>,
    /// Scalar products of the columns with the target.
    targets: Vec<f64>,
    target_energy: f64,
}

impl NormalEquations {
    /// `sample_weights` weighs the squared error of each sample.
    pub fn new(columns: &[&[f64]], target: &[f64], sample_weights: &[f64]) -> Self {
        Self::with_width(Width::detect(), columns, target, sample_weights)
    }

    fn with_width(
        width: Width,
        columns: &[&[f64]],
        target: &[f64],
        sample_weights: &[f64],
    ) -> Self {
        let size = columns.len();
        let whole = target.len() / 8 * 8;
        // One row per column of the problem; the target comes last.
        let mut sums = vec![Sums::default(); size * (size + 1)];
        let mut all = columns.to_vec();
        all.push(target);
        // Measured on Zen 5: 512 bits are slower than 256 here, unlike elsewhere.
        let width = width.at_most_256();
        let groups: Vec<&[Group]> = all.iter().map(|c| c[..whole].as_chunks().0).collect();
        let weights = sample_weights[..whole].as_chunks().0;
        let mut scratch = [Group::default(); PIECE / 8];
        for (n, sample_weights) in weights.chunks(PIECE / 8).enumerate() {
            let start = n * (PIECE / 8);
            let samples = start..start + sample_weights.len();
            let columns: Vec<&[Group]> = groups.iter().map(|c| &c[samples.clone()]).collect();
            let piece = Piece {
                columns: &columns,
                sample_weights,
            };
            add_piece(width, &mut sums, &piece, &mut scratch);
        }

        let mut products = vec![0.; size * size];
        let mut targets = vec![0.; size];
        for i in 0..size {
            let weighted: Vec<f64> = columns[i][whole..]
                .iter()
                .zip(&sample_weights[whole..])
                .map(|(c, w)| c * w)
                .collect();
            let product = |j: usize| {
                let sums = &sums[i * (size + 1) + j];
                finish_dot(sums, &weighted, &all[j][whole..])
            };
            for j in 0..=i {
                products[i * size + j] = product(j);
                products[j * size + i] = products[i * size + j];
            }
            targets[i] = product(size);
        }
        let target_energy = target
            .iter()
            .zip(sample_weights)
            .map(|(t, w)| t * t * w)
            .sum();
        NormalEquations {
            size,
            products,
            targets,
            target_energy,
        }
    }

    /// The equations that predict a signal from its last `order` samples.
    /// `signal` starts `history` samples before the first one to predict, and
    /// the weights are the same over each [`SEGMENT`].
    ///
    /// All columns are the same signal, one sample later each time. So the
    /// product of columns `i + 1` and `j + 1` is that of columns `i` and `j`,
    /// except where the weight changes: only the products with the target are
    /// summed over all samples, the others over the edges of the segments.
    pub fn of_past(signal: &[f64], history: usize, sample_weights: &[f64], order: usize) -> Self {
        let length = sample_weights.len();
        debug_assert!(
            sample_weights
                .chunks(SEGMENT)
                .all(|s| s.iter().all(|w| *w == s[0])),
            "one weight per segment"
        );
        // Products of the signals `i` and `j` samples late; 0 is the target.
        let lags = order + 1;
        let mut late = vec![0.; lags * lags];
        let weighted: Vec<f64> = signal[history..]
            .iter()
            .zip(sample_weights)
            .map(|(s, w)| s * w)
            .collect();
        for i in 0..lags {
            late[i * lags] = dot(&weighted, &signal[history - i..][..length]);
        }

        let edges = || (0..length).step_by(SEGMENT).chain([length]);
        let weight = |t: usize| sample_weights.get(t).copied().unwrap_or(0.);
        let changes: Vec<f64> = edges()
            .map(|t| weight(t) - if t > 0 { weight(t - 1) } else { 0. })
            .collect();
        let before_edges: Vec<Vec<f64>> = (1..lags)
            .map(|i| edges().map(|t| signal[history + t - i]).collect())
            .collect();
        for i in 0..order {
            let weighted: Vec<f64> = before_edges[i]
                .iter()
                .zip(&changes)
                .map(|(s, c)| s * c)
                .collect();
            for j in 0..=i {
                late[(i + 1) * lags + j + 1] =
                    late[i * lags + j] + dot(&weighted, &before_edges[j]);
            }
        }

        let product = |i: usize, j: usize| late[(i.max(j) + 1) * lags + i.min(j) + 1];
        NormalEquations {
            size: order,
            products: (0..order * order)
                .map(|p| product(p / order, p % order))
                .collect(),
            targets: (1..lags).map(|i| late[i * lags]).collect(),
            target_energy: late[0],
        }
    }

    pub fn target_energy(&self) -> f64 {
        self.target_energy
    }

    pub fn column_energy(&self, column: usize) -> f64 {
        self.products[column * (self.size + 1)]
    }

    /// Weighted energy left when the given columns have these weights.
    pub fn error(&self, columns: &[usize], weights: &[i32]) -> f64 {
        let mut energy = self.target_energy;
        for (&i, &wi) in columns.iter().zip(weights) {
            let row = &self.products[i * self.size..][..self.size];
            let cross: f64 = columns
                .iter()
                .zip(weights)
                .map(|(&j, &wj)| scale(wj) * row[j])
                .sum();
            energy += scale(wi) * (cross - 2. * self.targets[i]);
        }
        energy
    }

    /// Best weights when only the given columns are used, rounded to the
    /// precision of the stream. The system is slightly regularized, so columns
    /// that depend on each other, or are silent, still get weights: `None` only
    /// if the factorisation fails.
    pub fn solve(&self, columns: &[usize]) -> Option<Vec<i32>> {
        self.solve_leading(columns, &[columns.len()]).pop()
    }

    /// [`solve`](Self::solve) for the first `sizes[0]` columns of the list, for
    /// the first `sizes[1]` and so on, up to the first size that fails. The
    /// sizes increase.
    ///
    /// The factor for the first columns is the corner of the factor for all of
    /// them, so one factorisation serves every size.
    pub fn solve_leading(&self, columns: &[usize], sizes: &[usize]) -> Vec<Vec<i32>> {
        let n = columns.len();
        let mut factor = vec![0.; n * n];
        let mut half_solved = vec![0.; n];
        let mut solutions = Vec::with_capacity(sizes.len());
        let mut done = 0;
        for &size in sizes {
            for i in done..size {
                if !self.factorise_row(columns, i, &mut factor, &mut half_solved) {
                    return solutions;
                }
            }
            done = size;
            let mut x = half_solved[..size].to_vec();
            for i in (0..size).rev() {
                x[i] /= factor[i * n + i];
                for k in 0..i {
                    x[k] -= x[i] * factor[i * n + k];
                }
            }
            let unit = f64::from(1u32 << SCALE_BITS);
            // The limit keeps the size within what a number of the stream holds.
            let rounded = x.iter().map(|v| (v * unit).round().clamp(-8e6, 8e6) as i32);
            solutions.push(rounded.collect());
        }
        solutions
    }

    /// Row `i` of the Cholesky factor and of the first substitution, from the
    /// rows before it. False if the matrix is not definite.
    fn factorise_row(
        &self,
        columns: &[usize],
        i: usize,
        factor: &mut [f64],
        half_solved: &mut [f64],
    ) -> bool {
        let n = columns.len();
        for j in 0..=i {
            let mut v = self.products[columns[i] * self.size + columns[j]];
            if i == j {
                // Keeps the matrix definite despite rounding.
                v += v * 1e-9 + 1e-3;
            }
            for k in 0..j {
                v -= factor[i * n + k] * factor[j * n + k];
            }
            if i != j {
                factor[i * n + j] = v / factor[j * n + j];
            } else if v > 0. {
                factor[i * n + i] = v.sqrt();
            } else {
                return false;
            }
        }
        let mut v = self.targets[columns[i]];
        for k in 0..i {
            v -= factor[i * n + k] * half_solved[k];
        }
        half_solved[i] = v / factor[i * n + i];
        true
    }
}

#[cfg(test)]
mod tests {
    use super::super::signal::tests::noise;
    use super::*;

    /// The short way to the equations of a prediction gives those of the plain
    /// least-squares problem, also when the last segment is not whole.
    #[test]
    fn equations_of_the_past_are_those_of_its_columns() {
        const HISTORY: usize = 32;
        let mut state = 1u32;
        let mut random = || {
            state = state.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
            f64::from((state as i32) >> 10)
        };
        for length in [SEGMENT - 1, 160, 10 * SEGMENT + 5] {
            let signal: Vec<f64> = (0..HISTORY + length).map(|_| random()).collect();
            let levels: Vec<f64> = (0..length / SEGMENT + 1)
                .map(|s| if s == 1 { 0. } else { random().abs() })
                .collect();
            let weights: Vec<f64> = (0..length).map(|t| levels[t / SEGMENT]).collect();
            for order in [0, 1, 24, 32] {
                let columns: Vec<&[f64]> = (1..=order)
                    .map(|i| &signal[HISTORY - i..][..length])
                    .collect();
                let plain = NormalEquations::new(&columns, &signal[HISTORY..], &weights);
                let short = NormalEquations::of_past(&signal, HISTORY, &weights, order);
                let near = |a: &[f64], b: &[f64]| {
                    assert_eq!(a.len(), b.len());
                    for (a, b) in a.iter().zip(b) {
                        assert!((a - b).abs() <= 1e-11 * plain.target_energy, "{a} {b}");
                    }
                };
                near(&plain.products, &short.products);
                near(&plain.targets, &short.targets);
                near(&[plain.target_energy], &[short.target_energy]);
            }
        }
    }

    /// Not only close: the stream must not depend on the processor.
    #[test]
    fn all_widths_give_the_same_equations_and_solutions() {
        for (size, length) in [(1, 640), (2, 63), (5, 4096), (7, 1283), (32, 4800)] {
            let signals: Vec<Vec<f64>> = (0..size + 2).map(|s| noise(length, s + 1)).collect();
            let columns: Vec<&[f64]> = signals[2..].iter().map(Vec::as_slice).collect();
            let (target, weights) = (&signals[0], &signals[1]);
            let weights: Vec<f64> = weights.iter().map(|w| w.abs()).collect();
            let size = columns.len();
            let mut solutions = vec![];
            for width in Width::all() {
                let equations = NormalEquations::with_width(width, &columns, target, &weights);
                for i in 0..size {
                    let weighted: Vec<f64> = columns[i]
                        .iter()
                        .zip(&weights)
                        .map(|(c, w)| c * w)
                        .collect();
                    for (j, column) in columns.iter().enumerate().take(i + 1) {
                        let expected = dot(&weighted, column);
                        assert_eq!(equations.products[i * size + j], expected, "{width:?}");
                        assert_eq!(equations.products[j * size + i], expected, "{width:?}");
                    }
                    assert_eq!(equations.targets[i], dot(&weighted, target), "{width:?}");
                }
                let all: Vec<usize> = (0..size).collect();
                solutions.push(equations.solve(&all).expect("definite"));
            }
            assert!(solutions.iter().all(|s| *s == solutions[0]));
        }
    }
}
