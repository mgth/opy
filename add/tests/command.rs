// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright 2026 The OPY format authors

//! The command line: what it refuses, and that it then leaves no file behind.

mod common;
#[path = "common/heard.rs"]
mod heard;
#[path = "common/run.rs"]
mod run;

use std::fs::{read, read_dir, write};
use std::path::Path;

use common::{edited, film, folder, noise, with_curves, without_length, Blocks};
use heard::versions;
use opy_decoder::{Decoder, Limits};
use opy_encoder::block::{put_uv, AUDIO, CURVES, MOTION, UNIT};
use run::run;

/// Refused, for this reason, with nothing written.
fn refused(dir: &Path, arguments: &[&str], reason: &str) {
    let before = read_dir(dir).unwrap().count();
    let said = run(dir, &[&["-o", "out.opy"], arguments].concat()).unwrap_err();
    assert!(said.contains(reason), "{reason}: {said}");
    assert_eq!(read_dir(dir).unwrap().count(), before, "{reason}");
}

/// Whatever byte is wrong, the result is right or there is none.
#[test]
fn damaged_files() {
    let dir = folder("damaged");
    let [first, second] = ["fr", "en"].map(|language| film(language, 3, 1).length(3000));
    write(dir.join("a.opy"), first.stream()).unwrap();
    let expected = [&first, &second].map(|f| versions(&f.stream())).concat();
    for (file, name) in [(second.stream(), "b.opy"), (second.track(), "b.mka")] {
        let mut passed = 0;
        // The starts of the file and of the units, then places everywhere.
        let places = (0..file.len()).filter(|p| *p < 60 || p % (file.len() / 60) == 0);
        let places: Vec<usize> = places.collect();
        for &place in &places {
            let mut damaged = file.clone();
            damaged[place] ^= 1 << (place % 8);
            write(dir.join(name), &damaged).unwrap();
            let _ = std::fs::remove_file(dir.join("out.opy"));
            match run(&dir, &["-o", "out.opy", "a.opy", name]) {
                Ok(_) => {
                    let found = versions(&read(dir.join("out.opy")).unwrap());
                    assert!(found == expected, "{name}: byte {place}");
                    passed += 1;
                }
                Err(said) => {
                    assert!(
                        !said.contains("panicked") && !said.contains("bug"),
                        "{said}"
                    );
                    assert_eq!(
                        read_dir(&dir).unwrap().count(),
                        2 + usize::from(name == "b.mka")
                    );
                }
            }
        }
        // Only a container has bytes that do not matter.
        assert!(name == "b.mka" || passed == 0, "{passed}");
        assert!(passed < places.len() / 2);
        // The last of the damaged ones may have been taken.
        let _ = std::fs::remove_file(dir.join("out.opy"));
        for length in [3, 40, 400, file.len() / 2, file.len() - 1] {
            write(dir.join(name), &file[..length]).unwrap();
            let said = run(&dir, &["-o", "out.opy", "a.opy", name]).unwrap_err();
            assert!(said.contains(&format!("{name}: ")), "{length}: {said}");
            assert!(!dir.join("out.opy").exists());
        }
    }
}

#[test]
fn wrong_command_lines() {
    let dir = folder("command");
    for language in ["fr", "en"] {
        write(
            dir.join(format!("{language}.opy")),
            film(language, 3, 1).stream(),
        )
        .unwrap();
    }
    refused(&dir, &["fr.opy"], "give two files or more");
    refused(
        &dir,
        &["fr.opy", "en.opy", "--name", "English"],
        "come before the file",
    );
    refused(
        &dir,
        &["fr.opy", "en.opy", "--first", "3"],
        "--first 3: there are 2 presentations",
    );
    refused(
        &dir,
        &["fr.opy", "en.opy", "--first", "0"],
        "0 is not a number from 1",
    );
    refused(&dir, &["fr.opy", "--language", "en_US", "en.opy"], "en_US");
    refused(
        &dir,
        &["fr.opy", "en.opy", "--faster"],
        "unknown option --faster",
    );
    refused(&dir, &["fr.opy", "missing.opy"], "missing.opy: ");
    assert!(run(&dir, &["fr.opy", "en.opy"])
        .unwrap_err()
        .contains("no output file"));
    assert!(run(&dir, &["--help"])
        .unwrap()
        .starts_with("Usage: opy-add"));
    // The same film twice.
    refused(
        &dir,
        &["fr.opy", "fr.opy"],
        "two presentations are called \"version fr\"",
    );
}

/// What the first pass refuses in a unit.
#[test]
fn units_that_cannot_be_carried_over() {
    let dir = folder("units");
    let [first, file] = ["fr", "en"].map(|l| with_curves(&film(l, 4, 2).stream(), 1, &[3], 500));
    write(dir.join("a.opy"), first).unwrap();
    let refused_unit = |change: &dyn Fn(&mut Blocks), reason: &str| {
        let unit = |index: u64, blocks: &mut Blocks| {
            if index == 1 {
                change(blocks);
            }
        };
        write(dir.join("b.opy"), edited(&file, |_| {}, unit)).unwrap();
        refused(
            &dir,
            &["a.opy", "b.opy"],
            &format!("b.opy: unit 1: {reason}"),
        );
    };
    // Fields of a later version.
    for kind in [MOTION, CURVES] {
        let longer = |blocks: &mut Blocks| {
            let block = blocks.iter_mut().find(|b| b.0 == kind).unwrap();
            block.1.push(1);
        };
        refused_unit(
            &longer,
            "its metadata have fields that this program does not know",
        );
    }
    // The sound of a voice, under the right checks: most noise is some sound, but not all.
    let head = opy_decoder::Reader::open(&file).unwrap().head().clone();
    let spoiled = |seed: u32| {
        let noise = noise(seed, 40, 1 << 20);
        let noise: Vec<u8> = noise.into_iter().map(|s| s as u8).collect();
        move |blocks: &mut Blocks| {
            let voice = blocks.iter_mut().find(|b| b.0 == AUDIO && b.1[0] == 4);
            voice.unwrap().1 = [&[4], &noise[..]].concat();
        }
    };
    let unreadable = |seed: &u32| {
        let change = spoiled(*seed);
        let unit = |index: u64, blocks: &mut Blocks| {
            if index == 1 {
                change(blocks);
            }
        };
        let file = edited(&file, |_| {}, unit);
        let mut reader = opy_decoder::Reader::open(&file).unwrap();
        reader.seek(1).unwrap();
        let unit = reader.next_unit().unwrap().unwrap();
        let mut decoder = Decoder::new(&head, &Limits::default()).unwrap();
        decoder.decode(&unit).is_err()
    };
    let seed = (0..1000).find(unreadable).unwrap();
    refused_unit(&spoiled(seed), "invalid coded audio in element 4");
}

/// A Matroska file with something else in it, such as tags, is not replaced by its sound
/// alone.
#[test]
fn a_file_with_more_than_the_sound() {
    let dir = folder("more");
    let mut file = film("fr", 4, 2).track();
    // Tags, at the end of the Segment, whose size is on eight bytes.
    let size = 4 + file
        .windows(4)
        .position(|w| w == [0x18, 0x53, 0x80, 0x67])
        .unwrap();
    let tags = [0x12, 0x54, 0xC3, 0x67, 0x80];
    let field: [u8; 8] = file[size..][..8].try_into().unwrap();
    assert_eq!(field[0], 1);
    let longer = u64::from_be_bytes(field) + tags.len() as u64;
    file[size..][..8].copy_from_slice(&longer.to_be_bytes());
    file.extend(tags);
    write(dir.join("film.mka"), &file).unwrap();
    write(dir.join("en.opy"), film("en", 4, 2).stream()).unwrap();
    let more = "film.mka also holds other tracks, chapters, tags or attachments, which";
    let add = ["--force", "-o", "./film.mka", "film.mka", "en.opy"];
    let said = run(&dir, &add).unwrap_err();
    assert!(said.contains(&format!("{more} would be lost")), "{said}");
    assert!(read(dir.join("film.mka")).unwrap() == file);
    assert_eq!(read_dir(&dir).unwrap().count(), 2);
    let said = run(&dir, &["-o", "out.mka", "film.mka", "en.opy"]).unwrap();
    assert!(
        said.contains(&format!("{more} are not in the result")),
        "{said}"
    );
}

/// The result states a length: it must not hide that nobody knew it.
#[test]
fn inputs_that_do_not_state_their_length() {
    let dir = folder("unstated");
    let known = ["fr", "en"].map(|language| film(language, 3, 1).stream());
    let unknown = known
        .each_ref()
        .map(|file| edited(file, without_length, |_, _| {}));
    let note = "no input states its length";
    for (first, second, noted) in [
        (&known[0], &known[1], false),
        (&known[0], &unknown[1], false),
        (&unknown[0], &known[1], false),
        (&unknown[0], &unknown[1], true),
    ] {
        write(dir.join("a.opy"), first).unwrap();
        write(dir.join("b.opy"), second).unwrap();
        let said = run(&dir, &["--force", "-o", "out.opy", "a.opy", "b.opy"]).unwrap();
        assert_eq!(said.contains(note), noted, "{said}");
        let result = read(dir.join("out.opy")).unwrap();
        assert_eq!(
            opy_decoder::Reader::open(&result).unwrap().head().total,
            10300
        );
    }
    // One that states it is enough: the other has to be as long.
    let blocks = common::blocks(opy_encoder::block::Reader::new(&unknown[1][4..]));
    let mut last = vec![];
    // With its type, its length and its check.
    put_uv(&mut last, UNIT);
    put_uv(&mut last, blocks.last().unwrap().1.len() as u64);
    let last = last.len() + blocks.last().unwrap().1.len() + 4;
    write(dir.join("a.opy"), &known[0]).unwrap();
    write(dir.join("b.opy"), &unknown[1][..unknown[1].len() - last]).unwrap();
    std::fs::remove_file(dir.join("out.opy")).unwrap();
    refused(&dir, &["a.opy", "b.opy"], "a.opy is longer than b.opy");
}

/// A file is replaced only if the user says so, and only by a whole one.
#[test]
fn an_output_that_exists() {
    let dir = folder("exists");
    let files = ["fr", "en"].map(|language| film(language, 3, 1).stream());
    write(dir.join("film.opy"), &files[0]).unwrap();
    write(dir.join("en.opy"), &files[1]).unwrap();
    let add = ["-o", "film.opy", "film.opy", "en.opy"];
    let said = run(&dir, &add).unwrap_err();
    assert!(
        said.contains("film.opy") && said.contains("--force"),
        "{said}"
    );
    assert!(read(dir.join("film.opy")).unwrap() == files[0]);
    // Refused after the work began.
    write(dir.join("bad.opy"), &files[1][..files[1].len() - 1]).unwrap();
    run(&dir, &["--force", "-o", "film.opy", "film.opy", "bad.opy"]).unwrap_err();
    assert!(read(dir.join("film.opy")).unwrap() == files[0]);
    // The output may be an input.
    run(&dir, &[&["--force"], &add[..]].concat()).unwrap();
    let expected = files.map(|f| versions(&f)).concat();
    assert!(versions(&read(dir.join("film.opy")).unwrap()) == expected);
    assert_eq!(read_dir(&dir).unwrap().count(), 3);
}
