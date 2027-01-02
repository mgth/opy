// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright 2026 The OPY format authors

//! Every presentation of the result is what it was in its own file: the sound, the
//! metadata, the groups, the measurements and the source data.

mod common;
#[path = "common/heard.rs"]
mod heard;
#[path = "common/run.rs"]
mod run;

use std::fs::{read, write};

use common::{channel, edited, film, folder, noise, with_curves, Film};
use heard::{stream_of, versions};
use run::run;

use opy_decoder::Reader;
use opy_encoder::block::{put_str, put_sv, put_uv, PROGRAMME, SOURCE};
use opy_encoder::encoder::Profile;
use opy_encoder::programme::{Measure, Measurement, Role};

/// Elements, coding groups and level of a file.
fn head(file: &[u8]) -> (usize, usize, u8) {
    let file = stream_of(file);
    let reader = Reader::open(&file).unwrap();
    let head = reader.head();
    let mut groups = head.coding_groups.clone();
    groups.sort_unstable();
    groups.dedup();
    (head.elements(), groups.len(), head.level)
}

/// Source data before the first unit, of a source.
fn with_source_data(file: &[u8], source: u64, bytes: &[u8]) -> Vec<u8> {
    let mut data = vec![];
    put_uv(&mut data, source);
    put_str(&mut data, "whole");
    put_uv(&mut data, 0);
    data.extend(bytes);
    let add = |blocks: &mut common::Blocks| blocks.push((SOURCE, data.clone()));
    edited(file, add, |_, _| {})
}

#[test]
fn three_languages_in_one_file() {
    let dir = folder("three_languages");
    let make = |language: &str| {
        // The engine has the same curve in every file, and the narrator one of its own.
        let mut file = film(language, 5, 3).stream();
        file = with_curves(&file, 2, &[4], 5000);
        if language == "en" {
            file = with_curves(&file, 0, &[7], 400);
        }
        file = with_source_data(&file, 0, b"the same");
        with_source_data(&file, 1, language.as_bytes())
    };
    let files = ["fr", "en", "de"].map(make);
    let mut expected = vec![];
    for (file, name) in files.iter().zip(["fr.opy", "en.opy", "de.opy"]) {
        expected.extend(versions(file));
        write(dir.join(name), file).unwrap();
    }
    assert!(expected.iter().all(|v| v.elements[4].curves.len() == 1));
    assert_eq!(expected[1].elements[7].curves.len(), 1);
    assert!(expected.iter().all(|v| v.sources[0].4.len() == 7));

    let two = run(&dir, &["-o", "two.opy", "fr.opy", "en.opy"]).unwrap();
    assert!(two.contains("stored once: 5\n"), "{two}");
    assert!(!two.contains("coded again"), "{two}");
    let file = read(dir.join("two.opy")).unwrap();
    assert!(versions(&file) == expected[..2]);
    assert_eq!(head(&file).0, 5 + 2 * 3);

    // One more, to the file with two or all at once: the same bytes.
    run(&dir, &["-o", "added.opy", "two.opy", "de.opy"]).unwrap();
    let said = run(&dir, &["-o", "all.opy", "fr.opy", "en.opy", "de.opy"]).unwrap();
    for language in ["fr", "en", "de"] {
        let line = format!("\"version {language}\", language {language}, 8 elements");
        assert!(said.contains(&line), "{said}");
    }
    let file = read(dir.join("all.opy")).unwrap();
    assert!(versions(&file) == expected);
    assert_eq!(head(&file).0, 5 + 3 * 3);
    assert!(Reader::open(&file).unwrap().head().largest_unit > 0);
    assert!(file == read(dir.join("added.opy")).unwrap());

    // The common part once, with its source data.
    let reader = Reader::open(&file).unwrap();
    let programme = reader.programme().unwrap().unwrap();
    assert_eq!(programme.sources.len(), 1 + 3);
    assert_eq!(programme.groups.len(), 1 + 3);
    let sizes = files.map(|f| f.len());
    assert!(
        file.len() < sizes[0] + 2 * sizes[1] * 2 / 3,
        "{sizes:?} {}",
        file.len()
    );
}

/// The encoder rounds the common part in the same way for every language, and the result
/// says that it did.
#[test]
fn near_lossless_files() {
    let dir = folder("near_lossless");
    let mut expected = vec![];
    for language in ["fr", "en", "de"] {
        let exact = film(language, 5, 2);
        let rounded = exact.clone().rounded();
        assert!(exact
            .samples
            .iter()
            .zip(&rounded.samples)
            .all(|(a, b)| a != b));
        let file = rounded.stream();
        expected.extend(versions(&file));
        write(dir.join(format!("{language}.opy")), file).unwrap();
    }
    run(&dir, &["-o", "two.opy", "fr.opy", "en.opy"]).unwrap();
    let said = run(&dir, &["-o", "all.opy", "two.opy", "de.opy"]).unwrap();
    assert!(said.contains("stored once: 5\n"), "{said}");
    let file = read(dir.join("all.opy")).unwrap();
    assert!(versions(&file) == expected);
    let reader = Reader::open(&file).unwrap();
    let sources = reader.programme().unwrap().unwrap().sources;
    assert_eq!(sources.len(), 1 + 3);
    assert!(sources.iter().all(|s| s.rounded));
}

/// The same data from rounded samples are not the same source.
#[test]
fn a_source_is_rounded_in_one_file() {
    let dir = folder("one_rounded");
    // Silence is the same, rounded or not.
    let make = |language: &str| {
        let mut film = film(language, 4, 1);
        film.samples[..4].iter_mut().for_each(|s| s.fill(0));
        film
    };
    let files = [make("fr").stream(), make("en").rounded().stream()];
    write(dir.join("a.opy"), &files[0]).unwrap();
    write(dir.join("b.opy"), &files[1]).unwrap();
    let said = run(&dir, &["-o", "out.opy", "a.opy", "b.opy"]).unwrap();
    assert!(said.contains("both are kept"), "{said}");
    let file = read(dir.join("out.opy")).unwrap();
    let reader = Reader::open(&file).unwrap();
    let sources = reader.programme().unwrap().unwrap().sources;
    let rounded = sources.iter().map(|s| s.rounded).collect::<Vec<_>>();
    assert_eq!(rounded, [false, false, true, true]);
}

#[test]
fn matroska_files_too() {
    let dir = folder("matroska");
    let films = ["fr", "en"].map(|language| film(language, 4, 2));
    write(dir.join("fr.mka"), films[0].track()).unwrap();
    write(dir.join("fr.opy"), films[0].stream()).unwrap();
    write(dir.join("en.mka"), films[1].track()).unwrap();
    run(&dir, &["-o", "out.mka", "fr.mka", "en.mka"]).unwrap();
    run(&dir, &["-o", "out.opy", "fr.opy", "en.mka"]).unwrap();
    let [track, stream] = ["out.mka", "out.opy"].map(|name| read(dir.join(name)).unwrap());
    assert!(stream_of(&track) == stream);
    assert!(versions(&stream) == films.each_ref().map(|f| versions(&f.stream())).concat());
    // Several languages, and the picture clock of the inputs.
    let [mut out, mut input] = ["out.mka", "fr.mka"].map(|name| {
        let file = std::fs::File::open(dir.join(name)).unwrap();
        opy_matroska::Reader::open(std::io::BufReader::new(file)).unwrap()
    });
    while let Some(block) = input.next_block().unwrap() {
        assert_eq!(out.next_block().unwrap().unwrap().time, block.time);
    }
    assert!(track.windows(3).any(|w| w == b"mul"));
}

/// The digests of the units of a file, where there are some (5.8). They are right: the
/// reference decoder compares.
fn digests(file: &[u8]) -> Vec<bool> {
    let file = stream_of(file);
    let mut reader = Reader::open(&file).unwrap();
    let head = reader.head().clone();
    let mut decoder = opy_decoder::Decoder::new(&head, &opy_decoder::Limits::default()).unwrap();
    let mut found = vec![];
    while let Some(unit) = reader.next_unit().unwrap() {
        decoder.decode(&unit).unwrap();
        found.push(unit.digest(&head).unwrap().is_some());
    }
    found
}

/// Sound that is copied keeps its values, and sound that is coded again has new ones.
/// Where one file has none, neither has the result.
#[test]
fn digests_follow_the_sound() {
    let dir = folder("digests");
    let plain = film("en", 5, 3).stream();
    let mut other = film("fr", 5, 3);
    write(dir.join("en.opy"), &plain).unwrap();
    write(dir.join("fr.opy"), other.stream()).unwrap();
    other.settings.profile = Profile::Full;
    write(dir.join("full.opy"), other.stream()).unwrap();
    let without = edited(
        &plain,
        |_| {},
        |index, blocks| {
            if index == 1 {
                blocks.retain(|block| block.0 != opy_encoder::block::DIGEST);
            }
        },
    );
    write(dir.join("without.opy"), without).unwrap();
    let all = vec![true; digests(&plain).len()];
    assert!(all.len() > 2);

    let said = run(&dir, &["-o", "copied.opy", "en.opy", "fr.opy"]).unwrap();
    assert!(!said.contains("coded again"), "{said}");
    assert_eq!(digests(&read(dir.join("copied.opy")).unwrap()), all);
    let said = run(&dir, &["-o", "again.opy", "en.opy", "full.opy"]).unwrap();
    assert!(said.contains("coded again"), "{said}");
    assert_eq!(digests(&read(dir.join("again.opy")).unwrap()), all);
    run(&dir, &["-o", "part.opy", "fr.opy", "without.opy"]).unwrap();
    let mut expected = all;
    expected[1] = false;
    assert_eq!(digests(&read(dir.join("part.opy")).unwrap()), expected);

    // All that is taken from this file is coded again, so nothing is missing.
    let without = edited(
        &other.stream(),
        |_| {},
        |_, blocks| blocks.retain(|block| block.0 != opy_encoder::block::DIGEST),
    );
    write(dir.join("full-without.opy"), without).unwrap();
    let said = run(&dir, &["-o", "new.opy", "en.opy", "full-without.opy"]).unwrap();
    assert!(said.contains("coded again"), "{said}");
    assert_eq!(
        digests(&read(dir.join("new.opy")).unwrap()),
        vec![true; expected.len()]
    );
}

#[test]
fn measurements_stay_with_their_presentation() {
    let dir = folder("measurements");
    let files = ["fr", "en"].map(|language| film(language, 4, 2).fixed().stream());
    let expected = files.each_ref().map(|f| versions(f)).concat();
    assert!(expected.iter().all(|v| v.measurements.len() == 2));
    assert_ne!(expected[0].measurements, expected[1].measurements);
    write(dir.join("a.opy"), &files[0]).unwrap();
    write(dir.join("b.opy"), &files[1]).unwrap();
    run(&dir, &["-o", "out.opy", "a.opy", "b.opy"]).unwrap();
    assert!(versions(&read(dir.join("out.opy")).unwrap()) == expected);
}

/// So does the level that each source states, here beside objects.
#[test]
fn stated_levels_stay_with_their_presentation() {
    let dir = folder("stated_levels");
    let mut expected = vec![];
    for (language, name, value) in [("fr", "a.opy", -2700), ("en", "b.opy", -3100)] {
        let mut film = film(language, 4, 2);
        let kind = Measure::Stated;
        film.programme.presentations[0].measurements = vec![Measurement { kind, value }];
        let file = film.stream();
        expected.extend(versions(&file));
        write(dir.join(name), file).unwrap();
    }
    run(&dir, &["-o", "out.opy", "a.opy", "b.opy"]).unwrap();
    let found = versions(&read(dir.join("out.opy")).unwrap());
    let values = found.iter().map(|v| v.measurements[0]);
    assert_eq!(
        values.map(|m| (m.kind, m.value)).collect::<Vec<_>>(),
        [(5, -2700), (5, -3100)]
    );
    assert!(found == expected);
}

/// A file may hold two of them, which the encoder never writes: a reader goes by the
/// first, and only that one is in the result, with what was measured.
#[test]
fn only_the_first_stated_level_is_kept() {
    let dir = folder("stated_twice");
    let of = |kind, value| Measurement { kind, value };
    let mut twice = film("fr", 4, 2).fixed();
    let range = of(Measure::Range, -2700);
    let peak = of(Measure::TruePeak, -100);
    twice.programme.presentations[0].measurements = vec![of(Measure::Stated, -1090), peak, range];
    let mut written = vec![Measure::Range as u8];
    put_sv(&mut written, range.value);
    let file = edited(
        &twice.stream(),
        |blocks| {
            let programme = blocks.iter_mut().find(|b| b.0 == PROGRAMME).unwrap();
            let places = programme.1.windows(written.len()).enumerate();
            let places: Vec<_> = places.filter(|(_, w)| *w == written).collect();
            assert_eq!(places.len(), 1);
            let at = places[0].0;
            programme.1[at] = Measure::Stated as u8;
        },
        |_, _| {},
    );
    let read_back = |file: &[u8]| -> Vec<(u64, i64)> {
        let first = versions(file).swap_remove(0);
        let values = first.measurements.iter();
        values.map(|m| (m.kind, m.value)).collect()
    };
    assert_eq!(read_back(&file), [(5, -1090), (3, -100), (5, -2700)]);
    write(dir.join("a.opy"), file).unwrap();
    write(dir.join("b.opy"), film("en", 4, 2).fixed().stream()).unwrap();
    for files in [["a.opy", "b.opy"], ["b.opy", "a.opy"]] {
        run(&dir, &[&["--force", "-o", "out.opy"][..], &files].concat()).unwrap();
        let out = versions(&read(dir.join("out.opy")).unwrap());
        let mut found: Vec<_> = out.iter().filter(|v| v.measurements[0].kind == 5).collect();
        let found = found.pop().unwrap();
        let values = found.measurements.iter().map(|m| (m.kind, m.value));
        assert_eq!(values.collect::<Vec<_>>(), [(5, -1090), (3, -100)]);
    }
}

/// Each file has its version, and the film without voices: that one is stored once, also
/// when a language comes later.
#[test]
fn the_film_without_voices_is_in_every_file() {
    let dir = folder("without_voices");
    let mut expected = vec![];
    for (language, name) in [("fr", "fr.opy"), ("en", "en.opy"), ("de", "de.opy")] {
        let mut film = film(language, 4, 2);
        let mut common = film.programme.presentations[0].clone();
        common.name = "without voices".into();
        common.language = String::new();
        common.elements.truncate(4);
        film.programme.presentations.push(common);
        let file = film.stream();
        let mut mine = versions(&file);
        if !expected.is_empty() {
            assert!(mine.pop().unwrap() == expected[1]);
        }
        expected.extend(mine);
        write(dir.join(name), file).unwrap();
    }
    run(&dir, &["-o", "two.opy", "fr.opy", "en.opy"]).unwrap();
    assert!(versions(&read(dir.join("two.opy")).unwrap()) == expected[..3]);
    run(&dir, &["-o", "added.opy", "two.opy", "de.opy"]).unwrap();
    run(&dir, &["-o", "all.opy", "fr.opy", "en.opy", "de.opy"]).unwrap();
    let all = read(dir.join("all.opy")).unwrap();
    assert!(versions(&all) == expected);
    assert!(read(dir.join("added.opy")).unwrap() == all);
}

/// Source data of the common part that is not the same is kept for each file, whether it
/// is stated before the first unit or in one.
#[test]
fn source_data_that_differs_is_kept() {
    let dir = folder("source_data");
    let first = film("fr", 4, 2);
    let mut second = film("en", 4, 2);
    let same = second.stream();
    second.data[4].2 = b"another payload".into();
    let inside = second.stream();
    let before = with_source_data(&same, 0, b"for the whole file");
    // No source in the first file is not a source that differs.
    let mut without = first.clone();
    without.programme.sources.clear();
    without.data.clear();
    write(dir.join("a.opy"), without.stream()).unwrap();
    write(dir.join("b.opy"), &same).unwrap();
    let said = run(&dir, &["-o", "out.opy", "a.opy", "b.opy"]).unwrap();
    assert!(!said.contains("source data"), "{said}");

    write(dir.join("a.opy"), first.stream()).unwrap();
    for (file, count) in [(same, 3), (inside, 4), (before, 4)] {
        write(dir.join("b.opy"), &file).unwrap();
        let said = run(&dir, &["--force", "-o", "out.opy", "a.opy", "b.opy"]).unwrap();
        let noted = said.contains("the source data of the common part are not those of the files");
        assert_eq!(noted, count == 4, "{said}");
        let out = read(dir.join("out.opy")).unwrap();
        let reader = Reader::open(&out).unwrap();
        assert_eq!(reader.programme().unwrap().unwrap().sources.len(), count);
        let mut found = versions(&out);
        // Those of the other file name the same elements.
        let mut expected = versions(&first.stream());
        expected.extend(versions(&file));
        for (found, expected) in found.iter_mut().zip(&expected) {
            assert!(expected.sources.iter().all(|s| found.sources.contains(s)));
            found.sources.clone_from(&expected.sources);
        }
        assert!(found == expected);
    }
}

/// The curves are in the order of the elements even if the coding groups are not.
#[cfg(feature = "cross-prediction")]
#[test]
fn coding_groups_in_any_order() {
    let dir = folder("any_order");
    let files = ["fr", "en"].map(|language| {
        let mut film = film(language, 4, 2).grouped(vec![0, 1, 1, 0, 2, 2]);
        film.programme.elements[1].kind = opy_encoder::programme::Kind::Object;
        with_curves(&film.stream(), 2, &[1, 3, 5], 500)
    });
    write(dir.join("a.opy"), &files[0]).unwrap();
    write(dir.join("b.opy"), &files[1]).unwrap();
    let said = run(&dir, &["-o", "out.opy", "a.opy", "b.opy"]).unwrap();
    assert!(!said.contains("again"), "{said}");
    let expected = files.each_ref().map(|f| versions(f)).concat();
    assert!(expected[1].elements[5].curves.len() == 1);
    assert!(versions(&read(dir.join("out.opy")).unwrap()) == expected);
}

/// The voices of each file keep the steps in which their places are counted. The common
/// part does not move, so nothing there depends on them.
#[test]
fn each_language_keeps_its_grid() {
    let dir = folder("grids");
    let films = ["fr", "en"].map(|language| {
        let mut film = film(language, 4, 1);
        film.moves.retain(|m| m.0 == 4);
        if language == "en" {
            film.programme.grid.position = [155, 155, 75];
            film.programme.grid.gain = 4;
        }
        film.stream()
    });
    let expected = films.each_ref().map(|f| versions(f)).concat();
    write(dir.join("a.opy"), &films[0]).unwrap();
    write(dir.join("b.opy"), &films[1]).unwrap();
    run(&dir, &["-o", "out.opy", "a.opy", "b.opy"]).unwrap();
    let file = read(dir.join("out.opy")).unwrap();
    assert!(versions(&file) == expected);
    let reader = Reader::open(&file).unwrap();
    let programme = reader.programme().unwrap().unwrap();
    assert_eq!(programme.grids.len(), 2);
}

/// The user knows the language when the file states another one.
#[test]
fn languages_and_names_are_given() {
    let dir = folder("names");
    let mut wrong = film("de", 4, 2);
    wrong.programme.groups[1].language = "fr".into();
    wrong.programme.presentations[0].language = "fr".into();
    wrong.programme.presentations[0].name = "version fr".into();
    write(dir.join("fr.opy"), film("fr", 4, 2).stream()).unwrap();
    write(dir.join("de.opy"), wrong.stream()).unwrap();

    // Two presentations that nobody could tell apart are refused.
    let refusal = run(&dir, &["-o", "out.opy", "fr.opy", "de.opy"]).unwrap_err();
    assert!(
        refusal.contains("two presentations are called \"version fr\""),
        "{refusal}"
    );

    let given = ["--language", "de", "--name", "Deutsch", "de.opy"];
    let first = ["-o", "out.opy", "fr.opy"];
    run(&dir, &[&first[..], &given, &["--first", "2"]].concat()).unwrap();
    let found = versions(&read(dir.join("out.opy")).unwrap());
    let mut expected = [wrong, film("fr", 4, 2)]
        .map(|f| versions(&f.stream()))
        .concat();
    expected[0].name = "Deutsch".into();
    expected[0].speak("de");
    assert!(found == expected);

    // Not for a file with several: which one would it be?
    let again = ["-o", "more.opy", "--language", "it", "out.opy", "fr.opy"];
    let refusal = run(&dir, &again).unwrap_err();
    assert!(
        refusal.contains("out.opy: it has 2 presentations"),
        "{refusal}"
    );
}

/// Elements are found by what they hold: their names and their places say nothing.
#[test]
fn the_common_part_is_found_by_its_content() {
    let dir = folder("content");
    let first = film("fr", 5, 2);
    let mut second = film("en", 5, 2);
    // Elements 0 and 2 of the second file are 2 and 0 of the first.
    second.samples.swap(0, 2);
    second.programme.elements.swap(0, 2);
    second.programme.elements[1].name = "another name".into();
    second.programme.presentations[0].elements.swap(0, 2);
    second.programme.sources[0].elements.swap(0, 2);
    write(dir.join("a.opy"), first.stream()).unwrap();
    write(dir.join("b.opy"), second.stream()).unwrap();
    let said = run(&dir, &["-o", "out.opy", "a.opy", "b.opy"]).unwrap();
    assert!(said.contains("stored once: 5\n"), "{said}");
    let found = versions(&read(dir.join("out.opy")).unwrap());
    let mut expected = [first, second].map(|f| versions(&f.stream())).concat();
    // The name is that of the first file, whose element it is.
    expected[1].elements[1].name.clear();
    assert!(found == expected);
}

/// What each presentation claims.
fn levels(file: &[u8]) -> Vec<u8> {
    let reader = opy_decoder::Reader::open(file).unwrap();
    let programme = reader.programme().unwrap().unwrap();
    programme.presentations.iter().map(|p| p.level).collect()
}

/// What holds for the whole stream holds for a presentation without any element.
#[test]
fn the_level_of_an_empty_presentation() {
    let dir = folder("empty");
    for (rate, unit_size, length, level) in [
        (48_000, 4800, 9600, 1),
        (96_000, 4800, 9600, 2),
        (48_000, 1600, 40_000, 3),
        (8000, 9600, 9600, 0),
    ] {
        for language in ["fr", "en"] {
            let mut film = film(language, 4, 2).length(length);
            film.sample_rate = rate;
            film.settings.unit_size = Some(unit_size);
            film.settings.level = Some(0);
            if language == "fr" {
                let mut empty = film.programme.presentations[0].clone();
                (empty.name, empty.elements) = ("nothing".into(), vec![]);
                film.programme.presentations.push(empty);
            }
            write(dir.join(format!("{language}.opy")), film.stream()).unwrap();
        }
        run(&dir, &["-o", "out.opy", "fr.opy", "en.opy"]).unwrap();
        let out = read(dir.join("out.opy")).unwrap();
        assert_eq!(levels(&out), [level; 3], "{rate} Hz, units of {unit_size}");
        versions(&out);
        std::fs::remove_file(dir.join("out.opy")).unwrap();
    }
}

#[test]
fn the_level_goes_up_and_the_user_is_told() {
    let dir = folder("level");
    for language in ["fr", "en", "de"] {
        let film = film(language, 4, 10).length(3000);
        write(dir.join(format!("{language}.opy")), film.stream()).unwrap();
    }
    let level = |name: &str| head(&read(dir.join(name)).unwrap());
    assert_eq!((level("fr.opy").0, level("fr.opy").2), (14, 1));
    let said = run(&dir, &["-o", "two.opy", "fr.opy", "en.opy"]).unwrap();
    assert!(
        said.contains("the level goes up from 1 to 2: 24 elements"),
        "{said}"
    );
    assert_eq!((level("two.opy").0, level("two.opy").2), (24, 2));
    let said = run(&dir, &["-o", "three.opy", "two.opy", "de.opy"]).unwrap();
    assert!(
        said.contains("the level goes up from 2 to 3: 34 elements"),
        "{said}"
    );
    assert_eq!((level("three.opy").0, level("three.opy").2), (34, 3));
    // Each version has 14 of them.
    let claimed = |name: &str| levels(&read(dir.join(name)).unwrap());
    assert_eq!(claimed("three.opy"), [1; 3]);
    let expected =
        ["fr", "en", "de"].map(|l| versions(&read(dir.join(format!("{l}.opy"))).unwrap()));
    assert!(versions(&read(dir.join("three.opy")).unwrap()) == expected.concat());

    // A file that claims none.
    let mut none = film("it", 4, 1).length(3000);
    none.settings.level = Some(0);
    write(dir.join("it.opy"), none.stream()).unwrap();
    let said = run(&dir, &["-o", "none.opy", "fr.opy", "it.opy"]).unwrap();
    assert!(
        said.contains("it.opy claims no level, so the result claims none"),
        "{said}"
    );
    assert_eq!(level("none.opy").2, 0);
    // Its only version does.
    assert_eq!(claimed("none.opy"), [1; 2]);

    // Files from before presentations had a level.
    let without = |blocks: &mut common::Blocks| {
        let head = opy_decoder::Head::parse(&blocks[0].1).unwrap();
        let block = blocks
            .iter_mut()
            .find(|b| b.0 == opy_encoder::block::PROGRAMME)
            .unwrap();
        let mut programme = opy_decoder::Programme::parse(&block.1, &head).unwrap();
        programme.presentations.iter_mut().for_each(|p| p.level = 0);
        let payload = opy_add::programme::payload(&programme, "before", false);
        assert!(payload.len() < block.1.len());
        block.1 = payload;
    };
    for name in ["fr", "it"] {
        let file = read(dir.join(format!("{name}.opy"))).unwrap();
        let old = common::edited(&file, without, |_, _| {});
        assert_eq!(levels(&old), [0]);
        write(dir.join(format!("old-{name}.opy")), old).unwrap();
    }
    run(&dir, &["-o", "old.opy", "old-fr.opy", "old-it.opy"]).unwrap();
    // That of HEAD holds for the first one.
    assert_eq!(claimed("old.opy"), [1, 0]);

    // A unit counts whole, and so does the largest one that HEAD states.
    for (language, seed) in [("fr", 100), ("en", 200)] {
        let mut film = film(language, 4, 10).length(48_000);
        film.settings.unit_size = Some(48_000);
        film.settings.cross_prediction = None;
        for (element, samples) in film.samples.iter_mut().enumerate() {
            let seed = if element < 4 { 0 } else { seed } + element as u32;
            *samples = noise(seed, 48_000, 1 << 23);
        }
        write(dir.join(format!("{language}.opy")), film.stream()).unwrap();
        assert_eq!(claimed(&format!("{language}.opy")), [1]);
    }
    run(&dir, &["-o", "loud.opy", "fr.opy", "en.opy"]).unwrap();
    let loud = read(dir.join("loud.opy")).unwrap();
    assert_eq!((head(&loud).0, levels(&loud)), (24, vec![2; 2]));
    versions(&loud);
}

/// Adds a second file to a first one, and gives what the program says.
fn added(name: &str, first: &Film, second: &Film) -> String {
    let dir = folder(name);
    write(dir.join("a.opy"), first.stream()).unwrap();
    write(dir.join("b.opy"), second.stream()).unwrap();
    let said = run(
        &dir,
        &["-o", "out.opy", "a.opy", "--language", "en", "b.opy"],
    )
    .unwrap();
    let mut expected = [first, second].map(|f| versions(&f.stream())).concat();
    expected[1].speak("en");
    assert!(versions(&read(dir.join("out.opy")).unwrap()) == expected);
    said
}

/// What cannot be copied is coded again, without loss, and the user is told.
#[test]
fn sound_is_coded_again_where_it_must() {
    let [first, second] = ["fr", "en"].map(|language| film(language, 4, 2));
    assert!(!added("copied", &first, &second).contains("again"));

    // Voices in the coding groups of the common part.
    #[cfg(feature = "cross-prediction")]
    {
        let mixed = [&first, &second].map(|f| f.clone().grouped(vec![0, 0, 1, 1, 0, 1]));
        let said = added("mixed", &mixed[0], &mixed[1]);
        assert!(
            said.contains("a.opy: elements [0, 1, 2, 3, 4, 5] shared a coding group"),
            "{said}"
        );
        assert!(
            said.contains("b.opy: elements [4, 5] shared a coding group"),
            "{said}"
        );
        // Only in the file that is added: its common part is not needed.
        let said = added("mixed_second", &first, &mixed[1]);
        assert!(!said.contains("a.opy: elements"), "{said}");
    }

    // Other filters.
    let mut other = second.clone();
    other.settings.profile = Profile::Medium;
    let said = added("filters", &first, &other);
    assert!(said.contains("b.opy: coded with other filters"), "{said}");
    let mut other = second.clone();
    other.settings.block_size = Some(600);
    assert!(added("blocks", &first, &other).contains("b.opy: coded with other filters"));

    // One file without prediction between elements: each element stands alone.
    let mut alone = second.clone();
    alone.settings.cross_prediction = None;
    assert!(!added("alone", &first, &alone).contains("again"));
    assert!(!added("alone_first", &alone, &first).contains("again"));
}

/// The cuts between steps are the same for a whole unit. A file whose dialogue has no
/// language chose them for its voices too.
#[test]
fn units_with_steps_elsewhere_are_coded_again() {
    let [first, mut second] = ["fr", "en"].map(|language| film(language, 4, 2));
    second.programme.groups[1].language.clear();
    second.settings.cross_prediction = None;
    // Unused low bits that come and go in the third unit alone.
    let voice = noise(9, second.samples[4].len(), 1 << 8);
    for (t, sample) in second.samples[4].iter_mut().enumerate() {
        let steps = if (4800..7200).contains(&t) {
            [0, 7, 3][(t + 40) / 160 % 3]
        } else {
            0
        };
        *sample = (2 * voice[t] + 1) << steps;
    }
    let said = added("steps", &first, &second);
    assert!(
        said.contains("b.opy: 1 of 5 units have their steps at another place"),
        "{said}"
    );
}

/// CURVES come after a MOTION, even one that says nothing.
#[test]
fn curves_of_elements_without_events() {
    let dir = folder("only_curves");
    let files = ["fr", "en"].map(|language| {
        let mut film = film(language, 4, 2);
        film.moves.clear();
        with_curves(&film.stream(), 1, &[3, 5], 500)
    });
    write(dir.join("a.opy"), &files[0]).unwrap();
    write(dir.join("b.opy"), &files[1]).unwrap();
    run(&dir, &["-o", "out.opy", "a.opy", "b.opy"]).unwrap();
    let expected = files.each_ref().map(|f| versions(f)).concat();
    assert_eq!(expected[0].elements[3].curves.len(), 1);
    assert!(versions(&read(dir.join("out.opy")).unwrap()) == expected);
}

/// A file made with `--keep-different` holds two common parts. Another one goes with that
/// which it has, and nothing is stored a third time.
#[test]
fn the_right_common_part_is_found() {
    let dir = folder("two_parts");
    let write_film = |language: &str, changed: bool| {
        let mut film = film(language, 4, 1);
        film.samples[1][5000] ^= i32::from(changed);
        write(dir.join(format!("{language}.opy")), film.stream()).unwrap();
        versions(&film.stream())
    };
    let expected = [("fr", false), ("en", true), ("de", true)].map(|(l, c)| write_film(l, c));
    run(
        &dir,
        &["-o", "two.opy", "--keep-different", "fr.opy", "en.opy"],
    )
    .unwrap();
    let said = run(
        &dir,
        &["-o", "out.opy", "--keep-different", "two.opy", "de.opy"],
    )
    .unwrap();
    assert!(said.contains("stored once: 4\n"), "{said}");
    let file = read(dir.join("out.opy")).unwrap();
    assert!(versions(&file) == expected.concat());
    assert_eq!(head(&file).0, 4 + 1 + 3 + 1 + 1);
}

/// The user may ask to keep what differs.
#[test]
fn different_common_parts_are_kept_on_request() {
    let dir = folder("different");
    let first = film("fr", 4, 2);
    let mut second = film("en", 4, 2);
    second.samples[1][5000] += 1;
    second.programme.groups.remove(0);
    let mut third = first.clone();
    third.programme.groups.remove(0);
    write(dir.join("a.opy"), third.stream()).unwrap();
    write(dir.join("b.opy"), second.stream()).unwrap();
    let said = run(
        &dir,
        &["-o", "out.opy", "--keep-different", "a.opy", "b.opy"],
    )
    .unwrap();
    assert!(said.contains("stored once: 3\n"), "{said}");
    let file = read(dir.join("out.opy")).unwrap();
    assert!(versions(&file) == [third, second].map(|f| versions(&f.stream())).concat());
    assert_eq!(head(&file).0, 4 + 2 + 1 + 2);
}

/// A dialogue is not shared even if it is the same, such as a song that is not dubbed:
/// its level is then set for one language alone.
#[test]
fn voices_are_never_shared() {
    let dir = folder("voices");
    let first = film("fr", 4, 2);
    let mut second = film("en", 4, 2);
    second.samples[4] = first.samples[4].clone();
    second.programme.elements[4] = channel("C");
    assert_eq!(second.programme.groups[1].role, Role::Dialogue);
    write(dir.join("a.opy"), first.stream()).unwrap();
    write(dir.join("b.opy"), second.stream()).unwrap();
    let said = run(&dir, &["-o", "out.opy", "a.opy", "b.opy"]).unwrap();
    assert!(said.contains("stored once: 4\n"), "{said}");
}
