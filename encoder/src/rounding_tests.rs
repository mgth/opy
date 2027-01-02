// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright 2026 The OPY format authors

use super::*;
use crate::motion::{Gain, Values};
use crate::programme::{Element, Group, Presentation, Role, SourceStream};
use crate::source::MemorySource;

const RATE: u32 = 48_000;

/// Noise whose largest sample is `peak`, with every low bit in use.
fn noise(seed: u32, length: usize, peak: i32) -> Vec<i32> {
    let mut state = seed;
    (0..length)
        .map(|_| {
            state = state.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
            (state >> 8) as i32 % (peak + 1) - peak / 2
        })
        .collect()
}

fn channels(labels: &[&str]) -> Programme {
    let elements = labels.iter().map(|name| {
        let label = Label::from_name(name).unwrap();
        Element::from(Kind::Channel(label))
    });
    let mut programme = Programme::new(Grid::UNUSED, elements.collect());
    let mut source = SourceStream::new("some format".into(), false, 0..labels.len());
    source.rounded = true;
    programme.sources.push(source);
    programme
}

fn plays(elements: &[u8]) -> Presentation {
    Presentation {
        name: format!("{elements:?}"),
        language: String::new(),
        elements: elements.into(),
        measurements: vec![],
        level: 0,
        gains: vec![],
    }
}

fn rounding(programme: &Programme) -> Rounding {
    let kept: Vec<usize> = (0..programme.elements.len()).collect();
    Rounding::new(RATE, programme, None, &kept).unwrap()
}

fn read(samples: &[Vec<i32>], programme: &Programme, cuts: &[usize]) -> Vec<Vec<i32>> {
    let mut source = MemorySource {
        sample_rate: RATE,
        samples: samples.to_vec(),
    };
    let mut rounded = Rounded::new(&mut source, rounding(programme)).unwrap();
    let mut whole = vec![vec![]; samples.len()];
    for cut in cuts.windows(2) {
        let part = rounded.read(cut[0] as u64, cut[1] - cut[0]).unwrap();
        for (whole, part) in whole.iter_mut().zip(part) {
            whole.extend(part);
        }
    }
    whole
}

/// Low bits at zero in a whole signal.
fn step(samples: &[i32]) -> u32 {
    samples.iter().fold(0, |all, s| all | s).trailing_zeros()
}

#[test]
fn rounds_to_the_nearest_within_24_bits() {
    let highest = (1 << 23) - 1;
    for step in 4..=9 {
        let size = 1 << step;
        for sample in [
            0,
            1,
            size / 2 - 1,
            size / 2,
            -size / 2,
            -size / 2 - 1,
            12_345,
            -12_345,
        ] {
            let rounded = round(sample, step);
            assert_eq!(rounded % size, 0);
            assert!((rounded - sample).abs() <= size / 2, "{sample} {step}");
        }
        assert_eq!(round(highest, step), highest + 1 - size);
        assert_eq!(round(-highest - 1, step), -highest - 1);
    }
}

#[test]
fn a_louder_mix_keeps_fewer_bits() {
    let programme = channels(&["L", "R"]);
    let kept = |peak: i32| {
        let samples = [noise(1, 9600, peak), noise(2, 9600, peak)];
        step(&read(&samples, &programme, &[0, 9600])[0])
    };
    let steps = [100, 1 << 14, 1 << 18, 1 << 21, (1 << 23) - 1].map(kept);
    assert!(steps.is_sorted(), "{steps:?}");
    assert_eq!((steps[0], steps[4]), (4, 9));
}

#[test]
fn the_cuts_between_reads_change_nothing() {
    let programme = channels(&["L", "R", "LFE"]);
    let length = 10_007;
    let samples = [
        (0..length)
            .map(|t| noise(3, length, 1 << 22)[t] >> (t / 900))
            .collect(),
        noise(4, length, 1 << 12),
        noise(5, length, 1 << 20),
    ];
    let whole = read(&samples, &programme, &[0, length]);
    assert_ne!(whole, samples);
    let cuts = [0, 1, 479, 480, 481, 1300, 4800, 9999, length];
    assert_eq!(read(&samples, &programme, &cuts), whole);
    // Read again from the start, as the choice of the groups does.
    let mut source = MemorySource {
        sample_rate: RATE,
        samples: samples.to_vec(),
    };
    let mut rounded = Rounded::new(&mut source, rounding(&programme)).unwrap();
    for start in [9000, 0, 5000, 4900] {
        let part = rounded.read(start as u64, 700).unwrap();
        assert_eq!(part[0], whole[0][start..start + 700]);
    }
}

#[test]
fn silence_and_samples_already_coarse_stay() {
    let programme = channels(&["L", "R"]);
    let coarse: Vec<i32> = noise(6, 4800, 1 << 13).iter().map(|s| s << 9).collect();
    let samples = [vec![0; 4800], coarse];
    assert_eq!(read(&samples, &programme, &[0, 4800]), samples);
}

#[test]
fn another_language_hides_nothing() {
    // A quiet common part, and one loud voice and one faint one.
    let samples = [
        noise(1, 4800, 1 << 12),
        noise(2, 4800, 1 << 22),
        noise(3, 4800, 1 << 12),
    ];
    let mut programme = channels(&["L", "C", "C"]);
    let together = step(&read(&samples, &programme, &[0, 4800])[0]);
    programme.presentations = vec![plays(&[0, 1]), plays(&[0, 2])];
    let apart = read(&samples, &programme, &[0, 4800]);
    let alone = read(
        &[samples[0].clone(), samples[2].clone()],
        &channels(&["L", "C"]),
        &[0, 4800],
    );
    assert_eq!(step(&apart[0]), step(&alone[0]));
    assert!(step(&apart[0]) < together);
    // The loud voice itself always plays with its own level.
    assert!(step(&apart[1]) > step(&apart[2]));
}

#[test]
fn what_a_listener_may_change_is_counted() {
    let samples = [noise(1, 4800, 1 << 14), noise(2, 4800, 1 << 20)];
    let mut programme = channels(&["L", "C"]);
    let fixed = read(&samples, &programme, &[0, 4800]);
    programme.groups.push(Group {
        role: Role::Unstated,
        language: String::new(),
        name: String::new(),
        gain_range: [-80, 48],
        elements: vec![1],
    });
    let free = read(&samples, &programme, &[0, 4800]);
    // The voice may be turned down by 20 dB, and its noise up by 12 dB.
    assert!(step(&free[0]) < step(&fixed[0]));
    assert!(step(&free[1]) + 2 <= step(&fixed[1]));
}

/// Two languages encoded apart still share what is not a voice.
#[test]
fn voices_change_nothing_for_the_rest() {
    let rest = [noise(1, 4800, 1 << 14), noise(2, 4800, 1 << 20)];
    let with = |voice: Vec<i32>, role: Role| {
        let mut programme = channels(&["L", "LFE", "C"]);
        programme.groups.push(Group {
            role,
            language: String::new(),
            name: String::new(),
            gain_range: [0, 0],
            elements: vec![2],
        });
        read(&[&rest[..], &[voice]].concat(), &programme, &[0, 4800])
    };
    let (loud, quiet) = (noise(3, 4800, 1 << 22), noise(4, 4800, 1 << 10));
    let roles = [Role::Dialogue, Role::AudioDescription, Role::Commentary];
    for role in roles {
        let (one, other) = (with(loud.clone(), role), with(quiet.clone(), role));
        assert!(one[..2] == other[..2], "{role:?}");
        assert!(one[..2] == read(&rest, &channels(&["L", "LFE"]), &[0, 4800])[..]);
        // The rest does hide a voice.
        let alone = read(std::slice::from_ref(&quiet), &channels(&["C"]), &[0, 4800]);
        assert!(step(&other[2]) > step(&alone[0]), "{role:?}");
    }
    for role in [Role::Unstated, Role::MusicAndEffects] {
        let (one, other) = (with(loud.clone(), role), with(quiet.clone(), role));
        assert!(step(&one[0]) > step(&other[0]), "{role:?}");
    }
}

#[test]
fn deep_bass_counts_for_little() {
    let programme = channels(&["L"]);
    let tone = |frequency: f64| -> Vec<Vec<i32>> {
        let sample = |t: usize| (TAU * frequency * t as f64 / 48_000.).sin() * 4e6;
        vec![(0..9600).map(|t| sample(t) as i32).collect()]
    };
    let kept = |frequency| step(&read(&tone(frequency), &programme, &[0, 9600])[0][960..8640]);
    assert_eq!(kept(1000.), 9);
    assert!(kept(40.) < 7, "{}", kept(40.));
}

#[test]
fn every_sample_rate_has_whole_pieces_in_a_frame() {
    for (rate, frame) in [
        (8_000, 160),
        (44_100, 480),
        (48_000, 480),
        (96_000, 960),
        (192_000, 1920),
    ] {
        let meter = Meter::new(rate);
        assert_eq!(meter.frame, frame, "{rate}");
        // The energy of a tone is that of its samples, whatever the rate.
        let tone = |t: usize| (TAU * 1000. * t as f64 / f64::from(rate)).sin() * 1e6;
        let samples: Vec<i32> = (0..3 * frame).map(|t| tone(t) as i32).collect();
        let energy = meter.energy(&samples, frame as i64);
        assert!((energy / 5e11 - 1.).abs() < 0.02, "{rate}: {energy}");
    }
}

fn gain(at: u64, ramp: u32, gain: Gain) -> Event {
    let values = Values {
        gain: Some(gain),
        ..Values::default()
    };
    Event { at, ramp, values }
}

#[test]
fn gains_are_followed_in_any_order() {
    let grid = Grid::UNUSED;
    let events = vec![
        gain(100, 0, Gain::Level(-20)),
        gain(500, 100, Gain::Level(0)),
        gain(900, 0, Gain::Silence),
        gain(1000, 0, Gain::Level(6)),
    ];
    let factors = factors(&grid, &events, 1500);
    let mut gains = Gains::new(&grid, events);
    let ranges = [
        (0, 480),
        (480, 960),
        (480, 960),
        (960, 1440),
        (960, 1440),
        (0, 100),
        (100, 101),
        (550, 560),
        (899, 901),
        (900, 1000),
        (1000, 1500),
        (99, 1001),
    ];
    for (from, to) in ranges {
        let here = &factors[from as usize..to as usize];
        let low = here.iter().copied().fold(f64::INFINITY, f64::min);
        let high = here.iter().copied().fold(0., f64::max);
        let [found_low, found_high] = gains.range(&grid, from, to);
        assert!(
            (found_low - low).abs() < 1e-9,
            "{from} {to}: {found_low} {low}"
        );
        assert!(
            (found_high - high).abs() < 1e-9,
            "{from} {to}: {found_high} {high}"
        );
    }
}

/// The factor of every sample, straight from the format.
fn factors(grid: &Grid, events: &[Event], length: u64) -> Vec<f64> {
    let mut state = State::new(grid);
    let mut left = events.iter().peekable();
    let at = |at| {
        while let Some(event) = left.next_if(|e| e.at <= at) {
            state.apply(grid, event);
        }
        state.amplitude(grid, at)
    };
    (0..length).map(at).collect()
}

/// A fade from silence that a lower level interrupts first rises, then falls.
#[test]
fn an_interrupted_fade_is_bounded() {
    let grid = Grid::UNUSED;
    for (start, ramp, level) in [(1, 400, -60), (32, 256, -40), (32, 448, -20)] {
        let events = vec![
            gain(0, 0, Gain::Silence),
            gain(0, 1536, Gain::Level(0)),
            gain(start, ramp, Gain::Level(level)),
        ];
        let factors = factors(&grid, &events, 480);
        let high = factors.iter().copied().fold(0., f64::max);
        assert!(high > 1.5 * factors[0].max(factors[start as usize]).max(factors[479]));
        let [low, bound] = Gains::new(&grid, events).range(&grid, 0, 480);
        assert_eq!(low, 0.);
        assert!(bound >= high, "{bound} {high}");
    }
}

/// Whatever is stated, and however close.
#[test]
fn bounds_hold_for_random_events() {
    let grid = Grid::UNUSED;
    let mut state = 7u32;
    let mut random = |below: u32| {
        state = state.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
        (state >> 8) % below
    };
    for _ in 0..300 {
        let mut at = 0;
        let events: Vec<Event> = (0..12)
            .map(|_| {
                at += u64::from(random(3) * random(100));
                let to = match random(4) {
                    0 => Gain::Silence,
                    _ => Gain::Level(random(60) as i32 - 40),
                };
                gain(at, random(3) * random(300), to)
            })
            .collect();
        let factors = factors(&grid, &events, 1500);
        let mut gains = Gains::new(&grid, events);
        for _ in 0..20 {
            let from = random(1400) as usize;
            let to = from + 1 + random(100) as usize;
            let here = &factors[from..to];
            let low = here.iter().copied().fold(f64::INFINITY, f64::min);
            let high = here.iter().copied().fold(0., f64::max);
            let [found_low, found_high] = gains.range(&grid, from as u64, to as u64);
            assert!((found_low - low).abs() <= 1e-9 * low, "{found_low} {low}");
            assert!(found_high >= high * (1. - 1e-9), "{found_high} {high}");
        }
    }
}

#[test]
fn only_the_last_statement_for_a_sample_counts() {
    let grid = Grid::UNUSED;
    for first in [Gain::Silence, Gain::Level(40)] {
        let events = vec![gain(100, 0, first), gain(100, 0, Gain::Level(0))];
        assert_eq!(Gains::new(&grid, events).range(&grid, 0, 480), [1., 1.]);
    }
}

#[test]
fn metadata_gains_move_the_noise_and_what_hides_it() {
    let programme = channels(&["L", "R"]);
    let mut rounding = rounding(&programme);
    let loud = 1e11;
    let steps = |rounding: &mut Rounding| rounding.steps(0, &[loud, loud]);
    let fixed = steps(&mut rounding);
    assert_eq!(fixed[0], fixed[1]);
    rounding.elements[1].gains = Gains::new(&Grid::UNUSED, vec![gain(0, 0, Gain::Silence)]);
    let silent = steps(&mut rounding);
    assert!(silent[0] <= fixed[0]);
    assert_eq!(silent[1], LEAST as u32); // nothing is known of how it will be heard
    rounding.elements[1].gains = Gains::new(&Grid::UNUSED, vec![gain(0, 0, Gain::Level(18))]);
    // Its noise is played 18 dB louder, 3 bits, and it hides its own better.
    let raised = steps(&mut rounding);
    assert!(
        raised[1] < fixed[1] && raised[1] + 3 >= fixed[1],
        "{raised:?}"
    );
}

#[test]
fn a_rounding_made_for_something_else_is_refused() {
    let mut source = MemorySource {
        sample_rate: RATE,
        samples: vec![vec![0; 480]],
    };
    let two = rounding(&channels(&["L", "R"]));
    assert!(Rounded::new(&mut source, two).is_err());
    let mut programme = channels(&["L", "R"]);
    assert!(Rounding::new(RATE, &programme, None, &[0]).is_err());
    // One element whose rounding nothing would state.
    programme.sources[0].elements.pop();
    assert!(Rounding::new(RATE, &programme, None, &[0, 1]).is_err());
    programme
        .sources
        .push(SourceStream::new("other".into(), false, 1..2));
    assert!(Rounding::new(RATE, &programme, None, &[0, 1]).is_err());
    programme.sources[1].rounded = true;
    assert!(Rounding::new(RATE, &programme, None, &[0, 1]).is_ok());
}
