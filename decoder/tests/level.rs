// SPDX-License-Identifier: Apache-2.0
// Copyright 2026 The OPY format authors

//! Section 10: a stream that claims a level keeps within it.

mod common;

use common::writer::*;
use common::*;
use opy_decoder::{
    Codes, Curve, Decoder, Error, Event, Grid, Head, LevelCheck, Limit, Limits, Path, Piece,
    Presentation, Property, Reader, Recovery, System, Unit,
};

const GRID: Grid =
    Grid { system: System::Cartesian, position: [10; 3], size: 10, gain: 4, scalar: 10 };

struct Fields {
    tools: u64,
    rate: u64,
    unit: u64,
    total: u64,
    largest: u64,
    groups: Vec<u64>,
    taps: Vec<u64>,
    level: u64,
}

impl Fields {
    fn new(level: u64, elements: u64) -> Self {
        Fields {
            tools: 0,
            rate: 48_000,
            unit: 48_000,
            total: 0,
            largest: 0,
            groups: (0..elements).collect(),
            taps: vec![],
            level,
        }
    }

    fn head(&self) -> Vec<u8> {
        let mut out = vec![1, self.tools, self.rate, 24, self.unit, 4800, 160];
        out.extend([self.total, self.largest, self.groups.len() as u64]);
        out.extend(&self.groups);
        out.push(self.taps.len() as u64);
        self.taps.iter().for_each(|&taps| out.extend([taps, 100]));
        out.push(self.level);
        uvs(&out)
    }

    fn open(&self) -> Result<(), Error> {
        Reader::open(&file(&self.head(), &[])).map(|_| ())
    }
}

fn beyond(limit: Limit) -> Result<(), Error> {
    Err(Error::LevelExceeded(limit))
}

fn presentation(elements: &[u8], level: u8) -> Presentation<'static> {
    let (elements, measurements) = (elements.to_vec(), vec![]);
    Presentation { name: "", language: "", elements, measurements, level, gains: vec![] }
}

/// What a presentation needs, and what decodes it.
#[test]
fn the_level_of_a_presentation() {
    let mut fields = Fields { unit: 1000, ..Fields::new(0, 40) };
    fields.groups = (0..40).map(|element| element / 5).collect();
    let head = Head::parse(&fields.head()).unwrap();
    let needed = |head: &Head| (0..256).filter(|&e| head.counted.holds(e)).collect::<Vec<_>>();
    assert_eq!(needed(&head).len(), 256);
    let alone = head.for_presentation(&presentation(&[3, 39], 1)).unwrap();
    assert_eq!((needed(&alone), alone.level), (vec![3, 39], 1));
    assert_eq!(Head { level: 0, counted: head.counted, ..alone.clone() }, head);
    // From one to another.
    let other = alone.for_presentation(&presentation(&[0], 2)).unwrap();
    assert_eq!((needed(&other), other.level), (vec![0], 2));
    let refused =
        |elements: &[u8], level| head.for_presentation(&presentation(elements, level)).map(|_| ());
    assert_eq!(refused(&[0, 40], 1), Err(Error::InvalidElement(40)));
    assert_eq!(refused(&[], 1), Ok(()));
    let many: Vec<u8> = (0..17).collect();
    assert_eq!(refused(&many[1..], 1), Ok(()));
    assert_eq!(refused(&many, 1), beyond(Limit::Elements));
    assert_eq!(refused(&many, 2), Ok(()));
    assert_eq!(refused(&many, 0), Ok(()));

    // The largest unit that HEAD states counts whole.
    let stated = Fields { largest: 3_072_001, unit: 1000, ..Fields::new(0, 40) };
    let stated = Head::parse(&stated.head()).unwrap();
    let claimed = |level| stated.for_presentation(&presentation(&[0], level)).map(|_| ());
    assert_eq!((claimed(1), claimed(2)), (beyond(Limit::UnitBytes), Ok(())));

    let limits = |level, elements| Limits { level, elements, ..Limits::default() };
    let refused = |head, limits| Decoder::new(head, &limits).err();
    assert_eq!(refused(&head, limits(3, 255)), Some(Error::LimitExceeded(Limit::Level)));
    assert_eq!(refused(&alone, limits(1, 2)), None);
    assert_eq!(refused(&alone, limits(1, 1)), Some(Error::LimitExceeded(Limit::Elements)));
    assert_eq!(refused(&other, limits(1, 2)), Some(Error::LimitExceeded(Limit::Level)));
    // Neither HEAD nor the presentation claims one.
    let none = head.for_presentation(&presentation(&[0], 0)).unwrap();
    assert_eq!(refused(&none, limits(3, 255)), Some(Error::LimitExceeded(Limit::Level)));
    let only = |element| Decoder::for_elements(&alone, &limits(1, 2), &[element]).err();
    assert_eq!((only(39), only(38)), (None, Some(Error::InvalidElement(38))));
    assert!(limits(2, 1).accept_level(2) && !limits(2, 1).accept_level(3));
    assert!(!any_level().accept_level(0));

    fields.tools = 1;
    if !cfg!(feature = "cross-prediction") {
        return assert_eq!(fields.open(), Err(Error::CrossPredictionLeftOut));
    }
    let head = Head::parse(&fields.head()).unwrap();
    let grouped = head.for_presentation(&presentation(&[3, 39], 1)).unwrap();
    assert_eq!(needed(&grouped), [0, 1, 2, 3, 4, 35, 36, 37, 38, 39]);
}

/// The table, at each bound and just beyond.
#[test]
fn what_the_header_shows() {
    for (level, elements, rate, samples, bytes) in [
        (1, 16, 48_000, 768_000, 3_072_000),
        (2, 32, 96_000, 3_072_000, 12_288_000),
        (3, 128, 192_000, 12_288_000, 49_152_000),
    ] {
        let of = |elements| Fields { unit: 1000, ..Fields::new(level, elements) };
        assert_eq!(of(elements).open(), Ok(()));
        assert_eq!(of(elements + 1).open(), beyond(Limit::Elements));
        // No level, no bound.
        assert_eq!(Fields { level: 0, ..of(elements + 1) }.open(), Ok(()));

        let of = |rate| Fields { rate, unit: 1000, ..Fields::new(level, 1) };
        assert_eq!(of(rate).open(), Ok(()));
        if level < 3 {
            assert_eq!(of(rate + 1).open(), beyond(Limit::SampleRate));
        }
        let of = |unit| Fields { unit, ..Fields::new(level, 1) };
        assert_eq!(of(48_000).open(), Ok(()));
        assert_eq!(of(48_001).open(), beyond(Limit::UnitSize));
        let unit = samples / elements;
        let of = |unit| Fields { unit, rate, ..Fields::new(level, elements) };
        assert_eq!(of(unit).open(), Ok(()));
        if unit < rate {
            assert_eq!(of(unit + 1).open(), beyond(Limit::UnitSamples));
        }
        let of = |largest| Fields { largest, ..Fields::new(level, 1) };
        assert_eq!(of(bytes).open(), Ok(()));
        assert_eq!(of(bytes + 1).open(), beyond(Limit::UnitBytes));
        let of = |more| Fields { taps: vec![512, 511, more], ..Fields::new(level, 1) };
        assert_eq!(of(1).open(), Ok(()));
        assert_eq!(of(2).open(), beyond(Limit::Taps));
    }
}

#[test]
fn coding_groups() {
    for (level, largest) in [(1, 8), (2, 8), (3, 16)] {
        let of = |size: u64, tools| {
            let mut fields = Fields { tools, unit: 1000, ..Fields::new(level, 16) };
            fields.groups[..size as usize].fill(0);
            if size < 16 {
                fields.groups[size as usize..].fill(1);
            }
            fields.open()
        };
        // Without prediction they have no effect.
        assert_eq!(of(16, 0), Ok(()));
        if cfg!(feature = "cross-prediction") {
            assert_eq!(of(8, 1), Ok(()));
            let nine = if largest >= 9 { Ok(()) } else { beyond(Limit::GroupElements) };
            assert_eq!(of(9, 1), nine);
        }
    }
}

fn units(starts: &[u64], rate: u64) -> Vec<Vec<u8>> {
    let ends = starts[1..].iter().copied().chain([starts[starts.len() - 1] + rate / 100]);
    let units = starts.iter().zip(ends).enumerate();
    units
        .map(|(i, (&start, end))| unit(i as u64, start, end - start, 0, &[audio(0, &[])]))
        .collect()
}

/// In any second, wherever it starts.
#[test]
fn units_in_one_second() {
    for (level, most) in [(1, 20), (2, 20), (3, 50)] {
        let fields = Fields::new(level, 1);
        let run =
            |starts: &[u64]| decode(&file(&fields.head(), &units(starts, 48_000))).map(|_| ());
        // A long unit, then `most` that begin within a second, then the next one
        // exactly one second after the first of them, or one sample before.
        let burst = |last: u64| {
            let mut starts = vec![0];
            starts.extend((0..most).map(|i| 48_000 + 100 * i));
            starts.push(48_000 + last);
            starts
        };
        assert_eq!(run(&burst(48_000)), Ok(()));
        assert_eq!(run(&burst(47_999)), beyond(Limit::UnitsPerSecond));
        let starts: Vec<u64> = (0..=most).collect();
        assert_eq!(run(&starts), beyond(Limit::UnitsPerSecond));
        assert_eq!(run(&starts[1..].iter().map(|s| s - 1).collect::<Vec<_>>()), Ok(()));
        let free = Fields::new(0, 1);
        assert!(decode(&file(&free.head(), &units(&starts, 48_000))).is_ok());
    }
}

/// Units that are missing began somewhere: a gap needs room for them.
#[test]
fn missing_units_count_too() {
    let run = |size: u64, first: u64, index: u64, start: u64| {
        let head = Fields { unit: size, ..Fields::new(1, 1) }.head();
        let sound = || [audio(0, &[])];
        let units = [unit(0, 0, first, 0, &sound()), unit(index, start, 1, 0, &sound())];
        let file = file(&head, &units);
        let mut recovery = Recovery::open(&file).unwrap();
        while recovery.next_piece()?.is_some() {}
        assert!(recovery.is_damaged());
        Ok(())
    };
    // 21 units in 21 samples; the twenty-first must begin one second later.
    assert_eq!(run(48_000, 1, 20, 20), beyond(Limit::UnitsPerSecond));
    assert_eq!(run(48_000, 1, 20, 47_999), beyond(Limit::UnitsPerSecond));
    assert_eq!(run(48_000, 1, 20, 48_000), Ok(()));
    assert_eq!(run(48_000, 1, 19, 19), Ok(()));
    assert_eq!(run(48_000, 1, 41, 96_000), beyond(Limit::UnitsPerSecond));
    assert_eq!(run(48_000, 1, 41, 96_001), Ok(()));
    // With units of 2500 samples at most, unit 40 begins at 96000 or later, so
    // unit 31 at 73500 or later.
    assert_eq!(run(2500, 2500, 31, 73_499), beyond(Limit::UnitsPerSecond));
    assert_eq!(run(2500, 2500, 31, 73_500), Ok(()));
}

#[test]
fn a_seek_starts_the_count_again() {
    let starts: Vec<u64> = (0..20).chain([48_000]).collect();
    let file = file(&Fields::new(1, 1).head(), &units(&starts, 48_000));
    let mut reader = Reader::open(&file).unwrap();
    for from in 0..=21 {
        reader.seek(from).unwrap();
        let mut count = from;
        while reader.next_unit().unwrap().is_some() {
            count += 1;
        }
        assert_eq!(count, 21);
    }
}

/// PROGRAMME and SOURCE together; blocks that are skipped do not count.
#[test]
fn bytes_before_the_first_unit() {
    let head = Fields { total: 100, ..Fields::new(1, 1) }.head();
    let programme = block(2, &programme_bytes(&GRID, 1));
    let sound = unit(0, 0, 100, 0, &[audio(0, &[])]);
    for (size, expected) in [(65_536, Ok(())), (65_537, beyond(Limit::ConfigurationBytes))] {
        let source = |length: usize| block(10, &vec![0; length]);
        let framing = source(60_000).len() - 60_000;
        let source = source(size - programme.len() - framing);
        assert_eq!(programme.len() + source.len(), size);
        let blocks = [programme.clone(), block(8, &[0; 70_000]), source, sound.clone()];
        assert_eq!(decode(&file(&head, &blocks)).map(|_| ()), expected);
    }
}

/// The whole stream counts for a presentation, from the unit where it is chosen.
#[test]
fn a_presentation_chosen_on_the_way() {
    let starts: Vec<u64> = (0..60).map(|i| i * 2000).collect();
    let head = Fields { unit: 2000, ..Fields::new(3, 1) }.head();
    let units = units(&starts, 48_000);
    let whole = file(&head, &units);
    let (first, third) = (presentation(&[0], 1), presentation(&[0], 3));
    // After so many units; 24 of them begin in one second.
    for after in [0, 10] {
        let mut reader = Reader::open(&whole).unwrap();
        (0..after).for_each(|_| assert!(reader.next_unit().unwrap().is_some()));
        reader.go_by(&first).unwrap();
        assert_eq!(reader.head().level, 1);
        (0..20).for_each(|_| assert!(reader.next_unit().unwrap().is_some()));
        assert_eq!(reader.next_unit().map(|_| ()), beyond(Limit::UnitsPerSecond));

        let mut recovery = Recovery::open(&whole).unwrap();
        (0..after).for_each(|_| assert!(recovery.next_piece().unwrap().is_some()));
        recovery.go_by(&first).unwrap();
        (0..20).for_each(|_| assert!(recovery.next_piece().unwrap().is_some()));
        assert_eq!(recovery.next_piece().map(|_| ()), beyond(Limit::UnitsPerSecond));

        // Back to a level with room for them.
        let mut reader = Reader::open(&whole).unwrap();
        reader.go_by(&first).unwrap();
        (0..after).for_each(|_| assert!(reader.next_unit().unwrap().is_some()));
        reader.go_by(&third).unwrap();
        while reader.next_unit().unwrap().is_some() {}
    }
    // Units that are missing have no room in the level of the presentation.
    let holed = file(&head, &[&units[..1], &units[25..]].concat());
    let play = |presentation| {
        let mut recovery = Recovery::open(&holed).unwrap();
        recovery.go_by(presentation).unwrap();
        while recovery.next_piece()?.is_some() {}
        assert!(recovery.is_damaged());
        Ok(())
    };
    assert_eq!(play(&first), beyond(Limit::UnitsPerSecond));
    assert_eq!(play(&third), Ok(()));

    // Nor those that are missing after the unit where it was chosen, before another one or
    // the end.
    let short = |total| Fields { unit: 1600, total, ..Fields::new(3, 1) }.head();
    let starts: Vec<u64> = (0..52).map(|i| i * 1600).collect();
    let units = self::units(&starts, 1600);
    let holed = file(&short(0), &[&units[..2], &units[50..]].concat());
    let cut = file(&short(52 * 1600), &units[..2]);
    for file in [&holed, &cut] {
        let play = |presentation| {
            let mut recovery = Recovery::open(file).unwrap();
            (0..2).for_each(|_| assert!(recovery.next_piece().unwrap().is_some()));
            recovery.go_by(presentation).unwrap();
            while recovery.next_piece()?.is_some() {}
            Ok(())
        };
        assert_eq!(play(&first), beyond(Limit::UnitsPerSecond));
        assert_eq!(play(&third), Ok(()));
    }

    // An error changes nothing.
    let units = self::units(&[0, 2000], 48_000);
    let large = file(
        &head,
        &[&[block(2, &programme_bytes(&GRID, 1)), block(10, &[0; 65_536])], &units[..2]].concat(),
    );
    let mut reader = Reader::open(&large).unwrap();
    let mut recovery = Recovery::open(&large).unwrap();
    assert_eq!(reader.go_by(&first), beyond(Limit::ConfigurationBytes));
    assert_eq!(recovery.go_by(&first), beyond(Limit::ConfigurationBytes));
    assert_eq!((reader.head().level, recovery.head().level), (3, 3));
    assert!(reader.next_unit().unwrap().is_some());
}

/// A unit of one second with metadata, the only one or the second one.
fn described(level: u64, first: bool, inside: &[Vec<u8>]) -> Vec<u8> {
    let head = Fields::new(level, 1).head();
    let blocks = [&[audio(0, &[])], inside].concat();
    let mut units = vec![block(2, &programme_bytes(&GRID, 1))];
    if first {
        units.push(unit(0, 0, 48_000, 0, &blocks));
    } else {
        units.push(unit(0, 0, 100, 0, &[audio(0, &[])]));
        units.push(unit(1, 100, 48_000, 0, &blocks));
    }
    file(&head, &units)
}

/// A MOTION of so many events of element 0, in a unit of one second.
fn motion_of(count: usize) -> Vec<u8> {
    let event = Event { time: 0, ramp: 0, codes: Codes { snap: Some(true), ..Codes::default() } };
    let events: Vec<_> = (0..count).map(|i| (i, event)).collect();
    let record = record_bytes(0, &mut Model::new(&GRID), &events, 0, 48_000);
    block(4, &[uvs(&[1]), record].concat())
}

/// The same for curves. The first one began before the unit.
fn curves_of(count: usize) -> Vec<u8> {
    let mut out = uvs(&[count as u64]);
    for i in 0..count as i64 {
        let curve = Curve {
            element: 0,
            property: Property::Size,
            begin: 2 * i - 1,
            duration: 2,
            deviation: 0,
            path: Path::Line([[0; 3]; 2]),
            progress: None,
        };
        out.extend(sized(&curve_bytes(&curve, 0)));
    }
    block(6, &out)
}

#[test]
fn events_and_curves_of_a_unit() {
    for (level, events, curves) in [(1, 250, 50), (2, 250, 50), (3, 1000, 200), (0, 5000, 5000)] {
        let read = |first, events, curves| {
            let file = described(level, first, &[motion_of(events), curves_of(curves)]);
            let mut reader = Reader::open(&file).unwrap();
            reader.seek(u64::from(!first)).unwrap();
            let programme = reader.programme().unwrap();
            let unit = reader.next_unit().unwrap().unwrap();
            let motion = unit.motion(programme.as_ref()).map(|_| ());
            (motion, unit.curves(reader.head()).map(|_| ()))
        };
        // A curve under way counts where it began, or in the first unit.
        assert_eq!(read(true, events, curves), (Ok(()), Ok(())));
        assert_eq!(read(false, events, curves + 1), (Ok(()), Ok(())));
        if level > 0 {
            let expected = (beyond(Limit::Events), beyond(Limit::Curves));
            assert_eq!(read(true, events + 1, curves + 1), expected);
            assert_eq!(read(false, events + 1, curves + 2), expected);
        }
    }
}

/// A right check around data beyond the level, in a damaged unit: it is lost, and a player
/// goes on (section 11).
#[test]
fn damage_beyond_the_level_of_a_presentation() {
    let head = Fields::new(3, 1).head();
    let inside = [audio(0, &[]), motion_of(251), curves_of(51), block(8, &[1])];
    let first = unit(0, 0, 48_000, 0, &inside);
    let sound = unit(1, 48_000, 48_000, 0, &[audio(0, &[]), motion_of(1)]);
    let after = sound.len();
    let mut damaged = file(&head, &[block(2, &programme_bytes(&GRID, 1)), first, sound]);
    // The check of the last block of the first one, before that of the unit.
    let check = damaged.len() - after - 5;
    damaged[check] ^= 1;
    let read = |level| {
        let mut recovery = Recovery::open(&damaged).unwrap();
        recovery.go_by(&presentation(&[0], level)).unwrap();
        let programme = recovery.programme().unwrap();
        let Ok(Some(Piece::Damaged(unit))) = recovery.next_piece() else { panic!("whole") };
        let motion = unit.motion(programme.as_ref()).map(|_| ());
        let curves = unit.curves(recovery.head()).map(|_| ());
        let Ok(Some(Piece::Unit(unit))) = recovery.next_piece() else { panic!("lost") };
        assert!(unit.motion(programme.as_ref()).unwrap().is_some());
        (motion, curves)
    };
    assert_eq!(read(1), (beyond(Limit::Events), beyond(Limit::Curves)));
    assert_eq!(read(3), (Ok(()), Ok(())));
}

/// The same for references: the element is silent.
#[cfg(feature = "cross-prediction")]
#[test]
fn damaged_references_beyond_the_level_of_a_presentation() {
    let mut random = Random(9);
    let mut found = 0;
    for _ in 0..3000 {
        let mut fields = Fields { tools: 1, unit: 100, total: 100, ..Fields::new(3, 8) };
        fields.groups.fill(0);
        let mut blocks: Vec<_> = (0..8).map(|e| audio(e, &random.sound())).collect();
        blocks.push(block(8, &[1]));
        let mut file = file(&fields.head(), &[unit(0, 0, 100, 0, &blocks)]);
        let check = file.len() - 5;
        file[check] ^= 1;
        let lost = |level| {
            let mut recovery = Recovery::open(&file).unwrap();
            recovery.go_by(&presentation(&[7], level)).unwrap();
            let mut decoder = Decoder::new(recovery.head(), &Limits::default()).unwrap();
            let Ok(Some(Piece::Damaged(unit))) = recovery.next_piece() else { panic!("whole") };
            let decoded = decoder.decode_damaged(&unit).unwrap();
            assert!(recovery.next_piece().unwrap().is_none());
            (0..8).map(|element| decoded.is_lost(element)).collect::<Vec<_>>()
        };
        let (one, three) = (lost(1), lost(3));
        if three == [false; 8] && one != three {
            // With those that come later, which may refer to it.
            let first = one.iter().position(|&lost| lost).unwrap();
            assert!(first >= 5 && one[first..].iter().all(|&lost| lost));
            found += 1;
        }
    }
    assert!(found > 5, "{found}");
}

/// The published streams with their references bounded: element 0 of a group
/// has none, and the coded data of the others is real.
#[cfg(feature = "cross-prediction")]
#[test]
fn references_are_counted() {
    // An arithmetic decoder of random data finds any number of references.
    let mut random = Random(9);
    let (mut within, mut above) = (0, 0);
    for _ in 0..12_000 {
        let mut fields = Fields { tools: 1, unit: 100, total: 100, ..Fields::new(1, 8) };
        fields.groups.fill(0);
        let blocks: Vec<_> = (0..8).map(|e| audio(e, &random.sound())).collect();
        let sound = unit(0, 0, 100, 0, &blocks);
        let claimed = decode(&file(&fields.head(), std::slice::from_ref(&sound)));
        fields.level = 0;
        let free = decode(&file(&fields.head(), &[sound]));
        match claimed {
            Err(Error::LevelExceeded(Limit::References)) => above += 1,
            claimed => {
                assert_eq!(claimed, free);
                within += 1;
            }
        }
    }
    assert!(within > 20 && above > 20, "{within} within, {above} above");
}

/// The samples missing at the end need units too.
#[test]
fn units_missing_at_the_end() {
    let run = |size: u64, total: u64, units: u64| {
        let head = Fields { unit: size, total, ..Fields::new(1, 1) }.head();
        let units: Vec<_> = (0..units).map(|i| unit(i, i, 1, 0, &[audio(0, &[])])).collect();
        let file = file(&head, &units);
        let mut recovery = Recovery::open(&file).unwrap();
        while recovery.next_piece()?.is_some() {}
        assert!(recovery.is_damaged());
        Ok(())
    };
    assert_eq!(run(48_000, 21, 20), beyond(Limit::UnitsPerSecond));
    assert_eq!(run(48_000, 20, 19), Ok(()));
    // Without any unit left: 20 begin in one second, and the next one after it.
    assert_eq!(run(2400, 1 << 40, 0), Ok(()));
    assert_eq!(run(2399, 20 * 2399, 0), Ok(()));
    assert_eq!(run(2399, 20 * 2399 + 1, 0), beyond(Limit::UnitsPerSecond));
    // Ten short units, then long ones: unit 20 begins in the first second, or later.
    assert_eq!(run(4800, 10 + 10 * 4800, 10), Ok(()));
    assert_eq!(run(4800, 10 + 10 * 4800 + 1, 10), Ok(()));
    assert_eq!(run(4798, 10 + 10 * 4798, 10), Ok(()));
    assert_eq!(run(4798, 10 + 10 * 4798 + 1, 10), beyond(Limit::UnitsPerSecond));
}

/// A container may give a unit of any number.
#[test]
fn the_largest_index() {
    let bytes = Fields::new(1, 1).head();
    let head = Head::parse(&bytes).unwrap();
    let mut check = LevelCheck::new(&head);
    let mut place = |index, start| {
        let block = unit(index, start, 1, 0, &[audio(0, &[])]);
        let size = block.len();
        let file = file(&bytes, &[block]);
        let block = &file[file.len() - size..];
        let (payload, _, end) = unit_fields(block).unwrap();
        check.unit(&Unit::parse(&block[payload..end - 4], &head).unwrap(), size)
    };
    assert_eq!(place(0, 0), Ok(()));
    assert_eq!(place((1 << 63) - 1, 2), beyond(Limit::UnitsPerSecond));
}
