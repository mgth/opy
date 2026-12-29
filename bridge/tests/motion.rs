// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright 2026 The OPY format authors

//! Metadata: what a host does with what it is told, compared on every sample
//! with a second reading of the format (`writer::Model`).

mod common;

use bridge_api::RDecodedFrame;
use common::format::writer::*;
use common::format::*;
use common::*;
use opy_bridge::{ARC_STEP, CLOSEST_CUTS, MAX_EVENTS, MAX_TOLD, SILENT};
use opy_decoder::{Codes, Event, GainCode, Grid, System, ONE};
use std::collections::HashSet;

const ROOM: Grid =
    Grid { system: System::Cartesian, position: [62, 62, 15], size: 31, gain: 1, scalar: 10 };
const POLAR: Grid =
    Grid { system: System::Polar, position: [3600, 3600, 100], size: 100, gain: 4, scalar: 100 };

/// Position and size of each object at each sample from `start` on.
fn follow(frames: &[RDecodedFrame], objects: usize, start: u64) -> Vec<Vec<(Point, Point)>> {
    let mut followers = vec![Follower::default(); objects];
    let mut trace = vec![Vec::new(); objects];
    let mut now = start;
    for frame in frames {
        for metadata in &frame.metadata {
            assert_eq!(metadata.sample_pos, now);
            let told: HashSet<u32> = metadata.events.iter().map(|event| event.id).collect();
            assert_eq!(told.len(), objects, "an object is left out");
            for event in &metadata.events {
                assert!(event.has_pos && event.sample_pos >= now);
                // At most one sample after the frame.
                assert!(event.sample_pos <= now + u64::from(frame.sample_count));
                followers[event.id as usize].take(event, now);
            }
        }
        for t in now..now + u64::from(frame.sample_count) {
            for (follower, trace) in followers.iter_mut().zip(&mut trace) {
                trace.push(follower.step(t));
            }
        }
        now += u64::from(frame.sample_count);
    }
    assert!(followers.iter().all(|follower| follower.early == 0), "an event is early");
    trace
}

fn place(system: System, position: &[i64]) -> Point {
    let [a, b, c] = [0, 1, 2].map(|i| position[i] as f64 / ONE as f64);
    match system {
        System::Cartesian => [a, b, c],
        System::Polar => {
            let (azimuth, elevation) = (a * std::f64::consts::TAU, b * std::f64::consts::TAU);
            let across = c * elevation.cos();
            [across * azimuth.sin(), across * azimuth.cos(), c * elevation.sin()]
        }
    }
}

/// What the format says of an element on a sample.
struct Expected {
    place: Point,
    /// The size, once nothing moves.
    size: Option<Point>,
    /// How far from there the host may be.
    slack: f64,
    /// Level, fade and whether it is active, and whether they are set here.
    gain: (i64, i64, bool),
    set: bool,
}

fn expected(scene: &Scene, element: usize, start: usize) -> Vec<Expected> {
    let system = scene.grid.system;
    let mut model = Model::new(&scene.grid);
    let mut events = scene.events[element].iter().peekable();
    let (mut slack, mut step, mut ends, mut out) = (0.0, 0.0, 0, Vec::new());
    let mut size_ends = 0;
    for t in 0..scene.total {
        if t >= ends {
            (slack, step) = (0.0, 0.0);
        }
        let (mut told, mut set) = (t == start, false);
        while let Some((_, event)) = events.next_if(|(time, _)| *time == t) {
            model.event(t, event);
            if event.codes.position.is_some() {
                ends = t + event.ramp as usize;
            }
            if event.codes.size.is_some() {
                size_ends = t + event.ramp as usize;
            }
            told |= event.codes.position.is_some() || event.codes.size.is_some();
            set |= event.codes.gain.is_some() || event.codes.active.is_some();
        }
        let here = model.moved(t);
        if told {
            // The host starts from where the object was on the sample before,
            // or, after a jump, on the sample after.
            slack += step;
        }
        if told && ends > t + 1 {
            let speed =
                |i: usize| (model.moved(t + 1)[0][i] - here[0][i]).abs() as f64 / ONE as f64;
            let straight = distance(&[0, 1, 2].map(speed), &[0.0; 3]);
            step = match system {
                System::Cartesian => straight,
                System::Polar => {
                    // The largest distance here is 1. An arc is made of
                    // chords, each one sample late.
                    let turn = (speed(0) + speed(1)) * std::f64::consts::TAU;
                    let bend = turn * turn + 2.0 * turn * speed(2);
                    slack += f64::from(ARC_STEP).powi(2) / 8.0 * bend;
                    turn + speed(2)
                }
            };
            slack += step;
        }
        out.push(Expected {
            place: place(system, &here[0]),
            size: (t >= ends.max(size_ends))
                .then(|| [0, 1, 2].map(|i| (here[2][i] as f64 / ONE as f64).min(1.0))),
            slack,
            gain: (here[1][0], here[1][1], model.codes().active.unwrap_or(true)),
            set,
        });
    }
    out.split_off(start)
}

fn decibels((level, fade, active): (i64, i64, bool)) -> f64 {
    if !active || fade == 0 {
        return f64::NEG_INFINITY;
    }
    let fade = fade as f64 / ONE as f64;
    (level as f64 * 256.0 / ONE as f64 + 20.0 * fade.log10()).clamp(-127.0, 127.0)
}

/// Plays the scene from the unit that holds `start` on, and compares.
fn check(scene: &Scene, unit_size: usize, first_unit: usize) -> f64 {
    check_within(scene, unit_size, first_unit, 1e-8)
}

fn check_within(scene: &Scene, unit_size: usize, first_unit: usize, tolerance: f64) -> f64 {
    let file = scene.write(unit_size);
    let start = first_unit * unit_size;
    let bytes = match first_unit {
        0 => file.clone(),
        _ => {
            let offsets = cuts(&file);
            [&file[..offsets[2]], &file[offsets[2 + first_unit]..]].concat()
        }
    };
    let frames = play_by(&mut new_bridge(true), &bytes, 3000);
    let objects = scene.events.len();
    let trace = follow(&frames, objects, start as u64);
    let mut worst = 0.0_f64;
    for (element, trace) in trace.iter().enumerate() {
        let expected = expected(scene, element, start);
        assert_eq!(trace.len(), expected.len());
        for (t, ((place, size), expected)) in trace.iter().zip(&expected).enumerate() {
            let error = distance(place, &expected.place);
            assert!(
                error <= expected.slack + tolerance,
                "element {element}, sample {}: {place:?}, not {:?} (slack {})",
                start + t,
                expected.place,
                expected.slack
            );
            worst = worst.max(error);
            if let Some(expected) = &expected.size {
                let sample = start + t;
                assert!(distance(size, expected) < 1e-6, "size of {element}, sample {sample}");
            }
        }
        // Gains: those of the first sample of each frame, which starts where
        // one is set.
        let mut told = None;
        let mut first = 0;
        let mut starts = Vec::new();
        for frame in &frames {
            starts.push(first);
            first += frame.sample_count as usize;
        }
        for (frame, &first) in frames.iter().zip(&starts) {
            let mut event = frame.metadata.iter().flat_map(|m| &m.events);
            told = event.rfind(|e| e.id as usize == element).map(|e| e.gain_db).or(told);
            let gain = decibels(expected[first].gain);
            match told.unwrap() {
                SILENT => assert_eq!(gain, f64::NEG_INFINITY),
                told => assert!((f64::from(told) - gain).abs() <= 0.500_001, "{told}, not {gain}"),
            }
        }
        for (t, _) in expected.iter().enumerate().filter(|(_, expected)| expected.set) {
            let late = match starts.binary_search(&t) {
                Ok(_) => 0,
                Err(next) => starts.get(next).copied().unwrap_or(expected.len()) - t,
            };
            assert_eq!(late, 0);
        }
    }
    worst
}

fn at(time: usize, ramp: u32, codes: Codes) -> (usize, Event) {
    (time, Event { time, ramp, codes })
}

fn position(x: i64, y: i64, z: i64) -> Codes {
    Codes { position: Some([x, y, z]), ..Codes::default() }
}

fn scene(grid: Grid, total: usize, events: Vec<(usize, Event)>) -> Scene {
    Scene { grid, total, events: vec![events], curves: vec![] }
}

/// Jumps, and ramps that start at rest, are exact to the sample.
#[test]
fn dates_are_kept_to_the_sample() {
    let events = vec![
        at(0, 0, position(-62, 62, 0)),
        at(101, 0, position(62, 62, 0)),
        at(777, 1000, position(0, -62, 15)),
        at(2001, 333, position(31, 0, -15)),
        at(4799, 0, position(0, 0, 0)),
    ];
    let scene = scene(ROOM, 9600, events);
    let frames = play(&scene.write(4800));
    let told: Vec<(u64, u32)> = frames
        .iter()
        .flat_map(|frame| &frame.metadata)
        .flat_map(|metadata| &metadata.events)
        .map(|event| (event.sample_pos, event.ramp_duration))
        .collect();
    // The first place is told twice: the host might be on its way there already, and
    // would take it for a repetition.
    assert_eq!(told, [(0, 0), (0, 0), (101, 0), (777, 1000), (2001, 333), (4799, 0)]);
    let trace = follow(&frames, 1, 0);
    for (t, (got, expected)) in trace[0].iter().zip(expected(&scene, 0, 0)).enumerate() {
        assert!(distance(&got.0, &expected.place) < 1e-8, "sample {t}");
    }
}

/// The cases for which the host has rules of its own, from every unit.
#[test]
fn ramps_are_followed_from_any_unit() {
    let cases = [
        // Interrupted by another ramp, then by a jump.
        vec![
            at(0, 0, position(-62, 0, 0)),
            at(100, 2000, position(62, 0, 0)),
            at(900, 1500, position(0, 62, 0)),
            at(1500, 0, position(0, 0, 0)),
        ],
        // The target repeated: with a ramp, without, then with a jump first.
        vec![
            at(0, 0, position(-62, 0, 0)),
            at(100, 2000, position(62, 0, 0)),
            at(1100, 2000, position(62, 0, 0)),
        ],
        vec![
            at(0, 0, position(-62, 0, 0)),
            at(100, 2000, position(62, 0, 0)),
            at(1100, 0, position(62, 0, 0)),
        ],
        vec![
            at(0, 0, position(-62, 0, 0)),
            at(100, 0, position(62, 0, 0)),
            at(100, 2000, position(0, 0, 0)),
        ],
        // A jump to the target of the ramp under way, and a ramp from there.
        vec![
            at(10, 1000, position(62, 0, 0)),
            at(200, 0, position(62, 0, 0)),
            at(200, 2000, position(-62, 0, 0)),
        ],
        // The same for the size alone.
        vec![
            at(10, 1000, Codes { size: Some([31, 31, 31]), ..Codes::default() }),
            at(200, 0, Codes { size: Some([31, 31, 31]), ..Codes::default() }),
        ],
        // A ramp from the first sample, and one that outlives the programme.
        vec![at(0, 1700, position(62, 0, 0)), at(3000, 1 << 28, position(-62, 0, 0))],
        // A size alone in the middle of a move, then at rest.
        vec![
            at(0, 2400, position(62, 0, 0)),
            at(1000, 100, Codes { size: Some([31, 0, 10]), ..Codes::default() }),
            at(3500, 900, Codes { size: Some([3, 3, 3]), ..Codes::default() }),
        ],
    ];
    for (case, events) in cases.into_iter().enumerate() {
        let sizes = events.iter().rev().find_map(|(_, event)| event.codes.size);
        for grid in [ROOM, Grid { position: [500, 500, 40], ..POLAR }] {
            let scene = scene(grid, 4800, events.clone());
            for unit_size in [4800, 960, 480] {
                for unit in 0..scene.total / unit_size {
                    check(&scene, unit_size, unit);
                }
            }
            let trace = follow(&play(&scene.write(480)), 1, 0);
            let expected = sizes.unwrap_or_default().map(|c| c as f64 / f64::from(grid.size));
            let last = trace[0].last().unwrap().1;
            assert!(distance(&last, &expected) < 1e-8, "case {case}: {last:?}");
        }
    }
}

/// The way round is that of the format: through the rear here.
#[test]
fn polar_ramps_are_arcs() {
    let rear = vec![at(0, 0, position(1620, 0, 100)), at(480, 4800, position(1980, 0, 100))];
    let scene = scene(POLAR, 9600, rear);
    let trace = follow(&play(&scene.write(9600)), 1, 0);
    for (place, _) in &trace[0] {
        assert!((distance(place, &[0.0; 3]) - 1.0).abs() < 1e-3);
        assert!(place[1] < -0.94);
    }
    assert!(check(&scene, 960, 0) < 2e-3);
}

#[test]
fn random_scenes_are_followed() {
    let mut random = Random(17);
    let mut worst = [0.0_f64; 2];
    for round in 0..60 {
        let polar = round % 2;
        let grid = [ROOM, POLAR][polar];
        let total = 9600;
        let object = |random: &mut Random| {
            let mut times: Vec<usize> = (0..random.below(9))
                .map(|_| match random.below(4) {
                    0 => 480 * random.below(20) as usize,
                    1 => 2000 + 700 * random.below(4) as usize,
                    _ => random.below(total as u64) as usize,
                })
                .collect();
            times.sort_unstable();
            let event = |time| {
                let signed = |random: &mut Random, bound: u64| {
                    random.below(2 * bound + 1) as i64 - bound as i64
                };
                // Elevations up to a quarter turn.
                let bounds = grid.position.map(u64::from);
                let bounds = [bounds[0], bounds[1] / (1 + 3 * polar as u64), bounds[2]];
                let mut codes = Codes::default();
                if random.below(3) > 0 {
                    let mut position = bounds.map(|bound| signed(random, bound));
                    if polar == 1 {
                        position[0] /= 2;
                        position[2] = position[2].abs();
                    }
                    if random.below(3) == 0 {
                        // Few enough for a target to come twice.
                        position = [bounds[0] as i64 / 2 * (random.below(2) as i64), 0, 1];
                    }
                    codes.position = Some(position);
                }
                if random.below(3) == 0 {
                    codes.gain = Some(match random.below(4) {
                        0 => GainCode::Silence,
                        _ => GainCode::Level(signed(random, 40 * u64::from(grid.gain))),
                    });
                }
                if random.below(4) == 0 {
                    codes.size = Some([0; 3].map(|_| random.below(grid.size.into()) as i64));
                }
                if random.below(6) == 0 {
                    codes.active = Some(random.below(2) == 1);
                }
                at(time, random.pick(&[0, 2000, 3000, 9000, 1 << 20]) as u32, codes)
            };
            times.into_iter().map(event).collect()
        };
        let events = (0..3).map(|_| object(&mut random)).collect();
        let scene = Scene { grid, total, events, curves: vec![] };
        for unit_size in [9600, 2400, 960] {
            let units = (total / unit_size) as u64;
            for unit in [0, random.below(units)] {
                worst[polar] = worst[polar].max(check(&scene, unit_size, unit as usize));
            }
        }
    }
    println!("furthest from the format: {:.5} in a room, {:.5} around", worst[0], worst[1]);
}

/// So many things said in one unit that their order needs care.
#[test]
fn busy_units_keep_the_order_of_what_is_said() {
    let mut random = Random(23);
    let mut object = || {
        let mut events = Vec::new();
        for n in 0..20 {
            let target = position(random.below(125) as i64 - 62, 62, 0);
            let time = 2400 * n + random.below(400) as usize;
            events.push(at(time, 1500, target));
            // The target again, during its ramp: the object is there at once.
            events.push(at(time + 500 + random.below(500) as usize, 0, target));
        }
        events
    };
    let events = (0..16).map(|_| object()).collect();
    check(&Scene { grid: ROOM, total: 48_000, events, curves: vec![] }, 48_000, 0);
}

/// Ramps that end as soon as they begin, and sizes that outlast the move.
#[test]
fn short_arcs_and_long_sizes_arrive() {
    let size = |ramp, time| at(time, ramp, Codes { size: Some([100, 50, 0]), ..Codes::default() });
    let cases = [
        vec![at(1000, 0, position(900, 0, 100)), at(1000, 1, position(-900, 0, 100))],
        vec![at(1000, 0, position(900, 0, 100)), at(1000, 2, position(-900, 0, 100))],
        vec![at(100, 1000, position(900, 0, 100)), size(1000, 600)],
        vec![at(0, 961, position(900, 0, 100)), size(3000, 600)],
    ];
    for events in cases {
        let scene = scene(POLAR, 4800, events);
        for unit_size in [4800, 960] {
            for unit in 0..scene.total / unit_size {
                check(&scene, unit_size, unit);
            }
        }
    }
}

/// Objects that do not move are told again twice a second, and nothing more.
#[test]
fn stillness_costs_little() {
    let scene = scene(ROOM, 48_000, vec![at(0, 0, position(10, 20, 0))]);
    let frames = play(&scene.write(4800));
    assert_eq!(frames.len(), 100);
    let told: Vec<usize> =
        (0..frames.len()).filter(|&frame| !frames[frame].metadata.is_empty()).collect();
    assert_eq!(told, [0, 50]);
}

/// Events on every sample: the frames stay as many as their bound allows.
#[test]
fn a_gain_on_every_sample_is_bounded() {
    let gain =
        |t: usize| Codes { gain: Some(GainCode::Level(-(t as i64 % 30))), ..Codes::default() };
    let events: Vec<_> = (0..4800).map(|t| at(t, 0, gain(t))).collect();
    let mut scene = scene(ROOM, 4800, events);
    let frames = play(&scene.write(4800));
    assert_eq!(frames.len(), 4800);
    check(&scene, 4800, 0);
    // With so many objects, telling them all on every sample would be too much.
    scene.events.resize(120, Vec::new());
    let frames = play(&scene.write(4800));
    const { assert!(4800 * 120 > MAX_TOLD) };
    assert!(frames.len() <= 4800 / CLOSEST_CUTS as usize + 1);
}

/// Section 7.1: what is set lasts from one event to the other, however close.
#[test]
fn short_silences_keep_their_length() {
    let active = |active| Codes { active: Some(active), ..Codes::default() };
    let level = |level| Codes { gain: Some(level), ..Codes::default() };
    for [off, on] in
        [[active(false), active(true)], [level(GainCode::Silence), level(GainCode::Level(0))]]
    {
        let frames = play(&scene(ROOM, 960, vec![at(100, 0, off), at(110, 0, on)]).write(960));
        let mut told = Vec::new();
        for frame in &frames {
            let gain = frame.metadata.iter().flat_map(|m| &m.events).last().map(|e| e.gain_db);
            let gain = gain.unwrap_or_else(|| *told.last().unwrap());
            told.resize(told.len() + frame.sample_count as usize, gain);
        }
        let silent: Vec<_> = (0..960).filter(|&t| told[t] == SILENT).collect();
        assert_eq!(silent, (100..110).collect::<Vec<_>>());
    }
}

/// More than this bridge takes in one unit: said, at every packet.
/// The frames are counted, not guessed: this is just what may be told.
#[test]
fn the_most_that_may_be_told_is_exact() {
    let active = |t: usize| Codes { active: Some(t % 2 == 1), ..Codes::default() };
    let events: Vec<_> = (0..4096).map(|t| at(t, 0, active(t))).collect();
    let mut scene = scene(ROOM, 4096, events);
    scene.events.resize(MAX_TOLD / 4096, Vec::new());
    assert_eq!(play(&scene.write(4096)).len(), 4096);
    scene.events.push(Vec::new());
    assert!(play(&scene.write(4096)).len() <= 4096 / CLOSEST_CUTS as usize + 1);
}

/// The host holds few events for each object: none may start before its sample, least
/// of all a target that is not in the stream.
#[test]
fn the_host_never_has_too_many_events() {
    // A target told again during its ramp, then seven others in the same frame.
    let mut events = vec![at(0, 5000, position(10, 0, 0)), at(500, 3000, position(10, 0, 0))];
    events.extend((1..8).map(|n| at(500 + 20 * n, 10, position(n as i64, 5, 0))));
    check(&scene(ROOM, 4800, events), 4800, 0);

    // The same target over and over, up to the ends of the units.
    let mut random = Random(61);
    for round in 0..200 {
        let grid = [ROOM, POLAR][round % 2];
        let mut object = || {
            let (mut time, mut events) = (0, Vec::new());
            while time < 4800 {
                let target = [random.below(2) as i64 * 30, 15, 9];
                let size = (random.below(3) == 0).then(|| [random.below(3) as i64 * 10; 3]);
                let codes = Codes { position: Some(target), size, ..Codes::default() };
                let ramp = random.pick(&[0, 1, 2, 40, 700]) as u32;
                (0..1 + random.below(2)).for_each(|_| events.push(at(time, ramp, codes)));
                time += 1 + random.pick(&[0, 1, 5, 60]) as usize;
            }
            events
        };
        let events = (0..3).map(|_| object()).collect();
        let scene = Scene { grid, total: 4800, events, curves: vec![] };
        // A ramp may start one thousandth from its place.
        check_within(&scene, 480, 0, 1e-3);
        check_within(&scene, 1600, 1, 1e-3);
    }
}

/// With too many objects for that, what is not in the stream is left out.
#[test]
fn crowds_beyond_the_limit_play_no_other_target() {
    let events = (0..4800).map(|t| at(t, 3000, position(5, 0, 0))).collect();
    let mut scene = scene(ROOM, 4800, events);
    scene.events.resize(255, Vec::new());
    check(&scene, 4800, 0);
    // Each object on samples of its own.
    let object =
        |n: usize| (n % 32..14_400).step_by(32).map(|t| at(t, 3000, position(5, 0, 0))).collect();
    scene.total = 14_400;
    scene.events = (0..255).map(object).collect();
    let frames = play(&scene.write(14_400));
    let events = frames.iter().flat_map(|frame| &frame.metadata).flat_map(|m| &m.events);
    let x = 5.0 / 62.0;
    assert!(events.into_iter().all(|event| event.pos[0] == 0.0 || (event.pos[0] - x).abs() < 1e-9));
}

/// A host may mute the objects that do not move: they are those whose targets do not.
#[test]
fn only_what_moves_is_told_to_move() {
    let size = |size| Codes { size: Some([size; 3]), ..Codes::default() };
    let moves = |events| {
        let frames = play(&scene(ROOM, 9600, events).write(9600));
        let mut follower = Follower::default();
        let events = frames.iter().flat_map(|frame| &frame.metadata).flat_map(|m| &m.events);
        for event in events {
            follower.waiting.clear();
            follower.take(event, event.sample_pos);
        }
        follower.moved_until
    };
    // Only its size changes, and is told again on the way.
    let still = vec![at(0, 0, position(3, 3, 3)), at(500, 3000, size(20)), at(900, 3000, size(20))];
    assert_eq!(moves(still.clone()), 0);
    check(&scene(ROOM, 9600, still), 9600, 0);
    // The place where it stands, told again.
    let place = Codes { size: Some([20; 3]), ..position(3, 3, 3) };
    let still = vec![
        at(0, 0, position(3, 3, 3)),
        at(500, 3000, place),
        at(900, 3000, place),
        at(1000, 100, place),
    ];
    assert_eq!(moves(still), 0);
    // It moves until the end of the ramp that was told again.
    let moving = vec![
        at(0, 0, position(3, 3, 3)),
        at(500, 3000, position(20, 3, 3)),
        at(900, 3000, position(20, 3, 3)),
    ];
    assert_eq!(moves(moving), 3900);
}

#[test]
fn too_many_events_are_an_error() {
    let events = (0..=MAX_EVENTS).map(|t| at(t, 0, position(t as i64 % 60, 0, 0))).collect();
    let file = scene(ROOM, 270_000, events).write(270_000);
    let mut bridge = new_bridge(false);
    for _ in 0..2 {
        let result = push(&mut bridge, &file);
        assert!(result.frames.is_empty());
        assert!(result.error_message.contains("events"), "{}", result.error_message);
    }
}

/// Damages the MOTION of a unit: the check of the block is wrong, and that of the
/// unit too.
fn damage_motion(file: &mut [u8], unit: usize) {
    // `OPY1`, HEAD and PROGRAMME come first.
    let cuts = cuts(file);
    let (start, end) = (cuts[2 + unit], cuts[3 + unit]);
    // The last block of the unit: two bytes of check, then four.
    assert!(end - start > 10);
    file[end - 7] ^= 1;
}

/// Section 11: without its motion a unit goes on with that of the one before, and
/// the next good one puts everything right.
#[test]
fn lost_motion_goes_on_and_comes_back() {
    let random_codes = |random: &mut Random| Codes {
        position: Some([random.below(3600) as i64 - 1800, random.below(900) as i64, 100]),
        gain: Some(GainCode::Level(-(random.below(40) as i64))),
        size: Some([random.below(100) as i64; 3]),
        ..Codes::default()
    };
    let mut random = Random(77);
    for (round, grid) in [ROOM, POLAR].into_iter().cycle().take(20).enumerate() {
        let mut time = 0;
        let mut events = Vec::new();
        while time < 9000 {
            let codes = match grid.system {
                System::Polar => random_codes(&mut random),
                System::Cartesian => Codes {
                    position: Some([0; 3].map(|_| random.below(15) as i64)),
                    size: Some([random.below(31) as i64; 3]),
                    ..random_codes(&mut random)
                },
            };
            events.push(at(time, random.below(3000) as u32, codes));
            time += 200 + random.below(1500) as usize;
        }
        let whole = scene(grid, 10_000, events.clone());
        // What a player knows during the unit whose motion is lost.
        let unit_size = 2000;
        let before = events.into_iter().filter(|(time, _)| *time < unit_size).collect();
        let held = scene(grid, 10_000, before);
        for lost in [1, 2] {
            let mut file = whole.write(unit_size);
            (1..1 + lost).for_each(|unit| damage_motion(&mut file, unit));
            for size in [file.len(), 700] {
                let frames = play_by(&mut new_bridge(false), &file, size);
                let trace = &follow(&frames, 1, 0)[0];
                assert_eq!(trace.len(), 10_000);
                let back = (1 + lost) * unit_size;
                let goes_on = expected(&held, 0, 0).into_iter().take(2 * unit_size);
                let restored = expected(&whole, 0, back);
                let known = goes_on.enumerate().chain((back..).zip(restored));
                for (t, expected) in known {
                    let error = distance(&trace[t].0, &expected.place);
                    assert!(error <= expected.slack + 1e-8, "round {round}, sample {t}: {error}");
                }
                // The gain of each frame, from its first sample.
                let (goes_on, restored) = (expected(&held, 0, 0), expected(&whole, 0, back));
                let (mut first, mut told) = (0, None);
                for frame in &frames {
                    let events = frame.metadata.iter().flat_map(|m| &m.events);
                    told = events.last().map(|event| event.gain_db).or(told);
                    let expected = match first {
                        _ if first < 2 * unit_size => &goes_on[first],
                        _ if first >= back => &restored[first - back],
                        _ => {
                            // Both are lost: silence.
                            assert!(frame.pcm.iter().all(|&sample| sample == 0));
                            first += frame.sample_count as usize;
                            continue;
                        }
                    };
                    let gain = decibels(expected.gain);
                    assert!((f64::from(told.unwrap()) - gain).abs() <= 0.500_001);
                    first += frame.sample_count as usize;
                }
            }
        }
    }
}

/// Another file with the same description, whose first unit has lost its motion: the
/// objects are not shown where the last file left them, or was taking them.
#[test]
fn a_lost_start_does_not_show_the_last_file() {
    // With the same length, the player is the same.
    for (grid, length) in [(ROOM, 4000), (POLAR, 4000), (ROOM, 6000), (POLAR, 6000)] {
        let polar = grid.system == System::Polar;
        let origin = [0.0, f64::from(u8::from(polar)), 0.0];
        let there = Codes {
            position: Some([31, 15, 7]),
            size: Some([5; 3]),
            gain: Some(GainCode::Level(-9)),
            ..Codes::default()
        };
        let default = Codes {
            position: Some(if polar { [0, 0, grid.position[2] as i64] } else { [0; 3] }),
            size: Some([0; 3]),
            ..Codes::default()
        };
        let next = scene(grid, 6000, vec![at(0, 0, position(9, 3, 1))]);
        let mut damaged = next.write(2000);
        (0..2).for_each(|unit| damage_motion(&mut damaged, unit));
        // It still moves when the file ends.
        for to in [position(3, 9, 5), default] {
            let last = scene(grid, length, vec![at(0, 0, there), at(3000, 9000, to)]);
            let last = last.write(2000);
            // Another file, or the same after a reset, or without its signature.
            for (reset, signed) in [(false, true), (true, true), (true, false)] {
                let mut bridge = new_bridge(false);
                let before = play_by(&mut bridge, &last, 700);
                let mut follower = Follower::default();
                let mut now = 0;
                // The dates of a file start at 0; the host goes on.
                let mut step = |frames: &[RDecodedFrame]| {
                    let begins = now;
                    let mut trace = Vec::new();
                    for frame in frames {
                        for event in frame.metadata.iter().flat_map(|metadata| &metadata.events) {
                            let mut event = event.clone();
                            event.sample_pos += begins;
                            follower.take(&event, now);
                        }
                        for _ in 0..frame.sample_count {
                            trace.push(follower.step(now));
                            now += 1;
                        }
                    }
                    trace
                };
                let left = step(&before).last().unwrap().0;
                assert!(distance(&left, &origin) > 0.1);
                if reset {
                    bridge.reset();
                }
                let bytes = if signed { &damaged[..] } else { &damaged[4..] };
                let after = play_by(&mut bridge, bytes, 700);
                let trace = step(&after);
                let case = format!("{polar}, {length}, {reset}, {signed}");
                assert!(trace[..4000].iter().all(|at| *at == (origin, [0.0; 3])), "{case}");
                let gains = after.iter().flat_map(|f| &f.metadata).flat_map(|m| &m.events);
                assert!(gains.into_iter().all(|event| event.gain_db == 0), "{case}");
                for (got, expected) in trace[4000..].iter().zip(expected(&next, 0, 4000)) {
                    assert!(distance(&got.0, &expected.place) <= expected.slack + 1e-8, "{case}");
                }
            }
        }
    }
}

/// Section 11: in a damaged unit, a MOTION with a right check may still be invalid.
/// It is lost too, and nothing stops.
#[test]
fn invalid_motion_in_a_damaged_unit_is_lost_motion() {
    let events = (0..9).map(|i| at(i * 1000, 600, position(i as i64, 5, 5))).collect();
    let good = scene(ROOM, 10_000, events).write(2000);
    let (start, end) = (cuts(&good)[3], cuts(&good)[4]);
    let (_, fields, _) = unit_fields(&good[start..end]).unwrap();
    let mut invalid = good.clone();
    // The only sound comes first, on five bytes: its check is wrong.
    let motion = start + fields + 2 + 5;
    assert_eq!((invalid[motion - 5], invalid[motion]), (5, 4));
    invalid[motion - 1] ^= 1;
    // One record more than there are.
    let (payload, _) = uv_at(&invalid, motion + 1).unwrap();
    assert_eq!(invalid[payload], 1);
    invalid[payload] = 2;
    let check = opy_decoder::crc16(&invalid[motion..end - 6]).to_le_bytes();
    invalid[end - 6..end - 4].copy_from_slice(&check);

    let mut lost = good.clone();
    damage_motion(&mut lost, 1);
    let play = |file: &[u8]| play_by(&mut new_bridge(false), file, 700);
    let (invalid, lost) = (play(&invalid), play(&lost));
    assert_eq!(samples_of(&invalid)[0].len(), 10_000);
    assert_eq!(text(&invalid), text(&lost));
    assert_ne!(text(&invalid), text(&play(&good)));
}

/// There may be no other packet to say it with.
#[test]
fn a_unit_that_stops_the_stream_is_told_at_once() {
    let events = (0..=MAX_EVENTS).map(|t| at(270_000 + t, 0, position(t as i64 % 60, 0, 0)));
    let file = scene(ROOM, 540_000, events.collect()).write(270_000);
    let next = scene(ROOM, 1200, vec![]).write(1200);
    for after in [&[][..], &next[..cuts(&next)[1]], &next] {
        let mut bridge = new_bridge(false);
        let result = push(&mut bridge, &[&file[..], after].concat());
        assert!(result.error_message.contains("events"), "{}", result.error_message);
        // The host drops the frames of that packet, not those of the next stream.
        let frames = push(&mut bridge, &[]).frames;
        let samples: u32 = frames.iter().map(|frame| frame.sample_count).sum();
        assert_eq!(samples, if after == next { 1200 } else { 0 });
        assert!(frames.iter().position(|frame| frame.is_new_segment).unwrap_or(0) == 0);
    }
}

/// The size of an object that stands still, in the middle of its ramp or at its end,
/// is that of the unit, whatever the one before said (section 12).
#[test]
fn a_join_takes_the_size_of_its_unit() {
    let size = |code| Codes { size: Some([code; 3]), ..Codes::default() };
    let grows = scene(ROOM, 2400, vec![at(0, 0, size(0)), at(0, 2400, size(20))]);
    let grown = scene(ROOM, 2400, vec![at(0, 0, size(20))]);
    let slower = scene(ROOM, 2400, vec![at(0, 0, size(0)), at(0, 4800, size(20))]);
    // Almost where the first one is at the join, but not quite.
    let later = scene(ROOM, 2400, vec![at(0, 0, size(0)), at(60, 2340, size(20))]);
    let sizes = |scene: &Scene| expected(scene, 0, 0).iter().map(|e| e.size).collect::<Vec<_>>();
    let trace = |first: &Scene, second: &Scene| {
        let (before, after) = (first.write(1200), second.write(1200));
        let joined = [&before[..cuts(&before)[3]], &after[cuts(&after)[3]..]].concat();
        let frames = play_by(&mut new_bridge(true), &joined, 5000);
        follow(&frames, 1, 0).remove(0)
    };
    let largest = sizes(&grown)[2000].unwrap()[0];
    let part = |scene: usize, t: usize| match scene {
        0 => largest * t as f64 / 2400.0,
        1 => largest,
        2 => largest * t as f64 / 4800.0,
        _ => largest * t.saturating_sub(60) as f64 / 2340.0,
    };
    let scenes = [grows, grown, slower, later];
    for first in 0..4 {
        for second in 0..4 {
            let got = trace(&scenes[first], &scenes[second]);
            for (t, got) in got.iter().enumerate() {
                let expected = part(if t < 1200 { first } else { second }, t);
                assert!((got.1[0] - expected).abs() < 2e-3, "{first} to {second}, sample {t}");
            }
        }
    }
    // While the object moves, its size arrives with it. The next units do not start
    // it again.
    let both = Codes { size: Some([20; 3]), ..position(50, 0, 0) };
    let moves =
        scene(ROOM, 6000, vec![at(0, 0, size(0)), at(100, 5000, size(20)), at(700, 900, both)]);
    let frames = play_by(&mut new_bridge(true), &moves.write(1200), 5000);
    let trace = follow(&frames, 1, 0).remove(0);
    assert!(trace.windows(2).all(|pair| pair[1].1[0] >= pair[0].1[0] - 1e-6));
}

/// Sections 7.2 and 12: the state written in a unit holds, whatever the one before
/// said. Two scenes are joined without a break.
#[test]
fn a_join_takes_the_state_of_its_unit() {
    let mut random = Random(41);
    let unit_size = 1200;
    for round in 0..200 {
        let grid = [ROOM, POLAR][round % 2];
        let mut events = |sized| {
            let mut time = 0;
            let mut events = Vec::new();
            while time < 9600 && events.len() < 6 {
                let target = [0; 3].map(|_| random.below(5) as i64 * 3);
                let position = (random.below(4) > 0).then_some(target);
                let size = (sized && random.below(3) == 0)
                    .then(|| [0; 3].map(|_| random.below(4) as i64 * 10));
                let codes = Codes { position, size, ..Codes::default() };
                events.push(at(time, random.pick(&[0, 300, 2400, 9000]) as u32, codes));
                // Often on the first sample of a unit.
                time += match random.below(2) {
                    0 => unit_size - time % unit_size,
                    _ => 1 + random.below(2000) as usize,
                };
            }
            events
        };
        let sized = round % 4 < 2;
        let (first, second) = (scene(grid, 9600, events(sized)), scene(grid, 9600, events(sized)));
        for unit in [1, 3, 6] {
            let (before, after) = (first.write(unit_size), second.write(unit_size));
            let join = |file: &[u8]| cuts(file)[2 + unit];
            let joined = [&before[..join(&before)], &after[join(&after)..]].concat();
            let frames = play_by(&mut new_bridge(true), &joined, 5000);
            assert!(!frames.iter().any(|frame| frame.is_new_segment));
            let start = unit * unit_size;
            let trace = &follow(&frames, 1, 0)[0][start..];
            for (t, (got, expected)) in trace.iter().zip(expected(&second, 0, start)).enumerate() {
                let error = distance(&got.0, &expected.place);
                // A difference under one hundredth may be left to the next event.
                let slack = expected.slack + 0.02;
                assert!(error <= slack, "round {round}, unit {unit}, sample {t}: {error}");
                if let Some(size) = expected.size {
                    assert!(distance(&got.1, &size) < 1e-6, "round {round}, unit {unit}, {t}");
                }
            }
        }
    }
}
