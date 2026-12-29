// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright 2026 The OPY format authors

//! Which files go together, and what is found of them.

mod common;

use std::fs::write;
use std::path::Path;

use common::{claiming, edited, film, folder, with_curves, Blocks, Film, UNIT_SIZE};
use opy_add::compare::{bounded, compare};
use opy_add::input;
use opy_add::plan::{check_alike, plan, Naming, Plan};
use opy_add::programme::payload;
use opy_decoder::{Head, Programme, System};
use opy_encoder::block::PROGRAMME;
use opy_encoder::header::Header;
use opy_encoder::programme::{Group, Role};

/// The plan for these files, as text: the sound that is stored, as file and element for
/// each element of the result, by coding group; then the elements of each presentation.
fn planned(dir: &Path, names: &[&str], keep_different: bool) -> Result<[String; 2], String> {
    with_plan(dir, names, keep_different, |plan| {
        let parts = plan.parts.iter().map(|part| {
            let elements = part.elements.iter();
            let elements = elements.map(|(from, place)| format!("{place}={}.{from}", part.file));
            elements.collect::<Vec<_>>().join(" ")
        });
        let presentations = plan.programme.presentations.iter();
        let presentations = presentations.map(|p| format!("{:?}", p.elements));
        [
            parts.collect::<Vec<_>>().join(", "),
            presentations.collect::<Vec<_>>().join(" "),
        ]
    })
}

/// What the user is told of the plan for these files.
fn notes(dir: &Path, names: &[&str]) -> Vec<String> {
    with_plan(dir, names, false, |plan| plan.notes.clone()).unwrap()
}

fn with_plan<T>(
    dir: &Path,
    names: &[&str],
    keep_different: bool,
    give: impl Fn(&Plan) -> T,
) -> Result<T, String> {
    let (mut starts, mut units) = (vec![], vec![]);
    for name in names {
        let (mut start, its_units) = input::open(&dir.join(name))?;
        start.name = (*name).into();
        starts.push(start);
        units.push(its_units);
    }
    check_alike(&starts)?;
    let comparison = compare(&starts, &mut units, 2)?;
    let namings = vec![Naming::default(); names.len()];
    let plan = plan(&starts, &comparison, &namings, 0, keep_different)?;
    Ok(give(&plan))
}

/// The first film and this one do not go together, for this reason.
fn refused_with(dir: &Path, second: &[u8], reason: &str) {
    write(dir.join("b.opy"), second).unwrap();
    let said = planned(dir, &["a.opy", "b.opy"], false).unwrap_err();
    assert!(said.contains(reason), "{reason}: {said}");
}

/// Elements are found by what they hold: their names and their places say nothing.
#[test]
fn the_common_part_is_found_by_its_content() {
    let dir = folder("found");
    // Without prediction between elements, each is a part.
    let write_film = |name: &str, change: &dyn Fn(&mut Film)| {
        let mut film = film(&name[..2], 4, 1);
        film.settings.cross_prediction = None;
        change(&mut film);
        write(dir.join(name), film.stream()).unwrap();
    };
    write_film("fr.opy", &|_| {});
    // Elements 0 and 2 are those numbered 2 and 0 above, and the last voice comes first
    // in the list of its presentation.
    write_film("en.opy", &|film| {
        film.samples.swap(0, 2);
        film.programme.elements.swap(0, 2);
        film.programme.elements[1].name = "another name".into();
        film.programme.presentations[0].elements = vec![4, 0, 1, 2, 3];
    });
    let [parts, presentations] = planned(&dir, &["fr.opy", "en.opy"], false).unwrap();
    assert_eq!(parts, "0=0.0, 1=0.1, 2=0.2, 3=0.3, 4=0.4, 5=1.4");
    assert_eq!(presentations, "[0, 1, 2, 3, 4] [5, 2, 1, 0, 3]");

    // What differs is stored for each, if that is asked for.
    write_film("de.opy", &|film| film.samples[1][5000] ^= 1);
    let names = ["fr.opy", "de.opy"];
    assert!(planned(&dir, &names, false).is_err());
    // The three elements of its group go with it: one gain is allowed for all of them.
    let [parts, presentations] = planned(&dir, &names, true).unwrap_or_else(|e| panic!("{e}"));
    assert_eq!(
        parts,
        "0=0.0, 1=0.1, 2=0.2, 3=0.3, 4=0.4, 5=1.0, 6=1.1, 7=1.2, 8=1.4"
    );
    assert_eq!(presentations, "[0, 1, 2, 3, 4] [5, 6, 7, 3, 8]");
}

#[test]
fn files_that_do_not_go_together() {
    let dir = folder("together");
    write(dir.join("a.opy"), film("fr", 4, 2).stream()).unwrap();
    let other = |change: &dyn Fn(&mut Film)| {
        let mut second = film("en", 4, 2);
        change(&mut second);
        second.stream()
    };
    let refused = |change: &dyn Fn(&mut Film), reason| refused_with(&dir, &other(change), reason);

    refused(
        &|f| f.sample_rate = 44_100,
        "the sample rates differ, in Hz: 48000 in a.opy and 44100 in b.opy",
    );
    refused(
        &|f| f.settings.unit_size = Some(4800),
        "encoded again with the `--unit-size` of the other: 2400 in a.opy and 4800 in b.opy",
    );
    refused(
        &|f| *f = f.clone().length(4 * UNIT_SIZE + 701),
        "with the length of the other: 10300 in a.opy and 10301 in b.opy",
    );
    refused(
        &|f| f.programme.start = 0,
        "the sound does not start at the same sample of the picture clock: 480 in a.opy and 0",
    );
    refused(
        &|f| f.programme.frame_rate = Some([25, 1]),
        "the frame rates differ: 24000/1001 in a.opy and 25/1 in b.opy",
    );
    refused(
        &|f| f.settings.cuts = vec![3000],
        "unit 1 has 2400 samples in a.opy and 600 in b.opy: the units must be cut at the same",
    );
    // The same frame rate in other words.
    let same = other(&|f| f.programme.frame_rate = Some([48_000, 2002]));
    write(dir.join("b.opy"), same).unwrap();
    planned(&dir, &["a.opy", "b.opy"], false).unwrap();

    // One that states none agrees with all, but does not hide that others differ.
    let rate = |name: &str, language: &str, rate| {
        let mut film = film(language, 4, 2);
        film.programme.frame_rate = rate;
        write(dir.join(name), film.stream()).unwrap();
    };
    rate("none.opy", "it", None);
    rate("c.opy", "de", Some([24, 1]));
    rate("d.opy", "es", Some([25, 1]));
    planned(&dir, &["none.opy", "c.opy"], false).unwrap();
    let said = planned(&dir, &["none.opy", "c.opy", "d.opy"], false).unwrap_err();
    assert_eq!(
        said,
        "the frame rates differ: 24/1 in c.opy and 25/1 in d.opy"
    );

    // Lengths that the headers do not state.
    let unstated = |file: &[u8]| {
        let start = |blocks: &mut Blocks| {
            let mut header = Header::read(&blocks[0].1).unwrap();
            header.total = 0;
            blocks[0].1 = header.write();
        };
        edited(file, start, |_, _| {})
    };
    let last = other(&|f| *f = f.clone().length(4 * UNIT_SIZE + 100));
    let last = unstated(&last);
    refused_with(
        &dir,
        &last,
        "unit 4 has 700 samples in a.opy and 100 in b.opy",
    );
    for (length, longer, shorter) in [(5, "b.opy", "a.opy"), (3, "a.opy", "b.opy")] {
        let whole = |language| film(language, 4, 2).length(4 * UNIT_SIZE).stream();
        write(dir.join("a.opy"), unstated(&whole("fr"))).unwrap();
        let file = unstated(&other(&|f| *f = f.clone().length(length * UNIT_SIZE)));
        let reason = format!("{longer} is longer than {shorter}: all files must have the same");
        refused_with(&dir, &file, &reason);
    }
}

#[test]
fn another_common_part() {
    let dir = folder("common_part");
    write(dir.join("a.opy"), film("fr", 4, 2).stream()).unwrap();
    let refused = |change: &dyn Fn(&mut Film), reasons: &[&str]| {
        let mut second = film("en", 4, 2);
        change(&mut second);
        let second = second.stream();
        reasons
            .iter()
            .for_each(|reason| refused_with(&dir, &second, reason));
    };
    // One sample of 10300, by the least that it can differ.
    refused(
        &|f| f.samples[1][7777] += 1,
        &[
            "b.opy does not have the same common part as a.opy:",
            "  element 1 has another sound than element 1 from sample 7777 on (0:00:00.162)\n",
            "--keep-different",
        ],
    );
    refused(
        &|f| {
            f.samples[0][9000] ^= 1;
            f.moves[4].4 = -20;
        },
        &[
            "element 0 has another sound than element 0 from sample 9000 on",
            // The third statement is at sample 3400, in the second unit.
            "element 3 (engine) has another metadata than element 3 (engine) from sample 2400 on",
        ],
    );
    refused(
        &|f| f.programme.elements[2] = common::channel("Tc"),
        &["element 2 has no counterpart of the same kind"],
    );
    // The first file has more.
    let mut more = film("fr", 5, 2);
    more.samples[4] = more.samples[3].clone();
    more.samples[3] = more.samples[2].iter().map(|s| s ^ 1).collect();
    for step in more.moves.iter_mut().filter(|m| m.0 == 4) {
        step.0 = 4;
    }
    write(dir.join("a.opy"), more.stream()).unwrap();
    refused(&|_| {}, &["element 3 of the first file is missing"]);

    // The same elements, for which a listener is not allowed the same gains.
    write(dir.join("a.opy"), film("fr", 4, 2).stream()).unwrap();
    let reason = &["b.opy: the group \"music\" holds elements of the common part, and has not"];
    refused(&|f| f.programme.groups[0].gain_range = [-40, 0], reason);
    refused(&|f| f.programme.groups[0].role = Role::Unstated, reason);
    refused(&|f| drop(f.programme.groups.remove(0)), reason);
}

/// Presentations that play the common part alone are in every file, and once in the
/// result.
#[test]
fn a_presentation_that_all_files_have() {
    let dir = folder("everywhere");
    let with_common = |language: &str, change: &dyn Fn(&mut Film)| {
        let mut film = film(language, 3, 1).fixed();
        let mut common = film.programme.presentations[0].clone();
        common.name = "without voices".into();
        common.language = "zxx".into();
        common.elements = vec![0, 1, 2];
        common.measurements[0].value = -2500;
        film.programme.presentations.push(common);
        change(&mut film);
        write(dir.join(format!("{language}.opy")), film.stream()).unwrap();
    };
    let names = ["fr.opy", "en.opy", "de.opy"];
    with_common("fr", &|_| {});
    // In another order, which says nothing.
    with_common("en", &|film| {
        film.programme.presentations[1].elements = vec![2, 0, 1];
        film.programme.presentations[1].language = "ZXX".into();
    });
    with_common("de", &|film| film.programme.presentations.swap(0, 1));
    let [parts, presentations] = planned(&dir, &names, false).unwrap();
    assert_eq!(
        presentations,
        "[0, 1, 2, 3] [0, 1, 2] [0, 1, 2, 4] [0, 1, 2, 5]"
    );
    assert!(parts.ends_with("4=1.3, 5=2.3"), "{parts}");
    assert_eq!(notes(&dir, &names), [""; 0]);

    // The same signals, measured otherwise.
    with_common("en", &|film| {
        film.programme.presentations[1].measurements[0].value = -2400
    });
    let noted = notes(&dir, &names);
    let note = "en.opy: the measurements of the presentation \"without voices\" are not those of \
                fr.opy, which are kept";
    assert_eq!(noted, [note]);

    // The same name for other elements. Neither can be named on the command line.
    with_common("en", &|film| {
        film.programme.presentations[1].elements = vec![0, 1]
    });
    let said = planned(&dir, &names, false).unwrap_err();
    let what = "two presentations are called \"without voices\", in the language \"zxx\": they do \
                not play the same elements";
    assert!(
        said.starts_with(what) && said.contains("encode one of the files again"),
        "{said}"
    );
    // One of the two can.
    let mut alone = film("en", 3, 1).fixed();
    alone.programme.presentations[0].name = "without voices".into();
    alone.programme.presentations[0].language = "zxx".into();
    write(dir.join("en.opy"), alone.stream()).unwrap();
    let said = planned(&dir, &names, false).unwrap_err();
    assert!(
        said.ends_with("say which is which with --language and --name before a file that has one"),
        "{said}"
    );
}

/// A curve is metadata too.
#[test]
fn another_curve() {
    let dir = folder("curves");
    let [first, second] = ["fr", "en"].map(|language| film(language, 4, 2).stream());
    write(dir.join("a.opy"), with_curves(&first, 2, &[3], 5000)).unwrap();
    write(dir.join("b.opy"), with_curves(&second, 2, &[3], 5000)).unwrap();
    planned(&dir, &["a.opy", "b.opy"], false).unwrap();
    let reason = "element 3 (engine) has another metadata than element 3 (engine) from sample 4800";
    refused_with(&dir, &with_curves(&second, 2, &[3], 5001), reason);
    refused_with(&dir, &second, reason);
}

/// Two channels of a file that hold the same stay two.
#[test]
fn elements_that_are_alike_in_one_file() {
    let dir = folder("alike");
    for language in ["fr", "en"] {
        let mut film = film(language, 4, 1);
        film.settings.cross_prediction = None;
        film.samples[2].fill(0);
        film.samples[0].fill(0);
        film.programme.elements[2] = film.programme.elements[0].clone();
        write(dir.join(format!("{language}.opy")), film.stream()).unwrap();
    }
    let [_, presentations] = planned(&dir, &["fr.opy", "en.opy"], false).unwrap();
    assert_eq!(presentations, "[0, 1, 2, 3, 4] [0, 1, 2, 3, 5]");
}

/// Near-lossless files go together, but not with one whose samples were not rounded.
#[test]
fn one_file_is_rounded() {
    let dir = folder("rounded");
    let films = ["fr", "en"].map(|language| film(language, 4, 2));
    for (film, name) in films.iter().zip(["fr.opy", "en.opy"]) {
        write(dir.join(name), film.stream()).unwrap();
        write(
            dir.join(format!("r_{name}")),
            film.clone().rounded().stream(),
        )
        .unwrap();
    }
    let [_, presentations] = planned(&dir, &["r_fr.opy", "r_en.opy"], false).unwrap();
    assert_eq!(presentations, "[0, 1, 2, 3, 4, 5] [0, 1, 2, 3, 6, 7]");
    for (files, one, other) in [
        (["fr.opy", "r_en.opy"], "r_en.opy", "fr.opy"),
        (["r_fr.opy", "en.opy"], "r_fr.opy", "en.opy"),
    ] {
        let said = planned(&dir, &files, false).unwrap_err();
        assert!(said.contains("has another sound than"), "{said}");
        let why = format!(
            "\n{one} is near-lossless: its samples were rounded, and those of {other} were not. \
             Encode both"
        );
        assert!(said.contains(&why), "{said}");
    }

    // That is not the reason if both are rounded, or neither.
    let mut other = films[1].clone();
    other.samples[1][5000] ^= 1 << 12;
    for (first, second) in [("fr.opy", other.clone()), ("r_fr.opy", other.rounded())] {
        write(dir.join("other.opy"), second.stream()).unwrap();
        let said = planned(&dir, &[first, "other.opy"], false).unwrap_err();
        assert!(said.contains("has another sound than"), "{said}");
        assert!(!said.contains("near-lossless"), "{said}");
    }
}

/// The default place of an object is not the same in every system (7.1).
#[test]
fn a_still_object_in_another_system() {
    let dir = folder("systems");
    let still = |language: &str| {
        let mut film = film(language, 4, 2);
        film.moves.clear();
        film.stream()
    };
    let polar = |blocks: &mut Blocks| {
        let head = Head::parse(&blocks[0].1).unwrap();
        let block = blocks.iter_mut().find(|b| b.0 == PROGRAMME).unwrap();
        let mut programme = Programme::parse(&block.1, &head).unwrap();
        programme.grids[0].system = System::Polar;
        let changed = payload(&programme, "a test", true);
        drop(programme);
        block.1 = changed;
    };
    write(dir.join("a.opy"), still("fr")).unwrap();
    write(dir.join("b.opy"), still("en")).unwrap();
    planned(&dir, &["a.opy", "b.opy"], false).unwrap();
    let file = edited(&still("en"), polar, |_, _| {});
    let reason = "element 3 (engine) has another metadata than element 3 (engine) from sample 0";
    refused_with(&dir, &file, reason);
}

/// Of several that hold the same, the one in the same groups is taken.
#[test]
fn groups_choose_between_elements_that_are_alike() {
    let dir = folder("choice");
    let make = |name: &str, change: &dyn Fn(&mut Film)| {
        let mut film = film(&name[..2], 4, 1);
        film.settings.cross_prediction = None;
        change(&mut film);
        write(dir.join(name), film.stream()).unwrap();
    };
    let group = |name: &str, elements: &[u8]| Group {
        role: Role::MusicAndEffects,
        language: String::new(),
        name: name.into(),
        gain_range: [-8, 8 + elements.len() as i64],
        elements: elements.into(),
    };
    // The names of groups may be in the language of the film.
    make("fr.opy", &|_| {});
    make("en.opy", &|f| {
        f.programme.groups[0].name = "another name".into()
    });
    let [_, presentations] = planned(&dir, &["fr.opy", "en.opy"], false).unwrap();
    assert_eq!(presentations, "[0, 1, 2, 3, 4] [0, 1, 2, 3, 5]");

    // Two silent channels, each in a group of its own, in another order.
    let silent = |film: &mut Film, groups: [&[u8]; 2]| {
        film.samples[0].fill(0);
        film.samples[2].fill(0);
        film.programme.elements[2] = film.programme.elements[0].clone();
        film.programme.groups[0] = group("one", groups[0]);
        film.programme.groups.push(group("two", groups[1]));
    };
    make("fr.opy", &|f| silent(f, [&[0], &[1, 2]]));
    make("en.opy", &|f| silent(f, [&[2], &[1, 0]]));
    let [_, presentations] = planned(&dir, &["fr.opy", "en.opy"], false).unwrap();
    assert_eq!(presentations, "[0, 1, 2, 3, 4] [2, 1, 0, 3, 5]");

    // Groups that share an element: what is not shared of one is not of the other.
    let overlapping = |film: &mut Film| {
        film.programme.groups[0] = group("one", &[0, 1]);
        film.programme.groups.push(group("two", &[1, 2]));
    };
    make("fr.opy", &|f| overlapping(f));
    make("en.opy", &|f| {
        overlapping(f);
        f.samples[2][99] ^= 1;
    });
    let [_, presentations] = planned(&dir, &["fr.opy", "en.opy"], true).unwrap();
    assert_eq!(presentations, "[0, 1, 2, 3, 4] [5, 6, 7, 3, 8]");
}

/// Units as long as a header may state do not take all the memory.
#[test]
fn threads_follow_the_memory() {
    let dir = folder("threads");
    let start = |unit_size: usize| {
        let mut film = film("fr", 60, 2).length(100);
        film.settings.unit_size = Some(unit_size);
        film.settings.cross_prediction = None;
        film.settings.level = Some(0);
        write(dir.join("a.opy"), film.stream()).unwrap();
        input::open(&dir.join("a.opy")).unwrap().0
    };
    assert_eq!(bounded(16, &[start(48_000), start(48_000)]), 16);
    // 238 MB for each file and thread.
    assert_eq!(bounded(16, &[start(960_000), start(960_000)]), 2);
    assert_eq!(bounded(1, &[start(960_000), start(960_000)]), 1);
}

/// The result rests on what the presentations of the inputs claim.
#[test]
fn a_presentation_beyond_its_level() {
    let dir = folder("claims");
    let refused = |change: &dyn Fn(&mut Film), reason: &str| {
        let file = |language: &str| {
            let mut film = film(language, 4, 8);
            film.settings.level = Some(0);
            change(&mut film);
            film.stream()
        };
        write(dir.join("a.opy"), file("fr")).unwrap();
        write(dir.join("b.opy"), file("en")).unwrap();
        planned(&dir, &["a.opy", "b.opy"], false).unwrap();
        let reason = format!("presentation 1 claims level 1, and goes beyond it: {reason}");
        refused_with(&dir, &claiming(&file("en"), 1), &reason);
    };
    refused(&|film| film.sample_rate = 96_000, "sample rate");
    let short = |film: &mut Film| {
        *film = film.clone().length(40_000);
        film.settings.unit_size = Some(1600);
    };
    refused(&short, "units per second");
    let busy = |film: &mut Film| {
        film.moves = (0..300)
            .map(|i| (3, i * 4, 0, [i as i32 % 31, 20, 3], -1))
            .collect();
    };
    refused(&busy, "motion events per second");
    #[cfg(feature = "cross-prediction")]
    {
        use opy_encoder::encoder::{CrossSettings, Groups};
        let related = |film: &mut Film| {
            let groups = [vec![0; 4], vec![1; 8]].concat();
            // Longer blocks are worth more references.
            film.settings.block_size = Some(UNIT_SIZE);
            film.settings.cross_prediction = Some(CrossSettings {
                groups: Groups::Given(groups),
                references: 8,
            });
        };
        refused(&related, "references of an element");
    }
}

#[test]
fn too_many_elements() {
    let dir = folder("too_many");
    for language in ["fr", "en"] {
        let mut film = film(language, 4, 126).length(700);
        film.programme.sources.clear();
        film.data.clear();
        film.settings.cross_prediction = None;
        write(dir.join(format!("{language}.opy")), film.stream()).unwrap();
    }
    let said = planned(&dir, &["fr.opy", "en.opy"], false).unwrap_err();
    assert_eq!(said, "the format holds 255 elements at most");
}
