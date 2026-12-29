// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright 2026 The OPY format authors

//! Work shared between threads, with results in order and bounded memory.

use std::collections::BTreeMap;
use std::io;
use std::sync::{Condvar, Mutex};
use std::thread;

/// Most threads that [`ordered`] starts.
pub const MAX_THREADS: usize = 256;

/// The system did not start a worker thread.
#[derive(Debug)]
pub struct SpawnError(pub io::Error);

/// For each index below `count`: `produce` makes an item, `work` turns it into
/// a result, `consume` takes the result.
///
/// `produce` and `consume` are called in index order, by one thread at a time.
/// `work` runs on `threads` threads at once, but on no more than `count` or
/// [`MAX_THREADS`]. At most `threads` items exist at any time, and at most twice
/// as many results wait for their turn. A slow `consume` holds up only the
/// thread that calls it, until that many wait. After the first error nothing
/// more is started, and that error is returned.
pub fn ordered<Item, Output, Error>(
    threads: usize,
    count: u64,
    produce: impl FnMut(u64) -> Result<Item, Error> + Send,
    work: impl Fn(u64, Item) -> Result<Output, Error> + Sync,
    consume: impl FnMut(u64, Output) -> Result<(), Error> + Send,
) -> Result<(), Error>
where
    Output: Send,
    Error: Send + From<SpawnError>,
{
    let builder = |_| Ok(thread::Builder::new());
    ordered_on(builder, threads, count, produce, work, consume)
}

/// [`ordered`], with `builder` giving the builder of each worker, or the
/// failure to start it.
fn ordered_on<Item, Output, Error>(
    mut builder: impl FnMut(usize) -> io::Result<thread::Builder>,
    threads: usize,
    count: u64,
    produce: impl FnMut(u64) -> Result<Item, Error> + Send,
    work: impl Fn(u64, Item) -> Result<Output, Error> + Sync,
    consume: impl FnMut(u64, Output) -> Result<(), Error> + Send,
) -> Result<(), Error>
where
    Output: Send,
    Error: Send + From<SpawnError>,
{
    let threads = threads
        .clamp(1, MAX_THREADS)
        .min(usize::try_from(count).unwrap_or(usize::MAX));
    let window = 2 * threads as u64;
    let input = Mutex::new((0, produce));
    let output = Mutex::new(OutputState {
        next: 0,
        waiting: BTreeMap::new(),
        consuming: false,
        end: End::Open,
    });
    // Apart from the rest: a disk that stalls must not stop the other threads.
    // Only the thread that set `consuming` locks it.
    let consume = Mutex::new(consume);
    let progress = Condvar::new();

    let worker = || {
        let _guard = StopOnPanic {
            output: &output,
            progress: &progress,
        };
        loop {
            let (index, item) = {
                let mut input = input.lock().expect("no panic while reading");
                let index = input.0;
                if index >= count {
                    return;
                }
                // Holding the input here is harmless: nobody else could start
                // this index, and finishing work does not need it.
                let state = output.lock().expect("no panic while writing");
                let state = progress
                    .wait_while(state, |s| {
                        matches!(s.end, End::Open) && index - s.next >= window
                    })
                    .expect("no panic while writing");
                if !matches!(state.end, End::Open) {
                    return;
                }
                drop(state);
                input.0 += 1;
                match (input.1)(index) {
                    Ok(item) => (index, item),
                    Err(error) => {
                        // Recorded while the input is still held, so that no
                        // other thread starts a read after a failed one.
                        output.lock().expect("no panic while writing").fail(error);
                        progress.notify_all();
                        return;
                    }
                }
            };
            let result = work(index, item);
            let mut state = output.lock().expect("no panic while writing");
            match result {
                Ok(result) => {
                    state.waiting.insert(index, result);
                }
                Err(error) => {
                    state.fail(error);
                    progress.notify_all();
                }
            }
            if state.consuming {
                // That thread looks again before it stops.
                continue;
            }
            while let Some((index, result)) = state.take_next() {
                state.consuming = true;
                drop(state);
                let consumed = (consume.lock().expect("no panic while writing"))(index, result);
                state = output.lock().expect("no panic while writing");
                state.consuming = false;
                match consumed {
                    Ok(()) => state.next += 1,
                    Err(error) => state.fail(error),
                }
                progress.notify_all();
            }
        }
    };

    thread::scope(|scope| {
        for i in 0..threads {
            let spawned = builder(i).and_then(|b| b.spawn_scoped(scope, worker));
            if let Err(error) = spawned {
                // The threads already started stop at this error.
                let error = SpawnError(error).into();
                output.lock().expect("no panic while writing").fail(error);
                progress.notify_all();
                break;
            }
        }
    });

    match output.into_inner().expect("no panic while writing").end {
        End::Failed(error) => Err(error),
        End::Open | End::Panicked => Ok(()),
    }
}

enum End<Error> {
    Open,
    Failed(Error),
    /// The panic itself goes on through the thread scope.
    Panicked,
}

struct OutputState<Output, Error> {
    /// Index of the next result to consume, or of the one being consumed.
    next: u64,
    waiting: BTreeMap<u64, Output>,
    /// Whether a thread is consuming a result.
    consuming: bool,
    end: End<Error>,
}

impl<Output, Error> OutputState<Output, Error> {
    /// Ends on `error`, unless something ended the work before.
    fn fail(&mut self, error: Error) {
        if matches!(self.end, End::Open) {
            self.end = End::Failed(error);
        }
    }

    /// The next result to consume, if it is there and nothing ended the work.
    fn take_next(&mut self) -> Option<(u64, Output)> {
        if !matches!(self.end, End::Open) {
            return None;
        }
        let result = self.waiting.remove(&self.next)?;
        Some((self.next, result))
    }
}

/// Wakes the other threads if this one panics: they would otherwise wait for
/// a result that never comes.
struct StopOnPanic<'a, Output, Error> {
    output: &'a Mutex<OutputState<Output, Error>>,
    progress: &'a Condvar,
}

impl<Output, Error> Drop for StopOnPanic<'_, Output, Error> {
    fn drop(&mut self) {
        if std::thread::panicking() {
            if let Ok(mut state) = self.output.lock() {
                state.end = End::Panicked;
            }
            self.progress.notify_all();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
    use std::time::{Duration, Instant};

    impl From<SpawnError> for () {
        fn from(_: SpawnError) {}
    }

    impl From<SpawnError> for &str {
        fn from(_: SpawnError) -> Self {
            "spawn"
        }
    }

    #[test]
    fn results_come_in_order() {
        for threads in [1, 2, 7] {
            let mut seen = vec![];
            let work = |i: u64, v: u64| {
                std::thread::sleep(std::time::Duration::from_micros(i * 7919 % 500));
                Ok::<_, ()>(v + 1)
            };
            ordered(
                threads,
                100,
                |i| Ok(i * i),
                work,
                |i, v| {
                    seen.push((i, v));
                    Ok(())
                },
            )
            .unwrap();
            assert_eq!(seen, (0..100).map(|i| (i, i * i + 1)).collect::<Vec<_>>());
        }
    }

    /// While one result is consumed, the other threads go on until the window is
    /// full: with the work held up by the writing, this would not end.
    #[test]
    fn a_slow_write_does_not_stop_the_work() {
        const THREADS: usize = 4;
        let done = AtomicUsize::new(0);
        let work = |_, ()| {
            done.fetch_add(1, Ordering::SeqCst);
            Ok::<_, ()>(())
        };
        let consume = |index, ()| {
            let start = Instant::now();
            while index == 0 && done.load(Ordering::SeqCst) < 2 * THREADS {
                assert!(start.elapsed() < Duration::from_secs(60), "held up");
                thread::yield_now();
            }
            Ok(())
        };
        ordered(THREADS, 100, |_| Ok(()), work, consume).unwrap();
        assert_eq!(done.into_inner(), 100);
    }

    /// A failed write is the last one.
    #[test]
    fn no_write_starts_after_a_failed_write() {
        for _ in 0..500 {
            let mut written = vec![];
            let consume = |i, ()| {
                written.push(i);
                if i == 11 {
                    Err("write")
                } else {
                    Ok(())
                }
            };
            let result = ordered(4, 100, |_| Ok(()), |_, ()| Ok(()), consume);
            assert_eq!(result, Err("write"));
            assert_eq!(written, (0..12).collect::<Vec<_>>());
        }
    }

    #[test]
    #[should_panic]
    fn a_panic_while_writing_does_not_hang() {
        let consume = |i, ()| {
            if i == 5 {
                panic!("on purpose")
            }
            Ok::<_, ()>(())
        };
        let _ = ordered(3, 1000, |_| Ok(()), |_, ()| Ok(()), consume);
    }

    #[test]
    fn an_error_stops_everything() {
        let work = |i: u64, _| if i == 20 { Err("work") } else { Ok(()) };
        let mut consumed = 0;
        let result = ordered(
            4,
            1_000_000,
            |_| Ok(()),
            work,
            |_, _| {
                consumed += 1;
                Ok(())
            },
        );
        assert_eq!(result, Err("work"));
        assert!(consumed <= 20);
    }

    #[test]
    fn no_read_starts_after_a_failed_read() {
        for _ in 0..500 {
            let failed = AtomicBool::new(false);
            let late = AtomicUsize::new(0);
            let produce = |i: u64| {
                if failed.load(Ordering::SeqCst) {
                    late.fetch_add(1, Ordering::SeqCst);
                }
                if i == 11 {
                    failed.store(true, Ordering::SeqCst);
                    return Err("read");
                }
                Ok(())
            };
            let result = ordered(4, 100, produce, |_, _| Ok(()), |_, _| Ok(()));
            assert_eq!(result, Err("read"));
            assert_eq!(late.into_inner(), 0);
        }
    }

    #[test]
    fn workers_are_no_more_than_the_work() {
        for (count, most) in [(0, 0), (1, 1), (3, 3), (u64::MAX, MAX_THREADS)] {
            let mut started = 0;
            let builder = |_| {
                started += 1;
                Ok(thread::Builder::new())
            };
            let produce = |i: u64| if i < 5 { Ok(()) } else { Err("enough") };
            let result = ordered_on(
                builder,
                usize::MAX,
                count,
                produce,
                |_, _| Ok(()),
                |_, _| Ok(()),
            );
            assert_eq!(result.is_ok(), count <= 5);
            assert_eq!(started, most);
        }
    }

    #[test]
    fn a_thread_that_does_not_start_is_an_error() {
        for first_refused in [0, 2] {
            let builder = |i: usize| {
                if i < first_refused {
                    Ok(thread::Builder::new())
                } else {
                    Err(io::Error::other("refused"))
                }
            };
            let result = ordered_on(builder, 4, 100, |_| Ok(()), |_, _| Ok(()), |_, _| Ok(()));
            assert_eq!(result, Err("spawn"));
        }
    }

    #[test]
    #[should_panic]
    fn a_panic_does_not_hang() {
        let work = |i: u64, _| {
            if i == 5 {
                panic!("on purpose")
            } else {
                Ok::<_, ()>(())
            }
        };
        let _ = ordered(3, 1000, |_| Ok(()), work, |_, _| Ok(()));
    }
}
