// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright 2026 The OPY format authors

//! Reads a file unit by unit, `.opy` or Matroska, with a bounded memory.

use std::fs::File;
use std::io::{BufReader, Read, Seek, SeekFrom};
use std::path::Path;

use opy_decoder::{
    after_signature, BlockType, Blocks, Decoder, Error, Head, LevelCheck, Programme, Reader, Unit,
    UnitFields,
};
use opy_encoder::block::{Reader as Fields, StreamError, SIGNATURE, UNIT};
use opy_encoder::header::Header;
use opy_encoder::level::bounds;
use opy_matroska::{largest_block, Reader as Track, MAX_CODEC_PRIVATE};

/// The most bytes read for one unit of a file that claims no level: more than any
/// that a decoder has the memory for.
const LARGEST_UNIT: usize = 1 << 28;

/// What a file says before its first unit.
pub struct Start {
    /// For messages.
    pub name: String,
    pub head: Head,
    /// The same, with the filters and the rest as the encoder has them.
    pub header: Header,
    /// What the level of HEAD does not already ensure.
    claims: Vec<Claim>,
    bytes: Vec<u8>,
}

/// The level that a presentation claims. The result relies on it, so it is checked.
struct Claim {
    /// The number of the presentation, from 1.
    number: usize,
    /// Goes by that level.
    head: Head,
    /// An element may use more references than it allows, which only decoding tells.
    counts_references: bool,
}

impl Claim {
    fn beyond(&self, error: Error) -> String {
        beyond(self.number, self.head.level, error)
    }
}

fn beyond(number: usize, level: u8, error: Error) -> String {
    match error {
        Error::LevelExceeded(limit) => {
            format!("presentation {number} claims level {level}, and goes beyond it: {limit}")
        }
        error => format!("presentation {number}: {error}"),
    }
}

/// Those of a file with so many bytes of PROGRAMME and SOURCE before its first unit.
fn claims(head: &Head, programme: &Programme, configuration: usize) -> Result<Vec<Claim>, String> {
    let mut claims = vec![];
    for (number, presentation) in (1..).zip(&programme.presentations) {
        let level = presentation.level;
        if level == 0 || head.level != 0 && head.level <= level {
            continue;
        }
        let own = head.for_presentation(presentation).and_then(|head| {
            LevelCheck::new(&head).configuration(configuration)?;
            Ok(head)
        });
        let own = own.map_err(|e| beyond(number, level, e))?;
        let references = |level| bounds(level).map_or(u64::MAX, |level| level.references);
        let groups = &own.coding_groups;
        let size = |&e: &usize| groups.iter().filter(|&&g| g == groups[e]).count() as u64;
        let needed = (0..own.elements()).filter(|&e| own.counted.holds(e));
        let most = needed.map(|e| size(&e) - 1).max().unwrap_or(0);
        claims.push(Claim {
            number,
            counts_references: own.cross_prediction
                && references(level) < most.min(references(head.level)),
            head: own,
        });
    }
    Ok(claims)
}

/// The units of a file, in order.
pub struct Units {
    kind: Kind,
    /// Number and first sample of the next one.
    next: (u64, u64),
    level: LevelCheck,
    /// That of each of [`Start::claims`].
    claims: Vec<LevelCheck>,
}

enum Kind {
    /// The first unit is at the byte `first`.
    File { file: BufReader<File>, first: u64 },
    /// `origin` is the first sample, on the clock of the track.
    Track {
        track: Box<Track<BufReader<File>>>,
        origin: u64,
    },
}

/// A UNIT block, whole. Only its first fields have been read.
pub struct Packet {
    pub block: Vec<u8>,
    pub index: u64,
    /// Its first sample.
    pub start: u64,
    /// Samples.
    pub count: usize,
}

/// Opens a file and reads its start.
pub fn open(path: &Path) -> Result<(Start, Units), String> {
    let name = path.display().to_string();
    opened(path, &name).map_err(|e| format!("{name}: {e}"))
}

fn opened(path: &Path, name: &str) -> Result<(Start, Units), String> {
    let mut file = BufReader::new(File::open(path).map_err(text)?);
    let mut signature = vec![];
    (&mut file)
        .take(4)
        .read_to_end(&mut signature)
        .map_err(text)?;
    let (bytes, mut kind) = if signature == opy_matroska::SIGNATURE {
        file.rewind().map_err(text)?;
        let track = Track::open(file).map_err(text)?;
        let bytes = track.codec_private().to_vec();
        (
            bytes,
            Kind::Track {
                track: Box::new(track),
                origin: 0,
            },
        )
    } else {
        after_signature(&signature).map_err(text)?;
        let bytes = read_start(&mut file)?;
        let first = bytes.len() as u64;
        file.seek(SeekFrom::Start(first)).map_err(text)?;
        (bytes, Kind::File { file, first })
    };
    // HEAD first: a file that needs a tool left out of this program is refused for
    // that, whatever comes after.
    let reader = Reader::open(&bytes).map_err(text)?;
    let head = reader.head().clone();
    let programme = reader.programme().map_err(text)?;
    let programme = programme
        .ok_or("it has no description of its programme: nothing tells what its elements are")?;
    reader
        .sources(Some(&programme))
        .try_for_each(|s| s.map(drop))
        .map_err(text)?;
    if let Kind::Track { track, origin } = &mut kind {
        track.set_level(head.level);
        *origin = programme.start.max(0) as u64;
    }
    let head_payload = first_payload(&bytes)?;
    let header = Header::read(head_payload).map_err(text)?;
    // They would be lost.
    if has_later_fields(head_payload, &header).map_err(text)? {
        return Err("its header has fields that this program does not know".into());
    }
    let given = programme_payload(&bytes)?;
    let again = |say_none| crate::programme::payload(&programme, programme.tool, say_none);
    if again(true) != given && again(false) != given {
        return Err(
            "the description of its programme has fields that this program does not \
                    know, or cannot write again as they are"
                .into(),
        );
    }
    let blocks = &bytes[SIGNATURE.len()..];
    let first = Blocks::new(blocks).next_block().map_err(text)?;
    // There is nothing but PROGRAMME and SOURCE after HEAD.
    let configuration = blocks.len() - first.map_or(0, |head| head.size);
    let claims = claims(&head, &programme, configuration)?;
    drop(programme);
    let start = Start {
        name: name.into(),
        head,
        header,
        claims,
        bytes,
    };
    let units = Units {
        kind,
        next: (0, 0),
        level: LevelCheck::new(&start.head),
        claims: start.checks(),
    };
    Ok((start, units))
}

fn text(error: impl std::fmt::Display) -> String {
    error.to_string()
}

impl Start {
    fn checks(&self) -> Vec<LevelCheck> {
        let heads = self.claims.iter().map(|claim| &claim.head);
        heads.map(LevelCheck::new).collect()
    }

    /// It was read once already.
    pub fn programme(&self) -> Programme<'_> {
        let reader = Reader::open(&self.bytes).expect("read before");
        // The lifetime is that of the bytes, not of the reader.
        reader
            .programme()
            .expect("read before")
            .expect("there is one")
    }

    /// The payloads of the SOURCE blocks before the first unit.
    pub fn sources(&self) -> Vec<&[u8]> {
        let blocks = Fields::new(&self.bytes[SIGNATURE.len()..]);
        payloads(blocks, opy_encoder::block::SOURCE).collect()
    }
}

/// The payloads of the blocks of this type.
fn payloads(mut blocks: Fields<'_>, kind: u64) -> impl Iterator<Item = &[u8]> {
    std::iter::from_fn(move || blocks.block().ok().flatten())
        .filter(move |block| block.0 == kind)
        .map(|block| block.1)
}

fn first_payload(bytes: &[u8]) -> Result<&[u8], String> {
    let blocks = Fields::new(&bytes[SIGNATURE.len()..]);
    let head = payloads(blocks, opy_encoder::block::HEAD).next();
    head.ok_or_else(|| "no header".into())
}

/// Whether HEAD goes on after `level`, its last field in this version. The fields may be
/// written in other ways than the encoder does, and `level` may be left out.
fn has_later_fields(payload: &[u8], header: &Header) -> Result<bool, StreamError> {
    let mut fields = Fields::new(payload);
    // The version.
    fields.bytes(1)?;
    // From `tools` to `elements`, the groups, `stages`, two for each, and `level`.
    let count = 9 + header.elements() + 1 + 2 * header.filters.len() + 1;
    for _ in 0..count {
        if fields.rest().is_empty() {
            return Ok(false);
        }
        fields.uv()?;
    }
    Ok(!fields.rest().is_empty())
}

/// Checks that there is nothing else than what this program can write again, and
/// returns the payload of PROGRAMME.
fn programme_payload(bytes: &[u8]) -> Result<&[u8], String> {
    let mut blocks = Blocks::new(&bytes[SIGNATURE.len()..]);
    let mut programme = None;
    while let Some(block) = blocks.next_block().map_err(text)? {
        match block.kind {
            BlockType::Head | BlockType::Source => {}
            BlockType::Programme => programme = Some(block.payload),
            _ => return Err(unknown(block.code)),
        }
    }
    programme.ok_or_else(|| "no programme".into())
}

/// Such a block may name elements by their number, which changes here.
pub fn unknown(code: u64) -> String {
    format!("it holds a block of type {code}, which this program cannot carry over")
}

/// The type and the length of the next block; `None` at the end of the file.
fn block_header(file: &mut impl Read) -> Result<Option<(u64, u64, Vec<u8>)>, String> {
    let mut bytes = vec![];
    let mut fields = [0; 2];
    for field in &mut fields {
        for place in 0.. {
            let mut byte = [0];
            if file.read(&mut byte).map_err(text)? == 0 {
                return if bytes.is_empty() {
                    Ok(None)
                } else {
                    Err(ENDS_EARLY.into())
                };
            }
            bytes.push(byte[0]);
            if place == 9 {
                return Err("integer longer than nine bytes".into());
            }
            *field |= u64::from(byte[0] & 0x7F) << (7 * place);
            if byte[0] < 0x80 {
                break;
            }
        }
    }
    Ok(Some((fields[0], fields[1], bytes)))
}

const ENDS_EARLY: &str = "the file ends too early";

/// The rest of a block of this many bytes after `bytes`. A false length takes no more
/// memory than the file has bytes.
fn read_rest(file: &mut impl Read, bytes: &mut Vec<u8>, length: u64) -> Result<(), String> {
    match file.take(length).read_to_end(bytes).map_err(text)? as u64 {
        read if read == length => Ok(()),
        _ => Err(ENDS_EARLY.into()),
    }
}

/// The signature and the blocks before the first unit.
fn read_start(file: &mut impl Read) -> Result<Vec<u8>, String> {
    let mut start = SIGNATURE.to_vec();
    while let Some((kind, length, header)) = block_header(file)? {
        if kind == UNIT {
            break;
        }
        // With its check.
        let rest = length.saturating_add(2);
        let room = MAX_CODEC_PRIVATE.saturating_sub(start.len() + header.len());
        if rest > room as u64 {
            return Err("too much data before the first unit".into());
        }
        start.extend(header);
        read_rest(file, &mut start, rest)?;
    }
    Ok(start)
}

impl Units {
    /// The next unit, or `None` after the last one. The file must be a whole stream,
    /// and a track must have the times that an encoder gives it: the result could not
    /// keep others.
    pub fn next(&mut self, start: &Start) -> Result<Option<Packet>, String> {
        self.read(start).map_err(|e| format!("{}: {e}", start.name))
    }

    fn read(&mut self, start: &Start) -> Result<Option<Packet>, String> {
        let head = &start.head;
        let (index, sample) = self.next;
        // `None` is the end, and nothing else is.
        let next = match &mut self.kind {
            Kind::File { file, .. } => {
                let most = if head.level == 0 {
                    LARGEST_UNIT
                } else {
                    largest_block(head.level)
                };
                match block_header(file)? {
                    None => None,
                    Some((UNIT, length, mut block)) if length <= most as u64 => {
                        read_rest(file, &mut block, length + 4)?;
                        Some((block, None))
                    }
                    Some((UNIT, ..)) => return Err(format!("unit {index} is too large")),
                    Some((kind, ..)) => return Err(unknown(kind)),
                }
            }
            Kind::Track { track, origin } => {
                let tick = track.tick();
                let block = track.next_block().map_err(text)?;
                let block =
                    block.map(|block| (block.data.to_vec(), Some((block.time, tick, *origin))));
                if block.is_none() && track.has_more() {
                    return Err("the file holds more after the first Segment".into());
                }
                block
            }
        };
        let Some((block, time)) = next else {
            if index == 0 || head.total != 0 && sample != head.total {
                return Err(format!("it ends after {sample} samples, before its end"));
            }
            return Ok(None);
        };
        if block.is_empty() {
            return Err(format!(
                "the track holds an empty Block, after {index} units"
            ));
        }
        let defect = |e| format!("unit {index}: {e}");
        let mut fields = Fields::new(&block);
        let (kind, payload) = (
            fields.uv().map_err(defect)?,
            fields.sized().map_err(defect)?,
        );
        if kind != UNIT {
            return Err(unknown(kind));
        }
        fields.bytes(4).map_err(defect)?;
        if !fields.rest().is_empty() {
            return Err(match fields.uv() {
                Ok(UNIT) => format!("the Block of unit {index} holds another unit"),
                Ok(next) => unknown(next),
                Err(e) => format!("what follows unit {index} in its Block is no block: {e}"),
            });
        }
        let unit =
            UnitFields::parse(payload.rest(), head).map_err(|e| format!("unit {index}: {e}"))?;
        if (unit.index, unit.start) != (index, sample) {
            return Err(format!(
                "unit {index} should begin at sample {sample}, and what is there is unit {} at \
                 sample {}: the file was cut or joined",
                unit.index, unit.start
            ));
        }
        let end = sample + unit.count as u64;
        if head.total != 0 && end > head.total {
            return Err(format!(
                "unit {index} goes beyond the end that the header states"
            ));
        }
        self.level
            .unit_fields(&unit, block.len())
            .map_err(|e| format!("unit {index}: {e}"))?;
        for (claim, level) in start.claims.iter().zip(&mut self.claims) {
            level
                .unit_fields(&unit, block.len())
                .map_err(|e| format!("unit {index}: {}", claim.beyond(e)))?;
        }
        if let Some((time, tick, origin)) = time {
            check_time(time, tick, origin + sample, head.sample_rate)?;
        }
        self.next = (index + 1, end);
        Ok(Some(Packet {
            block,
            index,
            start: sample,
            count: unit.count,
        }))
    }

    /// Whether the file, now read to its end, holds more than this sound: other tracks,
    /// chapters, tags or attachments. They do not go into the result.
    pub fn holds_others(&self) -> bool {
        match &self.kind {
            Kind::File { .. } => false,
            Kind::Track { track, .. } => track.holds_others(),
        }
    }

    /// Back to the first unit.
    pub fn rewind(&mut self, start: &Start) -> Result<(), String> {
        let done = match &mut self.kind {
            Kind::File { file, first } => {
                file.seek(SeekFrom::Start(*first)).map(drop).map_err(text)
            }
            Kind::Track { track, .. } => track.rewind().map_err(text),
        };
        self.next = (0, 0);
        self.level = LevelCheck::new(&start.head);
        self.claims = start.checks();
        done.map_err(|e| format!("{}: {e}", start.name))
    }
}

/// The time of a Block, against that of its first sample on the clock of the track.
fn check_time(time: i64, tick: u64, sample: u64, rate: u32) -> Result<(), String> {
    let right = u128::from(sample) * 1_000_000_000 / u128::from(rate);
    let apart = (i128::from(time) - right as i128).unsigned_abs();
    // The tolerance of MATROSKA.md, section 2.4.
    if apart <= u128::from(tick.max(2_000_000)) {
        return Ok(());
    }
    Err(format!(
        "the track was moved, cut or joined: a unit is at {:.3} s and should be at {:.3} s; \
         `opy extract` gives the stream alone, if it is whole",
        time as f64 / 1e9,
        right as f64 / 1e9
    ))
}

/// Reads a whole UNIT block, with its checks, and refuses what this program could not
/// write again.
pub fn unit<'a>(packet: &'a Packet, start: &Start) -> Result<Unit<'a>, String> {
    let unit = (|| {
        let unit = parsed(packet, &start.head)?;
        let mut inner = unit.blocks();
        while let Some(block) = inner.next_block().map_err(text)? {
            if matches!(block.kind, BlockType::Gains | BlockType::Skipped) {
                return Err(unknown(block.code));
            }
        }
        Ok(unit)
    })();
    unit.map_err(|e: String| format!("{}: unit {}: {e}", start.name, packet.index))
}

fn parsed<'a>(packet: &'a Packet, head: &Head) -> Result<Unit<'a>, String> {
    let mut blocks = Blocks::after_head(&packet.block, head);
    let block = blocks.next_block().map_err(text)?.ok_or(ENDS_EARLY)?;
    Unit::parse(block.payload, head).map_err(text)
}

/// Refuses a unit in which a presentation goes beyond the level that it claims. [`Units`]
/// has checked what its first fields tell. Any other defect is left to those who read the
/// whole unit.
pub fn check_claims(packet: &Packet, start: &Start, programme: &Programme) -> Result<(), String> {
    for claim in &start.claims {
        let unit = parsed(packet, &claim.head)?;
        let mut read = unit.motion(Some(programme)).map(drop);
        read = read.and_then(|()| unit.curves(&claim.head).map(drop));
        if claim.counts_references {
            let decoder = |()| Decoder::new(&claim.head, &crate::compare::limits());
            read = read
                .and_then(decoder)
                .and_then(|mut decoder| decoder.decode(&unit).map(drop));
        }
        if let Err(error @ Error::LevelExceeded(_)) = read {
            let (name, index) = (&start.name, packet.index);
            return Err(format!("{name}: unit {index}: {}", claim.beyond(error)));
        }
    }
    Ok(())
}
