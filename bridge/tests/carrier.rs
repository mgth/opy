// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright 2026 The OPY format authors

//! Bursts of IEC 61937: each payload gets the sound of its slot, in its time.

mod common;

use bridge_api::{FormatBridgeBox, RInputTransport, RProbeVerdict, RPushResult};
use common::bursts::*;
use common::format::writer::*;
use common::format::*;
use common::*;
use opy_bridge::library;
use opy_carrier::{stop, Carrier, Header, Settings, DATA_TYPE};
use opy_decoder::{Grid, System};

/// Every sample comes on its date, whatever the carrier, and nothing else does.
#[test]
fn a_file_is_heard_on_its_dates() {
    for name in playable() {
        let bytes = vector(name);
        let expected = decode(&bytes).unwrap();
        for (channels, delay) in [(2, None), (8, None), (8, Some(30_001)), (32, None)] {
            let carrier = Carrier { rate: 48_000, channels };
            let (sent, summary) = epoch(&bytes, Settings { delay, ..Settings::new(carrier, 1) });
            let results = play_bursts(&mut new_bridge(true), &all_whole(&sent));
            // The burst that completes the configuration comes before.
            let silent = results.iter().take_while(|result| result.frames.is_empty()).count();
            assert_eq!(silent, 6);
            assert!(results.iter().all(|result| result.error_message.is_empty()));
            let total = sent.len() * SLOT;
            let at = first_sound(&summary);
            assert!(heard(&results, 5) == placed(&expected, at, total), "{name}, {channels}");
            let frames = || results.iter().flat_map(|result| &result.frames);
            assert!(frames().all(|frame| frame.sample_count <= 480 && !frame.is_new_segment));
        }
    }
}

/// Carriers whose frames are not the samples, nor the slots whole numbers of
/// them.
#[test]
fn any_rate_keeps_the_time() {
    for (sample_rate, rate, period) in [
        (48_000, 192_000, None),
        (96_000, 48_000, None),
        (48_000, 44_160, None),
        (48_000, 48_000, Some(4799)),
        (44_100, 176_400, None),
        (192_000, 48_000, Some(77)),
    ] {
        let bytes = vector_at("plain", sample_rate, &[]);
        let expected = decode(&bytes).unwrap();
        let carrier = Carrier { rate, channels: 8 };
        let (sent, summary) = epoch(&bytes, Settings { period, ..Settings::new(carrier, 1) });
        let mut bridge = new_bridge(true);
        // `bounds` counts the samples before each slot; the first burst with data
        // is the one that completes the configuration.
        let samples = |frames: u64| (frames * sample_rate).div_ceil(rate.into()) as usize;
        let (mut out, mut first): (Samples, _) = (vec![Vec::new(); 5], None);
        for (n, payload) in sent.iter().enumerate() {
            let result = burst(&mut bridge, payload);
            assert_eq!(result.error_message.as_str(), "");
            if !result.frames.is_empty() {
                first.get_or_insert(n);
                let given = samples_of(&result.frames);
                let count =
                    samples(u64::from(summary.period) * (n as u64 + 1)) - samples_before(&out);
                let count = count - samples(u64::from(summary.period) * first.unwrap() as u64);
                assert!(given[0].len().abs_diff(count) <= 1, "{}, {count}", given[0].len());
                out.iter_mut().zip(given).for_each(|(out, given)| out.extend(given));
            }
        }
        let lead = (u64::from(rate) / 10).div_ceil(summary.period.into());
        let due = lead * u64::from(summary.period) + summary.delay;
        let at = samples(due) - samples(u64::from(summary.period) * first.unwrap() as u64);
        let heard = out[0].iter().position(|&sample| sample != 0).unwrap();
        let sound = expected[0].iter().position(|&sample| sample != 0).unwrap();
        assert!(heard.abs_diff(at + sound) <= 1, "{sample_rate}, {rate}: {heard}, {at} + {sound}");
        let at = heard - sound;
        assert!(out == placed(&expected, at, out[0].len()), "{sample_rate}, {rate}");
    }
}

fn samples_before(samples: &Samples) -> usize {
    samples[0].len()
}

/// A burst that does not come costs its slot, which the host fills, and the units
/// that it had a part of. One that comes damaged costs those units only. Time
/// does not move.
#[test]
fn a_lost_burst_moves_nothing() {
    let bytes = vector("filters");
    let expected = decode(&bytes).unwrap();
    let (sent, summary) = epoch(&bytes, Settings::new(USUAL, 1));
    let at = first_sound(&summary);
    let total = sent.len() * SLOT;
    let mut cases: Vec<Vec<(usize, Came)>> = Vec::new();
    for (n, payload) in sent.iter().enumerate() {
        cases.push(vec![(n, Came::Not)]);
        cases.push(vec![(n, Came::Damaged(payload.clone()))]);
    }
    for n in 10..sent.len() - 3 {
        let damaged = |n: usize| (n, Came::Damaged(sent[n].clone()));
        cases.push(vec![(n, Came::Not), damaged(n + 1), (n + 2, Came::Not)]);
        cases.push(vec![damaged(n), damaged(n + 1), (n + 2, Came::Not)]);
    }
    let mut played = 0;
    for case in cases {
        let mut bursts = all_whole(&sent);
        case.iter().for_each(|(n, came)| bursts[*n] = came.clone());
        let results = play_bursts(&mut new_bridge(false), &bursts);
        assert!(results.iter().all(|result| result.error_message.is_empty()));
        // The slots that the bridge gave, with the units that came.
        let units = arrived(&bursts);
        let mut whole = vec![vec![0; total]; 5];
        for (whole, expected) in whole.iter_mut().zip(&expected) {
            units.iter().cloned().flatten().for_each(|t| whole[at + t] = expected[t]);
        }
        let mut wanted = vec![vec![0; total]; 5];
        let mut missing = 0;
        for (n, came) in bursts.iter().enumerate() {
            // Before a good burst, nothing tells that others are missing: a
            // damaged one gets the sound of the slot after the last given.
            match came {
                Came::Whole(_) => missing = 0,
                Came::Damaged(_) => {}
                Came::Not => missing += 1,
            }
            if !results[n].frames.is_empty() {
                for (wanted, whole) in wanted.iter_mut().zip(&whole) {
                    let from = (n - missing) * SLOT;
                    wanted[n * SLOT..][..SLOT].copy_from_slice(&whole[from..from + SLOT]);
                }
            }
        }
        assert!(heard(&results, 5) == wanted);
        played += usize::from(units.len() == 5);
    }
    // Those without data, at both ends.
    assert!(played > 10, "{played}");
}

/// More damaged bursts than there were slots: what is held goes back to its date.
#[test]
fn bursts_too_many_are_caught_up() {
    let bytes = vector("plain");
    let expected = decode(&bytes).unwrap();
    let (sent, summary) = epoch(&bytes, Settings::new(USUAL, 1));
    let at = first_sound(&summary);
    let n = at / SLOT + 3;
    let mut bursts = all_whole(&sent);
    bursts.insert(n, Came::Damaged(sent[n].clone()));
    let heard = heard(&play_bursts(&mut new_bridge(false), &bursts), 5);
    // The slot too many has the next sound, and the next one is silent.
    for (heard, expected) in heard.iter().zip(placed(&expected, at, sent.len() * SLOT)) {
        assert_eq!(heard[..(n + 1) * SLOT], expected[..(n + 1) * SLOT]);
        assert!(heard[(n + 1) * SLOT..(n + 2) * SLOT].iter().all(|&sample| sample == 0));
        assert_eq!(heard[(n + 2) * SLOT..], expected[(n + 1) * SLOT..]);
    }
}

/// Section 5, a seek: what was held is dropped, and the first sample comes on its
/// date. Every slot has its samples meanwhile.
#[test]
fn a_seek_drops_what_is_held() {
    let bytes = vector("filters");
    let expected = decode(&bytes).unwrap();
    let (before, first) = epoch(&bytes, Settings::new(USUAL, 1));
    for (unit, skip) in [(0, 0), (1, 1), (2, 3333), (4, 1999)] {
        let settings = Settings { start: (unit, skip), flush: true, ..Settings::new(USUAL, 2) };
        let (after, second) = epoch(&bytes, settings);
        let cut = first_sound(&first) / SLOT + 4;
        let bursts = [&all_whole(&before)[..cut], &all_whole(&after)].concat();
        let results = play_bursts(&mut new_bridge(true), &bursts);
        let total = bursts.len() * SLOT;
        let start = unit as usize * 7000 + skip as usize;
        let mut wanted = placed(&expected, first_sound(&first), total);
        let rest: Samples = expected.iter().map(|samples| samples[start..].to_vec()).collect();
        let rest = placed(&rest, cut * SLOT + first_sound(&second), total);
        for (wanted, rest) in wanted.iter_mut().zip(rest) {
            wanted[cut * SLOT..].copy_from_slice(&rest[cut * SLOT..]);
        }
        assert!(heard(&results, 5) == wanted, "unit {unit}, {skip}");
        // The host forgets the last place once.
        let starts = results.iter().flat_map(|result| &result.frames);
        assert_eq!(starts.filter(|frame| frame.is_new_segment).count(), 1);
    }
    // A pause during which the carrier goes on.
    let cut = first_sound(&first) / SLOT + 4;
    let mut pause = Vec::new();
    stop(USUAL, None, 3, &mut pause).unwrap();
    let bursts = [&all_whole(&before)[..cut], &all_whole(&payloads(&pause))].concat();
    let results = play_bursts(&mut new_bridge(true), &bursts);
    assert!(samples_of(&results[cut].frames).concat().iter().all(|&sample| sample == 0));
}

/// A stream that cannot be played says why at every burst. After another one, the
/// slots stay silent, and the host hears of it in strict mode only.
#[test]
fn a_refused_stream_says_why() {
    let good = vector("plain");
    let mut head = Parts::of(&good).head;
    head[1] |= 1;
    let cross = file(&head, &[]);
    // Level 1 has 16 elements at most.
    let mut wide = head_payload(0, 480, 64, 480, 17);
    wide.push(1);
    let mut cases = vec![(file(&wide, &[]), true)];
    if !cfg!(feature = "cross-prediction") {
        cases.push((cross, true));
    }
    // More elements times samples than the bridge holds.
    cases.push((file(&head_payload(0, 192_000, 64, 0, 255), &[]), true));
    let [before, after] = [1, 2].map(|number| epoch(&good, Settings::new(USUAL, number)).0);
    for (file, refused) in cases {
        let bursts = |number| {
            [
                sealed([header(number, 0, 0, 0), file[4..].to_vec()].concat()),
                sealed(header(number, 1, 0xFFFF, 0)),
                sealed(header(number, 2, 0xFFFF, 0)),
            ]
        };
        assert!(Header::parse(&bursts(9)[0]).is_some());
        for strict in [false, true] {
            let mut bridge = new_bridge(strict);
            for payload in &bursts(9) {
                let result = burst(&mut bridge, payload);
                assert_eq!(!result.error_message.is_empty(), refused);
                assert!(result.frames.is_empty());
            }
            play_bursts(&mut bridge, &all_whole(&before));
            for payload in &bursts(10) {
                let result = burst(&mut bridge, payload);
                assert_eq!(!result.error_message.is_empty(), strict);
                let count: u32 = result.frames.iter().map(|frame| frame.sample_count).sum();
                assert_eq!(count as usize, SLOT);
            }
            // The next good one plays.
            let results = play_bursts(&mut bridge, &all_whole(&after));
            let sounds = results.iter().filter(|r| !r.error_message.is_empty()).count();
            assert_eq!(sounds, 0);
        }
    }
}

/// Bursts of another type are not for this bridge, and nor is a carrier entered
/// into on the way until its configuration comes again.
#[test]
fn only_its_own_bursts_are_taken() {
    let probe = library().probe();
    for (data_type, verdict) in
        [(DATA_TYPE, RProbeVerdict::Claim), (0x1D, RProbeVerdict::None), (1, RProbeVerdict::None)]
    {
        // The host keeps the first answer: a damaged payload is one of ours too.
        let answer = probe([1u8, 2, 3][..].into(), RInputTransport::Iec61937, data_type);
        assert_eq!((answer.verdict, answer.offset), (verdict, 0));
    }
    let (sent, _) = epoch(&vector("plain"), Settings::new(USUAL, 1));
    let mut bridge = new_bridge(true);
    let other = bridge.push_packet(sent[5][..].into(), RInputTransport::Iec61937, 0x1D);
    assert!(other.frames.is_empty() && !other.error_message.is_empty());
    assert!(!bridge.is_ready());
}

/// After a reset, nothing is given until a configuration comes. One that is
/// joined on the way is heard from the first unit whose configuration came.
#[test]
fn a_late_start_is_in_time() {
    let bytes = vector("filters");
    let expected = decode(&bytes).unwrap();
    let (sent, summary) = epoch(&bytes, Settings::new(USUAL, 1));
    let at = first_sound(&summary);
    let mut bridge = new_bridge(false);
    let mut played = 0;
    for start in 0..sent.len() {
        bridge.reset();
        let bursts = all_whole(&sent[start..]);
        let results = play_bursts(&mut bridge, &bursts);
        let mut wanted = vec![vec![0; bursts.len() * SLOT]; 5];
        let units = arrived(&bursts);
        for (wanted, expected) in wanted.iter_mut().zip(&expected) {
            for t in units.iter().cloned().flatten() {
                wanted[at + t - start * SLOT] = expected[t];
            }
        }
        assert!(heard(&results, 5) == wanted, "from burst {start}");
        played += units.len();
    }
    assert!(played > 60, "{played}");
}

#[test]
fn hostile_bursts_do_no_harm() {
    let objects = Grid { system: System::Cartesian, position: [1; 3], size: 1, gain: 1, scalar: 1 };
    let described = vector_at("plain", 48_000, &[block(2, &programme_bytes(&objects, 5))]);
    let sources = [
        epoch(&vector("plain"), Settings::new(USUAL, 1)).0,
        epoch(&described, Settings { flush: true, ..Settings::new(USUAL, 2) }).0,
        epoch(&vector("filters"), Settings::new(USUAL, 3)).0,
    ];
    play_hostile(&sources, &mut Random(11));
}

/// A stream that claims no level is refused in bursts too, unless the host asks for
/// it.
#[test]
fn a_level_is_asked_of_bursts_too() {
    let (sent, _) = epoch(&vector_at("plain", 48_000, &[]), Settings::new(USUAL, 1));
    let mut bridge = opy_bridge::new_bridge(false);
    let errors = |bridge: &mut FormatBridgeBox| {
        let results = sent.iter().map(|payload| burst(bridge, payload));
        results.filter(|result| !result.error_message.is_empty()).count()
    };
    assert!(errors(&mut bridge) > 0 && !bridge.is_ready());
    assert!(bridge.configure("without_level".into(), "try".into()));
    bridge.reset();
    assert!(errors(&mut bridge) == 0 && bridge.is_ready());
}

/// A packet without a byte is no burst, but the end of the stream: a host may give
/// such packets until nothing comes.
#[test]
fn an_empty_packet_gives_nothing() {
    let (sent, summary) = epoch(&vector("plain"), Settings::new(USUAL, 1));
    let mut bridge = new_bridge(true);
    let cut = first_sound(&summary) / SLOT + 2;
    play_bursts(&mut bridge, &all_whole(&sent[..cut]));
    let end = burst(&mut bridge, &[]);
    assert!(end.frames.is_empty() && end.error_message.is_empty());
    // Time has not moved.
    let next = samples_of(&burst(&mut bridge, &sent[cut]).frames);
    let whole = play_bursts(&mut new_bridge(true), &all_whole(&sent));
    assert!(next == samples_of(&whole[cut].frames));
}

/// A burst that comes twice costs its slot, and nothing else: the sound stops for that
/// long, then goes on (section 6). With FLUSH too, which has acted already.
#[test]
fn a_repeated_burst_costs_its_slot() {
    let bytes = vector("filters");
    let expected = decode(&bytes).unwrap();
    for flush in [false, true] {
        let settings = Settings { delay: Some(40_000), flush, ..Settings::new(USUAL, 1) };
        let (sent, summary) = epoch(&bytes, settings);
        let at = first_sound(&summary);
        for again in 0..sent.len() {
            for times in [1, 3] {
                let mut bursts = all_whole(&sent[..=again]);
                bursts.extend(all_whole(&vec![sent[again].clone(); times]));
                bursts.extend(all_whole(&sent[again + 1..]));
                let results = play_bursts(&mut new_bridge(true), &bursts);
                assert!(results.iter().all(|result| result.error_message.is_empty()));
                let mut wanted = vec![vec![0; sent.len() * SLOT]; 5];
                for (wanted, expected) in wanted.iter_mut().zip(&expected) {
                    wanted[at..][..expected.len()].copy_from_slice(expected);
                    let end = (again + 1) * SLOT;
                    wanted.splice(end..end, vec![0; times * SLOT]);
                }
                assert!(heard(&results, 5) == wanted, "burst {again}, {flush}, {times}");
            }
        }
    }
}

/// An output that plays its last bursts once more, in one file or across two that are
/// joined: silence for as long, nothing lost, and nothing heard twice. FLUSH, which has
/// acted, does not act again.
#[test]
fn bursts_that_come_again_drop_nothing() {
    let bytes = vector("filters");
    for flush in [false, true] {
        let first = Settings { delay: Some(40_000), flush, ..Settings::new(USUAL, 1) };
        let (mut sent, summary) = epoch(&bytes, Settings { drain: false, ..first });
        let join = Some(summary.join());
        let next = Settings { delay: Some(40_000), join, ..Settings::new(USUAL, 2) };
        sent.extend(epoch(&bytes, next).0);
        let whole = heard(&play_bursts(&mut new_bridge(true), &all_whole(&sent)), 5);
        for last in 0..sent.len() {
            for many in [2 + last % 2, 7] {
                let again = (last + 1).saturating_sub(many)..last + 1;
                let mut bursts = all_whole(&sent);
                let at = last + 1;
                bursts.splice(at..at, all_whole(&sent[again.clone()]));
                let mut wanted = whole.clone();
                for wanted in &mut wanted {
                    wanted.splice(at * SLOT..at * SLOT, vec![0; again.len() * SLOT]);
                }
                let results = play_bursts(&mut new_bridge(true), &bursts);
                assert!(heard(&results, 5) == wanted, "burst {last}, {flush}, {many}");
            }
            // Damaged the first time, when its slot is given all the same.
            if last > 0 {
                let mut bursts = all_whole(&sent);
                let damaged = [Came::Damaged(sent[last].clone()), bursts[last - 1].clone()];
                bursts.splice(last..last, damaged);
                let mut wanted = whole.clone();
                for wanted in &mut wanted {
                    wanted.splice((last + 1) * SLOT..(last + 1) * SLOT, vec![0; 2 * SLOT]);
                }
                let results = play_bursts(&mut new_bridge(false), &bursts);
                assert!(heard(&results, 5) == wanted, "damaged burst {last}, {flush}");
            }
        }
    }
}

/// FLUSH drops what is held, whichever burst of the epoch comes first.
#[test]
fn flush_acts_on_any_burst() {
    let bytes = vector("filters");
    let (sent, summary) = epoch(&bytes, Settings::new(USUAL, 1));
    let cut = first_sound(&summary) / SLOT + 2;
    for (flush, first) in [(true, 0), (true, 1), (false, 0), (false, 1)] {
        let next = epoch(&bytes, Settings { flush, ..Settings::new(USUAL, 2) }).0;
        let mut bridge = new_bridge(true);
        play_bursts(&mut bridge, &all_whole(&sent[..cut]));
        let slot = samples_of(&burst(&mut bridge, &next[first]).frames);
        let silent = slot.iter().flatten().all(|&sample| sample == 0);
        assert_eq!(silent, flush, "{first}");
    }
}

/// What each packet gives and says, and whether the first frame begins a segment.
fn told(results: &mut [RPushResult]) -> (Vec<(Vec<String>, String)>, bool) {
    let first = results.iter_mut().flat_map(|result| result.frames.iter_mut()).next().unwrap();
    let segment = std::mem::take(&mut first.is_new_segment);
    let all = results.iter().map(|result| (text(&result.frames), result.error_message.to_string()));
    (all.collect(), segment)
}

/// Longer than what one packet gives.
fn silences() -> Vec<u8> {
    const COUNT: u64 = 960_000;
    let elements: Vec<_> = (0..12).map(|element| audio(element, &[])).collect();
    let units = (0..4).map(|n| unit(n, n * COUNT, COUNT, 0, &elements));
    file(&head_payload(0, COUNT, 64, 0, 12), &units.collect::<Vec<_>>())
}

/// Bursts after bytes, without a reset: nothing of what the bytes left waiting, in doubt
/// or refused is in them. But the host hears of another stream.
#[test]
fn bursts_after_bytes_begin_afresh() {
    let bytes = vector_at("plain", 48_000, &[block(2, &programme())]);
    // Without FLUSH: what an epoch before had left would play first.
    let (sent, _) = epoch(&bytes, Settings { flush: false, ..Settings::new(USUAL, 2) });
    let play = |bridge: &mut _| play_bursts(bridge, &all_whole(&sent));
    let expected = told(&mut play(&mut new_bridge(true)));
    assert!(!expected.1 && expected.0.iter().all(|(_, error)| error.is_empty()));

    let other = vector("filters");
    let cuts = cuts(&other);
    let mut damaged = other[4..].to_vec();
    damaged[4] ^= 1;
    let cases = [
        ("whole", other.clone()),
        ("cut", other[..cuts[3] + 50].to_vec()),
        ("cut header", [&other[..], &other[..9]].concat()),
        ("doubt", [&other[..], &damaged].concat()),
        ("lost header", [&other[..], b"OPY1", &damaged].concat()),
        ("only a lost header", [&b"OPY1"[..], &damaged].concat()),
        ("defect", [&other[..cuts[3]], &other[cuts[1]..cuts[2]]].concat()),
        ("long", silences()),
    ];
    let (last, summary) = epoch(&other, Settings::new(USUAL, 1));
    let last = all_whole(&last[..first_sound(&summary) / SLOT + 3]);
    for (strict, last) in [(false, &[][..]), (true, &[]), (false, &last), (true, &last)] {
        for (name, before) in &cases {
            let mut bridge = new_bridge(strict);
            let heard = !play_bursts(&mut bridge, last).is_empty();
            let given = !push(&mut bridge, before).frames.is_empty() || heard;
            let results = told(&mut play(&mut bridge));
            assert!(results.0 == expected.0, "{name}, {strict}");
            assert_eq!(results.1, given, "{name}, {strict}");
        }
    }
}

/// Bytes after bursts, the same. The end of bytes says nothing after bursts.
#[test]
fn bytes_after_bursts_begin_afresh() {
    let whole = vector_at("plain", 48_000, &[block(2, &programme())]);
    let last = cuts(&whole).into_iter().rev().nth(1).unwrap();
    let play = |bridge: &mut _, bytes: &[u8]| -> Vec<_> {
        bytes.chunks(500).chain([&[][..]]).map(|piece| push(bridge, piece)).collect()
    };
    let (sent, summary) = epoch(&vector("filters"), Settings::new(USUAL, 1));
    let half = first_sound(&summary) / SLOT + 3;
    let mut damaged = all_whole(&sent[..half]);
    damaged[half - 1] = Came::Damaged(sent[half - 1].clone());
    // The second programme waits for another packet.
    let two = [&vector("filters")[..], &whole].concat();
    // Its blocks come at the wrong time, under right checks.
    let refused = sealed([header(9, 0, 0, 0), block(8, &[0; 20])].concat());
    let cases = [
        ("whole", all_whole(&sent)),
        ("no sound yet", all_whole(&sent[..3])),
        ("sound waits", all_whole(&sent[..half])),
        ("damaged", damaged),
        ("refused", [&all_whole(&sent[..half])[..], &[Came::Whole(refused)]].concat()),
    ];
    for strict in [false, true] {
        for bytes in [&whole[..], &whole[..last], &whole[..last + 20]] {
            let expected = told(&mut play(&mut new_bridge(strict), bytes));
            assert!(!expected.1);
            for (name, before) in &cases {
                for bytes_before in [&[][..], &whole[..last + 20], &silences(), &two] {
                    let mut bridge = new_bridge(strict);
                    let mut given = !push(&mut bridge, bytes_before).frames.is_empty();
                    let results = play_bursts(&mut bridge, before);
                    given |= results.iter().any(|result| !result.frames.is_empty());
                    let poses = bridge.fixed_channel_poses().len();
                    let end = push(&mut bridge, &[]);
                    assert!(end.frames.is_empty() && end.error_message.is_empty(), "{name}");
                    assert_eq!(bridge.fixed_channel_poses().len(), poses, "{name}");
                    let results = told(&mut play(&mut bridge, bytes));
                    assert!(results.0 == expected.0, "{name}, {strict}");
                    assert_eq!(results.1, given, "{name}, {strict}");
                }
            }
        }
    }
}

/// Nothing was given since the reset: no segment begins, whatever came before it.
#[test]
fn no_segment_begins_after_a_reset() {
    let file = vector_at("plain", 48_000, &[block(2, &programme())]);
    let other = vector("filters");
    let header = cuts(&file)[2];
    let (sent, _) = epoch(&file, Settings::new(USUAL, 1));
    for (bytes, back) in [(0, 0), (sent.len(), header), (1, 0), (1, header)] {
        let mut bridge = new_bridge(true);
        assert!(!push(&mut bridge, &file).frames[0].is_new_segment);
        sent[..bytes].iter().for_each(|payload| drop(burst(&mut bridge, payload)));
        assert!(push(&mut bridge, &file[..back]).frames.is_empty());
        bridge.reset();
        assert!(!push(&mut bridge, &file).frames[0].is_new_segment, "{bytes}, {back}");
        // Nor for another description, which begins one without a reset.
        bridge.reset();
        assert!(!push(&mut bridge, &other).frames[0].is_new_segment, "{bytes}, {back}");
        assert!(push(&mut bridge, &file).frames[0].is_new_segment, "{bytes}, {back}");
    }
}

/// Why the last file was refused says nothing of the next one, even if its first packet
/// ends inside `OPY1`.
#[test]
fn an_old_refusal_is_not_that_of_another_file() {
    let file = vector_at("plain", 48_000, &[block(2, &programme())]);
    let (sent, _) = epoch(&file, Settings::new(USUAL, 1));
    let expected = {
        let mut bridge = new_bridge(true);
        (push(&mut bridge, &file), samples_of(&push(&mut bridge, &[]).frames)).0
    };
    for (bursts, strict) in [(0, false), (0, true), (1, false), (1, true), (9, false)] {
        for shown in 1..=4 {
            // The stream claims no level.
            let mut bridge = opy_bridge::new_bridge(strict);
            assert!(!push(&mut bridge, &file).error_message.is_empty());
            // Another packet of the same one says so again.
            assert!(!push(&mut bridge, &[7]).error_message.is_empty());
            sent[..bursts].iter().for_each(|payload| drop(burst(&mut bridge, payload)));
            if bursts == 0 {
                bridge.reset();
            }
            assert!(bridge.configure("without_level".into(), "try".into()));
            let result = push(&mut bridge, &file[..shown]);
            assert!(result.error_message.is_empty(), "{shown}: {}", result.error_message);
            let result = push(&mut bridge, &file[shown..]);
            assert!(result.error_message.is_empty(), "{shown}: {}", result.error_message);
            assert!(samples_of(&result.frames) == samples_of(&expected.frames));
        }
    }
}

/// Why the last bursts were refused says nothing of the next ones, even damaged.
#[test]
fn an_old_refusal_is_not_that_of_new_bursts() {
    let file = vector_at("plain", 48_000, &[block(2, &programme())]);
    let (sent, _) = epoch(&file, Settings::new(USUAL, 1));
    let mut damaged = sent[0].clone();
    damaged[20] ^= 1;
    for reset in [false, true] {
        // The stream claims no level.
        let mut bridge = opy_bridge::new_bridge(false);
        let refused = |bridge: &mut _, payload| !burst(bridge, payload).error_message.is_empty();
        assert!(!refused(&mut bridge, &damaged));
        assert!(sent.iter().any(|payload| refused(&mut bridge, payload)));
        assert!(refused(&mut bridge, &damaged));
        match reset {
            true => bridge.reset(),
            false => drop(push(&mut bridge, &file)),
        }
        assert!(!refused(&mut bridge, &damaged), "{reset}");
    }
}
