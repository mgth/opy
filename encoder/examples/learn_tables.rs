// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright 2026 The OPY format authors

//! Learns `tables/v1.txt` from sounds: one folder of WAV files for each source,
//! one file for each element.
//!
//! cargo run --release --example learn_tables -- OUTPUT ROUNDS FOLDER...
//!
//! Each round gives every piece of 160 samples the law that suits it best with
//! the tables found so far, then counts the symbols again.

use std::sync::atomic::{AtomicUsize, Ordering::Relaxed};

use opy_encoder::analysis::{
    phase::step_phase,
    prediction::{self, Fits, Limits, Start},
};
use opy_encoder::cross::References;
use opy_encoder::element::{self, Layout};
use opy_encoder::residual::{Law, SCALES, SHAPES};
use opy_encoder::source::Source;
use opy_encoder::steps::Steps;
use opy_encoder::tables::{SYMBOLS, TABLES};
use opy_encoder::wav::WavSource;

const THREADS: usize = 8;

fn parallel<T: Send>(count: usize, work: impl Fn(usize) -> T + Sync) -> Vec<T> {
    let next = AtomicUsize::new(0);
    let mut results: Vec<(usize, T)> = std::thread::scope(|scope| {
        let worker = || {
            let mut mine = vec![];
            loop {
                let i = next.fetch_add(1, Relaxed);
                if i >= count {
                    return mine;
                }
                mine.push((i, work(i)));
            }
        };
        let workers: Vec<_> = (0..THREADS).map(|_| scope.spawn(worker)).collect();
        workers
            .into_iter()
            .flat_map(|w| w.join().expect("no panic"))
            .collect()
    });
    results.sort_by_key(|r| r.0);
    results.into_iter().map(|r| r.1).collect()
}

/// The pieces of one element in one unit.
type Pieces = Vec<Vec<i32>>;

fn read(folder: &str) -> Vec<Pieces> {
    let mut files: Vec<_> = std::fs::read_dir(folder)
        .expect("a folder")
        .map(|f| f.expect("a file").path())
        .filter(|f| f.extension().is_some_and(|e| e == "wav"))
        .collect();
    files.sort();
    let mut source = WavSource::open(&files).expect("WAV files");
    let (unit, block) = (
        source.sample_rate() as usize / 2,
        source.sample_rate() as usize / 10,
    );
    let limits = Limits {
        order: 24,
        references: 4,
    };
    let mut out = vec![];
    for u in 0..source.total() / unit as u64 {
        let samples = source.read(u * unit as u64, unit).expect("samples");
        let phase = step_phase(&samples, &[]);
        for (e, own) in samples.iter().enumerate() {
            let steps = Steps::measure(own, phase);
            if steps.is_silent() {
                continue;
            }
            let fits = Fits::new(own, &steps, block, limits.order);
            // Up to four elements before this one: close to what a group gives.
            let references =
                References::new(samples[e.saturating_sub(4)..e].iter().map(Vec::as_slice));
            let layout = Layout {
                phase,
                block_size: block,
                filters: &[],
            };
            let (values, _) =
                element::differences(own, &steps, &references, layout, |b, previous| {
                    prediction::choose(
                        own,
                        &references,
                        b.clone(),
                        &steps,
                        limits,
                        Start {
                            own: &fits.0[b.start / block],
                            cross: None,
                        },
                        previous,
                    )
                });
            out.push(
                steps
                    .active(own.len())
                    .map(|(p, _)| values[p].to_vec())
                    .collect(),
            );
        }
    }
    out
}

#[derive(Clone)]
struct Counts {
    symbols: Vec<[f64; SYMBOLS]>,
    scale: [[f64; 2]; 26],
    shape: [[f64; 2]; 6],
    bits: f64,
    samples: f64,
}

impl Counts {
    fn new() -> Self {
        Counts {
            symbols: vec![[0.; SYMBOLS]; TABLES],
            scale: [[0.; 2]; 26],
            shape: [[0.; 2]; 6],
            bits: 0.,
            samples: 0.,
        }
    }
    fn add(&mut self, other: &Counts) {
        let pairs = |a: &mut [[f64; 2]], b: &[[f64; 2]]| {
            a.iter_mut().zip(b).for_each(|(a, b)| {
                a[0] += b[0];
                a[1] += b[1]
            })
        };
        for (a, b) in self.symbols.iter_mut().zip(&other.symbols) {
            a.iter_mut().zip(b).for_each(|(a, b)| *a += b);
        }
        pairs(&mut self.scale, &other.scale);
        pairs(&mut self.shape, &other.shape);
        self.bits += other.bits;
        self.samples += other.samples;
    }
}

/// Bits of each symbol, 0 in `frequency` where only the escape writes it.
struct Lengths {
    symbols: Vec<[f64; SYMBOLS]>,
    frequency: Vec<[u32; SYMBOLS]>,
    scale: [f64; 26],
    shape: [f64; 6],
}

fn one(count: &[f64; 2]) -> f64 {
    ((count[1] + 1.) / (count[0] + count[1] + 2.)).clamp(0.002, 0.998)
}

/// Frequencies that add up to 4096. A symbol that would take less than half a
/// slot is left to the escape.
fn frequencies(count: &[f64; SYMBOLS]) -> [u32; SYMBOLS] {
    const TOTAL: u32 = 4096;
    let sum: f64 = count.iter().sum::<f64>().max(1e-9);
    let mut kept = *count;
    for s in 0..SYMBOLS - 1 {
        if kept[s] * f64::from(TOTAL) < 0.5 * sum {
            kept[SYMBOLS - 1] += kept[s];
            kept[s] = 0.;
        }
    }
    let mut out = kept.map(|c| {
        if c > 0. {
            ((c / sum * f64::from(TOTAL)).round() as u32).max(1)
        } else {
            0
        }
    });
    out[SYMBOLS - 1] = out[SYMBOLS - 1].max(1);
    // Give or take one slot where it costs the least.
    loop {
        let have: u32 = out.iter().sum();
        if have == TOTAL {
            return out;
        }
        let more = have < TOTAL;
        let cost = |s: usize| {
            let (c, f) = (kept[s], f64::from(out[s]));
            if more {
                c * (f / (f + 1.)).log2()
            } else {
                c * (f / (f - 1.)).log2()
            }
        };
        let s = (0..SYMBOLS)
            .filter(|&s| out[s] > u32::from(!more))
            .min_by(|&a, &b| cost(a).total_cmp(&cost(b)));
        let s = s.expect("a symbol");
        if more {
            out[s] += 1
        } else {
            out[s] -= 1
        }
    }
}

fn lengths(counts: &Counts) -> Lengths {
    // A law that no sound has shown takes the table of the nearest one that some
    // did: another shape of the same scale, or else a scale next to it.
    let seen = |t: usize| counts.symbols[t].iter().sum::<f64>() >= 10_000.;
    let nearest = |t: usize| {
        let distance = |o: usize| {
            (o / SHAPES).abs_diff(t / SHAPES) * SHAPES + (o % SHAPES).abs_diff(t % SHAPES)
        };
        (0..TABLES)
            .filter(|&o| seen(o))
            .min_by_key(|&o| distance(o))
            .unwrap_or(t)
    };
    let frequency: Vec<_> = (0..TABLES)
        .map(|t| frequencies(&counts.symbols[nearest(t)]))
        .collect();
    Lengths {
        symbols: frequency
            .iter()
            .map(|f| {
                f.map(|f| {
                    if f > 0 {
                        12. - f64::from(f).log2()
                    } else {
                        f64::INFINITY
                    }
                })
            })
            .collect(),
        frequency,
        scale: std::array::from_fn(|i| one(&counts.scale[i])),
        shape: std::array::from_fn(|i| one(&counts.shape[i])),
    }
}

/// The decisions that a law takes, after the one before.
fn law_decisions(law: Law, before: Law, mut decide: impl FnMut(bool, usize, bool)) -> f64 {
    let change = i32::from(law.scale) - i32::from(before.scale);
    let exponent = (change.unsigned_abs() + 1).ilog2() as usize;
    for i in 0..=exponent {
        decide(true, i, i < exponent);
    }
    if change != 0 {
        decide(true, 25, change < 0);
    }
    let first = 2 * usize::from(before.shape);
    decide(false, first, law.shape > 0);
    if law.shape > 0 {
        decide(false, first + 1, law.shape > 1);
    }
    exponent as f64
}

fn symbols(histogram: &[(i32, f64)], law: Law, mut count: impl FnMut(usize, f64)) -> f64 {
    let scale = i32::from(law.scale);
    let low = ((scale - 10) >> 2).max(0) as u32;
    let mut plain = 0.;
    for &(value, times) in histogram {
        let top = if scale >= 10 {
            plain += times * (f64::from(low) + f64::from(u8::from(value != 0)));
            value.unsigned_abs() >> low
        } else {
            2 * value.unsigned_abs() - u32::from(value > 0)
        };
        let symbol = (top as usize).min(SYMBOLS - 1);
        count(symbol, times);
        if symbol == SYMBOLS - 1 {
            plain += times * f64::from(5 + 32 - top.leading_zeros());
        }
    }
    plain
}

fn round(elements: &[Vec<Pieces>], with: Option<&Lengths>) -> Counts {
    let parts = parallel(elements.len(), |i| {
        let mut counts = Counts::new();
        for pieces in &elements[i] {
            let mut before = Law {
                scale: 30,
                shape: 0,
            };
            for piece in pieces {
                let mut sorted = piece.clone();
                sorted.sort_unstable();
                let mut histogram: Vec<(i32, f64)> = vec![];
                for v in sorted {
                    match histogram.last_mut() {
                        Some(last) if last.0 == v => last.1 += 1.,
                        _ => histogram.push((v, 1.)),
                    }
                }
                let n = piece.len() as f64;
                let mean = piece
                    .iter()
                    .map(|v| f64::from(v.unsigned_abs()))
                    .sum::<f64>()
                    / n;
                let square = piece.iter().map(|v| f64::from(*v).powi(2)).sum::<f64>() / n;
                let guess = (8. + 4. * mean.max(1. / 64.).log2()).floor() as i32;
                let guess = guess.clamp(0, SCALES - 1);
                let mut best = (f64::MAX, Law::default());
                match with {
                    None => {
                        let ratio = square.sqrt() / mean.max(0.1);
                        let shape = u8::from(ratio > 1.27) + u8::from(ratio > 1.42);
                        best.1 = Law {
                            scale: guess as u8,
                            shape,
                        };
                    }
                    Some(tables) => {
                        for scale in (guess - 3).max(0)..=(guess + 3).min(SCALES - 1) {
                            for shape in 0..SHAPES as u8 {
                                let law = Law {
                                    scale: scale as u8,
                                    shape,
                                };
                                let lengths = &tables.symbols[law.table()];
                                let mut bits = 0.;
                                let mut lost = 0.;
                                bits += symbols(&histogram, law, |s, t| {
                                    if lengths[s].is_finite() {
                                        bits_add(&mut lost, t * lengths[s])
                                    } else {
                                        bits_add(
                                            &mut lost,
                                            t * (lengths[SYMBOLS - 1]
                                                + 5.
                                                + f64::from((s as u32 + 1).ilog2() + 1)),
                                        )
                                    }
                                });
                                let mut side = 0.;
                                side += law_decisions(law, before, |is_scale, i, b| {
                                    let p = if is_scale {
                                        tables.scale[i]
                                    } else {
                                        tables.shape[i]
                                    };
                                    bits_add(&mut lost, -(if b { p } else { 1. - p }).log2());
                                });
                                let cost = bits + lost + side;
                                if cost < best.0 {
                                    best = (cost, law);
                                }
                            }
                        }
                    }
                }
                let law = best.1;
                counts.bits += best.0;
                counts.samples += n;
                let table = &mut counts.symbols[law.table()];
                symbols(&histogram, law, |s, t| table[s] += t);
                law_decisions(law, before, |is_scale, i, b| {
                    let c = if is_scale {
                        &mut counts.scale[i]
                    } else {
                        &mut counts.shape[i]
                    };
                    c[usize::from(b)] += 1.;
                });
                before = law;
            }
        }
        counts
    });
    let mut counts = Counts::new();
    parts.iter().for_each(|p| counts.add(p));
    counts
}

fn bits_add(sum: &mut f64, bits: f64) {
    *sum += bits;
}

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let [output, rounds, folders @ ..] = &args[..] else {
        panic!("usage: learn_tables OUTPUT ROUNDS FOLDER...");
    };
    let elements = parallel(folders.len(), |i| read(&folders[i]));
    let mut tables = lengths(&round(&elements, None));
    for r in 0..rounds.parse().expect("a number") {
        let counts = round(&elements, Some(&tables));
        println!(
            "round {r}: {:.5} bits per sample, {:.0} samples",
            counts.bits / counts.samples,
            counts.samples
        );
        tables = lengths(&counts);
    }
    let list = |values: Vec<u32>| values.iter().map(|v| format!(" {v}")).collect::<String>();
    let start = |p: &[f64]| list(p.iter().map(|p| (p * 65536.) as u32).collect());
    let text = format!(
        "residual{}\nscale{}\nshape{}\n",
        list(tables.frequency.iter().flatten().copied().collect()),
        start(&tables.scale),
        start(&tables.shape)
    );
    std::fs::write(output, text).expect("written");
}
