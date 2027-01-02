// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright 2026 The OPY format authors

//! Versions of a programme that each have their own object metadata.

mod common;
#[path = "common/payloads.rs"]
#[allow(dead_code)]
mod payloads;
#[path = "common/run.rs"]
mod run;

use std::path::Path;
use std::process::Command;

use opy_decoder::{Codes, Reader};

use common::{folder, wav};
use payloads::{
    assemble, extended_object_element, object_element, object_element_with_bed, payload, Object,
};
use run::{encoded, noise, played};

const CENTRE: Object = Object::At([31, 31, 0], Some(0));
const LEFT: Object = Object::At([0, 31, 0], Some(0));
const FAR: Object = Object::At([62, 0, 15], Some(-6));

type Payloads = Vec<(u64, Vec<u8>)>;

/// Writes `name`.jsonl and `name`.wav: the LFE channel, then the objects, whose
/// samples are the noise of these seeds.
fn version(folder: &Path, name: &str, codec: &str, seeds: &[u32], payloads: &Payloads) {
    let mut text = format!(
        "{{\"format\":\"harletty-object-metadata-payloads\",\"version\":1,\
         \"codec\":\"{codec}\",\"sample_rate\":48000}}\n"
    );
    for (sample, payload) in payloads {
        let hex: String = payload.iter().map(|byte| format!("{byte:02x}")).collect();
        text += &format!("{{\"sample\":{sample},\"payload\":\"{hex}\"}}\n");
    }
    std::fs::write(folder.join(format!("{name}.jsonl")), text).unwrap();
    let samples: Vec<_> = seeds.iter().copied().map(noise).collect();
    std::fs::write(folder.join(format!("{name}.wav")), wav(&samples, 0)).unwrap();
}

/// Two versions. Their LFE channels are the same, and their first objects too:
/// samples and motion. The second objects have the same samples and other
/// motions. The third one of the second version has other samples.
fn two_versions(folder: &Path) -> [Payloads; 2] {
    let french = vec![
        (0, payload(0, &[(0, 0, vec![LEFT, CENTRE])])),
        (200, payload(8, &[(0, 300, vec![FAR, CENTRE])])),
        (550, payload(0, &[(0, 0, vec![FAR, LEFT])])),
    ];
    // What repeats the state in force is not in the first version.
    let english = vec![
        (0, payload(0, &[(0, 0, vec![LEFT, FAR, LEFT])])),
        (200, payload(8, &[(0, 300, vec![FAR, FAR, CENTRE])])),
        (600, payload(0, &[(0, 0, vec![FAR, FAR, CENTRE])])),
    ];
    version(folder, "fr", "some format", &[1, 2, 3], &french);
    version(folder, "en", "EAC3", &[1, 2, 3, 4], &english);
    [french, english]
}

const PRESENTATIONS: &str = r#"{"presentations": [
    {"name": "Français", "language": "fr", "elements": [0, 1, 2]},
    {"name": "English", "language": "en", "elements": [3, 4, 5, 6]}
]}"#;

/// Everything that the reference decoder says of the motion of an element, every
/// seven samples.
fn motion(file: &[u8], element: u8) -> Vec<opy_decoder::Values> {
    let mut reader = Reader::open(file).unwrap();
    let programme = reader.programme().unwrap();
    let mut values = vec![];
    while let Some(unit) = reader.next_unit().unwrap() {
        let motion = unit.motion(programme.as_ref()).unwrap().unwrap();
        let mut track = motion.track(element.into()).unwrap();
        values.extend((0..unit.count).step_by(7).map(|t| track.at(t)));
    }
    values
}

/// The source data of a file, with its dates.
fn source_data(file: &[u8], source: usize) -> Payloads {
    let mut reader = Reader::open(file).unwrap();
    let programme = reader.programme().unwrap();
    let (mut found, mut start) = (vec![], 0);
    while let Some(unit) = reader.next_unit().unwrap() {
        for data in unit.sources(programme.as_ref()) {
            let data = data.unwrap();
            if data.source == source {
                found.push((start + data.delay as u64, data.data.to_vec()));
            }
        }
        start += unit.count as u64;
    }
    found
}

/// Each version is the same as in a file of its own.
#[test]
fn two_versions_with_their_own_motion() {
    let folder = folder("versions");
    let payloads = two_versions(&folder);
    std::fs::write(folder.join("programme.json"), PRESENTATIONS).unwrap();
    let small = ["--unit-size", "256", "--block-size", "128"];
    let files = [
        "--metadata",
        "fr.jsonl",
        "fr.wav",
        "--metadata",
        "en.jsonl",
        "en.wav",
    ];
    let options = [&small[..], &["--programme", "programme.json"], &files].concat();
    let (said, both) = encoded(&folder, &options);
    assert!(said.contains("stored: [0, 1, 2, 5, 6]"), "{said}");

    let programme = Reader::open(&both).unwrap().programme().unwrap().unwrap();
    let sources = programme.sources.iter();
    let sources: Vec<_> = sources
        .map(|s| (s.format, s.lossy, &s.elements[..]))
        .collect();
    let [french, english]: [&[u8]; 2] = [&[0, 1, 2], &[0, 1, 3, 4]];
    assert_eq!(
        sources,
        [("some format", false, french), ("EAC3", true, english)]
    );
    let played_together = programme.presentations.iter().map(|p| &p.elements[..]);
    assert_eq!(played_together.collect::<Vec<_>>(), [french, english]);

    same_as_alone(&folder, &small, &both, [french, english], &payloads);
}

/// Each version of `both` is what a file of its own gives.
fn same_as_alone(
    folder: &Path,
    options: &[&str],
    both: &[u8],
    elements: [&[u8]; 2],
    payloads: &[Payloads; 2],
) {
    for (i, (name, elements)) in ["fr", "en"].into_iter().zip(elements).enumerate() {
        let (metadata, input) = (format!("{name}.jsonl"), format!("{name}.wav"));
        let options = [options, &["--metadata", &metadata, &input]].concat();
        let (_, alone) = encoded(folder, &options);
        let all: Vec<u8> = (0..elements.len() as u8).collect();
        assert_eq!(played(both, elements), played(&alone, &all), "{name}");
        for (&element, &there) in elements.iter().zip(&all) {
            assert_eq!(
                motion(both, element),
                motion(&alone, there),
                "{name} {there}"
            );
        }
        assert_eq!(source_data(both, i), payloads[i], "{name}");
        assert_eq!(source_data(&alone, 0), payloads[i], "{name}");
    }
}

/// The events of an element, with their samples in the file.
fn events(file: &[u8], element: u8) -> Vec<(usize, u32, Codes)> {
    let mut reader = Reader::open(file).unwrap();
    let programme = reader.programme().unwrap();
    let (mut found, mut start) = (vec![], 0);
    while let Some(unit) = reader.next_unit().unwrap() {
        let motion = unit.motion(programme.as_ref()).unwrap().unwrap();
        let events = motion.events(element.into()).unwrap();
        found.extend(events.map(|e| (start + e.time, e.ramp, e.codes)));
        start += unit.count;
    }
    found
}

/// One version has extended positions and divergence, the other one does not. The
/// codes of the second are on the finer grid of the first, a whole number of times
/// larger, and mean the same (6.1).
#[test]
fn versions_with_other_grids() {
    let folder = folder("versions-grids");
    let plain = |objects: &[Object]| object_element(0, &[(0, 300, objects.to_vec())]);
    let coarse = vec![
        (0, assemble(2, &[(1, plain(&[LEFT, CENTRE]))])),
        (300, assemble(2, &[(1, plain(&[FAR, LEFT]))])),
    ];
    let finer = |objects| assemble(2, &[(1, plain(objects)), (5, extended_object_element(2))]);
    let fine = vec![(0, finer(&[LEFT, CENTRE])), (300, finer(&[FAR, LEFT]))];
    let payloads = [coarse, fine];
    version(&folder, "fr", "some format", &[1, 2, 3], &payloads[0]);
    version(&folder, "en", "some format", &[1, 2, 3], &payloads[1]);
    let description = r#"{"presentations": [
        {"name": "Français", "elements": [0, 1, 2]},
        {"name": "English", "elements": [3, 4, 5]}
    ]}"#;
    std::fs::write(folder.join("programme.json"), description).unwrap();
    let options = [
        "--programme",
        "programme.json",
        "--metadata",
        "fr.jsonl",
        "fr.wav",
        "--metadata",
        "en.jsonl",
        "en.wav",
    ];
    let (said, both) = encoded(&folder, &options);
    // The objects are not at the same place.
    assert!(said.contains("stored: [0, 1, 2, 4, 5]"), "{said}");
    let grid = |file: &[u8]| {
        let reader = Reader::open(file).unwrap();
        let programme = reader.programme().unwrap().unwrap();
        let grid = programme.grids[programme.elements[1].grid];
        (grid.position, grid.scalar)
    };
    assert_eq!(grid(&both), ([155, 155, 75], 1_000_000));

    for (name, elements, times, scalar) in [("fr", [1, 2], 5, 31_250), ("en", [3, 4], 1, 1)] {
        let (metadata, input) = (format!("{name}.jsonl"), format!("{name}.wav"));
        let (_, alone) = encoded(&folder, &["--metadata", &metadata, &input]);
        let (position, denominator) = grid(&alone);
        assert_eq!(position.map(|d| d * times), [155, 155, 75], "{name}");
        assert_eq!(denominator * scalar, 1_000_000, "{name}");
        for (element, there) in elements.into_iter().zip(1..) {
            let mut expected = events(&alone, there);
            assert!(!expected.is_empty());
            for (_, _, codes) in &mut expected {
                let position = codes.position.as_mut().into_iter().flatten();
                position.for_each(|code| *code *= i64::from(times));
                for code in [
                    &mut codes.importance,
                    &mut codes.screen,
                    &mut codes.depth,
                    &mut codes.divergence,
                ] {
                    *code = code.map(|code| code * u64::from(scalar));
                }
            }
            assert_eq!(events(&both, element), expected, "{name} {element}");
            let scaled = motion(&alone, there).into_iter().map(|mut values| {
                values.importance *= u64::from(scalar);
                values
            });
            let scaled: Vec<_> = scaled.collect();
            assert_eq!(motion(&both, element), scaled, "{name} {element}");
        }
    }
}

/// What is stated after the last sample is told of, also where the elements are
/// copies.
#[test]
fn statements_after_the_end_of_copies() {
    let folder = folder("versions-after");
    let start = (0, payload(0, &[(0, 0, vec![LEFT, CENTRE])]));
    let late = (699, payload(8, &[(0, 0, vec![FAR, CENTRE])]));
    let payloads = [vec![start.clone()], vec![start, late]];
    version(&folder, "fr", "some format", &[1, 2, 3], &payloads[0]);
    version(&folder, "en", "some format", &[1, 2, 3], &payloads[1]);
    let description = r#"{"presentations": [
        {"name": "Français", "elements": [0, 1, 2]},
        {"name": "English", "elements": [3, 4, 5]}
    ]}"#;
    std::fs::write(folder.join("programme.json"), description).unwrap();
    let english = ["--metadata", "en.jsonl", "en.wav"];
    let french = [
        "--programme",
        "programme.json",
        "--metadata",
        "fr.jsonl",
        "fr.wav",
    ];
    let warned = "3 metadata statements left out";
    let (said, _) = encoded(&folder, &english);
    assert!(said.contains(warned), "{said}");
    let (said, both) = encoded(&folder, &[&french[..], &english].concat());
    assert!(said.contains("stored: [0, 1, 2]"), "{said}");
    assert!(said.contains(warned), "{said}");
    assert_eq!(source_data(&both, 1), payloads[1]);
}

/// One version says where its objects are from the start, the other one later:
/// only the objects of the second are silent until then.
#[test]
fn a_version_that_starts_late() {
    let folder = folder("versions-late");
    let still = |sample| vec![(sample, payload(0, &[(0, 0, vec![CENTRE, CENTRE])]))];
    let payloads = [still(0), still(300)];
    version(&folder, "fr", "some format", &[1, 2, 3], &payloads[0]);
    version(&folder, "en", "some format", &[1, 2, 4], &payloads[1]);
    let description = r#"{
        "elements": [{}, {}, {}, {}, {}, {}, {"label": "C"}],
        "presentations": [
            {"name": "Français", "elements": [0, 1, 2]},
            {"name": "English", "elements": [3, 4, 5, 6]}
        ]}"#;
    std::fs::write(folder.join("programme.json"), description).unwrap();
    std::fs::write(folder.join("more.wav"), wav(&[noise(9)], 0)).unwrap();
    let small = ["--unit-size", "256", "--block-size", "128"];
    let files = [
        "--programme",
        "programme.json",
        "--metadata",
        "fr.jsonl",
        "fr.wav",
        "--metadata",
        "en.jsonl",
        "en.wav",
        "more.wav",
    ];
    let (said, both) = encoded(&folder, &[&small[..], &files].concat());
    // The LFE channel alone is common: the first objects differ until 300.
    assert!(said.contains("stored: [0, 1, 2, 4, 5, 6]"), "{said}");
    same_as_alone(&folder, &small, &both, [&[0, 1, 2], &[0, 3, 4]], &payloads);
    let active = |element| {
        let values = motion(&both, element).into_iter();
        values.map(|v| v.active).collect::<Vec<_>>()
    };
    // Every seven samples of each unit.
    let units = [0..256, 256..512, 512..700];
    let dates = units.into_iter().flat_map(|unit| unit.step_by(7));
    let late: Vec<bool> = dates.map(|t| t >= 300).collect();
    assert_eq!((&active(3), &active(4)), (&late, &late));
    for heard in [0, 1, 2, 5] {
        assert!(active(heard).iter().all(|&a| a), "{heard}");
    }
}

/// The channels of a source with metadata are measured with the gains it gives.
#[test]
fn channels_with_metadata_are_measured() {
    let folder = folder("versions-measured");
    let quiet: Vec<i32> = noise(9).iter().map(|s| s >> 5).collect();
    std::fs::write(folder.join("more.wav"), wav(&[quiet], 0)).unwrap();
    let description = r#"{
        "elements": [{}, {}, {"label": "C"}],
        "presentations": [
            {"name": "LFE and centre", "elements": [0, 2]},
            {"name": "centre", "elements": [2]},
            {"name": "all", "elements": [0, 1, 2]}
        ]}"#;
    std::fs::write(folder.join("programme.json"), description).unwrap();
    let peaks = |bed| {
        let element = object_element_with_bed(0, &[(0, 0, vec![LEFT])], bed);
        let payloads = vec![(0, assemble(1, &[(1, element)]))];
        version(&folder, "in", "some format", &[1, 2], &payloads);
        let options = [
            "--programme",
            "programme.json",
            "--metadata",
            "in.jsonl",
            "in.wav",
            "more.wav",
        ];
        let (_, file) = encoded(&folder, &options);
        let programme = Reader::open(&file).unwrap().programme().unwrap().unwrap();
        let measurements = programme.presentations.iter().map(|p| {
            let found = p.measurements.iter();
            found.map(|m| (m.kind, m.value)).collect::<Vec<_>>()
        });
        let [both, centre, all] = &measurements.collect::<Vec<_>>()[..] else {
            panic!("three presentations were stated");
        };
        // An object is not measured.
        assert_eq!(all[..], []);
        // Too short for a loudness.
        let ([(3, both)], [(3, centre)]) = (&both[..], &centre[..]) else {
            panic!("{both:?} {centre:?}");
        };
        (*both, *centre)
    };
    let level = |level| Object::At([0; 3], Some(level));
    let (full, centre) = peaks(level(0));
    assert!(full > centre + 2000, "{full} {centre}");
    let (lower, same) = peaks(level(-6));
    assert_eq!(same, centre);
    assert!((full - 601..=full - 599).contains(&lower), "{lower} {full}");
    for silent in [Object::At([0; 3], None), Object::Inactive] {
        assert_eq!(peaks(silent), (centre, centre));
    }
}

/// The last files may have more channels than the metadata before them says.
#[test]
fn a_channel_after_the_versions() {
    let folder = folder("versions-and-more");
    two_versions(&folder);
    // The LFE channel of both versions once more, without any metadata.
    std::fs::write(folder.join("more.wav"), wav(&[noise(1), noise(9)], 0)).unwrap();
    let description = r#"{
        "source": {"format": "FLAC", "lossy": false},
        "elements": [{}, {}, {}, {}, {}, {}, {}, {"label": "LFE"}, {"label": "C"}],
        "presentations": [
            {"name": "Français", "elements": [0, 1, 2]},
            {"name": "English", "elements": [3, 4, 5, 6]},
            {"name": "Commentary", "elements": [7, 8]}
        ]}"#;
    std::fs::write(folder.join("programme.json"), description).unwrap();
    let files = [
        "--metadata",
        "fr.jsonl",
        "fr.wav",
        "--metadata",
        "en.jsonl",
        "en.wav",
    ];
    let (_, file) = encoded(
        &folder,
        &[
            &["--programme", "programme.json"],
            &files[..],
            &["more.wav"],
        ]
        .concat(),
    );
    let programme = Reader::open(&file).unwrap().programme().unwrap().unwrap();
    let last = &programme.sources[2];
    assert_eq!(
        (last.format, last.lossy, &last.elements[..]),
        ("FLAC", false, &[0, 5][..])
    );
    assert_eq!(played(&file, &last.elements), [noise(1), noise(9)]);
    // Only the last presentation has no object and no motion.
    let measured = programme.presentations.iter().map(|p| p.measurements.len());
    assert_eq!(measured.collect::<Vec<_>>(), [0, 0, 1]);
}

/// Elements are numbered in one way before the copies are removed, and in another
/// after: each must be rounded by its own gain, label and presentations.
#[test]
fn versions_rounded() {
    let folder = folder("versions-rounded");
    let loud = Object::At([0, 31, 0], Some(0));
    let faint = Object::At([31, 31, 0], Some(-24));
    // The first object of both is the same.
    let french = vec![(0, payload(0, &[(0, 0, vec![loud, loud])]))];
    let english = vec![(0, payload(0, &[(0, 0, vec![loud, faint, loud])]))];
    version(&folder, "fr", "some format", &[1, 2, 3], &french);
    version(&folder, "en", "EAC3", &[1, 2, 3, 4], &english);
    let quiet =
        |seed: u32, bits: u32| -> Vec<i32> { noise(seed).iter().map(|s| s >> bits | 1).collect() };
    let common = [quiet(1, 11), quiet(2, 11)];
    let input = [
        [&common[..], &[quiet(3, 11)]].concat(),
        [&common[..], &[quiet(3, 11), quiet(4, 11)]].concat(),
        vec![quiet(1, 11), quiet(9, 2)],
    ];
    for (name, samples) in ["fr", "en", "more"].iter().zip(&input) {
        std::fs::write(folder.join(format!("{name}.wav")), wav(samples, 0)).unwrap();
    }
    let description = r#"{
        "elements": [{}, {}, {}, {}, {}, {}, {}, {"label": "LFE"}, {"label": "C"}],
        "presentations": [
            {"name": "Français", "elements": [0, 1, 2]},
            {"name": "English", "elements": [3, 4, 5, 6]},
            {"name": "Commentary", "elements": [7, 8]}
        ]}"#;
    std::fs::write(folder.join("programme.json"), description).unwrap();
    let files = "--near-lossless --programme programme.json --metadata fr.jsonl fr.wav \
                 --metadata en.jsonl en.wav more.wav";
    let (_, file) = encoded(&folder, &files.split_whitespace().collect::<Vec<_>>());
    let programme = Reader::open(&file).unwrap().programme().unwrap().unwrap();
    assert!(programme.sources.iter().all(|source| source.rounded));
    let found = played(&file, &[0, 1, 2, 3, 4, 5]);
    let input = [
        &input[0][0],
        &input[0][1],
        &input[0][2],
        &input[1][2],
        &input[1][3],
        &input[2][1],
    ];
    // The first decision: the next one is about the end of the sound too.
    let steps = found.iter().zip(input).map(|(found, input)| {
        let (found, input) = (&found[..480], &input[..480]);
        let furthest = found.iter().zip(input).map(|(a, b)| (a - b).abs()).max();
        let step = found.iter().fold(0, |all, s| all | s).trailing_zeros();
        assert!(furthest.unwrap() <= 1 << (step - 1));
        step
    });
    // One more for the LFE channel, about four for what is played 24 dB lower, and
    // the most in the loud commentary.
    assert_eq!(steps.collect::<Vec<_>>(), [5, 4, 4, 7, 4, 9]);
}

#[test]
fn versions_that_do_not_fit() {
    let folder = folder("versions-refused");
    two_versions(&folder);
    std::fs::write(folder.join("programme.json"), PRESENTATIONS).unwrap();
    std::fs::write(folder.join("mono.wav"), wav(&[noise(1)], 0)).unwrap();
    let both = [
        "--metadata",
        "fr.jsonl",
        "fr.wav",
        "--metadata",
        "en.jsonl",
        "en.wav",
    ];
    let place = "just before the files";
    for (files, code, reason) in [
        (
            &["mono.wav", "--metadata", "fr.jsonl", "fr.wav"][..],
            2,
            "--metadata comes before the files",
        ),
        (&both, 1, "no presentation says"),
        (
            &[
                "--metadata",
                "en.jsonl",
                "fr.wav",
                "--metadata",
                "fr.jsonl",
                "en.wav",
            ],
            1,
            "metadata file 1: the metadata describes 4 elements and its files have 3 channels",
        ),
        (
            &[
                "--metadata",
                "fr.jsonl",
                "fr.wav",
                "mono.wav",
                "--metadata",
                "en.jsonl",
                "en.wav",
            ],
            1,
            "3 elements and its files have 4 channels",
        ),
        (
            &[
                "--metadata",
                "fr.jsonl",
                "fr.wav",
                "en.wav",
                "--metadata",
                "en.jsonl",
            ],
            2,
            place,
        ),
        (
            &[
                "fr.wav",
                "--metadata",
                "fr.jsonl",
                "--metadata",
                "en.jsonl",
                "en.wav",
            ],
            2,
            place,
        ),
        (
            &[
                "fr.wav",
                "--metadata",
                "fr.jsonl",
                "mono.wav",
                "--metadata",
                "en.jsonl",
                "en.wav",
            ],
            2,
            place,
        ),
    ] {
        let output = Command::new(env!("CARGO_BIN_EXE_opy-encode"))
            .current_dir(&folder)
            .args(["-o", "out.opy"])
            .args(files)
            .output()
            .unwrap();
        let said = String::from_utf8(output.stderr).unwrap();
        assert_eq!(output.status.code(), Some(code), "{said}");
        assert!(said.contains(reason), "{said}");
        assert!(!folder.join("out.opy").exists());
    }
}

/// Writes in the header of `name`.jsonl the dialogue level of the source, as it is given.
fn state(folder: &Path, name: &str, level: &str) {
    let path = folder.join(format!("{name}.jsonl"));
    let text = std::fs::read_to_string(&path).unwrap();
    let header = format!("\"sample_rate\":48000,\"dialogue_level\":{level}}}");
    std::fs::write(path, text.replacen("\"sample_rate\":48000}", &header, 1)).unwrap();
}

/// The measurements of every presentation.
fn stated(file: &[u8]) -> Vec<Vec<(u64, i64)>> {
    let programme = Reader::open(file).unwrap().programme().unwrap().unwrap();
    let all = programme.presentations.iter();
    all.map(|p| p.measurements.iter().map(|m| (m.kind, m.value)).collect())
        .collect()
}

/// A presentation has the level of the source that it plays whole, and nothing else.
#[test]
fn dialogue_levels_of_two_sources() {
    let folder = folder("dialogue-levels");
    two_versions(&folder);
    state(&folder, "fr", "-27");
    state(&folder, "en", "-31.5");
    // The elements stored once are numbered anew: the levels must follow.
    let description = r#"{"presentations": [
        {"name": "Français", "elements": [0, 1, 2]},
        {"name": "English", "elements": [3, 4, 5, 6]},
        {"name": "part", "elements": [0, 1]},
        {"name": "more", "elements": [0, 1, 2, 6]}
    ]}"#;
    std::fs::write(folder.join("programme.json"), description).unwrap();
    let given = ["--programme", "programme.json"];
    let files = [
        "--metadata",
        "fr.jsonl",
        "fr.wav",
        "--metadata",
        "en.jsonl",
        "en.wav",
    ];
    let (_, file) = encoded(&folder, &[&given[..], &files].concat());
    let expected = [vec![(5, -2700)], vec![(5, -3150)], vec![], vec![]];
    assert_eq!(stated(&file), expected);
    // By hand, for every source: the same presentations have it.
    let by_hand = ["--dialogue-level", "-24"];
    let (_, file) = encoded(&folder, &[&given[..], &by_hand, &files].concat());
    let expected = [vec![(5, -2400)], vec![(5, -2400)], vec![], vec![]];
    assert_eq!(stated(&file), expected);
}

/// Two versions that are stored as the same elements keep each its own level.
#[test]
fn dialogue_levels_of_the_same_elements() {
    let folder = folder("dialogue-levels-same");
    let here = Object::At([0, 31, 0], Some(0));
    let payloads = vec![(0, payload(0, &[(0, 0, vec![here, here])]))];
    std::fs::write(folder.join("programme.json"), PAIR).unwrap();
    let files = "--programme programme.json --metadata fr.jsonl fr.wav \
                 --metadata en.jsonl en.wav";
    let files: Vec<_> = files.split_whitespace().collect();
    for (english, expected) in [
        ("-31", [vec![(5, -2700)], vec![(5, -3100)]]),
        ("null", [vec![(5, -2700)], vec![]]),
    ] {
        for name in ["fr", "en"] {
            version(&folder, name, "some format", &[1, 2, 3], &payloads);
        }
        state(&folder, "fr", "-27");
        state(&folder, "en", english);
        let (_, file) = encoded(&folder, &files);
        let programme = Reader::open(&file).unwrap().programme().unwrap().unwrap();
        assert_eq!(programme.elements.len(), 3);
        assert_eq!(stated(&file), expected);
    }
}

const PAIR: &str = r#"{"presentations": [
    {"name": "Français", "elements": [0, 1, 2]},
    {"name": "English", "elements": [3, 4, 5]}
]}"#;

/// What plays more than one source has no level, and one given by hand is refused if
/// no presentation can have it.
#[test]
fn dialogue_level_of_a_mix_of_sources() {
    let folder = folder("dialogue-level-mix");
    two_versions(&folder);
    state(&folder, "fr", "-27");
    std::fs::write(folder.join("more.wav"), wav(&[noise(9)], 0)).unwrap();
    let description = r#"{"elements": [{}, {}, {}, {"label": "C"}]}"#;
    std::fs::write(folder.join("programme.json"), description).unwrap();
    let files = "--programme programme.json --metadata fr.jsonl fr.wav more.wav";
    let files: Vec<_> = files.split_whitespace().collect();
    let (_, file) = encoded(&folder, &files);
    assert_eq!(stated(&file), Vec::<Vec<_>>::new());
    let output = Command::new(env!("CARGO_BIN_EXE_opy-encode"))
        .current_dir(&folder)
        .args(["--dialogue-level", "-27", "-o", "refused.opy"])
        .args(files)
        .output()
        .unwrap();
    let said = String::from_utf8(output.stderr).unwrap();
    assert_eq!(output.status.code(), Some(1), "{said}");
    assert!(said.contains("no presentation plays all"), "{said}");
    assert!(!folder.join("refused.opy").exists());
}

/// The measurements of fixed channels stay beside it.
#[test]
fn dialogue_level_beside_measurements() {
    let folder = folder("dialogue-level-measured");
    std::fs::write(folder.join("in.wav"), wav(&[noise(1), noise(2)], 3)).unwrap();
    let (_, before) = encoded(&folder, &["in.wav"]);
    let mut expected = stated(&before);
    assert!(!expected[0].is_empty());
    expected[0].push((5, -2700));
    let (_, file) = encoded(&folder, &["--dialogue-level", "-27", "in.wav"]);
    assert_eq!(stated(&file), expected);
}

/// Without any presentation, one is made to hold the level, and only then.
#[test]
fn dialogue_level_without_a_presentation() {
    let folder = folder("dialogue-level");
    two_versions(&folder);
    let files = ["--metadata", "fr.jsonl", "fr.wav"];
    let (_, before) = encoded(&folder, &files);
    assert_eq!(stated(&before), Vec::<Vec<_>>::new());
    state(&folder, "fr", "null");
    assert_eq!(encoded(&folder, &files).1, before);
    let (_, by_hand) = encoded(
        &folder,
        &[&["--dialogue-level", "-27"], &files[..]].concat(),
    );
    assert_eq!(stated(&by_hand), [[(5, -2700)]]);
    two_versions(&folder);
    state(&folder, "fr", "-27");
    assert_eq!(encoded(&folder, &files).1, by_hand);
    let programme = Reader::open(&by_hand).unwrap().programme().unwrap();
    let presentation = &programme.unwrap().presentations[0];
    assert_eq!(
        (presentation.name, &presentation.elements[..]),
        ("", &[0, 1, 2][..])
    );
    assert_eq!(motion(&by_hand, 1), motion(&before, 1));
    assert_eq!(played(&by_hand, &[0, 1, 2]), played(&before, &[0, 1, 2]));
}
