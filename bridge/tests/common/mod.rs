// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright 2026 The OPY format authors

//! Helpers shared by the tests: a host, reduced to what it does with a bridge.
#![allow(dead_code)]

#[path = "../../../decoder/tests/common/mod.rs"]
pub mod format;

pub mod bursts;

use bridge_api::{FormatBridgeBox, RDecodedFrame, REvent, RInputTransport, RPushResult};
use format::{identity, uvs, Samples};
use opy_bridge::MAX_HELD;
use opy_decoder::{Decoder, Error, Piece, Recovery};

/// Most streams of the tests claim no level.
pub fn new_bridge(strict: bool) -> FormatBridgeBox {
    let mut bridge = opy_bridge::new_bridge(strict);
    assert!(bridge.configure("without_level".into(), "try".into()));
    bridge
}

pub fn push(bridge: &mut FormatBridgeBox, data: &[u8]) -> RPushResult {
    bridge.push_packet(data.into(), RInputTransport::Raw, 0)
}

/// Where the blocks of a file end, `OPY1` first.
pub fn cuts(file: &[u8]) -> Vec<usize> {
    let mut cuts = vec![4];
    while let Some((code, length, start)) =
        opy_bridge::framing::block_header(&file[*cuts.last().unwrap()..]).unwrap()
    {
        let check = if code == 3 { 4 } else { 2 };
        cuts.push(cuts.last().unwrap() + start + length as usize + check);
    }
    cuts
}

/// Pushes `data` in pieces of `size` bytes; no error is expected.
pub fn play_by(bridge: &mut FormatBridgeBox, data: &[u8], size: usize) -> Vec<RDecodedFrame> {
    let mut frames = Vec::new();
    for piece in data.chunks(size) {
        let result = push(bridge, piece);
        assert_eq!(result.error_message.as_str(), "");
        assert!(!result.did_reset);
        frames.extend(result.frames);
    }
    frames
}

pub fn play(data: &[u8]) -> Vec<RDecodedFrame> {
    play_by(&mut new_bridge(true), data, data.len())
}

/// The header of a file, with its PROGRAMME if it has one, then its units.
pub fn header_and_units(file: &[u8]) -> (&[u8], Vec<&[u8]>) {
    let cuts = cuts(file);
    let is_unit = |cut: usize| file.get(cut) == Some(&3);
    let first = cuts.iter().position(|&cut| is_unit(cut)).unwrap();
    let units = cuts[first..].windows(2).map(|cut| &file[cut[0]..cut[1]]).collect();
    (&file[..cuts[first]], units)
}

/// A host that asks for each unit until nothing is left of it.
pub fn play_in_slices(bridge: &mut FormatBridgeBox, units: &[&[u8]]) -> Vec<Vec<RDecodedFrame>> {
    let mut slices = Vec::new();
    for unit in units {
        // The frames of one cut short come with the empty packet only.
        let mut data = *unit;
        loop {
            let result = push(bridge, data);
            assert_eq!(result.error_message.as_str(), "");
            if result.frames.is_empty() && data.is_empty() {
                break;
            }
            data = &[];
            if !result.frames.is_empty() {
                slices.push(result.frames.into_iter().collect());
            }
        }
    }
    slices
}

pub fn joined(slices: Vec<Vec<RDecodedFrame>>) -> Vec<RDecodedFrame> {
    slices.into_iter().flatten().collect()
}

/// The samples of the frames, by channel.
pub fn samples_of<'a>(frames: impl IntoIterator<Item = &'a RDecodedFrame>) -> Samples {
    let mut samples = Samples::new();
    for frame in frames {
        let channels = frame.channel_count as usize;
        assert_eq!(frame.pcm.len(), channels * frame.sample_count as usize);
        assert_eq!(frame.channel_labels.len(), channels);
        samples.resize(channels, Vec::new());
        for (index, &sample) in frame.pcm.iter().enumerate() {
            samples[index % channels].push(sample);
        }
    }
    samples
}

/// Everything a frame says, to compare two of them.
pub fn text(frames: &[RDecodedFrame]) -> Vec<String> {
    let describe = |frame: &RDecodedFrame| {
        let metadata: Vec<String> = frame
            .metadata
            .iter()
            .map(|m| {
                let names: Vec<_> =
                    m.name_updates.iter().map(|n| (n.id, n.name.as_str())).collect();
                let objects: Vec<_> = m.object_channels.iter().map(|o| (o.id, o.channel)).collect();
                let gains: Vec<_> =
                    m.channel_gains.iter().map(|g| (g.channel, g.gain_db)).collect();
                format!("{} {:?} {objects:?} {gains:?} {names:?}", m.sample_pos, m.events)
            })
            .collect();
        format!(
            "{} {} {:?} {:?} {metadata:?} {:?} {}",
            frame.sampling_frequency,
            frame.sample_count,
            frame.pcm,
            frame.channel_labels,
            frame.dialogue_level,
            frame.is_new_segment
        )
    };
    frames.iter().map(describe).collect()
}

/// What the checks of the units take from the header of a file.
pub fn identity_of(file: &[u8]) -> Vec<u8> {
    let (_, length, start) = opy_bridge::framing::block_header(&file[4..]).unwrap().unwrap();
    identity(&file[4 + start..][..length as usize]).unwrap()
}

/// What the checks of the units take from any payload of a HEAD, even one that stops early:
/// all that comes before the fields that are left out.
pub fn identity_of_any(head: &[u8]) -> Vec<u8> {
    let mut ends = (0..head.len()).filter(|&at| head[at] < 0x80).map(|at| at + 1);
    let before = ends.nth(6).unwrap_or(head.len());
    identity(head).unwrap_or_else(|| head[..before].to_vec())
}

/// The samples with silence in units `units`.
pub fn without(samples: &Samples, units: std::ops::Range<usize>, unit_size: usize) -> Samples {
    let mut samples = samples.clone();
    for samples in &mut samples {
        let total = samples.len();
        samples[units.start * unit_size..total.min(units.end * unit_size)].fill(0);
    }
    samples
}

/// Writes the length of the block that starts at `at` again, larger by `more`.
pub fn lengthen(bytes: &mut Vec<u8>, at: usize, more: u64) {
    let (code, length, start) = opy_bridge::framing::block_header(&bytes[at..]).unwrap().unwrap();
    bytes.splice(at..at + start, uvs(&[code, length + more]));
}

/// What is played of `bytes`, given in pieces and then ended by an empty packet,
/// and how many packets had an error.
pub fn play_to_the_end(
    bridge: &mut FormatBridgeBox,
    bytes: &[u8],
    size: usize,
) -> (Samples, usize) {
    let (frames, told) = frames_to_the_end(bridge, bytes, size);
    (samples_of(&frames), told)
}

pub fn frames_to_the_end(
    bridge: &mut FormatBridgeBox,
    bytes: &[u8],
    size: usize,
) -> (Vec<RDecodedFrame>, usize) {
    let (mut frames, mut told) = (Vec::new(), 0);
    for piece in bytes.chunks(size).chain([&[][..]]) {
        let result = push(bridge, piece);
        told += usize::from(!result.error_message.is_empty());
        frames.extend(result.frames);
    }
    (frames, told)
}

/// Changes one of the first fields of a HEAD.
pub fn set_head_field(head: &mut Vec<u8>, field: usize, value: u64) {
    let mut at = 0;
    (0..field).for_each(|_| at += opy_bridge::framing::uv(&head[at..]).unwrap().unwrap().1);
    let (_, size) = opy_bridge::framing::uv(&head[at..]).unwrap().unwrap();
    head.splice(at..at + size, uvs(&[value]));
}

/// What the reference decoder makes of a damaged file, up to its last good unit.
pub fn recover(file: &[u8]) -> Option<Samples> {
    let (mut samples, end) = recover_to_the_end(file)?;
    samples.iter_mut().for_each(|samples| samples.truncate(end));
    Some(samples)
}

/// The same with all that comes after the last whole unit, and where that one ends.
pub fn recover_to_the_end(file: &[u8]) -> Option<(Samples, usize)> {
    recover_up_to_a_defect(file).map(|(samples, end, _)| (samples, end))
}

/// The same, and the defect that stops it, if there is one.
pub fn recover_up_to_a_defect(file: &[u8]) -> Option<(Samples, usize, Option<Error>)> {
    let mut recovery = Recovery::open(file).ok()?;
    let has_programme = recovery.programme().ok()?.is_some();
    let mut decoder = Decoder::new(recovery.head(), &format::any_level()).unwrap();
    let mut samples = vec![Vec::new(); recovery.head().elements()];
    let (mut known, mut end) = (false, 0);
    let defect = loop {
        let piece = match recovery.next_piece() {
            Ok(Some(piece)) => piece,
            end => break end.err(),
        };
        let silent = |samples: &mut Samples, count: usize| {
            samples.iter_mut().for_each(|samples| samples.resize(samples.len() + count, 0));
        };
        let decoded = match &piece {
            Piece::Unit(unit) => {
                known = true;
                decoder.decode(unit)
            }
            Piece::Damaged(unit) => {
                let lost = unit.motion_is_lost() && has_programme;
                if !std::mem::replace(&mut known, !lost) && lost {
                    silent(&mut samples, unit.count);
                    continue;
                }
                decoder.decode_damaged(unit)
            }
            Piece::Missing { count, .. } => {
                known = false;
                silent(&mut samples, *count as usize);
                continue;
            }
        };
        let decoded = match decoded {
            Ok(decoded) => decoded,
            Err(error) => break Some(error),
        };
        for (element, samples) in samples.iter_mut().enumerate() {
            samples.extend(decoded.samples(element).unwrap());
        }
        if let Piece::Unit(_) = piece {
            end = samples[0].len();
        }
    };
    Some((samples, end, defect))
}

pub type Point = [f64; 3];

/// An object in the host: the rules of its ramps, one sample after the other.
#[derive(Clone, Default)]
pub struct Follower {
    pub waiting: Vec<REvent>,
    from: (Point, Point),
    to: (Point, Point),
    now: (Point, Point),
    pub begin: u64,
    length: u64,
    moving: bool,
    /// The last position told, and until when it makes the object move.
    stated: Option<Point>,
    pub moved_until: u64,
    /// Events started before their sample.
    pub early: usize,
}

impl Follower {
    /// Takes an event at the start of a block: it waits for its sample, unless there
    /// are too many.
    pub fn take(&mut self, event: &REvent, now: u64) {
        let last = self.stated.get_or_insert(event.pos);
        if distance(last, &event.pos) > 1e-3 {
            *last = event.pos;
            self.moved_until = event.sample_pos + u64::from(event.ramp_duration);
        }
        if self.waiting.len() == MAX_HELD {
            let earliest = self.waiting.iter_mut().min_by_key(|event| event.sample_pos).unwrap();
            earliest.sample_pos = now;
            self.early += 1;
            self.step(now);
        }
        self.waiting.push(event.clone());
    }

    pub fn step(&mut self, t: u64) -> (Point, Point) {
        // A ramp ends on its last sample; a new one starts from where the
        // object was on the sample before.
        if self.moving && t >= self.begin + self.length {
            self.moving = false;
            self.now = self.to;
        }
        while let Some(index) = self.waiting.iter().position(|event| event.sample_pos <= t) {
            let event = self.waiting.remove(index);
            if (event.pos, event.size) != self.to {
                self.from = self.now;
                self.to = (event.pos, event.size);
                (self.begin, self.length, self.moving) = (t, event.ramp_duration.into(), true);
            }
        }
        if self.moving {
            let part = match self.length {
                0 => 1.0,
                length => (t - self.begin) as f64 / length as f64,
            };
            let mix = |a: Point, b: Point| std::array::from_fn(|i| a[i] + (b[i] - a[i]) * part);
            self.now = (mix(self.from.0, self.to.0), mix(self.from.1, self.to.1));
        }
        self.now
    }
}

pub fn distance(a: &Point, b: &Point) -> f64 {
    (0..3).map(|i| (a[i] - b[i]).powi(2)).sum::<f64>().sqrt()
}
