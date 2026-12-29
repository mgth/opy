// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright 2026 The OPY format authors

//! Memory that the lengths in a header can make the check decoder take.

use std::alloc::{GlobalAlloc, Layout, System};
use std::sync::atomic::{AtomicUsize, Ordering::Relaxed};

use opy_encoder::block::SIGNATURE;
use opy_encoder::block::{
    put_block, put_unit, put_uv, seal_blocks, StreamError, UnitChecks, AUDIO, HEAD,
};
use opy_encoder::decoder::{decode_file, read_scene, MAX_FILE_SAMPLES};
use opy_encoder::header::Header;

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

/// A file of one element that announces `total` samples and holds the first
/// `units` units, all silent.
fn file(unit_size: usize, total: u64, units: u64) -> Vec<u8> {
    let header = Header {
        cross_prediction: false,
        sample_rate: 48_000,
        unit_size,
        block_size: 64,
        total,
        largest_unit: 0,
        groups: vec![0],
        filters: vec![],
        level: 0,
    };
    let mut file = SIGNATURE.to_vec();
    put_block(&mut file, HEAD, &header.write());
    let checks = UnitChecks::of(&header.write()).unwrap();
    for index in 0..units {
        let mut unit = vec![];
        let start = index * unit_size as u64;
        let length = (total - start).min(unit_size as u64);
        for value in [index, start, length, 0] {
            put_uv(&mut unit, value);
        }
        let check = checks.of_fields(&unit);
        unit.extend(check.to_le_bytes());
        let fields = unit.len();
        put_block(&mut unit, AUDIO, &[0]);
        seal_blocks(&mut unit[fields..], check);
        put_unit(&mut file, &unit, checks);
    }
    file
}

/// The most memory taken by what a reader does with a file it refuses.
fn taken(refusal: impl Fn() -> Option<StreamError>) -> usize {
    let before = HELD.load(Relaxed);
    MOST.store(before, Relaxed);
    assert_eq!(refusal(), Some(StreamError::Invalid("truncated")));
    MOST.load(Relaxed) - before
}

/// One test only: others would run at the same time and be counted.
#[test]
fn a_header_alone_takes_no_memory() {
    for units in [0, 1, 279] {
        let data = file(960_000, MAX_FILE_SAMPLES, units);
        let most = taken(|| decode_file(&data).err());
        assert!(
            most < 1 << 16,
            "{units} units of {} bytes: {most}",
            data.len()
        );
    }
    for units in [0, 1, 1000] {
        let data = file(1, 1 << 20, units);
        let most = taken(|| read_scene(&data).err());
        assert!(
            most < 1 << 16,
            "{units} units of {} bytes: {most}",
            data.len()
        );
    }
}
