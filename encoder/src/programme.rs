// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright 2026 The OPY format authors

//! The PROGRAMME block (section 6): what the elements are, what their metadata
//! codes are worth, and which of them play together.

use std::collections::HashSet;
use std::ops::Range;

use language_tags::{LanguageTag, ValidationError};

use crate::block::{self, put_str, put_sv, put_uv, Budget, Reader, StreamError};
use crate::header::{HIGHEST_LEVEL, MAX_ELEMENTS};

/// Largest denominator of a grid.
const MAX_DENOMINATOR: u64 = 1 << 24;
/// Room coordinates. The sources read so far use no other system.
const CARTESIAN: u64 = 0;
const FIXED_CHANNEL: u64 = 0;
const OBJECT: u64 = 1;
/// Largest value that an `uv` states; twice the largest of an `sv`.
const MAX_UV: u64 = (1 << 63) - 1;

/// The denominators of the codes of a source (6.1), in room coordinates.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Grid {
    pub position: [u32; 3],
    pub size: u32,
    pub gain: u32,
    /// Importance, screen, depth, decorrelation and divergence.
    pub scalar: u32,
}

impl Grid {
    /// For elements that have no codes.
    pub const UNUSED: Grid = Grid {
        position: [1; 3],
        size: 1,
        gain: 1,
        scalar: 1,
    };
}

/// A label of a fixed channel (6.2).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Label(u8);

impl Label {
    /// Stands for every label that 6.2 does not list.
    pub const UNKNOWN: Label = Label(255);
    /// By code; empty where 6.2 lists nothing.
    const NAMES: [&'static str; 30] = [
        "L", "R", "C", "LFE", "Ls", "Rs", "Tfl", "Tfr", "Tsl", "Tsr", "Tbl", "Tbr", "Lsc", "Rsc",
        "Lb", "Rb", "Cb", "Tc", "Lsd", "Rsd", "Lw", "Rw", "Tfc", "LFE2", "", "Lh", "Rh", "Ch",
        "Lhs", "Rhs",
    ];

    /// The label with this code, or [`Label::UNKNOWN`].
    pub const fn from_code(code: u64) -> Label {
        match code {
            0..=23 | 25..=29 => Label(code as u8),
            _ => Label::UNKNOWN,
        }
    }

    /// Its name in 6.2, unless it is unknown.
    pub fn name(self) -> Option<&'static str> {
        Self::NAMES.get(usize::from(self.0)).copied()
    }

    /// The label with this name in 6.2, in the same case.
    pub fn from_name(name: &str) -> Option<Label> {
        let code = Self::NAMES
            .iter()
            .position(|&n| !n.is_empty() && n == name)?;
        Some(Label(code as u8))
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    Channel(Label),
    Object,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Element {
    pub kind: Kind,
    pub name: String,
}

impl From<Kind> for Element {
    /// Without a name.
    fn from(kind: Kind) -> Self {
        let name = String::new();
        Element { kind, name }
    }
}

/// What a group of elements is for (6.3).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Role {
    Unstated,
    Dialogue,
    MusicAndEffects,
    AudioDescription,
    Commentary,
}

/// Elements that belong together, whatever plays them (6.3).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Group {
    pub role: Role,
    /// BCP 47; empty if not stated.
    pub language: String,
    pub name: String,
    /// Lowest and highest gain that a listener may apply, in 1/4 dB (RE-4).
    pub gain_range: [i64; 2],
    pub elements: Vec<u8>,
}

impl Group {
    /// Whether it is a dialogue whose language is stated.
    fn speaks(&self) -> bool {
        self.role == Role::Dialogue && !self.language.is_empty()
    }
}

/// What a [`Measurement`] is about (LD-1), with its code in 6.3.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Measure {
    /// Integrated loudness, in LKFS.
    Integrated = 0,
    /// The same, of the dialogue. Never made here.
    Dialogue = 1,
    /// Loudness range, in LU.
    Range = 2,
    /// In dBTP.
    TruePeak = 3,
    /// The dialogue level that the source states, in LKFS: copied, not measured (LD-1a).
    Stated = 5,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Measurement {
    pub kind: Measure,
    /// In 1/100 of its unit.
    pub value: i64,
}

/// Something that can be played, complete by itself (LA-2).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Presentation {
    pub name: String,
    /// BCP 47; empty if not stated.
    pub language: String,
    /// Every element that it plays.
    pub elements: Vec<u8>,
    pub measurements: Vec<Measurement>,
    /// The level that it claims for itself (section 10), or 0 for none. The encoder
    /// finds it, whatever is given here.
    pub level: u8,
    /// The gains that it may be played with (section 9a).
    pub gains: Vec<GainUse>,
}

/// A sequence of gains, for listeners who want less dynamic range.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GainUse {
    /// Its number in the GAINS blocks.
    pub sequence: u64,
    /// 1 light, 2 strong, 0 not stated.
    pub strength: u64,
    pub label: String,
}

/// What some elements were made from (6.4).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SourceStream {
    /// As its reader names it (FI-2).
    pub format: String,
    /// Its audio was itself lossy (FI-2).
    pub lossy: bool,
    /// Its samples were rounded before they were coded (CQ-2a).
    pub rounded: bool,
    /// The element that holds each of its channels, in the order of the source.
    /// An element may come several times.
    pub elements: Vec<u8>,
}

impl SourceStream {
    /// Whose channels are these elements, each its own. A programme refuses the
    /// indices that do not fit.
    pub fn new(format: String, lossy: bool, elements: Range<usize>) -> Self {
        let elements = elements.map(|e| e.min(MAX_ELEMENTS) as u8).collect();
        SourceStream {
            format,
            lossy,
            rounded: false,
            elements,
        }
    }
}

/// One grid for all elements.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Programme {
    /// Sample of the picture clock at which sample 0 plays (TR-4).
    pub start: i64,
    /// Numerator and denominator of the frame rate of the picture, if known.
    pub frame_rate: Option<[u64; 2]>,
    pub grid: Grid,
    pub elements: Vec<Element>,
    pub groups: Vec<Group>,
    /// The first one is the default one. Without any, a player plays every
    /// element.
    pub presentations: Vec<Presentation>,
    pub sources: Vec<SourceStream>,
}

impl Programme {
    /// With nothing stated that the format can leave out.
    pub fn new(grid: Grid, elements: Vec<Element>) -> Self {
        Programme {
            start: 0,
            frame_rate: None,
            grid,
            elements,
            groups: vec![],
            presentations: vec![],
            sources: vec![],
        }
    }

    /// Why the format cannot state this programme, if it cannot.
    pub(crate) fn check(&self) -> Result<(), String> {
        let elements = self.elements.len();
        if !(1..=MAX_ELEMENTS).contains(&elements) {
            return Err(format!(
                "{elements} elements; the format takes 1 to {MAX_ELEMENTS}"
            ));
        }
        let Grid {
            position: [x, y, z],
            size,
            gain,
            scalar,
        } = self.grid;
        let outside = |&d: &u32| !(1..=MAX_DENOMINATOR).contains(&u64::from(d));
        if let Some(d) = [x, y, z, size, gain, scalar].into_iter().find(outside) {
            return Err(format!(
                "grid denominator {d}; it goes from 1 to {MAX_DENOMINATOR}"
            ));
        }
        let signed = -(1 << 62)..1 << 62;
        if !signed.contains(&self.start) {
            return Err(format!("start of {} samples; out of range", self.start));
        }
        if let Some(rate) = self.frame_rate {
            if rate.iter().any(|n| !(1..=MAX_UV).contains(n)) {
                return Err(format!(
                    "picture rate {}/{}; out of range",
                    rate[0], rate[1]
                ));
            }
        }
        for (i, group) in self.groups.iter().enumerate() {
            let [low, high] = group.gain_range;
            if low > high || !signed.contains(&low) || !signed.contains(&high) {
                return Err(format!("group {i}: gains from {low} to {high} quarter dB"));
            }
            check_list(&group.elements, elements).map_err(|e| format!("group {i}: {e}"))?;
            check_language(&group.language).map_err(|e| format!("group {i}: {e}"))?;
        }
        for (i, presentation) in self.presentations.iter().enumerate() {
            check_list(&presentation.elements, elements)
                .and_then(|()| check_language(&presentation.language))
                .map_err(|e| format!("presentation {i}: {e}"))?;
            let all = &presentation.measurements;
            let stated = all.iter().filter(|m| m.kind == Measure::Stated).count();
            if stated > 1 {
                return Err(format!(
                    "presentation {i}: {stated} levels stated by the source"
                ));
            }
            if all.len() > stated && !self.measurable(&presentation.elements) {
                return Err(format!(
                    "presentation {i}: measured, but not made only of channels whose place is \
                     known"
                ));
            }
            if u64::from(presentation.level) > HIGHEST_LEVEL {
                return Err(format!("presentation {i}: level {}", presentation.level));
            }
            let mut values = presentation.measurements.iter().map(|m| m.value);
            if let Some(value) = values.find(|value| !signed.contains(value)) {
                return Err(format!("presentation {i}: a measurement of {value}"));
            }
            for (k, gains) in presentation.gains.iter().enumerate() {
                let GainUse {
                    sequence, strength, ..
                } = *gains;
                if sequence > MAX_UV || strength > 2 {
                    return Err(format!(
                        "presentation {i}: gain sequence {sequence} of strength {strength}"
                    ));
                }
                let before = &presentation.gains[..k];
                if strength > 0 && before.iter().any(|other| other.strength == strength) {
                    return Err(format!(
                        "presentation {i}: two gain sequences of strength {strength}"
                    ));
                }
            }
        }
        for (i, source) in self.sources.iter().enumerate() {
            let missing = |&&e: &&u8| usize::from(e) >= elements;
            if let Some(e) = source.elements.iter().find(missing) {
                return Err(format!("source {i}: there is no element {e}"));
            }
        }
        Ok(())
    }

    /// Gives the presentations the dialogue level that their source states (6.3), in
    /// 1/100 LKFS, in place of any that they have: the level at the index of a source is
    /// that of the source. One gets it if it plays all the elements of that source and no
    /// other, and if no other such source states another level. A programme without
    /// presentations gets one that plays everything, if that one has a level. To be called
    /// while the elements are those of the input: two sources may be stored as the same ones.
    /// Says whether any presentation has a level.
    pub fn state_source_levels(&mut self, levels: &[Option<i64>]) -> bool {
        let members = |elements: &[u8]| -> HashSet<u8> { elements.iter().copied().collect() };
        let level_of = |elements: &[u8]| {
            let played = members(elements);
            let mut stated = (self.sources.iter().zip(levels))
                .filter(|(source, _)| members(&source.elements) == played)
                .filter_map(|(_, level)| *level);
            stated.next().filter(|level| stated.all(|l| l == *level))
        };
        if self.presentations.is_empty() {
            let everything: Vec<u8> = (0..=u8::MAX).take(self.elements.len()).collect();
            if level_of(&everything).is_some() {
                self.presentations.push(Presentation {
                    name: String::new(),
                    language: String::new(),
                    elements: everything,
                    measurements: vec![],
                    level: 0,
                    gains: vec![],
                });
            }
        }
        let mut any = false;
        for presentation in &mut self.presentations {
            let measurements = &mut presentation.measurements;
            measurements.retain(|m| m.kind != Measure::Stated);
            if let Some(value) = level_of(&presentation.elements) {
                let kind = Measure::Stated;
                measurements.push(Measurement { kind, value });
                any = true;
            }
        }
        any
    }

    /// Gives the presentations the gains of their source, by the rule of
    /// [`Self::state_source_levels`]: `uses`, by source.
    pub fn state_source_gains(&mut self, uses: &[Vec<GainUse>]) {
        let members = |elements: &[u8]| -> HashSet<u8> { elements.iter().copied().collect() };
        let of = |elements: &[u8]| {
            let played = members(elements);
            (self.sources.iter().zip(uses))
                .find(|(source, _)| members(&source.elements) == played)
                .map_or(vec![], |(_, uses)| uses.clone())
        };
        if self.presentations.is_empty() {
            let everything: Vec<u8> = (0..=u8::MAX).take(self.elements.len()).collect();
            if !of(&everything).is_empty() {
                self.presentations.push(Presentation {
                    name: String::new(),
                    language: String::new(),
                    elements: everything,
                    measurements: vec![],
                    level: 0,
                    gains: vec![],
                });
            }
        }
        for presentation in &mut self.presentations {
            presentation.gains = of(&presentation.elements);
        }
    }

    /// Whether a presentation of these elements can be measured (6.3): there are
    /// some, all fixed channels with a known label. The poses that could stand for
    /// one are not written here.
    pub(crate) fn measurable(&self, elements: &[u8]) -> bool {
        let known = |&e: &u8| {
            let element = self.elements.get(usize::from(e));
            matches!(element.map(|e| e.kind), Some(Kind::Channel(l)) if l != Label::UNKNOWN)
        };
        !elements.is_empty() && elements.iter().all(known)
    }

    /// For each element a number, the same for those that belong to the same
    /// presentations.
    pub fn memberships(&self) -> Vec<usize> {
        numbered((0..self.elements.len()).map(|element| self.played_by(element)))
    }

    /// The same, and the elements of one dialogue whose language is stated have a
    /// number of their own, even if only one presentation plays it. In coding
    /// groups apart, it can be taken to a file with other languages, and theirs be
    /// added to this one, without coding any sound again (INT-4).
    pub fn kinds(&self) -> Vec<usize> {
        numbered((0..self.elements.len()).map(|element| {
            let dialogues = self.groups.iter().filter(|g| g.speaks());
            let member = |g: &Group| g.elements.iter().any(|&e| usize::from(e) == element);
            let spoken: Vec<bool> = dialogues.map(member).collect();
            (self.played_by(element), spoken)
        }))
    }

    /// For each element, whether it is of a dialogue whose language is stated.
    pub fn spoken(&self) -> Vec<bool> {
        let mut spoken = vec![false; self.elements.len()];
        for &element in self
            .groups
            .iter()
            .filter(|g| g.speaks())
            .flat_map(|g| &g.elements)
        {
            spoken[usize::from(element)] = true;
        }
        spoken
    }

    /// For each presentation, whether it plays this element.
    pub fn played_by(&self, element: usize) -> Vec<bool> {
        let plays = |p: &Presentation| p.elements.iter().any(|&e| usize::from(e) == element);
        self.presentations.iter().map(plays).collect()
    }

    /// Charges what [`Self::read`] charges for this programme.
    pub(crate) fn charge(&self, budget: &mut Budget) -> Result<(), StreamError> {
        budget.charge(self.elements.len(), size_of::<Element>())?;
        for element in &self.elements {
            budget.charge(1, element.name.len())?;
        }
        for group in &self.groups {
            charge_item::<Group>(budget)?;
            budget.charge(1, group.language.len() + group.name.len())?;
            budget.charge(2, group.elements.len())?;
        }
        for presentation in &self.presentations {
            charge_item::<Presentation>(budget)?;
            budget.charge(1, presentation.language.len() + presentation.name.len())?;
            budget.charge(2, presentation.elements.len())?;
            budget.charge(
                2 * presentation.measurements.len(),
                size_of::<Measurement>(),
            )?;
            for gains in &presentation.gains {
                charge_item::<Option<GainUse>>(budget)?;
                budget.charge(1, gains.label.len())?;
            }
        }
        for source in &self.sources {
            charge_item::<SourceStream>(budget)?;
            budget.charge(1, source.format.len())?;
            budget.charge(2, source.elements.len())?;
        }
        Ok(())
    }

    /// The payload of the PROGRAMME block, or why the format cannot state this
    /// programme.
    pub fn write(&self) -> Result<Vec<u8>, String> {
        self.check()?;
        let mut out = vec![];
        put_str(
            &mut out,
            concat!(env!("CARGO_PKG_NAME"), " ", env!("CARGO_PKG_VERSION")),
        );
        put_sv(&mut out, self.start);
        for number in self.frame_rate.unwrap_or([0, 0]) {
            put_uv(&mut out, number);
        }

        put_uv(&mut out, 1);
        let mut grid = vec![];
        put_uv(&mut grid, CARTESIAN);
        let [x, y, z] = self.grid.position;
        for denominator in [x, y, z, self.grid.size, self.grid.gain, self.grid.scalar] {
            put_uv(&mut grid, u64::from(denominator));
        }
        put_sized(&mut out, &grid);

        for element in &self.elements {
            let mut field = vec![];
            let kind = match element.kind {
                Kind::Channel(_) => FIXED_CHANNEL,
                Kind::Object => OBJECT,
            };
            put_uv(&mut field, kind);
            put_uv(&mut field, 0); // grid
            put_str(&mut field, &element.name);
            if let Kind::Channel(Label(label)) = element.kind {
                put_uv(&mut field, u64::from(label));
                put_uv(&mut field, 0); // no pose
            }
            put_sized(&mut out, &field);
        }

        put_uv(&mut out, self.groups.len() as u64);
        for group in &self.groups {
            let mut field = vec![];
            put_uv(&mut field, group.role as u64);
            put_str(&mut field, &group.language);
            put_str(&mut field, &group.name);
            put_sv(&mut field, group.gain_range[0]);
            put_sv(&mut field, group.gain_range[1]);
            put_list(&mut field, &group.elements);
            put_sized(&mut out, &field);
        }
        put_uv(&mut out, self.presentations.len() as u64);
        for presentation in &self.presentations {
            let mut field = vec![];
            put_str(&mut field, &presentation.name);
            put_str(&mut field, &presentation.language);
            put_list(&mut field, &presentation.elements);
            put_uv(&mut field, presentation.measurements.len() as u64);
            for measurement in &presentation.measurements {
                put_uv(&mut field, measurement.kind as u64);
                put_sv(&mut field, measurement.value);
            }
            // One byte for every level: it can be written again once it is known.
            put_uv(&mut field, presentation.level.into());
            if !presentation.gains.is_empty() {
                put_uv(&mut field, presentation.gains.len() as u64);
            }
            for gains in &presentation.gains {
                let mut one = vec![];
                put_uv(&mut one, gains.sequence);
                put_uv(&mut one, gains.strength);
                put_uv(&mut one, 0); // of the whole presentation
                put_str(&mut one, &gains.label);
                put_sized(&mut field, &one);
            }
            put_sized(&mut out, &field);
        }
        put_uv(&mut out, self.sources.len() as u64);
        for source in &self.sources {
            let mut field = vec![];
            put_str(&mut field, &source.format);
            let flags = u64::from(source.lossy) | u64::from(source.rounded) << 1;
            put_uv(&mut field, flags);
            put_list(&mut field, &source.elements);
            put_sized(&mut out, &field);
        }
        Ok(out)
    }

    /// Reads back what [`Self::write`] writes, and refuses what it cannot
    /// keep: several grids and a channel pose. Languages are not
    /// checked: a registry of another date may know them.
    pub fn read(
        payload: &[u8],
        elements: usize,
        budget: &mut Budget,
    ) -> Result<Programme, StreamError> {
        let mut reader = Reader::new(payload);
        reader.str()?;
        let start = reader.sv()?;
        let frame_rate = match [reader.uv()?, reader.uv()?] {
            [0, 0] => None,
            [0, _] | [_, 0] => return Err(StreamError::Invalid("half a picture rate")),
            rate => Some(rate),
        };
        reader.uv_within(1, 1)?;
        let mut field = reader.sized()?;
        field.uv_within(CARTESIAN, CARTESIAN)?;
        let mut denominator = || Ok(field.uv_within(1, MAX_DENOMINATOR)? as u32);
        let grid = Grid {
            position: [denominator()?, denominator()?, denominator()?],
            size: denominator()?,
            gain: denominator()?,
            scalar: denominator()?,
        };
        budget.charge(elements, size_of::<Element>())?;
        let mut found = Vec::new();
        found
            .try_reserve_exact(elements)
            .map_err(|_| StreamError::OutOfMemory)?;
        for _ in 0..elements {
            let mut field = reader.sized()?;
            let kind = field.uv_within(FIXED_CHANNEL, OBJECT)?;
            field.uv_within(0, 0)?;
            let name = text(&mut field, budget)?;
            let kind = if kind == OBJECT {
                Kind::Object
            } else {
                let label = Label::from_code(field.uv()?);
                if field.uv_within(0, 1)? == 1 {
                    return Err(StreamError::Invalid("a channel pose is not read"));
                }
                Kind::Channel(label)
            };
            found.push(Element { kind, name });
        }
        let groups = items(&mut reader, budget, |field, budget| {
            let role = match field.uv()? {
                1 => Role::Dialogue,
                2 => Role::MusicAndEffects,
                3 => Role::AudioDescription,
                4 => Role::Commentary,
                _ => Role::Unstated,
            };
            let language = text(field, budget)?;
            let name = text(field, budget)?;
            let gain_range = [field.sv()?, field.sv()?];
            if gain_range[0] > gain_range[1] {
                return Err(StreamError::Invalid("a range of gains upside down"));
            }
            Ok(Group {
                role,
                language,
                name,
                gain_range,
                elements: list(field, elements, budget)?,
            })
        })?;
        let presentations = items(&mut reader, budget, |field, budget| {
            Ok(Presentation {
                name: text(field, budget)?,
                language: text(field, budget)?,
                elements: list(field, elements, budget)?,
                measurements: measurements(field, budget)?,
                // One that ends before this field claims none.
                level: match field.rest() {
                    [] => 0,
                    _ => field.uv_within(0, HIGHEST_LEVEL)? as u8,
                },
                gains: match field.rest() {
                    [] => vec![],
                    _ => items(field, budget, |field, budget| {
                        let (sequence, strength) = (field.uv()?, field.uv()?);
                        let scope = field.uv()?;
                        let label = text(field, budget)?;
                        // One for a part of the presentation is ignored.
                        Ok((scope == 0).then_some(GainUse {
                            sequence,
                            strength: if strength > 2 { 0 } else { strength },
                            label,
                        }))
                    })?
                    .into_iter()
                    .flatten()
                    .collect(),
                },
            })
        })?;
        let sources = items(&mut reader, budget, |field, budget| {
            let format = text(field, budget)?;
            let flags = field.uv()?;
            Ok(SourceStream {
                format,
                lossy: flags & 1 != 0,
                rounded: flags & 2 != 0,
                elements: indices(field, u64::MAX, elements, budget)?,
            })
        })?;
        Ok(Programme {
            start,
            frame_rate,
            grid,
            elements: found,
            groups,
            presentations,
            sources,
        })
    }
}

/// For each item the number of its value, in the order in which they come.
fn numbered<T: PartialEq>(items: impl Iterator<Item = T>) -> Vec<usize> {
    let mut known: Vec<T> = vec![];
    items
        .map(|item| {
            known.iter().position(|k| *k == item).unwrap_or_else(|| {
                known.push(item);
                known.len() - 1
            })
        })
        .collect()
}

/// A language that the IANA registry knows, in its usual case. BCP 47 (LA-1).
pub fn language(tag: &str) -> Result<String, String> {
    let refused = |e: String| format!("language {tag:?}: {e} (BCP 47 is asked for, as in fr-CA)");
    // The library lets some of these through, as in x-commentary and x-a--b.
    let well_formed =
        |s: &str| (1..=8).contains(&s.len()) && s.bytes().all(|b| b.is_ascii_alphanumeric());
    if !tag.split('-').all(well_formed) {
        return Err(refused("each part has 1 to 8 letters or digits".into()));
    }
    let parsed = LanguageTag::parse(tag).map_err(|e| refused(e.to_string()))?;
    check_registry(&parsed).map_err(|e| refused(e.to_string()))?;
    // The library takes all that sorts between qaa and qtz for private use.
    let primary = parsed.primary_language();
    if primary.starts_with('q') && primary.len() != 3 && primary != "qu" {
        return Err(refused("the language is not in the registry".into()));
    }
    // It also takes an extended language after any language that begins like
    // the right one: yue goes with zh, not with zha.
    if let (Some(extended), 3) = (parsed.extended_language(), primary.len()) {
        let shorter = LanguageTag::parse(&format!("{}-{extended}", &primary[..2]));
        if shorter.is_ok_and(|t| t.validate().is_ok()) {
            return Err(refused(format!("{extended} is not used with {primary}")));
        }
    }
    Ok(parsed.into_string())
}

/// What makes a tag valid in section 2.2.9 of RFC 5646. The library asks for more:
/// it refuses a variant that does not follow its prefix in the registry to the
/// letter, as in sl-IT-rozaj. The prefix is only advice.
fn check_registry(tag: &LanguageTag) -> Result<(), ValidationError> {
    let variants: Vec<&str> = tag.variant_subtags().collect();
    if variants.is_empty() {
        return tag.validate();
    }
    let others = [
        Some(tag.full_language()),
        tag.script(),
        tag.region(),
        // In the place of the variants, one that goes with any language: without it,
        // zh-min-nan-fonipa would leave zh-min-nan, an old tag that is taken whole.
        Some("fonipa"),
        tag.extension(),
        tag.private_use(),
    ];
    let others: Vec<&str> = others.into_iter().flatten().collect();
    let parsed = |text: &str| LanguageTag::parse(text).expect("parts of a tag that parsed");
    parsed(&others.join("-")).validate()?;
    for (i, variant) in variants.iter().enumerate() {
        if variants[..i].contains(variant) {
            return Err(ValidationError::DuplicateVariant);
        }
        match parsed(&format!("und-{variant}")).validate() {
            Ok(()) | Err(ValidationError::WrongVariantPrefix) => {}
            refusal => return refusal,
        }
    }
    Ok(())
}

/// An empty text states no language.
fn check_language(tag: &str) -> Result<(), String> {
    if tag.is_empty() {
        return Ok(());
    }
    language(tag).map(|_| ())
}

/// Element indices must name elements, each one once.
fn check_list(list: &[u8], elements: usize) -> Result<(), String> {
    let mut seen = [false; MAX_ELEMENTS + 1];
    for &element in list {
        let index = usize::from(element);
        if index >= elements {
            return Err(format!("there is no element {element}"));
        }
        if std::mem::replace(&mut seen[index], true) {
            return Err(format!("element {element} is named twice"));
        }
    }
    Ok(())
}

/// One entry of a list up to twice as long as needed, as [`push`] makes them.
fn charge_item<T>(budget: &mut Budget) -> Result<(), StreamError> {
    budget.charge(2, size_of::<T>())
}

/// Adds an item to a list whose room doubles when it is full, from one on: a
/// list grown by `Vec` alone starts with more.
fn push<T>(list: &mut Vec<T>, item: T) -> Result<(), StreamError> {
    if list.len() == list.capacity() {
        list.try_reserve_exact(list.len().max(1))
            .map_err(|_| StreamError::OutOfMemory)?;
    }
    list.push(item);
    Ok(())
}

/// A text, copied.
fn text(reader: &mut Reader, budget: &mut Budget) -> Result<String, StreamError> {
    let text = reader.str()?;
    budget.charge(1, text.len())?;
    block::owned(text)
}

/// A count, then as many structures, each after its length.
fn items<T>(
    reader: &mut Reader,
    budget: &mut Budget,
    mut item: impl FnMut(&mut Reader, &mut Budget) -> Result<T, StreamError>,
) -> Result<Vec<T>, StreamError> {
    let mut found = Vec::new();
    // Each takes a byte at least, so a false count ends with the data.
    for _ in 0..reader.uv()? {
        let mut field = reader.sized()?;
        charge_item::<T>(budget)?;
        push(&mut found, item(&mut field, budget)?)?;
    }
    Ok(found)
}

/// A count, then as many measurements. Other kinds are ignored.
fn measurements(reader: &mut Reader, budget: &mut Budget) -> Result<Vec<Measurement>, StreamError> {
    let mut found = Vec::new();
    // Each takes a byte at least, so a false count ends with the data.
    for _ in 0..reader.uv()? {
        let kind = match reader.uv()? {
            0 => Some(Measure::Integrated),
            1 => Some(Measure::Dialogue),
            2 => Some(Measure::Range),
            3 => Some(Measure::TruePeak),
            5 => Some(Measure::Stated),
            _ => None,
        };
        let value = reader.sv()?;
        if let Some(kind) = kind {
            charge_item::<Measurement>(budget)?;
            push(&mut found, Measurement { kind, value })?;
        }
    }
    Ok(found)
}

/// A count, `most` or less, then as many element indices.
fn indices(
    reader: &mut Reader,
    most: u64,
    elements: usize,
    budget: &mut Budget,
) -> Result<Vec<u8>, StreamError> {
    let count = reader.uv_within(0, most)?;
    let mut found = Vec::new();
    // Each takes a byte at least, so a false count ends with the data.
    for _ in 0..count {
        charge_item::<u8>(budget)?;
        push(&mut found, reader.uv_within(0, elements as u64 - 1)? as u8)?;
    }
    Ok(found)
}

/// The same, each one different.
fn list(reader: &mut Reader, elements: usize, budget: &mut Budget) -> Result<Vec<u8>, StreamError> {
    let found = indices(reader, elements as u64, elements, budget)?;
    check_list(&found, elements).map_err(|_| StreamError::Invalid("an element named twice"))?;
    Ok(found)
}

fn put_list(out: &mut Vec<u8>, elements: &[u8]) {
    put_uv(out, elements.len() as u64);
    for &element in elements {
        put_uv(out, u64::from(element));
    }
}

/// Appends a structure preceded by its length in bytes.
pub fn put_sized(out: &mut Vec<u8>, field: &[u8]) {
    put_uv(out, field.len() as u64);
    out.extend_from_slice(field);
}

#[cfg(test)]
mod tests {
    use super::*;

    fn programme() -> Programme {
        let grid = Grid {
            position: [31, 31, 15],
            size: 31,
            gain: 1,
            scalar: 32,
        };
        let elements = vec![fixed(3), Kind::Object.into()];
        Programme::new(grid, elements)
    }

    fn fixed(label: u64) -> Element {
        Kind::Channel(Label::from_code(label)).into()
    }

    fn read_back(payload: &[u8], elements: usize) -> Result<Programme, StreamError> {
        Programme::read(payload, elements, &mut Budget::new(u64::MAX))
    }

    #[test]
    fn mandatory_fields() {
        let written = programme().write().unwrap();
        assert_eq!(read_back(&written, 2), Ok(programme()));
        // Nothing may be missing, the three last counts included.
        for length in 0..written.len() {
            assert!(read_back(&written[..length], 2).is_err(), "{length}");
        }
        // Later fields are ignored.
        let longer = [&written[..], &[7]].concat();
        assert_eq!(read_back(&longer, 2), Ok(programme()));

        let end = written.len();
        for count in [end - 3, end - 2, end - 1] {
            let mut with = written.clone();
            with[count] = 1;
            assert!(read_back(&with, 2).is_err());
        }
    }

    #[test]
    fn picture_rate_and_pose() {
        let written = programme().write().unwrap();
        // After the text and the start.
        let mut reader = Reader::new(&written);
        reader.str().unwrap();
        reader.sv().unwrap();
        let rate = written.len() - reader.rest().len();
        for (numerator, denominator, valid) in [(25, 1, true), (25, 0, false), (0, 1, false)] {
            let mut with = written.clone();
            (with[rate], with[rate + 1]) = (numerator, denominator);
            assert_eq!(read_back(&with, 2).is_ok(), valid);
        }
        // The channel: its length, then five bytes, the last one for no pose.
        let channel = [5, 0, 0, 0, 3, 0];
        let at = written.windows(6).position(|w| w == channel).unwrap();
        for pose in [1, 2] {
            let mut with = written.clone();
            with[at + 5] = pose;
            assert!(read_back(&with, 2).is_err());
        }
    }

    #[test]
    fn labels_that_are_not_listed() {
        for (label, read) in [(23, 23), (24, 255), (29, 29), (30, 255), (300, 255)] {
            assert_eq!(Label::from_code(label), Label(read), "{label}");
        }
        // Above a byte.
        let written = programme().write().unwrap();
        let channel = [5, 0, 0, 0, 3, 0];
        let at = written.windows(6).position(|w| w == channel).unwrap();
        let mut with = written[..at].to_vec();
        with.extend([6, 0, 0, 0, 0xAC, 0x02, 0]);
        with.extend(&written[at + 6..]);
        let found = read_back(&with, 2).unwrap();
        assert_eq!(found.elements[0], fixed(255));
    }

    #[test]
    fn names_of_labels() {
        for (name, code) in [("L", 0), ("LFE", 3), ("LFE2", 23), ("Lh", 25), ("Rhs", 29)] {
            assert_eq!(Label::from_name(name), Some(Label(code)), "{name}");
        }
        for name in ["", "lfe", "M", "L "] {
            assert_eq!(Label::from_name(name), None, "{name}");
        }
    }

    fn full() -> Programme {
        let mut full = programme();
        full.elements[1].name = "voice".into();
        full.start = -86_400;
        full.frame_rate = Some([24_000, 1001]);
        for lossy in [true, false] {
            full.sources.push(SourceStream {
                format: "some format".into(),
                lossy,
                rounded: !lossy,
                elements: vec![1, 0, 1],
            });
        }
        let roles = [
            Role::Unstated,
            Role::Dialogue,
            Role::MusicAndEffects,
            Role::AudioDescription,
            Role::Commentary,
        ];
        full.groups = roles
            .map(|role| Group {
                role,
                language: "fr-CA".into(),
                name: "voix".into(),
                gain_range: [-24, 12],
                elements: vec![1],
            })
            .into();
        let measures = [
            Measure::Integrated,
            Measure::Dialogue,
            Measure::Range,
            Measure::TruePeak,
        ];
        let measured = measures.into_iter().zip([-2712, -2500, 1230, 18]);
        let measurements: Vec<_> = measured
            .map(|(kind, value)| Measurement { kind, value })
            .collect();
        for (elements, measurements) in [(vec![0], measurements), (vec![0, 1], vec![])] {
            full.presentations.push(Presentation {
                name: "Français".into(),
                language: "fr-CA".into(),
                elements,
                measurements,
                level: 2,
                gains: [(3, 1), (4, 2), (MAX_UV, 0), (0, 0)]
                    .map(|(sequence, strength)| GainUse {
                        sequence,
                        strength,
                        label: "nuit".into(),
                    })
                    .into(),
            });
        }
        full
    }

    #[test]
    fn every_field_comes_back() {
        let written = full().write().unwrap();
        assert_eq!(read_back(&written, 2), Ok(full()));
        for length in 0..written.len() {
            assert!(read_back(&written[..length], 2).is_err(), "{length}");
        }
        // The memory counted beforehand is what reading takes.
        let mut spent = 0;
        while full().charge(&mut Budget::new(spent)).is_err() {
            spent += 1;
        }
        assert!(Programme::read(&written, 2, &mut Budget::new(spent)).is_ok());
        assert!(Programme::read(&written, 2, &mut Budget::new(spent - 1)).is_err());
    }

    #[test]
    fn what_the_format_cannot_state() {
        assert_eq!(full().check(), Ok(()));
        let changes: [fn(&mut Programme); 17] = [
            |p| p.elements.clear(),
            |p| p.grid.gain = 0,
            |p| p.start = 1 << 62,
            |p| p.frame_rate = Some([25, 0]),
            |p| p.frame_rate = Some([1 << 63, 1]),
            |p| p.groups[0].gain_range = [1, 0],
            |p| p.groups[0].elements = vec![2],
            |p| p.presentations[0].elements = vec![0, 0],
            |p| p.presentations[1].elements = vec![255],
            |p| p.sources[1].elements = vec![0, 2],
            |p| p.presentations[0].measurements[0].value = 1 << 62,
            // Measured, with an object, nothing, or a channel that may be anywhere.
            |p| p.presentations[0].elements = vec![0, 1],
            |p| p.presentations[0].elements.clear(),
            |p| p.elements[0].kind = Kind::Channel(Label::UNKNOWN),
            |p| p.presentations[0].gains[2].sequence = MAX_UV + 1,
            |p| p.presentations[0].gains[2].strength = 3,
            |p| p.presentations[0].gains[2].strength = 1,
        ];
        for (i, change) in changes.iter().enumerate() {
            let mut changed = full();
            change(&mut changed);
            assert!(changed.check().is_err(), "{i}");
            assert!(changed.write().is_err(), "{i}");
        }
        let mut limits = full();
        limits.start = -(1 << 62);
        limits.frame_rate = Some([(1 << 63) - 1, 1]);
        limits.groups[0].gain_range = [-(1 << 62), (1 << 62) - 1];
        assert_eq!(limits.check(), Ok(()));
        assert_eq!(read_back(&limits.write().unwrap(), 2), Ok(limits));
    }

    #[test]
    fn languages_that_can_be_stated() {
        let changes: [fn(&mut Programme, &str); 2] = [
            |p, tag| p.groups[0].language = tag.into(),
            |p, tag| p.presentations[1].language = tag.into(),
        ];
        for change in changes {
            for tag in " fr en-US zh-Hant-TW de-ch qaa qu x-studio x-a-b2 en-x-studio zh-yue \
                        sgn-ase i-klingon de-1996 en-u-ca-gregory en-gb-oed sl-IT-rozaj-biske-1994 \
                        en-Latn-CA-newfound de-1996-u-co-phonebk-x-studio de-1901-1996 \
                        zh-min-nan zh-yue-fonipa fr-fonipa-x-studio"
                .split(' ')
            {
                let mut given = full();
                change(&mut given, tag);
                let written = given.write().unwrap();
                assert_eq!(read_back(&written, 2), Ok(given), "{tag}");
            }
            for tag in "en_US fre en-UK qq qaaaa .fr - en- -en en--US x x- X-en- x-a--b \
                        x-commentary x-é en-x en-x- en-x-commentary en-a en-a-bb-a-cc \
                        zha-yue fr-yue de-1996-1996 de-DE-1996-1901-1996 de-1997 sl-IT-rozaj-nowhere \
                        en-UK-newfound de-1996-u-aa-u-bb de-1996-x-commentary \
                        zh-min-nan-fonipa zh-min-fonipa no-bok-fonipa no-nyn-fonipa \
                        zh-min-nan-rozaj zh-min-nan-fonipa-x-studio"
                .split(' ')
            {
                let mut given = full();
                change(&mut given, tag);
                let refusal = given.write().unwrap_err();
                assert!(refusal.contains("BCP 47"), "{tag}: {refusal}");
            }
        }
    }

    #[test]
    fn measurements_of_other_kinds() {
        let payload = [3, 0, 1, 4, 5, 2, 6];
        let budget = &mut Budget::new(u64::MAX);
        let found = measurements(&mut Reader::new(&payload), budget).unwrap();
        let integrated = |value| Measurement {
            kind: Measure::Integrated,
            value,
        };
        let range = Measurement {
            kind: Measure::Range,
            value: 3,
        };
        assert_eq!(found, [integrated(-1), range]);
        assert!(measurements(&mut Reader::new(&payload[..6]), budget).is_err());
    }

    /// A list that names each element once has a known limit.
    #[test]
    fn lists_longer_than_the_elements() {
        let mut payload = vec![];
        put_uv(&mut payload, 4096);
        payload.resize(payload.len() + 4096, 0);
        let refused = |count| {
            let budget = &mut Budget::new(count);
            list(&mut Reader::new(&payload), 1, budget).unwrap_err()
        };
        assert_eq!(refused(0), refused(u64::MAX));
        assert!(matches!(refused(0), StreamError::Invalid(_)));
        // The channels of a source may share an element.
        let budget = &mut Budget::new(u64::MAX);
        let found = indices(&mut Reader::new(&payload), u64::MAX, 1, budget);
        assert_eq!(found, Ok(vec![0; 4096]));
    }

    /// Lists take no more than what is charged for them.
    #[test]
    fn room_of_the_lists() {
        for count in [1, 2, 3, 5, 9, 200] {
            let mut given = programme();
            given.elements = vec![fixed(0); count];
            let all: Vec<u8> = (0..count as u8).collect();
            given.presentations = vec![
                Presentation {
                    name: String::new(),
                    language: String::new(),
                    elements: all,
                    measurements: vec![],
                    level: 0,
                    gains: vec![],
                };
                count
            ];
            let read = read_back(&given.write().unwrap(), count).unwrap();
            assert_eq!(read, given);
            let presentations = &read.presentations;
            assert!(presentations.capacity() <= 2 * count);
            for presentation in presentations {
                assert!(presentation.elements.capacity() <= 2 * count);
            }
        }
    }

    #[test]
    fn elements_that_always_play_together() {
        let mut programme = full();
        programme.elements = vec![fixed(0); 5];
        programme.presentations[0].elements = vec![4, 0, 1];
        programme.presentations[1].elements = vec![2, 0, 1];
        // 3 plays in none.
        assert_eq!(programme.memberships(), [0, 0, 1, 2, 3]);
        programme.presentations.clear();
        assert_eq!(programme.memberships(), [0; 5]);
    }
}
