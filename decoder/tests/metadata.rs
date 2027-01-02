// SPDX-License-Identifier: Apache-2.0
// Copyright 2026 The OPY format authors

//! Sections 6 to 9: PROGRAMME, MOTION, CURVES and SOURCE.

mod common;

use common::writer::*;
use common::*;
use opy_decoder::{
    Codes, Curve, Curves, Decoder, Error, Event, Gain, GainCode, Grid, Head, Kind, Motion,
    Normalisation, Path, Programme, Property, Reader, Role, Source, SourceStream, System, Values,
    ONE,
};

const POLAR: Grid =
    Grid { system: System::Polar, position: [3600, 3600, 100], size: 100, gain: 4, scalar: 100 };
const ROOM: Grid =
    Grid { system: System::Cartesian, position: [62, 62, 15], size: 31, gain: 1, scalar: 10 };

fn at(time: usize, ramp: u32, codes: Codes) -> (usize, Event) {
    (time, Event { time, ramp, codes })
}

fn position(x: i64, y: i64, z: i64) -> Codes {
    Codes { position: Some([x, y, z]), ..Codes::default() }
}

fn gain(code: GainCode) -> Codes {
    Codes { gain: Some(code), ..Codes::default() }
}

/// Every value of every element, each unit read alone.
fn play(file: &[u8], with_curves: bool) -> Vec<Vec<Values>> {
    let mut reader = Reader::open(file).unwrap();
    let head = reader.head().clone();
    let programme = reader.programme().unwrap();
    let mut values = vec![Vec::new(); head.elements()];
    while let Some(unit) = reader.next_unit().unwrap() {
        let motion = unit.motion(programme.as_ref()).unwrap().unwrap();
        for (element, values) in values.iter_mut().enumerate() {
            let mut track = if with_curves {
                motion.track_with_curves(element, &unit.curves(&head).unwrap()).unwrap()
            } else {
                motion.track(element).unwrap()
            };
            values.extend((0..unit.count).map(|t| track.at(t)));
        }
    }
    values
}

fn moved(values: &Values) -> Moved {
    let Gain { level, fade } = values.gain;
    [values.position.to_vec(), vec![level, fade], values.size.to_vec()]
}

/// The model of the writer, over the whole programme without units.
fn expected(scene: &Scene, element: usize) -> Vec<(Moved, Codes)> {
    let mut model = Model::new(&scene.grid);
    let mut events = scene.events[element].iter().peekable();
    (0..scene.total)
        .map(|t| {
            while let Some((_, event)) = events.next_if(|(time, _)| *time == t) {
                model.event(t, event);
            }
            (model.moved(t), *model.codes())
        })
        .collect()
}

fn check_against_model(scene: &Scene, values: &[Vec<Values>]) {
    for (element, values) in values.iter().enumerate() {
        for (t, (values, (moving, codes))) in
            values.iter().zip(expected(scene, element)).enumerate()
        {
            assert_eq!(moved(values), moving, "element {element}, sample {t}");
            let steady = Codes {
                position: codes.position,
                gain: codes.gain,
                size: codes.size,
                active: codes.active.and(Some(values.active)),
                importance: codes.importance.and(Some(values.importance)),
                snap: codes.snap.and(Some(values.snap)),
                zones: codes.zones.and(Some(values.zones)),
                screen: codes.screen.and(Some(values.screen)),
                depth: codes.depth.and(Some(values.depth)),
                decorrelation: codes.decorrelation.and(Some(values.decorrelation)),
                divergence: codes.divergence.and(Some(values.divergence)),
                content: codes.content.and(Some(values.content)),
                no_trim: codes.no_trim.and(Some(values.no_trim)),
            };
            assert_eq!(steady, codes, "element {element}, sample {t}");
        }
    }
}

fn some<T>(random: &mut Random, one_in: u64, value: impl FnOnce(&mut Random) -> T) -> Option<T> {
    (random.below(one_in) == 0).then(|| value(random))
}

fn random_codes(random: &mut Random, grid: &Grid) -> Codes {
    let signed =
        |random: &mut Random, bound: u64| random.below(2 * bound - 1) as i64 + 1 - bound as i64;
    Codes {
        position: some(random, 2, |r| grid.position.map(|d| signed(r, 2 * u64::from(d)))),
        gain: some(random, 2, |r| match r.below(3) {
            0 => GainCode::Silence,
            _ => GainCode::Level(signed(r, 128 * u64::from(grid.gain))),
        }),
        size: some(random, 3, |r| [0; 3].map(|_| r.below(2 * u64::from(grid.size)) as i64)),
        active: some(random, 6, |r| r.below(2) == 1),
        importance: some(random, 6, |r| r.below(11)),
        snap: some(random, 6, |r| r.below(2) == 1),
        zones: some(random, 6, |r| r.below(200)),
        screen: some(random, 6, |r| r.below(11)),
        depth: some(random, 6, |r| r.below(11)),
        decorrelation: some(random, 6, |r| r.below(11)),
        divergence: some(random, 6, |r| r.below(11)),
        content: some(random, 6, |r| r.below(4)),
        no_trim: some(random, 6, |r| r.below(2) == 1),
    }
}

fn random_scene(random: &mut Random) -> Scene {
    let wide = Grid { position: [1 << 24; 3], size: 1 << 24, gain: 1 << 24, ..POLAR };
    let grid = [POLAR, ROOM, wide][random.below(3) as usize];
    let total = 300;
    let elements = 1 + random.below(3) as usize;
    let events = (0..elements)
        .map(|_| {
            // Many on multiples of 50, where units start; some together.
            let mut times: Vec<usize> = (0..random.below(12))
                .map(|_| match random.below(2) {
                    0 => 50 * random.below(6) as usize,
                    _ => random.below(total as u64) as usize,
                })
                .collect();
            times.sort_unstable();
            times
                .into_iter()
                .map(|t| {
                    let ramp = random.pick(&[0, 1, 2, 49, 50, 51, 130, 1 << 28]) as u32;
                    at(t, ramp, random_codes(random, &grid))
                })
                .collect()
        })
        .collect();
    Scene { grid, total, events, curves: vec![] }
}

/// TR-2: resuming at every unit gives what one continuous reading gives, and
/// both give what the text says.
#[test]
fn every_unit_restates_the_motion_exactly() {
    let mut random = Random(5);
    for _ in 0..150 {
        let scene = random_scene(&mut random);
        let continuous = play(&scene.write(scene.total), false);
        check_against_model(&scene, &continuous);
        for unit_size in [1, 25, 50, 77] {
            assert!(play(&scene.write(unit_size), false) == continuous, "units of {unit_size}");
        }
    }
}

/// Values worked out by hand.
#[test]
fn ramps_by_hand() {
    let scene = |events| Scene { grid: POLAR, total: 300, events: vec![events], curves: vec![] };

    // From 0.45 to 0.55 turn, through the rear, in 100 samples.
    let rear = scene(vec![at(0, 0, position(1620, 0, 100)), at(50, 100, position(1980, 0, 100))]);
    let values = &play(&rear.write(120), false)[0];
    let turn = |values: &Values| values.position[0] as f64 / ONE as f64;
    assert!((turn(&values[100]) - 0.5).abs() < 1e-6);
    assert!((turn(&values[149]) - 0.549).abs() < 1e-6);
    assert!((turn(&values[150]) + 0.45).abs() < 1e-6);
    assert_eq!(values[0].position[2], ONE);

    // -6 dB, to silence in 100 samples, interrupted half-way by 0 dB, which
    // takes 50; then silence at once, and 6 dB from there.
    let level = |quarters| gain(GainCode::Level(quarters));
    let fades = scene(vec![
        at(0, 0, level(-24)),
        at(50, 100, gain(GainCode::Silence)),
        at(100, 50, level(0)),
        at(200, 0, gain(GainCode::Silence)),
        at(220, 40, level(24)),
    ]);
    let values = &play(&fades.write(60), false)[0];
    let six = 6 * ONE / 256;
    let expected = [
        (49, -six, ONE),
        (75, -six, ONE * 3 / 4),
        (100, -six, ONE / 2),
        (125, -six / 2, ONE * 3 / 4),
        (150, 0, ONE),
        (200, 0, 0),
        (219, 0, 0),
        (220, six, 0),
        (240, six, ONE / 2),
        (260, six, ONE),
    ];
    for (t, level, fade) in expected {
        assert_eq!(values[t].gain, Gain { level, fade }, "sample {t}");
    }
}

/// Quotients are rounded towards minus infinity, for negative values too.
#[test]
fn descending_ramps_round_down() {
    let events = vec![at(0, 2, position(-62, 1, -1))];
    let scene = Scene { grid: ROOM, total: 4, events: vec![events], curves: vec![] };
    let values = &play(&scene.write(4), false)[0];
    // 2^30 / 62 = 17318416.5, 2^30 / 15 = 71582788.3; then half of each, and
    // half a unit more: -536870912 + 1/2, 8659208.5 + 1/2, -35791394 + 1/2.
    assert_eq!(values[2].position, [-ONE, 17_318_417, -71_582_788]);
    assert_eq!(values[1].position, [-536_870_912, 8_659_209, -35_791_394]);
}

/// A gain at rest in silence has no level to remember: the value read in one
/// go and the value read from a later unit are the same pair.
#[test]
fn silence_at_rest_has_no_level() {
    let events = vec![at(0, 0, gain(GainCode::Level(-40))), at(10, 20, gain(GainCode::Silence))];
    let scene = Scene { grid: POLAR, total: 100, events: vec![events], curves: vec![] };
    let continuous = play(&scene.write(100), false);
    assert_eq!(continuous[0][29].gain.level, -10 * ONE / 256);
    assert_eq!(continuous[0][30].gain, Gain { level: 0, fade: 0 });
    assert_eq!(play(&scene.write(50), false), continuous);
}

fn curve_scene(grid: Grid, path: Path, progress: Option<[u16; 4]>) -> Scene {
    let (start, end) = match grid.system {
        System::Polar => (position(1620, 0, 100), position(1980, 90, 50)),
        System::Cartesian => (position(-62, 0, 0), position(62, 31, 15)),
    };
    let events = vec![at(0, 0, start), at(50, 200, end)];
    let curve = Curve {
        element: 0,
        property: Property::Position,
        begin: 50,
        duration: 200,
        deviation: 0, // found by `Scene::write`
        path,
        progress,
    };
    Scene { grid, total: 300, events: vec![events], curves: vec![curve] }
}

#[test]
fn curves_replace_the_ramps_between_their_ends() {
    let point = |x: f64, y: f64, z: f64| [x, y, z].map(|v| (v * ONE as f64).round() as i64);
    let ends = [
        (POLAR, point(0.45, 0.0, 1.0), point(0.55, 0.025, 0.5)),
        (ROOM, point(-1.0, 0.0, 0.0), point(1.0, 0.5, 1.0)),
    ];
    let progresses =
        [None, Some([27_525, 0, 38_010, 65_535]), Some([1, 65_535, 65_534, 0]), Some([0; 4])];
    for (grid, p0, p3) in ends {
        let bezier = Path::Bezier([p0, point(0.6, 1.5, 0.2), point(-0.9, 0.3, 1.9), p3]);
        for path in [Path::Line([p0, p3]), bezier] {
            for progress in progresses {
                let scene = curve_scene(grid, path, progress);
                let continuous = play(&scene.write(300), true);
                for unit_size in [1, 40, 50, 125, 249] {
                    let file = scene.write(unit_size);
                    assert!(play(&file, true) == continuous);
                    // A simple player: the ramps alone.
                    check_against_model(&scene, &play(&file, false));
                }
                let base = &play(&scene.write(300), false)[0];
                for (t, (values, base)) in continuous[0].iter().zip(base).enumerate() {
                    if !(50..250).contains(&t) {
                        assert_eq!(values, base);
                        continue;
                    }
                    let mut wanted = curve_by_definition(&scene.curves[0], t as i128 - 50);
                    if grid.system == System::Polar {
                        wanted[0] = (wanted[0] + ONE / 2).rem_euclid(ONE) - ONE / 2;
                    }
                    assert_eq!(values.position.to_vec(), wanted, "sample {t}");
                }
                // The base meets the curve at both ends (within the rounding
                // of the test's own points).
                for t in [50, 250] {
                    let gap = continuous[0][t].position[1] - base[t].position[1];
                    assert!(gap.abs() <= 1);
                }
            }
        }
    }
}

/// A gain curve moves the level and leaves the fade; two curves in a row.
#[test]
fn gain_curves() {
    let level = |quarters| gain(GainCode::Level(quarters));
    let six = 6 * ONE / 256;
    let curve = |begin, from, to| Curve {
        element: 1,
        property: Property::Gain,
        begin,
        duration: 50,
        deviation: 0, // found by `Scene::write`
        path: Path::Line([[from, 0, 0], [to, 0, 0]]),
        progress: Some([27_525, 0, 65_535, 65_535]),
    };
    let scene = Scene {
        grid: POLAR,
        total: 200,
        events: vec![vec![], vec![at(20, 50, level(24)), at(70, 50, level(0))]],
        curves: vec![curve(20, 0, six), curve(70, six, 0)],
    };
    let values = play(&scene.write(200), true);
    assert_eq!(play(&scene.write(30), true), values);
    let base = play(&scene.write(30), false);
    assert_eq!(values[0], base[0]);
    assert!(values[1][45].gain.level < base[1][45].gain.level);
    assert!(values[1][95].gain.level > base[1][95].gain.level);
    assert_eq!(values[1][70].gain, Gain { level: six, fade: ONE });
}

/// The deviation as section 8 defines it, and curves that can be listed without
/// any effect on playback.
#[test]
fn deviation_of_curves() {
    let unit = 1 << 20;
    let deviations = |scene: &Scene| -> Vec<u64> {
        let file = scene.write(100);
        let mut reader = Reader::open(&file).unwrap();
        let (head, programme) = (reader.head().clone(), reader.programme().unwrap());
        let mut found = Vec::new();
        while let Some(unit) = reader.next_unit().unwrap() {
            let curves = unit.curves(&head).unwrap();
            let motion = unit.motion(programme.as_ref()).unwrap().unwrap();
            let mut before = motion.track_with_curves(0, &curves).unwrap();
            found.extend(curves.iter().map(|curve| curve.deviation));
            let mut after = motion.track_with_curves(0, &curves).unwrap();
            (0..unit.count).for_each(|t| assert_eq!(before.at(t), after.at(t)));
        }
        found
    };
    // An element that stays at 0, and a curve that leaves it by 3/4 of its
    // control points: the largest coordinate counts, and is rounded up.
    for (y, expected) in [(-8 * unit, 6), (-8 * unit - 4, 7), (-8 * unit + 4, 6)] {
        let point = [4 * unit, y, 0];
        let path = Path::Bezier([[0; 3], point, point, [0; 3]]);
        let mut scene = curve_scene(ROOM, path, None);
        scene.events = vec![vec![at(50, 200, position(0, 0, 0))]];
        assert_eq!(deviations(&scene), [expected; 3]);
    }
    // Across the back, the base is reduced and the curve is not: the way round
    // does not count, only the rounding does.
    let line = Path::Line([[1620, 0, 100], [1980, 90, 50]].map(|[a, e, d]: [i64; 3]| {
        [(a * ONE + 1800) / 3600, (e * ONE + 1800) / 3600, d * ONE / 100]
    }));
    assert!(deviations(&curve_scene(POLAR, line, None)).iter().all(|&d| d <= 1));
}

/// From silence, the level is that of the target, whatever the state says.
#[test]
fn state_of_a_ramp_from_silence() {
    let bytes = programme_bytes(&POLAR, 1);
    let programme = Programme::parse(&bytes, &head(1)).unwrap();
    let six = 6 * ONE / 256;
    for level in [0, six, -ONE] {
        // Gain, ramping: +6 dB, 5 samples out of 10, level, fade 0.
        let mut state = uvs(&[2, 2, 49, 5, 10]);
        put_sv(&mut state, level);
        state.push(0);
        let record = [sized(&state), vec![0]].concat();
        let payload = [vec![1, 0], sized(&record)].concat();
        let motion = Motion::parse(Some(&payload), 600, &programme).unwrap();
        let mut track = motion.track(0).unwrap();
        assert_eq!(track.at(0).gain, Gain { level: six, fade: ONE / 2 });
        assert_eq!(track.at(5).gain, Gain { level: six, fade: ONE });
    }
}

fn head(elements: u64) -> Head {
    Head::parse(&head_payload(0, 600, 64, 1000, elements)).unwrap()
}

/// A CURVES block that cannot be read does not disturb a simple player.
#[test]
fn a_simple_player_does_not_read_curves() {
    let scene = curve_scene(ROOM, Path::Line([[0; 3]; 2]), None);
    let motion = [vec![1], record_bytes(0, &mut Model::new(&ROOM), &scene.events[0], 0, 300)];
    let blocks = [audio(0, &[]), block(4, &motion.concat()), block(6, &[0xFF; 30])];
    let file = file(
        &head_payload(0, 300, 64, 300, 1),
        &[block(2, &programme_bytes(&ROOM, 1)), unit(0, 0, 300, 0, &blocks)],
    );
    check_against_model(&scene, &play(&file, false));
    let mut reader = Reader::open(&file).unwrap();
    let head = reader.head().clone();
    assert!(reader.next_unit().unwrap().unwrap().curves(&head).is_err());
}

#[test]
fn elements_without_a_record_keep_their_defaults() {
    let bytes = programme_bytes(&POLAR, 2);
    let programme = Programme::parse(&bytes, &head(2)).unwrap();
    for payload in [None, Some(&[0][..])] {
        let motion = Motion::parse(payload, 600, &programme).unwrap();
        assert!(motion.events(1).is_none());
        assert!(motion.track(2).is_none());
        let values = motion.track(1).unwrap().at(599);
        assert_eq!(values.position, [0, 0, ONE]);
        assert_eq!(values.gain, Gain { level: 0, fade: ONE });
        assert_eq!((values.active, values.importance), (true, 100));
    }
}

/// PL-4: what a later version adds is skipped by its length.
#[test]
fn additions_to_motion_are_skipped() {
    let codes = position(1800, 0, 100);
    let mut event = uvs(&[5, 0, 1 | 1 << 20]);
    [3600, 0, 200].iter().for_each(|&v| put_uv(&mut event, v)); // sv codes
    event.extend([7; 9]);
    // State: a known property, and an unknown one that is ramping.
    let state = [uvs(&[1 << 3 | 1 << 40, 1 << 40, 0]), vec![9; 4]].concat();
    let record = [sized(&state), vec![2], sized(&event), sized(&[1, 0, 0]), vec![8; 3]].concat();
    let payload = [vec![1, 0], sized(&record), vec![6; 5]].concat();

    let bytes = programme_bytes(&POLAR, 1);
    let programme = Programme::parse(&bytes, &head(1)).unwrap();
    let motion = Motion::parse(Some(&payload), 600, &programme).unwrap();
    let events: Vec<Event> = motion.events(0).unwrap().collect();
    // The second one has an empty mask: kept, without effect.
    assert_eq!(events, [at(5, 0, codes).1, at(6, 0, Codes::default()).1]);
    let mut track = motion.track(0).unwrap();
    assert!(!track.at(0).active);
    assert_eq!(track.at(6).position, [-ONE / 2, 0, ONE]);
}

#[test]
fn unknown_curves_are_ignored() {
    let line = |property, path, progress| {
        let mut out = uvs(&[0, property, 0, 100, 0, path]);
        out.extend([0; 6]);
        out.push(progress);
        sized(&out)
    };
    // Unknown property, path, progress; then a known curve.
    for unknown in [line(9, 1, 0), line(2, 3, 0), line(2, 1, 4)] {
        let payload = [vec![2], line(0, 1, 0), unknown].concat();
        let curves = Curves::parse(Some(&payload), 600, 1).unwrap();
        assert_eq!(
            curves.iter().map(|curve| curve.property).collect::<Vec<_>>(),
            [Property::Position]
        );
    }
}

#[test]
fn invalid_motion_is_refused() {
    let bytes = programme_bytes(&POLAR, 2);
    let programme = Programme::parse(&bytes, &head(2)).unwrap();
    let parse = |payload: &[u8]| Motion::parse(Some(payload), 600, &programme).err();
    let record = |state: &[u64], events: &[Vec<u8>]| {
        let events: Vec<u8> = events.iter().flat_map(|event| sized(event)).collect();
        [sized(&uvs(state)), vec![u8::from(!events.is_empty())], events].concat()
    };
    let one = |record: Vec<u8>| parse(&[vec![1, 0], sized(&record)].concat());
    let state = |state: &[u64]| one(record(state, &[]));
    let event = |fields: &[u64]| one(record(&[0, 0], &[uvs(fields)]));
    let bad = Some(Error::InvalidMetadata("MOTION"));

    assert_eq!(one(record(&[0, 0], &[])), None);
    let twice = [vec![2, 0], sized(&record(&[0, 0], &[])), vec![0], sized(&record(&[0, 0], &[]))];
    assert_eq!(parse(&twice.concat()), bad);
    assert_eq!(parse(&[1, 2, 0]), Some(Error::InvalidElement(2)));
    assert_eq!(parse(&[1, 0]), Some(Error::Truncated));

    assert_eq!(event(&[599, 1 << 28, 0]), None);
    assert_eq!(event(&[600, 0, 0]), bad);
    assert_eq!(event(&[(1 << 63) - 1, 0, 0]), bad);
    assert_eq!(event(&[0, (1 << 28) + 1, 0]), bad);
    assert_eq!(event(&[0, 0, 8, 2]), bad);
    assert_eq!(event(&[0, 0, 8]), Some(Error::Truncated));
    assert_eq!(event(&[0, 0, 1, 2 * 7199, 0, 0]), None);
    assert_eq!(event(&[0, 0, 1, 2 * 7200, 0, 0]), bad);
    assert_eq!(event(&[0, 0, 2, 2 * 511 + 1]), None);
    assert_eq!(event(&[0, 0, 2, 2 * 512 + 1]), bad);
    assert_eq!(event(&[0, 0, 4, 0, 199, 0]), None);
    assert_eq!(event(&[0, 0, 4, 0, 200, 0]), bad);

    let gain = |elapsed, total, level, fade| state(&[2, 2, 0, elapsed, total, level, fade]);
    assert_eq!(gain(5, 6, 0, 1 << 30), None);
    assert_eq!(gain(6, 6, 0, 0), bad);
    assert_eq!(gain(0, 0, 0, 0), bad);
    assert_eq!(gain(5, (1 << 28) + 1, 0, 0), bad);
    assert_eq!(gain(5, 6, 1 << 32, 0), bad);
    assert_eq!(gain(5, 6, (1 << 32) - 1, 0), bad); // -2^31
    assert_eq!(gain(5, 6, 0, (1 << 30) + 1), bad);
    assert_eq!(state(&[0, 2]), bad); // ramping, not in the mask
    assert_eq!(state(&[8, 8, 0, 0, 1, 0]), bad); // cannot ramp
}

#[test]
fn invalid_curves_are_refused() {
    let curve = |element, property, begin: i64, duration| {
        let mut out = uvs(&[element, property]);
        put_sv(&mut out, begin);
        out.extend(uvs(&[duration, 0, 1, 0, 0, 0, 0, 0, 0, 0]));
        out
    };
    let parse = |curves: &[Vec<u8>]| {
        let curves: Vec<u8> = [vec![curves.len() as u8]]
            .into_iter()
            .chain(curves.iter().map(|curve| sized(curve)))
            .flatten()
            .collect();
        Curves::parse(Some(&curves), 600, 2).err()
    };
    let bad = Some(Error::InvalidMetadata("CURVES"));
    assert_eq!(parse(&[curve(0, 0, 0, 100), curve(0, 0, 100, 100), curve(1, 0, 0, 1)]), None);
    assert_eq!(parse(&[curve(0, 0, 0, 100), curve(0, 0, 99, 100)]), bad); // overlap
    assert_eq!(parse(&[curve(0, 0, 100, 100), curve(0, 0, 0, 100)]), bad); // order
    assert_eq!(parse(&[curve(1, 0, 0, 1), curve(0, 0, 0, 1)]), bad);
    assert_eq!(parse(&[curve(2, 0, 0, 1)]), Some(Error::InvalidElement(2)));
    assert_eq!(parse(&[curve(0, 0, 0, 0)]), bad);
    assert_eq!(parse(&[curve(0, 0, 0, (1 << 28) + 1)]), bad);
    assert_eq!(parse(&[curve(0, 0, 600, 1)]), bad); // outside the unit
    assert_eq!(parse(&[curve(0, 0, -99, 100)]), None);
    assert_eq!(parse(&[curve(0, 0, -100, 100)]), bad);
    assert_eq!(parse(&[curve(0, 0, -(1 << 61), 100)]), bad);
    let far = uvs(&[0, 1, 0, 100, 0, 1, 1 << 32, 0, 0]);
    assert_eq!(parse(&[far]), bad);
}

#[test]
fn metadata_needs_a_programme() {
    let head = head_payload(0, 600, 64, 600, 1);
    for metadata in [block(4, &[0]), block(10, &uvs(&[0, 0, 0]))] {
        let blocks = unit(0, 0, 600, 0, &[audio(0, &[]), metadata]);
        let whole = file(&head, std::slice::from_ref(&blocks));
        // Even to decode the samples only.
        assert_eq!(decode(&whole).err(), Some(Error::MissingProgramme));
        let mut reader = Reader::open(&whole).unwrap();
        assert_eq!(reader.programme(), Ok(None));
        assert_eq!(reader.next_unit().err(), Some(Error::MissingProgramme));

        // A unit alone does not tell what its file has.
        let whole = file(&head, &[block(2, &programme_bytes(&ROOM, 1)), blocks]);
        let mut reader = Reader::open(&whole).unwrap();
        let unit = reader.next_unit().unwrap().unwrap();
        let mut decoder = Decoder::new(reader.head(), &any_level()).unwrap();
        assert!(decoder.decode(&unit).is_ok());
        let motion = unit.motion(None).err();
        let source = unit.sources(None).next().and_then(Result::err);
        assert_eq!(motion.or(source), Some(Error::MissingProgramme));
    }
}

/// A full PROGRAMME, with a byte added to every structure that has a length.
fn full_programme() -> Vec<u8> {
    let text = |out: &mut Vec<u8>, text| put_str(out, text);
    let longer = |mut bytes: Vec<u8>| {
        bytes.push(0xEE);
        sized(&bytes)
    };
    let mut out = Vec::new();
    text(&mut out, "tool 1.0");
    put_sv(&mut out, -96_000);
    out.extend(uvs(&[24_000, 1001, 2]));
    out.extend(longer(grid_bytes(&ROOM)));
    out.extend(longer(grid_bytes(&POLAR)));

    let mut channel = uvs(&[0, 0]);
    text(&mut channel, "Gauche é");
    channel.extend(uvs(&[0, 1]));
    put_sv(&mut channel, -3000);
    put_sv(&mut channel, 0);
    out.extend(longer(channel));
    out.extend(longer(uvs(&[0, 0, 0, 24, 0])));
    out.extend(longer(uvs(&[1, 1, 0])));
    out.extend(longer(uvs(&[2, 1, 0, 2, 8, 1])));

    out.push(1);
    let mut group = uvs(&[1]);
    text(&mut group, "fr-CA");
    text(&mut group, "Voix");
    put_sv(&mut group, -24);
    put_sv(&mut group, 12);
    group.extend(uvs(&[2, 3, 1]));
    out.extend(longer(group));

    out.push(1);
    let mut presentation = Vec::new();
    text(&mut presentation, "Main");
    text(&mut presentation, "fr");
    presentation.extend(uvs(&[4, 0, 1, 2, 3, 3, 0]));
    put_sv(&mut presentation, -2700);
    presentation.push(22); // unknown: ignored
    put_sv(&mut presentation, 5);
    presentation.push(3);
    put_sv(&mut presentation, -100);
    presentation.extend([3, 0]); // level, no gain sequence
    out.extend(longer(presentation));

    out.push(2);
    let mut source = Vec::new();
    text(&mut source, "format");
    source.extend(uvs(&[7, 5, 3, 0, 3, 1, 0])); // lossy, rounded, and an unknown flag
    out.extend(longer(source));
    out.extend(longer(uvs(&[0, 4, 0]))); // an unknown flag alone
    out.push(0xEE);
    out
}

#[test]
fn programme_fields() {
    let bytes = full_programme();
    let programme = Programme::parse(&bytes, &head(4)).unwrap();
    assert_eq!(programme.tool, "tool 1.0");
    assert_eq!(programme.start, -96_000);
    assert_eq!(programme.frame_rate, Some([24_000, 1001]));
    assert_eq!(programme.grids, [ROOM, POLAR]);
    let elements = &programme.elements;
    assert_eq!(elements[0].name, "Gauche é");
    assert_eq!(elements[0].kind, Kind::Channel { label: 0, pose: Some([-3000, 0]) });
    assert_eq!(elements[1].kind, Kind::Channel { label: 255, pose: None });
    assert_eq!(elements[2].kind, Kind::Object);
    let normalisation = Normalisation::N3d;
    assert_eq!(elements[3].kind, Kind::Ambisonic { order: 2, component: 8, normalisation });
    assert_eq!(programme.grid_of(2), Some(&POLAR));
    let group = &programme.groups[0];
    assert_eq!((group.role, group.language, group.name), (Role::Dialogue, "fr-CA", "Voix"));
    assert_eq!((group.gain_range, &group.elements[..]), ([-24, 12], &[3, 1][..]));
    let presentation = &programme.presentations[0];
    assert_eq!((presentation.name, presentation.language), ("Main", "fr"));
    assert_eq!((&presentation.elements[..], presentation.level), (&[0, 1, 2, 3][..], 3));
    let measured: Vec<_> = presentation.measurements.iter().map(|m| (m.kind, m.value)).collect();
    assert_eq!(measured, [(0, -2700), (3, -100)]);
    let expected = SourceStream {
        format: "format",
        lossy: true,
        rounded: true,
        elements: vec![3, 0, 3, 1, 0],
    };
    assert_eq!(programme.sources[0], expected);
    let expected = SourceStream { format: "", lossy: false, rounded: false, elements: vec![] };
    assert_eq!(programme.sources[1..], [expected]);
}

/// The level that the source states is given beside the measurements, and an unknown
/// kind is not.
#[test]
fn the_level_stated_by_the_source() {
    let mut bytes = uvs(&[0, 0, 0, 0, 1]);
    bytes.extend(sized(&grid_bytes(&ROOM)));
    bytes.extend(sized(&[1, 0, 0]));
    bytes.extend([0, 1]);
    let mut presentation = vec![0, 0, 1, 0, 4];
    for (kind, value) in [(5, -2700), (4, 7), (1, -2450), (6, 8)] {
        presentation.push(kind);
        put_sv(&mut presentation, value);
    }
    bytes.extend(sized(&presentation));
    bytes.push(0);
    let programme = Programme::parse(&bytes, &head(1)).unwrap();
    let found = &programme.presentations[0].measurements;
    let found: Vec<_> = found.iter().map(|m| (m.kind, m.value)).collect();
    assert_eq!(found, [(5, -2700), (1, -2450)]);
}

/// A presentation that ends before `level` claims none.
#[test]
fn the_level_of_a_presentation() {
    let levels = |ends: [&[u8]; 2]| {
        // No tool, start or frame rate, one grid, one object, no group, two presentations.
        let mut bytes = uvs(&[0, 0, 0, 0, 1]);
        bytes.extend(sized(&grid_bytes(&ROOM)));
        bytes.extend(sized(&[1, 0, 0]));
        bytes.extend([0, 2]);
        // Neither name nor language, element 0, no measurement.
        ends.iter().for_each(|end| bytes.extend(sized(&[&[0, 0, 1, 0, 0], *end].concat())));
        bytes.push(0);
        let programme = Programme::parse(&bytes, &head(1))?;
        Ok(programme.presentations.iter().map(|p| p.level).collect::<Vec<_>>())
    };
    assert_eq!(levels([&[], &[1]]), Ok(vec![0, 1]));
    assert_eq!(levels([&[2, 0, 9], &[3]]), Ok(vec![2, 3]));
    assert_eq!(levels([&[0], &[]]), Ok(vec![0, 0]));
    assert_eq!(levels([&[], &[4]]), Err(Error::InvalidMetadata("PROGRAMME")));
    assert_eq!(levels([&[0x80], &[]]), Err(Error::Truncated));
}

/// The ends of what an `sv` of nine bytes holds, and gains around zero.
#[test]
fn signed_integers_at_their_limits() {
    for start in [-(1 << 62), 1 - (1 << 62), -1, 0, 1, (1 << 62) - 1] {
        let mut bytes = uvs(&[0]);
        put_sv(&mut bytes, start);
        // No frame rate, one grid, one object.
        bytes.extend(uvs(&[0, 0, 1]));
        bytes.extend(sized(&grid_bytes(&ROOM)));
        bytes.extend(sized(&[1, 0, 0]));
        bytes.extend([0, 0, 0]);
        assert_eq!(Programme::parse(&bytes, &head(1)).unwrap().start, start);
    }
    // -1/4 dB is not 0 dB.
    let events = vec![at(0, 0, gain(GainCode::Level(-1)))];
    let scene = Scene { grid: POLAR, total: 1, events: vec![events], curves: vec![] };
    assert_eq!(play(&scene.write(1), false)[0][0].gain.level, -(1 << 20));
}

/// BCP 47 binds encoders; a decoder gives the text as written.
#[test]
fn malformed_languages_are_given_as_written() {
    for language in ["en_US", "not a language", ""] {
        // No tool, start or frame rate, one grid, one object.
        let mut bytes = uvs(&[0, 0, 0, 0, 1]);
        bytes.extend(sized(&grid_bytes(&ROOM)));
        bytes.extend(sized(&[1, 0, 0]));
        // One group: role, language, name, gains, no element.
        let mut group = uvs(&[1]);
        put_str(&mut group, language);
        group.extend([0, 0, 0, 0]);
        bytes.push(1);
        bytes.extend(sized(&group));
        // One presentation: name, language, no element, no measurement.
        let mut presentation = uvs(&[0]);
        put_str(&mut presentation, language);
        presentation.extend([0, 0]);
        bytes.push(1);
        bytes.extend(sized(&presentation));
        bytes.push(0); // no source

        let head = head(1);
        let programme = Programme::parse(&bytes, &head).unwrap();
        assert_eq!(programme.groups[0].language, language);
        assert_eq!(programme.presentations[0].language, language);
    }
}

#[test]
fn invalid_programmes_are_refused() {
    let bad = Err(Error::InvalidMetadata("PROGRAMME"));
    let with = |rate: [u64; 2], grid: &[u64], element: &[u64], end: &[u8]| {
        let out = [uvs(&[0, 0, rate[0], rate[1], 1]), sized(&uvs(grid))].concat();
        let out = [out, sized(&uvs(element)), end.to_vec()].concat();
        Programme::parse(&out, &head(1)).map(|_| ())
    };
    let grid = [0, 1, 1, 1, 1, 1, 1 << 24];
    let object = [1, 0, 0];
    assert_eq!(with([25, 1], &grid, &object, &[0, 0, 0]), Ok(()));
    assert_eq!(with([25, 0], &grid, &object, &[0, 0, 0]), bad);
    assert_eq!(with([0, 1], &grid, &object, &[0, 0, 0]), bad);
    assert_eq!(with([0, 0], &[2, 1, 1, 1, 1, 1, 1], &object, &[0, 0, 0]), bad);
    assert_eq!(with([0, 0], &[0, 1, 0, 1, 1, 1, 1], &object, &[0, 0, 0]), bad);
    assert_eq!(with([0, 0], &[0, 1, 1, 1, 1, 1, (1 << 24) + 1], &object, &[0, 0, 0]), bad);
    assert_eq!(with([0, 0], &grid, &[1, 1, 0], &[0, 0, 0]), bad); // no such grid
    assert_eq!(with([0, 0], &grid, &[3, 0, 0], &[0, 0, 0]), bad);
    assert_eq!(with([0, 0], &grid, &[2, 0, 0, 1, 4, 0], &[0, 0, 0]), bad); // of order 2
    assert_eq!(with([0, 0], &grid, &[2, 0, 0, 1 << 40, 4, 0], &[0, 0, 0]), bad);
    assert_eq!(with([0, 0], &grid, &[1, 0, 1, 0xFF], &[0, 0, 0]), Err(Error::InvalidText));
    // Group: gains in the wrong order, an element twice, an unknown element.
    assert_eq!(with([0, 0], &grid, &object, &[1, 6, 0, 0, 0, 2, 0, 0, 0]), bad);
    assert_eq!(with([0, 0], &grid, &object, &[1, 8, 0, 0, 0, 0, 0, 2, 0, 0, 0]), bad);
    let unknown = [1, 7, 0, 0, 0, 0, 0, 1, 1, 0];
    assert_eq!(with([0, 0], &grid, &object, &unknown), Err(Error::InvalidElement(1)));
    // A source: an unknown element, fewer than announced.
    assert_eq!(with([0, 0], &grid, &object, &[0, 0, 1, 4, 0, 0, 1, 0]), Ok(()));
    let unknown = [0, 0, 1, 4, 0, 0, 1, 1];
    assert_eq!(with([0, 0], &grid, &object, &unknown), Err(Error::InvalidElement(1)));
    let short = [0, 0, 1, 4, 0, 0, 2, 0, 0];
    assert_eq!(with([0, 0], &grid, &object, &short), Err(Error::Truncated));
    // A false count.
    let endless = [&[0xFF; 8][..], &[0x7F]].concat();
    assert_eq!(with([0, 0], &grid, &object, &endless), Err(Error::Truncated));
}

#[test]
fn source_blocks() {
    let source = |source: u64, delay: u64| {
        let mut out = uvs(&[source]);
        put_str(&mut out, "format/part");
        put_uv(&mut out, delay);
        out.extend(b"\x00\xFFraw");
        out
    };
    let mut programme = programme_bytes(&ROOM, 1);
    programme.pop();
    programme.push(2);
    (0..2).for_each(|_| programme.extend(sized(&uvs(&[0, 0, 1, 0]))));
    let inside = [audio(0, &[]), block(10, &source(1, 599)), block(10, &source(0, 0))];
    let head = head_payload(0, 600, 64, 600, 1);
    let blocks = [
        block(10, &source(1, 0)), // before the programme
        block(8, b"?"),
        block(2, &programme),
        block(10, &source(0, 0)),
        unit(0, 0, 600, 0, &inside),
    ];
    let whole = file(&head, &blocks);
    let mut reader = Reader::open(&whole).unwrap();
    let programme = reader.programme().unwrap();
    let programme = programme.as_ref();
    let expected =
        |source, delay| Source { source, tag: "format/part", delay, data: b"\x00\xFFraw" };
    let found: Vec<_> = reader.sources(programme).map(Result::unwrap).collect();
    assert_eq!(found, [expected(1, 0), expected(0, 0)]);
    let unit = reader.next_unit().unwrap().unwrap();
    let found: Vec<_> = unit.sources(programme).map(Result::unwrap).collect();
    assert_eq!(found, [expected(1, 599), expected(0, 0)]);

    let bad = Err(Error::InvalidMetadata("SOURCE"));
    assert_eq!(Source::parse(&source(0, 600), Some(600), 2), bad);
    assert_eq!(Source::parse(&source(0, 1), None, 2), bad);
    assert_eq!(Source::parse(&source(2, 0), None, 2), bad);

    // Without the list of the sources, they cannot be told apart.
    let missing = Some(Err(Error::MissingProgramme));
    assert_eq!(reader.sources(None).next(), missing);
    assert_eq!(unit.sources(None).next(), missing);
    let alone = file(&head, &[blocks[0].clone(), blocks[4].clone()]);
    assert_eq!(Reader::open(&alone).err(), Some(Error::MissingProgramme));
}

/// Valid payloads with changed bytes, and noise: an error or values within
/// bounds, never a panic.
#[test]
fn damaged_metadata_under_right_checks() {
    let mut random = Random(6);
    let (mut read, mut refused) = (0, 0);
    let head_of_four = head(4);
    assert!(Programme::parse(&full_programme(), &head_of_four).is_ok());
    let mut programmes_read = 0;
    for _ in 0..30_000 {
        let scene = random_scene(&mut random);
        let bytes = programme_bytes(&scene.grid, scene.events.len());
        let head = head(scene.events.len() as u64);
        let programme = Programme::parse(&bytes, &head).unwrap();
        let mut damage = |bytes: &mut Vec<u8>| {
            for _ in 0..1 + random.below(3) {
                let position = random.below(bytes.len() as u64) as usize;
                bytes[position] = random.next() as u8;
            }
        };

        let mut model = Model::new(&scene.grid);
        record_bytes(0, &mut model, &scene.events[0], 0, 150);
        let mut motion =
            [vec![1], record_bytes(0, &mut model, &scene.events[0], 150, 300)].concat();
        damage(&mut motion);
        let point = [1 << 30; 3];
        let path = Path::Bezier([point, [-7; 3], point, [0; 3]]);
        let curve = curve_scene(scene.grid, path, Some([1, 2, 3, 4])).curves[0];
        let mut curves = [vec![1], sized(&curve_bytes(&curve, 100))].concat();
        damage(&mut curves);
        let mut full = full_programme();
        damage(&mut full);
        programmes_read += u32::from(Programme::parse(&full, &head_of_four).is_ok());

        let curves = Curves::parse(Some(&curves), 150, 1);
        match Motion::parse(Some(&motion), 150, &programme) {
            Ok(motion) => {
                read += 1;
                let curves = curves.unwrap_or(Curves::parse(None, 150, 1).unwrap());
                let mut track = motion.track_with_curves(0, &curves).unwrap();
                for t in (0..150).step_by(7) {
                    let values = track.at(t);
                    let all = moved(&values).concat();
                    assert!(all.iter().all(|v| v.unsigned_abs() < 1 << 31));
                }
            }
            Err(_) => refused += 1,
        }
    }
    assert!(read > 1000 && refused > 1000, "{read} read, {refused} refused");
    assert!((1000..29_000).contains(&programmes_read), "{programmes_read} programmes read");
}
