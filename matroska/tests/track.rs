// SPDX-License-Identifier: Apache-2.0
// Copyright 2026 The OPY format authors

//! Files written and read back, and files that no one should write.

use opy_matroska::{
    largest_block, track_language, Error, Reader, Track, UnitTooLarge, Writer, CODEC_ID,
    MAX_CODEC_PRIVATE,
};
use std::io::{self, Cursor, Read, Seek, SeekFrom, Write};
use std::slice::from_ref;

/// An element: ID as in the RFC, size on eight bytes.
fn element(id: u32, data: &[u8]) -> Vec<u8> {
    [&id_bytes(id)[..], &(1 << 56 | data.len() as u64).to_be_bytes(), data].concat()
}

fn id_bytes(id: u32) -> Vec<u8> {
    id.to_be_bytes().into_iter().skip_while(|&byte| byte == 0).collect()
}

/// An element that states a size of its own.
fn stating(id: u32, size: u64, data: &[u8]) -> Vec<u8> {
    [&id_bytes(id)[..], &(1 << 56 | size).to_be_bytes(), data].concat()
}

const UNKNOWN: u64 = (1 << 56) - 1;
const SEGMENT: u32 = 0x1853_8067;
const CLUSTER: u32 = 0x1F43_B675;
const SEEK_HEAD: u32 = 0x114D_9B74;
const INFO: u32 = 0x1549_A966;
const TRACKS: u32 = 0x1654_AE6B;
const CUES: u32 = 0x1C53_BB6B;

fn ebml() -> Vec<u8> {
    element(0x1A45_DFA3, &element(0x4282, b"matroska"))
}

fn entry(number: u8, codec: &str, more: &[u8]) -> Vec<u8> {
    let codec = element(0x86, codec.as_bytes());
    element(
        0xAE,
        &[&element(0xD7, &[number])[..], &codec, &element(0x63A2, b"start"), more].concat(),
    )
}

/// An Info that states no tick: a millisecond.
fn info() -> Vec<u8> {
    element(INFO, b"")
}

/// A picture track 1, and ours as track 2.
fn only_tracks() -> Vec<u8> {
    element(TRACKS, &[entry(1, "V_TEST", &[]), entry(2, CODEC_ID, &[])].concat())
}

/// What a file needs before its Clusters.
fn tracks() -> Vec<u8> {
    [info(), only_tracks()].concat()
}

/// A file as a live recording: the size of the Segment is unknown.
fn live(segment: &[Vec<u8>]) -> Vec<u8> {
    [ebml(), stating(SEGMENT, UNKNOWN, &segment.concat())].concat()
}

/// An entry of a SeekHead.
fn seek_to(id: u32, position: usize) -> Vec<u8> {
    let position = element(0x53AC, &(position as u64).to_be_bytes());
    element(0x4DBB, &[element(0x53AB, &id.to_be_bytes()), position].concat())
}

/// Cues with one point, at time 0.
fn cues(position: u64) -> Vec<u8> {
    let positions = element(0xB7, &element(0xF1, &position.to_be_bytes()));
    element(CUES, &element(0xBB, &[element(0xB3, &[0]), positions].concat()))
}

fn malformed<T>(result: Result<T, Error>) -> bool {
    matches!(result, Err(Error::Malformed(_)))
}

fn block(track: u8, time: i16, flags: u8, data: &[u8]) -> Vec<u8> {
    let [high, low] = time.to_be_bytes();
    [&[0x80 | track, high, low, flags], data].concat()
}

fn simple(track: u8, time: i16, data: &[u8]) -> Vec<u8> {
    element(0xA3, &block(track, time, 0x80, data))
}

fn cluster(time: u16, blocks: &[Vec<u8>]) -> Vec<u8> {
    element(CLUSTER, &[element(0xE7, &time.to_be_bytes()), blocks.concat()].concat())
}

fn file(segment: &[Vec<u8>]) -> Vec<u8> {
    [ebml(), element(SEGMENT, &segment.concat())].concat()
}

fn read(file: &[u8]) -> Result<Vec<(i64, Vec<u8>)>, Error> {
    let mut reader = Reader::open(Cursor::new(file))?;
    rest(&mut reader)
}

fn rest(reader: &mut Reader<Cursor<&[u8]>>) -> Result<Vec<(i64, Vec<u8>)>, Error> {
    let mut blocks = Vec::new();
    while let Some(block) = reader.next_block()? {
        blocks.push((block.time / 1_000_000, block.data.to_vec()));
    }
    Ok(blocks)
}

/// A stream of units of `unit_size` samples whose content is their number.
fn written(sample_rate: u32, unit_size: u64, total: u64) -> Vec<u8> {
    let track = Track {
        codec_private: b"the start",
        sample_rate,
        bit_depth: 24,
        unit_size,
        level: 0,
        start: 0,
        language: "und",
        application: "test",
    };
    let mut writer = Writer::new(Cursor::new(Vec::new()), &track).unwrap();
    for first in (0..total).step_by(unit_size as usize) {
        let unit = (first / unit_size).to_le_bytes();
        writer.write_unit(&unit, unit_size.min(total - first)).unwrap();
    }
    writer.finish().unwrap().into_inner()
}

#[test]
fn what_is_written_comes_back() {
    // 44.1 kHz: neither units nor clusters fall on ticks. Then units far
    // longer than a cluster, and a stream shorter than a unit.
    for (rate, unit, total) in
        [(44_100, 7000, 1_000_000), (8000, 960_000, 2_000_000), (48_000, 48_000, 5)]
    {
        let file = written(rate, unit, total);
        let mut reader = Reader::open(Cursor::new(&file[..])).unwrap();
        assert_eq!(reader.codec_private(), b"the start");
        let blocks = rest(&mut reader).unwrap();
        let expected: Vec<_> = (0..total.div_ceil(unit))
            .map(|i| {
                let exact = (i * unit) as f64 * 1000. / f64::from(rate);
                (exact.round() as i64, i.to_le_bytes().to_vec())
            })
            .collect();
        assert_eq!(blocks, expected);
        // It is at the end, and stays there.
        assert!(reader.next_block().unwrap().is_none());

        // The Cues lead near the target, never after it.
        for (time, _) in &expected {
            reader.seek(time * 1_000_000).unwrap();
            let found = reader.next_block().unwrap().unwrap().time / 1_000_000;
            assert!((time - 1000..=*time).contains(&found), "{found} for {time}");
        }
        reader.rewind().unwrap();
        reader.unread(); // nothing has been read since
        let first = reader.next_block().unwrap().unwrap().data.to_vec();
        reader.unread();
        assert_eq!(reader.next_block().unwrap().unwrap().data, first);
        reader.unread();
        assert_eq!(rest(&mut reader).unwrap(), expected);
    }
}

#[test]
fn the_writer_refuses_what_the_track_cannot_say() {
    let track = |unit_size, codec_private| Track {
        codec_private,
        sample_rate: 48_000,
        bit_depth: 24,
        unit_size,
        level: 0,
        start: 0,
        language: "und",
        application: "test",
    };
    let new = |track: &Track| Writer::new(Cursor::new(Vec::new()), track);
    assert!(new(&track(0, b"")).is_err());
    let long = vec![0; MAX_CODEC_PRIVATE + 1];
    assert!(new(&track(48, &long)).is_err());

    let mut writer = new(&track(48, b"start")).unwrap();
    assert!(writer.write_unit(b"", 0).is_err());
    assert!(writer.write_unit(b"", 49).is_err());
    assert!(writer.set_codec_private(b"longer").is_err());
    writer.write_unit(b"", 1).unwrap();
    writer.finish().unwrap();
    assert!(new(&track(48, b"")).unwrap().finish().is_err());

    // 2^40 samples at most.
    let longest = 1 << 32;
    let mut writer = new(&track(longest, b"")).unwrap();
    for _ in 0..(1u64 << 40) / longest {
        writer.write_unit(b"", longest).unwrap();
    }
    assert!(writer.write_unit(b"", 1).is_err());
}

/// The header may state what is only known at the end, on as many bytes. The
/// Duration is that of the units written.
#[test]
fn what_is_known_at_the_end_is_written() {
    let track = Track {
        codec_private: b"size: ???",
        sample_rate: 48_000,
        bit_depth: 24,
        unit_size: 48_000,
        level: 1,
        start: 4800,
        language: "fr",
        application: "test",
    };
    // The file need not be the first thing in the output.
    let mut out = Cursor::new(b"before".to_vec());
    out.set_position(6);
    let mut writer = Writer::new(out, &track).unwrap();
    writer.write_unit(b"a", 48_000).unwrap();
    writer.write_unit(b"b", 24_000).unwrap();
    writer.set_codec_private(b"size: 123").unwrap();
    let file = writer.finish().unwrap().into_inner().split_off(6);
    let reader = Reader::open(Cursor::new(&file[..])).unwrap();
    assert_eq!(reader.codec_private(), b"size: 123");
    assert!(!holds(&file, b"???"));
    assert!(holds(&file, &element(0x4489, &1600f64.to_be_bytes())));
    assert_eq!(read(&file).unwrap(), [(100, b"a".to_vec()), (1100, b"b".to_vec())]);
}

/// The start of the picture clock moves the Blocks; before 0 there is no room.
#[test]
fn start_and_language_are_written() {
    for (start, language, times) in [(4410, "fr-CA", [100, 1100]), (-4410, "mul", [0, 1000])] {
        let track = Track {
            codec_private: b"",
            sample_rate: 44_100,
            bit_depth: 24,
            unit_size: 44_100,
            level: 0,
            start,
            language,
            application: "test",
        };
        let mut writer = Writer::new(Cursor::new(Vec::new()), &track).unwrap();
        writer.write_unit(b"a", 44_100).unwrap();
        writer.write_unit(b"b", 10).unwrap();
        let file = writer.finish().unwrap().into_inner();
        let expected = [(times[0], b"a".to_vec()), (times[1], b"b".to_vec())];
        assert_eq!(read(&file).unwrap(), expected);
        let id = if language == "mul" { 0x0022_B59C } else { 0x0022_B59D };
        let written = element(id, language.as_bytes());
        assert!(file.windows(written.len()).any(|bytes| bytes == written));
    }
}

/// A program that changes a track, and has no room, writes it at the end.
#[test]
fn tracks_and_info_may_come_last() {
    let info = |tick: &[u8]| element(INFO, &element(0x002A_D7B1, tick));
    let clusters = cluster(100, &[simple(2, 0, b"a")]);
    let head = |info: usize, tracks: usize| {
        element(SEEK_HEAD, &[seek_to(INFO, info), seek_to(TRACKS, tracks)].concat())
    };
    let first = head(0, 0).len() + clusters.len();
    // An empty element has the default value, a millisecond.
    for (tick, time) in [(&[0x1E, 0x84, 0x80][..], 200), (&[], 100)] {
        let info = info(tick);
        let head = head(first, first + info.len());
        let moved = file(&[head, clusters.clone(), info, only_tracks()]);
        assert_eq!(read(&moved).unwrap(), [(time, b"a".to_vec())]);
    }
    let lost = file(&[head(first + 1, first), clusters.clone(), only_tracks()]);
    assert!(matches!(read(&lost), Err(Error::Malformed(_))));
    let absent = file(&[clusters, tracks()]);
    assert!(matches!(read(&absent), Err(Error::NoTrack)));
}

#[test]
fn what_is_not_of_the_track_is_told() {
    let told = |segment: &[Vec<u8>]| {
        [file(segment), live(segment)].map(|file| {
            let mut reader = Reader::open(Cursor::new(&file[..])).unwrap();
            rest(&mut reader).unwrap();
            reader.holds_others()
        })
    };
    let alone = [info(), element(TRACKS, &entry(2, CODEC_ID, &[]))].concat();
    let sound = cluster(0, &[simple(2, 0, b"unit")]);
    let void = element(0xEC, &[0; 9]);
    assert_eq!(told(&[alone.clone(), void.clone(), sound.clone(), cues(0), void]), [false; 2]);
    assert_eq!(told(&[tracks(), sound.clone()]), [true; 2]);
    // Chapters, tags and attachments, before and after the sound.
    for id in [0x1043_A770, 0x1254_C367, 0x1941_A469] {
        let other = element(id, b"");
        assert_eq!(told(&[alone.clone(), other.clone(), sound.clone()]), [true; 2]);
        assert_eq!(told(&[alone.clone(), sound.clone(), other]), [true; 2]);
    }
}

#[test]
fn only_our_track_is_read() {
    let group =
        element(0xA0, &[element(0xA1, &block(2, 30, 0, b"b")), element(0x9B, &[5])].concat());
    let clusters = [
        cluster(100, &[simple(1, 0, b"picture"), simple(2, -10, b"a"), group]),
        element(0xEC, &[0; 9]),
        cluster(500, &[simple(1, 0, b"picture")]),
        cluster(600, &[simple(2, 0, b"c")]),
    ];
    let expected = [(90, b"a".to_vec()), (130, b"b".to_vec()), (600, b"c".to_vec())];
    let all = clusters.concat();
    assert_eq!(read(&file(&[tracks(), all.clone()])).unwrap(), expected);

    // Sizes unknown, as in a file written without going back, and another file
    // after it.
    let open: Vec<u8> = [
        stating(CLUSTER, UNKNOWN, &clusters[0][12..]),
        clusters[1].clone(),
        stating(CLUSTER, UNKNOWN, &clusters[2][12..]),
        stating(CLUSTER, UNKNOWN, &clusters[3][12..]),
    ]
    .concat();
    for clusters in [&all, &open] {
        let segment = stating(SEGMENT, UNKNOWN, &[&tracks()[..], clusters].concat());
        let live = [ebml(), segment].concat();
        assert_eq!(read(&live).unwrap(), expected);
        assert_eq!(read(&[&live[..], &live].concat()).unwrap(), expected);
    }
}

#[test]
fn cues_that_lie_do_no_harm() {
    let clusters: Vec<_> = (0..3).map(|i| cluster(i * 100, &[simple(2, 0, &[i as u8])])).collect();
    let before = cues(0).len() + tracks().len();
    let second = (before + clusters[0].len()) as u64;
    for (position, first) in [(second, 1), (second + 1, 0), (0, 0), (u64::MAX, 0), (1 << 40, 0)] {
        let file = file(&[cues(position), tracks(), clusters.concat()]);
        let mut reader = Reader::open(Cursor::new(&file[..])).unwrap();
        reader.seek(250_000_000).unwrap();
        assert_eq!(reader.next_block().unwrap().unwrap().data, [first]);
    }
}

#[test]
fn defects_have_their_errors() {
    let with = |entries: &[Vec<u8>], cluster: Vec<u8>| {
        read(&file(&[info(), element(TRACKS, &entries.concat()), cluster]))
    };
    let ours = || entry(2, CODEC_ID, &[]);
    let good = || cluster(0, &[simple(2, 0, b"a")]);
    assert_eq!(with(&[ours()], good()).unwrap().len(), 1);

    assert!(matches!(read(b""), Err(Error::NotMatroska)));
    assert!(matches!(read(b"OPY1 and more"), Err(Error::NotMatroska)));
    let webm = element(0x1A45_DFA3, &element(0x4282, b"webm"));
    assert!(matches!(read(&webm), Err(Error::NotMatroska)));
    assert!(matches!(with(&[entry(1, "A_FLAC", &[])], good()), Err(Error::NoTrack)));
    // Another version of the format, unless there is a track of this one.
    let draft = || entry(1, "A_OPY0", &[]);
    assert!(matches!(with(&[draft()], good()), Err(Error::OtherVersion(0))));
    assert_eq!(with(&[draft(), ours()], good()).unwrap().len(), 1);
    for name in ["A_OPY", "A_OPYX", "A_OPY10", "V_OPY0"] {
        assert!(matches!(with(&[entry(1, name, &[])], good()), Err(Error::NoTrack)));
    }
    let encoded = entry(2, CODEC_ID, &element(0x6D80, b""));
    assert!(matches!(with(&[encoded], good()), Err(Error::Encoded)));
    let laced = element(0xA3, &block(2, 0, 0x86, b"a"));
    assert!(matches!(with(&[ours()], cluster(0, &[laced])), Err(Error::Laced)));
    let group = |children: &[Vec<u8>]| cluster(0, &[element(0xA0, &children.concat())]);
    let block = element(0xA1, &block(2, 0, 0, b"a"));
    let twice = group(&[block.clone(), block]);
    assert!(matches!(with(&[ours()], twice), Err(Error::Malformed(_))));
    let no_time = element(CLUSTER, &simple(2, 0, b"a"));
    assert!(matches!(with(&[ours()], no_time), Err(Error::Malformed(_))));
    let private = element(0x63A2, &vec![0; MAX_CODEC_PRIVATE + 1]);
    let codec = element(0x86, CODEC_ID.as_bytes());
    let large = element(0xAE, &[element(0xD7, &[2]), codec, private].concat());
    assert!(matches!(with(&[large], good()), Err(Error::TooLarge("CodecPrivate"))));

    // A time that no integer of 64 bits holds.
    let info = element(0x1549_A966, &element(0x002A_D7B1, &[0xFF; 8]));
    let late = element(CLUSTER, &[element(0xE7, &[0xFF; 8]), simple(2, 0, b"a")].concat());
    assert!(matches!(read(&file(&[info, only_tracks(), late])), Err(Error::Malformed(_))));
}

/// A size is compared with what is there before memory is reserved for it.
#[test]
fn stated_sizes_are_not_believed() {
    let time = element(0xE7, &[0]);
    for size in [100, 1 << 28, 1 << 29, 1 << 40, UNKNOWN - 1] {
        let block = stating(0xA3, size, &block(2, 0, 0x80, b"a"));
        // The block passes the end of the cluster.
        let inside = element(CLUSTER, &[&time[..], &block].concat());
        assert!(matches!(read(&file(&[tracks(), inside])), Err(Error::Malformed(_))));
        // Everything around it is large enough, but the file is not.
        let open = stating(CLUSTER, UNKNOWN, &[&time[..], &block].concat());
        let live = [ebml(), stating(SEGMENT, UNKNOWN, &[tracks(), open].concat())].concat();
        let error = read(&live).unwrap_err();
        assert!(matches!(error, Error::Truncated | Error::TooLarge(_)), "{error:?}");
        // The same for an element read before the clusters.
        let tracks = stating(0x1654_AE6B, size, b"");
        let live = [ebml(), stating(SEGMENT, UNKNOWN, &tracks)].concat();
        let error = read(&live).unwrap_err();
        assert!(matches!(error, Error::Truncated | Error::TooLarge(_)), "{error:?}");
    }
}

#[test]
fn a_file_cut_short_gives_its_first_blocks() {
    let file = written(48_000, 12_000, 200_000);
    let whole = read(&file).unwrap();
    let mut most = 0;
    for end in 0..file.len() {
        let Ok(mut reader) = Reader::open(Cursor::new(&file[..end])) else {
            assert_eq!(most, 0);
            continue;
        };
        let mut found = Vec::new();
        let result = loop {
            match reader.next_block() {
                Ok(Some(block)) => found.push((block.time / 1_000_000, block.data.to_vec())),
                Ok(None) => break Ok(()),
                Err(error) => break Err(error),
            }
        };
        assert!(matches!(result, Err(Error::Truncated)), "{end}: {result:?}");
        assert!(found.len() >= most && found == whole[..found.len()]);
        most = found.len();
    }
    assert_eq!(most, whole.len());
}

/// Any byte may be wrong: the reader ends, with an error or not.
#[test]
fn damage_never_panics() {
    let small = file(&[
        tracks(),
        cluster(0, &[simple(1, 0, b"picture"), simple(2, 0, b"sound")]),
        stating(CLUSTER, UNKNOWN, &[element(0xE7, &[1]), simple(2, 0, b"sound")].concat()),
    ]);
    for file in [small, written(48_000, 24_000, 100_000)] {
        for position in 0..file.len() {
            for value in [0, 1, 0x0F, 0x40, 0x7F, 0x80, 0xA0, 0xA3, 0xFE, 0xFF] {
                let mut damaged = file.clone();
                damaged[position] = value;
                if let Ok(mut reader) = Reader::open(Cursor::new(&damaged[..])) {
                    let _ = rest(&mut reader);
                    let _ = reader.seek(1_000_000_000);
                    let _ = rest(&mut reader);
                }
            }
        }
    }
}

/// Such a Block may be ours with a damaged number. The ones behind it can still be read.
#[test]
fn a_block_of_no_declared_track_is_an_error() {
    let grouped = |track: u8, time: i16, data: &[u8]| {
        element(0xA0, &[element(0xA1, &block(track, time, 0, data)), element(0x9B, &[5])].concat())
    };
    for write in [&simple as &dyn Fn(u8, i16, &[u8]) -> Vec<u8>, &grouped] {
        for lost in 0..3 {
            let of = |place: usize| if place == lost { 3 } else { 2 };
            let blocks = [
                write(of(0), 0, b"a"),
                write(1, 0, b"picture"),
                write(of(1), 1, b"b"),
                write(of(2), 2, b"c"),
            ];
            let clusters = cluster(0, &blocks);
            let open = stating(CLUSTER, UNKNOWN, &clusters[12..]);
            let seek = |position| element(SEEK_HEAD, &seek_to(TRACKS, position));
            for file in [
                file(&[tracks(), clusters.clone()]),
                live(&[tracks(), open]),
                // Tracks that come last, and are found first.
                file(&[
                    seek(seek(0).len() + info().len() + clusters.len()),
                    info(),
                    clusters.clone(),
                    only_tracks(),
                ]),
            ] {
                let mut reader = Reader::open(Cursor::new(&file[..])).unwrap();
                for _ in 0..2 {
                    for (place, data) in [b"a", b"b", b"c"].into_iter().enumerate() {
                        let next = reader.next_block();
                        if place == lost {
                            assert!(matches!(next, Err(Error::UndeclaredTrack)), "{next:?}");
                        } else {
                            assert_eq!(next.unwrap().unwrap().data, data);
                        }
                    }
                    assert!(reader.next_block().unwrap().is_none());
                    reader.rewind().unwrap();
                }
            }
        }
    }
}

/// The tracks may be declared in any order. If the number of one cannot be read, its
/// Blocks cannot be told from damaged ones: they are passed over.
#[test]
fn the_other_declared_tracks_are_passed_over() {
    let no_number = element(0xAE, &element(0x86, b"V_TEST"));
    let of = |numbers: [u8; 3], more: &[u8]| {
        let others = numbers.map(|number| entry(number, "V_TEST", &[])).concat();
        [info(), element(TRACKS, &[&entry(2, CODEC_ID, &[]), &others[..], more].concat())].concat()
    };
    let blocks = [7, 2, 1, 5].map(|track| simple(track, 0, b"a"));
    let read = |tracks: Vec<u8>| read(&file(&[tracks, cluster(0, &blocks)]));
    for numbers in [[7, 1, 5], [5, 7, 1], [1, 5, 7]] {
        assert_eq!(read(of(numbers, &[])).unwrap().len(), 1);
    }
    assert!(matches!(read(of([7, 1, 4], &[])), Err(Error::UndeclaredTrack)));
    assert_eq!(read(of([7, 1, 4], &no_number)).unwrap().len(), 1);
}

/// In a Block every value of a number counts; only a size can be unknown.
#[test]
fn track_numbers_may_have_all_bits_set() {
    for (number, coded) in [
        (127u64, &[0xFF][..]),
        (127, &[0x40, 0x7F]),
        (16_383, &[0x7F, 0xFF]),
        ((1 << 56) - 1, &[1, 255, 255, 255, 255, 255, 255, 255]),
    ] {
        let children = [
            element(0xD7, &number.to_be_bytes()),
            element(0x86, CODEC_ID.as_bytes()),
            element(0x63A2, b"start"),
        ];
        let tracks = element(TRACKS, &element(0xAE, &children.concat()));
        let block = element(0xA3, &[coded, &[0, 0, 0x80], b"a"].concat());
        let file = file(&[info(), tracks, cluster(5, &[block])]);
        assert_eq!(read(&file).unwrap(), [(5, b"a".to_vec())]);
    }
    // No Block can state this one.
    let mut entry = element(0xD7, &(1u64 << 56).to_be_bytes());
    entry.extend([element(0x86, CODEC_ID.as_bytes()), element(0x63A2, b"")].concat());
    assert!(malformed(read(&file(&[info(), element(TRACKS, &element(0xAE, &entry))]))));
}

/// Without any size around it, a BlockGroup still has one.
#[test]
fn a_group_cut_short_is_an_error() {
    for track in [1, 2] {
        let children = [element(0xA1, &block(track, 0, 0, b"a")), element(0x9B, &[5])];
        let group = element(0xA0, &children.concat());
        let open = stating(CLUSTER, UNKNOWN, &[element(0xE7, &[1]), group.clone()].concat());
        let whole = live(&[tracks(), open]);
        assert_eq!(read(&whole).unwrap().len(), usize::from(track == 2));
        for missing in 1..group.len() {
            let cut = read(&whole[..whole.len() - missing]);
            assert!(matches!(cut, Err(Error::Truncated)), "{missing}: {cut:?}");
        }
    }
}

/// Positions must not lead into another file put after this one.
#[test]
fn nothing_is_taken_from_a_second_segment() {
    let sound = |data: &[u8]| cluster(0, &[simple(2, 0, data)]);
    let second = file(&[tracks(), sound(b"second")]);
    let in_second = second.len() - sound(b"second").len();
    let open = |data: &[u8]| {
        stating(CLUSTER, UNKNOWN, &[element(0xE7, &[0]), simple(2, 0, data)].concat())
    };
    type Kind = fn(&[Vec<u8>]) -> Vec<u8>;
    for kind in [file as Kind, live] {
        for clusters in [[sound(b"a"), sound(b"b")], [open(b"a"), open(b"b")]] {
            let before = cues(0).len() + tracks().len();
            let length = before + clusters.concat().len();
            let positions = [
                (length + in_second, b"a"),
                (before + clusters[0].len(), b"b"), // a right one
            ];
            for (position, expected) in positions {
                let first = kind(&[cues(position as u64), tracks(), clusters.concat()]);
                let joined = [first, second.clone()].concat();
                let mut reader = Reader::open(Cursor::new(&joined[..])).unwrap();
                reader.seek(0).unwrap();
                assert_eq!(reader.next_block().unwrap().unwrap().data, expected);
                while reader.next_block().unwrap().is_some() {}
                assert!(reader.has_more());
            }
        }

        // The same for Tracks, Info and Cues that a SeekHead places there.
        let head = |id, position| element(SEEK_HEAD, &seek_to(id, position));
        let info_at = ebml().len() + 12;
        for (id, kept, position) in
            [(TRACKS, info(), info_at + info().len()), (INFO, only_tracks(), info_at)]
        {
            let length = head(id, 0).len() + kept.len() + sound(b"a").len();
            let first = kind(&[head(id, length + position), kept, sound(b"a")]);
            assert!(malformed(read(&[first, second.clone()].concat())));
        }

        // Without a Cluster, the first file has no Block.
        let joined = [kind(&[tracks()]), second.clone()].concat();
        assert_eq!(read(&joined).unwrap(), []);
        let joined = [kind(&[info()]), second.clone()].concat();
        assert!(matches!(read(&joined), Err(Error::NoTrack)));
    }
    // Nor does a file without Segment take that of the next one.
    assert!(malformed(read(&[ebml(), second.clone()].concat())));
    // A Segment that states its size holds no other file.
    assert!(malformed(read(&file(&[tracks(), sound(b"a"), second]))));
}

/// The header of an element may itself pass the end of what holds it.
#[test]
fn headers_stay_in_their_parent() {
    let open = stating(CLUSTER, UNKNOWN, &[element(0xE7, &[0]), simple(2, 0, b"a")].concat());
    let segment = [tracks(), cluster(0, &[]), open].concat();
    let start = tracks().len() + cluster(0, &[]).len();
    for size in start + 1..start + 12 {
        let file = [ebml(), stating(SEGMENT, size as u64, &segment)].concat();
        assert!(malformed(read(&file)), "{size}");
    }
}

/// A Cue that leads to a Cluster larger than the Segment is not followed.
#[test]
fn a_cue_to_a_damaged_cluster_is_not_followed() {
    let good = cluster(0, &[simple(2, 0, b"a")]);
    let position = (cues(0).len() + tracks().len() + good.len()) as u64;
    let bad = stating(CLUSTER, 1 << 20, &element(0xE7, &[0]));
    let file = file(&[cues(position), tracks(), good, bad]);
    let mut reader = Reader::open(Cursor::new(&file[..])).unwrap();
    reader.seek(0).unwrap();
    assert_eq!(reader.next_block().unwrap().unwrap().data, b"a");
}

#[test]
fn a_track_has_no_time_scale_of_its_own() {
    let with = |id: u32, value: &[u8]| {
        let tracks = element(TRACKS, &entry(2, CODEC_ID, &element(id, value)));
        read(&file(&[info(), tracks, cluster(1, &[simple(2, 5, b"a")])]))
    };
    const SCALE: u32 = 0x0023_314F;
    let (one, two) = (1f32.to_be_bytes(), 2f64.to_be_bytes());
    // CodecDelay and SeekPreRoll are ignored: every sample is to be played.
    let allowed = [(SCALE, &one[..]), (SCALE, &[]), (0x56AA, &[1, 0, 0]), (0x56BB, &[1, 0])];
    for (id, value) in allowed {
        assert_eq!(with(id, value).unwrap(), [(6, b"a".to_vec())]);
    }
    let nan = f64::NAN.to_be_bytes();
    for value in [&two[..], &nan, &[0; 3]] {
        assert!(matches!(with(SCALE, value), Err(Error::Scaled)), "{value:?}");
    }
}

/// The Timestamp of a Cluster should come first, but need not.
#[test]
fn a_timestamp_may_follow_the_blocks() {
    let time = |time: u8| element(0xE7, &[time]);
    let group = element(0xA0, &element(0xA1, &block(2, 1, 0, b"b")));
    let blocks = [simple(2, 0, b"a"), group, simple(1, 0, b"picture")].concat();
    let late = [&blocks[..], &time(100), &simple(2, 2, b"c")].concat();
    let next = cluster(200, &[simple(2, 0, b"d")]);
    let expected =
        [(100, b"a".to_vec()), (101, b"b".to_vec()), (102, b"c".to_vec()), (200, b"d".to_vec())];
    let of = |size: Option<u64>, data: &[u8]| {
        let cluster = stating(CLUSTER, size.unwrap_or(data.len() as u64), data);
        [read(&file(&[tracks(), cluster.clone(), next.clone()])), read(&live(&[tracks(), cluster]))]
    };
    for size in [None, Some(UNKNOWN)] {
        let [followed, last] = of(size, &late);
        assert_eq!(followed.unwrap(), expected);
        assert_eq!(last.unwrap(), expected[..3]);
        // None at all: that of the next Cluster is not taken.
        assert!(of(size, &blocks).into_iter().all(malformed));
        // Two of them, before or after the Blocks.
        assert!(of(size, &[&late[..], &time(100)].concat()).into_iter().all(malformed));
        assert!(of(size, &[&time(1)[..], &late].concat()).into_iter().all(malformed));
    }
}

#[test]
fn the_ebml_header_is_checked() {
    let with = |children: &[(u32, &[u8])]| {
        let children: Vec<_> = children.iter().map(|(id, value)| element(*id, value)).collect();
        let segment = element(SEGMENT, &[tracks(), cluster(0, &[simple(2, 0, b"a")])].concat());
        read(&[element(0x1A45_DFA3, &children.concat()), segment].concat())
    };
    const NAME: (u32, &[u8]) = (0x4282, b"matroska");
    assert!(with(&[NAME]).is_ok());
    // A later version that this one can read, zeros after the name, defaults.
    assert!(with(&[(0x4286, &[2]), (0x42F7, &[1]), (0x4282, b"matroska\0\0")]).is_ok());
    assert!(with(&[NAME, (0x4287, &[9]), (0x4285, &[4]), (0x42F2, &[]), (0x42F3, &[4])]).is_ok());
    let others: [&[(u32, &[u8])]; 7] = [
        &[],
        &[(0x4282, b"")],
        &[(0x4282, b"webm")],
        &[NAME, (0x4286, &[2]), (0x42F7, &[2])],
        &[NAME, (0x4287, &[5]), (0x4285, &[5])],
        &[NAME, (0x42F2, &[5])],
        &[NAME, (0x42F3, &[9])],
    ];
    for other in others {
        assert!(matches!(with(other), Err(Error::NotMatroska)), "{other:x?}");
    }
    for wrong in [
        &[NAME, NAME][..],
        &[NAME, (0x42F7, &[2])], // more than EBMLVersion
        &[NAME, (0x42F7, &[0])],
        &[NAME, (0x4285, &[2])], // more than DocTypeVersion
        &[NAME, (0x42F2, &[3])],
        &[NAME, (0x42F3, &[0])],
        &[NAME, (0x42F3, &[8]), (0x42F3, &[8])],
        &[NAME, (0x4286, &[0; 9])],
    ] {
        assert!(malformed(with(wrong)), "{wrong:x?}");
    }
}

/// Of two values, another reader might take the other one.
#[test]
fn unique_elements_are_not_repeated() {
    let clusters = || cluster(0, &[simple(2, 0, b"a")]);
    let with = |entries: &[Vec<u8>]| {
        read(&file(&[info(), element(TRACKS, &entries.concat()), clusters()]))
    };
    let repeated: [(u32, &[u8]); 4] =
        [(0x63A2, b"other"), (0x63A2, b"start"), (0xD7, &[2]), (0x86, b"A_FLAC")];
    for (id, value) in repeated {
        assert!(malformed(with(&[entry(2, CODEC_ID, &element(id, value))])));
    }
    let scale = element(0x0023_314F, b"");
    assert!(malformed(with(&[entry(2, CODEC_ID, &[&scale[..], &scale].concat())])));
    // Another track may do as it likes, but for the number of ours.
    let ours = || entry(2, CODEC_ID, &[]);
    assert!(with(&[entry(1, "V_TEST", &element(0x63A2, b"other")), ours()]).is_ok());
    assert!(malformed(with(&[entry(2, "V_TEST", &[]), ours()])));
    assert!(malformed(with(&[ours(), entry(2, "V_TEST", &[])])));

    // Info and Tracks may be repeated, but not changed.
    let ticks = |ticks: &[u8]| {
        element(INFO, &ticks.iter().flat_map(|&t| element(0x002A_D7B1, &[t])).collect::<Vec<_>>())
    };
    let other = element(TRACKS, &entry(3, CODEC_ID, &[]));
    assert!(read(&file(&[tracks(), tracks(), clusters()])).is_ok());
    assert!(malformed(read(&file(&[tracks(), other, clusters()]))));
    assert!(malformed(read(&file(&[tracks(), ticks(&[1]), clusters()]))));
    assert!(malformed(read(&file(&[ticks(&[1, 1]), only_tracks(), clusters()]))));
    // Without Info, the length of a tick would be a guess.
    assert!(malformed(read(&file(&[only_tracks(), clusters()]))));

    let twice =
        [element(0x53AB, &TRACKS.to_be_bytes()), element(0x53AC, &[0]), element(0x53AC, &[1])];
    let head = element(SEEK_HEAD, &element(0x4DBB, &twice.concat()));
    assert!(malformed(read(&file(&[head, tracks(), clusters()]))));
}

/// Where a Block may be does not depend on its track.
#[test]
fn blocks_have_their_place() {
    let in_cluster = |children: &[Vec<u8>]| read(&file(&[tracks(), cluster(0, children)]));
    for track in [1, 2] {
        let bare = element(0xA1, &block(track, 0, 0, b"a"));
        let group = |children: &[Vec<u8>]| element(0xA0, &children.concat());
        assert!(in_cluster(&[group(from_ref(&bare))]).is_ok());
        assert!(malformed(in_cluster(from_ref(&bare))));
        assert!(malformed(in_cluster(&[group(&[simple(track, 0, b"a")])])));
        assert!(malformed(in_cluster(&[group(&[group(from_ref(&bare))])])));
        assert!(malformed(in_cluster(&[group(&[])])));
        assert!(malformed(in_cluster(&[group(&[element(0x9B, &[5])])])));
        assert!(malformed(in_cluster(&[group(&[bare.clone(), cluster(0, &[])])])));
        let ours = element(0xA1, &block(2, 0, 0, b"b"));
        assert!(malformed(in_cluster(&[group(&[bare.clone(), ours.clone()])])));
        assert!(malformed(in_cluster(&[group(&[ours, bare.clone()])])));
        // Outside any Cluster, before the first one or after it.
        for lost in [simple(track, 0, b"a"), bare.clone(), group(&[bare])] {
            let next = cluster(0, &[simple(2, 0, b"b")]);
            assert!(malformed(read(&file(&[tracks(), lost.clone(), next]))));
            assert!(malformed(read(&file(&[tracks(), cluster(0, &[]), lost]))));
        }
    }
    // A Cluster in another one would hide its Blocks.
    assert!(malformed(in_cluster(&[cluster(0, &[simple(2, 0, b"a")])])));
}

/// The children of an element: ID, position of the element, data. For IDs and
/// sizes as the writer makes them.
fn children(mut data: &[u8]) -> Vec<(u32, usize, &[u8])> {
    let (mut found, whole) = (Vec::new(), data.len());
    while !data.is_empty() {
        let position = whole - data.len();
        let length = data[0].leading_zeros() as usize + 1;
        let id = data[..length].iter().fold(0, |id, &byte| id << 8 | u32::from(byte));
        let size = u64::from_be_bytes(data[length..length + 8].try_into().unwrap());
        let (body, rest) = data[length + 8..].split_at((size & UNKNOWN) as usize);
        found.push((id, position, body));
        data = rest;
    }
    found
}

fn segment_of(file: &[u8]) -> &[u8] {
    children(file).into_iter().find(|(id, ..)| *id == SEGMENT).unwrap().2
}

/// RFC 9559, section 6.3: every element of the Segment but the first SeekHead.
#[test]
fn the_seek_heads_name_every_element() {
    let file = written(48_000, 12_000, 200_000);
    let elements = children(segment_of(&file));
    let heads: Vec<_> = elements.iter().filter(|(id, ..)| *id == SEEK_HEAD).collect();
    assert!(heads.len() == 2 && heads[0].1 == 0);
    let entries = |head: &[u8]| -> Vec<(u32, usize)> {
        let number = |data: &[u8]| data.iter().fold(0, |n, &byte| n << 8 | u64::from(byte));
        let entry = |(_, _, seek)| {
            let seek = children(seek);
            (number(seek[0].2) as u32, number(seek[1].2) as usize)
        };
        children(head).into_iter().map(entry).collect()
    };
    let (first, second) = (entries(heads[0].2), entries(heads[1].2));
    assert_eq!(second.len(), 5);
    assert!(second.iter().all(|(id, _)| *id == CLUSTER));
    let mut named = [first, second].concat();
    named.sort_by_key(|(_, position)| *position);
    let placed = elements.iter().filter(|(id, position, _)| *id != 0xEC && *position > 0);
    assert_eq!(named, placed.map(|(id, position, _)| (*id, *position)).collect::<Vec<_>>());
}

/// Writes units of one millisecond, one per item, and `finish`es.
fn write_units<W: Write + Seek>(out: W, units: &[Vec<u8>]) -> (Vec<io::Result<()>>, io::Result<W>) {
    let track = Track {
        codec_private: b"the start",
        sample_rate: 48_000,
        bit_depth: 24,
        unit_size: 48,
        level: 0,
        start: 0,
        language: "und",
        application: "test",
    };
    let mut writer = Writer::new(out, &track).unwrap();
    let results = units.iter().map(|unit| writer.write_unit(unit, 48)).collect();
    (results, writer.finish())
}

/// Large units do not pile up in memory for a second.
#[test]
fn clusters_are_bounded_in_bytes() {
    let sizes = [2_000_000, 2_000_000, 2_000_000, 6_000_000, 10, 4_999_000, 10];
    let units: Vec<_> = sizes.iter().enumerate().map(|(i, &size)| vec![i as u8; size]).collect();
    let (_, file) = write_units(Cursor::new(Vec::new()), &units);
    let file = file.unwrap().into_inner();
    let clusters: Vec<_> =
        children(segment_of(&file)).into_iter().filter(|(id, ..)| *id == CLUSTER).collect();
    let blocks: Vec<_> = clusters.iter().map(|(.., data)| children(data).len() - 1).collect();
    assert_eq!(blocks, [2, 1, 1, 3]);
    for ((.., data), blocks) in clusters.iter().zip(blocks) {
        assert!(data.len() <= 5_000_000 || blocks == 1);
    }
    let expected: Vec<_> = units.into_iter().enumerate().map(|(i, u)| (i as i64, u)).collect();
    assert!(read(&file).unwrap() == expected);
}

/// The level says how large a Block may be, for the writer and for the reader.
#[test]
fn blocks_have_a_largest_size() {
    for level in 0..=3 {
        let largest = largest_block(level);
        assert_eq!(largest, [16_777_216, 3_072_000, 12_288_000, 49_152_000][usize::from(level)]);
        let units = [10, largest + 1, largest, 10].map(|size| vec![7; size]);
        let track = Track {
            codec_private: b"the start",
            sample_rate: 48_000,
            bit_depth: 24,
            unit_size: 48,
            level,
            start: 0,
            language: "und",
            application: "test",
        };
        let mut writer = Writer::new(Cursor::new(Vec::new()), &track).unwrap();
        writer.write_unit(&units[0], 48).unwrap();
        let error = writer.write_unit(&units[1], 48).unwrap_err();
        assert_eq!(error.kind(), io::ErrorKind::InvalidInput);
        let inner = error.get_ref().and_then(|inner| inner.downcast_ref::<UnitTooLarge>());
        assert_eq!(inner, Some(&UnitTooLarge { size: largest + 1, allowed: largest }));
        // Nothing of it was written, and its place is still free.
        writer.write_unit(&units[2], 48).unwrap();
        writer.write_unit(&units[3], 48).unwrap();
        let written = read(&writer.finish().unwrap().into_inner()).unwrap();
        assert!(written.iter().map(|(_, data)| data).eq([&units[0], &units[2], &units[3]]));

        let larger = file(&[info(), tracks(), cluster(0, &[simple(2, 0, &units[1])])]);
        let mut reader = Reader::open(Cursor::new(&larger[..])).unwrap();
        assert_eq!(rest(&mut reader).is_ok(), level < 3);
        reader.set_level(level);
        reader.rewind().unwrap();
        assert!(matches!(reader.next_block(), Err(Error::TooLarge("Block"))));
    }
}

/// Fails once, at the given call of `write`.
struct FailsOnce {
    out: Cursor<Vec<u8>>,
    left: usize,
}

impl Write for FailsOnce {
    fn write(&mut self, data: &[u8]) -> io::Result<usize> {
        self.left = self.left.wrapping_sub(1);
        if self.left == 0 {
            return Err(io::Error::other("the disk is full"));
        }
        self.out.write(data)
    }

    fn flush(&mut self) -> io::Result<()> {
        self.out.flush()
    }
}

impl Seek for FailsOnce {
    fn seek(&mut self, to: SeekFrom) -> io::Result<u64> {
        self.out.seek(to)
    }
}

#[test]
fn a_file_with_a_failed_write_is_not_finished() {
    let units = vec![vec![0; 10]; 2500];
    let mut failures = 0;
    // The first two calls belong to `Writer::new`.
    for left in 3.. {
        let out = FailsOnce { out: Cursor::new(Vec::new()), left };
        let (results, file) = write_units(out, &units);
        let first = results.iter().position(|result| result.is_err());
        // Nothing is taken after an error.
        assert!(results.iter().skip(first.unwrap_or(units.len())).all(|result| result.is_err()));
        match file {
            Ok(file) if file.left > 0 && file.left <= left => {
                assert!(first.is_none());
                assert_eq!(read(file.out.get_ref()).unwrap().len(), units.len());
                break;
            }
            Ok(_) => panic!("finished after an error"),
            Err(_) => failures += usize::from(first.is_some()),
        }
    }
    assert_eq!(failures, 4); // two Clusters, each a header and its data
}

/// What is there before `finish` can be read as a live recording.
#[test]
fn an_unfinished_file_can_be_read() {
    let mut out = Cursor::new(Vec::new());
    let track = Track {
        codec_private: b"the start",
        sample_rate: 48_000,
        bit_depth: 24,
        unit_size: 48_000,
        level: 0,
        start: 0,
        language: "und",
        application: "test",
    };
    let mut writer = Writer::new(&mut out, &track).unwrap();
    for _ in 0..3 {
        writer.write_unit(b"unit", 48_000).unwrap();
    }
    drop(writer);
    let mut reader = Reader::open(Cursor::new(&out.get_ref()[..])).unwrap();
    assert_eq!(rest(&mut reader).unwrap().len(), 2);
    reader.seek(1_000_000_000).unwrap();
    assert_eq!(rest(&mut reader).unwrap().len(), 2);
}

/// An input whose reading fails once, when it gets to a byte.
struct Failing<'a> {
    data: Cursor<&'a [u8]>,
    at: Option<u64>,
}

impl Read for Failing<'_> {
    fn read(&mut self, buffer: &mut [u8]) -> io::Result<usize> {
        let most = match self.at {
            Some(at) if self.data.position() == at => {
                self.at = None;
                return Err(io::ErrorKind::TimedOut.into());
            }
            Some(at) if self.data.position() < at => (at - self.data.position()) as usize,
            _ => buffer.len(),
        };
        let most = most.min(buffer.len());
        self.data.read(&mut buffer[..most])
    }
}

impl Seek for Failing<'_> {
    fn seek(&mut self, to: SeekFrom) -> io::Result<u64> {
        self.data.seek(to)
    }
}

/// The Blocks after a CodecState depend on it: none is given, wherever the
/// reader goes.
#[test]
fn a_codec_state_refuses_the_track_for_good() {
    let refused = |reader: &mut Reader<Cursor<&[u8]>>| {
        for _ in 0..2 {
            assert!(matches!(reader.next_block(), Err(Error::CodecState)));
            assert!(matches!(reader.seek(0), Err(Error::CodecState)));
            let _ = reader.rewind();
        }
        assert!(matches!(reader.next_block(), Err(Error::CodecState)));
    };
    let state = element(0xA4, b"new");
    for track in [1, 2] {
        let block = element(0xA1, &block(track, 1, 0, b"b"));
        for children in [[block.clone(), state.clone()], [state.clone(), block]] {
            let group = element(0xA0, &children.concat());
            let blocks = [simple(2, 0, b"a"), group, simple(2, 2, b"c")];
            let file = file(&[tracks(), cluster(0, &blocks)]);
            let mut reader = Reader::open(Cursor::new(&file[..])).unwrap();
            if track == 1 {
                assert_eq!(rest(&mut reader).unwrap().len(), 2);
                continue;
            }
            assert_eq!(reader.next_block().unwrap().unwrap().data, b"a");
            refused(&mut reader);
        }
    }

    // One of a track that is not declared is most likely that of another track: only the
    // Block is refused.
    let of_none = element(0xA1, &block(3, 1, 0, b"b"));
    for children in [[of_none.clone(), state.clone()], [state.clone(), of_none]] {
        let blocks = [element(0xA0, &children.concat()), simple(2, 2, b"c")];
        let file = file(&[tracks(), cluster(0, &blocks)]);
        let mut reader = Reader::open(Cursor::new(&file[..])).unwrap();
        assert!(matches!(reader.next_block(), Err(Error::UndeclaredTrack)));
        assert_eq!(reader.next_block().unwrap().unwrap().data, b"c");
    }

    // A defect in either of the two does not hide the other.
    let damaged = element(0xA1, &[0x82, 0]);
    let cut_state = stating(0xA4, 100, b"new");
    let good = element(0xA1, &block(2, 1, 0, b"b"));
    let huge = stating(0xA1, 1 << 29, &block(2, 1, 0, b"b"));
    // A size that is no size at all.
    let no_size = vec![0xA4, 0x00];
    let groups = [
        [damaged.clone(), state.clone()],
        [state.clone(), damaged],
        [good.clone(), cut_state],
        [good.clone(), no_size],
        [state.clone(), huge],
    ]
    .map(|children| element(0xA0, &children.concat()));
    // And a group that states more than its Cluster holds.
    let long = stating(0xA0, 1 << 20, &[good.clone(), state.clone()].concat());
    for group in groups.into_iter().chain([long]) {
        let blocks = [group, simple(2, 2, b"c")];
        let file = file(&[tracks(), cluster(0, &blocks)]);
        let mut reader = Reader::open(Cursor::new(&file[..])).unwrap();
        refused(&mut reader);
    }

    // Nor does an input that fails once, at the CodecState or after its ID.
    let group = element(0xA0, &[good, state.clone()].concat());
    let broken = file(&[tracks(), cluster(0, &[group, simple(2, 2, b"c")])]);
    let at = broken.windows(state.len()).position(|bytes| bytes == state).unwrap();
    for (at, known) in [(at, false), (at + 1, true)] {
        let input = Failing { data: Cursor::new(&broken[..]), at: Some(at as u64) };
        let mut reader = Reader::open(input).unwrap();
        let first = reader.next_block().map(|_| ());
        if known {
            assert!(matches!(first, Err(Error::CodecState)), "{first:?}");
        } else {
            assert!(matches!(first, Err(Error::Io(_))), "{first:?}");
            reader.rewind().unwrap();
        }
        assert!(matches!(reader.next_block(), Err(Error::CodecState)));
    }

    // The Cues may state one too, for any track they name.
    let positions = |track: u8, state: &[u8]| {
        let children = [element(0xEA, state), element(0xF7, &[track]), element(0xF1, &[0])];
        element(0xB7, &children.concat())
    };
    let point =
        |positions: &[Vec<u8>]| element(0xBB, &[element(0xB3, &[0]), positions.concat()].concat());
    for (points, is_refused) in [
        (vec![point(&[positions(2, &[7])])], true),
        (vec![point(&[positions(1, &[0]), positions(2, &[7]), positions(3, &[0])])], true),
        (vec![point(&[positions(2, &[0])]), point(&[positions(2, &[7])])], true),
        // Damage does not hide it.
        (vec![element(0xBB, &[0xFF]), point(&[positions(2, &[7])])], true),
        (vec![point(&[positions(1, &[7]), positions(2, &[0])])], false),
        (vec![point(&[positions(2, &[])])], false),
    ] {
        let blocks = cluster(0, &[simple(2, 0, b"a")]);
        let file = file(&[tracks(), element(CUES, &points.concat()), blocks]);
        let mut reader = Reader::open(Cursor::new(&file[..])).unwrap();
        assert_eq!(reader.next_block().unwrap().unwrap().data, b"a");
        reader.unread();
        if is_refused {
            assert!(matches!(reader.seek(0), Err(Error::CodecState)));
            refused(&mut reader);
        } else {
            reader.seek(0).unwrap();
            assert_eq!(rest(&mut reader).unwrap().len(), 1);
        }
    }
}

#[test]
fn lacing_refuses_the_track_for_good() {
    let laced = |track| element(0xA3, &block(track, 1, 0x86, b"b"));
    let grouped = |track| element(0xA0, &element(0xA1, &block(track, 1, 0x02, b"b")));
    let with = |second: Vec<u8>| {
        let later = cluster(100, &[simple(2, 0, b"c")]);
        file(&[tracks(), cluster(0, &[simple(2, 0, b"a"), second]), later])
    };
    for file in [with(laced(2)), with(grouped(2))] {
        let mut reader = Reader::open(Cursor::new(&file[..])).unwrap();
        assert_eq!(reader.next_block().unwrap().unwrap().data, b"a");
        for _ in 0..2 {
            assert!(matches!(reader.next_block(), Err(Error::Laced)));
            assert!(matches!(reader.seek(100_000_000), Err(Error::Laced)));
            let _ = reader.rewind();
        }
        assert!(matches!(reader.next_block(), Err(Error::Laced)));
    }
    // Another track may use it.
    for file in [with(laced(1)), with(grouped(1))] {
        assert_eq!(read(&file).unwrap().len(), 2);
    }
}

/// A program without room for its SeekHead writes it at the end, and leaves
/// one that leads there.
#[test]
fn a_second_seek_head_is_followed_once() {
    let link = |position| element(SEEK_HEAD, &seek_to(SEEK_HEAD, position));
    let clusters = [cluster(0, &[simple(2, 0, b"a")]), cluster(100, &[simple(2, 0, b"b")])];
    // What comes before the Clusters; the rest is found through the second one.
    for front in [vec![], vec![INFO], vec![TRACKS], vec![INFO, TRACKS]] {
        for state in [0, 7] {
            let start = link(0).len();
            let kept: Vec<u8> = [(INFO, info()), (TRACKS, only_tracks())]
                .into_iter()
                .filter(|(id, _)| front.contains(id))
                .flat_map(|(_, element)| element)
                .collect();
            let info_at = start + kept.len() + clusters.concat().len();
            let tracks_at = info_at + info().len();
            let cues_at = tracks_at + only_tracks().len();
            let second_cluster = (start + kept.len() + clusters[0].len()) as u64;
            let positions = [
                element(0xF7, &[2]),
                element(0xF1, &second_cluster.to_be_bytes()),
                element(0xEA, &[state]),
            ];
            let point = [element(0xB3, &[100]), element(0xB7, &positions.concat())].concat();
            let cues = element(CUES, &element(0xBB, &point));
            let head_at = cues_at + cues.len();
            let seeks =
                [seek_to(INFO, info_at), seek_to(TRACKS, tracks_at), seek_to(CUES, cues_at)];
            let moved = [info(), only_tracks(), cues, element(SEEK_HEAD, &seeks.concat())].concat();
            let segment = [link(head_at), kept, clusters.concat(), moved];
            for file in [file(&segment), live(&segment)] {
                let mut reader = Reader::open(Cursor::new(&file[..])).unwrap();
                assert_eq!(reader.codec_private(), b"start");
                if state == 0 {
                    reader.seek(100_000_000).unwrap();
                    assert_eq!(reader.next_block().unwrap().unwrap().data, b"b");
                    reader.rewind().unwrap();
                    assert_eq!(rest(&mut reader).unwrap().len(), 2);
                } else {
                    assert!(matches!(reader.seek(100_000_000), Err(Error::CodecState)));
                }
            }
        }
    }

    // To itself, to something else, or out of the Segment, where there is
    // another file.
    let length = link(0).len() + tracks().len() + clusters.concat().len();
    let (linked, elsewhere) = (link(0).len(), length + ebml().len() + 12);
    // usize is 32 bits on some targets.
    for position in [0, 5, linked, elsewhere, usize::MAX / 2, usize::MAX] {
        let first = file(&[link(position), tracks(), clusters.concat()]);
        let bytes = [first, file(&[link(0), tracks()])].concat();
        let mut reader = Reader::open(Cursor::new(&bytes[..])).unwrap();
        reader.seek(100_000_000).unwrap();
        assert_eq!(rest(&mut reader).unwrap().len(), 2);
        // It is no way to find what is missing.
        assert!(read(&file(&[link(position), clusters.concat()])).is_err());
    }
}

/// A file of one stream, and what its writer was told of it.
fn stream(unit_size: u64, start: i64, language: &str, units: &[(&[u8], u64)]) -> Vec<u8> {
    let track = Track {
        codec_private: b"the start",
        sample_rate: 48_000,
        bit_depth: 24,
        unit_size,
        level: 0,
        start,
        language,
        application: "test",
    };
    let mut writer = Writer::new(Cursor::new(Vec::new()), &track).unwrap();
    for (unit, samples) in units {
        writer.write_unit(unit, *samples).unwrap();
    }
    writer.finish().unwrap().into_inner()
}

fn holds(file: &[u8], wanted: &[u8]) -> bool {
    file.windows(wanted.len()).any(|bytes| bytes == wanted)
}

/// Half ticks go up. Units shorter than a tick keep their order, and may have
/// the same time.
#[test]
fn units_of_any_length() {
    let times =
        |file: &[u8]| -> Vec<_> { read(file).unwrap().into_iter().map(|(time, _)| time).collect() };
    let file = stream(48, 24, "und", &[(b"a", 48), (b"b", 48), (b"c", 48), (b"d", 48)]);
    assert_eq!(times(&file), [1, 2, 3, 4]);

    let tail = b"the last unit, and a block to be skipped after it";
    let units = [(&b"a"[..], 48_000), (b"b", 1), (b"c", 20), (b"d", 40), (b"e", 48_000), (tail, 7)];
    let file = stream(48_000, 0, "und", &units);
    assert_eq!(times(&file), [0, 1000, 1000, 1000, 1001, 2001]);
    let given: Vec<_> = read(&file).unwrap().into_iter().map(|(_, data)| data).collect();
    assert!(given.iter().map(|data| &data[..]).eq(units.map(|(data, _)| data)));
    // Those of U samples last as long as `DefaultDuration` says.
    for (duration, wanted) in [(&[0][..], true), (&[1], true), (&1000u16.to_be_bytes(), false)] {
        assert_eq!(holds(&file, &element(0x9B, duration)), wanted, "{duration:?}");
    }

    // A thousand of them at one time, over several Clusters.
    let units = vec![(&[7; 10_000][..], 1); 1000];
    let file = stream(48_000, 0, "und", &units);
    assert_eq!(times(&file).len(), 1000);
    assert!(times(&file).iter().all(|time| *time <= 21));
}

/// Section 1.4 of the text.
#[test]
fn the_presentations_give_the_language() {
    for (presentations, language) in [
        (&[][..], "und"),
        (&[""], "und"),
        (&["und", "", "English (US)"], "und"),
        (&["fr-CA"], "fr-CA"),
        (&["", "fr-CA", "FR-ca", "en_US"], "fr-CA"),
        (&["fr-CA", "fr"], "mul"),
        (&["en", "", "fr", "en"], "mul"),
        (&["mul"], "mul"),
    ] {
        assert_eq!(track_language(presentations.iter().copied()), language);
    }
}

#[test]
fn only_well_formed_languages_are_written() {
    for (language, old, tag) in [
        ("en-US", "und", Some("en-US")),
        ("English (US)", "und", None),
        ("", "und", None),
        ("UND", "und", None),
        ("Mul", "mul", None),
    ] {
        let file = stream(48, 0, language, &[(b"a", 48)]);
        assert!(holds(&file, &element(0x0022_B59C, old.as_bytes())), "{language}");
        assert_eq!(holds(&file, &id_bytes(0x0022_B59D)), tag.is_some(), "{language}");
        if let Some(tag) = tag {
            assert!(holds(&file, &element(0x0022_B59D, tag.as_bytes())));
        }
    }
}

/// `start` is where the picture clock puts the stream: it has no part in the
/// limit on its length.
#[test]
fn a_start_is_bounded_by_the_times_only() {
    let start = (1 << 40) + 1;
    let file = stream(4800, start, "und", &[(b"a", 4800)]);
    let times: Vec<i64> = read(&file).unwrap().into_iter().map(|(time, _)| time).collect();
    // At 48 kHz, rounded to the millisecond.
    assert_eq!(times, [(start * 1000 + 24_000) / 48_000]);

    let track = Track {
        codec_private: b"the start",
        sample_rate: 48_000,
        bit_depth: 24,
        unit_size: 4800,
        level: 0,
        start: i64::MAX,
        language: "und",
        application: "test",
    };
    assert!(Writer::new(Cursor::new(Vec::new()), &track).is_err());
}
