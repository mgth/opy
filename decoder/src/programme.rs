// SPDX-License-Identifier: Apache-2.0
// Copyright 2026 The OPY format authors

//! Section 6: PROGRAMME.

use crate::blocks::Fields;
use crate::level::HIGHEST;
use crate::memory::{push, with_capacity};
use crate::{Error, Head};
use alloc::vec::Vec;

const PROGRAMME: Error = Error::InvalidMetadata("PROGRAMME");

/// The coordinates of a grid.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum System {
    /// x to the right, y to the front, z upwards, from -1 to 1 in the room.
    Cartesian,
    /// Azimuth and elevation in turns, and distance.
    Polar,
}

/// What the integer codes of a source are worth (6.1): code / denominator.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[allow(missing_docs)]
pub struct Grid {
    pub system: System,
    pub position: [u32; 3],
    pub size: u32,
    pub gain: u32,
    pub scalar: u32,
}

/// The part of an element that depends on its kind (6.2).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[allow(missing_docs)]
pub enum Kind {
    Channel {
        /// A label of 6.2; 255 if unknown.
        label: u8,
        /// Azimuth and elevation, in 1/100 degree.
        pose: Option<[i64; 2]>,
    },
    Object,
    Ambisonic {
        order: u64,
        /// ACN component number.
        component: u64,
        normalisation: Normalisation,
    },
}

/// Normalisation of an ambisonic component.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[allow(missing_docs)]
pub enum Normalisation {
    Sn3d,
    N3d,
}

/// The description of an element (6.2).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[allow(missing_docs)]
pub struct Element<'a> {
    pub kind: Kind,
    /// Index in [`Programme::grids`].
    pub grid: usize,
    pub name: &'a str,
}

/// What a group of elements is for (6.3).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[allow(missing_docs)]
pub enum Role {
    Unstated,
    Dialogue,
    MusicAndEffects,
    AudioDescription,
    Commentary,
}

/// A group of elements (6.3).
#[derive(Debug, Clone, PartialEq, Eq)]
#[allow(missing_docs)]
pub struct Group<'a> {
    pub role: Role,
    /// BCP 47, may be empty; as written, not checked.
    pub language: &'a str,
    pub name: &'a str,
    /// Lowest and highest gain that a listener may apply, in 1/4 dB.
    pub gain_range: [i64; 2],
    pub elements: Vec<u8>,
}

/// A measurement of a presentation, or the level that its source states (6.3).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Measurement {
    /// 0 integrated loudness, 1 dialogue-gated loudness, 2 loudness range,
    /// 3 true peak, 5 dialogue level stated by the source, which is no measurement.
    /// Others are to be ignored, 4 included.
    pub kind: u64,
    /// In 1/100 of LKFS, LU or dBTP.
    pub value: i64,
}

/// Something that can be played (6.3).
#[derive(Debug, Clone, PartialEq, Eq)]
#[allow(missing_docs)]
pub struct Presentation<'a> {
    pub name: &'a str,
    /// As in [`Group`].
    pub language: &'a str,
    pub elements: Vec<u8>,
    pub measurements: Vec<Measurement>,
    /// The level that it claims for itself, 1 to 3, or 0 for none (section 10): see
    /// [`Head::for_presentation`].
    pub level: u8,
    /// The gains that it may be played with (section 9a).
    pub gains: Vec<GainUse<'a>>,
}

/// A sequence of gains, for listeners who want less dynamic range.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct GainUse<'a> {
    /// Its number in the GAINS blocks.
    pub sequence: u64,
    /// 1 light, 2 strong, 0 not stated.
    pub strength: u64,
    /// For the user; may be empty.
    pub label: &'a str,
}

/// What some elements were made from (6.4).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SourceStream<'a> {
    /// Its format.
    pub format: &'a str,
    /// Its audio was itself lossy.
    pub lossy: bool,
    /// Its samples were rounded before they were coded.
    pub rounded: bool,
    /// The element that holds each of its channels, in the order of the source.
    /// An element may come several times.
    pub elements: Vec<u8>,
}

/// The description of a programme (section 6).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Programme<'a> {
    /// Tool that wrote the stream.
    pub tool: &'a str,
    /// Sample of the picture clock at which sample 0 plays.
    pub start: i64,
    /// Numerator and denominator of the frame rate of the picture, if known.
    pub frame_rate: Option<[u64; 2]>,
    /// See 6.1.
    pub grids: Vec<Grid>,
    /// By element index.
    pub elements: Vec<Element<'a>>,
    /// See 6.3.
    pub groups: Vec<Group<'a>>,
    /// The first one is the default one.
    pub presentations: Vec<Presentation<'a>>,
    /// What the elements were made from (6.4).
    pub sources: Vec<SourceStream<'a>>,
}

impl<'a> Programme<'a> {
    /// Reads the payload of a PROGRAMME block. The memory it takes is bounded
    /// by a small multiple of the payload.
    pub fn parse(payload: &'a [u8], head: &Head) -> Result<Self, Error> {
        let count = head.elements();
        let mut fields = Fields::new(payload);
        let tool = fields.str()?;
        let start = fields.sv()?;
        let frame_rate = match [fields.uv()?, fields.uv()?] {
            [0, 0] => None,
            [_, 0] | [0, _] => return Err(PROGRAMME),
            rate => Some(rate),
        };
        let grids = list(&mut fields, grid)?;
        let mut elements = with_capacity(count)?;
        for _ in 0..count {
            elements.push(element(&mut fields.sized()?, grids.len())?);
        }
        let groups = list(&mut fields, |fields| group(fields, count))?;
        let presentations = list(&mut fields, |fields| presentation(fields, count))?;
        let sources = list(&mut fields, |fields| source(fields, count))?;
        Ok(Programme { tool, start, frame_rate, grids, elements, groups, presentations, sources })
    }

    /// The grid of an element, or `None` if there is no such element.
    pub fn grid_of(&self, element: usize) -> Option<&Grid> {
        self.grids.get(self.elements.get(element)?.grid)
    }
}

/// A count, then as many items, each after its length.
fn list<'a, T>(
    fields: &mut Fields<'a>,
    mut item: impl FnMut(&mut Fields<'a>) -> Result<T, Error>,
) -> Result<Vec<T>, Error> {
    let mut items = Vec::new();
    // Every item takes a byte at least, so a false count ends with the data.
    for _ in 0..fields.uv()? {
        push(&mut items, item(&mut fields.sized()?)?)?;
    }
    Ok(items)
}

fn grid(fields: &mut Fields) -> Result<Grid, Error> {
    let system = match fields.uv()? {
        0 => System::Cartesian,
        1 => System::Polar,
        _ => return Err(PROGRAMME),
    };
    let mut denominator = || match fields.uv()? {
        d @ 1..=0x100_0000 => Ok(d as u32),
        _ => Err(PROGRAMME),
    };
    Ok(Grid {
        system,
        position: [denominator()?, denominator()?, denominator()?],
        size: denominator()?,
        gain: denominator()?,
        scalar: denominator()?,
    })
}

fn element<'a>(fields: &mut Fields<'a>, grids: usize) -> Result<Element<'a>, Error> {
    let kind = fields.uv()?;
    let grid = fields.uv()?;
    if grid >= grids as u64 {
        return Err(PROGRAMME);
    }
    let name = fields.str()?;
    let kind = match kind {
        0 => {
            let label = match fields.uv()? {
                label @ (0..=23 | 25..=29) => label as u8,
                _ => 255,
            };
            let pose =
                if fields.flag(PROGRAMME)? { Some([fields.sv()?, fields.sv()?]) } else { None };
            Kind::Channel { label, pose }
        }
        1 => Kind::Object,
        2 => {
            let order = fields.uv()?;
            let component = fields.uv()?;
            let first = order.checked_mul(order).ok_or(PROGRAMME)?;
            if !(first..=first.saturating_add(2 * order)).contains(&component) {
                return Err(PROGRAMME);
            }
            let normalisation =
                if fields.flag(PROGRAMME)? { Normalisation::N3d } else { Normalisation::Sn3d };
            Kind::Ambisonic { order, component, normalisation }
        }
        _ => return Err(PROGRAMME),
    };
    Ok(Element { kind, grid: grid as usize, name })
}

/// A count, then as many different element indices.
fn element_list(fields: &mut Fields, count: usize) -> Result<Vec<u8>, Error> {
    let mut seen = [false; 255];
    let mut elements = Vec::new();
    for _ in 0..fields.uv()? {
        let element = fields.element(count)?;
        if core::mem::replace(&mut seen[element], true) {
            return Err(PROGRAMME);
        }
        push(&mut elements, element as u8)?;
    }
    Ok(elements)
}

fn group<'a>(fields: &mut Fields<'a>, count: usize) -> Result<Group<'a>, Error> {
    let role = match fields.uv()? {
        1 => Role::Dialogue,
        2 => Role::MusicAndEffects,
        3 => Role::AudioDescription,
        4 => Role::Commentary,
        _ => Role::Unstated,
    };
    let language = fields.str()?;
    let name = fields.str()?;
    let gain_range = [fields.sv()?, fields.sv()?];
    if gain_range[0] > gain_range[1] {
        return Err(PROGRAMME);
    }
    Ok(Group { role, language, name, gain_range, elements: element_list(fields, count)? })
}

fn presentation<'a>(fields: &mut Fields<'a>, count: usize) -> Result<Presentation<'a>, Error> {
    let name = fields.str()?;
    let language = fields.str()?;
    let elements = element_list(fields, count)?;
    let mut measurements = Vec::new();
    for _ in 0..fields.uv()? {
        let measurement = Measurement { kind: fields.uv()?, value: fields.sv()? };
        if matches!(measurement.kind, 0..=3 | 5) {
            push(&mut measurements, measurement)?;
        }
    }
    let level = match fields.rest() {
        [] => 0,
        _ => match fields.uv()? {
            level if level <= u64::from(HIGHEST) => level as u8,
            _ => return Err(PROGRAMME),
        },
    };
    let mut gains = Vec::new();
    if !fields.rest().is_empty() {
        for _ in 0..fields.uv()? {
            let mut field = fields.sized()?;
            let (sequence, strength) = (field.uv()?, field.uv()?);
            let scope = field.uv()?;
            let label = field.str()?;
            // That of a part of the presentation must not be applied to the whole.
            if scope == 0 {
                let strength = if strength > 2 { 0 } else { strength };
                push(&mut gains, GainUse { sequence, strength, label })?;
            }
        }
    }
    Ok(Presentation { name, language, elements, measurements, level, gains })
}

fn source<'a>(fields: &mut Fields<'a>, count: usize) -> Result<SourceStream<'a>, Error> {
    let format = fields.str()?;
    let flags = fields.uv()?;
    let mut elements = Vec::new();
    // Every channel takes a byte at least.
    for _ in 0..fields.uv()? {
        push(&mut elements, fields.element(count)? as u8)?;
    }
    Ok(SourceStream { format, lossy: flags & 1 != 0, rounded: flags & 2 != 0, elements })
}
