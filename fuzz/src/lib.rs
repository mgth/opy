// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright 2026 The OPY format authors

//! What the fuzz targets and the tests check. See `README.md`.

pub mod blocks;
pub mod file;
mod recovery;
pub mod scene;

#[path = "../../decoder/tests/common/mod.rs"]
mod common;
