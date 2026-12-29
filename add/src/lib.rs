// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright 2026 The OPY format authors

//! Puts the languages of a film in one file of the OPY format.
//!
//! The format is described in `BITSTREAM.md` at the root of the repository;
//! section numbers in the comments refer to it.
//!
//! Each input holds the common part of the film and the voices of one language. The
//! inputs are read twice, unit by unit and side by side: [`compare`] finds which
//! elements are the same, [`plan`] decides from that what the result holds, and
//! [`unit`] writes it. Coded sound is copied; only what the plan or the step phase of a
//! unit does not allow to copy is decoded and coded again.

pub mod compare;
pub mod input;
pub mod parallel;
pub mod plan;
pub mod programme;
pub mod unit;
