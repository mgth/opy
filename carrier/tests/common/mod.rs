// SPDX-License-Identifier: Apache-2.0
// Copyright 2026 The OPY format authors

//! Helpers shared by the tests.
#![allow(dead_code)]

use opy_carrier::{
    Carrier, Deframer, Event, File, Header, Limits, Loss, Receiver, Sender, Settings, Unit,
};
use opy_decoder::{crc16, crc16_from, crc32_after, Block, Blocks, Head};
use std::io::Cursor;

pub const NARROW: Carrier = Carrier { rate: 48_000, channels: 2 };
pub const USUAL: Carrier = Carrier { rate: 48_000, channels: 8 };

pub fn wide(channels: u16, rate: u32) -> Carrier {
    Carrier { rate, channels }
}

pub fn uvs(values: &[u64]) -> Vec<u8> {
    let mut out = Vec::new();
    for &value in values {
        let mut value = value;
        while value > 0x7F {
            out.push(value as u8 | 0x80);
            value >>= 7;
        }
        out.push(value as u8);
    }
    out
}

/// The payload of a HEAD: 48 kHz, one element, no filter, no level.
pub fn head(unit: u64, block: u64, total: u64, largest_unit: u64) -> Vec<u8> {
    uvs(&[1, 0, 48_000, 24, unit, block, 160, total, largest_unit, 1, 0, 0])
}

/// A block, but for a UNIT: see [`unit`].
pub fn block(code: u64, payload: &[u8]) -> Vec<u8> {
    let mut out = uvs(&[code, payload.len() as u64]);
    out.extend_from_slice(payload);
    let check = crc16(&out);
    out.extend(check.to_le_bytes());
    out
}

/// Whole blocks, with the checks that they have in a unit with this `fields_check`.
pub fn inside(fields_check: u16, mut blocks: &[u8]) -> Vec<u8> {
    let uv = |data: &[u8], at: usize| {
        let length = data[at..].iter().position(|&byte| byte < 0x80).unwrap() + 1;
        let digits = data[at..at + length].iter().enumerate();
        (at + length, digits.fold(0, |sum, (i, &byte)| sum | usize::from(byte & 0x7F) << (7 * i)))
    };
    let mut out = Vec::new();
    while !blocks.is_empty() {
        let (at, length) = uv(blocks, uv(blocks, 0).0);
        let (checked, rest) = blocks.split_at(at + length);
        out.extend_from_slice(checked);
        out.extend(crc16_from(fields_check, checked).to_le_bytes());
        blocks = &rest[2..];
    }
    out
}

/// A UNIT block that belongs to `head`. `blocks` get the checks of blocks inside it.
pub fn unit(head: &Head, fields: [u64; 4], blocks: &[u8]) -> Vec<u8> {
    let mut payload = uvs(&fields);
    let check = crc16_from(head.unit_checks.crc16, &payload);
    payload.extend(check.to_le_bytes());
    payload.extend(inside(check, blocks));
    let mut out = [uvs(&[3, payload.len() as u64]), payload].concat();
    out.extend(crc32_after(head.unit_checks.crc32, &out).to_le_bytes());
    out
}

/// A file so large that only its start is given: zeros follow, which nothing
/// should read.
#[derive(Debug)]
pub struct Sparse {
    pub start: Vec<u8>,
    pub size: u64,
    pub at: u64,
    /// Bytes read past `start`.
    pub read: usize,
}

impl std::io::Read for Sparse {
    fn read(&mut self, out: &mut [u8]) -> std::io::Result<usize> {
        let left = self.size.saturating_sub(self.at);
        let count = out.len().min(usize::try_from(left).unwrap_or(usize::MAX));
        for byte in &mut out[..count] {
            let start = usize::try_from(self.at).ok().and_then(|at| self.start.get(at));
            self.read += usize::from(start.is_none());
            *byte = start.copied().unwrap_or(0);
            self.at += 1;
        }
        Ok(count)
    }
}

impl std::io::Seek for Sparse {
    fn seek(&mut self, to: std::io::SeekFrom) -> std::io::Result<u64> {
        self.at = match to {
            std::io::SeekFrom::Start(at) => at,
            std::io::SeekFrom::End(by) => self.size.saturating_add_signed(by),
            std::io::SeekFrom::Current(by) => self.at.saturating_add_signed(by),
        };
        Ok(self.at)
    }
}

/// Bytes that look like coded data, and hold preambles too.
pub fn noise(count: usize, seed: u64) -> Vec<u8> {
    let mut state = seed.wrapping_mul(2) | 1;
    let mut next = || {
        state = state.wrapping_mul(0x5851_F42D_4C95_7F2D).wrapping_add(0x1405_7B7E_F767_814F);
        (state >> 56) as u8
    };
    let mut out: Vec<u8> = (0..count).map(|_| next()).collect();
    if count > 64 {
        out[40..46].copy_from_slice(&[0x72, 0xF8, 0x1F, 0x4E, 0x1E, 0]);
    }
    out
}

/// The blocks of a file, in order.
#[derive(Debug, Clone)]
pub struct Made {
    /// Before the first unit.
    pub preamble: Vec<Vec<u8>>,
    pub units: Vec<Vec<u8>>,
    /// Of each unit: `index`, `start`, `count`, and the blocks inside.
    parts: Vec<([u64; 3], Vec<u8>)>,
}

impl Made {
    /// One element, 48 kHz. `sizes` are the bytes of coded data per unit. The
    /// last unit is one sample short.
    pub fn new(unit: u64, sizes: &[usize]) -> Self {
        let last = sizes.len() - 1;
        let counts = (0..sizes.len()).map(|n| unit - u64::from(n == last && unit > 1));
        Self::cut(unit, &counts.zip(sizes.iter().copied()).collect::<Vec<_>>())
    }

    /// The same with units of any length: samples, and bytes of coded data.
    pub fn cut(unit: u64, units: &[(u64, usize)]) -> Self {
        let source = [&uvs(&[4])[..], b"test", &uvs(&[0]), &noise(30, 1)].concat();
        let mut total = 0;
        let parts = units.iter().enumerate().map(|(index, &(count, size))| {
            let start = total;
            total += count;
            let audio = block(5, &[&[0][..], &noise(size, index as u64)].concat());
            ([index as u64, start, count], audio)
        });
        let mut made = Made {
            parts: parts.collect(),
            preamble: vec![Vec::new(), block(10, &source), block(2, &noise(100, 2))],
            units: Vec::new(),
        };
        made.set_head(&head(unit, 4800, total, 0));
        made
    }

    /// Another HEAD, and the checks of the units that go with it.
    pub fn set_head(&mut self, payload: &[u8]) {
        self.preamble[0] = block(1, payload);
        let head = Head::parse(payload).unwrap();
        let units = self.parts.iter().map(|(fields, blocks)| {
            let [index, start, count] = *fields;
            unit(&head, [index, start, count, 0], blocks)
        });
        self.units = units.collect();
    }

    pub fn bytes(&self) -> Vec<u8> {
        [&b"OPY1"[..], &self.preamble.concat(), &self.units.concat()].concat()
    }
}

pub fn vector(name: &str) -> Vec<u8> {
    let path = format!("{}/../vectors/v1/{name}.opy", env!("CARGO_MANIFEST_DIR"));
    std::fs::read(path).unwrap()
}

/// The carrier of a file, and the delay used.
pub fn send(file: &[u8], settings: &Settings) -> (Vec<u8>, u64) {
    let mut file = File::open(Cursor::new(file)).unwrap();
    let mut sender = Sender::new(&mut file, settings.clone()).unwrap();
    let mut out = Vec::new();
    while sender.next_slot(&mut out).unwrap() {}
    assert_eq!(out.len() % sender.summary().slot_bytes, 0);
    (out, sender.summary().delay)
}

/// The HEAD that opens the blocks of a stream.
pub fn head_of(stream: &[u8]) -> Head {
    Head::parse(Blocks::new(stream).next_block().unwrap().unwrap().payload).unwrap()
}

/// The data of the bursts put end to end, less the copies of the configuration.
/// Every burst must stand in its slot, followed by zeros.
pub fn stream(carrier: &[u8]) -> Vec<u8> {
    let (mut at, mut data) = (0, Vec::new());
    while at < carrier.len() {
        let length = usize::from(u16::from_le_bytes([carrier[at + 6], carrier[at + 7]]));
        let (header, bytes) = Header::parse(&carrier[at + 8..][..length]).unwrap();
        data.extend_from_slice(bytes);
        let slot = usize::from(header.period) * header.carrier.frame_bytes();
        assert_eq!(at, header.sequence as usize * slot);
        assert!(carrier[at + 8 + length..at + slot].iter().all(|&byte| byte == 0));
        at += slot;
        assert_eq!(header.flags.end, at == carrier.len());
    }
    let (mut out, mut seen, mut rest) = (Vec::new(), Vec::new(), &data[..]);
    let head = head_of(rest);
    while !rest.is_empty() {
        let block = Blocks::after_head(rest, &head).next_block().unwrap().unwrap();
        let (bytes, after) = rest.split_at(block.size);
        if !matches!(block.code, 1 | 2) || !seen.contains(&bytes) {
            out.extend_from_slice(bytes);
            seen.push(bytes);
        }
        rest = after;
    }
    out
}

/// Where the blocks of `stream` start.
pub fn block_starts(stream: &[u8]) -> impl Iterator<Item = usize> + '_ {
    let (mut at, head) = (0, head_of(stream));
    std::iter::from_fn(move || {
        let Block { size, .. } = Blocks::after_head(&stream[at..], &head).next_block().unwrap()?;
        at += size;
        Some(at - size)
    })
}

/// What a receiver makes of a carrier that comes in pieces of `chunk` bytes.
pub fn receive(carrier: &[u8], chunk: usize) -> Vec<Event> {
    let mut deframer = Deframer::new();
    let mut receiver = Receiver::new(Limits::default());
    let mut events = Vec::new();
    for piece in carrier.chunks(chunk) {
        deframer.push(piece);
        while let Some(burst) = deframer.next_burst() {
            receiver.push(&burst.payload, &mut events);
        }
    }
    events
}

pub fn units(events: &[Event]) -> Vec<&Unit> {
    let units = events.iter().filter_map(|event| match event {
        Event::Unit(unit) => Some(unit),
        _ => None,
    });
    units.collect()
}

pub fn losses(events: &[Event]) -> Vec<Loss> {
    let losses = events.iter().filter_map(|event| match event {
        Event::Lost(loss) => Some(*loss),
        _ => None,
    });
    losses.collect()
}

/// The file that the events describe.
pub fn rebuilt(events: &[Event]) -> Vec<u8> {
    let mut out = b"OPY1".to_vec();
    for event in events {
        match event {
            Event::Head(block) | Event::Programme(block) | Event::Other(block) => out.extend(block),
            Event::Unit(unit) => out.extend(&unit.block),
            Event::Epoch { .. } | Event::Again | Event::Lost(_) | Event::End => {}
        }
    }
    out
}

/// The payload of a burst with a right check, whatever it says.
pub fn payload(header: [u8; 32], data: &[u8]) -> Vec<u8> {
    let mut out = [&header[..], data].concat();
    let check = crc16(&out);
    out.extend(check.to_le_bytes());
    out
}

pub fn header(epoch: u32, sequence: u32, first: u16, flags: u8, due: i32, skip: u32) -> [u8; 32] {
    let mut out = Vec::from(*b"OPY0");
    out.extend([0, flags, 0xC0, 3, 0x80, 0xBB, 0, 0, 8, 0]);
    out.extend(first.to_le_bytes());
    out.extend(epoch.to_le_bytes());
    out.extend(sequence.to_le_bytes());
    out.extend(due.to_le_bytes());
    out.extend(skip.to_le_bytes());
    out.try_into().unwrap()
}

/// The payloads of a carrier whose bursts are intact.
pub fn payloads(carrier: &[u8]) -> Vec<Vec<u8>> {
    let mut deframer = Deframer::new();
    deframer.push(carrier);
    std::iter::from_fn(|| deframer.next_burst()).map(|burst| burst.payload).collect()
}

/// Bursts of these payloads, in slots of 20 ms of 8 channels.
pub fn on_carrier(payloads: &[Vec<u8>]) -> Vec<u8> {
    let mut out = Vec::new();
    for payload in payloads {
        let end = out.len() + 960 * 16;
        out.extend([0x72, 0xF8, 0x1F, 0x4E, 0x1E, 0]);
        out.extend((payload.len() as u16).to_le_bytes());
        out.extend(payload);
        out.resize(end, 0);
    }
    out
}

/// Changes the header of a burst, and makes its check right again.
pub fn change(payload: &mut Vec<u8>, change: impl FnOnce(&mut [u8])) {
    payload.truncate(payload.len() - 2);
    change(&mut payload[..32]);
    let check = crc16(payload);
    payload.extend(check.to_le_bytes());
}
