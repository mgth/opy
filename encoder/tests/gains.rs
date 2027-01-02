// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright 2026 The OPY format authors

//! The dynamic range control of a source (section 9a), from its file of payloads to what
//! the reference decoder reads.

mod common;
#[path = "common/payloads.rs"]
#[allow(dead_code)]
mod payloads;
#[path = "common/run.rs"]
#[allow(dead_code)]
mod run;

use std::path::Path;

use opy_decoder::{GainScale, Reader};

use common::{folder, wav};
use payloads::{payload, Object};
use run::{encoded, encoder, noise, played};

/// One source of two elements: the lines go into its file as they are.
fn source(folder: &Path, lines: &[&str]) {
    let centre = Object::At([31, 31, 0], Some(0));
    let hex: String = payload(0, &[(0, 0, vec![centre])])
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect();
    let text = format!(
        "{{\"format\":\"harletty-object-metadata-payloads\",\"version\":1,\
         \"codec\":\"x\",\"sample_rate\":48000}}\n\
         {{\"sample\":0,\"payload\":\"{hex}\"}}\n{}",
        lines
            .iter()
            .map(|line| format!("{line}\n"))
            .collect::<String>()
    );
    std::fs::write(folder.join("x.jsonl"), text).unwrap();
    std::fs::write(folder.join("x.wav"), wav(&[noise(1), noise(2)], 0)).unwrap();
}

const ARGUMENTS: [&str; 7] = [
    "--metadata",
    "x.jsonl",
    "--unit-size",
    "256",
    "--block-size",
    "128",
    "x.wav",
];

/// Every unit gives the state and the events that the source has there: sample, ramp and
/// code. What repeats a gain at rest is left out.
#[test]
fn the_words_of_the_source_are_copied() {
    let folder = folder("gains");
    source(&folder, &[]);
    let (_, without) = encoded(&folder, &ARGUMENTS);
    source(
        &folder,
        &[
            r#"{"sample":0,"gain":"rf","octaves":[0,32],"ramp":0}"#,
            r#"{"sample":40,"gain":"line","octaves":[-18,64],"ramp":300}"#,
            r#"{"sample":440,"gain":"line","octaves":[-18,64],"ramp":300}"#,
            r#"{"sample":520,"gain":"line","octaves":[64,64],"ramp":10}"#,
        ],
    );
    let (_, file) = encoded(&folder, &ARGUMENTS);
    assert_eq!(played(&file, &[0, 1]), played(&without, &[0, 1]));
    assert!(file.len() < without.len() + 80);

    let mut reader = Reader::open(&file).unwrap();
    let programme = reader.programme().unwrap().unwrap();
    let uses = &programme.presentations[0].gains;
    let uses: Vec<_> = uses
        .iter()
        .map(|g| (g.sequence, g.strength, g.label))
        .collect();
    assert_eq!(uses, [(0, 1, ""), (1, 2, "")]);
    let mut found = vec![];
    while let Some(unit) = reader.next_unit().unwrap() {
        assert!(unit.gains(1).unwrap().is_none(), "always 1");
        let gains = unit.gains(0).unwrap().unwrap();
        assert_eq!(gains.scale, GainScale::Octaves(64));
        let events: Vec<_> = gains.events().map(|e| (e.time, e.ramp, e.code)).collect();
        found.push((gains.code, gains.ramping, events));
    }
    assert_eq!(
        found,
        [
            (0, None, vec![(40, 300, -18)]),
            (-18, Some([300, 216, 1 << 24]), vec![]),
            (-18, None, vec![(8, 10, 64)]),
        ]
    );
}

/// Nothing is lost without a word.
#[test]
fn a_gain_after_the_last_sample_is_told() {
    let folder = folder("gains-after");
    let after = r#"{"sample":1000000,"gain":"line","octaves":[-18,64],"ramp":300}"#;
    source(&folder, &[after]);
    let output = encoder(&folder, &ARGUMENTS);
    let said = String::from_utf8(output.stderr).unwrap();
    assert!(output.status.success());
    assert!(
        said.contains("1 metadata statements left out: they come after"),
        "{said}"
    );
}

/// A source may give the gain itself, in the blocks where it changes.
#[test]
fn gains_given_as_factors_are_copied() {
    let folder = folder("gains-factors");
    source(
        &folder,
        &[
            r#"{"sample":193,"gain":"line","factor":[528,512],"ramp":256}"#,
            r#"{"sample":193,"gain":"rf","factor":[3968,4096],"ramp":256}"#,
            r#"{"sample":449,"gain":"line","factor":[544,512],"ramp":256}"#,
        ],
    );
    let (_, file) = encoded(&folder, &ARGUMENTS);
    let mut reader = Reader::open(&file).unwrap();
    reader.next_unit().unwrap();
    let unit = reader.next_unit().unwrap().unwrap();
    let [light, strong] = [0, 1].map(|sequence| unit.gains(sequence).unwrap().unwrap());
    let one = 1 << 24;
    assert_eq!(
        (light.scale, light.code, light.ramping),
        (GainScale::Factors(512), 528, Some([256, 63, one]))
    );
    assert_eq!(
        (strong.scale, strong.code, strong.ramping),
        (GainScale::Factors(4096), 3968, Some([256, 63, one]))
    );
    let events: Vec<_> = light.events().map(|e| (e.time, e.ramp, e.code)).collect();
    assert_eq!(events, [(193, 256, 544)]);
    assert_eq!(strong.events().count(), 0);
}

#[test]
fn what_the_format_cannot_state_is_refused() {
    let folder = folder("gains-refused");
    let line = |sample: u64, code| {
        format!(r#"{{"sample":{sample},"gain":"line","octaves":[{code},64],"ramp":0}}"#)
    };
    let cases = [
        (vec![line(0, 0), line(31, 5)], "32 samples apart"),
        (vec![line(u64::MAX, 0), line(100, 5)], "32 samples apart"),
        (vec![line(0, 513)], "a gain of"),
        (
            vec![r#"{"sample":0,"gain":"other","octaves":[1,64],"ramp":0}"#.into()],
            "not a gain",
        ),
        (
            vec![r#"{"sample":0,"gain":"line","ramp":0}"#.into()],
            "not a gain",
        ),
    ];
    for (lines, why) in cases {
        source(
            &folder,
            &lines.iter().map(String::as_str).collect::<Vec<_>>(),
        );
        let output = encoder(&folder, &ARGUMENTS);
        let said = String::from_utf8(output.stderr).unwrap();
        assert!(!output.status.success() && said.contains(why), "{said}");
    }
}
