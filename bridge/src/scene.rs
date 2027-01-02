// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright 2026 The OPY format authors

//! The motion of a unit (section 7 of BITSTREAM.md), told in the terms of
//! `bridge_api`: dated events with linear ramps for the objects, gains for the
//! fixed channels, and frames cut where a gain changes.
//!
//! What a host does with an event, and what follows from it here:
//!
//! - It starts the ramp of an object on the sample of the event, from where
//!   the object is. A ramp that a unit starts in the middle of needs nothing:
//!   the host is already following it, unless it has just been reset.
//! - It takes an event with the target it is already going to for a
//!   repetition, and goes on with its ramp. In this format it is another ramp,
//!   or a jump. So another target is told first, on the same sample: the host
//!   leaves from where the object was on the sample before, whatever that is. It
//!   takes an object for moving if its target moves, so for one that stands still
//!   the other target only has another size.
//! - It holds [`MAX_HELD`] events for each object, and starts the earliest at
//!   once when there are more. So a frame starts before there would be.
//! - Of two events on one sample, only the last one places the object. So a
//!   jump is told on its sample, and the ramp that leaves from there on the
//!   next one, for what is left of it.
//! - It has one ramp for position and size together. The position is exact;
//!   the size arrives with it.
//! - It applies a gain from the start of the frame that holds the event, in
//!   whole dB. So a frame starts where a gain is set, and during a ramp every
//!   frame gives the gain reached at its first sample.
//! - It takes an object left out of a batch of events for gone. So a batch has
//!   all of them, those that have nothing new with what they were told last.

use crate::fault::Fault;
use abi_stable::std_types::RVec;
use bridge_api::{RChannelGain, REvent};
use opy_decoder::{Error, Events, Gain, Motion, Values, ONE};
use std::ops::Range;

/// A frame starts on the very sample where a gain is set, as long as the frames
/// of a unit times its channels are not more than this: each frame tells every
/// channel again.
pub const MAX_TOLD: usize = 1 << 19;
/// In a unit with more, a gain set sooner after another waits for this many
/// samples.
pub const CLOSEST_CUTS: u32 = 32;
/// Events of one object that wait in the host for their sample.
pub const MAX_HELD: usize = 8;
/// Of these, those that the end of a unit leaves to the next one: a ramp dated on
/// the sample after, and what is told before it.
const LEFT_OVER: usize = 2;
/// How far from its place the host may have an object at the start of a unit: a ramp
/// has begun a sample late, or is made of the chords of an arc.
const ABOUT: f64 = 0.01;
/// Two values that are the same but for the rounding.
const SAME: f64 = 1e-6;
/// How far a target has to move for the host to take the object for moving. A ramp
/// may start as far from its place.
const STILL: f64 = 1e-3;
/// Samples of one straight piece of a polar ramp, which is an arc.
pub const ARC_STEP: u32 = 256;
/// Events told for one unit, at most: a stream with more is refused.
pub const MAX_EVENTS: usize = 1 << 18;
/// The gain of a channel that is not heard.
pub const SILENT: i8 = i8::MIN;

/// An element that is played, in the order of the channels.
#[derive(Debug, Clone, Copy)]
pub struct Part {
    pub element: usize,
    pub object: bool,
    pub polar: bool,
}

/// Where the host has been told to take an object.
#[derive(Debug, Clone, Copy, Default, PartialEq)]
struct Told {
    position: [f64; 3],
    size: [f64; 3],
    /// Sample of the programme at which it is there.
    until: u64,
    /// The sample of the last event, and the position that the object left then.
    since: u64,
    from: [f64; 3],
}

impl Told {
    /// Where the object is on the sample before `time`. An event leaves from there.
    fn before(&self, time: u64) -> [f64; 3] {
        match time.checked_sub(1) {
            Some(before) if before >= self.since => self.position_at(before),
            _ => self.from,
        }
    }

    /// The position at a sample of the programme.
    fn position_at(&self, t: u64) -> [f64; 3] {
        if t >= self.until {
            return self.position;
        }
        let part = t.saturating_sub(self.since) as f64 / (self.until - self.since) as f64;
        std::array::from_fn(|i| self.from[i] + (self.position[i] - self.from[i]) * part)
    }

    /// What the host does with an event. It leaves from where the object was on the
    /// sample before.
    fn go(&mut self, time: u64, position: [f64; 3], size: [f64; 3], ramp: u32) {
        let from = self.before(time);
        *self = Told { position, size, until: time + u64::from(ramp), since: time, from };
    }

    /// Whether the object is at the first sample of a unit, `start`, where the state
    /// written in the unit has it, and going to the same place. A unit that was
    /// joined to the one before may say otherwise (section 12).
    fn agrees(&self, start: u64, node: &Node, polar: bool) -> bool {
        let place = |position| if polar { arc_point(position) } else { real(position) };
        let here = self.position_at(start);
        if distance(here, place(node.here)) > ABOUT {
            return false;
        }
        if node.placed {
            return true; // where it goes is about to be told
        }
        if polar && node.left > 0 {
            // The next piece of the arc is about to be told.
            return true;
        }
        let moves = start < self.until && distance(self.from, self.position) > SAME;
        let arrives =
            if node.left > 0 { self.until == start + u64::from(node.left) } else { !moves };
        arrives
            && distance(self.position, place(node.to)) <= SAME
            && distance(self.size, node.size_to) <= SAME
    }
}

/// The motion of a unit.
#[derive(Clone, Copy)]
pub enum Course<'a, 'p> {
    /// What the unit says. `None`: the stream says nothing of motion.
    Stated(Option<&'a Motion<'a, 'p>>),
    /// It is lost: that of the unit before goes on from its end, after this
    /// many samples, as if there were no event (section 11).
    GoesOn(&'a Motion<'a, 'p>, u32),
    /// It is lost, and so was that of the unit before. Nothing is heard.
    Unknown,
    /// The same at the start of a file: nothing is where the last one left it.
    /// The objects take the default values of the format.
    Begins,
}

impl<'a, 'p> Course<'a, 'p> {
    fn motion(&self) -> Option<&'a Motion<'a, 'p>> {
        match *self {
            Course::Stated(motion) => motion,
            Course::GoesOn(motion, _) => Some(motion),
            Course::Unknown | Course::Begins => None,
        }
    }

    fn events(&self, element: usize) -> Option<Events<'a>> {
        match self {
            Course::Stated(Some(motion)) => motion.events(element),
            _ => None,
        }
    }

    /// Where the unit starts on the tracks of the motion.
    fn offset(&self) -> usize {
        match *self {
            Course::GoesOn(_, offset) => offset as usize,
            _ => 0,
        }
    }
}

/// The size of an object in the stream. The host may be ahead of it, since it has one
/// ramp for position and size.
#[derive(Debug, Clone, Copy, Default)]
struct Growth {
    from: [f64; 3],
    to: [f64; 3],
    /// Samples of the programme.
    since: u64,
    until: u64,
}

impl Growth {
    /// Whether `next`, stated on the first sample of a unit, goes on from here. If the
    /// unit sets the size there (`sized`), it may only leave from here, or jump.
    fn leads_to(&self, next: &Growth, sized: bool) -> bool {
        let start = next.since;
        let left = self.until.saturating_sub(start) as f64;
        let part = if left > 0.0 { left / (self.until - self.since) as f64 } else { 0.0 };
        let here = std::array::from_fn(|i| self.to[i] + (self.from[i] - self.to[i]) * part);
        if distance(here, next.from) > SAME {
            return sized && next.until == start;
        }
        let still = |size: &Growth| size.until <= start || distance(here, size.to) <= SAME;
        sized
            || distance(self.to, next.to) <= SAME
                && (self.until == next.until || still(self) && still(next))
    }
}

/// One thing to tell the host.
#[derive(Debug, Clone, Copy)]
struct Said {
    /// Sample of the unit.
    time: u32,
    frame: u32,
    channel: u32,
    /// In which order things were said, those of one object by date.
    order: u32,
    position: [f64; 3],
    size: [f64; 3],
    ramp: u32,
    /// Another one on the same sample replaces it.
    replaced: bool,
}

pub struct Scene {
    parts: Vec<Part>,
    /// Samples of a frame without cuts.
    frame: u32,
    /// Nothing has been told since the start or the last interruption.
    fresh: bool,
    /// By channel: at the end of what `said` holds, and at the frame being
    /// written.
    planned: Vec<Told>,
    told: Vec<Told>,
    /// By channel: the size at the last event of what was planned last, and of the
    /// unit before while one is being planned.
    sizes: Vec<Growth>,
    sizes_before: Vec<Growth>,
    /// By channel, the gains of the last frame written.
    gains_told: Vec<i8>,
    // For the unit being played. They keep their memory.
    /// One bit per sample: a frame is to start there.
    cuts: Vec<u64>,
    /// Samples of the unit where a frame must start for the dynamic range control.
    pub control: Vec<u32>,
    /// First sample of each frame, then the end of the unit.
    bounds: Vec<u32>,
    /// By frame, then by channel.
    gains: Vec<i8>,
    said: Vec<Said>,
    /// What has been taken from `said`.
    taken: usize,
}

impl Scene {
    pub fn new(parts: Vec<Part>, unit_size: usize, frame: u32) -> Self {
        let channels = parts.len();
        Scene {
            parts,
            frame,
            fresh: true,
            planned: vec![Told::default(); channels],
            told: vec![Told::default(); channels],
            sizes: vec![Growth::default(); channels],
            sizes_before: vec![Growth::default(); channels],
            gains_told: vec![0; channels],
            cuts: vec![0; unit_size.div_ceil(64)],
            control: Vec::new(),
            bounds: Vec::new(),
            gains: Vec::new(),
            said: Vec::new(),
            taken: 0,
        }
    }

    /// The host has forgotten everything, or what it follows is not where the
    /// objects are.
    pub fn start_again(&mut self) {
        self.fresh = true;
    }

    /// Prepares a unit of `count` samples, the first of which is `start`.
    pub fn plan(&mut self, course: Course, count: u32, start: u64) -> Result<(), Fault> {
        self.sizes_before.copy_from_slice(&self.sizes);
        let planned = self.try_plan(course, count, start);
        if planned.is_err() {
            self.sizes.copy_from_slice(&self.sizes_before);
        }
        planned
    }

    fn try_plan(&mut self, course: Course, count: u32, start: u64) -> Result<(), Fault> {
        self.said.clear();
        self.taken = 0;
        self.cut(&course, count);
        self.planned.copy_from_slice(&self.told);
        if let Some(motion) = course.motion() {
            for channel in 0..self.parts.len() {
                if self.parts[channel].object {
                    self.follow(motion, &course, channel, count, start)?;
                }
            }
        }
        if let Course::Begins = course {
            self.place_by_default(start);
        }
        self.cut_crowds(count);
        self.follow_gains(&course)?;
        let bounds = &self.bounds;
        for said in &mut self.said {
            // What is dated on the sample after the unit goes with its end.
            let after = bounds.partition_point(|&bound| bound <= said.time);
            said.frame = after.min(bounds.len() - 1) as u32 - 1;
        }
        // Of two events on one sample, the order counts. A stable sort would
        // allocate.
        self.said.sort_unstable_by_key(|said| (said.frame, said.channel, said.order));
        Ok(())
    }

    fn place_by_default(&mut self, start: u64) {
        for channel in 0..self.parts.len() {
            let Part { object, polar, .. } = self.parts[channel];
            let position = if polar { [0.0, 1.0, 0.0] } else { [0.0; 3] };
            if object {
                self.say(channel, start, 0, position, [0.0; 3], 0);
            }
        }
    }

    /// Finds where the frames start.
    fn cut(&mut self, course: &Course, count: u32) {
        self.cuts.fill(0);
        for &time in self.control.iter().filter(|&&time| time < count) {
            self.cuts[time as usize / 64] |= 1 << (time % 64);
        }
        for part in &self.parts {
            for event in course.events(part.element).into_iter().flatten() {
                if event.codes.gain.is_some() || event.codes.active.is_some() {
                    self.cuts[event.time / 64] |= 1 << (event.time % 64);
                }
            }
        }
        if !self.bound(count, 1, self.most_frames()) {
            self.bound(count, CLOSEST_CUTS, usize::MAX);
        }
    }

    fn most_frames(&self) -> usize {
        MAX_TOLD / self.parts.len().max(1)
    }

    /// Makes the frames from the cuts, or gives up if there are more than `most`.
    fn bound(&mut self, count: u32, closest: u32, most: usize) -> bool {
        self.bounds.clear();
        self.bounds.push(0);
        let (mut last, mut last_cut) = (0, None);
        for (index, &word) in self.cuts.iter().enumerate() {
            let mut word = word;
            while word != 0 {
                let time = index as u32 * 64 + word.trailing_zeros();
                word &= word - 1;
                let earliest = last_cut.map_or(0, |cut| cut + closest);
                let time = time.max(earliest);
                if time <= last || time >= count {
                    continue;
                }
                while time - last > self.frame {
                    last += self.frame;
                    self.bounds.push(last);
                }
                last = time;
                last_cut = Some(time);
                self.bounds.push(time);
                if self.bounds.len() > most {
                    return false;
                }
            }
        }
        while count - last > self.frame {
            last += self.frame;
            self.bounds.push(last);
        }
        // As many as there are frames.
        let fits = self.bounds.len() <= most;
        self.bounds.push(count);
        fits
    }

    /// Cuts the frames that tell more of an object than the host can hold. Until
    /// they are sorted, the things said are by channel, then by date.
    fn cut_crowds(&mut self, count: u32) {
        const MOST: usize = MAX_HELD - LEFT_OVER;
        self.cuts.fill(0);
        let bounds = &self.bounds;
        for said in self.said.chunk_by(|a, b| a.channel == b.channel) {
            // At most four of one date: a ramp from the sample before, and a jump.
            let (mut frame, mut held, mut last) = (0, 0, (0, 0));
            for dated in said.chunk_by(|a, b| a.time == b.time) {
                let time = dated[0].time;
                while frame + 2 < bounds.len() && bounds[frame + 1] <= time {
                    frame += 1;
                    held = 0;
                }
                if held + dated.len() > MOST {
                    // What is dated on the sample after the unit goes with what
                    // comes before.
                    let cut;
                    (cut, held) = if time < count { (time, 0) } else { last };
                    self.cuts[cut as usize / 64] |= 1 << (cut % 64);
                }
                held += dated.len();
                last = (time, dated.len());
            }
        }
        let more: usize = self.cuts.iter().map(|word| word.count_ones() as usize).sum();
        if more == 0 {
            return;
        }
        if self.frames() + more > self.most_frames() {
            // The host starts some too early, but nothing that is not in the stream.
            self.said.retain(|said| !said.replaced);
            return;
        }
        for &bound in &bounds[1..bounds.len() - 1] {
            self.cuts[bound as usize / 64] |= 1 << (bound % 64);
        }
        self.bound(count, 1, usize::MAX);
    }

    fn follow_gains(&mut self, course: &Course) -> Result<(), Fault> {
        let channels = self.parts.len();
        let frames = self.bounds.len() - 1;
        self.gains.clear();
        self.gains.resize(frames * channels, 0);
        if let Course::Unknown = course {
            // They do not matter: nothing changes for the host.
            for gains in self.gains.chunks_mut(channels.max(1)) {
                gains.copy_from_slice(&self.gains_told);
            }
        }
        let Some(motion) = course.motion() else { return Ok(()) };
        for (channel, part) in self.parts.iter().enumerate() {
            let mut track = motion.track(part.element).ok_or(MOTION)?;
            for frame in 0..frames {
                let values = track.at(course.offset() + self.bounds[frame] as usize);
                self.gains[frame * channels + channel] = decibels(&values);
            }
        }
        Ok(())
    }

    /// Follows the position and the size of an object through the unit.
    fn follow(
        &mut self,
        motion: &Motion,
        course: &Course,
        channel: usize,
        count: u32,
        start: u64,
    ) -> Result<(), Fault> {
        let Part { element, polar, .. } = self.parts[channel];
        let mut track = motion.track(element).ok_or(MOTION)?;
        let mut events = course.events(element).into_iter().flatten().peekable();
        let mut time = 0;
        loop {
            // Several events may fall on the same sample.
            let (mut positions, mut sized) = (0, false);
            while let Some(event) = events.next_if(|event| event.time as u32 == time) {
                positions += u32::from(event.codes.position.is_some());
                sized |= event.codes.size.is_some();
            }
            let next = events.peek().map_or(count, |event| event.time as u32);
            let t = course.offset() + time as usize;
            let values = track.at(t);
            let position = track.position_heading(t);
            let size = track.size_heading(t);
            let on_arc = polar && position.left > 0;
            let mut node = Node {
                time,
                next,
                here: values.position,
                to: position.target,
                left: position.left,
                size_here: size_of(values.size),
                size_to: size_of(size.target),
                size_left: size.left,
                enters: false,
                placed: positions > 0,
                jumps: positions > 1,
            };
            let now = start + u64::from(time);
            let growth = Growth {
                from: real(values.size),
                to: real(size.target),
                since: now,
                until: now + u64::from(size.left),
            };
            let told = &self.planned[channel];
            if time == 0 {
                let agrees = self.sizes[channel].leads_to(&growth, sized)
                    && told.agrees(start, &node, polar);
                (node.enters, node.jumps) = match self.fresh || !agrees {
                    true => (true, true),
                    false => (node.enters, node.jumps),
                };
            }
            self.sizes[channel] = growth;
            if node.enters || positions > 0 || sized || on_arc {
                // A ramp that ends here may be so short that it matters.
                let place = if polar { arc_point(node.here) } else { real(node.here) };
                let before = told.before(now);
                node.jumps |= distance(before, place) > STILL;
                if on_arc {
                    self.say_arc(channel, start, &node);
                } else {
                    self.say_line(channel, start, &node, polar);
                }
                if self.said.len() > MAX_EVENTS {
                    return Err(Fault::TooManyEvents);
                }
            }
            if next == count {
                return Ok(());
            }
            time = next;
        }
    }

    fn say(
        &mut self,
        channel: usize,
        start: u64,
        time: u32,
        position: [f64; 3],
        size: [f64; 3],
        ramp: u32,
    ) {
        let now = start + u64::from(time);
        let told = &mut self.planned[channel];
        // It may still be going there, for all that is known at the start.
        let unknown = self.fresh && time == 0;
        let repeated =
            unknown || told.until > now && (told.position, told.size) == (position, size);
        let moves = distance(told.before(now), position) > STILL;
        told.go(now, position, size, ramp);
        let mut push = |position, size, ramp, replaced| {
            let (order, channel) = (self.said.len() as u32, channel as u32);
            let said = Said { time, frame: 0, channel, order, position, size, ramp, replaced };
            self.said.push(said);
        };
        if repeated {
            // Anything else: the next event replaces it before it plays.
            let ([x, y, z], [width, depth, height]) = (position, size);
            if moves {
                push([x + 1.0, y, z], size, 0, true);
            } else {
                let width = if width < 0.5 { 1.0 } else { 0.0 };
                push(position, [width, depth, height], 0, true);
            }
        }
        push(position, size, ramp, false);
    }

    /// Rest, or a ramp that the host follows by itself.
    fn say_line(&mut self, channel: usize, start: u64, node: &Node, polar: bool) {
        let place = |position| if polar { arc_point(position) } else { real(position) };
        let &Node { time, size_to, .. } = node;
        let (here, to) = (place(node.here), place(node.to));
        if node.left > 0 {
            if node.jumps {
                self.say(channel, start, time, here, node.size_here, 0);
                self.say(channel, start, time + 1, to, size_to, node.left - 1);
            } else {
                self.say(channel, start, time, to, size_to, node.left);
            }
        } else if node.enters {
            self.say(channel, start, time, to, node.size_here, 0);
            if node.size_left > 0 {
                self.say(channel, start, time + 1, to, size_to, node.size_left - 1);
            }
        } else {
            let told = self.planned[channel];
            let stays = told.position == to && told.until <= start + u64::from(time);
            let ramp = if stays || !node.placed { node.size_left } else { 0 };
            self.say(channel, start, time, to, size_to, ramp);
        }
    }

    /// A polar ramp up to the next event, in straight pieces.
    fn say_arc(&mut self, channel: usize, start: u64, node: &Node) {
        let mut time = node.time;
        if node.jumps {
            self.say(channel, start, time, arc_point(node.here), node.size_here, 0);
            time += 1;
        }
        let arrival = node.time.saturating_add(node.left);
        if time == arrival {
            // A ramp of one sample: the jump took its place.
            self.say(channel, start, time, arc_point(node.to), node.size_to, 0);
        }
        let end = node.next.min(arrival);
        while time < end && self.said.len() <= MAX_EVENTS {
            let then = end.min(time + ARC_STEP);
            let gone = f64::from(then - node.time);
            let part = gone / f64::from(node.left);
            let (from, to) = (node.here.map(|v| v as f64), node.to.map(|v| v as f64));
            let point = std::array::from_fn(|i| (from[i] + (to[i] - from[i]) * part) / UNITY);
            // The size arrives with the position, at the latest.
            let part = if node.size_left == 0 || then == arrival {
                1.0
            } else {
                (gone / f64::from(node.size_left)).min(1.0)
            };
            let size = std::array::from_fn(|i| {
                node.size_here[i] + (node.size_to[i] - node.size_here[i]) * part
            });
            self.say(channel, start, time, cartesian(point), size, then - time);
            time = then;
        }
    }

    /// The number of frames of the unit.
    pub fn frames(&self) -> usize {
        self.bounds.len().saturating_sub(1)
    }

    /// The samples of one of them.
    pub fn samples(&self, frame: usize) -> Range<usize> {
        self.bounds[frame] as usize..self.bounds[frame + 1] as usize
    }

    /// The events and the gains of frame number `frame`, to be asked for in
    /// order; `None` if there is nothing to tell. `repeat`: tell where
    /// everything is, even so.
    pub fn tell(
        &mut self,
        frame: usize,
        start: u64,
        repeat: bool,
    ) -> Option<(RVec<REvent>, RVec<RChannelGain>)> {
        let channels = self.parts.len();
        let first = start + u64::from(self.bounds[frame]);
        let gains = &self.gains[frame * channels..][..channels];
        let said = &self.said[self.taken..];
        let said = &said[..said.partition_point(|said| said.frame as usize <= frame)];
        self.taken += said.len();
        let fresh = std::mem::take(&mut self.fresh);
        if said.is_empty() && !fresh && !repeat && gains == self.gains_told {
            return None;
        }
        self.gains_told.copy_from_slice(gains);

        let objects = self.parts.iter().filter(|part| part.object).count();
        let mut events = RVec::with_capacity(objects + said.len());
        let mut channel_gains = RVec::with_capacity(channels - objects);
        let mut said = said.iter().peekable();
        for (channel, (part, &gain_db)) in self.parts.iter().zip(gains).enumerate() {
            if !part.object {
                channel_gains.push(RChannelGain { channel: channel as u32, gain_db });
                continue;
            }
            let mut event = |time, position, size, ramp_duration| {
                events.push(REvent {
                    id: part.element as u32,
                    sample_pos: time,
                    has_pos: true,
                    pos: position,
                    gain_db,
                    size,
                    ramp_duration,
                });
            };
            let told = &mut self.told[channel];
            if said.peek().is_none_or(|said| said.channel as usize != channel) {
                let left = told.until.saturating_sub(first) as u32;
                event(first, told.position, told.size, left);
            }
            while let Some(said) = said.next_if(|said| said.channel as usize == channel) {
                let time = start + u64::from(said.time);
                event(time, said.position, said.size, said.ramp);
                told.go(time, said.position, said.size, said.ramp);
            }
        }
        Some((events, channel_gains))
    }

    /// Whether a gain of the unit is not 0 dB.
    pub fn has_gains(&self) -> bool {
        self.gains.iter().any(|&gain| gain != 0)
    }
}

const MOTION: Fault = Fault::Stream(Error::InvalidMetadata("MOTION"));

/// An object at a sample where something is said about it.
struct Node {
    time: u32,
    /// The next event, or the end of the unit.
    next: u32,
    /// Fixed point of 7.3.
    here: [i64; 3],
    to: [i64; 3],
    left: u32,
    size_here: [f64; 3],
    size_to: [f64; 3],
    size_left: u32,
    /// The host knows nothing of the object, or something else.
    enters: bool,
    /// The position is set here.
    placed: bool,
    /// The host does not have the object here, or did not on the sample before.
    jumps: bool,
}

const UNITY: f64 = ONE as f64;

/// The largest difference on one axis.
fn distance(a: [f64; 3], b: [f64; 3]) -> f64 {
    a.iter().zip(b).map(|(a, b)| (a - b).abs()).fold(0.0, f64::max)
}

fn real(value: [i64; 3]) -> [f64; 3] {
    value.map(|v| v as f64 / UNITY)
}

/// The interface has sizes from 0 to 1. A ramp under way may be said to come
/// from anywhere.
fn size_of(value: [i64; 3]) -> [f64; 3] {
    real(value).map(|v| v.clamp(0.0, 1.0))
}

fn arc_point(position: [i64; 3]) -> [f64; 3] {
    cartesian(real(position))
}

/// Azimuth and elevation in turns, and distance, to x, y and z.
fn cartesian([azimuth, elevation, distance]: [f64; 3]) -> [f64; 3] {
    let (sin, cos) = (azimuth * std::f64::consts::TAU).sin_cos();
    let (height, across) = (elevation * std::f64::consts::TAU).sin_cos();
    [distance * across * sin, distance * across * cos, distance * height]
}

/// The gain in whole dB, all that the interface carries. An element that is
/// not active is not heard.
fn decibels(values: &Values) -> i8 {
    let Gain { level, fade } = values.gain;
    if !values.active || fade <= 0 {
        return SILENT;
    }
    let mut decibels = level as f64 * 256.0 / UNITY;
    if fade < ONE {
        decibels += 20.0 * (fade as f64 / UNITY).log10();
    }
    decibels.round().clamp(-127.0, 127.0) as i8
}
