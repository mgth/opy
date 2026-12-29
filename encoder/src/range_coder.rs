// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright 2026 The OPY format authors

//! Binary arithmetic coder (section 5.1).
//!
//! The entropy-coded part of the format is written once, for both directions,
//! over the [`Coder`] trait: the encoder is given the values and returns them,
//! the decoder ignores the values it is given and returns those it reads.

/// One direction of the binary coder.
pub trait Coder {
    /// True when values come from the stream.
    const DECODING: bool;

    /// Codes one bit; `one` / 65536 is the probability that it is set.
    fn bit(&mut self, one: u32, bit: bool) -> bool;

    /// Codes `count` bits (1 to 16) without a model.
    fn raw(&mut self, count: u32, value: u32) -> u32;
}

const RENORMALISE_BELOW: u32 = 1 << 24;

/// Writes the bytes that [`RangeDecoder`] reads.
pub struct RangeEncoder {
    /// Low end of the interval; bit 32 is a carry not yet passed on.
    low: u64,
    range: u32,
    /// Last byte held back, because a carry may still change it.
    held: u8,
    /// Number of bytes held back: `held`, then as many 0xFF as needed.
    held_count: u64,
    out: Vec<u8>,
}

impl RangeEncoder {
    pub fn new() -> Self {
        RangeEncoder {
            low: 0,
            range: u32::MAX,
            held: 0,
            held_count: 1,
            out: vec![],
        }
    }

    /// Moves the top byte of `low` out, resolving carries.
    fn shift(&mut self) {
        let carry = (self.low >> 32) as u8;
        if self.low < 0xFF00_0000 || carry != 0 {
            let mut byte = self.held;
            while self.held_count > 0 {
                self.out.push(byte.wrapping_add(carry));
                byte = 0xFF;
                self.held_count -= 1;
            }
            self.held = (self.low >> 24) as u8;
        }
        self.held_count += 1;
        self.low = (self.low & 0x00FF_FFFF) << 8;
    }

    #[inline]
    fn renormalise(&mut self) {
        while self.range < RENORMALISE_BELOW {
            self.range <<= 8;
            self.shift();
        }
    }

    /// The coded bytes. Trailing zero bytes are dropped: the decoder reads
    /// zeros past the end.
    pub fn finish(mut self) -> Vec<u8> {
        for _ in 0..5 {
            self.shift();
        }
        // The first byte held back was a place for a carry that cannot happen.
        self.out.remove(0);
        while self.out.last() == Some(&0) {
            self.out.pop();
        }
        self.out
    }
}

impl Default for RangeEncoder {
    fn default() -> Self {
        Self::new()
    }
}

impl Coder for RangeEncoder {
    const DECODING: bool = false;

    #[inline]
    fn bit(&mut self, one: u32, bit: bool) -> bool {
        let split = (self.range >> 16) * one;
        if bit {
            self.range = split;
        } else {
            self.low += u64::from(split);
            self.range -= split;
        }
        self.renormalise();
        bit
    }

    #[inline]
    fn raw(&mut self, count: u32, value: u32) -> u32 {
        self.range >>= count;
        self.low += u64::from(value) * u64::from(self.range);
        self.renormalise();
        value
    }
}

/// The decoder of section 5.1.
pub struct RangeDecoder<'a> {
    /// The 32 bits compared with the range, then `ahead` bits read in advance.
    code: u64,
    range: u32,
    ahead: u32,
    data: &'a [u8],
}

impl<'a> RangeDecoder<'a> {
    pub fn new(data: &'a [u8]) -> Self {
        let mut decoder = RangeDecoder {
            code: 0,
            range: u32::MAX,
            ahead: 32,
            data,
        };
        for shift in [48, 32, 16, 0] {
            decoder.code |= u64::from(decoder.next_pair()) << shift;
        }
        decoder
    }

    /// The next two bytes, zeros past the end.
    #[inline(always)]
    fn next_pair(&mut self) -> u16 {
        if let Some((pair, rest)) = self.data.split_first_chunk() {
            self.data = rest;
            return u16::from_be_bytes(*pair);
        }
        let last = self.data.first().copied().unwrap_or(0);
        self.data = &[];
        u16::from(last) << 8
    }

    #[inline(always)]
    fn renormalise(&mut self) {
        // Whole bytes; two at most, as the range is above 2^8 here.
        let bits = self.range.leading_zeros() & 24;
        self.range <<= bits;
        self.code <<= bits;
        self.ahead -= bits;
        if self.ahead < 16 {
            self.code |= u64::from(self.next_pair()) << (16 - self.ahead);
            self.ahead += 16;
        }
    }
}

impl Coder for RangeDecoder<'_> {
    const DECODING: bool = true;

    #[inline]
    fn bit(&mut self, one: u32, _: bool) -> bool {
        let split = (self.range >> 16) * one;
        let bit = (self.code >> 32) < u64::from(split);
        if bit {
            self.range = split;
        } else {
            self.code -= u64::from(split) << 32;
            self.range -= split;
        }
        self.renormalise();
        bit
    }

    #[inline]
    fn raw(&mut self, count: u32, _: u32) -> u32 {
        self.range >>= count;
        let code = (self.code >> 32) as u32;
        let value = (code / self.range).min((1 << count) - 1);
        self.code -= u64::from(value * self.range) << 32;
        self.renormalise();
        value
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn long_carries_come_back() {
        // Very likely zeros push `low` against the top of its range.
        let bits: Vec<bool> = (0..20_000).map(|i| i % 1009 == 0).collect();
        let mut encoder = RangeEncoder::new();
        for (i, &bit) in bits.iter().enumerate() {
            encoder.bit(if i % 3 == 0 { 48 } else { 65_488 }, bit);
            encoder.raw(
                1 + i as u32 % 16,
                i as u32 & ((1 << (1 + i as u32 % 16)) - 1),
            );
        }
        let data = encoder.finish();
        let mut decoder = RangeDecoder::new(&data);
        for (i, &bit) in bits.iter().enumerate() {
            assert_eq!(
                decoder.bit(if i % 3 == 0 { 48 } else { 65_488 }, false),
                bit
            );
            let count = 1 + i as u32 % 16;
            assert_eq!(decoder.raw(count, 0), i as u32 & ((1 << count) - 1));
        }
    }
}
