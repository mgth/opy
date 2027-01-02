// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright 2026 The OPY format authors

//! Section 10: streams at the bounds of the level that they claim, and just
//! beyond one of them.

use crate::common::dump::Output;
use crate::common::writer::*;
use crate::common::*;
use crate::scene::{at, objects, programme_payload, size, Film, ROOM};
use crate::sound::Sound;
use crate::{Accepted, Refused};
use opy_decoder::{Codes, Presentation, Property};
use opy_encoder::coefficients::Coefficients;
use opy_encoder::cross::Weights;
use opy_encoder::filter::FilterShape;
use opy_encoder::header::Header;

/// HEAD at every bound that it can reach alone: M, sample rate, U, M x U, taps and
/// size of a unit. A whole file has 300 samples, in one unit.
fn header(level: u8) -> Header {
    let (elements, sample_rate, unit_size, largest_unit) = match level {
        1 => (16, 48_000, 48_000, 3_072_000),
        2 => (32, 96_000, 96_000, 12_288_000),
        _ => (128, 192_000, 96_000, 49_152_000),
    };
    Header {
        cross_prediction: false,
        sample_rate,
        unit_size,
        block_size: 64,
        total: 300,
        largest_unit,
        groups: vec![0; elements],
        filters: vec![FilterShape { taps: 512, rate: 100 }; 2],
        level,
    }
}

fn silence(header: &Header) -> Vec<u8> {
    let blocks: Vec<_> = (0..header.elements() as u64).map(|e| audio(e, &[])).collect();
    file(&header.write(), &[unit(0, 0, 300, 0, &blocks)])
}

pub fn accepted() -> Vec<Accepted> {
    let mut out = Vec::new();
    for (level, name) in [(1, "level-1"), (2, "level-2"), (3, "level-3")] {
        let header = header(level);
        let samples = vec![vec![0; 300]; header.elements()];
        out.push(Accepted {
            name,
            rules: &["3.level", "3.largest-unit", "10.header"],
            about: "HEAD at every bound of the level that it can reach without a large file. The \
                    coding group is larger than the bound, which does not count without \
                    prediction.",
            file: silence(&header),
            output: Output { units: vec![300], samples, ..Output::default() },
            points: vec![],
        });
    }
    for (level, name) in [(1, "level-1-units"), (2, "level-2-units"), (3, "level-3-units")] {
        let (file, units) = crowded(level, 48_000);
        let samples = vec![vec![0; units.iter().sum()]];
        let about = "As many UNIT blocks as allowed begin in one second, the next one exactly one \
                     second after the first of them. A unit of 47000 samples comes before: \
                     the second does not start at a multiple of one.";
        let output = Output { units, samples, ..Output::default() };
        out.push(Accepted { name, rules: &["10.units"], about, file, output, points: vec![] });
    }
    let samples = vec![vec![0; 300]; 2];
    out.push(Accepted {
        name: "level-1-configuration",
        rules: &["10.configuration"],
        about: "PROGRAMME and a SOURCE block of 65536 bytes together, and one that is skipped.",
        file: configured(65_536),
        output: described(Output { units: vec![300], samples, ..Output::default() }, 65_536),
        points: vec![0],
    });
    for (level, name) in [(1, "level-1-motion"), (2, "level-2-motion"), (3, "level-3-motion")] {
        let (events, curves) = most_motion(level);
        let mut motion = busy(level, events, curves).vector(
            name,
            &["10.events", "10.curves"],
            "As many events of an element and curves of a property as allowed begin in the second \
             unit, the curves after one that is under way at its start and began more than one \
             second before the last of them.",
        );
        motion.points = vec![0, 11, 47_999, 48_000, 48_001, 48_002, 48_003, 48_006, 49_299];
        out.push(motion);
    }
    let mut first = late(1, 0, 49).vector(
        "level-1-first-curves",
        &["10.curves"],
        "The first unit holds 50 curves of one property, one of which began before the file: \
         it counts too.",
    );
    first.points = vec![0, 1, 2, 3, 6, 1299];
    out.push(first);
    let names = [(1, "level-1-references"), (2, "level-2-references"), (3, "level-3-references")];
    for (level, name) in names {
        out.push(referring(level).vector(
            name,
            &["10.group", "10.references"],
            "A coding group as large as allowed, each of whose elements refers to at most as many \
             others as allowed.",
            &mut first_references(most_references(level)),
        ));
    }
    let (events, curves) = most_motion(3);
    let mut film = busy(3, events, curves);
    film.events.push(vec![at(5, 20, size(3, 0, 0))]);
    film.programme.elements.push(film.programme.elements[0]);
    film.programme.presentations = vec![plays([2], 1), plays([0, 1], 3), plays([1], 0)];
    let mut levels = within(film, 3).vector(
        "presentation-levels",
        &["6.3-presentations", "10.presentations"],
        "HEAD claims level 3, for the motion of elements 0 and 1. The first presentation plays \
         element 2 and claims level 1, the second one level 3, the last one none.",
    );
    levels.points = vec![0, 4, 5, 25, 48_000, 48_003, 49_299];
    out.push(levels);
    let header = Header {
        cross_prediction: true,
        level: 0,
        largest_unit: 0,
        groups: (0..129).map(|element| element / 8).collect(),
        ..header(1)
    };
    let mut film = Film::new(ROOM, 300, 300, vec![vec![]; 129]);
    film.head = Some(header.write());
    film.programme.presentations = vec![plays([1, 9], 1), plays(0..17, 2), plays(0..129, 0)];
    out.push(film.vector(
        "presentation-level-alone",
        &["10.presentations", "10.group"],
        "HEAD claims no level, for 129 elements. The first presentation plays two of them, needs \
         the 16 of their coding groups, and claims level 1; the second one needs 24, and claims \
         level 2.",
    ));
    out
}

fn plays(elements: impl IntoIterator<Item = u8>, level: u8) -> Presentation<'static> {
    let elements = elements.into_iter().collect();
    Presentation { name: "", language: "", elements, measurements: vec![], level, gains: vec![] }
}

/// The film with a HEAD of this level, at 48 kHz, within level 1 but for its elements.
fn within(mut film: Film, level: u8) -> Film {
    let groups = vec![0; film.events.len()];
    let unit_size = *film.units.iter().max().unwrap();
    let head = Header { groups, unit_size, total: film.total() as u64, level, ..header(1) };
    film.head = Some(head.write());
    film
}

/// Streams within the level of HEAD, whose first presentation goes beyond its own, 1.
fn presentations(mut add: impl FnMut(&str, usize, &str, &'static str, Vec<u8>)) {
    let described = |file: Vec<u8>, elements: usize, played: &[u8]| {
        let mut programme = objects(vec![ROOM], &vec![0; elements]);
        programme.presentations = vec![plays(played.iter().copied(), 1)];
        let (start, length) = uv_at(&file, 5).unwrap();
        let after = start + length as usize + 2;
        let programme = block(2, &programme_payload(&programme, &[]));
        [&file[..after], &programme, &file[after..]].concat()
    };
    let head = |change: &dyn Fn(&mut Header)| {
        let mut header = Header { unit_size: 1000, level: 3, ..header(1) };
        change(&mut header);
        (silence(&header), header.elements())
    };
    let (file, elements) = head(&|h| h.groups = vec![0; 17]);
    let all: Vec<u8> = (0..17).collect();
    add("elements", 0, "Elements", "it plays 17", described(file, elements, &all));
    let (file, elements) = head(&|h| {
        h.cross_prediction = true;
        h.groups = (0..24).map(|element| element / 8).collect();
    });
    let about = "it plays 3, and needs the 24 of their coding groups";
    add("needed-elements", 0, "Elements", about, described(file, elements, &[0, 8, 16]));
    let (file, elements) = head(&|h| {
        h.cross_prediction = true;
        h.groups = vec![0; 9];
    });
    let about = "it plays one of the 9 elements of a coding group";
    add("group", 0, "GroupElements", about, described(file, elements, &[3]));
    let (file, _) = head(&|h| (h.groups, h.sample_rate) = (vec![0], 48_001));
    add("sample-rate", 0, "SampleRate", "", described(file, 1, &[0]));
    let (file, _) = head(&|h| (h.groups, h.largest_unit) = (vec![0], 3_072_001));
    add("unit-bytes", 0, "UnitBytes", "`largest_unit` is above the bound", described(file, 1, &[]));
    let mut film = Film::new(ROOM, 300, 300, vec![vec![]]);
    film.programme.presentations = vec![plays([0], 1)];
    film.sources = vec![(None, 0, "", vec![0; 65_536])];
    let about = "more than 65536 bytes before the first unit";
    add("configuration", 0, "ConfigurationBytes", about, within(film, 3).write());
    let (file, units) = crowded_with(Header { level: 3, ..header(1) }, 20, 47_999);
    let about = "one UNIT too many begins in one second";
    add("units", units.len() - 1, "UnitsPerSecond", about, described(file, 1, &[0]));
    for (name, limit, events, curves) in [("events", "Events", 251, 1), ("curves", "Curves", 1, 51)]
    {
        let mut film = busy(3, events, curves);
        film.programme.presentations = vec![plays([u8::from(name == "curves")], 1)];
        add(name, 1, limit, "one too many of an element that it plays", within(film, 3).write());
    }
    let mut sound = referring(1);
    sound.header.level = 3;
    let file = sound.write(&mut first_references(5));
    let about = "5 in some blocks";
    add("references", 0, "References", about, described(file, 8, &[7]));
}

pub fn refused() -> Vec<Refused> {
    let mut out = Vec::new();
    let mut add = |name: String, rule, reads, units, limit: &str, about, file| {
        let error = format!("LevelExceeded({limit})");
        out.push(Refused { name, rule, reads, units, error, about, file });
    };
    for level in 1..=3 {
        let usual = || Header { unit_size: 1000, ..header(level) };
        let mut head = |name: &str, rule, limit, about, header: Header| {
            let name = format!("level-{level}-{name}");
            add(name, rule, "samples", 0, limit, about, silence(&header));
        };
        let mut wrong = usual();
        wrong.groups.push(0);
        head("elements", "10.header", "Elements", "", wrong);
        if level < 3 {
            let sample_rate = usual().sample_rate + 1;
            head("sample-rate", "10.header", "SampleRate", "", Header { sample_rate, ..usual() });
        } else {
            let wrong = Header { groups: vec![0; 65], unit_size: 192_000, ..usual() };
            head("unit-samples", "10.header", "UnitSamples", "65 elements, one second", wrong);
        }
        let wrong = Header { groups: vec![0], sample_rate: 44_100, unit_size: 44_101, ..usual() };
        head("unit-size", "10.header", "UnitSize", "one second and one sample", wrong);
        let mut wrong = usual();
        wrong.filters[0].taps += 1;
        head("taps", "10.header", "Taps", "1025 in two filters", wrong);
        let largest_unit = usual().largest_unit + 1;
        let about = "`largest_unit` is above the bound";
        head("unit-bytes", "10.header", "UnitBytes", about, Header { largest_unit, ..usual() });
        let mut wrong = Header { cross_prediction: true, ..usual() };
        let beyond = if level < 3 { 9 } else { 17 };
        (beyond..wrong.groups.len()).for_each(|i| wrong.groups[i] = 1 + (i / 8) as u8);
        head("group", "10.group", "GroupElements", "one element too many", wrong);
    }
    for level in 1..=3 {
        let (file, units) = crowded(level, 47_999);
        let about = "one more UNIT begins one sample before the second has passed";
        let name = format!("level-{level}-units");
        add(name, "10.units", "samples", units.len() - 1, "UnitsPerSecond", about, file);
    }
    let about = "65537 bytes before the first unit";
    let name = "level-1-configuration".into();
    let file = configured(65_537);
    add(name, "10.configuration", "samples", 0, "ConfigurationBytes", about, file);
    for level in 1..=3 {
        let name = |name: &str| format!("level-{level}-{name}");
        let (events, curves) = most_motion(level);
        let file = busy(level, events + 1, curves).write();
        add(name("events"), "10.events", "motion", 1, "Events", "one too many", file);
        let file = busy(level, events, curves + 1).write();
        add(name("curves"), "10.curves", "curves", 1, "Curves", "one too many that begin", file);
        let about = "in the first unit, the curve under way at its start counts too";
        let file = late(level, events, curves).write();
        add(name("first-curves"), "10.curves", "curves", 0, "Curves", about, file);
        let file = referring(level).write(&mut first_references(most_references(level) + 1));
        let about = "one too many in some blocks";
        add(name("references"), "10.references", "samples", 0, "References", about, file);
    }
    presentations(|name, units, limit, about, file| {
        let (name, rule) = (format!("presentation-{name}"), "10.presentations");
        add(name, rule, "presentation", units, limit, about, file);
    });
    let about = "20 units are missing from sample 100 on, and the next one begins 47999 samples later: 21 in less than one second";
    let error = "InvalidUnitIndex(21)".into();
    let (name, rule, file) = ("level-1-hole".into(), "11.count", hole(48_099));
    out.push(Refused { name, rule, reads: "samples", units: 1, error, about, file });
    let about = "20 units of one sample and one sample missing: it would take a unit too many";
    let (name, rule, file) = ("level-1-cut".into(), "11.count", cut(20));
    let error = "Truncated".into();
    out.push(Refused { name, rule, reads: "samples", units: 20, error, about, file });
    out
}

/// One element. A unit of less than one second, then the `most` units allowed, of 100 samples
/// but the last of them, then one that begins `after` samples after the first of these.
fn crowded(level: u8, after: usize) -> (Vec<u8>, Vec<usize>) {
    crowded_with(header(level), if level < 3 { 20 } else { 50 }, after)
}

fn crowded_with(header: Header, most: usize, after: usize) -> (Vec<u8>, Vec<usize>) {
    let mut units = vec![100; most + 1];
    units[0] = 47_000;
    units[most] = after - 100 * (most - 1);
    units.push(100);
    let total = units.iter().sum::<usize>() as u64;
    let header = Header { sample_rate: 48_000, unit_size: 48_000, total, ..header };
    let mut start = 0;
    let blocks = units.iter().enumerate().map(|(index, &count)| {
        let first = start;
        start += count as u64;
        unit(index as u64, first, count as u64, 0, &[audio(0, &[])])
    });
    let header = Header { groups: vec![0], ..header };
    (file(&header.write(), &blocks.collect::<Vec<_>>()), units)
}

/// Units 0 and 21 of a stream of level 1, the second one at sample `start`.
pub fn hole(start: u64) -> Vec<u8> {
    let head = Header { groups: vec![0], total: start + 100, ..header(1) };
    let silent = |index, start| unit(index, start, 100, 0, &[audio(0, &[])]);
    file(&head.write(), &[silent(0, 0), silent(21, start)])
}

/// Units of one sample of a stream of level 1, whose last sample is missing.
pub fn cut(units: u64) -> Vec<u8> {
    let head = Header { groups: vec![0], total: units + 1, ..header(1) };
    let blocks = (0..units).map(|index| unit(index, index, 1, 0, &[audio(0, &[])]));
    file(&head.write(), &blocks.collect::<Vec<_>>())
}

/// The bytes of a SOURCE block that brings PROGRAMME to `bytes`.
fn filling(bytes: usize) -> Vec<u8> {
    let programme = block(2, &programme_payload(&objects(vec![ROOM], &[0, 0]), &[])).len();
    let framing = block(10, &vec![0; 60_000]).len() - 60_000;
    vec![0; bytes - programme - framing - 3] // source, tag and delay
}

fn configured(bytes: usize) -> Vec<u8> {
    let programme = block(2, &programme_payload(&objects(vec![ROOM], &[0, 0]), &[]));
    let source = block(10, &[vec![0; 3], filling(bytes)].concat());
    assert_eq!(programme.len() + source.len(), bytes);
    let sound = unit(0, 0, 300, 0, &[audio(0, &[]), audio(1, &[])]);
    let header = Header { groups: vec![0; 2], ..header(1) };
    file(&header.write(), &[programme, block(8, &[0; 100]), source, sound])
}

fn described(output: Output<'static>, bytes: usize) -> Output<'static> {
    let mut film = Film::new(ROOM, 300, 300, vec![vec![]; 2]);
    film.sources = vec![(None, 0, "", filling(bytes))];
    Output { samples: output.samples, ..film.output() }
}

/// Events of an element and curves of a property in one unit.
pub fn most_motion(level: u8) -> (usize, usize) {
    if level < 3 {
        (250, 50)
    } else {
        (1000, 200)
    }
}

pub fn most_references(level: u8) -> usize {
    if level < 3 {
        4
    } else {
        8
    }
}

/// A unit of one second, then one of 1300 samples, which holds all the events and
/// curves but one: this one begins in the first unit.
pub fn busy(level: u8, events: usize, curves: usize) -> Film {
    const SECOND: usize = 48_000;
    let codes = Codes { snap: Some(true), ..Codes::default() };
    let events = (0..events).map(|i| at(SECOND + i, 0, codes)).collect();
    let mut ramps = vec![at(10, SECOND as u32 - 7, size(7, 0, 0))];
    ramps.extend((1..=curves).map(|i| at(SECOND + 5 * i, 3, size(i as i64 % 31, 0, 0))));
    let total = SECOND + 1300;
    let mut film = Film::new(ROOM, total, SECOND, vec![events, ramps]);
    for index in 0..=curves {
        film.bend((1, index), Property::Size, None, Some(NAMED[0]));
    }
    let header = Header { sample_rate: 48_000, unit_size: SECOND, ..header(level) };
    film.head = Some(Header { groups: vec![0; 2], total: total as u64, ..header }.write());
    film
}

/// The same scene, but for a file that begins with its second unit.
fn late(level: u8, events: usize, curves: usize) -> Film {
    let mut film = busy(level, events, curves);
    film.origin = film.units.remove(0);
    let total = film.total() as u64;
    let head = Header { sample_rate: 48_000, unit_size: film.origin, total, ..header(level) };
    film.head = Some(Header { groups: vec![0; 2], ..head }.write());
    film
}

pub fn referring(level: u8) -> Sound {
    let mut random = Random(4);
    let elements = if level < 3 { 8 } else { 16 };
    let samples = (0..elements).map(|_| crate::sound::tone(&mut random, 300, 12)).collect();
    let mut sound = Sound::new(samples);
    let groups = vec![0; elements];
    sound.header = Header { cross_prediction: true, unit_size: 300, groups, ..header(level) };
    sound
}

pub fn first_references(
    most: usize,
) -> impl FnMut(usize, usize, usize, &Coefficients) -> Coefficients {
    move |_, _, before, _| Coefficients {
        own: vec![],
        cross: Weights::new((0..before.min(most)).map(|j| (j, 100))),
    }
}
