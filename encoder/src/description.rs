// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright 2026 The OPY format authors

//! What the user states about a programme, in a JSON file: names, groups,
//! presentations and the picture. The README of the encoder describes it.
//!
//! The format would accept much of what is refused here: a wrong statement is
//! cheaper to correct before the encoding than in the files that exist.

use std::io::Read;

use serde::Deserialize;
use serde_json::Value;

use crate::programme::{
    language, Element, Grid, Group, Kind, Label, Presentation, Programme, Role, SourceStream,
};

/// Longest description, in bytes.
const MAX_LENGTH: u64 = 1 << 20;
/// Furthest that sample 0 may be from the start of the picture clock: the
/// longest file that the format takes.
const MAX_START: i64 = 1 << 40;
/// Slowest and fastest picture, in frames per second.
const FRAME_RATES: std::ops::RangeInclusive<f64> = 1. ..=1000.;
/// Largest gain that a listener may be given, either way, in dB.
const MAX_GAIN: f64 = 60.;

/// What is stated. Only [`Description::read`] makes one from a text, since the
/// parser alone would accept more.
#[derive(Debug, Clone, Default)]
pub struct Description(Stated);

/// Element indices are those of the input, from 0.
#[derive(Debug, Clone, Default, Deserialize)]
#[serde(deny_unknown_fields)]
struct Stated {
    source: Option<SourceFormat>,
    picture: Option<Picture>,
    /// Every element, or none.
    elements: Option<Vec<ElementDescription>>,
    #[serde(default)]
    groups: Vec<GroupDescription>,
    #[serde(default)]
    presentations: Vec<PresentationDescription>,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
struct SourceFormat {
    format: String,
    lossy: bool,
    /// Its samples were already rounded by an encoder of this format (CQ-2a).
    #[serde(default)]
    rounded: bool,
}

#[derive(Debug, Clone, Default, Deserialize)]
#[serde(deny_unknown_fields)]
struct Picture {
    frame_rate: Option<[u32; 2]>,
    start: Option<i64>,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
struct ElementDescription {
    #[serde(default)]
    name: String,
    label: Option<String>,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
struct GroupDescription {
    name: String,
    role: Option<RoleName>,
    language: Option<String>,
    /// Lowest and highest, in dB.
    gain_range: Option<[f64; 2]>,
    elements: Vec<usize>,
}

#[derive(Debug, Clone, Copy, Deserialize)]
#[serde(rename_all = "kebab-case")]
enum RoleName {
    Dialogue,
    MusicAndEffects,
    AudioDescription,
    Commentary,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
struct PresentationDescription {
    name: String,
    language: Option<String>,
    elements: Vec<usize>,
}

impl Description {
    /// Refuses an unknown or repeated field, and more than 1 MiB.
    pub fn read(input: impl Read) -> Result<Description, String> {
        let mut text = vec![];
        let read = input.take(MAX_LENGTH + 1).read_to_end(&mut text);
        read.map_err(|e| e.to_string())?;
        if text.len() as u64 > MAX_LENGTH {
            return Err(format!("longer than {MAX_LENGTH} bytes"));
        }
        let stated = serde_json::from_slice(&text).map_err(|e| e.to_string())?;
        // Records may also be read from lists, and a role from an object: a
        // name would then pass for a label. This comes second, since it does
        // not see a repeated field.
        let value = serde_json::from_slice(&text).map_err(|e| e.to_string())?;
        check_records(&value)?;
        Ok(Description(stated))
    }

    /// The programme of the input elements: `described` with what is stated
    /// here, which replaces or completes what it has. The metadata of the source, if
    /// there is any, describes the first ones: `described`. The others are
    /// fixed channels, whose labels must be stated, here or by the input:
    /// `labels`, one per element.
    pub fn programme(
        &self,
        described: Option<Programme>,
        labels: &[Option<Label>],
    ) -> Result<Programme, String> {
        let count = labels.len();
        if count == 0 {
            return Err("there is no element".into());
        }
        let mut programme = described.unwrap_or_else(|| Programme::new(Grid::UNUSED, vec![]));
        let from_metadata = programme.elements.len();
        if let Some(picture) = &self.0.picture {
            picture
                .complete(&mut programme)
                .map_err(|e| format!("picture: {e}"))?;
        }
        self.describe_elements(&mut programme.elements, labels)?;
        let (format, lossy, rounded) = match &self.0.source {
            None => ("WAV".into(), false, false),
            Some(_) if from_metadata == count => {
                return Err("source: the metadata states that of every element already".into())
            }
            Some(source) => {
                let format = text(&source.format).map_err(|e| format!("source: {e}"))?;
                (format, source.lossy, source.rounded)
            }
        };
        if from_metadata < count {
            let mut rest = SourceStream::new(format, lossy, from_metadata..count);
            rest.rounded = rounded;
            programme.sources.push(rest);
        }

        // The case of a language tag has no meaning, and the programme may have
        // any.
        for (i, group) in self.0.groups.iter().enumerate() {
            let named = |e| format!("group {i}: {e}");
            let group = group.read(count).map_err(named)?;
            let same = |g: &Group| {
                g.name == group.name && g.language.eq_ignore_ascii_case(&group.language)
            };
            if programme.groups.iter().any(same) {
                return Err(named("another one has the same name and language".into()));
            }
            programme.groups.push(group);
        }
        for (i, presentation) in self.0.presentations.iter().enumerate() {
            let named = |e| format!("presentation {i}: {e}");
            let presentation = presentation.read(count).map_err(named)?;
            let same = |p: &Presentation| {
                p.name == presentation.name
                    && p.language.eq_ignore_ascii_case(&presentation.language)
            };
            if programme.presentations.iter().any(same) {
                return Err(named("another one has the same name and language".into()));
            }
            programme.presentations.push(presentation);
        }
        if !programme.presentations.is_empty() {
            let of_presentations = programme.presentations.iter().flat_map(|p| &p.elements);
            let played: Vec<usize> = of_presentations.map(|&e| e.into()).collect();
            if let Some(e) = (0..count).find(|e| !played.contains(e)) {
                return Err(format!(
                    "element {e} is in no presentation: nothing would ever play it"
                ));
            }
        }
        Ok(programme)
    }

    fn describe_elements(
        &self,
        elements: &mut Vec<Element>,
        labels: &[Option<Label>],
    ) -> Result<(), String> {
        let count = labels.len();
        let from_metadata = elements.len();
        if from_metadata > count {
            return Err(format!(
                "the metadata describes {from_metadata} elements and there are {count} \
                 channels of samples"
            ));
        }
        let Some(given) = &self.0.elements else {
            for (i, label) in labels.iter().enumerate().skip(from_metadata) {
                let label = label.ok_or_else(|| {
                    format!("elements: element {i} needs a label: nothing says what it is")
                })?;
                elements.push(Kind::Channel(label).into());
            }
            return Ok(());
        };
        if given.len() != count {
            return Err(format!(
                "elements: {} are listed and there are {count} channels of samples",
                given.len()
            ));
        }
        for (i, given) in given.iter().enumerate() {
            let named = |e: String| format!("element {i}: {e}");
            let name = if given.name.is_empty() {
                String::new()
            } else {
                text(&given.name).map_err(named)?
            };
            match (elements.get_mut(i), &given.label) {
                (Some(_), Some(_)) => {
                    return Err(named(
                        "the metadata of the source says what it is, so it takes no label".into(),
                    ))
                }
                (Some(element), None) => {
                    if !name.is_empty() {
                        element.name = name;
                    }
                }
                (None, label) => {
                    let label = match label {
                        Some(label) => Label::from_name(label)
                            .ok_or_else(|| named(format!("unknown label {label:?}")))?,
                        None => labels[i].ok_or_else(|| {
                            named("needs a label: nothing says what it is".into())
                        })?,
                    };
                    let kind = Kind::Channel(label);
                    elements.push(Element { kind, name });
                }
            }
        }
        Ok(())
    }
}

/// Every record must be an object, with the names of its fields, and a role
/// must be a text.
fn check_records(description: &Value) -> Result<(), String> {
    let check = |place: String, value: &Value| match value {
        Value::Object(_) => Ok(()),
        _ => Err(format!("{place}: it must be an object, with named fields")),
    };
    check("the description".into(), description)?;
    for name in ["source", "picture"] {
        let value = description.get(name).filter(|v| !v.is_null());
        value.map_or(Ok(()), |value| check(name.into(), value))?;
    }
    for list in ["elements", "groups", "presentations"] {
        let records = description.get(list).and_then(Value::as_array);
        for (i, record) in records.into_iter().flatten().enumerate() {
            check(format!("{list}: number {i}"), record)?;
            let role = record.get("role");
            if role.is_some_and(|role| !role.is_string() && !role.is_null()) {
                return Err(format!("{list}: number {i}: the role must be a text"));
            }
        }
    }
    Ok(())
}

impl Picture {
    /// Writes the start and the frame rate, each one only if it is stated.
    fn complete(&self, programme: &mut Programme) -> Result<(), String> {
        if let Some(start) = self.start {
            if !(-MAX_START..=MAX_START).contains(&start) {
                return Err(format!("start: {start} samples; at most 2^40 either way"));
            }
            programme.start = start;
        }
        if let Some([numerator, denominator]) = self.frame_rate {
            // No number if both are 0, so refused too.
            let rate = f64::from(numerator) / f64::from(denominator);
            if !FRAME_RATES.contains(&rate) {
                return Err(format!(
                    "frame_rate: {numerator}/{denominator} is not from 1 to 1000 frames per second"
                ));
            }
            programme.frame_rate = Some([numerator, denominator].map(u64::from));
        }
        Ok(())
    }
}

impl GroupDescription {
    fn read(&self, count: usize) -> Result<Group, String> {
        Ok(Group {
            role: match self.role {
                None => Role::Unstated,
                Some(RoleName::Dialogue) => Role::Dialogue,
                Some(RoleName::MusicAndEffects) => Role::MusicAndEffects,
                Some(RoleName::AudioDescription) => Role::AudioDescription,
                Some(RoleName::Commentary) => Role::Commentary,
            },
            language: self
                .language
                .as_deref()
                .map_or(Ok(String::new()), language)?,
            name: text(&self.name)?,
            gain_range: gain_range(self.gain_range.unwrap_or_default())?,
            elements: element_list(&self.elements, count)?,
        })
    }
}

impl PresentationDescription {
    fn read(&self, count: usize) -> Result<Presentation, String> {
        Ok(Presentation {
            name: text(&self.name)?,
            language: self
                .language
                .as_deref()
                .map_or(Ok(String::new()), language)?,
            elements: element_list(&self.elements, count)?,
            measurements: vec![],
            level: 0,
            gains: vec![],
        })
    }
}

/// A name that a player can show.
fn text(name: &str) -> Result<String, String> {
    if name.trim().is_empty() {
        return Err("the name is empty".into());
    }
    if name.trim() != name || name.contains(char::is_control) {
        return Err(format!(
            "the name {name:?} has a control character, or a space at one end"
        ));
    }
    Ok(name.into())
}

/// From dB to the quarters of a dB of the format.
fn gain_range(range: [f64; 2]) -> Result<[i64; 2], String> {
    let [low, high] = range;
    let refused = |reason| Err(format!("gain_range: from {low} to {high} dB: {reason}"));
    if range.iter().any(|gain| (gain * 4.).fract() != 0.) {
        return refused("the step is 0.25 dB");
    }
    // Otherwise no setting would leave the mix as it was made.
    if !(-MAX_GAIN..=0.).contains(&low) || !(0. ..=MAX_GAIN).contains(&high) {
        return refused("it must include 0, and stay within 60 dB");
    }
    Ok(range.map(|gain| (gain * 4.) as i64))
}

fn element_list(given: &[usize], count: usize) -> Result<Vec<u8>, String> {
    if given.is_empty() {
        return Err("no element".into());
    }
    let mut list = vec![];
    for &element in given {
        if element >= count {
            return Err(format!(
                "there is no element {element}: they go from 0 to {}",
                count - 1
            ));
        }
        // At most 255 elements: more were refused with the samples.
        let element = u8::try_from(element).map_err(|_| format!("element {element}: too many"))?;
        if list.contains(&element) {
            return Err(format!("element {element} is listed twice"));
        }
        list.push(element);
    }
    Ok(list)
}
