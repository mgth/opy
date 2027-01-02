// SPDX-License-Identifier: Apache-2.0
// Copyright 2026 The OPY format authors

//! The file to send: where its units are, without holding them in memory.

use crate::burst::MAX_BLOCK;
use crate::Error;
use opy_decoder::{after_signature, Block, BlockType, Blocks, Head, LevelCheck, Unit, UnitFields};
use std::io::{BufRead, BufReader, Read, Seek, SeekFrom};

/// The two integers that open a block.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Opening {
    /// They go on after the bytes given.
    Short,
    /// An integer longer than nine bytes, or a length that cannot be counted.
    Invalid,
    /// The type, and the bytes of the whole block.
    Block(u64, u64),
}

#[cfg(test)]
thread_local! {
    /// Calls of [`opening`].
    pub(crate) static OPENINGS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

/// Reads the type and the length at the start of `bytes`.
pub(crate) fn opening(bytes: &[u8]) -> Opening {
    #[cfg(test)]
    OPENINGS.set(OPENINGS.get() + 1);
    let mut at = 0;
    let mut values = [0u64; 2];
    for value in &mut values {
        for group in 0.. {
            if group == 9 {
                return Opening::Invalid;
            }
            let Some(&byte) = bytes.get(at) else { return Opening::Short };
            at += 1;
            *value |= u64::from(byte & 0x7F) << (7 * group);
            if byte & 0x80 == 0 {
                break;
            }
        }
    }
    // A UNIT ends with a crc32.
    let check = if values[0] == 3 { 4 } else { 2 };
    match values[1].checked_add(at as u64 + check) {
        Some(total) => Opening::Block(values[0], total),
        None => Opening::Invalid,
    }
}

/// The longest type and length of a block.
const LONGEST_START: usize = 2 * 9;

/// The longest fields at the start of a UNIT: four integers and `fields_check`.
const LONGEST_FIELDS: u64 = 4 * 9 + 2;

/// The most units of a file: the index of so many takes 134 MB.
const MAX_UNITS: u64 = 1 << 22;

/// Makes room for `count` more values, or says that there is none.
pub(crate) fn reserve<T>(values: &mut Vec<T>, count: usize) -> Result<(), Error> {
    values.try_reserve(count).map_err(|_| Error::Io(std::io::ErrorKind::OutOfMemory.into()))
}

/// The bytes from `from` to `to`, if they may be sent together after `lead`
/// bytes.
fn held(lead: usize, from: u64, to: u64) -> Result<u32, Error> {
    match u32::try_from(to - from) {
        Ok(bytes) if bytes as usize <= MAX_BLOCK.saturating_sub(lead) => Ok(bytes),
        _ => Err(Error::TooLarge("a unit, with the blocks sent before it")),
    }
}

/// What is sent for one unit: its UNIT block, after the blocks to be skipped
/// that the file has before it. The last one takes those after it too.
#[derive(Debug, Clone, Copy)]
pub(crate) struct Item {
    /// Where its bytes start in the file.
    at: u64,
    /// `start`: the position in the stream of the first sample of the unit.
    pub start: u64,
    /// Bytes before the UNIT block, of that block, and in all.
    pub before: u32,
    unit: u32,
    pub length: u32,
}

/// A file of the format, read once from block to block. The content of the
/// units is read, and verified, when they are sent.
#[derive(Debug)]
pub struct File<R> {
    input: BufReader<R>,
    head: Head,
    /// Every block before the first UNIT.
    pub(crate) preamble: Vec<u8>,
    /// HEAD and PROGRAMME alone: the copy that is repeated.
    pub(crate) copy: Vec<u8>,
    pub(crate) programme: bool,
    pub(crate) items: Vec<Item>,
    /// Samples per element, in all the units.
    pub(crate) samples: u64,
}

fn invalid(error: opy_decoder::Error) -> Error {
    Error::Stream(error)
}

impl<R: Read + Seek> File<R> {
    /// Reads the blocks before the first unit, and finds every unit.
    pub fn open(input: R) -> Result<Self, Error> {
        use opy_decoder::Error::{
            InvalidUnitCount, InvalidUnitIndex, InvalidUnitStart, MisplacedBlock, MissingProgramme,
            Truncated, UnknownBlock,
        };
        let mut input = BufReader::new(input);
        let size = input.seek(SeekFrom::End(0))?;
        input.rewind()?;
        let mut magic = Vec::new();
        input.by_ref().take(4).read_to_end(&mut magic)?;
        after_signature(&magic).map_err(invalid)?;

        let (mut preamble, mut copy) = (Vec::new(), Vec::new());
        let (mut head, mut programme, mut source) = (None, false, false);
        // What HEAD announces, and the bytes of PROGRAMME and SOURCE.
        let (mut level, mut configuration): (Option<LevelCheck>, _) = (None, 0);
        let mut samples = 0;
        let mut items: Vec<Item> = Vec::new();
        // Where the block at hand starts, and the end of the last UNIT.
        let (mut at, mut unit_end) = (4u64, 0u64);
        let mut opened = Vec::with_capacity(LONGEST_START);
        while let Some((code, total)) = next_opening(&mut input, &mut opened)? {
            // The rest of it is read or passed over below.
            let left = total - opened.len() as u64;
            let end = at.checked_add(total).filter(|&end| end <= size);
            let end = end.ok_or(invalid(Truncated))?;
            if code == 3 {
                let (Some(head), Some(level)) = (&head, &mut level) else {
                    return Err(invalid(MisplacedBlock(code)));
                };
                let head: &Head = head;
                if items.is_empty() {
                    if source && !programme {
                        return Err(invalid(MissingProgramme));
                    }
                    unit_end = at;
                }
                let index = items.len() as u64;
                if index == MAX_UNITS {
                    return Err(Error::TooLarge("the number of units"));
                }
                // Any unit but the first may be sent after a copy: it depends on
                // where the epoch starts.
                let lead = if items.is_empty() { preamble.len() } else { copy.len() };
                let length = held(lead, unit_end, end)?;
                // Its first fields: what follows them is passed over.
                let from = opened.len();
                input.by_ref().take(left.min(LONGEST_FIELDS)).read_to_end(&mut opened)?;
                let unit = UnitFields::parse(&opened[from..], head)?;
                let UnitFields { index: found, start, count, .. } = unit;
                if found != index {
                    return Err(invalid(InvalidUnitIndex(found)));
                }
                if start != samples {
                    return Err(invalid(InvalidUnitStart(start)));
                }
                let count = count as u64;
                if head.total != 0 && count > head.total - start {
                    return Err(invalid(InvalidUnitCount(count)));
                }
                level.unit_fields(&unit, usize::try_from(total).unwrap_or(usize::MAX))?;
                samples += count;
                let before = (at - unit_end) as u32;
                reserve(&mut items, 1)?;
                let unit = length - before;
                items.push(Item { at: unit_end, start, before, unit, length });
                unit_end = end;
                input.seek_relative((total - opened.len() as u64) as i64)?;
            } else if items.is_empty() {
                let from = preamble.len();
                if held(0, 4, end).is_err() {
                    return Err(Error::TooLarge("the blocks before the first unit"));
                }
                reserve(&mut preamble, total as usize)?;
                preamble.extend_from_slice(&opened);
                input.by_ref().take(left).read_to_end(&mut preamble)?;
                let bytes = &preamble[from..];
                let block = Blocks::new(bytes).next_block()?.ok_or(invalid(Truncated))?;
                if let (BlockType::Programme | BlockType::Source, Some(level)) =
                    (block.kind, &level)
                {
                    configuration += block.size;
                    level.configuration(configuration)?;
                }
                match (block.kind, &head) {
                    (BlockType::Head, None) => {
                        let read = Head::parse(block.payload)?;
                        if read.total.div_ceil(read.unit_size as u64) > MAX_UNITS {
                            return Err(Error::TooLarge("the number of units"));
                        }
                        level = Some(LevelCheck::new(&read));
                        head = Some(read);
                        reserve(&mut copy, bytes.len())?;
                        copy.extend_from_slice(bytes);
                    }
                    (BlockType::Programme, Some(_)) if !programme => {
                        programme = true;
                        reserve(&mut copy, bytes.len())?;
                        copy.extend_from_slice(bytes);
                    }
                    (BlockType::Source, Some(_)) => source = true,
                    (BlockType::Skipped, Some(_)) => {}
                    _ => return Err(invalid(MisplacedBlock(code))),
                }
            } else if matches!(code, 1 | 2 | 4 | 5 | 6 | 10 | 14 | 16) {
                return Err(invalid(MisplacedBlock(code)));
            } else if code % 2 != 0 {
                return Err(invalid(UnknownBlock(code)));
            } else {
                held(copy.len(), unit_end, end)?;
                input.seek_relative(left as i64)?;
            }
            at = end;
        }
        let head = head.ok_or(invalid(Truncated))?;
        let lead = if items.len() == 1 { preamble.len() } else { copy.len() };
        match items.last_mut() {
            Some(last) => last.length = held(lead, last.at, at)?,
            None => return Err(invalid(Truncated)),
        }
        if head.total != 0 && samples != head.total {
            return Err(invalid(Truncated));
        }
        Ok(File { input, head, preamble, copy, programme, items, samples })
    }

    /// The header of the file.
    pub fn head(&self) -> &Head {
        &self.head
    }

    /// Number of units.
    pub fn units(&self) -> usize {
        self.items.len()
    }

    /// Samples per element, whether HEAD states them or not.
    pub fn samples(&self) -> u64 {
        self.samples
    }

    /// Samples in unit `index`.
    pub(crate) fn unit_samples(&self, index: usize) -> Option<u64> {
        let item = self.items.get(index)?;
        let end = self.items.get(index + 1).map_or(self.samples, |next| next.start);
        Some(end - item.start)
    }

    /// Bytes of the longest UNIT block.
    pub fn longest_unit(&self) -> usize {
        self.items.iter().map(|item| item.unit as usize).max().unwrap_or(0)
    }

    /// Appends the bytes of item `index`, once verified.
    pub(crate) fn read(&mut self, index: usize, out: &mut Vec<u8>) -> Result<(), Error> {
        let item = self.items[index];
        let from = out.len();
        reserve(out, item.length as usize)?;
        // Relative, to keep what the buffer holds: items are read in order.
        let position = self.input.stream_position()?;
        self.input.seek_relative(item.at as i64 - position as i64)?;
        // `length` was inside the file when it was opened.
        self.input.by_ref().take(item.length.into()).read_to_end(out)?;
        let mut blocks = Blocks::after_head(&out[from..], &self.head);
        while let Some(Block { kind, payload, .. }) = blocks.next_block()? {
            if kind == BlockType::Unit {
                let unit = Unit::parse(payload, &self.head)?;
                // As when the file was opened.
                if unit.index != index as u64 {
                    return Err(invalid(opy_decoder::Error::InvalidUnitIndex(unit.index)));
                }
                if unit.start != item.start {
                    return Err(invalid(opy_decoder::Error::InvalidUnitStart(unit.start)));
                }
                if Some(unit.count as u64) != self.unit_samples(index) {
                    return Err(invalid(opy_decoder::Error::InvalidUnitCount(unit.count as u64)));
                }
                if unit.needs_programme() && !self.programme {
                    return Err(invalid(opy_decoder::Error::MissingProgramme));
                }
            }
        }
        match out.len() - from == item.length as usize {
            true => Ok(()),
            false => Err(invalid(opy_decoder::Error::Truncated)),
        }
    }
}

/// Reads the two integers that open the block that comes next into `bytes`, and
/// no more, so that nothing is read twice. Gives its type and its size, those
/// bytes included, or `None` at the end of the file.
fn next_opening(
    input: &mut impl BufRead,
    bytes: &mut Vec<u8>,
) -> Result<Option<(u64, u64)>, Error> {
    bytes.clear();
    loop {
        if input.by_ref().take(1).read_to_end(bytes)? == 0 {
            return match bytes.is_empty() {
                true => Ok(None),
                false => Err(invalid(opy_decoder::Error::Truncated)),
            };
        }
        match opening(bytes) {
            Opening::Block(code, total) => return Ok(Some((code, total))),
            Opening::Short => {}
            Opening::Invalid => return Err(invalid(opy_decoder::Error::IntegerTooLong)),
        }
    }
}
