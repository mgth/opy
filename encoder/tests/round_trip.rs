// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright 2026 The OPY format authors

//! Whole files, on the synthetic signals of `vectors/v1` and on hard cases.

use opy_encoder::block::StreamError;
use opy_encoder::cross;
use opy_encoder::decoder::decode_file;
use opy_encoder::encoder::{encode, CrossSettings, Error, Groups, Profile, Settings};
use opy_encoder::pipeline::MAX_THREADS;
use opy_encoder::source::{MemorySource, Source};

const PROFILES: [Profile; 3] = [Profile::Simple, Profile::Medium, Profile::Full];

fn vector(name: &str) -> Vec<u8> {
    let path = format!("{}/../vectors/v1/{name}.opy", env!("CARGO_MANIFEST_DIR"));
    std::fs::read(path).unwrap()
}

/// The fingerprint defined in the README of the vectors.
fn fingerprint(samples: &[Vec<i32>]) -> u64 {
    samples
        .iter()
        .flatten()
        .flat_map(|s| s.to_le_bytes())
        .fold(0xcbf2_9ce4_8422_2325, |h, b| {
            (h ^ u64::from(b)).wrapping_mul(0x100_0000_01b3)
        })
}

/// The signals that all vectors decode to.
fn synthetic() -> Vec<Vec<i32>> {
    let (_, samples) = decode_file(&vector("plain")).unwrap();
    assert_eq!(fingerprint(&samples), 0x3b59_4d83_3d77_289a);
    samples
}

fn encoded(samples: &[Vec<i32>], settings: &Settings) -> Result<Vec<u8>, Error> {
    let mut source = MemorySource {
        sample_rate: 48_000,
        samples: samples.to_vec(),
    };
    let mut file = vec![];
    encode(&mut source, None, &mut file, settings).map(|_| file)
}

/// Encodes, decodes, compares; returns the file.
fn round_trip(samples: &[Vec<i32>], settings: &Settings) -> Vec<u8> {
    let file = encoded(samples, settings).unwrap();
    let (header, decoded) = decode_file(&file).unwrap();
    assert!(decoded == samples, "{settings:?}");
    assert_eq!(header.cross_prediction, settings.cross_prediction.is_some());
    file
}

fn alone() -> Settings {
    Settings {
        cross_prediction: None,
        unit_size: Some(7000),
        block_size: Some(960),
        ..Settings::default()
    }
}

/// Settings with prediction between elements, where the build has it.
fn with_groups(groups: Groups) -> Option<Settings> {
    let cross = CrossSettings {
        groups,
        ..CrossSettings::default()
    };
    cross::AVAILABLE.then(|| Settings {
        cross_prediction: Some(cross),
        ..alone()
    })
}

#[test]
fn vectors_decode_to_their_fingerprint() {
    let samples = synthetic();
    assert!(decode_file(&vector("filters")).unwrap().1 == samples);
    for name in ["cross", "cross-filters"] {
        let result = decode_file(&vector(name)).map(|(_, decoded)| decoded == samples);
        let expected = if cross::AVAILABLE {
            Ok(true)
        } else {
            Err(StreamError::CrossPredictionAbsent)
        };
        assert_eq!(result, expected);
    }
}

#[test]
fn synthetic_signals_come_back() {
    let samples = synthetic();
    for profile in PROFILES {
        round_trip(&samples, &Settings { profile, ..alone() });
        for groups in [
            Groups::Automatic { largest: 8 },
            Groups::Given(vec![0, 1, 0, 0, 1]),
        ] {
            if let Some(settings) = with_groups(groups) {
                round_trip(
                    &samples,
                    &Settings {
                        profile,
                        ..settings
                    },
                );
            }
        }
    }
}

/// Same signals, same settings as the vectors: at most as large as the files
/// of the trial encoder, within one part in a thousand.
#[test]
fn size_matches_the_vectors() {
    let samples = synthetic();
    let given = || with_groups(Groups::Given(vec![0, 1, 0, 0, 1]));
    for (name, settings, profile) in [
        ("plain", Some(alone()), Profile::Simple),
        ("filters", Some(alone()), Profile::Full),
        ("cross", given(), Profile::Simple),
        ("cross-filters", given(), Profile::Full),
    ] {
        let Some(settings) = settings else { continue };
        let size = round_trip(
            &samples,
            &Settings {
                profile,
                ..settings
            },
        )
        .len();
        let expected = vector(name).len();
        assert!(
            size * 1000 <= expected * 1001,
            "{name}: {size} bytes, vector {expected}"
        );
    }
}

#[test]
fn threads_do_not_change_the_bytes() {
    let samples = synthetic();
    for settings in [Some(alone()), with_groups(Groups::Automatic { largest: 3 })] {
        let Some(settings) = settings else { continue };
        let one = encoded(&samples, &settings).unwrap();
        for threads in [2, 5, 16] {
            let several = encoded(
                &samples,
                &Settings {
                    threads,
                    ..settings.clone()
                },
            )
            .unwrap();
            assert!(several == one, "{threads} threads");
        }
    }
}

#[test]
fn odd_shapes_come_back() {
    let noise = |n: usize, seed: u32| -> Vec<i32> {
        let mut state = seed;
        (0..n)
            .map(|_| {
                state = state.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
                (state as i32) >> 8
            })
            .collect()
    };
    let extremes = |n: usize| -> Vec<i32> {
        (0..n)
            .map(|i| {
                if i % 3 == 0 {
                    -(1 << 23)
                } else {
                    (1 << 23) - 1
                }
            })
            .collect()
    };
    for length in [1, 7, 159, 160, 161, 700, 701, 2000] {
        let samples = [
            noise(length, 1),
            extremes(length),
            vec![0; length],
            noise(length, 9),
        ];
        for (unit, block) in [(1, 64), (700, 64), (333, 65_536), (960_000, 100)] {
            if length / unit > 200 {
                continue;
            }
            for settings in [Some(alone()), with_groups(Groups::Given(vec![0; 4]))] {
                let Some(settings) = settings else { continue };
                let profile = Profile::Full;
                let (unit_size, block_size) = (Some(unit), Some(block));
                round_trip(
                    &samples,
                    &Settings {
                        profile,
                        unit_size,
                        block_size,
                        ..settings
                    },
                );
            }
        }
    }
}

/// INT-4: with groups, an element decodes to the same samples whatever happens
/// to the data of the other groups.
#[test]
fn groups_are_independent() {
    use opy_encoder::block::{put_block, put_unit, seal_blocks, Reader, UnitChecks, AUDIO, HEAD};
    let samples = synthetic();
    let Some(settings) = with_groups(Groups::Given(vec![0, 1, 2, 2, 1])) else {
        return;
    };
    let file = round_trip(&samples, &settings);

    // Empties the AUDIO blocks of every element but those of group 2.
    let mut reader = Reader::new(&file[4..]);
    let mut emptied = file[..4].to_vec();
    let mut checks = None;
    while let Some((kind, payload)) = reader.block().unwrap() {
        if kind == HEAD {
            put_block(&mut emptied, HEAD, payload);
            checks = UnitChecks::of(payload).ok();
            continue;
        }
        let mut fields = Reader::new(payload);
        for _ in 0..4 {
            fields.uv().unwrap();
        }
        let check = fields.fields_check().unwrap();
        let start = payload.len() - fields.rest().len();
        let mut unit = payload[..start].to_vec();
        while let Some((kind, audio)) = fields.block().unwrap() {
            if kind != AUDIO {
                continue; // DIGEST, which would tell
            }
            let kept = if matches!(audio[0], 2 | 3) {
                audio
            } else {
                &audio[..1]
            };
            put_block(&mut unit, AUDIO, kept);
        }
        seal_blocks(&mut unit[start..], check);
        put_unit(&mut emptied, &unit, checks.unwrap());
    }
    let (_, decoded) = decode_file(&emptied).unwrap();
    assert!(decoded[2] == samples[2] && decoded[3] == samples[3]);
    assert!(decoded[0] != samples[0]);
}

/// Section 5.8: every unit tells the samples of the source, and a decoder compares.
#[test]
fn units_have_a_digest() {
    use opy_decoder::{Error, Limits, Reader};
    let samples = synthetic();
    let settings = Settings {
        unit_size: Some(7000),
        ..alone()
    };
    let file = encoded(&samples, &settings).unwrap();
    let mut reader = Reader::open(&file).unwrap();
    let head = reader.head().clone();
    let mut decoder = opy_decoder::Decoder::new(&head, &Limits::default()).unwrap();
    let mut units = 0;
    while let Some(unit) = reader.next_unit().unwrap() {
        let digest = unit.digest(&head).unwrap().unwrap();
        for (element, samples) in samples.iter().enumerate() {
            let samples = &samples[unit.start as usize..][..unit.count];
            let bytes: Vec<u8> = samples.iter().flat_map(|s| s.to_le_bytes()).collect();
            assert_eq!(digest.value(element), Some(opy_decoder::crc32(&bytes)));
        }
        assert_eq!(digest.value(samples.len()), None);
        decoder.decode(&unit).unwrap();
        units += 1;
    }
    assert_eq!(units, samples[0].len().div_ceil(7000));

    // The value of the last element in the first unit: only it is told, and only a
    // decoder of that element sees it.
    use opy_encoder::block::{put_unit, seal_blocks, UnitChecks};
    let head_block = whole_blocks(&file)[0].len();
    let mut blocks = opy_encoder::block::Reader::new(&file[4..]);
    let checks = UnitChecks::of(blocks.block().unwrap().unwrap().1).unwrap();
    let mut unit = blocks.block().unwrap().unwrap().1.to_vec();
    let at = unit.len() - 3; // before the check of DIGEST, the last block
    unit[at] ^= 1;
    let mut fields = opy_encoder::block::Reader::new(&unit);
    for _ in 0..4 {
        fields.uv().unwrap();
    }
    let check = fields.fields_check().unwrap();
    let start = unit.len() - fields.rest().len();
    seal_blocks(&mut unit[start..], check);
    let mut changed = file[..4 + head_block].to_vec();
    put_unit(&mut changed, &unit, checks);
    assert!(decode_file(&changed).is_err());
    let unit = Reader::open(&changed)
        .unwrap()
        .next_unit()
        .unwrap()
        .unwrap();
    let last = samples.len() - 1;
    let found = decoder.decode(&unit).err();
    let wrong = Error::WrongDigest {
        unit: 0,
        element: last,
    };
    assert_eq!(found, Some(wrong));
    let others = opy_decoder::Decoder::for_elements(&head, &Limits::default(), &[0]);
    assert!(others.unwrap().decode(&unit).is_ok());
}

/// The blocks of a file, whole: HEAD, then the units.
fn whole_blocks(file: &[u8]) -> Vec<&[u8]> {
    let mut reader = opy_encoder::block::Reader::new(&file[4..]);
    let mut blocks = vec![];
    loop {
        let from = reader.rest();
        if reader.block().unwrap().is_none() {
            return blocks;
        }
        blocks.push(&from[..from.len() - reader.rest().len()]);
    }
}

/// Section 2: a unit of a stream with other settings is refused; one of a
/// stream with the same settings is decoded, whatever the lengths.
#[test]
fn units_of_another_stream_are_refused() {
    let samples = synthetic();
    let first = encoded(&samples, &alone()).unwrap();
    let units = whole_blocks(&first);
    let joined = |unit: &[u8]| [b"OPY1", units[0], units[1], unit, &units[3..].concat()].concat();
    assert_eq!(joined(units[2]), first);

    let shorter: Vec<Vec<i32>> = samples.iter().map(|s| s[..29_000].to_vec()).collect();
    let filters = Settings {
        profile: Profile::Full,
        ..alone()
    };
    let foreign = |samples: &[Vec<i32>], settings: &Settings| {
        let second = encoded(samples, settings).unwrap();
        joined(whole_blocks(&second)[2])
    };
    assert_eq!(
        decode_file(&foreign(&samples, &filters)).unwrap_err(),
        StreamError::Invalid("unit damaged, or from a stream with other settings")
    );
    assert!(decode_file(&foreign(&shorter, &alone())).unwrap().1 == samples);
}

#[test]
fn impossible_settings_are_refused() {
    let samples = synthetic();
    let mut wrong = vec![
        Settings {
            unit_size: Some(0),
            ..alone()
        },
        Settings {
            block_size: Some(63),
            ..alone()
        },
        Settings {
            order: 33,
            ..alone()
        },
    ];
    wrong.extend(with_groups(Groups::Given(vec![0; 4])));
    wrong.extend(with_groups(Groups::Given(vec![0, 0, 0, 0, 5])));
    if !cross::AVAILABLE {
        wrong.push(Settings {
            cross_prediction: Some(CrossSettings::default()),
            ..alone()
        });
    }
    for settings in wrong {
        assert!(
            matches!(encoded(&samples, &settings), Err(Error::Refused(_))),
            "{settings:?}"
        );
    }
    assert!(matches!(
        encoded(&[vec![]], &alone()),
        Err(Error::Refused(_))
    ));
}

fn refusal(result: Result<Vec<u8>, Error>) -> String {
    match result {
        Err(Error::Refused(reason)) => reason,
        other => panic!("not refused: {other:?}"),
    }
}

/// Alone, and with groups chosen from a first look at the source.
fn both_ways() -> impl Iterator<Item = Settings> {
    [Some(alone()), with_groups(Groups::Automatic { largest: 8 })]
        .into_iter()
        .flatten()
}

#[test]
fn unequal_lengths_are_refused() {
    for samples in [
        [vec![1], vec![2, 3]],
        [vec![1, 2], vec![3]],
        [vec![], vec![1]],
    ] {
        for settings in both_ways() {
            let reason = refusal(encoded(&samples, &settings));
            assert!(reason.starts_with("element 1 has"), "{reason}");
        }
    }
}

#[test]
fn samples_outside_24_bits_are_refused() {
    for wrong in [1 << 23, -(1 << 23) - 1, i32::MAX, i32::MIN] {
        let mut samples = vec![vec![0; 8000]; 2];
        samples[1][7500] = wrong;
        for settings in both_ways() {
            let reason = refusal(encoded(&samples, &settings));
            assert!(reason.starts_with("sample 7500 of element 1"), "{reason}");
        }
    }
}

/// A source of silence that claims these dimensions and answers every read with
/// `answer(count)`.
struct Claimed<F> {
    elements: usize,
    total: u64,
    answer: F,
}

impl<F: FnMut(usize) -> std::io::Result<Vec<Vec<i32>>>> Source for Claimed<F> {
    fn elements(&self) -> usize {
        self.elements
    }

    fn sample_rate(&self) -> u32 {
        48_000
    }

    fn total(&self) -> u64 {
        self.total
    }

    fn read(&mut self, _: u64, count: usize) -> std::io::Result<Vec<Vec<i32>>> {
        (self.answer)(count)
    }
}

#[test]
fn reads_of_the_wrong_shape_are_refused() {
    type Answer = fn(usize) -> Vec<Vec<i32>>;
    let answers: [Answer; 5] = [
        |_| vec![],
        |n| vec![vec![0; n]],
        |n| vec![vec![0; n]; 3],
        |n| vec![vec![0; n], vec![0; n - 1]],
        |n| vec![vec![0; n + 1], vec![0; n]],
    ];
    for answer in answers {
        for settings in both_ways() {
            let mut source = Claimed {
                elements: 2,
                total: 100,
                answer: |n| Ok(answer(n)),
            };
            let result = encode(&mut source, None, &mut vec![], &settings);
            assert!(matches!(result, Err(Error::Refused(_))), "{result:?}");
        }
    }
}

/// The limit on the samples of a unit is that of the check decoder. Settings
/// within it get as far as the first read.
#[test]
fn units_too_large_to_check_are_refused() {
    // 2^26 samples over 255 elements: 263172 of each, and a little.
    for (unit_size, total, refused) in [
        (263_172, 1 << 30, false),
        (263_173, 1 << 30, true),
        (960_000, 263_172, false),
        (960_000, 263_173, true),
    ] {
        let mut source = Claimed {
            elements: 255,
            total,
            answer: |_| Err(std::io::Error::other("read")),
        };
        let settings = Settings {
            unit_size: Some(unit_size),
            ..alone()
        };
        let mut file = vec![];
        match encode(&mut source, None, &mut file, &settings) {
            Err(Error::Refused(reason)) if refused => {
                assert!(reason.contains("smaller unit"), "{reason}");
                assert!(file.is_empty());
            }
            Err(Error::Read(_)) if !refused => {}
            other => panic!("{unit_size} {total}: {other:?}"),
        }
    }
}

#[test]
fn too_many_threads_are_refused() {
    let samples = [vec![1, 2, 3]];
    let with_threads = |threads| {
        let settings = Settings { threads, ..alone() };
        encoded(&samples, &settings)
    };
    for threads in [0, 1, MAX_THREADS] {
        assert!(with_threads(threads).is_ok());
    }
    for threads in [MAX_THREADS + 1, usize::MAX] {
        assert!(refusal(with_threads(threads)).contains("threads"));
    }
}

/// Damage gives an error, never a panic and never wrong samples.
#[test]
fn damaged_files_are_refused() {
    let file = encoded(&synthetic(), &alone()).unwrap();
    for length in (0..100).chain([file.len() - 1]) {
        assert!(decode_file(&file[..length]).is_err(), "cut at {length}");
    }
    for position in (0..100).chain([file.len() - 1]) {
        let mut damaged = file.clone();
        damaged[position] ^= 0x10;
        assert!(decode_file(&damaged).is_err(), "byte {position}");
    }
}
