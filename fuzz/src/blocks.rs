// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright 2026 The OPY format authors

//! Changes a file block by block, and keeps its lengths and checks right, so
//! that what is changed is read and not only refused.

use crate::common::{block, identity, seal_inside, uvs, Random};
use opy_decoder::{crc16, crc16_from, crc32};

/// A block: its type, then what it holds.
#[derive(Clone)]
struct Block {
    code: u64,
    /// The four fields of a UNIT; the whole payload of others.
    payload: Vec<u8>,
    /// Those of a UNIT.
    inside: Vec<Block>,
}

fn uv(data: &mut &[u8]) -> Option<u64> {
    let length = data.iter().take(9).position(|byte| byte & 0x80 == 0)? + 1;
    let (taken, rest) = data.split_at(length);
    *data = rest;
    Some((0..length).map(|i| u64::from(taken[i] & 0x7F) << (7 * i)).sum())
}

/// The blocks of `data`, whatever their checks; the last one is cut if the
/// data is. What is not a block is dropped.
fn parse(mut data: &[u8], in_unit: bool) -> Vec<Block> {
    let mut out = Vec::new();
    while !data.is_empty() {
        let Some(code) = uv(&mut data) else { break };
        let Some(length) = uv(&mut data) else { break };
        let length = usize::try_from(length).unwrap_or(usize::MAX).min(data.len());
        let (payload, rest) = data.split_at(length);
        data = rest.get(if code == 3 { 4 } else { 2 }..).unwrap_or(&[]);
        let mut left = payload;
        let fields = (0..4).try_for_each(|_| uv(&mut left).map(drop));
        out.push(match fields {
            Some(()) if code == 3 && !in_unit => {
                let fields = payload[..payload.len() - left.len()].to_vec();
                let inside = left.get(2..).unwrap_or(&[]);
                Block { code, payload: fields, inside: parse(inside, true) }
            }
            _ => Block { code, payload: payload.to_vec(), inside: vec![] },
        });
    }
    out
}

/// The blocks with right checks, those of the units for this H.
fn write(blocks: &[Block], h: &[u8]) -> Vec<u8> {
    let one = |b: &Block| match b.code {
        3 => {
            let fields_check = crc16_from(crc16(h), &b.payload);
            let mut inside = write(&b.inside, h);
            seal_inside(&mut inside, &[0xFFFF], fields_check);
            let payload = [&b.payload[..], &fields_check.to_le_bytes(), &inside].concat();
            let out = [uvs(&[3, payload.len() as u64]), payload].concat();
            let check = crc32(&[h, &out].concat());
            [out, check.to_le_bytes().to_vec()].concat()
        }
        _ => block(b.code, &b.payload),
    };
    blocks.iter().flat_map(one).collect()
}

/// A whole file. The checks of its units are for the HEAD that it has now.
fn write_file(blocks: &[Block]) -> Vec<u8> {
    let head = blocks.iter().find(|b| b.code == 1);
    let h = head.and_then(|b| identity(&b.payload)).unwrap_or_default();
    [b"OPY1".to_vec(), write(blocks, &h)].concat()
}

/// The same file with right lengths and checks.
pub fn repaired(data: &[u8]) -> Vec<u8> {
    let blocks = data.strip_prefix(b"OPY1").unwrap_or(data);
    write_file(&parse(blocks, false))
}

/// Changes one block: its content by `mutate`, which is given a buffer, the
/// size in use and the size allowed, or its type, place or number.
pub fn change(
    data: &[u8],
    seed: u32,
    mut mutate: impl FnMut(&mut [u8], usize, usize) -> usize,
) -> Vec<u8> {
    let mut random = Random(u64::from(seed) << 1 | 1);
    let blocks = data.strip_prefix(b"OPY1").unwrap_or(data);
    let mut file = parse(blocks, false);
    // In a unit or in the file itself.
    let units = file.iter().filter(|b| !b.inside.is_empty()).count() as u64;
    let list = match units {
        0 => &mut file,
        _ if random.below(4) == 0 => &mut file,
        _ => {
            let nth = random.below(units) as usize;
            &mut file.iter_mut().filter(|b| !b.inside.is_empty()).nth(nth).unwrap().inside
        }
    };
    if list.is_empty() {
        list.push(Block { code: random.below(15), payload: vec![], inside: vec![] });
    }
    let at = random.below(list.len() as u64) as usize;
    match random.below(20) {
        0 => drop(list.remove(at)),
        1 => {
            let to = random.below(list.len() as u64) as usize;
            list.swap(at, to);
        }
        2 => {
            let copy = list[at].clone();
            list.insert(at, copy);
        }
        3 => list[at].code = random.pick(&[1, 2, 3, 4, 5, 6, 7, 8, 10, 12, 14]),
        _ => {
            let payload = &mut list[at].payload;
            let size = payload.len();
            payload.resize(size + 64, 0);
            let most = payload.len();
            let size = mutate(payload, size, most);
            payload.truncate(size);
        }
    }
    write_file(&file)
}
