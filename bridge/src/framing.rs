// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright 2026 The OPY format authors

//! From bytes cut anywhere to the blocks of a file (section 2 of
//! BITSTREAM.md). Nothing here decodes: another encapsulation gives its
//! payloads to [`Stream`](crate::stream::Stream) directly.
//!
//! A file and the packets of a container are the same bytes, but for the four
//! bytes `OPY1`, which may be missing. Blocks say their length, so where the
//! packets are cut does not matter.
//!
//! After a reset, or after damage, the reader looks for a place to start from:
//! a HEAD, or a UNIT with right first fields, both with a right check, or on the
//! very first byte any of these before its end is there.
//!
//! A block may hold copies of such places: they are data, and nothing in it is
//! played before the block is known to be wrong: its check decides, once it is
//! there. A wrong length would hide all that follows until then. So the end of a UNIT
//! whose inner blocks are wrong is awaited only as far as a unit may go: the
//! `largest_unit` of the header, or a bound without it. Beyond that, it ends at the next
//! good unit. After a reset, whatever the stream seems to begin with gives way as soon as
//! two good units in a row are found in it. The other blocks are opaque: their end has to
//! come, or that of the stream.
//!
//! The blocks of a stream whose header is refused are opaque too. Its units are known by
//! the checks that depend on that header, and nothing is said of them.
//!
//! Where a block must start, one that is too long to be held is passed by its length: what
//! it holds is still data. If the stream can be played, its own units show that the length
//! was wrong, unless another header comes before them.
//!
//! What was verified at a place is kept with that place, and is of no use for any other:
//! so each block is verified once, wherever the packets are cut.
//!
//! A UNIT whose check is wrong, but not that of its first fields, is given with
//! what it holds (section 11), up to where the stream goes on.

use crate::logging::warning;
use crate::sums::{Sums, STEP};
use opy_decoder::{
    crc16, crc16_from, crc32, crc32_after, Error, Head, UnitChecks, UnitFields, SIGNATURE, VERSION,
};
use std::ops::Range;

pub const MAGIC: &[u8] = &SIGNATURE;

/// Whether these bytes are the signature of a file, or its beginning if they are fewer.
/// That of any version, so that another one is refused as such: see [`Item::Start`].
pub fn is_magic(bytes: &[u8]) -> bool {
    let shown = &bytes[..bytes.len().min(MAGIC.len())];
    let (name, digit) = shown.split_at(shown.len().min(MAGIC.len() - 1));
    MAGIC.starts_with(name) && digit.iter().all(u8::is_ascii_digit)
}
pub const HEAD: u64 = 1;
pub const PROGRAMME: u64 = 2;
pub const UNIT: u64 = 3;
const SOURCE: u64 = 10;
const DIGEST: u64 = 14;
const GAINS: u64 = 16;

/// Bytes read into the buffer at once, however many the host gives.
pub const PIECE: usize = 1 << 16;
/// The largest HEAD that is read. The fields of version 1 take less than 600 bytes, but any
/// may follow them. A longer one is refused, and passed without being held.
pub const MAX_HEAD: usize = 1 << 16;
/// The largest one looked for after damage without `OPY1`. A false one, often found in
/// sound, hides what follows it until its end has come: in noise, that is so for 3% of the
/// places. With 64 KiB it would be 27%.
const MAX_FOUND_HEAD: usize = 1 << 12;
/// The version and `tools` of a HEAD, and maybe more: why its stream is refused, before
/// anything else.
pub type HeadStart = [u8; 1 + 9];
/// The version, and the eight numbers up to `largest_unit`, take no more bytes.
const LONGEST_SPLIT: usize = 1 + 8 * 9;
/// The largest PROGRAMME looked for after damage: a false one hides what follows it until
/// its end has come.
const MAX_FOUND_PROGRAMME: u64 = 1 << 16;
/// The smallest payload of a HEAD.
pub const SHORTEST_HEAD: u64 = 13;
/// What a unit is expected to hold besides audio, at most. A larger one is awaited
/// too, but not looked for.
pub const MAX_OTHER: usize = 1 << 20;
/// The largest block that is held. One that is not read is held only from where a stream
/// seems to start inside. A longer one is passed by its length if it must start there and
/// is not read, or if the stream is refused; otherwise that length is taken for damage.
pub const MAX_BLOCK: u64 = 1 << 26;

/// What comes next in the stream. The ranges are for [`Framer::bytes`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Item {
    /// `OPY` and a digit: another stream begins, and the header of the last one no longer
    /// holds, whatever happens to the new one. With the version that the digit says.
    Start(u8),
    /// A HEAD, PROGRAMME or UNIT block: its type, its payload, and the size of
    /// the whole block.
    Block(u64, Range<usize>, usize),
    /// A HEAD whose check is right, longer than [`MAX_HEAD`], and the bytes that it starts
    /// with. The blocks of its stream are passed.
    LongHead(HeadStart),
    /// A UNIT that is damaged after its first fields: its payload, or what is
    /// left of it.
    DamagedUnit(Range<usize>),
    /// Something that the format forbids, under a right check: no damage.
    Defect(Error),
    /// A block is damaged. What is left of it comes later, once its end is known.
    Suspect(Error),
    /// Bytes were added before a unit, which comes next.
    Added,
    /// What looks like a HEAD is damaged. It may be another block, whose type is wrong:
    /// the last header stays, and only plays the units that have the same.
    DamagedHead,
    /// A new HEAD is cut: that of the last stream no longer holds.
    LostHead,
    /// Something else than a block that is allowed here. The reader has begun
    /// to look for a place to start again from, and says it once.
    Damage(Error),
}

/// Where the reader is.
#[derive(Clone, Copy)]
enum State {
    /// Where a block must start.
    Boundary,
    /// In the payload of a block that is not read.
    Skipping(Skip),
    /// At a damaged UNIT whose end is not known.
    Broken(Broken),
    /// Nowhere known.
    Seeking,
}

#[derive(Clone, Copy)]
struct Skip {
    code: u64,
    /// Bytes of the payload still to pass.
    left: u64,
    /// The check of what was passed.
    crc: u32,
    /// Bytes of its type and its length, and of the whole block.
    header: usize,
    size: u64,
    /// Too long to be held (`MAX_BLOCK`): only this stream may go on inside.
    long: bool,
    /// It holds a stream: units that follow, even like those of this one, are data.
    holds_a_stream: bool,
    /// For a HEAD: how it starts, and what the checks of its units take from what was
    /// passed.
    head: Option<(HeadStart, UnitChecks)>,
}

#[derive(Clone, Copy)]
struct Broken {
    /// Where its payload starts.
    payload: usize,
    /// Where its length says that it ends, until this is known to be wrong.
    end: Option<usize>,
}

enum Step {
    More,
    /// The same, and nothing that is there may be looked at before.
    Wait,
    Magic,
    /// A block that is not read, and the size of what precedes its payload.
    Skip(Skip, usize),
    /// A block that may not stand here, though its check is right.
    Defect(Error, usize),
    /// Type, payload and end.
    Block(u64, Range<usize>, usize),
    Broken(Broken),
    /// The type of another block whose check is wrong, and where its length says
    /// that it ends.
    Damaged(u64, usize),
    /// This many bytes are no part of the unit that comes after them.
    Extra(usize),
    /// Why, and whether this looked like a block of the stream.
    Bad(Error, bool),
}

/// What the blocks inside a UNIT say of it.
#[derive(Clone, Copy, PartialEq)]
enum Inside {
    /// It cannot be right, whatever comes next.
    Wrong,
    /// Nothing is wrong yet.
    More,
    Whole,
}

/// The unit whose end is awaited.
#[derive(Clone, Copy)]
enum Awaited {
    /// The blocks inside are right up to here. 0: not known.
    Right(usize),
    /// They are no longer.
    Wrong,
}

/// What was found inside a block whose end is awaited.
#[derive(Default)]
struct Chain {
    /// The first place that a stream can start from.
    first: Option<usize>,
    /// The end of the last HEAD or UNIT found.
    end: usize,
    /// How many units in a row end there, and what the next one follows: its number
    /// and its place.
    units: usize,
    next: (u64, u64),
    /// The header by which they are recognised, if one was found there.
    head: Option<Option<Head>>,
}

/// What was verified at the place that is looked at, so as not to do it again with each
/// packet. It says nothing of any other place.
#[derive(Clone, Copy, Default)]
struct Candidate {
    /// A stream can start there.
    found: bool,
    /// For a UNIT, where the first of its blocks not verified yet is. 0: not known.
    inside: usize,
    /// For a HEAD with a right check that this version does not read: what the checks of
    /// its units take from it.
    unread: Option<UnitChecks>,
    /// For a UNIT in a long block: where the first block not verified yet is that comes
    /// after it, and the last unit before that place. 0: not known.
    after: usize,
    last: Option<UnitFields>,
}

impl Candidate {
    /// The first `count` bytes have left the buffer; all of these places are beyond.
    fn drain(&mut self, count: usize) {
        self.inside = self.inside.saturating_sub(count);
        self.after = self.after.saturating_sub(count);
    }
}

/// The header of the stream around a chain, and what its next unit follows.
type Outer = (Option<Head>, Option<(u64, u64, u64)>);

pub struct Framer {
    buffer: Vec<u8>,
    position: usize,
    /// Where the last packet starts in what was received since the reset, and whether it
    /// has been received whole.
    packet: Option<u64>,
    packet_is_whole: bool,
    /// Since the reset, a right block has gone from one packet to the next: the packets are
    /// not those of a container, and where they end says nothing.
    cut_anywhere: bool,
    /// All that came before the last packet was passed when it came.
    starts_apart: bool,
    head: Option<Head>,
    /// The stream is refused: `head` only serves to pass its blocks whole.
    refused: bool,
    /// The bytes of the last one that the checks of its units depend on, and how many
    /// of them come before the others.
    head_bytes: Vec<u8>,
    head_split: usize,
    state: State,
    /// Nothing says yet, since the reset, that this is not inside a unit.
    first: bool,
    /// The damage of the block that is here has been told.
    suspected: bool,
    /// A unit has come since the header.
    in_units: bool,
    /// The size of the largest good one since then.
    largest_seen: usize,
    /// Bytes of PROGRAMME and of the SOURCE blocks before the first unit.
    configuration: usize,
    /// The number that follows that of the last unit, where this one ends in the
    /// stream, and up to how many bytes received only a later one is looked for
    /// (section 11). A container may go back without a word: then nothing would
    /// ever be found.
    last: Option<(u64, u64, u64)>,
    /// The header has come, and neither PROGRAMME nor a unit after it: PROGRAMME is looked
    /// for too.
    describing: bool,
    /// Up to how many bytes received it is looked for as well: what may have been a
    /// HEAD is damaged, and its end is not known.
    programme_until: u64,
    /// Bytes that may still be passed before it is said that nothing was
    /// found. `None` once it has been said.
    silent_for: Option<u64>,
    /// Where to go on looking for a start, which may be a possible one whose end
    /// has not come, and what is known of that place.
    scanned: usize,
    candidate: Candidate,
    /// In a long block, where this stream would go on from: the first right UNIT found, or
    /// PROGRAMME if it is still to come.
    kept: Option<usize>,
    /// Up to how many bytes received this stream is known to go on.
    known_until: u64,
    awaited: Awaited,
    chain: Chain,
    /// Bytes passed by those that looked for two units, since the reset.
    searched: u64,
    /// The bytes ended inside a HEAD, and nothing was found after its start.
    cut_head: bool,
    /// The packets are whole blocks: what is cut is damaged, and no new HEAD.
    whole_blocks: bool,
    /// No more bytes will come.
    ended: bool,
    /// The checks of what is in the buffer: of units, and of the other blocks.
    unit_sums: Sums,
    sums: Sums,
    /// What takes the place of `head` while the block after another one is looked at, made
    /// once since it allocates.
    stand_in: Option<Head>,
    /// Bytes received, and what was read of the blocks inside possible units, since
    /// the reset: what false units may cost is bounded by what has been received.
    received: u64,
    examined: u64,
}

impl Default for Framer {
    fn default() -> Self {
        Framer {
            buffer: Vec::new(),
            position: 0,
            packet: None,
            packet_is_whole: false,
            cut_anywhere: false,
            starts_apart: false,
            head: None,
            refused: false,
            head_bytes: Vec::new(),
            head_split: 0,
            state: State::Boundary,
            first: true,
            suspected: false,
            in_units: false,
            largest_seen: 0,
            configuration: 0,
            last: None,
            describing: false,
            programme_until: 0,
            silent_for: None,
            scanned: 1,
            candidate: Candidate::default(),
            kept: None,
            known_until: 0,
            awaited: Awaited::Right(0),
            chain: Chain::default(),
            searched: 0,
            cut_head: false,
            whole_blocks: false,
            ended: false,
            unit_sums: Sums::new(|state, bytes| !crc32_after(!state, bytes)),
            sums: Sums::new(|state, bytes| crc16_from(state as u16, bytes).into()),
            stand_in: opaque_head(UnitChecks { crc16: 0, crc32: 0 }),
            received: 0,
            examined: 0,
        }
    }
}

impl Framer {
    /// The header of the stream, by which units are recognised, and its payload. `None`
    /// if it is refused.
    pub fn set_head(&mut self, head: Option<Head>, payload: Range<usize>) {
        let payload = &self.buffer[payload];
        let (before, after) = checked_parts(payload);
        self.head_split = before.len();
        self.head_bytes.clear();
        self.head_bytes.extend_from_slice(before);
        self.head_bytes.extend_from_slice(after);
        let refused = head.is_none();
        let head = head.or_else(|| opaque_head(unit_checks(payload)));
        self.replace_head(head);
        self.refused = refused;
        self.describing = !refused;
    }

    /// The last header no longer holds. What was found was found with it.
    pub fn forget_head(&mut self) {
        if self.head.is_some() {
            self.replace_head(None);
            self.look_from(self.position + 1);
        }
    }

    fn replace_head(&mut self, head: Option<Head>) {
        self.head = head;
        self.refused = false;
        self.describing = false;
        self.in_units = false;
        self.largest_seen = 0;
        self.configuration = 0;
        self.last = None;
        self.known_until = 0;
    }

    /// Whether there is a header, and it is not refused.
    fn can_play(&self) -> bool {
        self.head.is_some() && !self.refused
    }

    /// Forgets the bytes held. The header stays: a stream goes on at any unit
    /// after a seek. Except if a new one was there, damaged or not complete: then
    /// neither holds, and this is `true`.
    pub fn reset(&mut self) -> bool {
        let replaced =
            self.can_play() && !self.whole_blocks && (self.cut_head || self.has_begun_a_head());
        if replaced {
            self.replace_head(None);
        }
        self.buffer.clear();
        self.packet = None;
        self.cut_anywhere = false;
        self.unit_sums.clear();
        self.sums.clear();
        self.received = 0;
        self.examined = 0;
        self.searched = 0;
        self.cut_head = false;
        self.ended = false;
        self.boundary(0);
        self.describing = false;
        self.first = true;
        self.last = None;
        self.known_until = 0;
        replaced
    }

    /// The next pieces are those of another packet.
    pub fn begin_packet(&mut self) {
        self.packet = Some(self.received);
        self.starts_apart = self.is_between_blocks();
        self.packet_is_whole = false;
    }

    /// All of them were given.
    pub fn end_packet(&mut self) {
        self.packet_is_whole = true;
    }

    /// The largest piece to give next. The last byte of a long block comes apart: what is
    /// found inside it is found before its check is there, wherever the packets are cut.
    pub fn room(&self) -> usize {
        let end = match self.state {
            State::Skipping(skip) if skip.long => {
                usize::try_from(skip.left).ok().and_then(|left| self.position.checked_add(left))
            }
            State::Boundary => self
                .block_at(self.position)
                .map(|(_, payload)| payload)
                .filter(|payload| payload.len() as u64 > MAX_BLOCK)
                .map(|payload| payload.end),
            _ => None,
        };
        // The check has two bytes at least.
        let missing = end.map_or(0, |end| end.saturating_add(1).saturating_sub(self.buffer.len()));
        if missing == 0 {
            PIECE
        } else {
            missing.min(PIECE)
        }
    }

    /// Takes a piece of the stream, of [`Framer::room`] bytes at most. Call
    /// [`Framer::next_item`] until it gives nothing before the next piece, or
    /// watch [`Framer::held`].
    pub fn push(&mut self, piece: &[u8]) {
        let scanned = self.chain.first.unwrap_or(self.scanned);
        let useless = match self.state {
            State::Boundary | State::Broken(_) => self.position,
            State::Skipping(_) => self.position.min(self.kept.unwrap_or(scanned)),
            State::Seeking => scanned,
        };
        let useless = useless.min(self.buffer.len()) / STEP * STEP;
        // Not at every piece if much is held: moving it costs too.
        if useless > self.buffer.len() / 2 {
            self.buffer.drain(..useless);
            self.unit_sums.drain(useless);
            self.sums.drain(useless);
            self.position = self.position.saturating_sub(useless);
            self.scanned -= useless;
            self.chain.first = self.chain.first.map(|first| first - useless);
            self.chain.end = self.chain.end.saturating_sub(useless);
            self.candidate.drain(useless);
            self.kept = self.kept.and_then(|at| at.checked_sub(useless));
            if let Awaited::Right(inside) = &mut self.awaited {
                *inside = inside.saturating_sub(useless);
            }
            if let State::Broken(broken) = &mut self.state {
                broken.payload -= useless;
                broken.end = broken.end.map(|end| end - useless);
            }
        }
        self.ended = false;
        self.buffer.extend_from_slice(piece);
        self.received += piece.len() as u64;
    }

    /// No more bytes will come: what is not complete will never be.
    pub fn end(&mut self) {
        self.ended = true;
    }

    pub fn bytes(&self, range: Range<usize>) -> &[u8] {
        self.buffer.get(range).unwrap_or_default()
    }

    /// Bytes received and not passed yet.
    pub fn held(&self) -> usize {
        self.buffer.len().saturating_sub(self.position)
    }

    /// Whether the packets are whole blocks, as those of a container. Then a piece at the
    /// end of one is no HEAD whose end comes later.
    pub fn expect_whole_blocks(&mut self, whole: bool) {
        self.whole_blocks = whole;
    }

    /// Whether all that came is whole blocks, all of them passed.
    pub fn is_between_blocks(&self) -> bool {
        matches!(self.state, State::Boundary) && self.held() == 0
    }

    /// Whether a unit has come since the header.
    pub fn in_units(&self) -> bool {
        self.in_units
    }

    /// The size of PROGRAMME and of the SOURCE blocks before the first unit.
    pub fn configuration(&self) -> usize {
        self.configuration
    }

    pub fn next_item(&mut self) -> Option<Item> {
        loop {
            // `None`: nothing to say, but the reader has moved.
            let item = match self.state {
                State::Boundary if self.position >= self.buffer.len() => {
                    return self.head_was_cut();
                }
                State::Boundary => self.block()?,
                State::Skipping(skip) => self.pass(skip)?,
                State::Broken(broken) => self.end_of(broken)?,
                State::Seeking => match (self.next_start(), self.nothing_found()) {
                    (_, Some(damage)) => Some(damage),
                    (Some(start), None) => {
                        self.boundary(start);
                        None
                    }
                    (None, None) => return self.head_was_cut(),
                },
            };
            if item.is_some() && !(self.refused && item.as_ref().is_some_and(is_of_a_stream)) {
                return item;
            }
        }
    }

    // In what follows, the outer `None` waits for more bytes.

    /// The block that starts here.
    fn block(&mut self) -> Option<Option<Item>> {
        let step = self.step();
        let wrong =
            matches!(step, Step::Broken(_) | Step::Damaged(..) | Step::Extra(_) | Step::Bad(..));
        if let (true, Awaited::Right(next)) = (self.first && wrong, self.awaited) {
            // What was inside before its end came counts, even if all came at once.
            let whole = self
                .block_at(self.position)
                .is_some_and(|(code, payload)| payload.end + check_size(code) <= self.buffer.len());
            if whole && self.gives_way_before(next)? {
                return Some(None);
            }
        }
        if let (Awaited::Wrong, Step::Broken(_) | Step::Damaged(..)) = (self.awaited, &step) {
            // Its check tells that it is damaged: nothing in it is known to be right.
            self.awaited = Awaited::Right(0);
            self.look_from(self.position + 1);
        }
        Some(match step {
            Step::More => return self.unfinished(),
            Step::Wait => return None,
            Step::Magic => {
                let version = self.buffer[self.position + MAGIC.len() - 1] - b'0';
                self.boundary(self.position + MAGIC.len());
                self.replace_head(None);
                Some(Item::Start(version))
            }
            Step::Skip(skip, start) => {
                if skip.long {
                    let Skip { code, size, .. } = skip;
                    warning!("a block of type {code} takes {size} bytes: it is passed over");
                }
                if skip.head.is_some() && !self.first {
                    // As after a damaged one, if its length is wrong.
                    self.last = None;
                    self.programme_until = u64::MAX;
                }
                if skip.long || skip.head.is_some() {
                    // What was looked for until now is not all that counts there.
                    self.look_from(self.position + 1);
                }
                self.position += start;
                self.state = State::Skipping(skip);
                None
            }
            Step::Defect(error, end) => {
                // Its check is right: what it holds is data all the same.
                let start = self.place(self.position);
                self.boundary(end);
                self.is_past_a_right_block(start);
                Some(Item::Defect(error))
            }
            Step::Block(code, payload, end) => {
                let size = end - self.position;
                match code {
                    PROGRAMME => {
                        self.describing = false;
                        if self.first {
                            // A seek led back to it: what comes before the units comes again.
                            (self.in_units, self.configuration) = (false, 0);
                        }
                        self.configuration = self.configuration.saturating_add(size);
                    }
                    UNIT => {
                        self.unit_at(payload.start);
                        self.largest_seen = self.largest_seen.max(size);
                    }
                    _ => {}
                }
                let start = self.place(self.position);
                self.boundary(end);
                self.is_past_a_right_block(start);
                Some(Item::Block(code, payload, size))
            }
            Step::Broken(broken) => {
                self.break_off(broken);
                None
            }
            Step::Damaged(code, end) => {
                if self.first && self.give_way(end)? {
                    return Some(None);
                }
                // After a seek, which may lead anywhere, more has to show it.
                let a_head =
                    code == HEAD && (!self.first || self.is_a_new_head(self.position, false));
                let header = self.block_at(self.position).map_or(0, |(_, payload)| payload.start);
                match self.pass_damaged(code, header, end, a_head)? {
                    Some(Item::Damage(_)) if a_head => Some(self.damaged_head()),
                    item => item,
                }
            }
            Step::Extra(count) => {
                let first = self.first;
                self.boundary(self.position + count);
                (!first).then_some(Item::Added)
            }
            Step::Bad(error, a_block) => self.lost(error, a_block),
        })
    }

    /// The unit that is here is damaged.
    fn break_off(&mut self, broken: Broken) {
        // What looks like a PROGRAMME in it is none, if its first fields say that it is one.
        let fields = self.unit_from(broken.payload);
        let known = fields.is_some_and(|fields| self.is_possible(&fields, self.position));
        if known && std::mem::take(&mut self.describing) {
            self.look_from(self.position + 1);
        }
        self.state = State::Broken(broken);
    }

    /// If it was a new one, a PROGRAMME may follow, and units that do not come after the
    /// last one: any of them is good to tell.
    fn damaged_head(&mut self) -> Item {
        self.last = None;
        self.look_from(self.position + 1);
        if let State::Seeking = self.state {
            self.programme_until = self.place(self.position + MAX_FOUND_HEAD);
        }
        Item::DamagedHead
    }

    fn pass(&mut self, skip: Skip) -> Option<Option<Item>> {
        let rest = &self.buffer[self.position.min(self.buffer.len())..];
        let passed = usize::try_from(skip.left).unwrap_or(usize::MAX).min(rest.len());
        let ends_here = skip.left > 0;
        let skip = skip.after(&rest[..passed]);
        let check = rest.get(passed..passed + check_size(skip.code)).filter(|_| skip.left == 0);
        let right = check.map(|check| skip.crc.to_le_bytes().starts_with(check));
        self.position += passed;
        self.state = State::Skipping(skip);
        if skip.long {
            let start = match right {
                None => self.next_own_start(skip),
                Some(_) if ends_here => self.own_start_before_the_check(skip),
                // It was looked for when the end came.
                Some(_) => None,
            };
            if let Some(start) = start {
                let first = self.first;
                self.boundary(start);
                return Some((!first).then(|| match skip.code {
                    HEAD => self.damaged_head(),
                    code => Item::Damage(Error::Damaged(code)),
                }));
            }
        }
        match right {
            None if skip.long && self.ended => Some(self.lost_long(skip.code)),
            None if skip.long => None,
            None if self.ended => {
                let lost = self.lost(Error::Damaged(skip.code), !self.first);
                Some(self.or_a_head(skip.code, lost))
            }
            None if self.first => {
                if skip.code == HEAD && !self.a_head_gives_way()? {
                    return None;
                }
                self.give_way_or_wait()
            }
            None => {
                self.warn_of_a_start(skip.code);
                None
            }
            Some(true) => {
                // A unit may hold such a block, and a seek may lead there. If the stream is
                // refused, what follows is data all the same.
                let first = self.first && skip.code != UNIT && !self.refused;
                self.boundary(self.position + check_size(skip.code));
                self.is_past_a_right_block(self.place(self.position) - skip.size);
                if let Some((head, checks)) = skip.head {
                    self.replace_head(opaque_head(checks));
                    self.refused = true;
                    return Some(Some(Item::LongHead(head)));
                }
                self.first = first;
                if first {
                    return Some(None);
                }
                if skip.code == SOURCE && self.in_units {
                    return Some(Some(Item::Defect(Error::MisplacedBlock(SOURCE))));
                }
                if skip.code == SOURCE {
                    self.configuration = self.configuration.saturating_add(skip.whole());
                }
                Some(None)
            }
            Some(false) if skip.long => {
                let mut end = self.position + check_size(skip.code);
                let mut goes_on = (!self.first || self.refused) && self.goes_on(end)?;
                if !goes_on && self.refused && ends_as_a_unit(skip.code) {
                    // It may be a unit with bytes added before it, whose check is longer.
                    end = self.position + check_size(UNIT);
                    goes_on = self.goes_on(end)?;
                }
                if !goes_on {
                    return Some(self.lost_long(skip.code));
                }
                self.boundary(end);
                Some(Some(match skip.code {
                    HEAD => self.damaged_head(),
                    code => Item::Damage(Error::Damaged(code)),
                }))
            }
            Some(false) => {
                let end = self.position + 2;
                if self.first && self.give_way(end)? {
                    return Some(None);
                }
                // What is no longer held was examined.
                let header = (end + skip.header).saturating_sub(skip.whole());
                let item = self.pass_damaged(skip.code, header, end, !self.first)?;
                Some(self.or_a_head(skip.code, item))
            }
        }
    }

    /// What is told of a block of this type that was passed, if it is this damage. In what
    /// a HEAD held, the search goes on from where it was.
    fn or_a_head(&mut self, code: u64, item: Option<Item>) -> Option<Item> {
        match item {
            Some(Item::Damage(_)) if code == HEAD => {
                if let State::Seeking = self.state {
                    self.programme_until = self.place(self.position + MAX_FOUND_HEAD);
                }
                Some(Item::DamagedHead)
            }
            item => item,
        }
    }

    /// A long block is damaged, or never ends: the reader goes on from what began in it and
    /// was still looked at, not from what led to nothing. Except if a PROGRAMME was still to
    /// come, without which nothing plays.
    fn lost_long(&mut self, code: u64) -> Option<Item> {
        let from = self.kept.filter(|_| self.describing).unwrap_or(self.scanned);
        self.programme_until = 0;
        let item = if code == HEAD && !self.first {
            self.state = State::Seeking;
            Some(self.damaged_head())
        } else {
            self.lost(Error::Damaged(code), !self.first)
        };
        self.look_from(from);
        item
    }

    /// The next place where this stream goes on for sure, inside a long block, which would
    /// hide it if its length is wrong. In a refused stream, there is nothing to look for.
    fn next_own_start(&mut self, mut skip: Skip) -> Option<usize> {
        if self.can_play() && !skip.holds_a_stream {
            match self.own_start(usize::MAX) {
                Some(None) => {
                    skip.holds_a_stream = true;
                    self.state = State::Skipping(skip);
                }
                start => return start?,
            }
        }
        // All of it is data: nothing is kept.
        self.look_from(self.position);
        None
    }

    /// The same if all of the block is there: as if nothing had come yet after the first byte
    /// of its check, which starts here. See [`Framer::room`].
    fn own_start_before_the_check(&mut self, skip: Skip) -> Option<usize> {
        let after = self.buffer.split_off(self.position + 1);
        let ended = std::mem::replace(&mut self.ended, false);
        self.received -= after.len() as u64;
        let start = self.next_own_start(skip);
        self.received += after.len() as u64;
        self.ended = ended;
        self.buffer.extend(after);
        start
    }

    /// Looks for a right UNIT that starts before `limit` and leads to more of this stream,
    /// or that is before a place where this stream is known to go on, or before the end of
    /// the input: the length is wrong then. Gives back the first right one in the block, or
    /// PROGRAMME before it if it was still to come. `Some(None)`: there is none, since
    /// another header comes first: that stream is data, with all that follows. `None` if
    /// too few bytes are there to tell.
    fn own_start(&mut self, limit: usize) -> Option<Option<usize>> {
        loop {
            if self.kept.is_some_and(|at| self.place(at) < self.known_until) {
                return Some(self.kept);
            }
            let start = self.scan_up_to(limit, true).filter(|&start| start < limit);
            // What is held stays bounded.
            self.kept = self.kept.filter(|at| (self.scanned - at) as u64 <= MAX_BLOCK);
            let Some(start) = start else {
                return match self.scanned >= limit {
                    true => Some(None),
                    false => self.kept.filter(|_| self.ended).map(Some),
                };
            };
            let Some((code, block)) = self
                .block_at(start)
                .filter(|(code, _)| *code != HEAD && !is_magic(&self.buffer[start..]))
            else {
                return Some(None);
            };
            self.kept = self.kept.or(Some(start));
            if code == PROGRAMME {
                // It does not say whose it is.
                self.scan_from(block.end + check_size(PROGRAMME));
            } else if self.place(start) < self.known_until || self.is_followed()? {
                self.known_until = self.known_until.max(self.place(start) + 1);
            } else {
                // The blocks that were verified are data.
                self.scan_from(self.candidate.after.max(start + 1));
            }
        }
    }

    /// Whether the right UNIT at `scanned` leads to a unit of this stream, to `OPY1` or to
    /// the end; `None` if too few bytes are there to tell. Other right blocks may come
    /// before.
    fn is_followed(&mut self) -> Option<bool> {
        let later = self.ended.then_some(true);
        loop {
            let at = self.candidate.after.max(self.scanned);
            let rest = &self.buffer[at..];
            if rest.len() >= MAGIC.len() && is_magic(rest) {
                return Some(true);
            }
            let (code, length, header) = match block_header(rest) {
                Ok(Some(header)) => header,
                Ok(None) => return later,
                Err(_) => return Some(false),
            };
            if code == UNIT {
                let unit = match self.fields(&rest[header..])? {
                    Ok(unit) => unit,
                    Err(Error::Truncated) => return later,
                    Err(_) => return Some(false),
                };
                if let (Some(last), Some(head)) = (&self.candidate.last, &self.head) {
                    let end = last.start + last.count as u64;
                    let next = (last.index.saturating_add(1), end);
                    return Some(follows(head, next, &unit) && fits(head, &unit));
                }
                self.candidate.last = Some(unit);
            }
            // What is held stays bounded.
            let passed = (at - self.scanned) as u64;
            if code == HEAD || length > MAX_BLOCK || passed > MAX_BLOCK {
                return Some(false);
            }
            let end = at + header + length as usize + check_size(code);
            if end > self.buffer.len() {
                return later;
            }
            if !self.is_right(code, at..end) {
                return Some(false);
            }
            self.candidate.after = end;
        }
    }

    /// After a block that is damaged, if its length is to be believed: the
    /// stream goes on there. `header`: where its payload starts.
    fn pass_damaged(
        &mut self,
        code: u64,
        header: usize,
        end: usize,
        a_block: bool,
    ) -> Option<Option<Item>> {
        match self.is_believed(header, end) {
            Some(true) => {
                self.boundary(end);
                Some(Some(Item::Damage(Error::Damaged(code))))
            }
            // After a seek, it may be no block at all.
            None if self.first => self.give_way_or_wait(),
            None => self.suspect(code),
            Some(false) => Some(self.lost(Error::Damaged(code), a_block)),
        }
    }

    /// Finds where a damaged unit ends. Its length is believed if the stream goes
    /// on there, or if it is a whole packet, as a container gives them.
    fn end_of(&mut self, broken: Broken) -> Option<Option<Item>> {
        let Broken { payload, end } = broken;
        if let Some(end) = end {
            let believed = match end <= self.buffer.len() {
                true => match self.is_believed(self.after_fields(payload), end) {
                    Some(believed) => believed,
                    None => return self.suspect(UNIT),
                },
                false if self.ended => false,
                false => return self.suspect(UNIT),
            };
            if believed {
                return Some(Some(self.damaged_unit(payload, end)));
            }
            self.state = State::Broken(Broken { payload, end: None });
        }
        // The next unit is late: the whole of this one is given up, even if all of it
        // has come already.
        let start = self.next_start();
        let late = payload + 2 * self.largest_unit();
        if let Some(end) = start.or(self.ended.then_some(self.buffer.len())) {
            if end <= late {
                return Some(Some(self.damaged_unit(payload, end)));
            }
        }
        // One that starts before may still be on its way.
        if start.is_some() || self.ended || self.scanned > late {
            self.state = State::Seeking;
            return Some(Some(Item::Damage(Error::Damaged(UNIT))));
        }
        self.suspect(UNIT)
    }

    /// Tells once of a damaged block whose end is awaited: nothing more may come.
    fn suspect(&mut self, code: u64) -> Option<Option<Item>> {
        let told = std::mem::replace(&mut self.suspected, true);
        (!told).then_some(Some(Item::Suspect(Error::Damaged(code))))
    }

    /// Whether the last packet is all here, and goes from the start of the current block
    /// to `end`. The first one after a seek may do so by chance: what follows will tell.
    fn is_a_packet(&self, end: usize) -> bool {
        let passed = match self.state {
            State::Skipping(skip) => skip.size - check_size(skip.code) as u64 - skip.left,
            _ => 0,
        };
        let here = self.place(self.position);
        let starts_here = self.packet.is_some_and(|start| start + passed == here);
        let whole = self.packet_is_whole && self.starts_apart && !self.cut_anywhere;
        !self.first && whole && starts_here && end == self.buffer.len()
    }

    /// The right block that started at this place ends here.
    fn is_past_a_right_block(&mut self, start: u64) {
        let ends = start + 1..self.place(self.position);
        self.cut_anywhere |= self.packet.is_some_and(|packet| ends.contains(&packet));
    }

    /// Whether no inner check sees the damage of the unit with this payload (section 11):
    /// it ends after the last of the good blocks that follow each other from the first
    /// one, since its length says so, or something is there that is right outside a unit
    /// only. The stream goes on at `end`, or ends there: nothing up to it is still to
    /// come, and a block that goes past it is not looked at. If bytes of the check are
    /// lost, the place that the length says is a little later. All of the unit is lost
    /// then: gives back where its first fields end.
    fn unseen(&mut self, payload: usize, end: usize) -> Option<usize> {
        let (first, _) = first_block(&self.buffer[payload..end]).ok()??;
        let (_, last, _) = self.inside(&(payload..end), 0);
        let after = last.max(payload + first) + check_size(UNIT);
        let stated = || self.block_at(self.position)?.1.end.checked_add(check_size(UNIT));
        if after == end || after <= self.buffer.len() && stated() == Some(after) {
            return Some(payload + first);
        }
        let (code, block) = self.block_at(after).filter(|_| after < end)?;
        let block_end = block.end + check_size(code);
        let outside = code == UNIT && self.unit_from(block.start).is_some()
            || block_end <= end && self.is_right(code, after..block_end);
        outside.then_some(payload + first)
    }

    /// The payload of a damaged unit, up to where the stream goes on.
    fn damaged_unit(&mut self, payload: usize, end: usize) -> Item {
        // Bytes added before a unit can make a false start for it: the whole one
        // counts.
        if let (Some(here), Some(next)) = (self.unit_from(payload), self.unit_after(end)) {
            if next.start < here.start + here.count as u64 {
                self.boundary(end);
                return Item::Damage(Error::Damaged(UNIT));
            }
        }
        // Without the check, on four bytes, unless they are not all there.
        let whole = |end: &usize| {
            let kept = self.buffer.get(payload..*end).and_then(|kept| self.fields(kept));
            matches!(kept, Some(Ok(_)))
        };
        let mut kept = [end.saturating_sub(4), end].into_iter().find(whole);
        let here = self.position;
        if self.unit_from(payload).is_some_and(|fields| !self.is_possible(&fields, here)) {
            kept = None;
        }
        if kept.is_some() {
            self.unit_at(payload);
            kept = self.unseen(payload, end).or(kept);
        }
        self.boundary(end);
        match kept {
            Some(kept) => Item::DamagedUnit(payload..kept),
            None => Item::Damage(Error::Damaged(UNIT)),
        }
    }

    /// The first fields of the unit whose payload starts at `payload`.
    fn unit_from(&self, payload: usize) -> Option<UnitFields> {
        self.fields(self.buffer.get(payload..)?)?.ok()
    }

    /// Those of the block that starts at `at`.
    fn unit_after(&self, at: usize) -> Option<UnitFields> {
        let (code, _, start) = block_header(self.buffer.get(at..)?).ok()??;
        self.unit_from(at + start).filter(|_| code == UNIT)
    }

    /// Where the first fields of a unit end.
    fn after_fields(&self, payload: usize) -> usize {
        let fields = self.buffer.get(payload..).and_then(|rest| first_block(rest).ok()?);
        payload + fields.map_or(0, |(first, _)| first)
    }

    /// Whether the damaged block that starts at the current place ends at `end`, as its
    /// length says, if that can be told yet: the stream goes on there, and does not start
    /// again before `header`. Bytes added before a block may be read as one with it.
    ///
    /// In a refused stream, a unit that starts anywhere before the end shows that the length
    /// is wrong: what stands at the end may be a copy, which that unit holds.
    fn is_believed(&mut self, header: usize, end: usize) -> Option<bool> {
        if !self.goes_on(end)? {
            return Some(false);
        }
        if self.refused {
            return Some(!self.has_a_unit_before(end)?);
        }
        if let Some(first) = self.chain.first {
            self.look_from(first);
            self.candidate.found = true;
        }
        let start = self.scan_up_to(header, false);
        let undecided = start.is_none() && self.scanned < header && !self.ended;
        (!undecided).then_some(start.is_none_or(|start| start >= header))
    }

    /// Whether a unit of a refused stream starts before `end`, among the bytes that a search
    /// has not passed; `None` if too few bytes are there to tell. Anything else that a search
    /// finds may be a copy, and does not hide one that comes after it.
    fn has_a_unit_before(&self, end: usize) -> Option<bool> {
        /// The type and the length of a unit, its first fields and their check.
        const LONGEST: usize = 2 * 9 + 4 * 9 + 2;
        let from = self.chain.first.unwrap_or(self.scanned).min(end);
        // Only the last places may lack bytes: all the others are examined once.
        for at in from.max(end.saturating_sub(LONGEST))..end {
            self.is_a_unit(at)?;
        }
        Some((from..end).any(|at| self.is_a_unit(at) == Some(true)))
    }

    /// Whether the right first fields of a unit start at `at`, if that can be told yet.
    fn is_a_unit(&self, at: usize) -> Option<bool> {
        worked(1);
        let rest = self.buffer.get(at..).unwrap_or_default();
        let later = if self.ended { Some(false) } else { None };
        if !rest.first().is_some_and(|&first| may_be_of_type(first, UNIT)) {
            return Some(false);
        }
        let (length, start) = match block_header(rest) {
            Ok(Some((UNIT, length, start))) => (length, at + start),
            Ok(None) => return later,
            _ => return Some(false),
        };
        let end = start.saturating_add(usize::try_from(length).unwrap_or(usize::MAX));
        match self.fields(self.shown(&(start..end))) {
            Some(Ok(_)) => Some(true),
            Some(Err(Error::Truncated)) if self.buffer.len() < end => later,
            _ => Some(false),
        }
    }

    /// Whether the stream goes on at `at`, if that can be told yet.
    fn goes_on(&mut self, at: usize) -> Option<bool> {
        let later = if self.ended { Some(false) } else { None };
        let Some(rest) = self.buffer.get(at..) else {
            return later;
        };
        if rest.is_empty() && self.ended {
            return Some(true);
        }
        if rest.is_empty() {
            return self.is_a_packet(at).then_some(true);
        }
        if is_magic(rest) && (rest.len() >= MAGIC.len() || !self.ended) {
            return (rest.len() >= MAGIC.len()).then_some(true);
        }
        let (code, length, start) = match block_header(rest) {
            Ok(Some(header)) => header,
            Ok(None) => return later,
            Err(_) => return Some(false),
        };
        match self.fields(rest.get(start..).unwrap_or_default()).filter(|_| code == UNIT) {
            // Units only go forward. The check of this one may still be right.
            Some(Ok(unit)) if self.is_possible(&unit, at) => return Some(true),
            Some(Err(Error::Truncated)) => return later,
            // The others are also found inside a unit, where a wrong length may
            // lead. In a refused stream, what they hold is data all the same.
            _ if !self.refused && !matches!(code, HEAD | PROGRAMME | UNIT)
                || length > MAX_OTHER as u64 =>
            {
                return Some(false)
            }
            _ => {}
        }
        let end = at + start + length as usize + check_size(code);
        if end > self.buffer.len() {
            return later;
        }
        Some(self.is_right(code, at..end))
    }

    /// Remembers the place of a unit, whose payload starts at `payload`.
    fn unit_at(&mut self, payload: usize) {
        self.in_units = true;
        self.describing = false;
        self.cut_head = false;
        if let Some(fields) = self.unit_from(payload) {
            let end = fields.start + fields.count as u64;
            let limit = self.place(payload) + (self.largest_unit() + PIECE) as u64;
            self.last = Some((fields.index.saturating_add(1), end, limit));
        }
    }

    /// The first fields of a UNIT; `None` without a header.
    fn fields(&self, payload: &[u8]) -> Option<Result<UnitFields, Error>> {
        self.head.as_ref().map(|head| match self.refused {
            true => opaque_fields(payload, head),
            false => UnitFields::parse(payload, head),
        })
    }

    /// A block must start here.
    fn boundary(&mut self, position: usize) {
        self.position = position;
        self.state = State::Boundary;
        self.first = false;
        self.suspected = false;
        self.silent_for = None;
        self.programme_until = 0;
        self.awaited = Awaited::Right(0);
        self.look_from(position + 1);
    }

    fn look_from(&mut self, position: usize) {
        self.chain = Chain::default();
        self.kept = None;
        self.scan_from(position);
    }

    fn scan_from(&mut self, position: usize) {
        self.scanned = position;
        self.candidate = Candidate::default();
    }

    /// Begins to look for another start. After a seek the first bytes are
    /// rarely those of a block, which is no damage: it is said only if they
    /// looked like one, or later if nothing is found.
    fn lost(&mut self, error: Error, a_block: bool) -> Option<Item> {
        self.state = State::Seeking;
        let first = std::mem::replace(&mut self.first, false);
        if first && self.head.is_some() && !a_block {
            let limit = self.place(self.position) + (self.largest_unit() + PIECE) as u64;
            self.silent_for = Some(limit);
            return None;
        }
        let nothing_yet = first && self.head.is_none();
        Some(Item::Damage(if nothing_yet { Error::NotThisFormat } else { error }))
    }

    fn nothing_found(&mut self) -> Option<Item> {
        let (here, over) = (self.place(self.scanned), self.ended && !self.candidate.found);
        self.silent_for.take_if(|limit| over || here > *limit)?;
        Some(Item::Damage(Error::NotThisFormat))
    }

    /// Where a byte of the buffer is in what was received since the reset.
    fn place(&self, at: usize) -> u64 {
        self.received - self.buffer.len() as u64 + at as u64
    }

    /// The bytes end inside a new HEAD: that of the last stream no longer holds.
    fn head_was_cut(&mut self) -> Option<Item> {
        if !std::mem::take(&mut self.cut_head) || self.whole_blocks || !self.can_play() {
            return None;
        }
        self.replace_head(None);
        Some(Item::LostHead)
    }

    /// The end of the block that starts here has not come. The blocks inside a UNIT may
    /// show that it is damaged, or that it is one that the format forbids. What comes at
    /// its end tells, as if all of it were there, unless no unit is that large.
    fn unfinished(&mut self) -> Option<Option<Item>> {
        let (code, payload) = match self.block_at(self.position) {
            Some(block) => block,
            None if self.ended => {
                self.cut_head = self.is_a_new_head(self.position, !self.first);
                return Some(self.lost(Error::Truncated, false));
            }
            None => return None,
        };
        if self.ended {
            self.cut_head = self.is_a_new_head(self.position, !self.first);
            self.look_from(self.position + 1);
            // The type may be damaged too.
            if self.unit_from(payload.start).is_none() {
                if code == HEAD && !self.first {
                    self.state = State::Seeking;
                    return Some(Some(self.damaged_head()));
                }
                return Some(self.lost(Error::Damaged(code), code == UNIT && !self.first));
            }
            self.break_off(Broken { payload: payload.start, end: None });
            return Some(None);
        }
        if let (UNIT, Awaited::Right(next)) = (code, self.awaited) {
            let (inside, next, _) = self.inside(&payload, next);
            self.awaited = Awaited::Right(next);
            if inside == Inside::Wrong {
                if self.first && self.gives_way_before(next)? {
                    return Some(None);
                }
                self.awaited = Awaited::Wrong;
                self.look_from(next.max(self.position + 1));
            }
        }
        if self.first && code == HEAD {
            let one = |&version: &u8| payload.len() as u64 >= SHORTEST_HEAD && version <= 9;
            if self.buffer.get(payload.start).is_none_or(one) && !self.a_head_gives_way()? {
                return None;
            }
        }
        if let Awaited::Right(_) = self.awaited {
            // What a unit of a refused stream holds is data, once its first fields say
            // that it is one.
            let opaque = self.refused && self.unit_from(payload.start).is_some();
            if self.first && !opaque {
                return self.give_way_or_wait();
            }
            self.warn_of_a_start(code);
            return None;
        }
        if self.first && self.unit_from(payload.start).is_none() {
            // Once it gives way, it was no unit: the seek led elsewhere.
            return self.give_way_or_wait();
        }
        if payload.end + check_size(code) - self.position <= self.largest_block() {
            return self.suspect(code);
        }
        self.look_from(self.position + 1);
        self.break_off(Broken { payload: payload.start, end: None });
        Some(None)
    }

    /// Whether what seems to be a HEAD after a seek is none. It is one until its check
    /// tells. Units of the last stream make it give way, but not a stream that it holds.
    fn a_head_gives_way(&mut self) -> Option<bool> {
        Some(self.can_play() && self.has_two_units(usize::MAX)? && self.chain.head.is_none())
    }

    /// While the end of a block is awaited: whether what is inside is data or the
    /// rest of the stream, only its check will tell.
    fn warn_of_a_start(&mut self, code: u64) {
        if !self.candidate.found && self.next_start().is_some() {
            warning!(
                "a stream seems to start inside a block of type {code}: \
                 nothing plays before the end of this block"
            );
        }
    }

    /// Goes on inside the block that starts here if two good units in a row are there,
    /// the first one before `limit`; `None` if too few bytes are there to tell. After a
    /// seek the first bytes may only look like a block, and announce more than there is.
    /// Once its check is known to be wrong, the end that it announces is the limit: it
    /// may be that of a later unit by chance.
    ///
    /// A block that holds the copy of one unit, or of several apart, is passed whole. So is
    /// one of a refused stream that holds another stream.
    fn give_way(&mut self, limit: usize) -> Option<bool> {
        let given = self.has_two_units(limit)? && !(self.refused && self.chain.head.is_some());
        if given {
            let start = self.next_start()?;
            self.boundary(start);
        }
        Some(given)
    }

    /// The same for one whose end has not come.
    fn give_way_or_wait(&mut self) -> Option<Option<Item>> {
        self.give_way(usize::MAX)?.then_some(None)
    }

    /// The same for what starts like a unit and is wrong: two good units count only before the
    /// bytes that show it, even if all came at once. In a UNIT, these are the first wrong
    /// block, from `next` on, or its own check.
    fn gives_way_before(&mut self, next: usize) -> Option<bool> {
        let Some((code, payload)) = self.block_at(self.position) else { return Some(false) };
        if self.refused || self.unit_from(payload.start).is_none() {
            return Some(false);
        }
        let end = payload.end + check_size(code);
        if code != UNIT {
            return self.give_way(end);
        }
        let (inside, next, _) = self.inside(&payload, next);
        self.awaited = Awaited::Right(next);
        let shown = match block_header(self.shown(&(next..payload.end))) {
            _ if inside != Inside::Wrong => end,
            Ok(Some((code, length, start))) => {
                let end = (next + start) as u64 + length.saturating_add(2);
                match code != UNIT && end <= payload.end as u64 {
                    true => end as usize,
                    false => next + start,
                }
            }
            Err(_) => next + 9,
            Ok(None) => end,
        };
        self.give_way(shown)
    }

    /// Whether there are two such units. Other good blocks may stand between them.
    fn has_two_units(&mut self, limit: usize) -> Option<bool> {
        // Those that follow a HEAD are known by it.
        let mut outer = None;
        if let Some(head) = self.chain.head.take() {
            outer = Some((std::mem::replace(&mut self.head, head), self.last.take()));
        }
        // Many false blocks may each announce more than there is: the work stays in
        // proportion to what is received.
        let mut longer = match self.searched / 32 > self.received + PIECE as u64 {
            true => self.ended.then_some(false),
            false => Some(true),
        };
        let from = self.place(self.scanned);
        while self.chain.units < 2 && longer == Some(true) {
            longer = self.lengthen_chain(limit, &mut outer);
        }
        self.searched += self.place(self.scanned).saturating_sub(from);
        if let Some((head, last)) = outer {
            self.chain.head = Some(std::mem::replace(&mut self.head, head));
            self.last = last;
        }
        longer
    }

    /// Adds the next place found to the chain. `false` if none is before `limit`.
    fn lengthen_chain(&mut self, limit: usize, outer: &mut Option<Outer>) -> Option<bool> {
        // The second one may come right after.
        let limit = limit.saturating_add(self.chain.units);
        let start = match self.scan() {
            Some(start) if start < limit => start,
            None if self.scanned < limit && !self.ended => return None,
            _ => return Some(false),
        };
        let named = self.buffer.len() - start >= MAGIC.len() && is_magic(&self.buffer[start..]);
        let block = start + if named { MAGIC.len() } else { 0 };
        // The check of a longer one is not awaited: what is held stays bounded.
        let too_long = matches!(block_header(&self.buffer[block..]),
            Ok(Some((UNIT, length, _))) if length > MAX_BLOCK);
        let whole = match self.block_at(block) {
            _ if too_long => return self.is_not_whole(start),
            Some((code, payload)) if code == UNIT || payload.len() <= MAX_HEAD => {
                let end = payload.end + check_size(code);
                if end > self.buffer.len() {
                    return self.ended.then_some(false);
                }
                let right = self.is_right(code, block..end);
                if code == UNIT && !right {
                    return self.is_not_whole(start);
                }
                right.then_some((code, payload, end))
            }
            None if matches!(block_header(&self.buffer[block..]), Ok(None)) => {
                return self.ended.then_some(false);
            }
            _ => None,
        };
        let in_a_row = self.chain.units > 0 && self.leads(self.chain.end, start);
        self.chain.first.get_or_insert(start);
        let fields = match &whole {
            Some((UNIT, payload, _)) => self.unit_from(payload.start),
            _ => None,
        };
        if let Some(fields) = fields {
            let follows = |head| follows(head, self.chain.next, &fields);
            let goes_on = in_a_row && self.head.as_ref().is_some_and(follows);
            let end = fields.start + fields.count as u64;
            self.chain.units = if goes_on { self.chain.units + 1 } else { 1 };
            self.chain.next = (fields.index.saturating_add(1), end);
        } else {
            // A header, even if it is damaged: that of the last stream is over.
            let head = whole
                .as_ref()
                .and_then(|(_, payload, _)| Head::parse(&self.buffer[payload.clone()]).ok());
            let last = (std::mem::replace(&mut self.head, head), self.last.take());
            outer.get_or_insert(last);
            self.chain.units = 0;
        }
        self.chain.end = whole.map_or(block + 1, |(_, _, end)| end);
        self.scan_from(self.chain.end);
        Some(true)
    }

    /// Only the first fields of the unit that starts here are known to be right: it does not
    /// count in the chain, but a search finds it.
    fn is_not_whole(&mut self, start: usize) -> Option<bool> {
        self.chain.first.get_or_insert(start);
        self.scan_from(start + 1);
        Some(true)
    }

    /// Whether only good blocks are between these places.
    fn leads(&mut self, mut from: usize, to: usize) -> bool {
        while from < to {
            let Some((code, payload)) = self.block_at(from) else { return false };
            let end = payload.end + check_size(code);
            if end > to || !self.is_right(code, from..end) {
                return false;
            }
            from = end;
        }
        true
    }

    /// Whether all that has come since the start, or a seek, is the beginning of
    /// `OPY1`: probably another file, and the last header says nothing of it.
    pub fn may_begin_a_file(&self) -> bool {
        let rest = self.buffer.get(self.position..).unwrap_or_default();
        let starts_here = self.first && matches!(self.state, State::Boundary);
        starts_here && (1..=MAGIC.len()).contains(&rest.len()) && is_magic(rest)
    }

    /// Whether a HEAD has come that was not given.
    fn has_begun_a_head(&mut self) -> bool {
        // What a stream that has stopped leaves was not examined.
        if let State::Seeking | State::Broken(_) = self.state {
            if let Some(start) = self.next_start() {
                self.boundary(start);
                self.first = false;
            }
        }
        match self.state {
            State::Boundary if self.first => self.is_a_new_head(self.position, false),
            State::Boundary => {
                // A stream that has stopped leaves good blocks before it.
                while !self.is_a_new_head(self.position, true) {
                    let Some((code, payload)) = self.block_at(self.position) else {
                        return false;
                    };
                    let end = payload.end + check_size(code);
                    if end > self.buffer.len() || !self.is_right(code, self.position..end) {
                        return false;
                    }
                    self.position = end;
                }
                true
            }
            State::Seeking | State::Broken(_) => self.is_a_new_head(self.scanned, false),
            State::Skipping(skip) => skip.head.is_some() && !self.first,
        }
    }

    /// Whether `OPY1` or a HEAD starts at `at`, even if it is not complete or its check
    /// is wrong. If a block does not have to start there, sound may be like the first
    /// bytes of a HEAD, and a good stream without its header stays silent: only one like
    /// the last one counts. The units after any other have other checks, so that the
    /// last one plays none of them.
    fn is_a_new_head(&self, at: usize, a_block: bool) -> bool {
        let rest = self.buffer.get(at..).unwrap_or_default();
        if rest.is_empty() {
            return false;
        }
        if is_magic(rest) && (a_block || rest.len() >= MAGIC.len()) {
            return true;
        }
        match self.block_at(at) {
            Some((HEAD, payload)) if a_block => payload.len() as u64 >= SHORTEST_HEAD,
            Some((HEAD, payload)) => self.is_like_the_last(&payload),
            None if a_block => {
                may_be_of_type(rest[0], HEAD)
                    && matches!(uv(rest), Ok(None | Some((HEAD, _))))
                    && matches!(block_header(rest), Ok(None))
            }
            _ => false,
        }
    }

    /// Whether this payload of a HEAD, or what has come of it, is that of the last one
    /// but for a few bytes. `total` and the size of the largest unit do not count: the
    /// checks of the units do not depend on them.
    fn is_like_the_last(&self, payload: &Range<usize>) -> bool {
        let (before, after) = match &self.head {
            Some(_) if !self.refused => self.head_bytes.split_at(self.head_split),
            _ => return false,
        };
        let shown = self.shown(payload);
        let between = payload.len().checked_sub(before.len() + after.len());
        if !between.is_some_and(|size| (2..=20).contains(&size)) {
            return false;
        }
        let rest = shown.get(payload.len() - after.len()..).unwrap_or_default();
        let compared = shown.len().min(before.len()) + rest.len();
        let pairs = shown.iter().zip(before).chain(rest.iter().zip(after));
        compared >= 4 && pairs.filter(|(a, b)| a != b).count() * 5 <= compared
    }

    /// The first place, among the bytes not passed yet, that a stream can start from and
    /// whose check is right.
    fn next_start(&mut self) -> Option<usize> {
        if let Some(first) = self.chain.first {
            self.look_from(first);
            self.candidate.found = true;
        }
        self.scan()
    }

    /// The next one, among the bytes not examined yet. A possible one hides what follows
    /// it until it is known to be wrong, so the cuts change nothing.
    fn scan(&mut self) -> Option<usize> {
        self.scan_up_to(usize::MAX, false)
    }

    /// The same for those that start before `limit`: it may give a later one. `alone`: a
    /// HEAD of any version is one by its check, whatever follows it.
    fn scan_up_to(&mut self, limit: usize, alone: bool) -> Option<usize> {
        while !self.candidate.found {
            if self.scanned >= limit {
                return None;
            }
            let rest = self.buffer.get(self.scanned..).unwrap_or_default();
            // How many of them may start a PROGRAMME that counts.
            let programmes = match self.describing {
                true => u64::MAX,
                false => self.programme_until.saturating_sub(self.place(self.scanned)),
            };
            let begins = |(at, &b): (usize, &u8)| {
                b == MAGIC[0]
                    || may_be_of_type(b, HEAD)
                    || may_be_of_type(b, UNIT)
                    || (at as u64) < programmes && may_be_of_type(b, PROGRAMME)
            };
            let Some(next) = rest.iter().enumerate().position(begins) else {
                worked(rest.len());
                self.scan_from(self.scanned.max(self.buffer.len()));
                return None;
            };
            worked(next + 1);
            if next > 0 {
                self.scan_from(self.scanned + next);
            }
            match self.is_start(alone) {
                // What was like a cut HEAD before was none.
                Some(true) => (self.candidate.found, self.cut_head) = (true, false),
                None if !self.ended => return None,
                None => {
                    self.cut_head |= self.is_a_new_head(self.scanned, false);
                    self.scan_from(self.scanned + 1);
                }
                Some(false) => self.scan_from(self.scanned + 1),
            }
        }
        Some(self.scanned)
    }

    /// Whether a stream can start from `scanned`; `None` if too few bytes are there
    /// to tell.
    fn is_start(&mut self, alone: bool) -> Option<bool> {
        let rest = self.buffer.get(self.scanned..)?;
        let &first = rest.first()?;
        if first == MAGIC[0] || may_be_of_type(first, HEAD) {
            return self.is_head(alone);
        }
        if self.head.is_none() {
            return Some(false);
        }
        let (length, payload) = match block_header(rest) {
            Ok(Some((UNIT, length, payload))) => (length, self.scanned + payload),
            Ok(Some((PROGRAMME, 1..=MAX_FOUND_PROGRAMME, _))) => {
                let (_, payload) = self.block_at(self.scanned)?;
                let end = payload.end + check_size(PROGRAMME);
                let shown = end <= self.buffer.len();
                return shown.then(|| self.is_right(PROGRAMME, self.scanned..end));
            }
            Ok(None) => return None,
            _ => return Some(false),
        };
        if length > MAX_BLOCK && !self.refused {
            return Some(false);
        }
        let payload =
            payload..payload.saturating_add(usize::try_from(length).unwrap_or(usize::MAX));
        match self.fields(self.shown(&payload)) {
            Some(Ok(fields)) if self.is_possible(&fields, self.scanned) => {}
            Some(Err(Error::Truncated)) if self.buffer.len() < payload.end => return None,
            _ => return Some(false),
        }
        if self.refused {
            // They are enough: nothing says what it holds, nor how large it may be.
            return Some(true);
        }
        // Its own check costs little, once it is here. Before, the blocks inside may show
        // that it is wrong.
        let end = payload.end + check_size(UNIT);
        let whole = end <= self.buffer.len();
        if whole && !self.is_right(UNIT, self.scanned..end) || !whole && self.ended {
            return Some(false);
        }
        // Those blocks are always verified before it is believed. Once too much was read
        // of them for nothing, that waits for more bytes: the work stays in proportion to
        // what is received. At the end, sixteen times as much is allowed. Beyond that, or if
        // much has come after it, its check alone decides.
        let allowed = self.received + PIECE as u64;
        if self.examined / 4 > allowed {
            // So that what is kept stays bounded.
            let far = whole && (self.buffer.len() - end) as u64 > MAX_BLOCK;
            if far || self.ended && self.examined / 64 > allowed {
                return Some(true);
            } else if !self.ended {
                return None;
            }
        }
        let (inside, next, read) = self.inside(&payload, self.candidate.inside);
        self.candidate.inside = next;
        self.examined += read as u64;
        match inside {
            Inside::Wrong => Some(false),
            Inside::Whole if whole => Some(true),
            _ => None,
        }
    }

    /// Whether `scanned` is the start of `OPY1` and a HEAD, or of a HEAD whose check is
    /// right.
    fn is_head(&mut self, alone: bool) -> Option<bool> {
        let at = self.scanned;
        let bytes = &self.buffer[at..];
        let named = bytes[0] == MAGIC[0];
        if named && !is_magic(bytes) {
            return Some(false);
        }
        let block = if named { bytes.get(MAGIC.len()..)? } else { bytes };
        if named {
            // A file, even if its HEAD is damaged: that of the last one is over.
            return match uv(block) {
                Ok(None) => None,
                code => Some(matches!(code, Ok(Some((HEAD, _))))),
            };
        }
        let longest = if alone { MAX_HEAD } else { MAX_FOUND_HEAD };
        let (length, start) = match block_header(block) {
            Ok(Some((HEAD, length, start))) if length <= longest as u64 => (length, start),
            Ok(None) => return None,
            _ => return Some(false),
        };
        // That of another version is one too, which is refused. Its number is a digit.
        if length < SHORTEST_HEAD || *block.get(start)? > 9 {
            return Some(false);
        }
        let end = start + length as usize;
        let whole = end + check_size(HEAD);
        block.get(..whole)?;
        if self.candidate.unread.is_none() && self.is_right(HEAD, at..at + whole) {
            let payload = &self.buffer[at + start..at + end];
            if alone || is_of_this_version(payload) {
                return Some(true);
            }
            // Without `OPY1`, its check alone could be right by chance.
            self.candidate.unread = Some(unit_checks(payload));
        }
        if let Some(checks) = self.candidate.unread {
            if self.leads_to_a_block(checks, at + whole)? {
                return Some(true);
            }
        }
        // A damaged one ends the last stream too.
        Some(self.is_a_new_head(at, false))
    }

    /// Whether a right block starts at `at`, after a HEAD that will be refused and from
    /// which the checks of units take this; `None` if too few bytes are there to tell. That
    /// block may be large, and hold another stream: its end is awaited. If the input ends
    /// before, no more will tell, and the check of the HEAD decides.
    fn leads_to_a_block(&mut self, checks: UnitChecks, at: usize) -> Option<bool> {
        let mut head = self.stand_in.take()?;
        head.unit_checks = checks;
        let last = self.head.replace(head);
        let leads = self.is_followed_by_a_block(at);
        self.stand_in = std::mem::replace(&mut self.head, last);
        leads
    }

    /// The same once `head` stands for that HEAD.
    fn is_followed_by_a_block(&mut self, at: usize) -> Option<bool> {
        let rest = self.buffer.get(at..)?;
        let (code, length, start) = match block_header(rest) {
            Ok(Some(header)) => header,
            Ok(None) => return self.ended.then_some(true),
            Err(_) => return Some(false),
        };
        // The first fields of a unit are enough, if their check is right.
        let head = self.head.as_ref()?;
        let payload = at + start;
        let payload =
            payload..payload.saturating_add(usize::try_from(length).unwrap_or(usize::MAX));
        let more = self.buffer.len() < payload.end && !self.ended;
        match opaque_fields(self.shown(&payload), head) {
            Ok(_) if code == UNIT => return Some(true),
            Err(Error::Truncated) if code == UNIT && more => return None,
            _ => {}
        }
        // Not awaited: after a false HEAD, it would hide the rest of a good stream.
        if length > MAX_BLOCK {
            return Some(false);
        }
        let end = at + start + length as usize + check_size(code);
        if end > self.buffer.len() {
            return self.ended.then_some(true);
        }
        Some(self.is_right(code, at..end))
    }

    /// The type and the payload of the block that starts at `start`.
    fn block_at(&self, start: usize) -> Option<(u64, Range<usize>)> {
        let (code, length, payload) = block_header(self.buffer.get(start..)?).ok()??;
        let payload = start + payload;
        let end = payload.checked_add(usize::try_from(length).ok()?)?;
        // So that its check can be added too, where addresses have 32 bits.
        end.checked_add(check_size(code))?;
        Some((code, payload..end))
    }

    /// What has come of a payload.
    fn shown(&self, payload: &Range<usize>) -> &[u8] {
        let end = payload.end.min(self.buffer.len());
        self.buffer.get(payload.start..end).unwrap_or_default()
    }

    /// Reads the blocks inside a UNIT, from `next` on, or from the first one if it
    /// is 0. Gives back where to go on, and how many bytes were read to verify those
    /// that are right: one that is wrong ends it, and costs no more than a header.
    ///
    /// What the format forbids, under a right check, is no sign of damage: the check of
    /// the unit will tell.
    fn inside(&mut self, payload: &Range<usize>, mut next: usize) -> (Inside, usize, usize) {
        let mut read = 0;
        let whole = self.buffer.len() >= payload.end;
        let short = if whole { Inside::Wrong } else { Inside::More };
        let (first, fields_check) = match first_block(self.shown(payload)) {
            Ok(Some((first, check))) => (payload.start + first, check),
            Ok(None) => return (short, 0, 0),
            Err(_) => return (Inside::Wrong, 0, 0),
        };
        if next == 0 {
            next = first;
            // Without them, nothing says where the first block is.
            match self.fields(self.shown(payload)) {
                Some(Ok(_)) => {}
                Some(Err(Error::Truncated)) => return (short, 0, 0),
                None | Some(Err(Error::Damaged(_))) => return (Inside::Wrong, 0, 0),
                Some(Err(_)) => {}
            }
        }
        while next < payload.end {
            let rest = self.shown(&(next..payload.end));
            let (code, length, start) = match block_header(rest) {
                Ok(Some(header)) => header,
                Ok(None) => return (short, next, read),
                Err(_) => return (Inside::Wrong, next, read),
            };
            let left = (payload.end - next - start) as u64;
            if code == UNIT || length.saturating_add(2) > left {
                return (Inside::Wrong, next, read);
            }
            let end = next + start + length as usize + 2;
            if end > self.buffer.len() {
                return (Inside::More, next, read);
            }
            if !self.is_right_after(fields_check, next..end) {
                return (Inside::Wrong, next, read);
            }
            read += (end - next).min(2 * STEP);
            next = end;
        }
        (if next == payload.end { Inside::Whole } else { Inside::Wrong }, next, read)
    }

    /// Whether the check that ends a block of the buffer is right (section 2), for the
    /// price of a short one.
    fn is_right(&mut self, code: u64, block: Range<usize>) -> bool {
        if code != UNIT {
            return self.is_right_after(0xFFFF, block);
        }
        let Some(head) = &self.head else { return false };
        let end = block.end - check_size(UNIT);
        let sum = !self.unit_sums.of(!head.unit_checks.crc32, &self.buffer, block.start..end);
        self.buffer[end..block.end] == sum.to_le_bytes()
    }

    /// The same for a block that is no UNIT, from the initial value of its crc16: the
    /// `fields_check` of a UNIT for those inside it, so that those of another one are
    /// wrong there.
    fn is_right_after(&mut self, initial: u16, block: Range<usize>) -> bool {
        let end = block.end - 2;
        let sum = self.sums.of(initial.into(), &self.buffer, block.start..end) as u16;
        self.buffer[end..block.end] == sum.to_le_bytes()
    }

    /// The largest payload of a UNIT. The samples take three bytes each; an
    /// encoder that makes them larger has not compressed them.
    fn largest_unit(&self) -> usize {
        let samples = |head: &Head| head.elements() * longest_unit(head);
        self.head.as_ref().map_or(0, |head| 4 * samples(head)) + MAX_OTHER
    }

    /// The largest UNIT block that may be whole: a damaged one that is larger has a
    /// wrong length.
    fn largest_block(&self) -> usize {
        let stated = self.head.as_ref().map_or(0, |head| head.largest_unit);
        match (usize::try_from(stated), self.largest_seen) {
            (Ok(0) | Err(_), 0) => self.largest_unit(),
            // To wait longer may be to wait for many units.
            (Ok(0) | Err(_), seen) => self.largest_unit().min(PIECE.max(4 * seen)),
            (Ok(stated), _) => stated,
        }
    }

    /// Whether the stream has room for this unit, which starts at `at`, after the last
    /// one. Of a refused one, nothing says so.
    fn is_possible(&self, unit: &UnitFields, at: usize) -> bool {
        let fits = |head| fits(head, unit);
        self.refused || self.is_later(unit, at) && self.head.as_ref().is_some_and(fits)
    }

    /// Units only go forward, and are counted.
    fn is_later(&self, fields: &UnitFields, at: usize) -> bool {
        self.last.is_none_or(|(next, end, limit)| {
            self.place(at) > limit
                || self.head.as_ref().is_some_and(|head| follows(head, (next, end), fields))
        })
    }

    /// Looks at the bytes from the current position on, without moving. A right check
    /// comes before anything that looks like damage.
    fn step(&mut self) -> Step {
        let rest = &self.buffer[self.position..];
        // Another file starts, even if its HEAD is damaged. Other bytes may be a block
        // of type 79.
        if is_magic(rest) {
            if rest.len() >= MAGIC.len() {
                return Step::Magic;
            } else if !self.ended {
                return Step::More;
            }
        }
        let (code, length, start) = match block_header(rest) {
            Ok(Some(header)) => header,
            Ok(None) => return Step::More,
            Err(error) => return Step::Bad(error, false),
        };
        // A stream begins with HEAD.
        if self.first && self.head.is_none() && code != HEAD {
            return Step::Bad(Error::NotThisFormat, false);
        }
        // What a unit starts with, whatever the type and the length say: they may be
        // damaged.
        let fields = self.fields(&rest[start..]);
        let undecided = matches!(fields, Some(Err(Error::Truncated)));
        let a_unit = matches!(&fields, Some(Ok(unit)) if self.is_possible(unit, self.position));
        let payload = self.position + start;
        let opaque = code % 2 == 0 && !matches!(code, PROGRAMME | 4 | 6 | DIGEST | GAINS);

        // One that is longer is not read.
        let long_head = code == HEAD && length > MAX_HEAD as u64;
        let largest = match code {
            HEAD if !a_unit => MAX_HEAD as u64,
            // The type of a damaged unit may have become this one.
            HEAD => self.largest_block().max(MAX_HEAD) as u64,
            _ => MAX_BLOCK,
        };
        if length > largest {
            if undecided && (self.first || !self.refused) {
                return if self.first || self.ended { Step::More } else { Step::Wait };
            }
            if a_unit && !self.refused {
                // Where a block must start, what it holds may be like the start of a unit.
                let may_be_this_long = !self.first && (opaque || code == HEAD);
                let damaged = match may_be_this_long {
                    true => self.is_a_damaged_unit(code, payload, length),
                    false => Some(true),
                };
                // What counts there is not what was looked for to tell this.
                match damaged {
                    Some(_) => self.look_from(self.position + 1),
                    None => return Step::Wait,
                }
                if damaged == Some(true) {
                    return Step::Broken(Broken { payload, end: None });
                }
            }
            let rest = &self.buffer[self.position..];
            // After a seek, sound may look like any block.
            let a_block = match (code, rest.get(start)) {
                (HEAD, Some(&version)) => !self.first || version <= 9,
                (HEAD, None) => return Step::More,
                _ if self.first => self.refused && a_unit,
                _ => self.refused || opaque,
            };
            return match a_block {
                true => match self.skip(code, length, start) {
                    // Nothing is looked for in it until it is passed.
                    Step::More if !self.first && !self.ended => Step::Wait,
                    step => step,
                },
                false => Step::Bad(Error::Damaged(code), code == UNIT),
            };
        }
        let length = length as usize;
        let size = start + length + check_size(code);
        let end = self.position + size;
        let whole = rest.len() >= size;
        let type_ends = rest.iter().take_while(|&&byte| byte >= 0x80).count();
        let right = whole && self.is_right(code, self.position..end);
        if code == UNIT && self.head.is_none() {
            return Step::Bad(Error::Damaged(UNIT), false);
        }
        if long_head && right || opaque && (right || !whole && !self.ended && !a_unit && !undecided)
        {
            return self.skip(code, length as u64, start);
        }
        // After a seek, bytes that are like a HEAD are one only if `is_head` could take them
        // for one: a check of two bytes may be right by chance.
        let like_a_head = |&version: &u8| length as u64 >= SHORTEST_HEAD && version <= 9;
        let by_chance = code == HEAD
            && self.first
            && self.head.is_some()
            && !self.buffer.get(payload).is_some_and(like_a_head);
        match (whole, code) {
            (false, _) => Step::More,
            _ if right && by_chance => Step::Bad(Error::NotThisFormat, false),
            (_, HEAD | PROGRAMME | UNIT) if right => {
                Step::Block(code, payload..payload + length, end)
            }
            // What its type means there is not known.
            _ if right && self.refused => Step::Block(code, payload..payload + length, end),
            // After a seek, nothing says that a block starts here: the check of one
            // inside a unit is right by chance.
            (_, 4..=6 | DIGEST | GAINS) if right && self.first => {
                Step::Bad(Error::NotThisFormat, false)
            }
            (_, 4..=6 | DIGEST | GAINS) if right => Step::Defect(Error::MisplacedBlock(code), end),
            _ if right => Step::Defect(Error::UnknownBlock(code), end),
            // Its length may be wrong, and hide that a unit starts here.
            _ if undecided && !self.ended => Step::More,
            // Another type of several bytes: the first ones are the end of what comes
            // before, and the unit starts with the last one.
            _ if a_unit && ends_as_a_unit(code) => Step::Extra(type_ends),
            // After a seek, sound may look like this: its number and its place would hide
            // the good units.
            _ if a_unit && code != UNIT && self.first => Step::Bad(Error::NotThisFormat, false),
            _ if a_unit => {
                // A length that leaves no room for the first fields is wrong.
                let end = payload + length + check_size(UNIT);
                let said = self.bytes(payload..payload + length);
                let room = matches!(self.fields(said), Some(Ok(_)))
                    && (code != UNIT || end - self.position <= self.largest_block());
                Step::Broken(Broken { payload, end: room.then_some(end) })
            }
            // As in `unfinished`: the length of a unit that is too large is wrong.
            _ if code == UNIT
                && (!self.first || matches!(fields, Some(Ok(_))))
                && size > self.largest_block() =>
            {
                Step::Broken(Broken { payload, end: None })
            }
            _ => Step::Damaged(code, end),
        }
    }

    /// Whether what is here is a unit whose type and length are damaged, and no block that
    /// is too long to be read and holds the first fields of one: this stream goes on inside,
    /// or the input ends. `None` if too few bytes are there to tell. As in
    /// [`Framer::next_own_start`], all is data from a header on.
    fn is_a_damaged_unit(&mut self, code: u64, payload: usize, length: u64) -> Option<bool> {
        let length = usize::try_from(length).unwrap_or(usize::MAX);
        let end = payload.saturating_add(length).saturating_add(check_size(code));
        if end <= self.buffer.len() {
            if self.is_right(code, self.position..end) {
                return Some(false);
            }
        } else if length as u64 <= MAX_BLOCK
            && self.buffer.get(payload).is_some_and(|&version| version <= 9)
            && !self.ended
        {
            // It may be a HEAD, whose version is a digit: it is held until its check tells.
            return None;
        }
        let late = payload.saturating_add(length.min(2 * self.largest_unit()));
        match self.own_start(late.saturating_add(1)) {
            Some(start) => Some(start.is_some()),
            None => self.ended.then_some(true),
        }
    }

    /// The block that starts here, whose payload starts after `header` bytes, is not read.
    fn skip(&self, code: u64, length: u64, header: usize) -> Step {
        let rest = &self.buffer[self.position..];
        let (read, head) = match rest.get(header..header + LONGEST_SPLIT) {
            _ if code != HEAD => (0, None),
            Some(first) => {
                let head = std::array::from_fn(|at| first[at]);
                (LONGEST_SPLIT, Some((head, unit_checks(first))))
            }
            None => return Step::More,
        };
        let start = header + read;
        let crc = match &self.head {
            Some(head) if code == UNIT => crc32_after(head.unit_checks.crc32, &rest[..start]),
            _ => crc16(&rest[..start]).into(),
        };
        let size = header as u64 + length + check_size(code) as u64;
        let (left, long) = (length - read as u64, length > MAX_BLOCK);
        Step::Skip(Skip { code, left, crc, header, size, long, holds_a_stream: false, head }, start)
    }
}

impl Skip {
    /// Once these bytes were passed.
    fn after(self, bytes: &[u8]) -> Self {
        let crc = match self.code {
            UNIT => crc32_after(self.crc, bytes),
            _ => crc16_from(self.crc as u16, bytes).into(),
        };
        let head = self.head.map(|(head, checks)| {
            let UnitChecks { crc16, crc32 } = checks;
            let (crc16, crc32) = (crc16_from(crc16, bytes), crc32_after(crc32, bytes));
            (head, UnitChecks { crc16, crc32 })
        });
        Skip { left: self.left - bytes.len() as u64, crc, head, ..self }
    }

    /// The size of the block, or the largest one where addresses have too few bits for it.
    fn whole(&self) -> usize {
        usize::try_from(self.size).unwrap_or(usize::MAX)
    }
}

/// Whether this says something of the blocks of a stream, which is of no use if that one
/// is refused.
fn is_of_a_stream(item: &Item) -> bool {
    match item {
        Item::Block(code, ..) => *code != HEAD,
        Item::DamagedUnit(_) | Item::Defect(_) | Item::Suspect(_) | Item::Added => true,
        Item::Start(_)
        | Item::LongHead(_)
        | Item::DamagedHead
        | Item::LostHead
        | Item::Damage(_) => false,
    }
}

/// The bytes of this payload of a HEAD that the checks of its units depend on, in two
/// parts.
fn checked_parts(payload: &[u8]) -> (&[u8], &[u8]) {
    // Section 3: `total` and `largest_unit` come after a byte and six numbers.
    let after = |numbers: usize| {
        let ends = payload.iter().enumerate().skip(1).filter(|(_, &byte)| byte < 0x80);
        ends.map(|(at, _)| at + 1).nth(numbers - 1).unwrap_or(payload.len())
    };
    (&payload[..after(6)], &payload[after(8)..])
}

/// What the checks of its units take from this payload of a HEAD.
fn unit_checks(payload: &[u8]) -> UnitChecks {
    worked(payload.len());
    let (before, after) = checked_parts(payload);
    UnitChecks { crc16: crc16_from(crc16(before), after), crc32: crc32_after(crc32(before), after) }
}

/// Whether this payload of a HEAD has the fields of section 3, in this version: as
/// [`Head::parse`] tells, but for the limits of the level, and without any allocation.
fn is_of_this_version(payload: &[u8]) -> bool {
    let mut rest = payload.get(1..).unwrap_or_default();
    let mut number = |low, high| {
        let (value, size) = uv(rest).ok()??;
        rest = &rest[size..];
        (low..=high).contains(&value).then_some((value, rest.is_empty()))
    };
    let mut fields = || {
        number(0, u64::from(cfg!(feature = "cross-prediction")))?;
        for (low, high) in [(8000, 192_000), (24, 24), (1, 960_000), (64, 65_536), (160, 160)] {
            number(low, high)?;
        }
        number(0, 1 << 40)?;
        number(0, u64::MAX)?;
        let (elements, _) = number(1, 255)?;
        for _ in 0..elements {
            number(0, elements - 1)?;
        }
        let (stages, mut over) = number(0, 4)?;
        for _ in 0..stages {
            number(1, 1024)?;
            (_, over) = number(1, 65_535)?;
        }
        if !over {
            number(0, 3)?;
        }
        Some(())
    };
    payload.first() == Some(&VERSION) && fields().is_some()
}

/// What stands for a refused header, to recognise its units by their checks. Nothing else
/// in it is known: it bounds nothing.
fn opaque_head(unit_checks: UnitChecks) -> Option<Head> {
    // Any header that can be read.
    let any = [VERSION, 0, 0xC0, 0x3E, 24, 1, 64, 0xA0, 1, 0, 0, 1, 0, 0];
    Some(Head {
        unit_size: usize::MAX,
        // With room for its type, its length and its check.
        largest_unit: MAX_BLOCK + 32,
        coding_groups: Vec::new(),
        unit_checks,
        ..Head::parse(&any).ok()?
    })
}

/// The first fields of a unit of a refused stream. Their check is enough: another version may
/// allow other values, which say nothing here.
fn opaque_fields(payload: &[u8], head: &Head) -> Result<UnitFields, Error> {
    match UnitFields::parse(payload, head) {
        Err(
            Error::InvalidUnitStart(_) | Error::InvalidUnitCount(_) | Error::InvalidStepPhase(_),
        ) => Ok(UnitFields { index: 0, start: 0, count: 0, step_phase: 0, check: 0 }),
        fields => fields,
    }
}

/// Whether the last byte of this type is that of a unit: with bytes added before it, a unit
/// is read as a block of such a type.
fn ends_as_a_unit(code: u64) -> bool {
    code != UNIT && code.checked_ilog(128).is_some_and(|last| code >> (7 * last) == UNIT)
}

/// Bytes of the check of a block.
fn check_size(code: u64) -> usize {
    if code == UNIT {
        4
    } else {
        2
    }
}

/// Whether the unit ends within the length that HEAD states, if it does (4).
pub fn fits(head: &Head, unit: &UnitFields) -> bool {
    head.total == 0 || unit.start + unit.count as u64 <= head.total
}

/// Whether a unit may come after the one before, which ended at sample `end` and
/// after which number `next` was expected: the units missing between them hold from
/// 1 to U samples each (section 11).
pub fn follows(head: &Head, (next, end): (u64, u64), unit: &UnitFields) -> bool {
    match (unit.index.checked_sub(next), unit.start.checked_sub(end)) {
        (Some(units), Some(samples)) => {
            units <= samples && samples <= units.saturating_mul(head.unit_size as u64)
        }
        _ => false,
    }
}

/// The largest number of samples of a unit.
pub fn longest_unit(head: &Head) -> usize {
    match head.total {
        0 => head.unit_size,
        total => head.unit_size.min(usize::try_from(total).unwrap_or(usize::MAX)),
    }
}

/// Whether a block that starts with this byte may be of this type, below 128. A number may
/// take more bytes than it needs: the first one then says that others follow.
fn may_be_of_type(first: u8, code: u64) -> bool {
    u64::from(first & 0x7F) == code
}

/// A `uv` and its size in bytes; `None` if the bytes end inside it.
pub fn uv(bytes: &[u8]) -> Result<Option<(u64, usize)>, Error> {
    let mut value = 0;
    for group in 0..9 {
        let Some(&byte) = bytes.get(group) else { return Ok(None) };
        value |= u64::from(byte & 0x7F) << (7 * group);
        if byte & 0x80 == 0 {
            return Ok(Some((value, group + 1)));
        }
    }
    Err(Error::IntegerTooLong)
}

/// Where the first block of a UNIT starts in its payload, after its number, its place,
/// its length, `step_phase` and their check; and that check.
fn first_block(payload: &[u8]) -> Result<Option<(usize, u16)>, Error> {
    let mut at = 0;
    for _ in 0..4 {
        let Some((_, size)) = uv(&payload[at..])? else { return Ok(None) };
        at += size;
    }
    let check = payload.get(at..at + 2);
    Ok(check.map(|check| (at + 2, u16::from_le_bytes([check[0], check[1]]))))
}

/// The type of a block, the length of its payload and where it starts.
pub fn block_header(bytes: &[u8]) -> Result<Option<(u64, u64, usize)>, Error> {
    worked(1);
    let Some((code, first)) = uv(bytes)? else { return Ok(None) };
    let Some((length, second)) = uv(&bytes[first..])? else { return Ok(None) };
    Ok(Some((code, length, first + second)))
}

#[cfg(test)]
thread_local! {
    static WORK: std::cell::Cell<u64> = const { std::cell::Cell::new(0) };
}

/// About so many bytes were read: the tests verify that the work stays in proportion to what
/// is received.
pub(crate) fn worked(_bytes: usize) {
    #[cfg(test)]
    WORK.set(WORK.get() + _bytes as u64);
}

#[cfg(test)]
mod tests {
    use super::*;

    const PLAYED: [u8; 15] = [1, 0, 0x80, 0xF7, 2, 24, 100, 64, 0xA0, 1, 0, 0, 1, 0, 0];

    fn uvs(values: &[u64]) -> Vec<u8> {
        let mut bytes = Vec::new();
        for &value in values {
            let mut value = value;
            while value > 0x7F {
                bytes.push(value as u8 | 0x80);
                value >>= 7;
            }
            bytes.push(value as u8);
        }
        bytes
    }

    fn block(code: u64, payload: &[u8]) -> Vec<u8> {
        let mut block = [&uvs(&[code, payload.len() as u64])[..], payload].concat();
        block.extend(crc16(&block).to_le_bytes());
        block
    }

    /// The first bytes of a block that says that it is this long.
    fn long(code: u64, length: u64) -> Vec<u8> {
        uvs(&[code, length])
    }

    /// A right unit with this number, which holds `inside` as it is.
    fn unit(index: u64, inside: &[u8]) -> Vec<u8> {
        let mut fields = uvs(&[index, index, 1, 0]);
        let checks = unit_checks(&PLAYED);
        fields.extend(crc16_from(checks.crc16, &fields).to_le_bytes());
        let length = (fields.len() + inside.len()) as u64;
        let mut unit = [uvs(&[UNIT, length]), fields, inside.to_vec()].concat();
        unit.extend(crc32_after(checks.crc32, &unit).to_le_bytes());
        unit
    }

    /// The work for the blocks that follow the header, which may be refused, given in packets
    /// of this size.
    fn work(bytes: &[u8], packet: usize, seeks: bool, refused: bool) -> u64 {
        let mut framer = Framer::default();
        let give = |framer: &mut Framer, bytes: &[u8]| {
            for packet in bytes.chunks(packet) {
                framer.begin_packet();
                let mut left = packet;
                while !left.is_empty() {
                    let (piece, after) = left.split_at(left.len().min(framer.room()));
                    framer.push(piece);
                    left = after;
                    if left.is_empty() {
                        framer.end_packet();
                    }
                    while let Some(item) = framer.next_item() {
                        if let Item::Block(HEAD, payload, _) = item {
                            let head = Head::parse(framer.bytes(payload.clone())).ok();
                            framer.set_head(head.filter(|_| !refused), payload);
                        }
                    }
                }
            }
        };
        give(&mut framer, &block(HEAD, &PLAYED));
        if seeks {
            framer.reset();
        }
        WORK.set(0);
        give(&mut framer, bytes);
        framer.end();
        while framer.next_item().is_some() {}
        WORK.get()
    }

    /// Twice as many bytes take twice as much work, whatever they look like and wherever
    /// the packets are cut: nothing is verified again with each of them.
    #[test]
    fn the_work_is_in_proportion_to_what_is_received() {
        let programme = || block(PROGRAMME, &[7; 20]);
        let mut other = PLAYED;
        other[0] = 2;
        let other = || block(HEAD, &other);
        let many = |count: usize, one: &dyn Fn(u64) -> Vec<u8>| -> Vec<u8> {
            (0..count as u64).flat_map(one).collect()
        };
        let hidden = |inside: Vec<u8>| [long(8, MAX_BLOCK + 9), inside].concat();
        let opaque = |inside: Vec<u8>| [long(8, 1 << 25), inside].concat();
        let empty = |count| many(count, &|_| block(8, &[]));
        // Right ones inside unit 0, whose first fields their checks start from.
        let blocks_of_unit_0 = |count: usize| {
            let fields = uvs(&[0, 0, 1, 0]);
            let initial = crc16_from(unit_checks(&PLAYED).crc16, &fields);
            [&[8, 0][..], &crc16_from(initial, &[8, 0]).to_le_bytes()].concat().repeat(count)
        };
        type Shape<'a> = (&'a str, &'a dyn Fn(usize) -> Vec<u8>);
        let shapes: [Shape; 17] = [
            ("a unit before many blocks", &|count| {
                hidden([programme(), unit(0, &[]), empty(count)].concat())
            }),
            ("a unit in each block before the next", &|count| {
                let one = |_| [unit(3, &[]), block(8, &[]), block(8, &[])].concat();
                hidden([programme(), many(count, &one)].concat())
            }),
            ("many programmes", &|count| hidden(many(count, &|_| programme()))),
            ("many programmes before another stream", &|count| {
                hidden([many(count, &|_| programme()), other(), empty(count)].concat())
            }),
            ("a header before a large block", &|count| {
                let after = [long(20, 1 << 24), vec![0; 8 * count]].concat();
                opaque([other(), after].concat())
            }),
            ("a long header before a large block", &|count| {
                let mut head = PLAYED.to_vec();
                head[0] = 2;
                head.resize(4000, 0);
                let after = [long(20, 1 << 24), vec![0; 8 * count]].concat();
                opaque([block(HEAD, &head), after].concat())
            }),
            ("many headers", &|count| opaque(many(count, &|_| other()))),
            ("many headers before what is no block", &|count| {
                opaque(many(count, &|_| [other(), vec![0xFF; 10]].concat()))
            }),
            ("many starts of units", &|count| {
                opaque(many(count, &|index| unit(index % 9, &[])[..9].to_vec()))
            }),
            ("a unit in a unit in a unit", &|count| {
                let one = |index| {
                    let start = unit(index, &[]);
                    [&long(UNIT, 1 << 24)[..], &start[2..start.len() - 4]].concat()
                };
                opaque(many(count, &|index| [one(index), long(8, 1 << 20)].concat()))
            }),
            ("a unit with many blocks", &|count| {
                let start = unit(0, &[]);
                let fields = &start[2..start.len() - 4];
                [long(UNIT, 1 << 24), fields.to_vec(), empty(count)].concat()
            }),
            ("a wrong unit that a false one goes past", &|count| {
                let start = unit(1, &[]);
                let late = [&long(UNIT, 1 << 24)[..], &start[2..start.len() - 4]].concat();
                let last = block(8, &[late, long(8, 1 << 20)].concat());
                let mut wrong = unit(0, &[blocks_of_unit_0(count), last].concat());
                let end = wrong.len() - 1;
                wrong[end] ^= 1;
                [wrong, vec![0; 8 * count]].concat()
            }),
            ("a wrong block that a false unit goes past", &|count| {
                let start = unit(1, &[]);
                let late = [&long(UNIT, 1 << 24)[..], &start[2..start.len() - 4]].concat();
                let inside = [start, vec![0; 8 * count], late, long(8, 1 << 20)].concat();
                let mut wrong = block(8, &inside);
                let end = wrong.len() - 1;
                wrong[end] ^= 1;
                [wrong, vec![0; 8 * count]].concat()
            }),
            ("signatures", &|count| opaque(many(count, &|_| b"OPY".to_vec()))),
            ("many units", &|count| many(count, &|index| unit(index, &[]))),
            ("units apart", &|count| {
                opaque(many(count, &|index| [unit(5 * index, &[]), vec![0; 9]].concat()))
            }),
            ("noise", &|count| {
                let mut state = 1u32;
                let mut next = || {
                    state = state.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
                    (state >> 24) as u8 & 0x8F
                };
                opaque((0..8 * count).map(|_| next()).collect())
            }),
        ];
        for (what, shape) in shapes {
            for (seeks, refused) in [(false, false), (true, false), (false, true), (true, true)] {
                for packet in [50, 4096] {
                    let (once, twice) = (shape(4000), shape(8000));
                    let of_once = work(&once, packet, seeks, refused);
                    let of_twice = work(&twice, packet, seeks, refused);
                    let told =
                        format!("{what}, {packet}, {seeks}, {refused}: {of_once} then {of_twice}");
                    assert!(of_twice < 3 * of_once, "{told}");
                    assert!(of_twice < 20 * twice.len() as u64, "{told}");
                }
            }
        }
    }

    /// The same for blocks of all these kinds in any order.
    #[test]
    fn no_mixture_takes_more_work() {
        let mut state = 1u32;
        let mut next = |count: usize| {
            state = state.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
            (state >> 8) as usize % count
        };
        let mut other = PLAYED;
        other[0] = 2;
        let heads = [block(HEAD, &other), block(HEAD, &PLAYED)];
        for run in 0..800 {
            let kinds: Vec<_> = (0..1 + next(4)).map(|_| next(12)).collect();
            let size = [MAX_BLOCK + 9, 1 << 25, 300, 0][next(4)];
            let mut bytes = if size > 0 { long([8, UNIT, HEAD][next(3)], size) } else { vec![] };
            while bytes.len() < 30_000 {
                let start = unit(next(9) as u64, &[]);
                let fields = &start[2..start.len() - 4];
                bytes.extend(match kinds[next(kinds.len())] {
                    0 => heads[0].clone(),
                    1 => heads[1].clone(),
                    2 => start,
                    3 => unit(0, &vec![0; next(200)]),
                    4 => block(PROGRAMME, &[7; 20]),
                    5 | 6 => block(8, &vec![3; next(9)]),
                    7 => [&long(UNIT, 1 << next(27))[..], fields].concat(),
                    8 => long([8, 1, 2, 20][next(4)], 1 << next(27)),
                    9 => vec![0xFF; 1 + next(10)],
                    10 => b"OPY1"[..1 + next(4)].to_vec(),
                    _ => start[..next(start.len())].to_vec(),
                });
            }
            let packet = [50, 4096][next(2)];
            let (seeks, refused) = (next(2) == 0, next(2) == 0);
            let work = work(&bytes, packet, seeks, refused);
            let told = format!("run {run}, {kinds:?}, {size}, {packet}, {refused}: {work}");
            assert!(work < 20 * bytes.len() as u64, "{told}, {} bytes", bytes.len());
        }
    }

    /// Gives zeros after `start`, and tells how many bytes are held at most.
    fn held_after(framer: &mut Framer, start: &[u8], zeros: u64) -> u64 {
        let piece = [0; PIECE];
        let mut held = 0;
        for piece in [start].into_iter().chain((0..zeros).step_by(PIECE).map(|_| &piece[..])) {
            framer.push(piece);
            while framer.next_item().is_some() {}
            held = held.max(framer.buffer.len() as u64);
        }
        held
    }

    /// Even if what false units cost makes a right one wait for more bytes.
    #[test]
    fn a_unit_does_not_wait_without_end() {
        let mut framer = Framer::default();
        framer.set_head(Head::parse(&PLAYED).ok(), 0..0);
        framer.push(&[&unit(0, &[])[..], &[0xFF; 20]].concat());
        while framer.next_item().is_some() {}
        framer.examined = u64::MAX;
        let held = held_after(&mut framer, &unit(1, &[]), 2 * MAX_BLOCK);
        assert!(held < MAX_BLOCK + 4 * PIECE as u64, "{held}");
    }

    /// Nor does one whose right blocks lead to nothing, in a block that is too long.
    #[test]
    fn what_follows_a_unit_in_a_long_block_is_not_held_without_end() {
        let mut framer = Framer::default();
        framer.set_head(Head::parse(&PLAYED).ok(), 0..0);
        framer.push(&[long(8, 1 << 40), unit(0, &[])].concat());
        let right = block(8, &vec![0; MAX_BLOCK as usize / 4]);
        let mut held = 0;
        for _ in 0..12 {
            for piece in right.chunks(PIECE) {
                held = held.max(held_after(&mut framer, piece, 0));
            }
        }
        assert!(held < 2 * MAX_BLOCK, "{held}");
    }

    /// Nor does a huge unit of a refused stream that starts in what looks like a block after
    /// a seek.
    #[test]
    fn a_huge_unit_found_after_a_seek_is_not_awaited_without_end() {
        let start = unit(0, &[]);
        let huge = [&long(UNIT, 1 << 40)[..], &start[2..start.len() - 4]].concat();
        let mut framer = Framer::default();
        framer.push(&block(HEAD, &PLAYED));
        let Some(Item::Block(HEAD, payload, _)) = framer.next_item() else { panic!() };
        framer.set_head(None, payload);
        framer.reset();
        let bytes = [&long(8, 60)[..], &[0xFF; 10], &huge, &[0xFF; 60]].concat();
        let held = held_after(&mut framer, &bytes, 2 * MAX_BLOCK);
        assert!(held < MAX_BLOCK, "{held}");
    }

    /// What [`Head::parse`] says without the limits of the level.
    #[test]
    fn a_head_of_this_version_is_known_without_reading_it() {
        let mut state = 1u32;
        let mut next = |count: usize| {
            state = state.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
            (state >> 8) as usize % count
        };
        let mut known = 0;
        for _ in 0..200_000 {
            let mut payload = PLAYED.to_vec();
            payload.extend([[0; 4], [3, 9, 1, 2]][next(2)]);
            payload.truncate(PLAYED.len() + next(5));
            for _ in 0..next(3) {
                let at = next(payload.len());
                payload[at] = [0, 1, 2, 3, 4, 5, 64, 255][next(8)];
            }
            let read = Head::parse(&payload);
            let of_the_level =
                matches!(read, Err(Error::LevelExceeded(_) | Error::LimitExceeded(_)));
            known += usize::from(read.is_ok());
            assert_eq!(
                is_of_this_version(&payload),
                read.is_ok() || of_the_level,
                "{payload:?}: {read:?}"
            );
        }
        assert!(known > 10_000, "{known}");
    }

    /// Where addresses have 32 bits, a length may lead up to the last one. To be run
    /// there: `cargo +nightly miri test --lib --target i686-unknown-linux-gnu framing`.
    #[test]
    fn the_longest_blocks_do_not_overflow() {
        let payload = [1, 0, 0x80, 0xF7, 2, 24, 100, 64, 0xA0, 1, 0, 0, 1, 0, 0];
        let mut head = vec![HEAD as u8, payload.len() as u8];
        head.extend(payload);
        head.extend(crc16(&head).to_le_bytes());
        // Up to the last addresses: 6 bytes come before the payload, after a seek or after
        // the 19 of HEAD, which are still held.
        let shorts = [6, 7, 25, 26, 28];
        let blocks = [8, UNIT, HEAD].into_iter().flat_map(|code| shorts.map(|short| (code, short)));
        for (code, short) in blocks {
            let mut long = vec![code as u8];
            let length = u32::MAX - short;
            long.extend((0..5).map(|group| {
                let more = if group < 4 { 0x80 } else { 0 };
                (length >> (7 * group)) as u8 & 0x7F | more
            }));
            for (rest, ends) in [(1, false), (9, true)] {
                let mut framer = Framer::default();
                framer.push(&head);
                let Some(Item::Block(HEAD, payload, _)) = framer.next_item() else { panic!() };
                framer.set_head(Some(Head::parse(framer.bytes(payload.clone())).unwrap()), payload);
                for before in [&b""[..], b"\x08\x00", b"OPY1"] {
                    framer.push(&[before, &long, &[1; 9][..rest]].concat());
                    framer.room();
                    if ends {
                        framer.end();
                    }
                    while framer.next_item().is_some() {}
                    framer.reset();
                }
            }
        }
    }
}
