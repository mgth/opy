// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright 2026 The OPY format authors

//! Streams with one defect each, which a decoder must refuse: sections 6 to 9.

use crate::common::writer::*;
use crate::common::*;
use crate::refuse::{head, programme, silent, with, N, U};
use crate::scene::ROOM;
use crate::Refused;
use opy_decoder::{Codes, Curve, Event, GainCode, Path, Property};

pub fn vectors() -> Vec<Refused> {
    let mut out = Vec::new();
    required(&mut out);
    programmes(&mut out);
    motion(&mut out);
    curves(&mut out);
    source(&mut out);
    gains(&mut out);
    out
}

/// Adds streams that are only refused by a decoder that reads the content of
/// one kind of block.
fn group<'a>(
    out: &'a mut Vec<Refused>,
    reads: &'static str,
    units: usize,
    file: impl Fn(&[u8]) -> Vec<u8> + 'a,
) -> impl FnMut(&str, &'static str, &str, &'static str, Vec<u8>) + 'a {
    move |name, rule, error, about, payload| {
        let error = match error {
            "" => format!("InvalidMetadata({:?})", reads.to_uppercase()),
            other => other.into(),
        };
        let name = format!("{reads}-{name}");
        out.push(Refused { name, rule, reads, units, error, about, file: file(&payload) });
    }
}

/// A decoder that only gives samples refuses these too.
fn required(out: &mut Vec<Refused>) {
    let last = |more| unit(1, U, N - U, 0, &[silent(), more].concat());
    let (motion, source, gains) = (block(4, &[0]), block(10, &[0, 0, 0]), block(16, &[0]));
    for (name, units, before, inside) in [
        ("motion", 1, vec![], vec![motion]),
        ("source", 1, vec![], vec![source.clone()]),
        ("gains", 1, vec![], vec![gains]),
        ("source-in-file", 0, vec![source], vec![]),
    ] {
        let units_of_it = vec![unit(0, 0, U, 0, &silent()), last(inside)];
        out.push(Refused {
            name: format!("{name}-without-programme"),
            rule: "6.required",
            reads: "samples",
            units,
            error: "MissingProgramme".into(),
            about: "",
            file: file(&head(), &[before, units_of_it].concat()),
        });
    }
}

fn programmes(out: &mut Vec<Refused>) {
    let mut add = group(out, "programme", 0, |payload| {
        let units = [unit(0, 0, U, 0, &silent()), unit(1, U, N - U, 0, &silent())];
        file(&head(), &[vec![block(2, payload)], units.to_vec()].concat())
    });
    let start = [0, 0]; // tool, start
    let grid = [0, 31, 31, 15, 31, 1, 32];
    let object: &[u64] = &[1, 0, 0];
    let whole = |rate: [u64; 2], grid: &[u64], element: &[u64], end: &[u8]| {
        let grids = [vec![1], sized(&uvs(grid))].concat();
        let elements = [sized(&uvs(element)), sized(&uvs(object))].concat();
        [start.to_vec(), uvs(&rate), grids, elements, end.to_vec()].concat()
    };
    let none = [0, 0];
    let ok = whole(none, &grid, object, &[0, 0, 0]);
    add("cut", "1.fit", "Truncated", "no number of sources", ok[..ok.len() - 1].to_vec());
    let text = [vec![2, 0xC3, 0x28], ok[1..].to_vec()].concat();
    add("text", "1.str", "InvalidText", "`tool` is not UTF-8", text);
    for (name, rate) in [("rate-numerator", [0, 1]), ("rate-denominator", [25, 0])] {
        add(name, "6.fields", "", "half a frame rate", whole(rate, &grid, object, &[0, 0, 0]));
    }
    for (name, field, value) in [
        ("system", 0, 2),
        ("denominator-x-0", 1, 0),
        ("denominator-z-high", 3, (1 << 24) + 1),
        ("denominator-size-0", 4, 0),
        ("denominator-gain-high", 5, (1 << 24) + 1),
        ("denominator-scalar-0", 6, 0),
    ] {
        let mut grid = grid;
        grid[field] = value;
        let rule = if field == 0 { "6.1-system" } else { "6.1-denominators" };
        add(name, rule, "", "", whole(none, &grid, object, &[0, 0, 0]));
    }
    let elements: [(&str, &str, &[u64]); 7] = [
        ("kind", "6.2-kinds", &[3, 0, 0]),
        ("grid", "6.2-grid", &[1, 1, 0]),
        ("has-pose", "6.2-pose", &[0, 0, 0, 2, 2, 0, 0]),
        ("component-low", "6.2-ambisonic", &[2, 0, 0, 2, 3, 0]),
        ("component-high", "6.2-ambisonic", &[2, 0, 0, 2, 9, 0]),
        ("order-huge", "6.2-ambisonic", &[2, 0, 0, 1 << 32, 0, 0]),
        ("norm", "6.2-ambisonic", &[2, 0, 0, 0, 0, 2]),
    ];
    for (name, rule, element) in elements {
        add(name, rule, "", "", whole(none, &grid, element, &[0, 0, 0]));
    }
    let short = whole(none, &grid, &[0, 0, 0, 2], &[0, 0, 0]);
    add("structure-too-short", "1.fit", "Truncated", "a channel without `has_pose`", short);
    let groups = |fields: &[u8]| [vec![1], sized(fields), vec![0, 0]].concat();
    let presentations = |fields: &[u8]| [vec![0, 1], sized(fields), vec![0]].concat();
    let sources = |fields: &[u8]| [vec![0, 0, 1], sized(fields)].concat();
    let ends = [
        ("group-gains", "6.3-groups", "", groups(&[1, 0, 0, 2, 1, 0])),
        ("group-element", "6.3-members", "InvalidElement(2)", groups(&[1, 0, 0, 0, 0, 1, 2])),
        ("group-element-twice", "6.3-members", "", groups(&[1, 0, 0, 0, 0, 2, 1, 1])),
        ("presentation-level", "6.3-level", "", presentations(&[0, 0, 1, 1, 0, 4])),
        (
            "presentation-element",
            "6.3-members",
            "InvalidElement(2)",
            presentations(&[0, 0, 1, 2, 0]),
        ),
        ("presentation-element-twice", "6.3-members", "", presentations(&[0, 0, 2, 0, 0, 0])),
        ("source-element", "6.4-members", "InvalidElement(2)", sources(&[0, 0, 3, 1, 1, 2])),
        ("source-channels", "1.fit", "Truncated", sources(&[0, 0, 2, 0])),
    ];
    for (name, rule, error, end) in ends {
        add(name, rule, error, "", whole(none, &grid, object, &end));
    }
}

fn motion(out: &mut Vec<Refused>) {
    let mut add = group(out, "motion", 1, |payload| with(&[block(4, payload)]));
    // The unit has 200 samples; denominators are those of `programme`.
    let record = |state: &[u64], events: &[&[u64]]| {
        let mut out = sized(&uvs(state));
        put_uv(&mut out, events.len() as u64);
        events.iter().for_each(|event| out.extend(sized(&uvs(event))));
        sized(&out)
    };
    let one = |record: Vec<u8>| [vec![1, 0], record].concat();
    let empty = || record(&[0, 0], &[]);
    let twice = [vec![2, 1], empty(), vec![1], empty()].concat();
    add("element-twice", "7.records", "", "", twice);
    add("element", "7.records", "InvalidElement(2)", "", [vec![1, 2], empty()].concat());
    add(
        "record-missing",
        "1.fit",
        "Truncated",
        "one record of two",
        [vec![2, 0], empty()].concat(),
    );
    let events: [(&str, &str, &str, &[u64]); 13] = [
        ("event-after-unit", "7.time", "at sample 200 of 200", &[200, 0, 0]),
        ("event-far", "7.time", "a delay of 2^63 - 1", &[(1 << 63) - 1, 0, 0]),
        ("ramp", "7.1-longest", "2^28 + 1", &[0, (1 << 28) + 1, 1, 0, 0, 0]),
        ("ramp-of-nothing", "7.1-longest", "the same with an empty mask", &[0, (1 << 28) + 1, 0]),
        ("active", "7.1-flags", "2", &[0, 0, 1 << 3, 2]),
        ("snap", "7.1-flags", "2", &[0, 0, 1 << 5, 2]),
        ("no-trim", "7.1-flags", "2", &[0, 0, 1 << 12, 2]),
        ("position-high", "6.1-bounds", "x = 2", &[0, 0, 1, 2 * 62, 0, 0]),
        ("position-low", "6.1-bounds", "z = -2", &[0, 0, 1, 0, 0, 2 * 30 - 1]),
        ("size", "6.1-bounds", "2", &[0, 0, 4, 0, 62, 0]),
        ("size-huge", "6.1-bounds", "", &[0, 0, 4, 0, (1 << 63) - 1, 0]),
        ("gain-high", "6.1-bounds", "128 dB", &[0, 0, 2, 2 * 128 + 1]),
        ("gain-low", "6.1-bounds", "-128 dB", &[0, 0, 2, 2 * 128]),
    ];
    for (name, rule, about, event) in events {
        add(name, rule, "", about, one(record(&[0, 0], &[event])));
    }
    let late = one(record(&[0, 0], &[&[150, 0, 0], &[50, 0, 0]]));
    add("second-event-after-unit", "7.time", "", "150 + 50 samples", late);
    let short = one(record(&[0, 0], &[&[0, 0, 1, 0, 0]]));
    add("event-too-short", "1.fit", "Truncated", "a position without z", short);
    let states: [(&str, &str, &str, &[u64]); 18] = [
        ("state-active", "7.1-flags", "2", &[1 << 3, 0, 2]),
        ("state-snap", "7.1-flags", "2", &[1 << 5, 0, 2]),
        ("state-no-trim", "7.1-flags", "2", &[1 << 12, 0, 2]),
        ("state-target-position", "6.1-bounds", "y = 2", &[1, 0, 0, 2 * 62, 0]),
        ("state-target-size", "6.1-bounds", "2", &[4, 0, 0, 0, 62]),
        ("state-target-gain", "6.1-bounds", "128 dB", &[2, 0, 2 * 128 + 1]),
        ("state-target-gain-low", "6.1-bounds", "-128 dB", &[2, 0, 2 * 128]),
        ("ramping-not-stated", "7.2-ramping", "", &[0, 1]),
        ("ramping-active", "7.2-ramping", "`active` does not ramp", &[8, 8, 0, 0, 1, 0]),
        ("ramping-no-trim", "7.2-ramping", "", &[1 << 12, 1 << 12, 0, 0, 1, 0]),
        ("elapsed", "7.2-elapsed", "6 of 6", &[2, 2, 1, 6, 6, 0, 0]),
        ("elapsed-of-nothing", "7.2-elapsed", "0 of 0", &[2, 2, 1, 0, 0, 0, 0]),
        ("state-ramp", "7.2-elapsed", "2^28 + 1", &[2, 2, 1, 5, (1 << 28) + 1, 0, 0]),
        ("state-fade", "7.2-ramping", "2^30 + 1", &[2, 2, 1, 5, 6, 0, (1 << 30) + 1]),
        ("state-level", "7.3-bounds", "2^31", &[2, 2, 1, 5, 6, 1 << 32, 0]),
        ("state-level-low", "7.3-bounds", "-2^31", &[2, 2, 1, 5, 6, (1 << 32) - 1, 0]),
        ("state-position", "7.3-bounds", "", &[1, 1, 0, 0, 0, 5, 6, 0, 0, 1 << 32]),
        ("state-size", "7.3-bounds", "", &[4, 4, 0, 0, 0, 5, 6, 0, 1 << 32, 0]),
    ];
    for (name, rule, about, state) in states {
        add(name, rule, "", about, one(record(state, &[])));
    }
}

/// Two units whose elements all stay at 0, but with ramps, from each of `places` to
/// the next one: there a curve of zeros may begin or end. `curves` are the CURVES of
/// each unit.
fn with_ramps(places: &[usize], curves: [Option<&[u8]>; 2]) -> Vec<u8> {
    let codes = Codes {
        position: Some([0; 3]),
        gain: Some(GainCode::Level(0)),
        size: Some([0; 3]),
        ..Codes::default()
    };
    let ramp = |pair: &[usize]| {
        (pair[0], Event { time: pair[0], ramp: (pair[1] - pair[0]) as u32, codes })
    };
    let events: Vec<_> = places.windows(2).map(ramp).collect();
    let mut models = [Model::new(&ROOM), Model::new(&ROOM)];
    let mut blocks = |first: usize, end: usize, curves: Option<&[u8]>| {
        let mut blocks = silent();
        if curves.is_some() || events.iter().any(|(time, _)| *time < end) {
            let records = models.iter_mut().enumerate();
            let records = records.map(|(e, model)| record_bytes(e, model, &events, first, end));
            blocks.push(block(4, &[vec![2], records.collect::<Vec<_>>().concat()].concat()));
        }
        blocks.extend(curves.map(|payload| block(6, payload)));
        blocks
    };
    let [first, second] = curves;
    let units = [
        unit(0, 0, U, 0, &blocks(0, U as usize, first)),
        unit(1, U, N - U, 0, &blocks(U as usize, N as usize, second)),
    ];
    file(&head(), &[vec![programme()], units.to_vec()].concat())
}

fn curves(out: &mut Vec<Refused>) {
    // Where the curves of this function begin and end, in the second unit, unless
    // told otherwise.
    let places = [0, 9, 50, 59, 99, 100, 108, 109].map(|place| U as usize + place);
    let on_ramps = |payload: &[u8]| with_ramps(&places, [None, Some(payload)]);
    let mut add = group(&mut *out, "curves", 1, on_ramps);
    let curve = |element: u64, property: u64, begin: i64, duration: u64| {
        let mut out = uvs(&[element, property]);
        put_sv(&mut out, begin);
        // Points of three values, or one.
        let zeros = if property == 1 { 2 } else { 6 };
        out.extend([uvs(&[duration, 0, 1]), vec![0; zeros + 1]].concat());
        out
    };
    let list = |curves: &[Vec<u8>]| {
        let curves: Vec<_> = curves.iter().map(|curve| sized(curve)).collect();
        [uvs(&[curves.len() as u64]), curves.concat()].concat()
    };
    let pairs = [
        ("overlap", "8.order", "by one sample", [curve(0, 0, 0, 100), curve(0, 0, 99, 9)]),
        (
            "overlap-unknown",
            "8.order",
            "of an unknown property",
            [curve(0, 9, 0, 100), curve(0, 9, 50, 9)],
        ),
        ("time-order", "8.order", "", [curve(0, 0, 100, 9), curve(0, 0, 0, 9)]),
        ("property-order", "8.order", "", [curve(0, 1, 0, 9), curve(0, 0, 100, 9)]),
        ("element-order", "8.order", "", [curve(1, 0, 0, 9), curve(0, 0, 100, 9)]),
    ];
    for (name, rule, about, curves) in pairs {
        add(name, rule, "", about, list(&curves));
    }
    // The two last fields are the path and, after six coordinates, the progress.
    let unknown = |begin: i64, path: u64, progress: u64| {
        let mut out = uvs(&[0, 0]);
        put_sv(&mut out, begin);
        out.extend(uvs(&[100, 0, path, 0, 0, 0, 0, 0, 0, progress]));
        out
    };
    for (name, about, path, progress) in [
        ("overlap-unknown-path", "of an unknown path", 3, 0),
        ("overlap-unknown-progress", "of an unknown progress", 1, 4),
    ] {
        let two = [unknown(0, path, progress), curve(0, 0, 50, 9)];
        add(name, "8.order", "", about, list(&two));
    }
    add("duration-0", "8.duration", "", "", list(&[curve(0, 0, 0, 0)]));
    let about = "ends 2^61 - 9 samples before the unit";
    add("far-before", "8.touching", "", about, list(&[curve(0, 0, -(1 << 61), 9)]));
    add("element", "8.fields", "InvalidElement(2)", "", list(&[curve(2, 0, 0, 9)]));
    // The ends are those of the base; a control point is not in the bounds.
    let far = |control: i64| {
        let points = [0, control, 0, 0].map(|v| [v, 0, 0]);
        let (path, progress) = (Path::Bezier(points), None);
        let property = Property::Gain;
        let curve =
            Curve { element: 0, property, begin: 0, duration: 9, deviation: 0, path, progress };
        let gaps = (0..9).map(|tau| curve_by_definition(&curve, tau)[0].unsigned_abs());
        let deviation = gaps.max().unwrap().div_ceil(1 << 20);
        curve_bytes(&Curve { deviation, ..curve }, 0)
    };
    add("point-high", "7.3-bounds", "", "2^31", list(&[far(1 << 31)]));
    add("point-low", "7.3-bounds", "", "-2^31", list(&[far(-(1 << 31))]));
    let short = [uvs(&[0, 1, 0, 9, 0, 1, 0, 0, 15]), vec![0; 7]].concat();
    add("too-short", "1.fit", "Truncated", "progress 15 without y2", list(&[short]));
    add("missing", "1.fit", "Truncated", "one curve of two", {
        let mut one = list(&[curve(0, 0, 0, 9)]);
        one[0] = 2;
        one
    });
    drop(add);

    let (u, one) = (U as usize, |curve| list(&[curve]));
    let long = with_ramps(
        &[u, u + 1, u + 1 + (1 << 28)],
        [None, Some(&one(curve(0, 0, 0, (1 << 28) + 1)))],
    );
    // Each of these curves is also where it should be, in the other unit.
    let after = with_ramps(
        &[u, u + 9],
        [Some(&one(curve(0, 0, U as i64, 9))), Some(&one(curve(0, 0, 0, 9)))],
    );
    let before = |property| {
        let right = one(curve(0, property, U as i64 - 9, 9));
        with_ramps(&[u - 9, u], [Some(&right), Some(&one(curve(0, property, -9, 9)))])
    };
    for (name, rule, about, units, file) in [
        ("duration", "8.duration", "2^28 + 1", 1, long),
        ("after-unit", "8.touching", "begins at sample 300 of 300", 0, after),
        ("before-unit", "8.touching", "ends before sample 0", 1, before(0)),
        ("before-unit-unknown", "8.touching", "of an unknown property", 1, before(9)),
    ] {
        group(&mut *out, "curves", units, |_| file.clone())(name, rule, "", about, vec![]);
    }
}

fn source(out: &mut Vec<Refused>) {
    let mut add = group(&mut *out, "source", 1, |payload| with(&[block(10, payload)]));
    add("delay", "9.fields", "", "sample 200 of 200", [vec![0, 0], uvs(&[200])].concat());
    add("tag", "1.str", "InvalidText", "", vec![0, 1, 0xFF, 0]);
    add("empty", "1.fit", "Truncated", "no delay", vec![0, 0]);
    add("index", "9.source", "", "source 1 of 1", vec![1, 0, 0]);
    drop(add);
    let mut add = group(out, "source", 0, |payload| {
        let units = [unit(0, 0, U, 0, &silent()), unit(1, U, N - U, 0, &silent())];
        file(&head(), &[vec![programme(), block(10, payload)], units.to_vec()].concat())
    });
    add("delay-in-file", "9.place", "", "1 at file level", vec![0, 0, 1]);
    add("index-in-file", "9.source", "", "source 1 of 1", vec![1, 0, 0]);
}

fn gains(out: &mut Vec<Refused>) {
    let mut add = group(out, "gains", 1, |payload| with(&[block(16, payload)]));
    // Measure, `per`, code, then the rest.
    let record = |measure: u64, per: u64, code: i64, rest: &[u64]| {
        let mut out = uvs(&[measure, per]);
        put_sv(&mut out, code);
        [out, uvs(rest)].concat()
    };
    let list = |records: &[(u64, Vec<u8>)]| {
        let of = |(number, record): &(u64, Vec<u8>)| [uvs(&[*number]), sized(record)].concat();
        let records: Vec<_> = records.iter().map(of).collect();
        [uvs(&[records.len() as u64]), records.concat()].concat()
    };
    let one = |record| list(&[(0, record)]);
    let still = || record(1, 64, 5, &[0, 0]);

    let many: Vec<_> = (0..17).map(|number| (number, still())).collect();
    add("records", "9a.fields", "", "17", list(&many));
    add("twice", "9a.fields", "", "", list(&[(3, still()), (3, still())]));
    add("order", "9a.fields", "", "", list(&[(3, still()), (2, still())]));
    add("measure-0", "9a.values", "", "", one(record(0, 64, 5, &[0, 0])));
    add("measure", "9a.values", "", "4", one(record(4, 64, 5, &[0, 0])));
    add("per-0", "9a.values", "", "", one(record(1, 0, 5, &[0, 0])));
    add("per-high", "9a.values", "", "1000001", one(record(1, 1_000_001, 5, &[0, 0])));
    let high = [("octaves", 1, 64, 513), ("decibels", 2, 4, 193), ("factor", 3, 512, 131_073)];
    for (name, measure, per, code) in high {
        let about = "just above 256";
        add(
            &format!("{name}-high"),
            "9a.values",
            "",
            about,
            one(record(measure, per, code, &[0, 0])),
        );
    }
    add("factor-low", "9a.values", "", "-1/512", one(record(3, 512, -1, &[0, 0])));
    let from = 1 << 24;
    add("from-high", "9a.values", "", "", one(record(1, 64, 5, &[9, 3, (256 << 24) + 1, 0])));
    add("elapsed", "9a.ramps", "", "9 of 9", one(record(1, 64, 5, &[9, 9, from, 0])));
    let long = (1 << 28) + 1;
    add("ramp", "9a.ramps", "", "2^28 + 1, under way", one(record(1, 64, 5, &[long, 0, from, 0])));
    // The events have a code of 0.
    add("event-ramp", "9a.ramps", "", "2^28 + 1", one(record(1, 64, 5, &[0, 1, 0, long, 0])));
    let count = N - U;
    add(
        "event-after-unit",
        "9a.time",
        "",
        "sample 100 of 100",
        one(record(1, 64, 5, &[0, 1, count, 0, 0])),
    );
    let far = [0, 2, 9, 0, 0, u64::MAX >> 1, 0, 0];
    add(
        "event-far",
        "9a.time",
        "",
        "2^63 - 1 samples after another one",
        one(record(1, 64, 5, &far)),
    );
    add(
        "events-close",
        "9a.time",
        "",
        "31 samples apart",
        one(record(1, 64, 5, &[0, 2, 9, 0, 0, 31, 0, 0])),
    );
    let mut missing = one(still());
    missing[0] = 2;
    add("missing", "1.fit", "Truncated", "one record of two", missing);
    add(
        "event-missing",
        "1.fit",
        "Truncated",
        "one event of two",
        one(record(1, 64, 5, &[0, 2, 9, 0, 0])),
    );
}
