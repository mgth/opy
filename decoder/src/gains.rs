// SPDX-License-Identifier: Apache-2.0
// Copyright 2026 The OPY format authors

//! Section 9a: GAINS, read in place. A decoder never applies them (LD-2).

use crate::blocks::Fields;
use crate::Error;

const GAINS: Error = Error::InvalidMetadata("GAINS");
/// Most sequences.
const MOST: u64 = 16;
/// Closest two events of a sequence, in samples.
const CLOSEST: usize = 32;
/// Longest ramp, in samples.
const LONGEST: u64 = 1 << 28;

/// What the codes of a sequence count, and how many make one.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum GainScale {
    /// Factors of two.
    Octaves(u32),
    /// dB.
    Decibels(u32),
    /// The gain itself.
    Factors(u32),
}

/// A gain and its ramp.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct GainEvent {
    /// Sample of the unit at which the gain leaves the value it has.
    pub time: usize,
    /// Samples until it has the new one: the factor goes there in a straight line.
    pub ramp: u32,
    /// The value as the source states it, in the scale of the sequence.
    pub code: i64,
}

/// A sequence of gains in one unit.
#[derive(Debug, Clone)]
pub struct Gains<'a> {
    /// What its codes are worth.
    pub scale: GainScale,
    /// Where the gain goes at the start of the unit.
    pub code: i64,
    /// If it is still on its way: samples of the whole ramp, those that are over, and the
    /// value from which it started, 2^24 standing for 1.0.
    pub ramping: Option<[u64; 3]>,
    count: u64,
    events: Fields<'a>,
}

impl<'a> Gains<'a> {
    /// Checks the whole payload of a GAINS block in a unit of `length` samples, and gives
    /// the record of `sequence`. Without one, the gain is 1.0 throughout the unit.
    pub(crate) fn parse(
        payload: &'a [u8],
        length: usize,
        sequence: u64,
    ) -> Result<Option<Self>, Error> {
        let mut fields = Fields::new(payload);
        let mut found = None;
        let mut next = 0;
        let records = fields.uv()?;
        if records > MOST {
            return Err(GAINS);
        }
        for _ in 0..records {
            let number = fields.uv()?;
            if number < next {
                return Err(GAINS);
            }
            next = number + 1;
            let record = Self::record(&mut fields.sized()?, length)?;
            if number == sequence {
                found = Some(record);
            }
        }
        Ok(found)
    }

    fn record(fields: &mut Fields<'a>, length: usize) -> Result<Self, Error> {
        let measure = fields.uv()?;
        let per = match fields.uv()? {
            per @ 1..=1_000_000 => per as u32,
            _ => return Err(GAINS),
        };
        let scale = match measure {
            1 => GainScale::Octaves(per),
            2 => GainScale::Decibels(per),
            3 => GainScale::Factors(per),
            _ => return Err(GAINS),
        };
        let code = code(fields, scale)?;
        let ramping = match fields.uv()? {
            0 => None,
            total => {
                let (elapsed, from) = (fields.uv()?, fields.uv()?);
                if total > LONGEST || elapsed >= total || from > 256 << 24 {
                    return Err(GAINS);
                }
                Some([total, elapsed, from])
            }
        };
        let count = fields.uv()?;
        let gains = Gains { scale, code, ramping, count, events: fields.clone() };
        let mut last = None;
        for event in gains.read() {
            let GainEvent { time, .. } = event?;
            if time >= length || last.is_some_and(|last| time - last < CLOSEST) {
                return Err(GAINS);
            }
            last = Some(time);
        }
        Ok(gains)
    }

    fn read(&self) -> impl Iterator<Item = Result<GainEvent, Error>> + 'a {
        let (mut fields, scale, mut time) = (self.events.clone(), self.scale, 0usize);
        // Each takes a byte at least, so a false count ends with the data.
        (0..self.count).map(move |_| {
            let delay = usize::try_from(fields.uv()?).map_err(|_| GAINS)?;
            time = time.checked_add(delay).ok_or(GAINS)?;
            let ramp = match fields.uv()? {
                ramp if ramp <= LONGEST => ramp as u32,
                _ => return Err(GAINS),
            };
            Ok(GainEvent { time, ramp, code: code(&mut fields, scale)? })
        })
    }

    /// What is stated in the unit, in time order.
    pub fn events(&self) -> impl Iterator<Item = GainEvent> + 'a {
        self.read().map_while(Result::ok)
    }
}

fn code(fields: &mut Fields, scale: GainScale) -> Result<i64, Error> {
    let code = fields.sv()?;
    // 256 at most: 8 octaves, or 48.1648 dB.
    let (least, most) = match scale {
        GainScale::Octaves(per) => (i64::MIN, 8 * i64::from(per)),
        GainScale::Decibels(per) => (i64::MIN, 48_164_799_306 * i64::from(per) / 1_000_000_000),
        GainScale::Factors(per) => (0, 256 * i64::from(per)),
    };
    match code {
        code if (least..=most).contains(&code) => Ok(code),
        _ => Err(GAINS),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The bound is that of the gain, which is not a whole number of dB.
    #[test]
    fn the_highest_gain_is_256() {
        let read = |scale, value: u16| {
            // `sv` writes twice a code that is not negative.
            let bytes = [(value % 128) as u8 | 0x80, (value / 128) as u8];
            code(&mut Fields::new(&bytes), scale).is_ok()
        };
        for (scale, highest) in [
            (GainScale::Octaves(64), 512),
            (GainScale::Decibels(10), 481),
            (GainScale::Decibels(100), 4816),
            (GainScale::Factors(16), 4096),
        ] {
            assert!(read(scale, 2 * highest) && !read(scale, 2 * highest + 2), "{scale:?}");
        }
    }
}
