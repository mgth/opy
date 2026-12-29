// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright 2026 The OPY format authors

//! Whether bytes are a stream of this format: `OPY`, a digit and a HEAD whose check is
//! right, anywhere, or on the first byte a HEAD alone, as the first packet of
//! a container may have it.

use crate::framing::{block_header, is_magic, HEAD, MAGIC, SHORTEST_HEAD};
use bridge_api::RProbe;
use opy_decoder::crc16;

/// The bytes that a host keeps at most until a stream is claimed. To ask for more is of no
/// use.
const MOST_SHOWN: u64 = 1 << 16;

pub fn raw(data: &[u8]) -> RProbe {
    match head(data, true) {
        Start::Here => return RProbe::claim(0),
        Start::Needs(needed) => return pending(0, needed),
        Start::Not => {}
    }
    for start in (0..data.len()).filter(|&start| data[start] == MAGIC[0]) {
        let rest = &data[start..];
        if !is_magic(rest) {
            continue;
        }
        let found = match rest.get(MAGIC.len()..) {
            Some(rest) => head(rest, false),
            None => Start::Needs(1),
        };
        match found {
            Start::Here => return RProbe::claim(start as u32),
            Start::Needs(needed) => return pending(start, needed.saturating_add(MAGIC.len())),
            Start::Not => {}
        }
    }
    RProbe::none(data.len() as u32)
}

fn pending(start: usize, needed: usize) -> RProbe {
    RProbe::pending(start as u32, u32::try_from(needed).unwrap_or(u32::MAX))
}

enum Start {
    Here,
    /// This many bytes are needed to tell, more than there are.
    Needs(usize),
    Not,
}

/// Whether a HEAD starts here, of any version, even if it cannot be played: the user is
/// told why, and nothing that its stream holds is taken for another one. Without `OPY1`
/// before it, only one that says a version, as a digit, is waited for. After `OPY1`, that
/// is enough if the host would never show all of it.
fn head(data: &[u8], alone: bool) -> Start {
    let (code, length, start) = match block_header(data) {
        Ok(Some(header)) => header,
        Ok(None) if data.first().is_none_or(|code| code & 0x7F == HEAD as u8) => {
            return Start::Needs(data.len() + 1)
        }
        _ => return Start::Not,
    };
    if code != HEAD {
        return Start::Not;
    }
    let plausible = length >= SHORTEST_HEAD && data.get(start).is_none_or(|&version| version <= 9);
    if alone && !plausible {
        return Start::Not;
    }
    if !alone && length > MOST_SHOWN - 32 {
        return match data.get(start) {
            Some(_) if plausible => Start::Here,
            Some(_) => Start::Not,
            None => Start::Needs(start + 1),
        };
    }
    let Some(whole) = usize::try_from(length).ok().and_then(|length| length.checked_add(start + 2))
    else {
        return Start::Needs(usize::MAX);
    };
    match data.get(whole - 2..whole) {
        Some(check) if check == crc16(&data[..whole - 2]).to_le_bytes() => Start::Here,
        Some(_) => Start::Not,
        None => Start::Needs(whole),
    }
}
