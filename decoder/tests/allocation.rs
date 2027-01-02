// SPDX-License-Identifier: Apache-2.0
// Copyright 2026 The OPY format authors

//! PL-2: no allocation once the decoder exists.

mod common;

use common::writer::Scene;
use common::*;
use opy_decoder::{
    Codes, Decoder, Error, Event, Grid, Limit, Limits, Presentation, Reader, System,
};
use std::alloc::{self, GlobalAlloc, Layout};
use std::cell::Cell;

struct Counting;

thread_local! {
    /// Calls by this thread: the test harness allocates in its own.
    static CALLS: Cell<usize> = const { Cell::new(0) };
}

unsafe impl GlobalAlloc for Counting {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        CALLS.with(|calls| calls.set(calls.get() + 1));
        alloc::System.alloc(layout)
    }
    unsafe fn dealloc(&self, pointer: *mut u8, layout: Layout) {
        alloc::System.dealloc(pointer, layout)
    }
}

#[global_allocator]
static ALLOCATOR: Counting = Counting;

/// Metadata is read in place too.
#[test]
fn following_the_motion_does_not_allocate() {
    let grid = Grid { system: System::Polar, position: [360; 3], size: 10, gain: 4, scalar: 10 };
    let codes = Codes { position: Some([90, 0, 360]), ..Codes::default() };
    let events = vec![(10, Event { time: 10, ramp: 500, codes })];
    let scene = Scene { grid, total: 1000, events: vec![events; 3], curves: vec![] };
    let file = scene.write(200);
    let mut reader = Reader::open(&file).unwrap();
    let head = reader.head().clone();
    let programme = reader.programme().unwrap();
    let before = CALLS.get();
    while let Some(unit) = reader.next_unit().unwrap() {
        let motion = unit.motion(programme.as_ref()).unwrap().unwrap();
        let curves = unit.curves(&head).unwrap();
        for element in 0..3 {
            let mut track = motion.track_with_curves(element, &curves).unwrap();
            (0..unit.count).for_each(|t| {
                std::hint::black_box(track.at(t));
            });
        }
    }
    assert_eq!(CALLS.get() - before, 0);
}

#[test]
fn decoding_does_not_allocate() {
    let (elements, measurements) = (vec![0], vec![]);
    let one =
        Presentation { name: "", language: "", elements, measurements, level: 0, gains: vec![] };
    for (name, by_presentation) in playable().into_iter().flat_map(|n| [(n, false), (n, true)]) {
        let file = vector(name);
        let mut reader = Reader::open(&file).unwrap();
        if by_presentation {
            reader.go_by(&one).unwrap();
        }
        let mut decoder = Decoder::new(reader.head(), &any_level()).unwrap();
        let before = CALLS.get();
        let mut units = 0;
        while let Some(unit) = reader.next_unit().unwrap() {
            decoder.decode(&unit).unwrap();
            units += 1;
        }
        let calls = CALLS.get() - before;
        assert!(units > 1);
        assert_eq!(calls, 0, "{name}");
    }
}

/// PL-1: a stream beyond a limit is refused before any memory is reserved.
#[test]
fn refusal_does_not_allocate() {
    let head = head_of(&file(&head_payload(0, 960_000, 64, 1 << 40, 255), &[]));
    let limits = Limits { elements: 2, ..any_level() };
    let before = CALLS.get();
    let results = [
        Decoder::new(&head, &limits).err(),
        Decoder::for_elements(&head, &limits, &[0]).err(),
        Decoder::new(&head, &any_level()).err(),
        Decoder::for_elements(&head, &any_level(), &[255]).err(),
    ];
    let calls = CALLS.get() - before;
    assert_eq!(calls, 0);
    let expected = [
        Error::LimitExceeded(Limit::Elements),
        Error::LimitExceeded(Limit::Elements),
        Error::LimitExceeded(Limit::UnitSamples),
        Error::InvalidElement(255),
    ];
    assert_eq!(results, expected.map(Some));
}
