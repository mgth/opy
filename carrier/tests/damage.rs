// SPDX-License-Identifier: Apache-2.0
// Copyright 2026 The OPY format authors

//! Carriers that are cut, damaged or hostile.

mod common;

use common::*;
use opy_carrier::{
    Carrier, Deframer, Event, Limits, Loss, Receiver, Settings, MAX_BLOCK, OVERHEAD,
};
use std::alloc::{GlobalAlloc, Layout, System};
use std::cell::Cell;

/// Counts what each thread holds, and the most it has held.
struct Counting;

thread_local! {
    static HELD: Cell<(isize, isize)> = const { Cell::new((0, 0)) };
}

fn count(bytes: isize) {
    let _ = HELD.try_with(|held| {
        let now = held.get().0 + bytes;
        held.set((now, held.get().1.max(now)));
    });
}

unsafe impl GlobalAlloc for Counting {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        count(layout.size() as isize);
        System.alloc(layout)
    }
    unsafe fn dealloc(&self, at: *mut u8, layout: Layout) {
        count(-(layout.size() as isize));
        System.dealloc(at, layout)
    }
}

#[global_allocator]
static ALLOCATOR: Counting = Counting;

/// The most memory that `run` holds at once, besides what was held before.
fn most_held(run: impl FnOnce()) -> usize {
    let before = HELD.get().0;
    HELD.set((before, before));
    run();
    (HELD.get().1 - before) as usize
}

/// 2 channels, bursts of 5 ms: small slots, so that units cross many.
fn small(epoch: u32) -> Settings {
    let carrier = Carrier { rate: 48_000, channels: 2 };
    Settings { period: Some(240), lead_in: Some(1), ..Settings::new(carrier, epoch) }
}
const SLOT: usize = 960;

/// Cut at any byte and followed at once by another stream, a carrier gives the
/// units that had arrived, then the whole of the other stream.
#[test]
fn a_cut_at_any_byte_hides_nothing_of_what_follows() {
    let (first, _) = send(&Made::new(480, &[700, 1500, 300]).bytes(), &small(1));
    let other = Made::new(480, &[900, 20]).bytes();
    let (second, _) = send(&other, &small(2));
    let whole = receive(&first, 1 << 20);
    let mut most = 0;
    for cut in 0..first.len() {
        let events = receive(&[&first[..cut], &second].concat(), 1 << 20);
        let is_other =
            |event: &Event| matches!(event, Event::Epoch { header } if header.epoch == 2);
        let at = events.iter().position(is_other).unwrap();
        assert_eq!(rebuilt(&events[at..]), other, "cut at byte {cut}");
        assert_eq!(losses(&events), [], "cut at byte {cut}");
        let before: Vec<_> =
            events[..at].iter().filter(|event| **event != Event::End).cloned().collect();
        assert!(whole.starts_with(&before), "cut at byte {cut}");
        most = most.max(units(&before).len());
    }
    assert_eq!(most, 3);
}

/// A burst that is lost, or damaged at any byte, costs the units that it holds
/// a part of, and nothing else. Units of 10 ms share bursts; the configuration
/// then comes only once here, in burst 1, and nothing plays without it.
#[test]
fn a_lost_burst_costs_its_units_only() {
    lose_each_burst(480);
    lose_each_burst(4800);
}

fn lose_each_burst(unit: u64) {
    let made = Made::new(unit, &[700, 1500, 300, 2500, 40, 800]);
    let (bytes, _) = send(&made.bytes(), &small(1));
    let whole = receive(&bytes, 1 << 20);
    let all = units(&whole);
    let check = |damaged: &[u8], burst: usize, what: &str| {
        let events = receive(damaged, 1 << 20);
        let got = units(&events);
        assert!(got.iter().all(|unit| all.contains(unit)), "{what}");
        let lost: Vec<_> = (0..6).filter(|&n| got.iter().all(|unit| unit.index != n)).collect();
        let most = if unit == 480 && burst == 1 { 6 } else { 2 };
        assert!(lost.len() <= most, "{what}: {lost:?}");
        assert!(lost.windows(2).all(|pair| pair[1] == pair[0] + 1), "{what}: {lost:?}");
        events
    };
    for burst in 0..bytes.len() / SLOT {
        let mut damaged = bytes.clone();
        damaged[burst * SLOT..][..SLOT].fill(0);
        let events = check(&damaged, burst, &format!("burst {burst}"));
        let missing = losses(&events).contains(&Loss::Bursts(1));
        assert_eq!(missing, burst != 0 && burst != bytes.len() / SLOT - 1, "burst {burst}");
    }
    for at in 0..bytes.len() {
        // Of the zeros, those of the shorter carrier only: there are many.
        if bytes[at] != 0 || unit == 480 {
            let mut damaged = bytes.clone();
            damaged[at] ^= 0x41;
            check(&damaged, at / SLOT, &format!("byte {at}"));
        }
    }
}

/// Memory follows what has arrived, never what is stated.
#[test]
fn a_stated_length_reserves_nothing() {
    let limit = Limits::default().block as u64;
    for (length, refused) in [(limit - 100, false), (limit, true), (1 << 40, true)] {
        for length in [length, (1 << 62) + length] {
            let refused = refused || length > limit;
            let data = [uvs(&[3, length]), noise(1000, 1)].concat();
            let payloads: Vec<_> = (0..20)
                .map(|n| {
                    payload(
                        header(
                            1,
                            n,
                            if n == 0 { 0 } else { 0xFFFF },
                            if n == 0 { 8 } else { 0 },
                            0,
                            0,
                        ),
                        &data,
                    )
                })
                .collect();
            let mut events = Vec::new();
            let held = most_held(|| {
                let mut receiver = Receiver::new(Limits::default());
                payloads.iter().for_each(|payload| receiver.push(payload, &mut events));
            });
            assert!(held < 3 * 20 * data.len(), "{held} bytes held for {length}");
            assert_eq!(losses(&events).contains(&Loss::TooLong), refused, "{length}");
        }
    }
    // Neither does the deframer, which holds one burst at most.
    let carrier = noise(1 << 20, 5);
    let held = most_held(|| {
        let mut deframer = Deframer::new();
        for piece in carrier.chunks(1000) {
            deframer.push(piece);
            while deframer.next_burst().is_some() {}
        }
    });
    assert!(held < 1 << 18, "{held}");
}

/// A block past the limit of the receiver is passed over; those after it come.
#[test]
fn a_block_too_long_is_passed_over() {
    let made = Made::new(4800, &[100, 9000, 200]);
    let (bytes, _) = send(&made.bytes(), &Settings::new(NARROW, 1));
    let (mut deframer, mut events) = (Deframer::new(), Vec::new());
    let mut receiver = Receiver::new(Limits { block: 5000 });
    deframer.push(&bytes);
    while let Some(burst) = deframer.next_burst() {
        receiver.push(&burst.payload, &mut events);
    }
    let got: Vec<_> = units(&events).iter().map(|unit| unit.index).collect();
    assert_eq!(got, [0, 2]);
    assert_eq!(losses(&events), [Loss::TooLong, Loss::Samples { from: 4800, count: 4800 }]);
}

/// Section 6: a block over 16 MiB is passed over, whatever memory the caller
/// allows, and one of 16 MiB is not.
#[test]
fn a_higher_limit_does_not_lift_that_of_the_text() {
    // The type and the check take 3 bytes, the length 4.
    for (length, kept) in [(MAX_BLOCK - 7, true), (MAX_BLOCK - 6, false)] {
        let skipped = block(12, &vec![7; length]);
        assert_eq!(skipped.len() <= MAX_BLOCK, kept);
        let (mut receiver, mut events) = (Receiver::new(Limits { block: 1 << 25 }), Vec::new());
        // Joined on the way: no HEAD is needed first.
        for (n, data) in skipped.chunks(15_000).enumerate() {
            let first = if n == 0 { 0 } else { 0xFFFF };
            let header = header(1, n as u32 + 1, first, 0, 0, 0);
            receiver.push(&payload(header, data), &mut events);
        }
        let given = events.iter().any(|event| matches!(event, Event::Other(_)));
        assert_eq!(given, kept);
        assert_eq!(losses(&events), if kept { vec![] } else { vec![Loss::TooLong] });
    }
}

/// Headers and data drawn at random, with a right check: no panic, and no unit
/// but whole ones whose date makes sense.
#[test]
fn hostile_bursts_do_no_harm() {
    let made = Made::new(480, &[60, 90, 10]);
    let stream = [made.preamble.concat(), made.units.concat()].concat();
    let extremes = [0u32, 1, 2, 239, 959, 1 << 16, 1 << 31, u32::MAX - 1, u32::MAX];
    let mut events = Vec::new();
    let (mut given, mut lost) = (0, 0);
    for seed in 0..30_000u64 {
        let mut dice = noise(256, seed).into_iter().skip(46);
        let mut roll = |sides: usize| usize::from(dice.next().unwrap()) % sides;
        let mut receiver = Receiver::new(Limits { block: 1 << (6 + roll(10)) });
        // The stream, in pieces, with one thing wrong in some of them.
        let mut from = 0;
        for sequence in 0..8 {
            let to = (from + 2 * roll(256)).min(stream.len());
            let mut data = stream[from..to].to_vec();
            let starts = block_starts(&stream).find(|at| (from..to).contains(at));
            let mut first = starts.map_or(0xFFFF, |at| (at - from) as u16);
            let (mut sequence, mut due, mut skip) = (sequence, 2000, 0);
            match roll(16) {
                0 if !data.is_empty() => data[roll(256) % (to - from)] = roll(256) as u8,
                1 => first = roll(256) as u16,
                2 => sequence = extremes[roll(9)],
                3 => due = extremes[roll(9)] as i32,
                4 => skip = extremes[roll(9)],
                _ => {}
            }
            // A burst that contradicts itself would be refused.
            let mut flags = 8 | roll(16) as u8;
            if first == 0xFFFF {
                (flags, due, skip) = (flags & 7, 0, 0);
            }
            let header = header(1, sequence, first, flags, due, skip);
            receiver.push(&payload(header, &data), &mut events);
            from = to;
        }
        for unit in units(&events) {
            assert!(made.units.contains(&unit.block) && unit.skip < 480);
            let ahead = unit.wait + i64::from(unit.skip);
            assert!((960..=4 * 48_000).contains(&ahead), "{ahead}");
        }
        given += units(&events).len();
        lost += losses(&events).len();
        events.clear();
    }
    assert!(given > 10_000 && lost > 10_000, "{given} units, {lost} losses");
    // Any bytes at all.
    for length in 0..OVERHEAD + 20 {
        let mut receiver = Receiver::new(Limits::default());
        receiver.push(&noise(length, 9), &mut events);
        receiver.push(&vec![0; length], &mut events);
    }
    assert_eq!(events, []);
}

/// What follows a carrier of nothing but false preambles is found, once the
/// span that the last one claims has passed.
#[test]
fn a_stream_is_found_after_false_preambles() {
    let mut start = vec![0x72, 0xF8, 0x1F, 0x4E, 0x1E, 0, 0xF8, 0x3B];
    start.extend(header(1, 0, 0xFFFF, 0, 0, 0));
    let mut carrier: Vec<u8> = start.iter().copied().cycle().take(1 << 20).collect();
    let file = Made::new(4800, &[100; 20]).bytes();
    carrier.extend(vec![0; 16_000]);
    carrier.extend(send(&file, &small(2)).0);
    for chunk in [1 << 14, usize::MAX] {
        assert_eq!(rebuilt(&receive(&carrier, chunk)), file);
    }
}

/// The date of a unit that is refused is not that of the next one.
#[test]
fn a_refused_unit_keeps_its_date() {
    let file = Made::new(100, &[20, 2000, 20, 20, 20, 20, 20, 20, 20, 20, 20, 20]);
    let (bytes, _) = send(&file.bytes(), &Settings::new(NARROW, 1));
    let whole = receive(&bytes, 1 << 20);
    let (mut deframer, mut events) = (Deframer::new(), Vec::new());
    let mut receiver = Receiver::new(Limits { block: 1000 });
    deframer.push(&bytes);
    while let Some(burst) = deframer.next_burst() {
        receiver.push(&burst.payload, &mut events);
    }
    let expected: Vec<_> = units(&whole).into_iter().filter(|unit| unit.index != 1).collect();
    assert!(losses(&events).contains(&Loss::TooLong));
    // Those before the next stated date have none, or the right one.
    assert!(units(&events).iter().all(|unit| expected.contains(unit)));
    assert!(!units(&events).is_empty());
}

/// Section 5: a unit left out leaves its time empty. The dates of units that
/// start in one burst follow from their numbers, not from their count.
#[test]
fn a_unit_left_out_keeps_the_dates_of_the_others() {
    let made = Made::new(480, &[60, 90, 10, 20]);
    let sent = [&made.preamble.concat()[..], &made.units[0], &made.units[2], &made.units[3]];
    let payload = payload(header(1, 0, 0, 0b1010, 2000, 0), &sent.concat());
    let mut events = Vec::new();
    Receiver::new(Limits::default()).push(&payload, &mut events);
    let dates: Vec<_> = units(&events).iter().map(|unit| (unit.index, unit.due)).collect();
    assert_eq!(dates, [(0, 2000), (2, 2960), (3, 3440)]);
    assert_eq!(losses(&events), [Loss::Samples { from: 480, count: 480 }]);
}

/// Section 6: a constant field that changes, or a number that repeats or goes
/// back, enters an epoch.
#[test]
fn a_constant_field_that_changes_enters_an_epoch() {
    let start = header(1, 5, 0xFFFF, 0b0010, 0, 0);
    let after = |at: usize, byte: u8| {
        let mut next = header(1, 6, 0xFFFF, 0b0010, 0, 0);
        next[at] = byte;
        let (mut receiver, mut events) = (Receiver::new(Limits::default()), Vec::new());
        receiver.push(&payload(start, &[]), &mut events);
        events.clear();
        receiver.push(&payload(next, &[]), &mut events);
        matches!(events[..], [Event::Epoch { .. }])
    };
    // With other data. The same burst again is no other epoch, even after another.
    let mut receiver = Receiver::new(Limits::default());
    let mut found = Vec::new();
    for data in [&[][..], &[], &[0], &[0], &[]] {
        receiver.push(&payload(start, data), &mut found);
    }
    let epochs = found.iter().map(|event| matches!(event, Event::Epoch { .. }));
    assert_eq!(epochs.collect::<Vec<_>>(), [true, false, true, false, false], "{found:?}");
    assert_eq!([&found[1], &found[3], &found[4]], [&Event::Again; 3]);
    // FLUSH set, PROGRAMME cleared, period, rate, channels, epoch, sequence.
    for (at, byte) in [(5, 3), (5, 0), (6, 0xC1), (8, 0x81), (12, 9), (16, 2)] {
        assert!(after(at, byte), "byte {at}");
    }
    // The same, and reserved flags.
    for (at, byte) in [(5, 2), (5, 0xF2)] {
        assert!(!after(at, byte), "byte {at}");
    }
}

/// Section 6: bursts that come again, whichever, change nothing of what follows, be it in
/// the middle of a block or after another epoch has begun.
#[test]
fn bursts_that_come_again_are_passed_over() {
    let burst = |epoch: u8, sequence: u8| {
        payload(header(epoch.into(), sequence.into(), 0xFFFF, 0b0011, 0, 0), &[epoch, sequence])
    };
    let take = |receiver: &mut Receiver, (epoch, sequence): (u8, u8)| {
        let mut events = Vec::new();
        receiver.push(&burst(epoch, sequence), &mut events);
        events
    };
    // Epoch 1 to burst 9, of which 4 and 9 are lost, then epoch 2 to burst 3, without 1.
    let first = (0..9).filter(|n| *n != 4).map(|n| (1, n));
    let sent: Vec<_> = first.chain([(2, 0), (2, 2), (2, 3)]).collect();
    for again in [(1, 0), (1, 4), (1, 8), (1, 9), (2, 0), (2, 1), (2, 2), (2, 3)] {
        let mut receiver = Receiver::new(Limits::default());
        sent.iter().for_each(|&burst| drop(take(&mut receiver, burst)));
        for _ in 0..600 {
            assert_eq!(take(&mut receiver, again), [Event::Again], "{again:?}");
        }
        assert_eq!(take(&mut receiver, (2, 4)), [], "{again:?}");
        assert_eq!(take(&mut receiver, (2, 6)), [Event::Lost(Loss::Bursts(1))]);
        // A number that comes back is that of another epoch once it is old enough.
        for n in 7..=255 {
            take(&mut receiver, (2, n));
        }
        let epoch = take(&mut receiver, (3, 0));
        assert!(matches!(epoch[..], [Event::Epoch { .. }, ..]));
        (1..8).for_each(|n| drop(take(&mut receiver, (3, n))));
        assert!(matches!(take(&mut receiver, (1, 0))[..], [Event::Epoch { .. }, ..]));
    }
}

/// Section 6: a unit that comes before the first HEAD cannot be verified. It is
/// not called damaged, and its date serves no other.
#[test]
fn a_unit_before_the_first_head_is_dropped_with_its_date() {
    let made = Made::new(480, &[60, 90, 10, 20]);
    let (mut receiver, mut events) = (Receiver::new(Limits::default()), Vec::new());
    let joined = [&made.units[0], &made.preamble[0], &made.preamble[2], &made.units[1]];
    let joined = joined.map(|block| &block[..]).concat();
    receiver.push(&payload(header(1, 7, 0, 0b1010, 5000, 0), &joined), &mut events);
    assert_eq!(losses(&events), [Loss::NotConfigured, Loss::Late(1)]);
    assert!(units(&events).is_empty());
    // The next date stated is used.
    let next = [&made.units[2][..], &made.units[3]].concat();
    receiver.push(&payload(header(1, 8, 0, 0b1010, 5000, 0), &next), &mut events);
    let got: Vec<_> = units(&events).iter().map(|unit| (unit.index, unit.wait)).collect();
    assert_eq!(got, [(2, 5000), (3, 5480)]);
    assert_eq!(losses(&events).len(), 2);
}

/// Units are verified with the HEAD of their epoch, never with that of the
/// epoch before.
#[test]
fn a_new_file_needs_its_own_head() {
    let old = Made::new(480, &[60, 90, 10]);
    let mut new = old.clone();
    new.set_head(&head(480, 2400, 1439, 0));
    let mut receiver = Receiver::new(Limits::default());
    // Unit n is in burst n: units last half as long as bursts.
    let mut push = |epoch: u32, sequence: u32, blocks: &[&[u8]]| {
        let mut events = Vec::new();
        let due = 5000 - 480 * sequence as i32;
        let header = header(epoch, sequence, 0, 0b1010, due, 0);
        receiver.push(&payload(header, &blocks.concat()), &mut events);
        let got: Vec<_> = units(&events).iter().map(|unit| unit.index).collect();
        (got, losses(&events))
    };
    let (none, not_configured) = (Vec::new(), vec![Loss::NotConfigured]);
    assert_eq!(push(1, 0, &[&old.preamble.concat(), &old.units[0]]), (vec![0], vec![]));
    // The burst with the new HEAD is lost: not even a unit that the old one
    // would verify is given.
    assert_eq!(push(2, 1, &[&new.units[0]]), (none.clone(), not_configured.clone()));
    assert_eq!(push(3, 1, &[&old.units[1]]), (none.clone(), not_configured));
    // With it, those of the new file are, and only those.
    assert_eq!(push(4, 0, &[&new.preamble.concat(), &new.units[0]]), (vec![0], vec![]));
    assert_eq!(push(4, 1, &[&old.units[1]]), (none, vec![Loss::Damaged]));
    assert_eq!(push(4, 2, &[&new.units[2]]).0, [2]);
}

/// A unit that comes after a later one is refused, though its date is good.
#[test]
fn a_unit_out_of_order_is_refused() {
    let made = Made::new(480, &[60, 90, 10]);
    let first = [&made.preamble.concat()[..], &made.units[1]].concat();
    let (mut receiver, mut events) = (Receiver::new(Limits::default()), Vec::new());
    receiver.push(&payload(header(1, 0, 0, 0b1010, 5000, 0), &first), &mut events);
    for (sequence, unit) in [(1, 0), (2, 1), (3, 2)] {
        let due = 5000 + 480 * (unit as i32 - 1) - 960 * sequence as i32;
        let header = header(1, sequence, 0, 0b1010, due, 0);
        receiver.push(&payload(header, &made.units[unit]), &mut events);
    }
    let got: Vec<_> = units(&events).iter().map(|unit| unit.index).collect();
    assert_eq!(got, [1, 2]);
    assert_eq!(losses(&events), [Loss::Late(0), Loss::Late(1)]);
}

/// The number and the start of a unit go forward together.
#[test]
fn a_unit_that_contradicts_the_one_before_is_refused() {
    let made = Made::cut(480, &[(480, 60)]);
    let head = head_of(&made.preamble[0]);
    let audio = block(5, &[0, 1]);
    // `index`, `start`, and what is lost.
    let cases = [
        (1, 480, None),
        (3, 600, Some(Loss::Samples { from: 480, count: 120 })),
        // From 1 to 480 samples for each unit that is missing.
        (3, 482, Some(Loss::Samples { from: 480, count: 2 })),
        (3, 481, Some(Loss::Late(3))),
        (2, 960, Some(Loss::Samples { from: 480, count: 480 })),
        (2, 961, Some(Loss::Late(2))),
        (1, 600, Some(Loss::Late(1))),
        (2, 480, Some(Loss::Late(2))),
        (0, 480, Some(Loss::Late(0))),
        (1, 100, Some(Loss::Late(1))),
        // More units than can be counted in samples.
        ((1 << 62) + 1, 600, Some(Loss::Late((1 << 62) + 1))),
        ((1 << 63) - 1, 600, Some(Loss::Late((1 << 63) - 1))),
    ];
    for (index, start, loss) in cases {
        let second = unit(&head, [index, start, 100, 0], &audio);
        let data = [&made.preamble.concat()[..], &made.units[0], &second].concat();
        let mut events = Vec::new();
        let mut receiver = Receiver::new(Limits::default());
        receiver.push(&payload(header(1, 0, 0, 0b1010, 5000, 0), &data), &mut events);
        assert_eq!(losses(&events), loss.into_iter().collect::<Vec<_>>(), "{index}, {start}");
        let taken = !matches!(loss, Some(Loss::Late(_)));
        assert_eq!(units(&events).len(), 1 + usize::from(taken));
        let due = units(&events).last().unwrap().due;
        assert_eq!(due, if taken { 5000 + start as i64 } else { 5000 });
    }
}

/// Frames lost on the way: the units that start after that are dated from the
/// burst that brought them.
#[test]
fn a_slip_moves_the_dates_with_the_bursts() {
    let (bytes, _) = send(&Made::new(4800, &[3000; 6]).bytes(), &Settings::new(NARROW, 1));
    let place = |carrier: &[u8]| {
        let (mut deframer, mut places) = (Deframer::new(), Vec::new());
        let mut receiver = Receiver::new(Limits::default());
        deframer.push(carrier);
        while let Some(burst) = deframer.next_burst() {
            let mut events = Vec::new();
            receiver.push(&burst.payload, &mut events);
            let units = units(&events);
            places.extend(units.iter().map(|unit| (burst.start / 4) as i64 + unit.wait));
        }
        places
    };
    // 100 frames of the zeros that end burst 9.
    let end = 10 * 960 * 4;
    let slipped = [&bytes[..end - 400], &bytes[end..]].concat();
    let (before, after) = (place(&bytes), place(&slipped));
    let moved: Vec<_> = before.iter().zip(&after).map(|(before, after)| before - after).collect();
    assert_eq!(moved, [0, 100, 100, 100, 100, 100]);
}
