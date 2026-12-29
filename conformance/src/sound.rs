// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright 2026 The OPY format authors

//! Accepted streams of sections 1 to 5. The expected samples are those given
//! to the writer, except for random data, which has no writer: there they are
//! those of the check decoder of the encoder.

use crate::common::dump::Output;
use crate::common::writer::sized;
use crate::common::*;
use crate::Accepted;
use opy_decoder::crc16;
use opy_encoder::block::UnitChecks;
use opy_encoder::coefficients::{CoefficientModels, Coefficients, ORDERS};
use opy_encoder::cross::{References, Weights};
use opy_encoder::element::{self, Layout};
use opy_encoder::filter::FilterShape;
use opy_encoder::header::Header;
use opy_encoder::model::Model;
use opy_encoder::range_coder::{Coder, RangeEncoder};
use opy_encoder::residual::{self, Law, LawModels};
use opy_encoder::steps::Steps;
use opy_encoder::tables::{tables, SYMBOLS};
use opy_encoder::units::Place;

const TOP: i32 = (1 << 23) - 1;

/// The coefficients of a prediction block: element, first sample in the unit,
/// number of references, and those of the block before.
pub type Choose<'a> = &'a mut dyn FnMut(usize, usize, usize, &Coefficients) -> Coefficients;

pub struct Sound {
    pub header: Header,
    pub samples: Samples,
    /// F and the decoding order of each unit, repeated.
    pub units: Vec<(usize, Vec<usize>)>,
    /// Samples per unit; none if all have the size of HEAD.
    pub counts: Vec<usize>,
}

impl Sound {
    /// Every element in one group, in one unit, with F = 0.
    pub fn new(samples: Samples) -> Self {
        let (total, elements) = (samples[0].len(), samples.len());
        Sound {
            header: Header {
                cross_prediction: false,
                sample_rate: 48_000,
                unit_size: total,
                block_size: 64,
                total: total as u64,
                largest_unit: 0,
                groups: vec![0; elements],
                filters: vec![],
                level: 0,
            },
            samples,
            units: vec![(0, (0..elements).collect())],
            counts: vec![],
        }
    }

    /// Samples per unit.
    fn counts(&self) -> Vec<usize> {
        if !self.counts.is_empty() {
            return self.counts.clone();
        }
        let (total, size) = (self.samples[0].len(), self.header.unit_size);
        (0..total).step_by(size).map(|first| size.min(total - first)).collect()
    }

    pub fn write(&self, choose: Choose) -> Vec<u8> {
        let header = &self.header;
        let mut end = 0;
        let units = self.counts().into_iter().enumerate().map(|(index, count)| {
            let (phase, order) = &self.units[index % self.units.len()];
            let first = end;
            end += count;
            let of = |element: usize| &self.samples[element][first..end];
            let layout =
                Layout { phase: *phase, block_size: header.block_size, filters: &header.filters };
            let blocks = order.iter().enumerate().map(|(position, &element)| {
                let same = |&&j: &&usize| {
                    header.cross_prediction && header.groups[j] == header.groups[element]
                };
                let before: Vec<_> = order[..position].iter().filter(same).collect();
                let references = References::new(before.iter().map(|&&j| of(j)));
                let steps = Steps::measure(of(element), *phase);
                let data = element::encode(of(element), &steps, &references, layout, |block, c| {
                    choose(element, block.start, before.len(), c)
                });
                audio(element as u64, &data)
            });
            unit(
                index as u64,
                first as u64,
                count as u64,
                *phase as u64,
                &blocks.collect::<Vec<_>>(),
            )
        });
        file(&header.write(), &units.collect::<Vec<_>>())
    }

    pub fn vector(
        self,
        name: &'static str,
        rules: &'static [&'static str],
        about: &'static str,
        choose: Choose,
    ) -> Accepted {
        let file = self.write(choose);
        Accepted { name, rules, about, file, output: self.output(), points: vec![] }
    }

    fn output(&self) -> Output<'static> {
        Output { units: self.counts(), samples: self.samples.clone(), ..Output::default() }
    }
}

fn accepted(
    name: &'static str,
    rules: &'static [&'static str],
    about: &'static str,
    file: Vec<u8>,
    unit_size: usize,
    samples: Samples,
) -> Accepted {
    let total = samples[0].len();
    let units = (0..total).step_by(unit_size).map(|first| unit_size.min(total - first)).collect();
    let output = Output { units, samples, ..Output::default() };
    Accepted { name, rules, about, file, output, points: vec![] }
}

/// No prediction at all.
fn plain(_: usize, _: usize, _: usize, _: &Coefficients) -> Coefficients {
    Coefficients::default()
}

/// A sample of at most `bits` bits, sign included.
fn noise(random: &mut Random, bits: u32) -> i32 {
    (random.below(1 << bits) as i64 - (1 << (bits - 1))) as i32
}

/// Something that a linear prediction follows: a decaying resonance, excited
/// from time to time.
pub fn tone(random: &mut Random, count: usize, bits: u32) -> Vec<i32> {
    let (mut a, mut b) = (0i64, 0i64);
    let samples = (0..count).map(|t| {
        let kick = if t % 97 == 0 { i64::from(noise(random, bits)) } else { 0 };
        let next = (1950 * a - 1000 * b) / 1024 + kick / 4 + i64::from(noise(random, 5));
        (b, a) = (a, next.clamp(-(1 << 23), i64::from(TOP)));
        a as i32
    });
    samples.collect()
}

/// A coefficient of any size up to `bits` bits.
fn weight(random: &mut Random, bits: u64) -> i32 {
    let bits = 1 + random.below(bits);
    let limit = (1 << 25) - 2; // the largest that `number` can say
    ((random.below(1 << bits) as i32) - (1 << (bits - 1))).clamp(-limit, limit)
}

/// Random coefficients, kept from the block before one time out of three.
pub fn any_coefficients(
    random: &mut Random,
    references: usize,
    last: &Coefficients,
) -> Coefficients {
    if random.below(3) == 0 {
        return last.clone();
    }
    let order = random.pick(&ORDERS.map(|order| order as u64));
    let bits = random.pick(&[4, 11, 11, 26]);
    let own = (0..order).map(|_| weight(random, bits)).collect();
    let used: Vec<usize> = (0..references).filter(|_| random.below(2) == 0).collect();
    let bits = random.pick(&[2, 12, 26]);
    Coefficients { own, cross: Weights::new(used.into_iter().map(|j| (j, weight(random, bits)))) }
}

/// A number of each length that 5.2 can code, k = 0 to 24, in turn.
fn of_length(random: &mut Random, turn: usize) -> i32 {
    let size = 1 << (turn % 25);
    let value = (size - 1 + random.below(size as u64) as i32).min((1 << 25) - 2);
    if turn % 50 < 25 {
        value
    } else {
        -value
    }
}

fn filters(shapes: &[(usize, u16)]) -> Vec<FilterShape> {
    shapes.iter().map(|&(taps, rate)| FilterShape { taps, rate }).collect()
}

pub fn vectors() -> Vec<Accepted> {
    let mut out = structure();
    out.extend(coded());
    out.extend(random_data());
    out
}

/// Sections 1 to 4, with small audio.
/// Bytes of each UNIT block.
fn sizes(file: &[u8]) -> Vec<u64> {
    let (at, _) = uv_at(file, 4).unwrap();
    let (at, head) = uv_at(file, at).unwrap();
    let mut rest = &file[at + head as usize + 2..];
    let mut out = Vec::new();
    while let Some((_, _, size)) = unit_fields(rest) {
        out.push(size as u64);
        rest = &rest[size..];
    }
    out
}

fn structure() -> Vec<Accepted> {
    let mut random = Random(11);
    let mut out = Vec::new();

    let small = |random: &mut Random, elements: usize, total: usize| {
        Sound::new((0..elements).map(|_| tone(random, total, 16)).collect())
    };
    let mut sound = small(&mut random, 1, 1);
    sound.header.sample_rate = 8000;
    out.push(sound.vector(
        "header-lowest",
        &["3.ranges"],
        "Every field of HEAD at its lowest value: one element of one sample.",
        &mut plain,
    ));

    let mut sound = small(&mut random, 255, 3);
    sound.header.sample_rate = 192_000;
    sound.header.unit_size = 960_000;
    sound.header.block_size = 65_536;
    sound.header.groups = (0..255).collect();
    sound.header.filters = filters(&[(1024, 65_535); 4]);
    sound.header.largest_unit = (1 << 42) - 1; // on six bytes
    out.push(sound.vector(
        "header-highest",
        &["3.ranges", "3.largest-unit", "3.groups", "5.6-filter"],
        "255 elements, each in its own group, and the other fields at their highest value, \
         but for `tools`, `total` and `level`; `largest_unit` is 2^42 - 1.",
        &mut plain,
    ));

    let mut sound = small(&mut random, 4, 900);
    sound.header.unit_size = 250;
    sound.header.groups = vec![0, 3, 0, 3];
    sound.units = vec![
        (0, vec![2, 0, 3, 1]),
        (1, vec![0, 1, 2, 3]),
        (159, vec![3, 2, 1, 0]),
        (150, vec![1, 3, 0, 2]), // of 150 samples: one piece
    ];
    out.push(sound.vector(
        "decoding-orders",
        &["3.groups", "4.fields", "4.lengths", "4.order", "5.3-pieces"],
        "Decoding orders and step phases that change from unit to unit; the last unit is \
         shorter and holds one step piece. Groups are stated but have no effect.",
        &mut plain,
    ));

    let mut sound = small(&mut random, 1, 300);
    sound.header.unit_size = 100;
    sound.units = vec![(159, vec![0]), (100, vec![0]), (99, vec![0])];
    out.push(sound.vector(
        "step-phases",
        &["5.3-pieces"],
        "Units of 100 samples with a step phase of 159, 100 and 99: one piece, one piece, then \
         two, the last of which is one sample.",
        &mut plain,
    ));

    let mut sound = small(&mut random, 3, 902);
    sound.header.unit_size = 250;
    sound.header.filters = filters(&[(16, 3000)]);
    sound.counts = vec![1, 250, 160, 7, 250, 101, 2, 131];
    sound.units = vec![(0, vec![0, 1, 2]), (60, vec![2, 1, 0]), (159, vec![1, 0, 2])];
    out.push(sound.vector(
        "unit-lengths",
        &["4.lengths", "4.sequence", "4.alone", "5.3-pieces"],
        "Units of 1 to U samples in any order, as cuts and joins leave them.",
        &mut plain,
    ));

    let mut sound = small(&mut random, 2, 540);
    sound.header.unit_size = 250;
    sound.header.total = 0;
    sound.header.largest_unit = sizes(&sound.write(&mut plain)).into_iter().max().unwrap();
    out.push(sound.vector(
        "total-not-stated",
        &["3.total", "3.largest-unit"],
        "`total` is 0: the stream ends with the file. `largest_unit` is exact.",
        &mut plain,
    ));

    // The next ones change a file without changing its samples.
    let mut sound = small(&mut random, 2, 500);
    sound.header.unit_size = 300;
    let parts = Parts::of(&sound.write(&mut plain));
    let write = |head: &[u8], around: &[Vec<u8>], inside: &[Vec<u8>], tail: &[u8]| {
        let mut blocks = around.to_vec();
        for part in &parts.units {
            let mut payload = inside.to_vec();
            for (element, data) in &part.audio {
                payload.push(audio(*element, &longer(data, tail)));
                payload.extend_from_slice(inside);
            }
            blocks.push(unit(part.index, part.start, part.count, part.phase, &payload));
            blocks.extend_from_slice(around);
        }
        file(head, &blocks)
    };
    let unknown = [block(0, &[]), block(8, b"later"), block((1 << 40) + 2, &[0xFF; 200])];
    let with_gains = [&unknown[..], &[block(12, &[1, 2, 3])]].concat();
    let mut add = |name, rules, about, file| {
        out.push(accepted(name, rules, about, file, 300, sound.samples.clone()));
    };
    add(
        "skipped-blocks",
        &["2.skip-even", "2.gains"],
        "Blocks of unknown even types everywhere after HEAD, in the file and in the units, \
         and a GAINS block, which version 1 skips.",
        write(&parts.head, &unknown, &with_gains, &[]),
    );
    add(
        "later-fields",
        &["2.later-fields", "3.unit-checks", "5.1-end"],
        "Bytes after the known fields of HEAD, and after the last number of the first part of \
         each element.",
        write(&[&parts.head[..], &[7, 0xFF, 0xFF]].concat(), &[], &[], &[0x5A; 9]),
    );
    // HEAD, block type and length with leading zero groups, up to nine bytes.
    let long = |value: u64, bytes: u32| -> Vec<u8> {
        let group = |i| (value >> (7 * i)) as u8 & 0x7F | u8::from(i + 1 < bytes) << 7;
        (0..bytes).map(group).collect()
    };
    let mut head = vec![parts.head[0]];
    let mut fields = &parts.head[1..];
    let mut width = 9;
    while !fields.is_empty() {
        let length = fields.iter().position(|byte| byte & 0x80 == 0).unwrap() + 1;
        let value = (0..length).map(|i| u64::from(fields[i] & 0x7F) << (7 * i)).sum();
        head.extend(long(value, width.max(length as u32)));
        fields = &fields[length..];
        width = if width == 2 { 9 } else { width - 1 };
    }
    let rest = write(&head, &[], &[], &[]);
    let usual = 4 + block(1, &head).len();
    let mut bytes = [long(1, 9), long(head.len() as u64, 8), head].concat();
    bytes.extend(crc16(&bytes).to_le_bytes());
    add(
        "long-integers",
        &["1.uv", "3.unit-checks"],
        "HEAD with integers of up to nine bytes, whose leading groups are zero.",
        [b"OPY1", &bytes[..], &rest[usual..]].concat(),
    );
    out
}

/// Coded data with more bytes at the end of its first part. The end of the second
/// one is where its plain bits start.
fn longer(data: &[u8], tail: &[u8]) -> Vec<u8> {
    let (from, length) = uv_at(data, 0).unwrap();
    let (first, second) = data[from..].split_at(length as usize);
    [sized(&[first, tail].concat()), second.to_vec()].concat()
}

/// Section 5.
fn coded() -> Vec<Accepted> {
    let mut random = Random(12);
    let mut out = Vec::new();

    let mut sound = Sound::new(vec![vec![0; 700], vec![0; 700], vec![0; 700]]);
    sound.header.unit_size = 400;
    let written = Parts::of(&sound.write(&mut plain));
    assert!(written.units[0].audio.iter().all(|(_, data)| data.is_empty()));
    let mut written = written;
    written.units[0].audio[1].1 = vec![0; 3]; // zeros that an encoder drops
    let samples = sound.samples.clone();
    let about = "Empty coded data, or a few zero bytes: silence.";
    out.push(accepted("silence", &["5.1-end"], about, written.write(), 400, samples));

    // `code` starts at `range`, and never falls below: each bit is 0, so each
    // piece is not like the one before, and of step -1.
    let mut sound = Sound::new(vec![vec![0; 700]]);
    let mut parts = Parts::of(&sound.write(&mut plain));
    parts.units[0].audio[0].1 = sized(&[0xFF; 40]);
    let samples = std::mem::take(&mut sound.samples);
    let about = "Coded data of 0xFF bytes, whose `code` is never below `range`: silence.";
    out.push(accepted("code-above-range", &["5.1-code"], about, parts.write(), 700, samples));

    // Every step at least three times, in a random order. The first piece is
    // short, and so is the last.
    let mut steps: Vec<i8> = (0..90).map(|i| i % 25 - 1).collect();
    (1..steps.len()).for_each(|i| steps.swap(i, random.below(i as u64 + 1) as usize));
    let mut samples = Vec::new();
    for (i, &step) in steps.iter().enumerate() {
        let from = samples.len();
        let count = [71, 160, 127][usize::from(i > 0) + usize::from(i == 89)];
        samples.extend((0..count).map(|_| match step {
            -1 => 0,
            _ => noise(&mut random, 24 - step as u32) << step,
        }));
        if step >= 0 {
            samples[from] = -1 << step;
        }
    }
    let mut sound = Sound::new(vec![samples]);
    sound.units[0].0 = 71;
    let written = Steps::measure(&sound.samples[0], 71);
    assert!(steps.iter().enumerate().all(|(i, &step)| written.at(160 * i) == step));
    let mut chosen = Random(13);
    out.push(sound.vector(
        "steps",
        &["5.3-steps", "5.3-pieces", "5.7-step"],
        "Pieces of every step from -1 to 23, one after the other in a random order, in one \
         unit with a step phase.",
        &mut |_, _, n, last| any_coefficients(&mut chosen, n, last),
    ));

    // Values of a few steps, so that the first bit depends on where the
    // prediction falls between two steps.
    let samples = (0..160 * 60).map(|t| match t / 160 % 10 {
        9 => noise(&mut random, 2),
        step => noise(&mut random, 2) << step,
    });
    let mut sound = Sound::new(vec![samples.collect()]);
    sound.header.block_size = 100;
    out.push(sound.vector(
        "steps-quiet",
        &["5.3-steps", "5.7-step"],
        "Pieces of steps 0 to 8 whose samples are a few steps at most, with a prediction that \
         falls between the steps.",
        &mut |_, start, _, _| Coefficients {
            own: vec![[300, -200, 450, 90][start / 100 % 4]; 4],
            ..Coefficients::default()
        },
    ));

    // Pauses longer than a block, and quiet and loud passages, that come `late`
    // samples later.
    let gated = |random: &mut Random, count: usize, late: usize| -> Vec<i32> {
        let samples = tone(random, count, 22);
        let level = |t: usize| [24u32, 0, 8, 24, 0, 14][(t + 2700 - late) / 450 % 6];
        let samples = samples.iter().enumerate();
        samples.map(|(t, &x)| if level(t) == 0 { 0 } else { x >> (24 - level(t)) }).collect()
    };
    let mut sound = Sound::new(vec![gated(&mut random, 4000, 0), gated(&mut random, 4000, 70)]);
    sound.header.unit_size = 3500;
    sound.header.block_size = 100;
    let mut chosen = Random(14);
    out.push(sound.vector(
        "own-prediction",
        &["5.2-number", "5.4-blocks", "5.4-own", "5.5-prediction", "5.5-clamps"],
        "Every number of own coefficients, of many sizes, kept or changed from block to block; \
         blocks without a coded sample, which keep those before.",
        &mut |_, _, n, last| any_coefficients(&mut chosen, n, last),
    ));

    let mut samples: Samples = (0..6).map(|i| gated(&mut random, 1500, 200 * i)).collect();
    samples[4] = samples[1].iter().map(|x| x / 3).collect();
    samples[5] = (0..1500).map(|_| noise(&mut random, 24)).collect();
    let mut sound = Sound::new(samples);
    sound.header.cross_prediction = true;
    sound.header.unit_size = 1100;
    sound.header.block_size = 90;
    sound.header.groups = vec![0, 5, 0, 5, 5, 0];
    sound.units = vec![(20, vec![1, 0, 3, 4, 2, 5]), (0, vec![5, 4, 3, 2, 1, 0])];
    let mut chosen = Random(15);
    out.push(sound.vector(
        "references",
        &["3.tools", "4.order", "5.4-cross", "5.5-mix", "5.5-prediction", "5.5-clamps"],
        "Two interleaved groups with prediction between elements: sets of references that \
         change, weights of many sizes, 0 included.",
        &mut |_, _, n, last| any_coefficients(&mut chosen, n, last),
    ));

    for (name, rules, about) in [
        (
            "own-sizes",
            &["5.2-number", "5.4-own", "5.5-clamps"][..],
            "Own coefficients whose integers have every length, of both signs.",
        ),
        (
            "reference-sizes",
            &["5.2-number", "5.4-cross", "5.5-mix", "5.5-clamps"][..],
            "Weights of a reference whose integers have every length, of both signs.",
        ),
    ] {
        let of_references = name == "reference-sizes";
        let elements = 1 + usize::from(of_references);
        let samples = (0..elements).map(|_| tone(&mut random, 64 * 50, 12)).collect();
        let mut sound = Sound::new(samples);
        sound.header.cross_prediction = of_references;
        let mut chosen = Random(19);
        out.push(sound.vector(name, rules, about, &mut |_, start, n, _| {
            let value = of_length(&mut chosen, start / 64);
            match (of_references, n) {
                (false, _) => Coefficients { own: vec![value; 4], ..Coefficients::default() },
                (true, 0) => Coefficients::default(),
                (true, _) => Coefficients { own: vec![], cross: Weights::new([(0, value)]) },
            }
        }));
    }

    // Pieces of silence that start and end inside a block.
    let mut samples: Samples = (0..2).map(|_| tone(&mut random, 3200, 20)).collect();
    samples[1].iter_mut().enumerate().filter(|(t, _)| t / 160 % 2 == 1).for_each(|(_, x)| *x = 0);
    let mut sound = Sound::new(samples);
    sound.header.cross_prediction = true;
    sound.header.block_size = 100;
    out.push(sound.vector(
        "references-pauses",
        &["5.3-steps", "5.4-cross", "5.5-mix", "5.5-prediction"],
        "An element with a pause every other piece, predicted from its own past and from one \
         that has none: the past of a pause is the opposite of the mix.",
        &mut |_, start, n, _| Coefficients {
            own: vec![[700, -300, 500][start / 100 % 3]; 4],
            cross: Weights::new((0..n).map(|j| (j, 600))),
        },
    ));

    let shapes = [
        (
            "filter-short",
            "One adaptive filter of one tap, at the highest rate.",
            &[(1, 65_535)][..],
        ),
        ("filters-usual", "Two adaptive filters.", &[(32, 2000), (16, 3000)][..]),
        (
            "filters-four",
            "Four adaptive filters, from 2 to 1024 taps, one of which hardly learns.",
            &[(256, 40_000), (1024, 300), (16, 65_535), (2, 1)][..],
        ),
    ];
    for (name, about, shape) in shapes {
        let mut samples = gated(&mut random, 2600, 0);
        // Full scale after a pause: large errors on a small energy.
        for (i, x) in samples[500..560].iter_mut().enumerate() {
            *x = if i / 3 % 2 == 0 { TOP } else { -TOP - 1 };
        }
        let mut sound = Sound::new(vec![samples]);
        sound.header.unit_size = 2000;
        sound.header.block_size = 512;
        sound.header.filters = filters(shape);
        let mut chosen = Random(16);
        out.push(sound.vector(name, &["5.5-stages", "5.6-filter"], about, &mut |_, _, n, last| {
            any_coefficients(&mut chosen, n, last)
        }));
    }

    // Quiet passages with a few loud samples, which tables of low scales write by
    // the escape.
    let mut samples = Vec::new();
    for bits in [24, 1, 23, 2, 20, 1, 17, 3, 24, 6, 12, 1, 24, 9] {
        samples.extend((0..300).map(|_| noise(&mut random, 1.max(bits / 6))));
        samples.extend((0..5).map(|_| noise(&mut random, bits)));
    }
    samples.extend([TOP, -TOP - 1, TOP, TOP, -TOP - 1, -TOP - 1, 0, -1, 1, 0]);
    samples.extend((0..700).map(|_| noise(&mut random, 24)));
    out.push(Sound::new(vec![samples]).vector(
        "residuals",
        &["5.2-models", "5.7-law", "5.7-escape", "5.7-range"],
        "Loud samples among quiet ones, written by the escape; the lowest and the highest \
         sample; full-scale noise.",
        &mut plain,
    ));
    out.push(laws(&mut random));
    out.push(ends_early());
    out.push(longest_escapes());
    out
}

/// One element in one unit without prediction, whose pieces have these laws.
fn with_laws(samples: Vec<i32>, laws: impl Fn(usize) -> Law) -> (Vec<u8>, Samples) {
    let mut sound = Sound::new(vec![samples]);
    sound.header.block_size = 65_536;
    let mut parts = Parts::of(&sound.write(&mut plain));
    let samples = &sound.samples[0];
    let steps = Steps::measure(samples, 0);
    let mut coder = RangeEncoder::new();
    Steps::code(&mut coder, Some(&steps), samples.len(), 0).unwrap();
    let mut models = LawModels::new();
    let pieces: Vec<_> = steps.active(samples.len()).enumerate().collect();
    for (i, _) in &pieces {
        models.code(&mut coder, laws(*i)).unwrap();
    }
    for _ in 0..samples.len().div_ceil(65_536) {
        Model::EVEN.clone().code(&mut coder, true); // the coefficients: none
    }
    assert!(pieces.iter().all(|(_, (_, step))| *step == 0));
    let second =
        residual::encode(pieces.iter().map(|(i, (at, _))| (laws(*i), &samples[at.clone()])));
    parts.units[0].audio[0].1 = [sized(&coder.finish()), second].concat();
    (parts.write(), sound.samples)
}

/// Every symbol of every table, by each scale that uses it.
fn laws(random: &mut Random) -> Accepted {
    let mut all: Vec<Law> =
        (0..300).map(|i| Law { scale: (i / 3) as u8, shape: (i % 3) as u8 }).collect();
    (1..all.len()).for_each(|i| all.swap(i, random.below(i as u64 + 1) as usize));
    let mut samples = Vec::new();
    for law in &all {
        let scale = u32::from(law.scale);
        let low = scale.saturating_sub(10) / 4;
        for t in 0..160 {
            // The symbols in turn, then two values behind the escape.
            let symbol = t % (SYMBOLS as i32 + 1);
            let size = if scale >= 10 {
                symbol << low | random.below(1 << low) as i32
            } else if symbol % 2 == 1 {
                symbol / 2 + 1
            } else {
                -symbol / 2
            };
            let size = if t == 159 { noise(random, 24) } else { size };
            let negative = scale >= 10 && random.below(2) == 1;
            samples.push(if negative { -size } else { size }.clamp(-TOP - 1, TOP));
        }
        // An odd sample, for a step of 0.
        let last = samples.len() - 2;
        samples[last] = 1;
    }
    let (file, samples) = with_laws(samples, |i| all[i]);
    let about = "Every scale with every shape, in a random order, whose samples take all the \
                 symbols of each table in turn, and long ones behind the escape.";
    let rules = &["5.7-law", "5.7-tables", "5.7-escape"];
    let count = samples[0].len();
    accepted("laws", rules, about, file, count, samples)
}

/// Escapes of 25 and 26 bits, the longest, whose high bits are 0.
fn longest_escapes() -> Accepted {
    let mut samples = vec![0; 300];
    samples[..2].copy_from_slice(&[3, -3]);
    let mut sound = Sound::new(vec![samples]);
    sound.units[0].0 = 2;
    let mut parts = Parts::of(&sound.write(&mut plain));
    let mut coder = RangeEncoder::new();
    let steps = Steps::measure(&sound.samples[0], 2);
    Steps::code(&mut coder, Some(&steps), 300, 2).unwrap();
    LawModels::new().code(&mut coder, Law { scale: 0, shape: 0 }).unwrap();
    Model::EVEN.clone().code(&mut coder, true); // the coefficients: none
                                                // The last slot, which is that of the escape, in both states.
    let states = [0xFF, 0x0F, 1, 0, 0xFF, 0x0F, 1, 0];
    // 25 bits for the number 5, which is 3; then 26 bits for 6, which is -3.
    let bits = (25 | 5 << 5) | (26 | 6 << 5) << 30_u64;
    let bits: [u8; 8] = u64::to_be_bytes(bits);
    parts.units[0].audio[0].1 = [&sized(&coder.finish()), &states[..], &bits].concat();
    let about = "Two values behind escapes of 25 and 26 bits, the longest, with zeros in front.";
    accepted("escapes-longest", &["5.7-escape"], about, parts.write(), 300, sound.samples.clone())
}

/// The second part without the zeros at its end, or without anything.
fn ends_early() -> Accepted {
    // The states 0 give the first symbol of the table for ever: the value 0.
    let law = Law { scale: 40, shape: 0 };
    let table = 24 + 30 % 4;
    assert!(tables().frequencies[3 * table][0] > 0);
    let mut samples = vec![0; 320];
    samples[0] = 1;
    samples[160] = 1;
    let (file, _) = with_laws(samples, |_| law);
    let mut parts = Parts::of(&file);
    let data = &mut parts.units[0].audio[0].1;
    let first = usize::from(data[0]);
    assert!(first < 0x80);
    data.truncate(1 + first);
    let about =
        "Two pieces that have a step, and nothing in the second part: every bit read there \
                 is 0, and so is every sample.";
    accepted(
        "no-second-part",
        &["5.1-parts", "5.7-end"],
        about,
        parts.write(),
        320,
        vec![vec![0; 320]],
    )
}

/// 5.1 written once more, to know when the limit of `raw` acts.
struct Watched<'a> {
    data: &'a [u8],
    code: u32,
    range: u32,
    limited: bool,
}

impl<'a> Watched<'a> {
    fn new(data: &'a [u8]) -> Self {
        // The first bytes come in like the others.
        let mut coder = Watched { data, code: 0, range: 0, limited: false };
        (0..4).for_each(|_| coder.next());
        coder.range = u32::MAX;
        coder
    }

    fn next(&mut self) {
        let byte = self.data.split_first().map_or(0, |(&byte, rest)| {
            self.data = rest;
            byte
        });
        self.code = self.code << 8 | u32::from(byte);
        self.range <<= 8;
    }
}

impl Coder for Watched<'_> {
    const DECODING: bool = true;

    fn bit(&mut self, one: u32, _: bool) -> bool {
        let m = (self.range >> 16) * one;
        let bit = self.code < m;
        if bit {
            self.range = m;
        } else {
            self.code -= m;
            self.range -= m;
        }
        while self.range < 1 << 24 {
            self.next();
        }
        bit
    }

    fn raw(&mut self, count: u32, _: u32) -> u32 {
        self.range >>= count;
        let value = self.code / self.range;
        self.limited |= value >= 1 << count;
        let value = value.min((1 << count) - 1);
        self.code -= value * self.range;
        while self.range < 1 << 24 {
            self.next();
        }
        value
    }
}

/// A unit whose coefficients, which are last in the first part, end with random
/// bytes, such that `raw` finds more than its bits can say. No encoder writes that.
fn beyond_raw() -> Accepted {
    const COUNT: usize = 640;
    let mut random = Random(18);
    loop {
        let mut sound = Sound::new(vec![tone(&mut random, COUNT, 12)]);
        sound.header.block_size = 64;
        let mut chosen = Random(random.below(1 << 30));
        let mut parts =
            Parts::of(&sound.write(&mut |_, _, n, last| any_coefficients(&mut chosen, n, last)));
        let data = &mut parts.units[0].audio[0].1;
        let (from, length) = uv_at(data, 0).unwrap();
        let (first, second) = data[from..].split_at(length as usize);
        let mut first = first.to_vec();
        first.truncate(first.len() - 20 - random.below(30) as usize);
        first.extend(random.bytes(50));

        let mut coder = Watched::new(&first);
        let Ok(steps) = Steps::code(&mut coder, None, COUNT, 0) else { continue };
        let mut models = LawModels::new();
        let mut laws = steps.active(COUNT).map(|_| models.code(&mut coder, Law::default()));
        if laws.any(|law| law.is_err()) {
            continue; // the end was cut too early
        }
        let mut models = CoefficientModels::new();
        let mut last = Coefficients::default();
        for _ in 0..COUNT / 64 {
            last = models.code(&mut coder, &Coefficients::default(), &last, &References::default());
        }
        *data = [sized(&first), second.to_vec()].concat();
        if !coder.limited {
            continue;
        }
        let layout = Layout { phase: 0, block_size: 64, filters: &[] };
        if let Ok(samples) = element::decode(data, COUNT, &References::default(), layout) {
            return accepted(
                "raw-limit",
                &["5.1-code"],
                "Coded data that `raw` limits to the largest number of its bits.",
                parts.write(),
                COUNT,
                vec![samples],
            );
        }
    }
}

/// Data that no encoder writes.
fn random_data() -> Vec<Accepted> {
    let mut out = vec![beyond_raw()];
    let kinds = [
        ("random-data", false, &["5.1-end"][..]),
        ("random-data-references", true, &["5.1-end", "5.5-mix"][..]),
    ];
    for (name, cross_prediction, rules) in kinds {
        let mut random = Random(17);
        let header = Header {
            cross_prediction,
            sample_rate: 44_100,
            unit_size: 400,
            block_size: 64,
            total: 400 * 24,
            largest_unit: 0,
            groups: vec![0; 2],
            filters: filters(&[(16, 5000)]),
            level: 0,
        };
        let (mut units, mut samples) = (Vec::new(), vec![Vec::new(); 2]);
        while units.len() < 24 {
            let index = units.len() as u64;
            let phase = random.below(160);
            let blocks = [0, 1].map(|element| {
                let length = 2 + random.below(300);
                let first = random.below(60);
                audio(element, &[sized(&random.bytes(first)), random.bytes(length)].concat())
            });
            let mut written = unit(index, 400 * index, 400, phase, &blocks);
            seal(&mut written, &identity(&header.write()).unwrap());
            let place = Place { index, start: 400 * index, count: 400 };
            let checks = UnitChecks::of(&header.write()).unwrap();
            // Some data has an impossible scale, or a sample out of range.
            let Ok(decoded) =
                opy_encoder::decoder::decode_unit(&header, checks, place, crate::payload(&written))
            else {
                continue;
            };
            if decoded.iter().any(|x| x.iter().filter(|&&x| x != 0).count() < 100) {
                continue;
            }
            units.push(written);
            samples.iter_mut().zip(decoded).for_each(|(all, part)| all.extend(part));
        }
        let about = "Random bytes as coded data. The samples are those on which two decoders \
                     written apart agree.";
        out.push(accepted(name, rules, about, file(&header.write(), &units), 400, samples));
    }
    out
}
