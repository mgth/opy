// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright 2026 The OPY format authors

//! Files made at random, of blocks that hold anything, whole or damaged: the bridge plays
//! what the reference decoder does, wherever the packets are cut.
//!
//! `OPY_RANDOM_FILES=20000 OPY_RANDOM_SEED=7 cargo test --release --test random_files` makes
//! as many of each kind from another seed, and `OPY_RANDOM_LARGE=100` some with blocks over
//! 64 MiB. `OPY_RANDOM_START=41342` begins with that run, to see one again.

mod common;

use common::format::writer::programme_bytes;
use common::format::*;
use common::*;
use opy_bridge::framing::{block_header, MAX_BLOCK, MAX_HEAD, MAX_OTHER, PIECE};
use opy_decoder::{crc16, crc16_from, Error, Grid, Head, Recovery, System, UnitFields};
use std::sync::LazyLock;

/// The coded data of one sample, and that sample: each one is heard once in a file.
static SOUNDS: LazyLock<Vec<(Vec<u8>, i32)>> = LazyLock::new(|| {
    let mut sounds: Vec<(Vec<u8>, i32)> = Vec::new();
    let mut known = std::collections::HashSet::from([0]);
    for last in 0..=u16::MAX {
        let [a, b] = last.to_le_bytes();
        let data = vec![4, 236, 14, 48, a, b];
        let one = file(&head_payload(0, 100, 64, 0, 1), &[unit(0, 0, 1, 0, &[audio(0, &data)])]);
        if let Ok(sample) = decode(&one).map(|samples| samples[0][0]) {
            if known.insert(sample) {
                sounds.push((data, sample));
            }
        }
        if sounds.len() == 200 {
            break;
        }
    }
    sounds
});

/// How many files, and from which seed.
fn asked(name: &str, default: u64) -> u64 {
    std::env::var(name).ok().and_then(|value| value.parse().ok()).unwrap_or(default)
}

fn runs(name: &str, default: u64, test: impl Fn(&mut Maker) -> Result<(), String>) {
    let seed = asked("OPY_RANDOM_SEED", 1);
    let mut failures = 0;
    let mut bytes = 0;
    let count = asked(name, default);
    let start = asked("OPY_RANDOM_START", 0);
    for run in start..start + count {
        let mut maker = Maker::new(seed.wrapping_mul(1 << 32) + run + 1);
        if let Err(what) = test(&mut maker) {
            failures += 1;
            if failures <= 5 {
                eprintln!("{name}, seed {seed}, run {run}: {what}");
            }
        }
        bytes += maker.made;
    }
    eprintln!("{count} files, {bytes} bytes, {failures} failures");
    assert_eq!(failures, 0, "{failures} of {count}");
}

/// The same with small blocks only, then with some over 64 MiB if they are asked for.
fn runs_of_all_sizes(test: impl Fn(&mut Maker) -> Result<(), String>) {
    runs("OPY_RANDOM_FILES", 100, &test);
    runs("OPY_RANDOM_LARGE", 0, |maker| {
        maker.large = vec![MAX_BLOCK as usize + 1, MAX_HEAD - 30, PIECE, MAX_OTHER];
        test(maker)
    });
}

/// The header of a stream, by which its units are written.
#[derive(Clone)]
struct Stream {
    /// The payload of HEAD, and the bytes up to the end of that block.
    head: Vec<u8>,
    start: Vec<u8>,
    programme: Option<Vec<u8>>,
    plays: bool,
}

impl Stream {
    /// Whether a whole unit of this stream starts here, by its first fields.
    fn has_a_unit_at(&self, bytes: &[u8]) -> bool {
        bytes[0] == 3 && unit_fields(bytes).is_some() && self.is_like_a_unit(bytes)
    }

    /// Whether this block, whatever its type and its length, starts with such fields.
    fn is_like_a_unit(&self, bytes: &[u8]) -> bool {
        let Ok(Some((_, _, start))) = block_header(bytes) else { return false };
        let end = (0..4).try_fold(start, |at, _| uv_at(bytes, at).map(|(end, _)| end));
        let Some((end, check)) = end.and_then(|end| Some((end, bytes.get(end..end + 2)?))) else {
            return false;
        };
        let identity = crc16(&identity_of_any(&self.head));
        crc16_from(identity, &bytes[start..end]).to_le_bytes() == check
    }

    /// Whether this block of a stream that is refused is told from sound after a reset: a
    /// unit is, and any other one if it is held, unless two units of the stream are in it.
    fn is_opaque_after_a_reset(&self, block: &[u8]) -> bool {
        let inside = |at: &usize| self.has_a_unit_at(&block[*at..]);
        self.has_a_unit_at(block)
            || block.len() as u64 <= MAX_BLOCK && (1..block.len()).filter(inside).count() < 2
    }

    fn sealed(&self, mut unit: Vec<u8>) -> Vec<u8> {
        seal(&mut unit, &identity_of_any(&self.head));
        unit
    }

    /// The unit of one sample with this number.
    fn unit(&self, index: u64, before: &[Vec<u8>], sound: &[u8], after: &[Vec<u8>]) -> Vec<u8> {
        let blocks = [before, &[audio(0, sound)], after].concat();
        self.sealed(unit(index, index, 1, 0, &blocks))
    }
}

/// What the blocks of a file may hold.
#[derive(Clone, Copy, PartialEq)]
enum Inside {
    /// Whole streams, and all that follows.
    Streams,
    /// Units of this stream.
    Units,
    /// The same, and units of the stream before.
    LastUnits,
    /// What is like the start of something.
    Starts,
}

struct Maker {
    random: Random,
    sounds: usize,
    /// The sizes that blocks may have, besides small ones, and the largest of these inside
    /// a unit.
    large: Vec<usize>,
    /// Those of a stream that is refused may have any.
    largest_held: usize,
    /// A wrong length over 64 MiB leads to the end of the input.
    long_never_ends: bool,
    made: usize,
    /// The one before, whose units are data once another begins.
    previous: Option<Stream>,
    /// The units of the streams, without those that blocks hold, and what is heard of each.
    units: Vec<(Vec<u8>, i32)>,
}

impl Maker {
    fn new(seed: u64) -> Self {
        let mut random = Random(seed.wrapping_mul(0x9E37_79B9_7F4A_7C15) | 1);
        (0..4).for_each(|_| _ = random.next());
        let sounds = random.below(SOUNDS.len() as u64) as usize;
        Maker {
            random,
            sounds,
            large: Vec::new(),
            largest_held: MAX_BLOCK as usize / 4,
            long_never_ends: false,
            made: 0,
            previous: None,
            units: Vec::new(),
        }
    }

    fn one_in(&mut self, count: u64) -> bool {
        self.random.below(count) == 0
    }

    fn sound(&mut self) -> &'static (Vec<u8>, i32) {
        self.sounds += 1;
        &SOUNDS[self.sounds % SOUNDS.len()]
    }

    fn size(&mut self) -> usize {
        if !self.large.is_empty() && self.one_in(3) {
            let last = self.large.len() - 1;
            let size = self.large.swap_remove(self.random.below(last as u64 + 1) as usize);
            return size + self.random.below(60) as usize;
        }
        let most = self.random.pick(&[1, 10, 60, 150, 400, 900]);
        self.random.below(most) as usize
    }

    /// A stream that the bridge plays, or that it refuses.
    fn stream(&mut self, plays: bool, named: bool, inside: Inside) -> Stream {
        let unit_size = self.random.pick(&[100, 100, 4800]);
        let mut head = head_payload(0, unit_size, 64, 0, 1);
        head.push(0); // no level
        let grid =
            Grid { system: System::Cartesian, position: [10; 3], size: 10, gain: 4, scalar: 10 };
        let programme = self.one_in(2).then(|| block(2, &programme_bytes(&grid, 1)));
        // What this version does not know, and one stream from another.
        head.extend(self.random.next().to_le_bytes());
        if self.one_in(4) {
            let own = Stream { head: head.clone(), start: vec![], programme: None, plays };
            let more = self.payload(&own, inside);
            let most = if plays { MAX_HEAD - head.len() } else { usize::MAX };
            head.extend(more.into_iter().take(most));
        }
        let mut signature = b"OPY1".to_vec();
        if !plays {
            match self.random.below(6) {
                // Too short for one that is read, or empty.
                5 => {
                    head.truncate(self.random.below(13) as usize);
                    if head == [1] {
                        // The checks of its units would also be those of a HEAD in there.
                        head.clear();
                    }
                }
                4 if self.previous.as_ref().is_some_and(|previous| previous.plays) => {
                    // It starts like a unit of the stream before, and may hold others.
                    let previous = self.previous.clone().unwrap();
                    let index = self.random.below(9);
                    let next = previous.unit(index, &[], &self.sound().0, &[]);
                    let (start, end, _) = unit_fields(&next).unwrap();
                    let one = |index| previous.unit(index, &[], &self.sound().0, &[]);
                    let copies: Vec<u8> = (index + 1..index + 4).flat_map(one).collect();
                    head.splice(..0, next[start..end + 2].iter().copied());
                    head.resize(head.len().max(MAX_HEAD + 1 + self.size()), 0);
                    let at = head.len() - self.random.below(MAX_HEAD as u64 / 2) as usize;
                    head.splice(at..at, copies);
                }
                0 => (head[0], signature[3]) = (2, b'2'),
                1 => head[0] = self.random.pick(&[0, 2, 9]) as u8,
                2 => head[1] = 2,
                _ => head.resize(head.len().max(MAX_HEAD + 1 + self.size()), 0),
            }
        }
        if head.len() as u64 > MAX_BLOCK {
            // It may hold units of the stream before, which would go on there.
            head[40..].fill(0);
        }
        let signature = if named { &signature[..] } else { &[] };
        let start = [signature, &block(1, &head)].concat();
        Stream { head, start, programme, plays }
    }

    /// The first fields of a unit, with any length.
    fn start_of_a_unit(&mut self, own: &Stream) -> Vec<u8> {
        let index = self.random.below(12);
        let whole = own.unit(index, &[], &self.sound().0, &[]);
        let (start, end, _) = unit_fields(&whole).unwrap();
        let length = self.any_length();
        let code = if self.one_in(4) { self.random.pick(&[1, 2, 8, 5]) } else { 3 };
        [&uvs(&[code, length])[..], &whole[start..end + 2]].concat()
    }

    fn any_length(&mut self) -> u64 {
        let length = match self.random.below(6) {
            0 => self.random.below(20),
            1 => self.random.below(300),
            2 => self.random.below(5000),
            3 => MAX_HEAD as u64 - 20 + self.random.below(300),
            4 => MAX_BLOCK - 20 + self.random.below(3000),
            _ => self.random.next() >> self.random.below(40),
        };
        let never_ends = self.long_never_ends && length > MAX_BLOCK;
        length | if never_ends { 1 << 50 } else { 0 }
    }

    /// One thing that a block may hold.
    fn piece(&mut self, own: &Stream, inside: Inside) -> Vec<u8> {
        let kinds = match inside {
            Inside::Streams => 12,
            Inside::Units => 8,
            Inside::LastUnits => 9,
            Inside::Starts => 7,
        };
        match self.random.below(kinds) {
            0 => vec![0; self.random.below(30) as usize],
            1 => self.random.bytes(40),
            2 => self.start_of_a_unit(own),
            3 => {
                let code = self.random.pick(&[1, 2, 3, 5, 8, 10, 77]);
                uvs(&[code, self.any_length()])
            }
            4 => own.programme.clone().unwrap_or_else(|| block(2, b"not one")),
            5 => {
                let mut held = self.random.bytes(8);
                if self.one_in(2) {
                    held = self.piece(own, inside);
                }
                block(self.random.pick(&[8, 8, 10, 7]), &held)
            }
            6 if inside == Inside::Starts => vec![0xFF; 12],
            6 | 7 => {
                let first = self.random.below(9);
                let count = 1 + self.random.below(3);
                let one = |index| own.unit(index, &[], &self.sound().0, &[]);
                (first..first + count).flat_map(one).collect()
            }
            8 => {
                let previous = self.previous.clone();
                let previous = previous.as_ref().unwrap_or(own);
                let first = self.random.below(9);
                let one = |index| previous.unit(index, &[], &self.sound().0, &[]);
                (first..first + 3).flat_map(one).collect()
            }
            9 => b"OPY12"[..3 + self.random.below(3) as usize].to_vec(),
            10 => {
                let plays = self.one_in(2);
                let mut start = self.stream(plays, false, Inside::Starts).start;
                if self.one_in(2) {
                    let kept = self.random.below(start.len() as u64) as usize;
                    start.truncate(kept);
                }
                start
            }
            _ => {
                let (plays, named) = (!self.one_in(4), self.one_in(2));
                let other = self.stream(plays, named, Inside::Starts);
                let units = 1 + self.random.below(3);
                let one = |index| other.unit(index, &[], &self.sound().0, &[]);
                let units: Vec<u8> = (0..units).flat_map(one).collect();
                [&other.start[..], other.programme.as_deref().unwrap_or(&[]), &units].concat()
            }
        }
    }

    fn payload(&mut self, own: &Stream, inside: Inside) -> Vec<u8> {
        let mut payload = Vec::new();
        for _ in 0..self.random.below(5) {
            payload.extend(self.piece(own, inside));
        }
        let size = self.size();
        let fill = if self.one_in(3) { 0xFF } else { 0 };
        if size > payload.len() {
            let more = size - payload.len();
            match self.random.below(3) {
                0 => drop(payload.splice(0..0, vec![fill; more])),
                1 => payload.resize(size, fill),
                _ => {
                    let at = self.random.below(payload.len() as u64 + 1) as usize;
                    payload.splice(at..at, vec![fill; more]);
                }
            }
        }
        payload
    }

    /// Those of a unit, which is no larger than 64 MiB in a stream that plays.
    fn held(&mut self, own: &Stream, inside: Inside) -> Vec<Vec<u8>> {
        let most = if own.plays { self.largest_held } else { usize::MAX };
        let (small, huge) =
            std::mem::take(&mut self.large).into_iter().partition(|&size| size <= most);
        self.large = small;
        let blocks = self.skipped(own, inside);
        self.large.extend::<Vec<_>>(huge);
        blocks
    }

    /// Blocks that are skipped, most often none.
    fn skipped(&mut self, own: &Stream, inside: Inside) -> Vec<Vec<u8>> {
        let count = self.random.pick(&[0, 0, 0, 1, 1, 2]);
        let one = |_| {
            // Over 64 MiB, two units of this stream in a row are taken for the stream.
            let mut payload = self.payload(own, inside);
            if payload.len() as u64 > MAX_BLOCK && own.plays && inside != Inside::Starts {
                payload = self.payload_of_starts(own, payload.len(), inside == Inside::Streams);
            }
            block(self.random.pick(&[8, 8, 20, 12, 300]), &payload)
        };
        (0..count).map(one).collect()
    }

    /// The same without any unit of this stream before another one starts, if `streams`
    /// may.
    fn payload_of_starts(&mut self, own: &Stream, size: usize, streams: bool) -> Vec<u8> {
        let mut payload = Vec::new();
        for _ in 0..self.random.below(5) {
            payload.extend(self.piece(own, Inside::Starts));
        }
        if self.one_in(2) {
            // One that leads to nothing.
            payload.extend(own.unit(self.random.below(9), &[], &self.sound().0, &[]));
            payload.extend([0xFF; 12]);
        }
        if streams && self.one_in(2) {
            let (plays, named) = (self.one_in(2), self.one_in(2));
            let other = self.stream(plays, named, Inside::Starts);
            // A longer one is not known without its signature, nor one that is too short.
            if named || (13..=MAX_HEAD).contains(&other.head.len()) {
                payload.extend(&other.start);
                payload.extend(self.payload(own, Inside::Streams));
            }
        }
        match self.random.below(2) {
            0 => payload.resize(size.max(payload.len()), 0),
            _ => drop(payload.splice(0..0, vec![0; size.saturating_sub(payload.len())])),
        }
        payload
    }

    /// The blocks of a stream after its header, and what is heard of it.
    fn blocks(&mut self, own: &Stream, inside: Inside) -> (Vec<Vec<u8>>, Vec<i32>) {
        let mut blocks = self.skipped(own, inside);
        blocks.extend(own.programme.clone());
        let count = 1 + self.random.below(6);
        let (units, heard) = self.units(own, inside, 0..count);
        blocks.extend(units);
        (blocks, heard)
    }

    /// Its units with these numbers, and the blocks between them.
    fn units(
        &mut self,
        own: &Stream,
        inside: Inside,
        numbers: std::ops::Range<u64>,
    ) -> (Vec<Vec<u8>>, Vec<i32>) {
        let (mut blocks, mut heard) = (Vec::new(), Vec::new());
        for index in numbers {
            blocks.extend(self.skipped(own, inside));
            let (sound, sample) = self.sound();
            let held = self.held(own, inside);
            let (before, after) =
                if self.one_in(3) { (&held[..], &[][..]) } else { (&[][..], &held[..]) };
            if own.plays || !self.one_in(4) {
                blocks.push(own.unit(index, before, sound, after));
                self.units.push((blocks[blocks.len() - 1].clone(), *sample));
            } else {
                // Another version may write its units in another way.
                let mut other = raw_unit(&self.payload(own, inside));
                seal_block(&mut other, &identity_of_any(&own.head));
                blocks.push(other);
            }
            if own.plays {
                heard.push(*sample);
            }
        }
        blocks.extend(self.skipped(own, inside));
        (blocks, heard)
    }

    /// A block with a wrong check that holds the header of this stream, whole or without its
    /// signature and its end, and what may follow one, but no unit of it. If that header holds
    /// others, it is not there: what they begin could play.
    fn a_block_with_headers(&mut self, own: &Stream) -> Vec<u8> {
        let head = block(1, &own.head);
        let signature = if own.start.starts_with(b"OPY") { &own.start[..4] } else { b"OPY1" };
        let alone = !has_a_head(&own.head) && !own.head.windows(3).any(|name| name == b"OPY");
        let kinds = if alone { 6 } else { 4 };
        let mut held = Vec::new();
        for _ in 0..1 + self.random.below(4) {
            held.extend(match self.random.below(kinds) {
                0 => self.random.bytes(40),
                1 => vec![0xFF; self.random.below(30) as usize],
                2 => own.programme.clone().unwrap_or_else(|| block(2, b"not one")),
                3 => head[..self.random.below(13.min(head.len() as u64)) as usize].to_vec(),
                _ => [signature, &head].concat(),
            });
        }
        let mut damaged = match self.random.pick(&[8, 2, 10, 3]) {
            3 => raw_unit(&held),
            code => block(code, &held),
        };
        *damaged.last_mut().unwrap() ^= 1;
        damaged
    }

    /// Where packets are cut, for several ways to do it. Some blocks begin at `starts`.
    fn cuts(&mut self, length: usize, starts: &[usize]) -> Vec<Vec<usize>> {
        let every = |size: usize| (0..length).step_by(size).skip(1).collect::<Vec<_>>();
        // No more than 64 MiB may wait for the next packet.
        let most = MAX_BLOCK as usize / 4;
        // A cut in the first HEAD tells that these packets are not those of a container: a
        // damaged block that fills one of them would be believed.
        let apart = |size: usize| {
            let mut cuts = every(size);
            cuts.push(6.min(length));
            cuts.sort();
            cuts
        };
        let mut all = vec![every(most), apart(4096.min(most))];
        if length < 20_000 {
            all.extend([every(1), apart(60)]);
        } else if length < 3_000_000 {
            all.push(apart(50));
        }
        let mut some = apart(most);
        let count = 1 + self.random.below(6);
        some.extend((0..count).map(|_| self.random.below(length as u64 + 1) as usize));
        some.sort();
        all.push(some);
        if !starts.is_empty() {
            // The first fields of a block come byte by byte, those of large ones too. The first
            // byte comes with what is before: a damaged block never fills a packet.
            let mut slow = every(most);
            for _ in 0..3 {
                let start = starts[self.random.below(starts.len() as u64) as usize];
                slow.extend((start + 1..start + 45).filter(|&cut| 0 < cut && cut < length));
            }
            slow.push(6.min(length));
            slow.sort();
            all.push(slow);
        }
        all
    }

    /// Changes some bytes, near the start of a block or anywhere.
    fn damage(&mut self, bytes: &mut Vec<u8>, starts: &[usize]) {
        if bytes.len() <= starts[0] + 1 {
            return;
        }
        let near = self.random.pick(&[0, 0, 1, 2, 4, 9, 14, 40]) as usize;
        let at = match self.random.below(3) {
            0 => starts[0] + self.random.below((bytes.len() - starts[0]) as u64) as usize,
            _ => starts[self.random.below(starts.len() as u64) as usize] + near,
        };
        let at = at.max(starts[0]).min(bytes.len() - 1);
        match self.random.below(6) {
            0 => bytes[at] ^= 1 << self.random.below(8),
            1 => {
                let count = 1 + self.random.pick(&[1, 3, 60, 700]);
                let count = self.random.below(count) as usize;
                drop(bytes.drain(at..bytes.len().min(at + count)));
            }
            2 => {
                let count = 1 + self.random.pick(&[1, 3, 60]);
                let count = self.random.below(count);
                let new = self.random.bytes(count);
                bytes.splice(at..at, new);
            }
            3 => {
                // Another length.
                if let Ok(Some((code, _, start))) = block_header(&bytes[at..]) {
                    let after = at + start + if code == 3 { 4 } else { 2 };
                    // Any, or one that leads to the start of a block or of a stream.
                    let named = |at: &usize| bytes[*at..].starts_with(b"OPY");
                    let named: Vec<_> = (0..bytes.len()).filter(named).collect();
                    let places = if self.one_in(2) { &named } else { starts };
                    let place = match places.is_empty() {
                        true => 0,
                        false => places[self.random.below(places.len() as u64) as usize],
                    };
                    let length = match place.checked_sub(after) {
                        Some(length) if self.one_in(2) => length as u64,
                        _ => self.any_length(),
                    };
                    bytes.splice(at..at + start, uvs(&[code, length]));
                }
            }
            4 => {
                let new = self.random.pick(&[0, 1, 2, 3, 4, 5, 8, 0x80, 0xFF, 79]) as u8;
                bytes[at] = new;
            }
            _ => bytes.truncate(at.max(starts[0] + 1)),
        }
    }
}

/// One that tells nothing in the log: there is much to tell.
fn quiet_bridge() -> bridge_api::FormatBridgeBox {
    let mut bridge = new_bridge(false);
    assert!(bridge.configure("log_level".into(), "off".into()));
    bridge
}

/// Plays `bytes` in these packets, up to the end.
fn heard_by(bridge: &mut bridge_api::FormatBridgeBox, bytes: &[u8], cuts: &[usize]) -> Vec<i32> {
    heard_and_told(bridge, bytes, cuts).0
}

/// The same, and all the errors.
fn heard_and_told(
    bridge: &mut bridge_api::FormatBridgeBox,
    bytes: &[u8],
    cuts: &[usize],
) -> (Vec<i32>, String) {
    let (mut heard, mut told) = (Vec::new(), String::new());
    let mut take = |packet: &[u8]| {
        let result = push(bridge, packet);
        assert!(!result.did_reset, "an internal error");
        if !told.ends_with(result.error_message.as_str()) {
            told.push_str(&result.error_message);
        }
        let frames = result.frames;
        let before = heard.len();
        frames.iter().for_each(|frame| heard.extend_from_slice(&frame.pcm));
        heard.len() > before
    };
    let ends = cuts.iter().copied().chain([bytes.len()]);
    let mut from = 0;
    for end in ends.filter(|&end| end > 0) {
        if end > from {
            take(&bytes[from..end]);
        }
        from = end;
    }
    // Each defect ends a packet, and the rest of the bytes waits for the next one.
    let mut quiet = 0;
    while quiet < 20 {
        quiet = if take(&[]) { 0 } else { quiet + 1 };
    }
    (heard, told)
}

/// Without the silence at both ends, which is not always given.
fn trimmed(samples: &[i32]) -> &[i32] {
    let start = samples.iter().position(|&s| s != 0).unwrap_or(samples.len());
    let end = samples.iter().rposition(|&s| s != 0).map_or(start, |last| last + 1);
    &samples[start..end]
}

/// Whether the same is heard at the same time, but for the sounds of damaged units and of
/// copies of units: only one of the two may have found them. Those of the `whole` ones are
/// all in `got` if they are in `wanted`. `stops` and `goes_on`: `got` may end before
/// `wanted`, or after it. If it does, a sound that both have shows where it was. If both may
/// and `wanted` is silent, no sound can: those of `got` are all of `whole` units.
fn agree(got: &[i32], wanted: &[i32], whole: &[i32], stops: bool, goes_on: bool) -> bool {
    let (got, wanted) = (trimmed(got), trimmed(wanted));
    let at = |all: &[i32], place: isize| {
        usize::try_from(place).ok().and_then(|place| all.get(place)).copied().unwrap_or(0)
    };
    if stops && goes_on && wanted.is_empty() {
        return got.iter().all(|sound| *sound == 0 || whole.contains(sound));
    }
    let (count, most) = (got.len() as isize, wanted.len() as isize);
    let same = |shift: isize| {
        let end = if stops { count } else { count.max(most - shift) };
        let end = if goes_on { end.min(most - shift) } else { end };
        let from = shift.min(0) - shift;
        let known = |place| at(got, place) != 0 && at(got, place) == at(wanted, place + shift);
        if stops && count > 0 && !(from..end).any(known) {
            return false;
        }
        (from..end).all(|place| {
            let (a, b) = (at(got, place), at(wanted, place + shift));
            a == b || !whole.contains(&b)
        })
    };
    (-count..=most).any(same)
}

#[test]
fn what_stops_early_is_compared_up_to_there() {
    let whole = [8, 16, 24];
    let silent = |got: &[i32], goes_on| agree(got, &[0; 9], &whole, true, goes_on);
    let agree = |got: &[i32]| agree(got, &whole, &whole, true, false);
    assert!(agree(&[]) && agree(&[8]) && agree(&[8, 16]) && agree(&[99, 8, 16]));
    assert!(!agree(&[99, 98]) && !agree(&[16, 24]) && !agree(&[8, 24]) && !agree(&[8, 99]));
    assert!(silent(&[8, 0, 16], true) && !silent(&[8, 99], true) && !silent(&[8, 16], false));
}

fn told(bytes: &[u8], cuts: &[usize]) -> String {
    if let Ok(folder) = std::env::var("OPY_RANDOM_KEEP") {
        let name = format!("{folder}/{:08x}.opy", opy_decoder::crc32(bytes));
        std::fs::write(&name, bytes).unwrap();
        return format!(
            "{name}, {} bytes, {} cuts, {:?}",
            bytes.len(),
            cuts.len(),
            &cuts[..cuts.len().min(8)]
        );
    }
    let shown = &bytes[..bytes.len().min(600)];
    let cuts = &cuts[..cuts.len().min(8)];
    format!("{} bytes, cut at {cuts:?}: {shown:02x?}", bytes.len())
}

/// Where each of these blocks starts, if the first one is at `from`.
fn starts_of(blocks: &[Vec<u8>], mut from: usize) -> Vec<usize> {
    let mut start = |block: &Vec<u8>| {
        from += block.len();
        from - block.len()
    };
    blocks.iter().map(&mut start).collect()
}

/// Streams in a row, refused ones among them, whose blocks hold anything.
fn whole_streams(maker: &mut Maker) -> Result<(), String> {
    let (mut bytes, mut expected) = (Vec::new(), Vec::new());
    let mut starts = Vec::new();
    let count = 1 + maker.random.below(3);
    for _ in 0..count {
        let (plays, named) = (!maker.one_in(3), !maker.one_in(3) || bytes.is_empty());
        let stream = maker.stream(plays, named, Inside::Streams);
        let (blocks, heard) = maker.blocks(&stream, Inside::Streams);
        starts.push(bytes.len());
        bytes.extend(&stream.start);
        starts.extend(starts_of(&blocks, bytes.len()));
        bytes.extend(blocks.concat());
        expected.extend(heard);
        maker.previous = Some(stream);
    }
    maker.made = bytes.len();
    let mut ways = maker.cuts(bytes.len(), &starts);
    if count == 1 && maker.previous.as_ref().is_some_and(|only| only.plays) {
        // One packet is enough: nothing in it waits for the next one.
        ways.push(vec![]);
    }
    for cuts in ways {
        let heard = heard_by(&mut quiet_bridge(), &bytes, &cuts);
        if heard != expected {
            return Err(format!("{heard:?}, not {expected:?}; {}", told(&bytes, &cuts)));
        }
    }
    Ok(())
}

#[test]
fn whole_files_play_whatever_their_blocks_hold() {
    runs("OPY_RANDOM_FILES", 100, whole_streams);
}

#[test]
fn whole_files_play_whatever_the_size_of_their_blocks() {
    let huge = |maker: &mut Maker| {
        maker.large = vec![MAX_BLOCK as usize + 1, MAX_HEAD - 30, PIECE, MAX_OTHER];
        whole_streams(maker)
    };
    runs("OPY_RANDOM_LARGE", 1, huge);
    let large = |maker: &mut Maker| {
        maker.large = vec![MAX_HEAD - 30, PIECE, MAX_HEAD + 100, MAX_OTHER / 4];
        whole_streams(maker)
    };
    runs("OPY_RANDOM_FILES", 5, large);
}

/// Whether a block between HEAD and PROGRAMME starts by chance with the first fields of a
/// unit, whose check has two bytes. If it is damaged, the bridge takes it for a unit.
fn is_like_a_unit_before_the_first(file: &[u8]) -> bool {
    let next = |at: usize| block_header(file.get(at..)?).ok()?;
    let Some((_, length, start)) = next(4) else { return false };
    let mut at = 4 + start + length as usize;
    let Ok(head) = Head::parse(&file[4 + start..at]) else { return false };
    at += 2;
    while let Some((_, length, start)) = next(at).filter(|(code, ..)| !matches!(code, 2 | 3)) {
        at += start;
        if UnitFields::parse(&file[at..], &head).is_ok() {
            return true;
        }
        at = at.saturating_add(length as usize).saturating_add(2);
    }
    false
}

/// One stream that plays, damaged: as in the reference decoder.
#[test]
fn damaged_files_play_as_in_the_decoder() {
    runs_of_all_sizes(|maker| {
        // For the bridge, the length of a larger damaged unit is wrong, and what a damaged
        // block of more than 64 MiB holds may be lost.
        maker.largest_held = 0;
        maker.large.retain(|&size| size as u64 <= MAX_BLOCK);
        // Nor is a unit looked for only after the last one once so much has come without any.
        maker.large.iter_mut().for_each(|size| *size = (*size).min(MAX_OTHER / 2));
        let inside = if maker.one_in(2) { Inside::Units } else { Inside::Starts };
        let stream = maker.stream(true, true, inside);
        let (blocks, _) = maker.blocks(&stream, inside);
        let starts = starts_of(&blocks, stream.start.len());
        let mut bytes = [stream.start, blocks.concat()].concat();
        for _ in 0..1 + maker.random.below(3) {
            maker.damage(&mut bytes, &starts);
        }
        maker.made = bytes.len();
        let recovered = recover_up_to_a_defect(&bytes);
        let (expected, defect) =
            recovered.map_or((vec![], None), |(mut all, _, defect)| (all.remove(0), defect));
        let recovery = Recovery::open(&bytes);
        let described = recovery.is_ok_and(|file| matches!(file.programme(), Ok(Some(_))));
        let like_a_unit = is_like_a_unit_before_the_first(&bytes);
        // Those of the units that are not damaged.
        let is_whole = |unit: &[u8]| bytes.windows(unit.len()).any(|part| part == unit);
        let whole =
            maker.units.iter().filter(|(unit, _)| is_whole(unit)).map(|(_, sample)| *sample);
        let whole: Vec<_> = whole.collect();
        // For the bridge, a unit that goes back is a seek that the host did not tell of, and
        // a length that leaves no room for the first fields of a unit is wrong, even if it
        // leads to a copy of PROGRAMME.
        let goes_on = matches!(
            defect,
            Some(
                Error::InvalidUnitIndex(_) | Error::InvalidUnitStart(_) | Error::MisplacedBlock(2)
            )
        );
        for cuts in maker.cuts(bytes.len(), &starts) {
            let (heard, told_of) = heard_and_told(&mut quiet_bridge(), &bytes, &cuts);
            // A damaged block that has become a HEAD may be one: units that go back then
            // show that the stream is another one.
            let new_head = told_of.contains("(type 1)");
            // If nothing is left of what stands before the first good unit, it may have been
            // the PROGRAMME that is not there, even if it looks like a unit.
            let undescribed = (!described || like_a_unit)
                && heard.is_empty()
                && told_of.contains("description of the programme is damaged");
            if !(undescribed || agree(&heard, &expected, &whole, new_head, goes_on)) {
                return Err(format!(
                    "{heard:?}, not {expected:?}, {defect:?}, {told_of}; {}",
                    told(&bytes, &cuts)
                ));
            }
        }
        Ok(())
    });
}

/// Whether one of these packets is all of a block that may be damaged: as those of a
/// container, it is believed to end there, if nothing tells yet that they are not.
fn one_is_a_damaged_block(bytes: &[u8], cuts: &[usize]) -> bool {
    let mut start = 0;
    cuts.iter().copied().chain([bytes.len()]).any(|end| {
        let packet = &bytes[start..end.max(start)];
        start = end.max(start);
        let Ok(Some((code, length, header))) = block_header(packet) else { return false };
        let size = length.saturating_add(header as u64 + if code == 3 { 4 } else { 2 });
        let (block, check) = packet.split_at(packet.len().saturating_sub(2));
        size == packet.len() as u64 && (code == 3 || crc16(block).to_le_bytes() != check)
    })
}

/// Several streams, refused ones among them, damaged anywhere: the cuts change nothing.
#[test]
fn damaged_streams_play_the_same_however_they_are_cut() {
    runs_of_all_sizes(|maker| {
        let (mut bytes, mut starts) = (Vec::new(), Vec::new());
        for _ in 0..1 + maker.random.below(3) {
            let (plays, named) = (!maker.one_in(3), !maker.one_in(3) || bytes.is_empty());
            let stream = maker.stream(plays, named, Inside::Streams);
            starts.push(bytes.len());
            bytes.extend(&stream.start);
            let blocks = maker.blocks(&stream, Inside::Streams).0;
            starts.extend(starts_of(&blocks, bytes.len()));
            bytes.extend(blocks.concat());
            maker.previous = Some(stream);
        }
        for _ in 0..1 + maker.random.below(3) {
            maker.damage(&mut bytes, &starts);
        }
        maker.made = bytes.len();
        let mut first = None;
        for cuts in maker.cuts(bytes.len(), &starts) {
            let heard = heard_by(&mut quiet_bridge(), &bytes, &cuts);
            let (cuts_of_it, first) = first.get_or_insert_with(|| (cuts.clone(), heard.clone()));
            if *first != heard {
                if [&cuts, &*cuts_of_it].iter().any(|cuts| one_is_a_damaged_block(&bytes, cuts)) {
                    return Ok(());
                }
                return Err(format!("{heard:?}, {first:?}; {}", told(&bytes, &cuts)));
            }
        }
        Ok(())
    });
}

/// Whether the block of a HEAD with a right check may be read somewhere in there.
fn has_a_head(bytes: &[u8]) -> bool {
    (0..bytes.len()).filter(|&at| bytes[at] == 1).any(|at| {
        let Ok(Some((1, length, start))) = block_header(&bytes[at..]) else { return false };
        let end = at as u64 + start as u64 + length;
        length <= MAX_HEAD as u64
            && end + 2 <= bytes.len() as u64
            && bytes[end as usize..].starts_with(&crc16(&bytes[at..end as usize]).to_le_bytes())
    })
}

/// A stream that is refused after one that plays, damaged anywhere after its header, and a
/// reset, which may lead anywhere in it: nothing of it is heard, and the reason is told.
#[test]
fn refused_streams_stay_silent() {
    runs_of_all_sizes(|maker| {
        let first = maker.stream(true, true, Inside::Starts);
        let (blocks, expected) = maker.blocks(&first, Inside::Starts);
        let mut bytes = [first.start.clone(), blocks.concat()].concat();
        maker.previous = Some(first);
        let refused = maker.stream(false, true, Inside::LastUnits);
        bytes.extend(&refused.start);
        let blocks = maker.blocks(&refused, Inside::LastUnits).0;
        let starts = starts_of(&blocks, bytes.len());
        bytes.extend(blocks.concat());
        for _ in 0..maker.random.below(3) {
            maker.damage(&mut bytes, &starts);
        }
        maker.made = bytes.len();
        let after =
            maker.random.below((bytes.len() - starts[0]).max(1) as u64) as usize + starts[0];
        let reason = push(&mut quiet_bridge(), &refused.start).error_message;
        assert!(!reason.is_empty());
        // Damage may look like a new header: a reset then leaves none.
        let says_why = |told: &str| told.contains(&*reason) || told.contains("(type 1)");
        for cuts in maker.cuts(bytes.len(), &starts) {
            let mut bridge = quiet_bridge();
            let (heard, told_of) = heard_and_told(&mut bridge, &bytes, &cuts);
            // A packet that ends the stream before has its sound, and no error.
            let apart = cuts.iter().any(|&cut| (starts[0]..bytes.len()).contains(&cut));
            let is_told =
                || says_why(&told_of) || !told_of.is_empty() && has_a_head(&bytes[starts[0]..]);
            if heard != expected || apart && !is_told() {
                return Err(format!("{heard:?}, {told_of:?}; {}", told(&bytes, &cuts)));
            }
            bridge.reset();
            let from = cuts.partition_point(|&cut| cut <= after);
            let cuts: Vec<_> = cuts[from..].iter().map(|cut| cut - after).collect();
            let (heard, told_of) = heard_and_told(&mut bridge, &bytes[after..], &cuts);
            // What looks like another header is one once in 65,536: this is why then.
            let is_told =
                || says_why(&told_of) || !told_of.is_empty() && has_a_head(&bytes[starts[0]..]);
            if !heard.is_empty() || after < bytes.len() && !is_told() {
                let file = told(&bytes, &cuts);
                return Err(format!(
                    "{heard:?}, {told_of:?}, not {reason:?}, from {after} on; {file}"
                ));
            }
        }
        Ok(())
    });
}

/// Whether a block of more than 64 MiB may be read in the first bytes, up to `end`, with a
/// wrong length that ends before the input does: what it leads into may play. `blocks`: those
/// that were there, which are not wrong if they are whole.
fn a_long_one_may_mislead(bytes: &[u8], end: usize, blocks: &[Vec<u8>]) -> bool {
    let misleads = |at: usize| {
        let rest = &bytes[at..];
        matches!(block_header(rest), Ok(Some((_, length, _)))
            if length > MAX_BLOCK && length < rest.len() as u64)
            && !blocks.iter().any(|block| rest.starts_with(block))
    };
    bytes.len() as u64 > MAX_BLOCK && (0..end).any(misleads)
}

/// Whether what starts here is none of these blocks, and has a right check of two bytes.
fn is_right_by_chance(bytes: &[u8], blocks: &[Vec<u8>]) -> bool {
    let Ok(Some((code, length, start))) = block_header(bytes) else { return false };
    let end = start as u64 + length;
    if code == 3 || end + 2 > bytes.len() as u64 {
        return false;
    }
    let (block, after) = bytes.split_at(end as usize);
    let right = after.starts_with(&crc16(block).to_le_bytes());
    right && !blocks.iter().any(|block| bytes.starts_with(block))
}

/// Whether a right block of this stream may be read that starts before `end` and goes past it:
/// the next one has lost its first bytes then, which were like the last ones of that block.
fn takes_from_the_next(bytes: &[u8], end: usize, own: &Stream) -> bool {
    (0..end).any(|at| {
        let Ok(Some((code, length, start))) = block_header(&bytes[at..]) else { return false };
        let size = length.saturating_add(start as u64 + if code == 3 { 4 } else { 2 });
        if size <= (end - at) as u64 || size > (bytes.len() - at) as u64 {
            return false;
        }
        let block = &bytes[at..at + size as usize];
        if code == 3 {
            let mut right = block.to_vec();
            seal_block(&mut right, &identity_of_any(&own.head));
            return right == block;
        }
        let (block, check) = block.split_at(block.len() - 2);
        crc16(block).to_le_bytes() == check
    })
}

/// The same if the blocks of the refused stream hold whole streams. Nothing of them is heard,
/// even after a reset to the start of any block, or from the first unit on after damage or a
/// reset to anywhere.
#[test]
fn nothing_that_a_refused_stream_holds_is_heard() {
    /// What a damaged block holds, besides its type, its length and its check.
    const HELD: usize = 60;
    runs_of_all_sizes(|maker| {
        let first = maker.stream(true, true, Inside::Starts);
        let (blocks, expected) = maker.blocks(&first, Inside::Starts);
        let mut bytes = [first.start.clone(), blocks.concat()].concat();
        maker.previous = Some(first);
        let named = !maker.one_in(3);
        let refused = maker.stream(false, named, Inside::Streams);
        // The first blocks may be damaged: then they hold no stream, which could play, but maybe
        // the header of this one.
        let case = maker.random.below(4);
        let inside = if case == 0 { Inside::Streams } else { Inside::LastUnits };
        // The end of a wrong length may be inside another block, if it is too long to be held.
        maker.long_never_ends = case != 0;
        let count = maker.random.below(3);
        let mut before = maker.units(&refused, inside, 0..count).0;
        // Without its signature, a header that has to be looked for is known by the block after
        // it.
        let is_known =
            |block: &Vec<u8>| block.len() as u64 <= MAX_BLOCK || refused.has_a_unit_at(block);
        let short = (13..200).contains(&refused.head.len());
        let mut noise = vec![];
        if maker.one_in(3) && (named || case == 0 && short && before.first().is_some_and(is_known))
        {
            noise = [vec![0xFF; 12], maker.random.bytes(40)].concat();
        }
        // It may look like the start of another header, which hides this one up to its end.
        let hides = noise.iter().any(|&byte| byte & 0x7F == 1);
        bytes.extend(&noise);
        bytes.extend(&refused.start);
        let from = bytes.len();
        let mut starts = starts_of(&before, from);
        let whole = before.clone();
        if case == 1 {
            let own = starts_of(&before, 0);
            let mut damaged = before.concat();
            damaged.extend(maker.random.bytes(if own.is_empty() { 60 } else { 0 }));
            for _ in 0..maker.random.below(3) {
                maker.damage(&mut damaged, if own.is_empty() { &[0] } else { &own });
            }
            before = vec![damaged];
            starts.clear();
        } else if case == 2 {
            // Where this one ends is known.
            let held = maker.random.bytes(HELD as u64);
            let mut damaged = block(maker.random.pick(&[8, 2, 10]), &held);
            damaged[5] ^= 1;
            before.push(damaged);
        }
        bytes.extend(before.concat());
        let misled = bytes.len();
        if case == 3 {
            bytes.extend(maker.a_block_with_headers(&refused));
        }
        let mut quiet = from..bytes.len();
        let mut next = match case {
            1 | 3 => vec![],
            _ => maker.skipped(&refused, Inside::Streams),
        };
        // One that is longer is not awaited after a damaged one.
        next.retain(|block| case != 2 || block.len() < MAX_OTHER);
        let (sound, _) = maker.sound();
        let held = maker.held(&refused, Inside::Streams);
        next.push(refused.unit(count, &[], sound, &held));
        next.extend(maker.units(&refused, Inside::Streams, count + 1..count + 4).0);
        if case == 3 {
            // Its length leads into the unit that comes next, most often to a stream in there.
            let unit = &next[0];
            let named = |at: &usize| unit[*at..].starts_with(b"OPY");
            let places: Vec<_> = (1..unit.len()).filter(named).collect();
            let place = match places.is_empty() || maker.one_in(4) {
                true => 1 + maker.random.below(unit.len() as u64 - 1) as usize,
                false => places[maker.random.below(places.len() as u64) as usize],
            };
            lengthen(&mut bytes, misled, place as u64);
            quiet.end = bytes.len();
        }
        starts.extend(starts_of(&next, bytes.len()));
        bytes.extend(next.concat());
        maker.made = bytes.len();
        // By chance, it may start like a unit, or hold what does: it is taken for that one.
        let in_it = match case {
            3 => misled..quiet.end,
            _ => quiet.end.saturating_sub(HELD + 4)..quiet.end,
        };
        let is_like_one = |at: usize| {
            (at == in_it.start || bytes[at] == 3) && refused.is_like_a_unit(&bytes[at..])
        };
        if case >= 2 && in_it.clone().any(is_like_one) {
            return Ok(());
        }
        let misleads = |bytes: &[u8]| {
            matches!(case, 1 | 3)
                && (a_long_one_may_mislead(bytes, quiet.len(), &whole)
                    || takes_from_the_next(bytes, quiet.len(), &refused))
        };
        for cuts in maker.cuts(bytes.len(), &starts) {
            let heard = heard_by(&mut quiet_bridge(), &bytes, &cuts);
            if heard != expected {
                if misleads(&bytes[quiet.start..]) {
                    return Ok(());
                }
                return Err(format!("{heard:?}, case {case}; {}", told(&bytes, &cuts)));
            }
        }
        let mut after = starts[maker.random.below(starts.len() as u64) as usize];
        if case == 1 && !quiet.is_empty() && maker.one_in(2) {
            after = quiet.start + maker.random.below(quiet.len() as u64) as usize;
        } else {
            let next = starts.iter().copied().find(|&start| start > after);
            let block = &bytes[after..next.unwrap_or(bytes.len())];
            if !refused.is_opaque_after_a_reset(block) {
                return Ok(());
            }
        }
        // The reset comes once the header is known.
        if hides {
            return Ok(());
        }
        let from = if named { from } else { starts.get(1).map_or(bytes.len(), |&next| next) };
        let known = from + maker.random.below((bytes.len() - from) as u64 + 1) as usize;
        let shown: Vec<_> = starts.iter().filter_map(|start| start.checked_sub(after)).collect();
        for cuts in maker.cuts(bytes.len() - after, &shown) {
            let mut bridge = quiet_bridge();
            for packet in bytes[..known].chunks(MAX_BLOCK as usize / 4) {
                push(&mut bridge, packet);
            }
            bridge.reset();
            let heard = heard_by(&mut bridge, &bytes[after..], &cuts);
            if !heard.is_empty() {
                if misleads(&bytes[quiet.start..])
                    || case == 1 && is_right_by_chance(&bytes[after..], &whole)
                {
                    return Ok(());
                }
                let file = told(&bytes, &cuts);
                return Err(format!(
                    "{heard:?}, case {case}, reset at {known}, from {after} on; {file}"
                ));
            }
        }
        Ok(())
    });
}

/// Streams in a row, refused ones among them, damaged anywhere, and a reset to anywhere: the
/// cuts change nothing, if no block holds two right units, which is told from the stream
/// itself only if it comes in one packet.
#[test]
fn damaged_streams_play_the_same_after_a_reset() {
    runs_of_all_sizes(|maker| {
        let (mut bytes, mut starts) = (Vec::new(), Vec::new());
        for _ in 0..1 + maker.random.below(3) {
            let (plays, named) = (!maker.one_in(3), !maker.one_in(3) || bytes.is_empty());
            let stream = maker.stream(plays, named, Inside::Starts);
            starts.push(bytes.len());
            bytes.extend(&stream.start);
            let blocks = maker.blocks(&stream, Inside::Starts).0;
            starts.extend(starts_of(&blocks, bytes.len()));
            bytes.extend(blocks.concat());
        }
        for _ in 0..maker.random.below(3) {
            maker.damage(&mut bytes, &starts);
        }
        maker.made = bytes.len();
        if bytes.is_empty() {
            return Ok(());
        }
        let before = maker.random.below(bytes.len() as u64 + 1) as usize;
        let after = match maker.one_in(2) {
            true => starts[maker.random.below(starts.len() as u64) as usize],
            false => maker.random.below(bytes.len() as u64) as usize,
        };
        let after = after.min(bytes.len() - 1);
        let shown: Vec<_> = starts.iter().filter_map(|start| start.checked_sub(after)).collect();
        let mut first = None;
        for cuts in maker.cuts(bytes.len() - after, &shown) {
            let mut bridge = quiet_bridge();
            for packet in bytes[..before].chunks(MAX_BLOCK as usize / 4) {
                push(&mut bridge, packet);
            }
            bridge.reset();
            let heard = heard_by(&mut bridge, &bytes[after..], &cuts);
            let (cuts_of_it, first) = first.get_or_insert_with(|| (cuts.clone(), heard.clone()));
            if *first != heard {
                let given = &bytes[after..];
                if [&cuts, &*cuts_of_it].iter().any(|cuts| one_is_a_damaged_block(given, cuts)) {
                    return Ok(());
                }
                let file = told(&bytes, &cuts);
                return Err(format!(
                    "{heard:?}, {first:?}, reset at {before}, from {after} on; {file}"
                ));
            }
        }
        Ok(())
    });
}

/// A reset may lead anywhere. At a block, all the units that follow are heard, and nothing
/// else. In a block, what it holds may be read as one: the cuts change nothing, and nothing
/// but units is heard.
#[test]
fn what_follows_a_reset_is_heard() {
    runs_of_all_sizes(|maker| {
        let stream = maker.stream(true, true, Inside::Starts);
        let (blocks, _) = maker.blocks(&stream, Inside::Starts);
        let bytes = [stream.start.clone(), blocks.concat()].concat();
        maker.made = bytes.len();
        let mut at = stream.start.len();
        let mut units = Vec::new();
        let mut starts = Vec::new();
        for block in &blocks {
            let unit = maker.units.iter().find(|(unit, _)| unit == block);
            units.extend(unit.map(|(_, sample)| (at, *sample)));
            starts.push(at);
            at += block.len();
        }
        let after = match maker.one_in(2) {
            true => starts[maker.random.below(starts.len() as u64) as usize],
            false => maker.random.below(bytes.len() as u64) as usize,
        };
        // Where the reset comes, once the description is known.
        let before = units[0].0 + maker.random.below((bytes.len() - units[0].0) as u64) as usize;
        // Those that end later: a copy of the first fields of the unit that the reset leads
        // into may show its sound.
        let last = units.iter().rposition(|(at, _)| *at <= after).unwrap_or(0);
        let may_be_heard = |sample| units[last..].iter().any(|(_, unit)| *unit == sample);
        let mut first = None;
        let shown: Vec<_> = starts.iter().filter_map(|start| start.checked_sub(after)).collect();
        for cuts in maker.cuts(bytes.len() - after, &shown) {
            let mut bridge = quiet_bridge();
            push(&mut bridge, &bytes[..before]);
            bridge.reset();
            let heard = heard_by(&mut bridge, &bytes[after..], &cuts);
            let expected = units.iter().filter(|(at, _)| *at >= after).map(|(_, sample)| *sample);
            let right = match starts.contains(&after) {
                true => heard.iter().copied().eq(expected),
                false => heard.iter().all(|&s| s == 0 || may_be_heard(s)),
            };
            if !right || *first.get_or_insert_with(|| heard.clone()) != heard {
                // It is a block, which holds units of the stream.
                if is_right_by_chance(&bytes[after..], &blocks) {
                    return Ok(());
                }
                let file = told(&bytes, &cuts);
                return Err(format!("{heard:?}, {first:?}, {before}, {after}; {file}"));
            }
        }
        Ok(())
    });
}
