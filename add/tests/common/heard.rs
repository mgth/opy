// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright 2026 The OPY format authors

//! What a player hears of a file.
#![allow(dead_code)] // no test file uses it all

use opy_decoder::{
    Curve, Decoder, Event, Kind, LevelCheck, Limits, Presentation, Reader, Role, Values,
};
use opy_encoder::block;

use crate::common::blocks;

/// Everything that a player gets of one element.
#[derive(Debug, Clone, PartialEq)]
pub struct Heard {
    pub kind: Kind,
    pub name: String,
    pub samples: Vec<i32>,
    /// The values at every 50th sample, curves included, as a simple player and as a
    /// better one has them.
    pub values: Vec<[Values; 2]>,
    /// Unit, and event.
    pub events: Vec<(u64, Event)>,
    pub curves: Vec<(u64, Curve)>,
}

/// A group.
#[derive(Debug, Clone, PartialEq)]
pub struct Together {
    pub role: Role,
    pub language: String,
    pub name: String,
    pub gain_range: [i64; 2],
    /// In order.
    pub elements: Vec<usize>,
}

/// A presentation of a file. Elements are counted in the order in which it names them.
#[derive(Debug, Clone, PartialEq)]
pub struct Version {
    pub name: String,
    pub language: String,
    pub measurements: Vec<opy_decoder::Measurement>,
    pub elements: Vec<Heard>,
    /// Those that it plays whole.
    pub groups: Vec<Together>,
    /// Format, lossy, rounded, elements, and the data with its unit, tag and delay: the
    /// sources that it plays whole.
    pub sources: Vec<(String, bool, bool, Vec<usize>, SourceData)>,
}

impl Version {
    /// What `--language` does.
    pub fn speak(&mut self, language: &str) {
        self.language = language.into();
        let dialogues = self.groups.iter_mut().filter(|g| g.role == Role::Dialogue);
        dialogues.for_each(|group| group.language = language.into());
    }
}

pub type SourceData = Vec<(Option<u64>, String, u64, Vec<u8>)>;

/// The stream of a file, which may be a Matroska one, read by the crate that says how.
pub fn stream_of(file: &[u8]) -> Vec<u8> {
    if !file.starts_with(&opy_matroska::SIGNATURE) {
        return file.to_vec();
    }
    let mut track = opy_matroska::Reader::open(std::io::Cursor::new(file)).unwrap();
    let mut stream = track.codec_private().to_vec();
    while let Some(block) = track.next_block().unwrap() {
        stream.extend(block.data);
    }
    stream
}

/// The reference decoder plays a presentation within the level that it claims, if any.
fn within_its_level(file: &[u8], presentation: &Presentation) {
    if presentation.level == 0 {
        return;
    }
    let mut reader = Reader::open(file).unwrap();
    let programme = reader.programme().unwrap();
    reader.go_by(presentation).unwrap();
    let head = reader.head().clone();
    let mut decoder = Decoder::new(&head, &Limits::default()).unwrap();
    while let Some(unit) = reader.next_unit().unwrap() {
        decoder.decode(&unit).unwrap();
        unit.motion(programme.as_ref()).unwrap();
        unit.curves(&head).unwrap();
    }
}

/// Reads a whole file with the reference decoder, which also checks what its level
/// promises. The decoder of the encoder must find the same samples.
pub fn versions(file: &[u8]) -> Vec<Version> {
    let file = &stream_of(file);
    let mut reader = Reader::open(file).unwrap();
    let head = reader.head().clone();
    let programme = reader.programme().unwrap().unwrap();
    let mut decoder = Decoder::new(
        &head,
        &Limits {
            without_level: true,
            ..Limits::default()
        },
    )
    .unwrap();
    let mut level = LevelCheck::new(&head);
    let mut sources: Vec<SourceData> = vec![vec![]; programme.sources.len()];
    for source in reader.sources(Some(&programme)) {
        let source = source.unwrap();
        sources[source.source].push((None, source.tag.into(), 0, source.data.into()));
    }
    let elements = programme.elements.iter();
    let mut heard: Vec<Heard> = elements
        .map(|element| Heard {
            kind: element.kind,
            name: element.name.into(),
            samples: vec![],
            values: vec![],
            events: vec![],
            curves: vec![],
        })
        .collect();
    let sizes = blocks(block::Reader::new(&file[4..])).into_iter();
    let mut sizes = sizes.filter(|b| b.0 == block::UNIT).map(|b| b.1.len());
    let mut largest = 0;
    while let Some(unit) = reader.next_unit().unwrap() {
        // The fields around the payload take at least six bytes.
        let bytes = sizes.next().unwrap() + 6;
        largest = largest.max(bytes as u64);
        level.unit(&unit, bytes).unwrap();
        let decoded = decoder.decode(&unit).unwrap();
        let motion = unit.motion(Some(&programme)).unwrap();
        let curves = unit.curves(&head).unwrap();
        for (element, heard) in heard.iter_mut().enumerate() {
            heard
                .samples
                .extend(decoded.samples(element).unwrap().iter());
            let mine = curves.iter().filter(|c| c.element == element);
            heard.curves.extend(mine.map(|curve| {
                let curve = Curve {
                    element: 0,
                    ..curve
                };
                (unit.index, curve)
            }));
            if let Some(motion) = &motion {
                let events = motion.events(element).into_iter().flatten();
                heard.events.extend(events.map(|e| (unit.index, e)));
                let simple = motion.track(element);
                let better = motion.track_with_curves(element, &curves);
                if let (Some(mut simple), Some(mut better)) = (simple, better) {
                    let times = (0..unit.count).step_by(50);
                    heard
                        .values
                        .extend(times.map(|t| [simple.at(t), better.at(t)]));
                }
            }
        }
        for source in unit.sources(Some(&programme)) {
            let source = source.unwrap();
            sources[source.source].push((
                Some(unit.index),
                source.tag.into(),
                source.delay as u64,
                source.data.into(),
            ));
        }
    }
    assert!(head.largest_unit == 0 || (largest..largest + 20).contains(&head.largest_unit));
    let (_, samples) = opy_encoder::decoder::decode_file(file).unwrap();
    assert!(samples.iter().eq(heard.iter().map(|h| &h.samples)));

    programme
        .presentations
        .iter()
        .for_each(|p| within_its_level(file, p));
    let presentations = programme.presentations.iter();
    presentations
        .map(|presentation| {
            let places = |list: &[u8]| -> Option<Vec<usize>> {
                let place = |e| presentation.elements.iter().position(|p| p == e);
                list.iter().map(place).collect()
            };
            let groups = programme.groups.iter().filter_map(|g| {
                let mut elements = places(&g.elements)?;
                elements.sort_unstable();
                Some(Together {
                    role: g.role,
                    language: g.language.into(),
                    name: g.name.into(),
                    gain_range: g.gain_range,
                    elements,
                })
            });
            let sources = programme.sources.iter().zip(&sources);
            let sources = sources.filter_map(|(s, data)| {
                let elements = places(&s.elements)?;
                Some((s.format.into(), s.lossy, s.rounded, elements, data.clone()))
            });
            let elements = presentation.elements.iter();
            Version {
                name: presentation.name.into(),
                language: presentation.language.into(),
                measurements: presentation.measurements.clone(),
                elements: elements.map(|&e| heard[usize::from(e)].clone()).collect(),
                groups: groups.collect(),
                sources: sources.collect(),
            }
        })
        .collect()
}
