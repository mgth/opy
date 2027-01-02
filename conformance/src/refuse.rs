// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright 2026 The OPY format authors

//! Streams with one defect each, which a decoder must refuse: sections 1 to 5.

use crate::common::writer::sized;
use crate::common::*;
use crate::Refused;
use opy_decoder::crc16;
use opy_encoder::block::{StreamError, UnitChecks};
use opy_encoder::decoder::decode_unit;
use opy_encoder::header::Header;
use opy_encoder::model::{Model, NumberModels};
use opy_encoder::range_coder::RangeEncoder;
use opy_encoder::residual::{self, Law, LawModels};
use opy_encoder::steps::Steps;
use opy_encoder::tables::tables;
use opy_encoder::units::Place;

/// Samples per unit of the streams below, which have two units.
pub const U: u64 = 300;
pub const N: u64 = 500;

pub fn head() -> Vec<u8> {
    head_payload(0, U, 64, N, 2)
}

pub fn silent() -> Vec<Vec<u8>> {
    vec![audio(0, &[]), audio(1, &[])]
}

/// One grid, two objects, a source, and no text.
pub fn programme() -> Vec<u8> {
    let source = [5, 0, 0, 2, 0, 1];
    let grid = [0, 31, 31, 15, 31, 1, 32];
    let object = [3, 1, 0, 0];
    block(2, &[&[0, 0, 0, 0, 1, 7], &grid[..], &object, &object, &[0, 0, 1], &source].concat())
}

/// A file whose second unit holds `inside`.
fn second(inside: &[Vec<u8>]) -> Vec<u8> {
    file(&head(), &[programme(), unit(0, 0, U, 0, &silent()), unit(1, U, N - U, 0, inside)])
}

/// The same, with silent audio and then `more`.
pub fn with(more: &[Vec<u8>]) -> Vec<u8> {
    second(&[&silent()[..], more].concat())
}

/// The DIGEST of the second unit, with the values of its silence for `elements`.
fn silent_digest(elements: usize) -> Vec<u8> {
    digest(&vec![vec![0; (N - U) as usize]; elements])
}

fn damaged(mut bytes: Vec<u8>, from_end: usize) -> Vec<u8> {
    let at = bytes.len() - from_end;
    bytes[at] ^= 0x10;
    bytes
}

/// Coded data of 300 samples: silence after `samples`, which are the first step
/// piece and have a prediction of 0. So nothing else is wrong. At most 64 samples,
/// the size of a prediction block.
fn residuals(samples: &[i32], law: Law) -> Vec<u8> {
    let mut coder = one_piece(samples.len());
    LawModels::new().code(&mut coder, law).unwrap();
    Model::EVEN.clone().code(&mut coder, true); // the coefficients: none
    let second = residual::encode(std::iter::once((law, samples)));
    [sized(&coder.finish()), second].concat()
}

/// The steps of such an element.
fn one_piece(count: usize) -> RangeEncoder {
    let mut coder = RangeEncoder::new();
    let mut loud = vec![1; count];
    loud.resize(300, 0);
    Steps::code(&mut coder, Some(&Steps::measure(&loud, count)), 300, count).unwrap();
    coder
}

/// Coded data whose first law has a scale `change` away from 30.
fn scale(change: i32) -> Vec<u8> {
    let mut coder = one_piece(1);
    NumberModels::starting_at(&tables().scale).code(&mut coder, change);
    [sized(&coder.finish()), vec![0; 8]].concat()
}

/// One sample of step 23 whose value is 2^41, which no 24-bit sample needs.
fn far_too_high() -> Vec<u8> {
    let mut coder = RangeEncoder::new();
    let mut loud = vec![-(1 << 23)];
    loud.resize(300, 0);
    Steps::code(&mut coder, Some(&Steps::measure(&loud, 1)), 300, 1).unwrap();
    LawModels::new().code(&mut coder, Law { scale: 99, shape: 0 }).unwrap();
    Model::EVEN.clone().code(&mut coder, true); // the coefficients: none
                                                // The last slot, which is that of the escape, in both states.
    let states = [0xFF, 0x0F, 1, 0, 0xFF, 0x0F, 1, 0];
    // 20 bits, 2^19; then 22 low bits and the sign, all 0.
    let plain = 20u64 | 1 << (5 + 19);
    [sized(&coder.finish()), states.to_vec(), plain.to_be_bytes().to_vec()].concat()
}

pub fn impossible_step() -> Vec<u8> {
    let mut coder = RangeEncoder::new();
    Model::EVEN.clone().code(&mut coder, false);
    // Code 25 is step 24, one above the highest; each bit has a model of its own.
    for bit in [true, true, false, false, true] {
        Model::EVEN.clone().code(&mut coder, bit);
    }
    sized(&coder.finish())
}

/// Defects of DIGEST (5.8), under right checks.
fn digests(out: &mut Vec<Refused>) {
    let mut add = |name: &str, rule, error: &str, about, digest| {
        out.push(Refused {
            name: name.into(),
            rule,
            reads: "digest",
            units: 1,
            error: error.into(),
            about,
            file: with(&[digest]),
        });
    };
    let mut wrong = vec![vec![0; (N - U) as usize]; 2];
    wrong[1][199] = 1;
    let about = "the value of element 1 is that of other samples: its last one is 1 and not 0";
    let error = "WrongDigest { unit: 1, element: 1 }";
    add("digest-wrong", "5.8-compare", error, about, digest(&wrong));
    let about = "values for one element of two";
    add("digest-short", "5.8-values", "InvalidMetadata(\"DIGEST\")", about, silent_digest(1));
}

pub fn vectors() -> Vec<Refused> {
    let mut out = Vec::new();
    digests(&mut out);
    let mut add = |name: &str, rule, units, error: &str, about, file| {
        out.push(Refused {
            name: name.into(),
            rule,
            reads: "samples",
            units,
            error: error.into(),
            about,
            file,
        });
    };
    let units = || vec![unit(0, 0, U, 0, &silent()), unit(1, U, N - U, 0, &silent())];
    let good = file(&head(), &units());

    let signed = |signature: &[u8; 4]| [signature, &good[4..]].concat();
    add("signature", "2.signature", 0, "NotThisFormat", "`OPA1`", signed(b"OPA1"));
    // The number is refused where it comes first.
    let error = "UnsupportedVersion(2)";
    add("signature-later", "2.signature", 0, error, "`OPY2`", signed(b"OPY2"));
    let mut draft = head();
    draft[0] = 0;
    let draft = [b"OPY0", &file(&draft, &units())[4..]].concat();
    let about = "a draft: `OPY0`, and 0 in HEAD";
    add("draft", "2.signature", 0, "UnsupportedVersion(0)", about, draft);
    // Type 1 in ten bytes, under a right check.
    let mut ten = [vec![0x81], vec![0x80; 8], vec![0], sized(&head())].concat();
    ten.extend(crc16(&ten).to_le_bytes());
    let ten = [b"OPY1", &ten[..], &good[4 + block(1, &head()).len()..]].concat();
    add("integer-of-ten-bytes", "1.uv", 0, "IntegerTooLong", "the type of HEAD", ten);
    let cut = good[..good.len() - 1].to_vec();
    add("cut-check", "1.fit", 1, "Truncated", "the file ends inside the last `check`", cut);
    let mut long = uvs(&[1, U, N - U, 0]);
    long.extend(crc16(&long).to_le_bytes());
    long.extend(silent().concat());
    long.extend([10, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF, 0x7F]);
    let long = file(&head(), &[unit(0, 0, U, 0, &silent()), raw_unit(&long)]);
    add("block-too-long", "1.fit", 1, "Truncated", "a block of 2^63 - 1 bytes in a unit", long);

    // Section 2.
    let first = || vec![unit(0, 0, U, 0, &silent())];
    let mut check =
        |name, units, error, about, file| add(name, "1.check", units, error, about, file);
    let mut bad_head = good.clone();
    let head_end = 4 + block(1, &head()).len();
    bad_head[head_end - 1] ^= 0x10;
    check("damaged-head", 0, "Damaged(1)", "", bad_head);
    // Bit 0 of `tools` is changed: this is not a stream with prediction. The units
    // agree with the changed HEAD, so that its check alone is wrong.
    let mut bad_tools = file(&head_payload(1, U, 64, N, 2), &units());
    bad_tools[head_end - 2..head_end].copy_from_slice(&good[head_end - 2..head_end]);
    check(
        "damaged-tools",
        0,
        "Damaged(1)",
        "`tools`, reported as damage and not as a tool",
        bad_tools,
    );
    check("damaged-unit", 1, "Damaged(3)", "", damaged(good.clone(), 1));
    let skipped = damaged(block(8, b"later"), 4);
    let bad_skipped = file(&head(), &[units(), vec![skipped.clone()]].concat());
    check("damaged-skipped-block", 2, "Damaged(8)", "a block of unknown type", bad_skipped);
    let mut inside = silent();
    inside[1] = damaged(inside[1].clone(), 1);
    check("damaged-audio", 1, "Damaged(5)", "inside a unit whose check is right", second(&inside));
    let bad_programme = damaged(programme(), 1);
    check(
        "damaged-programme",
        0,
        "Damaged(2)",
        "",
        file(&head(), &[vec![bad_programme], units()].concat()),
    );
    let (motion, curves) = (block(4, &[0]), block(6, &[0]));
    check("damaged-motion", 1, "Damaged(4)", "", with(&[damaged(motion.clone(), 1)]));
    check("damaged-curves", 1, "Damaged(6)", "", with(&[motion, damaged(curves, 1)]));
    check("damaged-source", 1, "Damaged(10)", "", with(&[damaged(block(10, &[0, 0, 0]), 1)]));
    check("damaged-skipped-inside", 1, "Damaged(8)", "the same in a unit", with(&[skipped]));

    let mut place = |name, code: u64, units, about, file| {
        let error = match code {
            7 | 9 | 0x81 => format!("UnknownBlock({code})"),
            _ => format!("MisplacedBlock({code})"),
        };
        let rule = if error.starts_with('U') { "2.refuse-odd" } else { "2.place" };
        add(name, rule, units, &error, about, file);
    };
    let headless = [b"OPY1".to_vec(), units().concat()].concat();
    let late = [b"OPY1".to_vec(), block(8, &[]), good[4..].to_vec()].concat();
    place("block-before-head", 8, 0, "of a type that is skipped after HEAD", late);
    place("no-head", 3, 0, "UNIT first", headless);
    let whole = |before: Vec<Vec<u8>>, after: Vec<Vec<u8>>| {
        file(&head(), &[before, first(), after, vec![unit(1, U, N - U, 0, &silent())]].concat())
    };
    place("unknown-odd-before-units", 7, 0, "", whole(vec![block(7, &[])], vec![]));
    place("unknown-odd-between-units", 0x81, 1, "", whole(vec![], vec![block(0x81, &[])]));
    place("unknown-odd-in-unit", 9, 1, "", with(&[block(9, &[])]));
    place("second-head", 1, 0, "", whole(vec![block(1, &head())], vec![]));
    place("second-programme", 2, 0, "", whole(vec![programme(), programme()], vec![]));
    place("programme-after-unit", 2, 1, "", whole(vec![], vec![programme()]));
    let source = || block(10, &[0, 0, 0]);
    let motion = || block(4, &[0]);
    let curves = || block(6, &[0]);
    let gains = || block(16, &[0]);
    let before_audio = |block| second(&[audio(0, &[]), block, audio(1, &[])]);
    // A PROGRAMME comes before what needs one, and is alone when it is the block
    // out of place.
    place("motion-in-file", 4, 0, "", whole(vec![programme(), motion()], vec![]));
    let late = whole(vec![programme()], vec![source()]);
    place("source-after-unit", 10, 1, "at file level", late);
    place("audio-in-file", 5, 0, "", whole(vec![audio(0, &[])], vec![]));
    place("curves-in-file", 6, 1, "", whole(vec![programme()], vec![curves()]));
    place("head-in-unit", 1, 1, "", with(&[block(1, &head())]));
    let inside = unit(1, U, N - U, 0, &[silent(), vec![programme()]].concat());
    place("programme-in-unit", 2, 1, "", file(&head(), &[first(), vec![inside]].concat()));
    let mut nested = unit(1, U, N - U, 0, &silent());
    seal(&mut nested, &identity(&head()).unwrap());
    place("unit-in-unit", 3, 1, "", with(&[nested]));
    place("second-motion", 4, 1, "", with(&[motion(), motion()]));
    place("second-curves", 6, 1, "", with(&[motion(), curves(), curves()]));
    place("second-digest", 14, 1, "", with(&[silent_digest(2), silent_digest(2)]));
    place("digest-before-audio", 14, 1, "before the last AUDIO", before_audio(silent_digest(2)));
    place("digest-in-file", 14, 0, "", whole(vec![silent_digest(2)], vec![]));
    place("second-gains", 16, 1, "", with(&[gains(), gains()]));
    place("gains-before-audio", 16, 1, "before the last AUDIO", before_audio(gains()));
    place("gains-in-file", 16, 0, "", whole(vec![programme(), gains()], vec![]));
    place("curves-before-motion", 6, 1, "", with(&[curves(), motion()]));
    place("motion-before-audio", 4, 1, "before the last AUDIO", before_audio(motion()));
    place("source-before-audio", 10, 1, "before the last AUDIO", before_audio(source()));
    place("element-twice", 5, 1, "two AUDIO blocks of an element", with(&[audio(0, &[])]));

    // Section 3. The units agree with HEAD, whatever it says, so that only its
    // value is wrong. No file can agree with units of 0 samples, and none holds
    // 2^40 samples: it ends after two units, which a decoder must not give.
    let head_with = |name: &str, value: u64| {
        let of = |field: &str, usual| if field == name { value } else { usual };
        let (size, total, elements) = (of("unit_size", U), of("total", N), of("elements", 2));
        let mut fields = vec![of("version", 1), of("tools", 0), of("sample_rate", 48_000)];
        fields.extend([of("bit_depth", 24), size, of("block_size", 64), of("step_size", 160)]);
        fields.extend([total, 0, elements]);
        fields.extend((0..elements).map(|e| if e == 1 { of("coding_group", 1) } else { 0 }));
        let stages = of("stages", 1);
        fields.push(stages);
        (0..stages).for_each(|_| fields.extend([of("taps", 16), of("rate", 1000)]));
        if name == "level" {
            fields.push(value);
        }

        let size = if size == 0 { U } else { size };
        let silent: Vec<_> = (0..elements).map(|element| audio(element, &[])).collect();
        let units = (0..total.div_ceil(size).min(2))
            .map(|index| unit(index, index * size, size.min(total - index * size), 0, &silent));
        (uvs(&fields), units.collect::<Vec<_>>())
    };
    let changes: [(&str, &[u64]); 14] = [
        ("version", &[0, 2]),
        ("tools", &[2, 1 << 40]),
        ("sample_rate", &[7999, 192_001]),
        ("bit_depth", &[23, 25]),
        ("unit_size", &[0, 960_001]),
        ("block_size", &[63, 65_537]),
        ("step_size", &[0, 128]),
        ("total", &[(1 << 40) + 1]),
        ("elements", &[0, 256]),
        ("coding_group", &[2]),
        ("stages", &[5]),
        ("taps", &[0, 1025]),
        ("rate", &[0, 65_536]),
        ("level", &[4]),
    ];
    for (field, values) in changes {
        for &value in values {
            let name = format!("head-{}-{value}", field.replace('_', "-"));
            let (rule, error) = match field {
                "version" => ("3.version", format!("UnsupportedVersion({value})")),
                "tools" => ("3.tools", "InvalidHead(\"tools\")".into()),
                "level" => ("3.level", "InvalidHead(\"level\")".into()),
                "coding_group" => ("3.groups", "InvalidHead(\"coding_group\")".into()),
                _ => ("3.ranges", format!("InvalidHead(\"{field}\")")),
            };
            let (head, units) = head_with(field, value);
            add(&name, rule, 0, &error, "", file(&head, &units));
        }
    }
    let endless = head_payload(0, U, 64, 0, 2);
    add("no-unit", "3.total", 0, "Truncated", "`total` is 0", file(&endless, &[]));
    // `largest_unit`, one byte less than the second unit takes.
    let larger = unit(1, U, N - U, 0, &[silent(), vec![block(8, &[0; 9])]].concat());
    let mut stated = vec![1, 0, 48_000, 24, U, 64, 160, N, larger.len() as u64 - 1];
    stated.extend([2, 0, 0, 0]);
    let error = format!("UnitLargerThanStated({})", larger.len());
    let about = "one byte more than `largest_unit`";
    let larger = file(&uvs(&stated), &[units()[0].clone(), larger]);
    add("unit-above-largest", "3.largest-unit", 1, &error, about, larger);
    let (whole_head, agreeing) = head_with("", 0);
    let short = file(&whole_head[..whole_head.len() - 2], &agreeing);
    add("head-cut", "1.fit", 0, "Truncated", "HEAD ends before its last field", short);
    let only_tools = file(&[1, 1], &units());
    let about = "HEAD ends after `tools`, whose bit 0 is set";
    add("head-tools-only", "3.tools-first", 0, "Truncated", about, only_tools);

    // A unit after another HEAD: the same but for `block_size`.
    let other = file(&head_payload(0, U, 128, N, 2), &units());
    let last = units()[1].len();
    let ours = good.len() - last;
    let joined = [&good[..ours], &other[other.len() - last..]].concat();
    let about = "the second unit comes from a stream with another `block_size`";
    add("unit-of-another-stream", "3.unit-checks", 1, "Damaged(3)", about, joined);
    // One of its two checks at a time does not depend on H.
    let h = identity(&head()).unwrap();
    let mut free = units()[1].clone();
    seal(&mut free, &h);
    let (fields, after_fields, _) = unit_fields(&free).unwrap();
    seal_block(&mut free, &[]);
    let about = "`check` of the second unit is the crc32 of the block alone";
    let error = "Damaged(3)";
    add("check-without-head", "3.unit-checks", 1, error, about, [&good[..ours], &free].concat());
    let alone = crc16(&free[fields..after_fields]);
    let right = u16::from_le_bytes([free[after_fields], free[after_fields + 1]]);
    free[after_fields..after_fields + 2].copy_from_slice(&alone.to_le_bytes());
    let blocks = after_fields + 2..free.len() - 4;
    seal_inside(&mut free[blocks], &[right], alone);
    seal_block(&mut free, &h);
    let about =
        "`fields_check` of the second unit is the crc16 of the fields alone, `check` is right";
    let name = "fields-check-without-head";
    add(name, "3.unit-checks", 1, error, about, [&good[..ours], &free].concat());

    // The blocks inside have a check that depends on the unit.
    let mut lone = units()[1].clone();
    seal(&mut lone, &h);
    let (_, after_fields, whole) = unit_fields(&lone).unwrap();
    let fields_check = u16::from_le_bytes([lone[after_fields], lone[after_fields + 1]]);
    seal_inside(&mut lone[after_fields + 2..whole - 4], &[fields_check], 0xFFFF);
    seal_block(&mut lone, &h);
    let about =
        "the blocks inside the second unit have the crc16 of a block outside, `fields_check` and \
                 `check` are right";
    let error = "Damaged(5)";
    let file_of = [&good[..ours], &lone].concat();
    add("block-check-without-unit", "2.block-checks", 1, error, about, file_of);

    // Section 4.
    let silent_unit =
        |[index, start, count, phase]: [u64; 4]| unit(index, start, count, phase, &silent());
    let units = |a, b| file(&head(), &[a, b].map(silent_unit));
    let (a, b) = ([0, 0, U, 0], [1, U, N - U, 0]);
    let mut wrong =
        |name, rule, valid, error, about, file| add(name, rule, valid, error, about, file);
    wrong("unit-repeated", "4.sequence", 1, "InvalidUnitIndex(0)", "", units(a, [0, U, 200, 0]));
    wrong("index-from-1", "4.sequence", 0, "InvalidUnitIndex(1)", "", units([1, 0, U, 0], b));
    wrong("index-skipped", "4.sequence", 1, "InvalidUnitIndex(2)", "", units(a, [2, U, 200, 0]));
    let error = "InvalidUnitStart(1)";
    wrong("start-from-1", "4.sequence", 0, error, "the first unit", units([0, 1, U, 0], b));
    let error = "InvalidUnitStart(301)";
    wrong("hole", "4.sequence", 1, error, "of one sample", units(a, [1, U + 1, 199, 0]));
    let error = "InvalidUnitStart(299)";
    wrong("overlap", "4.sequence", 1, error, "of one sample", units(a, [1, U - 1, 201, 0]));
    let extra = file(&head(), &[a, b, [2, N, 1, 0]].map(silent_unit));
    wrong("unit-after-end", "4.sequence", 2, "InvalidUnitCount(1)", "", extra);
    let about = "the last unit goes one sample beyond N";
    wrong("beyond-end", "4.sequence", 1, "InvalidUnitCount(201)", about, units(a, [1, U, 201, 0]));
    let ends = file(&head(), &first());
    wrong("file-ends-early", "4.sequence", 1, "Truncated", "the last unit is missing", ends);
    let short = units(a, [1, U, 199, 0]);
    wrong("last-unit-short", "4.sequence", 2, "Truncated", "one sample less than N", short);
    // The length is not stated, so that nothing but the count is wrong.
    let endless = |unit| file(&head_payload(0, U, 64, 0, 2), &[a, unit].map(silent_unit));
    wrong("count-0", "4.lengths", 1, "InvalidUnitCount(0)", "", endless([1, U, 0, 0]));
    let about = "one unit is missing before the second one, and U + 1 samples";
    let hole = endless([2, 2 * U + 1, 1, 0]);
    wrong("hole-too-long", "11.count", 1, "InvalidUnitIndex(2)", about, hole);
    let error = "InvalidUnitCount(301)";
    wrong("count-above-size", "4.lengths", 1, error, "", endless([1, U, U + 1, 0]));
    wrong("step-phase", "4.fields", 1, "InvalidStepPhase(160)", "", units(a, [1, U, 200, 160]));
    let missing = second(&[audio(1, &[])]);
    wrong("element-missing", "4.fields", 1, "MissingElement(0)", "", missing);
    let unknown = second(&[audio(0, &[]), audio(2, &[]), audio(1, &[])]);
    wrong("audio-element", "5.element", 1, "InvalidElement(2)", "", unknown);

    // Section 5, in the first unit. The check decoder of the encoder gives the
    // reason, which the error of the reference decoder does not. The element is
    // in a group of its own: a decoder of the other one does not see the defect.
    let mut head = head();
    let group = head.len() - 2;
    head[group] = 1;
    let header = Header::read(&head).unwrap();
    assert_eq!(header.groups, [0, 1]);
    let mut coded = |name, rule, reason, about, phase: usize, data: Vec<u8>| {
        let mut units = [
            unit(0, 0, U, phase as u64, &[audio(0, &[]), audio(1, &data)]),
            unit(1, U, N - U, 0, &silent()),
        ];
        seal(&mut units[0], &identity(&head).unwrap());
        let place = Place { index: 0, start: 0, count: U as usize };
        let checks = UnitChecks::of(&head).unwrap();
        let found = decode_unit(&header, checks, place, crate::payload(&units[0]));
        assert_eq!(found, Err(StreamError::Invalid(reason)), "{name}");
        add(name, rule, 0, "InvalidAudio(1)", about, file(&head, &units));
    };
    coded("step-above-23", "5.3-steps", "impossible step", "24", 0, impossible_step());
    // One byte more than there is.
    let long = [&[9][..], &[0; 8]].concat();
    coded("first-part-too-long", "5.1-parts", "truncated", "", 0, long);
    let reason = "impossible scale";
    coded("scale-below-0", "5.7-law", reason, "-1", 1, scale(-31));
    coded("scale-above-99", "5.7-law", reason, "100", 1, scale(70));
    // The first plain bits are the lowest ones of the last byte. There they say
    // how many bits stand behind the escape.
    let low = Law { scale: 0, shape: 0 };
    let mut escape = residuals(&[1 << 20], low);
    let last = escape.last_mut().unwrap();
    assert_eq!(*last & 31, 21);
    *last = *last & !31 | 27;
    coded("escape-too-long", "5.7-escape", "escape too long", "27 bits", 1, escape);
    let reason = "sample out of range";
    let high = Law { scale: 90, shape: 0 };
    coded("sample-too-high", "5.7-range", reason, "2^23", 1, residuals(&[1 << 23], high));
    coded(
        "sample-too-low",
        "5.7-range",
        reason,
        "-2^23 - 1",
        1,
        residuals(&[-(1 << 23) - 1], high),
    );
    // Shifted by the step, 2^41 would wrap to 0 in 64 bits.
    coded("sample-far-too-high", "5.7-range", reason, "2^64", 1, far_too_high());
    out
}
