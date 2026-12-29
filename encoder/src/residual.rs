// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright 2026 The OPY format authors

//! The differences between the samples and their prediction (section 5.7).
//!
//! They are coded apart from the prediction: the values that a sample may take
//! are numbered by their distance from it, and that number is written. Reading
//! the numbers needs no prediction. Each piece of 160 samples states the scale
//! and the shape of its numbers, which select one of the fixed tables.

use crate::block::StreamError;
use crate::model::{Model, NumberModels};
use crate::range_coder::Coder;
use crate::tables::{tables, Tables, FREQUENCY_BITS, SYMBOLS};

/// Scales, in quarters of an octave.
pub const SCALES: i32 = 100;
pub const SHAPES: usize = 3;
/// Below this scale the number of a value is written; from it on, its distance
/// and a sign.
const FIRST_SIGNED: i32 = 10;
const ESCAPE: usize = SYMBOLS - 1;
/// Longest value behind an escape, in bits.
const LONGEST: u32 = 26;
/// The scale before the first one.
const FIRST_SCALE: i32 = 30;
/// Lower bound of a state of the coder between two symbols.
const LOWEST: u32 = 1 << 16;

/// What a piece states.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Law {
    pub scale: u8,
    pub shape: u8,
}

impl Law {
    /// Low bits that are written as they are.
    #[inline]
    fn low_bits(self) -> u32 {
        ((i32::from(self.scale) - FIRST_SIGNED) >> 2).max(0) as u32
    }

    #[inline]
    fn is_signed(self) -> bool {
        i32::from(self.scale) >= FIRST_SIGNED
    }

    /// The table in use. Large scales differ by their low bits only.
    #[inline]
    pub fn table(self) -> usize {
        let scale = i32::from(self.scale);
        let class = if scale < 24 {
            scale
        } else {
            24 + (scale - FIRST_SIGNED) % 4
        };
        class as usize * SHAPES + usize::from(self.shape)
    }
}

/// Models of the laws of an element in a unit.
pub struct LawModels {
    scale: NumberModels,
    shape: [[Model; 2]; SHAPES],
    before: Law,
}

impl LawModels {
    pub fn new() -> Self {
        let tables = tables();
        let start = |i: usize| Model::starting_at(tables.shape[i]);
        LawModels {
            scale: NumberModels::starting_at(&tables.scale),
            shape: [0, 2, 4].map(|i| [start(i), start(i + 1)]),
            before: Law {
                scale: FIRST_SCALE as u8,
                shape: 0,
            },
        }
    }

    pub fn code<C: Coder>(&mut self, coder: &mut C, law: Law) -> Result<Law, StreamError> {
        let before = i32::from(self.before.scale);
        let scale = before + self.scale.code(coder, i32::from(law.scale) - before);
        if !(0..SCALES).contains(&scale) {
            return Err(StreamError::Invalid("impossible scale"));
        }
        let models = &mut self.shape[usize::from(self.before.shape)];
        let mut shape = u8::from(models[0].code(coder, law.shape > 0));
        if shape == 1 {
            shape += u8::from(models[1].code(coder, law.shape > 1));
        }
        self.before = Law {
            scale: scale as u8,
            shape,
        };
        Ok(self.before)
    }
}

impl Default for LawModels {
    fn default() -> Self {
        Self::new()
    }
}

/// The nearest multiple of 2^`step`, in steps, and whether the prediction is
/// below it.
#[inline]
fn nearest(prediction: i32, step: u32) -> (i32, bool) {
    let half = (1 << step) >> 1;
    let nearest = (prediction + half) >> step;
    (nearest, prediction < nearest << step)
}

/// The distance of `sample` from the nearest value to its prediction, in steps,
/// signed: positive on the side to which the prediction leans.
#[inline]
pub fn leaning(sample: i32, prediction: i32, step: u32) -> i32 {
    let (nearest, down) = nearest(prediction, step);
    let distance = (sample >> step) - nearest;
    if down {
        -distance
    } else {
        distance
    }
}

/// The sample that [`leaning`] comes from.
#[inline]
pub fn sample(leaning: i32, prediction: i32, step: u32) -> Result<i32, StreamError> {
    let (nearest, down) = nearest(prediction, step);
    let distance = if down { -leaning } else { leaning };
    let sample = (i64::from(nearest) + i64::from(distance)) << step;
    if !(-(1 << 23)..1 << 23).contains(&sample) {
        return Err(StreamError::Invalid("sample out of range"));
    }
    Ok(sample as i32)
}

/// The number of a value: 0, 1 for 1, 2 for -1, 3 for 2...
#[inline]
fn number(leaning: i32) -> u32 {
    2 * leaning.unsigned_abs() - u32::from(leaning > 0)
}

/// What the tables see of a value: the symbol, or what stands behind an escape.
#[inline]
fn top(leaning: i32, law: Law) -> u32 {
    if law.is_signed() {
        leaning.unsigned_abs() >> law.low_bits()
    } else {
        number(leaning)
    }
}

/// Length of the values of a piece under a law, in 1/256 bit.
fn length(tables: &Tables, values: &[i32], law: Law) -> u64 {
    let lengths = &tables.lengths[law.table()];
    let signed = u64::from(law.is_signed());
    let mut bits = 0;
    let mut total = 0;
    for &value in values {
        let top = top(value, law);
        let symbol = (top as usize).min(ESCAPE);
        bits += signed * u64::from(value != 0);
        if symbol < ESCAPE && lengths[symbol] < u16::MAX {
            total += u64::from(lengths[symbol]);
        } else {
            total += u64::from(lengths[ESCAPE]);
            bits += u64::from(5 + bit_length(top));
        }
    }
    total + 256 * (bits + values.len() as u64 * u64::from(law.low_bits()))
}

fn bit_length(value: u32) -> u32 {
    32 - value.leading_zeros()
}

/// The scale whose laws suit a mean distance, given in 1/64.
fn scale_of(mean: u64) -> i32 {
    let mean = mean.max(1);
    let exponent = mean.ilog2() as i32;
    let quarter = if exponent >= 2 {
        (mean >> (exponent - 2)) & 3
    } else {
        0
    };
    (4 * exponent + quarter as i32 - 16).clamp(0, SCALES - 1)
}

/// The scales that [`choose`] tries, around a guess.
const AROUND: std::ops::RangeInclusive<i32> = -2..=2;

/// The law under which the values of a piece, at least one, are the shortest.
///
/// The first guess comes from the mean distance. A few high values among small
/// ones pull it up: where the mean without the highest eighth is far below, the
/// scales around that one are tried too.
pub fn choose(values: &[i32], before: Law) -> Law {
    let tables = tables();
    let count = values.len() as u64;
    let sum: u64 = values.iter().map(|v| u64::from(v.unsigned_abs())).sum();
    let guess = scale_of(sum * 64 / count);

    let mut sizes = [0; 160];
    let sizes = &mut sizes[..values.len()];
    for (size, value) in sizes.iter_mut().zip(values) {
        *size = value.unsigned_abs();
    }
    let kept = values.len() - values.len() / 8;
    let (low, middle, _) = sizes.select_nth_unstable(kept - 1);
    let low: u64 = low.iter().map(|&v| u64::from(v)).sum::<u64>() + u64::from(*middle);
    let second = scale_of(low * 64 / kept as u64);

    let first_scales = AROUND.map(|d| guess + d);
    let others = AROUND
        .map(|d| second + d)
        .filter(|&s| second < guess - 5 && s < guess - 2);
    let mut best = (u64::MAX, Law::default());
    for scale in first_scales
        .chain(others)
        .filter(|s| (0..SCALES).contains(s))
    {
        let change = (scale - i32::from(before.scale)).unsigned_abs() + 1;
        for shape in 0..SHAPES as u8 {
            let law = Law {
                scale: scale as u8,
                shape,
            };
            // About what the law costs: a little for each doubling of the change.
            let side = 256 * u64::from(2 * change.ilog2() + 2 * u32::from(shape != before.shape));
            let cost = length(tables, values, law) + side;
            if cost < best.0 {
                best = (cost, law);
            }
        }
    }
    best.1
}

pub const START: Law = Law {
    scale: FIRST_SCALE as u8,
    shape: 0,
};

/// Bits written one after the other, the lowest first.
#[derive(Default)]
struct BitWriter {
    out: Vec<u8>,
    held: u64,
    count: u32,
}

impl BitWriter {
    /// At most 32 bits.
    #[inline]
    fn put(&mut self, value: u32, count: u32) {
        self.held |= u64::from(value) << self.count;
        self.count += count;
        while self.count >= 8 {
            self.out.push(self.held as u8);
            self.held >>= 8;
            self.count -= 8;
        }
    }

    fn finish(mut self) -> Vec<u8> {
        if self.count > 0 {
            self.out.push(self.held as u8);
        }
        self.out
    }
}

/// Codes the values, given in pieces with their laws: two states, the words of
/// the symbols, then the plain bits from the last byte backwards.
pub fn encode<'a>(pieces: impl Iterator<Item = (Law, &'a [i32])>) -> Vec<u8> {
    let tables = tables();
    let mut plain = BitWriter::default();
    let mut symbols: Vec<(u16, u16)> = vec![];
    for (law, values) in pieces {
        let table = law.table();
        let low = law.low_bits();
        for &value in values {
            let top = top(value, law);
            let mut symbol = (top as usize).min(ESCAPE);
            if symbol == ESCAPE || tables.frequencies[table][symbol] == 0 {
                symbol = ESCAPE;
                let count = bit_length(top);
                plain.put(count, 5);
                plain.put(top, count);
            }
            if law.is_signed() {
                plain.put(value.unsigned_abs() & ((1 << low) - 1), low);
                if value != 0 {
                    plain.put(u32::from(value < 0), 1);
                }
            }
            symbols.push((
                tables.starts[table][symbol],
                tables.frequencies[table][symbol],
            ));
        }
    }

    // The decoder reads what is written last first.
    let mut states = [LOWEST; 2];
    let mut words: Vec<u16> = Vec::with_capacity(symbols.len() / 2);
    for (i, &(start, frequency)) in symbols.iter().enumerate().rev() {
        let state = &mut states[i & 1];
        let (start, frequency) = (u32::from(start), u32::from(frequency));
        if u64::from(*state) >= u64::from(frequency) << (32 - FREQUENCY_BITS) {
            words.push(*state as u16);
            *state >>= 16;
        }
        *state = ((*state / frequency) << FREQUENCY_BITS) + *state % frequency + start;
    }
    let mut out = Vec::with_capacity(8 + 2 * words.len() + plain.out.len() + 1);
    for state in states {
        out.extend(state.to_le_bytes());
    }
    for word in words.iter().rev() {
        out.extend(word.to_le_bytes());
    }
    out.extend(plain.finish().iter().rev());
    out
}

/// The table of a law, as a reader needs it.
struct Table<'a> {
    starts: &'a [u16; SYMBOLS + 1],
    first: &'a [u8; 256],
}

impl<'a> Table<'a> {
    fn of(tables: &'a Tables, law: Law) -> Self {
        Table {
            starts: &tables.starts[law.table()],
            first: &tables.first[law.table()],
        }
    }

    /// The symbol that a state holds, and the state after it, to which a word is
    /// added if it is below [`LOWEST`].
    #[inline(always)]
    fn step(&self, state: u32) -> (u32, u32) {
        let slot = state & ((1 << FREQUENCY_BITS) - 1);
        // The remainders change nothing: they spare the checks of the bounds.
        let mut symbol = usize::from(self.first[(slot >> 4) as usize]) % SYMBOLS;
        while u32::from(self.starts[symbol + 1]) <= slot {
            symbol = (symbol + 1) % SYMBOLS;
        }
        let start = u32::from(self.starts[symbol]);
        let frequency = u32::from(self.starts[symbol + 1]) - start;
        // Below 2^32: the frequency is 2^12 at most.
        let state = frequency * (state >> FREQUENCY_BITS) + slot - start;
        (symbol as u32, state)
    }
}

/// Reads what [`encode`] wrote.
pub struct Reader<'a> {
    tables: &'static Tables,
    data: &'a [u8],
    states: [u32; 2],
    /// Next word, in bytes from the start.
    word: usize,
    /// Plain bits read, from the end.
    plain: usize,
}

impl<'a> Reader<'a> {
    pub fn new(data: &'a [u8]) -> Self {
        let byte = |i: usize| data.get(i).copied().unwrap_or(0);
        let state = |i: usize| u32::from_le_bytes([byte(i), byte(i + 1), byte(i + 2), byte(i + 3)]);
        Reader {
            tables: tables(),
            data,
            states: [state(0), state(4)],
            word: 8,
            plain: 0,
        }
    }

    /// Zero past the end of the data.
    #[inline]
    fn next_word(&mut self) -> u32 {
        let word = match self.data.get(self.word..self.word + 2) {
            Some(bytes) => u16::from_le_bytes([bytes[0], bytes[1]]),
            None => self.data.get(self.word).copied().unwrap_or(0).into(),
        };
        self.word += 2;
        word.into()
    }

    /// The next plain bits, 57 at least, zero past the start of the data.
    #[inline]
    fn peek(&self) -> u64 {
        let end = self.data.len().saturating_sub(self.plain / 8);
        let bits = match end.checked_sub(8) {
            Some(start) => u64::from_be_bytes(self.data[start..end].try_into().expect("8 bytes")),
            None => (self.data[..end].iter().rev().enumerate())
                .fold(0, |bits, (i, &byte)| bits | u64::from(byte) << (8 * i)),
        };
        bits >> (self.plain % 8)
    }

    /// The values of one piece. `odd` says which state is next.
    pub fn read(&mut self, law: Law, odd: &mut bool, out: &mut [i32]) -> Result<(), StreamError> {
        let mut out = out;
        while !out.is_empty() {
            let done = if law.is_signed() {
                self.read_pairs::<true>(law, *odd, out)
            } else {
                self.read_pairs::<false>(law, *odd, out)
            };
            let one_by_one = (done + 2).min(out.len());
            self.read_slowly(law, odd, &mut out[done..one_by_one])?;
            out = &mut out[one_by_one..];
        }
        Ok(())
    }

    /// Reads values two by two, one from each state, as long as nothing rare comes:
    /// an escape, or one of the ends of the data. Returns how many were read.
    #[inline]
    fn read_pairs<const SIGNED: bool>(&mut self, law: Law, odd: bool, out: &mut [i32]) -> usize {
        let table = Table::of(self.tables, law);
        let low = law.low_bits();
        let mask = (1u64 << low) - 1;
        let data = self.data;
        let [mut a, mut b] = self.states;
        if odd {
            (a, b) = (b, a);
        }
        let (mut word, mut plain) = (self.word, self.plain);
        let mut done = 0;
        for pair in out.as_chunks_mut::<2>().0 {
            let Some(words) = data.get(word..word + 4) else {
                break;
            };
            let mut words = u32::from_le_bytes(words.try_into().expect("4 bytes"));
            let (symbol_a, next_a) = table.step(a);
            let (symbol_b, next_b) = table.step(b);
            if symbol_a.max(symbol_b) == ESCAPE as u32 {
                break;
            }
            if SIGNED {
                let end = data.len().wrapping_sub(plain / 8);
                let Some(bytes) = data.get(end.wrapping_sub(8)..end) else {
                    break;
                };
                let mut bits =
                    u64::from_be_bytes(bytes.try_into().expect("8 bytes")) >> (plain % 8);
                // At most 2 x 23 bits.
                for (value, symbol) in pair.iter_mut().zip([symbol_a, symbol_b]) {
                    let size = (symbol << low | (bits & mask) as u32) as i32;
                    bits >>= low;
                    let some = u32::from(size != 0);
                    let sign = -((bits as u32 & some) as i32);
                    bits >>= some;
                    *value = (size ^ sign) - sign;
                    plain += (low + some) as usize;
                }
            } else {
                for (value, symbol) in pair.iter_mut().zip([symbol_a, symbol_b]) {
                    let size = ((symbol + 1) >> 1) as i32;
                    let sign = (symbol & 1) as i32 - 1;
                    *value = (size ^ sign) - sign;
                }
            }
            for (state, next) in [(&mut a, next_a), (&mut b, next_b)] {
                let short = next < LOWEST;
                *state = if short {
                    next << 16 | words & 0xFFFF
                } else {
                    next
                };
                words >>= 16 * u32::from(short);
                word += 2 * usize::from(short);
            }
            done += 2;
        }
        self.states = if odd { [b, a] } else { [a, b] };
        (self.word, self.plain) = (word, plain);
        done
    }

    /// Reads values one by one, whatever comes.
    fn read_slowly(
        &mut self,
        law: Law,
        odd: &mut bool,
        out: &mut [i32],
    ) -> Result<(), StreamError> {
        let table = Table::of(self.tables, law);
        let low = law.low_bits();
        let signed = law.is_signed();
        for value in out {
            let (symbol, mut state) = table.step(self.states[usize::from(*odd)]);
            if state < LOWEST {
                state = state << 16 | self.next_word();
            }
            self.states[usize::from(*odd)] = state;
            *odd = !*odd;

            let mut top = symbol;
            if signed || symbol == ESCAPE as u32 {
                let mut bits = self.peek();
                let mut used = 0;
                if symbol == ESCAPE as u32 {
                    let count = (bits & 31) as u32;
                    if count > LONGEST {
                        return Err(StreamError::Invalid("escape too long"));
                    }
                    top = (bits >> 5) as u32 & ((1 << count) - 1);
                    bits >>= 5 + count;
                    used = 5 + count;
                }
                if signed {
                    // `top` may have 26 bits and `low` 22 in damaged data.
                    let size = u64::from(top) << low | bits & ((1 << low) - 1);
                    let size = size.min(1 << LONGEST) as i32;
                    let negative = size != 0 && bits >> low & 1 == 1;
                    used += low + u32::from(size != 0);
                    *value = if negative { -size } else { size };
                }
                self.plain += used as usize;
            }
            if !signed {
                let size = top.div_ceil(2) as i32;
                *value = if top % 2 == 1 { size } else { -size };
            }
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn samples_come_back_from_their_leaning() {
        for step in [0, 1, 4, 9] {
            for prediction in [-70_000, -513, -256, -1, 0, 1, 7, 8, 255, 256, 257, 90_001] {
                let mut numbers: Vec<_> = (-6..=6)
                    .map(|i| ((prediction >> step) + i) << step)
                    .map(|x| {
                        let leaning = leaning(x, prediction, step);
                        assert_eq!(sample(leaning, prediction, step), Ok(x));
                        (number(leaning), (x - prediction).unsigned_abs())
                    })
                    .collect();
                // The number grows with the distance.
                numbers.sort_unstable();
                assert!(numbers[..10].windows(2).all(|w| w[0].1 <= w[1].1));
            }
        }
    }

    #[test]
    fn values_come_back_under_every_law() {
        let values: Vec<i32> = (0..160)
            .map(|i: i32| {
                let size = 1 << (i % 25);
                match i % 4 {
                    0 => 0,
                    1 => size,
                    2 => -size,
                    _ => i % 7 - 3,
                }
            })
            .collect();
        for scale in 0..SCALES as u8 {
            for shape in 0..SHAPES as u8 {
                let law = Law { scale, shape };
                let data = encode([(law, &values[..]), (law, &values[..33])].into_iter());
                let mut reader = Reader::new(&data);
                let (mut odd, mut out) = (false, vec![0; 160]);
                reader.read(law, &mut odd, &mut out).unwrap();
                assert_eq!(out, values);
                reader.read(law, &mut odd, &mut out[..33]).unwrap();
                assert_eq!(out[..33], values[..33]);
                assert_eq!(reader.states, [LOWEST; 2]);
            }
        }
    }

    /// On any bytes, under every law, from either state.
    #[test]
    fn pairs_are_what_one_by_one_gives() {
        let mut random = 1u32;
        let mut byte = || {
            random = random.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
            (random >> 24) as u8
        };
        for case in 0..6000 {
            let data: Vec<u8> = (0..case % 400).map(|_| byte()).collect();
            let law = Law {
                scale: (case % 100) as u8,
                shape: (case % 3) as u8,
            };
            let (mut fast, mut slow) = (Reader::new(&data), Reader::new(&data));
            let (mut odd, mut odd_slow) = (case % 7 < 3, case % 7 < 3);
            for length in [161, 3, 160, 1, 0, 2] {
                let (mut a, mut b) = (vec![0; length], vec![0; length]);
                let read = fast.read(law, &mut odd, &mut a);
                assert_eq!(read, slow.read_slowly(law, &mut odd_slow, &mut b));
                if read.is_err() {
                    break;
                }
                // Sizes that no sample has may differ.
                let limit = |v: i32| v.clamp(-(1 << LONGEST), 1 << LONGEST);
                assert!(a.iter().zip(&b).all(|(&a, &b)| limit(a) == limit(b)));
                assert_eq!((odd, fast.states), (odd_slow, slow.states));
                assert_eq!((fast.word, fast.plain), (slow.word, slow.plain));
            }
        }
    }

    #[test]
    fn any_bytes_are_read_without_fault() {
        let mut state = 1u32;
        for length in 0..200 {
            let data: Vec<u8> = (0..length)
                .map(|_| {
                    state = state.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
                    (state >> 24) as u8
                })
                .collect();
            let law = Law {
                scale: (length % 100) as u8,
                shape: (length % 3) as u8,
            };
            let _ = Reader::new(&data).read(law, &mut false, &mut [0; 500]);
        }
    }
}
