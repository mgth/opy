// SPDX-License-Identifier: Apache-2.0
// Copyright 2026 The OPY format authors

//! Bursts whose check is right, and whose content goes against IEC61937.md.

mod common;

use common::*;
use opy_carrier::{Deframer, Event, Limits, Loss, Receiver, Settings};
use opy_decoder::{crc16_from, crc32_after, Blocks, Error, Head, Unit};

const FLAGS: usize = 5;
const UNIT: u8 = 8;

/// What a receiver makes of these payloads.
fn events(payloads: &[Vec<u8>]) -> Vec<Event> {
    let (mut receiver, mut events) = (Receiver::new(Limits::default()), Vec::new());
    payloads.iter().for_each(|payload| receiver.push(payload, &mut events));
    events
}

fn indices(events: &[Event]) -> Vec<u64> {
    units(events).iter().map(|unit| unit.index).collect()
}

/// A UNIT block with a right check, whatever it holds.
fn unit_of(head: &Head, payload: &[u8]) -> Vec<u8> {
    let mut unit = uvs(&[3, payload.len() as u64]);
    unit.extend(payload);
    let check = crc32_after(head.unit_checks.crc32, &unit);
    unit.extend(check.to_le_bytes());
    unit
}

/// Three units, each in a burst of its own, and the burst where each starts.
fn three() -> (Made, Vec<Vec<u8>>, Vec<usize>) {
    let made = Made::new(4800, &[3000; 3]);
    let (bytes, _) = send(&made.bytes(), &Settings::new(USUAL, 1));
    let payloads = payloads(&bytes);
    let starts = (0..payloads.len()).filter(|&n| payloads[n][FLAGS] & UNIT != 0).collect();
    (made, payloads, starts)
}

/// The configuration of an epoch does not change, and the blocks of a file have
/// their places.
#[test]
fn a_block_out_of_place_changes_nothing() {
    let (made, sent, _) = three();
    let whole = events(&sent);
    let head = block(1, &head(4800, 2400, 14_399, 0));
    let cases = [
        (head, Some(1)),
        (block(2, &noise(50, 9)), Some(2)),
        (made.preamble[1].clone(), Some(10)),
        (block(5, &[0, 1]), Some(5)),
        (block(16, &[0]), Some(16)),
        // Copies, which are allowed.
        ([&made.preamble[0][..], &made.preamble[2]].concat(), None),
    ];
    for (added, misplaced) in cases {
        let mut changed = sent.clone();
        let last = changed.last_mut().unwrap();
        let sequence = sent.len() as u32 - 1;
        *last = payload(header(1, sequence, 0, 0b0110, 0, 0), &added);
        let mut got = events(&changed);
        let expected: Vec<_> = misplaced.map(Loss::Misplaced).into_iter().collect();
        assert_eq!(losses(&got), expected);
        got.retain(|event| !matches!(event, Event::Lost(_)));
        assert_eq!(got, whole);
    }
    // A PROGRAMME that the flag denies.
    let data = [&made.preamble[0][..], &made.preamble[2]].concat();
    let got = events(&[payload(header(1, 0, 0, 0, 0, 0), &data)]);
    assert_eq!(losses(&got), [Loss::Misplaced(2)]);
}

/// An epoch received from its start begins with HEAD. One joined on the way, or
/// after a gap, may show other blocks first.
#[test]
fn head_comes_first() {
    let made = Made::new(4800, &[100]);
    let rest = [made.preamble.concat(), made.units[0].clone()].concat();
    let programme = block(2, &noise(50, 9));
    for (code, early) in [(2, &programme), (10, &made.preamble[1]), (12, &block(12, &[7; 50]))] {
        // Alone, twice, and after a burst without data.
        let empty = payload(header(1, 0, 0xFFFF, 0b0010, 0, 0), &[]);
        let burst = |sequence, data: &[u8]| {
            payload(header(1, sequence, 0, 0b1010, 5000, 0), &[data, &rest[..]].concat())
        };
        let got = events(&[burst(0, early)]);
        assert_eq!(losses(&got)[0], Loss::Misplaced(code));
        assert_eq!(
            got.iter().filter(|event| **event == Event::Other(early.clone())).count(),
            usize::from(code == 10)
        );
        let got = events(&[empty.clone(), burst(1, &[&early[..], early].concat())]);
        assert_eq!(losses(&got)[..2], [Loss::Misplaced(code); 2]);
        assert_eq!(indices(&got), [0]);
        assert_eq!(losses(&events(&[burst(3, early)])), []);
        assert_eq!(losses(&events(&[empty, burst(2, early)])), [Loss::Bursts(1)]);
    }
}

/// Nor does a block go on that has not started.
#[test]
fn nothing_goes_on_at_the_start() {
    let made = Made::new(4800, &[100]);
    let rest = [made.preamble.concat(), made.units[0].clone()].concat();
    let extra = block(12, &[]);
    let empty = |sequence| payload(header(1, sequence, 0xFFFF, 0b0010, 0, 0), &[]);
    let prefixed = |sequence| {
        let header = header(1, sequence, extra.len() as u16, 0b1010, 5000, 0);
        payload(header, &[&extra[..], &rest].concat())
    };
    let stray = |sequence| payload(header(1, sequence, 0xFFFF, 0b0010, 0, 0), &extra);
    let whole = |sequence| payload(header(1, sequence, 0, 0b1010, 5000, 0), &rest);
    let cases = [
        (vec![prefixed(0)], vec![Loss::Damaged]),
        (vec![empty(0), prefixed(1)], vec![Loss::Damaged]),
        (vec![stray(0), whole(1)], vec![Loss::Damaged]),
        (vec![empty(0), stray(1), whole(2)], vec![Loss::Damaged]),
        // Joined on the way, or after a gap.
        (vec![prefixed(1)], vec![]),
        (vec![stray(1), whole(2)], vec![]),
        (vec![empty(0), prefixed(2)], vec![Loss::Bursts(1)]),
        (vec![empty(0), stray(2), whole(3)], vec![Loss::Bursts(1)]),
    ];
    for (n, (payloads, expected)) in cases.into_iter().enumerate() {
        let got = events(&payloads);
        assert_eq!((indices(&got), losses(&got)), (vec![0], expected), "case {n}");
    }
}

/// A HEAD that is intact and refused is not damage: the reason is given.
#[test]
fn a_refused_head_says_why() {
    let refused = |tools: u64, version: u64| {
        let head = uvs(&[version, tools, 48_000, 24, 4800, 4800, 160, 9600, 0, 1, 0, 0]);
        losses(&events(&[payload(header(1, 0, 0, 0, 0, 0), &block(1, &head))]))
    };
    for version in [0, 2] {
        let expected = Error::UnsupportedVersion(version as u8);
        assert_eq!(refused(0, version), [Loss::Refused(expected)]);
    }
    let left_out = [Loss::Refused(Error::CrossPredictionLeftOut)];
    let expected = if cfg!(feature = "cross-prediction") { &[][..] } else { &left_out };
    assert_eq!(refused(1, 1), expected);
    let mut damaged = block(1, &uvs(&[1, 0, 48_000]));
    damaged[3] ^= 1;
    assert_eq!(losses(&events(&[payload(header(1, 0, 0, 0, 0, 0), &damaged)])), [Loss::Damaged]);
}

/// Nor is a block of an unknown odd type, at any place, or in a unit. With a
/// wrong check, it is damage.
#[test]
fn an_unknown_block_is_named() {
    let made = Made::new(4800, &[100]);
    let (preamble, unit) = (made.preamble.concat(), &made.units[0]);
    let odd = block(7, &[0]);
    let refused = Loss::Refused(Error::UnknownBlock(7));
    let sent =
        |parts: [&[u8]; 5]| events(&[payload(header(1, 0, 0, 0b1010, 5000, 0), &parts.concat())]);
    let mut damaged = odd.clone();
    damaged[2] ^= 1;
    for (odd, loss) in [(&odd, refused), (&damaged, Loss::Damaged)] {
        for parts in [
            [&odd[..], &preamble, unit, &[], &[]],
            [&preamble, odd, unit, &[], &[]],
            [&preamble, unit, odd, &[], &[]],
        ] {
            let got = sent(parts);
            assert_eq!((indices(&got), losses(&got)), (vec![0], vec![loss]));
        }
    }
    // In the unit, whose check is right.
    let head = head_of(&preamble);
    let payload = Blocks::after_head(unit, &head).next_block().unwrap().unwrap().payload;
    let odd = inside(opy_decoder::UnitFields::parse(payload, &head).unwrap().check, &odd);
    let unit = unit_of(&head, &[payload, &odd].concat());
    let got = sent([&preamble, &unit, &[], &[], &[]]);
    assert_eq!((indices(&got), losses(&got)), (vec![], vec![refused]));
}

/// `first` and UNIT say where blocks and units start.
#[test]
fn the_header_says_what_starts() {
    let (_, sent, starts) = three();
    let silent = |payload: &mut [u8]| {
        payload[FLAGS] &= !UNIT;
        payload[24..32].fill(0);
    };
    // The burst where unit 1 starts does not say so.
    let mut changed = sent.clone();
    change(&mut changed[starts[1]], silent);
    let got = events(&changed);
    assert_eq!(indices(&got), [0, 2]);
    assert_eq!(losses(&got), [Loss::Damaged, Loss::Samples { from: 4800, count: 4800 }]);
    // Nor that any block does.
    change(&mut changed[starts[1]], |header| header[14..16].fill(0xFF));
    let got = events(&changed);
    assert_eq!(indices(&got), [0, 2]);
    assert_eq!(losses(&got), [Loss::Damaged, Loss::Samples { from: 4800, count: 4800 }]);
    // `first` is that of a later block than the first.
    let mut changed = sent;
    change(&mut changed[starts[1]], |header| header[14] += 20);
    assert!(losses(&events(&changed)).contains(&Loss::Damaged));
}

/// The same where the two integers that open a block may be in two bursts: two
/// bytes of data per burst.
#[test]
fn an_opening_may_cross_bursts() {
    let settings = Settings { period: Some(22), ..Settings::new(wide(1, 8000), 1) };
    let mut crossed = 0;
    for size in 20..24 {
        let made = Made::new(4800, &[size, 30, 30]);
        let (bytes, _) = send(&made.bytes(), &settings);
        let sent = payloads(&bytes);
        let whole = events(&sent);
        assert_eq!((rebuilt(&whole), losses(&whole)), (made.bytes(), vec![]));
        for n in 0..sent.len() {
            let mut changed = sent.clone();
            let flagged = sent[n][FLAGS] & UNIT != 0;
            if !flagged && sent[n][14..16] == [0xFF, 0xFF] {
                continue;
            }
            // A burst that does not say that a unit starts, or says it wrongly.
            change(&mut changed[n], |header| {
                header[FLAGS] ^= UNIT;
                header[24..32].fill(0);
            });
            let got = events(&changed);
            assert_eq!(losses(&got)[0], Loss::Damaged, "{size}, burst {n}");
            assert_eq!(units(&got).len(), if flagged { 2 } else { 3 }, "{size}, burst {n}");
            crossed += usize::from(flagged && sent[n][14] == 1);
        }
    }
    assert!(crossed > 0);
}

/// Section 5: one grid of dates per epoch, and samples skipped at its start only.
#[test]
fn dates_stay_on_the_grid() {
    let (_, sent, starts) = three();
    for (at, by) in [(24, 120), (28, 50)] {
        let mut changed = sent.clone();
        change(&mut changed[starts[1]], |header| {
            let value = u32::from_le_bytes(header[at..at + 4].try_into().unwrap());
            header[at..at + 4].copy_from_slice(&(value + by).to_le_bytes());
        });
        let got = events(&changed);
        assert_eq!(indices(&got), [0, 2]);
        assert_eq!(losses(&got), [Loss::Misdated(1), Loss::Samples { from: 4800, count: 4800 }]);
    }
    // Units of 4801 samples at 48 kHz, on a carrier at 44.1 kHz.
    let made = Made::new(4801, &[100, 100]);
    let data = [made.preamble.concat(), made.units.concat()].concat();
    let mut burst = payload(header(1, 0, 0, 0b1010, 5000, 0), &data);
    change(&mut burst, |header| header[8..12].copy_from_slice(&44_100u32.to_le_bytes()));
    let got = events(&[burst]);
    assert_eq!((indices(&got), losses(&got)), (vec![0], vec![Loss::Misdated(1)]));
}

/// What a unit needs before it is given: a date at most 4 seconds ahead, a
/// sample to play, and PROGRAMME if the flag says that there is one.
#[test]
fn a_unit_is_given_only_when_it_can_be_played() {
    // Shorter than the unit size: `skip` is below its own length.
    let made = Made::cut(4800, &[(480, 10)]);
    let whole = [made.preamble.concat(), made.units.concat()].concat();
    let bare = [&made.preamble[0][..], &made.units[0]].concat();
    let cases = [
        (&whole, 0b1010, 960, 0, None),
        (&whole, 0b1010, 959, 0, Some(Loss::Late(0))),
        (&whole, 0b1010, 192_000, 0, None),
        (&whole, 0b1010, 192_001, 0, Some(Loss::Late(0))),
        (&whole, 0b1010, 5000, 479, None),
        (&whole, 0b1010, 5000, 480, Some(Loss::Misdated(0))),
        (&bare, 0b1000, 5000, 0, None),
        (&bare, 0b1010, 5000, 0, Some(Loss::NotConfigured)),
    ];
    for (data, flags, due, skip, loss) in cases {
        let got = events(&[payload(header(1, 0, 0, flags, due, skip), data)]);
        assert_eq!(losses(&got), loss.into_iter().collect::<Vec<_>>(), "{due}, {skip}");
        assert_eq!(units(&got).len(), usize::from(loss.is_none()));
    }
}

/// Section 5: a first date that cannot be right does not count for the others.
#[test]
fn an_impossible_date_sets_no_clock() {
    let (_, sent, starts) = three();
    let first = &sent[starts[0]];
    let due = i32::from_le_bytes(first[24..28].try_into().unwrap());
    let cases = [
        (-1, 0, Loss::Late(0)),
        (192_001, 0, Loss::Late(0)),
        // All of its samples skipped, and more, on dates that would do.
        (due - 4800, 4800, Loss::Misdated(0)),
        (due - 48_000, 48_000, Loss::Misdated(0)),
    ];
    for (due, skip, loss) in cases {
        let mut changed = sent.clone();
        change(&mut changed[starts[0]], |header| {
            header[24..28].copy_from_slice(&i32::to_le_bytes(due));
            header[28..32].copy_from_slice(&u32::to_le_bytes(skip));
        });
        let got = events(&changed);
        assert_eq!((indices(&got), losses(&got)), (vec![1, 2], vec![loss]), "{due}, {skip}");
    }
}

/// Nor does that of a unit that goes against HEAD, though its check is right.
#[test]
fn a_contradictory_unit_sets_no_clock() {
    // Units of 480, 480 and 479 samples: unit n is due 5000 + 480 n.
    let made = Made::new(480, &[60, 90, 10]);
    let [head, source, programme] = &made.preamble[..] else { unreachable!() };
    let parsed = head_of(head);
    let burst = |n: u32, date: i32, blocks: &[&[u8]]| {
        let due = date - 960 * n as i32;
        payload(header(1, n, 0, 0b1010, due, 0), &blocks.concat())
    };
    let [first, second, third] = &made.units[..] else { unreachable!() };
    let read = Blocks::after_head(first, &parsed).next_block().unwrap().unwrap().payload;
    // The number, the first sample, the count and `step_phase`, with their check.
    let fields = |fields: [u64; 4]| {
        let fields = uvs(&fields);
        let check = crc16_from(parsed.unit_checks.crc16, &fields);
        ([&fields[..], &check.to_le_bytes()].concat(), check)
    };
    let (right, check) = fields([0, 0, 480, 0]);
    let blocks = &read[right.len()..];
    assert_eq!([&right[..], blocks].concat(), read);
    // The blocks go with the fields, so that these alone are wrong.
    let with = |values: [u64; 4]| {
        let (fields, check) = fields(values);
        [fields, inside(check, blocks)].concat()
    };
    assert_eq!(with([0, 0, 480, 0]), read);
    let wrong = [
        with([0, 0, 0, 0]),
        with([0, 0, 481, 0]),
        with([0, 1 << 40, 1, 0]),
        with([0, 0, 480, 160]),
        // The check of the fields alone is wrong.
        [&uvs(&[0, 0, 480, 0]), &[0, 0][..], blocks].concat(),
        // No AUDIO, one too many, a block that a unit does not hold.
        right.clone(),
        [&right, blocks, blocks].concat(),
        [&right, blocks, &inside(check, programme)].concat(),
        vec![],
    ];
    let reasons = wrong.each_ref().map(|wrong| Unit::parse(wrong, &parsed).unwrap_err());
    let expected = [
        Error::InvalidUnitCount(0),
        Error::InvalidUnitCount(481),
        Error::InvalidUnitStart(1 << 40),
        Error::InvalidStepPhase(160),
        Error::Damaged(3),
        Error::MissingElement(0),
        Error::MisplacedBlock(5),
        Error::MisplacedBlock(2),
        Error::Truncated,
    ];
    assert_eq!(reasons, expected);
    for (n, (wrong, reason)) in wrong.iter().zip(reasons).enumerate() {
        // Its check is right: that is no damage.
        let refused = Loss::Refused(reason);
        let wrong = unit_of(&parsed, wrong);
        let (then, last) = (burst(1, 5480, &[second]), burst(2, 5960, &[third]));
        let given = |events: &[Event]| -> Vec<_> {
            units(events).iter().map(|unit| (unit.index, unit.due)).collect()
        };
        // Each in its burst.
        let start = burst(0, 5000, &[head, source, programme, &wrong]);
        let got = events(&[start, then, last.clone()]);
        assert_eq!(given(&got), [(1, 5480), (2, 5960)], "{n}");
        assert_eq!(losses(&got), [refused], "{n}");
        // PROGRAMME comes later.
        let start = burst(0, 5000, &[head, &wrong]);
        let got = events(&[start, burst(1, 5480, &[programme, second]), last.clone()]);
        assert_eq!(given(&got), [(1, 5480), (2, 5960)], "{n}");
        assert_eq!(losses(&got), [refused], "{n}");
        // All in one burst: the others have no date, until one is stated.
        let start = burst(0, 5000, &[head, source, programme, &wrong, second, third]);
        let got = events(&[start, burst(1, 5960, &[third])]);
        assert_eq!(given(&got), [(2, 5960)], "{n}");
        assert_eq!(losses(&got), [refused, Loss::Late(1), Loss::Late(2)], "{n}");
    }
    // A right one that comes before PROGRAMME dates the others.
    let got = events(&[burst(0, 5000, &[head, first, programme, second, third])]);
    let given: Vec<_> = units(&got).iter().map(|unit| (unit.index, unit.due)).collect();
    assert_eq!(given, [(1, 5480), (2, 5960)]);
    assert_eq!(losses(&got), [Loss::NotConfigured]);
}

/// Section 5: the 4 seconds count from the burst that a unit starts in, be it by
/// one byte, and its last burst ends before it is due.
#[test]
fn the_longest_delay_counts_from_the_first_burst() {
    let made = Made::new(4800, &[3000]);
    let (preamble, unit) = (made.preamble.concat(), &made.units[0]);
    for cut in [unit.len(), 1, 2000] {
        let bursts = if cut == unit.len() { 1 } else { 2 };
        for (due, given) in [
            (960 * bursts - 1, false),
            (960 * bursts, true),
            (192_000, true),
            (192_001, false),
            (192_000 + 960 * bursts, false),
        ] {
            let start = [&preamble[..], &unit[..cut]].concat();
            let mut sent = vec![payload(header(1, 0, 0, 0b1010, due, 0), &start)];
            if bursts == 2 {
                sent.push(payload(header(1, 1, 0xFFFF, 0b0010, 0, 0), &unit[cut..]));
            }
            let got = events(&sent);
            let expected = if given { (vec![0], vec![]) } else { (vec![], vec![Loss::Late(0)]) };
            assert_eq!((indices(&got), losses(&got)), expected, "{cut}, {due}");
        }
    }
}

/// Nothing goes on after END.
#[test]
fn an_epoch_stops_at_its_end() {
    let (_, sent, starts) = three();
    // The last unit is cut short by END.
    let mut changed = sent[..=starts[2]].to_vec();
    let last = changed.last_mut().unwrap();
    last.truncate(last.len() - 100);
    change(last, |header| header[FLAGS] |= 4);
    let got = events(&changed);
    assert_eq!(indices(&got), [0, 1]);
    assert_eq!(losses(&got), [Loss::Damaged, Loss::Samples { from: 9600, count: 4799 }]);
    // So is a block to be skipped, after the last unit.
    let mut changed = sent.clone();
    let part = &block(12, &[7; 50])[..20];
    let sequence = sent.len() as u32 - 1;
    *changed.last_mut().unwrap() = payload(header(1, sequence, 0, 0b0110, 0, 0), part);
    assert_eq!(losses(&events(&changed)), [Loss::Damaged]);
    // Data after END is ignored.
    let mut changed = sent.clone();
    changed.push(payload(header(1, sequence + 1, 0, 0b0010, 0, 0), &block(12, &[7; 50])));
    let got = events(&changed);
    assert_eq!(got[..got.len() - 1], events(&sent));
    assert_eq!(losses(&got), [Loss::AfterEnd]);
}

/// A burst cut short that claims more bytes than are left hides nothing.
#[test]
fn the_end_of_a_carrier_is_searched() {
    let file = Made::new(4800, &[100]).bytes();
    let (bytes, _) = send(&file, &Settings { lead_in: Some(1), ..Settings::new(NARROW, 1) });
    // 40 bytes of a burst of 60 000 bytes, on 32 channels.
    let mut claim = on_carrier(&[payload(header(9, 0, 0xFFFF, 0, 0, 0), &[])]);
    claim.truncate(40);
    claim[6..8].copy_from_slice(&60_000u16.to_le_bytes());
    claim[20] = 32;
    assert!(bytes.len() < 60_000);
    let mut deframer = Deframer::new();
    // And a burst cut short at the very end.
    deframer.push(&[&claim[..], &bytes, &claim[..30]].concat());
    assert_eq!(deframer.next_burst(), None);
    let found: Vec<_> = std::iter::from_fn(|| deframer.last_burst()).collect();
    assert_eq!(found[0].start, 40);
    let found: Vec<_> = found.into_iter().map(|burst| burst.payload).collect();
    assert_eq!(rebuilt(&events(&found)), file);
}
