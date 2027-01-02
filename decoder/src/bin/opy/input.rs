// SPDX-License-Identifier: Apache-2.0
// Copyright 2026 The OPY format authors

//! Units from a file of the format, or from a Matroska track (`MATROSKA.md`).

use crate::{warn, Result};
use opy_decoder::{after_signature, Programme, Unit, SIGNATURE};
use opy_decoder::{
    BlockType, Blocks, Error, Head, LevelCheck, Packet, Piece, Presentation, Reader, Recovery,
};
use std::fs::File;
use std::io::Read;
use std::sync::Once;

type Track = opy_matroska::Reader<File>;

/// A file opened, of either kind.
pub struct Input {
    /// The whole file, or the `CodecPrivate` of the track: in both cases
    /// `Reader::open` takes it.
    pub start: Vec<u8>,
    pub units: Units,
}

/// Where the units are.
pub enum Units {
    /// With the start.
    File,
    /// In Blocks, read one at a time.
    Track(Box<Track>),
}

/// Duration of some samples, in nanoseconds: below 2^57 for 2^40 of them, the most
/// that a stream has, at 8000 Hz.
fn nanoseconds(samples: u64, head: &Head) -> i64 {
    let time = u128::from(samples) * 1_000_000_000 / u128::from(head.sample_rate);
    time.try_into().unwrap_or(i64::MAX) // units repeated without end
}

/// Follows the times of a track, by sections 2.4 and 3 of the binding.
#[derive(Debug, Clone, Copy)]
struct Clock {
    /// Largest gap that rounding explains between two times.
    tolerance: u64,
    /// The first sample of the run in the stream, and its time.
    run: (u64, i64),
    /// When sound began that has played without a gap since, and its samples.
    playing: (i64, u64),
    /// The time of the last Block plus the length of its unit.
    end: i64,
}

impl Clock {
    fn of(track: &Track) -> Self {
        // 2 ms, or a tick if it is longer.
        let tolerance = track.tick().max(2_000_000);
        Clock { tolerance, run: (0, 0), playing: (0, 0), end: 0 }
    }

    /// Whether a unit that begins at sample `start` of the stream, `hole` samples
    /// after the end of the one before, has the time of the same run.
    fn is_in_run(&self, start: u64, hole: u64, time: i64, head: &Head) -> bool {
        let since = |from: i64, samples| from.saturating_add(nanoseconds(samples, head));
        self.plays_on(hole, time, head)
            && start
                .checked_sub(self.run.0)
                .is_some_and(|samples| time.abs_diff(since(self.run.1, samples)) <= self.tolerance)
    }

    /// Whether a player leaves no gap or overlap, but for these samples.
    fn plays_on(&self, hole: u64, time: i64, head: &Head) -> bool {
        const LARGEST_DRIFT: u64 = 20_000_000;
        let (since, samples) = self.playing;
        let near = |from: i64, samples, most| {
            time.abs_diff(from.saturating_add(nanoseconds(samples, head))) <= most
        };
        near(self.end, hole, self.tolerance)
            && near(since, samples + hole, LARGEST_DRIFT.max(self.tolerance))
    }

    /// Adds a unit, after the questions above.
    fn add(&mut self, unit: (u64, u64), hole: u64, time: i64, head: &Head, same_run: bool) {
        let (start, count) = unit;
        if self.plays_on(hole, time, head) {
            self.playing.1 += hole + count;
        } else {
            self.playing = (time, count);
        }
        if !same_run {
            self.run = (start, time);
        }
        self.end = time.saturating_add(nanoseconds(count, head));
    }
}

/// The units that a pass over the input has given.
#[derive(Debug, Default, Clone, Copy)]
pub struct Coverage {
    /// Number and first sample of the first unit, and the time of its Block in
    /// nanoseconds if it has one.
    first: Option<(u64, u64, Option<i64>)>,
    /// Number and first sample of the unit that would continue the last one.
    next: (u64, u64),
    /// Times that a unit did not continue the one before: by its number, its
    /// first sample or the time of its Block.
    pub breaks: u64,
    /// Units given, and samples of each element in them.
    pub units: u64,
    pub samples: u64,
    /// Bytes of their Blocks. A track may be longer than the memory: `usize`
    /// would not do on a 32-bit host.
    pub bytes: u64,
    /// Start of the earliest Block and end of the latest one, in nanoseconds.
    pub span: Option<(i64, i64)>,
    /// Whether the file goes on after the Segment that was read.
    pub more: bool,
}

impl Coverage {
    /// Whether this is all of the stream from unit `from` on. If HEAD does not
    /// state the length, the end cannot be told from a cut.
    pub fn is_whole(&self, head: &Head, from: u64) -> bool {
        let begins =
            self.first.is_some_and(|(index, start, _)| index == from && (from > 0 || start == 0));
        let ends = head.total == 0 || self.next.1 == head.total;
        begins && ends && self.breaks == 0 && !self.more
    }

    fn add(&mut self, unit: &Unit, time: Option<i64>) {
        self.first = self.first.or(Some((unit.index, unit.start, time)));
        // An index has no bound of its own; none follows the last one.
        self.next = (unit.index.saturating_add(1), unit.start + unit.count as u64);
        self.units += 1;
        self.samples += unit.count as u64;
    }

    /// Whether the unit continues the run of the one before.
    fn add_block(
        &mut self,
        unit: &Unit,
        block: &opy_matroska::Block,
        clock: &mut Clock,
        head: &Head,
    ) -> bool {
        let (time, count) = (block.time, unit.count as u64);
        let follows = self.first.is_some()
            && self.next == (unit.index, unit.start)
            && clock.is_in_run(unit.start, 0, time, head);
        self.breaks += u64::from(self.first.is_some() && !follows);
        clock.add((unit.start, count), 0, time, head, follows);
        let (start, latest) = self.span.unwrap_or((time, clock.end));
        self.span = Some((start.min(time), latest.max(clock.end)));
        self.bytes += block.data.len() as u64;
        self.add(unit, Some(time));
        follows
    }
}

impl std::fmt::Display for Coverage {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let Some((first, _, time)) = self.first else { return write!(f, "no unit") };
        let (last, breaks) = (self.next.0 - 1, self.breaks);
        write!(f, "from unit {first} to unit {last}, {breaks} breaks")?;
        if let Some(time) = time {
            write!(f, ", starting at {:.3} s", time as f64 / 1e9)?;
        }
        if self.more {
            write!(f, " (more data follows the track in the file, and is not read)")?;
        }
        Ok(())
    }
}

/// Opens a file and reads its first four bytes, no more: whether it is a Matroska
/// file. If not, it is one of the format.
fn identify(path: &str) -> Result<(File, bool)> {
    let mut file = File::open(path)?;
    let mut signature = Vec::new();
    (&mut file).take(4).read_to_end(&mut signature)?;
    if signature == opy_matroska::SIGNATURE {
        Ok((file, true))
    } else {
        after_signature(&signature)?;
        Ok((file, false))
    }
}

/// Refuses what HEAD refuses, if it is there in full.
fn check_head(start: &[u8]) -> std::result::Result<(), Error> {
    match Blocks::new(start.get(SIGNATURE.len()..).unwrap_or_default()).next_block() {
        Ok(Some(block)) if block.kind == BlockType::Head => Head::parse(block.payload).map(drop),
        Ok(Some(block)) => Err(Error::MisplacedBlock(block.code)),
        Ok(None) | Err(Error::Truncated) => Ok(()),
        Err(error) => Err(error),
    }
}

impl Input {
    pub fn open(path: &str) -> Result<Input> {
        let (mut file, is_track) = identify(path)?;
        if is_track {
            return Input::of_track(file);
        }
        // Without going back: it may be a pipe.
        let mut start = SIGNATURE.to_vec();
        // A wrong header is refused before the rest is read.
        (&mut file).take(1 << 16).read_to_end(&mut start)?;
        check_head(&start)?;
        file.read_to_end(&mut start)?;
        Ok(Input { start, units: Units::File })
    }

    /// The same for a Matroska file only.
    pub fn open_track(path: &str) -> Result<Input> {
        match identify(path)? {
            (file, true) => Input::of_track(file),
            (_, false) => Err("this is a file of the format already".into()),
        }
    }

    fn of_track(file: File) -> Result<Input> {
        let mut track = Track::open(file)?;
        let start = track.codec_private().to_vec();
        // HEAD first: a stream that needs a tool left out of this program is
        // refused for that, whatever comes after HEAD.
        let reader = Reader::open(&start)?;
        // Nothing but the start of a stream: a unit is an error there.
        let mut blocks = Blocks::new(start.get(SIGNATURE.len()..).unwrap_or_default());
        while blocks.next_block()?.is_some() {}
        // Its blocks are to be valid, whatever the command makes of them.
        let programme = reader.programme()?;
        reader.sources(programme.as_ref()).try_for_each(|source| source.map(drop))?;
        track.set_level(reader.head().level);
        drop(programme);
        drop(reader);
        Ok(Input { start, units: Units::Track(Box::new(track)) })
    }
}

impl Units {
    /// Calls `each` with every unit from the first one of number `from` on, or
    /// from the beginning; with the bytes of its Block if there is one, and
    /// with the coverage, this unit included. `reader` is that of the start.
    ///
    /// A file must have them all. A track may have been cut or joined: the
    /// coverage tells what it holds. The bounds of the level then hold for each
    /// run.
    pub fn each(
        &mut self,
        reader: &Reader,
        from: Option<u64>,
        mut each: impl FnMut(&Unit, &[u8], &Coverage) -> Result<()>,
    ) -> Result<Coverage> {
        let mut coverage = Coverage::default();
        let head = reader.head();
        match self {
            Units::File => {
                let mut reader = reader.clone();
                reader.seek(from.unwrap_or(0))?;
                while let Some(unit) = reader.next_unit()? {
                    coverage.add(&unit, None);
                    each(&unit, &[], &coverage)?;
                }
            }
            Units::Track(track) => {
                let has_programme = reader.programme()?.is_some();
                match from {
                    Some(from) => find(track, head, from)?,
                    None => track.rewind()?,
                }
                let mut clock = Clock::of(track);
                let mut level = LevelCheck::new(head);
                while let Some(block) = track.next_block()? {
                    let (unit, size) = parse(block.data, head)?;
                    if !has_programme {
                        needs_no_programme(&unit)?;
                    }
                    if !coverage.add_block(&unit, &block, &mut clock, head) {
                        level = LevelCheck::new(head);
                    }
                    level.unit(&unit, size)?;
                    each(&unit, block.data, &coverage)?;
                }
                coverage.more = track.has_more();
            }
        }
        Ok(coverage)
    }

    /// The same, for what makes no sense on a part of the stream: an error
    /// unless every unit is there, in order, without a gap or an overlap in
    /// time. The whole track may have been moved.
    pub fn every(
        &mut self,
        reader: &Reader,
        mut each: impl FnMut(&Unit, &[u8]) -> Result<()>,
    ) -> Result<()> {
        const INCOMPLETE: &str =
            "the track was cut or joined: it does not hold all the units, in order";
        const NOT_CONTINUOUS: &str =
            "there is a gap or an overlap in time between the units of the track: it was cut, \
             joined or retimed";
        let mut next = (0, 0);
        let coverage = self.each(reader, None, |unit, block, coverage| {
            if (unit.index, unit.start) != next {
                return Err(INCOMPLETE.into());
            }
            if coverage.breaks > 0 {
                return Err(NOT_CONTINUOUS.into());
            }
            next = coverage.next;
            each(unit, block)
        })?;
        let total = reader.head().total;
        if coverage.units == 0 || (total != 0 && next.1 != total) {
            return Err(INCOMPLETE.into());
        }
        if coverage.more {
            // Once, for a command that reads the track several times.
            static SAID: Once = Once::new();
            SAID.call_once(|| warn(&coverage.to_string()));
        }
        Ok(())
    }

    /// Calls `each` with the pieces of a stream that may be damaged, as
    /// [`Recovery`] gives them: they follow each other without a hole. `start`
    /// is that of the input.
    ///
    /// In a track, each Block is a unit, and damage never goes past it. What a cut
    /// has removed is missing. Units that go back, as after a join, are left out.
    ///
    /// It goes by the level of `presentation`, if there is one.
    pub fn pieces(
        &mut self,
        start: &[u8],
        presentation: Option<&Presentation>,
        mut each: impl FnMut(&Piece) -> Result<()>,
    ) -> Result<Losses> {
        let mut losses = Losses::default();
        let track = match self {
            Units::File => {
                let mut recovery = Recovery::open(start)?;
                presentation.map_or(Ok(()), |p| recovery.go_by(p))?;
                while let Some(piece) = recovery.next_piece()? {
                    each(&piece)?;
                }
                losses.any = recovery.is_damaged();
                return Ok(losses);
            }
            Units::Track(track) => track,
        };
        let mut reader = Reader::open(start)?;
        presentation.map_or(Ok(()), |p| reader.go_by(p))?;
        let (head, has_programme) = (reader.head(), reader.programme()?.is_some());
        track.rewind()?;
        let mut clock = Clock::of(track);
        let mut level = LevelCheck::new(head);
        // Number and first sample of the unit that would continue the last one.
        let mut next = (0, 0);
        let mut run = Run::New;
        loop {
            let block = match track.next_block() {
                Ok(Some(block)) => block,
                Ok(None) => break,
                // It may be a unit of the track, and the ones behind it can be read.
                Err(opy_matroska::Error::UndeclaredTrack) => {
                    losses.undeclared += 1;
                    run = run.max(Run::Uncertain);
                    continue;
                }
                Err(error) if is_damage(&error) => {
                    losses.unread = Some(error);
                    break;
                }
                Err(error) => return Err(error.into()),
            };
            let packet = Packet::read(block.data, head)?;
            losses.damaged += u64::from(packet.damaged);
            let Some((index, piece)) = packet.unit else {
                run = run.max(Run::Uncertain);
                continue;
            };
            let (start, count) = match &piece {
                Piece::Unit(unit) => (unit.start, unit.count as u64),
                Piece::Damaged(unit) => (unit.start, unit.count as u64),
                Piece::Missing { start, count } => (*start, *count),
            };
            // Units missing before this one hold from 1 to U samples each.
            let is_possible = index.checked_sub(next.0).zip(start.checked_sub(next.1)).is_some_and(
                |(units, samples)| {
                    units <= samples && samples <= units.saturating_mul(head.unit_size as u64)
                },
            );
            if let Piece::Unit(unit) = &piece {
                if !has_programme {
                    needs_no_programme(unit)?;
                }
                if start < next.1 {
                    losses.left_out += 1;
                    run = run.max(Run::Broken);
                    continue;
                }
            } else if !is_possible {
                run = run.max(Run::Uncertain);
                continue;
            }
            let hole = start - next.1;
            let on_time = clock.is_in_run(start, hole, block.time, head);
            // A good unit whose number is not possible comes from another recording
            // with the same HEAD: it has its place all the same.
            losses.moved += u64::from(!(on_time && is_possible) && run != Run::New);
            // After damage, units that are not found may still be of the run.
            let follows = match run {
                Run::Good => on_time && index == next.0,
                Run::Uncertain => on_time && is_possible,
                Run::Broken | Run::New => false,
            };
            if !follows {
                level = LevelCheck::new(head);
            }
            clock.add((start, count), hole, block.time, head, follows);
            if let Piece::Unit(unit) = &piece {
                level.unit(unit, packet.size)?;
            }
            if hole > 0 {
                losses.any = true;
                each(&Piece::Missing { start: next.1, count: hole })?;
            }
            each(&piece)?;
            next = (index.saturating_add(1), start + count);
            run = Run::Good;
        }
        if head.total > next.1 {
            losses.any = true;
            each(&Piece::Missing { start: next.1, count: head.total - next.1 })?;
        }
        let blocks = losses.damaged + losses.undeclared + losses.left_out;
        losses.any |= blocks > 0 || losses.unread.is_some();
        losses.more = losses.unread.is_none() && track.has_more();
        Ok(losses)
    }
}

/// What came between the last unit used and the next one.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
enum Run {
    Good,
    /// Damage that hides which units were there.
    Uncertain,
    /// Units that go back.
    Broken,
    /// There is no unit before.
    New,
}

/// What [`Units::pieces`] met.
#[derive(Default)]
pub struct Losses {
    /// Whether anything is damaged, missing or left out.
    pub any: bool,
    /// Blocks of the track with some damage.
    pub damaged: u64,
    /// Blocks of a track that the file does not declare: perhaps of this one.
    pub undeclared: u64,
    /// Good units that go back in the stream, as after a join.
    pub left_out: u64,
    /// Times that the Block of a unit is not where the ones before say.
    pub moved: u64,
    /// Whether the file goes on after the Segment that was read.
    pub more: bool,
    /// Damage of the container, which ends the reading.
    pub unread: Option<opy_matroska::Error>,
}

/// Whether the container is damaged. A larger Block than allowed, a tool that the
/// binding excludes or a failure of the system is no damage.
fn is_damage(error: &opy_matroska::Error) -> bool {
    matches!(error, opy_matroska::Error::Truncated | opy_matroska::Error::Malformed(_))
}

/// The UNIT that a Block holds, and the size of its block. Only blocks to be
/// skipped may follow it. One that was coded with another HEAD has a wrong check.
fn parse<'a>(data: &'a [u8], head: &Head) -> std::result::Result<(Unit<'a>, usize), Error> {
    let mut blocks = Blocks::after_head(data, head);
    let (unit, size) = match blocks.next_block()? {
        Some(block) if block.kind == BlockType::Unit => {
            (Unit::parse(block.payload, head)?, block.size)
        }
        Some(block) => return Err(Error::MisplacedBlock(block.code)),
        None => return Err(Error::Truncated),
    };
    if head.total != 0 && unit.start + unit.count as u64 > head.total {
        return Err(Error::InvalidUnitCount(unit.count as u64));
    }
    while let Some(block) = blocks.next_block()? {
        if block.kind != BlockType::Skipped {
            return Err(Error::MisplacedBlock(block.code));
        }
    }
    Ok((unit, size))
}

/// Refuses metadata in a stream without PROGRAMME.
fn needs_no_programme(unit: &Unit) -> std::result::Result<(), Error> {
    match unit.needs_programme() {
        true => Err(Error::MissingProgramme),
        false => Ok(()),
    }
}

/// Reads the metadata of a unit for their errors.
pub fn check_metadata(
    unit: &Unit,
    programme: Option<&Programme>,
    head: &Head,
) -> std::result::Result<(), Error> {
    unit.motion(programme)?;
    unit.curves(head)?;
    unit.gains(0)?; // whatever the sequence, it reads them all
    unit.sources(programme).try_for_each(|source| source.map(drop))
}

/// The number that the unit in a Block states. Nothing is verified: it may be
/// damaged.
fn stated_index(mut data: &[u8]) -> Option<u64> {
    let mut uv = || {
        let mut value = 0;
        for group in 0..9 {
            let (&byte, rest) = data.split_first()?;
            data = rest;
            value |= u64::from(byte & 0x7F) << (7 * group);
            if byte & 0x80 == 0 {
                return Some(value);
            }
        }
        None
    };
    const UNIT: u64 = 3;
    let (code, _length) = (uv()?, uv()?);
    if code == UNIT {
        uv()
    } else {
        None
    }
}

/// Makes the first Block of unit `from` that can be read the next one.
///
/// Units may be repeated and stand in any order, so only reading from the
/// beginning tells which Block is the first: neither the times nor the Cues do.
/// Damage in other units does not matter. That of the unit itself is reported.
fn find(track: &mut Track, head: &Head, from: u64) -> Result<()> {
    track.rewind()?;
    // Number, first sample and time of the first unit that can be read.
    let mut anchor = None;
    let mut damage = None;
    let stopped = loop {
        let block = match track.next_block() {
            Ok(Some(block)) => block,
            Ok(None) => break None,
            // Like a damaged unit whose number cannot be read.
            Err(opy_matroska::Error::UndeclaredTrack) => continue,
            Err(error) if is_damage(&error) => break Some(error),
            Err(error) => return Err(error.into()),
        };
        if stated_index(block.data) == Some(from) {
            match parse(block.data, head) {
                Ok(_) => {
                    track.unread();
                    if let Some(damage) = damage {
                        warn(&format!("unit {from}: {damage}; it is read further on"));
                    }
                    return Ok(());
                }
                Err(error) => {
                    // A Block that breaks the rules under right checks is no damage.
                    Packet::read(block.data, head)
                        .map_err(|error| format!("unit {from}: {error}"))?;
                    damage = damage.or(Some(error));
                }
            }
        } else if anchor.is_none() {
            let unit = parse(block.data, head).ok();
            anchor = unit.map(|(unit, _)| (unit.index, unit.start, block.time));
        }
    };
    if let Some(damage) = damage {
        return Err(format!("unit {from}: {damage}").into());
    }
    if let Some(error) = stopped {
        if !jump(track, head, from, anchor)? {
            return Err(error.into());
        }
        warn(&format!(
            "{error}; unit {from} is read after that, and may have been in the part passed over"
        ));
        return Ok(());
    }
    // The damage of a Block may hide its number.
    track.rewind()?;
    let unread = |error: &dyn std::fmt::Display| {
        format!("the track holds no unit {from} that can be read, and one that cannot: {error}")
    };
    loop {
        match track.next_block() {
            Ok(Some(block)) => parse(block.data, head).map(drop).map_err(|e| unread(&e))?,
            Ok(None) => return Err(format!("the track holds no unit {from}").into()),
            Err(error @ opy_matroska::Error::UndeclaredTrack) => return Err(unread(&error).into()),
            Err(error) => return Err(error.into()),
        }
    }
}

/// Looks for unit `from` past a place where the file cannot be read, with the help
/// of the Cues. Its time is known if the track is one run and all the units before it
/// have the full length, as an encoder makes them; another one is not found.
fn jump(
    track: &mut Track,
    head: &Head,
    from: u64,
    anchor: Option<(u64, u64, i64)>,
) -> Result<bool> {
    let Some((units, start, time)) =
        anchor.and_then(|(first, start, time)| Some((from.checked_sub(first)?, start, time)))
    else {
        return Ok(false);
    };
    let samples = units.saturating_mul(head.unit_size as u64);
    let target = time.saturating_add(nanoseconds(samples, head));
    // Times are rounded, and a Block may come in an earlier Cluster than a
    // picture of the same time.
    track.seek(target.saturating_sub(1_000_000_000))?;
    let tolerance = Clock::of(track).tolerance;
    // Another error is of no interest: the first one is reported.
    loop {
        let block = match track.next_block() {
            Ok(Some(block)) => block,
            Err(opy_matroska::Error::UndeclaredTrack) => continue,
            Ok(None) | Err(_) => return Ok(false),
        };
        if block.time.abs_diff(target) <= tolerance && stated_index(block.data) == Some(from) {
            let unit = parse(block.data, head).map_err(|error| format!("unit {from}: {error}"))?.0;
            if unit.start.checked_sub(start) == Some(samples) {
                track.unread();
                return Ok(true);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn plain() -> Vec<u8> {
        let path = concat!(env!("CARGO_MANIFEST_DIR"), "/../vectors/v1/plain.opy");
        std::fs::read(path).unwrap()
    }

    fn clock() -> Clock {
        Clock { tolerance: 2_000_000, run: (0, 0), playing: (0, 0), end: 0 }
    }

    /// On a 32-bit host too, a track may have more than 4 GiB.
    #[test]
    fn counts_go_past_32_bits() {
        let file = plain();
        let mut reader = Reader::open(&file).unwrap();
        let unit = reader.next_unit().unwrap().unwrap();
        let most = u64::from(u32::MAX);
        let mut coverage =
            Coverage { units: most, samples: most, bytes: most, ..Coverage::default() };
        let block = opy_matroska::Block { time: i64::MAX, data: &[0; 10] };
        coverage.add_block(&unit, &block, &mut clock(), reader.head());
        assert_eq!(coverage.units, most + 1);
        assert_eq!(coverage.samples, most + unit.count as u64);
        assert_eq!(coverage.bytes, most + 10);
        assert_eq!(coverage.span, Some((i64::MAX, i64::MAX)));
    }

    /// Times that keep to those of the first Block may still leave a gap
    /// between two Blocks.
    #[test]
    fn a_gap_between_two_blocks_is_a_break() {
        let file = plain();
        let mut reader = Reader::open(&file).unwrap();
        let units: Vec<_> = (0..3).map(|_| reader.next_unit().unwrap().unwrap()).collect();
        let head = reader.head();
        let length = nanoseconds(head.unit_size as u64, head);
        let breaks = |second, third| {
            let (mut coverage, mut clock) = (Coverage::default(), clock());
            for (unit, time) in units.iter().zip([0, second, third]) {
                let block = opy_matroska::Block { time, data: &[] };
                coverage.add_block(unit, &block, &mut clock, head);
            }
            coverage.breaks
        };
        assert_eq!(breaks(length, 2 * length), 0);
        // Each within 2 ms of its place, but more than 2 ms apart.
        assert_eq!(breaks(length - 900_000, 2 * length + 1_500_000), 1);
    }

    /// Joints of 2 ms each are not heard, until the sound is 20 ms from its place.
    #[test]
    fn small_gaps_add_up() {
        let file = plain();
        let mut reader = Reader::open(&file).unwrap();
        let unit = reader.next_unit().unwrap().unwrap();
        let head = reader.head();
        let count = unit.count as u64;
        let step = nanoseconds(count, head) + 2_000_000;
        let mut clock = clock();
        clock.add((0, count), 0, 0, head, false);
        for joint in 1..=10 {
            assert!(clock.plays_on(0, joint * step, head), "{joint}");
            clock.add((0, count), 0, joint * step, head, false);
        }
        assert!(!clock.plays_on(0, 11 * step, head));
    }

    #[test]
    fn stated_numbers() {
        assert_eq!(stated_index(&[3, 9, 7]), Some(7));
        assert_eq!(stated_index(&[0x83, 0, 9, 0x80, 1]), Some(128));
        for data in [&[][..], &[3], &[3, 9], &[3, 9, 0x80], &[5, 9, 7]] {
            assert_eq!(stated_index(data), None);
        }
        assert_eq!(stated_index(&[&[3, 9][..], &[0xFF; 10]].concat()), None);
    }
}
