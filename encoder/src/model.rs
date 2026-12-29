// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright 2026 The OPY format authors

//! Adaptive models and signed integers (section 5.2).

use crate::range_coder::Coder;

/// Probability of a set bit, as the mean of a fast and a slow estimate: the low
/// and the high half of one number, so that both are updated at once.
#[derive(Clone, Copy, Debug)]
pub struct Model(u32);

impl Model {
    pub const EVEN: Model = Model::starting_at(32_768);

    pub const fn starting_at(probability: u16) -> Model {
        Model((probability as u32) << 16 | probability as u32)
    }

    /// The probability, in 1/65536.
    #[inline(always)]
    pub fn value(self) -> u32 {
        ((self.0 & 0xFFFF) + (self.0 >> 16)) >> 1
    }

    /// Moves the estimates towards the bit, by 1/16 and 1/128 of the distance.
    #[inline(always)]
    pub fn update(&mut self, bit: bool) {
        // Towards ones is towards zeros with all bits inverted.
        let invert = u32::from(bit).wrapping_neg();
        let v = self.0 ^ invert;
        let moved = v - ((v >> 4 & 0x0FFF) | (v >> 7 & 0x01FF_0000));
        self.0 = moved ^ invert;
    }

    /// `abit`: codes a bit with this model, then updates it.
    #[inline]
    pub fn code<C: Coder>(&mut self, coder: &mut C, bit: bool) -> bool {
        let bit = coder.bit(self.value().clamp(48, 65_488), bit);
        self.update(bit);
        bit
    }
}

/// Index of the sign model in a [`NumberModels`].
const SIGN: usize = 25;
const MAX_EXPONENT: u32 = 24;

/// Models of one kind of signed integer: exponent in unary, then sign.
#[derive(Clone)]
pub struct NumberModels([Model; 26]);

impl NumberModels {
    pub fn new() -> Self {
        NumberModels([Model::EVEN; 26])
    }

    pub fn starting_at(probabilities: &[u16; 26]) -> Self {
        NumberModels(probabilities.map(Model::starting_at))
    }

    /// `number`: codes an integer whose size plus one is below 2^25.
    pub fn code<C: Coder>(&mut self, coder: &mut C, value: i32) -> i32 {
        // size + 1 = 2^exponent + mantissa
        let shifted = value.unsigned_abs() + 1;
        let target = shifted.ilog2();
        debug_assert!(C::DECODING || target <= MAX_EXPONENT);
        let mut exponent = 0;
        while exponent < MAX_EXPONENT && self.0[exponent as usize].code(coder, exponent < target) {
            exponent += 1;
        }
        let low_bits = |count: u32| shifted & ((1 << count) - 1);
        let mantissa = if exponent > 16 {
            let high = coder.raw(exponent - 16, low_bits(exponent) >> 16);
            high << 16 | coder.raw(16, low_bits(16))
        } else if exponent > 0 {
            coder.raw(exponent, low_bits(exponent))
        } else {
            0
        };
        let size = ((1 << exponent | mantissa) - 1) as i32;
        if size != 0 && self.0[SIGN].code(coder, value < 0) {
            -size
        } else {
            size
        }
    }
}

impl Default for NumberModels {
    fn default() -> Self {
        Self::new()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::range_coder::{RangeDecoder, RangeEncoder};

    #[test]
    fn both_estimates_move_as_specified() {
        let moved = |v: u16, rate: u32, bit: bool| {
            if bit {
                v + ((65_535 - v) >> rate)
            } else {
                v - (v >> rate)
            }
        };
        for v in 0..=u16::MAX {
            for bit in [false, true] {
                // Any other value for the slow one, to see them mixed up.
                let slow = v.wrapping_mul(40_503).wrapping_add(7);
                let mut model = Model(u32::from(slow) << 16 | u32::from(v));
                model.update(bit);
                assert_eq!(model.0 as u16, moved(v, 4, bit));
                assert_eq!((model.0 >> 16) as u16, moved(slow, 7, bit));
            }
        }
    }

    #[test]
    fn numbers_come_back() {
        let values: Vec<i32> = (0..25)
            .flat_map(|e| [(1 << e) - 1, 1 << e, -(1 << e), 1 - (1 << e)])
            .collect();
        let mut encoder = RangeEncoder::new();
        let mut models = NumberModels::new();
        for &value in &values {
            models.code(&mut encoder, value);
        }
        let data = encoder.finish();
        let mut decoder = RangeDecoder::new(&data);
        let mut models = NumberModels::new();
        for &value in &values {
            assert_eq!(models.code(&mut decoder, 0), value);
        }
    }
}
