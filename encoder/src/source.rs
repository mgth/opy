// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright 2026 The OPY format authors

//! Where the samples come from.

use std::io;

use crate::programme::Label;

/// Elements of the same length and sample rate, read piece by piece.
pub trait Source {
    fn elements(&self) -> usize;
    fn sample_rate(&self) -> u32;
    /// Samples per element.
    fn total(&self) -> u64;
    /// What each element is, where the source itself tells it.
    fn labels(&self) -> Vec<Option<Label>> {
        vec![None; self.elements()]
    }
    /// Why the source cannot be read, if it can tell before any read.
    fn validate(&self) -> Result<(), String> {
        Ok(())
    }
    /// Reads `count` samples of every element from sample `start` on, as 24-bit
    /// signed values. The caller stays within `total`.
    fn read(&mut self, start: u64, count: usize) -> io::Result<Vec<Vec<i32>>>;
}

/// Samples already in memory, mostly for tests. All elements must have the same
/// length.
pub struct MemorySource {
    pub sample_rate: u32,
    pub samples: Vec<Vec<i32>>,
}

impl Source for MemorySource {
    fn elements(&self) -> usize {
        self.samples.len()
    }

    fn sample_rate(&self) -> u32 {
        self.sample_rate
    }

    fn total(&self) -> u64 {
        self.samples.first().map_or(0, |s| s.len() as u64)
    }

    fn validate(&self) -> Result<(), String> {
        let total = self.total();
        match self.samples.iter().position(|s| s.len() as u64 != total) {
            Some(i) => Err(format!(
                "element {i} has {} samples, but element 0 has {total}",
                self.samples[i].len()
            )),
            None => Ok(()),
        }
    }

    fn read(&mut self, start: u64, count: usize) -> io::Result<Vec<Vec<i32>>> {
        let start = start as usize;
        Ok(self
            .samples
            .iter()
            .map(|s| s[start..start + count].to_vec())
            .collect())
    }
}
