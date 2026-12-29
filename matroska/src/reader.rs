// SPDX-License-Identifier: Apache-2.0
// Copyright 2026 The OPY format authors

//! Finds the track in a file, and reads its Blocks.

use crate::ebml::*;
use crate::{largest_block, HIGHEST_LEVEL, MAX_CODEC_PRIVATE};
use std::fmt;
use std::io::{self, BufReader, Read, Seek, SeekFrom};

/// The largest of the other elements held in memory.
const MAX_ELEMENT: u64 = 1 << 26;

/// `TimestampScale` where it is not stated.
const DEFAULT_TICK: u64 = 1_000_000;

const TOO_LONG: Error = Error::Malformed("an element larger than the one around it");
const NO_TIMESTAMP: Error = Error::Malformed("a Cluster without timestamp");

/// Why the track cannot be read.
#[derive(Debug)]
#[non_exhaustive]
pub enum Error {
    /// The system could not read the file.
    Io(io::Error),
    /// Not a Matroska file, or one for later readers only.
    NotMatroska,
    /// No track has the codec ID of the format.
    NoTrack,
    /// No track has the codec ID of this version of the format, but one has that of the
    /// version given here.
    OtherVersion(u8),
    /// The file ends too early.
    Truncated,
    /// The structure of the file is wrong; what is wrong is named here.
    Malformed(&'static str),
    /// A Block has a track number that no `TrackEntry` has. It may be one of the track
    /// whose number is damaged. The reader goes on: the next call gives the Block after
    /// it.
    UndeclaredTrack,
    /// The track uses `ContentEncodings`, which the binding excludes.
    Encoded,
    /// The track uses lacing, which the binding excludes. The reader gives no
    /// other Block, wherever it goes.
    Laced,
    /// The track has a `TrackTimestampScale` other than 1, which the binding
    /// excludes.
    Scaled,
    /// The track uses `CodecState`, which the binding excludes. What follows
    /// depends on it: the reader gives no other Block, wherever it goes.
    CodecState,
    /// An element, named here, is larger than this reader accepts.
    TooLarge(&'static str),
    /// The system refused the memory needed.
    OutOfMemory,
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Error::Io(error) => write!(f, "{error}"),
            Error::NotMatroska => write!(f, "not a Matroska file that this program can read"),
            Error::NoTrack => write!(f, "the file has no track of this format"),
            Error::OtherVersion(version) => {
                let ours = crate::VERSION;
                write!(f, "unsupported format version {version}, this program reads version {ours}")
            }
            Error::Truncated => write!(f, "the Matroska file ends too early"),
            Error::Malformed(what) => write!(f, "malformed Matroska file: {what}"),
            Error::UndeclaredTrack => {
                write!(
                    f,
                    "malformed Matroska file: a Block of a track that the file does not declare"
                )
            }
            Error::Encoded => {
                write!(f, "the track is compressed or encrypted by Matroska, which is not allowed")
            }
            Error::Laced => write!(f, "the track uses lacing, which is not allowed"),
            Error::Scaled => {
                write!(f, "the track has a time scale of its own, which is not allowed")
            }
            Error::CodecState => {
                write!(
                    f,
                    "the track changes its header on the way (CodecState), which is not allowed"
                )
            }
            Error::TooLarge(what) => write!(f, "too large for this program: {what}"),
            Error::OutOfMemory => write!(f, "not enough memory"),
        }
    }
}

impl std::error::Error for Error {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Error::Io(error) => Some(error),
            _ => None,
        }
    }
}

impl From<io::Error> for Error {
    fn from(error: io::Error) -> Self {
        match error.kind() {
            io::ErrorKind::UnexpectedEof => Error::Truncated,
            _ => Error::Io(error),
        }
    }
}

/// One Block of the track.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Block<'a> {
    /// Its timestamp, in nanoseconds.
    pub time: i64,
    /// Its content: a UNIT block, if the track is right.
    pub data: &'a [u8],
}

/// Before the first Cluster as after it.
const OUTSIDE_A_CLUSTER: Error = Error::Malformed("a Block outside a Cluster");

/// Reads the first track of the format in a file. The other tracks are passed
/// over.
///
/// The memory it takes is bounded by [`MAX_CODEC_PRIVATE`], by the largest Block
/// (see [`Reader::set_level`]) and by the size of the file: no size is believed
/// before it is checked.
#[derive(Debug)]
pub struct Reader<R> {
    input: BufReader<R>,
    position: u64,
    /// Size of the file.
    length: u64,
    /// Where the data of the Segment starts and ends. The end is `None` as long
    /// as it is not known; another file put after this one shows it.
    segment: u64,
    segment_end: Option<u64>,
    /// How far elements of a Segment without an end were found, once needed.
    walked: Option<u64>,
    first_cluster: u64,
    /// Nanoseconds in a tick.
    tick: u64,
    /// 0 if the Tracks have no track of the format.
    number: u64,
    /// The numbers of all the tracks, in order; `None` if one cannot be read.
    declared: Option<Vec<u64>>,
    codec_private: Vec<u8>,
    largest_block: usize,
    info_read: bool,
    tracks_read: bool,
    /// The version of a track of the format, for want of one of ours.
    other_version: Option<u8>,
    /// Something was met that is not of our track.
    others: bool,
    /// Where a SeekHead says that Info, Tracks and Cues are.
    info_at: Option<u64>,
    tracks_at: Option<u64>,
    cues_at: Option<u64>,
    /// Where it says that another SeekHead is, until that one is read.
    seek_head_at: Option<u64>,
    /// Time in nanoseconds and position of Clusters, once they are needed.
    cues: Option<Vec<(i64, u64)>>,
    cluster: Option<Cluster>,
    /// The error that refuses the track for good, once met.
    refused: Option<fn() -> Error>,
    /// The last Block read, and its time.
    block: Vec<u8>,
    time: Option<i64>,
    unread: bool,
}

#[derive(Debug, Clone, Copy)]
struct Cluster {
    /// `None` if its size is unknown.
    end: Option<u64>,
    /// Where its Timestamp starts, and the value.
    timestamp: Option<(u64, u64)>,
}

struct Header {
    id: u32,
    /// Where the element starts.
    start: u64,
    size: Option<u64>,
}

impl<R: Read + Seek> Reader<R> {
    /// Reads the file up to its first Cluster.
    pub fn open(mut input: R) -> Result<Self, Error> {
        let length = input.seek(SeekFrom::End(0))?;
        input.seek(SeekFrom::Start(0))?;
        let mut reader = Reader {
            input: BufReader::new(input),
            position: 0,
            length,
            segment: 0,
            segment_end: None,
            walked: None,
            first_cluster: 0,
            tick: DEFAULT_TICK,
            number: 0,
            declared: None,
            codec_private: Vec::new(),
            largest_block: largest_block(HIGHEST_LEVEL),
            info_read: false,
            tracks_read: false,
            other_version: None,
            others: false,
            info_at: None,
            tracks_at: None,
            cues_at: None,
            seek_head_at: None,
            cues: None,
            cluster: None,
            refused: None,
            block: Vec::new(),
            time: None,
            unread: false,
        };
        reader.read_ebml_header()?;
        let segment = loop {
            let header = reader.header(None)?;
            match header.id {
                SEGMENT => break header,
                HEADER => return Err(Error::Malformed("no Segment")),
                _ => reader.skip(&header, None)?,
            }
        };
        reader.segment = reader.position;
        reader.segment_end = segment.size.map(|size| reader.position.saturating_add(size));
        reader.read_until_cluster()?;
        Ok(reader)
    }

    /// The bytes of the stream before its first unit.
    pub fn codec_private(&self) -> &[u8] {
        &self.codec_private
    }

    /// Refuses the Blocks above what this level of the stream allows, 0 being
    /// none. Before this call, any Block that some level allows is accepted.
    pub fn set_level(&mut self, level: u8) {
        self.largest_block = largest_block(level);
    }

    /// Nanoseconds in a tick: timestamps are rounded to it.
    pub fn tick(&self) -> u64 {
        self.tick
    }

    /// Whether something follows the Segment, once its end has been reached:
    /// another file, perhaps. It is never read.
    pub fn has_more(&self) -> bool {
        self.segment_end.is_some_and(|end| end < self.length)
    }

    /// Whether the file also holds other tracks, chapters, tags or attachments, once its
    /// end has been reached. Whoever writes the track alone loses them.
    pub fn holds_others(&self) -> bool {
        self.others
    }

    /// The next Block of the track, or `None` at the end. After an error, only
    /// [`Reader::rewind`] and [`Reader::seek`] give a known position; after
    /// [`Error::CodecState`] or [`Error::Laced`], nothing does. After
    /// [`Error::UndeclaredTrack`], this call goes on behind that Block.
    pub fn next_block(&mut self) -> Result<Option<Block<'_>>, Error> {
        self.check()?;
        if !std::mem::take(&mut self.unread) {
            self.time = self.read_next()?;
        }
        Ok(self.time.map(|time| Block { time, data: &self.block }))
    }

    fn check(&self) -> Result<(), Error> {
        self.refused.map_or(Ok(()), |error| Err(error()))
    }

    /// Makes the next call of [`Reader::next_block`] give the same Block again.
    pub fn unread(&mut self) {
        self.unread = self.time.is_some();
    }

    /// Reads the next Block of the track into `self.block`, and gives its time.
    fn read_next(&mut self) -> Result<Option<i64>, Error> {
        self.time = None;
        loop {
            if self.cluster.is_some_and(|cluster| cluster.end == Some(self.position)) {
                self.cluster = None;
            }
            if self.at_end() {
                return Ok(None);
            }
            let parent = self.parent_end();
            let header = self.header(parent)?;
            // The next element of the Segment ends a Cluster of unknown size.
            let top_level = is_top_level(header.id);
            if top_level && self.cluster.is_some_and(|cluster| cluster.end.is_none()) {
                self.cluster = None;
            }
            if self.cluster.is_none() {
                match header.id {
                    CLUSTER => {
                        let end = self.end_of(&header, parent)?;
                        self.cluster = Some(Cluster { end, timestamp: None });
                    }
                    HEADER | SEGMENT => self.end_segment(&header)?,
                    CLUSTER_BLOCK | CLUSTER_GROUP | GROUP_BLOCK => return Err(OUTSIDE_A_CLUSTER),
                    _ => self.pass_over(&header, parent)?,
                }
                continue;
            }
            let offset = match header.id {
                CLUSTER_BLOCK => self.read_block(&header, parent)?,
                CLUSTER_GROUP => self.read_group(&header, parent)?,
                GROUP_BLOCK => return Err(Error::Malformed("a Block outside a BlockGroup")),
                CLUSTER_START => {
                    self.read_timestamp(&header, parent)?;
                    None
                }
                _ if top_level => {
                    return Err(Error::Malformed("an element of the Segment in a Cluster"));
                }
                _ => {
                    self.skip(&header, parent)?;
                    None
                }
            };
            if let Some(offset) = offset {
                return self.time_of(offset).map(Some);
            }
        }
    }

    /// Reads a whole BlockGroup, and its Block as `read_block` does.
    fn read_group(&mut self, header: &Header, parent: Option<u64>) -> Result<Option<i16>, Error> {
        // Before anything that can fail.
        if self.changes_state(header.size)? {
            return self.refuse_state();
        }
        let end = self.stated_end(header, parent)?;
        // The Block, then what it gives if it is ours.
        let (mut block, mut state) = (None, false);
        // The rest of the group is read all the same, to go on behind it.
        let mut undeclared = false;
        while self.position < end {
            let child = self.header(Some(end))?;
            match child.id {
                GROUP_BLOCK if block.is_some() => {
                    return Err(Error::Malformed("two Blocks in a BlockGroup"));
                }
                GROUP_BLOCK => {
                    block = Some(match self.read_block(&child, Some(end)) {
                        Err(Error::UndeclaredTrack) => {
                            undeclared = true;
                            None
                        }
                        read => read?,
                    });
                }
                CLUSTER_BLOCK | CLUSTER_GROUP => {
                    return Err(Error::Malformed("a SimpleBlock or a BlockGroup in a BlockGroup"));
                }
                id if is_top_level(id) => {
                    return Err(Error::Malformed("an element of the Segment in a BlockGroup"));
                }
                id => {
                    state |= id == GROUP_STATE;
                    // Looked for again: the file may have been read otherwise.
                    if state && block.is_some_and(|offset| offset.is_some()) {
                        return self.refuse_state();
                    }
                    self.skip(&child, Some(end))?;
                }
            }
            if state && block.is_some_and(|offset| offset.is_some()) {
                return self.refuse_state();
            }
        }
        if undeclared {
            return Err(Error::UndeclaredTrack);
        }
        block.ok_or(Error::Malformed("a BlockGroup without Block"))
    }

    fn refuse_state(&mut self) -> Result<Option<i16>, Error> {
        self.refused = Some(|| Error::CodecState);
        self.check().map(|()| None)
    }

    /// Whether a BlockGroup holds a Block of the track and a CodecState, from
    /// their headers alone: a defect in either, or in the size of the group,
    /// must not hide the change. Unless it does, leaves the position where it
    /// was.
    fn changes_state(&mut self, size: Option<u64>) -> Result<bool, Error> {
        let start = self.position;
        let end = size.map_or(self.length, |size| start.saturating_add(size).min(self.length));
        let (mut ours, mut state) = (false, false);
        let looked = self.look_over_group(end, &mut ours, &mut state);
        if ours && state {
            return Ok(true);
        }
        // What cannot be understood ends the look: the reading that follows
        // meets it. What the input fails to give may be given then, unseen.
        if let Err(Error::Io(error)) = looked {
            return Err(Error::Io(error));
        }
        self.move_to(start)?;
        Ok(false)
    }

    /// Notes what the headers of a BlockGroup tell, as soon as each is known.
    fn look_over_group(
        &mut self,
        end: u64,
        ours: &mut bool,
        state: &mut bool,
    ) -> Result<(), Error> {
        let mut bytes = [0; 8];
        while self.position < end && !(*ours && *state) {
            let id = Some(self.vint(&mut bytes)?).filter(|id| id.len() <= 4).and_then(uint);
            let Some(id) = id.map(|id| id as u32).filter(|&id| !is_top_level(id)) else { break };
            // Before its size, which may be wrong.
            *state |= id == GROUP_STATE;
            if *ours && *state {
                break;
            }
            // Not held to the group: an element that passes it still counts.
            let Some((size, _)) = size(self.vint(&mut bytes)?) else { break };
            let next = size.and_then(|size| self.position.checked_add(size));
            if id == GROUP_BLOCK {
                let of = number(self.vint(&mut bytes)?);
                *ours |= of.is_some_and(|(of, _)| of == self.number);
                if *ours && *state {
                    break;
                }
            }
            let Some(next) = next.filter(|&next| next <= end) else { break };
            self.move_to(next)?;
        }
        Ok(())
    }

    /// Reads the Timestamp of the Cluster. It has one, which may have been read
    /// before its turn.
    fn read_timestamp(&mut self, header: &Header, parent: Option<u64>) -> Result<(), Error> {
        let data = self.read(header, parent, 8, "timestamp")?;
        let value = uint(&data).ok_or(Error::Malformed("timestamp"))?;
        let cluster = self.cluster.as_mut().ok_or(NO_TIMESTAMP)?;
        if cluster.timestamp.is_some_and(|(start, _)| start != header.start) {
            return Err(Error::Malformed("two timestamps in a Cluster"));
        }
        cluster.timestamp = Some((header.start, value));
        Ok(())
    }

    /// The time of a Block, in nanoseconds, from its offset in the Cluster. The
    /// Block and its group have just been read.
    fn time_of(&mut self, offset: i16) -> Result<i64, Error> {
        if self.cluster.is_some_and(|cluster| cluster.timestamp.is_none()) {
            self.find_timestamp()?;
        }
        let timestamp = self.cluster.and_then(|cluster| cluster.timestamp);
        let (_, start) = timestamp.ok_or(NO_TIMESTAMP)?;
        let time = (i128::from(start) + i128::from(offset)).checked_mul(i128::from(self.tick));
        let time = time.and_then(|time| i64::try_from(time).ok());
        time.ok_or(Error::Malformed("a timestamp out of range"))
    }

    /// Looks for the Timestamp in the rest of the Cluster, and comes back. It
    /// should come first, but need not.
    fn find_timestamp(&mut self) -> Result<(), Error> {
        let back = self.position;
        let parent = self.parent_end();
        let known = self.cluster.is_some_and(|cluster| cluster.end.is_some());
        loop {
            if self.position == parent.unwrap_or(self.length) {
                return Err(NO_TIMESTAMP);
            }
            let header = self.header(parent)?;
            if header.id == CLUSTER_START {
                self.read_timestamp(&header, parent)?;
                return self.move_to(back);
            }
            if !known && is_top_level(header.id) {
                return Err(NO_TIMESTAMP);
            }
            self.skip(&header, parent)?;
        }
    }

    /// Goes back to the first Block.
    pub fn rewind(&mut self) -> Result<(), Error> {
        self.go_to(self.first_cluster)
    }

    /// Goes to a Cluster that starts at `time` (in nanoseconds) or before, as
    /// near as the Cues of the file allow; without them, to the first one. The
    /// Cues may be wrong: only what the next Blocks hold tells where they are.
    ///
    /// Cues that state a `CodecState` for the track refuse it.
    pub fn seek(&mut self, time: i64) -> Result<(), Error> {
        self.check()?;
        if self.cues.is_none() {
            self.cues = Some(match self.read_cues() {
                Err(error @ (Error::Io(_) | Error::CodecState)) => return Err(error),
                cues => cues.unwrap_or_default(),
            });
        }
        let before = self.cues.iter().flatten().filter(|cue| cue.0 <= time);
        if let Some(&(_, position)) = before.max_by_key(|cue| cue.0) {
            if position >= self.first_cluster {
                match self.cluster_at(position) {
                    Ok(()) => return self.go_to(position),
                    Err(Error::Io(error)) => return Err(Error::Io(error)),
                    Err(_) => {}
                }
            }
        }
        self.rewind()
    }

    /// Checks that a Cluster of this Segment starts at a position of the file.
    fn cluster_at(&mut self, position: u64) -> Result<(), Error> {
        let (header, _) = self.element_at(position, CLUSTER)?;
        // It may be cut by the end of the file, but not pass the Segment.
        self.end_of(&header, self.segment_end).map(|_| ())
    }

    fn read_ebml_header(&mut self) -> Result<(), Error> {
        let mut signature = [0; 4];
        match self.input.read_exact(&mut signature) {
            Err(error) if error.kind() != io::ErrorKind::UnexpectedEof => return Err(error.into()),
            _ if signature != crate::SIGNATURE => return Err(Error::NotMatroska),
            _ => self.input.seek_relative(-4)?,
        }
        const WRONG: Error = Error::Malformed("EBML header");
        let header = self.header(None)?;
        let data = self.read(&header, None, 1 << 16, "EBML header")?;
        let mut doc_type = None;
        // The numbers, and the values that they have when they are not stated.
        let ids = [
            HEADER_VERSION,
            HEADER_READ_VERSION,
            LONGEST_ID,
            LONGEST_SIZE,
            FORMAT_VERSION,
            FORMAT_READ_VERSION,
        ];
        let defaults = [1, 1, 4, 8, 1, 1];
        let mut stated = [None; 6];
        for child in children(&data) {
            let (id, value) = child.ok_or(WRONG)?;
            if id == FORMAT {
                once(&mut doc_type, text(value))?;
            } else if let Some(i) = ids.iter().position(|&known| known == id) {
                let number = if value.is_empty() { Some(defaults[i]) } else { uint(value) };
                once(&mut stated[i], number.ok_or(WRONG)?)?;
            }
        }
        if doc_type != Some(b"matroska") {
            return Err(Error::NotMatroska);
        }
        let number = |i: usize| stated[i].unwrap_or(defaults[i]);
        let [version, read_version] = [number(0), number(1)];
        let [id_length, size_length] = [number(2), number(3)];
        let [doc_version, doc_read_version] = [number(4), number(5)];
        if !(1..=version).contains(&read_version)
            || !(1..=doc_version).contains(&doc_read_version)
            || id_length < 4
            || size_length == 0
        {
            return Err(WRONG);
        }
        if read_version > 1 || doc_read_version > 4 || id_length > 4 || size_length > 8 {
            return Err(Error::NotMatroska);
        }
        Ok(())
    }

    /// Reads what the Segment says before its first Cluster, and what a program
    /// has moved elsewhere for want of room.
    fn read_until_cluster(&mut self) -> Result<(), Error> {
        while !self.at_end() {
            let end = self.segment_end;
            let header = self.header(end)?;
            match header.id {
                CLUSTER => {
                    self.go_to(header.start)?;
                    break;
                }
                HEADER | SEGMENT => self.end_segment(&header)?,
                SEEKS => {
                    let data = self.read(&header, end, MAX_ELEMENT, "SeekHead")?;
                    self.read_positions(&data)?;
                    self.seek_head_at = self.seek_head_at.or(position_of(SEEKS, &data)?);
                }
                CUES => {
                    self.cues_at = header.start.checked_sub(self.segment);
                    self.skip(&header, end)?;
                }
                INFO => self.read_info(&header, end)?,
                TRACKS => self.read_tracks(&header, end)?,
                CLUSTER_BLOCK | CLUSTER_GROUP | GROUP_BLOCK => return Err(OUTSIDE_A_CLUSTER),
                _ => self.pass_over(&header, end)?,
            }
        }
        self.first_cluster = self.position;
        let known = (self.tracks_read || self.tracks_at.is_some())
            && (self.info_read || self.info_at.is_some());
        if !known {
            self.follow_seek_head()?;
        }
        if let (false, Some(position)) = (self.tracks_read, self.tracks_at) {
            let (header, end) = self.element_named(position, TRACKS)?;
            self.read_tracks(&header, Some(end))?;
        }
        if self.number == 0 {
            return Err(self.other_version.map_or(Error::NoTrack, Error::OtherVersion));
        }
        if let (false, Some(position)) = (self.info_read, self.info_at) {
            let (header, end) = self.element_named(position, INFO)?;
            self.read_info(&header, Some(end))?;
        }
        // Without it, the length of a tick would be a guess.
        if !self.info_read {
            return Err(Error::Malformed("no Info"));
        }
        self.rewind()
    }

    /// Skips an element of the Segment that the track does not need.
    fn pass_over(&mut self, header: &Header, parent: Option<u64>) -> Result<(), Error> {
        self.others |= [CHAPTERS, TAGS, ATTACHMENTS].contains(&header.id);
        self.skip(header, parent)
    }

    /// Keeps the positions that a SeekHead gives, but for those known already.
    fn read_positions(&mut self, seek_head: &[u8]) -> Result<(), Error> {
        self.info_at = self.info_at.or(position_of(INFO, seek_head)?);
        self.tracks_at = self.tracks_at.or(position_of(TRACKS, seek_head)?);
        self.cues_at = self.cues_at.or(position_of(CUES, seek_head)?);
        Ok(())
    }

    /// Reads the SeekHead that the first one names, if any: a program that has
    /// no room for more entries moves them there. Only once, so that a loop
    /// ends.
    fn follow_seek_head(&mut self) -> Result<(), Error> {
        let Some(position) = self.seek_head_at.take() else { return Ok(()) };
        let (header, end) = self.element_named(position, SEEKS)?;
        let data = self.read(&header, Some(end), MAX_ELEMENT, "SeekHead")?;
        self.read_positions(&data)
    }

    /// Another file starts here, put after this one: the Segment ends.
    fn end_segment(&mut self, header: &Header) -> Result<(), Error> {
        if self.segment_end.is_some() {
            return Err(Error::Malformed("a file inside the Segment"));
        }
        self.segment_end = Some(header.start);
        self.go_to(header.start)
    }

    /// Where the elements of this Segment end in the file, at the latest. If
    /// its size is unknown they are passed over once, one after the other: a
    /// stated position may lead into another file put after this one.
    fn known_end(&mut self) -> Result<u64, Error> {
        if let Some(end) = self.segment_end.or(self.walked) {
            return Ok(end.min(self.length));
        }
        self.go_to(self.first_cluster)?;
        let end = loop {
            let start = self.position;
            if start == self.length {
                break start;
            }
            let passed = self.header(None).and_then(|header| match header.id {
                HEADER | SEGMENT => Ok(true),
                // What it holds is passed over like the rest.
                CLUSTER if header.size.is_none() => Ok(false),
                _ => self.skip(&header, None).map(|()| false),
            });
            match passed {
                Ok(false) => {}
                Ok(true) => {
                    self.segment_end = Some(start);
                    break start;
                }
                Err(Error::Io(error)) => return Err(Error::Io(error)),
                // The file is cut inside this element.
                Err(Error::Truncated) => break self.length,
                // Nothing is known of what follows.
                Err(_) => break start,
            }
        };
        self.walked = Some(end);
        Ok(end)
    }

    /// Goes to an element at a position of the file, which the file states.
    /// Gives its header, and the end of the Segment.
    fn element_at(&mut self, position: u64, id: u32) -> Result<(Header, u64), Error> {
        const WRONG: Error = Error::Malformed("a position in the SeekHead or the Cues");
        let end = self.known_end()?;
        if position >= end {
            let cut = position >= self.length && self.segment_end.map_or(true, |e| position < e);
            return Err(if cut { Error::Truncated } else { WRONG });
        }
        self.go_to(position)?;
        let header = self.header(Some(end))?;
        if header.id != id {
            return Err(WRONG);
        }
        Ok((header, end))
    }

    /// The same for a position in the Segment.
    fn element_named(&mut self, position: u64, id: u32) -> Result<(Header, u64), Error> {
        let position = self.segment.checked_add(position);
        self.element_at(position.ok_or(Error::Malformed("SeekHead"))?, id)
    }

    fn read_info(&mut self, header: &Header, parent: Option<u64>) -> Result<(), Error> {
        let data = self.read(header, parent, MAX_ELEMENT, "Info")?;
        let mut tick = None;
        for child in children(&data) {
            let (id, value) = child.ok_or(Error::Malformed("Info"))?;
            if id == INFO_TICK {
                // An empty element has the default value.
                let value = if value.is_empty() { Some(DEFAULT_TICK) } else { uint(value) };
                let value = value.filter(|&tick| tick > 0);
                once(&mut tick, value.ok_or(Error::Malformed("TimestampScale"))?)?;
            }
        }
        let tick = tick.unwrap_or(DEFAULT_TICK);
        // It may be repeated, but not changed.
        if self.info_read && tick != self.tick {
            return Err(Error::Malformed("two different Info"));
        }
        self.info_read = true;
        self.tick = tick;
        Ok(())
    }

    fn read_tracks(&mut self, header: &Header, parent: Option<u64>) -> Result<(), Error> {
        let tracks = self.read(header, parent, MAX_ELEMENT, "Tracks")?;
        let (number, private) = find_track(&tracks)?.unwrap_or((0, &[]));
        // It may be repeated, but not changed.
        if self.tracks_read {
            return if (number, private) == (self.number, &self.codec_private[..]) {
                Ok(())
            } else {
                Err(Error::Malformed("two different Tracks"))
            };
        }
        self.tracks_read = true;
        self.other_version = other_version(&tracks);
        let entries = children(&tracks).flatten().filter(|child| child.0 == TRACK);
        self.others |= entries.count() > 1;
        self.declared = track_numbers(&tracks)?;
        self.codec_private = reserved(private.len())?;
        self.codec_private.extend(private);
        self.number = number;
        Ok(())
    }

    /// Whether a track has this number, or may have it.
    fn declares(&self, number: u64) -> bool {
        self.declared.as_ref().map_or(true, |all| all.binary_search(&number).is_ok())
    }

    /// Reads a Block into `self.block` if it is one of the track, and gives its
    /// time in the Cluster. Passes over it otherwise, with an error if it is of no track
    /// at all.
    fn read_block(&mut self, header: &Header, parent: Option<u64>) -> Result<Option<i16>, Error> {
        const WRONG: Error = Error::Malformed("Block");
        let end = self.stated_end(header, parent)?;
        let mut bytes = [0; 8];
        let (number, _) = number(self.vint(&mut bytes)?).ok_or(WRONG)?;
        let mut fixed = [0; 3];
        self.fill(&mut fixed)?;
        let size = end.checked_sub(self.position).ok_or(WRONG)?;
        if number != self.number {
            self.advance(size)?;
            return match self.declares(number) {
                true => Ok(None),
                false => Err(Error::UndeclaredTrack),
            };
        }
        let [high, low, flags] = fixed;
        if flags & 0b110 != 0 {
            self.refused = Some(|| Error::Laced);
            return Err(Error::Laced);
        }
        // First, as it can only be damage.
        if size > self.length.saturating_sub(self.position) {
            return Err(Error::Truncated);
        }
        if size > self.largest_block as u64 {
            return Err(Error::TooLarge("Block"));
        }
        let mut block = std::mem::take(&mut self.block);
        block.clear();
        block.try_reserve_exact(size as usize).map_err(|_| Error::OutOfMemory)?;
        block.resize(size as usize, 0);
        self.fill(&mut block)?;
        self.block = block;
        Ok(Some(i16::from_be_bytes([high, low])))
    }

    /// Time and position of the Clusters that the Cues give, for any track.
    fn read_cues(&mut self) -> Result<Vec<(i64, u64)>, Error> {
        const WRONG: Error = Error::Malformed("Cues");
        if self.cues_at.is_none() {
            self.follow_seek_head()?;
        }
        let Some(position) = self.cues_at else { return Ok(Vec::new()) };
        let (header, end) = self.element_named(position, CUES)?;
        let data = self.read(&header, Some(end), MAX_ELEMENT, "Cues")?;
        // First of all: a defect elsewhere must not hide it.
        if has_codec_state(&data, self.number) {
            self.refused = Some(|| Error::CodecState);
        }
        self.check()?;
        let mut cues = Vec::new();
        for point in children(&data) {
            let (CUE, point) = point.ok_or(WRONG)? else { continue };
            // The tracks may have Clusters of their own: the first one counts.
            let (mut time, mut cluster) = (None, None);
            for child in children(point) {
                match child.ok_or(WRONG)? {
                    (CUE_START, value) => once(&mut time, uint(value).ok_or(WRONG)?)?,
                    (CUE_PLACE, positions) => {
                        for child in children(positions) {
                            if let (CUE_PLACE_CLUSTER, value) = child.ok_or(WRONG)? {
                                let position = uint(value).ok_or(WRONG)?;
                                cluster = Some(cluster.map_or(position, |c: u64| c.min(position)));
                            }
                        }
                    }
                    _ => {}
                }
            }
            let time = time.and_then(|time| i64::try_from(time.checked_mul(self.tick)?).ok());
            let position = cluster.and_then(|position| self.segment.checked_add(position));
            if let (Some(time), Some(position)) = (time, position) {
                cues.try_reserve(1).map_err(|_| Error::OutOfMemory)?;
                cues.push((time, position));
            }
        }
        Ok(cues)
    }

    /// Whether the Segment ends here. One of unknown size goes to the end of
    /// the file. Not to be asked inside a BlockGroup.
    fn at_end(&self) -> bool {
        match (self.segment_end, self.cluster) {
            (Some(end), _) => self.position == end,
            (None, Some(Cluster { end: Some(_), .. })) => false,
            (None, _) => self.position == self.length,
        }
    }

    /// The end of the Cluster, or of the Segment outside of one or if that of
    /// the Cluster is unknown.
    fn parent_end(&self) -> Option<u64> {
        self.cluster.and_then(|cluster| cluster.end).or(self.segment_end)
    }

    /// The ID and the size of the next element. They must not pass the end of
    /// the element around it.
    fn header(&mut self, parent: Option<u64>) -> Result<Header, Error> {
        let start = self.position;
        let mut bytes = [0; 8];
        let id = self.vint(&mut bytes)?;
        let id = Some(id).filter(|id| id.len() <= 4).and_then(uint);
        let id = id.ok_or(Error::Malformed("an element without a valid ID"))? as u32;
        let (size, _) = size(self.vint(&mut bytes)?).ok_or(Error::Malformed("a size"))?;
        if parent.is_some_and(|parent| self.position > parent) {
            return Err(TOO_LONG);
        }
        Ok(Header { id, start, size })
    }

    /// The bytes of a number of variable length, its marker included.
    fn vint<'a>(&mut self, bytes: &'a mut [u8; 8]) -> Result<&'a [u8], Error> {
        self.fill(&mut bytes[..1])?;
        let length = length(bytes[0]).ok_or(Error::Malformed("a number longer than 8 bytes"))?;
        self.fill(&mut bytes[1..length])?;
        Ok(&bytes[..length])
    }

    /// Where an element ends whose header has just been read; `None` if its
    /// size is unknown. It must end within the element around it.
    fn end_of(&self, header: &Header, parent: Option<u64>) -> Result<Option<u64>, Error> {
        let Some(size) = header.size else { return Ok(None) };
        let end = self.position.checked_add(size);
        match end.filter(|&end| parent.map_or(true, |parent| end <= parent)) {
            Some(end) => Ok(Some(end)),
            None => Err(TOO_LONG),
        }
    }

    /// The same for an element whose size must be known: any but a Segment or a
    /// Cluster.
    fn stated_end(&self, header: &Header, parent: Option<u64>) -> Result<u64, Error> {
        self.end_of(header, parent)?.ok_or(Error::Malformed("a size is missing"))
    }

    /// The data of an element that is held in memory.
    fn read(
        &mut self,
        header: &Header,
        parent: Option<u64>,
        most: u64,
        name: &'static str,
    ) -> Result<Vec<u8>, Error> {
        let end = self.stated_end(header, parent)?;
        let size = end - self.position;
        if size > most {
            return Err(Error::TooLarge(name));
        }
        if end > self.length {
            return Err(Error::Truncated);
        }
        let mut data = reserved(size as usize)?;
        data.resize(size as usize, 0);
        self.fill(&mut data)?;
        Ok(data)
    }

    fn skip(&mut self, header: &Header, parent: Option<u64>) -> Result<(), Error> {
        let end = self.stated_end(header, parent)?;
        self.advance(end - self.position)
    }

    fn fill(&mut self, data: &mut [u8]) -> Result<(), Error> {
        self.input.read_exact(data)?;
        self.position += data.len() as u64;
        Ok(())
    }

    /// Moves on, within the file.
    fn advance(&mut self, count: u64) -> Result<(), Error> {
        if count > self.length.saturating_sub(self.position) {
            return Err(Error::Truncated);
        }
        // Keeps what is buffered, if that is enough.
        self.input.seek_relative(i64::try_from(count).map_err(|_| Error::Truncated)?)?;
        self.position += count;
        Ok(())
    }

    /// Goes to an element of the Segment.
    fn go_to(&mut self, position: u64) -> Result<(), Error> {
        self.move_to(position)?;
        self.cluster = None;
        self.time = None;
        self.unread = false;
        Ok(())
    }

    /// Changes the position and nothing else.
    fn move_to(&mut self, position: u64) -> Result<(), Error> {
        self.input.seek(SeekFrom::Start(position))?;
        self.position = position;
        Ok(())
    }
}

/// The first track of the format: its number and its `CodecPrivate`.
fn find_track(tracks: &[u8]) -> Result<Option<(u64, &[u8])>, Error> {
    const WRONG: Error = Error::Malformed("Tracks");
    if children(tracks).any(|track| track.is_none()) {
        return Err(WRONG);
    }
    for track in children(tracks) {
        let (TRACK, entry) = track.ok_or(WRONG)? else { continue };
        if !has(entry, TRACK_CODEC, |id| text(id) == crate::CODEC_ID.as_bytes()) {
            if children(entry).any(|child| child.is_none()) {
                return Err(WRONG);
            }
            continue;
        }
        let (mut number, mut codec, mut private) = (None, None, None);
        let mut scale = None;
        for child in children(entry) {
            match child.ok_or(WRONG)? {
                (TRACK_NUMBER, value) => once(&mut number, uint(value))?,
                (TRACK_CODEC, value) => once(&mut codec, value)?,
                (TRACK_CODEC_DATA, value) => once(&mut private, value)?,
                (TRACK_TICK_SCALE, value) => once(&mut scale, value)?,
                (TRACK_ENCODINGS, _) => return Err(Error::Encoded),
                _ => {}
            }
        }
        // An empty element has the default value, 1. CodecDelay and SeekPreRoll
        // are ignored, as the binding wants: every sample is to be played.
        if scale.is_some_and(|value| !value.is_empty() && float(value) != Some(1.)) {
            return Err(Error::Scaled);
        }
        // A larger one has no place in a Block.
        let number = number.flatten().filter(|number| (1..=MAX_NUMBER).contains(number));
        let number = number.ok_or(Error::Malformed("TrackNumber"))?;
        let entries = children(tracks).flatten().filter(|(id, _)| *id == TRACK);
        let same = |entry| has(entry, TRACK_NUMBER, |value| uint(value) == Some(number));
        if entries.filter(|(_, entry)| same(entry)).count() > 1 {
            return Err(Error::Malformed("two tracks with the same number"));
        }
        let private = private.ok_or(Error::Malformed("no CodecPrivate"))?;
        if private.len() > MAX_CODEC_PRIVATE {
            return Err(Error::TooLarge("CodecPrivate"));
        }
        return Ok(Some((number, private)));
    }
    Ok(None)
}

/// The version of the first track of the format, whatever it is.
fn other_version(tracks: &[u8]) -> Option<u8> {
    let entries = children(tracks).flatten().filter(|(id, _)| *id == TRACK);
    let mut names = entries.flat_map(|(_, entry)| children(entry).flatten());
    names.find_map(|(id, value)| match text(value).strip_prefix(b"A_OPY") {
        Some(&[digit @ b'0'..=b'9']) if id == TRACK_CODEC => Some(digit - b'0'),
        _ => None,
    })
}

/// The numbers of all the tracks, in order; `None` if one cannot be read.
fn track_numbers(tracks: &[u8]) -> Result<Option<Vec<u64>>, Error> {
    let entries = || children(tracks).flatten().filter(|(id, _)| *id == TRACK);
    let mut numbers = Vec::new();
    numbers.try_reserve_exact(entries().count()).map_err(|_| Error::OutOfMemory)?;
    for (_, entry) in entries() {
        let number = children(entry).flatten().find(|(id, _)| *id == TRACK_NUMBER);
        let Some(number) = number.and_then(|(_, value)| uint(value)) else { return Ok(None) };
        numbers.push(number);
    }
    numbers.sort_unstable();
    Ok(Some(numbers))
}

/// Whether Cues give track `number` a `CueCodecState` other than 0.
fn has_codec_state(cues: &[u8], number: u64) -> bool {
    let points = children(cues).flatten().filter(|(id, _)| *id == CUE);
    points.flat_map(|(_, point)| children(point).flatten()).any(|(id, positions)| {
        id == CUE_PLACE
            && has(positions, CUE_PLACE_TRACK, |value| uint(value) == Some(number))
            && has(positions, CUE_PLACE_STATE, |value| uint(value) != Some(0))
    })
}

/// Whether an element has a child `id` whose value is `wanted`.
fn has(element: &[u8], id: u32, wanted: impl Fn(&[u8]) -> bool) -> bool {
    children(element).flatten().any(|(found, value)| found == id && wanted(value))
}

/// Keeps the value of an element that may be there once. Of two values, another
/// reader might take the other one.
fn once<T>(field: &mut Option<T>, value: T) -> Result<(), Error> {
    match field.replace(value) {
        None => Ok(()),
        Some(_) => Err(Error::Malformed("an element is repeated that must be unique")),
    }
}

/// Memory for `size` bytes, or an error.
fn reserved(size: usize) -> Result<Vec<u8>, Error> {
    let mut data = Vec::new();
    data.try_reserve_exact(size).map_err(|_| Error::OutOfMemory)?;
    Ok(data)
}

/// A string ends at its first zero byte.
fn text(data: &[u8]) -> &[u8] {
    data.split(|&byte| byte == 0).next().unwrap_or_default()
}

fn is_top_level(id: u32) -> bool {
    let of_segment = [CLUSTER, CUES, SEEKS, INFO, TRACKS, CHAPTERS, TAGS, ATTACHMENTS];
    of_segment.contains(&id) || id == HEADER || id == SEGMENT
}

/// The position of an element in the Segment, from a SeekHead.
fn position_of(element: u32, seek_head: &[u8]) -> Result<Option<u64>, Error> {
    const WRONG: Error = Error::Malformed("SeekHead");
    for child in children(seek_head) {
        let (SEEKS_ENTRY, seek) = child.ok_or(WRONG)? else { continue };
        let (mut id, mut position) = (None, None);
        for child in children(seek) {
            match child.ok_or(WRONG)? {
                (SEEKS_ENTRY_ID, value) => once(&mut id, uint(value))?,
                (SEEKS_ENTRY_POSITION, value) => once(&mut position, uint(value))?,
                _ => {}
            }
        }
        if id.flatten() == Some(u64::from(element)) {
            return position.flatten().ok_or(WRONG).map(Some);
        }
    }
    Ok(None)
}
