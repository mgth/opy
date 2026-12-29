// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright 2026 The OPY format authors

//! Everything the encoder is free to choose. Floating point is allowed here:
//! a decoder only sees the integers that come out.

#[cfg(feature = "cross-prediction")]
pub mod grouping;
pub mod linear;
#[cfg(feature = "cross-prediction")]
pub mod ordering;
pub mod phase;
pub mod prediction;
pub mod signal;
