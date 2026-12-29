// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright 2026 The OPY format authors

//! Stand-in for `cross.rs` in builds without prediction between elements
//! (INT-2d): same interface, no reference, no weight, not a bit written.

use crate::range_coder::Coder;

/// Whether this build has the tool.
pub const AVAILABLE: bool = false;

#[derive(Default)]
pub struct References<'a>(std::marker::PhantomData<&'a [i32]>);

impl<'a> References<'a> {
    /// Never called with anything: no stream that this build reads or writes
    /// has the tool.
    pub fn new(_: impl IntoIterator<Item = &'a [i32]>) -> Self {
        References::default()
    }
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Weights;

impl Weights {
    pub fn new(_: impl IntoIterator<Item = (usize, i32)>) -> Self {
        Weights
    }

    pub fn count(&self) -> usize {
        0
    }

    pub fn mix(&self, _: &References, _: usize, out: &mut [i32]) {
        out.fill(0);
    }

    pub fn side_bits(&self) -> f64 {
        0.
    }

    pub fn leave(&self, _: &BlockReferences, signal: &[f64]) -> Vec<f64> {
        signal.to_vec()
    }
}

#[derive(Default)]
pub struct WeightModels;

impl WeightModels {
    pub fn new() -> Self {
        WeightModels
    }

    pub fn code<C: Coder>(
        &mut self,
        _: &mut C,
        _: &Weights,
        _: &Weights,
        _: &References,
    ) -> Weights {
        Weights
    }
}

pub struct BlockReferences;

impl BlockReferences {
    pub fn new(_: &References, _: std::ops::Range<usize>) -> Self {
        BlockReferences
    }

    pub fn whiten(&self, _: &[i32]) -> Self {
        BlockReferences
    }
}

pub fn choose(_: &[f64], _: &BlockReferences, _: &[f64], _: usize, _: usize) -> Weights {
    Weights
}
