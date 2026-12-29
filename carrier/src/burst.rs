// SPDX-License-Identifier: Apache-2.0
// Copyright 2026 The OPY format authors

//! Section 3: the burst and its header.

use crate::Error;
use opy_decoder::crc16;

/// The private data type, bits 0 to 4 of `Pc`.
pub const DATA_TYPE: u8 = 0x1E;
/// The most bytes that `Pd` counts.
pub const MAX_PAYLOAD: usize = 0xFFFF;
/// The most bytes sent from the end of a UNIT, or the start of the epoch, to the
/// end of the next UNIT, copies of HEAD and PROGRAMME included (section 4). So
/// the most of a block too.
pub const MAX_BLOCK: usize = 1 << 24;
/// What a burst takes besides its data: the preamble, the header and `check`.
pub const OVERHEAD: usize = PREAMBLE + HEADER + CHECK;

pub(crate) const PREAMBLE: usize = 8;
pub(crate) const HEADER: usize = 32;
pub(crate) const CHECK: usize = 2;
/// Pa, Pb and Pc, as bytes on the carrier.
pub(crate) const START: [u8; 6] = [0x72, 0xF8, 0x1F, 0x4E, DATA_TYPE, 0];
const MAGIC: [u8; 4] = *b"OPY0";
const LAYOUT: u8 = 0;
/// `first` when no block starts in the burst.
const NONE: u16 = 0xFFFF;

/// A carrier shaped like 16-bit PCM.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Carrier {
    /// Frames per second.
    pub rate: u32,
    /// 16-bit words per frame.
    pub channels: u16,
}

impl Carrier {
    /// Bytes per frame.
    pub const fn frame_bytes(self) -> usize {
        self.channels as usize * 2
    }

    /// Checks the bounds of section 3 and gives the bytes of a slot, which may
    /// have no room for data.
    pub(crate) fn slot_bytes(self, period: u16) -> Result<usize, Error> {
        if !(8000..=768_000).contains(&self.rate) {
            return Err(Error::InvalidCarrier("rate"));
        }
        if !(1..=256).contains(&self.channels) {
            return Err(Error::InvalidCarrier("channels"));
        }
        let slot = self.frame_bytes() * usize::from(period);
        let period = u32::from(period);
        if slot < OVERHEAD || !(self.rate / 1000..=self.rate / 10).contains(&period) {
            return Err(Error::InvalidCarrier("period"));
        }
        Ok(slot)
    }

    /// The usual period: 20 ms, or 10, 5... if a slot of 20 ms is longer than
    /// a burst can be; at least 1 ms. Any value for a carrier that `slot_bytes`
    /// refuses, but no overflow, even where `usize` has 32 bits.
    pub(crate) const fn usual_period(self) -> u16 {
        let mut period = self.rate / 50;
        while period as u64 * self.frame_bytes() as u64 > (PREAMBLE + MAX_PAYLOAD) as u64 {
            period /= 2;
        }
        let least = self.rate.div_ceil(1000);
        if period < least {
            period = least;
        }
        if period > 0xFFFF {
            period = 0xFFFF;
        }
        period as u16
    }
}

/// The flags of a burst.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Flags {
    /// Bit 0: what the epoch before had left to play is dropped.
    pub flush: bool,
    /// Bit 1: the stream has a PROGRAMME block.
    pub programme: bool,
    /// Bit 2: last burst of the epoch.
    pub end: bool,
    /// Bit 3: a UNIT starts in this burst; `due` and `skip` apply to it.
    pub unit: bool,
}

/// The header of a burst.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Header {
    /// The flags.
    pub flags: Flags,
    /// Frames from the start of a burst to the start of the next.
    pub period: u16,
    /// The carrier.
    pub carrier: Carrier,
    /// Where the first block that starts in this burst does, in `data`.
    pub first: Option<u16>,
    /// Number of the epoch.
    pub epoch: u32,
    /// Number of the burst in its epoch, from 0.
    pub sequence: u32,
    /// Frames from the start of this burst to sample 0 of the first UNIT that
    /// starts in it.
    pub due: i32,
    /// Samples at the start of that unit that are not to be played.
    pub skip: u32,
}

impl Header {
    /// Whether the fields that an epoch keeps are the same.
    pub(crate) fn is_with(&self, other: &Header) -> bool {
        let constant =
            |h: &Header| (h.epoch, h.period, h.carrier, h.flags.flush, h.flags.programme);
        constant(self) == constant(other)
    }

    /// Appends a burst that holds `data`, without the zeros that follow it.
    pub(crate) fn write(&self, out: &mut Vec<u8>, data: &[u8]) {
        let length = HEADER + data.len() + CHECK;
        debug_assert!(length <= MAX_PAYLOAD);
        let Flags { flush, programme, end, unit } = self.flags;
        let flags = [flush, programme, end, unit];
        let flags = flags.iter().rev().fold(0, |bits, &flag| bits << 1 | u8::from(flag));
        out.extend(START);
        out.extend((length as u16).to_le_bytes());
        let payload = out.len();
        out.extend(MAGIC);
        out.extend([LAYOUT, flags]);
        out.extend(self.period.to_le_bytes());
        out.extend(self.carrier.rate.to_le_bytes());
        out.extend(self.carrier.channels.to_le_bytes());
        out.extend(self.first.unwrap_or(NONE).to_le_bytes());
        out.extend(self.epoch.to_le_bytes());
        out.extend(self.sequence.to_le_bytes());
        out.extend(self.due.to_le_bytes());
        out.extend(self.skip.to_le_bytes());
        out.extend(data);
        let check = crc16(&out[payload..]);
        out.extend(check.to_le_bytes());
    }

    /// Reads the payload of a burst: its header and its data. `None` if it is
    /// damaged, contradicts itself, or is not one of ours.
    pub fn parse(payload: &[u8]) -> Option<(Header, &[u8])> {
        let (checked, check) = payload.split_last_chunk::<CHECK>()?;
        let (fields, data) = checked.split_at_checked(HEADER)?;
        let (header, slot) = Header::fields(fields)?;
        // A block starts where a UNIT does, and only a UNIT has a date.
        let consistent = match header.flags.unit {
            true => header.first.is_some(),
            false => (header.due, header.skip) == (0, 0),
        };
        let outside = header.first.is_some_and(|first| usize::from(first) >= data.len());
        let too_long = payload.len() > MAX_PAYLOAD || PREAMBLE + payload.len() > slot;
        if !consistent || outside || too_long || crc16(checked) != u16::from_le_bytes(*check) {
            return None;
        }
        Some((header, data))
    }

    /// The start of the burst, in frames from that of the epoch.
    pub(crate) fn start(&self) -> i64 {
        i64::from(self.sequence) * i64::from(self.period)
    }

    /// Reads the header alone, not verified, and gives the bytes of a slot.
    pub(crate) fn fields(bytes: &[u8]) -> Option<(Header, usize)> {
        let bytes: &[u8; HEADER] = bytes.try_into().ok()?;
        if bytes[..4] != MAGIC || bytes[4] != LAYOUT {
            return None;
        }
        let u16_at = |at: usize| u16::from_le_bytes([bytes[at], bytes[at + 1]]);
        let u32_at = |at: usize| u32::from(u16_at(at)) | u32::from(u16_at(at + 2)) << 16;
        let flag = |bit: u8| bytes[5] >> bit & 1 != 0;
        let header = Header {
            flags: Flags { flush: flag(0), programme: flag(1), end: flag(2), unit: flag(3) },
            period: u16_at(6),
            carrier: Carrier { rate: u32_at(8), channels: u16_at(12) },
            first: Some(u16_at(14)).filter(|&first| first != NONE),
            epoch: u32_at(16),
            sequence: u32_at(20),
            due: u32_at(24) as i32,
            skip: u32_at(28),
        };
        let slot = header.carrier.slot_bytes(header.period).ok()?;
        Some((header, slot))
    }
}

#[cfg(test)]
mod tests {
    use super::Carrier;

    // Evaluated by the compiler, with the `usize` of the target: `cargo check
    // --tests --target` with one of 32 bits is enough to see an overflow.
    const _: () = {
        let mut channels = 0xFFFF;
        while channels > 0 {
            Carrier { rate: u32::MAX, channels }.usual_period();
            channels /= 2;
        }
        assert!(Carrier { rate: u32::MAX, channels: 32 }.usual_period() == 0xFFFF);
    };
}
