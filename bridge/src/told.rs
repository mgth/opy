// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright 2026 The OPY format authors

//! What a host was told of the objects by the frames that wait for their date, to
//! tell it again after some of them have been passed over. The rules of the host
//! are those of [`crate::scene`].

use crate::scene::MAX_HELD;
use abi_stable::std_types::RVec;
use bridge_api::{
    RChannelGain, RDecodedFrame, REvent, RMetadataFrame, RNameUpdate, RObjectChannel,
};

/// Of the events that the host can hold for an object, three are told again and two
/// may be left from before.
const MOST_LATER: usize = MAX_HELD - 5;

/// How many samples of a frame can be given with all that [`Told::tell_again`] adds
/// at its start, without more events of an object than the host can hold.
pub fn room(frame: &RDecodedFrame, time: u64) -> u32 {
    let mut room = frame.sample_count;
    for metadata in &frame.metadata {
        for of_one in metadata.events.chunk_by(|a, b| a.id == b.id) {
            let later = &of_one[of_one.partition_point(|event| event.sample_pos <= time)..];
            if later.len() > MOST_LATER {
                room = room.min((later[0].sample_pos - time) as u32);
            }
        }
    }
    room
}

type Point = [f64; 3];

/// What an object does in the host: a ramp of its position and its size.
#[derive(Clone, Copy, Default)]
struct Course {
    from: (Point, Point),
    to: (Point, Point),
    since: u64,
    until: u64,
    gain_db: i8,
}

impl Course {
    fn at(&self, time: u64) -> (Point, Point) {
        if time >= self.until {
            return self.to;
        }
        let part = time.saturating_sub(self.since) as f64 / (self.until - self.since) as f64;
        let mix = |a: Point, b: Point| std::array::from_fn(|i| a[i] + (b[i] - a[i]) * part);
        (mix(self.from.0, self.to.0), mix(self.from.1, self.to.1))
    }

    /// The same again: the host takes it for a repetition.
    fn goes_on(&self, id: u32, time: u64) -> REvent {
        REvent {
            id,
            sample_pos: time,
            has_pos: true,
            pos: self.to.0,
            gain_db: self.gain_db,
            size: self.to.1,
            ramp_duration: self.until.saturating_sub(time) as u32,
        }
    }

    /// A ramp leaves from where the object was on the sample before.
    fn hear(&mut self, event: &REvent) {
        let time = event.sample_pos;
        let from = if time > self.since { self.at(time - 1) } else { self.from };
        *self = Course {
            from,
            to: (event.pos, event.size),
            since: time,
            until: time + u64::from(event.ramp_duration),
            gain_db: event.gain_db,
        };
    }
}

/// What the host was told, or would have been with what was passed over.
#[derive(Default)]
pub struct Told {
    objects: Vec<RObjectChannel>,
    names: Vec<RNameUpdate>,
    gains: Vec<RChannelGain>,
    /// By number of object.
    courses: Vec<Course>,
}

impl Told {
    pub fn hear(&mut self, metadata: &RMetadataFrame) {
        self.declare(metadata);
        metadata.events.iter().for_each(|event| self.course(event.id).hear(event));
    }

    fn declare(&mut self, metadata: &RMetadataFrame) {
        if !metadata.object_channels.is_empty() {
            self.objects = metadata.object_channels.to_vec();
            self.names = metadata.name_updates.to_vec();
        }
        if !metadata.channel_gains.is_empty() {
            self.gains = metadata.channel_gains.to_vec();
        }
    }

    fn course(&mut self, id: u32) -> &mut Course {
        let id = id as usize;
        if self.courses.len() <= id {
            self.courses.resize(id + 1, Course::default());
        }
        &mut self.courses[id]
    }

    /// Makes a frame that starts at the sample `time` of the stream say where
    /// everything is, besides what it says already. The host may not have
    /// followed the ramps meanwhile.
    pub fn tell_again(&mut self, frame: &mut RDecodedFrame, time: u64) {
        let mut later = Vec::new();
        for metadata in std::mem::take(&mut frame.metadata) {
            self.declare(&metadata);
            for event in metadata.events {
                if event.sample_pos <= time {
                    self.course(event.id).hear(&event);
                } else {
                    later.push(event);
                }
            }
        }
        if self.objects.is_empty() {
            return;
        }
        let mut events = RVec::new();
        let mut later = later.into_iter().peekable();
        for index in 0..self.objects.len() {
            let id = self.objects[index].id;
            let course = self.course(id);
            let Course { to, since, until, gain_db, .. } = *course;
            let here = course.at(time);
            let mut say = |sample_pos, (pos, size), ramp_duration| {
                let event =
                    REvent { id, sample_pos, has_pos: true, pos, gain_db, size, ramp_duration };
                course.hear(&event);
                events.push(event);
            };
            // The host takes an event with the target that it is going to for a
            // repetition. Another size first, on the same sample: it is never
            // heard, and the object is not taken for moving.
            let [width, depth, height] = here.1;
            let other = if width < 0.5 { 1.0 } else { 0.0 };
            say(time, (here.0, [other, depth, height]), 0);
            say(time, here, 0);
            if here != to {
                let leaves = since.max(time + 1);
                say(leaves, to, until.saturating_sub(leaves) as u32);
            }
            while let Some(event) = later.next_if(|event| event.id == id) {
                course.hear(&event);
                events.push(event);
            }
        }
        frame.metadata.push(RMetadataFrame {
            object_channels: self.objects.iter().copied().collect(),
            channel_gains: self.gains.iter().copied().collect(),
            name_updates: self.names.iter().cloned().collect(),
            sample_pos: time,
            ramp_duration: longest(&events),
            events,
        });
    }

    /// Leaves in the metadata of a frame that starts at the sample `first` what is
    /// dated before `cut`, and gives the rest: were the next burst lost, the host
    /// might play it late. Each of the two says something of every object.
    pub fn share(
        &self,
        metadata: &mut RMetadataFrame,
        first: u64,
        cut: u64,
    ) -> Option<RMetadataFrame> {
        if metadata.events.iter().all(|event| event.sample_pos < cut) {
            return None;
        }
        let events = std::mem::take(&mut metadata.events);
        let (mut early, mut late) = (RVec::new(), RVec::new());
        for of_one in events.chunk_by(|a, b| a.id == b.id) {
            let id = of_one[0].id as usize;
            let mut course = self.courses.get(id).copied().unwrap_or_default();
            // The gain is that of the whole frame.
            course.gain_db = of_one[0].gain_db;
            let (before, after) =
                of_one.split_at(of_one.partition_point(|event| event.sample_pos < cut));
            if before.is_empty() {
                early.push(course.goes_on(of_one[0].id, first));
            }
            before.iter().for_each(|event| course.hear(event));
            if after.is_empty() {
                late.push(course.goes_on(of_one[0].id, cut));
            }
            early.extend(before.iter().cloned());
            late.extend(after.iter().cloned());
        }
        metadata.events = early;
        metadata.ramp_duration = longest(&metadata.events);
        Some(RMetadataFrame {
            object_channels: RVec::new(),
            channel_gains: metadata.channel_gains.clone(),
            name_updates: RVec::new(),
            sample_pos: cut,
            ramp_duration: longest(&late),
            events: late,
        })
    }
}

fn longest(events: &[REvent]) -> u32 {
    events.iter().map(|event| event.ramp_duration).max().unwrap_or(0)
}
