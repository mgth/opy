// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright 2026 The OPY format authors

//! Plain channel programmes: WAV files that say what their channels are.

mod common;
#[path = "common/run.rs"]
mod run;

use opy_decoder::{Kind, Programme, Reader};

use common::{folder, wav};
use run::{encoded, encoder, noise, played};

/// Codes of 6.2.
fn labels(programme: &Programme) -> Vec<u8> {
    let label = |kind| match kind {
        Kind::Channel { label, pose: None } => label,
        other => panic!("{other:?}"),
    };
    programme.elements.iter().map(|e| label(e.kind)).collect()
}

#[test]
fn one_file_with_a_channel_mask() {
    let folder = folder("one-file");
    let layouts: [(u32, &[u8]); 10] = [
        (0x3, &[0, 1]),
        // 5.1, with the surrounds said to be at the back or on the sides.
        (0x3F, &[0, 1, 2, 3, 4, 5]),
        (0x60F, &[0, 1, 2, 3, 4, 5]),
        // 7.1, then 7.1.4: the pair at the back comes first.
        (0x63F, &[0, 1, 2, 3, 14, 15, 4, 5]),
        (0x2D63F, &[0, 1, 2, 3, 14, 15, 4, 5, 6, 7, 10, 11]),
        // 6.1, with one channel at the back.
        (0x70F, &[0, 1, 2, 3, 16, 4, 5]),
        (0x7003, &[0, 1, 6, 22, 7]),
        (0x803, &[0, 1, 17]),
        // Beside the centre.
        (0xFF, &[0, 1, 2, 3, 4, 5, 12, 13]),
        (0x6FF, &[0, 1, 2, 3, 14, 15, 12, 13, 4, 5]),
    ];
    for (mask, expected) in layouts {
        let samples: Vec<_> = (0..expected.len() as u32).map(noise).collect();
        std::fs::write(folder.join("in.wav"), wav(&samples, mask)).unwrap();
        let (_, file) = encoded(&folder, &["in.wav"]);
        let programme = Reader::open(&file).unwrap().programme().unwrap().unwrap();
        assert_eq!(labels(&programme), expected, "{mask:x}");
        let all: Vec<u8> = (0..expected.len() as u8).collect();
        let [source] = &programme.sources[..] else {
            panic!("{mask:x}: one source");
        };
        assert_eq!((source.format, source.lossy), ("WAV", false));
        assert_eq!(source.elements, all);
        assert_eq!(played(&file, &all), samples);
    }
}

#[test]
fn files_that_do_not_say_what_their_channels_are() {
    let folder = folder("unsaid");
    let write = |name: &str, channels: u32, mask| {
        let samples: Vec<_> = (0..channels).map(noise).collect();
        std::fs::write(folder.join(name), wav(&samples, mask)).unwrap();
    };
    write("none.wav", 2, 0);
    write("fewer.wav", 3, 0x3);
    // At the top, at the back, in the middle: no label says that.
    write("wide.wav", 3, 0x10003);
    write("reserved.wav", 2, 0x8000_0001);
    write("mono.wav", 1, 0x4);
    write("stereo.wav", 2, 0x3);
    let inputs: [&[&str]; 6] = [
        &["none.wav"],
        &["fewer.wav"],
        &["wide.wav"],
        &["reserved.wav"],
        &["mono.wav"],
        // Two programmes, or parts of one: only a description can tell.
        &["stereo.wav", "stereo.wav"],
    ];
    for input in inputs {
        let (_, file) = encoded(&folder, input);
        let programme = Reader::open(&file).unwrap().programme().unwrap();
        assert_eq!(programme, None, "{input:?}");
    }
}

/// Loudness, range and true peak of each presentation, in the file.
#[test]
fn measurements_in_the_file() {
    let folder = folder("measured");
    // Four seconds of noise.
    let long = |seed: u32| -> Vec<i32> {
        let parts = 0..4 * 48_000 / 700 + 1;
        let noise = parts.flat_map(|i| noise(seed * 1000 + i));
        noise.take(4 * 48_000).collect()
    };
    let mix = [1, 2, 3].map(long);
    std::fs::write(folder.join("in.wav"), wav(&mix, 0x7)).unwrap();
    let measured = |file: &[u8], index: usize| -> Vec<(u64, i64)> {
        let programme = Reader::open(file).unwrap().programme().unwrap().unwrap();
        let measurements = &programme.presentations[index].measurements;
        measurements.iter().map(|m| (m.kind, m.value)).collect()
    };
    // No presentation was asked for: the measurements need one.
    let (_, plain) = encoded(&folder, &["in.wav"]);
    let programme = Reader::open(&plain).unwrap().programme().unwrap().unwrap();
    let [only] = &programme.presentations[..] else {
        panic!("one presentation");
    };
    assert_eq!((only.name, &only.elements[..]), ("", &[0, 1, 2][..]));

    let description = r#"{"presentations": [
        {"name": "All", "elements": [2, 1, 0]},
        {"name": "Centre", "elements": [2]}
    ]}"#;
    std::fs::write(folder.join("programme.json"), description).unwrap();
    let (_, file) = encoded(&folder, &["--programme", "programme.json", "in.wav"]);
    let all = measured(&file, 0);
    assert_eq!(all, measured(&plain, 0));
    let kinds: Vec<_> = all.iter().map(|m| m.0).collect();
    assert_eq!(kinds, [0, 2, 3]);
    // A third of the power.
    let centre = measured(&file, 1)[0].1;
    assert!((all[0].1 - centre - 477).abs() <= 5, "{all:?} {centre}");
}

/// Refused before anything is prepared for the rate.
#[test]
fn rates_out_of_the_format() {
    let folder = folder("rates");
    for rate in [0u32, 1, 7_999, 192_001, u32::MAX] {
        let mut file = wav(&[noise(1), noise(2)], 0x3);
        let at = file.windows(4).position(|w| w == b"fmt ").unwrap() + 12;
        file[at..at + 4].copy_from_slice(&rate.to_le_bytes());
        std::fs::write(folder.join("in.wav"), file).unwrap();
        let output = encoder(&folder, &["in.wav"]);
        assert_eq!(output.status.code(), Some(1), "{rate}");
        let said = String::from_utf8(output.stderr).unwrap();
        assert!(said.contains("the format takes 8000 to 192000"), "{said}");
    }
}

/// Two complete mixes that differ by their centre.
#[test]
fn two_mixes_with_common_channels() {
    let folder = folder("two-mixes");
    let mix = |centre| [1, 2, centre, 4, 5, 6].map(noise);
    std::fs::write(folder.join("fr.wav"), wav(&mix(3), 0x3F)).unwrap();
    std::fs::write(folder.join("en.wav"), wav(&mix(7), 0x3F)).unwrap();
    let description = r#"{"presentations": [
        {"name": "Français", "language": "fr", "elements": [0, 1, 2, 3, 4, 5]},
        {"name": "English", "language": "en", "elements": [6, 7, 8, 9, 10, 11]}
    ]}"#;
    std::fs::write(folder.join("programme.json"), description).unwrap();
    let options = ["--programme", "programme.json", "fr.wav", "en.wav"];
    let (said, file) = encoded(&folder, &options);
    assert!(said.contains("stored: [0, 1, 2, 3, 4, 5, 8]"), "{said}");

    let programme = Reader::open(&file).unwrap().programme().unwrap().unwrap();
    assert_eq!(labels(&programme), [0, 1, 2, 3, 4, 5, 2]);
    let [french, english] = &programme.presentations[..] else {
        panic!("two presentations were stated");
    };
    assert_eq!(french.elements, [0, 1, 2, 3, 4, 5]);
    assert_eq!(english.elements, [0, 1, 6, 3, 4, 5]);
    // The channels of the input, one after the other.
    let elements = [0, 1, 2, 3, 4, 5, 0, 1, 6, 3, 4, 5];
    assert_eq!(programme.sources[0].elements, elements);
    assert_eq!(played(&file, &french.elements), mix(3));
    assert_eq!(played(&file, &english.elements), mix(7));

    // One coding group per mix, as the user numbers them.
    if opy_encoder::cross::AVAILABLE {
        let groups = ["--groups", "0,0,0,0,0,0,1,1,1,1,1,1"];
        let (_, file) = encoded(&folder, &[&groups[..], &options].concat());
        let coding_groups = Reader::open(&file).unwrap().head().coding_groups.clone();
        assert_eq!(coding_groups, [0, 0, 2, 0, 0, 0, 6]);
        assert_eq!(played(&file, &english.elements), mix(7));
    }
}
