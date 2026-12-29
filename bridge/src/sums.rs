// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright 2026 The OPY format authors

//! The CRC of any part of what is received, for almost the same price whatever its
//! length. So bytes that look like many blocks, one inside the other, cost no more
//! than what they are.
//!
//! A CRC without its initial and final values is linear: that of `ab` is that of `a`
//! moved on by the length of `b`, plus that of `b`. So two CRCs from the start give
//! that of what is between them.

use std::ops::Range;

/// Bytes from one CRC kept to the next.
pub const STEP: usize = 64;

/// The CRCs of a buffer from its start on.
pub struct Sums {
    /// Goes on with some bytes from a state of the CRC. It must be linear.
    go_on: fn(u32, &[u8]) -> u32,
    /// The state before each byte whose place is a multiple of `STEP`.
    states: Vec<u32>,
    /// What each bit of a state becomes after 1, 2, 4… zeros.
    zeros: Vec<[u32; 32]>,
}

impl Sums {
    pub fn new(go_on: fn(u32, &[u8]) -> u32) -> Self {
        let mut after: [u32; 32] = std::array::from_fn(|bit| go_on(1 << bit, &[0]));
        let mut zeros = Vec::with_capacity(usize::BITS as usize);
        for _ in 0..usize::BITS {
            zeros.push(after);
            after = after.map(|state| through(&after, state));
        }
        Sums { go_on, states: vec![0], zeros }
    }

    /// The buffer is another one.
    pub fn clear(&mut self) {
        self.states.clear();
        self.states.push(0);
    }

    /// The first `count` bytes have left the buffer; a multiple of `STEP`.
    pub fn drain(&mut self, count: usize) {
        debug_assert_eq!(count % STEP, 0);
        match count / STEP {
            gone if gone < self.states.len() => drop(self.states.drain(..gone)),
            // Any state will do for a start.
            _ => self.clear(),
        }
    }

    /// The state after the bytes of `range`, from `initial`.
    pub fn of(&mut self, initial: u32, buffer: &[u8], range: Range<usize>) -> u32 {
        if range.len() <= 2 * STEP {
            crate::framing::worked(range.len());
            return (self.go_on)(initial, &buffer[range]);
        }
        let mut state = self.before(buffer, range.start) ^ initial;
        for (power, after) in self.zeros.iter().enumerate() {
            if range.len() >> power & 1 != 0 {
                state = through(after, state);
            }
        }
        state ^ self.before(buffer, range.end)
    }

    fn before(&mut self, buffer: &[u8], place: usize) -> u32 {
        crate::framing::worked(STEP);
        while self.states.len() <= place / STEP {
            crate::framing::worked(STEP);
            let start = (self.states.len() - 1) * STEP;
            let state = self.states[self.states.len() - 1];
            self.states.push((self.go_on)(state, &buffer[start..start + STEP]));
        }
        let start = place / STEP * STEP;
        (self.go_on)(self.states[place / STEP], &buffer[start..place])
    }
}

fn through(after: &[u32; 32], state: u32) -> u32 {
    after.iter().enumerate().fold(0, |sum, (bit, after)| match state >> bit & 1 {
        0 => sum,
        _ => sum ^ after,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use opy_decoder::{crc16_from, crc32_after};

    #[test]
    fn any_part_has_the_right_sum() {
        let mut buffer: Vec<u8> = (0u32..5000).map(|i| ((i * i) >> 3) as u8).collect();
        let mut sums = Sums::new(|state, bytes| crc16_from(state as u16, bytes).into());
        let mut longer = Sums::new(|state, bytes| !crc32_after(!state, bytes));
        for drained in [0, 0, 192, 1024, 0, 2048] {
            buffer.drain(..drained);
            sums.drain(drained);
            longer.drain(drained);
            for i in 0..400 {
                let start = i * 7919 % buffer.len();
                let end = start + i * 104_729 % (buffer.len() - start + 1);
                let expected = crc16_from(i as u16, &buffer[start..end]);
                assert_eq!(sums.of(i as u32 & 0xFFFF, &buffer, start..end), u32::from(expected));
                let expected = crc32_after(i as u32, &buffer[start..end]);
                assert_eq!(!longer.of(!(i as u32), &buffer, start..end), expected);
            }
        }
        // Nothing was asked of what leaves.
        let mut sums = Sums::new(|state, bytes| crc16_from(state as u16, bytes).into());
        sums.drain(640);
        assert_eq!(sums.of(5, &buffer, 100..900), u32::from(crc16_from(5, &buffer[100..900])));
    }
}
