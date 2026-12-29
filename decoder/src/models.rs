// SPDX-License-Identifier: Apache-2.0
// Copyright 2026 The OPY format authors

//! Section 5.2: adaptive models.

use crate::binary::BinaryDecoder;

/// Two estimates of the probability of a 1, one fast and one slow.
#[derive(Debug, Clone, Copy)]
pub(crate) struct Model {
    a: u16,
    b: u16,
}

impl Model {
    pub const NEW: Model = Model::starting_at(32_768);

    pub const fn starting_at(probability: u16) -> Self {
        Model { a: probability, b: probability }
    }

    pub fn value(self) -> u32 {
        (u32::from(self.a) + u32::from(self.b)) >> 1
    }

    pub fn update(&mut self, bit: bool) {
        let step = |v: u16, r| if bit { v + ((65_535 - v) >> r) } else { v - (v >> r) };
        self.a = step(self.a, 4);
        self.b = step(self.b, 7);
    }
}

/// The 26 models of `number`.
pub(crate) type NumberModels = [Model; 26];
pub(crate) const NEW_NUMBER: NumberModels = [Model::NEW; 26];

impl BinaryDecoder<'_> {
    pub fn abit(&mut self, model: &mut Model) -> bool {
        let bit = self.bit(model.value().clamp(48, 65_488));
        model.update(bit);
        bit
    }

    /// A signed integer, below 2^25 in absolute value.
    pub fn number(&mut self, models: &mut NumberModels) -> i32 {
        let mut k = 0;
        while k < 24 && self.abit(&mut models[k as usize]) {
            k += 1;
        }
        let r = match k {
            0 => 0,
            1..=16 => self.raw(k),
            _ => {
                let high = self.raw(k - 16);
                (high << 16) | self.raw(16)
            }
        };
        let v = ((1 << k) + r - 1) as i32;
        if v != 0 && self.abit(&mut models[25]) {
            -v
        } else {
            v
        }
    }
}
