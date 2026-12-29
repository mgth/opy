// SPDX-License-Identifier: Apache-2.0
// Copyright 2026 The OPY format authors

//! Prediction between elements (sections 5.4 and 5.5). Left out of builds
//! without the feature `cross-prediction` (INT-2d).

use crate::binary::BinaryDecoder;
use crate::filter::BOUND;
use crate::memory::filled;
use crate::models::{Model, NumberModels, NEW_NUMBER};
use crate::Error;
use alloc::vec::Vec;

/// The possible references of an element.
#[derive(Clone, Copy)]
pub(crate) struct References<'a> {
    /// Element indices, in decoding order.
    pub elements: &'a [usize],
    /// Samples of the unit, by element index.
    pub samples: &'a [Vec<i32>],
}

/// `cross` in the text, with its models.
pub(crate) struct Cross {
    /// The weight of each element, or `None` if it is not referred to.
    weights: Vec<Option<i32>>,
    w: NumberModels,
    used: [Model; 2],
}

impl Cross {
    pub fn new(elements: usize) -> Result<Self, Error> {
        Ok(Cross { weights: filled(None, elements)?, w: NEW_NUMBER, used: [Model::NEW; 2] })
    }

    pub fn reset(&mut self) {
        self.weights.fill(None);
        self.w = NEW_NUMBER;
        self.used = [Model::NEW; 2];
    }

    /// Reads the references and weights of a prediction block. Returns the number
    /// of references.
    pub fn read(&mut self, input: &mut BinaryDecoder, references: References) -> usize {
        let mut count = 0;
        for &j in references.elements {
            let was = usize::from(self.weights[j].is_some());
            self.weights[j] = if input.abit(&mut self.used[was]) {
                count += 1;
                Some(input.number(&mut self.w))
            } else {
                None
            };
        }
        count
    }

    /// Puts mix(t) in `mix`, for t from `from` on.
    pub fn mix(&self, references: References, from: usize, mix: &mut [i64]) {
        mix.fill(512);
        for &j in references.elements {
            if let Some(weight) = self.weights[j] {
                // Below 2^48 for each of 254 references at most.
                for (sum, &x) in mix.iter_mut().zip(&references.samples[j][from..]) {
                    *sum += i64::from(weight) * i64::from(x);
                }
            }
        }
        for sum in mix {
            *sum = (*sum >> 10).clamp(-BOUND, BOUND);
        }
    }
}
