// SPDX-License-Identifier: Apache-2.0
// Copyright 2026 The OPY format authors

//! Where the ramps go, for a player that hands them to something else.

mod common;

use common::writer::Scene;
use opy_decoder::{Codes, Event, Grid, Heading, Reader, System, ONE};

/// The target and the time left are the same from whichever unit the reading
/// starts, and lead to the value reached at the end.
#[test]
fn headings_hold_from_any_unit() {
    let grid = Grid { system: System::Polar, position: [100; 3], size: 100, gain: 1, scalar: 1 };
    let at = |time, ramp, position, size| {
        let codes = Codes { position, size, ..Codes::default() };
        (time, Event { time, ramp, codes })
    };
    let events = vec![
        at(0, 0, Some([40, 0, 100]), None),
        // Through the rear: the target stays 60 hundredths until it is reached.
        at(50, 200, Some([60, 10, 50]), None),
        at(120, 100, None, Some([50, 0, 0])),
    ];
    let scene = Scene { grid, total: 300, events: vec![events], curves: vec![] };
    let share = |code: i64| (code * ONE * 2 + 100).div_euclid(200);
    for unit_size in [300, 100, 30] {
        let file = scene.write(unit_size);
        let mut reader = Reader::open(&file).unwrap();
        let programme = reader.programme().unwrap();
        while let Some(unit) = reader.next_unit().unwrap() {
            let motion = unit.motion(programme.as_ref()).unwrap().unwrap();
            let mut track = motion.track(0).unwrap();
            for t in 0..unit.count {
                let time = unit.index as usize * unit_size + t;
                let values = track.at(t);
                let (position, size) = (track.position_heading(t), track.size_heading(t));
                let expected = match time {
                    0..50 => ([40, 0, 100], 0),
                    50..250 => ([60, 10, 50], 250 - time),
                    _ => ([-40, 10, 50], 0),
                };
                let heading = |(target, left): ([i64; 3], usize)| Heading {
                    target: target.map(share),
                    left: left as u32,
                };
                assert_eq!(position, heading(expected), "sample {time}");
                let expected = match time {
                    0..120 => ([0; 3], 0),
                    _ => ([50, 0, 0], 220_usize.saturating_sub(time)),
                };
                assert_eq!(size, heading(expected), "sample {time}");
                if position.left == 0 {
                    assert_eq!(values.position, position.target);
                }
            }
        }
    }
}

/// When the motion of the next unit is lost (section 11), a track goes on past the
/// end of its unit, as it would if no event came.
#[test]
fn headings_hold_past_the_end_of_a_unit() {
    for (system, position) in [(System::Polar, [60, 10, 50]), (System::Cartesian, [-9, 80, 7])] {
        let grid = Grid { system, position: [100; 3], size: 100, gain: 1, scalar: 1 };
        let codes = Codes { position: Some(position), size: Some([50, 0, 9]), ..Codes::default() };
        let events = vec![(50, Event { time: 50, ramp: 200, codes })];
        let scene = Scene { grid, total: 300, events: vec![events], curves: vec![] };
        let [whole, cut] = [300, 100].map(|unit_size| {
            let file = scene.write(unit_size);
            let mut reader = Reader::open(&file).unwrap();
            let programme = reader.programme().unwrap();
            let unit = reader.next_unit().unwrap().unwrap();
            assert_eq!(unit.count, unit_size);
            let motion = unit.motion(programme.as_ref()).unwrap().unwrap();
            let mut track = motion.track(0).unwrap();
            let read = |t| (track.at(t), track.position_heading(t), track.size_heading(t));
            (0..300).map(read).collect::<Vec<_>>()
        });
        assert!(whole == cut);
        assert_eq!((cut[150].1.left, cut[150].2.left, cut[250].1.left), (100, 100, 0));
    }
}
