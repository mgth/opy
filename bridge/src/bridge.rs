// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright 2026 The OPY format authors

//! What a host calls.

use crate::carrier::{Carrier, Description};
use crate::choice::Choice;
use crate::control::Strength;
use crate::fault::Fault;
use crate::framing::{self, Framer, Item};
use crate::logging::{self, info, warning};
use crate::player::{source_label, Piece, Player};
use crate::stream::Stream;
use abi_stable::std_types::{RSlice, RStr, RString, RVec};
use bridge_api::{
    FormatBridge, RChannelPose, RChannelTag, RCoordinateFormat, RDecodedFrame, RInputTransport,
    RMetadataFrame, RPushResult, RVbapCartesianDefaults, RVbapTableMode,
};
use opy_decoder::Error;
use std::collections::VecDeque;
use std::panic::{catch_unwind, AssertUnwindSafe};

/// The name of the codec, for a host that has it from a container.
pub const INPUT_CODEC: &str = "opy";

/// The environment variable that says what to do with the streams that claim no
/// level, for the hosts that do not have the option `without_level`: `try`, or
/// `refuse`, which is the default (section 10).
pub const WITHOUT_LEVEL: &str = "OPY_WITHOUT_LEVEL";

/// Samples given for one packet, over all channels, after which the rest waits
/// for the next packet: 128 MB. One unit more may come with them. Silence takes
/// a few bytes a second, so a small packet may hold hours of it.
const MAX_GIVEN: usize = 1 << 25;
/// Bytes that may wait so.
const MAX_WAITING: usize = 1 << 26;

/// Slices of a unit, per second, for a host that asks for them.
pub const SLICES_PER_SECOND: u32 = 25;

pub struct Bridge {
    framer: Framer,
    stream: Stream,
    /// Tell every error, even one that is recovered from.
    strict: bool,
    /// The host has not asked yet what the channels are, or has forgotten it.
    undeclared: bool,
    /// It will ask after this packet, for frames that were given already.
    declared: bool,
    /// What this packet leaves in doubt: damage whose end has not come, or added bytes.
    suspect: Option<Fault>,
    /// The last packet gave frames, and lost the header after them.
    untold: bool,
    carrier: Carrier,
    /// The last packet was a burst.
    bursts: bool,
    /// Frames were given since the host has reset.
    given: bool,
    /// A burst of another type has been refused already.
    refused_type: bool,
    /// The host asks for the rest of a unit, with empty packets. It has said so with
    /// one between the header and the first unit. This holds for that header, until a
    /// seek or bursts.
    asks: bool,
    /// The last packet was that one.
    asked: bool,
    /// The frames that it has not asked for yet.
    rest: VecDeque<RDecodedFrame>,
    /// A packet that came before it had asked for all of them. There is never one
    /// together with a rest.
    early: Option<Vec<u8>>,
    /// Where a test wants an internal error.
    #[cfg(test)]
    fails: Option<&'static str>,
}

impl Bridge {
    pub fn new(strict: bool) -> Self {
        let (mut stream, mut carrier) = (Stream::default(), Carrier::default());
        let without_level = std::env::var(WITHOUT_LEVEL).is_ok_and(|value| value == "try");
        stream.try_without_level(without_level);
        carrier.stream().try_without_level(without_level);
        Bridge {
            framer: Framer::default(),
            stream,
            strict,
            undeclared: true,
            declared: false,
            suspect: None,
            untold: false,
            carrier,
            bursts: false,
            given: false,
            refused_type: false,
            asks: false,
            asked: false,
            rest: VecDeque::new(),
            early: None,
            #[cfg(test)]
            fails: None,
        }
    }

    /// A packet, for a host that may take a unit in slices: what it changes live is
    /// then heard after a slice and not after a unit. The frames are the same.
    fn packet(&mut self, data: &[u8], result: &mut RPushResult) {
        // What is held comes first, even if a header came at the end of its packet. In
        // the middle of a block, it only says as before that nothing follows.
        let held = !self.rest.is_empty() || self.early.is_some();
        let after_header = !held && self.stream.is_describing() && self.framer.is_between_blocks();
        let asks = data.is_empty() && after_header;
        let again = std::mem::replace(&mut self.asked, asks) && asks;
        if asks && !again {
            info!("no unit has come yet: the host may ask for them in slices");
            self.ask(true);
            return;
        }
        // The second time, there is no unit to ask for: the stream ends there.
        if again || !(self.asks || held) {
            return self.raw(data, result);
        }
        if !data.is_empty() {
            // A host that goes on too early loses nothing. But what the channels are
            // is asked once for a packet, and changes as soon as a unit is decoded:
            // the rest goes alone, and the new packet waits.
            if !self.rest.is_empty() {
                result.frames.extend(self.rest.drain(..));
                self.early = Some(data.to_vec());
                return;
            }
            if let Some(early) = self.early.take() {
                self.raw(&early, result);
                if !result.frames.is_empty() || !result.error_message.is_empty() {
                    self.early = Some(data.to_vec());
                    return;
                }
            }
            self.raw(data, result);
        } else if self.rest.is_empty() {
            if let Some(early) = self.early.take() {
                self.raw(&early, result);
            }
            // No frames would say that nothing is left. This also says that nothing
            // follows: not after a whole unit, whose next one would be read like the
            // first one after a seek. But a lost header is still to be told.
            let nothing = result.frames.is_empty() && result.error_message.is_empty();
            let more = self.stream.is_waiting() || !self.framer.is_between_blocks();
            if nothing && (more || self.untold) {
                self.raw(data, result);
            }
        }
        self.slice(result);
    }

    fn ask(&mut self, asks: bool) {
        self.asks = asks;
        self.stream.leave_holes(asks);
        self.framer.expect_whole_blocks(asks);
    }

    #[cfg(test)]
    fn fail_at(&mut self, place: &str) {
        let fails = self.fails.take_if(|fails| *fails == place);
        assert!(fails.is_none(), "on purpose");
    }

    /// Keeps the first frames to give, and the rest for later.
    fn slice(&mut self, result: &mut RPushResult) {
        // A host drops the frames that come with an error: all of them or none.
        if !self.asks || !result.error_message.is_empty() {
            return;
        }
        self.rest.extend(result.frames.drain(..));
        #[cfg(test)]
        self.fail_at("cut");
        let mut samples = 0;
        while let Some(frame) = self.rest.pop_front() {
            samples += frame.sample_count;
            let enough = samples >= frame.sampling_frequency / SLICES_PER_SECOND;
            result.frames.push(frame);
            if enough {
                break;
            }
        }
    }

    fn raw(&mut self, data: &[u8], result: &mut RPushResult) {
        let mut left = data;
        if !data.is_empty() {
            self.framer.begin_packet();
        }
        let (mut given, mut counted) = (0, 0);
        self.declared = false;
        let mut too_much = false;
        // For one stream. The memory of those that come after it counts.
        let mut made_room = false;
        // Why a stream stops at a unit of this packet. A host drops the frames that
        // come with an error, so what follows waits for the next packet.
        let mut stops = None;
        if data.is_empty() {
            self.framer.end();
        }
        loop {
            // A host asks once, after the packet, what the channels are, and takes the
            // answer from the first frame of a segment on: one packet begins one
            // programme, after the end of another one if need be.
            while given < MAX_GIVEN
                && stops.is_none()
                && (result.frames.is_empty() || !self.stream.needs_a_packet())
            {
                let had_stopped = self.stream.has_stopped();
                let found = if self.stream.is_waiting() {
                    self.stream.go_on(&mut result.frames)
                } else {
                    let Some(item) = self.framer.next_item() else { break };
                    self.item(item, result)
                };
                if !self.stream.has_header() {
                    self.framer.forget_head();
                }
                match found {
                    Ok(None) => {}
                    Ok(Some(defect)) => self.mention(defect, result),
                    Err(fault) => {
                        if !had_stopped && self.stream.has_stopped() {
                            stops = Some(fault);
                        }
                        self.report(fault, result);
                    }
                }
                let reserved = self.stream.take_reserved();
                given += if made_room { reserved } else { 0 };
                made_room |= reserved > 0;
                for frame in result.frames.iter().skip(counted) {
                    given += cost(frame);
                    self.declared |= self.undeclared || result.did_reset || frame.is_new_segment;
                }
                counted = result.frames.len();
            }
            let stopped = given >= MAX_GIVEN || stops.is_some() || self.stream.needs_a_packet();
            if stopped && self.framer.held() > MAX_WAITING {
                self.restart();
                self.report(Fault::TooMuchAtOnce, result);
                // Bytes thrown away are never told again.
                result.error_message = Fault::TooMuchAtOnce.to_string().into();
                too_much = true;
                break;
            }
            if left.is_empty() {
                break;
            }
            let (piece, after) = left.split_at(left.len().min(self.framer.room()));
            self.framer.push(piece);
            left = after;
            if left.is_empty() {
                self.framer.end_packet();
            }
        }
        if (given >= MAX_GIVEN || stops.is_some()) && self.framer.held() > 0 {
            warning!("the rest of this packet waits for the next one, which may be empty");
        } else if data.is_empty() && !self.stream.is_waiting() {
            // For a host that asks for slices, it only ends a unit, if there is one.
            let of_a_unit = self.asks && !self.stream.is_describing();
            if let Some(missing) = self.stream.end().filter(|_| !of_a_unit) {
                self.mention(missing, result);
            }
            self.stream.is_no_file();
            self.restart();
        }
        // Nothing more may come.
        let suspect = self.suspect.take().filter(|_| self.strict);
        if let (Some(error), true) = (suspect, result.error_message.is_empty()) {
            result.error_message = error.to_string().into();
        }
        // Told after the frames that came before it, even if no more bytes come.
        let untold = std::mem::take(&mut self.untold) && self.stream.has_lost_its_head();
        let uncertain = self.stream.is_uncertain() && self.stream.refusal().is_none();
        if (uncertain || untold) && result.frames.is_empty() {
            let lost = self.stream.refusal().unwrap_or(Error::Damaged(framing::HEAD).into());
            result.error_message = lost.to_string().into();
        }
        self.undeclared = match result.frames.is_empty() {
            true => self.undeclared || result.did_reset,
            false => false,
        };
        let of_the_last = data.is_empty() || self.framer.may_begin_a_file();
        let refusal = stops.or(self.stream.refusal()).filter(|_| !of_the_last);
        // Bytes thrown away are never told again, and if this stream stops here, the
        // packet may be the last: it has to say so.
        let fatal = self.strict || too_much || stops.is_some();
        match conclude(refusal, fatal, result) {
            // What the elements are was in those frames.
            Dropped::Frames => self.stream.frames_were_dropped(),
            Dropped::Error => self.untold = self.stream.has_lost_its_head(),
            Dropped::Nothing => {}
        }
        #[cfg(test)]
        self.fail_at("read");
    }

    /// The payload of a burst: gives the sound of its slot.
    fn burst(&mut self, payload: &[u8], result: &mut RPushResult) {
        if payload.is_empty() {
            // The end of the stream. The sender has let time for the last sound.
            return;
        }
        let mut faults = Vec::new();
        self.carrier.push(payload, &mut result.frames, &mut faults);
        for fault in faults {
            self.mention(fault, result);
        }
        if conclude(self.carrier.refusal(), self.strict, result) == Dropped::Frames {
            self.carrier.frames_were_dropped(&result.frames);
        }
    }

    /// Another stream begins: what was held or in doubt says nothing of it.
    fn turn_to(&mut self, bursts: bool) {
        // First: if what follows fails, this is done again at the next turn.
        self.bursts = bursts;
        if let Some(early) = self.early.take() {
            // It may hold a header, which is not given again. Its sound is late.
            self.raw(&early, &mut no_result());
        }
        self.forget_input();
        if self.given {
            // The host takes one for what follows the other.
            self.stream.resume();
            self.carrier.resume();
        }
    }

    /// After an internal error. The host is not asked to give the header again, so it goes
    /// on asking for slices if it did.
    fn recover(&mut self) {
        self.restart();
        self.stream.discard_player();
        self.carrier.discard_player();
        self.drop_held();
        self.undeclared = true;
    }

    /// Drops what the host has not asked for yet.
    fn drop_held(&mut self) {
        self.rest.clear();
        self.early = None;
        self.asked = false;
    }

    /// Forgets all but the description of what came as bytes: any unit may come.
    fn forget_input(&mut self) {
        // First: what is a piece of a header depends on what the host asked.
        self.restart();
        self.untold = false;
        self.ask(false);
        self.drop_held();
        self.stream.seek();
        if !self.stream.has_header() {
            self.framer.forget_head();
        }
        self.carrier.reset();
    }

    /// What the host is being given, when it comes in bursts.
    fn in_bursts(&self) -> Option<&Description> {
        self.carrier.description().filter(|_| self.bursts)
    }

    /// The player of what comes otherwise.
    fn raw_player(&self) -> Option<&Player> {
        self.stream.player().filter(|_| !self.bursts)
    }

    /// Gives back what is wrong but does not prevent the rest from being played
    /// in its time.
    fn item(&mut self, item: Item, result: &mut RPushResult) -> Result<Option<Fault>, Fault> {
        let a_file = self.stream.is_a_file();
        // What is suspect comes again, once its end is known.
        let a_head = matches!(item, Item::Block(framing::HEAD, ..) | Item::LongHead(_));
        if !a_head && !matches!(item, Item::Start(_) | Item::Suspect(_)) {
            self.stream.is_no_file();
        }
        match item {
            Item::Start(version) => {
                self.stream.begin(version);
                Ok(None)
            }
            Item::Block(framing::HEAD, payload, _) => {
                self.ask(false);
                let head = self.stream.head(self.framer.bytes(payload.clone()));
                self.framer.set_head(head.as_ref().ok().cloned(), payload);
                head.map(|_| None)
            }
            Item::LongHead(head) => {
                self.ask(false);
                Err(self.stream.long_head(&head))
            }
            Item::Block(framing::PROGRAMME, payload, _) => {
                self.stream.programme(self.framer.bytes(payload)).map(|()| None)
            }
            Item::Block(_, payload, size) => {
                let unit = Piece::Unit(self.framer.bytes(payload), size);
                self.stream.unit(
                    unit,
                    self.framer.configuration(),
                    self.declared,
                    &mut result.frames,
                )
            }
            // In the place of its HEAD, whatever its type has become.
            Item::Damage(_) | Item::DamagedUnit(_) if a_file => Err(self.stream.lose_head()),
            Item::DamagedUnit(payload) => {
                let unit = Piece::Damaged(self.framer.bytes(payload));
                self.stream.unit(
                    unit,
                    self.framer.configuration(),
                    self.declared,
                    &mut result.frames,
                )
            }
            Item::Suspect(error) => {
                warning!("{error}");
                self.suspect = Some(error.into());
                Ok(None)
            }
            Item::Added => {
                warning!("{}", Fault::AddedBytes);
                self.suspect = Some(Fault::AddedBytes);
                Ok(None)
            }
            Item::DamagedHead => {
                self.stream.doubt();
                Err(self.stream.refusal().unwrap_or(Error::Damaged(framing::HEAD).into()))
            }
            Item::LostHead => Err(self.stream.lose_head()),
            Item::Defect(error) => Err(self.stream.stop(error.into())),
            Item::Damage(error) => {
                self.stream.damage();
                // Why a stream is refused matters more than what is damaged in it.
                Err(self.stream.refusal().unwrap_or(error.into()))
            }
        }
    }

    /// Forgets the bytes held.
    fn restart(&mut self) {
        if self.framer.reset() {
            self.stream.lose_head();
        }
    }

    fn mention(&mut self, defect: Fault, result: &mut RPushResult) {
        warning!("{defect}");
        if self.strict && result.error_message.is_empty() {
            result.error_message = defect.to_string().into();
        }
    }

    /// The next good unit shows how much was lost. The host hears of nothing: its
    /// time goes on. A stream that cannot be played is an error at every packet.
    fn report(&mut self, fault: Fault, result: &mut RPushResult) {
        warning!("{fault}");
        let recovers = self.stream.is_described();
        if (self.strict || !recovers) && result.error_message.is_empty() {
            result.error_message = fault.to_string().into();
        }
    }
}

/// Says why a stream cannot be played, if it cannot. `fatal`: an error matters more
/// than the frames. Gives back what the host will not have.
fn conclude(refusal: Option<Fault>, fatal: bool, result: &mut RPushResult) -> Dropped {
    if let Some(refusal) = refusal.filter(|_| result.error_message.is_empty()) {
        result.error_message = refusal.to_string().into();
    }
    // A host drops the frames that come with an error. They are worth more
    // than damage before them or after them, or than another stream: that will
    // be told again if it lasts.
    if result.frames.is_empty() || result.error_message.is_empty() {
        return Dropped::Nothing;
    }
    if fatal {
        return Dropped::Frames;
    }
    result.error_message = RString::new();
    Dropped::Error
}

#[derive(PartialEq)]
enum Dropped {
    Nothing,
    /// With what they say.
    Frames,
    Error,
}

/// What a frame takes, counted in samples.
pub fn cost(frame: &RDecodedFrame) -> usize {
    fn list<T>(list: &[T]) -> usize {
        size_of_val(list)
    }
    let metadata = |metadata: &RMetadataFrame| {
        let names = metadata.name_updates.iter().map(|update| update.name.len());
        size_of::<RMetadataFrame>()
            + list(&metadata.events)
            + list(&metadata.object_channels)
            + list(&metadata.channel_gains)
            + list(&metadata.name_updates)
            + names.sum::<usize>()
    };
    let others = size_of::<RDecodedFrame>()
        + list(&frame.channel_labels)
        + frame.metadata.iter().map(metadata).sum::<usize>();
    frame.pcm.len() + others / size_of::<i32>()
}

fn no_result() -> RPushResult {
    RPushResult { frames: RVec::new(), error_message: RString::new(), did_reset: false }
}

impl FormatBridge for Bridge {
    fn push_packet(
        &mut self,
        data: RSlice<'_, u8>,
        transport: RInputTransport,
        data_type: u8,
    ) -> RPushResult {
        let mut result = no_result();
        let bursts = transport == RInputTransport::Iec61937;
        if bursts && data_type != opy_carrier::DATA_TYPE {
            // Not an error: the bursts of another stream come here too when
            // this bridge is the only one.
            if !std::mem::replace(&mut self.refused_type, true) {
                warning!("IEC 61937 bursts of type {data_type:#x} are not supported");
            }
            if self.strict {
                result.error_message = "IEC 61937 bursts of this type are not supported".into();
            }
            return result;
        }
        let turns = self.bursts != bursts;
        if turns && data.is_empty() {
            // The end of what is over already.
            return result;
        }
        let played = catch_unwind(AssertUnwindSafe(|| {
            let mut result = no_result();
            if turns {
                self.turn_to(bursts);
            }
            match bursts {
                true => self.burst(data.as_slice(), &mut result),
                false => self.packet(data.as_slice(), &mut result),
            }
            result
        }));
        let played = played.unwrap_or_else(|_| {
            warning!("internal error: the decoder starts again");
            self.recover();
            result.did_reset = true;
            if self.strict {
                result.error_message = "internal error".into();
            }
            result
        });
        self.given |= !played.frames.is_empty();
        played
    }

    fn reset(&mut self) {
        self.forget_input();
        self.undeclared = true;
        self.given = false;
    }

    fn is_ready(&self) -> bool {
        self.in_bursts().is_some() || self.raw_player().is_some_and(Player::has_played)
    }

    fn has_objects(&self) -> bool {
        self.in_bursts().is_some_and(|description| description.has_objects)
            || self.raw_player().is_some_and(Player::has_objects)
    }

    /// - `presentation`: the number of a presentation, from 0, or a language, or
    ///   `best` for the first one, which is the default one (6.3). Without any
    ///   presentation, every element is played.
    /// - `without_level`: `try` the streams that claim no level, or `refuse` them,
    ///   which is the default unless [`WITHOUT_LEVEL`] says otherwise.
    /// - `input_codec`: [`INPUT_CODEC`], `auto` or nothing.
    /// - `log_level`.
    fn configure(&mut self, key: RStr<'_>, value: RStr<'_>) -> bool {
        let value = value.as_str();
        match key.as_str() {
            "presentation" => {
                let Some(choice) = Choice::parse(value) else { return false };
                self.carrier.stream().choose_presentation(choice.clone());
                self.stream.choose_presentation(choice);
                true
            }
            "without_level" => {
                let known = matches!(value, "try" | "refuse");
                if known {
                    self.stream.try_without_level(value == "try");
                    self.carrier.stream().try_without_level(value == "try");
                }
                known
            }
            "input_codec" => matches!(value, INPUT_CODEC | "auto" | ""),
            "log_level" => logging::set_level(value),
            other => {
                info!("unknown configuration key {other:?}");
                false
            }
        }
    }

    /// The hosts want the same answer from all their bridges, for ever, while a
    /// stream may have grids of both kinds. The polar ones are converted.
    fn coordinate_format(&self) -> RCoordinateFormat {
        RCoordinateFormat::Cartesian
    }

    fn vbap_cartesian_defaults(&self) -> RVbapCartesianDefaults {
        // Positions go as far down as up.
        let above = RVbapCartesianDefaults::BALANCED;
        RVbapCartesianDefaults { z_neg_size: above.z_size, allow_negative_z: true, ..above }
    }

    fn preferred_vbap_table_mode(&self) -> RVbapTableMode {
        RVbapTableMode::Cartesian
    }

    fn supported_drc_modes(&self) -> RVec<RString> {
        Strength::NAMES.iter().map(|(name, _)| RString::from(*name)).collect()
    }

    fn set_drc_mode(&mut self, mode: RStr<'_>) -> bool {
        let known = Strength::NAMES.iter().find(|(name, _)| *name == mode.as_str());
        if let Some(&(_, strength)) = known {
            self.stream.control(strength);
            self.carrier.stream().control(strength);
        }
        known.is_some()
    }

    fn fixed_channel_poses(&self) -> RVec<RChannelPose> {
        let poses = self.in_bursts().map(|description| description.poses.clone());
        poses.or(self.raw_player().map(Player::poses)).unwrap_or_default()
    }

    fn source_label(&self) -> RString {
        if self.is_ready() {
            source_label()
        } else {
            RString::new()
        }
    }

    fn channel_tags(&self) -> RVec<RChannelTag> {
        let tags = self.in_bursts().map(|description| description.tags.clone());
        tags.or(self.raw_player().map(Player::tags)).unwrap_or_default()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn give(bridge: &mut Bridge, data: &[u8]) -> RPushResult {
        bridge.push_packet(data.into(), RInputTransport::Raw, 0)
    }

    /// The samples of a unit, and how many times the host has to ask for them.
    fn play(bridge: &mut Bridge, unit: &[u8]) -> (Vec<i32>, usize) {
        let (mut samples, mut slices, mut data) = (Vec::new(), 0, unit);
        loop {
            let result = give(bridge, data);
            assert!(!result.did_reset && result.error_message.is_empty());
            if result.frames.is_empty() {
                return (samples, slices);
            }
            samples.extend(result.frames.iter().flat_map(|frame| frame.pcm.iter().copied()));
            slices += 1;
            data = &[];
        }
    }

    /// After an internal error, wherever it comes, nothing held is left, and the units
    /// come as before. A host that asks for slices goes on: it was not told to give the
    /// header again.
    #[test]
    fn an_internal_error_changes_nothing_for_the_next_units() {
        let path = concat!(env!("CARGO_MANIFEST_DIR"), "/../vectors/v1/plain.opy");
        let file = std::fs::read(path).unwrap();
        let mut cuts = vec![4];
        while let Some((code, length, start)) =
            framing::block_header(&file[*cuts.last().unwrap()..]).unwrap()
        {
            let check = if code == framing::UNIT { 4 } else { 2 };
            cuts.push(cuts.last().unwrap() + start + length as usize + check);
        }
        let first = cuts.iter().position(|&cut| file[cut] == framing::UNIT as u8).unwrap();
        let header = &file[..cuts[first]];
        let units: Vec<_> = cuts[first..].windows(2).map(|cut| &file[cut[0]..cut[1]]).collect();
        let mut other = Bridge::new(false);
        give(&mut other, header);
        let expected: Vec<_> = units.iter().map(|unit| play(&mut other, unit).0).collect();

        for asks in [false, true] {
            for case in ["a unit", "its slices", "one that waits", "one that waits, at a burst"] {
                let mut bridge = Bridge::new(false);
                give(&mut bridge, header);
                if asks {
                    give(&mut bridge, &[]);
                }
                let mut next = 2;
                let result = match case {
                    "a unit" => {
                        play(&mut bridge, units[0]);
                        bridge.fails = Some("read");
                        give(&mut bridge, units[1])
                    }
                    _ if !asks => continue,
                    "its slices" => {
                        play(&mut bridge, units[0]);
                        bridge.fails = Some("cut");
                        give(&mut bridge, units[1])
                    }
                    _ => {
                        give(&mut bridge, units[0]);
                        give(&mut bridge, units[1]);
                        assert!(bridge.early.is_some());
                        bridge.fails = Some("read");
                        if case == "one that waits" {
                            give(&mut bridge, &[])
                        } else {
                            // The next bytes begin another stream: the request is over.
                            next = 0;
                            let (raw, kind) = (RInputTransport::Iec61937, opy_carrier::DATA_TYPE);
                            bridge.push_packet([0; 8][..].into(), raw, kind)
                        }
                    }
                };
                assert!(result.did_reset && result.frames.is_empty(), "{case}");
                assert!(bridge.fails.is_none() && !bridge.asked, "{case}");
                assert!(bridge.rest.is_empty() && bridge.early.is_none(), "{case}");
                for n in next..units.len() - 1 {
                    let (samples, slices) = play(&mut bridge, units[n]);
                    assert!(samples == expected[n], "{case}, unit {n}");
                    assert_eq!(slices, if asks && next > 0 { 4 } else { 1 }, "{case}, unit {n}");
                }
            }
        }
    }
}
