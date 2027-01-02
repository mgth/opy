// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright 2026 The OPY format authors

//! From the object audio metadata of a source (ETSI TS 103 420) to a scene.
//!
//! The input is a file of JSON lines: a header, then every payload as it was
//! sent, with the sample of the decoded audio its own offsets count from.
//! `harletty decode --metadata-payloads` writes it.

use std::io::{BufRead, Read};

use oamd::{
    OAElementType, ObjectAudioMetadataPayload as Payload, ObjectElement, ObjectInfoBlock,
    GAIN_MINUS_INFINITY,
};
use serde_json::Value;

use crate::block::{self, Budget, MAX_METADATA_BYTES};
use crate::description::Description;
use crate::encoder::{plan, Error, Plan, Settings};
use crate::gains::{self, Measure, Sequence, Word};
use crate::motion::{Event, Flat, Gain, State, Values};
use crate::programme::{GainUse, Grid, Kind, Label, Programme, SourceStream};
use crate::scene::{Scene, SceneWriter};
use crate::source::Source;

const FORMAT: &str = "harletty-object-metadata-payloads";
const VERSION: u64 = 1;
/// Longest line of the input, its end included; it bounds what parsing one line
/// takes, a few MiB. A payload travels in one access unit of its stream, at
/// most 8 KiB, twice that in hexadecimal.
const MAX_LINE: usize = 1 << 16;
/// Tag of the SOURCE blocks: each holds one whole payload.
pub const TAG: &str = "oamd";
/// Source formats, as the input names them, whose audio is lossy.
const LOSSY: [&str; 1] = ["EAC3"];

/// Samples that one step of `block_offset_factor` stands for.
const BLOCK_OFFSET: u64 = 32;
/// Denominators of the plain position codes, and how much finer the grid of the
/// extended positions is.
const POSITION: [u32; 3] = [31, 31, 15];
const FINER: u32 = 5;
const SIZE: u32 = 31;
const SCALAR: u32 = 32;
/// The divergence tables have six decimals; multiple of [`SCALAR`].
const SCALAR_WITH_DIVERGENCE: u32 = 1_000_000;

/// Labels of 6.2, in the order of the channels of a bed.
const BED_LABELS: [u64; 17] = [0, 1, 2, 3, 4, 5, 14, 15, 6, 7, 8, 9, 10, 11, 20, 21, 23];

/// Every payload of a stream.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Payloads {
    pub codec: String,
    pub sample_rate: u32,
    /// The level that the source states for its dialogue, in 1/100 LKFS.
    pub dialogue_level: Option<i64>,
    /// The sample its offsets count from, and its bytes.
    pub payloads: Vec<(u64, Vec<u8>)>,
    /// What the source states of its dynamic range control: light, then strong.
    pub gains: [Option<Sequence>; 2],
}

impl Payloads {
    /// Refuses a line of more than 64 KiB, and more than `budget` holds: one
    /// for all the sources of a file, usually of [`MAX_METADATA_BYTES`].
    pub fn read(mut input: impl BufRead, budget: &mut Budget) -> Result<Payloads, String> {
        let mut text = Vec::new();
        text.try_reserve_exact(MAX_LINE + 1)
            .map_err(|_| OUT_OF_MEMORY)?;
        let mut number = 0;
        let mut next = || -> Result<Option<(usize, Value)>, String> {
            number += 1;
            text.clear();
            let mut line = (&mut input).take(MAX_LINE as u64 + 1);
            let read = line.read_until(b'\n', &mut text);
            if read.map_err(|e| e.to_string())? == 0 {
                return Ok(None);
            }
            if text.len() > MAX_LINE {
                return Err(format!("line {number}: longer than {MAX_LINE} bytes"));
            }
            let value = serde_json::from_slice(text.trim_ascii_end());
            let value = value.map_err(|e| format!("line {number}: {e}"))?;
            Ok(Some((number, value)))
        };
        let (_, header) = next()?.ok_or("empty file")?;
        if header["format"] != FORMAT {
            return Err(format!("not a file of format {FORMAT}"));
        }
        if header["version"] != VERSION {
            return Err(format!(
                "version {}; only {VERSION} is known",
                header["version"]
            ));
        }
        let codec = header["codec"].as_str().ok_or("no codec in the header")?;
        budget.charge(1, codec.len()).map_err(|_| TOO_MUCH)?;
        let codec = block::owned(codec).map_err(|_| OUT_OF_MEMORY)?;
        let sample_rate = header["sample_rate"].as_u64();
        let sample_rate = sample_rate.and_then(|r| u32::try_from(r).ok());
        let dialogue_level = match &header["dialogue_level"] {
            Value::Null => None,
            stated => Some(
                stated
                    .as_f64()
                    .and_then(dialogue_level)
                    .ok_or("dialogue_level in the header is not a level from -127 to 0")?,
            ),
        };
        drop(header);
        let mut payloads = Vec::new();
        let mut gains = [None, None];
        while let Some((number, line)) = next()? {
            if !line["gain"].is_null() {
                budget.charge(2, size_of::<Word>()).map_err(|_| TOO_MUCH)?;
                let (words, word) =
                    gain(&line, &mut gains).ok_or_else(|| format!("line {number}: not a gain"))?;
                words.try_reserve(1).map_err(|_| OUT_OF_MEMORY)?;
                words.push(word);
                continue;
            }
            let missing = || format!("line {number}: no sample or payload");
            let sample = line["sample"].as_u64();
            let (sample, hex) = sample.zip(line["payload"].as_str()).ok_or_else(missing)?;
            charge_payload(budget, hex.len() / 2)?;
            let mut bytes = Vec::new();
            bytes
                .try_reserve_exact(hex.len() / 2)
                .map_err(|_| OUT_OF_MEMORY)?;
            from_hex(hex, &mut bytes).ok_or_else(missing)?;
            payloads.try_reserve(1).map_err(|_| OUT_OF_MEMORY)?;
            payloads.push((sample, bytes));
        }
        Ok(Payloads {
            codec,
            sample_rate: sample_rate.ok_or("no sample rate in the header")?,
            dialogue_level,
            payloads,
            gains,
        })
    }
}

const TOO_MUCH: &str = "the metadata of the file needs more memory than is accepted; \
                        split the file";
const OUT_OF_MEMORY: &str = "out of memory for the metadata";

/// The gain that a line states, and where it goes.
fn gain<'s>(
    line: &Value,
    sequences: &'s mut [Option<Sequence>; 2],
) -> Option<(&'s mut Vec<Word>, Word)> {
    let sequence = match line["gain"].as_str()? {
        "line" => &mut sequences[0],
        "rf" => &mut sequences[1],
        _ => return None,
    };
    let (measure, value) = match (&line["octaves"], &line["factor"]) {
        (Value::Null, value) => (Measure::Factor, value),
        (value, _) => (Measure::Octave, value),
    };
    let per = u32::try_from(value[1].as_u64()?).ok()?;
    let sequence = sequence.get_or_insert(Sequence {
        measure,
        per,
        words: vec![],
    });
    let word = Word {
        at: line["sample"].as_u64()?,
        ramp: u32::try_from(line["ramp"].as_u64()?).ok()?,
        code: value[0].as_i64()?,
    };
    (sequence.measure == measure && sequence.per == per).then_some((&mut sequence.words, word))
}

/// A dialogue level in 1/100 LKFS, if it can be one: from -127 to 0.
pub fn dialogue_level(level: f64) -> Option<i64> {
    (-127. ..=0.)
        .contains(&level)
        .then(|| (100. * level).round() as i64)
}

/// One payload of `length` bytes held, in a list up to twice as long as needed.
fn charge_payload(budget: &mut Budget, length: usize) -> Result<(), &'static str> {
    let entry = 2 * size_of::<(u64, Vec<u8>)>();
    budget.charge(1, entry + length).map_err(|_| TOO_MUCH)
}

/// Appends the bytes that `text` gives in hexadecimal.
fn from_hex(text: &str, bytes: &mut Vec<u8>) -> Option<()> {
    let (pairs, odd) = text.as_bytes().as_chunks::<2>();
    let digit = |c: u8| char::from(c).to_digit(16);
    for &[high, low] in pairs {
        bytes.push((digit(high)? << 4 | digit(low)?) as u8);
    }
    odd.is_empty().then_some(())
}

/// A scene, and what could not be read as one.
#[derive(Debug)]
pub struct Converted {
    pub scene: Scene,
    /// See [`Described::unreadable`].
    pub unreadable: u64,
}

/// The metadata of one source, whose elements are the first ones of `source`,
/// as a scene. See [`Described`].
pub fn convert(
    payloads: &Payloads,
    description: Option<&Description>,
    source: &dyn Source,
    settings: &Settings,
) -> Result<Converted, String> {
    let input = Input {
        payloads,
        channels: None,
    };
    let described = Described::new(&[input], description, source, settings)?;
    Ok(Converted {
        scene: described.scene(described.programme.clone(), Some)?,
        unreadable: described.unreadable,
    })
}

/// The metadata of one source.
#[derive(Debug, Clone, Copy)]
pub struct Input<'a> {
    pub payloads: &'a Payloads,
    /// How many elements it must describe, if that is known.
    pub channels: Option<usize>,
}

/// Elements that have object metadata, from one source or several: the first
/// elements are those of the first source, the channels of its beds, then its
/// objects; then come those of the next source.
#[derive(Debug)]
pub struct Described<'a> {
    /// With all elements, and the dialogue levels that the sources state. A
    /// description may add fixed channels after those of the sources.
    pub programme: Programme,
    /// Payloads that the parser refuses or reads in part only: they are in the
    /// SOURCE blocks and give no event.
    pub unreadable: u64,
    /// The payloads of each source, and its first element.
    sources: Vec<(&'a Payloads, usize)>,
    /// By the number that the programme gives them.
    gains: Vec<&'a Sequence>,
    /// In the order they apply.
    updates: Vec<Update>,
    plan: Plan,
    budget: Budget,
}

impl<'a> Described<'a> {
    /// `settings` gives the units for the samples of `source`.
    pub fn new(
        inputs: &[Input<'a>],
        description: Option<&Description>,
        source: &dyn Source,
        settings: &Settings,
    ) -> Result<Self, String> {
        let budget = Budget::new(MAX_METADATA_BYTES);
        Self::within(budget, inputs, description, source, settings)
    }

    /// One budget for the payloads, their updates and the scene.
    fn within(
        mut budget: Budget,
        inputs: &[Input<'a>],
        description: Option<&Description>,
        source: &dyn Source,
        settings: &Settings,
    ) -> Result<Self, String> {
        // Before anything whose size follows from the samples or the settings.
        let rate = source.sample_rate();
        for (i, input) in inputs.iter().enumerate() {
            let found = input.payloads.sample_rate;
            if found != rate {
                let e = format!("the metadata is at {found} Hz and the samples at {rate} Hz");
                return Err(named(i, inputs, e));
            }
        }
        let plan = plan(source, settings).map_err(|e| e.to_string())?;
        let mut updates = vec![];
        let mut surveys = vec![];
        for (i, input) in inputs.iter().enumerate() {
            let survey = Survey::of(i, input.payloads, &mut updates, &mut budget)
                .map_err(|e| named(i, inputs, e))?;
            let found = survey.elements.len();
            if input.channels.is_some_and(|channels| channels != found) {
                let e = format!(
                    "the metadata describes {found} elements and its files have {} channels",
                    input.channels.unwrap_or_default()
                );
                return Err(named(i, inputs, e));
            }
            surveys.push(survey);
        }
        // Stable: what is stated for the same sample stays in order.
        updates.sort_by_key(|u| u.at);

        // One grid for all: the plain codes are whole on a finer one.
        let grid = Grid {
            position: POSITION.map(|d| {
                if surveys.iter().any(|s| s.finer) {
                    d * FINER
                } else {
                    d
                }
            }),
            size: SIZE,
            gain: 1,
            scalar: if surveys.iter().any(|s| s.divergence) {
                SCALAR_WITH_DIVERGENCE
            } else {
                SCALAR
            },
        };
        let mut programme = Programme::new(grid, vec![]);
        let mut sources = vec![];
        for (input, survey) in inputs.iter().zip(&surveys) {
            let first = programme.elements.len();
            let kinds = survey.elements.iter().map(|&kind| kind.into());
            programme.elements.extend(kinds);
            let codec = &input.payloads.codec;
            programme.sources.push(SourceStream::new(
                block::owned(codec).map_err(|_| OUT_OF_MEMORY)?,
                LOSSY.contains(&codec.as_str()),
                first..programme.elements.len(),
            ));
            sources.push((input.payloads, first));
        }
        if let Some(description) = description {
            programme = description.programme(Some(programme), &source.labels())?;
        }
        if programme.elements.len() != source.elements() {
            return Err(format!(
                "the metadata describes {} elements and there are {} channels of samples",
                programme.elements.len(),
                source.elements()
            ));
        }
        if inputs.len() > 1 && programme.presentations.is_empty() {
            return Err(
                "several sources have metadata, and no presentation says which elements \
                 play together"
                    .into(),
            );
        }
        let levels: Vec<_> = inputs.iter().map(|i| i.payloads.dialogue_level).collect();
        programme.state_source_levels(&levels);
        let mut gains = vec![];
        let mut uses = vec![];
        for (i, input) in inputs.iter().enumerate() {
            let mut of_source = vec![];
            for (strength, sequence) in (1..).zip(&input.payloads.gains) {
                let Some(sequence) = sequence else { continue };
                sequence.check().map_err(|e| named(i, inputs, e))?;
                of_source.push(GainUse {
                    sequence: Some(gains.len() as u64)
                        .filter(|&n| n < gains::MOST)
                        .ok_or("too many sources with gains")?,
                    strength,
                    label: String::new(),
                });
                gains.push(sequence);
            }
            uses.push(of_source);
        }
        programme.state_source_gains(&uses);
        Ok(Described {
            programme,
            unreadable: surveys.iter().map(|s| s.unreadable).sum(),
            sources,
            gains,
            updates,
            plan,
            budget,
        })
    }

    /// Keeps the pairs of elements that have the same motion throughout. Refuses an
    /// element that the programme does not have.
    pub fn keep_same_motion(&self, pairs: &mut Vec<(usize, usize)>) -> Result<(), String> {
        let count = self.programme.elements.len();
        if let Some((a, b)) = pairs.iter().find(|(a, b)| *a.max(b) >= count) {
            return Err(format!("elements {a} and {b}; the programme has {count}"));
        }
        if pairs.is_empty() {
            return Ok(());
        }
        let mut writer = self.writer(self.programme.clone())?;
        writer.same = std::mem::take(pairs);
        self.state(&mut writer, Some)?;
        let (_, same) = writer.finish_and_compare().map_err(|e| e.to_string())?;
        *pairs = same;
        Ok(())
    }

    /// The scene of a programme made from the one here, where `place` says what
    /// has become of each element: its new number, or nothing if it is not
    /// stored. The source data is kept whole.
    pub fn scene(
        &self,
        programme: Programme,
        place: impl Fn(usize) -> Option<usize>,
    ) -> Result<Scene, String> {
        let mut writer = self.writer(programme)?;
        for (i, (input, _)) in self.sources.iter().enumerate() {
            for (at, bytes) in &input.payloads {
                writer.data(i, TAG, *at, bytes).map_err(|e| e.to_string())?;
            }
        }
        for word in self.gains.iter().flat_map(|sequence| &sequence.words) {
            writer.leave_out(word.at);
        }
        let units = &self.plan.units;
        gains::blocks(&self.gains, units, |unit, payload| {
            writer.gains(unit, payload)
        })
        .map_err(|e| e.to_string())?;
        self.state(&mut writer, place)?;
        writer.finish().map_err(|e| e.to_string())
    }

    fn writer(&self, programme: Programme) -> Result<SceneWriter, String> {
        SceneWriter::within(
            self.budget.clone(),
            programme,
            self.plan.header.sample_rate,
            self.plan.units.clone(),
        )
        .map_err(|e| e.to_string())
    }

    /// Gives the writer what the payloads state.
    fn state(
        &self,
        writer: &mut SceneWriter,
        place: impl Fn(usize) -> Option<usize>,
    ) -> Result<(), String> {
        let stated = self.statements(|element, at, ramp, values| match place(element) {
            Some(placed) => writer.state(placed, at, ramp, values),
            None => {
                // The user is told of all that is stated too late.
                writer.leave_out(at);
                Ok(())
            }
        });
        stated.map_err(|e| e.to_string())
    }

    /// What is stated of the gain and of the activity of some elements before the
    /// last sample, where it changes something.
    pub(crate) fn gains(&self, elements: &[usize]) -> Result<Vec<Vec<Event>>, Error> {
        let mut budget = self.budget.clone();
        let mut found = vec![vec![]; elements.len()];
        let mut states = vec![State::new(&self.programme.grid); elements.len()];
        self.statements(|element, at, ramp, stated| {
            let Some(place) = elements.iter().position(|&e| e == element) else {
                return Ok(());
            };
            if at >= self.plan.header.total {
                return Ok(());
            }
            let mut values = Values {
                gain: stated.gain,
                ..Values::default()
            };
            values.flat[Flat::Active as usize] = stated.get(Flat::Active);
            states[place].keep_effective(at, &mut values);
            if values == Values::default() {
                return Ok(());
            }
            // The list is at most twice as long as needed.
            budget
                .charge(2, size_of::<Event>())
                .map_err(|_| Error::Refused(TOO_MUCH.into()))?;
            let events: &mut Vec<Event> = &mut found[place];
            events
                .try_reserve(1)
                .map_err(|_| Error::Refused(OUT_OF_MEMORY.into()))?;
            let event = Event { at, ramp, values };
            states[place].apply(&self.programme.grid, &event);
            events.push(event);
            Ok(())
        })?;
        Ok(found)
    }

    /// Calls `each` with what the payloads state, in the order of time: element,
    /// sample, ramp and values.
    fn statements(
        &self,
        mut each: impl FnMut(usize, u64, u32, Values) -> Result<(), Error>,
    ) -> Result<(), Error> {
        // Until a source has said where its objects are, nobody can place them: a
        // stream cut before its first statement would play them all from the
        // default position.
        for (source, &(_, first)) in self.sources.iter().enumerate() {
            let update = self.updates.iter().find(|u| u.source == source);
            if !(1..self.plan.units.total()).contains(&update.map_or(0, |u| u.at)) {
                continue;
            }
            let next = self.sources.get(source + 1).map(|&(_, first)| first);
            let elements = first..next.unwrap_or(self.programme.elements.len());
            // Channels that no metadata describes may follow the last source.
            for element in elements.filter(|&e| self.programme.elements[e].kind == Kind::Object) {
                let mut silent = Values::default();
                silent.set(Flat::Active, 0);
                each(element, 0, 0, silent)?;
            }
        }
        // The payload read last, for each source.
        let mut current: Vec<Option<(usize, Payload)>> = vec![];
        current.resize_with(self.sources.len(), || None);
        for update in &self.updates {
            let &Update { at, block, .. } = update;
            let (input, first) = self.sources[update.source];
            let current = &mut current[update.source];
            let payload = match current {
                Some((i, payload)) if *i == update.index => payload,
                _ => {
                    let payload = Payload::read(&input.payloads[update.index].1);
                    let payload = payload.map_err(|e| Error::Refused(e.to_string()))?;
                    &current.insert((update.index, payload)).1
                }
            };
            let Some(object_element) = &payload.object_element else {
                continue;
            };
            let ramp = object_element.md_update_info.block_update_info[block].ramp_duration;
            for element in 0..payload.object_count {
                let values = values(payload, element, block, &self.programme.grid);
                each(first + element, at, u32::from(ramp), values)?;
            }
        }
        Ok(())
    }
}

/// Says which source is wrong, if there are several.
fn named(index: usize, inputs: &[Input], error: String) -> String {
    match inputs {
        [_] => error,
        _ => format!("metadata file {}: {error}", index + 1),
    }
}

/// One update block of one payload.
#[derive(Debug)]
struct Update {
    at: u64,
    source: usize,
    index: usize,
    block: usize,
}

/// The date of each update block of a payload dated `sample`. A date that does
/// not fit is after any last sample.
fn updates_of(sample: u64, element: &ObjectElement) -> impl Iterator<Item = (u64, usize)> + '_ {
    let info = &element.md_update_info;
    let from = sample.saturating_add(info.sample_offset as u64);
    let blocks = info.block_update_info.iter().enumerate();
    blocks.map(move |(block, update)| {
        let offset = BLOCK_OFFSET * u64::from(update.block_offset_factor_bits);
        (from.saturating_add(offset), block)
    })
}

/// What must be known of a source before the first unit.
struct Survey {
    elements: Vec<Kind>,
    /// Some positions are on the finer grid.
    finer: bool,
    /// Some elements have a divergence.
    divergence: bool,
    unreadable: u64,
}

impl Survey {
    /// Charges what is held of the source, and adds its updates.
    fn of(
        source: usize,
        input: &Payloads,
        updates: &mut Vec<Update>,
        budget: &mut Budget,
    ) -> Result<Survey, String> {
        // What is held already, and the copy of the codec name.
        budget.charge(2, input.codec.len()).map_err(|_| TOO_MUCH)?;
        for (_, bytes) in &input.payloads {
            charge_payload(budget, bytes.len())?;
        }
        let mut elements: Option<Vec<Kind>> = None;
        let mut unreadable = 0;
        let (mut finer, mut divergence) = (false, false);
        let mut translated = false;
        for (index, (sample, bytes)) in input.payloads.iter().enumerate() {
            let Ok(payload) = Payload::read(bytes) else {
                unreadable += 1;
                continue;
            };
            // Every assignment counts, also that of a payload that gives no
            // event.
            let found = elements_of(&payload)?;
            if *elements.get_or_insert_with(|| found.clone()) != found {
                return Err(format!(
                    "the elements change at sample {sample}; one file holds one set of elements"
                ));
            }
            if !translatable(&payload) {
                unreadable += 1;
                continue;
            }
            translated = true;
            if let Some(extended) = &payload.extended_object_element {
                finer |= extended.b_ext_prec_pos_block;
                divergence |= extended.b_obj_div_block;
            }
            if let Some(object_element) = &payload.object_element {
                let count = object_element.md_update_info.block_update_info.len();
                // The list is at most twice as long as needed.
                budget
                    .charge(count, 2 * size_of::<Update>())
                    .map_err(|_| TOO_MUCH)?;
                updates.try_reserve(count).map_err(|_| OUT_OF_MEMORY)?;
                let dates = updates_of(*sample, object_element);
                updates.extend(dates.map(|(at, block)| Update {
                    at,
                    source,
                    index,
                    block,
                }));
            }
        }
        Ok(Survey {
            elements: elements
                .filter(|_| translated)
                .ok_or("no readable metadata")?,
            finer,
            divergence,
            unreadable,
        })
    }
}

/// Whether what [`values`] reads says all that the payload states. The parser
/// keeps only the last of several elements of one type, alternate ones
/// included, and reads extended metadata only after the objects it refines.
/// Trims, descriptions and extended metadata give values only with an object
/// update, and a description only for the update blocks there are: the rest
/// would be lost without a word.
fn translatable(payload: &Payload) -> bool {
    use OAElementType::{ExtendObject, Object, ObjectDescription, Trim};

    let mut seen = vec![];
    let mut alternate = None;
    for element in &payload.oa_element_md {
        let kind = OAElementType::from_u8(element.oa_element_id_idx);
        if !matches!(kind, Object | Trim | ObjectDescription | ExtendObject) {
            continue;
        }
        // Elements stated for different alternates do not go together.
        let stated = element.alternate_object_data_id_idx;
        if seen.contains(&kind) || *alternate.get_or_insert(stated) != stated {
            return false;
        }
        if kind == Object && seen.contains(&ExtendObject) {
            return false;
        }
        seen.push(kind);
    }
    (seen.is_empty() || seen.contains(&Object)) && descriptions_have_a_block(payload)
}

/// Whether every dialogue indication past the last update block repeats the
/// one of that block, the last that [`values`] reads.
fn descriptions_have_a_block(payload: &Payload) -> bool {
    let (Some(object), Some(description)) =
        (&payload.object_element, &payload.object_description_element)
    else {
        return true;
    };
    let updates = object.md_update_info.block_update_info.len();
    let mut elements = description.object_dialog_indication.iter();
    elements.all(|stated| {
        let mut read = stated.iter().skip(updates.saturating_sub(1));
        let last = read.next();
        read.all(|next| Some(next) == last)
    })
}

fn elements_of(payload: &Payload) -> Result<Vec<Kind>, String> {
    let assignment = &payload.program_assignment;
    if assignment.num_isf_objects > 0 {
        return Err("elements in an intermediate spatial format have no equivalent".into());
    }
    let beds = assignment.bed_assignment.iter();
    let mut elements: Vec<Kind> = beds
        .flat_map(|bed| bed.to_index_vec())
        .map(|channel| Kind::Channel(Label::from_code(BED_LABELS[channel])))
        .collect();
    if elements.len() + assignment.num_dynamic_objects != payload.object_count {
        return Err("the metadata contradicts itself on the number of elements".into());
    }
    elements.resize(payload.object_count, Kind::Object);
    Ok(elements)
}

/// The code of a value that the parser gives as a fraction.
fn code(value: f64, denominator: u32) -> i32 {
    (value * f64::from(denominator)).round() as i32
}

/// What a payload states for one element in one of its update blocks.
fn values(payload: &Payload, element: usize, block: usize, grid: &Grid) -> Values {
    let mut values = Values::default();
    let Some(object_element) = &payload.object_element else {
        return values;
    };
    let info: &ObjectInfoBlock = &object_element.object_data[element][block];
    values.set(Flat::Active, u64::from(!info.b_object_not_active));
    // Nothing else is stated for an inactive element.
    if info.b_object_not_active {
        return values;
    }

    let basic = &info.object_basic_info;
    values.gain = Some(match basic.object_gain {
        GAIN_MINUS_INFINITY => Gain::Silence,
        gain => Gain::Level(i32::from(gain)),
    });
    let scalar = |value: f64| code(value, grid.scalar) as u64;
    values.set(Flat::Importance, scalar(basic.object_priority));
    let trim = payload.trim_element.as_ref();
    let no_trim = trim.and_then(|t| t.b_disable_trim.get(element));
    values.set(Flat::NoTrim, u64::from(no_trim == Some(&true)));
    let description = payload.object_description_element.as_ref();
    let dialogue = description
        .and_then(|d| d.object_dialog_indication.get(element))
        .and_then(|blocks| blocks.get(block).or(blocks.last()));
    values.set(Flat::Content, u64::from(dialogue == Some(&1)));
    if info.b_object_in_bed_or_isf {
        return values;
    }

    let render = &info.object_render_info;
    let extended = payload.extended_object_element.as_ref();
    let finer = extended.and_then(|e| e.ext_prec_pos_block.get(element)?.get(block));
    let finer = finer.map_or([0.; 3], |p| {
        [p.ext_prec_pos3d_x, p.ext_prec_pos3d_y, p.ext_prec_pos3d_z]
    });
    let [x, y, z] = std::array::from_fn(|i| render.pos3d[i] + finer[i]);
    // SM-4b: an element kept out of the height is at height zero.
    let z = if render.b_enable_elevation { z } else { 0. };
    let room = [2. * x - 1., 1. - 2. * y, z];
    values.position = Some(std::array::from_fn(|i| {
        code(room[i].clamp(-1., 1.), grid.position[i])
    }));
    values.size = Some(render.object_size.map(|s| code(s, grid.size)));
    values.set(Flat::Snap, u64::from(render.b_object_snap));
    values.set(Flat::Zones, u64::from(render.zone_constraints_idx));
    if render.b_object_use_screen_ref {
        values.set(Flat::Screen, scalar(render.screen_factor));
        values.set(Flat::Depth, scalar(render.depth_factor));
    } else {
        values.set(Flat::Screen, 0);
        values.set(Flat::Depth, 0);
    }
    let divergence = extended.and_then(|e| e.object_div_block.get(element)?.get(block));
    let divergence = divergence.map_or(0., |d| d.object_divergence);
    values.set(Flat::Divergence, scalar(divergence));
    values
}

#[cfg(test)]
mod tests {
    use super::*;
    use oamd::{
        ExtendedObjectElement, ExtendedPrecisionPositionBlock, OAElementMD, ObjectBasicInfo,
        ObjectDivergenceBlock, ObjectRenderInfo,
    };

    /// One object, as the parser gives it.
    fn payload(render: ObjectRenderInfo, extended: Option<ExtendedObjectElement>) -> Payload {
        let info = ObjectInfoBlock {
            object_basic_info: ObjectBasicInfo {
                object_gain: -3,
                object_priority: 7. / 32.,
            },
            object_render_info: render,
            ..Default::default()
        };
        Payload {
            object_count: 1,
            object_element: Some(ObjectElement {
                object_data: vec![vec![info]],
                ..Default::default()
            }),
            extended_object_element: extended,
            ..Default::default()
        }
    }

    const PLAIN: Grid = Grid {
        position: POSITION,
        size: SIZE,
        gain: 1,
        scalar: SCALAR,
    };

    #[test]
    fn every_position_code_comes_back() {
        for x in 0..=62 {
            for z in -15..=15 {
                let render = ObjectRenderInfo {
                    pos3d: [
                        f64::from(x) / 62.,
                        f64::from(62 - x) / 62.,
                        f64::from(z) / 15.,
                    ],
                    ..Default::default()
                };
                let payload = payload(render, None);
                let code = [x - 31, x - 31, z];
                assert_eq!(values(&payload, 0, 0, &PLAIN).position, Some(code));
                // Beside a source that needs the finer grid.
                let finer = Grid {
                    position: POSITION.map(|d| d * FINER),
                    ..PLAIN
                };
                let code = code.map(|c| c * FINER as i32);
                assert_eq!(values(&payload, 0, 0, &finer).position, Some(code));
            }
        }
    }

    #[test]
    fn other_values() {
        let render = ObjectRenderInfo {
            object_size: [1., 5. / 31., 0.],
            zone_constraints_idx: 4,
            b_object_use_screen_ref: true,
            screen_factor: 3. / 8.,
            depth_factor: 2.,
            b_object_snap: true,
            ..Default::default()
        };
        let mut given = payload(render, None);
        let found = values(&given, 0, 0, &PLAIN);
        assert_eq!(found.gain, Some(Gain::Level(-3)));
        assert_eq!(found.size, Some([31, 5, 0]));
        let expected = [
            (Flat::Active, 1),
            (Flat::Importance, 7),
            (Flat::Snap, 1),
            (Flat::Zones, 4),
            (Flat::Screen, 12),
            (Flat::Depth, 64),
            (Flat::Divergence, 0),
            (Flat::Content, 0),
            (Flat::NoTrim, 0),
        ];
        for (property, value) in expected {
            assert_eq!(found.get(property), Some(value), "{property:?}");
        }

        // SM-4b.
        let object = &mut given.object_element.as_mut().unwrap().object_data[0][0];
        object.object_render_info.pos3d = [0.5, 0.5, 1.];
        object.object_render_info.b_enable_elevation = false;
        assert_eq!(values(&given, 0, 0, &PLAIN).position, Some([0, 0, 0]));
    }

    #[test]
    fn extended_positions_and_divergence() {
        let render = ObjectRenderInfo {
            pos3d: [40. / 62., 20. / 62., 1.],
            ..Default::default()
        };
        let extended = ExtendedObjectElement {
            b_obj_div_block: true,
            object_div_block: vec![vec![ObjectDivergenceBlock {
                object_divergence: 0.704833,
                ..Default::default()
            }]],
            b_ext_prec_pos_block: true,
            ext_prec_pos_block: vec![vec![ExtendedPrecisionPositionBlock {
                ext_prec_pos3d_x: 2. / 310.,
                ext_prec_pos3d_y: -1. / 310.,
                ext_prec_pos3d_z: 1. / 75.,
            }]],
        };
        let grid = Grid {
            position: POSITION.map(|d| d * FINER),
            scalar: SCALAR_WITH_DIVERGENCE,
            ..PLAIN
        };
        let values = values(&payload(render, Some(extended)), 0, 0, &grid);
        // The height is already at the ceiling.
        assert_eq!(values.position, Some([9 * 5 + 2, 11 * 5 + 1, 75]));
        assert_eq!(values.get(Flat::Divergence), Some(704_833));
        assert_eq!(values.get(Flat::Importance), Some(7 * 31_250));
    }

    #[test]
    fn elements_that_hide_each_other() {
        let with = |elements: &[(u8, Option<u8>)]| {
            let element = |&(id, alternate): &(u8, Option<u8>)| OAElementMD {
                oa_element_id_idx: id,
                alternate_object_data_id_idx: alternate,
                ..Default::default()
            };
            translatable(&Payload {
                oa_element_md: elements.iter().map(element).collect(),
                ..Default::default()
            })
        };
        // Object, trim, description, extended; then headphone and bed object,
        // which give no value.
        let all = [1, 2, 4, 5, 3, 3, 6, 6].map(|id| (id, None));
        assert!(with(&all));
        for id in [1, 2, 4, 5] {
            assert!(!with(&[(1, None), (id, None), (id, None)]), "{id}");
        }
        assert!(with(&[(1, Some(0)), (5, Some(0))]));
        assert!(!with(&[(1, Some(0)), (5, Some(1))]));
        assert!(!with(&[(5, None), (1, None)]));
        // Without an object update there is nothing to attach them to.
        for id in [2, 4, 5] {
            assert!(!with(&[(id, None)]), "{id}");
        }
        assert!(with(&[(3, None), (6, None)]));
    }

    #[test]
    fn memory_of_the_payloads() {
        let gain = "{\"sample\":0,\"gain\":\"line\",\"factor\":[1,1],\"ramp\":0}\n";
        let text = header("c", "") + &gain.repeat(100);
        let refused = Payloads::read(text.as_bytes(), &mut Budget::new(1000));
        assert!(refused.unwrap_err().contains("more memory"));
        let line = "{\"sample\":0,\"payload\":\"00\"}\n";
        let text = format!(
            "{{\"format\":\"{FORMAT}\",\"version\":{VERSION},\
             \"codec\":\"c\",\"sample_rate\":48000}}\n{}",
            line.repeat(100)
        );
        let read = |bytes| Payloads::read(text.as_bytes(), &mut Budget::new(bytes));
        let payloads = read(1 << 20).unwrap();
        assert!(read(1000).unwrap_err().contains("more memory"));
        // Several files share it.
        let mut budget = Budget::new(12_000);
        let mut next = || Payloads::read(text.as_bytes(), &mut budget);
        assert_eq!(next().as_ref(), Ok(&payloads));
        assert!(next().unwrap_err().contains("more memory"));
        let source = crate::source::MemorySource {
            sample_rate: 48_000,
            samples: vec![vec![0; 10]],
        };
        let settings = Settings::default();
        let input = Input {
            payloads: &payloads,
            channels: None,
        };
        let refused = Described::within(Budget::new(1000), &[input], None, &source, &settings);
        assert!(refused.unwrap_err().contains("more memory"));
    }

    fn header(codec: &str, more: &str) -> String {
        format!(
            "{{\"format\":\"{FORMAT}\",\"version\":{VERSION},\
             \"codec\":\"{codec}\",\"sample_rate\":48000{more}}}\n"
        )
    }

    #[test]
    fn long_lines() {
        let read = |text: &str| Payloads::read(text.as_bytes(), &mut Budget::new(u64::MAX));
        // The largest payload a stream can carry.
        let line = format!(
            "{{\"sample\":{},\"payload\":\"{}\"}}\r\n",
            u64::MAX,
            "Ab".repeat(8192)
        );
        let payloads = read(&(header("c", "") + &line)).unwrap().payloads;
        assert_eq!(payloads, [(u64::MAX, vec![0xAB; 8192])]);
        // A field that is ignored.
        let ignored = format!(",\"x\":[{}0]", "0,".repeat(1 << 17));
        let refused = read(&header("c", &ignored)).unwrap_err();
        assert!(refused.contains("longer than"), "{refused}");
        // A line without end is not read to it.
        let endless = std::io::BufReader::new(std::io::repeat(b'a'));
        let refused = Payloads::read(endless, &mut Budget::new(u64::MAX)).unwrap_err();
        assert!(refused.contains("longer than"), "{refused}");
    }

    #[test]
    fn memory_of_the_codec_name() {
        let text = header(&"a".repeat(60_000), "");
        let read = |bytes| Payloads::read(text.as_bytes(), &mut Budget::new(bytes));
        assert!(read(1 << 10).unwrap_err().contains("more memory"));
        assert_eq!(read(1 << 16).unwrap().codec.len(), 60_000);
    }

    #[test]
    fn dates_that_do_not_fit() {
        // One object and the LFE channel, stated 8 samples after the date of
        // the payload, in two blocks 32 samples apart.
        let info = ObjectElement {
            md_update_info: oamd::MDUpdateInfo {
                sample_offset: 8,
                num_obj_info_blocks: 2,
                block_update_info: [0, 1]
                    .map(|factor| oamd::BlockUpdateInfo {
                        block_offset_factor_bits: factor,
                        ..Default::default()
                    })
                    .to_vec(),
            },
            ..Default::default()
        };
        for sample in [u64::MAX, u64::MAX - 8, u64::MAX - 20] {
            let dates: Vec<u64> = updates_of(sample, &info).map(|(at, _)| at).collect();
            assert!(dates.iter().all(|&at| at >= u64::MAX - 12), "{dates:?}");
        }
    }
}
