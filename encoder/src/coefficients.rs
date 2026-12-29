// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright 2026 The OPY format authors

//! Prediction coefficients of a block and how they are coded (section 5.4).

use crate::cross::{References, WeightModels, Weights};
use crate::model::{Model, NumberModels};
use crate::range_coder::Coder;

/// Coefficients and weights are in units of 1/1024.
pub const SCALE_BITS: u32 = 10;

/// The numbers of own coefficients a block can have.
pub const ORDERS: [usize; 8] = [0, 4, 8, 12, 16, 20, 24, 32];

/// Most past samples a prediction can use.
pub const MAX_ORDER: usize = 32;

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Coefficients {
    /// Weights of the past samples, most recent first; the length is one of
    /// [`ORDERS`].
    pub own: Vec<i32>,
    /// Weights of the other elements at the same instant.
    pub cross: Weights,
}

pub struct CoefficientModels {
    keep: Model,
    own: [NumberModels; 4],
    cross: WeightModels,
}

impl CoefficientModels {
    pub fn new() -> Self {
        CoefficientModels {
            keep: Model::EVEN,
            own: std::array::from_fn(|_| NumberModels::new()),
            cross: WeightModels::new(),
        }
    }

    /// Codes the coefficients of a block after those of the `previous` one.
    pub fn code<C: Coder>(
        &mut self,
        coder: &mut C,
        wanted: &Coefficients,
        previous: &Coefficients,
        references: &References,
    ) -> Coefficients {
        if self.keep.code(coder, wanted == previous) {
            return previous.clone();
        }
        // A decoder passes an empty list, which is one of the orders too.
        let order = ORDERS.iter().position(|&o| o == wanted.own.len());
        let order = order.expect("order allowed by the format") as u32;
        let order = ORDERS[coder.raw(3, order) as usize];
        let own = (0..order)
            .map(|i| {
                let class = match i {
                    0..=1 => 0,
                    2..=5 => 1,
                    6..=13 => 2,
                    _ => 3,
                };
                self.own[class].code(coder, wanted.own.get(i).copied().unwrap_or(0))
            })
            .collect();
        let cross = self
            .cross
            .code(coder, &wanted.cross, &previous.cross, references);
        Coefficients { own, cross }
    }
}

impl Default for CoefficientModels {
    fn default() -> Self {
        Self::new()
    }
}
