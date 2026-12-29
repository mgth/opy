// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright 2026 The OPY format authors

//! Which files can be read, and what is said of the others.

mod common;

use std::fs::write;
use std::path::Path;

use common::{edited, film, folder, without_length, Blocks, UNIT_SIZE};
use opy_add::input;
use opy_encoder::block::{put_block, HEAD, PROGRAMME};
use opy_encoder::encoder::{encode, Settings};
use opy_encoder::source::MemorySource;
use opy_matroska::{Track, Writer};

/// Refused, for this reason.
fn refused(dir: &Path, file: &[u8], reason: &str) {
    write(dir.join("b.opy"), file).unwrap();
    let said = read(&dir.join("b.opy"))
        .map(|units| units.len())
        .unwrap_err();
    assert!(said.contains(reason), "{reason}: {said}");
}

/// Reads a file twice, and gives the first sample and the bytes of each unit.
fn read(path: &Path) -> Result<Vec<(u64, Vec<u8>)>, String> {
    let (start, mut units) = input::open(path)?;
    let mut passes = vec![];
    for _ in 0..2 {
        let mut found = vec![];
        while let Some(packet) = units.next(&start)? {
            let unit = input::unit(&packet, &start)?;
            assert_eq!((unit.index, unit.count), (packet.index, packet.count));
            found.push((packet.start, packet.block));
        }
        units.rewind(&start)?;
        passes.push(found);
    }
    let last = passes.pop().unwrap();
    assert!(passes[0] == last);
    Ok(last)
}

#[test]
fn a_track_holds_the_units_of_the_stream() {
    let dir = folder("tracks");
    let film = film("fr", 4, 2);
    write(dir.join("a.opy"), film.stream()).unwrap();
    write(dir.join("a.mka"), film.track()).unwrap();
    let units = read(&dir.join("a.opy")).unwrap();
    assert!(units == read(&dir.join("a.mka")).unwrap());
    let starts: Vec<u64> = units.iter().map(|u| u.0).collect();
    assert_eq!(starts, [0, 2400, 4800, 7200, 9600]);

    // A header that does not state the length: the end is where the file stops.
    write(
        dir.join("b.opy"),
        edited(&film.stream(), without_length, |_, _| {}),
    )
    .unwrap();
    assert_eq!(read(&dir.join("b.opy")).unwrap().len(), 5);
}

/// Other encoders may write the same header in other ways.
#[test]
fn headers_of_other_encoders() {
    let dir = folder("headers");
    let film = film("fr", 4, 2);
    let without_level = |blocks: &mut Blocks| {
        assert_eq!(blocks[0].1.pop(), Some(1));
    };
    // The same value, longer.
    let zero_group = |blocks: &mut Blocks| {
        *blocks[0].1.last_mut().unwrap() |= 0x80;
        blocks[0].1.push(0);
    };
    let path = dir.join("a.opy");
    write(&path, edited(&film.stream(), without_level, |_, _| {})).unwrap();
    assert_eq!(read(&path).unwrap().len(), 5);
    assert_eq!(input::open(&path).unwrap().0.header.level, 0);
    write(&path, edited(&film.stream(), zero_group, |_, _| {})).unwrap();
    assert_eq!(read(&path).unwrap().len(), 5);
    assert_eq!(input::open(&path).unwrap().0.header.level, 1);
}

/// The payload that is written says all that was read.
#[test]
fn the_programme_is_written_as_it_was() {
    let dir = folder("programme");
    let mut half = film("fr", 4, 2);
    half.programme.sources[1].rounded = true;
    for (film, flags) in [
        (film("fr", 4, 2), [(true, false), (false, false)]),
        (film("fr", 4, 2).rounded(), [(true, true), (false, true)]),
        (half, [(true, false), (false, true)]),
    ] {
        let file = film.stream();
        write(dir.join("a.opy"), &file).unwrap();
        let start = input::open(&dir.join("a.opy")).unwrap().0;
        let programme = start.programme();
        let read = programme.sources.iter().map(|s| (s.lossy, s.rounded));
        assert_eq!(read.collect::<Vec<_>>(), flags);
        let blocks = common::blocks(opy_encoder::block::Reader::new(&file[4..]));
        let payload = opy_add::programme::payload(&programme, programme.tool, true);
        assert!(blocks.contains(&(PROGRAMME, payload)));
    }
}

/// A track with these Blocks, and the samples that each is said to last. `start` is
/// that of the programme.
fn track(stream_start: &[u8], start: i64, blocks: &[(&[u8], u64)]) -> Vec<u8> {
    let track = Track {
        codec_private: stream_start,
        sample_rate: 48_000,
        bit_depth: 24,
        unit_size: UNIT_SIZE as u64,
        level: 1,
        start,
        language: "fr",
        application: "a test",
    };
    let mut writer = Writer::new(std::io::Cursor::new(vec![]), &track).unwrap();
    for (block, samples) in blocks {
        writer.write_unit(block, *samples).unwrap();
    }
    writer.finish().unwrap().into_inner()
}

/// The bytes before the first unit, then each unit with its samples.
fn units(stream: &[u8]) -> (&[u8], Vec<(&[u8], u64)>) {
    let places = unit_places(stream);
    let units = places.iter().enumerate().map(|(i, &place)| {
        let end = places.get(i + 1).map_or(stream.len(), |&next| next);
        let samples = if i == 4 { 700 } else { UNIT_SIZE as u64 };
        (&stream[place..end], samples)
    });
    (&stream[..places[0]], units.collect())
}

/// The times of a track must be those that its units give.
#[test]
fn a_track_that_was_moved() {
    let dir = folder("moved");
    let film = film("fr", 4, 2);
    let stream = film.stream();
    let (start, units) = units(&stream);
    // In samples; the tolerance is of 2 ms.
    for (moved, taken) in [(0, true), (90, true), (4800, false)] {
        let file = track(start, film.programme.start + moved, &units);
        if taken {
            write(dir.join("a.mka"), file).unwrap();
            assert_eq!(read(&dir.join("a.mka")).unwrap().len(), 5);
        } else {
            refused(
                &dir,
                &file,
                "the track was moved, cut or joined: a unit is at 0.110 s",
            );
        }
    }
}

/// Only the end of the track is the end: a Block without a unit, or with more than one,
/// is refused wherever it is, whether the header states the length or not.
#[test]
fn blocks_that_are_not_one_unit() {
    let dir = folder("not_one_unit");
    let film = film("fr", 4, 2);
    let stated = film.stream();
    let unstated = edited(&stated, without_length, |_, _| {});
    for stream in [stated, unstated] {
        let (start, units) = units(&stream);
        let start_time = film.programme.start;
        for place in 0..=units.len() {
            let mut blocks = units.clone();
            blocks.insert(place, (&[], 1));
            let reason = format!("b.opy: the track holds an empty Block, after {place} units");
            refused(&dir, &track(start, start_time, &blocks), &reason);
        }
        for place in [0, 2, 4] {
            let unit = units[place].0;
            // A block, not even an integer, the unit again, then half of the unit.
            for (block, reason) in [
                (
                    [unit, &[100]].concat(),
                    "it holds a block of type 100".into(),
                ),
                (
                    [unit, &[0x80]].concat(),
                    format!("what follows unit {place} in its Block is no block"),
                ),
                (
                    [unit, unit].concat(),
                    format!("the Block of unit {place} holds another unit"),
                ),
                (
                    unit[..unit.len() / 2].to_vec(),
                    format!("b.opy: unit {place}: "),
                ),
            ] {
                let mut blocks = units.clone();
                blocks[place].0 = &block;
                refused(&dir, &track(start, start_time, &blocks), &reason);
            }
        }
    }
}

#[test]
fn files_that_cannot_be_carried_over() {
    let dir = folder("carried");
    let second = film("en", 4, 2);
    let file = second.stream();
    let nothing = |_: &mut Blocks| {};

    refused(
        &dir,
        b"RIFF, or something else",
        "b.opy: not a file of this format",
    );
    refused(&dir, b"", "b.opy: not a file of this format");
    let draft = std::fs::read("../vectors/v1/refused/draft.opy").unwrap();
    refused(&dir, &draft, "b.opy: unsupported format version 0");
    // Nothing says what its elements are.
    let mut source = MemorySource {
        sample_rate: 48_000,
        samples: second.samples.clone(),
    };
    let settings = Settings {
        unit_size: Some(UNIT_SIZE),
        ..Settings::default()
    };
    let mut bare = vec![];
    encode(&mut source, None, &mut bare, &settings).unwrap();
    refused(&dir, &bare, "b.opy: it has no description of its programme");

    // Later versions of the format: blocks and fields that a player may skip.
    let start = |blocks: &mut Blocks| blocks.push((100, vec![1, 2, 3]));
    let newer = edited(&file, start, |_, _| {});
    refused(&dir, &newer, "b.opy: it holds a block of type 100");
    let unit = |index: u64, blocks: &mut Blocks| {
        if index == 3 {
            blocks.push((100, vec![1, 2, 3]));
        }
    };
    let newer = edited(&file, nothing, unit);
    refused(&dir, &newer, "b.opy: unit 3: it holds a block of type 100");
    for (kind, reason) in [
        (
            HEAD,
            "its header has fields that this program does not know",
        ),
        (PROGRAMME, "the description of its programme has fields"),
    ] {
        let start = |blocks: &mut Blocks| {
            let block = blocks.iter_mut().find(|b| b.0 == kind).unwrap();
            block.1.push(1);
        };
        refused(&dir, &edited(&file, start, |_, _| {}), reason);
    }

    // More data than a player takes before the first unit.
    let mut long = file[..4].to_vec();
    let too_much = "too much data before the first unit";
    // Blocks count whole, and empty ones too: 4 + 5 + 2 bytes around this one, then
    // 4 for each.
    put_block(&mut long, 100, &vec![0; (1 << 24) - 11 - 8]);
    put_block(&mut long, 100, &[]);
    put_block(&mut long, 100, &[]);
    assert_eq!(long.len(), 1 << 24);
    // Read whole, and refused for what it holds.
    refused(&dir, &long, "misplaced or repeated block (type 100)");
    for more in 1..3 {
        put_block(&mut long, 100, &[]);
        assert_eq!(long.len(), (1 << 24) + 4 * more);
        refused(&dir, &long, too_much);
    }

    // A piece of a file, and a file with a piece twice.
    let units: Vec<usize> = unit_places(&file);
    let mut cut = file.clone();
    cut.drain(units[1]..units[2]);
    refused(
        &dir,
        &cut,
        "unit 1 should begin at sample 2400, and what is there is unit 2",
    );
    let mut twice = file.clone();
    twice.extend(&file[units[4]..]);
    refused(&dir, &twice, "b.opy: unit 5 should begin at sample 10300");
    refused(
        &dir,
        &file[..units[4]],
        "it ends after 9600 samples, before its end",
    );
}

/// Where each unit begins.
fn unit_places(file: &[u8]) -> Vec<usize> {
    use opy_encoder::block::{Reader, UNIT};
    let mut fields = Reader::new(&file[4..]);
    let mut places = vec![];
    loop {
        let place = file.len() - fields.rest().len();
        match fields.block().unwrap() {
            Some((UNIT, _)) => places.push(place),
            Some(_) => {}
            None => return places,
        }
    }
}

/// Every bit counts: there are checks on all of them.
#[test]
fn damaged_files() {
    let dir = folder("damaged_reading");
    let film = film("fr", 3, 1).length(3000);
    let path = dir.join("b.opy");
    let file = film.stream();
    let places = (0..file.len()).filter(|p| *p < 400 || p % 97 == 0);
    for place in places {
        let mut damaged = file.clone();
        damaged[place] ^= 1 << (place % 8);
        write(&path, damaged).unwrap();
        assert!(read(&path).is_err(), "byte {place}");
    }
    for length in (0..file.len()).filter(|l| *l < 400 || l % 997 == 0) {
        write(&path, &file[..length]).unwrap();
        assert!(read(&path).is_err(), "{length} bytes");
    }
    // Only a container has bytes that do not matter.
    let track = film.track();
    let whole = {
        write(&path, &file).unwrap();
        read(&path).unwrap()
    };
    for place in (0..track.len()).filter(|p| *p < 400 || p % 97 == 0) {
        let mut damaged = track.clone();
        damaged[place] ^= 1 << (place % 8);
        write(&path, damaged).unwrap();
        assert!(
            read(&path).map_or(true, |found| found == whole),
            "byte {place}"
        );
    }
}

/// INT-2d: a program built without prediction between elements says so.
#[cfg(not(feature = "cross-prediction"))]
#[test]
fn prediction_that_was_left_out() {
    let dir = folder("left_out");
    let file = std::fs::read("../vectors/v1/cross.opy").unwrap();
    refused(&dir, &file, "prediction between elements");
}
