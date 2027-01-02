// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright 2026 The OPY format authors

//! Groups and presentations: what the reference decoder finds of them, and what
//! playing one takes.

use opy_decoder::{Decoder, Limits, Reader as Reference};
use opy_encoder::block::{
    put_block, put_unit, put_uv, seal_blocks, Reader, UnitChecks, AUDIO, HEAD, SIGNATURE, UNIT,
};
use opy_encoder::encoder::{encode, Error, Settings};
use opy_encoder::programme::{Grid, Group, Kind, Label, Presentation, Programme, Role};
use opy_encoder::scene::SceneWriter;
use opy_encoder::source::MemorySource;

const UNIT_SIZE: usize = 4800;
const LENGTH: usize = 3 * UNIT_SIZE + 100;

/// Music and effects on two channels, then one voice per language.
fn two_languages() -> Programme {
    let labels = ["L", "R", "C", "C"].map(|name| Label::from_name(name).unwrap());
    let elements = labels.map(|label| Kind::Channel(label).into());
    let mut programme = Programme::new(Grid::UNUSED, elements.into());
    for (language, voice) in [("fr-CA", 2), ("en", 3)] {
        programme.groups.push(Group {
            role: Role::Dialogue,
            language: language.into(),
            name: format!("voice {voice}"),
            gain_range: [-24, 37],
            elements: vec![voice],
        });
        programme.presentations.push(Presentation {
            name: format!("version {voice}"),
            language: language.into(),
            elements: vec![0, 1, voice],
            measurements: vec![],
            level: 0,
            gains: vec![],
        });
    }
    programme
}

/// Channels that all have the same noise in them, so that each one is best
/// predicted from any other.
fn related(channels: usize) -> Vec<Vec<i32>> {
    let mut state = 1u32;
    let mut noise = |amplitude: i32| {
        state = state.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
        (state >> 8) as i32 % amplitude
    };
    let common: Vec<i32> = (0..LENGTH).map(|_| noise(1 << 20)).collect();
    (0..channels)
        .map(|_| common.iter().map(|s| s + noise(1 << 8)).collect())
        .collect()
}

fn encoded(
    samples: &[Vec<i32>],
    programme: Programme,
    settings: Settings,
) -> Result<Vec<u8>, Error> {
    let settings = Settings {
        unit_size: Some(UNIT_SIZE),
        ..settings
    };
    let scene = SceneWriter::new(programme, 48_000, UNIT_SIZE, LENGTH as u64)?.finish()?;
    let mut source = MemorySource {
        sample_rate: 48_000,
        samples: samples.to_vec(),
    };
    let mut file = vec![];
    encode(&mut source, Some(&scene), &mut file, &settings)?;
    Ok(file)
}

/// What the reference decoder gives for some elements.
fn played(file: &[u8], elements: &[usize]) -> Result<Vec<Vec<i32>>, opy_decoder::Error> {
    let mut reader = Reference::open(file)?;
    let mut decoder = Decoder::for_elements(
        reader.head(),
        &Limits {
            without_level: true,
            ..Limits::default()
        },
        elements,
    )?;
    let mut samples = vec![vec![]; elements.len()];
    while let Some(unit) = reader.next_unit()? {
        let unit = decoder.decode(&unit)?;
        for (samples, &element) in samples.iter_mut().zip(elements) {
            samples.extend(unit.samples(element).unwrap());
        }
    }
    Ok(samples)
}

/// The file with the coded audio of some elements replaced by nonsense.
fn spoiled(file: &[u8], elements: &[u64]) -> Vec<u8> {
    let mut out = SIGNATURE.to_vec();
    let mut reader = Reader::new(&file[4..]);
    let mut checks = None;
    while let Some((kind, payload)) = reader.block().unwrap() {
        if kind != UNIT {
            put_block(&mut out, kind, payload);
            if kind == HEAD {
                checks = UnitChecks::of(payload).ok();
            }
            continue;
        }
        let mut unit = vec![];
        let mut inner = Reader::new(payload);
        for _ in 0..4 {
            put_uv(&mut unit, inner.uv().unwrap());
        }
        let check = inner.fields_check().unwrap();
        unit.extend(check.to_le_bytes());
        let fields = unit.len();
        while let Some((kind, payload)) = inner.block().unwrap() {
            let mut payload = payload.to_vec();
            // The index takes one byte.
            if kind == AUDIO && elements.contains(&payload[0].into()) {
                payload[1..].fill(0xA5);
            }
            put_block(&mut unit, kind, &payload);
        }
        seal_blocks(&mut unit[fields..], check);
        put_unit(&mut out, &unit, checks.unwrap());
    }
    out
}

#[test]
fn a_presentation_is_played_without_the_others() {
    let samples = related(4);
    let file = encoded(&samples, two_languages(), Settings::default()).unwrap();
    let reader = Reference::open(&file).unwrap();
    let found = reader.programme().unwrap().unwrap();
    assert_eq!(played(&file, &[0, 1, 2, 3]).unwrap(), samples);

    for (index, presentation) in two_languages().presentations.iter().enumerate() {
        let found = &found.presentations[index];
        assert_eq!(found.name, presentation.name);
        assert_eq!(found.language, presentation.language);
        assert_eq!(found.elements, presentation.elements);

        // The decoder does not even look at the other voice.
        let other = [3, 2][index];
        let spoiled = spoiled(&file, &[other]);
        let mine: Vec<usize> = found.elements.iter().map(|&e| e.into()).collect();
        let expected: Vec<_> = mine.iter().map(|&e| samples[e].clone()).collect();
        assert_eq!(played(&spoiled, &mine).unwrap(), expected);
        let other = played(&spoiled, &[other as usize]);
        assert!(
            !other.is_ok_and(|o| o[0] == samples[3 - index]),
            "not spoiled"
        );
    }
}

#[cfg(feature = "cross-prediction")]
#[test]
fn coding_groups_respect_the_presentations() {
    use opy_encoder::encoder::{CrossSettings, Groups};

    let samples = related(4);
    let groups = |file: &[u8]| Reference::open(file).unwrap().head().coding_groups.clone();
    let file = encoded(&samples, two_languages(), Settings::default()).unwrap();
    assert_eq!(groups(&file), [0, 0, 1, 2]);

    // Without presentations or dialogues, these signals all go together.
    let mut one = two_languages();
    one.presentations.clear();
    one.groups.clear();
    let file = encoded(&samples, one, Settings::default()).unwrap();
    assert_eq!(groups(&file), [0; 4]);

    // One version, whose dialogue may be joined by others: it stays apart as long as
    // its language is stated.
    let version = |language: &str| {
        let mut programme = two_languages();
        programme.presentations.truncate(1);
        programme.presentations[0].elements = vec![0, 1, 2, 3];
        programme.groups.truncate(1);
        programme.groups[0].elements = vec![1, 3];
        programme.groups[0].language = language.into();
        let file = encoded(&samples, programme, Settings::default()).unwrap();
        assert_eq!(played(&file, &[0, 1, 2, 3]).unwrap(), samples);
        groups(&file)
    };
    assert_eq!(version("de"), [0, 1, 0, 1]);
    assert_eq!(version(""), [0; 4]);

    let given = |groups: [u8; 4]| Settings {
        cross_prediction: Some(CrossSettings {
            groups: Groups::Given(groups.into()),
            ..CrossSettings::default()
        }),
        ..Settings::default()
    };
    let file = encoded(&samples, two_languages(), given([1, 1, 0, 2])).unwrap();
    assert_eq!(groups(&file), [1, 1, 0, 2]);
    // Groups that are asked for may mix a dialogue with the rest.
    let mut one = two_languages();
    one.presentations.clear();
    let file = encoded(&samples, one, given([0, 0, 0, 1])).unwrap();
    assert_eq!(groups(&file), [0, 0, 0, 1]);
    match encoded(&samples, two_languages(), given([0, 1, 2, 2])) {
        Err(Error::Refused(reason)) => {
            assert!(reason.contains("elements 2 and 3 are in coding group 2"));
        }
        other => panic!("{other:?}"),
    }
}

/// The steps of a dialogue are cut where the rest of the film has them, so that
/// another file can take its units, or give it theirs.
#[test]
fn step_phases_do_not_depend_on_the_dialogue() {
    // Unused low bits that change every 160 samples, from this sample on.
    let stepped = |from: usize| -> Vec<i32> {
        let steps = [0, 4, 9, 2];
        let sample = |t: usize| (2 * (t % 5000) as i32 + 1) << steps[(t + 160 - from) / 160 % 4];
        (0..LENGTH).map(sample).collect()
    };
    let samples = [stepped(24), stepped(120), stepped(120)];
    let first_phase = |dialogue: &[u8], language: &str| {
        let mut programme = two_languages();
        programme.elements.truncate(3);
        programme.presentations.clear();
        programme.groups.truncate(1);
        programme.groups[0].elements = dialogue.into();
        programme.groups[0].language = language.into();
        let file = encoded(&samples, programme, Settings::default()).unwrap();
        assert_eq!(played(&file, &[0, 1, 2]).unwrap(), samples);
        let mut reader = Reference::open(&file).unwrap();
        let unit = reader.next_unit().unwrap().unwrap();
        unit.step_phase
    };
    assert_eq!(first_phase(&[1, 2], "fr"), 24);
    // Unless nothing says that others may take its place, or it is all there is.
    assert_eq!(first_phase(&[1, 2], ""), 120);
    assert_eq!(first_phase(&[0, 1, 2], "fr"), 120);
}

/// Without prediction between elements the groups have no effect, and follow the
/// presentations all the same.
#[test]
fn coding_groups_without_prediction() {
    let settings = Settings {
        cross_prediction: None,
        ..Settings::default()
    };
    let file = encoded(&related(4), two_languages(), settings).unwrap();
    let reader = Reference::open(&file).unwrap();
    assert_eq!(reader.head().coding_groups, [0, 0, 1, 2]);
}

#[test]
fn a_programme_that_the_format_cannot_state() {
    let mut programme = two_languages();
    programme.presentations[1].elements.push(4);
    let refused = SceneWriter::new(programme, 48_000, UNIT_SIZE, 1000);
    assert!(matches!(refused, Err(Error::Refused(_))));
}

/// Each presentation claims the lowest level that it meets. A decoder that stops there
/// plays it, whatever HEAD claims.
#[test]
fn the_level_of_each_presentation() {
    let elements = 100;
    let objects = vec![Kind::Object.into(); elements];
    let mut programme = Programme::new(Grid::UNUSED, objects);
    for elements in [vec![98, 99], (0..20).collect(), (0..100).collect()] {
        programme.presentations.push(Presentation {
            name: String::new(),
            language: String::new(),
            elements,
            measurements: vec![],
            level: 0,
            gains: vec![],
        });
    }
    let length = 48_000;
    let scene = SceneWriter::new(programme, 48_000, length, length as u64);
    let scene = scene.unwrap().finish().unwrap();
    let mut source = MemorySource {
        sample_rate: 48_000,
        samples: vec![vec![0; length]; elements],
    };
    let settings = |level| Settings {
        level,
        unit_size: Some(length),
        ..Settings::default()
    };
    let levels = |file: &[u8]| {
        let reader = Reference::open(file).unwrap();
        let programme = reader.programme().unwrap().unwrap();
        let levels = programme.presentations.iter().map(|p| p.level);
        (reader.head().level, levels.collect::<Vec<_>>())
    };
    for (asked, level) in [(None, 3), (Some(0), 0)] {
        let mut file = vec![];
        let report = encode(&mut source, Some(&scene), &mut file, &settings(asked)).unwrap();
        // Units of noise would be too large for the lower levels.
        assert_eq!(levels(&file), (level, vec![3, 3, 3]));
        file[4..4 + report.head.len()].copy_from_slice(&report.head);
        assert_eq!(levels(&file), (level, vec![1, 2, 3]));

        let mut reader = Reference::open(&file).unwrap();
        let limits = Limits {
            level: 1,
            ..Limits::default()
        };
        let refused = Some(opy_decoder::Error::LimitExceeded(opy_decoder::Limit::Level));
        assert_eq!(Decoder::new(reader.head(), &limits).err(), refused);
        let programme = reader.programme().unwrap().unwrap();
        reader.go_by(&programme.presentations[1]).unwrap();
        assert_eq!(Decoder::new(reader.head(), &limits).err(), refused);
        reader.go_by(&programme.presentations[0]).unwrap();
        let mut decoder = Decoder::new(reader.head(), &limits).unwrap();
        let unit = reader.next_unit().unwrap().unwrap();
        let decoded = decoder.decode(&unit).unwrap();
        assert_eq!(decoded.samples(99).unwrap(), vec![0; length]);
        assert!(decoded.samples(0).is_none());
    }

    // The largest unit, which HEAD states, counts whole: no presentation claims less.
    let mut state = 1u32;
    for sample in source.samples[..30].iter_mut().flatten() {
        state = state.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
        *sample = state as i32 >> 8;
    }
    let mut file = vec![];
    let report = encode(&mut source, Some(&scene), &mut file, &settings(None)).unwrap();
    assert!(report.header.largest_unit > 3_072_000);
    file[4..4 + report.head.len()].copy_from_slice(&report.head);
    assert_eq!(levels(&file), (3, vec![2, 2, 3]));
    let mut reader = Reference::open(&file).unwrap();
    let mut programme = reader.programme().unwrap().unwrap();
    reader.go_by(&programme.presentations[0]).unwrap();
    programme.presentations[0].level = 1;
    let beyond = opy_decoder::Error::LevelExceeded(opy_decoder::Limit::UnitBytes);
    assert_eq!(reader.go_by(&programme.presentations[0]), Err(beyond));
}

/// A level counts the references that are used, and not those that the encoder may use.
#[cfg(feature = "cross-prediction")]
#[test]
fn the_references_that_are_used() {
    use opy_encoder::encoder::{CrossSettings, Groups};
    let claimed = |samples: Vec<Vec<i32>>| {
        let mut programme = Programme::new(Grid::UNUSED, vec![Kind::Object.into(); 8]);
        programme.presentations.push(Presentation {
            name: String::new(),
            language: String::new(),
            elements: (0..8).collect(),
            measurements: vec![],
            level: 0,
            gains: vec![],
        });
        let length = samples[0].len();
        let scene = SceneWriter::new(programme, 48_000, UNIT_SIZE, length as u64);
        let scene = scene.unwrap().finish().unwrap();
        let mut source = MemorySource {
            sample_rate: 48_000,
            samples,
        };
        let settings = Settings {
            unit_size: Some(UNIT_SIZE),
            level: Some(3),
            cross_prediction: Some(CrossSettings {
                groups: Groups::Given(vec![0; 8]),
                references: 8,
            }),
            ..Settings::default()
        };
        let mut file = vec![];
        let report = encode(&mut source, Some(&scene), &mut file, &settings).unwrap();
        file[4..4 + report.head.len()].copy_from_slice(&report.head);
        // Whether a decoder finds it within level 1.
        let mut reader = Reference::open(&file).unwrap();
        let mut programme = reader.programme().unwrap().unwrap();
        let level = programme.presentations[0].level;
        programme.presentations[0].level = 1;
        reader.go_by(&programme.presentations[0]).unwrap();
        let mut decoder = Decoder::new(reader.head(), &Limits::default()).unwrap();
        let mut within = Ok(());
        while let Some(unit) = reader.next_unit().unwrap() {
            within = within.and(decoder.decode(&unit).map(drop));
        }
        (level, within)
    };
    assert_eq!(claimed(vec![vec![0; LENGTH]; 8]), (1, Ok(())));
    let beyond = opy_decoder::Error::LevelExceeded(opy_decoder::Limit::References);
    assert_eq!(claimed(related(8)), (3, Err(beyond)));
}
