// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright 2026 The OPY format authors

use crate::bridge::WITHOUT_LEVEL;
use crate::framing::MAX_HEAD;
use opy_carrier::Loss;
use opy_decoder::Error;
use std::fmt;

/// Why something cannot be played.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Fault {
    /// The stream is damaged, or not one that the decoder accepts.
    Stream(Error),
    /// A PROGRAMME or a unit came without the HEAD of its stream.
    NoHeader,
    /// The HEAD is longer than this bridge reads.
    LongHead,
    /// The programme has ambisonic components, for which the bridge interface
    /// has no label.
    Ambisonic,
    /// The stream claims no level, so nothing says that all of it can be played.
    NoLevel,
    /// More metadata in one unit than this bridge accepts.
    TooManyEvents,
    /// Bytes that are no part of any block, before a unit. The stream goes on.
    AddedBytes,
    /// Nothing is left of these samples of the stream, which are silent.
    Missing { start: u64, count: u64 },
    /// A damaged unit, of which a part is played.
    Damaged { start: u64, count: u64, silent: Elements, motion_lost: bool },
    /// The stream goes on somewhere else than where the last unit ends.
    Elsewhere { expected: u64, found: u64 },
    /// What was damaged between the header and the first unit may have been the
    /// description of the programme.
    NoDescription,
    /// More was received at once than can be played.
    TooMuchAtOnce,
    /// The payload of a burst is damaged.
    DamagedBurst,
    /// What the receiver of a carrier says.
    Lost(Loss),
}

/// A set of elements.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Elements([u64; 4]);

impl FromIterator<usize> for Elements {
    fn from_iter<I: IntoIterator<Item = usize>>(elements: I) -> Self {
        let mut set = [0; 4];
        elements.into_iter().for_each(|element| set[element / 64] |= 1 << (element % 64));
        Elements(set)
    }
}

impl fmt::Display for Elements {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let all = (0..256).filter(|element| self.0[element / 64] >> (element % 64) & 1 != 0);
        for (position, element) in all.enumerate() {
            write!(f, "{}{element}", if position == 0 { "" } else { ", " })?;
        }
        Ok(())
    }
}

impl From<Error> for Fault {
    fn from(error: Error) -> Self {
        Fault::Stream(error)
    }
}

impl fmt::Display for Fault {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Fault::Stream(error) => error.fmt(f),
            Fault::NoHeader => write!(f, "the header of the stream is missing"),
            Fault::LongHead => {
                write!(f, "the header of the stream takes more than {MAX_HEAD} bytes")
            }
            Fault::NoLevel => write!(
                f,
                "the stream claims no level: nothing says that all of it can be played. \
                 The option without_level, or the variable {WITHOUT_LEVEL}, set to \"try\", \
                 plays it nevertheless"
            ),
            Fault::Ambisonic => write!(
                f,
                "the programme has ambisonic components, \
                 which the bridge interface cannot describe"
            ),
            Fault::TooManyEvents => {
                write!(f, "a unit has more metadata events than this bridge accepts")
            }
            Fault::AddedBytes => write!(f, "damage: bytes that belong to no block"),
            Fault::Missing { start, count } => {
                write!(f, "samples {start} to {} are lost: silence", start + count - 1)
            }
            Fault::Damaged { start, count, silent, motion_lost } => {
                write!(f, "samples {start} to {} are damaged", start + count - 1)?;
                if *silent != Elements::default() {
                    write!(f, ": silence for elements {silent}")?;
                }
                if *motion_lost {
                    write!(f, "; their motion is lost")?;
                }
                Ok(())
            }
            Fault::Elsewhere { expected, found } => {
                write!(f, "the stream goes on at sample {found} instead of {expected}")
            }
            Fault::NoDescription => {
                write!(f, "the description of the programme is damaged: nothing can be played")
            }
            Fault::TooMuchAtOnce => {
                write!(f, "too much sound received at once: what is left of it is not played")
            }
            Fault::DamagedBurst => write!(f, "a burst is damaged"),
            Fault::Lost(loss) => match loss {
                Loss::Bursts(count) => write!(f, "{count} bursts are missing"),
                Loss::Damaged => write!(f, "a block in the bursts is damaged"),
                Loss::Misplaced(code) => write!(f, "a block of type {code} has no place there"),
                Loss::Late(unit) => write!(f, "unit {unit} came too late, or out of its place"),
                Loss::Misdated(unit) => write!(f, "the date of unit {unit} is wrong"),
                Loss::NotConfigured => {
                    write!(f, "a unit came before the description of its stream")
                }
                Loss::TooLong => write!(f, "a block in the bursts is too long"),
                Loss::AfterEnd => write!(f, "a burst after the last one"),
                other => write!(f, "lost in the bursts: {other:?}"),
            },
        }
    }
}
