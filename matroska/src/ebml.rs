// SPDX-License-Identifier: Apache-2.0
// Copyright 2026 The OPY format authors

//! The elements of Matroska that the binding needs (RFC 9559), and how they
//! are written (RFC 8794).
//!
//! What is written follows the size of the input, so memory is asked for and
//! not taken: every `put` may fail.

use std::io;

// Element IDs, with their length marker: those that this crate uses. The names are
// ours: the element around, then what it holds. Each comment gives the name in the
// standard and the section that defines it, and the order is that of the sections.

// RFC 8794: the header of the file, and what may stand anywhere.
/// EBML, 11.2.1.
pub const HEADER: u32 = 0x1A45_DFA3;
/// EBMLVersion, 11.2.2.
pub const HEADER_VERSION: u32 = 0x4286;
/// EBMLReadVersion, 11.2.3.
pub const HEADER_READ_VERSION: u32 = 0x42F7;
/// EBMLMaxIDLength, 11.2.4.
pub const LONGEST_ID: u32 = 0x42F2;
/// EBMLMaxSizeLength, 11.2.5.
pub const LONGEST_SIZE: u32 = 0x42F3;
/// DocType, 11.2.6.
pub const FORMAT: u32 = 0x4282;
/// DocTypeVersion, 11.2.7.
pub const FORMAT_VERSION: u32 = 0x4287;
/// DocTypeReadVersion, 11.2.8.
pub const FORMAT_READ_VERSION: u32 = 0x4285;
/// Void, 11.3.2.
pub const FILLER: u32 = 0xEC;

// RFC 9559: Matroska. ATTACHMENTS, CHAPTERS and TAGS only end a Cluster of unknown size.
/// Segment, 5.1.
pub const SEGMENT: u32 = 0x1853_8067;
/// SeekHead, 5.1.1.
pub const SEEKS: u32 = 0x114D_9B74;
/// Seek, 5.1.1.1.
pub const SEEKS_ENTRY: u32 = 0x4DBB;
/// SeekID, 5.1.1.1.1.
pub const SEEKS_ENTRY_ID: u32 = 0x53AB;
/// SeekPosition, 5.1.1.1.2.
pub const SEEKS_ENTRY_POSITION: u32 = 0x53AC;
/// Info, 5.1.2.
pub const INFO: u32 = 0x1549_A966;
/// TimestampScale, 5.1.2.9.
pub const INFO_TICK: u32 = 0x002A_D7B1;
/// Duration, 5.1.2.10.
pub const INFO_DURATION: u32 = 0x4489;
/// MuxingApp, 5.1.2.13.
pub const INFO_LIBRARY: u32 = 0x4D80;
/// WritingApp, 5.1.2.14.
pub const INFO_PROGRAM: u32 = 0x5741;
/// Cluster, 5.1.3.
pub const CLUSTER: u32 = 0x1F43_B675;
/// Timestamp, 5.1.3.1.
pub const CLUSTER_START: u32 = 0xE7;
/// SimpleBlock, 5.1.3.4.
pub const CLUSTER_BLOCK: u32 = 0xA3;
/// BlockGroup, 5.1.3.5.
pub const CLUSTER_GROUP: u32 = 0xA0;
/// Block, 5.1.3.5.1.
pub const GROUP_BLOCK: u32 = 0xA1;
/// BlockDuration, 5.1.3.5.3.
pub const GROUP_DURATION: u32 = 0x9B;
/// CodecState, 5.1.3.5.6.
pub const GROUP_STATE: u32 = 0xA4;
/// Tracks, 5.1.4.
pub const TRACKS: u32 = 0x1654_AE6B;
/// TrackEntry, 5.1.4.1.
pub const TRACK: u32 = 0xAE;
/// TrackNumber, 5.1.4.1.1.
pub const TRACK_NUMBER: u32 = 0xD7;
/// TrackUID, 5.1.4.1.2.
pub const TRACK_UNIQUE_ID: u32 = 0x73C5;
/// TrackType, 5.1.4.1.3.
pub const TRACK_KIND: u32 = 0x83;
/// FlagLacing, 5.1.4.1.12.
pub const TRACK_LACING: u32 = 0x9C;
/// DefaultDuration, 5.1.4.1.13.
pub const TRACK_UNIT_DURATION: u32 = 0x0023_E383;
/// TrackTimestampScale, 5.1.4.1.15.
pub const TRACK_TICK_SCALE: u32 = 0x0023_314F;
/// Language, 5.1.4.1.19.
pub const TRACK_LANGUAGE: u32 = 0x0022_B59C;
/// LanguageBCP47, 5.1.4.1.20.
pub const TRACK_LANGUAGE_TAG: u32 = 0x0022_B59D;
/// CodecID, 5.1.4.1.21.
pub const TRACK_CODEC: u32 = 0x86;
/// CodecPrivate, 5.1.4.1.22.
pub const TRACK_CODEC_DATA: u32 = 0x63A2;
/// Audio, 5.1.4.1.29.
pub const TRACK_AUDIO: u32 = 0xE1;
/// SamplingFrequency, 5.1.4.1.29.1.
pub const AUDIO_RATE: u32 = 0xB5;
/// Channels, 5.1.4.1.29.3.
pub const AUDIO_CHANNELS: u32 = 0x9F;
/// BitDepth, 5.1.4.1.29.4.
pub const AUDIO_BITS: u32 = 0x6264;
/// ContentEncodings, 5.1.4.1.31.
pub const TRACK_ENCODINGS: u32 = 0x6D80;
/// Cues, 5.1.5.
pub const CUES: u32 = 0x1C53_BB6B;
/// CuePoint, 5.1.5.1.
pub const CUE: u32 = 0xBB;
/// CueTime, 5.1.5.1.1.
pub const CUE_START: u32 = 0xB3;
/// CueTrackPositions, 5.1.5.1.2.
pub const CUE_PLACE: u32 = 0xB7;
/// CueTrack, 5.1.5.1.2.1.
pub const CUE_PLACE_TRACK: u32 = 0xF7;
/// CueClusterPosition, 5.1.5.1.2.2.
pub const CUE_PLACE_CLUSTER: u32 = 0xF1;
/// CueCodecState, 5.1.5.1.2.6.
pub const CUE_PLACE_STATE: u32 = 0xEA;
/// Attachments, 5.1.6.
pub const ATTACHMENTS: u32 = 0x1941_A469;
/// Chapters, 5.1.7.
pub const CHAPTERS: u32 = 0x1043_A770;
/// Tags, 5.1.8.
pub const TAGS: u32 = 0x1254_C367;

/// The largest number that a VINT holds, on eight bytes: 56 bits.
pub const MAX_NUMBER: u64 = (1 << 56) - 1;

/// Appends bytes, or fails if there is no memory for them.
pub fn append(out: &mut Vec<u8>, data: &[u8]) -> io::Result<()> {
    out.try_reserve(data.len()).map_err(|_| io::ErrorKind::OutOfMemory)?;
    out.extend(data);
    Ok(())
}

/// Appends an ID.
pub fn put_id(out: &mut Vec<u8>, id: u32) -> io::Result<()> {
    append(out, &id.to_be_bytes()[id.leading_zeros() as usize / 8..])
}

/// Appends the size of an element, on eight bytes, so that it can be written
/// again in place.
pub fn put_size(out: &mut Vec<u8>, size: u64) -> io::Result<()> {
    append(out, &(1 << 56 | size).to_be_bytes())
}

/// Appends an element that holds `data`.
pub fn put(out: &mut Vec<u8>, id: u32, data: &[u8]) -> io::Result<()> {
    put_id(out, id)?;
    put_size(out, data.len() as u64)?;
    append(out, data)
}

/// Appends an unsigned integer.
pub fn put_uint(out: &mut Vec<u8>, id: u32, value: u64) -> io::Result<()> {
    let bytes = value.to_be_bytes();
    put(out, id, &bytes[(value.leading_zeros() as usize / 8).min(7)..])
}

/// Appends a floating-point number.
pub fn put_float(out: &mut Vec<u8>, id: u32, value: f64) -> io::Result<()> {
    put(out, id, &value.to_be_bytes())
}

/// The value of an unsigned integer element: at most eight bytes.
pub fn uint(data: &[u8]) -> Option<u64> {
    (data.len() <= 8).then(|| data.iter().fold(0, |value, &byte| value << 8 | u64::from(byte)))
}

/// The value of a floating-point element: four or eight bytes.
pub fn float(data: &[u8]) -> Option<f64> {
    match data.len() {
        4 => Some(f32::from_be_bytes(data.try_into().ok()?).into()),
        8 => Some(f64::from_be_bytes(data.try_into().ok()?)),
        _ => None,
    }
}

/// Length in bytes of a number whose first byte is `first`: 1 to 8.
pub fn length(first: u8) -> Option<usize> {
    (first != 0).then(|| first.leading_zeros() as usize + 1)
}

/// A number of variable length (VINT), such as the track number of a Block,
/// where every value counts. `None`: truncated or longer than eight bytes.
pub fn number(data: &[u8]) -> Option<(u64, &[u8])> {
    let length = length(*data.first()?)?;
    let (bytes, rest) = data.split_at_checked(length)?;
    Some((uint(bytes)? & most(length), rest))
}

/// The size of an element, as `number` reads it. With all its bits set, and
/// for a size only, it means "unknown": the inner `None`.
pub fn size(data: &[u8]) -> Option<(Option<u64>, &[u8])> {
    let (value, rest) = number(data)?;
    Some(((value != most(data.len() - rest.len())).then_some(value), rest))
}

/// The largest number on `length` bytes, 1 to 8.
fn most(length: usize) -> u64 {
    (1 << (7 * length)) - 1
}

/// The children of an element in memory: ID and data. The first child that
/// does not fit gives `None`, and is the last one.
pub fn children(mut data: &[u8]) -> impl Iterator<Item = Option<(u32, &[u8])>> {
    core::iter::from_fn(move || {
        if data.is_empty() {
            return None;
        }
        let child = (|| {
            let (id, rest) = data.split_at_checked(length(data[0]).filter(|&l| l <= 4)?)?;
            let (size, rest) = size(rest)?;
            let (body, rest) = rest.split_at_checked(usize::try_from(size?).ok()?)?;
            Some((uint(id)? as u32, body, rest))
        })();
        data = child.map_or(&[], |(.., rest)| rest);
        Some(child.map(|(id, body, _)| (id, body)))
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn elements_come_back() {
        let mut data = Vec::new();
        for value in [0, 1, 255, 256, u64::MAX] {
            put_uint(&mut data, INFO_TICK, value).unwrap();
        }
        put(&mut data, GROUP_BLOCK, b"x").unwrap();
        let found: Vec<_> = children(&data).map(Option::unwrap).collect();
        let values: Vec<_> = found[..5].iter().map(|(_, data)| uint(data).unwrap()).collect();
        assert_eq!(values, [0, 1, 255, 256, u64::MAX]);
        assert!(found[..5].iter().all(|&(id, _)| id == INFO_TICK));
        assert_eq!(found[5], (GROUP_BLOCK, &b"x"[..]));

        // Cut anywhere but between two elements, the last child is an error.
        let whole = |&end: &usize| children(&data[..end]).all(|child| child.is_some());
        assert_eq!((0..data.len()).filter(whole).count(), 6);
    }

    #[test]
    fn numbers() {
        assert_eq!(number(&[0x81, 5]), Some((1, &[5][..])));
        assert_eq!(number(&[0x40, 0x80]), Some((128, &[][..])));
        assert_eq!(number(&[0x40]), None);
        assert_eq!(number(&[0, 1, 1, 1, 1, 1, 1, 1, 1]), None);
        assert_eq!(size(&[0x40, 0x80, 5]), Some((Some(128), &[5][..])));
        assert_eq!(size(&[0x40]), None);
        // All bits set: a number like any other, but not a size.
        for length in 1..=8 {
            let mut data = [0xFF; 8];
            data[0] = (0xFF >> (length - 1)) as u8;
            let data = &data[..length];
            assert_eq!(number(data), Some(((1 << (7 * length)) - 1, &[][..])));
            assert_eq!(size(data), Some((None, &[][..])));
        }
    }

    #[test]
    fn floats() {
        assert_eq!(float(&1f32.to_be_bytes()), Some(1.));
        assert_eq!(float(&2f64.to_be_bytes()), Some(2.));
        assert_eq!(float(&[0; 5]), None);
    }
}
