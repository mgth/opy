// SPDX-License-Identifier: Apache-2.0
// Copyright 2026 The OPY format authors

//! Section 6: finding the bursts.

use crate::burst::{Header, CHECK, HEADER, MAX_PAYLOAD, PREAMBLE, START};

/// A burst found on a carrier.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Burst {
    /// Bytes of the carrier before the burst, since the deframer was created.
    pub start: u64,
    /// The payload, which [`Header::parse`] accepts.
    pub payload: Vec<u8>,
}

/// Finds the bursts of this format in the bytes of a carrier, given in pieces
/// of any size. It holds at most one burst besides the last piece.
///
/// Only intact bursts are given. After a damaged one the search goes on right
/// after its preamble, so that a length that was damaged, or that was cut
/// short, hides nothing of what follows. A carrier made of false preambles
/// would have the same bytes checked thousands of times: past `CREDIT`, a
/// damaged burst is passed over whole.
#[derive(Debug)]
pub struct Deframer {
    buffer: Vec<u8>,
    /// Bytes of `buffer` already done with.
    read: usize,
    /// Bytes of the carrier before `buffer`.
    before: u64,
    /// Bytes that may still be checked in vain. Every byte read gives one back.
    credit: usize,
    /// Bytes checked in vain.
    #[cfg(test)]
    checked: usize,
}

const CREDIT: usize = 4 * MAX_PAYLOAD;

impl Default for Deframer {
    fn default() -> Self {
        Deframer {
            buffer: Vec::new(),
            read: 0,
            before: 0,
            credit: CREDIT,
            #[cfg(test)]
            checked: 0,
        }
    }
}

impl Deframer {
    /// A deframer at the start of a carrier.
    pub fn new() -> Self {
        Self::default()
    }

    /// Takes the next bytes of the carrier.
    pub fn push(&mut self, bytes: &[u8]) {
        self.buffer.drain(..self.read);
        self.before += self.read as u64;
        self.read = 0;
        self.buffer.extend_from_slice(bytes);
    }

    /// Done with `count` more bytes.
    fn pass(&mut self, count: usize) {
        self.read += count;
        self.credit = CREDIT.min(self.credit + count);
    }

    /// The next intact burst, or `None` until more bytes are pushed.
    pub fn next_burst(&mut self) -> Option<Burst> {
        self.find(false)
    }

    /// The same once the carrier has ended: a burst that is cut short there is
    /// given up, and the search goes on right after its preamble. To be called
    /// until it gives `None`.
    pub fn last_burst(&mut self) -> Option<Burst> {
        self.find(true)
    }

    fn find(&mut self, ended: bool) -> Option<Burst> {
        loop {
            let rest = &self.buffer[self.read..];
            let Some(at) = rest.windows(START.len()).position(|bytes| bytes == START) else {
                // The end may be the beginning of a preamble.
                self.pass((rest.len() + 1).saturating_sub(START.len()));
                return None;
            };
            self.pass(at);
            let rest = &self.buffer[self.read..];
            // Before waiting for the length it states, see that it is a burst.
            let Some(header) = rest.get(..PREAMBLE + HEADER) else {
                if ended {
                    self.pass(START.len());
                    continue;
                }
                return None;
            };
            let length = usize::from(u16::from_le_bytes([header[6], header[7]]));
            let slot = Header::fields(&header[PREAMBLE..]).map_or(0, |(_, slot)| slot);
            if length >= HEADER + CHECK && PREAMBLE + length <= slot {
                let Some(payload) = rest.get(PREAMBLE..PREAMBLE + length) else {
                    if ended {
                        self.pass(START.len());
                        continue;
                    }
                    return None;
                };
                if Header::parse(payload).is_some() {
                    let start = self.before + self.read as u64;
                    let payload = payload.to_vec();
                    self.pass(PREAMBLE + length);
                    return Some(Burst { start, payload });
                }
                #[cfg(test)]
                (self.checked += length);
                match self.credit.checked_sub(length) {
                    Some(left) => self.credit = left,
                    None => {
                        self.pass(PREAMBLE + length);
                        continue;
                    }
                }
            }
            self.pass(START.len());
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A carrier of nothing but false preambles has no more than its own bytes
    /// checked, and the credit, however it is pushed.
    #[test]
    fn false_preambles_do_not_pile_up() {
        let mut start = START.to_vec();
        start.extend(15_352u16.to_le_bytes());
        start.extend(b"OPY0");
        start.extend([0, 0, 0xC0, 3, 0x80, 0xBB, 0, 0, 8, 0, 0xFF, 0xFF]);
        let carrier: Vec<u8> = start.iter().copied().cycle().take(4 << 20).collect();
        for chunk in [1000, 1 << 16, carrier.len()] {
            let mut deframer = Deframer::new();
            for piece in carrier.chunks(chunk) {
                deframer.push(piece);
                assert_eq!(deframer.next_burst(), None);
            }
            assert!(deframer.checked > carrier.len() / 2);
            assert!(deframer.checked <= 2 * carrier.len() + CREDIT, "{}", deframer.checked);
        }
    }
}
