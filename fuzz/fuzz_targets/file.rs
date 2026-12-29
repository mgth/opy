// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright 2026 The OPY format authors

//! A whole file, changed block by block.
#![no_main]

use libfuzzer_sys::{fuzz_mutator, fuzz_target, fuzzer_mutate};

fuzz_target!(|data: &[u8]| {
    opy_fuzz::file::check(data, &mut Default::default());
});

fuzz_mutator!(|data: &mut [u8], size: usize, max_size: usize, seed: u32| {
    let changed = opy_fuzz::blocks::change(&data[..size], seed, |bytes, size, most| {
        fuzzer_mutate(bytes, size, most)
    });
    // One that has become too long is changed as plain bytes instead.
    if changed.len() > max_size.min(data.len()) {
        return fuzzer_mutate(data, size, max_size);
    }
    data[..changed.len()].copy_from_slice(&changed);
    changed.len()
});
