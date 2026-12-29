// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright 2026 The OPY format authors

//! Plays files as a host does, and tells how long the calls take:
//! `cargo run --release --example measure -- [--hash FOLDER] FILE...`
//!
//! The hash is that of `opy hash`, over the samples of each channel in turn.
//! They come together, so each channel waits in a file of FOLDER, which is
//! removed afterwards: four bytes a sample.

use bridge_api::RInputTransport;
use std::fs::File;
use std::io::{BufReader, BufWriter, Error, Read, Result, Write};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

/// Bytes given at once, as a host reads a file.
const PIECE: usize = 16_384;

fn main() -> Result<()> {
    let mut arguments = std::env::args().skip(1).peekable();
    let folder = arguments.next_if(|argument| argument == "--hash").and_then(|_| arguments.next());
    for path in arguments {
        measure(&path, folder.as_deref().map(Path::new))?;
    }
    Ok(())
}

fn measure(path: &str, folder: Option<&Path>) -> Result<()> {
    let mut file = File::open(path)?;
    let mut bridge = opy_bridge::new_bridge(true);
    let mut channels = folder.map(Channels::new).transpose()?;
    let mut calls = Vec::new();
    let (mut length, mut frames, mut width, mut rate) = (0u64, 0, 0, 0);
    let mut piece = vec![0; PIECE];
    loop {
        // Empty packets say that this is the end, until nothing more comes.
        let read = file.read(&mut piece)?;
        let start = Instant::now();
        let result = bridge.push_packet(piece[..read].into(), RInputTransport::Raw, 0);
        let time = start.elapsed();
        if !result.error_message.is_empty() {
            println!("{path}: {}", result.error_message);
        }
        if !result.frames.is_empty() {
            calls.push(time);
        }
        if read == 0 && result.frames.is_empty() {
            break;
        }
        frames += result.frames.len();
        for frame in &result.frames {
            (width, rate) = (frame.channel_count as usize, frame.sampling_frequency);
            length += u64::from(frame.sample_count);
            if let Some(channels) = &mut channels {
                channels.add(&frame.pcm, width)?;
            }
        }
    }
    calls.sort_unstable();
    let total: Duration = calls.iter().sum();
    let hash = match channels {
        Some(channels) => format!(", hash {:016x}", channels.hash()?),
        None => String::new(),
    };
    println!(
        "{path}: {width} channels, {length} samples, {frames} frames{hash}; \
         {} calls that play, median {:.1?}, longest {:.1?}, {:.2} % of real time",
        calls.len(),
        calls.get(calls.len() / 2).copied().unwrap_or_default(),
        calls.last().copied().unwrap_or_default(),
        100.0 * total.as_secs_f64() * f64::from(rate) / length.max(1) as f64,
    );
    Ok(())
}

/// One file for each channel.
struct Channels {
    folder: PathBuf,
    files: Vec<BufWriter<File>>,
}

impl Channels {
    /// In a folder of its own, so that no file is ever replaced.
    fn new(folder: &Path) -> Result<Self> {
        let folder = folder.join(format!("opy-measure-{}", std::process::id()));
        std::fs::create_dir(&folder)?;
        Ok(Channels { folder, files: Vec::new() })
    }

    fn path(&self, channel: usize) -> PathBuf {
        self.folder.join(channel.to_string())
    }

    fn add(&mut self, samples: &[i32], width: usize) -> Result<()> {
        while self.files.len() < width {
            self.files.push(BufWriter::new(File::create_new(self.path(self.files.len()))?));
        }
        if self.files.len() != width {
            return Err(Error::other("the number of channels changes: no hash"));
        }
        for frame in samples.chunks_exact(width) {
            for (file, sample) in self.files.iter_mut().zip(frame) {
                file.write_all(&sample.to_le_bytes())?;
            }
        }
        Ok(())
    }

    fn hash(mut self) -> Result<u64> {
        let mut hash = 0xcbf2_9ce4_8422_2325_u64;
        for channel in 0..self.files.len() {
            self.files[channel].flush()?;
            for byte in BufReader::new(File::open(self.path(channel))?).bytes() {
                hash = (hash ^ u64::from(byte?)).wrapping_mul(0x0100_0000_01b3);
            }
        }
        Ok(hash)
    }
}

impl Drop for Channels {
    fn drop(&mut self) {
        if let Err(error) = std::fs::remove_dir_all(&self.folder) {
            eprintln!("{}: {error}", self.folder.display());
        }
    }
}
