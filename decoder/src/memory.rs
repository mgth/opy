// SPDX-License-Identifier: Apache-2.0
// Copyright 2026 The OPY format authors

//! Allocation that reports a failure instead of aborting.

use crate::Error;
use alloc::vec::Vec;

/// A vector of `len` copies of `value`.
pub(crate) fn filled<T: Clone>(value: T, len: usize) -> Result<Vec<T>, Error> {
    let mut v = with_capacity(len)?;
    v.resize(len, value);
    Ok(v)
}

/// Adds a value at the end.
pub(crate) fn push<T>(v: &mut Vec<T>, value: T) -> Result<(), Error> {
    v.try_reserve(1).map_err(|_| Error::OutOfMemory)?;
    v.push(value);
    Ok(())
}

/// An empty vector with room for `len` values.
pub(crate) fn with_capacity<T>(len: usize) -> Result<Vec<T>, Error> {
    let mut v = Vec::new();
    v.try_reserve_exact(len).map_err(|_| Error::OutOfMemory)?;
    Ok(v)
}
