// SPDX-License-Identifier: Apache-2.0
// Copyright 2026 The OPY format authors

//! What the sender writes, against IEC61937.md.

mod common;

use common::*;
use opy_carrier::{stop, Carrier, Error, File, Header, Join, Sender, Settings, MAX_BLOCK};
use opy_decoder::{crc16, Head};
use std::cell::RefCell;
use std::io::{Cursor, Read, Seek, SeekFrom};
use std::rc::Rc;

/// Section 3, byte by byte.
#[test]
fn a_burst_is_what_the_text_says() {
    let file = Made::new(4800, &[100, 50]);
    let settings = Settings { lead_in: Some(1), ..Settings::new(NARROW, 0x0102_0304) };
    let (carrier, delay) = send(&file.bytes(), &settings);
    // 20 ms of 2 channels.
    let slot = 960 * 4;
    assert_eq!(delay, 960);
    let empty = [
        &[0x72, 0xF8, 0x1F, 0x4E, 0x1E, 0, 34, 0][..],
        b"OPY0",
        &[0, 0b0010, 0xC0, 0x03, 0x80, 0xBB, 0, 0, 2, 0, 0xFF, 0xFF],
        &[4, 3, 2, 1, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0],
    ]
    .concat();
    assert_eq!(carrier[..40], empty);
    assert_eq!(carrier[40..42], crc16(&empty[8..]).to_le_bytes());
    assert!(carrier[42..slot].iter().all(|&byte| byte == 0));

    // Burst 1: the whole preamble of the file and its first unit, due one
    // delay later.
    let data = [file.preamble.concat(), file.units[0].clone()].concat();
    let second = &carrier[slot..2 * slot];
    assert_eq!(second[6..8], (data.len() as u16 + 34).to_le_bytes());
    assert_eq!(second[13], 0b1010);
    assert_eq!(second[22..24], [0, 0]);
    assert_eq!(second[28..40], [1, 0, 0, 0, 0xC0, 3, 0, 0, 0, 0, 0, 0]);
    assert_eq!(second[40..40 + data.len()], data);

    // Unit 1 may leave 100 ms after unit 0: burst 6. HEAD and PROGRAMME come
    // again before it.
    let last = &carrier[6 * slot..];
    assert_eq!(last[13], 0b1010);
    let copy = [&file.preamble[0][..], &file.preamble[2], &file.units[1]].concat();
    assert_eq!(last[40..40 + copy.len()], copy);
    // It is due at burst 7, and lasts until burst 11, the last one.
    assert_eq!(carrier.len(), 12 * slot);
    let flags: Vec<_> = carrier.chunks(slot).skip(7).map(|slot| slot[13]).collect();
    assert_eq!(flags, [0b0010, 0b0010, 0b0010, 0b0010, 0b0110]);

    // Without them if the next file follows: the last burst holds the unit.
    let (short, _) = send(&file.bytes(), &Settings { drain: false, ..settings });
    assert_eq!(short.len(), 7 * slot);
    assert_eq!(short[6 * slot + 13], 0b1110);
}

/// Section 2: the largest unit that a carrier takes in one second.
#[test]
fn the_largest_unit_of_each_carrier() {
    let table = [
        (wide(2, 48_000), 189_900),
        (wide(8, 48_000), 765_900),
        (wide(2, 192_000), 765_900),
        (wide(16, 48_000), 1_533_900),
        (wide(32, 48_000), 3_069_900),
        (wide(8, 192_000), 3_069_900),
    ];
    for (carrier, room) in table {
        // What goes with the coded data: found with a unit of a like size.
        let trial = Made::new(48_000, &[room - 1000]);
        let around = trial.bytes().len() - 4 - (room - 1000);
        for (size, seconds) in [(room - around, 1.0), (room - around + 1, 1.02)] {
            let file = Made::new(48_000, &[size]).bytes();
            let (bytes, delay) = send(&file, &Settings::new(carrier, 1));
            assert_eq!(delay as f64 / f64::from(carrier.rate), seconds, "{carrier:?}");
            assert_eq!(stream(&bytes), file[4..]);
        }
    }
}

/// A unit longer than its own duration uses the time that others leave.
#[test]
fn a_peak_borrows_the_time_of_its_neighbours() {
    let file = Made::new(48_000, &[1000, 900_000, 1000, 1000]).bytes();
    let (bytes, delay) = send(&file, &Settings::new(USUAL, 1));
    assert!(delay > 48_000 && delay < 60_000, "{delay}");
    assert_eq!(stream(&bytes), file[4..]);
    // Never ending peaks do not fit.
    let file = Made::new(48_000, &[900_000; 30]).bytes();
    let mut file = File::open(Cursor::new(file)).unwrap();
    let error = Sender::new(&mut file, Settings::new(USUAL, 1)).unwrap_err();
    assert!(matches!(error, Error::CarrierTooNarrow { channels: Some(9..=10), .. }));
}

/// A refusal says what would do, or that nothing would.
#[test]
fn a_refusal_gives_a_width_that_works() {
    let bytes = Made::new(48_000, &[1_000_000; 20]).bytes();
    let mut file = File::open(Cursor::new(&bytes)).unwrap();
    let mut refused =
        |channels| match Sender::new(&mut file, Settings::new(wide(channels, 48_000), 1)) {
            Err(Error::CarrierTooNarrow { channels, .. }) => Some(channels.unwrap()),
            other => other.map(|_| None).unwrap(),
        };
    let width = refused(2).unwrap();
    assert_eq!(refused(width), None);
    assert_eq!(refused(width - 1), Some(width));

    // 8 MB per second: 256 channels at 8000 Hz take half of that.
    let bytes = Made::new(48_000, &[8_000_000; 6]).bytes();
    let mut file = File::open(Cursor::new(&bytes)).unwrap();
    let error = Sender::new(&mut file, Settings::new(wide(2, 8000), 1)).unwrap_err();
    assert!(matches!(error, Error::CarrierTooNarrow { channels: None, .. }), "{error:?}");
}

/// A period asked for that is too long limits every width: the refusal names it.
#[test]
fn a_refusal_names_the_period() {
    // 65 535 bytes per 100 ms, 0.6 MB per second, whatever the width.
    let bytes = Made::new(48_000, &[1_000_000; 20]).bytes();
    let mut file = File::open(Cursor::new(&bytes)).unwrap();
    let usual = Settings::new(wide(16, 48_000), 1);
    let long = Settings { period: Some(4800), ..usual.clone() };
    let error = Sender::new(&mut file, long).unwrap_err();
    assert!(matches!(error, Error::CarrierTooNarrow { period: 4800, channels: None, .. }));
    let message = error.to_string();
    assert!(message.contains("bursts of 4800 frames") && message.contains("shorter period"));
    assert!(Sender::new(&mut file, usual).is_ok());
}

/// Section 5: after a seek near the end of a unit, the next one follows at
/// once, and the delay covers both.
#[test]
fn a_seek_counts_what_is_skipped() {
    let bytes = Made::new(48_000, &[460_000; 3]).bytes();
    let mut file = File::open(Cursor::new(&bytes)).unwrap();
    let settings = Settings { start: (0, 43_200), flush: true, ..Settings::new(USUAL, 1) };
    let delay = Sender::new(&mut file, settings).unwrap().summary().delay;
    // Three units take 1820 ms, and the third is due 1100 ms after the first.
    assert!((53_760..=48_000 + 43_200 + 2 * 960).contains(&delay), "{delay}");
}

/// Section 5: many files without a gap. The delay stays the one wanted, to
/// within a slot, whatever is left over at each join.
#[test]
fn joins_do_not_pile_up_delay() {
    // The last unit is one sample short, so joins drift against the slots.
    let long = Made::new(48_000, &[100_000; 5]).bytes();
    let short = Made::new(4800, &[150_000]).bytes();
    let (mut join, mut slots, mut played) = (None, 0, None);
    for (n, bytes) in [&long, &long, &long, &short, &long, &long, &long, &long].iter().enumerate() {
        let mut file = File::open(Cursor::new(bytes)).unwrap();
        let settings =
            Settings { delay: Some(48_000), drain: false, join, ..Settings::new(USUAL, n as u32) };
        let mut sender = Sender::new(&mut file, settings).unwrap();
        let summary = sender.summary();
        // The short file takes longer to send than to play: after it there is
        // less time than wanted, but enough.
        let wanted = if n == 4 { summary.least_delay..48_000 } else { 48_000..48_960 };
        assert!(wanted.contains(&summary.delay), "file {n}: {}", summary.delay);
        let mut out = Vec::new();
        while sender.next_slot(&mut out).unwrap() {}
        assert_eq!(out.len() as u64, summary.slots * summary.slot_bytes as u64);
        let samples = if bytes.len() == short.len() { 4799 } else { 239_999 };
        let ends = slots * 960 + summary.ends;
        assert!(played.map_or(true, |played| ends == played + samples), "file {n}");
        slots += summary.slots;
        (join, played) = (Some(summary.join()), Some(ends));
    }

    // A delay wanted that is too short for the file, but the time left makes
    // it long enough: 2459 frames, after three slots without data.
    let before = Join { left: 0, sample_rate: 48_000, carrier: USUAL, period: 960, epoch: 0 };
    let join = |left| Some(Join { left, ..before });
    let two_slots = Made::new(4800, &[20_000]).bytes();
    let mut file = File::open(Cursor::new(&two_slots)).unwrap();
    let usual = Settings { delay: Some(1500), ..Settings::new(USUAL, 1) };
    let settings = Settings { join: join(5339), ..usual.clone() };
    let summary = Sender::new(&mut file, settings).unwrap().summary();
    assert_eq!((summary.delay, summary.least_delay), (2459, 1920));
    // As few of them as the file needs, if the delay wanted would leave less.
    let settings = Settings { join: join(4379), delay: Some(500), ..usual.clone() };
    assert_eq!(Sender::new(&mut file, settings).unwrap().summary().delay, 2459);
    // Another sample rate: the epoch before has to be played to its end.
    let settings = Settings {
        join: Some(Join { sample_rate: 44_100, ..join(5339).unwrap() }),
        ..usual.clone()
    };
    let error = Sender::new(&mut file, settings).unwrap_err();
    assert!(matches!(error, Error::JoinRate { before: 44_100, after: 48_000 }), "{error:?}");
    // Another carrier, after a file sent on this one: the time left is counted
    // in its frames, and an output opened again leaves a gap.
    let settings = Settings { delay: Some(4800), drain: false, ..usual.clone() };
    let left = Some(Sender::new(&mut file, settings).unwrap().summary().join());
    for carrier in [Carrier { rate: 96_000, ..USUAL }, Carrier { channels: 16, ..USUAL }] {
        let settings = Settings { join: left, carrier, epoch: 2, ..usual.clone() };
        let error = Sender::new(&mut file, settings).err();
        let Some(Error::JoinCarrier { before, after }) = error else { panic!("{error:?}") };
        assert_eq!((before, after), (USUAL, carrier));
    }

    // Too little time for the file: no such join.
    let mut file = File::open(Cursor::new(&long)).unwrap();
    let settings = Settings { join: join(960), ..Settings::new(USUAL, 1) };
    let error = Sender::new(&mut file, settings).unwrap_err();
    assert!(matches!(error, Error::DelayTooShort { delay: 960, .. }), "{error:?}");
    let settings = Settings { join: join(u64::MAX), ..Settings::new(USUAL, 1) };
    assert!(matches!(Sender::new(&mut file, settings), Err(Error::EpochTooLong)));
}

/// Sections 3 to 5: what a join without a gap cannot change, and what goes
/// against it.
#[test]
fn a_join_goes_on_with_the_same_carrier() {
    let bytes = Made::new(4800, &[1000; 2]).bytes();
    let mut file = File::open(Cursor::new(&bytes)).unwrap();
    // Bursts of 10 ms, not the usual 20.
    let first = Settings { period: Some(480), delay: Some(4800), ..Settings::new(USUAL, 1) };
    let first = Settings { drain: false, ..first };
    let join = Some(Sender::new(&mut file, first).unwrap().summary().join());
    let next = Settings { join, ..Settings::new(USUAL, 2) };
    // The period stays, if nothing is said or if it is said again.
    for period in [None, Some(480)] {
        let settings = Settings { period, ..next.clone() };
        let mut sender = Sender::new(&mut file, settings).unwrap();
        assert_eq!(sender.summary().period, 480);
        let mut out = Vec::new();
        sender.next_slot(&mut out).unwrap();
        let (header, _) =
            Header::parse(&out[8..][..usize::from(out[6]) | usize::from(out[7]) << 8]).unwrap();
        assert_eq!((header.period, out.len()), (480, 480 * 16));
    }
    let mut refused = |settings| Sender::new(&mut file, settings).unwrap_err();
    let error = refused(Settings { period: Some(960), ..next.clone() });
    assert!(matches!(error, Error::JoinPeriod { before: 480, after: 960 }), "{error:?}");
    for (settings, why) in [
        (Settings { flush: true, ..next.clone() }, "FLUSH"),
        (Settings { start: (1, 0), ..next.clone() }, "first sample"),
        (Settings { start: (0, 1), ..next.clone() }, "first sample"),
        (Settings { epoch: 1, ..next.clone() }, "number"),
    ] {
        let error = refused(settings);
        assert!(matches!(error, Error::InvalidJoin(_)), "{error:?}");
        assert!(error.to_string().contains(why), "{error}");
    }
}

/// The delay of a join stays within 4 seconds: one slot more without data, or no
/// join if that leaves too little.
#[test]
fn a_join_stays_under_the_longest_delay() {
    // 4 seconds wanted, and 4970 ms left.
    let (left, carrier) = (238_560, USUAL);
    let join = Some(Join { left, sample_rate: 48_000, carrier, period: 960, epoch: 0 });
    let settings = Settings { delay: Some(192_000), join, ..Settings::new(USUAL, 1) };
    let bytes = Made::new(48_000, &[1000]).bytes();
    let mut file = File::open(Cursor::new(&bytes)).unwrap();
    assert_eq!(Sender::new(&mut file, settings.clone()).unwrap().summary().delay, 191_520);
    // More than the ceiling wanted: as if it were the ceiling.
    let more = Settings { delay: Some(480_000), ..settings.clone() };
    assert_eq!(Sender::new(&mut file, more).unwrap().summary().delay, 191_520);
    // 200 slots of 20 ms: only a delay of 4 seconds will do.
    let bytes = Made::new(48_000, &[3_060_000]).bytes();
    let mut file = File::open(Cursor::new(&bytes)).unwrap();
    let error = Sender::new(&mut file, settings).unwrap_err();
    let expected = matches!(error, Error::DelayTooShort { delay: 191_520, needed: 192_000 });
    assert!(expected, "{error:?}");
}

/// Counts the bytes that are read from it.
struct Counted(Cursor<Vec<u8>>, usize);

impl Read for Counted {
    fn read(&mut self, out: &mut [u8]) -> std::io::Result<usize> {
        let count = self.0.read(out)?;
        self.1 += count;
        Ok(count)
    }
}

impl Seek for Counted {
    fn seek(&mut self, to: SeekFrom) -> std::io::Result<u64> {
        self.0.seek(to)
    }
}

/// Small blocks do not have the same bytes read again and again: a file is read
/// once to find its units, and once to send them.
#[test]
fn a_file_is_read_twice_at_most() {
    let made = Made::new(100, &[40; 2]);
    let (preamble, small) = (made.preamble.concat(), block(12, &[]).repeat(10_000));
    let [first, second] = &made.units[..] else { unreachable!() };
    let bytes = |parts: [&[u8]; 5]| [&b"OPY1"[..], &parts.concat()].concat();
    let files = [
        bytes([&preamble, &small, first, second, &[]]),
        bytes([&preamble, first, &small, second, &[]]),
        bytes([&preamble, first, second, &small, &[]]),
        Made::new(100, &[40; 3000]).bytes(),
        // Longer than a buffer, and not.
        Made::new(4800, &[5000; 50]).bytes(),
        Made::new(4800, &[9000; 50]).bytes(),
    ];
    for (n, bytes) in files.into_iter().enumerate() {
        let most = bytes.len() + (1 << 14);
        let mut input = Counted(Cursor::new(bytes), 0);
        let mut file = File::open(&mut input).unwrap();
        let mut sender = Sender::new(&mut file, Settings::new(USUAL, 1)).unwrap();
        let mut out = Vec::new();
        while sender.next_slot(&mut out).unwrap() {}
        let sent = input.1;
        input.1 = 0;
        File::open(&mut input).unwrap();
        assert!(input.1 <= most, "file {n}: {} to open it", input.1);
        assert!(sent <= 2 * most, "file {n}: {sent} in all, for {most}");
    }
}

/// Of a large unit, opening a file reads the start alone.
#[test]
fn units_are_not_read_to_find_them() {
    let made = Made::new(48_000, &[1_000_000; 4]);
    let mut input = Counted(Cursor::new(made.bytes()), 0);
    assert_eq!(File::open(&mut input).unwrap().units(), 4);
    assert!(input.1 < 100_000, "{}", input.1);
}

/// 2^22 units, whether HEAD states the length or not.
#[test]
fn the_units_are_counted() {
    let head = head(1, 4800, 0, 0);
    let parsed = Head::parse(&head).unwrap();
    let mut bytes = [&b"OPY1"[..], &block(1, &head)].concat();
    let audio = block(5, &[0, 1]);
    for index in 0..1 << 22 {
        bytes.extend(unit(&parsed, [index, index, 1, 0], &audio));
    }
    assert_eq!(File::open(Cursor::new(&bytes)).unwrap().units(), 1 << 22);
    bytes.extend(unit(&parsed, [1 << 22, 1 << 22, 1, 0], &audio));
    assert!(matches!(File::open(Cursor::new(&bytes)), Err(Error::TooLarge(_))));
}

/// An unknown odd type is not one that is known and out of its place, wherever
/// it comes.
#[test]
fn an_unknown_block_is_not_a_misplaced_one() {
    let made = Made::new(4800, &[100; 2]);
    let preamble = made.preamble.concat();
    for code in [1, 2, 4, 5, 6, 7, 9, 10, 11, 14, 16, 129] {
        let odd = block(code, &[0]);
        let units = &made.units;
        for place in 0..3 {
            let mut parts = [&b"OPY1"[..], &preamble, &units[0], &units[1]].to_vec();
            parts.insert(place + 2, &odd);
            let error = File::open(Cursor::new(parts.concat())).err();
            match error {
                Some(Error::Stream(opy_decoder::Error::UnknownBlock(got))) => {
                    assert_eq!((got, code % 2), (code, 1), "place {place}")
                }
                Some(Error::Stream(opy_decoder::Error::MisplacedBlock(got))) => {
                    assert!(
                        got == code && [1, 2, 4, 5, 6, 10, 14, 16].contains(&code),
                        "{code}, {place}"
                    )
                }
                // SOURCE has its place before the units.
                None => assert_eq!((code, place), (10, 0)),
                error => panic!("{code}, {place}: {error:?}"),
            }
        }
    }
}

/// Limits hold before anything is read, whatever the size of the file.
#[test]
fn a_file_past_the_limits_is_refused_unread() {
    let made = Made::new(4800, &[100]);
    let preamble = made.preamble.concat();
    let unit = &made.units[0];
    let limit = MAX_BLOCK as u64;
    let cases = [
        // SOURCE, and a block to be skipped, before the first unit.
        [&preamble[..], &uvs(&[10, 1 << 40])].concat(),
        [&preamble[..], &uvs(&[12, limit - 100])].concat(),
        // A unit, and blocks around one.
        [&preamble[..], &uvs(&[3, limit])].concat(),
        [&preamble[..], unit, &uvs(&[12, limit])].concat(),
        [&preamble[..], unit, &uvs(&[12, (1 << 32) - 8])].concat(),
    ];
    for start in cases {
        let start = [&b"OPY1"[..], &start].concat();
        let mut file = Sparse { start, size: 1 << 41, at: 0, read: 0 };
        assert!(matches!(File::open(&mut file), Err(Error::TooLarge(_))));
        assert!(file.read < 1 << 16, "{}", file.read);
    }
    // More units than the index takes.
    let file = [&b"OPY1"[..], &block(1, &head(1, 4800, 1 << 40, 0))].concat();
    assert!(matches!(File::open(Cursor::new(file)), Err(Error::TooLarge(_))));
}

/// The limit of 16 MiB counts what is sent, the copy of the configuration
/// included, from wherever the sender starts.
#[test]
fn the_limit_counts_the_copies() {
    let made = Made::new(48_000, &[100, 100, 100]);
    let copy = made.preamble[0].len() + made.preamble[2].len();
    // 16 MiB from the end of unit 0 to that of unit 1.
    let room = MAX_BLOCK - copy - made.units[1].len();
    let opened = |over: usize, after: usize| {
        let mut blocks = vec![b"OPY1".to_vec(), made.preamble.concat()];
        for (n, unit) in made.units.iter().enumerate() {
            blocks.push(unit.clone());
            if n == after {
                // Type 12, a length on four bytes, and the check.
                blocks.push(block(12, &noise(room - 7 + over, 3)));
            }
        }
        File::open(Cursor::new(blocks.concat()))
    };
    // Before unit 1, and after the last one, with which it is sent.
    for after in [0, 2] {
        let mut file = opened(0, after).unwrap();
        for start in [(0, 0), (1, 5), (2, 0)] {
            let settings = Settings { start, ..Settings::new(wide(64, 192_000), 1) };
            assert!(Sender::new(&mut file, settings).is_ok());
        }
        assert!(matches!(opened(1, after), Err(Error::TooLarge(_))), "after unit {after}");
    }
    // Before unit 0 stands all that opens the file.
    let room = MAX_BLOCK - made.preamble.concat().len() - made.units[0].len();
    for over in [0, 1] {
        let skipped = block(12, &noise(room - 7 + over, 3));
        let blocks = [&made.preamble.concat()[..], &skipped, &made.units.concat()].concat();
        let file = File::open(Cursor::new([&b"OPY1"[..], &blocks].concat()));
        assert_eq!(file.is_ok(), over == 0);
    }
}

/// A file joined by a program that does not know the format: the units coded
/// with other settings do not belong to its HEAD, and are not sent.
#[test]
fn a_unit_of_another_stream_is_not_sent() {
    let mut made = Made::new(4800, &[100, 200]);
    let mut other = made.clone();
    other.set_head(&head(4800, 2400, 9599, 0));
    made.units[1] = other.units[1].clone();
    // Its first fields are enough to tell, before anything is sent.
    let error = File::open(Cursor::new(made.bytes())).unwrap_err();
    assert!(matches!(error, Error::Stream(opy_decoder::Error::Damaged(3))), "{error:?}");
}

/// The units of a file follow each other, and agree with what HEAD states.
#[test]
fn a_file_that_contradicts_itself_is_refused() {
    use opy_decoder::Error::*;
    let refused = |head_payload: &[u8], fields: [[u64; 4]; 2]| {
        let head = Head::parse(head_payload).unwrap();
        let mut bytes = [&b"OPY1"[..], &block(1, head_payload)].concat();
        fields.iter().for_each(|&fields| bytes.extend(unit(&head, fields, &block(5, &[0, 1]))));
        match File::open(Cursor::new(bytes)) {
            Ok(file) => {
                assert_eq!((file.units(), file.samples()), (2, fields[1][1] + fields[1][2]));
                None
            }
            Err(Error::Stream(error)) => Some(error),
            Err(error) => panic!("{error:?}"),
        }
    };
    let first = [0, 0, 4800, 0];
    let stated = |total, largest_unit| head(4800, 4800, total, largest_unit);
    for total in [0, 4900] {
        assert_eq!(refused(&stated(total, 0), [first, [1, 4800, 100, 0]]), None);
    }
    let cases = [
        ([2, 4800, 100, 0], InvalidUnitIndex(2)),
        ([1, 4799, 100, 0], InvalidUnitStart(4799)),
        ([1, 4801, 99, 0], InvalidUnitStart(4801)),
        ([1, 4800, 0, 0], InvalidUnitCount(0)),
        ([1, 4800, 4801, 0], InvalidUnitCount(4801)),
        ([1, 4800, 101, 0], InvalidUnitCount(101)),
        ([1, 4800, 99, 0], Truncated),
    ];
    for (second, error) in cases {
        assert_eq!(refused(&stated(4900, 0), [first, second]), Some(error), "{second:?}");
    }
    // 2 + 8 + 5 bytes, and the check, are in the largest of these.
    let size = unit(&Head::parse(&stated(0, 0)).unwrap(), [1, 4800, 100, 0], &block(5, &[0, 1]));
    let size = size.len() as u64;
    assert_eq!(refused(&stated(0, size), [first, [1, 4800, 100, 0]]), None);
    let error = Some(UnitLargerThanStated(size));
    assert_eq!(refused(&stated(0, size - 1), [first, [1, 4800, 100, 0]]), error);
}

/// A level that the file does not keep to: 20 units in one second at level 1.
#[test]
fn a_file_past_its_level_is_refused() {
    for (count, kept) in [(2400, true), (2399, false)] {
        let mut made = Made::cut(2400, &[(count, 10); 21]);
        let head = [head(2400, 2400, 0, 0), vec![1]].concat();
        made.set_head(&head);
        let file = File::open(Cursor::new(made.bytes()));
        assert_eq!(file.is_ok(), kept);
        let limit = opy_decoder::Error::LevelExceeded(opy_decoder::Limit::UnitsPerSecond);
        assert!(kept || matches!(file, Err(Error::Stream(error)) if error == limit));
    }
    // PROGRAMME and SOURCE take at most 65 536 bytes at level 1, whole: the
    // last one has 6 more than its payload.
    let mut made = Made::new(4800, &[10]);
    made.set_head(&[head(4800, 4800, 0, 0), vec![1]].concat());
    let room = 65_536 - made.preamble[1..].concat().len();
    for over in [0, 1] {
        let source = block(10, &noise(room - 6 + over, 3));
        // A block to be skipped does not count.
        let source = [source, block(12, &noise(1000, 4))].concat();
        let bytes = [&b"OPY1"[..], &made.preamble.concat(), &source, &made.units[0]].concat();
        let file = File::open(Cursor::new(bytes));
        assert_eq!(file.is_ok(), over == 0);
        let limit = opy_decoder::Error::LevelExceeded(opy_decoder::Limit::ConfigurationBytes);
        assert!(over == 0 || matches!(file, Err(Error::Stream(error)) if error == limit));
    }
}

/// Section 4: HEAD and PROGRAMME come again before a unit that ends more than
/// 100 ms after the start of the last one that had them.
#[test]
fn copies_follow_the_time_and_not_the_number_of_units() {
    // Units start at 0, 4800, 4900, 9599, 9600, 14 400, 16 800, 19 199, 23 999.
    let lasts = [4800, 100, 4699, 1, 4800, 2400, 2399, 4800, 9];
    assert_eq!(copies(&lasts, 0), [0, 1, 4, 5, 7, 8]);
    // Just under 100 ms, and four in 100 ms.
    assert_eq!(copies(&[4799, 4799, 4799, 9], 0), [0, 1, 2, 3]);
    assert_eq!(copies(&[1200; 10], 0), [0, 4, 8]);
    // The time goes from the start of the epoch.
    assert_eq!(copies(&[1200; 10], 1), [0, 4, 8]);
}

/// The units of these lengths that are sent right after a copy, counted from the
/// one that the epoch starts from.
fn copies(lasts: &[u64], from: u64) -> Vec<usize> {
    let lasts = lasts.iter();
    let made = Made::cut(4800, &lasts.map(|&count| (count, 50)).collect::<Vec<_>>());
    let settings = Settings { start: (from, 0), ..Settings::new(USUAL, 1) };
    let (carrier, _) = send(&made.bytes(), &settings);
    let sent: Vec<_> =
        payloads(&carrier).iter().flat_map(|p| p[32..p.len() - 2].to_vec()).collect();
    let mut told = Vec::new();
    let (mut after_head, mut n) = (false, 0);
    let head = head_of(&sent);
    let mut blocks = opy_decoder::Blocks::after_head(&sent, &head);
    while let Some(block) = blocks.next_block().unwrap() {
        after_head |= block.code == 1;
        if block.code == 3 {
            if std::mem::take(&mut after_head) {
                told.push(n);
            }
            n += 1;
        }
    }
    assert_eq!(n, made.units.len() - from as usize);
    told
}

/// Blocks that belong before the first unit, or inside one.
#[test]
fn a_block_out_of_place_is_refused() {
    let made = Made::new(4800, &[100, 100]);
    for code in [2, 4, 5, 6, 7, 10, 12, 14, 16] {
        let added = block(code, &[0, 1]);
        let units = [&made.units[0][..], &added, &made.units[1]].concat();
        let file =
            File::open(Cursor::new([&b"OPY1"[..], &made.preamble.concat(), &units].concat()));
        let misplaced = match code {
            7 => opy_decoder::Error::UnknownBlock(code),
            _ => opy_decoder::Error::MisplacedBlock(code),
        };
        match file {
            Ok(_) => assert_eq!(code, 12),
            Err(Error::Stream(error)) => assert_eq!(error, misplaced),
            Err(error) => panic!("{error:?}"),
        }
    }
}

/// Integers may take more bytes than they need.
#[test]
fn padded_integers_are_read() {
    let long = |value: u8| [&[value | 0x80][..], &[0x80; 7], &[0]].concat();
    let made = Made::new(100, &[10]);
    let head = head_of(&made.preamble[0]);
    let mut payload = [0, 0, 99, 0].map(long).concat();
    let check = opy_decoder::crc16_from(head.unit_checks.crc16, &payload);
    payload.extend(check.to_le_bytes());
    payload.extend(inside(check, &block(5, &[0, 1])));
    let mut unit = [long(3), long(payload.len() as u8), payload].concat();
    unit.extend(opy_decoder::crc32_after(head.unit_checks.crc32, &unit).to_le_bytes());
    let bytes = [&b"OPY1"[..], &made.preamble.concat(), &unit].concat();
    let (carrier, _) = send(&bytes, &Settings::new(USUAL, 1));
    assert_eq!(rebuilt(&receive(&carrier, 1 << 20)), bytes);
}

/// The blocks after the only unit are sent with it, after all that opens the
/// file: SOURCE counts too, which no copy repeats.
#[test]
fn the_limit_counts_all_of_a_file_of_one_unit() {
    let made = Made::new(4800, &[100]);
    let room = MAX_BLOCK - made.preamble.concat().len() - made.units[0].len();
    for over in [0, 1] {
        // Type 12, a length on four bytes, and the check.
        let after = block(12, &noise(room - 7 + over, 3));
        let file = File::open(Cursor::new([made.bytes(), after].concat()));
        assert_eq!(file.is_ok(), over == 0);
        assert!(over == 0 || matches!(file, Err(Error::TooLarge(_))));
    }
}

/// What a unit weighs is that of its block, not of those sent with it.
#[test]
fn the_longest_unit_is_that_of_its_block() {
    let made = Made::new(4800, &[100, 300]);
    let skipped = block(12, &noise(5000, 3));
    let blocks = [&skipped[..], &made.units[0], &skipped, &made.units[1], &skipped].concat();
    let bytes = [&b"OPY1"[..], &made.preamble.concat(), &blocks].concat();
    assert_eq!(File::open(Cursor::new(bytes)).unwrap().longest_unit(), made.units[1].len());
}

/// `first` is right with a million small blocks.
#[test]
fn many_small_blocks_are_found() {
    let made = Made::new(48_000, &[100]);
    let small = block(12, &[]).repeat(1_000_000);
    let bytes = [&b"OPY1"[..], &made.preamble.concat(), &small, &made.units[0]].concat();
    let (carrier, _) = send(&bytes, &Settings::new(wide(16, 48_000), 1));
    let opening = made.preamble.concat().len();
    let unit = bytes.len() - 4 - made.units[0].len();
    let mut at = 0;
    for slot in carrier.chunks(960 * 32) {
        let length = usize::from(u16::from_le_bytes([slot[6], slot[7]]));
        let (header, data) = Header::parse(&slot[8..][..length]).unwrap();
        if at >= opening && !data.is_empty() {
            // Every fourth byte starts a block.
            let first = (4 - (at - opening) % 4) % 4;
            assert_eq!(header.first, Some(first as u16), "byte {at}");
            assert_eq!(header.flags.unit, at + data.len() > unit);
        }
        at += data.len();
    }
    assert_eq!(at, bytes.len() - 4);
}

/// The smallest slot allowed holds a pause, and nothing else.
#[test]
fn a_slot_may_hold_a_header_alone() {
    let carrier = wide(1, 8000);
    let mut out = Vec::new();
    stop(carrier, Some(21), 7, &mut out).unwrap();
    assert_eq!(out.len(), 42);
    let (header, data) = Header::parse(&out[8..]).unwrap();
    assert!(header.flags.flush && header.flags.end && data.is_empty());
    assert!(stop(carrier, Some(20), 7, &mut out).is_err());

    let bytes = Made::new(4800, &[1]).bytes();
    let mut file = File::open(Cursor::new(bytes)).unwrap();
    let settings = Settings { period: Some(21), ..Settings::new(wide(1, 8000), 1) };
    assert!(matches!(Sender::new(&mut file, settings), Err(Error::InvalidCarrier("period"))));
}

/// A header that contradicts itself is refused, though its check is right.
#[test]
fn a_header_must_agree_with_itself() {
    let parsed = |flags: u8, first: u16, due: i32, skip: u32, data: &[u8]| {
        let mut out = Vec::from(*b"OPY0");
        out.extend([0, flags, 0xC0, 3, 0x80, 0xBB, 0, 0, 8, 0]);
        out.extend(first.to_le_bytes());
        out.extend([0; 8]);
        out.extend(due.to_le_bytes());
        out.extend(skip.to_le_bytes());
        out.extend(data);
        let check = crc16(&out);
        out.extend(check.to_le_bytes());
        Header::parse(&out).is_some()
    };
    assert!(parsed(0, 0xFFFF, 0, 0, &[]));
    assert!(parsed(8, 0, -5, 3, &[1]));
    // Reserved flags are ignored.
    assert!(parsed(0xF0, 0xFFFF, 0, 0, &[]));
    assert!(!parsed(0, 0xFFFF, 1, 0, &[]));
    assert!(!parsed(0, 0, 0, 1, &[1]));
    assert!(!parsed(8, 0xFFFF, 0, 0, &[1]));
}

/// `sequence` never wraps.
#[test]
fn an_epoch_has_no_more_bursts_than_are_counted() {
    let mut made = Made::new(960_000, &[1; 36_000]);
    // 120 seconds per unit at 8000 Hz: 50 days.
    let total = 960_000 * 36_000 - 1;
    made.set_head(&uvs(&[1, 0, 8000, 24, 960_000, 4800, 160, total, 0, 1, 0, 0]));
    let mut file = File::open(Cursor::new(made.bytes())).unwrap();
    let settings = Settings { period: Some(8), ..Settings::new(wide(8, 8000), 1) };
    assert!(matches!(Sender::new(&mut file, settings), Err(Error::EpochTooLong)));
}

/// The usual period fits every carrier allowed, and the usual lead-in lasts
/// 100 ms, or one burst more.
#[test]
fn every_carrier_has_a_usual_period() {
    let file = Made::new(48_000, &[100]).bytes();
    for rate in [8000, 48_000, 192_000, 384_000, 768_000] {
        for channels in [1, 2, 8, 64, 128, 256] {
            let mut file = File::open(Cursor::new(&file)).unwrap();
            let sender = Sender::new(&mut file, Settings::new(wide(channels, rate), 1));
            let period = u32::from(sender.unwrap().summary().period);
            assert!((rate / 1000..=rate / 50).contains(&period), "{channels} at {rate}");
        }
    }
    for carrier in [USUAL, wide(64, 48_000), wide(8, 768_000)] {
        let (bytes, _) = send(&file, &Settings::new(carrier, 1));
        let (header, _) = Header::parse(&bytes[8..][..34]).unwrap();
        let slot = usize::from(header.period) * carrier.frame_bytes();
        let empty = bytes.chunks(slot).take_while(|slot| slot[6..8] == [34, 0]).count();
        let frames = empty * usize::from(header.period);
        assert!(frames >= carrier.rate as usize / 10, "{carrier:?}: {frames}");
    }
}

/// Many units far apart: the time that lies between them costs nothing.
#[test]
fn idle_slots_are_not_walked() {
    let file = Made::new(960_000, &[1; 40_000]).bytes();
    let mut file = File::open(Cursor::new(&file)).unwrap();
    let settings = Settings { period: Some(48), ..Settings::new(USUAL, 1) };
    // 800 million slots.
    assert_eq!(Sender::new(&mut file, settings).unwrap().summary().delay, 48);
}

/// The blocks of the file go through unchanged, whatever the sizes.
#[test]
fn the_stream_is_the_blocks_of_the_file() {
    for (unit, sizes) in [(48_000, vec![90_000, 10, 200_000, 5]), (4800, vec![700, 0, 9000])] {
        let file = Made::new(unit, &sizes).bytes();
        for carrier in [wide(3, 48_000), USUAL, wide(64, 48_000), wide(8, 192_000)] {
            let (bytes, _) = send(&file, &Settings::new(carrier, 1));
            assert_eq!(stream(&bytes), file[4..], "{carrier:?}");
        }
    }
}

#[test]
fn what_cannot_be_sent_is_refused() {
    let bytes = Made::new(4801, &[100, 100]).bytes();
    let refused = |settings: Settings| {
        let mut file = File::open(Cursor::new(&bytes)).unwrap();
        Sender::new(&mut file, settings).map(|_| ()).unwrap_err()
    };
    let usual = Settings::new(USUAL, 1);
    assert!(matches!(refused(Settings::new(wide(8, 44_100), 1)), Error::FractionalUnit));
    // At half the sample rate, a unit must start on an even sample.
    for (first, sent) in [(4800, true), (4799, false)] {
        let bytes = Made::cut(4800, &[(first, 100), (4800, 100)]).bytes();
        let mut file = File::open(Cursor::new(&bytes)).unwrap();
        let sender = Sender::new(&mut file, Settings::new(wide(16, 24_000), 1));
        assert_eq!(sender.is_ok(), sent);
        assert!(sent || matches!(sender, Err(Error::FractionalUnit)));
    }
    for carrier in [wide(0, 48_000), wide(257, 48_000), wide(2, 7999), wide(2, 768_001)] {
        assert!(matches!(refused(Settings::new(carrier, 1)), Error::InvalidCarrier(_)));
    }
    for period in [0, 47, 4801] {
        let settings = Settings { period: Some(period), ..usual.clone() };
        assert!(matches!(refused(settings), Error::InvalidCarrier("period")));
    }
    for start in [(2, 0), (1, 4800), (0, 4801), (u64::MAX, 0)] {
        assert!(matches!(refused(Settings { start, ..usual.clone() }), Error::InvalidStart));
    }
    let settings = Settings { delay: Some(4 * 48_000 + 1), ..usual };
    assert!(matches!(refused(settings), Error::InvalidCarrier("delay")));

    // A file cut anywhere, and one damaged anywhere.
    for length in 0..bytes.len() {
        assert!(File::open(Cursor::new(&bytes[..length])).is_err(), "{length} bytes");
    }
    for at in 0..bytes.len() {
        let mut damaged = bytes.clone();
        damaged[at] ^= 0x10;
        let Ok(mut file) = File::open(Cursor::new(&damaged)) else { continue };
        let Ok(mut sender) = Sender::new(&mut file, Settings::new(USUAL, 1)) else { continue };
        let mut out = Vec::new();
        let error = loop {
            match sender.next_slot(&mut out) {
                Ok(true) => {}
                Ok(false) => break None,
                Err(error) => break Some(error),
            }
        };
        assert!(matches!(error, Some(Error::Stream(_))), "byte {at}: {error:?}");
        assert!(matches!(sender.next_slot(&mut out), Ok(false)));
    }
}

/// Section 4: HEAD comes again after 100 ms at most, or before every unit if they
/// are longer.
#[test]
fn copies_come_every_tenth_of_a_second() {
    for unit in [160, 480, 1700, 2401, 4700, 4799, 4800, 4801] {
        let made = Made::new(unit, &[50; 40]);
        let carrier = send(&made.bytes(), &Settings::new(USUAL, 1)).0;
        let mut data = Vec::new();
        for payload in payloads(&carrier) {
            data.extend_from_slice(&payload[32..payload.len() - 2]);
        }
        let mut since = 0;
        for start in block_starts(&data) {
            match data[start] {
                1 => since = 0,
                3 => {
                    assert!(since == 0 || since + unit <= 4800, "{unit}: {since}");
                    since += unit;
                }
                _ => {}
            }
        }
    }
}

/// What is left of an epoch ends on a whole frame, never before its last sample.
#[test]
fn an_epoch_ends_on_a_whole_frame() {
    let mut made = Made::new(44_100, &[2000]);
    // 44 099 samples: 47 998.9 frames.
    made.set_head(&uvs(&[1, 0, 44_100, 24, 44_100, 4410, 160, 44_099, 0, 1, 0, 0]));
    let bytes = made.bytes();
    let mut file = File::open(Cursor::new(&bytes)).unwrap();
    let settings = Settings { drain: false, ..Settings::new(USUAL, 1) };
    let summary = Sender::new(&mut file, settings).unwrap().summary();
    assert_eq!((summary.ends, summary.join().left), (53_759, 47_999));

    // What a seek passes over is not played.
    let bytes = Made::new(48_000, &[2000; 2]).bytes();
    let mut file = File::open(Cursor::new(&bytes)).unwrap();
    let start = (0, 40_000);
    let settings = Settings { start, lead_in: Some(0), ..Settings::new(USUAL, 1) };
    let summary = Sender::new(&mut file, settings).unwrap().summary();
    assert_eq!(summary.ends, summary.delay + 55_999);
}

/// 100 ms of bursts without data, or a little more if P does not divide it.
#[test]
fn the_lead_in_lasts_long_enough() {
    let made = Made::new(4800, &[100; 2]);
    for (period, count) in [(1000, 5), (960, 5), (4800, 1), (4799, 2)] {
        let settings = Settings { period: Some(period), ..Settings::new(USUAL, 1) };
        let (carrier, _) = send(&made.bytes(), &settings);
        let empty = payloads(&carrier).iter().take_while(|payload| payload.len() == 34).count();
        assert_eq!(empty, count, "{period}");
    }
}

/// A file that changes once it is open.
struct Shared(Rc<RefCell<Cursor<Vec<u8>>>>);

impl Read for Shared {
    fn read(&mut self, out: &mut [u8]) -> std::io::Result<usize> {
        self.0.borrow_mut().read(out)
    }
}

impl Seek for Shared {
    fn seek(&mut self, to: SeekFrom) -> std::io::Result<u64> {
        self.0.borrow_mut().seek(to)
    }
}

/// Each unit is verified again when it is sent: these have right checks, and the
/// size of those that they replace.
#[test]
fn units_come_in_order() {
    // The second one that comes, and what it says that it is.
    let cases = [
        ([2, 4800, 4800, 0], opy_decoder::Error::InvalidUnitIndex(2)),
        ([1, 4801, 4800, 0], opy_decoder::Error::InvalidUnitStart(4801)),
        ([1, 4800, 4799, 0], opy_decoder::Error::InvalidUnitCount(4799)),
    ];
    for (fields, expected) in cases {
        let mut made = Made::new(4800, &[20_000; 3]);
        let shared = Rc::new(RefCell::new(Cursor::new(made.bytes())));
        let mut file = File::open(Shared(shared.clone())).unwrap();
        let head = head_of(&made.preamble[0]);
        let read = opy_decoder::Blocks::after_head(&made.units[1], &head).next_block();
        // After four fields of 1, 2, 2 and 1 bytes, and their check.
        let blocks = read.unwrap().unwrap().payload[8..].to_vec();
        let changed = unit(&head, fields, &blocks);
        assert_eq!(changed.len(), made.units[1].len());
        made.units[1] = changed;
        *shared.borrow_mut().get_mut() = made.bytes();

        let mut sender = Sender::new(&mut file, Settings::new(USUAL, 1)).unwrap();
        let mut out = Vec::new();
        let error = loop {
            match sender.next_slot(&mut out) {
                Ok(more) => assert!(more, "all of it was sent"),
                Err(error) => break error,
            }
        };
        assert!(matches!(error, Error::Stream(error) if error == expected), "{error:?}");
    }
}

/// A payload has room in its slot, after the preamble.
#[test]
fn a_payload_fits_its_slot() {
    let slot = 960 * 16;
    let parsed = |length: usize| {
        let bytes = payload(header(1, 0, 0xFFFF, 0, 0, 0), &vec![0; length - 34]);
        Header::parse(&bytes).is_some()
    };
    assert!(parsed(slot - 8));
    assert!(!parsed(slot - 7));
}

/// A SOURCE names sources of the PROGRAMME: there is one, before it or after.
#[test]
fn a_source_needs_a_programme() {
    let made = Made::new(4800, &[100; 2]);
    let [head, source, programme] = &made.preamble[..] else { unreachable!() };
    let open = |blocks: &[&Vec<u8>]| {
        let blocks: Vec<u8> = blocks.iter().flat_map(|block| block.to_vec()).collect();
        File::open(Cursor::new([&b"OPY1"[..], &blocks, &made.units.concat()].concat())).err()
    };
    assert!(open(&[head, source, programme]).is_none());
    assert!(open(&[head, programme, source]).is_none());
    assert!(open(&[head]).is_none());
    let error = open(&[head, source]);
    let missing = matches!(error, Some(Error::Stream(opy_decoder::Error::MissingProgramme)));
    assert!(missing, "{error:?}");
}

/// Nor does a unit hold a SOURCE or a MOTION without one.
#[test]
fn a_unit_may_need_a_programme() {
    let made = Made::new(4800, &[100]);
    let head = head_of(&made.preamble[0]);
    for (code, payload) in [(10, vec![0, 0, 0]), (4, vec![0])] {
        let blocks = [block(5, &[0, 1]), block(code, &payload)].concat();
        let unit = unit(&head, [0, 0, 4799, 0], &blocks);
        for programme in [true, false] {
            let kept = &made.preamble[..if programme { 3 } else { 1 }];
            let bytes = [&b"OPY1"[..], &kept.concat(), &unit].concat();
            let mut file = File::open(Cursor::new(bytes)).unwrap();
            let mut sender = Sender::new(&mut file, Settings::new(USUAL, 1)).unwrap();
            let mut out = Vec::new();
            let error = loop {
                match sender.next_slot(&mut out) {
                    Ok(true) => {}
                    Ok(false) => break None,
                    Err(error) => break Some(error),
                }
            };
            let missing =
                matches!(error, Some(Error::Stream(opy_decoder::Error::MissingProgramme)));
            assert_eq!((error.is_none(), missing), (programme, !programme), "{code}: {error:?}");
        }
    }
}

/// The blocks after the last unit are sent whole, or it is said that they are
/// not there any more.
#[test]
fn a_file_cut_while_it_is_sent_is_refused() {
    let made = Made::new(4800, &[20_000; 2]);
    let whole = [made.bytes(), block(12, &noise(100, 3))].concat();
    let shared = Rc::new(RefCell::new(Cursor::new(whole)));
    let mut file = File::open(Shared(shared.clone())).unwrap();
    *shared.borrow_mut().get_mut() = made.bytes();
    let mut sender = Sender::new(&mut file, Settings::new(USUAL, 1)).unwrap();
    let mut out = Vec::new();
    let error = loop {
        match sender.next_slot(&mut out) {
            Ok(more) => assert!(more, "all of it was sent"),
            Err(error) => break error,
        }
    };
    assert!(matches!(error, Error::Stream(opy_decoder::Error::Truncated)), "{error:?}");
}
