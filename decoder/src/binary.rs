// SPDX-License-Identifier: Apache-2.0
// Copyright 2026 The OPY format authors

//! Section 5.1: the binary decoder.

/// `code` may exceed `range` on damaged data. Nothing below depends on their
/// order, and `range` is never zero: it is at least 2^24 between two calls.
pub(crate) struct BinaryDecoder<'a> {
    data: &'a [u8],
    code: u32,
    range: u32,
}

impl<'a> BinaryDecoder<'a> {
    pub fn new(data: &'a [u8]) -> Self {
        let mut decoder = BinaryDecoder { data, code: 0, range: 0xFFFF_FFFF };
        for _ in 0..4 {
            decoder.code = (decoder.code << 8) | decoder.next_byte();
        }
        decoder
    }

    /// Zero past the end of the data.
    fn next_byte(&mut self) -> u32 {
        match self.data.split_first() {
            Some((&byte, rest)) => {
                self.data = rest;
                u32::from(byte)
            }
            None => 0,
        }
    }

    fn renorm(&mut self) {
        while self.range < 1 << 24 {
            self.range <<= 8;
            self.code = (self.code << 8) | self.next_byte();
        }
    }

    /// One bit, `p` / 65536 being the probability of a 1, with 0 < p < 65536.
    pub fn bit(&mut self, p: u32) -> bool {
        debug_assert!(0 < p && p < 65_536);
        let m = (self.range >> 16) * p;
        let bit = self.code < m;
        if bit {
            self.range = m;
        } else {
            self.code -= m;
            self.range -= m;
        }
        self.renorm();
        bit
    }

    /// `n` bits of even probability, 1 <= n <= 16.
    pub fn raw(&mut self, n: u32) -> u32 {
        debug_assert!((1..=16).contains(&n));
        self.range >>= n;
        let v = (self.code / self.range).min((1 << n) - 1);
        self.code -= v * self.range;
        self.renorm();
        v
    }
}
