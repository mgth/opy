// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright 2026 The OPY format authors

//! Work on the units, shared between threads.

use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Mutex;

/// Items read at once, for each thread.
const BATCH: usize = 4;

/// Reads items to the end, works on them on `threads` threads, and takes the
/// results in the order of the items. Memory holds a few items for each thread.
/// Stops at the first error, in the order of the items.
pub fn each<Item: Send + Sync, Output: Send>(
    threads: usize,
    mut read: impl FnMut() -> Result<Option<Item>, String>,
    work: impl Fn(&Item) -> Result<Output, String> + Sync,
    mut take: impl FnMut(Output) -> Result<(), String>,
) -> Result<(), String> {
    let threads = threads.max(1);
    loop {
        let mut items = vec![];
        let mut end = Ok(false);
        while items.len() < threads * BATCH {
            match read() {
                Ok(Some(item)) => items.push(item),
                Ok(None) => end = Ok(true),
                Err(error) => end = Err(error),
            }
            if end != Ok(false) {
                break;
            }
        }
        let next = AtomicUsize::new(0);
        let results: Vec<Mutex<Option<_>>> = items.iter().map(|_| Mutex::new(None)).collect();
        let run = || loop {
            let index = next.fetch_add(1, Ordering::Relaxed);
            let Some(item) = items.get(index) else { break };
            let done = work(item);
            *results[index].lock().expect("no thread panicked") = Some(done);
        };
        std::thread::scope(|scope| {
            for _ in 1..threads.min(items.len()) {
                // Fewer threads only take more time.
                let _ = std::thread::Builder::new().spawn_scoped(scope, run);
            }
            run();
        });
        for result in results {
            let result = result.into_inner().expect("no thread panicked");
            take(result.expect("every item was worked on")?)?;
        }
        if end? {
            return Ok(());
        }
    }
}

#[cfg(test)]
mod tests {
    use super::each;

    #[test]
    fn results_come_in_order_up_to_the_first_error() {
        for threads in [0, 1, 3] {
            for (length, bad) in [(0, 99), (1, 99), (12, 99), (40, 99), (40, 17)] {
                let mut left = 0..length;
                let mut taken = vec![];
                let result = each(
                    threads,
                    || Ok(left.next()),
                    |&item| match item {
                        item if item == bad => Err(format!("item {item}")),
                        item => Ok(item * 2),
                    },
                    |output| {
                        taken.push(output);
                        Ok(())
                    },
                );
                let whole = length.min(bad);
                assert_eq!(result.is_err(), bad < length);
                assert_eq!(taken, (0..whole).map(|i| i * 2).collect::<Vec<_>>());
            }
        }
        let mut reads = 0;
        let read = || {
            reads += 1;
            (reads < 3).then_some(Some(reads)).ok_or("read".to_string())
        };
        let mut taken = 0;
        let result = each(
            4,
            read,
            |_| Ok(()),
            |()| {
                taken += 1;
                Ok(())
            },
        );
        assert_eq!((result, taken), (Err("read".into()), 2));
    }
}
