// SPDX-License-Identifier: Apache-2.0
// Copyright 2026 The OPY format authors

//! Section 11: a player that goes on after damage. [`Reader`](crate::Reader)
//! never does.

use crate::blocks::{Block, BlockType, Blocks, Fields, RawBlock, UNIT};
use crate::digest::Digest;
use crate::head::{after_signature, Elements, MAX_ELEMENTS};
use crate::unit::UnitFields;
use crate::{Curves, Error, Head, LevelCheck, Motion, Presentation, Programme, Unit};

/// Reads a file that may be damaged. The pieces follow each other in time
/// without a hole: what is lost has its place.
///
/// ```no_run
/// # fn main() -> Result<(), opy_decoder::Error> {
/// # let file: Vec<u8> = Vec::new();
/// use opy_decoder::{Decoder, Limits, Piece, Recovery};
///
/// let mut recovery = Recovery::open(&file)?;
/// let mut decoder = Decoder::new(recovery.head(), &Limits::default())?;
/// while let Some(piece) = recovery.next_piece()? {
///     let decoded = match &piece {
///         Piece::Unit(unit) => decoder.decode(unit)?,
///         Piece::Damaged(unit) => decoder.decode_damaged(unit)?,
///         Piece::Missing { count, .. } => {
///             // `count` samples of silence
///             continue;
///         }
///     };
///     // ...
/// }
/// # Ok(())
/// # }
/// ```
#[derive(Debug, Clone)]
pub struct Recovery<'a> {
    head: Head,
    programme: Option<&'a [u8]>,
    /// Some block before the first unit was damaged.
    configuration_damaged: bool,
    /// Some bytes were there that are no trace of a PROGRAMME, unless a unit needs one.
    added: bool,
    /// The first unit has not come: a PROGRAMME still may.
    describing: bool,
    rest: &'a [u8],
    /// Where the next piece starts.
    position: u64,
    /// The `index` after that of the last unit found, and where that unit ended.
    known: (u64, u64),
    level: LevelCheck,
    /// Bytes of PROGRAMME and of the SOURCE blocks before the first unit.
    configuration: usize,
    damaged: bool,
}

/// A part of a stream.
#[derive(Debug, Clone, Copy)]
pub enum Piece<'a> {
    /// A unit without damage.
    Unit(Unit<'a>),
    /// A unit of which a part can be used.
    Damaged(DamagedUnit<'a>),
    /// Nothing can be used: every element is silent, and its motion is lost.
    Missing {
        /// Position in the stream of the first sample.
        start: u64,
        /// Samples; there may be several units of them.
        count: u64,
    },
}

/// What a damaged file holds at some place.
enum Found<'a> {
    Block(Block<'a>),
    /// Damage, up to `next`.
    Damage {
        /// The fields of a unit, and what may be its blocks.
        unit: Option<(UnitFields, &'a [u8])>,
        next: &'a [u8],
    },
}

impl<'a> Recovery<'a> {
    /// Reads the start of a file, up to the first unit. HEAD must be there.
    pub fn open(file: &'a [u8]) -> Result<Self, Error> {
        let mut blocks = Blocks::new(after_signature(file)?);
        let head = match blocks.next_block()? {
            Some(block) if block.kind == BlockType::Head => Head::parse(block.payload)?,
            Some(block) => return Err(Error::MisplacedBlock(block.code)),
            None => return Err(Error::Truncated),
        };
        let level = LevelCheck::from_the_start(&head);
        let mut recovery = Recovery {
            head,
            programme: None,
            configuration_damaged: false,
            added: false,
            describing: true,
            rest: blocks.rest(),
            position: 0,
            known: (0, 0),
            level,
            configuration: 0,
            damaged: false,
        };
        let mut source = false;
        while !recovery.rest.is_empty() {
            match recovery.look()? {
                Found::Block(block) => {
                    match block.kind {
                        BlockType::Unit => {
                            let needs = |unit: Unit| unit.needs_programme;
                            recovery.configuration_damaged |= recovery.added
                                && recovery.programme.is_none()
                                && Unit::parse(block.payload, &recovery.head).is_ok_and(needs);
                            break;
                        }
                        BlockType::Programme if recovery.programme.is_none() => {
                            recovery.programme = Some(block.payload);
                        }
                        BlockType::Source => source = true,
                        BlockType::Skipped => {}
                        _ => return Err(Error::MisplacedBlock(block.code)),
                    }
                    if block.kind != BlockType::Skipped {
                        recovery.configuration += block.size;
                        recovery.level.configuration(recovery.configuration)?;
                    }
                    recovery.rest = &recovery.rest[block.size..];
                }
                Found::Damage { unit: Some(_), .. } => break,
                Found::Damage { unit: None, next } => {
                    let passed = &recovery.rest[..recovery.rest.len() - next.len()];
                    // Bytes that make one type with that of the first unit are no trace
                    // of a PROGRAMME.
                    let added = passed.len() <= 8
                        && passed.iter().all(|&byte| byte >= 0x80)
                        && recovery.starts_a_unit(next);
                    recovery.added |= added;
                    recovery.configuration_damaged |= !added;
                    recovery.damaged = true;
                    recovery.rest = next;
                }
            }
        }
        recovery.describing = false;
        if source && recovery.programme.is_none() && !recovery.configuration_damaged {
            return Err(Error::MissingProgramme);
        }
        Ok(recovery)
    }

    /// The header of the file.
    pub fn head(&self) -> &Head {
        &self.head
    }

    /// Goes by the level of this presentation, like
    /// [`Reader::go_by`](crate::Reader::go_by). The units that are missing after the last
    /// one count.
    pub fn go_by(&mut self, presentation: &Presentation) -> Result<(), Error> {
        let head = self.head.for_presentation(presentation)?;
        let level = LevelCheck::after(&head, self.known);
        level.configuration(self.configuration)?;
        (self.head, self.level) = (head, level);
        Ok(())
    }

    /// The description of the programme (section 6). An error if it may have
    /// been lost: nothing can be played then, though samples can be decoded. In a damaged
    /// file, only a later unit may show that it was.
    pub fn programme(&self) -> Result<Option<Programme<'a>>, Error> {
        match self.programme {
            Some(payload) => Programme::parse(payload, &self.head).map(Some),
            None if self.configuration_damaged => Err(Error::Damaged(2)),
            None => Ok(None),
        }
    }

    /// Whether damage was met so far, or data is missing. At the end of a stream
    /// whose length HEAD does not state, it is the only sign of units lost after the
    /// last piece, or of a stream without any unit.
    pub fn is_damaged(&self) -> bool {
        self.damaged
    }

    /// The next part of the stream, or `None` at its end. A defect that is not
    /// damage is an error, as in [`Reader`](crate::Reader).
    ///
    /// A file made on purpose can make the search for the next unit slow: its time
    /// may grow with the square of the size of the file.
    pub fn next_piece(&mut self) -> Result<Option<Piece<'a>>, Error> {
        while !self.rest.is_empty() {
            let (fields, size, piece, next) = match self.look()? {
                Found::Block(block) => {
                    let next = &self.rest[block.size..];
                    match block.kind {
                        BlockType::Unit => {}
                        BlockType::Skipped => {
                            self.rest = next;
                            continue;
                        }
                        _ => return Err(Error::MisplacedBlock(block.code)),
                    }
                    let unit = Unit::parse(block.payload, &self.head)?;
                    if unit.index < self.known.0 {
                        return Err(Error::InvalidUnitIndex(unit.index));
                    }
                    if unit.start < self.position {
                        return Err(Error::InvalidUnitStart(unit.start));
                    }
                    if !self.fits(unit.start, unit.count) {
                        return Err(Error::InvalidUnitCount(unit.count as u64));
                    }
                    if !self.follows(unit.index, unit.start) {
                        return Err(Error::InvalidUnitIndex(unit.index));
                    }
                    if unit.needs_programme
                        && self.programme.is_none()
                        && !self.configuration_damaged
                    {
                        if !self.added {
                            return Err(Error::MissingProgramme);
                        }
                        self.configuration_damaged = true;
                    }
                    (unit.fields(), block.size, Piece::Unit(unit), next)
                }
                Found::Damage { unit, next } => {
                    self.damaged = true;
                    let Some((fields, blocks)) = unit else {
                        self.rest = next; // the next unit, or N, shows the hole
                        continue;
                    };
                    let UnitFields { start, count, .. } = fields;
                    let piece = match DamagedUnit::of(fields, blocks, &self.head) {
                        Some(unit) => Piece::Damaged(unit),
                        None => Piece::Missing { start, count: count as u64 },
                    };
                    (fields, 0, piece, next) // its size is not known
                }
            };
            let UnitFields { index, start, count, .. } = fields;
            let mut level = self.level.clone();
            level.place(index, start, count, size)?;
            if start > self.position {
                // The hole first; the unit is read again after it.
                self.damaged = true;
                return Ok(Some(self.missing_up_to(start)));
            }
            self.level = level;
            self.rest = next;
            self.position = start + count as u64;
            self.known = (index + 1, self.position);
            return Ok(Some(piece));
        }
        if self.head.total > self.position {
            self.level.end(self.head.total)?;
            self.damaged = true;
            return Ok(Some(self.missing_up_to(self.head.total)));
        }
        // A stream has at least one unit.
        self.damaged |= self.known.0 == 0 && self.head.total == 0;
        Ok(None)
    }

    fn missing_up_to(&mut self, end: u64) -> Piece<'a> {
        let start = core::mem::replace(&mut self.position, end);
        Piece::Missing { start, count: end - start }
    }

    /// Whether the units missing before this one can hold the samples missing
    /// there: from 1 to U each. Without a hole, `index` is the one that follows.
    fn follows(&self, index: u64, start: u64) -> bool {
        let (next, end) = self.known;
        let (Some(units), Some(samples)) = (index.checked_sub(next), start.checked_sub(end)) else {
            return false;
        };
        units <= samples && samples <= units.saturating_mul(self.head.unit_size as u64)
    }

    /// Whether HEAD leaves room for these samples.
    fn fits(&self, start: u64, count: usize) -> bool {
        self.head.total == 0 || start + count as u64 <= self.head.total
    }

    /// What stands at the start of `rest`, which is not empty.
    fn look(&self) -> Result<Found<'a>, Error> {
        match Blocks::after_head(self.rest, &self.head).next_block() {
            Ok(Some(block)) => return Ok(Found::Block(block)),
            Ok(None) => {}
            Err(Error::Damaged(_) | Error::Truncated | Error::IntegerTooLong) => {}
            Err(error) => return Err(error),
        }
        let fields = self.unit_fields(self.rest);
        let next = self
            .start_in_its_first_bytes(fields.map(|(_, blocks)| blocks))
            .or_else(|| self.stated_end(fields.is_some()))
            .unwrap_or_else(|| self.next_start());
        // Bytes added before a unit can make a false start for it: the whole one
        // counts.
        let same = |fields: &UnitFields| {
            let end = fields.start + fields.count as u64;
            self.unit_fields(next).is_some_and(|(next, _)| next.start < end)
        };
        let fields = fields.filter(|(fields, _)| !same(fields));
        let unit = fields.map(|(fields, blocks)| {
            if is_unseen(self.rest, blocks, &fields, &self.head) {
                return (fields, &[][..]); // no inner check sees the damage
            }
            // Without the check of the unit, which ends it.
            let length = blocks.len().saturating_sub(next.len() + UNIT_CHECK);
            (fields, &blocks[..length])
        });
        Ok(Found::Damage { unit, next })
    }

    /// Whether `data` starts with a UNIT whose fields are right. Its type is: some last
    /// bytes of damage may stand for the type and the length of the unit after them.
    fn starts_a_unit(&self, data: &'a [u8]) -> bool {
        Fields::new(data).uv() == Ok(UNIT) && self.unit_fields(data).is_some()
    }

    /// The fields of a unit whose block starts with `data`, if their check is
    /// right, and what follows them. The type may be damaged.
    fn unit_fields(&self, data: &'a [u8]) -> Option<(UnitFields, &'a [u8])> {
        let mut fields = Fields::new(data);
        fields.uv().ok()?;
        fields.uv().ok()?;
        let unit = UnitFields::read(&mut fields, &self.head).ok()?;
        let possible = unit.start >= self.position
            && self.fits(unit.start, unit.count)
            && self.follows(unit.index, unit.start);
        possible.then_some((unit, fields.rest()))
    }

    /// The next start, if it is in what was read as the type, the length and the first
    /// fields of the damaged block: some bytes were added before it, and were read as
    /// one block with it. `blocks` follows the fields, if it is known by them.
    fn start_in_its_first_bytes(&self, blocks: Option<&'a [u8]>) -> Option<&'a [u8]> {
        let mut fields = Fields::new(self.rest);
        let after = match blocks {
            Some(blocks) => blocks,
            None => {
                fields.uv().ok()?;
                fields.uv().ok()?;
                fields.rest()
            }
        };
        let read = self.rest.len() - after.len();
        self.first_start_from(1..read)
    }

    /// What follows the damaged block at the start of `rest`, if its length is to
    /// be believed: the end of the file, or a block that stands in a file only. Others
    /// are also found inside a unit, where a wrong length may lead.
    fn stated_end(&self, is_unit: bool) -> Option<&'a [u8]> {
        let mut fields = Fields::new(self.rest);
        let code = fields.uv().ok()?;
        let length = fields.uv().ok()?;
        fields.bytes(length).ok()?;
        fields.bytes(if is_unit || code == UNIT { UNIT_CHECK as u64 } else { 2 }).ok()?;
        let after = fields.rest();
        let right = after.is_empty()
            || self.starts_a_unit(after)
            || RawBlock::read(after).is_ok_and(|block| {
                matches!(block.code, 1..=3) && block.is_right(self.head.unit_checks)
            });
        right.then_some(after)
    }

    /// The next place where a unit without damage stands, or the end.
    fn next_start(&self) -> &'a [u8] {
        self.first_start_from(1..self.rest.len()).unwrap_or(&[])
    }

    /// The first unit without damage that starts at one of these places of `rest`, or
    /// the PROGRAMME if it is still to come.
    fn first_start_from(&self, places: core::ops::Range<usize>) -> Option<&'a [u8]> {
        let programme = self.describing && self.programme.is_none();
        let is_start = |data: &'a [u8]| {
            let possible = match Fields::new(data).uv() {
                Ok(UNIT) => self.unit_fields(data).is_some(),
                code => code == Ok(2) && programme,
            };
            possible
                && RawBlock::read(data).is_ok_and(|block| block.is_right(self.head.unit_checks))
        };
        places.map(|at| &self.rest[at..]).find(|data| is_start(data))
    }
}

/// What a container gives as one piece, a Block of Matroska for example: one UNIT,
/// then nothing but blocks to be skipped.
#[derive(Debug, Clone, Copy)]
pub struct Packet<'a> {
    /// The number of the unit, and what can be used of it. It has no place of its
    /// own among the others yet: that is for the caller to verify, as [`Recovery`]
    /// does for a file. `None` if damage hides which unit it was.
    pub unit: Option<(u64, Piece<'a>)>,
    /// Bytes of the UNIT block, or 0 if it is damaged.
    pub size: usize,
    /// Whether any block is damaged.
    pub damaged: bool,
}

impl<'a> Packet<'a> {
    /// Reads a packet that may be damaged. What it holds is never completed by
    /// what other packets hold. A defect that is not damage is an error.
    pub fn read(data: &'a [u8], head: &Head) -> Result<Self, Error> {
        let mut blocks = Blocks::after_head(data, head);
        let unit = match blocks.next_block() {
            Ok(Some(block)) if block.kind == BlockType::Unit => {
                let unit = Unit::parse(block.payload, head)?;
                if head.total != 0 && unit.start + unit.count as u64 > head.total {
                    return Err(Error::InvalidUnitCount(unit.count as u64));
                }
                let damaged = !only_skipped(blocks)?;
                let unit = Some((unit.index, Piece::Unit(unit)));
                return Ok(Packet { unit, size: block.size, damaged });
            }
            Ok(Some(block)) => return Err(Error::MisplacedBlock(block.code)),
            Ok(None) => None,
            Err(error) if is_damage(&error) => damaged_unit(data, head)?,
            Err(error) => return Err(error),
        };
        Ok(Packet { unit, size: 0, damaged: true })
    }
}

fn is_damage(error: &Error) -> bool {
    matches!(error, Error::Damaged(_) | Error::Truncated | Error::IntegerTooLong)
}

/// Whether nothing but blocks to be skipped follows, without damage.
fn only_skipped(mut blocks: Blocks) -> Result<bool, Error> {
    loop {
        match blocks.next_block() {
            Ok(None) => return Ok(true),
            Ok(Some(block)) if block.kind == BlockType::Skipped => {}
            Ok(Some(block)) => return Err(Error::MisplacedBlock(block.code)),
            Err(error) if is_damage(&error) => return Ok(false),
            Err(error) => return Err(error),
        }
    }
}

/// Bytes of the check that ends a UNIT.
const UNIT_CHECK: usize = 4;

/// Whether no inner check sees the damage of the unit whose block starts with `data`,
/// and its first block with `blocks`: it ends after the last of the good blocks that
/// follow each other from the first one. Its length says so, or what follows: the
/// end, or what is right outside a unit only.
fn is_unseen(data: &[u8], blocks: &[u8], unit: &UnitFields, head: &Head) -> bool {
    let mut inside = Blocks::inside(blocks, unit.check);
    while let Ok(Some(_)) = inside.next_block() {}
    let Some(after) = inside.rest().get(UNIT_CHECK..) else { return false };
    let mut fields = Fields::new(after);
    after.is_empty()
        || after_unit(data).is_some_and(|stated| stated.len() == after.len())
        || RawBlock::read(after).is_ok_and(|block| block.is_right(head.unit_checks))
        || fields.uv() == Ok(UNIT)
            && fields.uv().is_ok()
            && UnitFields::read(&mut fields, head).is_ok()
}

/// What follows the unit whose block starts with `data`, if its length is right.
fn after_unit(data: &[u8]) -> Option<&[u8]> {
    let mut fields = Fields::new(data);
    fields.uv().ok()?;
    let length = fields.uv().ok()?;
    fields.bytes(length).ok()?;
    fields.bytes(UNIT_CHECK as u64).ok()?;
    Some(fields.rest())
}

/// What can be used of a packet whose first block is damaged.
fn damaged_unit<'a>(data: &'a [u8], head: &Head) -> Result<Option<(u64, Piece<'a>)>, Error> {
    let after = |data| Blocks::after_head(data, head);
    let ends_at = |data| matches!(only_skipped(after(data)), Ok(true));

    // Up to the first fields. The type may be damaged.
    let mut fields = Fields::new(data);
    let (code, _length) = (fields.uv(), fields.uv());
    let stated = after_unit(data);
    if let (Ok(UNIT), Some(rest)) = (code, stated) {
        // These are never found inside a unit, where a wrong length may lead.
        if let Ok(Some(block)) = after(rest).next_block() {
            if matches!(block.kind, BlockType::Head | BlockType::Programme | BlockType::Unit) {
                return Err(Error::MisplacedBlock(block.code));
            }
        }
    }
    let Ok(unit) = UnitFields::read(&mut fields, head) else { return Ok(None) };
    let (index, start, count) = (unit.index, unit.start, unit.count);
    if head.total != 0 && start + count as u64 > head.total {
        return Ok(None);
    }
    let missing = Piece::Missing { start, count: count as u64 };

    if is_unseen(data, fields.rest(), &unit, head) {
        return Ok(Some((index, missing)));
    }
    let rest = stated.filter(|rest| ends_at(rest)).unwrap_or(&[]);
    let blocks = fields.rest();
    let blocks = &blocks[..blocks.len().saturating_sub(rest.len() + UNIT_CHECK)];
    Ok(Some((index, DamagedUnit::of(unit, blocks, head).map_or(missing, Piece::Damaged))))
}

/// A unit whose check is wrong, and whose first fields and some blocks are right.
#[derive(Debug, Clone, Copy)]
pub struct DamagedUnit<'a> {
    /// Unit number.
    pub index: u64,
    /// Position in the stream of the first sample.
    pub start: u64,
    /// Samples in this unit, K.
    pub count: usize,
    pub(crate) step_phase: usize,
    pub(crate) elements: usize,
    /// `fields_check`.
    check: u16,
    blocks: &'a [u8],
    motion: Option<&'a [u8]>,
    curves: Option<&'a [u8]>,
    digest: Option<&'a [u8]>,
    level: u8,
    counted: Elements,
}

impl<'a> DamagedUnit<'a> {
    /// Reads the payload of a UNIT whose check is wrong, for a program that takes
    /// units from a container. `None` if nothing of it can be used; its place is known
    /// if [`UnitFields::parse`] reads its fields.
    pub fn parse(payload: &'a [u8], head: &Head) -> Option<Self> {
        let mut fields = Fields::new(payload);
        let unit = UnitFields::read(&mut fields, head).ok()?;
        Self::of(unit, fields.rest(), head)
    }

    /// The payload of MOTION, if it is there and right.
    pub fn motion_payload(&self) -> Option<&'a [u8]> {
        self.motion
    }

    /// `None` if nothing can be used.
    fn of(fields: UnitFields, blocks: &'a [u8], head: &Head) -> Option<Self> {
        let elements = head.elements();
        let mut unit = DamagedUnit {
            index: fields.index,
            start: fields.start,
            count: fields.count,
            step_phase: fields.step_phase,
            elements,
            check: fields.check,
            blocks,
            motion: None,
            curves: None,
            digest: None,
            level: head.level,
            counted: head.counted,
        };
        let mut seen = [false; MAX_ELEMENTS];
        let (mut damaged, mut sounds) = (0, 0);
        let (mut metadata, mut gains) = (false, false);
        for item in unit.items() {
            let block = match item {
                Item::Block(block) => block,
                Item::Damage => {
                    damaged += 1;
                    continue;
                }
            };
            // Section 4 gives the order. A block that is missing before this one was
            // a damaged one, since the length of all those before is known.
            let after_sounds = elements - sounds <= damaged;
            let after_motion = unit.motion.is_some() || elements - sounds < damaged;
            metadata |= matches!(block.code, 4 | 6 | 10 | 14 | 16);
            let possible = match block.code {
                5 => {
                    let mut fields = Fields::new(block.payload);
                    let element = fields.element(elements).ok()?;
                    sounds += 1;
                    !metadata && !core::mem::replace(&mut seen[element], true)
                }
                4 => {
                    after_sounds
                        && unit.curves.is_none()
                        && unit.motion.replace(block.payload).is_none()
                }
                6 => after_sounds && after_motion && unit.curves.replace(block.payload).is_none(),
                10 => after_sounds,
                16 => after_sounds && !core::mem::replace(&mut gains, true),
                14 => after_sounds && unit.digest.replace(block.payload).is_none(),
                1..=3 => false,
                code => code % 2 == 0,
            };
            if !possible {
                return None;
            }
        }
        if damaged == 0 {
            return None; // somewhere that no inner check sees
        }
        if unit.motion.is_none() {
            unit.curves = None;
        }
        Some(unit)
    }

    fn items(&self) -> Items<'a> {
        Items { rest: self.blocks, check: self.check }
    }

    /// The digest, if it is there and right (section 11). An invalid one is a lost one.
    pub(crate) fn digest(&self) -> Option<Digest<'a>> {
        self.digest.and_then(|payload| Digest::parse(payload, self.elements).ok().flatten())
    }

    /// The good AUDIO blocks: element and coded data.
    pub(crate) fn sounds(&self) -> impl Iterator<Item = (usize, &'a [u8])> {
        let elements = self.elements;
        self.items().filter_map(move |item| match item {
            Item::Block(block) if block.code == 5 => {
                let mut fields = Fields::new(block.payload);
                fields.element(elements).ok().map(|element| (element, fields.rest()))
            }
            _ => None,
        })
    }

    /// Whether the motion of this unit is lost: it has none, and a damaged unit does
    /// not tell whether it had one. It says nothing in a stream without a programme. A player then goes on with that of
    /// the unit before, if it has it, see [`Track::at`](crate::Track::at); if not, it
    /// plays nothing until the next [`Piece::Unit`] (section 11).
    pub fn motion_is_lost(&self) -> bool {
        self.motion.is_none()
    }

    /// The motion, or `None` if it is lost or if there is no programme. An error is
    /// damage that no check saw: a player takes the motion for lost.
    pub fn motion<'p>(
        &self,
        programme: Option<&'p Programme<'p>>,
    ) -> Result<Option<Motion<'a, 'p>>, Error> {
        if self.motion_is_lost() {
            return Ok(None);
        }
        self.as_unit().motion(programme)
    }

    /// The curves that are left. Without them, or after an error, which is damage
    /// that no check saw, the base ramps hold.
    pub fn curves(&self, head: &Head) -> Result<Curves<'a>, Error> {
        self.as_unit().curves(head)
    }

    /// For its metadata only.
    fn as_unit(&self) -> Unit<'a> {
        Unit {
            index: self.index,
            start: self.start,
            count: self.count,
            step_phase: self.step_phase,
            check: self.check,
            blocks: &[],
            motion: self.motion,
            curves: self.curves,
            digest: self.digest,
            gains: None,
            needs_programme: false,
            level: self.level,
            counted: self.counted,
        }
    }
}

/// The blocks inside a damaged unit.
struct Items<'a> {
    rest: &'a [u8],
    /// `fields_check` of the unit.
    check: u16,
}

enum Item<'a> {
    /// Its check is right.
    Block(RawBlock<'a>),
    /// If its length is not to be believed, it takes the rest of the unit.
    Damage,
}

impl<'a> Iterator for Items<'a> {
    type Item = Item<'a>;

    fn next(&mut self) -> Option<Item<'a>> {
        if self.rest.is_empty() {
            return None;
        }
        let start = self.check;
        let right = |data| RawBlock::read(data).ok().filter(|block| block.is_right_inside(start));
        if let Some(block) = right(self.rest) {
            self.rest = block.after;
            return Some(Item::Block(block));
        }
        // A damaged type may be 3: every block here has a check of two bytes.
        let mut fields = Fields::new(self.rest);
        let length = fields.uv().and_then(|_| fields.uv());
        // Bytes added before a block may be read as one with it.
        let read = length.map_or(0, |_| self.rest.len() - fields.rest().len());
        let inside = (1..read).map(|at| &self.rest[at..]).find(|data| right(data).is_some());
        let after = length.and_then(|n| fields.bytes(n)).and_then(|_| fields.bytes(2));
        let after = after.map(|_| fields.rest()).ok();
        let after = after.filter(|after| after.is_empty() || right(after).is_some());
        let after = inside.or(after);
        self.rest = after.unwrap_or(&[]);
        Some(Item::Damage)
    }
}
