// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright 2026 The OPY format authors

//! 24-bit WAV files: RIFF, and its 64-bit forms RF64 and BW64.

use std::fs::File;
use std::io::{self, Read, Seek, SeekFrom};
use std::path::Path;

use crate::programme::Label;
use crate::source::Source;

const BYTES_PER_SAMPLE: usize = 3;
const FORMAT_PCM: u16 = 1;
const FORMAT_EXTENSIBLE: u16 = 0xFFFE;
/// In the 32-bit size fields: the size is stated elsewhere, or unknown.
const SIZE_UNSTATED: u32 = u32::MAX;
/// The sub-format of integer samples in an extensible format.
const PCM_GUID: [u8; 16] = [
    1, 0, 0, 0, 0, 0, 0x10, 0, 0x80, 0, 0, 0xAA, 0, 0x38, 0x9B, 0x71,
];
/// Most entries accepted in the size table of a ds64 chunk.
const MAX_TABLE: u32 = 1024;

/// The loudspeakers of a channel mask, from its lowest bit, by label of 6.2.
/// Empty where no label says the same: at the top, at the back, in the middle. The two at the back are Ls and Rs if there are no side ones.
const SPEAKERS: [&str; 18] = [
    "L", "R", "C", "LFE", "Lb", "Rb", "Lsc", "Rsc", "Cb", "Ls", "Rs", "Tc", "Tfl", "Tfc", "Tfr",
    "Tbl", "", "Tbr",
];
const SIDES: u32 = 0x600;

struct WavFile {
    file: File,
    channels: usize,
    /// What each channel is; empty if the file does not tell.
    labels: Vec<Label>,
    sample_rate: u32,
    /// Position of the first sample in the file.
    data: u64,
    /// Samples per channel.
    total: u64,
}

fn invalid(message: impl Into<String>) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, message.into())
}

fn u16_at(bytes: &[u8], at: usize) -> u16 {
    u16::from_le_bytes(bytes[at..at + 2].try_into().expect("two bytes"))
}

fn u32_at(bytes: &[u8], at: usize) -> u32 {
    u32::from_le_bytes(bytes[at..at + 4].try_into().expect("four bytes"))
}

fn u64_at(bytes: &[u8], at: usize) -> u64 {
    u64::from_le_bytes(bytes[at..at + 8].try_into().expect("eight bytes"))
}

/// The 64-bit sizes of an RF64 or BW64 file, from its ds64 chunk (ITU-R
/// BS.2088).
struct LargeSizes {
    riff: u64,
    data: u64,
    /// Sizes of other chunks, in the order of their chunks.
    table: Vec<([u8; 4], u64)>,
}

impl LargeSizes {
    /// Reads the chunk that must come first, from the position of the file.
    fn read(file: &mut File) -> io::Result<LargeSizes> {
        let bad = || invalid("missing or incomplete ds64 chunk");
        // The chunk header, then three sizes and the length of the table.
        let mut fixed = [0; 36];
        file.read_exact(&mut fixed).map_err(|_| bad())?;
        let stated = u32_at(&fixed, 4);
        let entries = u32_at(&fixed, 32);
        if &fixed[..4] != b"ds64"
            || stated == SIZE_UNSTATED
            || entries > MAX_TABLE
            || stated < 28 + 12 * entries
        {
            return Err(bad());
        }
        let mut bytes = vec![0; 12 * entries as usize];
        file.read_exact(&mut bytes).map_err(|_| bad())?;
        let entry = |e: &[u8]| (e[..4].try_into().expect("four bytes"), u64_at(e, 4));
        Ok(LargeSizes {
            riff: u64_at(&fixed, 8),
            data: u64_at(&fixed, 16),
            table: bytes.as_chunks::<12>().0.iter().map(|e| entry(e)).collect(),
        })
    }

    /// The size of the next chunk of this name.
    fn take(&mut self, name: &[u8]) -> Option<u64> {
        let at = self.table.iter().position(|(n, _)| n == name)?;
        Some(self.table.remove(at).1)
    }
}

/// The length of audio data of unknown length that goes up to `end`: a
/// program that could not go back may have added a byte of padding.
fn unpadded(file: &mut File, body: u64, end: u64, frame: u64) -> io::Result<u64> {
    let length = end - body;
    // Only an odd payload is padded, with a zero.
    if length % frame != 1 || (length - 1).is_multiple_of(2) {
        return Ok(length);
    }
    let mut last = [0];
    file.seek(SeekFrom::Start(end - 1))?;
    file.read_exact(&mut last)?;
    Ok(length - u64::from(last[0] == 0))
}

impl WavFile {
    fn open(path: &Path) -> io::Result<WavFile> {
        let mut file = File::open(path)?;
        let file_size = file.metadata()?.len();
        let mut riff = [0; 12];
        file.read_exact(&mut riff)
            .map_err(|_| invalid("not a WAV file"))?;
        let large = matches!(&riff[..4], b"RF64" | b"BW64");
        if !(large || &riff[..4] == b"RIFF") || &riff[8..] != b"WAVE" {
            return Err(invalid("not a WAV file"));
        }

        let mut sizes = if large {
            Some(LargeSizes::read(&mut file)?)
        } else {
            None
        };
        let declared = match (u32_at(&riff, 4), &sizes) {
            (SIZE_UNSTATED, sizes) => sizes.as_ref().map(|s| s.riff),
            (size, _) => Some(size.into()),
        };
        // Where the container ends, or the file if that comes first or if the
        // writer could not state the size.
        let end = declared.map_or(file_size, |size| size.saturating_add(8).min(file_size));

        let mut format = None;
        let mut at = 12;
        loop {
            let mut head = [0; 8];
            if at + 8 > end {
                return Err(invalid("no audio data"));
            }
            file.seek(SeekFrom::Start(at))?;
            file.read_exact(&mut head)?;
            let name = &head[..4];
            let body = at + 8;
            let available = end - body;
            // `None`: unknown.
            let size = match (u32_at(&head, 4), &mut sizes) {
                (SIZE_UNSTATED, Some(sizes)) if name == b"data" => Some(sizes.data),
                (SIZE_UNSTATED, Some(sizes)) => sizes.take(name),
                (SIZE_UNSTATED, None) => None,
                (size, _) => Some(size.into()),
            };
            if name == b"data" {
                let Format {
                    channels,
                    sample_rate,
                    mask,
                } = format.ok_or_else(|| invalid("audio data before its format"))?;
                let frame = (channels * BYTES_PER_SAMPLE) as u64;
                let size = match size {
                    Some(size) => size,
                    None => unpadded(&mut file, body, end, frame)?,
                };
                if size > available {
                    return Err(invalid("audio data shorter than stated"));
                }
                if size % frame != 0 {
                    return Err(invalid("audio data ends within a sample"));
                }
                return Ok(WavFile {
                    file,
                    channels,
                    labels: labels(mask, channels),
                    sample_rate,
                    data: body,
                    total: size / frame,
                });
            }
            let size = size
                .filter(|&size| size <= available)
                .ok_or_else(|| invalid("a chunk goes past the end of the file"))?;
            if name == b"fmt " {
                let mut bytes = vec![0; size.min(40) as usize];
                file.read_exact(&mut bytes)?;
                format = Some(parse_format(&bytes, size)?);
            }
            // Chunks start at even positions.
            at = body + size + (size & 1);
        }
    }

    /// Reads interleaved samples and adds one list per channel to `out`.
    fn read(&mut self, start: u64, count: usize, out: &mut Vec<Vec<i32>>) -> io::Result<()> {
        let frame = self.channels * BYTES_PER_SAMPLE;
        // On a 32-bit target, a part of a large file may not fit in memory.
        let length = count.checked_mul(frame).ok_or_else(too_large)?;
        let mut bytes = Vec::new();
        bytes.try_reserve_exact(length).map_err(|_| too_large())?;
        bytes.resize(length, 0);
        let offset = start
            .checked_mul(frame as u64)
            .and_then(|skipped| self.data.checked_add(skipped))
            .ok_or_else(too_large)?;
        self.file.seek(SeekFrom::Start(offset))?;
        self.file.read_exact(&mut bytes)?;
        for channel in 0..self.channels {
            let samples = bytes.chunks_exact(frame).map(|f| {
                let b = &f[channel * BYTES_PER_SAMPLE..][..BYTES_PER_SAMPLE];
                i32::from_le_bytes([0, b[0], b[1], b[2]]) >> 8
            });
            let mut list = Vec::new();
            list.try_reserve_exact(count).map_err(|_| too_large())?;
            list.extend(samples);
            out.push(list);
        }
        Ok(())
    }
}

fn too_large() -> io::Error {
    io::Error::new(
        io::ErrorKind::OutOfMemory,
        "too many samples to read at once",
    )
}

#[derive(Clone, Copy)]
struct Format {
    channels: usize,
    sample_rate: u32,
    /// One bit per loudspeaker; 0 if not stated.
    mask: u32,
}

/// The labels of the channels, in order. None at all if the mask leaves a
/// channel without one, and none for a single channel: programs that split a
/// programme into files give the same mask to all of them.
fn labels(mask: u32, channels: usize) -> Vec<Label> {
    if channels < 2 || mask.count_ones() as usize != channels {
        return vec![];
    }
    let bits = (0..u32::BITS).filter(|bit| mask >> bit & 1 == 1);
    let label = |bit: u32| {
        let name = match SPEAKERS.get(bit as usize)? {
            &"Lb" if mask & SIDES == 0 => "Ls",
            &"Rb" if mask & SIDES == 0 => "Rs",
            name => name,
        };
        Label::from_name(name)
    };
    bits.map(label).collect::<Option<_>>().unwrap_or_default()
}

/// The format, after checking that the samples are 24-bit PCM.
fn parse_format(bytes: &[u8], size: u64) -> io::Result<Format> {
    if bytes.len() < 16 {
        return Err(invalid("incomplete format"));
    }
    let mut code = u16_at(bytes, 0);
    let mut mask = 0;
    if code == FORMAT_EXTENSIBLE {
        // The extension: its length, the valid bits, the channel mask and the
        // sub-format.
        let extension = if bytes.len() >= 40 {
            u16_at(bytes, 16)
        } else {
            0
        };
        if extension < 22 || 18 + u64::from(extension) > size {
            return Err(invalid("incomplete format"));
        }
        if !(1..=24).contains(&u16_at(bytes, 18)) {
            return Err(invalid("invalid number of valid bits"));
        }
        if bytes[24..40] == PCM_GUID {
            code = FORMAT_PCM;
        }
        mask = u32_at(bytes, 20);
    }
    let channels = usize::from(u16_at(bytes, 2));
    let frame = usize::from(u16_at(bytes, 12));
    let bits = u16_at(bytes, 14);
    if code != FORMAT_PCM || bits != 24 || channels == 0 || frame != channels * BYTES_PER_SAMPLE {
        return Err(invalid("only 24-bit integer samples are accepted"));
    }
    Ok(Format {
        channels,
        sample_rate: u32_at(bytes, 4),
        mask,
    })
}

/// The channels of one or several WAV files, in the order given.
pub struct WavSource {
    files: Vec<WavFile>,
}

impl WavSource {
    /// Opens the files and checks that they go together. The error names the
    /// file concerned.
    pub fn open<P: AsRef<Path>>(paths: &[P]) -> Result<WavSource, String> {
        let mut files: Vec<WavFile> = vec![];
        for path in paths {
            let path = path.as_ref();
            let file = WavFile::open(path).map_err(|e| format!("{}: {e}", path.display()))?;
            if let Some(first) = files.first() {
                if (file.total, file.sample_rate) != (first.total, first.sample_rate) {
                    return Err(format!(
                        "{}: {} samples at {} Hz, but the first file has {} at {} Hz",
                        path.display(),
                        file.total,
                        file.sample_rate,
                        first.total,
                        first.sample_rate
                    ));
                }
            }
            files.push(file);
        }
        if files.is_empty() {
            return Err("no input file".into());
        }
        Ok(WavSource { files })
    }

    /// Channels of each file.
    pub fn channels(&self) -> Vec<usize> {
        self.files.iter().map(|f| f.channels).collect()
    }
}

impl Source for WavSource {
    fn labels(&self) -> Vec<Option<Label>> {
        let of_file =
            |f: &WavFile| -> Vec<_> { (0..f.channels).map(|c| f.labels.get(c).copied()).collect() };
        self.files.iter().flat_map(of_file).collect()
    }

    fn elements(&self) -> usize {
        self.files.iter().map(|f| f.channels).sum()
    }

    fn sample_rate(&self) -> u32 {
        self.files[0].sample_rate
    }

    fn total(&self) -> u64 {
        self.files[0].total
    }

    fn read(&mut self, start: u64, count: usize) -> io::Result<Vec<Vec<i32>>> {
        let mut out = Vec::with_capacity(self.elements());
        for file in &mut self.files {
            file.read(start, count, &mut out)?;
        }
        Ok(out)
    }
}
