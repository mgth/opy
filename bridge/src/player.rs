// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright 2026 The OPY format authors

//! From the payload of a unit to the frames of the host.

use crate::choice::Choice;
use crate::control::{Control, Strength};
use crate::fault::{Elements, Fault};
use crate::framing::{follows, longest_unit};
use crate::logging::warning;
use crate::scene::{Course, Part, Scene};
use abi_stable::std_types::{ROption, RString, RVec};
use bridge_api::{
    RChannelLabel, RChannelPose, RChannelTag, RDecodedFrame, RMetadataFrame, RNameUpdate,
    RObjectChannel,
};
use opy_decoder::{
    DamagedUnit, Decoder, Element, Error, Head, Kind, LevelCheck, Limits, Motion, Programme, Role,
    System, Unit, UnitFields,
};
use std::ops::Range;

/// Frames per second, when no gain cuts them shorter.
const FRAMES_PER_SECOND: u32 = 100;

/// Seconds of silence that may take the place of what is lost. Beyond that, the
/// stream is taken to go on somewhere else.
const LONGEST_HOLE: u64 = 60;

/// Plays the units of one stream. It keeps to its time: what is lost is silent,
/// and only that (section 11).
pub struct Player {
    head: Head,
    /// Without its texts, so that it borrows nothing.
    programme: Option<Programme<'static>>,
    decoder: Decoder,
    /// The element of each channel.
    channels: Vec<usize>,
    /// Where the last unit played ends in the stream. `None`: the next one may
    /// be any one.
    position: Option<u64>,
    /// The number of the unit that follows it.
    next_index: u64,
    last_motion: LastMotion,
    /// A file has begun, or the host has reset, and nothing has been played since.
    begins: bool,
    level: LevelCheck,
    /// Where the level still counts from the units before, though the position is not known.
    level_goes_on: Option<u64>,
    control: Control,
    out: Output,
}

/// The motion of the unit before, for when that of the next one is lost.
#[derive(Default)]
struct LastMotion {
    /// Whether it is known. If not, nothing is heard when the next one is lost.
    known: bool,
    /// The payload of its MOTION, if it has one, and its samples.
    stated: bool,
    payload: Vec<u8>,
    count: usize,
}

/// What a unit is, for the player.
pub enum Piece<'a> {
    /// Its payload, and the size of its block.
    Unit(&'a [u8], usize),
    /// The payload of a damaged one, whose first fields are right.
    Damaged(&'a [u8]),
}

/// How a unit follows the last one played.
pub enum Place {
    Next,
    /// After samples that are lost.
    After(u64),
    /// Somewhere else. The unit expected, if there was one, started here.
    Elsewhere(Option<u64>),
    /// Later, but its number says that more or fewer units are missing than the
    /// samples allow.
    Impossible,
}

/// What is said to the host, and what it has been told.
struct Output {
    sample_rate: u32,
    labels: Vec<RChannelLabel>,
    objects: Vec<RObjectChannel>,
    names: Vec<RNameUpdate>,
    poses: Vec<RChannelPose>,
    tags: Vec<RChannelTag>,
    dialogue_level: ROption<i8>,
    scene: Scene,
    /// The host must be told what the channels are.
    declare: bool,
    new_segment: bool,
    has_played: bool,
    warned_of_gains: bool,
}

impl Player {
    /// `choice`: the presentation to play, if there are several.
    /// `limits`: what the user accepts.
    pub fn new(
        head: Head,
        programme: Option<&[u8]>,
        choice: &Choice,
        limits: &Limits,
    ) -> Result<Self, Fault> {
        let programme = programme.map(|payload| Programme::parse(payload, &head)).transpose()?;
        let channels = chosen_elements(&head, programme.as_ref(), choice);
        let mut out = Output::new(&head, programme.as_ref(), &channels, choice)?;
        let control = Control::new(programme.as_ref().and_then(|programme| {
            programme.presentations.get(choice.among(programme).unwrap_or(0))
        }));
        // The last thing that may fail: it takes the memory of a unit.
        let decoder = Decoder::for_elements(&head, limits, &channels)?;
        let parts = channels.iter().zip(&out.labels).map(|(&element, &label)| Part {
            element,
            object: label == RChannelLabel::Object,
            polar: programme
                .as_ref()
                .and_then(|programme| programme.grid_of(element))
                .is_some_and(|grid| grid.system == System::Polar),
        });
        let frame = head.sample_rate / FRAMES_PER_SECOND;
        out.scene = Scene::new(parts.collect(), longest_unit(&head), frame);
        Ok(Player {
            programme: programme.map(|programme| Programme {
                tool: "",
                elements: programme.elements.iter().map(|e| Element { name: "", ..*e }).collect(),
                groups: Vec::new(),
                presentations: Vec::new(),
                sources: Vec::new(),
                ..programme
            }),
            decoder,
            channels,
            position: None,
            next_index: 0,
            last_motion: LastMotion::default(),
            begins: true,
            level: LevelCheck::new(&head),
            level_goes_on: None,
            control,
            head,
            out,
        })
    }

    /// Whether a player made of these would tell the host the same poses and tags. It
    /// is not made: it takes the memory of a unit.
    pub fn declares(
        &self,
        head: &Head,
        programme: Option<&[u8]>,
        choice: &Choice,
    ) -> Result<bool, Fault> {
        let programme = programme.map(|payload| Programme::parse(payload, head)).transpose()?;
        let channels = chosen_elements(head, programme.as_ref(), choice);
        let other = Output::new(head, programme.as_ref(), &channels, choice)?;
        Ok(self.out.poses == other.poses && self.out.tags == other.tags)
    }

    pub fn summary(&self) -> String {
        format!(
            "{} channels and {} objects at {} Hz, units of {} samples",
            self.channels.len() - self.out.objects.len(),
            self.out.objects.len(),
            self.head.sample_rate,
            self.head.unit_size,
        )
    }

    pub fn head(&self) -> &Head {
        &self.head
    }

    /// The length of the stream, or 0. It must not change that of the longest unit.
    pub fn set_total(&mut self, total: u64) {
        self.head.total = total;
    }

    /// Which dynamic range control the listener wants, from the next unit on.
    pub fn control(&mut self, strength: Strength) {
        self.control.strength = strength;
    }

    /// Where the next unit is expected.
    pub fn position(&self) -> Option<u64> {
        self.position
    }

    pub fn has_objects(&self) -> bool {
        !self.out.objects.is_empty()
    }

    pub fn has_played(&self) -> bool {
        self.out.has_played
    }

    pub fn labels(&self) -> &[RChannelLabel] {
        &self.out.labels
    }

    pub fn poses(&self) -> RVec<RChannelPose> {
        self.out.poses.iter().copied().collect()
    }

    pub fn tags(&self) -> RVec<RChannelTag> {
        self.out.tags.iter().cloned().collect()
    }

    /// The next unit may be any one. `new_segment`: tell the host so.
    pub fn start_again(&mut self, new_segment: bool) {
        self.position = None;
        self.last_motion.known = false;
        self.tell_again(new_segment);
    }

    /// The host has reset: what comes begins no segment, whatever was to be said.
    pub fn seek(&mut self) {
        self.start_again(false);
        self.out.new_segment = false;
        self.begins = true;
        self.level_goes_on = None;
        self.control.forget();
    }

    /// The same before a unit that comes after a hole: what the level allows still counts
    /// from the units before it.
    pub fn seek_over_a_hole(&mut self, unit: &UnitFields) {
        self.seek();
        self.level_goes_on = Some(unit.start);
    }

    /// Another file begins: the motion of the last unit does not go on in the next one.
    pub fn forget_motion(&mut self) {
        (self.last_motion.known, self.begins) = (false, true);
    }

    /// The host has forgotten what it was told.
    pub fn tell_again(&mut self, new_segment: bool) {
        self.out.declare = true;
        self.out.new_segment |= new_segment;
        self.out.scene.start_again();
        self.control.tell_again();
    }

    /// Where a unit stands.
    pub fn place(&self, unit: &UnitFields) -> Place {
        let start = unit.start;
        let longest = LONGEST_HOLE * u64::from(self.head.sample_rate);
        match self.position {
            Some(position)
                if start >= position && !follows(&self.head, (self.next_index, position), unit) =>
            {
                Place::Impossible
            }
            Some(position) if start == position => Place::Next,
            Some(position) if start > position && start - position <= longest => {
                Place::After(start - position)
            }
            position => Place::Elsewhere(position),
        }
    }

    /// Silence up to `end`, or a part of it, as long as a unit at most. Whether
    /// some is left.
    pub fn be_silent(&mut self, end: u64, frames: &mut RVec<RDecodedFrame>) -> Result<bool, Fault> {
        let start = self.position.unwrap_or(end);
        let count = end.saturating_sub(start).min(longest_unit(&self.head) as u64);
        if count > 0 {
            let course = match std::mem::take(&mut self.begins) {
                true => Course::Begins,
                false => Course::Unknown,
            };
            self.control.hold(count as u32, &mut self.out.scene.control);
            self.out.scene.plan(course, count as u32, start)?;
            let first = frames.len();
            self.out.give(start, None, self.channels.len(), frames);
            self.control.apply(&mut frames[first..]);
            self.last_motion.known = false;
            self.position = Some(start + count);
        }
        Ok(start + count < end)
    }

    /// The host makes the silence up to `end`: what follows is a new segment for it.
    pub fn leave_hole(&mut self, end: u64) {
        self.start_again(true);
        self.position = Some(end);
    }

    /// Plays a unit, wherever it stands. Nothing is added to `frames` if it is
    /// invalid. Gives back what is lost of a damaged one.
    pub fn play(
        &mut self,
        piece: Piece,
        frames: &mut RVec<RDecodedFrame>,
    ) -> Result<Option<Fault>, Fault> {
        match piece {
            Piece::Unit(payload, size) => self.unit(payload, size, frames).map(|()| None),
            Piece::Damaged(payload) => self.damaged_unit(payload, frames).map(Some),
        }
    }

    fn unit(
        &mut self,
        payload: &[u8],
        size: usize,
        frames: &mut RVec<RDecodedFrame>,
    ) -> Result<(), Fault> {
        let unit = Unit::parse(payload, &self.head)?;
        if unit.needs_programme() && self.programme.is_none() {
            return Err(Error::MissingProgramme.into());
        }
        self.follow_level(&UnitFields::parse(payload, &self.head)?, size)?;
        let motion = unit.motion(self.programme.as_ref())?;
        if !self.last_motion.known {
            // The host may have gone on with what is no longer true.
            self.out.scene.start_again();
        }
        self.control.follow(&unit, &mut self.out.scene.control)?;
        self.out.scene.plan(Course::Stated(motion.as_ref()), unit.count as u32, unit.start)?;
        let decoded = self.decoder.decode(&unit)?;
        let samples = chosen_samples(&self.channels, |element| decoded.samples(element));
        let first = frames.len();
        self.out.give(unit.start, Some(&samples), self.channels.len(), frames);
        self.control.apply(&mut frames[first..]);
        self.last_motion.keep(unit.motion_payload(), unit.count);
        self.begins = false;
        self.position = Some(unit.start + unit.count as u64);
        self.next_index = unit.index.saturating_add(1);
        Ok(())
    }

    fn damaged_unit(
        &mut self,
        payload: &[u8],
        frames: &mut RVec<RDecodedFrame>,
    ) -> Result<Fault, Fault> {
        let fields = UnitFields::parse(payload, &self.head)?;
        let UnitFields { index, start, count, .. } = fields;
        let end = start + count as u64;
        self.follow_level(&fields, 0)?;
        self.position = Some(start);
        self.next_index = index.saturating_add(1);
        let missing = Fault::Missing { start, count: count as u64 };
        let Some(unit) = DamagedUnit::parse(payload, &self.head) else {
            self.be_silent(end, frames)?;
            return Ok(missing);
        };
        // An error is damage that no check saw. Without a programme, no motion is
        // expected.
        let stated = match unit.motion_is_lost() {
            true => None,
            false => unit.motion(self.programme.as_ref()).ok(),
        };
        let motion_lost = stated.is_none() && self.programme.is_some();
        if motion_lost && !self.last_motion.known {
            self.be_silent(end, frames)?;
            return Ok(missing);
        }

        // What it may state of the gains is not read.
        self.control.hold(unit.count as u32, &mut self.out.scene.control);
        let scene = &mut self.out.scene;
        if motion_lost {
            let programme = self.programme.as_ref().ok_or(Error::MissingProgramme)?;
            let LastMotion { stated, payload, count: offset, .. } = &self.last_motion;
            let motion = Motion::parse(stated.then_some(&payload[..]), *offset, programme)?;
            scene.plan(Course::GoesOn(&motion, *offset as u32), count as u32, start)?;
        } else {
            if !self.last_motion.known {
                scene.start_again();
            }
            let motion = stated.flatten();
            scene.plan(Course::Stated(motion.as_ref()), count as u32, start)?;
        }
        let decoded = self.decoder.decode_damaged(&unit)?;
        let silent = self.channels.iter().copied().filter(|&element| decoded.is_lost(element));
        let silent: Elements = silent.collect();
        let samples = chosen_samples(&self.channels, |element| decoded.samples(element));
        let first = frames.len();
        self.out.give(start, Some(&samples), self.channels.len(), frames);
        self.control.apply(&mut frames[first..]);
        match motion_lost {
            true => self.last_motion.known = false,
            false => self.last_motion.keep(unit.motion_payload(), count),
        }
        self.begins = false;
        self.position = Some(end);
        Ok(Fault::Damaged { start, count: count as u64, silent, motion_lost })
    }

    /// Checks the level for a unit that is about to be played.
    fn follow_level(&mut self, unit: &UnitFields, size: usize) -> Result<(), Fault> {
        if self.level_goes_on.take().or(self.position) != Some(unit.start) {
            self.level = LevelCheck::new(&self.head);
        }
        Ok(self.level.unit_fields(unit, size)?)
    }

    /// The same for a unit that comes after a hole, before its silence: the units that
    /// are missing there count too.
    pub fn check_level(&self, unit: &UnitFields, size: usize) -> Result<(), Fault> {
        Ok(self.level.clone().unit_fields(unit, size)?)
    }
}

impl LastMotion {
    fn keep(&mut self, payload: Option<&[u8]>, count: usize) {
        self.known = true;
        self.stated = payload.is_some();
        self.count = count;
        self.payload.clear();
        self.payload.extend_from_slice(payload.unwrap_or_default());
    }
}

/// The samples of each channel; an array, so that nothing is allocated.
fn chosen_samples<'a>(
    channels: &[usize],
    samples_of: impl Fn(usize) -> Option<&'a [i32]>,
) -> [&'a [i32]; 255] {
    let mut samples: [&[i32]; 255] = [&[]; 255];
    for (samples, &element) in samples.iter_mut().zip(channels) {
        *samples = samples_of(element).unwrap_or_default();
    }
    samples
}

impl Output {
    fn new(
        head: &Head,
        programme: Option<&Programme>,
        channels: &[usize],
        choice: &Choice,
    ) -> Result<Self, Fault> {
        let mut out = Output {
            sample_rate: head.sample_rate,
            scene: Scene::new(Vec::new(), 0, 0),
            labels: Vec::new(),
            objects: Vec::new(),
            names: Vec::new(),
            poses: Vec::new(),
            tags: Vec::new(),
            dialogue_level: ROption::RNone,
            declare: true,
            new_segment: false,
            has_played: false,
            warned_of_gains: false,
        };
        match programme {
            Some(programme) => out.describe(programme, channels, choice)?,
            None => out.labels.resize(channels.len(), RChannelLabel::Unknown),
        }
        Ok(out)
    }

    /// Takes from the programme what the interface can say.
    fn describe(
        &mut self,
        programme: &Programme,
        elements: &[usize],
        choice: &Choice,
    ) -> Result<(), Fault> {
        for (channel, &index) in elements.iter().enumerate() {
            let element = &programme.elements[index];
            let label = match element.kind {
                Kind::Channel { label, pose } => {
                    let label = channel_label(label);
                    if let Some(pose) = pose.and_then(|pose| channel_pose(label, pose)) {
                        self.poses.push(pose);
                    }
                    label
                }
                Kind::Object => {
                    let id = index as u32;
                    self.objects.push(RObjectChannel { id, channel: channel as u32 });
                    if !element.name.is_empty() {
                        self.names.push(RNameUpdate { id, name: element.name.into() });
                    }
                    RChannelLabel::Object
                }
                Kind::Ambisonic { .. } => return Err(Fault::Ambisonic),
            };
            self.labels.push(label);
        }
        for group in &programme.groups {
            let kind = match group.role {
                Role::Unstated => continue,
                Role::Dialogue => "dialogue",
                Role::MusicAndEffects => "music_effects",
                Role::AudioDescription => "audio_description",
                Role::Commentary => "commentary",
            };
            let channels: RVec<u32> = (0u32..)
                .zip(elements)
                .filter(|(_, &element)| group.elements.contains(&(element as u8)))
                .map(|(channel, _)| channel)
                .collect();
            if !channels.is_empty() {
                self.tags.push(RChannelTag {
                    kind: kind.into(),
                    language: group.language.into(),
                    label: group.name.into(),
                    channels,
                });
            }
        }
        // What was measured goes before what the source states.
        const DIALOGUE_GATED: u64 = 1;
        const STATED_BY_THE_SOURCE: u64 = 5;
        self.dialogue_level = choice
            .among(programme)
            .or(Some(0))
            .and_then(|index| programme.presentations.get(index))
            .and_then(|p| {
                let find = |kind| p.measurements.iter().find(|m| m.kind == kind);
                find(DIALOGUE_GATED).or_else(|| find(STATED_BY_THE_SOURCE))
            })
            .map(|m| (m.value as f64 / 100.0).round().clamp(-127.0, 0.0) as i8)
            .into();
        Ok(())
    }

    /// Gives the frames of the unit that the scene has planned, which starts at
    /// `start`. Without samples, it is silent.
    fn give(
        &mut self,
        start: u64,
        samples: Option<&[&[i32]; 255]>,
        width: usize,
        frames: &mut RVec<RDecodedFrame>,
    ) {
        // The interface has no way to change the gain of a channel in a
        // programme without objects.
        if self.objects.is_empty() && !self.warned_of_gains && self.scene.has_gains() {
            self.warned_of_gains = true;
            warning!("the gains of this programme without objects cannot be applied");
        }
        frames.reserve(self.scene.frames());
        for index in 0..self.scene.frames() {
            let range = self.scene.samples(index);
            let metadata = self.metadata(index, start, &range).into_iter().collect();
            let mut pcm = Vec::with_capacity(range.len() * width);
            match samples {
                Some(samples) => {
                    for t in range.clone() {
                        pcm.extend(samples[..width].iter().map(|samples| samples[t]));
                    }
                }
                None => pcm.resize(range.len() * width, 0),
            }
            frames.push(RDecodedFrame {
                sampling_frequency: self.sample_rate,
                sample_count: range.len() as u32,
                channel_count: width as u32,
                pcm: pcm.into(),
                channel_labels: self.labels.iter().copied().collect(),
                metadata,
                drc_gain: 1.0,
                drc_ramp_duration: 0,
                dialogue_level: self.dialogue_level,
                is_new_segment: std::mem::take(&mut self.new_segment),
            });
        }
        self.has_played = true;
    }

    /// What to say of the objects with frame number `index`, which holds the
    /// samples `range` of the unit.
    fn metadata(
        &mut self,
        index: usize,
        start: u64,
        range: &Range<usize>,
    ) -> Option<RMetadataFrame> {
        if self.objects.is_empty() {
            return None;
        }
        let first = start + range.start as u64;
        // For whoever joins in the middle.
        let half_second = u64::from(self.sample_rate / 2).max(1);
        let repeat = first % half_second < range.len() as u64;
        let (events, channel_gains) = self.scene.tell(index, start, repeat)?;
        let (objects, names) = match std::mem::take(&mut self.declare) {
            true => (&self.objects[..], &self.names[..]),
            false => (&[][..], &[][..]),
        };
        Some(RMetadataFrame {
            object_channels: objects.iter().copied().collect(),
            channel_gains,
            name_updates: names.iter().cloned().collect(),
            sample_pos: first,
            ramp_duration: events.iter().map(|event| event.ramp_duration).max().unwrap_or(0),
            events,
        })
    }
}

/// Without any presentation, a player plays every element (6.3).
fn chosen_elements(head: &Head, programme: Option<&Programme>, choice: &Choice) -> Vec<usize> {
    let presentation = programme.and_then(|programme| {
        let chosen = choice.among(programme);
        if chosen.is_none() && *choice != Choice::Default {
            let played = match programme.presentations.is_empty() {
                true => "it has none, so every element",
                false => "the default one",
            };
            warning!("no presentation {choice} in this stream: {played} is played");
        }
        programme.presentations.get(chosen.unwrap_or(0))
    });
    let mut elements: Vec<usize> = match presentation {
        Some(presentation) => presentation.elements.iter().map(|&e| usize::from(e)).collect(),
        None => (0..head.elements()).collect(),
    };
    // A host looks for the fixed channels before the first object only.
    let is_object = |&element: &usize| {
        let element = programme.and_then(|programme| programme.elements.get(element));
        element.is_some_and(|element| element.kind == Kind::Object)
    };
    elements.sort_unstable_by_key(|element| (is_object(element), *element));
    elements
}

fn channel_label(label: u8) -> RChannelLabel {
    use RChannelLabel::*;
    // The codes of 6.2 are those of the interface.
    const LABELS: [RChannelLabel; 30] = [
        L, R, C, LFE, Ls, Rs, Tfl, Tfr, Tsl, Tsr, Tbl, Tbr, Lsc, Rsc, Lb, Rb, Cb, Tc, Lsd, Rsd, Lw,
        Rw, Tfc, LFE2, Unknown, Lh, Rh, Ch, Lhs, Rhs,
    ];
    LABELS.get(usize::from(label)).copied().unwrap_or(Unknown)
}

/// The interface has one pose per label, so none for an unknown one.
fn channel_pose(label: RChannelLabel, [azimuth, elevation]: [i64; 2]) -> Option<RChannelPose> {
    const TURN: i64 = 36_000;
    let reduce = |angle: i64| (angle.rem_euclid(TURN) + TURN / 2) % TURN - TURN / 2;
    let (mut azimuth, mut elevation) = (reduce(azimuth), reduce(elevation));
    if elevation.abs() > TURN / 4 {
        // Over the top, or under: the same direction, seen from behind.
        elevation = elevation.signum() * TURN / 2 - elevation;
        azimuth = reduce(azimuth + TURN / 2);
    }
    (label != RChannelLabel::Unknown).then_some(RChannelPose {
        label,
        azimuth_deg: azimuth as f32 / 100.0,
        elevation_deg: elevation as f32 / 100.0,
    })
}

/// What the format is called, for the user. It has no name yet.
pub fn source_label() -> RString {
    "OPY".into()
}
