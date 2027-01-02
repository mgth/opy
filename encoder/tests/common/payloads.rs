// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright 2026 The OPY format authors

//! Metadata payloads, written bit by bit.

use opy_encoder::object_metadata::Payloads;

/// Writes a payload field by field.
#[derive(Clone, Default)]
pub struct Bits(pub Vec<bool>);

impl Bits {
    pub fn put(&mut self, value: u32, bits: u32) -> &mut Self {
        self.0
            .extend((0..bits).rev().map(|bit| value >> bit & 1 == 1));
        self
    }

    pub fn bytes(&self) -> Vec<u8> {
        let byte = |bits: &[bool]| {
            let whole = bits.iter().chain(std::iter::repeat(&false)).take(8);
            whole.fold(0, |all, &bit| all << 1 | u8::from(bit))
        };
        self.0.chunks(8).map(byte).collect()
    }
}

/// What a payload states for an object in one update block.
#[derive(Clone, Copy)]
pub enum Object {
    Inactive,
    /// Codes of x, y and z as sent, and gain in dB.
    At([u32; 3], Option<i32>),
}

/// A payload for the LFE channel and some objects. Each update block has an
/// offset in steps of 32 samples, a ramp, and one state per object.
pub fn payload(sample_offset: u32, blocks: &[(u32, u32, Vec<Object>)]) -> Vec<u8> {
    repeated(1, sample_offset, blocks)
}

/// The same with its object element written several times.
pub fn repeated(times: u32, sample_offset: u32, blocks: &[(u32, u32, Vec<Object>)]) -> Vec<u8> {
    let element = object_element(sample_offset, blocks);
    assemble(blocks[0].2.len(), &vec![(1, element); times as usize])
}

/// The body of an object element, the LFE channel at 0 dB.
pub fn object_element(sample_offset: u32, blocks: &[(u32, u32, Vec<Object>)]) -> Bits {
    object_element_with_bed(sample_offset, blocks, Object::At([0; 3], Some(0)))
}

/// The same with this state of the LFE channel, whose position is not written.
pub fn object_element_with_bed(
    sample_offset: u32,
    blocks: &[(u32, u32, Vec<Object>)],
    bed: Object,
) -> Bits {
    let objects = blocks[0].2.len();
    let mut element = Bits::default();
    element.put(0, 1); // b_discard_unknown_element
    element.put(2, 2).put(sample_offset, 5);
    element.put(blocks.len() as u32 - 1, 3);
    for (offset, ramp, _) in blocks {
        element.put(*offset, 6).put(3, 2).put(0, 1).put(*ramp, 11);
    }
    element.put(1, 1); // no reserved data
    fn gain(element: &mut Bits, gain: Option<i32>) -> &mut Bits {
        match gain {
            None => element.put(1, 2),
            Some(0) => element.put(0, 2),
            Some(db) => element
                .put(2, 2)
                .put((if db > 0 { 15 - db } else { 14 - db }) as u32, 6),
        }
    }
    for index in 0..=objects {
        for (number, (_, _, states)) in blocks.iter().enumerate() {
            let object = index.checked_sub(1).map(|i| states[i]);
            let Object::At([x, y, z], level) = object.unwrap_or(bed) else {
                element.put(1, 1).put(0, 1);
                continue;
            };
            element.put(0, 1);
            if number > 0 {
                element.put(1, 2); // basic information given in full
            }
            gain(&mut element, level).put(1, 1); // default priority
            if object.is_some() {
                if number > 0 {
                    element.put(1, 2).put(0, 1); // in full, not differential
                }
                element.put(x, 6).put(y, 6).put(1, 1).put(z, 4);
                element.put(0, 1); // no distance
                element.put(0, 3).put(1, 1); // no zone constraint, elevation
                element.put(0, 2).put(0, 1).put(0, 1); // no size, screen, snap
            }
            element.put(0, 1); // no additional data
        }
    }
    element
}

/// The body of an object description: whether each element, the LFE channel
/// first, is dialogue in each of its blocks.
pub fn description(dialogue: &[&[bool]]) -> Bits {
    let mut element = Bits::default();
    element.put(0, 1); // b_discard_unknown_element
    element.put(dialogue[0].len() as u32 - 1, 3);
    element.put(1, 1).put(0, 2); // present, one bit per indication
    for &indication in dialogue.iter().copied().flatten() {
        element.put(u32::from(indication), 1);
    }
    element
}

/// The body of an extended object element, for active objects in one update block:
/// one step of the finer grid to the right, and a divergence of 0.704833.
#[allow(dead_code)] // Not in every test program.
pub fn extended_object_element(objects: usize) -> Bits {
    let mut element = Bits::default();
    element.put(0, 1); // b_discard_unknown_element
    element.put(1, 1);
    for _ in 0..objects {
        element.put(1, 1).put(0, 2).put(2, 2); // stated, by table, its entry
    }
    element.put(1, 1);
    for _ in 0..objects {
        element.put(1, 1).put(1, 3).put(0, 2); // stated, for x alone, one step
    }
    element
}

/// A payload for the LFE channel and some objects, made of these elements: the
/// type and the body of each.
pub fn assemble(objects: usize, elements: &[(u32, Bits)]) -> Vec<u8> {
    let mut out = Bits::default();
    out.put(0, 2).put(objects as u32, 5);
    out.put(1, 1).put(1, 1); // objects only, and the LFE channel
    out.put(0, 1).put(elements.len() as u32, 4);
    for (kind, element) in elements {
        let length = element.0.len().div_ceil(8);
        let size = length as u32 - 1;
        assert!(size < 272);
        out.put(*kind, 4);
        if size >= 16 {
            out.put((size >> 4) - 1, 4).put(1, 1);
        }
        out.put(size & 15, 4).put(0, 1);
        out.0.extend(&element.0);
        out.0
            .resize(out.0.len() + length * 8 - element.0.len(), false);
    }
    out.bytes()
}

pub fn stream(payloads: Vec<(u64, Vec<u8>)>) -> Payloads {
    Payloads {
        codec: "some format".into(),
        sample_rate: 48_000,
        dialogue_level: None,
        payloads,
        gains: [None, None],
    }
}
