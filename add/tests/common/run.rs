// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright 2026 The OPY format authors

//! The program itself.

use std::path::Path;
use std::process::Command;

/// Runs the program in a folder.
pub fn run(folder: &Path, arguments: &[&str]) -> Result<String, String> {
    let output = Command::new(env!("CARGO_BIN_EXE_opy-add"))
        .current_dir(folder)
        .args(["--threads", "3"])
        .args(arguments)
        .output()
        .unwrap();
    let [said, notes] = [output.stdout, output.stderr].map(|t| String::from_utf8(t).unwrap());
    match output.status.success() {
        true => Ok(said + &notes),
        false => Err(notes),
    }
}
