// SPDX-License-Identifier: Apache-2.0
// Copyright 2026 The OPY format authors

//! Section 5: which bytes go in which slot, and the delay that this takes.

use crate::source::{reserve, Item};
use crate::Error;

/// The dates of an epoch, in frames from its first burst.
#[derive(Debug, Clone, Copy)]
pub(crate) struct Dates {
    /// Frames per slot.
    pub period: u64,
    /// The frame from which data may be sent.
    pub lead_in: u64,
    /// Frames of the first unit that are not to be played.
    pub skip: u64,
}

impl Dates {
    /// When a unit may be sent, at the earliest: its first sample to play is due
    /// the delay later.
    pub fn sent(&self, unit: Sent) -> u64 {
        self.lead_in + unit.at.saturating_sub(self.skip)
    }

    /// When sample 0 of a unit is due. Before the start of the epoch if much of
    /// the first unit is skipped.
    pub fn due(&self, unit: Sent, delay: u64) -> i64 {
        (self.lead_in + delay + unit.at) as i64 - self.skip as i64
    }
}

/// A unit to send.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Sent {
    /// Frames from sample 0 of the first unit sent to that of this one.
    pub at: u64,
    /// The bytes sent for it.
    pub length: usize,
}

/// Bytes of one item that go in one slot.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Piece {
    /// The item, counted from the first one sent.
    pub item: usize,
    pub from: usize,
    pub to: usize,
    /// The item ends here.
    pub last: bool,
}

/// Fills the slots one after the other: first in, first out.
#[derive(Debug, Clone)]
pub(crate) struct Packer {
    dates: Dates,
    /// Bytes of data per burst.
    capacity: usize,
    slot: u64,
    item: usize,
    done: usize,
}

impl Packer {
    pub fn new(dates: Dates, capacity: usize) -> Self {
        Packer { dates, capacity, slot: 0, item: 0, done: 0 }
    }

    /// Goes straight to the first slot in which the next item may be sent.
    fn pass_idle_slots(&mut self, unit: Sent) {
        if self.done == 0 {
            let sent = self.dates.sent(unit);
            self.slot = self.slot.max(sent.div_ceil(self.dates.period));
        }
    }

    /// Counts at once the slots that an item of `length` bytes fills alone,
    /// from the next slot on, all but the one in which it ends.
    fn pass_full_slots(&mut self, length: usize) {
        let full = (length - self.done).saturating_sub(1) / self.capacity;
        self.slot += full as u64;
        self.done += full * self.capacity;
    }

    /// The next slot. Returns whether all the units have been sent.
    pub fn fill(&mut self, units: &[Sent], pieces: &mut Vec<Piece>) -> bool {
        pieces.clear();
        let now = self.slot * self.dates.period;
        self.slot += 1;
        let mut room = self.capacity;
        while let Some(&unit) = units.get(self.item) {
            if room == 0 || (self.done == 0 && self.dates.sent(unit) > now) {
                return false;
            }
            let to = unit.length.min(self.done + room);
            let last = to == unit.length;
            pieces.push(Piece { item: self.item, from: self.done, to, last });
            room -= to - self.done;
            (self.item, self.done) = if last { (self.item + 1, 0) } else { (self.item, to) };
        }
        true
    }
}

/// The least delay with which every unit arrives whole before it is due, and
/// the slots up to the last one that holds data.
pub(crate) fn least_delay(dates: Dates, capacity: usize, units: &[Sent]) -> (u64, u64) {
    let mut packer = Packer::new(dates, capacity);
    let mut pieces = Vec::new();
    let mut delay = 0;
    loop {
        if let Some(&unit) = units.get(packer.item) {
            packer.pass_idle_slots(unit);
            packer.pass_full_slots(unit.length);
        }
        let done = packer.fill(units, &mut pieces);
        for piece in pieces.iter().filter(|piece| piece.last) {
            delay = delay.max(packer.slot * dates.period - dates.sent(units[piece.item]));
        }
        if done {
            return (delay, packer.slot);
        }
    }
}

/// Frames of the carrier that `samples` last, if that is a whole number.
pub(crate) fn frames(samples: u64, carrier: u32, sample_rate: u32) -> Option<u64> {
    let ticks = samples * u64::from(carrier);
    (ticks % u64::from(sample_rate) == 0).then_some(ticks / u64::from(sample_rate))
}

/// What is sent for `items`: `opening` bytes before the first one, and a copy
/// of `copy` bytes before each one that ends more than 100 ms after the start of
/// the last one that had it, or the opening. The last item ends at sample `end`.
pub(crate) fn units(
    items: &[Item],
    end: u64,
    opening: usize,
    copy: usize,
    carrier: u32,
    sample_rate: u32,
) -> Result<Vec<Sent>, Error> {
    let mut units = Vec::new();
    reserve(&mut units, items.len())?;
    let first = items.first().map_or(0, |item| item.start);
    let mut told = first;
    for (n, item) in items.iter().enumerate() {
        let end = items.get(n + 1).map_or(end, |next| next.start);
        let again = (end - told) * 10 > u64::from(sample_rate);
        let lead = match n {
            0 => opening,
            _ if again => copy,
            _ => 0,
        };
        if again {
            told = item.start;
        }
        let at = frames(item.start - first, carrier, sample_rate).ok_or(Error::FractionalUnit)?;
        // `File` bounds each sum by `MAX_BLOCK`, wherever the epoch starts.
        units.push(Sent { at, length: lead + item.length as usize });
    }
    Ok(units)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Numbers drawn at random.
    fn dice(seed: u64) -> impl FnMut(u64) -> u64 {
        let mut state = seed.wrapping_mul(2) | 1;
        move |sides| {
            state = state.wrapping_mul(0x5851_F42D_4C95_7F2D).wrapping_add(0x1405_7B7E_F767_814F);
            (state >> 33) % sides
        }
    }

    /// Units that last `lasts` frames and take `length` bytes each.
    fn sequence(units: impl IntoIterator<Item = (u64, usize)>) -> Vec<Sent> {
        let mut at = 0;
        let units = units.into_iter().map(|(lasts, length)| {
            let unit = Sent { at, length };
            at += lasts;
            unit
        });
        units.collect()
    }

    /// An item of a tebibyte, or a gibibyte if a `usize` has 32 bits, two bytes
    /// per slot: counted, not walked.
    #[test]
    fn full_slots_are_not_walked() {
        let dates = Dates { period: 22, lead_in: 0, skip: 0 };
        let length = usize::try_from(1u64 << 40).unwrap_or(1 << 30);
        let slots = length as u64 / 2;
        assert_eq!(least_delay(dates, 2, &[Sent { at: 0, length }]), (slots * 22, slots));
    }

    /// Counting full slots at once changes nothing.
    #[test]
    fn the_least_delay_is_that_of_the_slots() {
        for seed in 0..2000 {
            let mut roll = dice(seed);
            let (period, first) = (1 + roll(30), 1 + roll(200));
            let dates = Dates { period, lead_in: period * roll(3), skip: roll(first) };
            let capacity = 1 + roll(20) as usize;
            let sizes = (0..1 + roll(12)).map(|n| {
                let lasts = if n == 0 { first } else { 1 + roll(200) };
                (lasts, 1 + roll(100) as usize)
            });
            let units = sequence(sizes.collect::<Vec<_>>());
            let (mut packer, mut pieces) = (Packer::new(dates, capacity), Vec::new());
            let (mut delay, mut slots, mut done) = (0, 0, false);
            while !done {
                done = packer.fill(&units, &mut pieces);
                for piece in pieces.iter().filter(|piece| piece.last) {
                    delay = delay.max(packer.slot * period - dates.sent(units[piece.item]));
                }
                slots = packer.slot;
            }
            assert_eq!(least_delay(dates, capacity, &units), (delay, slots), "{seed}");
        }
    }

    /// Section 5: the delay of a sender that knows the largest unit alone is
    /// enough, for units of any length, if none takes more than its duration.
    #[test]
    fn the_delay_from_the_largest_unit_is_enough() {
        let mut close = 0;
        for seed in 0..20_000 {
            let mut roll = dice(seed);
            let (period, longest) = (1 + roll(30), 1 + roll(300));
            let capacity = 1 + roll(50);
            let largest = 1 + roll(1 + capacity * longest / period);
            let mut sizes = Vec::new();
            for _ in 0..1 + roll(12) {
                let lasts = if roll(3) == 0 { 1 + roll(longest) } else { longest };
                let most = largest.min(capacity * lasts / period);
                if most > 0 {
                    sizes.push((lasts, (most - roll(2).min(most - 1)) as usize));
                }
            }
            let Some(&(first, _)) = sizes.first() else { continue };
            let skip = if roll(2) == 0 { 0 } else { roll(first) };
            let dates = Dates { period, lead_in: period * roll(3), skip };
            let (delay, _) = least_delay(dates, capacity as usize, &sequence(sizes));
            // T, and what T and `skip` take beyond the first unit.
            let time = (largest * period).div_ceil(capacity);
            let bound = time + (time + skip).saturating_sub(first) + 2 * period;
            assert!(delay <= bound, "{seed}: {delay} > {bound}");
            close += u32::from(delay + 2 * period >= bound);
        }
        // It is not much more than needed.
        assert!(close > 5000, "{close}");
    }

    /// Without the largest unit: that of the share of U.
    #[test]
    fn the_delay_without_sizes_is_enough() {
        for seed in 0..5000 {
            let mut roll = dice(seed);
            let (period, unit) = (1 + roll(30), 1 + roll(200));
            let dates = Dates { period, lead_in: period * roll(3), skip: roll(unit) };
            let capacity = 1 + roll(50);
            let most = capacity * unit / period;
            if most == 0 {
                continue;
            }
            let sizes = (0..1 + roll(12)).map(|_| (unit, (most - roll(2).min(most - 1)) as usize));
            let units = sequence(sizes.collect::<Vec<_>>());
            let (delay, _) = least_delay(dates, capacity as usize, &units);
            assert!(delay <= unit + dates.skip + 2 * period, "{seed}");
            if unit % period == 0 && dates.skip == 0 {
                assert!(delay <= unit, "{seed}");
            }
        }
    }
}
