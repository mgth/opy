// SPDX-License-Identifier: Apache-2.0
// Copyright 2026 The OPY format authors

//! Section 5.7: the residuals, read apart from the prediction.

use crate::binary::BinaryDecoder;
use crate::models::{Model, NumberModels};
use crate::tables::{FIRST, SCALE, SHAPE, SLOT_BITS, STARTS, SYMBOLS};

/// Smallest and largest sample.
const LOWEST: i64 = -(1 << 23);
const HIGHEST: i64 = (1 << 23) - 1;

/// From this scale on, a value is a distance and a sign.
const FIRST_SIGNED: u32 = 10;
const SCALES: i32 = 100;
const ESCAPE: usize = SYMBOLS - 1;
/// Longest value behind an escape, in bits.
const LONGEST: u32 = 26;

/// A coded value that gives no sample of 24 bits.
#[derive(Debug)]
pub(crate) struct InvalidResidual;

/// What a piece states.
#[derive(Clone, Copy)]
pub(crate) struct Law {
    scale: u8,
    shape: u8,
}

impl Law {
    fn table(self) -> usize {
        let scale = u32::from(self.scale);
        let class = if scale < 24 { scale } else { 24 + (scale - FIRST_SIGNED) % 4 };
        class as usize * 3 + usize::from(self.shape)
    }
}

/// The models of the laws, reset at the start of the unit.
pub(crate) struct Laws {
    scale: NumberModels,
    shape: [[Model; 2]; 3],
    before: Law,
}

impl Laws {
    pub fn new() -> Self {
        let shape = |i: usize| Model::starting_at(SHAPE[i]);
        Laws {
            scale: SCALE.map(Model::starting_at),
            shape: [0, 2, 4].map(|i| [shape(i), shape(i + 1)]),
            before: Law { scale: 30, shape: 0 },
        }
    }

    pub fn read(&mut self, input: &mut BinaryDecoder) -> Result<Law, InvalidResidual> {
        let scale = i32::from(self.before.scale) + input.number(&mut self.scale);
        if !(0..SCALES).contains(&scale) {
            return Err(InvalidResidual);
        }
        let models = &mut self.shape[usize::from(self.before.shape)];
        let mut shape = 0;
        while shape < 2 && input.abit(&mut models[usize::from(shape)]) {
            shape += 1;
        }
        self.before = Law { scale: scale as u8, shape };
        Ok(self.before)
    }
}

/// The second part of an AUDIO block.
pub(crate) struct Residuals<'a> {
    data: &'a [u8],
    states: [u32; 2],
    /// Which state is next.
    turn: usize,
    /// Next word, in bytes from the start.
    word: usize,
    /// Plain bits read, from the end.
    plain: usize,
}

impl<'a> Residuals<'a> {
    pub fn new(data: &'a [u8]) -> Self {
        let mut residuals = Residuals { data, states: [0; 2], turn: 0, word: 0, plain: 0 };
        for i in 0..2 {
            let low = residuals.next_word();
            residuals.states[i] = residuals.next_word() << 16 | low;
        }
        residuals
    }

    /// Zero past the end of the data.
    fn next_word(&mut self) -> u32 {
        let word = match self.data.get(self.word..self.word + 2) {
            Some(bytes) => u16::from_le_bytes([bytes[0], bytes[1]]).into(),
            None => self.data.get(self.word).copied().unwrap_or(0).into(),
        };
        self.word += 2;
        word
    }

    /// The next plain bits, 57 at least, the first one lowest. Zero past the start
    /// of the data.
    fn plain(&self) -> u64 {
        let end = self.data.len().saturating_sub(self.plain / 8);
        let mut bytes = [0; 8];
        match end.checked_sub(8) {
            Some(start) => bytes.copy_from_slice(&self.data[start..end]),
            None => bytes[8 - end..].copy_from_slice(&self.data[..end]),
        }
        u64::from_be_bytes(bytes) >> (self.plain % 8)
    }

    /// The values of a piece: distances from the prediction in steps, positive on the
    /// side to which it leans.
    pub fn read(&mut self, law: Law, values: &mut [i32]) -> Result<(), InvalidResidual> {
        let mut done = 0;
        while done < values.len() {
            done += if u32::from(law.scale) >= FIRST_SIGNED {
                self.pairs::<true>(law, &mut values[done..])
            } else {
                self.pairs::<false>(law, &mut values[done..])
            };
            // What stopped the pairs, or a last value alone.
            for value in values[done..].iter_mut().take(2) {
                *value = self.value(law)?;
                done += 1;
            }
        }
        Ok(())
    }

    /// Reads values two by two, one from each state, up to an escape or to an end of the
    /// data. The rest is left to `value`. Returns how many were read.
    fn pairs<const SIGNED: bool>(&mut self, law: Law, values: &mut [i32]) -> usize {
        let table = law.table();
        let low = u32::from(law.scale).saturating_sub(FIRST_SIGNED) >> 2;
        let mut states = [self.states[self.turn], self.states[self.turn ^ 1]];
        let (mut word, mut plain) = (self.word, self.plain);
        let mut done = 0;
        for pair in values.chunks_exact_mut(2) {
            let next = states.map(|state| step(table, state));
            let symbols = next.map(|(symbol, _)| symbol);
            if symbols[0].max(symbols[1]) == ESCAPE as u32 {
                break;
            }
            // Two words at most.
            let Some(&[w0, w1, w2, w3]) = self.data.get(word..word + 4) else { break };
            let mut words = u32::from_le_bytes([w0, w1, w2, w3]);
            if SIGNED {
                // At most 2 x 23 bits.
                let end = self.data.len().wrapping_sub(plain / 8);
                let Some(bytes) = self.data.get(end.wrapping_sub(8)..end) else { break };
                let mut eight = [0; 8];
                eight.copy_from_slice(bytes);
                let mut bits = u64::from_be_bytes(eight) >> (plain % 8);
                for (value, symbol) in pair.iter_mut().zip(symbols) {
                    // Below 2^28: `sample` refuses what is too large.
                    let size = symbol << low | bits as u32 & ((1 << low) - 1);
                    bits >>= low;
                    let some = u32::from(size != 0);
                    let negative = bits as u32 & some;
                    bits >>= some;
                    plain += (low + some) as usize;
                    *value = with_sign(size, negative);
                }
            } else {
                for (value, symbol) in pair.iter_mut().zip(symbols) {
                    *value = with_sign((symbol + 1) >> 1, symbol & 1 ^ 1);
                }
            }
            for (state, (_, next)) in states.iter_mut().zip(next) {
                let short = next < 1 << 16;
                *state = if short { next << 16 | words & 0xFFFF } else { next };
                words >>= 16 * u32::from(short);
                word += 2 * usize::from(short);
            }
            done += 2;
        }
        self.states[self.turn] = states[0];
        self.states[self.turn ^ 1] = states[1];
        (self.word, self.plain) = (word, plain);
        done
    }

    /// Reads one value, whatever comes.
    fn value(&mut self, law: Law) -> Result<i32, InvalidResidual> {
        let (symbol, mut state) = step(law.table(), self.states[self.turn]);
        if state < 1 << 16 {
            state = state << 16 | self.next_word();
        }
        self.states[self.turn] = state;
        self.turn ^= 1;

        let mut top = symbol;
        if symbol == ESCAPE as u32 {
            let bits = self.plain();
            let count = (bits & 31) as u32;
            if count > LONGEST {
                return Err(InvalidResidual);
            }
            top = (bits >> 5) as u32 & ((1 << count) - 1);
            self.plain += 5 + count as usize;
        }
        if u32::from(law.scale) < FIRST_SIGNED {
            return Ok(with_sign((top + 1) >> 1, top & 1 ^ 1));
        }
        let low = (u32::from(law.scale) - FIRST_SIGNED) >> 2;
        let bits = self.plain();
        // A size of 2^26 gives no sample of 24 bits, nor does a larger one.
        let size = u64::from(top) << low | bits & ((1 << low) - 1);
        let size = size.min(1 << LONGEST) as u32;
        let some = u32::from(size != 0);
        self.plain += (low + some) as usize;
        Ok(with_sign(size, (bits >> low) as u32 & some))
    }
}

/// The symbol that a state holds, and the state after it, before a word is added.
#[inline(always)]
fn step(table: usize, state: u32) -> (u32, u32) {
    let (starts, first) = (&STARTS[table], &FIRST[table]);
    let slot = state & ((1 << SLOT_BITS) - 1);
    // The remainders change nothing: they spare the checks of the bounds.
    let mut symbol = usize::from(first[(slot >> 4) as usize]) % SYMBOLS;
    while u32::from(starts[symbol + 1]) <= slot {
        symbol = (symbol + 1) % SYMBOLS;
    }
    let start = u32::from(starts[symbol]);
    let frequency = u32::from(starts[symbol + 1]) - start;
    // At most 2^12 x (2^20 - 1) + 2^12 - 1.
    (symbol as u32, frequency * (state >> SLOT_BITS) + slot - start)
}

/// The opposite of `size` if `negative` is 1. No branch: signs cannot be foreseen.
#[inline(always)]
fn with_sign(size: u32, negative: u32) -> i32 {
    let mask = -(negative as i32);
    (size as i32 ^ mask) - mask
}

/// The sample predicted by `p` (24 bits), with `s` low bits at zero.
pub(crate) fn sample(value: i32, p: i64, s: u32) -> Result<i64, InvalidResidual> {
    let pq = (p + ((1 << s) >> 1)) >> s;
    let down = p < pq << s;
    let x = (pq + i64::from(if down { -value } else { value })) << s;
    if (LOWEST..=HIGHEST).contains(&x) {
        Ok(x)
    } else {
        Err(InvalidResidual)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// On any bytes, under every law, from either state.
    #[test]
    fn pairs_are_what_one_by_one_gives() {
        let mut random = 1u32;
        let mut bytes = [0; 400];
        for case in 0..6000 {
            let data = &mut bytes[..case % 400];
            data.fill_with(|| {
                random = random.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
                (random >> 24) as u8
            });
            let law = Law { scale: (case % 100) as u8, shape: (case % 3) as u8 };
            let (mut fast, mut slow) = (Residuals::new(data), Residuals::new(data));
            'lengths: for length in [161, 3, 160, 1, 0, 2] {
                let (mut a, mut b) = ([0; 161], [0; 161]);
                let read = fast.read(law, &mut a[..length]);
                for value in &mut b[..length] {
                    match slow.value(law) {
                        Ok(v) => *value = v,
                        Err(InvalidResidual) => {
                            assert!(read.is_err());
                            break 'lengths;
                        }
                    }
                }
                assert!(read.is_ok());
                // Sizes that no sample has may differ.
                let limit = |v: i32| v.clamp(-(1 << LONGEST), 1 << LONGEST);
                assert!(a.iter().zip(&b).all(|(&a, &b)| limit(a) == limit(b)));
                assert_eq!((fast.states, fast.turn), (slow.states, slow.turn));
                assert_eq!((fast.word, fast.plain), (slow.word, slow.plain));
            }
        }
    }
}
