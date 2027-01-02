// SPDX-License-Identifier: Apache-2.0
// Copyright 2026 The OPY format authors

//! Reference decoder of the OPY format, version 1.
//!
//! `BITSTREAM.md`, at the root of the repository, is the authority: this code
//! follows it section by section and uses its names. Where the two disagree,
//! one of them has a defect to be reported.
//!
//! The library needs `alloc` only. All memory is reserved by
//! [`Decoder::new`]; decoding a unit allocates nothing (PL-2). No input makes
//! it panic: every defect of a stream is an [`Error`].
//!
//! ```no_run
//! # fn main() -> Result<(), opy_decoder::Error> {
//! # let file: Vec<u8> = Vec::new();
//! use opy_decoder::{Decoder, Limits, Reader};
//!
//! let mut reader = Reader::open(&file)?;
//! let mut decoder = Decoder::new(reader.head(), &Limits::default())?;
//! while let Some(unit) = reader.next_unit()? {
//!     let decoded = decoder.decode(&unit)?;
//!     let first_element: &[i32] = decoded.samples(0).unwrap();
//!     // ...
//! }
//! # Ok(())
//! # }
//! ```

#![no_std]
#![forbid(unsafe_code)]
#![warn(missing_docs)]

extern crate alloc;

mod audio;
mod binary;
mod blocks;
#[cfg(feature = "cross-prediction")]
mod cross;
mod curves;
mod damage;
mod digest;
mod error;
mod filter;
mod gains;
mod head;
mod level;
mod memory;
mod models;
mod motion;
mod programme;
mod reader;
mod residual;
mod source;
mod tables;
mod unit;

pub use blocks::{crc16, crc16_from, crc32, crc32_after, Block, BlockType, Blocks};
pub use curves::{Curve, CurveIter, Curves, Path, Property};
pub use damage::{DamagedUnit, Packet, Piece, Recovery};
pub use digest::Digest;
pub use error::{Error, Limit};
pub use gains::{GainEvent, GainScale, Gains};
pub use head::{
    after_signature, Elements, Head, Limits, Stage, UnitChecks, SIGNATURE, STEP_SIZE, VERSION,
};
pub use level::LevelCheck;
pub use motion::{Codes, Event, Events, Gain, GainCode, Heading, Motion, Track, Values, ONE};
pub use programme::{
    Element, GainUse, Grid, Group, Kind, Measurement, Normalisation, Presentation, Programme, Role,
    SourceStream, System,
};
pub use reader::Reader;
pub use source::Source;
pub use unit::{DecodedUnit, Decoder, Unit, UnitFields};
