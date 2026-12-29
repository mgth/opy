// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright 2026 The OPY format authors

//! Reads the files side by side, and finds which elements and which source data are the
//! same in several of them.

use std::sync::atomic::{AtomicU64, Ordering};

use opy_decoder::{BlockType, Decoder, Limits, Programme, Role, Unit};
use opy_encoder::block::{Reader as Fields, StreamError};
use opy_encoder::header::HIGHEST_LEVEL;
use opy_encoder::level::bounds;
use opy_encoder::units::Recent;

use crate::input::{self, Packet, Start, Units};
use crate::parallel;

/// What tells two elements apart.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum What {
    Sound = 0,
    Motion = 1,
}

/// The number of a file, and that of an element or of a source in it.
pub type Of = (usize, usize);

/// Two elements of different files that may be the same one.
#[derive(Debug)]
pub struct Pair {
    pub first: Of,
    pub second: Of,
    /// The first sample that differs, times two, plus what differs there.
    differs: AtomicU64,
}

impl Pair {
    /// Where the two differ first; `None` if they are the same.
    pub fn difference(&self) -> Option<(u64, What)> {
        match self.differs.load(Ordering::Relaxed) {
            u64::MAX => None,
            place if place % 2 == 0 => Some((place / 2, What::Sound)),
            place => Some((place / 2, What::Motion)),
        }
    }

    fn differ(&self, sample: u64, what: What) {
        self.differs
            .fetch_min(sample * 2 + what as u64, Ordering::Relaxed);
    }
}

/// What the first pass over the files finds.
pub struct Comparison {
    /// Every pair of elements of the same kind that may be shared.
    pub pairs: Vec<Pair>,
    /// Sources of two files that hold the same data.
    pub same_sources: Vec<[Of; 2]>,
    /// Units, and samples of each element.
    pub units: u64,
    pub total: u64,
    /// The most units that begin in one second; if no level allows as many, only that is
    /// told.
    pub units_per_second: u64,
    /// The most bytes of one unit, over all files, that are not coded sound.
    pub most_metadata: u64,
}

/// Whether an element is part of a dialogue. It is then never shared: the listener may
/// change its level in one language alone.
pub fn is_voice(programme: &Programme, element: usize) -> bool {
    let dialogues = programme.groups.iter().filter(|g| g.role == Role::Dialogue);
    dialogues
        .flat_map(|g| &g.elements)
        .any(|&e| usize::from(e) == element)
}

/// The next unit of every file, or `None` at the end of all of them.
pub fn read_together(starts: &[Start], units: &mut [Units]) -> Result<Option<Vec<Packet>>, String> {
    let read = starts
        .iter()
        .zip(units)
        .map(|(start, units)| units.next(start));
    let packets = read.collect::<Result<Vec<_>, _>>()?;
    let Some(first) = &packets[0] else {
        return match packets.iter().position(Option::is_some) {
            None => Ok(None),
            Some(longer) => Err(lengths(&starts[longer], &starts[0])),
        };
    };
    for (packet, start) in packets.iter().zip(starts).skip(1) {
        match packet {
            None => return Err(lengths(&starts[0], start)),
            Some(packet) if packet.count != first.count => {
                return Err(format!(
                    "unit {} has {} samples in {} and {} in {}: the units must be cut at the same \
                     places. If only the last one differs, the files have not the same length. \
                     Encode one again, with the length, `--unit-size` and `--cut-at` of the other",
                    first.index, first.count, starts[0].name, packet.count, start.name
                ))
            }
            Some(_) => {}
        }
    }
    Ok(packets.into_iter().collect())
}

fn lengths(longer: &Start, shorter: &Start) -> String {
    format!(
        "{} is longer than {}: all files must have the same length. Encode one again, with the \
         length of the other",
        longer.name, shorter.name
    )
}

/// The metadata of one unit of a file, cut in pieces that can be written again.
pub struct Metadata<'a> {
    /// For each element its record in MOTION, after the index.
    pub motion: Vec<Option<&'a [u8]>>,
    /// The same with its curves, each after its length and the index of the element.
    pub curves: Vec<Vec<&'a [u8]>>,
    /// Source, and the rest of the block.
    pub sources: Vec<(usize, &'a [u8])>,
}

impl<'a> Metadata<'a> {
    /// Refuses what a decoder refuses.
    pub fn of(unit: &Unit<'a>, start: &Start, programme: &Programme) -> Result<Self, String> {
        let failed =
            |e: &dyn std::fmt::Display| format!("{}: unit {}: {e}", start.name, unit.index);
        unit.motion(Some(programme)).map_err(|e| failed(&e))?;
        unit.curves(&start.head).map_err(|e| failed(&e))?;
        unit.sources(Some(programme))
            .try_for_each(|s| s.map(drop))
            .map_err(|e| failed(&e))?;
        let elements = start.head.elements();
        let mut metadata = Metadata {
            motion: vec![None; elements],
            curves: vec![vec![]; elements],
            sources: vec![],
        };
        if !metadata.read(unit).map_err(|e| failed(&e))? {
            let what = "its metadata have fields that this program does not know";
            return Err(failed(&what));
        }
        Ok(metadata)
    }

    /// Gives whether that is all there is.
    fn read(&mut self, unit: &Unit<'a>) -> Result<bool, StreamError> {
        let mut whole = true;
        let mut blocks = unit.blocks();
        while let Ok(Some(block)) = blocks.next_block() {
            let mut fields = Fields::new(block.payload);
            match block.kind {
                BlockType::Motion => {
                    for _ in 0..fields.uv()? {
                        let element = fields.uv()? as usize;
                        self.motion[element] = Some(fields.sized()?.rest());
                    }
                    whole &= fields.rest().is_empty();
                }
                BlockType::Curves => {
                    for _ in 0..fields.uv()? {
                        let mut curve = fields.sized()?;
                        let element = curve.uv()? as usize;
                        self.curves[element].push(curve.rest());
                    }
                    whole &= fields.rest().is_empty();
                }
                BlockType::Source => self.sources.push(source(block.payload)?),
                _ => {}
            }
        }
        Ok(whole)
    }

    fn of_source(&self, source: usize) -> impl Iterator<Item = &'a [u8]> + '_ {
        self.sources
            .iter()
            .filter(move |s| s.0 == source)
            .map(|s| s.1)
    }
}

/// The source that a SOURCE block names, and the rest of the block.
pub fn source(payload: &[u8]) -> Result<(usize, &[u8]), StreamError> {
    let mut fields = Fields::new(payload);
    Ok((fields.uv()? as usize, fields.rest()))
}

/// The limits of the decoder: the files are read to the end, so they need no level.
pub fn limits() -> Limits {
    Limits {
        without_level: true,
        ..Limits::default()
    }
}

/// Bytes that the decoded units may take, over all threads.
const DECODED: usize = 1 << 30;

/// This many threads, or fewer if the headers announce units so large that decoding one of
/// each file in every thread would take too much memory.
pub fn bounded(threads: usize, starts: &[Start]) -> usize {
    let samples = starts
        .iter()
        .map(|s| s.head.elements() * s.header.unit_size);
    let bytes = samples.sum::<usize>() * size_of::<i32>();
    threads.min(DECODED / bytes.max(1)).max(1)
}

/// Reads all the files, to their end, and decodes all that they hold: a defect found now
/// is not carried over.
pub fn compare(
    starts: &[Start],
    units: &mut [Units],
    threads: usize,
) -> Result<Comparison, String> {
    let programmes: Vec<Programme> = starts.iter().map(Start::programme).collect();
    let pairs = candidates(&programmes);
    let sources = source_candidates(starts, &programmes);
    let mut same_sources = vec![true; sources.len()];
    let (mut count, mut total, mut most) = (0, 0, 0);
    let enough = bounds(HIGHEST_LEVEL as u8).map_or(0, |level| level.units as usize) + 1;
    // The units of all the files begin at the same places.
    let mut second = Recent::new(starts[0].head.sample_rate.into(), enough);
    parallel::each(
        threads,
        || read_together(starts, units),
        |packets: &Vec<Packet>| {
            let mut metadata = vec![];
            let mut decoders = vec![];
            let mut bytes = 0;
            for ((packet, start), file) in packets.iter().zip(starts).zip(0..) {
                let unit = input::unit(packet, start)?;
                metadata.push(Metadata::of(&unit, start, &programmes[file])?);
                input::check_claims(packet, start, &programmes[file])?;
                bytes += other_bytes(&unit);
                let decoder = Decoder::new(&start.head, &limits());
                decoders.push((decoder.map_err(|e| format!("{}: {e}", start.name))?, unit));
            }
            let decoded = decoders
                .iter_mut()
                .zip(starts)
                .map(|((decoder, unit), start)| {
                    let decoded = decoder.decode(unit);
                    decoded.map_err(|e| format!("{}: unit {}: {e}", start.name, unit.index))
                });
            let decoded = decoded.collect::<Result<Vec<_>, _>>()?;
            for pair in &pairs {
                let place = packets[0].start;
                if pair.difference().is_some_and(|(sample, _)| sample <= place) {
                    continue; // by a unit before this one
                }
                let ((f, a), (g, b)) = (pair.first, pair.second);
                let (x, y) = (decoded[f].samples(a), decoded[g].samples(b));
                if x != y {
                    let same = x.iter().copied().flatten().zip(y.into_iter().flatten());
                    let at = same.take_while(|(x, y)| x == y).count();
                    pair.differ(place + at as u64, What::Sound);
                }
                let grid = |f: usize, e: usize| programmes[f].grid_of(e);
                let (m, n) = (metadata[f].motion[a], metadata[g].motion[b]);
                // Without MOTION, an element is at the default place of the system.
                let same_grid = match (m, n) {
                    (None, None) => grid(f, a).map(|g| g.system) == grid(g, b).map(|g| g.system),
                    _ => grid(f, a) == grid(g, b),
                };
                if m != n || metadata[f].curves[a] != metadata[g].curves[b] || !same_grid {
                    pair.differ(place, What::Motion);
                }
            }
            let same = sources
                .iter()
                .map(|[(f, s), (g, t)]| metadata[*f].of_source(*s).eq(metadata[*g].of_source(*t)));
            Ok((packets[0].count, bytes, same.collect::<Vec<bool>>()))
        },
        |(samples, bytes, same)| {
            count += 1;
            second.add(total);
            total += samples as u64;
            most = most.max(bytes);
            same_sources
                .iter_mut()
                .zip(same)
                .for_each(|(all, unit)| *all &= unit);
            Ok(())
        },
    )?;
    let same_sources = sources
        .into_iter()
        .zip(same_sources)
        .filter(|s| s.1)
        .map(|s| s.0);
    let same_sources = same_sources.collect();
    Ok(Comparison {
        pairs,
        same_sources,
        units: count,
        total,
        units_per_second: second.most() as u64,
        most_metadata: most,
    })
}

/// The bytes of a unit that are not coded sound.
fn other_bytes(unit: &Unit) -> u64 {
    let mut blocks = unit.blocks();
    let others = std::iter::from_fn(|| blocks.next_block().ok().flatten())
        .filter(|block| block.kind != BlockType::Audio);
    others.map(|block| block.size as u64).sum()
}

/// Pairs of elements that nothing told apart before the first unit.
fn candidates(programmes: &[Programme]) -> Vec<Pair> {
    let mut pairs = vec![];
    for (g, second) in programmes.iter().enumerate() {
        for b in (0..second.elements.len()).filter(|&b| !is_voice(second, b)) {
            for (f, first) in programmes[..g].iter().enumerate() {
                for a in (0..first.elements.len()).filter(|&a| !is_voice(first, a)) {
                    if first.elements[a].kind == second.elements[b].kind {
                        pairs.push(Pair {
                            first: (f, a),
                            second: (g, b),
                            differs: AtomicU64::new(u64::MAX),
                        });
                    }
                }
            }
        }
    }
    pairs
}

/// The same for sources: their description, and their data before the first unit.
fn source_candidates(starts: &[Start], programmes: &[Programme]) -> Vec<[Of; 2]> {
    let data = |file: usize, wanted: usize| {
        let read = starts[file]
            .sources()
            .into_iter()
            .filter_map(|payload| source(payload).ok());
        let of_it = read.filter(move |s| s.0 == wanted).map(|s| s.1.to_vec());
        of_it.collect::<Vec<_>>()
    };
    let mut found = vec![];
    for (g, second) in programmes.iter().enumerate() {
        for (t, b) in second.sources.iter().enumerate() {
            for (f, first) in programmes[..g].iter().enumerate() {
                for (s, a) in first.sources.iter().enumerate() {
                    let alike = (a.format, a.lossy, a.rounded, a.elements.len())
                        == (b.format, b.lossy, b.rounded, b.elements.len());
                    if alike && data(f, s) == data(g, t) {
                        found.push([(f, s), (g, t)]);
                    }
                }
            }
        }
    }
    found
}
