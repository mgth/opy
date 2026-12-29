// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright 2026 The OPY format authors

//! Playing allocates what it gives to the host, which frees it, and nothing
//! else.

mod common;

use common::format::writer::*;
use common::format::{audio, block, file, head_payload, unit};
use common::*;
use opy_decoder::{Codes, Event, GainCode, Grid, System};
use std::alloc::{GlobalAlloc, Layout, System as Heap};
use std::cell::Cell;

struct Counting;

thread_local! {
    static CALLS: Cell<usize> = const { Cell::new(0) };
    static HELD: Cell<isize> = const { Cell::new(0) };
    static TAKEN: Cell<usize> = const { Cell::new(0) };
}

unsafe impl GlobalAlloc for Counting {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        CALLS.set(CALLS.get() + 1);
        TAKEN.set(TAKEN.get() + layout.size());
        HELD.set(HELD.get() + layout.size() as isize);
        Heap.alloc(layout)
    }
    unsafe fn dealloc(&self, pointer: *mut u8, layout: Layout) {
        HELD.set(HELD.get() - layout.size() as isize);
        Heap.dealloc(pointer, layout)
    }
}

#[global_allocator]
static ALLOCATOR: Counting = Counting;

#[test]
fn nothing_accumulates() {
    let grid = Grid { system: System::Polar, position: [360; 3], size: 10, gain: 4, scalar: 10 };
    let event = |time: usize| {
        let codes = Codes {
            position: Some([time as i64 / 1000 % 300, 0, 360]),
            gain: Some(GainCode::Level(-(time as i64 / 1000 % 40))),
            ..Codes::default()
        };
        (time, Event { time, ramp: 900, codes })
    };
    let events = vec![(0..48).map(|n| event(1000 * n)).collect(); 3];
    let file = Scene { grid, total: 48_000, events, curves: vec![] }.write(4800);
    let mut bridge = new_bridge(true);
    let mut pieces = file.chunks(50);
    let mut played = 0;
    let mut held = None;
    for piece in &mut pieces {
        let before = CALLS.get();
        let result = push(&mut bridge, piece);
        let calls = CALLS.get() - before;
        assert!(result.error_message.is_empty());
        let frames = result.frames.len();
        let told = result.frames.iter().filter(|frame| !frame.metadata.is_empty()).count();
        drop(result);
        if played > 3 {
            // The list of frames; in each, samples and labels; and the lists
            // of metadata and of events, where there are some.
            let given = usize::from(frames > 0) + 2 * frames + 2 * told;
            assert_eq!(calls, given, "{frames} frames, {told} with metadata");
        }
        if frames > 0 {
            played += 1;
            // The buffers have their size after four units.
            if played == 4 {
                held = Some(HELD.get());
            }
        }
    }
    assert_eq!(played, 10);
    assert!(HELD.get() <= held.unwrap() + 1000, "{} then {}", held.unwrap(), HELD.get());
}

/// A programme that cannot be played is refused before room is made for its units: a few
/// bytes ask for it again.
#[test]
fn a_refused_programme_takes_no_room_for_units() {
    const COUNT: u64 = 960_000;
    // One grid, one ambisonic element, no group, no presentation, no source.
    let grid = [7, 0, 1, 1, 1, 1, 1, 1];
    let ambisonic = [6, 2, 0, 0, 0, 0, 0];
    let programme = block(2, &[&[0, 0, 0, 0, 1], &grid[..], &ambisonic, &[0, 0, 0]].concat());
    let one = |unit_size| {
        let head = head_payload(0, unit_size, 4800, 0, 1);
        file(&head, &[programme.clone(), unit(0, 0, 1, 0, &[audio(0, &[])])])[4..].to_vec()
    };
    let packet = [one(COUNT), one(COUNT - 1)].concat().repeat(10);
    let mut bridge = new_bridge(false);
    let before = TAKEN.get();
    let result = push(&mut bridge, &packet);
    assert!(result.error_message.contains("ambisonic"), "{}", result.error_message);
    let taken = TAKEN.get() - before;
    assert!(taken < COUNT as usize, "{taken} bytes");
}

/// What a skipped block holds is looked at again with each packet until the unit ends,
/// even what is like the header of another stream before a block that has not all come.
#[test]
fn what_looks_like_a_header_in_a_skipped_block_costs_no_allocation() {
    let with = |change: &dyn Fn(&mut Vec<u8>)| {
        let mut head = head_payload(0, 4800, 4800, 0, 3);
        change(&mut head);
        [block(1, &head), block(20, &[0; 100_000])].concat()
    };
    let inside = [
        ("nothing", vec![0; 100_000]),
        ("version 0", with(&|head| head[0] = 0)),
        ("version 2", with(&|head| head[0] = 2)),
        ("a wrong level", with(&|head| head.push(4))),
        ("a wrong bit depth", with(&|head| set_head_field(head, 3, 16))),
    ];
    for (what, inside) in inside {
        let one = |n| unit(n, 4800 * n, 4800, 0, &[audio(0, &[]), block(20, &inside)]);
        let units: Vec<_> = (0..40).map(one).collect();
        for size in [50, 4096, 65_536] {
            let mut bridge = new_bridge(true);
            let (mut played, mut calls) = (0, 0);
            for piece in file(&head_payload(0, 4800, 4800, 0, 1), &units).chunks(size) {
                let before = CALLS.get();
                let result = push(&mut bridge, piece);
                assert!(result.error_message.is_empty(), "{what}: {}", result.error_message);
                // Ten frames for each unit: by then the buffers have their size.
                if played >= 200 && result.frames.is_empty() {
                    calls += CALLS.get() - before;
                }
                played += result.frames.len();
            }
            assert_eq!(played, 400, "{what}, packets of {size}");
            // Now and then, the text that tells the user that a stream seems to start in there.
            assert!(calls <= 2, "{what}, packets of {size}: {calls}");
        }
    }
}
