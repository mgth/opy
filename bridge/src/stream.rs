// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright 2026 The OPY format authors

//! The payloads of a stream, whatever carried them: HEAD, PROGRAMME, then
//! units, from any one of them.

use crate::choice::Choice;
use crate::control::Strength;
use crate::fault::Fault;
use crate::framing::{fits, longest_unit, HeadStart};
use crate::logging::{info, warning};
use crate::player::{Piece, Place, Player};
use abi_stable::std_types::RVec;
use bridge_api::RDecodedFrame;
use opy_decoder::{Error, Head, LevelCheck, Limit, Limits, UnitFields, VERSION};

/// Samples held for one unit over all elements: 64 MB, and as many again in
/// the frames given to the host. 255 elements at 48 kHz in units of one second
/// fit, or 128 at 96 kHz.
const MAX_UNIT_SAMPLES: usize = 1 << 24;

/// The description of a stream, as written.
#[derive(Default, Clone, PartialEq, Eq)]
struct Description {
    /// `None` if none came: a refused one may be empty.
    head: Option<Vec<u8>>,
    /// It came at the start of a file. In a container, the length that HEAD states
    /// is only that of the file it came from.
    in_a_file: bool,
    /// The version that its signature says, if it is not ours: HEAD may say another one.
    other_version: Option<u8>,
    programme: Option<Vec<u8>>,
}

impl Description {
    fn head(&self) -> Result<Head, Fault> {
        if let Some(version) = self.other_version {
            return Err(Error::UnsupportedVersion(version).into());
        }
        let mut head = Head::parse(self.head.as_deref().ok_or(Fault::NoHeader)?)?;
        if !self.in_a_file {
            head.total = 0;
        }
        Ok(head)
    }
}

#[derive(Default)]
pub struct Stream {
    /// The presentation asked for.
    presentation: Choice,
    /// What was received last, and what `player` was made from.
    received: Description,
    played: Description,
    /// Try the streams that claim no level (section 10).
    without_level: bool,
    strength: Strength,
    /// A file begins: HEAD comes next.
    a_file: bool,
    /// `received` has not been compared with `played` yet.
    unread: bool,
    player: Option<Player>,
    /// How many players there have been.
    players: usize,
    /// Something else than frames of this player was given, and none since that begins a
    /// segment.
    had_played: bool,
    /// The player has given frames since the host has reset.
    given: bool,
    /// Why the stream described by `received` cannot be played.
    refusal: Option<Fault>,
    /// A defect under right checks: nothing more is played, until a header or a
    /// seek (section 11).
    stop: Option<Fault>,
    /// A header has come, and since then neither a unit nor a seek.
    describing: bool,
    /// The host has reset, and neither a header nor PROGRAMME nor a unit has come since then:
    /// it may have gone back to the PROGRAMME.
    sought: bool,
    /// Something was damaged then, which may have been the description of the
    /// programme.
    doubtful: bool,
    /// What may have been a new HEAD was damaged. A right unit that goes on from the
    /// last one says that it was not: the checks of units depend on their HEAD.
    uncertain: bool,
    /// Why the programme cannot be played as it was asked for.
    unplayable: Option<Fault>,
    /// The end was told of, or there is nothing to tell.
    ended: bool,
    /// The samples that new players have made room for. A few bytes are enough to make
    /// one.
    reserved: usize,
    /// A unit that came too early.
    waiting: Option<Waiting>,
    /// The host puts each unit at its time: holes are not filled.
    leaves_holes: bool,
}

/// Why nothing is played after a damaged HEAD.
const LOST_HEAD: Fault = Fault::Stream(Error::Damaged(crate::framing::HEAD));

/// What must come before a unit.
enum Before {
    /// The silence of a hole, up to this sample.
    Silence { end: u64 },
    /// Another packet: this one has given frames of another programme. The size
    /// of the blocks that describe the stream.
    Packet { configuration: usize },
}

struct Waiting {
    what: Before,
    payload: Vec<u8>,
    /// The size of its block, or `None` if it is damaged.
    size: Option<usize>,
}

impl Stream {
    /// For the streams that start later: a [`Choice`], or a number.
    pub fn choose_presentation(&mut self, presentation: impl Into<Choice>) {
        self.presentation = presentation.into();
        self.played = Description::default();
        self.unread = true;
        self.unplayable = None;
    }

    /// Which dynamic range control to apply.
    pub fn control(&mut self, strength: Strength) {
        self.strength = strength;
        if let Some(player) = &mut self.player {
            player.control(strength);
        }
    }

    /// Whether to try the streams that claim no level, which may stop on the way.
    pub fn try_without_level(&mut self, without_level: bool) {
        self.without_level = without_level;
    }

    pub fn player(&self) -> Option<&Player> {
        self.player.as_ref()
    }

    /// How many players there have been: whether it is still the same one.
    pub fn players(&self) -> usize {
        self.players
    }

    /// Whether a header came that this bridge can play. What is damaged then
    /// does not prevent the next units from being played.
    pub fn is_described(&self) -> bool {
        self.has_header() && self.refusal().is_none() && !self.uncertain
    }

    /// Whether there is one at all.
    pub fn has_header(&self) -> bool {
        self.received.head.is_some()
    }

    /// What may have been a new HEAD is damaged, and nothing has told yet that it was
    /// not. A stream that is refused stays so: whichever it is, nothing plays.
    pub fn doubt(&mut self) {
        self.damage();
        match self.has_header() {
            true => self.uncertain = self.refusal.is_none(),
            false => drop(self.lose_head()),
        }
    }

    /// Something else than a HEAD came after `OPY1`: a later one is not that of a file.
    pub fn is_no_file(&mut self) {
        self.a_file = false;
    }

    /// Whether `OPY1` came, and nothing else since: the next block is a HEAD.
    pub fn is_a_file(&self) -> bool {
        self.a_file
    }

    /// The samples that new players have made room for since the last call.
    pub fn take_reserved(&mut self) -> usize {
        std::mem::take(&mut self.reserved)
    }

    pub fn is_uncertain(&self) -> bool {
        self.uncertain
    }

    /// It was a new one: nothing is played before a good one.
    pub fn lose_head(&mut self) -> Fault {
        self.forget();
        *self.refusal.insert(LOST_HEAD)
    }

    /// Whether a header came that this bridge can play, and since then neither a
    /// unit, even one that waits, nor damage that may have been one, nor a seek.
    pub fn is_describing(&self) -> bool {
        self.describing && !self.is_waiting() && !self.doubtful && self.is_described()
    }

    /// Whether from now on, the host puts each unit at its time, and is silent in between.
    pub fn leave_holes(&mut self, leaves: bool) {
        self.leaves_holes = leaves;
    }

    /// Something was damaged, and nothing of it can be used.
    pub fn damage(&mut self) {
        self.doubtful |= self.describing;
    }

    /// Another file begins: the header of the last one no longer holds.
    pub fn begin(&mut self, version: u8) {
        self.forget();
        self.a_file = true;
        self.received.other_version = Some(version).filter(|&version| version != VERSION);
    }

    /// The header no longer holds: nothing is played before the next one.
    pub fn forget(&mut self) {
        self.a_file = false;
        self.received = Description::default();
        self.refusal = None;
        self.unplayable = None;
        self.uncertain = false;
        self.ended = true;
        self.stop = None;
        self.describing = false;
        self.doubtful = false;
        self.unread = true;
    }

    /// Why the current stream cannot be played at all, if it cannot.
    pub fn refusal(&self) -> Option<Fault> {
        self.refusal.or(self.unplayable).or(self.stop)
    }

    /// Whether it began to play, or could have, and will not go on.
    pub fn has_stopped(&self) -> bool {
        self.stop.is_some()
    }

    /// Whether a HEAD that is damaged, or missing, is why nothing is played.
    pub fn has_lost_its_head(&self) -> bool {
        [Some(LOST_HEAD), Some(Fault::NoHeader)].contains(&self.refusal)
    }

    /// A defect that is no damage. Gives back why nothing is played from now on.
    pub fn stop(&mut self, defect: Fault) -> Fault {
        self.stop.get_or_insert(defect);
        self.refusal().unwrap_or(defect)
    }

    /// The payload of a HEAD: the start of a stream, or the same again.
    pub fn head(&mut self, payload: &[u8]) -> Result<Head, Fault> {
        self.unread = true;
        self.received.programme = None;
        self.stop = None;
        self.unplayable = None;
        self.uncertain = false;
        self.sought = false;
        self.ended = false;
        self.received.in_a_file = std::mem::take(&mut self.a_file);
        if !self.received.in_a_file {
            self.received.other_version = None;
        }
        let head = self.received.head.get_or_insert_default();
        head.clear();
        head.extend_from_slice(payload);
        let head = self.received.head().and_then(|head| {
            if head.level == 0 && !self.without_level {
                return Err(Fault::NoLevel);
            }
            if head.elements() * longest_unit(&head) > MAX_UNIT_SAMPLES {
                return Err(Error::LimitExceeded(Limit::UnitSamples).into());
            }
            Ok(head)
        });
        self.refusal = head.as_ref().err().copied();
        self.describing = head.is_ok();
        self.doubtful = false;
        if head.as_ref().is_ok_and(|head| head.level == 0) {
            warning!("the stream claims no level: it may stop on the way");
        }
        head
    }

    /// A HEAD that is too long to be read, and starts with this: the start of a stream that
    /// cannot be played. Gives back why.
    pub fn long_head(&mut self, start: &HeadStart) -> Fault {
        // Its version matters more, and then a tool that was left out (3).
        let reasons =
            |error| matches!(error, Error::UnsupportedVersion(_) | Error::CrossPredictionLeftOut);
        let fault = match self.head(start) {
            Err(Fault::Stream(error)) if reasons(error) => Fault::Stream(error),
            _ => Fault::LongHead,
        };
        self.describing = false;
        *self.refusal.insert(fault)
    }

    /// The payload of a PROGRAMME, after that of the HEAD.
    pub fn programme(&mut self, payload: &[u8]) -> Result<(), Fault> {
        // Without a HEAD it is of no use, and why nothing plays stays the same.
        if !self.has_header() {
            return Err(*self.refusal.get_or_insert(Fault::NoHeader));
        }
        if std::mem::take(&mut self.sought) && self.received.programme.as_deref() == Some(payload) {
            return Ok(());
        }
        if !self.unread || self.received.programme.is_some() {
            if self.uncertain {
                return Err(self.lose_head());
            }
            return Err(self.stop(Error::MisplacedBlock(crate::framing::PROGRAMME).into()));
        }
        self.check_configuration(payload.len())?;
        self.received.programme = Some(payload.to_vec());
        Ok(())
    }

    /// Makes the player before the first unit comes, once the description is
    /// whole. The unit then says whether it follows the last one played.
    pub fn prepare(&mut self, configuration: usize) -> Result<(), Fault> {
        if let Some(refusal) = self.refusal() {
            return Err(refusal);
        }
        if self.unread {
            self.check_configuration(configuration)?;
            self.unread = false;
            self.start(configuration).inspect_err(|&fault| self.unplayable = Some(fault))?;
        }
        Ok(())
    }

    /// The bound of the level comes before any reading of it.
    fn check_configuration(&mut self, size: usize) -> Result<(), Fault> {
        let checked = self.received.head().and_then(|head| {
            LevelCheck::new(&head).configuration(size)?;
            Ok(())
        });
        checked.inspect_err(|&fault| self.refusal = Some(fault))
    }

    /// Takes a unit. If samples are missing before it, it waits: see
    /// [`Stream::go_on`]. Its frames are added to `frames`, all or none. Gives
    /// back what is lost. `configuration`: the size of the blocks that describe
    /// the stream. `declared`: once the packet has been given, the host asks what
    /// the channels are, for frames that `frames` has already.
    pub fn unit(
        &mut self,
        piece: Piece,
        configuration: usize,
        declared: bool,
        frames: &mut RVec<RDecodedFrame>,
    ) -> Result<Option<Fault>, Fault> {
        if let Some(refusal) = self.refusal() {
            return Err(refusal);
        }
        if !self.has_header() {
            return Err(Fault::NoHeader);
        }
        let describing = std::mem::take(&mut self.describing);
        self.sought = false;
        if self.doubtful && self.received.programme.is_none() {
            self.refusal = Some(Fault::NoDescription);
            return Err(Fault::NoDescription);
        }
        let (payload, size) = match piece {
            Piece::Unit(payload, size) => (payload, Some(size)),
            Piece::Damaged(payload) => (payload, None),
        };
        if self.unread {
            self.check_configuration(configuration)?;
        }
        if self.unread && declared && self.changes() && !self.declares_the_same() {
            warning!("another programme waits for the next packet");
            // All of this comes again.
            self.describing = describing;
            let what = Before::Packet { configuration };
            self.waiting = Some(Waiting { what, payload: payload.to_vec(), size });
            return Ok(None);
        }
        let first = std::mem::take(&mut self.unread);
        if first {
            self.start(configuration).inspect_err(|&fault| self.unplayable = Some(fault))?;
        }
        let player = self.player.as_mut().ok_or(Fault::NoHeader)?;
        // Wrong fields under a right check, or beyond what HEAD allows.
        let head = player.head();
        let fields =
            UnitFields::parse(payload, head).and_then(|fields| match fits(head, &fields) {
                true => Ok(fields),
                false => Err(Error::InvalidUnitCount(fields.count as u64)),
            });
        let fields = match fields {
            Ok(fields) => fields,
            Err(error) if size.is_some() => return Err(self.stop(error.into())),
            Err(_) => return Err(Error::Damaged(crate::framing::UNIT).into()),
        };
        let start = fields.start;
        let place = player.place(&fields);
        if self.uncertain {
            let goes_on = match place {
                // It begins another one.
                _ if fields.index == 0 => false,
                Place::Next | Place::After(_) | Place::Elsewhere(None) => true,
                Place::Elsewhere(Some(expected)) => start > expected,
                Place::Impossible => false,
            };
            match (goes_on || describing, size.is_some()) {
                (true, whole) => self.uncertain = !whole,
                (false, true) => return Err(self.lose_head()),
                (false, false) => return Err(Error::Damaged(crate::framing::UNIT).into()),
            }
        }
        match place {
            Place::Next => self.play(piece, frames),
            // After a header, any unit may come.
            Place::Impossible if first => {
                player.start_again(true);
                self.play(piece, frames)
            }
            // Its right check says that nothing is damaged.
            Place::Impossible if size.is_some() => {
                Err(self.stop(Error::InvalidUnitIndex(fields.index).into()))
            }
            Place::Impossible => Err(Error::Damaged(crate::framing::UNIT).into()),
            Place::After(count) => {
                if let Err(fault) = player.check_level(&fields, size.unwrap_or(0)) {
                    return Err(self.stop(fault));
                }
                self.waiting = Some(Waiting {
                    what: Before::Silence { end: start },
                    payload: payload.to_vec(),
                    size,
                });
                Ok(Some(Fault::Missing { start: start - count, count }))
            }
            Place::Elsewhere(expected) => {
                player.start_again(expected.is_some());
                let found = self.play(piece, frames)?;
                let expected = expected.filter(|_| !first);
                Ok(found.or(expected.map(|expected| Fault::Elsewhere { expected, found: start })))
            }
        }
    }

    /// Whether a unit waits.
    pub fn is_waiting(&self) -> bool {
        self.waiting.is_some()
    }

    /// Whether it waits for a packet that has given no frames.
    pub fn needs_a_packet(&self) -> bool {
        matches!(&self.waiting, Some(Waiting { what: Before::Packet { .. }, .. }))
    }

    /// Plays the unit that waits, or a part of the silence before it.
    pub fn go_on(&mut self, frames: &mut RVec<RDecodedFrame>) -> Result<Option<Fault>, Fault> {
        let Some(waiting) = self.waiting.take() else { return Ok(None) };
        if let (Before::Silence { end }, Some(player)) = (&waiting.what, &mut self.player) {
            if self.leaves_holes {
                player.leave_hole(*end);
            } else if player.be_silent(*end, frames)? {
                self.waiting = Some(waiting);
                return Ok(None);
            }
        }
        let payload = &waiting.payload[..];
        let piece = match waiting.size {
            Some(size) => Piece::Unit(payload, size),
            None => Piece::Damaged(payload),
        };
        match waiting.what {
            Before::Silence { .. } => self.play(piece, frames),
            Before::Packet { configuration } => self.unit(piece, configuration, false, frames),
        }
    }

    fn play(
        &mut self,
        piece: Piece,
        frames: &mut RVec<RDecodedFrame>,
    ) -> Result<Option<Fault>, Fault> {
        let player = self.player.as_mut().ok_or(Fault::NoHeader)?;
        let found = player.play(piece, frames).inspect_err(|&fault| self.stop = Some(fault))?;
        self.had_played = false;
        self.given = true;
        self.ended = false;
        Ok(found)
    }

    /// Whether the stream received is not the one that `player` plays.
    fn changes(&self) -> bool {
        let Some(player) = &self.player else { return true };
        // The total may hold no longer, or only now: it only changes the player if it is
        // shorter than a unit.
        let longest = self.received.head().as_ref().map(longest_unit).ok();
        self.received.head != self.played.head
            || self.received.programme != self.played.programme
            || longest != Some(longest_unit(player.head()))
    }

    /// Whether the host would hear the same of the stream received as of the one
    /// that `player` plays. So it is if there is nothing to hear.
    fn declares_the_same(&self) -> bool {
        // Hosts see by the frames whether there are objects.
        let (Some(player), Ok(head)) = (&self.player, self.received.head()) else {
            return self.received.head().is_err();
        };
        let programme = self.received.programme.as_deref();
        player.declares(&head, programme, &self.presentation).unwrap_or(true)
    }

    fn new_player(&self) -> Result<Player, Fault> {
        let programme = self.received.programme.as_deref();
        let limits = Limits { without_level: self.without_level, ..Limits::default() };
        Player::new(self.received.head()?, programme, &self.presentation, &limits)
    }

    /// After a HEAD: goes on with the same player if nothing has changed. Its
    /// units say whether they follow the one before.
    fn start(&mut self, configuration: usize) -> Result<(), Fault> {
        // The SOURCE blocks may be others.
        // Without a PROGRAMME, those blocks are SOURCE, which needs one (section 6).
        if configuration > 0 && self.received.programme.is_none() {
            return Err(Error::MissingProgramme.into());
        }
        if !self.changes() {
            let total = self.received.head()?.total;
            if let Some(player) = &mut self.player {
                player.set_total(total);
                // The same description, but `OPY1` says that it is another file.
                if self.received.in_a_file {
                    player.forget_motion();
                }
            }
            self.played.in_a_file = self.received.in_a_file;
            return Ok(());
        }
        // If this fails, the last player still says what its frames were.
        let mut player = self.new_player()?;
        self.reserved += player.head().elements() * longest_unit(player.head());
        self.had_played |= std::mem::take(&mut self.given);
        info!("{}", player.summary());
        if self.received.programme.is_none() {
            warning!("the stream does not say what its elements are");
        }
        player.control(self.strength);
        player.start_again(self.had_played);
        self.player = Some(player);
        self.players += 1;
        self.played = self.received.clone();
        Ok(())
    }

    /// The stream ends here. What is missing, once: samples that a file announces, or
    /// any unit at all.
    pub fn end(&mut self) -> Option<Fault> {
        if std::mem::replace(&mut self.ended, true) || !self.is_described() {
            return None;
        }
        if self.describing {
            return Some(Error::Truncated.into());
        }
        let player = self.player.as_ref()?;
        let (start, total) = (player.position()?, player.head().total);
        let count = total.checked_sub(start).filter(|&count| count > 0)?;
        Some(Fault::Missing { start, count })
    }

    /// Units are missing before this one, and the caller makes their silence. The
    /// level must have had room for them (section 11).
    pub fn pass_over_a_hole(&mut self, payload: &[u8], size: usize) -> Result<(), Fault> {
        let Some(player) = &self.player else {
            self.seek();
            return Ok(());
        };
        let fields = UnitFields::parse(payload, player.head())?;
        if let Err(fault) = player.check_level(&fields, size) {
            return Err(self.stop(fault));
        }
        self.seek();
        if let Some(player) = &mut self.player {
            player.seek_over_a_hole(&fields);
        }
        Ok(())
    }

    /// The host has reset: any unit may come.
    pub fn seek(&mut self) {
        if self.uncertain {
            self.lose_head();
        }
        self.a_file = false;
        self.stop = None;
        self.describing = false;
        self.sought = true;
        self.ended = true;
        (self.had_played, self.given) = (false, false);
        self.waiting = None;
        if let Some(player) = &mut self.player {
            player.seek();
        }
    }

    /// The host has dropped the last frames, and what they said.
    pub fn frames_were_dropped(&mut self) {
        if let Some(player) = &mut self.player {
            player.tell_again(true);
        }
    }

    /// The host has been given something else meanwhile.
    pub fn resume(&mut self) {
        self.had_played = true;
        self.frames_were_dropped();
    }

    /// Makes the player anew at the next unit.
    pub fn discard_player(&mut self) {
        (self.player, self.given) = (None, false);
        self.waiting = None;
        self.unread = true;
    }
}
