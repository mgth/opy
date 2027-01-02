// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright 2026 The OPY format authors

//! Bursts of IEC 61937 (section 8 of IEC61937.md): for each payload, the sound
//! of the slot of its burst.
//!
//! The host counts time from burst to burst, and fills with silence that of the
//! bursts that never came. So each payload gets the samples whose instants lie
//! in its slot, or silence. A unit is decoded as soon as it is whole, which is
//! before it is due, and waits here for its date.

use crate::bridge::cost;
use crate::fault::Fault;
use crate::framing::block_header;
use crate::player::{Piece, Player};
use crate::stream::Stream;
use crate::told::{room, Told};
use abi_stable::std_types::{ROption, RVec};
use bridge_api::{RChannelLabel, RChannelPose, RChannelTag, RDecodedFrame};
use opy_carrier::{Event, Header, Loss, Receiver, Unit};
use std::collections::VecDeque;
use std::sync::Arc;

/// What may wait for its date, counted in samples over all channels: 256 MB.
/// That is 5 seconds of 255 elements at 48 kHz, and a unit is due 4 seconds
/// after it has come at most.
const MAX_HELD: usize = 1 << 26;
/// Frames of silence per second, as for sound.
const FRAMES_PER_SECOND: u32 = 100;

/// An instant, in frames of the carrier from the first burst of the epoch: a
/// fraction, since a sample may fall between two frames.
#[derive(Clone, Copy)]
struct Instant {
    over: i128,
    under: i128,
}

impl Instant {
    fn frame(frame: i128) -> Self {
        Instant { over: frame, under: 1 }
    }

    fn is_before(self, other: Instant) -> bool {
        self.over * other.under < other.over * self.under
    }
}

/// The instants of the samples of a unit, or of silence.
#[derive(Clone, Copy)]
struct Grid {
    /// The frame at which sample 0 is due.
    due: i128,
    /// Samples per second.
    rate: i128,
    /// Frames per second.
    frames: i128,
}

impl Grid {
    fn instant(self, sample: i128) -> Instant {
        Instant { over: self.due * self.rate + sample * self.frames, under: self.rate }
    }

    /// The first sample that is not before an instant.
    fn first_at(self, instant: Instant) -> i128 {
        let over = (instant.over - self.due * instant.under) * self.rate;
        let under = instant.under * self.frames;
        over.div_euclid(under) + i128::from(over.rem_euclid(under) != 0)
    }
}

/// What the host asks about the channels, once for a packet. Sound that waits
/// keeps the one that it came with.
pub struct Description {
    sample_rate: u32,
    labels: Vec<RChannelLabel>,
    pub poses: RVec<RChannelPose>,
    pub tags: RVec<RChannelTag>,
    pub has_objects: bool,
}

impl Description {
    fn of(player: &Player) -> Self {
        Description {
            sample_rate: player.head().sample_rate,
            labels: player.labels().to_vec(),
            poses: player.poses(),
            tags: player.tags(),
            has_objects: player.has_objects(),
        }
    }

    /// `gain`: the one that the host has.
    fn silence(&self, count: u32, gain: f32) -> RDecodedFrame {
        RDecodedFrame {
            sampling_frequency: self.sample_rate,
            sample_count: count,
            channel_count: self.labels.len() as u32,
            pcm: vec![0; count as usize * self.labels.len()].into(),
            channel_labels: self.labels.iter().copied().collect(),
            metadata: RVec::new(),
            drc_gain: gain,
            drc_ramp_duration: 0,
            dialogue_level: ROption::RNone,
            is_new_segment: false,
        }
    }
}

/// A decoded unit that waits for its date.
struct Held {
    description: Arc<Description>,
    grid: Grid,
    /// The position in the stream of its sample 0, and its samples.
    start: u64,
    count: i128,
    /// The first sample that `frames` holds, and the first one to play.
    next: i128,
    from: i128,
    frames: VecDeque<RDecodedFrame>,
    cost: usize,
}

impl Held {
    fn end(&self) -> Instant {
        self.grid.instant(self.count)
    }
}

/// The receiving end of a carrier.
#[derive(Default)]
pub struct Carrier {
    receiver: Receiver,
    stream: Stream,
    /// Bytes of PROGRAMME. Those of SOURCE, which a receiver that joins late
    /// never sees, are not counted.
    configuration: usize,
    /// The header of the last good burst.
    header: Option<Header>,
    /// Why the decoder refuses the HEAD of this epoch.
    refused: Option<Fault>,
    /// In frames of this epoch: the end of the last slot given, and that of the
    /// last one whose header was right.
    now: i128,
    known: i128,
    /// The slots of the bursts that have come again since the last one that was new, in
    /// frames.
    passed: i128,

    /// What the next units belong to, and what is being given.
    latest: Option<Arc<Description>>,
    current: Option<Arc<Description>>,
    /// The player that `latest` describes, by [`Stream::players`].
    described: usize,
    /// The instants of what is being given, and the next sample.
    grid: Option<Grid>,
    position: i128,
    /// The last sample given was the last one of a unit: one frame after its end. What
    /// starts before that follows it at once.
    ended: Option<Instant>,
    held: VecDeque<Held>,
    /// The cost of all of `held`.
    cost: usize,
    /// Where the last unit decoded ends in its stream. `None`: the next one
    /// follows nothing.
    follows: Option<u64>,

    /// When a unit is due that this burst completes.
    coming: Option<Instant>,

    /// What the host was told of the objects.
    told: Told,
    /// The gain that it has (section 9a), if that is known.
    gain: Option<f32>,
    /// That of the last sample given or passed over.
    due: f32,
    /// Something has been passed over that the host was not told.
    gap: bool,
    /// The next frame starts a segment.
    segment: bool,
    has_given: bool,
}

impl Carrier {
    pub fn stream(&mut self) -> &mut Stream {
        &mut self.stream
    }

    /// What the last frames given belong to.
    pub fn description(&self) -> Option<&Description> {
        self.current.as_deref()
    }

    /// Why the stream that is coming cannot be played.
    pub fn refusal(&self) -> Option<Fault> {
        self.refused.or(self.stream.refusal())
    }

    /// The host has reset: nothing is known of the carrier.
    pub fn reset(&mut self) {
        let mut stream = std::mem::take(&mut self.stream);
        stream.seek();
        // Each epoch gives its description again.
        stream.forget();
        *self = Carrier { stream, ..Carrier::default() };
    }

    /// The decoder has failed: it is made anew too.
    pub fn discard_player(&mut self) {
        self.reset();
        self.stream.discard_player();
    }

    /// The host has been given something else meanwhile.
    pub fn resume(&mut self) {
        (self.gap, self.segment, self.gain) = (true, true, None);
    }

    /// The host has dropped the last frames, and what they said.
    pub fn frames_were_dropped(&mut self, frames: &[RDecodedFrame]) {
        (self.gap, self.gain) = (true, None);
        self.segment |= frames.iter().any(|frame| frame.is_new_segment);
    }

    /// Takes the payload of a burst, and appends to `frames` the sound of its
    /// slot.
    pub fn push(
        &mut self,
        payload: &[u8],
        frames: &mut RVec<RDecodedFrame>,
        faults: &mut Vec<Fault>,
    ) {
        let Some((header, _)) = Header::parse(payload) else {
            faults.push(Fault::DamagedBurst);
            if let Some(header) = self.header {
                self.give_slot(self.now, &header, frames);
            }
            return;
        };
        // Only the last player is kept, and what it gives is bounded by `MAX_HELD`.
        self.stream.take_reserved();
        let mut events = Vec::new();
        self.receiver.push(payload, &mut events);
        let start = i128::from(header.sequence) * i128::from(header.period);
        match events.first() {
            Some(Event::Epoch { header }) => self.enter_epoch(header),
            Some(Event::Again) => {
                // The sound of its slot has been given: silence, then all goes on. The
                // host may have stopped its ramps meanwhile.
                (self.ended, self.coming, self.gap) = (None, None, true);
                self.now = self.known;
                self.give_silence(&header, frames);
                return;
            }
            _ => {}
        }
        self.header = Some(header);
        self.passed = 0;
        // Nothing in this burst is due before its end, so the slot comes first.
        if start > self.now {
            // Bursts are missing.
            self.ended = None;
        }
        // The host may have stopped its ramps meanwhile, even where nothing was due, or
        // gone on with them in a slot too many.
        self.gap |= start != self.now;
        self.coming = events.iter().find_map(|event| match event {
            Event::Unit(unit) => Some(Instant::frame(unit.due.into())),
            _ => None,
        });
        self.give_slot(start, &header, frames);
        self.known = self.now;
        for event in events {
            if let Err(fault) = self.take(event, &header, faults) {
                faults.push(fault);
            }
        }
    }

    fn enter_epoch(&mut self, header: &Header) {
        let changed = self.header.is_some_and(|last| last.carrier.rate != header.carrier.rate);
        if header.flags.flush || changed {
            self.held.clear();
            self.cost = 0;
            self.ended = None;
        }
        // Burst 0 stands one slot after the last burst of the epoch before.
        // Those that came damaged since may belong to either.
        let before = i128::from(header.sequence) * i128::from(header.period);
        let origin = self.known.max(self.now - before);
        self.held.iter_mut().for_each(|unit| unit.grid.due -= origin);
        // The last bursts of the epoch before may be missing: nothing tells.
        self.gap |= !self.held.is_empty();
        if let Some(grid) = &mut self.grid {
            grid.due -= origin;
            grid.frames = header.carrier.rate.into();
        }
        if let Some(ended) = &mut self.ended {
            ended.over -= origin * ended.under;
        }
        self.now -= origin;
        self.known -= origin;
        self.follows = None;
        self.refused = None;
        self.configuration = 0;
        // As from a container: the length that HEAD states bounds nothing here.
        self.stream.forget();
    }

    fn take(
        &mut self,
        event: Event,
        header: &Header,
        faults: &mut Vec<Fault>,
    ) -> Result<(), Fault> {
        match event {
            Event::Head(block) => {
                self.stream.head(payload_of(&block, 2)?)?;
                if !header.flags.programme {
                    self.prepare()?;
                }
            }
            Event::Programme(block) if self.refusal().is_none() => {
                self.configuration = block.len();
                self.stream.programme(payload_of(&block, 2)?)?;
                self.prepare()?;
            }
            Event::Unit(unit) if self.refusal().is_none() => {
                return self.hold(unit, header, faults);
            }
            Event::Lost(Loss::Refused(error)) => {
                self.refused = Some(error.into());
                return Err(error.into());
            }
            Event::Lost(Loss::Samples { from, count }) => {
                return Err(Fault::Missing { start: from, count });
            }
            Event::Lost(loss) => return Err(Fault::Lost(loss)),
            _ => {}
        }
        Ok(())
    }

    /// The configuration is complete.
    fn prepare(&mut self) -> Result<(), Fault> {
        self.stream.prepare(self.configuration)?;
        // Another one even if it says the same: the host is told again.
        self.describe();
        Ok(())
    }

    fn describe(&mut self) {
        self.latest = self.stream.player().map(|player| Arc::new(Description::of(player)));
        self.described = self.stream.players();
    }

    /// Decodes a unit, which then waits for its date.
    fn hold(&mut self, unit: Unit, header: &Header, faults: &mut Vec<Fault>) -> Result<(), Fault> {
        let Unit { index, start, count, due, skip, block, .. } = unit;
        // Another presentation may have been chosen, which can be played.
        self.stream.prepare(self.configuration)?;
        let head = self.stream.player().ok_or(Fault::NoHeader)?.head();
        let grid = Grid {
            due: due.into(),
            rate: head.sample_rate.into(),
            frames: header.carrier.rate.into(),
        };
        // What is held keeps its time.
        let taken = self.held.back().map_or(0, |last| grid.first_at(last.end()));
        let from = taken.max(skip.into());
        if from >= count as i128 {
            return Err(Fault::Lost(Loss::Late(index)));
        }
        let payload = payload_of(&block, 4)?;
        // The dates make the silence of a hole, not the stream.
        match self.follows.take() {
            Some(end) if end == start => {}
            Some(_) => self.stream.pass_over_a_hole(payload, block.len())?,
            None => self.stream.seek(),
        }
        let mut frames = RVec::new();
        let piece = Piece::Unit(payload, block.len());
        // After a defect, `Stream` plays nothing until the next epoch.
        faults.extend(self.stream.unit(piece, self.configuration, false, &mut frames)?);
        let cost = frames.iter().map(cost).sum::<usize>();
        if self.cost + cost > MAX_HELD {
            return Err(Fault::TooMuchAtOnce);
        }
        self.follows = Some(start + count as u64);
        self.cost += cost;
        if self.described != self.stream.players() {
            // Another presentation has been chosen, which may look the same.
            self.describe();
        }
        let description = self.latest.clone().ok_or(Fault::NoHeader)?;
        self.held.push_back(Held {
            description,
            grid,
            start,
            count: count as i128,
            next: 0,
            from,
            frames: frames.into_iter().collect(),
            cost,
        });
        Ok(())
    }

    /// A burst has come again: a slot of silence, and time does not move. The silences
    /// of many of them follow each other to the sample, even if a slot is no whole
    /// number of them.
    fn give_silence(&mut self, again: &Header, frames: &mut RVec<RDecodedFrame>) {
        let Some(header) = self.header else { return };
        let next = self.held.front().map(|unit| &unit.description);
        let Some(next) = next.or(self.latest.as_ref()).cloned() else { return };
        self.turn_to(&next, self.now, &header);
        let start = Instant::frame(self.now + self.passed);
        // That of an epoch on another carrier may differ.
        let [here, there] = [header, *again].map(|header| i128::from(header.carrier.rate));
        self.passed += i128::from(again.period) * here / there;
        let end = Instant::frame(self.now + self.passed);
        if let Some(grid) = self.grid {
            self.position = grid.first_at(start);
        }
        self.be_silent(end, frames);
    }

    /// Gives the samples whose instants lie in the slot that starts at frame
    /// `start`.
    fn give_slot(&mut self, start: i128, header: &Header, frames: &mut RVec<RDecodedFrame>) {
        self.now = start + i128::from(header.period);
        let (mut at, end) = (Instant::frame(start), Instant::frame(self.now));
        if let Some(grid) = self.grid {
            self.position = grid.first_at(at);
        }
        let already = frames.len();
        loop {
            if frames.len() == already {
                // With nothing left to play of the one before, the slot is
                // that of the next description from its start.
                let next = self.held.front().map(|unit| &unit.description);
                let Some(next) = next.or(self.latest.as_ref()).cloned() else { return };
                self.turn_to(&next, start, header);
            }
            let Some(unit) = self.held.front() else { break };
            let (grid, count) = (unit.grid, unit.count);
            let first = grid.first_at(at).max(unit.from).max(unit.next);
            if first < count {
                let instant = grid.instant(first);
                if !instant.is_before(end) {
                    break;
                }
                if !self.is_joined(instant) {
                    self.be_silent(instant, frames);
                }
            }
            let description = self.held[0].description.clone();
            self.turn_to(&description, start, header);
            self.pass(first.min(count));
            let last = grid.first_at(end).min(count);
            self.give(last, frames);
            if first < count {
                (self.grid, self.position) = (Some(grid), last);
                at = grid.instant(last);
            }
            if last < count {
                self.ended = None;
                break;
            }
            let Instant { over, under } = grid.instant(count);
            self.ended = Some(Instant { over: over + under, under });
            self.cost -= self.held.pop_front().map_or(0, |unit| unit.cost);
        }
        let next = self.held.front().map(|unit| unit.grid.instant(unit.from.max(unit.next)));
        let next = next.or(self.coming.take());
        if !next.is_some_and(|next| self.is_joined(next)) {
            self.be_silent(end, frames);
        }
    }

    /// A file that follows another without a gap starts on a whole frame: there is
    /// nothing to hear in what is left of one.
    fn is_joined(&self, next: Instant) -> bool {
        self.ended.is_some_and(|ended| next.is_before(ended))
    }

    /// What follows is under another description, or the same.
    fn turn_to(&mut self, next: &Arc<Description>, start: i128, header: &Header) {
        if self.current.as_ref().is_some_and(|current| Arc::ptr_eq(current, next)) {
            return;
        }
        self.current = Some(next.clone());
        self.told = Told::default();
        self.gap = false;
        self.segment |= self.has_given;
        self.grid = Some(Grid {
            due: start,
            rate: next.sample_rate.into(),
            frames: header.carrier.rate.into(),
        });
        self.position = 0;
    }

    fn be_silent(&mut self, end: Instant, frames: &mut RVec<RDecodedFrame>) {
        let (Some(grid), Some(current)) = (self.grid, &self.current) else { return };
        let longest = i128::from(current.sample_rate / FRAMES_PER_SECOND).max(1);
        let last = grid.first_at(end);
        while self.position < last {
            let count = longest.min(last - self.position);
            let mut frame = current.silence(count as u32, *self.gain.get_or_insert(1.0));
            frame.is_new_segment = std::mem::take(&mut self.segment);
            frames.push(frame);
            self.position += count;
            self.has_given = true;
            self.ended = None;
        }
    }

    /// Passes over the samples of the first unit held before number `end`.
    fn pass(&mut self, end: i128) {
        let Some(unit) = self.held.front_mut() else { return };
        while unit.next < end {
            let Some(mut frame) = unit.frames.pop_front() else { return };
            self.gap = true;
            let count = i128::from(frame.sample_count).min(end - unit.next);
            unit.next += count;
            if count < i128::from(frame.sample_count) {
                // What was said with it goes with what is left.
                let mut rest = split(&mut frame, count as usize, self.due);
                rest.metadata = frame.metadata;
                unit.frames.push_front(rest);
            } else {
                frame.metadata.iter().for_each(|metadata| self.told.hear(metadata));
            }
            self.due = frame.drc_gain;
        }
    }

    /// Gives the samples of the first unit held before number `end`.
    fn give(&mut self, end: i128, frames: &mut RVec<RDecodedFrame>) {
        let Some(unit) = self.held.front_mut() else { return };
        while unit.next < end {
            let Some(mut frame) = unit.frames.pop_front() else { return };
            let time = unit.start + unit.next as u64;
            let mut count = i128::from(frame.sample_count).min(end - unit.next);
            if self.gap {
                count = count.min(room(&frame, time).into());
            }
            // The host goes on from another gain: a sample alone gives it the right one.
            let jumps = frame.drc_ramp_duration > 0 && self.gain != Some(self.due);
            if jumps {
                count = 1;
            }
            if count < i128::from(frame.sample_count) {
                let mut rest = split(&mut frame, count as usize, self.due);
                let share = |metadata| self.told.share(metadata, time, time + count as u64);
                rest.metadata = frame.metadata.iter_mut().filter_map(share).collect();
                unit.frames.push_front(rest);
            }
            if std::mem::take(&mut self.gap) {
                self.told.tell_again(&mut frame, time);
            } else {
                frame.metadata.iter().for_each(|metadata| self.told.hear(metadata));
            }
            unit.next += count;
            frame.is_new_segment = std::mem::take(&mut self.segment);
            if jumps {
                frame.drc_ramp_duration = 0;
            }
            self.due = frame.drc_gain;
            self.gain = Some(self.due);
            frames.push(frame);
            self.has_given = true;
        }
    }
}

/// The payload of a block that the receiver has verified, before its check.
fn payload_of(block: &[u8], check: usize) -> Result<&[u8], Fault> {
    let start = block_header(block)?.map_or(block.len(), |(_, _, start)| start);
    Ok(block.get(start..block.len() - check).unwrap_or_default())
}

/// Leaves `count` samples in a frame, with all that it says, and gives the rest. `due`: the
/// gain before it. A ramp lasts as long as its frame.
fn split(frame: &mut RDecodedFrame, count: usize, due: f32) -> RDecodedFrame {
    let at = count * frame.channel_count as usize;
    let mut rest = RDecodedFrame {
        sample_count: frame.sample_count - count as u32,
        pcm: frame.pcm[at..].to_vec().into(),
        channel_labels: frame.channel_labels.clone(),
        metadata: RVec::new(),
        is_new_segment: false,
        ..*frame
    };
    if frame.drc_ramp_duration > 0 {
        let share = count as f64 / f64::from(frame.sample_count);
        frame.drc_gain = (f64::from(due) + f64::from(frame.drc_gain - due) * share) as f32;
        frame.drc_ramp_duration = count as u32;
        rest.drc_ramp_duration = rest.sample_count;
    }
    frame.pcm.truncate(at);
    frame.sample_count = count as u32;
    rest
}
