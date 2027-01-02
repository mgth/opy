// SPDX-License-Identifier: Apache-2.0
// Copyright 2026 The OPY format authors

//! Section 4: a unit, decoded without any other one (TR-2).

use crate::audio::ElementDecoder;
use crate::audio::InvalidData;
use crate::blocks::{crc16_from, Block, BlockType, Blocks, Fields};
#[cfg(feature = "cross-prediction")]
use crate::cross::References;
use crate::curves::Curves;
use crate::damage::DamagedUnit;
use crate::digest::Digest;
use crate::gains::Gains;
use crate::head::{Elements, Head, Limits, LONGEST_STREAM, MAX_ELEMENTS, STEP_SIZE};
use crate::level;
use crate::memory::{filled, with_capacity};
use crate::motion::Motion;
use crate::programme::Programme;
use crate::{source, Error, Limit, Source};
use alloc::vec::Vec;

/// The fields at the start of a UNIT, verified by `fields_check`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct UnitFields {
    /// Unit number.
    pub index: u64,
    /// Position in the stream of the first sample.
    pub start: u64,
    /// Samples in the unit, K.
    pub count: usize,
    /// First cut between step blocks, F.
    pub step_phase: usize,
    /// `fields_check`, on which the checks of the blocks of the unit depend.
    pub check: u16,
}

impl UnitFields {
    /// Reads them at the start of the payload of a UNIT, whose end need not be
    /// there: [`Error::Truncated`] if the fields are not whole. For a program that
    /// receives a stream piece by piece.
    pub fn parse(payload: &[u8], head: &Head) -> Result<Self, Error> {
        Self::read(&mut Fields::new(payload), head)
    }

    /// Reads them, and leaves `fields` on the first block of the unit.
    pub(crate) fn read(fields: &mut Fields, head: &Head) -> Result<Self, Error> {
        let payload = fields.rest();
        let [index, start, count, step_phase] =
            [fields.uv()?, fields.uv()?, fields.uv()?, fields.uv()?];
        let checked = &payload[..payload.len() - fields.rest().len()];
        let check = fields.u16()?;
        if check != crc16_from(head.unit_checks.crc16, checked) {
            return Err(Error::Damaged(3));
        }
        if start >= LONGEST_STREAM {
            return Err(Error::InvalidUnitStart(start));
        }
        if !(1..=head.unit_size as u64).contains(&count) || start + count > LONGEST_STREAM {
            return Err(Error::InvalidUnitCount(count));
        }
        if step_phase >= STEP_SIZE as u64 {
            return Err(Error::InvalidStepPhase(step_phase));
        }
        let (count, step_phase) = (count as usize, step_phase as usize);
        Ok(UnitFields { index, start, count, step_phase, check })
    }
}

/// A UNIT block. Its fields are possible, and it holds the blocks that it must
/// hold and no other. What they contain has not been read yet. Whether the unit
/// has its place among the others is for [`Reader`](crate::Reader), or for the
/// program that takes it from a container.
#[derive(Debug, Clone, Copy)]
pub struct Unit<'a> {
    /// Unit number.
    pub index: u64,
    /// Position in the stream of the first sample.
    pub start: u64,
    /// Samples in this unit, K.
    pub count: usize,
    /// First cut between step blocks, F.
    pub step_phase: usize,
    /// `fields_check`.
    pub(crate) check: u16,
    pub(crate) blocks: &'a [u8],
    pub(crate) motion: Option<&'a [u8]>,
    pub(crate) curves: Option<&'a [u8]>,
    pub(crate) digest: Option<&'a [u8]>,
    pub(crate) gains: Option<&'a [u8]>,
    /// It holds a block that only means something with a PROGRAMME.
    pub(crate) needs_programme: bool,
    /// Of HEAD, with the elements that it counts.
    pub(crate) level: u8,
    pub(crate) counted: Elements,
}

impl<'a> Unit<'a> {
    /// Reads the payload of a UNIT block.
    pub fn parse(payload: &'a [u8], head: &Head) -> Result<Self, Error> {
        let mut fields = Fields::new(payload);
        let UnitFields { index, start, count, step_phase, check } =
            UnitFields::read(&mut fields, head)?;
        let mut unit = Unit {
            index,
            start,
            count,
            step_phase,
            check,
            blocks: fields.rest(),
            motion: None,
            curves: None,
            digest: None,
            gains: None,
            needs_programme: false,
            level: head.level,
            counted: head.counted,
        };
        unit.check_blocks(head)?;
        Ok(unit)
    }

    pub(crate) fn fields(&self) -> UnitFields {
        let Unit { index, start, count, step_phase, check, .. } = *self;
        UnitFields { index, start, count, step_phase, check }
    }

    fn check_blocks(&mut self, head: &Head) -> Result<(), Error> {
        let mut seen = [false; MAX_ELEMENTS];
        let seen = seen.get_mut(..head.elements()).ok_or(Error::InvalidHead("elements"))?;
        let mut left = head.elements();
        let mut blocks = self.blocks();
        while let Some(block) = blocks.next_block()? {
            let allowed = match block.kind {
                BlockType::Audio => {
                    let (element, _) = audio_block(&block, head)?;
                    let first = !core::mem::replace(&mut seen[element], true);
                    left -= usize::from(first);
                    first
                }
                BlockType::Motion => {
                    self.needs_programme = true;
                    left == 0 && self.motion.replace(block.payload).is_none()
                }
                BlockType::Curves => {
                    self.motion.is_some() && self.curves.replace(block.payload).is_none()
                }
                BlockType::Source => {
                    self.needs_programme = true;
                    left == 0
                }
                BlockType::Digest => left == 0 && self.digest.replace(block.payload).is_none(),
                BlockType::Gains => {
                    self.needs_programme = true;
                    left == 0 && self.gains.replace(block.payload).is_none()
                }
                BlockType::Skipped => true,
                BlockType::Head | BlockType::Programme | BlockType::Unit => false,
            };
            if !allowed {
                return Err(Error::MisplacedBlock(block.code));
            }
        }
        match seen.iter().position(|&seen| !seen) {
            Some(element) => Err(Error::MissingElement(element)),
            None => Ok(()),
        }
    }

    /// Whether it holds a MOTION, a SOURCE or a GAINS, which a stream without a PROGRAMME may
    /// not have (section 6).
    pub fn needs_programme(&self) -> bool {
        self.needs_programme
    }

    /// The payload of MOTION, if there is one. A player keeps it for the case in
    /// which the motion of the next unit is lost, see
    /// [`DamagedUnit::motion_is_lost`](crate::DamagedUnit::motion_is_lost).
    pub fn motion_payload(&self) -> Option<&'a [u8]> {
        self.motion
    }

    /// The blocks inside the unit.
    pub fn blocks(&self) -> Blocks<'a> {
        Blocks::inside(self.blocks, self.check)
    }

    /// Reads MOTION (section 7). `programme` is that of the file, see
    /// [`Reader::programme`](crate::Reader::programme); it may be missing only
    /// from a file without MOTION.
    pub fn motion<'p>(
        &self,
        programme: Option<&'p Programme<'p>>,
    ) -> Result<Option<Motion<'a, 'p>>, Error> {
        match programme {
            Some(programme) => {
                let motion = Motion::parse(self.motion, self.count, programme)?;
                // With a level, a unit lasts one second at most.
                match level::bounds(self.level) {
                    Some(bounds) if motion.most_events(&self.counted) > bounds.events => {
                        Err(Error::LevelExceeded(Limit::Events))
                    }
                    _ => Ok(Some(motion)),
                }
            }
            None if self.motion.is_some() => Err(Error::MissingProgramme),
            None => Ok(None),
        }
    }

    /// The SOURCE blocks of the unit (section 9).
    pub fn sources(
        &self,
        programme: Option<&Programme>,
    ) -> impl Iterator<Item = Result<Source<'a>, Error>> {
        let mut blocks = self.blocks();
        let blocks = core::iter::from_fn(move || blocks.next_block().ok().flatten());
        source::read_all(blocks, Some(self.count), programme.map(|p| p.sources.len()))
    }

    /// Reads DIGEST (5.8). `None` if there is none, or none of a known method.
    /// [`Decoder::decode`] compares the samples with it.
    pub fn digest(&self, head: &Head) -> Result<Option<Digest<'a>>, Error> {
        self.digest.map_or(Ok(None), |payload| Digest::parse(payload, head.elements()))
    }

    /// Reads GAINS (section 9a) for one sequence, see [`GainUse`](crate::GainUse). `None`
    /// if its gain is 1.0 throughout the unit. [`Decoder::decode`] does not apply it.
    pub fn gains(&self, sequence: u64) -> Result<Option<Gains<'a>>, Error> {
        self.gains.map_or(Ok(None), |payload| Gains::parse(payload, self.count, sequence))
    }

    /// Reads CURVES (section 8). A simple player has no use for it.
    pub fn curves(&self, head: &Head) -> Result<Curves<'a>, Error> {
        let curves = Curves::parse(self.curves, self.count, head.elements())?;
        match level::bounds(self.level) {
            Some(bounds) if curves.most_begun(self.index == 0, &self.counted) > bounds.curves => {
                Err(Error::LevelExceeded(Limit::Curves))
            }
            _ => Ok(curves),
        }
    }
}

/// Decodes units, in any order. All its memory is reserved when it is created.
pub struct Decoder {
    head: Head,
    /// The elements that the caller wants.
    wanted: [bool; MAX_ELEMENTS],
    /// Samples of the last unit, by element. An element that is never decoded
    /// has no memory.
    samples: Vec<Vec<i32>>,
    /// The elements that the last unit has lost.
    lost: Vec<bool>,
    element: ElementDecoder,
    // The following serve during one call of `decode` only.
    /// Which joint-coding groups hold an element still wanted.
    group_wanted: Vec<bool>,
    /// Whether to decode each AUDIO block, in decoding order.
    needed: Vec<bool>,
    /// The element of each AUDIO block, in decoding order.
    order: Vec<usize>,
    #[cfg(feature = "cross-prediction")]
    references: Vec<usize>,
}

impl Decoder {
    /// A decoder for every element that the level counts: all those of the stream, or all
    /// that a presentation needs, see [`Head::for_presentation`].
    pub fn new(head: &Head, limits: &Limits) -> Result<Self, Error> {
        let mut wanted = [false; MAX_ELEMENTS];
        for (element, wanted) in wanted.iter_mut().enumerate() {
            *wanted = element < head.elements() && head.counted.holds(element);
        }
        Self::with_wanted(head, limits, wanted)
    }

    /// A decoder for some elements only. It skips the AUDIO blocks that they
    /// do not depend on (INT-4). With a HEAD that goes by the level of a presentation,
    /// those that it does not need are refused.
    pub fn for_elements(head: &Head, limits: &Limits, elements: &[usize]) -> Result<Self, Error> {
        let mut wanted = [false; MAX_ELEMENTS];
        for &element in elements {
            match wanted.get_mut(element) {
                Some(wanted) if element < head.elements() && head.counted.holds(element) => {
                    *wanted = true;
                }
                _ => return Err(Error::InvalidElement(element as u64)),
            }
        }
        Self::with_wanted(head, limits, wanted)
    }

    /// Reserves memory only after every limit has been checked.
    fn with_wanted(
        head: &Head,
        limits: &Limits,
        wanted: [bool; MAX_ELEMENTS],
    ) -> Result<Self, Error> {
        limits.check(head)?;
        let elements = head.elements();
        // Without prediction between elements, `coding_group` has no effect.
        let may_be_decoded = |element: usize| {
            wanted[element]
                || head.cross_prediction
                    && (0..elements).any(|other| {
                        wanted[other] && head.coding_groups[other] == head.coding_groups[element]
                    })
        };
        let held = (0..elements).filter(|&element| may_be_decoded(element)).count();
        let unit_size = head.longest_unit();
        if held * unit_size > limits.unit_samples {
            return Err(Error::LimitExceeded(Limit::UnitSamples));
        }

        let mut samples = with_capacity(elements)?;
        for element in 0..elements {
            let len = if may_be_decoded(element) { unit_size } else { 0 };
            samples.push(filled(0, len)?);
        }
        Ok(Decoder {
            element: ElementDecoder::new(head)?,
            samples,
            wanted,
            lost: filled(false, elements)?,
            group_wanted: filled(false, elements)?,
            needed: with_capacity(elements)?,
            order: with_capacity(elements)?,
            #[cfg(feature = "cross-prediction")]
            references: with_capacity(elements)?,
            head: Head {
                coding_groups: copy(&head.coding_groups)?,
                stages: copy(&head.stages)?,
                ..*head
            },
        })
    }

    /// Decodes a unit. It needs nothing from the units before it, and does not
    /// allocate. If the unit has a DIGEST, every element decoded is compared with it.
    ///
    /// `unit` must come from the same stream as the header given to
    /// [`Decoder::new`]; if it does not, the result is an error or noise.
    pub fn decode(&mut self, unit: &Unit) -> Result<DecodedUnit<'_>, Error> {
        if unit.count > self.head.longest_unit() {
            return Err(Error::InvalidUnitCount(unit.count as u64));
        }
        self.lost.fill(false);
        self.read_order(unit)?;
        self.choose_blocks();

        let digest = unit.digest(&self.head)?;
        let mut blocks = unit.blocks();
        let mut position = 0;
        while let Some(block) = blocks.next_block()? {
            if block.kind != BlockType::Audio {
                continue;
            }
            let (element, data) = audio_block(&block, &self.head)?;
            if self.needed[position] {
                self.decode_element(unit.count, unit.step_phase, position, element, data)?;
                if !self.agrees(digest, element, unit.count) {
                    return Err(Error::WrongDigest { unit: unit.index, element });
                }
            }
            position += 1;
        }
        Ok(self.decoded(unit.index, unit.start, unit.count))
    }

    /// Whether an element just decoded has the samples that the unit tells, if it does.
    fn agrees(&self, digest: Option<Digest>, element: usize, count: usize) -> bool {
        digest.map_or(true, |digest| digest.is_of(element, &self.samples[element][..count]))
    }

    fn decoded(&self, index: u64, start: u64, count: usize) -> DecodedUnit<'_> {
        DecodedUnit {
            index,
            start,
            count,
            wanted: &self.wanted,
            samples: &self.samples,
            lost: &self.lost,
        }
    }

    /// Decodes what is left of a damaged unit, by the rules of section 11. The
    /// elements lost are silent; [`DecodedUnit::is_lost`] tells which. Like
    /// [`Decoder::decode`], it does not allocate.
    pub fn decode_damaged(&mut self, unit: &DamagedUnit) -> Result<DecodedUnit<'_>, Error> {
        if unit.count > self.head.longest_unit() || unit.elements != self.head.elements() {
            return Err(Error::InvalidUnitCount(unit.count as u64));
        }
        // Lost until its sound is found; then whatever may refer to a lost one.
        self.lost.fill(true);
        self.order.clear();
        for element in unit.sounds() {
            self.lost[element.0] = false;
            self.order.push(element.0);
        }
        self.group_wanted.fill(false); // here: whether the group has lost an element
        for (&lost, &group) in self.lost.iter().zip(&self.head.coding_groups) {
            self.group_wanted[usize::from(group)] |= lost && self.head.cross_prediction;
        }
        // Nothing says for sure where the missing sound was: any other one of its
        // group may refer to it.
        for (lost, &group) in self.lost.iter_mut().zip(&self.head.coding_groups) {
            *lost |= self.group_wanted[usize::from(group)];
        }
        self.choose_blocks();

        let digest = unit.digest();
        for (position, (element, data)) in unit.sounds().enumerate() {
            if !self.needed[position] || self.lost[element] {
                continue;
            }
            match self.decode_element(unit.count, unit.step_phase, position, element, data) {
                Ok(()) if self.agrees(digest, element, unit.count) => {}
                Ok(()) | Err(Error::InvalidAudio(_) | Error::LevelExceeded(_)) => {
                    // Damage that its check did not see.
                    self.lost[element] = true;
                    if self.head.cross_prediction {
                        let group = self.head.coding_groups[element];
                        for &later in &self.order[position + 1..] {
                            self.lost[later] |= self.head.coding_groups[later] == group;
                        }
                    }
                }
                Err(error) => return Err(error),
            }
        }
        for (samples, _) in self.samples.iter_mut().zip(&self.lost).filter(|(_, &lost)| lost) {
            if let Some(samples) = samples.get_mut(..unit.count) {
                samples.fill(0);
            }
        }
        Ok(self.decoded(unit.index, unit.start, unit.count))
    }

    /// Notes the decoding order.
    fn read_order(&mut self, unit: &Unit) -> Result<(), Error> {
        self.order.clear();
        let mut blocks = unit.blocks();
        while let Some(block) = blocks.next_block()? {
            if block.kind == BlockType::Audio {
                self.order.push(audio_block(&block, &self.head)?.0);
            }
        }
        // Within the capacity, unless the unit comes from another stream.
        if self.order.len() == self.head.elements() {
            Ok(())
        } else {
            Err(Error::InvalidUnitIndex(unit.index))
        }
    }

    /// Decides which AUDIO blocks to decode: those of the wanted elements and,
    /// with prediction between elements, those before them in their group.
    fn choose_blocks(&mut self) {
        self.group_wanted.fill(false);
        self.needed.clear();
        self.needed.resize(self.order.len(), false); // within the capacity
        for (needed, &element) in self.needed.iter_mut().zip(&self.order).rev() {
            let group = usize::from(self.head.coding_groups[element]);
            if self.wanted[element] {
                self.group_wanted[group] = true;
            }
            *needed =
                self.wanted[element] || self.head.cross_prediction && self.group_wanted[group];
        }
    }

    #[cfg_attr(not(feature = "cross-prediction"), allow(unused_variables))]
    fn decode_element(
        &mut self,
        count: usize,
        step_phase: usize,
        position: usize,
        element: usize,
        data: &[u8],
    ) -> Result<(), Error> {
        #[cfg(feature = "cross-prediction")]
        {
            self.references.clear();
            if self.head.cross_prediction {
                let groups = &self.head.coding_groups;
                let before = self.order[..position].iter().copied();
                self.references.extend(before.filter(|&j| groups[j] == groups[element]));
            }
        }
        // Taken out while the other elements are read; this does not allocate.
        let mut x = core::mem::take(&mut self.samples[element]);
        let result = self.element.decode(
            data,
            step_phase,
            #[cfg(feature = "cross-prediction")]
            References { elements: &self.references, samples: &self.samples },
            &mut x[..count],
        );
        self.samples[element] = x;
        result.map_err(|invalid| match invalid {
            InvalidData::Value => Error::InvalidAudio(element),
            #[cfg(feature = "cross-prediction")]
            InvalidData::References => Error::LevelExceeded(Limit::References),
        })
    }
}

fn copy<T: Copy>(values: &[T]) -> Result<Vec<T>, Error> {
    let mut copy = with_capacity(values.len())?;
    copy.extend_from_slice(values);
    Ok(copy)
}

/// The element index and the coded data of an AUDIO block.
pub(crate) fn audio_block<'a>(block: &Block<'a>, head: &Head) -> Result<(usize, &'a [u8]), Error> {
    let mut fields = Fields::new(block.payload);
    Ok((fields.element(head.elements())?, fields.rest()))
}

/// The samples of a unit.
pub struct DecodedUnit<'a> {
    /// Unit number.
    pub index: u64,
    /// Position in the stream of the first sample.
    pub start: u64,
    /// Samples per element, K.
    pub count: usize,
    wanted: &'a [bool],
    samples: &'a [Vec<i32>],
    lost: &'a [bool],
}

impl<'a> DecodedUnit<'a> {
    /// The samples of an element, 24 bits, or `None` if the decoder was not
    /// asked for it.
    pub fn samples(&self, element: usize) -> Option<&'a [i32]> {
        match self.wanted.get(element) {
            Some(true) => Some(&self.samples[element][..self.count]),
            _ => None,
        }
    }

    /// Whether an element that was asked for is silent because its sound is
    /// lost. Never so for a unit that is not damaged.
    pub fn is_lost(&self, element: usize) -> bool {
        self.samples(element).is_some() && self.lost[element]
    }
}
