// SPDX-License-Identifier: Apache-2.0
// Copyright 2026 The OPY format authors

//! What IEC61937.md promises, between a sender and a receiver.

mod common;

use common::*;
use opy_carrier::{stop, Deframer, Error, Event, File, Loss, Receiver, Sender, Settings};
use opy_decoder::{Decoder, Limits, Reader};
use std::io::Cursor;

/// Units cut anywhere: samples, and bytes of coded data.
const CUT: [(u64, usize); 8] = [
    (48_000, 90_000),
    (17, 60),
    (1, 30),
    (31_234, 200_000),
    (48_000, 90_000),
    (4_801, 5000),
    (3, 70),
    (20_000, 40_000),
];

/// The same file, whose HEAD does not state its length.
fn unstated(mut made: Made) -> Made {
    made.set_head(&head(48_000, 4800, 0, 0));
    made
}

#[test]
fn every_file_comes_back_bit_for_bit() {
    let mut files: Vec<Vec<u8>> = vec![
        Made::new(48_000, &[90_000, 10, 200_000, 5]).bytes(),
        Made::new(100, &[30; 200]).bytes(),
        Made::new(1, &[1; 3]).bytes(),
        Made::cut(48_000, &CUT).bytes(),
        unstated(Made::cut(48_000, &CUT)).bytes(),
    ];
    files.extend(["plain", "filters"].map(vector));
    if cfg!(feature = "cross-prediction") {
        files.extend(["cross", "cross-filters"].map(vector));
    }
    // Blocks to be skipped, between two units and after the last one.
    let made = Made::new(4800, &[700, 800]);
    let [first, second] = &made.units[..] else { unreachable!() };
    let skipped = [block(12, &noise(5000, 3)), block(1 << 20, &[])];
    let blocks = [first, &skipped[0], second, &skipped[1]].map(|block| &block[..]).concat();
    files.push([&b"OPY1"[..], &made.preamble.concat(), &blocks].concat());

    for (n, file) in files.iter().enumerate() {
        for carrier in [NARROW, USUAL, wide(3, 48_000), wide(64, 48_000), wide(8, 192_000)] {
            let (bytes, _) = send(file, &Settings::new(carrier, 1));
            let events = receive(&bytes, 4096);
            assert_eq!(losses(&events), [], "file {n}, {carrier:?}");
            assert_eq!(rebuilt(&events), *file, "file {n}, {carrier:?}");
            assert_eq!(events.last(), Some(&Event::End));
        }
        let (bytes, _) = send(file, &Settings::new(USUAL, 1));
        for chunk in [7, 16_384, usize::MAX] {
            assert_eq!(rebuilt(&receive(&bytes, chunk)), *file, "file {n}, pieces of {chunk}");
        }
    }
}

/// Section 5: all dates of an epoch are on one grid, whatever bursts the units
/// start in.
#[test]
fn units_are_due_on_the_clock_of_the_carrier() {
    for (unit, sizes) in [(48_000, vec![90_000, 10, 200_000]), (100, vec![30; 200])] {
        let file = Made::new(unit, &sizes).bytes();
        for (carrier, ratio) in [(USUAL, 1), (wide(8, 192_000), 4)] {
            let settings = Settings::new(carrier, 1);
            let (bytes, delay) = send(&file, &settings);
            let start = u64::from(carrier.rate / 10) + delay;
            for unit_received in units(&receive(&bytes, 1 << 20)) {
                let due = start + unit_received.index * unit * ratio;
                assert_eq!((unit_received.due, unit_received.skip), (due as i64, 0));
            }
            // One frame less is not enough, and is refused.
            let mut file = File::open(Cursor::new(&file)).unwrap();
            let short = Settings { delay: Some(delay - 1), ..settings };
            let error = Sender::new(&mut file, short).unwrap_err();
            assert!(matches!(error, Error::DelayTooShort { needed, .. } if needed == delay));
        }
    }
}

/// Units of any length: each one is due where the one before ends, from
/// wherever the sender starts and the receiver joins.
#[test]
fn units_of_any_length_keep_their_dates() {
    let made = Made::cut(48_000, &CUT);
    let mut starts = vec![0];
    CUT.iter().for_each(|(count, _)| starts.push(starts.last().unwrap() + count));
    let file = made.bytes();
    for (carrier, ratio) in [(USUAL, 1), (wide(8, 192_000), 4)] {
        for (first, skip) in [(0, 0), (1, 16), (2, 0), (3, 31_000), (7, 0)] {
            let settings = Settings { start: (first, skip), ..Settings::new(carrier, 1) };
            let (bytes, delay) = send(&file, &settings);
            let origin = i64::from(carrier.rate / 10) + delay as i64 - i64::from(skip) * ratio;
            let first = first as usize;
            let expected: Vec<_> = (first..CUT.len())
                .map(|n| {
                    let due = origin + (starts[n] - starts[first]) as i64 * ratio;
                    (n as u64, starts[n], CUT[n].0 as usize, due)
                })
                .collect();
            let whole = receive(&bytes, 1 << 20);
            assert_eq!(losses(&whole), []);
            // 20 ms.
            let slot = carrier.rate as usize / 50 * carrier.frame_bytes();
            for join in (0..bytes.len()).step_by(7 * slot) {
                let events = receive(&bytes[join..], 1 << 20);
                let got = units(&events);
                let got: Vec<_> =
                    got.iter().map(|unit| (unit.index, unit.start, unit.count, unit.due)).collect();
                assert_eq!(got, expected[expected.len() - got.len()..], "from byte {join}");
            }
            assert_eq!(units(&whole).len(), expected.len());
        }
    }
}

/// Without a stated length, nothing tells that the end is missing, but that the
/// bursts are.
#[test]
fn a_length_that_is_not_stated_is_not_missed() {
    let made = Made::new(48_000, &[20_000; 3]);
    let lost = |made: &Made| {
        let (mut bytes, _) = send(&made.bytes(), &Settings::new(USUAL, 1));
        // The last unit is in bursts 105 to 107.
        bytes[16 * 960 * 105..16 * 960 * 108].fill(0);
        losses(&receive(&bytes, 1 << 20))
    };
    let samples = Loss::Samples { from: 96_000, count: 47_999 };
    assert_eq!(lost(&made), [Loss::Bursts(3), samples]);
    assert_eq!(lost(&unstated(made)), [Loss::Bursts(3)]);
}

/// A receiver that joins anywhere gets every unit that starts after that, and
/// can decode them.
#[test]
fn a_late_join_locks_at_the_next_unit() {
    let made = Made::new(4800, &[3000; 12]);
    let (bytes, _) = send(&made.bytes(), &Settings::new(NARROW, 1));
    let whole = receive(&bytes, 1 << 20);
    let all = units(&whole);
    for join in (0..bytes.len()).step_by(997) {
        let events = receive(&bytes[join..], 1 << 20);
        let got = units(&events);
        assert_eq!(got, all[all.len() - got.len()..], "from byte {join}");
        // Each slot holds 960 frames, and each unit starts 4800 after the last.
        let burst = join.div_ceil(960 * 4);
        let starts = burst.saturating_sub(5).div_ceil(5).min(12);
        assert_eq!(got.len(), 12 - starts, "from byte {join}");
        assert!(got.is_empty() || losses(&events).is_empty(), "{:?}", losses(&events));
    }

    let file = vector("filters");
    let (bytes, _) = send(&file, &Settings::new(USUAL, 1));
    let events = receive(&bytes[bytes.len() / 2..], 1 << 20);
    let head = events.iter().find_map(|event| match event {
        Event::Head(block) => Some(head_of(block)),
        _ => None,
    });
    let head = head.unwrap();
    let mut reader = Reader::open(&file).unwrap();
    let mut expected = Decoder::new(&head, &Limits::default()).unwrap();
    let mut decoder = Decoder::new(&head, &Limits::default()).unwrap();
    let got = units(&events);
    assert!(!got.is_empty() && got.len() < 5);
    for unit in got {
        reader.seek(unit.index).unwrap();
        let expected = expected.decode(&reader.next_unit().unwrap().unwrap()).unwrap();
        let block =
            opy_decoder::Blocks::after_head(&unit.block, &head).next_block().unwrap().unwrap();
        let unit = opy_decoder::Unit::parse(block.payload, &head).unwrap();
        let decoded = decoder.decode(&unit).unwrap();
        for element in 0..head.elements() {
            assert_eq!(decoded.samples(element), expected.samples(element));
        }
    }
}

/// A seek: another epoch, from the middle of a unit.
#[test]
fn a_seek_starts_on_the_sample() {
    let file = Made::new(48_000, &[20_000; 5]).bytes();
    let (first, _) = send(&file, &Settings::new(USUAL, 1));
    let seek = Settings { start: (3, 40_000), flush: true, ..Settings::new(USUAL, 2) };
    let (second, delay) = send(&file, &seek);
    // The sender leaves the first epoch at the end of a slot.
    let bytes = [&first[..2 * 960 * 16], &second].concat();
    let events = receive(&bytes, 1 << 20);
    let at = events.iter().rposition(|event| matches!(event, Event::Epoch { .. })).unwrap();
    assert!(matches!(&events[at], Event::Epoch { header } if header.flags.flush));
    let got = units(&events[at..]);
    let start = 4800 + delay as i64 - 40_000;
    let dates: Vec<_> = got.iter().map(|unit| (unit.index, unit.due, unit.skip)).collect();
    assert_eq!(dates, [(3, start, 40_000), (4, start + 48_000, 0)]);
    assert!(start < 0);
    assert_eq!(losses(&events[at..]), []);
}

/// The longest delay that a sender takes is never too long for the receiver:
/// units that share bursts or cross many, and a seek into one.
#[test]
fn the_longest_delay_is_received() {
    let files = [
        Made::new(48_000, &[700_000; 6]),
        Made::new(4800, &[30_000; 60]),
        Made::new(100, &[40; 3000]),
    ];
    for made in files {
        for start in [(0, 0), (1, 0), (1, 1), (1, 99)] {
            for rate in [48_000, 44_100 * 4, 192_000] {
                let carrier = wide(8, rate);
                let delay = Some(4 * u64::from(rate));
                let settings = Settings { delay, start, ..Settings::new(carrier, 1) };
                let mut file = File::open(Cursor::new(made.bytes())).unwrap();
                // Units of 100 samples have no whole number of frames there.
                let Ok(mut sender) = Sender::new(&mut file, settings) else {
                    assert_eq!((rate, made.units.len()), (44_100 * 4, 3000));
                    continue;
                };
                let mut bytes = Vec::new();
                while sender.next_slot(&mut bytes).unwrap() {}
                let events = receive(&bytes, 1 << 20);
                assert_eq!(losses(&events), []);
                assert_eq!(units(&events).len(), made.units.len() - start.0 as usize);
            }
        }
    }
}

/// Units that share bursts: a receiver that joins anywhere gets every unit that
/// follows a copy of the configuration, the one right after it included. But if
/// the burst of that copy has a unit before it, the date stated there is that of
/// a unit that cannot be verified: the units of that burst are dropped.
#[test]
fn a_late_join_misses_no_unit_that_it_can_read() {
    for (unit, every) in [(480, 10), (100, 48)] {
        let (bytes, _) = send(&Made::new(unit, &[40; 200]).bytes(), &Settings::new(USUAL, 1));
        let whole = receive(&bytes, 1 << 20);
        let all = units(&whole);
        let slot = 960 * 16;
        for join in 0..bytes.len() / slot {
            // The first unit sent after a copy, in this burst or later.
            let copies = (0..200).step_by(every);
            let sent = |n: &usize| (4800 + n * unit as usize).div_ceil(960);
            let copy = copies.clone().find(|n| sent(n) >= join).unwrap_or(200);
            let alone = copy == 0 || sent(&(copy - 1)) < sent(&copy);
            let next = (copy..200).find(|n| sent(n) > sent(&copy)).unwrap_or(200);
            let first = if alone { copy } else { next };
            let events = receive(&bytes[join * slot..], 1 << 20);
            assert_eq!(units(&events), all[first..], "units of {unit}, burst {join}");
            let programme = |event: &Event| matches!(event, Event::Programme(_));
            assert!(events.iter().filter(|event| programme(event)).count() <= 1);
            assert!(losses(&events)
                .iter()
                .all(|loss| matches!(loss, Loss::NotConfigured | Loss::Late(_))));
        }
    }
}

/// A carrier whose rate is no multiple of the sample rate.
#[test]
fn a_unit_needs_whole_frames_only() {
    // 44 100 Hz: the third field of HEAD, on three bytes like 48 000.
    let mut made = Made::new(44_100, &[20_000; 3]);
    let total = 3 * 44_100 - 1;
    made.set_head(&uvs(&[1, 0, 44_100, 24, 44_100, 4410, 160, total, 0, 1, 0, 0]));
    let (bytes, delay) = send(&made.bytes(), &Settings::new(USUAL, 1));
    let events = receive(&bytes, 1 << 20);
    assert_eq!(rebuilt(&events), made.bytes());
    let dates: Vec<_> = units(&events).iter().map(|unit| unit.due - delay as i64).collect();
    assert_eq!(dates, [4800, 52_800, 100_800]);

    // One sample skipped lasts 160 / 147 frames: dates stay on whole frames,
    // and the first sample to play is due less than one frame after the delay.
    let seek = Settings { start: (0, 1), flush: true, ..Settings::new(USUAL, 2) };
    let (bytes, delay) = send(&made.bytes(), &seek);
    let events = receive(&bytes, 1 << 20);
    let dates: Vec<_> =
        units(&events).iter().map(|unit| (unit.due - delay as i64, unit.skip)).collect();
    assert_eq!(dates, [(4799, 1), (52_799, 0), (100_799, 0)]);
}

/// Section 5: an epoch lasts until its last unit has been played, so that a
/// receiver that only wakes on bursts can play it to the end.
#[test]
fn an_epoch_lasts_until_its_last_sample() {
    let whole = [(48_000, vec![10], 0), (4800, vec![3000; 7], 0), (100, vec![30; 20], 0)];
    for (unit, sizes, first) in whole.into_iter().chain([(4800, vec![3000; 7], 5)]) {
        let file = Made::new(unit, &sizes).bytes();
        let settings = Settings { start: (first, 0), ..Settings::new(USUAL, 1) };
        let (bytes, _) = send(&file, &settings);
        let events = receive(&bytes, 1 << 20);
        let last = units(&events).last().unwrap().due as usize + unit as usize - 1;
        let slots = bytes.len() / (960 * 16);
        assert!(slots * 960 >= last && (slots - 1) * 960 < last, "{unit}: {slots} for {last}");
    }
}

/// Section 5: files that follow each other without a gap. Seen on the carrier,
/// every unit is due where the one before ends.
#[test]
fn joins_leave_no_gap() {
    let sizes = [vec![3000; 5], vec![9000, 100], vec![10; 3], vec![3000; 5], vec![3000; 5]];
    let (mut bytes, mut join, mut expected) = (Vec::new(), None, Vec::new());
    let mut date = 4800 + 4800;
    for (n, sizes) in sizes.iter().enumerate() {
        let file = Made::new(4800, sizes).bytes();
        let mut input = File::open(Cursor::new(&file)).unwrap();
        let settings =
            Settings { delay: Some(4800), drain: false, join, ..Settings::new(NARROW, n as u32) };
        let mut sender = Sender::new(&mut input, settings).unwrap();
        while sender.next_slot(&mut bytes).unwrap() {}
        let summary = sender.summary();
        join = Some(summary.join());
        expected.extend((0..sizes.len() as i64).map(|unit| date + unit * 4800));
        // The last unit is one sample short.
        date += sizes.len() as i64 * 4800 - 1;
    }
    let events = receive(&bytes, 1 << 20);
    assert_eq!(losses(&events), []);
    // A receiver that has only payloads counts one slot per burst.
    let (mut deframer, mut receiver) = (Deframer::new(), Receiver::new(Default::default()));
    let (mut burst, mut dates) = (0, Vec::new());
    deframer.push(&bytes);
    while let Some(found) = deframer.next_burst() {
        let mut events = Vec::new();
        receiver.push(&found.payload, &mut events);
        dates.extend(units(&events).iter().map(|unit| burst * 960 + unit.wait));
        burst += 1;
    }
    assert_eq!(dates, expected);
}

/// A pause: the receiver is told to drop what it holds. And a last unit that
/// does not come is told too.
#[test]
fn a_stop_and_an_end_are_told() {
    let file = Made::new(48_000, &[20_000; 3]).bytes();
    let (bytes, _) = send(&file, &Settings::new(USUAL, 1));
    let mut paused = bytes[..16 * 960 * 60].to_vec();
    stop(USUAL, None, 2, &mut paused).unwrap();
    let events = receive(&paused, 1 << 20);
    let [.., Event::Epoch { header }, Event::End] = &events[..] else { panic!("{events:?}") };
    assert!(header.flags.flush && header.epoch == 2);
    assert_eq!(losses(&events), []);

    // The last unit starts 2 seconds after the first, which burst 5 opens.
    let mut damaged = bytes.clone();
    damaged[16 * 960 * 105..16 * 960 * 106].fill(0);
    let events = receive(&damaged, 1 << 20);
    assert_eq!(losses(&events), [Loss::Bursts(1), Loss::Samples { from: 96_000, count: 47_999 }]);
}
