// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright 2026 The OPY format authors

//! The encoder as a program, and the reference decoder.

use std::path::Path;
use std::process::{Command, Output};

use opy_decoder::{Decoder, Limits, Reader};

/// Noise, the same for the same seed.
pub fn noise(seed: u32) -> Vec<i32> {
    let mut state = seed;
    let mut next = || {
        state = state.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
        (state >> 8) as i32 - (1 << 23)
    };
    (0..700).map(|_| next()).collect()
}

pub fn encoder(folder: &Path, arguments: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_opy-encode"))
        .current_dir(folder)
        .args(["--force", "-o", "out.opy"])
        .args(arguments)
        .output()
        .unwrap()
}

/// What the encoder says, and the file.
pub fn encoded(folder: &Path, arguments: &[&str]) -> (String, Vec<u8>) {
    let output = encoder(folder, arguments);
    let errors = String::from_utf8(output.stderr).unwrap();
    assert!(output.status.success(), "{errors}");
    let said = String::from_utf8(output.stdout).unwrap();
    (
        said + &errors,
        std::fs::read(folder.join("out.opy")).unwrap(),
    )
}

/// The samples of some elements, from a decoder that only knows of them.
pub fn played(file: &[u8], elements: &[u8]) -> Vec<Vec<i32>> {
    let elements: Vec<usize> = elements.iter().map(|&e| e.into()).collect();
    let mut reader = Reader::open(file).unwrap();
    let limits = Limits {
        without_level: true,
        ..Limits::default()
    };
    let mut decoder = Decoder::for_elements(reader.head(), &limits, &elements).unwrap();
    let mut samples = vec![vec![]; elements.len()];
    while let Some(unit) = reader.next_unit().unwrap() {
        let unit = decoder.decode(&unit).unwrap();
        for (samples, &element) in samples.iter_mut().zip(&elements) {
            samples.extend(unit.samples(element).unwrap());
        }
    }
    samples
}
