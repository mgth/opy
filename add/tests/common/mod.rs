// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright 2026 The OPY format authors

//! Small films in several languages.
#![allow(dead_code)] // no test file uses it all

use std::path::{Path, PathBuf};

use opy_encoder::block::{self, put_block, put_unit, put_uv, seal_blocks, UnitChecks};
use opy_encoder::encoder::{encode, encode_to, CrossSettings, Groups, Settings};
use opy_encoder::header::Header;
use opy_encoder::motion::{Gain, Values as Statement};
use opy_encoder::output::Matroska;
use opy_encoder::programme::{
    self as written, Element, Grid, Group, Label, Measure, Measurement, Presentation, Programme,
    Role, SourceStream,
};
use opy_encoder::rounding::{Rounded, Rounding};
use opy_encoder::scene::SceneWriter;
use opy_encoder::source::{MemorySource, Source};

pub const UNIT_SIZE: usize = 2400;

/// A folder of its own for each test.
pub fn folder(name: &str) -> PathBuf {
    // Cargo gives this one to the tests of this folder, and not to those in `src`.
    let place = option_env!("CARGO_TARGET_TMPDIR");
    let place = place.unwrap_or(concat!(env!("CARGO_MANIFEST_DIR"), "/target/tmp"));
    let path = Path::new(place).join(name);
    let _ = std::fs::remove_dir_all(&path);
    std::fs::create_dir_all(&path).unwrap();
    path
}

/// Noise, the same for the same seed.
pub fn noise(seed: u32, length: usize, amplitude: i32) -> Vec<i32> {
    let mut state = seed.wrapping_mul(0x9E37_79B9) | 1;
    let mut next = || {
        state = state.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
        (state >> 8) as i32 % amplitude
    };
    (0..length).map(|_| next()).collect()
}

/// A film in one language, before it is coded.
#[derive(Clone)]
pub struct Film {
    pub sample_rate: u32,
    pub samples: Vec<Vec<i32>>,
    pub programme: Programme,
    /// Element, sample, ramp, position and gain.
    pub moves: Vec<(usize, u64, u32, [i32; 3], i32)>,
    /// Source, sample, bytes.
    pub data: Vec<(usize, u64, Vec<u8>)>,
    pub settings: Settings,
}

pub fn channel(label: &str) -> Element {
    written::Kind::Channel(Label::from_name(label).unwrap()).into()
}

/// `common` elements, the last of which is an object that moves, then `voices` ones of
/// this language, the last of which moves too. Everything that a file may say is there.
pub fn film(language: &str, common: usize, voices: usize) -> Film {
    let length = 4 * UNIT_SIZE + 700;
    let seed = language.bytes().fold(7, |sum, b| sum * 31 + u32::from(b));
    // The common part is alike from one element to the next, and so are the voices:
    // each is best predicted from another.
    let theme = noise(1, length, 1 << 18);
    let voice = noise(seed, length, 1 << 16);
    let mut samples = vec![];
    for element in 0..common + voices {
        let (base, seed) = match element < common {
            true => (&theme, 100),
            false => (&voice, seed),
        };
        let own = noise(seed + element as u32, length, 1 << 9);
        samples.push(base.iter().zip(own).map(|(a, b)| a + b).collect());
    }
    let labels = ["L", "R", "C", "LFE", "Ls", "Rs"];
    let mut elements: Vec<Element> = (0..common + voices)
        .map(|e| channel(labels[if e < common { e % 6 } else { 2 }]))
        .collect();
    for (moving, name) in [(common - 1, "engine"), (common + voices - 1, "narrator")] {
        elements[moving] = Element {
            kind: written::Kind::Object,
            name: name.into(),
        };
    }
    let grid = Grid {
        position: [31, 31, 15],
        size: 31,
        gain: 1,
        scalar: 32,
    };
    let list = |from: usize, to: usize| (from as u8..to as u8).collect::<Vec<u8>>();
    let mut programme = Programme::new(grid, elements);
    programme.start = 480;
    programme.frame_rate = Some([24_000, 1001]);
    programme.groups = vec![
        Group {
            role: Role::MusicAndEffects,
            language: String::new(),
            name: "music".into(),
            gain_range: [-40, 8],
            elements: list(0, common - 1),
        },
        Group {
            role: Role::Dialogue,
            language: language.into(),
            name: format!("voices {language}"),
            gain_range: [-24, 24 + (seed % 9) as i64],
            elements: list(common, common + voices),
        },
    ];
    programme.presentations = vec![Presentation {
        name: format!("version {language}"),
        language: language.into(),
        elements: list(0, common + voices),
        measurements: vec![],
        level: 0,
        gains: vec![],
    }];
    programme.sources = vec![
        SourceStream::new("a bed".into(), true, 0..common),
        SourceStream::new(format!("a dub {language}"), false, common..common + voices),
    ];
    let mut moves = vec![];
    let mut data = vec![];
    for step in 0..6u64 {
        let at = step * 1700;
        let place = [step as i32 * 5, 20, 3];
        moves.push((common - 1, at, 900, place, -(step as i32)));
        moves.push((
            common + voices - 1,
            at + 5,
            300,
            [30 - place[0], seed as i32 % 30, 0],
            -9,
        ));
        data.push((0, at, vec![step as u8; 30]));
        data.push((1, at, vec![step as u8 ^ seed as u8; 20]));
    }
    Film {
        sample_rate: 48_000,
        samples,
        programme,
        moves,
        data,
        settings: Settings {
            unit_size: Some(UNIT_SIZE),
            block_size: Some(480),
            threads: 2,
            ..Settings::default()
        },
    }
}

impl Film {
    /// Only fixed channels that do not move, with the measurements that this allows.
    pub fn fixed(mut self) -> Film {
        self.moves.clear();
        for element in &mut self.programme.elements {
            if element.kind == written::Kind::Object {
                *element = channel("C");
            }
        }
        let value = -2300 - i64::from(self.samples.last().unwrap()[0] % 100);
        let measurements = [(Measure::Integrated, value), (Measure::TruePeak, -100)];
        let measurements = measurements.map(|(kind, value)| Measurement { kind, value });
        self.programme.presentations[0].measurements = measurements.into();
        self
    }

    /// Every element in this coding group.
    pub fn grouped(mut self, groups: Vec<u8>) -> Film {
        self.settings.cross_prediction = Some(CrossSettings {
            groups: Groups::Given(groups),
            ..CrossSettings::default()
        });
        self
    }

    /// Near-lossless: the samples are rounded, and the sources say so.
    pub fn rounded(mut self) -> Film {
        for source in &mut self.programme.sources {
            source.rounded = true;
        }
        let kept: Vec<usize> = (0..self.samples.len()).collect();
        let rounding = Rounding::new(self.sample_rate, &self.programme, None, &kept).unwrap();
        let mut source = self.source();
        let total = self.samples[0].len();
        self.samples = Rounded::new(&mut source, rounding)
            .unwrap()
            .read(0, total)
            .unwrap();
        self
    }

    /// Cuts or repeats the sound.
    pub fn length(mut self, length: usize) -> Film {
        for samples in &mut self.samples {
            *samples = samples.iter().copied().cycle().take(length).collect();
        }
        self.data.retain(|d| d.1 < length as u64);
        self
    }

    fn scene(&self) -> opy_encoder::scene::Scene {
        let total = self.samples[0].len() as u64;
        let units = self.settings.units(self.sample_rate, total).unwrap();
        let mut scene =
            SceneWriter::with_units(self.programme.clone(), self.sample_rate, units).unwrap();
        for &(element, at, ramp, position, gain) in &self.moves {
            let values = Statement {
                position: Some(position),
                gain: Some(Gain::Level(gain)),
                ..Statement::default()
            };
            scene.state(element, at, ramp, values).unwrap();
        }
        for (source, at, bytes) in &self.data {
            scene.data(*source, "tag", *at, bytes).unwrap();
        }
        scene.finish().unwrap()
    }

    fn source(&self) -> MemorySource {
        MemorySource {
            sample_rate: self.sample_rate,
            samples: self.samples.clone(),
        }
    }

    pub fn stream(&self) -> Vec<u8> {
        let mut file = vec![];
        encode(
            &mut self.source(),
            Some(&self.scene()),
            &mut file,
            &self.settings,
        )
        .unwrap();
        file
    }

    pub fn track(&self) -> Vec<u8> {
        let mut track = std::io::Cursor::new(vec![]);
        let mut output = Matroska::new(&mut track);
        encode_to(
            &mut self.source(),
            Some(&self.scene()),
            &mut output,
            &self.settings,
        )
        .unwrap();
        track.into_inner()
    }
}

/// The type and the payload of each block.
pub type Blocks = Vec<(u64, Vec<u8>)>;

pub fn blocks(mut fields: block::Reader) -> Blocks {
    std::iter::from_fn(|| fields.block().unwrap())
        .map(|(kind, payload)| (kind, payload.to_vec()))
        .collect()
}

/// Changes the blocks of a stream, and gives it the right checks. `start` gets those
/// before the first unit, and `unit` those of a unit, after its number.
pub fn edited(
    file: &[u8],
    start: impl Fn(&mut Blocks),
    unit: impl Fn(u64, &mut Blocks),
) -> Vec<u8> {
    let mut before = blocks(block::Reader::new(&file[4..]));
    let units = before.split_off(before.iter().position(|b| b.0 == block::UNIT).unwrap());
    // The size of the largest unit may change.
    let mut header = Header::read(&before[0].1).unwrap();
    header.largest_unit = 0;
    before[0].1 = header.write();
    start(&mut before);
    let checks = UnitChecks::of(&before[0].1).unwrap();
    let mut out = file[..4].to_vec();
    for (kind, payload) in &before {
        put_block(&mut out, *kind, payload);
    }
    for (_, payload) in units {
        let mut fields = block::Reader::new(&payload);
        let mut new = vec![];
        let values: [u64; 4] = std::array::from_fn(|_| fields.uv().unwrap());
        for value in values {
            put_uv(&mut new, value);
        }
        fields.fields_check().unwrap();
        let mut inner = blocks(fields);
        unit(values[0], &mut inner);
        let check = checks.of_fields(&new);
        new.extend(check.to_le_bytes());
        let begin = new.len();
        for (kind, payload) in inner {
            put_block(&mut new, kind, &payload);
        }
        seal_blocks(&mut new[begin..], check);
        put_unit(&mut out, &new, checks);
    }
    out
}

/// Makes every presentation claim this level, true or not.
pub fn claiming(file: &[u8], level: u8) -> Vec<u8> {
    let claim = |blocks: &mut Blocks| {
        let head = opy_decoder::Head::parse(&blocks[0].1).unwrap();
        let block = blocks.iter_mut().find(|b| b.0 == block::PROGRAMME).unwrap();
        let mut programme = opy_decoder::Programme::parse(&block.1, &head).unwrap();
        let presentations = programme.presentations.iter_mut();
        presentations.for_each(|p| p.level = level);
        block.1 = opy_add::programme::payload(&programme, "a test", true);
    };
    edited(file, claim, |_, _| {})
}

/// Makes the header state no length.
pub fn without_length(blocks: &mut Blocks) {
    let mut header = Header::read(&blocks[0].1).unwrap();
    header.total = 0;
    blocks[0].1 = header.write();
}

/// Gives elements that move a curve each in a unit: a straight line of this length.
pub fn with_curves(file: &[u8], index: u64, elements: &[u8], duration: u64) -> Vec<u8> {
    let add = |unit: u64, blocks: &mut Blocks| {
        if unit != index {
            return;
        }
        let mut payload = vec![elements.len() as u8];
        for &element in elements {
            let mut curve = vec![];
            // Position, from sample 10 on, deviation 3, straight.
            for field in [element.into(), 0, 20, duration, 3, 1] {
                put_uv(&mut curve, field);
            }
            curve.extend([2, 4, 6, 8, 10, 12, 0]);
            payload.push(curve.len() as u8);
            payload.extend(curve);
        }
        let mut motion = blocks.iter().position(|b| b.0 == block::MOTION);
        if motion.is_none() {
            motion = blocks
                .iter()
                .rposition(|b| b.0 == block::AUDIO)
                .map(|b| b + 1);
            blocks.insert(motion.unwrap(), (block::MOTION, vec![0]));
        }
        blocks.insert(motion.unwrap() + 1, (block::CURVES, payload));
    };
    edited(file, |_| {}, add)
}
