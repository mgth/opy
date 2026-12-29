// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright 2026 The OPY format authors

//! What several tests of the command line use.

use std::path::{Path, PathBuf};

/// A folder of its own for each test.
pub fn folder(name: &str) -> PathBuf {
    let path = Path::new(env!("CARGO_TARGET_TMPDIR")).join(name);
    let _ = std::fs::remove_dir_all(&path);
    std::fs::create_dir_all(&path).unwrap();
    path
}

/// A WAV file in the extensible format, with this channel mask.
pub fn wav(channels: &[Vec<i32>], mask: u32) -> Vec<u8> {
    let count = channels.len() as u32;
    let size = count * 3 * channels[0].len() as u32;
    let mut out = b"RIFF".to_vec();
    out.extend((60 + size).to_le_bytes());
    out.extend(b"WAVEfmt \x28\0\0\0\xFE\xFF");
    out.extend((count as u16).to_le_bytes());
    out.extend(48_000u32.to_le_bytes());
    out.extend((48_000 * 3 * count).to_le_bytes());
    out.extend((3 * count as u16).to_le_bytes());
    out.extend([24, 0, 22, 0, 24, 0]);
    out.extend(mask.to_le_bytes());
    out.extend(b"\x01\0\0\0\0\0\x10\0\x80\0\0\xAA\0\x38\x9B\x71data");
    out.extend(size.to_le_bytes());
    for t in 0..channels[0].len() {
        for channel in channels {
            out.extend(&channel[t].to_le_bytes()[..3]);
        }
    }
    out
}
