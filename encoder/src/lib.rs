// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright 2026 The OPY format authors

//! Lossless encoder for the OPY format, version 1.
//!
//! The format is described in `BITSTREAM.md` at the root of the repository;
//! section numbers in the comments refer to it. Identifiers such as INT-4 are
//! requirements of `REQUIREMENTS.md`.
//!
//! The crate has three layers:
//!
//! - what the format fixes, in exact integer arithmetic, written once for both
//!   directions ([`element`] and the modules it uses);
//! - what the encoder is free to choose, in floating point ([`analysis`]);
//! - reading, scheduling and writing ([`encoder`], [`wav`], [`pipeline`],
//!   [`output`]).
//!
//! The metadata goes from the messages of the source ([`object_metadata`]) to
//! the blocks of each unit ([`scene`], [`programme`], [`motion`]). What the user
//! states comes from a file of its own ([`description`]). Presentations of fixed
//! channels are measured ([`loudness`]).
//!
//! [`decoder`] reads back what the encoder writes. It serves the check of every
//! unit and the tests; it is not the reference decoder.

pub mod analysis;
pub mod block;
pub mod coefficients;
pub mod decoder;
pub mod description;
pub mod element;
pub mod encoder;
pub mod filter;
pub mod gains;
pub mod header;
pub mod level;
pub mod linear;
pub mod loudness;
pub mod model;
pub mod motion;
pub mod object_metadata;
pub mod output;
pub mod partial;
pub mod pipeline;
pub mod programme;
pub mod range_coder;
pub mod residual;
pub mod rounding;
pub mod scene;
pub mod shared;
pub mod source;
pub mod steps;
pub mod tables;
pub mod units;
pub mod wav;
mod wide;

// Everything that concerns prediction between elements is in one module, so
// that a build can leave it out (INT-2d). Its stand-in has the same interface
// and does nothing.
#[cfg(feature = "cross-prediction")]
pub mod cross;
#[cfg(not(feature = "cross-prediction"))]
#[path = "cross_absent.rs"]
pub mod cross;
