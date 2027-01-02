// SPDX-License-Identifier: Apache-2.0
// Copyright 2026 The OPY format authors

//! The program `opy` on Matroska files (`MATROSKA.md`).
#![cfg(feature = "cli")]

mod common;

use common::*;
use opy_decoder::{crc16, crc16_from, Blocks, Head, Reader, Unit};
use opy_matroska::{track_language, Track, Writer, CODEC_ID};
use std::io::Cursor;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};

fn opy(arguments: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_opy")).args(arguments).output().unwrap()
}

fn message(output: &Output) -> String {
    String::from_utf8(output.stderr.clone()).unwrap()
}

/// An empty directory.
fn folder(name: &str) -> PathBuf {
    let folder = Path::new(env!("CARGO_TARGET_TMPDIR")).join("matroska").join(name);
    let _ = std::fs::remove_dir_all(&folder); // left by a failed run
    std::fs::create_dir_all(&folder).unwrap();
    folder
}

/// HEAD, whatever comes after it.
fn first_head(file: &[u8]) -> Head {
    Head::parse(Blocks::new(&file[4..]).next_block().unwrap().unwrap().payload).unwrap()
}

/// A file as `MATROSKA.md` cuts it: `CodecPrivate`, then one piece per Block.
fn pieces(file: &[u8]) -> (Vec<u8>, Vec<Vec<u8>>) {
    let (mut start, mut units) = (file[..4].to_vec(), Vec::<Vec<u8>>::new());
    let mut blocks = Blocks::after_head(&file[4..], &first_head(file));
    let mut rest = &file[4..];
    while let Some(found) = blocks.next_block().unwrap() {
        let (bytes, after) = rest.split_at(found.size);
        if found.code == 3 {
            units.push(bytes.to_vec());
        } else {
            units.last_mut().unwrap_or(&mut start).extend(bytes);
        }
        rest = after;
    }
    assert!([&start[..], &units.concat()].concat() == file);
    (start, units)
}

/// The file as a Matroska file. The track has the start and the language of the
/// programme, as the encoder writes them.
fn wrapped(file: &[u8]) -> Vec<u8> {
    let (start, units) = pieces(file);
    let head = first_head(file);
    let reader = Reader::open(file).ok();
    let programme = reader.and_then(|reader| reader.programme().ok().flatten());
    let presentations = programme.iter().flat_map(|programme| &programme.presentations);
    let track = Track {
        codec_private: &start,
        sample_rate: head.sample_rate,
        bit_depth: head.bit_depth,
        unit_size: head.unit_size as u64,
        level: head.level,
        start: programme.as_ref().map_or(0, |programme| programme.start),
        language: track_language(presentations.map(|presentation| presentation.language)),
        application: "test",
    };
    let mut writer = Writer::new(Cursor::new(Vec::new()), &track).unwrap();
    for unit in &units {
        let block = Blocks::after_head(unit, &head).next_block().unwrap().unwrap();
        let count = Unit::parse(block.payload, &head).unwrap().count;
        writer.write_unit(unit, count as u64).unwrap();
    }
    writer.finish().unwrap().into_inner()
}

/// The file with 0, "not stated", for `total`. No check of a unit depends on it.
fn without_length(file: &[u8]) -> Vec<u8> {
    let head = Blocks::new(&file[4..]).next_block().unwrap().unwrap();
    // After the version, the end of each field: one byte below 0x80.
    let ends = (1..head.payload.len()).filter(|&at| head.payload[at] < 0x80);
    let ends: Vec<_> = ends.map(|at| at + 1).take(7).collect();
    let payload = [&head.payload[..ends[5]], &[0], &head.payload[ends[6]..]].concat();
    [&file[..4], &block(head.code, &payload), &file[4 + head.size..]].concat()
}

/// An element whose size is written on eight bytes.
fn element(id: &[u8], data: &[u8]) -> Vec<u8> {
    [id, &(1 << 56 | data.len() as u64).to_be_bytes(), data].concat()
}

/// A Matroska file with these Blocks at these times in milliseconds, one per
/// Cluster.
fn by_hand(start: &[u8], blocks: &[(u64, &[u8])]) -> Vec<u8> {
    let cluster = |(time, data): &(u64, &[u8])| {
        in_cluster(*time, &element(&[0xA3], &[&[0x81, 0, 0, 0x80], *data].concat()))
    };
    around(start, &blocks.iter().flat_map(cluster).collect::<Vec<_>>())
}

fn in_cluster(time: u64, block: &[u8]) -> Vec<u8> {
    let time = element(&[0xE7], &time.to_be_bytes());
    element(&[0x1F, 0x43, 0xB6, 0x75], &[&time[..], block].concat())
}

/// The file whose Segment ends with these elements.
fn around(start: &[u8], elements: &[u8]) -> Vec<u8> {
    let entry = [
        element(&[0xD7], &[1]),
        element(&[0x86], CODEC_ID.as_bytes()),
        element(&[0x63, 0xA2], start),
    ];
    let info = element(&[0x15, 0x49, 0xA9, 0x66], b"");
    let tracks = element(&[0x16, 0x54, 0xAE, 0x6B], &element(&[0xAE], &entry.concat()));
    let ebml = element(&opy_matroska::SIGNATURE, &element(&[0x42, 0x82], b"matroska"));
    let segment = [&info[..], &tracks, elements].concat();
    [ebml, element(&[0x18, 0x53, 0x80, 0x67], &segment)].concat()
}

/// Extracts the track; the output, or what the program says of its refusal.
fn extracted(folder: &Path, input: &str) -> Result<Vec<u8>, String> {
    let target = folder.join("extracted.opy");
    let output = opy(&["extract", input, "--out", target.to_str().unwrap()]);
    if !output.status.success() {
        assert!(!target.exists());
        return Err(message(&output));
    }
    let bytes = std::fs::read(&target).unwrap();
    // A second time, the file is in the way.
    assert!(!opy(&["extract", input, "--out", target.to_str().unwrap()]).status.success());
    assert!(std::fs::read(&target).unwrap() == bytes);
    std::fs::remove_file(target).unwrap();
    Ok(bytes)
}

/// Samples of element 0 from unit `from` on, or without that option, and the
/// messages. A stream without a level is not read through first.
fn first_element(
    folder: &Path,
    input: &str,
    from: impl Into<Option<usize>>,
) -> Result<(Vec<i32>, String), String> {
    let out = folder.join("decoded");
    let _ = std::fs::remove_dir_all(&out);
    let from = from.into().map(|from| from.to_string());
    let from = from.iter().flat_map(|from| ["--from-unit", from]).collect::<Vec<_>>();
    let all =
        ["decode", input, "--out", out.to_str().unwrap(), "--raw", "--elements", "0", "--try"];
    let output = opy(&[&all[..], &from].concat());
    if !output.status.success() {
        return Err(message(&output));
    }
    let bytes = std::fs::read(out.join("element-000.pcm")).unwrap();
    let samples = bytes.chunks(4).map(|s| i32::from_le_bytes(s.try_into().unwrap())).collect();
    let attempt = "opy: the stream claims no level: decoding may stop on the way\n";
    Ok((samples, message(&output).replace(attempt, "")))
}

#[test]
fn vectors_come_back_whole() {
    let folder = folder("vectors");
    let path = folder.join("track.mka");
    let input = path.to_str().unwrap();
    for name in playable() {
        let file = vector(name);
        std::fs::write(&path, wrapped(&file)).unwrap();
        let output = opy(&["hash", input]);
        assert_eq!(output.stdout, format!("{VECTOR_HASH:016x}\n").as_bytes());
        assert!(opy(&["bench", input]).status.success());
        let info = String::from_utf8(opy(&["info", input]).stdout).unwrap();
        assert!(info.contains("from unit 0 to unit 4, 0 breaks, starting at 0.000 s"), "{info}");
        assert!(extracted(&folder, input).unwrap() == file);
    }
    std::fs::remove_dir_all(folder).unwrap();
}

/// Motion, curves, source data and what this decoder does not know travel as
/// they are.
#[test]
fn metadata_come_back_whole() {
    use common::writer::{sized, Scene};
    use opy_decoder::{Codes, Curve, Event, Grid, Path, Property, System, ONE};

    let folder = folder("metadata");
    let position = [62, 62, 15];
    let grid = Grid { system: System::Cartesian, position, size: 31, gain: 1, scalar: 10 };
    let codes = Codes { position: Some(position.map(i64::from)), ..Codes::default() };
    let curve = Curve {
        element: 0,
        property: Property::Position,
        begin: 100,
        duration: 1000,
        deviation: 0,
        path: Path::Line([[0; 3], [ONE; 3]]),
        progress: None,
    };
    let events = vec![vec![(100, Event { time: 100, ramp: 1000, codes })]];
    let scene = Scene { grid, total: 3000, events, curves: vec![curve] }.write(600);

    let source = |delay: u8| block(10, &[&[0], &sized(b"test")[..], &[delay], b"payload"].concat());
    let (mut file, units) = pieces(&scene);
    let head = head_of(&scene);
    let blocks = Blocks::new(&scene[4..]).next_block().unwrap().unwrap();
    let identity = identity(blocks.payload).unwrap();
    // The programme says that there is a source, of no known element.
    let programme = file.split_off(4 + blocks.size);
    let programme = Blocks::new(&programme).next_block().unwrap().unwrap();
    let (0, fields) = programme.payload.split_last().unwrap() else { panic!("a source") };
    file.extend(block(
        2,
        &[fields, &[1], &sized(&[&sized(b"test")[..], &[0, 0]].concat())].concat(),
    ));
    file.extend([source(0), block(20, b"later")].concat());
    for (index, unit) in units.iter().enumerate() {
        let unit = Blocks::after_head(unit, &head).next_block().unwrap().unwrap();
        let payload = [unit.payload, &source(index as u8), &source(100)].concat();
        let mut unit = raw_unit(&payload);
        seal(&mut unit, &identity);
        file.extend(unit);
        file.extend(block(22, b"unknown"));
    }

    let path = folder.join("track.mka");
    std::fs::write(&path, wrapped(&file)).unwrap();
    let input = path.to_str().unwrap();
    assert!(extracted(&folder, input).unwrap() == file);
    let info = String::from_utf8(opy(&["info", input]).stdout).unwrap();
    assert!(info.contains("5 MOTION, 2 CURVES, 10 SOURCE, 0 DIGEST, 0 GAINS, 0 unknown"), "{info}");
    std::fs::remove_dir_all(folder).unwrap();
}

/// Presentations in several languages, and a sound that starts before the picture,
/// with it or after it: only the times of the track depend on it.
#[test]
fn presentations_and_a_start_come_back_whole() {
    use common::writer::{programme_bytes, put_str, put_sv, sized};
    use opy_decoder::{Grid, System};

    let folder = folder("presentations");
    let path = folder.join("track.mka");
    let input = path.to_str().unwrap();
    let plain = vector("plain");
    let samples = decode(&plain).unwrap().swap_remove(0);
    let size = head_of(&plain).unit_size;
    let rate = i64::from(head_of(&plain).sample_rate);
    let (head, units) = pieces(&plain);
    let grid =
        Grid { system: System::Cartesian, position: [31, 31, 15], size: 31, gain: 1, scalar: 32 };
    let none = programme_bytes(&grid, head_of(&plain).elements());
    let presentation = |language: &str| {
        let mut bytes = Vec::new();
        put_str(&mut bytes, "name");
        put_str(&mut bytes, language);
        bytes.extend([2, 0, 1, 0]); // elements 0 and 1, no measurement
        sized(&bytes)
    };
    for (start, languages, time) in [
        (-2 * rate, &["fr-CA", "en"][..], "0.000"),
        (-1, &["fr-CA"], "0.000"),
        (0, &["", "en_US"], "0.000"),
        (rate * 3 / 2, &["fr-CA", "FR-ca", ""], "1.500"),
    ] {
        // After the name of the tool: the start, 0 there. At the end, the numbers
        // of presentations and of sources.
        let mut programme = none[..6].to_vec();
        put_sv(&mut programme, start);
        programme.extend(&none[7..none.len() - 2]);
        programme.push(languages.len() as u8);
        languages.iter().for_each(|language| programme.extend(presentation(language)));
        programme.push(0);
        let mut file = [&head[..], &block(2, &programme)].concat();
        file.extend(units.concat());
        let read = Reader::open(&file).unwrap().programme().unwrap().unwrap();
        assert_eq!((read.start, read.presentations.len()), (start, languages.len()));

        std::fs::write(&path, wrapped(&file)).unwrap();
        assert!(extracted(&folder, input).unwrap() == file);
        let hash = opy(&["hash", input]);
        assert_eq!(hash.stdout, format!("{VECTOR_HASH:016x}\n").as_bytes());
        assert!(opy(&["bench", input]).status.success());
        let info = String::from_utf8(opy(&["info", input]).stdout).unwrap();
        assert!(info.contains(&format!("start:                       {start} samples")), "{info}");
        assert!(info.contains(&format!("0 breaks, starting at {time} s")), "{info}");
        for language in languages {
            assert!(info.contains(&format!("\"name\", {language:?}, elements [0, 1]")), "{info}");
        }
        for from in [0, 3] {
            let (found, messages) = first_element(&folder, input, from).unwrap();
            assert!(found == samples[from * size..] && messages.is_empty(), "{messages}");
        }
    }
    std::fs::remove_dir_all(folder).unwrap();
}

#[test]
fn decoding_starts_at_any_unit() {
    let folder = folder("seek");
    let file = vector("plain");
    let samples = decode(&file).unwrap().swap_remove(0);
    let size = head_of(&file).unit_size;
    let path = folder.join("track.mka");
    let input = path.to_str().unwrap();
    let whole = wrapped(&file);
    // With the Cues, then with a SeekHead that does not lead to them.
    let mut lost = whole.clone();
    let cues = lost.windows(4).position(|id| id == [0x1C, 0x53, 0xBB, 0x6B]).unwrap();
    lost[cues] = 0xEC;
    for bytes in [whole, lost] {
        std::fs::write(&path, bytes).unwrap();
        for from in 0..5 {
            let (found, messages) = first_element(&folder, input, from).unwrap();
            assert!(found == samples[from * size..] && messages.is_empty(), "{messages}");
        }
        assert!(first_element(&folder, input, 5).unwrap_err().contains("no unit 5"));
    }
    std::fs::remove_dir_all(folder).unwrap();
}

/// Section 3: runs of units of one stream, in any order.
#[test]
fn cut_and_joined_tracks() {
    let folder = folder("cut");
    let file = vector("plain");
    let samples = decode(&file).unwrap().swap_remove(0);
    let size = head_of(&file).unit_size;
    let (start, units) = pieces(&file);
    let path = folder.join("track.mka");
    let input = path.to_str().unwrap();
    let expected = |indexes: &[usize]| -> Vec<i32> {
        let unit = |&i: &usize| &samples[i * size..samples.len().min((i + 1) * size)];
        indexes.iter().flat_map(unit).copied().collect()
    };
    for (indexes, says) in [
        (&[2, 3][..], "from unit 2 to unit 3, 0 breaks, starting at 7.000 s"),
        (&[2, 3, 4, 0, 1], "from unit 2 to unit 1, 1 breaks, starting at 7.000 s"),
        (&[0, 1, 2, 3, 4, 0], "from unit 0 to unit 0, 1 breaks, starting at 7.000 s"),
    ] {
        let blocks =
            indexes.iter().enumerate().map(|(i, &u)| (7000 + 146 * i as u64, &units[u][..]));
        std::fs::write(&path, by_hand(&start, &blocks.collect::<Vec<_>>())).unwrap();
        let (found, messages) = first_element(&folder, input, None).unwrap();
        assert!(found == expected(indexes));
        assert!(messages.contains(says), "{messages}");
        assert!(opy(&["info", input]).status.success());

        // A unit is found by its number, whatever the times say.
        for &from in indexes {
            let place = indexes.iter().position(|&index| index == from).unwrap();
            let (found, _) = first_element(&folder, input, from).unwrap();
            assert!(found == expected(&indexes[place..]), "{from} in {indexes:?}");
        }
        for command in ["hash", "bench"] {
            let refused = opy(&[command, input]);
            assert!(!refused.status.success() && message(&refused).contains("cut or joined"));
        }
        assert!(extracted(&folder, input).unwrap_err().contains("cut or joined"));
    }
    assert!(!opy(&["decode", input, "--out", "unused", "--from-unit", "9"]).status.success());

    // A gap in time is a break too, and an empty track gives nothing.
    let blocks = [(0, &units[0][..]), (146, &units[1]), (400, &units[2])];
    std::fs::write(&path, by_hand(&start, &blocks)).unwrap();
    let (_, messages) = first_element(&folder, input, None).unwrap();
    assert!(messages.contains("from unit 0 to unit 2, 1 breaks"), "{messages}");

    // Of a unit that comes twice, one is found.
    let blocks = (0..).zip([0, 1, 4, 3, 4]).map(|(i, unit)| (146 * i, &units[unit][..]));
    std::fs::write(&path, by_hand(&start, &blocks.collect::<Vec<_>>())).unwrap();
    let (found, _) = first_element(&folder, input, 4).unwrap();
    assert!(found == expected(&[4]) || found == expected(&[4, 3, 4]));
    std::fs::write(&path, by_hand(&start, &[])).unwrap();
    assert!(first_element(&folder, input, None).unwrap_err().contains("no unit"));

    // Damage after the unit does not hide it: what is there is given, then
    // the error. Neither the times nor the numbers lead to unit 3 at once.
    let blocks: Vec<_> =
        [(0, 0), (146, 1), (5000, 3), (5146, 4)].map(|(t, i)| (t, &units[i][..])).into();
    let mut damaged = by_hand(&start, &blocks);
    damaged.truncate(damaged.len() - 100);
    std::fs::write(&path, &damaged).unwrap();
    assert!(first_element(&folder, input, 3).unwrap_err().contains("ends too early"));
    let decoded = std::fs::metadata(folder.join("decoded/element-000.pcm")).unwrap();
    assert_eq!(decoded.len(), 4 * size as u64);

    // Only the first of two files put end to end is read, and that is said.
    let whole = wrapped(&file);
    std::fs::write(&path, [&whole[..], &whole].concat()).unwrap();
    let (found, messages) = first_element(&folder, input, None).unwrap();
    assert!(found == samples && messages.contains("more data"), "{messages}");
    std::fs::remove_dir_all(folder).unwrap();
}

#[test]
fn malformed_tracks_are_refused() {
    let folder = folder("malformed");
    let file = vector("plain");
    let (start, units) = pieces(&file);
    let path = folder.join("track.mka");
    let input = path.to_str().unwrap();
    let source = block(10, b"\x01a\x00data");
    let mut damaged = units[0].clone();
    damaged[1000] ^= 1;
    let mut long_start = start.clone();
    long_start.extend(&units[0]);
    let mut damaged_source = source.clone();
    damaged_source[3] ^= 1;
    let foreign = pieces(&vector("filters")).1.swap_remove(0);
    let two = units[..2].concat();
    for (start, unit, says) in [
        (&start, &b""[..], "ends too early"),
        (&start, &units[0][..5000], "ends too early"),
        (&start, &damaged, "damaged"),
        (&start, &foreign, "a stream with other settings"),
        (&start, &two, "misplaced"),
        (&start, &[&units[0][..], &source].concat(), "misplaced"),
        (&start, &[&source[..], &units[0]].concat(), "misplaced"),
        (&long_start, &units[0], "misplaced"),
        (&[&start[..], &units[1][..10]].concat(), &units[0], "ends too early"),
        (&[&start[..], &damaged_source].concat(), &units[0], "damaged"),
        (&b"OPY1".to_vec(), &units[0], "ends too early"),
        (&b"".to_vec(), &units[0], "not a file of this format"),
    ] {
        std::fs::write(&path, by_hand(start, &[(0, unit)])).unwrap();
        for command in ["info", "hash"] {
            let refused = opy(&[command, input]);
            assert_eq!(refused.status.code(), Some(1), "{says}");
            assert!(message(&refused).contains(says), "{says}: {}", message(&refused));
        }
    }

    // Cut short, the file gives the units before the end.
    let whole = wrapped(&file);
    std::fs::write(&path, &whole[..whole.len() / 2]).unwrap();
    assert!(first_element(&folder, input, None).unwrap_err().contains("ends too early"));
    let decoded = std::fs::metadata(folder.join("decoded/element-000.pcm")).unwrap();
    assert_eq!(decoded.len(), 2 * 4 * head_of(&file).unit_size as u64);
    std::fs::remove_dir_all(folder).unwrap();
}

/// Section 3: nothing is given from a `CodecState` on, and the message is not
/// that a unit is missing.
#[test]
fn a_codec_state_is_named() {
    let folder = folder("state");
    let file = vector("plain");
    let samples = decode(&file).unwrap().swap_remove(0);
    let size = head_of(&file).unit_size;
    let (start, units) = pieces(&file);
    let path = folder.join("track.mka");
    let input = path.to_str().unwrap();
    let cluster = |index: usize| {
        let mut children = element(&[0xA1], &[&[0x81, 0, 0, 0], &units[index][..]].concat());
        if index == 2 {
            children.extend(element(&[0xA4], b"new"));
        }
        in_cluster(146 * index as u64, &element(&[0xA0], &children))
    };
    let clusters = |indexes: std::ops::Range<usize>| indexes.flat_map(cluster).collect::<Vec<_>>();

    std::fs::write(&path, around(&start, &clusters(0..5))).unwrap();
    for (from, given) in [(0, 2), (1, 1), (2, 0), (3, 0), (4, 0)] {
        let refused = first_element(&folder, input, from).unwrap_err();
        assert!(refused.contains("CodecState"), "{from}: {refused}");
        // The units before it are given.
        let decoded = std::fs::read(folder.join("decoded/element-000.pcm")).unwrap_or_default();
        let expected = samples[from * size..].iter().take(given * size);
        assert!(decoded == expected.flat_map(|s| s.to_le_bytes()).collect::<Vec<_>>());
    }
    assert!(extracted(&folder, input).unwrap_err().contains("CodecState"));

    // Stated by the Cues, it is known as soon as they are used: to pass a
    // place that cannot be read.
    let positions = [element(&[0xF7], &[1]), element(&[0xF1], &[0]), element(&[0xEA], &[9])];
    let point = [element(&[0xB3], &[0]), element(&[0xB7], &positions.concat())];
    let cues = element(&[0x1C, 0x53, 0xBB, 0x6B], &element(&[0xBB], &point.concat()));
    let hole = [&cues[..], &clusters(0..1), &[0], &clusters(1..2)].concat();
    std::fs::write(&path, around(&start, &hole)).unwrap();
    assert!(first_element(&folder, input, 1).unwrap_err().contains("CodecState"));
    std::fs::remove_dir_all(folder).unwrap();
}

/// `--from-unit` starts at the first Block of that number, in the order of the
/// file, wherever the times would lead.
#[test]
fn a_repeated_unit_is_found_where_it_comes_first() {
    let folder = folder("repeated");
    let file = vector("plain");
    let samples = decode(&file).unwrap().swap_remove(0);
    let size = head_of(&file).unit_size;
    let (start, units) = pieces(&file);
    let path = folder.join("track.mka");
    let input = path.to_str().unwrap();
    let expected = |indexes: &[usize]| -> Vec<i32> {
        let unit = |&i: &usize| samples[i * size..].iter().take(size).copied();
        indexes.iter().flat_map(unit).collect()
    };
    let track = |indexes: &[usize]| {
        let block = |(i, &u): (usize, &usize)| (146 * i as u64, &units[u][..]);
        by_hand(&start, &indexes.iter().enumerate().map(block).collect::<Vec<_>>())
    };

    std::fs::write(&path, track(&[0, 2, 2, 3, 4])).unwrap();
    let (found, messages) = first_element(&folder, input, 2).unwrap();
    assert!(found == expected(&[2, 2, 3, 4]) && messages.contains("1 breaks"), "{messages}");

    // Unit 0 is a unit like the others, and not the beginning of the track.
    std::fs::write(&path, track(&[3, 4, 0, 1])).unwrap();
    assert!(first_element(&folder, input, 0).unwrap().0 == expected(&[0, 1]));
    assert!(first_element(&folder, input, None).unwrap().0 == expected(&[3, 4, 0, 1]));
    std::fs::write(&path, track(&[3, 4])).unwrap();
    assert!(first_element(&folder, input, 0).unwrap_err().contains("holds no unit 0"));

    // A Block that refuses the track, after the unit: at the place where the
    // time of the first one leads.
    let block = |index: usize| element(&[0xA3], &[&[0x81, 0, 0, 0x80], &units[index][..]].concat());
    let laced = element(&[0xA3], &[&[0x81, 0, 0, 0x82], &units[2][..]].concat());
    let state = element(&[0xA1], &[&[0x81, 0, 0, 0], &units[2][..]].concat());
    let state = element(&[0xA0], &[state, element(&[0xA4], b"new")].concat());
    for (last, says) in [(laced, "lacing"), (state, "CodecState")] {
        let blocks = [(0, block(0)), (146, block(2)), (292, last)];
        let clusters = blocks.iter().flat_map(|(time, block)| in_cluster(*time, block));
        std::fs::write(&path, around(&start, &clusters.collect::<Vec<_>>())).unwrap();
        let refused = first_element(&folder, input, 2).unwrap_err();
        assert!(refused.contains(says), "{refused}");
        let given = std::fs::metadata(folder.join("decoded/element-000.pcm")).unwrap();
        assert_eq!(given.len(), 4 * size as u64);
    }
    std::fs::remove_dir_all(folder).unwrap();
}

/// The unit asked for is damaged: that is said, and not that it is missing.
#[test]
fn damage_of_the_unit_asked_for_is_named() {
    let folder = folder("asked");
    let file = vector("plain");
    let samples = decode(&file).unwrap().swap_remove(0);
    let size = head_of(&file).unit_size;
    let (start, units) = pieces(&file);
    let path = folder.join("track.mka");
    let input = path.to_str().unwrap();
    let mut damaged = units[1].clone();
    damaged[1000] ^= 1;
    // The bytes of the number: type 3, a length of two or three bytes, 1.
    let number = 1 + units[1][1..].iter().position(|&byte| byte < 0x80).unwrap() + 1;
    let mut unnamed = units[1].clone();
    assert_eq!(std::mem::replace(&mut unnamed[number], 9), 1);
    let foreign = pieces(&vector("filters")).1.swap_remove(1);

    let track = |unit: &[u8]| by_hand(&start, &[(0, &units[0]), (146, unit), (292, &units[2])]);
    for (unit, says) in [
        (&damaged, "unit 1: wrong check of a unit"),
        (&foreign, "from a stream with other settings"),
        (&unnamed, "holds no unit 1 that can be read, and one that cannot: wrong check"),
    ] {
        std::fs::write(&path, track(unit)).unwrap();
        let refused = first_element(&folder, input, 1).unwrap_err();
        assert!(refused.contains(says), "{refused}");
        // It does not matter to the next one.
        assert!(first_element(&folder, input, 2).unwrap().0 == samples[2 * size..3 * size]);
    }
    // Even if the file is cut after it.
    let mut cut = track(&damaged);
    cut.truncate(cut.len() - 100);
    std::fs::write(&path, cut).unwrap();
    assert!(first_element(&folder, input, 1).unwrap_err().contains("unit 1: wrong check"));

    // Another Block has the same unit.
    let blocks = [(0, &units[0][..]), (146, &damaged), (292, &units[1])];
    std::fs::write(&path, by_hand(&start, &blocks)).unwrap();
    let (found, messages) = first_element(&folder, input, 1).unwrap();
    assert!(found == samples[size..2 * size]);
    assert!(messages.contains("unit 1: wrong check"), "{messages}");
    std::fs::remove_dir_all(folder).unwrap();
}

/// The Cues lead past a place where the elements of the file are damaged.
#[test]
fn a_unit_is_found_behind_a_hole() {
    let folder = folder("hole");
    let file = stream_of(&[7000; 40]);
    let samples = decode(&file).unwrap().swap_remove(0);
    let path = folder.join("track.mka");
    let input = path.to_str().unwrap();
    let mut bytes = wrapped(&file);
    let is_cluster = |&at: &usize| bytes[at..].starts_with(&[0x1F, 0x43, 0xB6, 0x75]);
    // The third one: units 14 to 20.
    let third = (0..bytes.len()).filter(is_cluster).nth(2).unwrap();
    bytes[third] = 0;
    // Then also a Block of no track, shortly before the unit.
    let before = pieces(&file).1.swap_remove(33);
    let before = bytes.windows(before.len()).position(|bytes| bytes == before).unwrap() - 4;
    for number in [0x81, 0x83] {
        bytes[before] = number;
        std::fs::write(&path, &bytes).unwrap();
        let (found, messages) = first_element(&folder, input, 35).unwrap();
        assert!(found == samples[35 * 7000..]);
        assert!(messages.contains("may have been in the part passed over"), "{messages}");
        assert!(first_element(&folder, input, 15).unwrap_err().contains("malformed"));
    }

    // A size that goes beyond the end of a live file is damage, not a large Block.
    let (start, units) = pieces(&file);
    let mut live = around(&start, &[]);
    let segment = live.windows(4).position(|id| id == [0x18, 0x53, 0x80, 0x67]).unwrap();
    live[segment + 4..segment + 12].copy_from_slice(&[1, 255, 255, 255, 255, 255, 255, 255]);
    live.extend([0x1F, 0x43, 0xB6, 0x75, 255, 0xE7, 0x81, 0]);
    live.extend(element(&[0xA3], &[&[0x81, 0, 0, 0x80], &units[0][..]].concat()));
    let second = live.len();
    live.extend(element(&[0xA3], &[&[0x81, 0, 146, 0x80], &units[1][..]].concat()));
    std::fs::write(&path, &live).unwrap();
    assert!(first_element(&folder, input, None).unwrap().0 == samples[..14_000]);
    live[second + 4] ^= 4; // of the eight bytes of the size
    std::fs::write(&path, &live).unwrap();
    let (found, code, messages) = decode_all(&folder, input, 0);
    assert!(code == Some(2) && found[..7000] == samples[..7000], "{messages}");
    assert!(messages.contains("ends too early"), "{messages}");

    // What is no damage stops the search, as it stops decoding: here a Block that
    // is too large for the level, in a track with Cues.
    let (start, mut units) = pieces(&file);
    let payload = Blocks::new(&start[4..]).next_block().unwrap().unwrap().payload;
    let payloads = [0, 1].map(|level| [payload, &[level]].concat());
    let starts = payloads.each_ref().map(|payload| common::file(payload, &[]));
    let ids = payloads.each_ref().map(|payload| identity(payload).unwrap());
    units.iter_mut().for_each(|unit| seal(unit, &ids[0]));
    units[15].extend(block(20, &vec![0; 3_072_000]));
    let mut bytes = wrapped(&[starts[0].clone(), units.concat()].concat());
    // The writer had no level to go by. Now HEAD gets one, and the units go with it.
    let mut replace = |old: &[u8], new: &[u8]| {
        let at = bytes.windows(old.len()).position(|bytes| bytes == old).unwrap();
        bytes[at..at + old.len()].copy_from_slice(new);
    };
    replace(&starts[0], &starts[1]);
    for unit in &mut units {
        let old = unit.clone();
        seal(unit, &ids[1]);
        replace(&old, unit);
    }
    let samples_of = |from| first_element(&folder, input, from);
    std::fs::write(&path, bytes).unwrap();
    for from in [None, Some(14), Some(35)] {
        let refused = samples_of(from).unwrap_err();
        assert!(refused.contains("too large") && !refused.contains("passed over"), "{refused}");
    }
    // Nor is a Block of two units, whichever is asked for.
    let two = units[1..3].concat();
    let blocks = [(0, &units[0][..]), (146, &two), (292, &units[1]), (438, &units[2])];
    std::fs::write(&path, by_hand(&starts[1], &blocks)).unwrap();
    for from in [None, Some(1)] {
        let refused = first_element(&folder, input, from).unwrap_err();
        assert!(refused.contains("misplaced"), "{refused}");
    }
    // What comes after the track is told once.
    std::fs::write(&path, [&wrapped(&file)[..], &wrapped(&file)].concat()).unwrap();
    for command in ["hash", "bench"] {
        let output = opy(&[command, input]);
        assert!(output.status.success());
        assert_eq!(message(&output).matches("more data follows").count(), 1);
    }
    std::fs::remove_dir_all(folder).unwrap();
}

/// Section 3: a track whose units are all there, but not at their times, is a
/// joined one.
#[test]
fn a_whole_track_has_no_gap() {
    let folder = folder("gap");
    let file = vector("plain");
    let (start, units) = pieces(&file);
    let path = folder.join("track.mka");
    let input = path.to_str().unwrap();
    let write = |times: [u64; 5]| {
        let blocks: Vec<_> = times.into_iter().zip(units.iter().map(|unit| &unit[..])).collect();
        std::fs::write(&path, by_hand(&start, &blocks)).unwrap();
    };
    // A gap, an overlap, a gap before the last unit; each unit is later than
    // the one before it by its own length, or not.
    for times in [
        [0, 146, 1292, 1438, 1583],
        [0, 146, 192, 338, 483],
        [0, 146, 292, 438, 600],
        [0, 149, 295, 441, 586],
    ] {
        write(times);
        let info = String::from_utf8(opy(&["info", input]).stdout).unwrap();
        assert!(info.contains("from unit 0 to unit 4, 1 breaks"), "{info}");
        assert!(first_element(&folder, input, None).unwrap().1.contains("1 breaks"));
        for command in ["hash", "bench"] {
            let refused = opy(&[command, input]);
            assert_eq!(refused.status.code(), Some(1), "{command}");
            assert!(refused.stdout.is_empty());
            assert!(message(&refused).contains("a gap or an overlap"), "{}", message(&refused));
        }
        assert!(extracted(&folder, input).unwrap_err().contains("a gap or an overlap"));
    }
    // The whole track moved, and times rounded otherwise.
    for times in [[5000, 5146, 5292, 5438, 5583], [7, 154, 299, 446, 591]] {
        write(times);
        assert_eq!(opy(&["hash", input]).stdout, format!("{VECTOR_HASH:016x}\n").as_bytes());
        assert!(opy(&["bench", input]).status.success());
        assert!(extracted(&folder, input).unwrap() == file);
    }
    std::fs::remove_dir_all(folder).unwrap();
}

/// HEAD states the length of the stream that was encoded, not of the track.
#[test]
fn info_counts_what_the_track_holds() {
    let folder = folder("counts");
    let file = vector("plain");
    let (start, units) = pieces(&file);
    let path = folder.join("track.mka");
    let input = path.to_str().unwrap();
    let info = |blocks: &[(u64, &[u8])]| {
        std::fs::write(&path, by_hand(&start, blocks)).unwrap();
        String::from_utf8(opy(&["info", input]).stdout).unwrap()
    };
    let cut = info(&[(0, &units[3]), (146, &units[4])]);
    let gap = info(&[(0, &units[3]), (1000, &units[4])]);
    for (text, time) in [(&cut, "0.000 s to 0.188 s"), (&gap, "0.000 s to 1.042 s")] {
        assert!(text.contains("samples stated:              30000\n"), "{text}");
        assert!(text.contains("samples per element:         9000 (0.188 s) in 2 units"), "{text}");
        assert!(text.contains(&format!("time in the file:            {time}")), "{text}");
    }
    assert!(info(&[]).contains("(0.000 s) in 0 units\n"));
    std::fs::write(&path, &file).unwrap();
    let text = String::from_utf8(opy(&["info", input]).stdout).unwrap();
    assert!(
        text.contains("30000 (0.625 s) in 5 units\n") && !text.contains("in the file"),
        "{text}"
    );
    std::fs::remove_dir_all(folder).unwrap();
}

/// What `info` refuses in a file, `extract` does not write.
#[test]
fn extract_checks_the_metadata() {
    use common::writer::{programme_bytes, sized};
    use opy_decoder::{Grid, System};

    let folder = folder("invalid");
    let path = folder.join("track.mka");
    let input = path.to_str().unwrap();
    let head = head_payload(0, 600, 64, 1200, 1);
    // Of source 0, which the programme does not have.
    let source = || block(10, &[&uvs(&[0])[..], &sized(b"test"), &uvs(&[0]), b"data"].concat());
    let grid =
        Grid { system: System::Cartesian, position: [31, 31, 15], size: 31, gain: 1, scalar: 32 };
    let programme = block(2, &programme_bytes(&grid, 1));
    let motion = block(4, &[9]);
    let none: &[Vec<u8>] = &[];
    for (start, last, says) in [
        (&[programme.clone(), source()][..], none, "SOURCE"),
        (&[source()], none, "without a programme"),
        (&[block(2, &[])], none, "ends too early"),
        (&[block(2, &[0xFF; 3])], none, "ends too early"),
        (std::slice::from_ref(&programme), &[motion.clone(), source()], "ends too early"),
        (std::slice::from_ref(&programme), &[block(4, &[0]), source()], "SOURCE"),
        (none, &[source()], "without a programme"),
        (none, &[motion], "without a programme"),
        (none, &[block(16, &[0])], "without a programme"),
        (std::slice::from_ref(&programme), &[block(16, &[17])], "GAINS"),
    ] {
        let blocks = |more: &[Vec<u8>]| [&[audio(0, &[])], more].concat();
        let units = [unit(0, 0, 600, 0, &blocks(&[])), unit(1, 600, 600, 0, &blocks(last))];
        let file = file(&head, &[start, &units].concat());
        std::fs::write(&path, wrapped(&file)).unwrap();
        let info = opy(&["info", input]);
        assert!(!info.status.success() && message(&info).contains(says), "{}", message(&info));
        assert_eq!(extracted(&folder, input).unwrap_err(), message(&info));
        assert_eq!(std::fs::read_dir(&folder).unwrap().count(), 1);
        // What CodecPrivate holds is checked whatever the command, and that metadata
        // have a programme.
        if last.is_empty() || start.is_empty() {
            for command in ["hash", "bench"] {
                let refused = opy(&[command, input]);
                assert!(!refused.status.success() && message(&refused).contains(says));
            }
            assert!(first_element(&folder, input, None).unwrap_err().contains(says));
            let _ = std::fs::remove_dir_all(folder.join("decoded"));
        }
    }
    std::fs::remove_dir_all(folder).unwrap();
}

/// BITSTREAM.md, section 3: the tools that HEAD asks for come before anything
/// after it.
#[cfg(not(feature = "cross-prediction"))]
#[test]
fn a_missing_tool_is_named_first() {
    let folder = folder("tool");
    let head = [b"OPY1".to_vec(), block(1, &head_payload(1, 600, 64, 600, 1))].concat();
    let unit = unit(0, 0, 600, 0, &[audio(0, &[])]);
    let mut source = block(10, b"\x00\x01a\x00data");
    source[3] ^= 1;
    let programme = block(2, &[0; 9]);
    let path = folder.join("track.mka");
    let input = path.to_str().unwrap();
    // Alone, then before a damaged block, and one that is cut short.
    for rest in [&[][..], &source, &programme[..5]] {
        std::fs::write(&path, by_hand(&[&head[..], rest].concat(), &[(0, &unit)])).unwrap();
        for command in ["info", "hash", "bench"] {
            let refused = message(&opy(&[command, input]));
            assert!(refused.contains("prediction between elements"), "{refused}");
        }
        assert!(first_element(&folder, input, 0).unwrap_err().contains("prediction between"));
        assert!(extracted(&folder, input).unwrap_err().contains("prediction between"));
    }
    std::fs::remove_dir_all(folder).unwrap();
}

fn present(program: &str) -> bool {
    Command::new(program).arg("-version").output().is_ok()
}

/// Whether these programs are there. If not, a test that needs them does
/// nothing, unless `OPY_TEST_TOOLS` is set: it fails then.
fn all_present(programs: &[&str]) -> bool {
    let all = programs.iter().all(|program| present(program));
    if !all {
        assert!(std::env::var_os("OPY_TEST_TOOLS").is_none(), "a program is missing");
        eprintln!("skipped: one of {programs:?} is missing");
    }
    all
}

/// Runs a program that must end with this code; what it prints.
fn run_to(code: i32, program: &str, arguments: &[&str]) -> String {
    let output = Command::new(program).args(arguments).output();
    let output = output.unwrap_or_else(|error| panic!("{program}: {error}"));
    let text = String::from_utf8_lossy(&output.stdout).into_owned() + &message(&output);
    assert_eq!(output.status.code(), Some(code), "{program} {arguments:?}\n{text}");
    text
}

fn run(program: &str, arguments: &[&str]) -> String {
    run_to(0, program, arguments)
}

/// Units of these lengths, of a stream that states `total`. Those of 7000
/// samples are made of those of the vector `plain`, and the others are silent.
fn stating(total: u64, counts: &[u64]) -> Vec<u8> {
    let parts = Parts::of(&vector("plain"));
    let mut start = 0;
    let mut units = Vec::new();
    for (index, &count) in (0..).zip(counts) {
        units.push(if count == 7000 {
            let UnitParts { phase, audio, .. } = &parts.units[index as usize % 4];
            UnitParts { index, start, count, phase: *phase, audio: audio.clone() }.write()
        } else {
            let silence: Vec<_> = (0..5).map(|element| audio(element, &[])).collect();
            unit(index, start, count, 0, &silence)
        });
        start += count;
    }
    file(&head_payload(0, 7000, 960, total, 5), &units)
}

/// The same, with the right length.
fn stream_of(counts: &[u64]) -> Vec<u8> {
    stating(counts.iter().sum(), counts)
}

/// Units of 1 to U samples: their times do not follow from their numbers, and
/// several may have the same one.
#[test]
fn units_of_any_length() {
    let folder = folder("lengths");
    let path = folder.join("track.mka");
    let input = path.to_str().unwrap();
    // Long and short ones, in runs that no guess from the numbers finds.
    let mut counts = vec![7000, 1, 1, 20, 7000, 6999];
    counts.extend([30; 200]);
    counts.extend([7000; 60]);
    counts.extend([1; 50]);
    counts.extend([7000, 7000, 47]);
    let stream = stream_of(&counts);
    let samples = decode(&stream).unwrap().swap_remove(0);
    let starts_at = |from: usize| counts[..from].iter().sum::<u64>() as usize;
    let check = |input: &str| {
        assert!(extracted(&folder, input).unwrap() == stream);
        for from in [0, 1, 2, 3, 4, 5, 6, 100, 206, 230, 265, 266, 290, 316, 318] {
            let (found, messages) = first_element(&folder, input, from).unwrap();
            assert!(
                found == samples[starts_at(from)..] && !messages.contains("breaks"),
                "{messages}"
            );
        }
        assert!(first_element(&folder, input, 319).unwrap_err().contains("no unit 319"));
    };
    let whole = wrapped(&stream);
    std::fs::write(&path, &whole).unwrap();
    check(input);

    // mkvmerge keeps them and their order, also next to a picture and when it
    // cuts where several units have one time.
    if all_present(&["mkvmerge", "ffmpeg"]) {
        let at = |name: &str| folder.join(name).to_str().unwrap().to_string();
        let (film, both, joined) = (at("film.mkv"), at("both.mkv"), at("joined.mkv"));
        let picture = ["-v", "error", "-f", "lavfi", "-i", "testsrc=d=12:s=64x48"];
        run("ffmpeg", &[&picture[..], &["-c:v", "ffv1", "-g", "25", &film]].concat());
        run("mkvmerge", &["-o", &both, &film, input]);
        check(&both);
        let cuts = "timestamps:146ms,438ms,9315ms";
        run("mkvmerge", &["-o", &at("part.mka"), "--split", cuts, input]);
        let parts: Vec<_> = (1..=4).map(|i| at(&format!("part-00{i}.mka"))).collect();
        let [one, two, three, four] = &parts[..] else { unreachable!() };
        run("mkvmerge", &["-o", &joined, one, "+", two, "+", three, "+", four]);
        check(&joined);
        let (found, messages) = first_element(&folder, three, None).unwrap();
        assert!(samples.windows(found.len()).any(|part| part == found) && !found.is_empty());
        assert!(messages.contains("0 breaks"), "{messages}");
    }
    std::fs::remove_dir_all(folder).unwrap();
}

/// HEAD may say nothing of the length: the stream ends with the track.
#[test]
fn a_length_that_is_not_stated() {
    let folder = folder("unstated");
    let path = folder.join("track.mka");
    let input = path.to_str().unwrap();
    let stream = stating(0, &[7000, 7000, 300, 7000]);
    let samples = decode(&stream).unwrap().swap_remove(0);
    std::fs::write(&path, wrapped(&stream)).unwrap();
    assert!(extracted(&folder, input).unwrap() == stream);
    let expected = decode(&stream).unwrap();
    let hash = opy(&["hash", input]);
    assert_eq!(hash.stdout, format!("{:016x}\n", fnv1a(&expected)).as_bytes());
    for (from, start) in [(0, 0), (2, 14_000), (3, 14_300)] {
        let (found, messages) = first_element(&folder, input, from).unwrap();
        assert!(found == samples[start..] && !messages.contains("breaks"), "{messages}");
    }
    let (start, _) = pieces(&stream);
    std::fs::write(&path, by_hand(&start, &[])).unwrap();
    assert!(!opy(&["hash", input]).status.success());
    assert!(extracted(&folder, input).is_err());
    std::fs::remove_dir_all(folder).unwrap();
}

/// Section 10 of the bitstream, for each run of the track.
#[test]
fn levels_hold_for_a_track() {
    let folder = folder("levels");
    let path = folder.join("track.mka");
    let input = path.to_str().unwrap();
    let silence = [audio(0, &[])];
    // One element, units of 48000 samples at most, level 1: 20 units a second.
    let head = |largest: u64, level: u64| {
        uvs(&[1, 0, 48_000, 24, 48_000, 4800, 160, 0, largest, 1, 0, 0, level])
    };
    let units = |count: u64| -> Vec<_> {
        (0..count).map(|index| unit(index, index * 100, 100, 0, &silence)).collect()
    };
    let (start, twenty) = pieces(&file(&head(0, 1), &units(20)));
    let blocks = |units: &[Vec<u8>]| -> Vec<u8> {
        let times = (0..units.len() as u64).map(|i| (i * 100 + 24) / 48);
        by_hand(&start, &times.zip(units.iter().map(|unit| &unit[..])).collect::<Vec<_>>())
    };
    std::fs::write(&path, blocks(&twenty)).unwrap();
    assert!(opy(&["info", input]).status.success());
    // Joined to itself: a run each.
    std::fs::write(&path, blocks(&[&twenty[..], &twenty].concat())).unwrap();
    assert!(opy(&["info", input]).status.success());
    let (_, more) = pieces(&file(&head(0, 0), &units(21)));
    let head_of_level = identity(&head(0, 1)).unwrap();
    let mut more = more;
    more.iter_mut().for_each(|unit| seal(unit, &head_of_level));
    std::fs::write(&path, blocks(&more)).unwrap();
    let refused = opy(&["info", input]);
    assert!(message(&refused).contains("level"), "{}", message(&refused));

    // Two parts of one stream, a second apart, also for a decoder that goes on
    // after damage. In one run they are too many, even if some are missing.
    let (start_of_40, forty) = pieces(&file(&head(0, 0), &units(40)));
    assert_eq!(start_of_40.len(), start.len());
    let mut forty = forty;
    forty.iter_mut().for_each(|unit| seal(unit, &head_of_level));
    let apart = |gap: u64, but: usize| {
        let time = |i: u64| (i * 100 + 24) / 48 + gap * (i / 20);
        let blocks = (0..).zip(&forty).map(|(i, unit)| (time(i), &unit[..]));
        let mut blocks: Vec<_> = blocks.collect();
        blocks[but].1 = b"noise";
        by_hand(&start, &blocks)
    };
    let whole = |gap: u64| {
        let time = |i: u64| (i * 100 + 24) / 48 + gap * (i / 20);
        by_hand(
            &start,
            &(0..).zip(&forty).map(|(i, unit)| (time(i), &unit[..])).collect::<Vec<_>>(),
        )
    };
    std::fs::write(&path, whole(1000)).unwrap();
    assert!(opy(&["info", input]).status.success());
    let (samples, code, messages) = decode_all(&folder, input, 0);
    assert!(code == Some(0) && samples.len() == 4000, "{messages}");
    assert!(messages.contains("not where their number or time says, 1 times"), "{messages}");
    std::fs::write(&path, apart(1000, 5)).unwrap();
    let (samples, code, messages) = decode_all(&folder, input, 0);
    assert!(code == Some(2) && samples.len() == 4000, "{messages}");
    // Half of them: the two parts count together, whatever is lost between them.
    let mut undeclared = whole(0);
    let lost = undeclared.windows(forty[20].len()).position(|bytes| bytes == forty[20]).unwrap();
    assert_eq!(std::mem::replace(&mut undeclared[lost - 4], 0x83), 0x81);
    for file in [whole(0), apart(0, 5), apart(0, 20), undeclared] {
        std::fs::write(&path, file).unwrap();
        let (_, code, messages) = decode_all(&folder, input, 0);
        assert!(code == Some(1) && messages.contains("units per second"), "{messages}");
    }

    // A unit larger than stated, and a Block larger than the level allows.
    let (start, one) = pieces(&file(&head(0, 1), &units(1)));
    let small = file(&head(one[0].len() as u64 - 1, 1), &[]);
    std::fs::write(&path, by_hand(&small, &[(0, &one[0])])).unwrap();
    assert!(!opy(&["info", input]).status.success());
    let filler = block(20, &vec![0; 3_072_000]);
    let large = [&one[0][..], &filler].concat();
    std::fs::write(&path, by_hand(&start, &[(0, &large)])).unwrap();
    let refused = opy(&["info", input]);
    assert!(message(&refused).contains("too large"), "{}", message(&refused));
    // That is no damage, even behind a good unit.
    std::fs::write(&path, by_hand(&start, &[(0, &one[0]), (2, &large)])).unwrap();
    let (samples, code, messages) = decode_all(&folder, input, 0);
    assert!(code == Some(1) && messages.contains("too large"), "{messages}");
    assert!(samples.len() == 100 && !messages.contains("lost"), "{messages}");
    std::fs::remove_dir_all(folder).unwrap();
}

/// The number of a track in a Block may be damaged. The unit is then lost, and at the end
/// of a track without a stated length, nothing else would tell.
#[test]
fn a_block_of_no_declared_track_is_not_passed_over() {
    let folder = folder("undeclared");
    let path = folder.join("track.mka");
    let input = path.to_str().unwrap();
    let stated = vector("plain");
    let unstated = without_length(&stated);
    let samples = decode(&stated).unwrap().swap_remove(0);
    let size = head_of(&stated).unit_size;
    const SAYS: &str = "a Block of a track that the file does not declare";
    for file in [&stated, &unstated] {
        let (start, units) = pieces(file);
        let last = units.len() - 1;
        for lost in [0, 1, last] {
            // As a SimpleBlock and in a BlockGroup.
            for grouped in [false, true] {
                let cluster = |(index, unit): (usize, &Vec<u8>)| {
                    let number = if index == lost { 0x83 } else { 0x81 };
                    let block = [&[number, 0, 0, 0x80], &unit[..]].concat();
                    let block = match grouped {
                        true => element(&[0xA0], &element(&[0xA1], &block)),
                        false => element(&[0xA3], &block),
                    };
                    in_cluster(146 * index as u64, &block)
                };
                let clusters = units.iter().enumerate().flat_map(cluster).collect::<Vec<_>>();
                std::fs::write(&path, around(&start, &clusters)).unwrap();
                for command in ["info", "hash"] {
                    let output = opy(&[command, input]);
                    assert!(!output.status.success(), "{command}, {lost}");
                    assert!(message(&output).contains(SAYS), "{}", message(&output));
                }
                assert!(extracted(&folder, input).unwrap_err().contains(SAYS));
                assert!(first_element(&folder, input, None).unwrap_err().contains(SAYS));

                // What is asked for is behind it, or may be it.
                if lost < last {
                    let (found, _) = first_element(&folder, input, last).unwrap();
                    assert!(found == samples[last * size..]);
                }
                let refused = first_element(&folder, input, lost).unwrap_err();
                let what = format!("holds no unit {lost} that can be read, and one that cannot");
                assert!(refused.contains(&what) && refused.contains(SAYS), "{refused}");

                // The rest can still be had, and the loss is told.
                let (found, code, messages) = decode_all(&folder, input, 0);
                assert!(
                    code == Some(2) && messages.contains(&format!("1 Blocks{}", &SAYS[7..])),
                    "{messages}"
                );
                let is_known = lost < last || file == &stated;
                let end = if is_known { samples.len() } else { last * size };
                let mut expected = samples[..end].to_vec();
                expected[(lost * size).min(end)..((lost + 1) * size).min(end)].fill(0);
                assert!(found == expected, "{lost}, {} samples", found.len());
                assert_eq!(messages.contains("the length is not stated"), file == &unstated);
            }
        }
    }
    std::fs::remove_dir_all(folder).unwrap();
}

/// Section 11 of the bitstream: what is lost is silent, in its place.
#[test]
fn a_damaged_track_can_be_decoded() {
    let folder = folder("keep-going");
    let path = folder.join("track.mka");
    let input = path.to_str().unwrap();
    let file = vector("plain");
    let all = decode(&file).unwrap();
    let samples = &all[0];
    let (start, mut units) = pieces(&file);
    let decode = |lost: std::ops::Range<usize>| {
        let out = folder.join("decoded");
        let _ = std::fs::remove_dir_all(&out);
        let options = ["--raw", "--keep-going", "--elements", "0", "--out", out.to_str().unwrap()];
        let output = opy(&[&["decode", input], &options[..]].concat());
        let bytes = std::fs::read(out.join("element-000.pcm")).unwrap();
        let mut expected = samples.clone();
        expected[lost].fill(0);
        assert!(bytes == expected.iter().flat_map(|s| s.to_le_bytes()).collect::<Vec<_>>());
        (output.status.code(), message(&output))
    };
    let blocks = |units: &[Vec<u8>], but: usize| -> Vec<u8> {
        let kept = units.iter().enumerate().filter(|(index, _)| *index != but);
        by_hand(&start, &kept.map(|(i, unit)| (146 * i as u64, &unit[..])).collect::<Vec<_>>())
    };
    std::fs::write(&path, blocks(&units, 9)).unwrap();
    assert_eq!(decode(0..0).0, Some(0));
    // A Block that is not there, and one that is damaged.
    std::fs::write(&path, blocks(&units, 2)).unwrap();
    let (code, messages) = decode(14_000..21_000);
    assert!(code == Some(2) && messages.contains("samples 14000 to 20999"), "{messages}");
    units[1][3] ^= 1;
    std::fs::write(&path, blocks(&units, 9)).unwrap();
    assert_eq!(decode(7000..14_000).0, Some(2));
    // The end of the file is missing.
    units[1][3] ^= 1;
    let mut cut = blocks(&units, 9);
    cut.truncate(cut.len() - 10);
    std::fs::write(&path, cut).unwrap();
    let (code, messages) = decode(28_000..samples.len());
    assert!(code == Some(2) && messages.contains("ends too early"), "{messages}");

    // A unit over two Blocks is not put together again: the end is lost.
    let (one, rest) = units[1].split_at(units[1].len() - 50);
    let split = [&units[0][..], one, rest, &units[2], &units[3], &units[4]];
    let at = |blocks: &[(u64, &[u8])]| std::fs::write(&path, by_hand(&start, blocks)).unwrap();
    let times = [0, 146, 146, 292, 438, 583];
    at(&times.into_iter().zip(split).collect::<Vec<_>>());
    let (code, messages) = decode(0..0); // of element 0, which is whole in the first
    assert!(code == Some(2) && messages.contains("2 damaged Blocks"), "{messages}");
    let last = decode_all(&folder, input, 4).0;
    let expected = &all[4];
    assert!(last[..7000] == expected[..7000] && last[14_000..] == expected[14_000..]);
    assert!(last[7000..14_000].iter().all(|&sample| sample == 0));

    // Damage that no inner check sees: all of the unit is lost, whatever follows
    // it in the Block.
    let filler = block(20, b"to be skipped");
    let mut broken_filler = filler.clone();
    broken_filler[5] ^= 1;
    let wrong_check = |unit: &[u8]| {
        let mut unit = unit.to_vec();
        *unit.last_mut().unwrap() ^= 1;
        unit
    };
    let wrong_length = |unit: &[u8]| {
        let mut unit = unit.to_vec();
        unit[1] ^= 4;
        unit
    };
    for damaged in [wrong_check(&units[1]), wrong_length(&units[1])] {
        for rest in [&[][..], &filler, &[&filler[..], &filler].concat(), &broken_filler] {
            let one = [&damaged[..], rest].concat();
            // A wrong length before damage that it does not explain: both are seen.
            if damaged[1] != units[1][1] && rest == broken_filler {
                continue;
            }
            at(&[
                (0, &units[0]),
                (146, &one),
                (292, &units[2]),
                (438, &units[3]),
                (583, &units[4]),
            ]);
            let (code, messages) = decode(7000..14_000);
            assert!(code == Some(2) && messages.contains("every element"), "{messages}");
        }
    }
    // A good unit before a damaged block to be skipped.
    let one = [&units[1][..], &broken_filler].concat();
    at(&[(0, &units[0]), (146, &one), (292, &units[2]), (438, &units[3]), (583, &units[4])]);
    let (code, messages) = decode(0..0);
    assert!(code == Some(2) && messages.contains("1 damaged Blocks"), "{messages}");

    // Joined tracks: what goes back is left out, and that is said.
    let joined = |indexes: &[usize], times: &dyn Fn(u64) -> u64| {
        let blocks = (0..).zip(indexes).map(|(i, &unit)| (times(i), &units[unit][..]));
        at(&blocks.collect::<Vec<_>>());
    };
    joined(&[0, 1, 2, 3, 4, 0, 1], &|i| 146 * i);
    let (code, messages) = decode(0..0);
    assert!(code == Some(2) && messages.contains("left out: 2 units"), "{messages}");
    joined(&[2, 3, 4, 0, 1], &|i| 146 * i);
    let (code, messages) = decode(0..14_000);
    assert!(code == Some(2) && messages.contains("left out: 2 units"), "{messages}");
    // A gap in time only: nothing is lost.
    joined(&[0, 1, 2, 3, 4], &|i| 146 * i + 4700 * (i / 3));
    let (code, messages) = decode(0..0);
    assert!(
        code == Some(0) && messages.contains("not where their number or time says, 1 times"),
        "{messages}"
    );

    // What breaks the rules under right checks is no damage.
    let two = units[1..3].concat();
    let skipped = [&block(20, b"early")[..], &units[1]].concat();
    for wrong in [two, skipped] {
        at(&[(0, &units[0]), (146, &wrong), (438, &units[3])]);
        let out = folder.join("decoded");
        let _ = std::fs::remove_dir_all(&out);
        let output =
            opy(&["decode", input, "--raw", "--keep-going", "--out", out.to_str().unwrap()]);
        assert!(output.status.code() == Some(1) && message(&output).contains("misplaced"));
        let bytes = std::fs::read(out.join("element-000.pcm")).unwrap();
        assert_eq!(bytes.len(), 4 * 7000); // what comes before it
    }
    std::fs::remove_dir_all(folder).unwrap();
}

/// The unit with another number and place, for this H, as section 12 of the bitstream
/// asks. Without `inside`, the blocks inside keep the checks that they had.
fn numbered(unit: &[u8], index: u64, start: u64, identity: &[u8], inside: bool) -> Vec<u8> {
    let (fields, _, end) = unit_fields(unit).unwrap();
    let after = uv_at(unit, uv_at(unit, fields).unwrap().0).unwrap().0;
    let mut out = raw_unit(&[&uvs(&[index, start]), &unit[after..end - 4]].concat());
    if inside {
        seal(&mut out, identity);
    } else {
        let (fields, end, _) = unit_fields(&out).unwrap();
        let check = crc16_from(crc16(identity), &out[fields..end]);
        out[end..end + 2].copy_from_slice(&check.to_le_bytes());
        seal_block(&mut out, identity);
    }
    [&out, &unit[end..]].concat()
}

/// One stream made from joined tracks (section 3), one of which has another H. No
/// sound is coded again, and damage in it costs no more than in any other stream.
#[test]
fn joined_tracks_become_one_stream() {
    let folder = folder("one stream");
    let at = |name: &str| folder.join(name).to_str().unwrap().to_string();
    let (file, input) = (at("stream.opy"), at("track.mka"));
    let first = vector("plain");
    let samples = decode(&first).unwrap();
    let mut parts = Parts::of(&first);
    let level = parts.head.pop().unwrap();
    parts.head.push(level ^ 1);
    let second = parts.write();
    assert_ne!(first_head(&first).level, first_head(&second).level);

    // The units, read from a track that goes back, then from one with another H.
    let mut units = Vec::new();
    for (stream, indexes) in [(&first, &[2, 3, 4, 0][..]), (&second, &[1, 2])] {
        let (start, mut all) = pieces(stream);
        // What follows a unit is outside it, and keeps its check.
        all[2].extend(block(20, b"to be skipped"));
        let blocks: Vec<_> = (0..).zip(indexes).map(|(i, &u)| (146 * i, &all[u][..])).collect();
        let mut track = opy_matroska::Reader::open(Cursor::new(by_hand(&start, &blocks))).unwrap();
        while let Some(block) = track.next_block().unwrap() {
            units.push(block.data.to_vec());
        }
    }
    let size = first_head(&first).unit_size;
    let places = [2, 3, 4, 0, 1, 2].map(|u| u * size..samples[0].len().min((u + 1) * size));
    let mut starts = vec![0];
    for place in &places {
        starts.push(starts.last().unwrap() + place.len());
    }
    let expected = |element: usize| -> Vec<i32> {
        places.iter().flat_map(|place| &samples[element][place.clone()]).copied().collect()
    };

    // HEAD of the first one, with the new `total` and without `largest_unit`.
    let mut head = Parts::of(&first).head;
    let total = (0..7).fold(0, |at, _| uv_at(&head, at).unwrap().0);
    let after = uv_at(&head, uv_at(&head, total).unwrap().0).unwrap().0;
    head.splice(total..after, uvs(&[starts[6] as u64, 0]));
    let id = identity(&head).unwrap();
    let write = |units: &[Vec<u8>]| {
        let stream = [&b"OPY1"[..], &block(1, &head), &units.concat()].concat();
        std::fs::write(&file, &stream).unwrap();
        let start = &stream[..4 + block(1, &head).len()];
        let time = |i: usize| (starts[i] as u64 * 1000 + 24_000) / 48_000;
        let blocks: Vec<_> = units.iter().enumerate().map(|(i, u)| (time(i), &u[..])).collect();
        std::fs::write(&input, by_hand(start, &blocks)).unwrap();
        stream
    };
    let renumber = |inside: bool| -> Vec<Vec<u8>> {
        let place =
            |(i, unit): (usize, &Vec<u8>)| numbered(unit, i as u64, starts[i] as u64, &id, inside);
        units.iter().enumerate().map(place).collect()
    };

    let good = renumber(true);
    let stream = write(&good);
    assert!(decode(&stream).unwrap() == (0..5).map(expected).collect::<Vec<_>>());
    assert!(extracted(&folder, &input).unwrap() == stream);
    for input in [&file, &input] {
        let (found, messages) = first_element(&folder, input, None).unwrap();
        assert!(found == expected(0) && !messages.contains("breaks"), "{messages}");
        for element in 0..5 {
            let (found, code, messages) = decode_all(&folder, input, element);
            assert!(found == expected(element) && code == Some(0), "{messages}");
        }
    }

    // On both sides of the change of H, one sound is damaged, or is that of the unit
    // before it, whole: the others are heard, so their checks are right.
    let first_sound = |unit: &[u8]| {
        let from = unit_fields(unit).unwrap().1 + 2;
        let (at, _) = uv_at(unit, from).unwrap();
        let (at, length) = uv_at(unit, at).unwrap();
        (from..at + length as usize + 2, usize::from(unit[at]))
    };
    for damaged in [3, 4, 5] {
        let (place, element) = first_sound(&good[damaged]);
        let before = &good[damaged - 1];
        let mut flipped = good[damaged].clone();
        flipped[place.end - 10] ^= 1;
        let mut moved = good[damaged].clone();
        moved.splice(place, before[first_sound(before).0].iter().copied());
        for unit in [flipped, moved] {
            let mut units = good.clone();
            units[damaged] = unit;
            write(&units);
            for input in [&file, &input] {
                // The length of the unit is wrong too if the other sound has its own.
                assert!(first_element(&folder, input, None).is_err());
                for other in 0..5 {
                    let mut expected = expected(other);
                    if other == element {
                        expected[starts[damaged]..starts[damaged + 1]].fill(0);
                    }
                    let (found, code, messages) = decode_all(&folder, input, other);
                    assert!(found == expected && code == Some(2), "{damaged} {other}: {messages}");
                }
            }
        }
    }

    // A tool that forgets the checks inside writes no valid stream: under a right
    // `check` that is a defect, which stops a tolerant player too.
    write(&renumber(false));
    for input in [&file, &input] {
        let refused = first_element(&folder, input, None).unwrap_err();
        assert!(refused.contains("damaged block (type 5): wrong check"), "{refused}");
        let (found, code, messages) = decode_all(&folder, input, 0);
        assert!(found.is_empty() && code == Some(1), "{messages}");
        assert!(messages.contains("damaged block (type 5): wrong check"), "{messages}");
    }
    std::fs::remove_dir_all(folder).unwrap();
}

/// Decodes with `--keep-going --try`: one element, the exit code and the messages.
fn decode_all(folder: &Path, input: &str, element: usize) -> (Vec<i32>, Option<i32>, String) {
    let out = folder.join("all");
    let _ = std::fs::remove_dir_all(&out);
    let options = ["--raw", "--keep-going", "--try", "--out", out.to_str().unwrap()];
    let output = opy(&[&["decode", input], &options[..]].concat());
    let bytes = std::fs::read(out.join(format!("element-{element:03}.pcm"))).unwrap_or_default();
    let samples = bytes.chunks(4).map(|s| i32::from_le_bytes(s.try_into().unwrap())).collect();
    (samples, output.status.code(), message(&output))
}

/// `--keep-going` is for damage. Anything else stops it, and is what it reports.
#[test]
fn defects_stop_a_damaged_track_too() {
    let folder = folder("defects");
    let path = folder.join("track.mka");
    let input = path.to_str().unwrap();
    let file = vector("plain");
    let (start, units) = pieces(&file);
    let with_flags =
        |flags: u8, unit: &[u8]| element(&[0xA3], &[&[0x81, 0, 0, flags], unit].concat());
    let state = element(&[0xA1], &[&[0x81, 0, 0, 0], &units[0][..]].concat());
    let state = element(&[0xA0], &[state, element(&[0xA4], b"new")].concat());
    let two = with_flags(0x80, &units[..2].concat());
    let motion: Vec<_> =
        (0..5).map(|element| audio(element, &[])).chain([block(4, &[0])]).collect();
    let head = identity(&Parts::of(&file).head).unwrap();
    let mut motion = unit(0, 0, 7000, 0, &motion);
    seal(&mut motion, &head);
    for (wrong, says) in [
        (two, "misplaced"),
        (with_flags(0x82, &units[0]), "lacing"),
        (state, "CodecState"),
        (with_flags(0x80, &motion), "without a programme"),
        (with_flags(0x80, &vec![0; (16 << 20) + 1]), "too large"),
    ] {
        for before in [0, 1] {
            let good: Vec<u8> =
                (0..before).flat_map(|i| in_cluster(0, &with_flags(0x80, &units[i]))).collect();
            let elements = [&good[..], &in_cluster(146, &wrong)].concat();
            std::fs::write(&path, around(&start, &elements)).unwrap();
            let (samples, code, messages) = decode_all(&folder, input, 0);
            assert!(code == Some(1) && messages.contains(says), "{says}: {messages}");
            // Nothing is said of what was not read.
            assert!(!messages.contains("lost") && !messages.contains("nothing"), "{messages}");
            assert_eq!(samples.len(), 7000 * before);
        }
    }
    std::fs::remove_dir_all(folder).unwrap();
}

/// Two recordings may have the same HEAD: nothing links their numbers. `--keep-going`
/// plays each unit of the second one that begins after the end of the first, where
/// its samples say.
#[test]
fn numbers_of_another_recording() {
    let folder = folder("two recordings");
    let path = folder.join("track.mka");
    let input = path.to_str().unwrap();
    let head = uvs(&[1, 0, 48_000, 24, 4800, 4800, 160, 0, 0, 1, 0, 0, 1]);
    let sound = |index, start| unit(index, start, 100, 0, &[audio(0, &[])]);
    let (start, first) = pieces(&common::file(&head, &[sound(0, 0), sound(1, 100)]));
    let id = identity(&head).unwrap();
    // The number goes back, goes on too far, or is taken for two units at once.
    for (index, place, lost) in [(1, 4800, 4600), (900, 201, 1), (2, 48_000, 47_800), (7, 200, 0)] {
        let mut other = sound(index, place);
        seal(&mut other, &id);
        std::fs::write(&path, by_hand(&start, &[(0, &first[0]), (2, &first[1]), (1000, &other)]))
            .unwrap();
        assert_eq!(first_element(&folder, input, None).unwrap().0.len(), 300);
        let (samples, code, messages) = decode_all(&folder, input, 0);
        assert!(code == Some(if lost > 0 { 2 } else { 0 }), "{messages}");
        assert_eq!(samples.len(), 300 + lost);
        assert!(messages.contains("not where their number or time says, 1 times"), "{messages}");
        assert_eq!(messages.contains("lost: samples 200 to"), lost > 0, "{messages}");
    }
    std::fs::remove_dir_all(folder).unwrap();
}

/// Each within 2 ms of its place in the run, but 4 ms after the end of the Block
/// before: a player leaves a gap there, which no `.opy` file can keep.
#[test]
fn a_gap_within_a_run_is_told() {
    let folder = folder("small gap");
    let path = folder.join("track.mka");
    let input = path.to_str().unwrap();
    let head = uvs(&[1, 0, 48_000, 24, 4800, 4800, 160, 14_400, 0, 1, 0, 0, 1]);
    let units: Vec<_> =
        (0..3).map(|index| unit(index, index * 4800, 4800, 0, &[audio(0, &[])])).collect();
    let (start, units) = pieces(&common::file(&head, &units));
    let write = |times: [u64; 3]| {
        let blocks: Vec<_> = times.into_iter().zip(units.iter().map(|unit| &unit[..])).collect();
        std::fs::write(&path, by_hand(&start, &blocks)).unwrap();
    };
    write([0, 98, 202]);
    let (_, messages) = first_element(&folder, input, None).unwrap();
    assert!(messages.contains("from unit 0 to unit 2, 1 breaks"), "{messages}");
    let (_, code, messages) = decode_all(&folder, input, 0);
    assert!(
        code == Some(0) && messages.contains("not where their number or time says, 1 times"),
        "{messages}"
    );
    assert!(extracted(&folder, input).unwrap_err().contains("a gap or an overlap"));
    write([0, 98, 198]);
    assert_eq!(first_element(&folder, input, None).unwrap().1, "");
    assert_eq!(decode_all(&folder, input, 0).2, "");
    assert!(extracted(&folder, input).is_ok());
    std::fs::remove_dir_all(folder).unwrap();
}

/// Section 3, the last case of the table, made with mkvmerge: it warns, and
/// writes the file with the first `CodecPrivate`.
#[test]
fn joined_with_another_stream() {
    if !all_present(&["mkvmerge"]) {
        return;
    }
    let folder = folder("streams");
    let at = |name: &str| folder.join(name).to_str().unwrap().to_string();
    let joined = at("joined.mka");
    let join = |first: &[u8], second: &[u8]| {
        let (one, two) = (at("one.mka"), at("two.mka"));
        std::fs::write(&one, wrapped(first)).unwrap();
        std::fs::write(&two, wrapped(second)).unwrap();
        let arguments = ["--ui-language", "en_US", "-o", &joined, &one, "+", &two];
        let text = run_to(1, "mkvmerge", &arguments);
        assert!(text.contains("private data does not match"), "{text}");
    };
    let samples = |file: &[u8]| decode(file).unwrap().swap_remove(0);
    let given = || {
        let bytes = std::fs::read(folder.join("decoded/element-000.pcm")).unwrap();
        bytes.chunks(4).map(|s| i32::from_le_bytes(s.try_into().unwrap())).collect::<Vec<_>>()
    };

    // Same sample rate, elements, unit size and length; other filters.
    let (plain, filters) = (vector("plain"), vector("filters"));
    for (first, second) in [(&plain, &filters), (&filters, &plain)] {
        join(first, second);
        let expected = samples(first);
        for from in [0, 3] {
            let refused = first_element(&folder, &joined, from).unwrap_err();
            assert!(refused.contains("damaged, or from a stream with other settings"), "{refused}");
            // Everything before the join, and nothing after it.
            assert!(given() == expected[from * 7000..]);
        }
        for command in ["info", "hash", "bench"] {
            let refused = opy(&[command, &joined]);
            assert_eq!(refused.status.code(), Some(1), "{command}");
            assert!(message(&refused).contains("other settings"), "{}", message(&refused));
        }
        assert!(extracted(&folder, &joined).unwrap_err().contains("other settings"));
    }

    // Only the length differs: the units are not told apart, and give their own
    // samples as long as they are within that of the first HEAD.
    let (long, short) = (stream_of(&[7000; 5]), stream_of(&[7000, 100, 7000]));
    join(&long, &short);
    let (found, messages) = first_element(&folder, &joined, None).unwrap();
    assert!(found == [samples(&long), samples(&short)].concat());
    assert!(messages.contains("from unit 0 to unit 2, 1 breaks"), "{messages}");
    assert!(extracted(&folder, &joined).unwrap_err().contains("cut or joined"));
    join(&short, &long);
    let refused = first_element(&folder, &joined, None).unwrap_err();
    assert!(refused.contains("7000") && !refused.contains("other settings"), "{refused}");
    assert!(given() == [&samples(&short)[..], &samples(&long)[..2 * 7000]].concat());
    std::fs::remove_dir_all(folder).unwrap();
}

/// Section 5, with the programs themselves.
#[test]
fn next_to_a_picture() {
    if !all_present(&["mkvmerge", "mkvinfo", "mkvpropedit", "ffmpeg"]) {
        return;
    }
    let folder = folder("picture");
    let at = |name: &str| folder.join(name).to_str().unwrap().to_string();
    let (film, sound, both) = (at("film.mkv"), at("sound.mka"), at("both.mkv"));

    // Forty units, over 5.8 s: the vector repeated with other numbers.
    let file = stream_of(&[7000; 40]);
    let samples = decode(&file).unwrap().swap_remove(0);
    std::fs::write(&sound, wrapped(&file)).unwrap();
    let complaints = |text: String| text.to_lowercase().contains("error");
    assert!(!complaints(run("mkvinfo", &["--ui-language", "en_US", "--all", &sound])));

    let sources = ["-f", "lavfi", "-i", "testsrc=d=8:s=64x48", "-f", "lavfi", "-i", "sine=d=8"];
    let codecs = ["-c:v", "ffv1", "-g", "25", "-c:a", "flac", &film];
    run("ffmpeg", &[&["-v", "error"], &sources[..], &codecs].concat());
    run("mkvmerge", &["-o", &both, &film, "--default-track-flag", "0:no", &sound]);

    // Our track, and the others.
    assert!(extracted(&folder, &both).unwrap() == file);
    for from in [0, 1, 17, 39] {
        let (found, _) = first_element(&folder, &both, from).unwrap();
        assert!(found == samples[from * 7000..]);
    }
    let others = ["-map", "0:v", "-map", "0:a:0", "-f", "null", "-"];
    run("ffmpeg", &[&["-v", "error", "-i", &both], &others[..]].concat());
    if present("mpv") {
        let quiet = ["--no-config", "--vo=null", "--ao=null", "--untimed", "--frames=10"];
        let text = run("mpv", &[&quiet[..], &[&both]].concat());
        assert!(text.contains("VO:") && text.contains("AO:"), "{text}");
    }

    // Moved later, the track keeps its content.
    let (moved, copy) = (at("moved.mkv"), at("copy.mkv"));
    run("mkvmerge", &["-o", &moved, &film, "--sync", "0:1500", &sound]);
    assert!(extracted(&folder, &moved).unwrap() == file);
    let info = String::from_utf8(opy(&["info", &moved]).stdout).unwrap();
    assert!(info.contains("starting at 1.500 s"), "{info}");

    // Another language, first in place and then with a name too long for that.
    run("mkvpropedit", &[&sound, "--edit", "track:a1", "--set", "language=fr-CA"]);
    assert!(extracted(&folder, &sound).unwrap() == file);
    let name = format!("name={}", "long ".repeat(1000));
    run("mkvpropedit", &[&sound, "--edit", "track:a1", "--set", &name]);
    assert!(extracted(&folder, &sound).unwrap() == file);

    // Track and title without room, then chapters that take the room of the
    // SeekHead: it moves behind the
    // Clusters with them, and one in front leads to it.
    let chapter = |i: u32| {
        let name = format!("<ChapterString>{}</ChapterString>", "long ".repeat(20));
        let start = format!("<ChapterTimeStart>00:00:0{}.{i:03}</ChapterTimeStart>", i / 10);
        format!("<ChapterAtom>{start}<ChapterDisplay>{name}</ChapterDisplay></ChapterAtom>")
    };
    let chapters: String = (0..36).map(chapter).collect();
    let chapters = format!("<Chapters><EditionEntry>{chapters}</EditionEntry></Chapters>");
    let (edited, xml) = (at("edited.mkv"), at("chapters.xml"));
    std::fs::write(&xml, format!("<?xml version=\"1.0\"?>{chapters}")).unwrap();
    std::fs::copy(&both, &edited).unwrap();
    let title = format!("title={}", "long ".repeat(1200));
    let name = format!("name={}", "long ".repeat(1200));
    run("mkvpropedit", &[&edited, "--edit", "track:a2", "--set", &name]);
    run("mkvpropedit", &[&edited, "--edit", "info", "--set", &title]);
    run("mkvpropedit", &[&edited, "--chapters", &xml]);
    let layout = run("mkvinfo", &["--ui-language", "en_US", "--all", &edited]);
    assert!(layout.contains("(KaxSeekHead)"), "{layout}");
    assert!(extracted(&folder, &edited).unwrap() == file);
    let (found, _) = first_element(&folder, &edited, 17).unwrap();
    assert!(found == samples[17 * 7000..]);

    // Cut at a picture, then joined again: every unit, once, but mkvmerge
    // leaves a gap between the two parts.
    let no_sound = ["-A", &film, &sound];
    run("mkvmerge", &[&["-o", &copy, "--split", "parts:3s-6s"], &no_sound[..]].concat());
    let (found, messages) = first_element(&folder, &copy, None).unwrap();
    let first = 40 - found.len() / 7000; // the cut goes to the end of the sound
    assert!(found == samples[first * 7000..]);
    assert!(first > 0 && messages.contains(&format!("from unit {first} to")), "{messages}");

    run("mkvmerge", &[&["-o", &at("part.mkv"), "--split", "3s"], &no_sound[..]].concat());
    let (one, two, joined) = (at("part-001.mkv"), at("part-002.mkv"), at("joined.mkv"));
    run("mkvmerge", &["-o", &joined, &one, "+", &two]);
    let (found, messages) = first_element(&folder, &joined, None).unwrap();
    assert!(found == samples);
    assert!(messages.contains("from unit 0 to unit 39, 1 breaks"), "{messages}");
    assert!(extracted(&folder, &joined).unwrap_err().contains("a gap or an overlap"));
    std::fs::remove_dir_all(folder).unwrap();
}
