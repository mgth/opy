// SPDX-License-Identifier: Apache-2.0
// Copyright 2026 The OPY format authors

//! Writes a file with one track.

use crate::ebml::*;
use crate::language::is_well_formed;
use crate::MAX_CODEC_PRIVATE;
use std::fmt;
use std::io::{self, Seek, SeekFrom, Write};

/// `TimestampScale`: a tick is a millisecond.
const TICK: u64 = 1_000_000;
/// A Cluster is closed once it spans this many ticks.
const CLUSTER_TICKS: u64 = 1_000;
/// It is closed earlier if the next Block would make it larger than this, as
/// RFC 9559 recommends. Only a Cluster of one Block may be larger.
const CLUSTER_BYTES: u64 = 5_000_000;
/// The number of the track.
const NUMBER: u64 = 1;
/// Free bytes after the Tracks: a program that changes the language, say, can
/// write them again in place.
const ROOM: usize = 1024;

/// What the header of the stream says of the track.
#[derive(Debug, Clone)]
pub struct Track<'a> {
    /// The bytes of the stream before its first unit.
    pub codec_private: &'a [u8],
    /// Hz.
    pub sample_rate: u32,
    /// Bits per sample.
    pub bit_depth: u32,
    /// The most samples in a unit, U.
    pub unit_size: u64,
    /// The level that the stream claims, 0 for none: it bounds the Blocks, see
    /// [`largest_block`](crate::largest_block).
    pub level: u8,
    /// Sample of the picture clock at which sample 0 plays, from PROGRAMME. If
    /// it is negative the track starts at 0, and the picture is to be delayed.
    pub start: i64,
    /// The language of the track, see [`track_language`](crate::track_language).
    /// A text that is not a well-formed BCP 47 tag counts as `und`.
    pub language: &'a str,
    /// Name and version of the program that writes the file.
    pub application: &'a str,
}

/// Longest stream, in samples.
const LONGEST: u64 = 1 << 40;

/// Writes the units of one stream, in order and with nothing missing.
#[derive(Debug)]
pub struct Writer<W> {
    out: W,
    sample_rate: u64,
    unit_size: u64,
    largest_block: usize,
    /// Where the first unit starts, in samples.
    start: u64,
    /// Samples of the units written.
    written: u64,
    /// Where the Segment begins; positions inside it count from its data.
    segment: u64,
    /// Bytes of data of the Segment.
    length: u64,
    /// The Cluster not written yet, and its first tick.
    cluster: Vec<u8>,
    cluster_start: u64,
    /// The first tick and the position of every Cluster.
    cues: Vec<(u64, u64)>,
    /// The positions of Info and Tracks.
    info_at: u64,
    tracks_at: u64,
    /// Where the output has the Duration, and the content of `CodecPrivate`:
    /// both may change at the end.
    duration_at: u64,
    private_at: u64,
    codec_private: Vec<u8>,
    /// An error left the output, or what is said here of it, incomplete.
    failed: bool,
}

/// A unit has more bytes than a Block may hold, see
/// [`largest_block`](crate::largest_block). It is the inner error of the
/// [`io::Error`] that [`Writer::write_unit`] returns.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct UnitTooLarge {
    /// Bytes of the unit, and of the blocks to be skipped that follow it.
    pub size: usize,
    /// The most that the level of the stream allows.
    pub allowed: usize,
}

impl fmt::Display for UnitTooLarge {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "a unit of {} bytes, too large for a Matroska track (at most {} here): the stream \
             needs shorter units",
            self.size, self.allowed
        )
    }
}

impl std::error::Error for UnitTooLarge {}

fn invalid(message: &str) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidInput, message)
}

impl<W: Write + Seek> Writer<W> {
    /// Writes everything before the first unit.
    pub fn new(mut out: W, track: &Track) -> io::Result<Self> {
        let sample_rate = u64::from(track.sample_rate);
        if sample_rate == 0 || !(1..=1 << 32).contains(&track.unit_size) {
            return Err(invalid("sample rate or unit out of range"));
        }
        let first = track.start.max(0) as u64;
        // Readers count times in nanoseconds, on 64 signed bits.
        let end = u128::from(first + LONGEST) * 1_000_000_000 / u128::from(sample_rate);
        if end >= i64::MAX as u128 {
            return Err(invalid("a start out of range"));
        }
        if track.codec_private.len() > MAX_CODEC_PRIVATE {
            return Err(invalid("too much data before the first unit for Matroska"));
        }

        let mut ebml = Vec::new();
        put_uint(&mut ebml, HEADER_VERSION, 1)?;
        put_uint(&mut ebml, HEADER_READ_VERSION, 1)?;
        put_uint(&mut ebml, LONGEST_ID, 4)?;
        put_uint(&mut ebml, LONGEST_SIZE, 8)?;
        put(&mut ebml, FORMAT, b"matroska")?;
        put_uint(&mut ebml, FORMAT_VERSION, 4)?;
        put_uint(&mut ebml, FORMAT_READ_VERSION, 2)?;

        let mut info = Vec::new();
        put_uint(&mut info, INFO_TICK, TICK)?;
        put_float(&mut info, INFO_DURATION, 0.)?; // see `finish`
        let duration_at = info.len() as u64 - 8;
        put(&mut info, INFO_LIBRARY, track.application.as_bytes())?;
        put(&mut info, INFO_PROGRAM, track.application.as_bytes())?;

        let mut audio = Vec::new();
        put_float(&mut audio, AUDIO_RATE, f64::from(track.sample_rate))?;
        put_uint(&mut audio, AUDIO_CHANNELS, 2)?; // says nothing of the stream
        put_uint(&mut audio, AUDIO_BITS, u64::from(track.bit_depth))?;

        let mut entry = Vec::new();
        put_uint(&mut entry, TRACK_NUMBER, NUMBER)?;
        put_uint(&mut entry, TRACK_UNIQUE_ID, uid(track))?;
        put_uint(&mut entry, TRACK_KIND, 2)?; // audio
        put_uint(&mut entry, TRACK_LACING, 0)?;
        if track.language.eq_ignore_ascii_case("mul") {
            put(&mut entry, TRACK_LANGUAGE, b"mul")?;
        } else {
            put(&mut entry, TRACK_LANGUAGE, b"und")?;
            let unstated = track.language.eq_ignore_ascii_case("und");
            // Readers of this one ignore the other.
            if !unstated && is_well_formed(track.language) {
                put(&mut entry, TRACK_LANGUAGE_TAG, track.language.as_bytes())?;
            }
        }
        let duration = (track.unit_size * 1_000_000_000 + sample_rate / 2) / sample_rate;
        put_uint(&mut entry, TRACK_UNIT_DURATION, duration)?;
        put(&mut entry, TRACK_CODEC, crate::CODEC_ID.as_bytes())?;
        put(&mut entry, TRACK_CODEC_DATA, track.codec_private)?;
        let private_at = (entry.len() - track.codec_private.len()) as u64;
        put(&mut entry, TRACK_AUDIO, &audio)?;
        let mut tracks = Vec::new();
        put(&mut tracks, TRACK, &entry)?;

        let segment = out.stream_position()? + element_length(HEADER, ebml.len());
        let mut writer = Writer {
            out,
            sample_rate,
            unit_size: track.unit_size,
            largest_block: crate::largest_block(track.level),
            start: first,
            written: 0,
            segment,
            length: 0,
            cluster: Vec::new(),
            cluster_start: 0,
            cues: Vec::new(),
            info_at: 0,
            tracks_at: 0,
            duration_at: 0,
            private_at: 0,
            codec_private: Vec::new(),
            failed: false,
        };
        writer.info_at = SEEKS_LENGTH;
        writer.tracks_at = writer.info_at + element_length(INFO, info.len());
        append(&mut writer.codec_private, track.codec_private)?;
        let data = segment + element_length(SEGMENT, 0);
        writer.duration_at = data + writer.info_at + element_length(INFO, 0) + duration_at;
        let entry_at = writer.tracks_at + element_length(TRACKS, 0);
        writer.private_at = data + entry_at + element_length(TRACK, 0) + private_at;

        let mut start = Vec::new();
        put(&mut start, HEADER, &ebml)?;
        put_id(&mut start, SEGMENT)?;
        put_size(&mut start, UNKNOWN)?; // see `finish`
        writer.out.write_all(&start)?;
        // The place of the two other entries stays free until they are known.
        let mut start = seek_head(&[(INFO, writer.info_at), (TRACKS, writer.tracks_at)])?;
        let free = SEEKS_LENGTH - start.len() as u64 - element_length(FILLER, 0);
        put(&mut start, FILLER, &vec![0; free as usize])?;
        put(&mut start, INFO, &info)?;
        put(&mut start, TRACKS, &tracks)?;
        put(&mut start, FILLER, &[0; ROOM])?;
        writer.put_in_segment(&start)?;
        Ok(writer)
    }

    /// Writes the next unit: its UNIT block, and the blocks to be skipped that
    /// follow it. `samples` is its K, from 1 to U. A unit that is too large is
    /// refused with [`UnitTooLarge`], and nothing of it is written. After an
    /// error of the output or of the memory, the file cannot be completed: every
    /// later call fails.
    pub fn write_unit(&mut self, unit: &[u8], samples: u64) -> io::Result<()> {
        self.check()?;
        if !(1..=self.unit_size).contains(&samples) || samples > LONGEST - self.written {
            return Err(invalid("a unit of the wrong length, or one too many"));
        }
        if unit.len() > self.largest_block {
            let error = UnitTooLarge { size: unit.len(), allowed: self.largest_block };
            return Err(io::Error::new(io::ErrorKind::InvalidInput, error));
        }
        self.failed = true;
        self.add_unit(unit, samples)?;
        self.failed = false;
        Ok(())
    }

    fn check(&self) -> io::Result<()> {
        if self.failed {
            return Err(io::Error::other("the file is incomplete since an earlier error"));
        }
        Ok(())
    }

    fn add_unit(&mut self, unit: &[u8], samples: u64) -> io::Result<()> {
        let start = ticks(self.start + self.written, self.sample_rate);
        self.written += samples;
        let end = ticks(self.start + self.written, self.sample_rate);
        // A Block and its group add less than 64 bytes to the unit.
        let size = self.cluster.len() as u64 + unit.len() as u64 + 64;
        let full = start - self.cluster_start >= CLUSTER_TICKS || size > CLUSTER_BYTES;
        if !self.cluster.is_empty() && full {
            self.end_cluster()?;
        }
        if self.cluster.is_empty() {
            self.cluster_start = start;
            put_uint(&mut self.cluster, CLUSTER_START, start)?;
        }

        // Track number, timestamp in the Cluster, flags.
        let [high, low] = ((start - self.cluster_start) as i16).to_be_bytes();
        let header = [0x80 | NUMBER as u8, high, low, 0];
        let length = (header.len() + unit.len()) as u64;
        if samples == self.unit_size {
            const KEYFRAME: u8 = 0x80;
            put_id(&mut self.cluster, CLUSTER_BLOCK)?;
            put_size(&mut self.cluster, length)?;
            append(&mut self.cluster, &[header[0], high, low, KEYFRAME])?;
            append(&mut self.cluster, unit)?;
        } else {
            // 0 for a unit shorter than a tick, perhaps.
            let mut duration = Vec::new();
            put_uint(&mut duration, GROUP_DURATION, end - start)?;
            put_id(&mut self.cluster, CLUSTER_GROUP)?;
            let block = element_length(GROUP_BLOCK, length as usize);
            put_size(&mut self.cluster, block + duration.len() as u64)?;
            put_id(&mut self.cluster, GROUP_BLOCK)?;
            put_size(&mut self.cluster, length)?;
            append(&mut self.cluster, &header)?;
            append(&mut self.cluster, unit)?;
            append(&mut self.cluster, &duration)?;
        }
        Ok(())
    }

    /// Changes `CodecPrivate`, for a header that states what is only known once
    /// the units are written. The length must be the same.
    pub fn set_codec_private(&mut self, codec_private: &[u8]) -> io::Result<()> {
        if codec_private.len() != self.codec_private.len() {
            return Err(invalid("a CodecPrivate of another length"));
        }
        self.codec_private.copy_from_slice(codec_private);
        Ok(())
    }

    /// Writes the Cues, the index of the Clusters and what was left open, once
    /// every unit is there. There must be one at least.
    pub fn finish(mut self) -> io::Result<W> {
        self.check()?;
        if self.written == 0 {
            return Err(invalid("a track without units"));
        }
        self.end_cluster()?;
        let mut cues = Vec::new();
        for &(time, position) in &self.cues {
            let mut positions = Vec::new();
            put_uint(&mut positions, CUE_PLACE_TRACK, NUMBER)?;
            put_uint(&mut positions, CUE_PLACE_CLUSTER, position)?;
            let mut point = Vec::new();
            put_uint(&mut point, CUE_START, time)?;
            put(&mut point, CUE_PLACE, &positions)?;
            put(&mut cues, CUE, &point)?;
        }
        let cues_at = self.length;
        self.put_element(CUES, &cues)?;
        drop(cues);

        // RFC 9559, section 6.3: two SeekHeads at most, which name together
        // every element of the Segment. The second one has the Clusters only.
        let mut clusters = Vec::new();
        for &(_, position) in &self.cues {
            put_seek(&mut clusters, CLUSTER, position)?;
        }
        let clusters_at = self.length;
        self.put_element(SEEKS, &clusters)?;

        let mut start = Vec::new();
        put_id(&mut start, SEGMENT)?;
        put_size(&mut start, self.length)?;
        let entries =
            [(INFO, self.info_at), (TRACKS, self.tracks_at), (CUES, cues_at), (SEEKS, clusters_at)];
        append(&mut start, &seek_head(&entries)?)?;
        let duration = (self.start + self.written) as f64 * 1000. / self.sample_rate as f64;
        let changes = [
            (self.segment, &start[..]),
            (self.duration_at, &duration.to_be_bytes()),
            (self.private_at, &self.codec_private),
        ];
        for (position, data) in changes {
            self.out.seek(SeekFrom::Start(position))?;
            self.out.write_all(data)?;
        }
        self.out.seek(SeekFrom::End(0))?;
        self.out.flush()?;
        Ok(self.out)
    }

    fn put_in_segment(&mut self, data: &[u8]) -> io::Result<()> {
        self.length += data.len() as u64;
        self.out.write_all(data)
    }

    fn put_element(&mut self, id: u32, data: &[u8]) -> io::Result<()> {
        let mut header = Vec::new();
        put_id(&mut header, id)?;
        put_size(&mut header, data.len() as u64)?;
        self.put_in_segment(&header)?;
        self.put_in_segment(data)
    }

    fn end_cluster(&mut self) -> io::Result<()> {
        self.cues.try_reserve(1).map_err(|_| io::ErrorKind::OutOfMemory)?;
        self.cues.push((self.cluster_start, self.length));
        let mut cluster = std::mem::take(&mut self.cluster);
        self.put_element(CLUSTER, &cluster)?;
        cluster.clear();
        self.cluster = cluster; // for its memory
        Ok(())
    }
}

/// The size that means "unknown", on eight bytes.
const UNKNOWN: u64 = MAX_NUMBER;

/// Sample `position` in ticks, rounded to the nearest.
fn ticks(position: u64, sample_rate: u64) -> u64 {
    let (position, sample_rate) = (u128::from(position), u128::from(sample_rate));
    ((position * 1000 + sample_rate / 2) / sample_rate) as u64
}

/// Bytes that `put` writes for `size` bytes of data.
fn element_length(id: u32, size: usize) -> u64 {
    4 - u64::from(id.leading_zeros() / 8) + 8 + size as u64
}

/// Bytes of the first SeekHead, with its four entries: 12 and 4 x 42.
const SEEKS_LENGTH: u64 = 180;

/// A SeekHead. Its length does not depend on the positions.
fn seek_head(entries: &[(u32, u64)]) -> io::Result<Vec<u8>> {
    let mut seeks = Vec::new();
    for &(id, position) in entries {
        put_seek(&mut seeks, id, position)?;
    }
    let mut out = Vec::new();
    put(&mut out, SEEKS, &seeks)?;
    Ok(out)
}

/// An entry of a SeekHead: an element, by its ID of four bytes, and where it is.
fn put_seek(out: &mut Vec<u8>, id: u32, position: u64) -> io::Result<()> {
    let mut seek = Vec::new();
    put(&mut seek, SEEKS_ENTRY_ID, &id.to_be_bytes())?;
    put(&mut seek, SEEKS_ENTRY_POSITION, &position.to_be_bytes())?;
    put(out, SEEKS_ENTRY, &seek)
}

/// An identifier of the track, never 0. It is computed from the header, so
/// that the same stream always gives the same file.
fn uid(track: &Track) -> u64 {
    let hash = track.codec_private.iter().fold(0xcbf2_9ce4_8422_2325u64, |hash, &byte| {
        (hash ^ u64::from(byte)).wrapping_mul(0x0100_0000_01b3)
    });
    hash | 1
}
