// SPDX-License-Identifier: Apache-2.0
// Copyright 2026 The OPY format authors

//! Private IEC 61937 encapsulation of the OPY format.
//!
//! `IEC61937.md`, at the root of the repository, is the authority; the code
//! uses its names.
//!
//! - [`Sender`] turns a file into bursts, one slot of the carrier at a time.
//! - [`Deframer`] finds the bursts in the bytes of a carrier.
//! - [`Receiver`] turns the payloads of bursts back into the blocks of the
//!   file, each unit with the date at which it is due.
//!
//! Nothing here opens a sound device. Played as sound, a carrier is noise
//! near full scale.

#![forbid(unsafe_code)]
#![warn(missing_docs)]

mod burst;
mod deframer;
mod receiver;
mod schedule;
mod sender;
mod source;

pub use burst::{Carrier, Flags, Header, DATA_TYPE, MAX_BLOCK, MAX_PAYLOAD, OVERHEAD};
pub use deframer::{Burst, Deframer};
pub use receiver::{Event, Limits, Loss, Receiver, Unit};
pub use sender::{stop, Join, Sender, Settings, Summary};
pub use source::File;

use std::fmt;

/// Why a file cannot be sent.
#[derive(Debug)]
#[non_exhaustive]
pub enum Error {
    /// The file is not valid, or this build refuses it.
    Stream(opy_decoder::Error),
    /// The file cannot be read.
    Io(std::io::Error),
    /// A carrier or a period outside the bounds of section 3.
    InvalidCarrier(&'static str),
    /// The units do not start on whole frames of the carrier.
    FractionalUnit,
    /// No such unit, or no such sample in it.
    InvalidStart,
    /// The delay asked for, in frames, is too short for this file on this
    /// carrier.
    DelayTooShort {
        /// The delay asked for.
        delay: u64,
        /// The least one that works.
        needed: u64,
    },
    /// Even the longest delay allowed does not let the file through: the
    /// carrier is too narrow.
    CarrierTooNarrow {
        /// The delay it would take, in frames.
        needed: u64,
        /// Frames per slot, on this carrier.
        period: u16,
        /// A number of channels that would do at the same rate, with the same
        /// setting of the period, if there is one: the least, or close to it.
        channels: Option<u16>,
    },
    /// A join without a gap between files of two sample rates.
    JoinRate {
        /// That of the file before.
        before: u32,
        /// That of this file.
        after: u32,
    },
    /// A join without a gap between two carriers.
    JoinCarrier {
        /// That of the file before.
        before: Carrier,
        /// That of this file.
        after: Carrier,
    },
    /// A join without a gap between two periods: all the epochs of a carrier
    /// have the same.
    JoinPeriod {
        /// Frames per slot of the epoch before.
        before: u16,
        /// Those asked for.
        after: u16,
    },
    /// Settings that contradict a join without a gap: why.
    InvalidJoin(&'static str),
    /// This part of the file is larger than a sender takes.
    TooLarge(&'static str),
    /// The epoch would have more bursts than `sequence` counts.
    EpochTooLong,
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Error::Stream(error) => write!(f, "{error}"),
            Error::Io(error) => write!(f, "{error}"),
            Error::InvalidCarrier(what) => write!(f, "invalid carrier: {what}"),
            Error::FractionalUnit => {
                write!(f, "the units do not start on whole frames at this carrier rate")
            }
            Error::InvalidStart => write!(f, "the file has no such unit or sample to start from"),
            Error::DelayTooShort { delay, needed } => {
                write!(f, "a delay of {delay} frames is too short: this file needs {needed}")
            }
            Error::CarrierTooNarrow { needed, period, channels } => {
                write!(f, "too narrow with bursts of {period} frames: ")?;
                write!(f, "this file would need a delay of {needed} frames, ")?;
                match channels {
                    Some(channels) => write!(f, "or {channels} channels at this rate"),
                    None => write!(
                        f,
                        "and more channels are not enough: try a higher rate or a shorter period"
                    ),
                }
            }
            Error::JoinRate { before, after } => {
                write!(f, "no join without a gap from {before} Hz to {after} Hz")
            }
            Error::JoinCarrier { before, after } => write!(
                f,
                "no join without a gap from a carrier of {} channels at {} Hz to one of {} at {} Hz",
                before.channels, before.rate, after.channels, after.rate
            ),
            Error::JoinPeriod { before, after } => {
                write!(f, "no join without a gap from bursts of {before} frames to {after}")
            }
            Error::InvalidJoin(why) => write!(f, "no join without a gap: {why}"),
            Error::TooLarge(what) => write!(f, "too large to be sent: {what}"),
            Error::EpochTooLong => write!(f, "too many bursts for one epoch: use a longer period"),
        }
    }
}

impl std::error::Error for Error {}

impl From<opy_decoder::Error> for Error {
    fn from(error: opy_decoder::Error) -> Self {
        Error::Stream(error)
    }
}

impl From<std::io::Error> for Error {
    fn from(error: std::io::Error) -> Self {
        Error::Io(error)
    }
}
