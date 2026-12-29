// SPDX-License-Identifier: Apache-2.0
// Copyright 2026 The OPY format authors

//! The Matroska binding of the OPY format, as `MATROSKA.md` at
//! the root of the repository describes it: writes a file with one track, and
//! reads that track from any Matroska file.
//!
//! This crate knows the container only. It carries the start of the stream
//! (`CodecPrivate`) and its units (one per Block) as bytes, and leaves what
//! they mean to the decoder.

#![forbid(unsafe_code)]
#![warn(missing_docs)]

mod ebml;
mod language;
mod reader;
mod writer;

pub use language::track_language;
pub use reader::{Block, Error, Reader};
pub use writer::{Track, UnitTooLarge, Writer};

/// The codec ID, provisional like the name of the format. Its last character is the
/// version of the format, as a digit.
pub const CODEC_ID: &str = "A_OPY1";
/// The version of the format that this crate writes and looks for.
const VERSION: u8 = CODEC_ID.as_bytes()[5] - b'0';
/// The first bytes of every Matroska file.
pub const SIGNATURE: [u8; 4] = ebml::HEADER.to_be_bytes();
/// The longest `CodecPrivate`, 16 MiB.
pub const MAX_CODEC_PRIVATE: usize = 1 << 24;
/// The highest level of the format.
const HIGHEST_LEVEL: u8 = 3;

/// The largest content of a Block, in bytes: the UNIT block and the blocks to be
/// skipped that follow it. It is what the level that the stream claims allows for
/// a UNIT block (`BITSTREAM.md`, section 10), or 16 MiB if it claims none.
pub fn largest_block(level: u8) -> usize {
    match level {
        1 => 3_072_000,
        2 => 12_288_000,
        HIGHEST_LEVEL => 49_152_000,
        _ => 1 << 24,
    }
}
