// SPDX-License-Identifier: Apache-2.0
// Copyright 2026 The OPY format authors

//! Section 6: the receiver.

use crate::burst::{Flags, Header, MAX_BLOCK};
use crate::schedule::frames;
use crate::sender::MAX_DELAY;
use crate::source::{opening, Opening};
use opy_decoder::{BlockType, Blocks, Head};
use std::collections::VecDeque;

/// The largest blocks that a receiver puts together. It never reserves memory
/// for a size that is only stated: what it holds has arrived.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Limits {
    /// Bytes of a block. Above 16 MiB, the most that a sender may send, it
    /// changes nothing: a longer block is refused all the same (section 6).
    pub block: usize,
}

impl Default for Limits {
    /// The most that a sender may send: one second of 116 elements of noise at
    /// 48 kHz.
    fn default() -> Self {
        Limits { block: MAX_BLOCK }
    }
}

/// A unit that has arrived whole and in time.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Unit {
    /// Unit number.
    pub index: u64,
    /// The position in the stream of its sample 0.
    pub start: u64,
    /// Samples in it.
    pub count: usize,
    /// When its sample 0 is due, in frames from the first burst of the epoch,
    /// as the sender counts them: `sequence` times the period.
    pub due: i64,
    /// The same instant, in frames from the start of the burst that completed
    /// the unit. Counted from where that burst really was on the carrier, it
    /// stays right after frames were lost or added on the way.
    pub wait: i64,
    /// Samples at its start that are not to be played. The first that is comes
    /// `skip x rate / sample_rate` frames after `due`, exactly: that may fall
    /// between two frames.
    pub skip: u32,
    /// The UNIT block, whole.
    pub block: Vec<u8>,
}

/// What did not arrive.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum Loss {
    /// This many bursts are missing.
    Bursts(u32),
    /// Samples `from` to `from + count - 1` of the stream will not come. What is
    /// missing at its end is told only if HEAD states `total` and a unit came.
    /// The first units of an epoch are not told when they are lost: nothing says
    /// where it was to start.
    Samples {
        /// The first one.
        from: u64,
        /// How many.
        count: u64,
    },
    /// A block is damaged or cut short; or `first` and UNIT, in the header of a
    /// burst, do not say where its blocks start.
    Damaged,
    /// A block of this type, whose check is right, has no place there: a HEAD or
    /// a PROGRAMME that is not the one of the epoch, a block before the first
    /// HEAD of an epoch received from its start, a SOURCE after a unit, or a
    /// block that is found in units only. What was known stands.
    Misplaced(u64),
    /// A block is intact, and cannot be used: the reason. This version or this build
    /// refuses it, such as prediction between elements left out (INT-2d), or a block
    /// of an unknown odd type, in a unit or not. Or it is a unit that is not valid
    /// under a right check, which no damage explains: a player stops there
    /// (BITSTREAM.md, section 11).
    Refused(opy_decoder::Error),
    /// A block is longer than [`Limits::block`], or than 16 MiB.
    TooLong,
    /// This unit arrived after it was due, or too long before, or out of order,
    /// or without a date.
    Late(u64),
    /// The date or `skip` stated for this unit goes against section 5: not the
    /// date that its `start` gives, no whole number of frames after another, or
    /// samples skipped in a unit that is not the first, or all of them.
    Misdated(u64),
    /// A burst of the same epoch after its END: it is ignored.
    AfterEnd,
    /// A unit came before the configuration needed to verify it or to read it:
    /// the receiver has joined late, or lost it. A unit that comes before HEAD
    /// does not even give its date to those that follow it in the same burst:
    /// they are [`Loss::Late`].
    NotConfigured,
}

/// How many bursts are remembered, to know those that come again: more than the 4
/// seconds of a delay with the usual period.
const SEEN: usize = 256;

/// What comes out of a receiver, in the order of the stream.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Event {
    /// A new epoch, or one whose bursts contradict those before: no block goes
    /// on across it. The one place where FLUSH acts, once: every unit given before is
    /// then dropped. Otherwise those still to be played keep their dates, and burst 0
    /// of this epoch stands where the slot after the last burst of the one before does.
    Epoch {
        /// The first header received, which may not be that of burst 0.
        header: Header,
    },
    /// A burst of before came again: an output that has nothing else sends its last
    /// ones once more. It changes nothing here. The next good burst that is new stands
    /// one slot after the last one that was, and all that is still to be played is due
    /// that much later.
    Again,
    /// The HEAD block, whole: given once in an epoch, whatever the copies.
    Head(Vec<u8>),
    /// The PROGRAMME block, likewise.
    Programme(Vec<u8>),
    /// A SOURCE block of the file, or one to be skipped.
    Other(Vec<u8>),
    /// A unit.
    Unit(Unit),
    /// Something is missing.
    Lost(Loss),
    /// The last burst of the epoch. Unless another epoch follows at once, the
    /// last unit has been played by then.
    End,
}

/// The block being put together.
#[derive(Debug, Default)]
enum Partial {
    /// Waiting for a block to start.
    #[default]
    None,
    /// What has arrived of it.
    Block(Block),
    /// Refused: this many bytes are left to pass.
    Pass(u64),
}

#[derive(Debug, Default)]
struct Block {
    bytes: Vec<u8>,
    /// The burst that it starts in, in frames from the start of the epoch.
    start: i64,
    /// Its type is known.
    opened: bool,
    /// For a UNIT whose date is stated: `due`, from the start of the epoch, and
    /// `skip`.
    date: Option<(i64, u32)>,
    /// Another UNIT has started before it in the epoch.
    later: bool,
}

/// Turns the payloads of bursts into blocks.
#[derive(Debug, Default)]
pub struct Receiver {
    limits: Limits,
    /// The last burst, but for those that came again.
    last: Option<Header>,
    /// The last ones, whatever their epoch, and their checks.
    seen: VecDeque<(Header, [u8; 2])>,
    partial: Partial,
    /// The date stated by the last burst in which a block starts, until the
    /// first UNIT that starts there takes it.
    date: Option<(i64, u32)>,
    /// A UNIT has started in that burst; in the epoch.
    unit_in_burst: bool,
    unit_in_epoch: bool,
    /// Received from burst 0 without a gap, and no HEAD has started yet: any
    /// other block is out of its place.
    head_first: bool,
    head: Option<(Vec<u8>, Head)>,
    programme: Option<Vec<u8>>,
    /// The start of the first unit whose stated date was possible, and that date:
    /// they give all those of the epoch.
    anchor: Option<(u64, i64)>,
    /// The number and the start of the unit after the last one given.
    next: Option<(u64, u64)>,
}

impl Receiver {
    /// A receiver that has seen nothing.
    pub fn new(limits: Limits) -> Self {
        Receiver { limits, ..Self::default() }
    }

    /// Takes the payload of the next burst, as a deframer gives it, and
    /// appends what it completes to `events`. A damaged payload is ignored:
    /// the next one shows that a burst is missing.
    pub fn push(&mut self, payload: &[u8], events: &mut Vec<Event>) {
        let Some((header, data)) = Header::parse(payload) else { return };
        let check = payload.last_chunk().copied().unwrap_or_default();
        let goes_on = |last: &Header| last.is_with(&header) && header.sequence > last.sequence;
        let missing = match self.last.filter(goes_on) {
            Some(last) => header.sequence - last.sequence - 1,
            None if self.comes_again(&header, check) => {
                events.push(Event::Again);
                return;
            }
            None => {
                let seen = std::mem::take(&mut self.seen);
                *self = Receiver { limits: self.limits, seen, ..Self::default() };
                if header.sequence == 0 {
                    // Nothing came before: there is no block to go on with.
                    self.partial = Partial::Block(Block::default());
                    self.head_first = true;
                }
                events.push(Event::Epoch { header });
                0
            }
        };
        if self.last.is_some_and(|last| last.flags.end) {
            events.push(Event::Lost(Loss::AfterEnd));
            return;
        }
        self.last = Some(header);
        if self.seen.len() == SEEN {
            self.seen.pop_front();
        }
        self.seen.push_back((header, check));
        if missing > 0 {
            (self.partial, self.date) = (Partial::None, None);
            self.head_first = false;
            events.push(Event::Lost(Loss::Bursts(missing)));
        }

        // What continues a block, then the blocks that start here.
        let first = header.first.map_or(data.len(), usize::from);
        let rest = self.go_on(&header, &data[..first], false, events);
        if rest > 0 || (header.first.is_some() && self.unfinished()) {
            // The block before should have ended here, or not so soon.
            self.partial = Partial::None;
            events.push(Event::Lost(Loss::Damaged));
        }
        self.check_date(events);
        if header.first.is_some() {
            let due = header.start() + i64::from(header.due);
            self.date = header.flags.unit.then_some((due, header.skip));
            self.unit_in_burst = false;
            self.partial = Partial::Block(Block::default());
            self.go_on(&header, &data[first..], true, events);
        }
        self.check_date(events);
        if header.flags.end {
            if self.unfinished() {
                self.partial = Partial::None;
                events.push(Event::Lost(Loss::Damaged));
            }
            let total = self.head.as_ref().map_or(0, |(_, head)| head.total);
            if let Some((_, from)) = self.next.filter(|&(_, start)| start < total) {
                events.push(Event::Lost(Loss::Samples { from, count: total - from }));
            }
            events.push(Event::End);
        }
    }

    /// Whether this burst, which is not one after the last, has come before. One that
    /// was damaged or missing then may be among those that come again. But if another
    /// one came in its place, this is an epoch that has taken an old number.
    fn comes_again(&self, header: &Header, check: [u8; 2]) -> bool {
        let (mut near, mut replaced) = (false, false);
        for (seen, its_check) in self.seen.iter().filter(|(seen, _)| seen.is_with(header)) {
            if (seen, *its_check) == (header, check) {
                return true;
            }
            replaced |= seen.sequence == header.sequence;
            near |= seen.sequence.abs_diff(header.sequence) < SEEN as u32;
        }
        near && !replaced
    }

    /// Refuses a date that no UNIT has taken in the burst that states it, unless
    /// the type of its last block goes on in the next burst.
    fn check_date(&mut self, events: &mut Vec<Event>) {
        let unknown = matches!(&self.partial, Partial::Block(block) if !block.opened);
        if self.date.is_some() && !(unknown && self.unfinished()) {
            self.date = None;
            // (Otherwise the loss has been told.)
            if !matches!(self.partial, Partial::None) {
                events.push(Event::Lost(Loss::Damaged));
            }
        }
    }

    /// Whether a block has started and not ended.
    fn unfinished(&self) -> bool {
        match &self.partial {
            Partial::None => false,
            Partial::Block(block) => !block.bytes.is_empty(),
            Partial::Pass(_) => true,
        }
    }

    /// Goes on with the block at hand, then, with `starts`, with those that
    /// follow it. Without, gives the bytes that are left after it.
    fn go_on(
        &mut self,
        header: &Header,
        mut data: &[u8],
        starts: bool,
        events: &mut Vec<Event>,
    ) -> usize {
        while !data.is_empty() {
            if !starts && !matches!(self.partial, Partial::None) && !self.unfinished() {
                return data.len();
            }
            match &mut self.partial {
                Partial::None => return 0,
                Partial::Pass(left) => {
                    let passed = usize::try_from(*left).map_or(data.len(), |l| l.min(data.len()));
                    *left -= passed as u64;
                    data = &data[passed..];
                    if *left == 0 {
                        self.partial = Partial::Block(Block::default());
                    }
                }
                Partial::Block(block) => {
                    // The two integers that open it take at most 18 bytes.
                    let held = block.bytes.len();
                    if held == 0 {
                        block.start = header.start();
                    }
                    if held < 18 {
                        block.bytes.extend_from_slice(&data[..data.len().min(18 - held)]);
                    }
                    let total = match opening(&block.bytes) {
                        Opening::Short => return 0,
                        Opening::Invalid => {
                            self.partial = Partial::None;
                            events.push(Event::Lost(Loss::Damaged));
                            return 0;
                        }
                        Opening::Block(code, total) => {
                            let opens = !std::mem::replace(&mut block.opened, true);
                            let mut undated = false;
                            self.head_first &= code != 1;
                            if opens && code == 3 {
                                block.date = self.date.take();
                                block.later = std::mem::replace(&mut self.unit_in_epoch, true);
                                let first = !std::mem::replace(&mut self.unit_in_burst, true);
                                undated = first && block.date.is_none();
                            }
                            if undated {
                                // UNIT is not set in the burst where it starts.
                                self.partial = Partial::Pass(total - held as u64);
                                events.push(Event::Lost(Loss::Damaged));
                                continue;
                            }
                            total
                        }
                    };
                    block.bytes.truncate(held);
                    if total > self.limits.block.min(MAX_BLOCK) as u64 {
                        self.partial = Partial::Pass(total - held as u64);
                        events.push(Event::Lost(Loss::TooLong));
                        continue;
                    }
                    let taken = data.len().min(total as usize - held);
                    block.bytes.extend_from_slice(&data[..taken]);
                    data = &data[taken..];
                    if block.bytes.len() == total as usize {
                        let block = std::mem::take(block);
                        self.complete(header, block, events);
                    }
                }
            }
        }
        0
    }

    /// A block has arrived whole.
    fn complete(&mut self, header: &Header, block: Block, events: &mut Vec<Event>) {
        let Block { bytes: block, start, date, later, .. } = block;
        let mut lost = |loss| events.push(Event::Lost(loss));
        let mut blocks = match &self.head {
            Some((_, head)) => Blocks::after_head(&block, head),
            // Its check starts from HEAD: nothing says that it is right, nor
            // that it is damaged. Its date is not used either.
            None if matches!(opening(&block), Opening::Block(3, _)) => {
                return lost(Loss::NotConfigured)
            }
            None => Blocks::new(&block),
        };
        let read = match blocks.next_block() {
            Ok(Some(read)) => read,
            Ok(None) => return lost(Loss::Damaged),
            Err(error) => return lost(refusal(error)),
        };
        match read.kind {
            _ if self.head_first => lost(Loss::Misplaced(read.code)),
            BlockType::Head => match &self.head {
                Some((known, _)) if *known == block => {}
                Some(_) => lost(Loss::Misplaced(read.code)),
                None => match Head::parse(read.payload) {
                    Ok(head) => {
                        self.head = Some((block.clone(), head));
                        events.push(Event::Head(block));
                    }
                    Err(error) => lost(Loss::Refused(error)),
                },
            },
            BlockType::Programme => match &self.programme {
                Some(known) if *known == block => {}
                None if header.flags.programme => {
                    // One that comes before HEAD will come again after it.
                    if self.head.is_some() {
                        self.programme = Some(block.clone());
                        events.push(Event::Programme(block));
                    }
                }
                _ => lost(Loss::Misplaced(read.code)),
            },
            BlockType::Unit => self.unit(header, block, start, date, later, events),
            BlockType::Source if self.unit_in_epoch => lost(Loss::Misplaced(read.code)),
            BlockType::Source | BlockType::Skipped => events.push(Event::Other(block)),
            BlockType::Audio
            | BlockType::Motion
            | BlockType::Curves
            | BlockType::Digest
            | BlockType::Gains => lost(Loss::Misplaced(read.code)),
        }
    }

    /// A UNIT block has arrived whole, after HEAD.
    fn unit(
        &mut self,
        header: &Header,
        block: Vec<u8>,
        began: i64,
        date: Option<(i64, u32)>,
        later: bool,
        events: &mut Vec<Event>,
    ) {
        let mut lost = |loss| events.push(Event::Lost(loss));
        let Some((_, head)) = &self.head else { return lost(Loss::NotConfigured) };
        // All that can be verified against HEAD is, before anything that the
        // unit says is used: its check, its fields, and the blocks that it
        // holds.
        let read = match Blocks::after_head(&block, head).next_block() {
            Ok(read) => read,
            Err(error) => return lost(refusal(error)),
        };
        let unit = match opy_decoder::Unit::parse(read.map_or(&[][..], |read| read.payload), head) {
            Ok(unit) => unit,
            // Its check is right.
            Err(error) => return lost(Loss::Refused(error)),
        };
        let opy_decoder::Unit { index, start, count, .. } = unit;
        let rate = header.carrier.rate;
        // The one date that this unit can have after those before.
        let expected = match self.anchor {
            None => None,
            Some((anchor, due)) => {
                let Some(apart) = frames(start.abs_diff(anchor), rate, head.sample_rate) else {
                    return lost(Loss::Misdated(index));
                };
                let apart = apart as i64;
                Some(if start < anchor { due - apart } else { due + apart })
            }
        };
        let (due, skip) = match (date, expected) {
            (Some((due, skip)), expected) => {
                let off = expected.is_some_and(|expected| due != expected);
                if off || skip as usize >= count || (later && skip != 0) {
                    return lost(Loss::Misdated(index));
                }
                (due, skip)
            }
            (None, Some(due)) => (due, 0),
            (None, None) => return lost(Loss::Late(index)),
        };
        // The first sample to play is due at most the longest delay after the
        // start of the burst that the unit starts in, and not before the end of
        // the one that completes it.
        let plays = due + (u64::from(skip) * u64::from(rate) / u64::from(head.sample_rate)) as i64;
        let in_time = plays <= began + MAX_DELAY as i64 * i64::from(rate)
            && plays >= header.start() + i64::from(header.period);
        // Then the date serves the next ones, even if this unit is not given,
        // for want of PROGRAMME.
        if in_time && self.anchor.is_none() {
            self.anchor = Some((start, due));
        }
        let Flags { programme, .. } = header.flags;
        if programme && self.programme.is_none() {
            return lost(Loss::NotConfigured);
        }
        // It follows the last one given, or what is missing between them can be
        // that many units.
        let in_order = self.next.map_or(true, |(number, end)| {
            let (units, samples) = (index.checked_sub(number), start.checked_sub(end));
            units.zip(samples).is_some_and(|(units, samples)| {
                (units..=units.saturating_mul(head.unit_size as u64)).contains(&samples)
            })
        });
        if !in_time || !in_order {
            return lost(Loss::Late(index));
        }
        if let Some((_, from)) = self.next.filter(|&(_, end)| end < start) {
            lost(Loss::Samples { from, count: start - from });
        }
        self.next = Some((index + 1, start + count as u64));
        let wait = due - header.start();
        events.push(Event::Unit(Unit { index, start, count, due, wait, skip, block }));
    }
}

/// What to say of a block that cannot be read. One of an unknown odd type is
/// intact: it asks for a later version.
fn refusal(error: opy_decoder::Error) -> Loss {
    match error {
        opy_decoder::Error::UnknownBlock(_) => Loss::Refused(error),
        _ => Loss::Damaged,
    }
}
