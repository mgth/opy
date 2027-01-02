// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright 2026 The OPY format authors

//! Channels that presentations have in common are stored once (LA-3).

use opy_encoder::encoder::{CrossSettings, Error, Groups, Settings};
use opy_encoder::loudness::Meters;
use opy_encoder::programme::{
    Grid, Group, Kind, Label, Presentation, Programme, Role, SourceStream,
};
use opy_encoder::shared::{store_once, Selection, Stored};
use opy_encoder::source::{MemorySource, Source};

/// Channels with these labels, each the name of its samples too: equal names,
/// equal samples. `x` is silent until its last sample.
fn source(names: &[&str]) -> MemorySource {
    let samples = |name: &&str| -> Vec<i32> {
        let seed = name.bytes().map(i32::from).sum::<i32>();
        let mut samples: Vec<i32> = (0..2500).map(|t| (t * seed) % 1000).collect();
        if name.starts_with('x') {
            samples.fill(0);
            samples[2499] = seed;
        }
        samples
    };
    MemorySource {
        sample_rate: 48_000,
        samples: names.iter().map(samples).collect(),
    }
}

fn programme(labels: &[&str], presentations: &[&[u8]]) -> Programme {
    let label = |name: &&str| Kind::Channel(Label::from_name(name).unwrap()).into();
    let elements = labels.iter().map(label).collect();
    let mut programme = Programme::new(Grid::UNUSED, elements);
    programme.sources = vec![SourceStream::new("WAV".into(), false, 0..labels.len())];
    for (i, elements) in presentations.iter().enumerate() {
        programme.presentations.push(Presentation {
            name: format!("{i}"),
            language: String::new(),
            elements: elements.to_vec(),
            measurements: vec![],
            level: 0,
            gains: vec![],
        });
    }
    programme
}

fn settings() -> Settings {
    Settings {
        unit_size: Some(1000),
        ..Settings::default()
    }
}

fn lists(programme: &Programme) -> Vec<&[u8]> {
    let presentations = programme.presentations.iter();
    presentations.map(|p| &p.elements[..]).collect()
}

#[test]
fn versions_share_what_is_the_same() {
    let mut source = source(&["a", "b", "voix", "a", "b", "voice"]);
    let mut given = programme(&["L", "R", "C", "L", "R", "C"], &[&[2, 1, 0], &[3, 4, 5]]);
    given.elements[1].name = "right".into();
    given.elements[3].name = "left".into();
    given.elements[4].name = "other".into();
    given.groups.push(Group {
        role: Role::MusicAndEffects,
        language: String::new(),
        name: "both".into(),
        gain_range: [0, 0],
        elements: vec![0, 1, 3, 4],
    });
    let Stored { kept, .. } =
        store_once(&mut source, &mut given, &mut settings(), None, None).unwrap();
    assert_eq!(kept, [0, 1, 2, 5]);
    assert_eq!(lists(&given), [&[2, 1, 0], &[0, 1, 3]]);
    assert_eq!(given.groups[0].elements, [0, 1]);
    let names: Vec<_> = given.elements.iter().map(|e| &e.name[..]).collect();
    assert_eq!(names, ["left", "right", "", ""]);

    let expected: Vec<_> = kept
        .iter()
        .map(|&e| source.samples[e][7..9].to_vec())
        .collect();
    let mut selection = Selection::new(&mut source, &kept).unwrap();
    assert_eq!(selection.elements(), 4);
    assert_eq!(selection.read(7, 2).unwrap(), expected);
    assert!(Selection::new(&mut selection, &[4]).is_err());
    assert!(Selection::new(&mut selection, &[0, 1, 0]).is_err());
}

/// A source that says what its channels are.
struct Labelled(MemorySource, Vec<Option<Label>>);

impl Source for Labelled {
    fn elements(&self) -> usize {
        self.0.elements()
    }

    fn sample_rate(&self) -> u32 {
        self.0.sample_rate()
    }

    fn total(&self) -> u64 {
        self.0.total()
    }

    fn labels(&self) -> Vec<Option<Label>> {
        self.1.clone()
    }

    fn read(&mut self, start: u64, count: usize) -> std::io::Result<Vec<Vec<i32>>> {
        self.0.read(start, count)
    }
}

#[test]
fn a_selection_keeps_the_labels() {
    let labels = vec![Label::from_name("L"), None, Label::from_name("R")];
    let mut source = Labelled(source(&["a", "b", "c"]), labels.clone());
    let selection = Selection::new(&mut source, &[2, 0, 1]).unwrap();
    assert_eq!(selection.labels(), [labels[2], labels[0], labels[1]]);
}

/// What is not known to be the same channel is never shared.
#[test]
fn elements_without_a_label_stay() {
    for kind in [Kind::Object, Kind::Channel(Label::UNKNOWN)] {
        let mut given = programme(&["L", "L"], &[&[0], &[1]]);
        given.elements.iter_mut().for_each(|e| e.kind = kind);
        let before = given.clone();
        let stored = store_once(
            &mut source(&["a", "a"]),
            &mut given,
            &mut settings(),
            None,
            None,
        )
        .unwrap();
        assert_eq!((stored.kept, stored.apart), (vec![0, 1], vec![]));
        assert_eq!(given, before);
    }
}

/// The pairs that the user is told of are channels that are stored.
#[test]
fn pairs_in_other_groups() {
    let labels = ["L", "R"].repeat(3);
    let mut given = programme(&labels, &[&[0, 1], &[2, 3], &[4, 5]]);
    given.groups.push(Group {
        role: Role::MusicAndEffects,
        language: String::new(),
        name: "left".into(),
        gain_range: [0, 0],
        elements: vec![0, 2],
    });
    let names = ["a", "b"].repeat(3);
    let stored = store_once(&mut source(&names), &mut given, &mut settings(), None, None).unwrap();
    assert_eq!(stored.kept, [0, 1, 4]);
    assert_eq!(stored.apart, [(0, 4)]);
    let places: Vec<_> = (0..7).map(|e| stored.place(e)).collect();
    assert_eq!(places, [Some(0), Some(1), None, None, Some(2), None, None]);
}

/// 0 also stands for 1, so it plays with 2: their groups are not the reason.
#[test]
fn pairs_that_play_together_once_stored() {
    let mut given = programme(&["C"; 3], &[&[0], &[1, 2], &[2]]);
    given.groups.push(Group {
        role: Role::Dialogue,
        language: String::new(),
        name: "voice".into(),
        gain_range: [0, 0],
        elements: vec![0, 1],
    });
    let stored = store_once(
        &mut source(&["a"; 3]),
        &mut given,
        &mut settings(),
        None,
        None,
    )
    .unwrap();
    assert_eq!((stored.kept, stored.apart), (vec![0, 2], vec![]));
}

/// Refused without a read.
#[test]
fn too_many_units_for_a_programme() {
    struct Unread;
    impl Source for Unread {
        fn elements(&self) -> usize {
            2
        }

        fn sample_rate(&self) -> u32 {
            48_000
        }

        fn total(&self) -> u64 {
            (1 << 20) * 1000 + 1
        }

        fn read(&mut self, _: u64, _: usize) -> std::io::Result<Vec<Vec<i32>>> {
            panic!("nothing needs to be read");
        }
    }
    let mut given = programme(&["L", "L"], &[&[0], &[1]]);
    // Also when there is something to measure, which takes the whole source.
    let mut meters = Meters::new(&Unread, &settings(), &given, None).unwrap();
    assert!(!meters.is_empty());
    for meters in [None, Some(&mut meters)] {
        let settings = &mut settings();
        let refused = store_once(&mut Unread, &mut given, settings, None, meters).unwrap_err();
        assert!(
            refused.to_string().contains("choose a larger unit"),
            "{refused}"
        );
    }
}

#[test]
fn channels_that_stay_apart() {
    let all = |labels: &[&str], names: &[&str], presentations: &[&[u8]]| {
        let mut given = programme(labels, presentations);
        let Stored { kept, .. } =
            store_once(&mut source(names), &mut given, &mut settings(), None, None).unwrap();
        assert_eq!(given.elements.len(), kept.len());
        kept
    };
    assert_eq!(all(&["L", "L"], &["a", "a"], &[&[0], &[1]]), [0]);
    // Another label.
    assert_eq!(all(&["L", "R"], &["a", "a"], &[&[0], &[1]]), [0, 1]);
    // Only the last sample differs.
    assert_eq!(all(&["L", "L"], &["xa", "xb"], &[&[0], &[1]]), [0, 1]);
    // Both play in one presentation, or in all for want of any.
    assert_eq!(all(&["L", "L"], &["a", "a"], &[&[0, 1], &[1]]), [0, 1]);
    assert_eq!(all(&["L", "L"], &["a", "a"], &[]), [0, 1]);
    // 0 may stand for 1 or for 2, but these two play together.
    let presentations: [&[u8]; 2] = [&[0], &[1, 2]];
    assert_eq!(all(&["L"; 3], &["a"; 3], &presentations), [0, 2]);
}

#[test]
fn given_coding_groups_follow() {
    if !opy_encoder::cross::AVAILABLE {
        return;
    }
    let given = |groups: Vec<u8>| Settings {
        cross_prediction: Some(CrossSettings {
            groups: Groups::Given(groups),
            ..CrossSettings::default()
        }),
        ..settings()
    };
    let mut source = source(&["voix", "a", "voice", "a"]);
    let programme = programme(&["C", "L", "C", "L"], &[&[0, 1], &[2, 3]]);
    let mut settings = given(vec![3, 3, 2, 2]);
    let Stored { kept, .. } = store_once(
        &mut source,
        &mut programme.clone(),
        &mut settings,
        None,
        None,
    )
    .unwrap();
    assert_eq!(kept, [0, 1, 2]);
    let Groups::Given(groups) = settings.cross_prediction.unwrap().groups else {
        panic!("the groups were given");
    };
    assert_eq!(groups, [0, 1, 2]);
    // One per channel of the input is asked for.
    let result = store_once(
        &mut source,
        &mut programme.clone(),
        &mut given(vec![0; 3]),
        None,
        None,
    );
    assert!(matches!(result, Err(Error::Refused(_))));
}

/// The gains allowed for one version must not reach another one.
#[test]
fn copies_in_different_groups_stay_apart() {
    let mut given = programme(&["L", "L"], &[&[0], &[1]]);
    for (element, gain_range) in [(0, [-80, 24]), (1, [0, 0])] {
        given.groups.push(Group {
            role: Role::MusicAndEffects,
            language: String::new(),
            name: format!("{element}"),
            gain_range,
            elements: vec![element],
        });
    }
    let before = given.clone();
    let stored = store_once(
        &mut source(&["a", "a"]),
        &mut given,
        &mut settings(),
        None,
        None,
    )
    .unwrap();
    assert_eq!(stored.kept, [0, 1]);
    assert_eq!(stored.apart, [(0, 1)]);
    assert_eq!(given, before);
}

#[test]
fn a_programme_that_does_not_fit() {
    for list in [vec![1, 9], vec![1, 1]] {
        let mut given = programme(&["L", "L"], &[&[0], &list]);
        let result = store_once(
            &mut source(&["a", "a"]),
            &mut given,
            &mut settings(),
            None,
            None,
        );
        assert!(matches!(result, Err(Error::Refused(_))), "{list:?}");
    }
}
