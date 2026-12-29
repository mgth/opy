// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright 2026 The OPY format authors

//! The memory taken does not grow with the length of the film.

mod common;

use std::alloc::{GlobalAlloc, Layout, System};
use std::sync::atomic::{AtomicUsize, Ordering::Relaxed};

use common::{film, folder, UNIT_SIZE};
use opy_add::compare::{compare, read_together};
use opy_add::plan::{check_alike, plan, Naming};
use opy_add::unit::Composer;
use opy_add::{input, parallel};

/// Counts the bytes held, and the most there were at once.
struct Counting;

static HELD: AtomicUsize = AtomicUsize::new(0);
static MOST: AtomicUsize = AtomicUsize::new(0);

unsafe impl GlobalAlloc for Counting {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        let held = HELD.fetch_add(layout.size(), Relaxed) + layout.size();
        MOST.fetch_max(held, Relaxed);
        System.alloc(layout)
    }

    unsafe fn dealloc(&self, pointer: *mut u8, layout: Layout) {
        HELD.fetch_sub(layout.size(), Relaxed);
        System.dealloc(pointer, layout)
    }
}

#[global_allocator]
static COUNTING: Counting = Counting;

/// One test only: others would run at the same time and be counted.
#[test]
fn memory_does_not_grow_with_the_length() {
    let dir = folder("memory");
    let taken = [10, 80].map(|count| {
        let paths = ["fr", "en"].map(|language| {
            let path = dir.join(format!("{language}-{count}.opy"));
            let film = film(language, 4, 2).length(count * UNIT_SIZE);
            std::fs::write(&path, film.stream()).unwrap();
            path
        });
        let before = HELD.load(Relaxed);
        MOST.store(before, Relaxed);
        let opened = paths.iter().map(|path| input::open(path).unwrap());
        let (starts, mut units): (Vec<_>, Vec<_>) = opened.unzip();
        check_alike(&starts).unwrap();
        let comparison = compare(&starts, &mut units, 2).unwrap();
        let namings = [Naming::default(), Naming::default()];
        let plan = plan(&starts, &comparison, &namings, 0, false).unwrap();
        for (start, units) in starts.iter().zip(&mut units) {
            units.rewind(start).unwrap();
        }
        let composer = Composer::new(&starts, &plan).unwrap();
        let mut composed = 0;
        parallel::each(
            2,
            || read_together(&starts, &mut units),
            |packets| composer.compose(packets),
            |_| {
                composed += 1;
                Ok(())
            },
        )
        .unwrap();
        assert_eq!(composed, count);
        MOST.load(Relaxed) - before
    });
    // The threads do not always hold the same at once.
    assert!(taken[1] < taken[0] * 3 / 2, "{taken:?}");
}
