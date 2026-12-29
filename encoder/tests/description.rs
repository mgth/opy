// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright 2026 The OPY format authors

//! What the user states about a programme, from the description to the
//! reference decoder.

mod common;
mod matroska;

use std::path::Path;
use std::process::{Command, Output};

use opy_decoder::Reader as Reference;
use opy_encoder::decoder::decode_file;
use opy_encoder::description::Description;
use opy_encoder::programme::Programme;

use common::{folder, wav};

/// Music and effects on two channels, then one voice per language.
const TWO_LANGUAGES: &str = r#"{
    "source": {"format": "some format", "lossy": true},
    "picture": {"frame_rate": [24000, 1001], "start": -96000},
    "elements": [
        {"name": "Music left", "label": "L"},
        {"label": "R"},
        {"name": "Voix", "label": "C"},
        {"name": "Voice", "label": "C"}
    ],
    "groups": [
        {"name": "Music and effects", "role": "music-and-effects", "elements": [0, 1]},
        {"name": "Dialogues", "role": "dialogue", "language": "fr-ca",
         "gain_range": [-6, 9.25], "elements": [2]},
        {"name": "Dialogue", "role": "dialogue", "language": "en", "elements": [3]}
    ],
    "presentations": [
        {"name": "Version française", "language": "fr-CA", "elements": [0, 1, 2]},
        {"name": "English version", "language": "en", "elements": [0, 1, 3]}
    ]
}"#;

/// Four short channels.
fn samples() -> Vec<Vec<i32>> {
    let ramp = |channel| (0..500).map(move |t| (t * 7919 + channel * 104_729) % 65_536);
    (0..4).map(|channel| ramp(channel).collect()).collect()
}

/// Encodes `samples` in `folder` with this description.
fn run(folder: &Path, samples: &[Vec<i32>], description: &str) -> Output {
    run_with(folder, samples, description, &[])
}

fn run_with(folder: &Path, samples: &[Vec<i32>], description: &str, options: &[&str]) -> Output {
    std::fs::write(folder.join("in.wav"), wav(samples, 0)).unwrap();
    std::fs::write(folder.join("programme.json"), description).unwrap();
    Command::new(env!("CARGO_BIN_EXE_opy-encode"))
        .current_dir(folder)
        .args(["--programme", "programme.json", "-o", "out.opy"])
        .args(options)
        .arg("in.wav")
        .output()
        .unwrap()
}

#[test]
fn two_languages_in_one_file() {
    let folder = folder("two-languages");
    let samples = samples();
    let output = run(&folder, &samples, TWO_LANGUAGES);
    let errors = String::from_utf8(output.stderr).unwrap();
    assert!(output.status.success(), "{errors}");
    let file = std::fs::read(folder.join("out.opy")).unwrap();

    let reader = Reference::open(&file).unwrap();
    let programme = reader.programme().unwrap().unwrap();
    let [source] = &programme.sources[..] else {
        panic!("one source");
    };
    assert_eq!((source.format, source.lossy), ("some format", true));
    assert!(!source.rounded);
    let rounded = TWO_LANGUAGES.replace(r#""lossy": true"#, r#""lossy": true, "rounded": true"#);
    assert!(read(&rounded, 4).unwrap().sources[0].rounded);
    assert_eq!(source.elements, [0, 1, 2, 3]);
    assert_eq!(programme.start, -96_000);
    assert_eq!(programme.frame_rate, Some([24_000, 1001]));

    use opy_decoder::{Kind, Role};
    let elements: Vec<_> = programme
        .elements
        .iter()
        .map(|e| (e.name, e.kind))
        .collect();
    let channel = |label| Kind::Channel { label, pose: None };
    let expected = [
        ("Music left", channel(0)),
        ("", channel(1)),
        ("Voix", channel(2)),
        ("Voice", channel(2)),
    ];
    assert_eq!(elements, expected);

    let groups = programme.groups.iter();
    let groups: Vec<_> = groups
        .map(|g| (g.name, g.role, g.language, g.gain_range, &g.elements[..]))
        .collect();
    let expected: [(_, _, _, _, &[u8]); 3] = [
        (
            "Music and effects",
            Role::MusicAndEffects,
            "",
            [0, 0],
            &[0, 1],
        ),
        ("Dialogues", Role::Dialogue, "fr-CA", [-24, 37], &[2]),
        ("Dialogue", Role::Dialogue, "en", [0, 0], &[3]),
    ];
    assert_eq!(groups, expected);

    let presentations = programme.presentations.iter();
    let presentations: Vec<_> = presentations
        .map(|p| (p.name, p.language, &p.elements[..], p.measurements.len()))
        .collect();
    // Too short for more than a true peak.
    let expected: [(_, _, &[u8], _); 2] = [
        ("Version française", "fr-CA", &[0, 1, 2], 1),
        ("English version", "en", &[0, 1, 3], 1),
    ];
    assert_eq!(presentations, expected);

    assert_eq!(decode_file(&file).unwrap().1, samples);
}

fn read(description: &str, count: usize) -> Result<Programme, String> {
    Description::read(description.as_bytes())?.programme(None, &vec![None; count])
}

/// The track says when it starts and in which language, for players that do not
/// know the format.
#[test]
fn a_track_has_the_start_and_the_language() {
    let folder = folder("track");
    let encode = |description: &str, output: &str| {
        std::fs::write(folder.join("in.wav"), wav(&samples(), 0)).unwrap();
        std::fs::write(folder.join("programme.json"), description).unwrap();
        let program = Command::new(env!("CARGO_BIN_EXE_opy-encode"))
            .current_dir(&folder)
            .args(["--force", "--programme", "programme.json", "-o", output])
            .arg("in.wav")
            .output()
            .unwrap();
        let errors = String::from_utf8(program.stderr).unwrap();
        assert!(program.status.success(), "{errors}");
        (std::fs::read(folder.join(output)).unwrap(), errors)
    };
    let holds = |file: &[u8], wanted: &[u8]| file.windows(wanted.len()).any(|w| w == wanted);

    // Two languages, and a start before the picture: the track is at 0.
    let (track, errors) = encode(TWO_LANGUAGES, "out.mka");
    assert!(errors.contains("--sync -1:2000"), "{errors}");
    assert!(!encode(TWO_LANGUAGES, "out.opy").1.contains("--sync"));
    assert!(holds(&track, b"\x22\xB5\x9C\x01\0\0\0\0\0\0\x03mul"));
    assert_eq!(matroska::first_time(&track), 0);
    // The delay is a whole number of milliseconds, and never too short.
    for (start, delay) in [(-1, 1), (-47, 1), (-48, 1), (-49, 2), (-96_001, 2001)] {
        let early = TWO_LANGUAGES.replace("-96000", &start.to_string());
        let (track, errors) = encode(&early, "out.mka");
        let option = format!("--sync -1:{delay} ");
        assert!(errors.contains(&option), "{start}: {errors}");
        assert_eq!(matroska::first_time(&track), 0);
    }

    // One language, and a start after it.
    let later = TWO_LANGUAGES.replace("-96000", "72000").replace(
        r#""name": "English version", "language": "en""#,
        r#""name": "2", "language": "fr-CA""#,
    );
    let (track, errors) = encode(&later, "out.mka");
    assert!(!errors.contains("--sync"), "{errors}");
    assert!(holds(&track, b"\x22\xB5\x9D\x01\0\0\0\0\0\0\x05fr-CA"));
    assert_eq!(matroska::first_time(&track), 1_500_000_000);
    assert!(matroska::stream(&track) == encode(&later, "out.opy").0);
}

#[test]
fn wrong_descriptions() {
    assert!(read(TWO_LANGUAGES, 4).is_ok());
    for (from, to, reason) in [
        // The file itself.
        (r#""source": {"#, r#""sources": {"#, "unknown field"),
        (
            r#""picture": {"#,
            r#""groups": [], "picture": {"#,
            "duplicate field",
        ),
        (r#""lossy": true"#, r#""lossy": 1"#, "expected a boolean"),
        (r#""format": "some format", "#, "", "missing field"),
        ("some format", " ", "source: the name is empty"),
        // The picture.
        ("[24000, 1001]", "[0, 0]", "frame_rate"),
        ("[24000, 1001]", "[25, 0]", "frame_rate"),
        ("[24000, 1001]", "[1001, 24000]", "frame_rate"),
        ("[24000, 1001]", "[25]", "invalid length"),
        ("-96000", "1099511627777", "start"),
        ("-96000", "0.5", "invalid type"),
        // The elements.
        (r#", "label": "L""#, "", "element 0: needs a label"),
        (
            r#""label": "R""#,
            r#""label": "r""#,
            "element 1: unknown label",
        ),
        (
            r#""label": "R""#,
            r#""label": "unknown""#,
            "element 1: unknown label",
        ),
        ("Voix", "Voix\\n", "element 2: the name"),
        (r#"{"label": "R"},"#, "", "3 are listed"),
        // Records without the names of their fields.
        (r#"{"label": "R"}"#, r#"["", "R"]"#, "elements: number 1"),
        (
            r#"{"name": "Voix", "label": "C"}"#,
            r#"["C", "L"]"#,
            "elements: number 2",
        ),
        (
            r#""music-and-effects""#,
            r#"{"commentary": null}"#,
            "the role must be a text",
        ),
        // The groups.
        ("music-and-effects", "music", "unknown variant"),
        (r#""name": "Dialogues", "#, "", "missing field"),
        (r#""Dialogues""#, r#"" Dialogues""#, "group 1: the name"),
        ("[-6, 9.25]", "[-6, 9.2]", "0.25 dB"),
        ("[-6, 9.25]", "[1, 9]", "include 0"),
        ("[-6, 9.25]", "[-61, 0]", "within 60 dB"),
        ("[-6, 9.25]", "[9, -6]", "include 0"),
        // Lists.
        (
            "[0, 1, 2]}",
            "[0, 1, 4]}",
            "presentation 0: there is no element 4",
        ),
        (
            "[0, 1, 2]}",
            "[0, 1, 1]}",
            "presentation 0: element 1 is listed twice",
        ),
        ("[0, 1, 2]}", "[]}", "presentation 0: no element"),
        ("[0, 1, 2]}", "[0, 1]}", "element 2 is in no presentation"),
        ("[0, 1, 2]}", "[-1]}", "invalid value"),
    ] {
        assert_eq!(TWO_LANGUAGES.matches(from).count(), 1, "{from}");
        let changed = TWO_LANGUAGES.replace(from, to);
        let refusal = read(&changed, 4).unwrap_err();
        assert!(refusal.contains(reason), "{to}: {refusal}");
    }
    assert!(read(TWO_LANGUAGES, 5).is_err());
    assert!(read("{}", 1).unwrap_err().contains("needs a label"));

    let twice = TWO_LANGUAGES.replace("English version", "Version française");
    let twice = twice.replace(r#""en""#, r#""fr-CA""#);
    let refusal = read(&twice, 4).unwrap_err();
    assert!(refusal.contains("same name and language"), "{refusal}");

    let twice = TWO_LANGUAGES.replace("\"Dialogue\"", "\"Dialogues\"");
    assert!(read(&twice, 4).is_ok(), "in two languages");
    let twice = twice.replace(r#""en""#, r#""fr-CA""#);
    let refusal = read(&twice, 4).unwrap_err();
    assert!(
        refusal.contains("group 2: another one has the same name"),
        "{refusal}"
    );
    let same_name = TWO_LANGUAGES.replace("English version", "Version française");
    assert!(read(&same_name, 4).is_ok(), "in two languages");
    assert_eq!(read(TWO_LANGUAGES, 0).unwrap_err(), "there is no element");

    let long = format!("{TWO_LANGUAGES}{}", " ".repeat(1 << 20));
    assert!(read(&long, 4).unwrap_err().contains("longer than"));
}

#[test]
fn records_are_objects() {
    for (description, place) in [
        (r#"[null, null, null, [], []]"#, "the description"),
        (r#"{"source": ["PCM", true]}"#, "source"),
        (r#"{"picture": [[24, 1], 0]}"#, "picture"),
        (r#"{"groups": [["a", null, null, null, [0]]]}"#, "groups"),
        (
            r#"{"presentations": [["a", null, [0]]]}"#,
            "presentations: number 0",
        ),
    ] {
        let refusal = Description::read(description.as_bytes()).unwrap_err();
        assert!(refusal.contains("must be an object"), "{refusal}");
        assert!(refusal.starts_with(place), "{refusal}");
    }
    assert!(Description::read(&br#"{"source": null, "picture": null}"#[..]).is_ok());
}

/// A programme that has presentations and a clock before the description.
#[test]
fn a_description_that_completes_a_programme() {
    let mut given = read(TWO_LANGUAGES, 4).unwrap();
    given.presentations.truncate(1); // of 0, 1 and 2
    given.elements.truncate(3);
    given.groups.clear();
    let complete = |description: &str| {
        let description = Description::read(description.as_bytes()).unwrap();
        description.programme(Some(given.clone()), &[None; 4])
    };
    let elements = r#""elements": [{}, {}, {"name": "Voice"}, {"label": "C"}]"#;
    let refusal = complete(&format!("{{{elements}}}")).unwrap_err();
    assert!(
        refusal.contains("element 3 is in no presentation"),
        "{refusal}"
    );

    let more = r#""presentations": [{"name": "More", "elements": [3]}]"#;
    let programme = complete(&format!("{{{elements}, {more}}}")).unwrap();
    assert_eq!(programme.presentations.len(), 2);
    assert_eq!(programme.elements[0].name, "Music left");
    assert_eq!(programme.elements[2].name, "Voice");
    let clock = |p: &Programme| (p.start, p.frame_rate);
    assert_eq!(clock(&programme), clock(&given));
    assert_eq!(clock(&given), (-96_000, Some([24_000, 1001])));
    // Of the picture too, only what is stated changes.
    for (picture, expected) in [
        ("{}", clock(&given)),
        (r#"{"start": 5}"#, (5, given.frame_rate)),
        (r#"{"start": 0}"#, (0, given.frame_rate)),
        (r#"{"frame_rate": [25, 1]}"#, (given.start, Some([25, 1]))),
        (r#"{"frame_rate": [25, 1], "start": 5}"#, (5, Some([25, 1]))),
    ] {
        let description = format!(r#"{{{elements}, {more}, "picture": {picture}}}"#);
        let programme = complete(&description).unwrap();
        assert_eq!(clock(&programme), expected, "{picture}");
    }
}

/// A programme made by other means may write its tags in any case.
#[test]
fn the_same_language_in_another_case() {
    let mut given = read(TWO_LANGUAGES, 4).unwrap();
    given.groups.truncate(1);
    given.groups[0].name = "Main".into();
    given.presentations[0].name = "Main".into();
    for tag in ["fr-ca", "FR-CA", "fr-CA"] {
        given.groups[0].language = tag.into();
        given.presentations[0].language = tag.into();
        for list in ["groups", "presentations"] {
            let complete = |language: &str| {
                let entry =
                    format!(r#"{{"name": "Main", "language": "{language}", "elements": [0]}}"#);
                let description = format!(r#"{{"{list}": [{entry}]}}"#);
                let description = Description::read(description.as_bytes()).unwrap();
                description.programme(Some(given.clone()), &[None; 4])
            };
            let refusal = complete("fr-CA").unwrap_err();
            assert!(refusal.contains("same name and language"), "{refusal}");
            complete("fr").unwrap();
        }
    }
}

#[test]
fn languages() {
    let language = |tag: &str| {
        let changed = TWO_LANGUAGES.replace(r#""fr-ca""#, &format!("{tag:?}"));
        read(&changed, 4).map(|p| p.groups[1].language.clone())
    };
    for (tag, written) in [
        ("fr", "fr"),
        ("FR-ca", "fr-CA"),
        ("es-419", "es-419"),
        ("zh-hant-tw", "zh-Hant-TW"),
        ("und", "und"),
        ("mul", "mul"),
        ("qu", "qu"),
        // Without a code of two letters, and for private use.
        ("QUA", "qua"),
        ("qaa", "qaa"),
        ("x-demo", "x-demo"),
        ("sl-it-rozaj-biske-1994", "sl-IT-rozaj-biske-1994"),
    ] {
        assert_eq!(language(tag).as_deref(), Ok(written));
    }
    let presented = TWO_LANGUAGES.replace(
        r#""en", "elements": [0, 1, 3]"#,
        r#""sl-IT-rozaj", "elements": [0, 1, 3]"#,
    );
    let programme = read(&presented, 4).unwrap();
    assert_eq!(programme.presentations[1].language, "sl-IT-rozaj");
    // Among them, codes of other lists: fra and fre are in ISO 639-2 only.
    for tag in [
        "",
        " fr",
        "fr_CA",
        "fra",
        "fre",
        "en-UK",
        "fr-",
        "français",
        "qq",
        "qaaaa",
    ] {
        let refusal = language(tag).unwrap_err();
        assert!(refusal.contains("group 1: language"), "{refusal}");
    }
}

/// The file says that it was rounded, the others that they were not, and what is
/// decoded is the input to the last bit kept.
#[test]
fn near_lossless() {
    let folder = folder("near-lossless");
    let mut samples = samples();
    // Already coarse, as many sources are.
    samples[1].iter_mut().for_each(|s| *s = (*s % 8192) << 9);
    let mut sizes = vec![];
    for options in [&[][..], &["--near-lossless", "--force"]] {
        let rounded = !options.is_empty();
        let output = run_with(&folder, &samples, TWO_LANGUAGES, options);
        let errors = String::from_utf8(output.stderr).unwrap();
        assert!(output.status.success(), "{errors}");
        let file = std::fs::read(folder.join("out.opy")).unwrap();
        let reader = Reference::open(&file).unwrap();
        let programme = reader.programme().unwrap().unwrap();
        let [source] = &programme.sources[..] else {
            panic!("one source");
        };
        assert_eq!((source.lossy, source.rounded), (true, rounded));
        let decoded = decode_file(&file).unwrap().1;
        assert_eq!(decoded == samples, !rounded);
        assert_eq!(decoded[1], samples[1]);
        let pairs = decoded.iter().flatten().zip(samples.iter().flatten());
        let furthest = pairs.map(|(a, b)| (a - b).abs()).max().unwrap();
        assert!(furthest <= 256, "{furthest}");
        let zeros = |s: &Vec<i32>| s.iter().fold(0, |all, s| all | s).trailing_zeros();
        assert_eq!(decoded.iter().all(|s| zeros(s) >= 4), rounded);
        sizes.push(file.len());
    }
    assert!(sizes[1] < sizes[0], "{sizes:?}");
}

/// Nothing could say that the file was rounded.
#[test]
fn near_lossless_needs_a_programme() {
    let folder = folder("near-lossless-refused");
    std::fs::write(folder.join("in.wav"), wav(&samples(), 0)).unwrap();
    let output = Command::new(env!("CARGO_BIN_EXE_opy-encode"))
        .current_dir(&folder)
        .args(["--near-lossless", "-o", "out.opy", "in.wav"])
        .output()
        .unwrap();
    assert_eq!(output.status.code(), Some(1));
    let errors = String::from_utf8(output.stderr).unwrap();
    assert!(errors.contains("--near-lossless has to know"), "{errors}");
    assert_eq!(std::fs::read_dir(&folder).unwrap().count(), 1);
}

/// A refusal leaves nothing behind.
#[test]
fn a_refused_description_writes_no_file() {
    let folder = folder("refused");
    let output = run(&folder, &samples(), "{}");
    assert_eq!(output.status.code(), Some(1));
    let errors = String::from_utf8(output.stderr).unwrap();
    assert!(errors.contains("programme.json: "), "{errors}");
    assert_eq!(std::fs::read_dir(&folder).unwrap().count(), 2);
}

/// The example that the documentation gives.
#[test]
fn the_example_of_the_readme() {
    let readme = include_str!("../README.md");
    let example = readme.split("```json").nth(1).unwrap();
    let example = example.split("```").next().unwrap();
    let programme = read(example, 4).unwrap();
    assert_eq!(programme.presentations.len(), 2);
}
