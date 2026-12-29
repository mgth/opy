// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright 2026 The OPY format authors

//! From samples to a file.

use std::io::{self, Write};

use crate::analysis::phase::step_phase;
use crate::analysis::prediction::{self, Fits, Limits, Start};
use crate::block::{self, put_block, put_unit, put_uv, seal_blocks, StreamError, UnitChecks};
use crate::coefficients::MAX_ORDER;
use crate::cross::{self, References};
use crate::decoder::{decode_unit, MAX_UNIT_SAMPLES};
use crate::element::{self, Layout};
use crate::filter::FilterShape;
use crate::header::{Header, HIGHEST_LEVEL, MAX_ELEMENTS};
use crate::level::{self, Bounds, Content, Needs};
use crate::output::Output;
use crate::pipeline::{ordered, SpawnError, MAX_THREADS};
use crate::programme::Programme;
use crate::scene::Scene;
use crate::source::Source;
use crate::steps::Steps;
use crate::units::{Place, Units};

/// How much work the adaptive filters ask of the decoder. The bitrate figures
/// are in LL-M.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Profile {
    /// No adaptive filter.
    Simple,
    /// Two filters, of 32 and 16 taps.
    Medium,
    /// Three filters, of 256, 32 and 16 taps.
    Full,
}

impl Profile {
    pub fn filters(self) -> Vec<FilterShape> {
        let taps: &[usize] = match self {
            Profile::Simple => &[],
            Profile::Medium => &[32, 16],
            Profile::Full => &[256, 32, 16],
        };
        taps.iter()
            .map(|&taps| FilterShape { taps, rate: 330 })
            .collect()
    }
}

/// Joint-coding groups (INT-3).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Groups {
    /// Chosen from the signals, with at most this many elements each. Elements of
    /// different [`kinds`](crate::programme::Programme::kinds) never go together.
    Automatic { largest: usize },
    /// The group of each element. All elements of a group must belong to the
    /// same presentations (INT-4).
    Given(Vec<u8>),
}

#[derive(Debug, Clone)]
pub struct Settings {
    pub profile: Profile,
    /// `None`: no prediction between elements anywhere, and a header that says
    /// so (INT-2d).
    pub cross_prediction: Option<CrossSettings>,
    /// Samples per unit; half a second if `None`, or one at an odd sample rate.
    pub unit_size: Option<usize>,
    /// Samples where a unit must begin, besides those that follow from the unit
    /// size: the stream can be cut there, and joined to another one.
    pub cuts: Vec<u64>,
    /// The level to claim (section 10), or 0 for none. Automatic groups are kept
    /// within its bounds; a stream that goes beyond another one is refused. If
    /// `None`: the lowest level that the stream meets. In both cases the number of
    /// references is kept within the bound of the level claimed.
    pub level: Option<u8>,
    /// Samples per prediction block; 100 ms if `None`.
    pub block_size: Option<usize>,
    /// Most own coefficients per block.
    pub order: usize,
    /// At most [`MAX_THREADS`]; 0 counts as 1.
    pub threads: usize,
}

#[derive(Debug, Clone)]
pub struct CrossSettings {
    pub groups: Groups,
    /// Most references per element and block. The level may allow fewer, see
    /// [`Settings::level`].
    pub references: usize,
}

impl Settings {
    /// Samples per unit at this sample rate.
    pub fn unit_size(&self, sample_rate: u32) -> usize {
        let second = sample_rate as usize;
        // A whole number of samples that also lasts a whole number of frames on an
        // IEC 61937 link of a usual rate.
        let usual = if second.is_multiple_of(2) {
            second / 2
        } else {
            second
        };
        self.unit_size.unwrap_or(usual)
    }

    /// The units of a source of `total` samples. Refuses a cut outside it.
    pub fn units(&self, sample_rate: u32, total: u64) -> Result<Units, Error> {
        Units::with_cuts(self.unit_size(sample_rate), total, &self.cuts).map_err(Error::Refused)
    }
}

impl Default for CrossSettings {
    /// The limits that GR-M found to cost little.
    fn default() -> Self {
        CrossSettings {
            groups: Groups::Automatic { largest: 8 },
            references: 4,
        }
    }
}

impl Default for Settings {
    fn default() -> Self {
        Settings {
            profile: Profile::Simple,
            cross_prediction: cross::AVAILABLE.then(CrossSettings::default),
            unit_size: None,
            cuts: vec![],
            level: None,
            block_size: None,
            order: 24,
            threads: 1,
        }
    }
}

#[derive(Debug)]
pub enum Error {
    /// The settings or the source do not fit the format.
    Refused(String),
    Read(io::Error),
    Write(io::Error),
    /// The system did not start a worker thread.
    Thread(io::Error),
    /// A unit did not decode to its samples: a bug in this encoder.
    Check {
        unit: u64,
        cause: Option<StreamError>,
    },
}

impl std::fmt::Display for Error {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Error::Refused(reason) => f.write_str(reason),
            Error::Read(error) => write!(f, "cannot read the input: {error}"),
            Error::Write(error) => write!(f, "cannot write the output: {error}"),
            Error::Thread(error) => write!(f, "cannot start a worker thread: {error}"),
            Error::Check { unit, cause: None } => {
                write!(
                    f,
                    "unit {unit} does not decode to its samples (encoder bug)"
                )
            }
            Error::Check {
                unit,
                cause: Some(cause),
            } => {
                write!(f, "unit {unit} does not decode (encoder bug): {cause}")
            }
        }
    }
}

impl std::error::Error for Error {}

impl From<SpawnError> for Error {
    fn from(error: SpawnError) -> Self {
        Error::Thread(error.0)
    }
}

/// What was written.
#[derive(Debug, Clone)]
pub struct Report {
    /// With the size of the largest unit.
    pub header: Header,
    /// The HEAD block of this header, then PROGRAMME if there is one: as long as those
    /// written, which do not state that size, and whose presentations may claim a level
    /// too high or none because of it. It is only known at the end. The caller may write
    /// these in their place, just after the signature.
    pub head: Vec<u8>,
    /// Of the stream; a container adds its own.
    pub bytes: u64,
    /// Of which PROGRAMME, MOTION and SOURCE.
    pub metadata_bytes: u64,
}

/// Encodes the whole source into a file of the format. See [`encode_to`].
pub fn encode(
    source: &mut (dyn Source + Send),
    scene: Option<&Scene>,
    mut output: &mut (dyn Write + Send),
    settings: &Settings,
) -> Result<Report, Error> {
    encode_to(source, scene, &mut output, settings)
}

/// Encodes the whole source, with its metadata if there is any, for any output: a
/// file of the format, or a [`Matroska`](crate::output::Matroska) track. The bytes
/// do not depend on the number of threads.
///
/// Every unit is decoded again and compared before it is written. Memory holds
/// one unit per thread and a few coded units, whatever the length; the metadata
/// was coded beforehand and is all in memory.
pub fn encode_to(
    source: &mut (dyn Source + Send),
    scene: Option<&Scene>,
    output: &mut (dyn Output + Send),
    settings: &Settings,
) -> Result<Report, Error> {
    let Plan { mut header, units } = plan(source, settings)?;
    let asked = settings.level.and_then(level::bounds);
    if let Some(scene) = scene {
        let cut = (
            scene.programme.elements.len(),
            scene.sample_rate,
            &scene.places,
        );
        let given = (header.elements(), header.sample_rate, &units);
        if cut != given {
            return Err(Error::Refused(
                "the metadata was cut for other samples, sample rate or units".into(),
            ));
        }
    }
    // Playing one presentation never requires decoding elements of another
    // (INT-4).
    let memberships = match scene {
        Some(scene) => scene.programme.memberships(),
        None => vec![0; header.elements()],
    };
    let spoken = spoken(scene);
    header.groups = match settings.cross_prediction.as_ref().map(|c| &c.groups) {
        // They have no effect then; the rule holds all the same.
        None => memberships.iter().map(|&m| m as u8).collect(),
        Some(Groups::Given(groups)) => {
            check_groups(groups, &memberships).map_err(Error::Refused)?;
            groups.clone()
        }
        Some(Groups::Automatic { largest }) => {
            let largest = asked.map_or(*largest, |level| (*largest).min(level.group as usize));
            // A dialogue is kept apart too, for the languages to come.
            let kinds = scene.map_or(memberships, |scene| scene.programme.kinds());
            choose_groups(source, &header, &units, settings, largest, &kinds, &spoken)?
        }
    };
    let references = settings
        .cross_prediction
        .as_ref()
        .map_or(0, |c| c.references);
    let mut described = scene.map(|scene| scene.programme.clone());
    let write_programme = |programme: Option<&Programme>| {
        let mut block = vec![];
        if let Some(programme) = programme {
            let payload = programme.write().map_err(Error::Refused)?;
            put_block(&mut block, block::PROGRAMME, &payload);
        }
        Ok::<_, Error>(block)
    };
    let mut content = Content {
        events: scene.map_or(&[], |s| &s.most_events),
        configuration: write_programme(described.as_ref())?.len(),
        references: &[],
        unit_bytes: 0,
    };
    let needs = Needs::new(&header, &units, &content);
    let limits_at = |level: Option<&Bounds>| Limits {
        order: settings.order,
        references: level.map_or(references, |level| {
            references.min(level.references as usize)
        }),
    };
    let candidates = match settings.level {
        Some(level) => level..=level,
        None => 1..=HIGHEST_LEVEL as u8,
    };
    header.level = 0;
    for level in candidates {
        let Some(bounds) = level::bounds(level) else {
            continue; // 0, which has none
        };
        let mut reason = needs.beyond(bounds);
        if reason.is_none() {
            let limits = limits_at(Some(bounds));
            let most = bounds.unit_bytes;
            let too_large = too_large(source, scene, &header, &units, settings, limits, most)?;
            reason =
                too_large.map(|bytes| format!("{bytes} bytes in a unit, and it allows {most}"));
        }
        match reason {
            None => {
                header.level = level;
                break;
            }
            Some(reason) if settings.level.is_some() => {
                return Err(Error::Refused(format!(
                    "level {level}: the stream has {reason}"
                )));
            }
            Some(_) => {}
        }
    }
    let claimed = level::bounds(header.level);
    let limits = limits_at(claimed);
    let most_bytes = claimed.map_or(u64::MAX, |level| level.unit_bytes);

    // The presentations claim what they are sure to meet, and what they meet once the
    // units are coded.
    let samples = header.elements() as u64 * header.unit_size as u64;
    let metadata = scene.and_then(|scene| scene.units.iter().map(Vec::len).max());
    let largest = level::audio_bytes(header.elements() as u64, samples);
    let allowed = vec![limits.references; header.elements()];
    content.references = &allowed;
    content.unit_bytes = (largest + metadata.unwrap_or(0) as u64).min(most_bytes);
    claim_levels(described.as_mut(), &header, &units, &content);
    let programme = write_programme(described.as_ref())?;

    let mut start = block::SIGNATURE.to_vec();
    let head = header.write();
    put_block(&mut start, block::HEAD, &head);
    let checks = UnitChecks::of(&head).expect("a header just written");
    let mut metadata_bytes = 0;
    if let Some(scene) = scene {
        start.extend(&programme);
        metadata_bytes = programme.len() as u64;
        metadata_bytes += scene.units.iter().map(|u| u.len() as u64).sum::<u64>();
    }
    let started = output.start(&header, described.as_ref(), &start);
    started.map_err(Error::Write)?;
    let mut bytes = start.len() as u64;
    let mut largest_unit = 0;
    let mut used = vec![0; header.elements()];

    ordered(
        settings.threads,
        units.count(),
        |index| read_unit(source, &header, &units, index),
        |index, (place, samples)| {
            let metadata = scene.map_or(&[][..], |scene| &scene.units[index as usize]);
            let (payload, used) =
                encode_unit(&header, checks, place, &samples, limits, metadata, &spoken);
            check(&header, checks, place, &payload, &samples)?;
            let mut unit = vec![];
            put_unit(&mut unit, &payload, checks);
            Ok((place.count, unit, used))
        },
        |index, (samples, unit, references)| {
            let size = unit.len() as u64;
            if size > most_bytes {
                return Err(Error::Refused(format!(
                    "unit {index} takes {size} bytes, and level {} allows {most_bytes}; \
                     ask for a higher level, or for 0",
                    header.level
                )));
            }
            largest_unit = largest_unit.max(size);
            for (used, references) in used.iter_mut().zip(references) {
                *used = references.max(*used);
            }
            bytes += size;
            output.unit(samples, &unit).map_err(Error::Write)
        },
    )?;
    header.largest_unit = largest_unit;
    let mut head = vec![];
    put_block(&mut head, block::HEAD, &header.write());
    content.unit_bytes = largest_unit;
    content.references = &used;
    claim_levels(described.as_mut(), &header, &units, &content);
    head.extend(write_programme(described.as_ref())?);
    output.finish(&head).map_err(Error::Write)?;
    Ok(Report {
        header,
        head,
        bytes,
        metadata_bytes,
    })
}

/// Each presentation claims the lowest level that it meets.
fn claim_levels(
    programme: Option<&mut Programme>,
    header: &Header,
    units: &Units,
    content: &Content,
) {
    for presentation in programme.map_or(&mut [][..], |p| &mut p.presentations) {
        let needs = Needs::of_presentation(header, units, content, &presentation.elements);
        presentation.level = needs.lowest();
    }
}

/// The size of a unit of more than `most` bytes, if there is one. Only the units
/// that may be as large as that are coded: their metadata is large.
fn too_large(
    source: &mut (dyn Source + Send),
    scene: Option<&Scene>,
    header: &Header,
    units: &Units,
    settings: &Settings,
    limits: Limits,
    most: u64,
) -> Result<Option<u64>, Error> {
    // Sound alone never is, in a unit within the other bounds.
    let Some(scene) = scene else { return Ok(None) };
    let metadata = |index: u64| scene.units[index as usize].len() as u64;
    let may_be = |index: &u64| {
        let place = units.place(*index).expect("a unit of the source");
        let elements = header.elements() as u64;
        level::audio_bytes(elements, elements * place.count as u64) + metadata(*index) > most
    };
    let suspects: Vec<u64> = (0..units.count()).filter(may_be).collect();
    // The size does not depend on the level that the header claims.
    let checks = UnitChecks::of(&header.write()).expect("a header just written");
    let mut found = None;
    let spoken = spoken(Some(scene));
    ordered(
        settings.threads,
        suspects.len() as u64,
        |i| read_unit(source, header, units, suspects[i as usize]),
        |i, (place, samples)| {
            let metadata = &scene.units[suspects[i as usize] as usize];
            let (payload, _) =
                encode_unit(header, checks, place, &samples, limits, metadata, &spoken);
            let mut unit = vec![];
            put_unit(&mut unit, &payload, checks);
            Ok(unit.len() as u64)
        },
        |_, size| {
            if size > most {
                found = found.or(Some(size));
            }
            Ok(())
        },
    )?;
    Ok(found)
}

/// What is known before the first look at the samples.
#[derive(Debug)]
pub(crate) struct Plan {
    /// All elements in one group, and no level.
    pub header: Header,
    pub units: Units,
}

/// Refuses a source or settings that no file can hold, without any read, and
/// before anything whose size follows from them.
pub fn check_source(source: &dyn Source, settings: &Settings) -> Result<(), Error> {
    plan(source, settings).map(|_| ())
}

/// Checks source and settings against the format.
pub(crate) fn plan(source: &dyn Source, settings: &Settings) -> Result<Plan, Error> {
    let refuse = |reason: String| Err(Error::Refused(reason));
    source.validate().map_err(Error::Refused)?;
    let elements = source.elements();
    let sample_rate = source.sample_rate();
    let unit_size = settings.unit_size(sample_rate);
    let block_size = settings.block_size.unwrap_or(sample_rate as usize / 10);
    if !(1..=MAX_ELEMENTS).contains(&elements) {
        return refuse(format!(
            "{elements} elements; the format takes 1 to {MAX_ELEMENTS}"
        ));
    }
    if !(8_000..=192_000).contains(&sample_rate) {
        return refuse(format!("{sample_rate} Hz; the format takes 8000 to 192000"));
    }
    if !(1..=1 << 40).contains(&source.total()) {
        return refuse(format!(
            "{} samples; the format takes 1 to 2^40",
            source.total()
        ));
    }
    if !(1..=960_000).contains(&unit_size) {
        return refuse(format!(
            "unit of {unit_size} samples; the format takes 1 to 960000"
        ));
    }
    // The check of every unit would refuse it, as the decoder does.
    let unit_samples = elements as u64 * source.total().min(unit_size as u64);
    if unit_samples > MAX_UNIT_SAMPLES {
        return refuse(format!(
            "units of {unit_samples} samples over all elements; at most \
             {MAX_UNIT_SAMPLES} are accepted, so choose a smaller unit"
        ));
    }
    if let Some(level) = settings.level.filter(|&l| u64::from(l) > HIGHEST_LEVEL) {
        return refuse(format!(
            "level {level}; the format has 1 to {HIGHEST_LEVEL}, or 0 for none"
        ));
    }
    if !(64..=65_536).contains(&block_size) {
        return refuse(format!(
            "block of {block_size} samples; the format takes 64 to 65536"
        ));
    }
    if settings.order > MAX_ORDER {
        return refuse(format!(
            "order {}; the format takes at most {MAX_ORDER}",
            settings.order
        ));
    }
    if settings.threads > MAX_THREADS {
        return refuse(format!(
            "{} threads; at most {MAX_THREADS}",
            settings.threads
        ));
    }
    if let Some(cross) = &settings.cross_prediction {
        if !cross::AVAILABLE {
            return refuse("this build leaves out prediction between elements".into());
        }
        match &cross.groups {
            Groups::Automatic { largest: 0 } => {
                return refuse("a group holds at least one element".into());
            }
            Groups::Given(groups) if groups.len() != elements => {
                return refuse(format!(
                    "{} groups given for {elements} elements",
                    groups.len()
                ));
            }
            Groups::Given(groups) if groups.iter().any(|&g| usize::from(g) >= elements) => {
                return refuse(format!("group numbers go from 0 to {}", elements - 1));
            }
            _ => {}
        }
    }
    let header = Header {
        cross_prediction: settings.cross_prediction.is_some(),
        sample_rate,
        unit_size,
        block_size,
        total: source.total(),
        largest_unit: 0,
        groups: vec![0; elements],
        filters: settings.profile.filters(),
        level: 0,
    };
    let units = settings.units(sample_rate, source.total())?;
    Ok(Plan { header, units })
}

/// All elements of a coding group must have the same membership.
pub(crate) fn check_groups(groups: &[u8], memberships: &[usize]) -> Result<(), String> {
    for (element, group) in groups.iter().enumerate() {
        let first = groups.iter().position(|g| g == group).unwrap_or(element);
        if memberships[first] != memberships[element] {
            return Err(format!(
                "elements {first} and {element} are in coding group {group} and do not \
                 belong to the same presentations"
            ));
        }
    }
    Ok(())
}

pub(crate) fn read_unit(
    source: &mut (dyn Source + Send),
    header: &Header,
    units: &Units,
    index: u64,
) -> Result<(Place, Vec<Vec<i32>>), Error> {
    let place = units.place(index).expect("a unit of the source");
    let samples = source.read(place.start, place.count).map_err(Error::Read)?;
    check_read(header, place, &samples)?;
    Ok((place, samples))
}

/// What the source returned for a unit must be what was asked, in 24 bits.
fn check_read(header: &Header, place: Place, samples: &[Vec<i32>]) -> Result<(), Error> {
    let length = place.count;
    let refuse = |reason: String| Err(Error::Refused(reason));
    if samples.len() != header.elements() {
        return refuse(format!(
            "the source returned {} elements instead of {}",
            samples.len(),
            header.elements()
        ));
    }
    for (element, read) in samples.iter().enumerate() {
        if read.len() != length {
            return refuse(format!(
                "the source returned {} samples of element {element} instead of {length}",
                read.len()
            ));
        }
        let outside = |s: &i32| !(-(1 << 23)..1 << 23).contains(s);
        if let Some(t) = read.iter().position(outside) {
            return refuse(format!(
                "sample {} of element {element} is {}, outside 24 bits",
                place.start + t as u64,
                read[t]
            ));
        }
    }
    Ok(())
}

/// Units looked at to choose the groups, spread evenly over the source, and the seconds
/// that they may last together: 64 units of half a second, or 32 of one.
#[cfg(feature = "cross-prediction")]
const UNITS_FOR_GROUPS: u64 = 64;
#[cfg(feature = "cross-prediction")]
const SECONDS_FOR_GROUPS: u64 = 32;

/// The header comes first, so groups are chosen from a first look at some
/// units.
#[cfg(feature = "cross-prediction")]
fn choose_groups(
    source: &mut (dyn Source + Send),
    header: &Header,
    units: &Units,
    settings: &Settings,
    largest: usize,
    kinds: &[usize],
    spoken: &[bool],
) -> Result<Vec<u8>, Error> {
    use crate::analysis::grouping::Affinity;

    let count = units.count();
    let long = SECONDS_FOR_GROUPS * u64::from(header.sample_rate);
    let enough = long.div_ceil(header.unit_size as u64).min(UNITS_FOR_GROUPS);
    let looked_at = count.min(enough);
    let mut affinity = Affinity::new(header.elements());
    if header.elements() > 1 && largest > 1 {
        ordered(
            settings.threads,
            looked_at,
            |i| read_unit(source, header, units, i * count / looked_at),
            |_, (_, samples)| {
                Ok(Affinity::measure(
                    &samples,
                    spoken,
                    header.block_size,
                    settings.order,
                ))
            },
            |_, unit| {
                affinity.add(&unit);
                Ok(())
            },
        )?;
    }
    Ok(affinity.groups(largest, kinds))
}

#[cfg(not(feature = "cross-prediction"))]
fn choose_groups(
    _: &mut (dyn Source + Send),
    header: &Header,
    _: &Units,
    _: &Settings,
    _: usize,
    _: &[usize],
    _: &[bool],
) -> Result<Vec<u8>, Error> {
    Ok(header.groups.clone())
}

/// The elements of a dialogue; empty if there is no scene.
fn spoken(scene: Option<&Scene>) -> Vec<bool> {
    scene.map_or(vec![], |scene| scene.programme.spoken())
}

/// The payload of a UNIT block (section 4), whose last blocks are `metadata` and
/// DIGEST, and the most references that each element uses in one block.
fn encode_unit(
    header: &Header,
    checks: UnitChecks,
    place: Place,
    samples: &[Vec<i32>],
    limits: Limits,
    metadata: &[u8],
    spoken: &[bool],
) -> (Vec<u8>, Vec<usize>) {
    let phase = step_phase(samples, spoken);
    let mut unit = vec![];
    for field in [place.index, place.start, place.count as u64, phase as u64] {
        put_uv(&mut unit, field);
    }
    let check = checks.of_fields(&unit);
    unit.extend(check.to_le_bytes());
    let fields = unit.len();
    let numbers: Vec<u8> = (0..samples.len()).map(|e| e as u8).collect();
    let (audio, used) = coded_blocks(header, phase, samples, limits, &numbers);
    unit.extend(audio);
    unit.extend_from_slice(metadata);
    // From what is coded, and not from what the check decoder finds.
    block::put_digest(&mut unit, samples.iter().map(|s| block::digest_value(s)));
    seal_blocks(&mut unit[fields..], check);
    (unit, used)
}

/// The AUDIO blocks of the elements of one unit, in decoding order, for the step
/// phase `phase`. `header` describes these elements alone, and `numbers` gives the
/// index of each in the stream. The checks are to be written with [`seal_blocks`].
pub fn audio_blocks(
    header: &Header,
    phase: usize,
    samples: &[Vec<i32>],
    limits: Limits,
    numbers: &[u8],
) -> Vec<u8> {
    coded_blocks(header, phase, samples, limits, numbers).0
}

/// The same, and the most references that each element uses in one block.
fn coded_blocks(
    header: &Header,
    phase: usize,
    samples: &[Vec<i32>],
    limits: Limits,
    numbers: &[u8],
) -> (Vec<u8>, Vec<usize>) {
    let layout = Layout {
        phase,
        block_size: header.block_size,
        filters: &header.filters,
    };
    let mut blocks = vec![];
    let mut used = vec![0; samples.len()];
    let steps: Vec<Steps> = samples.iter().map(|s| Steps::measure(s, phase)).collect();
    let fits: Vec<Fits> = samples
        .iter()
        .zip(&steps)
        .map(|(s, steps)| Fits::new(s, steps, header.block_size, limits.order))
        .collect();
    let (order, first) = decoding_order(header, samples, &steps, &fits, limits);
    for (i, &element) in order.iter().enumerate() {
        let references = if header.cross_prediction {
            let before = order[..i].iter();
            let same_group = before.filter(|&&e| header.groups[e] == header.groups[element]);
            References::new(same_group.map(|&e| samples[e].as_slice()))
        } else {
            References::default()
        };
        let (own, steps) = (&samples[element], &steps[element]);
        let data = element::encode(own, steps, &references, layout, |block, previous| {
            let index = block.start / header.block_size;
            let start = Start {
                own: &fits[element].0[index],
                cross: first[element].get(index),
            };
            let chosen =
                prediction::choose(own, &references, block, steps, limits, start, previous);
            used[element] = chosen.cross.count().max(used[element]);
            chosen
        });
        let mut payload = vec![];
        put_uv(&mut payload, numbers[element].into());
        payload.extend(data);
        put_block(&mut blocks, block::AUDIO, &payload);
    }
    (blocks, used)
}

/// The decoding order, and the first choice of references of the blocks of each
/// element if it is known. The order only matters when elements refer to each
/// other.
#[cfg(feature = "cross-prediction")]
fn decoding_order(
    header: &Header,
    elements: &[Vec<i32>],
    steps: &[Steps],
    fits: &[Fits],
    limits: Limits,
) -> (Vec<usize>, Vec<Vec<cross::Weights>>) {
    use crate::analysis::ordering::{self, Unit};
    if !header.cross_prediction {
        return ((0..elements.len()).collect(), vec![vec![]; elements.len()]);
    }
    let unit = Unit {
        elements,
        steps,
        fits,
        block_size: header.block_size,
    };
    ordering::decoding_order(&unit, &header.groups, limits)
}

#[cfg(not(feature = "cross-prediction"))]
fn decoding_order(
    _: &Header,
    elements: &[Vec<i32>],
    _: &[Steps],
    _: &[Fits],
    _: Limits,
) -> (Vec<usize>, Vec<Vec<cross::Weights>>) {
    ((0..elements.len()).collect(), vec![vec![]; elements.len()])
}

fn check(
    header: &Header,
    checks: UnitChecks,
    place: Place,
    payload: &[u8],
    samples: &[Vec<i32>],
) -> Result<(), Error> {
    match decode_unit(header, checks, place, payload) {
        Ok(decoded) if decoded == samples => Ok(()),
        Ok(_) => Err(Error::Check {
            unit: place.index,
            cause: None,
        }),
        Err(cause) => Err(Error::Check {
            unit: place.index,
            cause: Some(cause),
        }),
    }
}
