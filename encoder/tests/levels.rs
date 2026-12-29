// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright 2026 The OPY format authors

//! The level that a file claims, the size of its largest unit, and units that
//! begin where the caller asks.

use opy_decoder::{Decoder, Limits, Reader};
use opy_encoder::block::SIGNATURE;
use opy_encoder::cross;
use opy_encoder::encoder::{encode, CrossSettings, Error, Groups, Report, Settings};
use opy_encoder::source::MemorySource;

const RATE: usize = 48_000;

/// Noise, different in each element.
fn noise(elements: usize, length: usize) -> Vec<Vec<i32>> {
    let mut state = 1u32;
    let mut next = || {
        state = state.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
        (state >> 8) as i32 % 5000
    };
    (0..elements)
        .map(|_| (0..length).map(|_| next()).collect())
        .collect()
}

fn encoded(samples: &[Vec<i32>], settings: &Settings) -> Result<(Vec<u8>, Report), Error> {
    let mut source = MemorySource {
        sample_rate: RATE as u32,
        samples: samples.to_vec(),
    };
    let mut file = vec![];
    let report = encode(&mut source, None, &mut file, settings)?;
    Ok((file, report))
}

/// The file with the header that the report gives.
fn completed(mut file: Vec<u8>, report: &Report) -> Vec<u8> {
    let place = SIGNATURE.len()..SIGNATURE.len() + report.head.len();
    file[place].copy_from_slice(&report.head);
    file
}

/// Start and length of each unit, and the samples, from the reference decoder.
#[allow(clippy::type_complexity)]
fn decoded(file: &[u8]) -> Result<(Vec<(u64, usize)>, Vec<Vec<i32>>), opy_decoder::Error> {
    let mut reader = Reader::open(file)?;
    let limits = Limits {
        without_level: true,
        ..Limits::default()
    };
    let mut decoder = Decoder::new(reader.head(), &limits)?;
    let mut samples = vec![vec![]; reader.head().elements()];
    let mut units = vec![];
    while let Some(unit) = reader.next_unit()? {
        units.push((unit.start, unit.count));
        let unit = decoder.decode(&unit)?;
        for (element, samples) in samples.iter_mut().enumerate() {
            samples.extend(unit.samples(element).unwrap());
        }
    }
    Ok((units, samples))
}

fn refusal(samples: &[Vec<i32>], settings: &Settings) -> String {
    match encoded(samples, settings) {
        Err(Error::Refused(reason)) => reason,
        other => panic!("{other:?}"),
    }
}

#[test]
fn units_begin_at_the_cuts() {
    let samples = noise(3, 2500);
    let settings = Settings {
        unit_size: Some(1000),
        // The second one is where a unit would begin after the first one.
        cuts: vec![1301, 301, 1302],
        ..Settings::default()
    };
    for threads in [1, 3] {
        let settings = Settings {
            threads,
            ..settings.clone()
        };
        let (file, report) = encoded(&samples, &settings).unwrap();
        let (units, found) = decoded(&completed(file, &report)).unwrap();
        assert_eq!(
            units,
            [(0, 301), (301, 1000), (1301, 1), (1302, 1000), (2302, 198)]
        );
        assert_eq!(found, samples);
    }
    for outside in [0, 2500] {
        let settings = Settings {
            cuts: vec![outside],
            ..settings.clone()
        };
        assert!(refusal(&samples, &settings).contains("cut at sample"));
    }
}

/// The header comes first in the file, and is completed at the end.
#[test]
fn the_largest_unit_is_stated() {
    let samples = noise(2, 2500);
    let settings = Settings {
        unit_size: Some(1000),
        ..Settings::default()
    };
    let (file, report) = encoded(&samples, &settings).unwrap();
    assert_eq!(Reader::open(&file).unwrap().head().largest_unit, 0);
    assert_eq!(decoded(&file).unwrap().1, samples);

    let file = completed(file, &report);
    let largest = Reader::open(&file).unwrap().head().largest_unit;
    assert_eq!(largest, report.header.largest_unit);
    assert_eq!(decoded(&file).unwrap().1, samples);
    // No unit is as large as one byte more, and one is as large as stated.
    let mut less = report.header.clone();
    less.largest_unit -= 1;
    let mut head = vec![];
    opy_encoder::block::put_block(&mut head, opy_encoder::block::HEAD, &less.write());
    let mut wrong = file.clone();
    wrong[SIGNATURE.len()..SIGNATURE.len() + head.len()].copy_from_slice(&head);
    assert_eq!(
        decoded(&wrong).unwrap_err(),
        opy_decoder::Error::UnitLargerThanStated(largest)
    );
}

#[test]
fn the_lowest_level_is_claimed() {
    let level = |elements, length, unit_size, cuts: &[u64]| {
        let samples = noise(elements, length);
        let settings = Settings {
            unit_size: Some(unit_size),
            cuts: cuts.to_vec(),
            ..Settings::default()
        };
        let (file, report) = encoded(&samples, &settings).unwrap();
        let file = completed(file, &report);
        let head = Reader::open(&file).unwrap().head().clone();
        assert_eq!(head.level, report.header.level);
        // The reference decoder verifies what the stream claims.
        assert_eq!(decoded(&file).unwrap().1, samples);
        head.level
    };
    assert_eq!(level(2, 100_000, RATE, &[]), 1);
    assert_eq!(level(16, 3000, RATE, &[]), 1);
    assert_eq!(level(17, 3000, RATE, &[]), 2);
    assert_eq!(level(33, 3000, RATE, &[]), 3);
    assert_eq!(level(129, 300, 4800, &[]), 0);
    // Units longer than one second, even if the stream is short.
    assert_eq!(level(1, 3000, RATE + 1, &[]), 0);
    // 20 units in one second, then one more, then more than 50.
    assert_eq!(level(1, 50_000, 2400, &[]), 1);
    assert_eq!(level(1, 50_000, 2400, &[4801]), 3);
    assert_eq!(level(1, 50_000, 900, &[]), 0);
}

#[test]
fn a_level_can_be_asked_for() {
    let samples = noise(17, 3000);
    let asked = |level| Settings {
        level: Some(level),
        ..Settings::default()
    };
    for level in [0, 2, 3] {
        let (_, report) = encoded(&samples, &asked(level)).unwrap();
        assert_eq!(report.header.level, level);
    }
    let reason = refusal(&samples, &asked(1));
    assert!(reason.contains("17 elements, and it allows 16"), "{reason}");
    assert!(refusal(&samples, &asked(4)).contains("1 to 3"));

    if !cross::AVAILABLE {
        return;
    }
    let with = |level, groups| Settings {
        level,
        cross_prediction: Some(CrossSettings {
            groups,
            references: 8,
        }),
        ..Settings::default()
    };
    // Elements that all predict each other.
    let samples = vec![noise(1, 3000).remove(0); 10];
    let largest = |report: &Report| {
        let groups = &report.header.groups;
        let size = |g| groups.iter().filter(|&other| other == g).count();
        groups.iter().map(size).max().unwrap()
    };
    let automatic = || Groups::Automatic { largest: 16 };
    let (_, free) = encoded(&samples, &with(None, automatic())).unwrap();
    assert_eq!((free.header.level, largest(&free)), (3, 10));
    let (file, kept) = encoded(&samples, &with(Some(1), automatic())).unwrap();
    assert_eq!((kept.header.level, largest(&kept)), (1, 8));
    assert_eq!(decoded(&file).unwrap().1, samples);
    // More references than the lowest level allows do not raise it: fewer are
    // used. The reference decoder counts them.
    let (file, eight) = encoded(&samples[..8], &with(None, automatic())).unwrap();
    assert_eq!((eight.header.level, largest(&eight)), (1, 8));
    assert_eq!(decoded(&file).unwrap().1, samples[..8]);
    // Groups that the caller gives are not changed.
    let reason = refusal(&samples, &with(Some(1), Groups::Given(vec![0; 10])));
    assert!(reason.contains("10 elements in a group"), "{reason}");
}
