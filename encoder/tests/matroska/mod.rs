// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright 2026 The OPY format authors

//! Reads back the track of a Matroska file.
#![allow(dead_code)]

/// The stream in the track: its start, then its units.
pub fn stream(file: &[u8]) -> Vec<u8> {
    let mut reader = opy_matroska::Reader::open(std::io::Cursor::new(file)).unwrap();
    let mut stream = reader.codec_private().to_vec();
    while let Some(block) = reader.next_block().unwrap() {
        stream.extend(block.data);
    }
    stream
}

/// The time of the first unit, in nanoseconds.
pub fn first_time(file: &[u8]) -> i64 {
    let mut reader = opy_matroska::Reader::open(std::io::Cursor::new(file)).unwrap();
    reader.next_block().unwrap().unwrap().time
}
