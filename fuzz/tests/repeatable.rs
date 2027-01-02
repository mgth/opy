// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright 2026 The OPY format authors

//! A short run of both targets that needs no fuzzer and is the same each time.

use std::collections::HashSet;

use opy_fuzz::{blocks, file, scene};

/// Not good, but enough: the fuzzer does the real search.
struct Random(u64);

impl Random {
    fn below(&mut self, bound: usize) -> usize {
        self.0 = self.0.wrapping_mul(0x5851_F42D_4C95_7F2D).wrapping_add(1);
        (self.0 >> 33) as usize % bound
    }
}

/// Changes, adds or removes a few bytes.
fn mutate(random: &mut Random, bytes: &mut [u8], mut size: usize, most: usize) -> usize {
    for _ in 0..1 + random.below(3) {
        let at = random.below(size + 1);
        match random.below(4) {
            0 if size < most => {
                bytes.copy_within(at..size, at + 1);
                size += 1;
                bytes[at] = random.below(256) as u8;
            }
            1 if at < size => {
                bytes.copy_within(at + 1..size, at);
                size -= 1;
            }
            2 if at < size => bytes[at] = [0, 1, 2, 0x7F, 0x80, 0xFF][random.below(6)],
            _ if at < size => bytes[at] ^= 1 << random.below(8),
            _ => {}
        }
    }
    size
}

/// The files of `vectors/v1` and of its directories. The four at the top are
/// beyond the limits of the target.
fn vectors() -> Vec<Vec<u8>> {
    let root = concat!(env!("CARGO_MANIFEST_DIR"), "/../vectors/v1");
    let mut directories = vec![std::path::PathBuf::from(root)];
    let mut out = Vec::new();
    while let Some(directory) = directories.pop() {
        for entry in std::fs::read_dir(directory).unwrap() {
            let path = entry.unwrap().path();
            if path.is_dir() {
                directories.push(path);
            } else if path.extension().is_some_and(|extension| extension == "opy") {
                out.push(std::fs::read(path).unwrap());
            }
        }
    }
    out.sort();
    out
}

#[test]
fn changed_vectors() {
    let vectors = vectors();
    let mut random = Random(1);
    let mut original = file::Seen::default();
    vectors.iter().for_each(|vector| file::check(vector, &mut original));
    // Only files that are really changed count, each of them once.
    let mut met: HashSet<Vec<u8>> = vectors.iter().flat_map(|vector| file::forms(vector)).collect();
    let mut seen = file::Seen::default();
    for _ in 0..8000 {
        let mut data = vectors[random.below(vectors.len())].clone();
        for _ in 0..1 + random.below(4) {
            let seed = random.below(1 << 30) as u32;
            data = blocks::change(&data, seed, |bytes, size, most| {
                mutate(&mut random, bytes, size, most)
            });
        }
        for form in file::forms(&data) {
            if met.insert(form.clone()) {
                file::compare(&form, &mut seen);
            }
        }
    }
    // It must not become a comparison of files that are all refused.
    let file::Seen { files, loud, events, curves, gains } = seen;
    assert!(files > 300 && loud > 100 && events > 75 && curves > 30 && gains > 30, "{seen:?}");
}

#[test]
fn random_scenes() {
    let mut random = Random(2);
    let mut curves = 0;
    for _ in 0..3000 {
        let length = random.below(400);
        let data: Vec<u8> = (0..length).map(|_| random.below(256) as u8).collect();
        curves += scene::check(&data);
    }
    assert!(curves > 1500, "{curves} curves");
}
