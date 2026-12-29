// SPDX-License-Identifier: Apache-2.0
// Copyright 2026 The OPY format authors

//! Section 5: the sender.

use crate::burst::{Carrier, Flags, Header, MAX_PAYLOAD, OVERHEAD};
use crate::schedule::{least_delay, units, Dates, Packer, Piece, Sent};
use crate::source::{opening, File, Opening};
use crate::Error;
use std::io::{Read, Seek};

/// How a file is sent.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Settings {
    /// The carrier.
    pub carrier: Carrier,
    /// Frames per slot; `None` for 20 ms, or less on a wide carrier, or for
    /// that of the epoch before in a join. All the epochs of a carrier must have
    /// the same.
    pub period: Option<u16>,
    /// Frames from the instant a unit may be sent to the one at which it is
    /// due. `None` for the least that works for this file. For a join, the one
    /// wanted: see `join`.
    pub delay: Option<u64>,
    /// Bursts without data at the start, since a link may lose the first ones.
    /// `None` for 100 ms of them.
    pub lead_in: Option<u32>,
    /// The unit to start from, and the sample to start from in it.
    pub start: (u64, u32),
    /// Number of the epoch. It must not be that of the epoch before it on the
    /// same carrier.
    pub epoch: u32,
    /// Whether the receiver drops what it has left to play (a seek).
    pub flush: bool,
    /// Whether bursts without data follow the last unit until it has been
    /// played. Not if another epoch follows at once, without `flush`: what is
    /// left to play then keeps its dates (a join without a gap).
    pub drain: bool,
    /// For a join without a gap: what [`Summary::join`] says of the epoch
    /// before, sent without `drain`. The first sample is due when its last unit
    /// ends. Bursts without data take the time that is left over, instead of
    /// `lead_in`: as many as leave at least `delay`, or the least delay of this
    /// file if that is more, but one more if that would pass 4 seconds. Give
    /// every file the same `delay`, not the one that the file before ended up
    /// with. The file goes from its first sample, without `flush`, on the same
    /// carrier with the same period, under another `epoch`.
    pub join: Option<Join>,
}

impl Settings {
    /// The whole file, with the least delay and the usual lead-in.
    pub fn new(carrier: Carrier, epoch: u32) -> Self {
        Settings {
            carrier,
            period: None,
            delay: None,
            lead_in: None,
            start: (0, 0),
            epoch,
            flush: false,
            drain: true,
            join: None,
        }
    }
}

/// What a sender has settled on.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Summary {
    /// Frames per slot.
    pub period: u16,
    /// Bytes per slot.
    pub slot_bytes: usize,
    /// The delay used, in frames.
    pub delay: u64,
    /// The least delay that works from this start, in frames.
    pub least_delay: u64,
    /// Slots in all.
    pub slots: u64,
    /// When the last sample ends, in frames from the first burst, rounded up.
    pub ends: u64,
    /// The sample rate of the file.
    pub sample_rate: u32,
    /// The carrier, whose frames count the time here.
    pub carrier: Carrier,
    /// Number of the epoch.
    pub epoch: u32,
}

/// What an epoch leaves to play, for one that follows it without a gap.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Join {
    /// Frames from the end of its last slot to that of its last unit.
    pub left: u64,
    /// The sample rate of its file. The next one must have the same: a receiver
    /// opens its output again for another.
    pub sample_rate: u32,
    /// Its carrier, whose frames `left` counts. The same goes for it.
    pub carrier: Carrier,
    /// Its frames per slot. The next epoch has the same.
    pub period: u16,
    /// Its number. The next epoch has another.
    pub epoch: u32,
}

impl Join {
    /// Refuses an epoch that cannot follow this one without a gap (sections 3
    /// to 5), whatever the time left.
    fn check(&self, settings: &Settings, sample_rate: u32) -> Result<(), Error> {
        if self.sample_rate != sample_rate {
            return Err(Error::JoinRate { before: self.sample_rate, after: sample_rate });
        }
        if self.carrier != settings.carrier {
            return Err(Error::JoinCarrier { before: self.carrier, after: settings.carrier });
        }
        if let Some(after) = settings.period.filter(|&period| period != self.period) {
            return Err(Error::JoinPeriod { before: self.period, after });
        }
        if settings.flush {
            return Err(Error::InvalidJoin("FLUSH would drop what is left to play"));
        }
        if settings.start != (0, 0) {
            return Err(Error::InvalidJoin("the file must go from its first sample"));
        }
        if settings.epoch == self.epoch {
            return Err(Error::InvalidJoin("the epoch must have another number"));
        }
        Ok(())
    }
}

impl Summary {
    /// What is left to play after the last slot.
    pub fn join(&self) -> Join {
        let sent = self.slots * u64::from(self.period);
        Join {
            left: self.ends.saturating_sub(sent),
            sample_rate: self.sample_rate,
            carrier: self.carrier,
            period: self.period,
            epoch: self.epoch,
        }
    }
}

/// Sends a file as one epoch, slot after slot.
#[derive(Debug)]
pub struct Sender<'f, R> {
    file: &'f mut File<R>,
    settings: Settings,
    summary: Summary,
    dates: Dates,
    /// What is sent for each unit.
    units: Vec<Sent>,
    packer: Packer,
    pieces: Vec<Piece>,
    /// The item being sent, and its number.
    item: Vec<u8>,
    /// Where the first of its blocks that has not started yet does.
    next_block: usize,
    loaded: Option<usize>,
    data: Vec<u8>,
    sequence: u32,
    ended: bool,
}

/// The longest delay, in seconds.
pub(crate) const MAX_DELAY: u64 = 4;

/// The most bursts of an epoch: `sequence` never wraps.
const MAX_SLOTS: u64 = 1 << 32;

/// How a file goes through a carrier.
struct Plan {
    period: u16,
    slot_bytes: usize,
    /// Bytes of data per burst.
    capacity: usize,
    dates: Dates,
    /// The least delay.
    needed: u64,
    /// The slots up to the last one that holds data.
    data_slots: u64,
}

impl Plan {
    fn new(
        settings: &Settings,
        carrier: Carrier,
        sample_rate: u32,
        units: &[Sent],
    ) -> Result<Self, Error> {
        let period = settings.period.unwrap_or(carrier.usual_period());
        let slot_bytes = carrier.slot_bytes(period)?;
        let capacity = slot_bytes.min(MAX_PAYLOAD + 8) - OVERHEAD;
        if capacity == 0 {
            return Err(Error::InvalidCarrier("period"));
        }
        let usual_lead_in = (carrier.rate / 10).div_ceil(period.into());
        let lead_in = match settings.join {
            Some(_) => 0,
            None => settings.lead_in.unwrap_or(usual_lead_in),
        };
        let dates = Dates {
            period: period.into(),
            lead_in: u64::from(lead_in) * u64::from(period),
            // The first sample to play may be due between two frames: the
            // rules of section 5 count from the one before.
            skip: u64::from(settings.start.1) * u64::from(carrier.rate) / u64::from(sample_rate),
        };
        let (needed, data_slots) = least_delay(dates, capacity, units);
        Ok(Plan { period, slot_bytes, capacity, dates, needed, data_slots })
    }
}

/// The least number of channels above `narrow` that works, by halves: a wider
/// carrier takes more, but for its shorter bursts.
fn least_width(mut narrow: u16, works: impl Fn(u16) -> bool) -> Option<u16> {
    let mut wide = 256;
    if narrow >= wide || !works(wide) {
        return None;
    }
    while wide - narrow > 1 {
        let middle = (narrow + wide) / 2;
        *(if works(middle) { &mut wide } else { &mut narrow }) = middle;
    }
    Some(wide)
}

impl<'f, R: Read + Seek> Sender<'f, R> {
    /// Checks that the file goes through this carrier.
    pub fn new(file: &'f mut File<R>, mut settings: Settings) -> Result<Self, Error> {
        if let Some(join) = settings.join {
            join.check(&settings, file.head().sample_rate)?;
            settings.period = Some(join.period);
        }
        let Settings { carrier, start: (first, skip), .. } = settings;
        // Before anything is computed from it.
        carrier.slot_bytes(settings.period.unwrap_or(carrier.usual_period()))?;
        let first = usize::try_from(first).unwrap_or(usize::MAX);
        if file.unit_samples(first).map_or(true, |count| u64::from(skip) >= count) {
            return Err(Error::InvalidStart);
        }
        let sample_rate = file.head().sample_rate;
        let opening = if first == 0 { file.preamble.len() } else { file.copy.len() };
        let items = &file.items[first..];
        let copy = file.copy.len();
        let units = units(items, file.samples, opening, copy, carrier.rate, sample_rate)?;

        let plan = Plan::new(&settings, carrier, sample_rate, &units)?;
        let Plan { period, slot_bytes, mut dates, needed, mut data_slots, .. } = plan;
        let longest = MAX_DELAY * u64::from(carrier.rate);
        if needed > longest {
            let works = |channels: u16| {
                let wider = Carrier { channels, ..carrier };
                let plan = Plan::new(&settings, wider, sample_rate, &units);
                plan.is_ok_and(|plan| plan.needed <= longest)
            };
            let channels = least_width(carrier.channels, works);
            return Err(Error::CarrierTooNarrow { needed, period, channels });
        }
        let mut delay = settings.delay.unwrap_or(needed);
        if let Some(Join { left, .. }) = settings.join {
            let slot = u64::from(period);
            let mut idle = left.saturating_sub(delay.clamp(needed, longest)) / slot;
            // Within a slot above that, which may be past the ceiling.
            if left - idle * slot > longest {
                idle += 1;
            }
            if idle > MAX_SLOTS {
                return Err(Error::EpochTooLong);
            }
            dates.lead_in = idle * slot;
            data_slots += idle;
            delay = left - dates.lead_in;
        }
        if delay < needed {
            return Err(Error::DelayTooShort { delay, needed });
        }
        if delay > longest {
            return Err(Error::InvalidCarrier("delay"));
        }

        // The end of the last unit, on a whole frame.
        let samples = file.samples - file.items[first].start;
        let lasts = (samples * u64::from(carrier.rate)).div_ceil(sample_rate.into());
        let ends = dates.lead_in + delay + lasts - dates.skip;
        let slots = match settings.drain {
            true => data_slots.max(ends.div_ceil(period.into())),
            false => data_slots,
        };
        if slots > MAX_SLOTS {
            return Err(Error::EpochTooLong);
        }
        Ok(Sender {
            file,
            summary: Summary {
                period,
                slot_bytes,
                delay,
                least_delay: needed,
                slots,
                ends,
                sample_rate,
                carrier,
                epoch: settings.epoch,
            },
            settings,
            dates,
            units,
            packer: Packer::new(dates, plan.capacity),
            pieces: Vec::new(),
            item: Vec::new(),
            next_block: 0,
            loaded: None,
            data: Vec::new(),
            sequence: 0,
            ended: false,
        })
    }

    /// What was settled.
    pub fn summary(&self) -> Summary {
        self.summary
    }

    /// Appends the next slot, `slot_bytes` long, to `out`. Returns `false`,
    /// and appends nothing, once the last one has been given, or after an
    /// error.
    pub fn next_slot(&mut self, out: &mut Vec<u8>) -> Result<bool, Error> {
        if self.ended {
            return Ok(false);
        }
        let sent = self.packer.fill(&self.units, &mut self.pieces);
        let end = sent && u64::from(self.sequence) + 1 >= self.summary.slots;
        let mut header = Header {
            flags: Flags {
                flush: self.settings.flush,
                programme: self.file.programme,
                end,
                unit: false,
            },
            period: self.summary.period,
            carrier: self.settings.carrier,
            first: None,
            epoch: self.settings.epoch,
            sequence: self.sequence,
            due: 0,
            skip: 0,
        };
        // Nothing can follow a unit that could not be read.
        self.ended = true;
        self.data.clear();
        for index in 0..self.pieces.len() {
            let Piece { item, from, to, .. } = self.pieces[index];
            let unit = self.load(item)?;
            let base = self.data.len();
            self.data.extend_from_slice(&self.item[from..to]);
            if header.first.is_none() && self.next_block < to {
                header.first = Some((base + self.next_block - from) as u16);
            }
            // The blocks have been verified.
            while self.next_block < to {
                match opening(&self.item[self.next_block..]) {
                    Opening::Block(_, total) => self.next_block += total as usize,
                    _ => break,
                }
            }
            if !header.flags.unit && (from..to).contains(&unit) {
                let now = i64::from(self.sequence) * i64::from(self.summary.period);
                header.flags.unit = true;
                header.due = (self.dates.due(self.units[item], self.summary.delay) - now) as i32;
                header.skip = if item == 0 { self.settings.start.1 } else { 0 };
            }
        }
        let slot = out.len();
        header.write(out, &self.data);
        out.resize(slot + self.summary.slot_bytes, 0);
        // (Wraps after the last burst of the longest epoch only.)
        self.sequence = self.sequence.wrapping_add(1);
        self.ended = end;
        Ok(true)
    }

    /// Makes `item` the `n`-th item, and gives where its UNIT block starts.
    fn load(&mut self, n: usize) -> Result<usize, Error> {
        let index = self.settings.start.0 as usize + n;
        let before = self.file.items[index].before as usize;
        let lead = self.units[n].length - self.file.items[index].length as usize;
        if self.loaded != Some(n) {
            self.item.clear();
            self.next_block = 0;
            if lead > 0 {
                let opening = if index == 0 { &self.file.preamble } else { &self.file.copy };
                self.item.extend_from_slice(opening);
            }
            self.file.read(index, &mut self.item)?;
            self.loaded = Some(n);
        }
        Ok(lead + before)
    }
}

/// Appends the one slot of an epoch that holds nothing, with FLUSH and END: the
/// receiver drops what it has left to play. For a pause during which the carrier
/// goes on. `period` is that of the epoch before; `None` for the usual one.
pub fn stop(
    carrier: Carrier,
    period: Option<u16>,
    epoch: u32,
    out: &mut Vec<u8>,
) -> Result<(), Error> {
    let period = period.unwrap_or(carrier.usual_period());
    let end = out.len() + carrier.slot_bytes(period)?;
    let header = Header {
        flags: Flags { flush: true, end: true, ..Flags::default() },
        period,
        carrier,
        first: None,
        epoch,
        sequence: 0,
        due: 0,
        skip: 0,
    };
    header.write(out, &[]);
    out.resize(end, 0);
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::source::OPENINGS;
    use opy_decoder::{crc16, crc16_from, crc32_after, Head};

    fn block(code: u8, payload: &[u8]) -> Vec<u8> {
        let mut out = [&[code, payload.len() as u8], payload].concat();
        out.extend(crc16(&out).to_le_bytes());
        out
    }

    /// An item that crosses many slots has each of its blocks opened once.
    #[test]
    fn blocks_are_walked_once() {
        // 48 kHz, 24 bits, units of 100 samples, 100 in all, one element.
        let head = [1, 0, 0x80, 0xF7, 2, 24, 100, 64, 0xA0, 1, 100, 0, 1, 0, 0];
        let checks = Head::parse(&head).unwrap().unit_checks;
        let fields = [0, 0, 100, 0];
        let check = crc16_from(checks.crc16, &fields);
        let sound = [5, 2, 0, 1];
        let sound_check = crc16_from(check, &sound).to_le_bytes();
        let payload = [&fields[..], &check.to_le_bytes(), &sound, &sound_check].concat();
        let mut unit = [&[3, payload.len() as u8], &payload[..]].concat();
        unit.extend(crc32_after(checks.crc32, &unit).to_le_bytes());
        let count = 50_000;
        let small = block(12, &[]).repeat(count);
        let bytes = [&b"OPY1"[..], &block(1, &head), &small, &unit].concat();
        let mut file = File::open(std::io::Cursor::new(bytes)).unwrap();
        let settings = Settings::new(Carrier { rate: 48_000, channels: 2 }, 1);
        let mut sender = Sender::new(&mut file, settings).unwrap();
        OPENINGS.set(0);
        let mut out = Vec::new();
        while sender.next_slot(&mut out).unwrap() {}
        assert!(sender.summary().slots > 50);
        // HEAD and the UNIT, besides the small ones.
        assert_eq!(OPENINGS.get(), count + 2);
    }
}
