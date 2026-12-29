// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright 2026 The OPY format authors

//! Bursts of IEC 61937, as a link hands them over.

use super::format::writer::*;
use super::format::*;
use super::{new_bridge, samples_of};
use bridge_api::{FormatBridgeBox, RInputTransport, RPushResult};
use opy_carrier::{
    Carrier, Deframer, Event, File, Header, Limits, Receiver, Sender, Settings, Summary, DATA_TYPE,
};
use std::io::Cursor;
use std::ops::Range;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Once;

pub const USUAL: Carrier = Carrier { rate: 48_000, channels: 8 };
/// Samples of a slot of the usual carrier, at 48 kHz.
pub const SLOT: usize = 960;

/// The payloads of an epoch, one for each slot.
pub fn epoch(file: &[u8], settings: Settings) -> (Vec<Vec<u8>>, Summary) {
    let mut file = File::open(Cursor::new(file)).unwrap();
    let mut sender = Sender::new(&mut file, settings).unwrap();
    let mut bytes = Vec::new();
    while sender.next_slot(&mut bytes).unwrap() {}
    (payloads(&bytes), sender.summary())
}

pub fn payloads(carrier: &[u8]) -> Vec<Vec<u8>> {
    let mut deframer = Deframer::new();
    deframer.push(carrier);
    std::iter::from_fn(|| deframer.next_burst()).map(|burst| burst.payload).collect()
}

/// What a link makes of a burst.
#[derive(Clone)]
pub enum Came {
    Whole(Vec<u8>),
    Damaged(Vec<u8>),
    /// The host sees no burst, and fills its time.
    Not,
}

pub fn all_whole(payloads: &[Vec<u8>]) -> Vec<Came> {
    payloads.iter().cloned().map(Came::Whole).collect()
}

pub fn burst(bridge: &mut FormatBridgeBox, payload: &[u8]) -> RPushResult {
    bridge.push_packet(payload.into(), RInputTransport::Iec61937, DATA_TYPE)
}

/// What the bridge gives for each burst, on the usual carrier. From the first
/// sound on, each slot has its samples.
pub fn play_bursts(bridge: &mut FormatBridgeBox, bursts: &[Came]) -> Vec<RPushResult> {
    let mut results: Vec<RPushResult> = Vec::new();
    for came in bursts {
        let result = match came {
            Came::Whole(payload) => burst(bridge, payload),
            Came::Damaged(payload) => {
                let mut payload = payload.clone();
                payload[20] ^= 1;
                burst(bridge, &payload)
            }
            Came::Not => RPushResult {
                frames: Default::default(),
                error_message: Default::default(),
                did_reset: false,
            },
        };
        assert!(!result.did_reset);
        let samples: usize = result.frames.iter().map(|frame| frame.sample_count as usize).sum();
        let begun = results.iter().any(|result| !result.frames.is_empty()) || samples > 0;
        let expected = if begun && !matches!(came, Came::Not) { SLOT } else { 0 };
        assert_eq!(samples, expected, "slot {}", results.len());
        results.push(result);
    }
    results
}

pub fn first_sound(summary: &Summary) -> usize {
    // After 100 ms of bursts without data.
    4800 + summary.delay as usize
}

/// Which samples of the file arrive, by the receiver of the carrier alone.
pub fn arrived(bursts: &[Came]) -> Vec<Range<usize>> {
    let (mut receiver, mut events) = (Receiver::new(Limits::default()), Vec::new());
    for came in bursts {
        if let Came::Whole(payload) = came {
            receiver.push(payload, &mut events);
        }
    }
    let units = events.iter().filter_map(|event| match event {
        Event::Unit(unit) => Some(unit.start as usize..unit.start as usize + unit.count),
        _ => None,
    });
    units.collect()
}

pub fn count_panics() -> impl Fn() -> usize {
    static PANICS: AtomicUsize = AtomicUsize::new(0);
    static HOOK: Once = Once::new();
    HOOK.call_once(|| {
        let before = std::panic::take_hook();
        std::panic::set_hook(Box::new(move |info| {
            PANICS.fetch_add(1, Ordering::Relaxed);
            before(info);
        }));
    });
    || PANICS.load(Ordering::Relaxed)
}

/// Bursts with right checks that say anything, in any order: no panic, and each
/// slot keeps its length.
pub fn play_hostile(sources: &[Vec<Vec<u8>>], random: &mut Random) {
    let panics = count_panics();
    let before = panics();
    for round in 0..300 {
        let mut bridge = new_bridge(round % 2 == 0);
        let mut n = 0;
        for _ in 0..80 {
            let source = &sources[random.below(sources.len() as u64) as usize];
            n = if random.below(4) == 0 {
                random.below(source.len() as u64) as usize
            } else {
                n + 1
            };
            let mut payload = source[n % source.len()].clone();
            payload.truncate(payload.len() - 2);
            let extreme = [0, 1, 0x7FFF_FFFF, 0x8000_0000, 0xFFFF_FFFF, 960, 200_000];
            match random.below(12) {
                0 => payload[24..28].copy_from_slice(&(random.pick(&extreme) as u32).to_le_bytes()),
                1 => payload[20..24].copy_from_slice(&(random.pick(&extreme) as u32).to_le_bytes()),
                2 => payload[28..32].copy_from_slice(&(random.pick(&extreme) as u32).to_le_bytes()),
                3 => payload[8..12].copy_from_slice(&44_100u32.to_le_bytes()),
                4 => payload[5] = random.below(16) as u8,
                5 => payload[6..8].copy_from_slice(&4800u16.to_le_bytes()),
                _ => {}
            }
            let check = opy_decoder::crc16(&payload);
            payload.extend(check.to_le_bytes());
            let result = burst(&mut bridge, &payload);
            assert!(!result.did_reset, "round {round}");
            let samples: u32 = result.frames.iter().map(|frame| frame.sample_count).sum();
            if let (Some((header, _)), true) = (Header::parse(&payload), samples > 0) {
                let count = u32::from(header.period) * 480 / (header.carrier.rate / 100);
                assert!(samples.abs_diff(count) <= 2, "round {round}: {samples}, {count}");
            }
        }
    }
    assert_eq!(panics(), before);
}

/// The samples by time, from the start of the first slot. What the bridge does
/// not give is silent.
pub fn heard(results: &[RPushResult], channels: usize) -> Samples {
    let mut out = vec![Vec::new(); channels];
    for result in results {
        match result.frames.is_empty() {
            true => out.iter_mut().for_each(|out| out.resize(out.len() + SLOT, 0)),
            false => {
                let samples = samples_of(&result.frames);
                out.iter_mut().zip(samples).for_each(|(out, samples)| out.extend(samples));
            }
        }
    }
    out
}

/// Silence of `total` samples but for `sound`, which starts at sample `at` and
/// may be cut.
pub fn placed(sound: &Samples, at: usize, total: usize) -> Samples {
    let place = |sound: &Vec<i32>| {
        let mut out = vec![0; total];
        out.iter_mut().skip(at).zip(sound).for_each(|(out, &sound)| *out = sound);
        out
    };
    sound.iter().map(place).collect()
}

/// A vector with the sample rate `rate`, no level, and `before` between HEAD and
/// the units.
pub fn vector_at(name: &str, rate: u64, before: &[Vec<u8>]) -> Vec<u8> {
    let bytes = vector(name);
    let parts = Parts::of(&bytes);
    let mut head = uvs(&[1, u64::from(parts.head[1]), rate]);
    // 48 000 takes three bytes, and the level the last one.
    head.extend(&parts.head[5..parts.head.len() - 1]);
    head.push(0);
    let units: Vec<_> = parts.units.iter().map(UnitParts::write).collect();
    file(&head, &[before.to_vec(), units].concat())
}

/// A PROGRAMME payload for the five elements of a vector: a left channel with a
/// pose, and four of which nothing is said.
pub fn programme() -> Vec<u8> {
    let mut left = vec![0, 0, 0, 0, 1];
    put_sv(&mut left, -3000);
    put_sv(&mut left, 1000);
    let mut out = vec![0, 0, 0, 0, 1];
    out.extend(sized(&uvs(&[0, 1, 1, 1, 1, 1, 1])));
    out.extend(sized(&left));
    (0..4).for_each(|_| out.extend(sized(&[0, 0, 0, 24, 0])));
    out.extend([0, 0, 0]);
    out
}

/// A HEAD payload with other values in some fields, by number, and in the last one,
/// the level.
pub fn head_with(head: &[u8], changes: &[(usize, u64)], level: u64) -> Vec<u8> {
    let (mut fields, mut at) = (Vec::new(), 0);
    while at < head.len() {
        let (next, value) = uv_at(head, at).unwrap();
        fields.push(value);
        at = next;
    }
    changes.iter().for_each(|&(field, value)| fields[field] = value);
    *fields.last_mut().unwrap() = level;
    uvs(&fields)
}

pub const TOTAL: usize = 7;
pub const LARGEST_UNIT: usize = 8;

/// The header of a burst of the usual carrier. `first`: where the first block that
/// starts in it does, or 0xFFFF.
pub fn header(epoch: u32, sequence: u32, first: u16, flags: u8) -> Vec<u8> {
    let mut out = b"OPY0".to_vec();
    out.extend([0, flags, 0xC0, 3, 0x80, 0xBB, 0, 0, 8, 0]);
    out.extend(first.to_le_bytes());
    out.extend(epoch.to_le_bytes());
    out.extend(sequence.to_le_bytes());
    out.extend([0; 8]);
    out
}

pub fn sealed(mut payload: Vec<u8>) -> Vec<u8> {
    payload.extend(opy_decoder::crc16(&payload).to_le_bytes());
    payload
}
