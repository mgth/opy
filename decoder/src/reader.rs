// SPDX-License-Identifier: Apache-2.0
// Copyright 2026 The OPY format authors

//! Section 2: a whole file in memory.

use crate::blocks::{BlockType, Blocks, Fields, UNIT};
use crate::head::after_signature;
use crate::unit::UnitFields;
use crate::{source, Error, Head, LevelCheck, Presentation, Programme, Source, Unit};
use core::ops::RangeInclusive;

/// Reads the units of a file, in order or from any one of them.
#[derive(Debug, Clone)]
pub struct Reader<'a> {
    head: Head,
    programme: Option<&'a [u8]>,
    /// From the block after HEAD, and from the first UNIT.
    preamble: Blocks<'a>,
    units: Blocks<'a>,
    blocks: Blocks<'a>,
    /// Number of the next unit, and where it may start: one place only, but after
    /// a seek over damaged fields.
    next: u64,
    start: RangeInclusive<u64>,
    level: LevelCheck,
    /// Bytes of PROGRAMME and of the SOURCE blocks before the first unit.
    configuration: usize,
}

impl<'a> Reader<'a> {
    /// Reads the start of a file, up to the first unit.
    pub fn open(file: &'a [u8]) -> Result<Self, Error> {
        let mut blocks = Blocks::new(after_signature(file)?);
        let head = match blocks.next_block()? {
            Some(block) if block.kind == BlockType::Head => Head::parse(block.payload)?,
            Some(block) => return Err(Error::MisplacedBlock(block.code)),
            None => return Err(Error::Truncated),
        };

        let mut blocks = Blocks::after_head(blocks.rest(), &head);
        let preamble = blocks.clone();
        let level = LevelCheck::from_the_start(&head);
        let mut configuration = 0;
        let (mut programme, mut source) = (None, false);
        while blocks.next_code()? != Some(UNIT) {
            let Some(block) = blocks.next_block()? else { break };
            match block.kind {
                BlockType::Programme if programme.is_none() => programme = Some(block.payload),
                BlockType::Source => source = true,
                BlockType::Skipped => continue,
                _ => return Err(Error::MisplacedBlock(block.code)),
            }
            configuration += block.size;
            level.configuration(configuration)?;
        }
        if source && programme.is_none() {
            return Err(Error::MissingProgramme);
        }
        let units = blocks.clone();
        let (next, start) = (0, 0..=0);
        Ok(Reader { head, programme, preamble, units, blocks, next, start, level, configuration })
    }

    /// The header of the file, or that of [`Reader::go_by`].
    pub fn head(&self) -> &Head {
        &self.head
    }

    /// Goes by the level of this presentation, of the programme of the file, from the next
    /// unit on (section 10): for a decoder that does not accept that of the stream.
    /// [`Reader::head`] is then that of [`Head::for_presentation`], to make the decoder
    /// with. It may be called again, for another presentation. The units that begin in one
    /// second are counted afresh. After an error, nothing has changed.
    pub fn go_by(&mut self, presentation: &Presentation) -> Result<(), Error> {
        let head = self.head.for_presentation(presentation)?;
        let level = match self.next {
            0 => LevelCheck::from_the_start(&head),
            _ => LevelCheck::new(&head),
        };
        level.configuration(self.configuration)?;
        (self.head, self.level) = (head, level);
        Ok(())
    }

    /// The description of the programme (section 6), if the file has one.
    pub fn programme(&self) -> Result<Option<Programme<'a>>, Error> {
        self.programme.map(|payload| Programme::parse(payload, &self.head)).transpose()
    }

    /// The SOURCE blocks of the file (section 9), those of units excluded.
    pub fn sources(
        &self,
        programme: Option<&Programme>,
    ) -> impl Iterator<Item = Result<Source<'a>, Error>> {
        let mut blocks = self.preamble.clone();
        // The first unit is not even verified: it may be long.
        let next = move || match blocks.next_code() {
            Ok(Some(UNIT)) => None,
            _ => blocks.next_block().ok().flatten(),
        };
        source::read_all(core::iter::from_fn(next), None, programme.map(|p| p.sources.len()))
    }

    /// The next unit, or `None` after the last one. After an error, the same
    /// error comes again.
    pub fn next_unit(&mut self) -> Result<Option<Unit<'a>>, Error> {
        loop {
            let mut blocks = self.blocks.clone();
            let Some(block) = blocks.next_block()? else {
                let total = self.head.total;
                return if self.next == 0 || total != 0 && !self.start.contains(&total) {
                    Err(Error::Truncated)
                } else if total == 0 || self.start.start() == self.start.end() {
                    Ok(None)
                } else {
                    // Units passed by `seek` do not tell whether it is the end.
                    Err(Error::Damaged(UNIT))
                };
            };
            match block.kind {
                BlockType::Unit => {
                    let unit = Unit::parse(block.payload, &self.head)?;
                    let end = self.end_of(&unit.fields(), self.next, &self.start)?;
                    self.level.unit(&unit, block.size)?;
                    if unit.needs_programme && self.programme.is_none() {
                        return Err(Error::MissingProgramme);
                    }
                    self.next += 1;
                    self.start = end..=end;
                    self.blocks = blocks;
                    return Ok(Some(unit));
                }
                BlockType::Skipped => self.blocks = blocks,
                _ => return Err(Error::MisplacedBlock(block.code)),
            }
        }
    }

    /// Makes unit `index` the next one. The checks of the blocks before it are not
    /// verified: damage inside them does not matter. Only the first fields of the
    /// units are read, for the place of the next one. Where those are damaged, that
    /// place is known within bounds, and the end of the stream may not be sure:
    /// [`Reader::next_unit`] then gives an error there. The number of units goes to
    /// the end; more is an error.
    pub fn seek(&mut self, index: u64) -> Result<(), Error> {
        let mut blocks = self.units.clone();
        let (mut passed, mut start) = (0, 0..=0);
        while passed < index {
            let (code, payload) = blocks.pass()?.ok_or(Error::InvalidUnitIndex(index))?;
            if code != UNIT {
                continue;
            }
            start = match UnitFields::read(&mut Fields::new(payload), &self.head) {
                Ok(fields) => {
                    let end = self.end_of(&fields, passed, &start)?;
                    end..=end
                }
                Err(Error::Damaged(_) | Error::Truncated | Error::IntegerTooLong) => {
                    start.start() + 1..=start.end() + self.head.unit_size as u64
                }
                Err(error) => return Err(error),
            };
            passed += 1;
        }
        self.blocks = blocks;
        self.next = index;
        self.start = start;
        self.level = match index {
            0 => LevelCheck::from_the_start(&self.head),
            _ => LevelCheck::new(&self.head),
        };
        Ok(())
    }

    /// Where a unit ends that should be number `index` and start in `start`.
    fn end_of(
        &self,
        unit: &UnitFields,
        index: u64,
        start: &RangeInclusive<u64>,
    ) -> Result<u64, Error> {
        if unit.index != index {
            return Err(Error::InvalidUnitIndex(unit.index));
        }
        if !start.contains(&unit.start) {
            return Err(Error::InvalidUnitStart(unit.start));
        }
        let end = unit.start + unit.count as u64;
        if self.head.total != 0 && end > self.head.total {
            return Err(Error::InvalidUnitCount(unit.count as u64));
        }
        Ok(end)
    }
}
