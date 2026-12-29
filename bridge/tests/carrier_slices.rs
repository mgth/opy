// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright 2026 The OPY format authors

//! From units in slices to bursts of IEC 61937, and back.

mod common;

use bridge_api::{FormatBridgeBox, RDecodedFrame};
use common::bursts::*;
use common::format::*;
use common::*;
use opy_carrier::Settings;

fn sent() -> Vec<Vec<u8>> {
    epoch(&vector("filters"), Settings::new(USUAL, 1)).0
}

fn play_all(bridge: &mut FormatBridgeBox, sent: &[Vec<u8>]) -> Vec<RDecodedFrame> {
    sent.iter().flat_map(|payload| burst(bridge, payload).frames).collect()
}

fn play_whole(bridge: &mut FormatBridgeBox, units: &[&[u8]]) -> Vec<RDecodedFrame> {
    let mut frames = Vec::new();
    for unit in units {
        let whole = push(bridge, unit).frames;
        // The last one is shorter.
        assert!([7000, 2000].contains(&whole.iter().map(|frame| frame.sample_count).sum()));
        frames.extend(whole);
    }
    frames
}

/// What the host has not asked for when bursts come is not heard later, neither among
/// them nor after them. And it has to ask again, as after a reset.
#[test]
fn bursts_drop_what_is_held() {
    let (file, sent) = (vector("plain"), sent());
    let (header, units) = header_and_units(&file);
    for given in 1..=2 {
        let (mut bridge, mut other) = (new_bridge(false), new_bridge(false));
        push(&mut bridge, header);
        push(&mut other, header);
        push(&mut bridge, &[]);
        // The second unit comes too early, and waits.
        for unit in &units[..given] {
            assert!(!push(&mut bridge, unit).frames.is_empty());
            push(&mut other, unit);
        }
        let frames = play_all(&mut bridge, &sent);
        assert!(!frames.is_empty() && frames[0].is_new_segment);
        assert!(text(&frames) == text(&play_all(&mut other, &sent)), "{given} given");

        let frames = play_whole(&mut bridge, &units[given..]);
        assert!(text(&frames) == text(&play_whole(&mut other, &units[given..])), "{given} given");

        // And once more, with a request.
        let frames = play_all(&mut bridge, &sent);
        assert!(text(&frames) == text(&play_all(&mut other, &sent)), "{given} given");
        push(&mut bridge, header);
        push(&mut other, header);
        assert!(push(&mut bridge, &[]).frames.is_empty());
        let slices = play_in_slices(&mut bridge, &units);
        assert!(slices.len() > units.len());
        assert!(text(&joined(slices)) == text(&play_whole(&mut other, &units)), "{given} given");
    }
}

/// The units after it would be read with another one.
#[test]
fn bursts_do_not_drop_a_header_that_waits() {
    let (first, second) = (vector("plain"), vector("filters"));
    let (header, units) = header_and_units(&first);
    let (new_header, new_units) = header_and_units(&second);
    let (mut bridge, mut other) = (new_bridge(false), new_bridge(false));
    push(&mut bridge, header);
    push(&mut bridge, &[]);
    push(&mut bridge, units[0]);
    push(&mut bridge, new_header);
    for packet in [header, units[0], new_header] {
        push(&mut other, packet);
    }
    let sent = sent();
    assert!(text(&play_all(&mut bridge, &sent)) == text(&play_all(&mut other, &sent)));
    for unit in &new_units {
        let frames = push(&mut bridge, unit).frames;
        assert!(!frames.is_empty());
        assert!(text(&frames) == text(&push(&mut other, unit).frames));
    }
}

/// An empty packet asks for slices right after a header only: not for one that came
/// before bursts, and not as a burst.
#[test]
fn an_empty_packet_among_bursts_asks_for_nothing() {
    let (file, sent) = (vector("plain"), sent());
    let (header, units) = header_and_units(&file);
    for bursts in [&sent[..1], &sent[..], &[vec![]]] {
        for empty in [false, true] {
            let mut bridge = new_bridge(false);
            push(&mut bridge, header);
            play_all(&mut bridge, bursts);
            // After an empty burst, which changes nothing, it would ask.
            if empty && !bursts[0].is_empty() {
                for _ in 0..2 {
                    let result = push(&mut bridge, &[]);
                    assert!(result.frames.is_empty() && result.error_message.is_empty());
                }
            }
            play_whole(&mut bridge, &units);
        }
    }
}

/// Nor does an empty burst among slices change anything.
#[test]
fn an_empty_burst_drops_nothing() {
    let file = vector("plain");
    let (header, units) = header_and_units(&file);
    let play = |bursts: bool| {
        let mut bridge = new_bridge(false);
        let mut frames = Vec::new();
        for packet in
            [&[header, &[]][..], &units[..1], &[&[], &[]], &units[1..2], &[&[][..]; 9]].concat()
        {
            frames.extend(push(&mut bridge, packet).frames);
            if bursts {
                assert!(burst(&mut bridge, &[]).frames.is_empty());
            }
        }
        frames
    };
    assert_eq!(samples_of(&play(false))[0].len(), 14_000);
    assert!(text(&play(true)) == text(&play(false)));
}

/// Turns at any place, with anything held: the bursts are those that a host without slices
/// gets, and the bytes too, up to where the host stopped asking.
#[test]
fn turns_anywhere_mix_nothing() {
    let (file, sent) = (vector("plain"), sent());
    let (header, units) = header_and_units(&file);
    let mut state = 0x9E37_79B9_7F4A_7C15_u64;
    let mut below = |n: usize| {
        state ^= state << 13;
        state ^= state >> 7;
        state ^= state << 17;
        (state >> 33) as usize % n
    };
    let (mut cut, mut waited) = (0, 0);
    for round in 0..300 {
        let (mut bridge, mut other) = (new_bridge(false), new_bridge(false));
        push(&mut bridge, header);
        push(&mut other, header);
        for turn in 0..4 {
            let (mut frames, mut whole) = (Vec::new(), Vec::new());
            let asks = below(3) > 0;
            if asks {
                push(&mut bridge, header);
                push(&mut other, header);
                push(&mut bridge, &[]);
            }
            let first = below(units.len());
            for unit in &units[first..first + 1 + below(units.len() - first)] {
                frames.extend(push(&mut bridge, unit).frames);
                whole.extend(push(&mut other, unit).frames);
                let requests = if asks { below(6) } else { 0 };
                waited += usize::from(requests == 0 && asks);
                for _ in 0..requests {
                    frames.extend(push(&mut bridge, &[]).frames);
                }
            }
            assert!(!frames.is_empty() && frames.len() <= whole.len());
            cut += usize::from(frames.len() < whole.len());
            assert!(text(&frames) == text(&whole[..frames.len()]), "round {round}, turn {turn}");
            let start = below(sent.len());
            let bursts = &sent[start..start + 1 + below(sent.len() - start)];
            let same = text(&play_all(&mut bridge, bursts)) == text(&play_all(&mut other, bursts));
            assert!(same, "round {round}, turn {turn}");
        }
    }
    assert!(cut > 100 && waited > 100, "{cut}, {waited}");
}

/// A host that asks gives whole blocks: a piece of a header at the end of a packet is
/// damage, at a turn too, and the units go on under the last header.
#[test]
fn a_piece_of_a_header_is_no_new_one_at_a_turn() {
    let (file, other) = (vector("plain"), vector("filters"));
    let ((header, units), (other, _)) = (header_and_units(&file), header_and_units(&other));
    let sent = sent();
    for (asks, early, reset) in [
        (false, false, false),
        (false, false, true),
        (true, false, false),
        (true, false, true),
        (true, true, false),
    ] {
        let mut bridge = new_bridge(false);
        push(&mut bridge, header);
        if asks {
            push(&mut bridge, &[]);
        }
        push(&mut bridge, units[0]);
        while asks && !early && !push(&mut bridge, &[]).frames.is_empty() {}
        push(&mut bridge, &other[4..other.len() - 1]);
        match reset {
            true => bridge.reset(),
            false => drop(burst(&mut bridge, &sent[0])),
        }
        let plays = !push(&mut bridge, units[1]).frames.is_empty();
        assert_eq!(plays, asks, "early {early}, reset {reset}");
    }
}
