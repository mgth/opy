// SPDX-License-Identifier: Apache-2.0
// Copyright 2026 The OPY format authors

//! Command-line front end of the reference decoder.

mod input;

use input::{check_metadata, Input, Units};
use opy_decoder::{
    BlockType, DecodedUnit, Decoder, Error, Head, Limits, Piece, Presentation, Programme, Reader,
    Recovery, Unit,
};
use std::error::Error as StdError;
use std::fs::File;
use std::io::{self, BufWriter, Seek, SeekFrom, StdoutLock, Write};
use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::time::Instant;

const USAGE: &str = "\
usage: opy info FILE
       opy decode FILE --out DIR [--raw] [--elements LIST | --presentation N]
                  [--from-unit N | --keep-going] [--try]
       opy hash FILE
       opy bench FILE
       opy extract FILE --out FILE

FILE is a file of the format, or a Matroska file (.mka, .mkv), of which the
first track of the format is read.

info     prints the header and the programme, and checks the metadata
decode   writes one file per element, DIR/element-NNN.wav (24 bits), or .pcm
         with --raw (signed 32-bit little-endian)
         --elements 0,3,4   only these elements
         --presentation N   only those of this presentation, from 0. If the
                            stream claims no level, that of the presentation
                            does, and --try is not needed
         --from-unit N      starts at unit N, the first one of that number in
                            a track (default: at the beginning)
         --keep-going       goes on after damage: what is lost is silent and
                            listed, and the exit code is 2. Without it, decode
                            stops at the first defect, as the others do
         --try              starts even if the stream claims no level and is
                            not whole. Without it, such a stream is first read
                            through, and refused for a defect in its structure
         a file that exists already is refused, never replaced
hash     prints FNV-1a, 64 bits, over the samples as signed 32-bit
         little-endian: element 0 entirely, then element 1, and so on
bench    decodes every element on one thread and prints the speed
extract  writes the track of a Matroska file as a file of the format, never
         replacing one; the track must hold all its units, without a gap
hash and bench also read a stream that claims no level through first";

/// Exit code of a decoding that went on after damage.
const WITH_LOSSES: u8 = 2;

type Result<T> = std::result::Result<T, Box<dyn StdError>>;

fn main() -> ExitCode {
    let arguments: Vec<String> =
        match std::env::args_os().skip(1).map(|a| a.into_string()).collect() {
            Ok(arguments) => arguments,
            Err(_) => {
                return failure("an argument is not valid text");
            }
        };
    let arguments: Vec<&str> = arguments.iter().map(String::as_str).collect();
    let out = &mut io::stdout().lock();
    let result = match arguments[..] {
        ["info", file] => info(file, out),
        ["hash", file] => hash(file, out),
        ["bench", file] => bench(file, out),
        ["decode", file, ref options @ ..] => match decode(file, options) {
            Ok(true) => return ExitCode::from(WITH_LOSSES),
            result => result.map(|_| ()),
        },
        ["extract", file, "--out", target] => extract(file, target),
        ["help" | "--help" | "-h"] => writeln!(out, "{USAGE}").map_err(Into::into),
        _ => Err(USAGE.into()),
    };
    match result.and_then(|()| Ok(out.flush()?)) {
        Ok(()) => ExitCode::SUCCESS,
        // The reader of a pipe has seen enough.
        Err(error) if is_broken_pipe(&*error) => ExitCode::SUCCESS,
        Err(error) => failure(&error.to_string()),
    }
}

fn failure(message: &str) -> ExitCode {
    // Nothing is left to do if the message cannot be written.
    let _ = writeln!(io::stderr(), "opy: {message}");
    ExitCode::FAILURE
}

fn is_broken_pipe(error: &(dyn StdError + 'static)) -> bool {
    error.downcast_ref::<io::Error>().is_some_and(|e| e.kind() == io::ErrorKind::BrokenPipe)
}

fn info(path: &str, out: &mut StdoutLock) -> Result<()> {
    let Input { start, mut units } = Input::open(path)?;
    let reader = Reader::open(&start)?;
    let head = reader.head().clone();
    writeln!(out, "elements:                    {}", head.elements())?;
    writeln!(out, "sample rate:                 {} Hz", head.sample_rate)?;
    writeln!(out, "bit depth:                   {}", head.bit_depth)?;
    let stated = |value: u64| match value {
        0 => "not stated".to_string(),
        value => value.to_string(),
    };
    writeln!(out, "samples stated:              {}", stated(head.total))?;
    writeln!(out, "bytes of the largest unit:   {}", stated(head.largest_unit))?;
    match head.level {
        0 => writeln!(out, "level:                       none claimed")?,
        level => writeln!(out, "level:                       {level}")?,
    }
    writeln!(out, "samples per unit:            {} at most", head.unit_size)?;
    writeln!(out, "prediction block:            {} samples", head.block_size)?;
    let used = if head.cross_prediction { "yes" } else { "no" };
    writeln!(out, "prediction between elements: {used}")?;
    if head.cross_prediction {
        writeln!(out, "coding groups:               {:?}", head.coding_groups)?;
    }
    let taps: Vec<usize> = head.stages.iter().map(|stage| stage.taps).collect();
    writeln!(out, "adaptive filters:            {taps:?}")?;

    let programme = reader.programme()?;
    if let Some(programme) = &programme {
        print_programme(programme, out)?;
    }
    for source in reader.sources(programme.as_ref()) {
        let source = source?;
        writeln!(
            out,
            "source data:                 source {}, {:?}, {} bytes",
            source.source,
            source.tag,
            source.data.len()
        )?;
    }

    let (mut motion, mut curves, mut source, mut skipped) = (0u64, 0u64, 0u64, 0u64);
    let (mut digest, mut gains) = (0u64, 0u64);
    let coverage = units.each(&reader, None, |unit, _, _| {
        check_metadata(unit, programme.as_ref(), &head)?;
        let mut blocks = unit.blocks();
        while let Some(block) = blocks.next_block()? {
            match block.kind {
                BlockType::Motion => motion += 1,
                BlockType::Curves => curves += 1,
                BlockType::Source => source += 1,
                BlockType::Digest => digest += 1,
                BlockType::Gains => {
                    unit.gains(0)?; // checks them all
                    gains += 1;
                }
                BlockType::Skipped => skipped += 1,
                _ => {}
            }
        }
        Ok(())
    })?;
    writeln!(out, "blocks in units:             {motion} MOTION, {curves} CURVES, {source} SOURCE, {digest} DIGEST, {gains} GAINS, {skipped} unknown")?;
    // HEAD describes the stream that was encoded. A track may hold less of it, or
    // more: this is what was read.
    let (count, samples) = (coverage.units, coverage.samples);
    let seconds = seconds(&head, samples);
    if let Units::Track(_) = units {
        writeln!(out, "Matroska track:              {coverage}")?;
        if let Some((first, last)) = coverage.span {
            let (first, last) = (first as f64 / 1e9, last as f64 / 1e9);
            writeln!(
                out,
                "time in the file:            {first:.3} s to {last:.3} s, gaps included"
            )?;
        }
    }
    writeln!(out, "samples per element:         {samples} ({seconds:.3} s) in {count} units")?;
    if samples > 0 {
        let bytes = start.len() as u64 + coverage.bytes;
        let rate = bytes as f64 * 8.0 / seconds / 1000.0;
        writeln!(out, "average rate:                {rate:.0} kbit/s")?;
    }
    Ok(())
}

fn print_programme(programme: &Programme, out: &mut StdoutLock) -> io::Result<()> {
    writeln!(out, "tool:                        {:?}", programme.tool)?;
    writeln!(out, "start:                       {} samples", programme.start)?;
    if let Some([numerator, denominator]) = programme.frame_rate {
        writeln!(out, "picture:                     {numerator}/{denominator} frames per second")?;
    }
    for (index, element) in programme.elements.iter().enumerate() {
        writeln!(out, "element {index:3}:                 {:?}, {:?}", element.name, element.kind)?;
    }
    for group in &programme.groups {
        writeln!(
            out,
            "group:                       {:?}, {:?}, {:?}, elements {:?}",
            group.name, group.role, group.language, group.elements
        )?;
    }
    for presentation in &programme.presentations {
        writeln!(
            out,
            "presentation:                {:?}, {:?}, elements {:?}",
            presentation.name, presentation.language, presentation.elements
        )?;
        match presentation.level {
            0 => writeln!(out, "  level                      none claimed")?,
            level => writeln!(out, "  level                      {level}")?,
        }
        for measurement in &presentation.measurements {
            let (name, unit) = match measurement.kind {
                0 => ("loudness", "LKFS"),
                1 => ("loudness of the dialogue", "LKFS"),
                2 => ("loudness range", "LU"),
                3 => ("true peak", "dBTP"),
                _ => ("level stated by the source", "LKFS"),
            };
            let value = measurement.value as f64 / 100.0;
            writeln!(out, "  {name:27}{value:.2} {unit}")?;
        }
        for gains in &presentation.gains {
            let strength = match gains.strength {
                1 => "light",
                2 => "strong",
                _ => "unstated",
            };
            let (sequence, label) = (gains.sequence, gains.label);
            writeln!(
                out,
                "  dynamic range control      {strength}, {label:?}, sequence {sequence}"
            )?;
        }
    }
    for (index, source) in programme.sources.iter().enumerate() {
        writeln!(
            out,
            "source {index:3}:                  {:?}, {}{}, elements {:?}",
            source.format,
            if source.lossy { "lossy" } else { "not lossy" },
            if source.rounded { ", rounded" } else { "" },
            source.elements
        )?;
    }
    Ok(())
}

fn seconds(head: &Head, samples: u64) -> f64 {
    samples as f64 / f64::from(head.sample_rate)
}

struct DecodeOptions<'a> {
    out: &'a Path,
    raw: bool,
    elements: Option<Vec<usize>>,
    presentation: Option<usize>,
    from_unit: Option<u64>,
    keep_going: bool,
    attempt: bool,
}

fn decode_options<'a>(options: &[&'a str]) -> Result<DecodeOptions<'a>> {
    let mut out = None;
    let mut raw = false;
    let mut elements = None;
    let mut presentation = None;
    let mut from_unit = None;
    let mut keep_going = false;
    let mut attempt = false;
    let mut options = options.iter();
    while let Some(&option) = options.next() {
        let mut value = || options.next().copied().ok_or(format!("{option} needs a value"));
        match option {
            "--raw" => raw = true,
            "--out" => out = Some(Path::new(value()?)),
            "--from-unit" => from_unit = Some(value()?.parse()?),
            "--presentation" => presentation = Some(value()?.parse()?),
            "--keep-going" => keep_going = true,
            "--try" => attempt = true,
            "--elements" => {
                let list: std::result::Result<Vec<usize>, _> =
                    value()?.split(',').map(str::parse).collect();
                let mut list = list?;
                list.sort_unstable();
                list.dedup();
                elements = Some(list);
            }
            _ => return Err(format!("unknown option {option}\n{USAGE}").into()),
        }
    }
    let out = out.ok_or("decode needs --out DIR")?;
    if keep_going && from_unit.is_some() {
        return Err("--keep-going starts at the first unit: leave out --from-unit".into());
    }
    if elements.is_some() && presentation.is_some() {
        return Err("--presentation chooses the elements: leave out --elements".into());
    }
    Ok(DecodeOptions { out, raw, elements, presentation, from_unit, keep_going, attempt })
}

/// Returns whether something was lost.
fn decode(path: &str, options: &[&str]) -> Result<bool> {
    let options = decode_options(options)?;
    let input = Input::open(path)?;
    // Files are created once a first unit is decoded: a stream that gives
    // nothing leaves nothing. On a later error, what was decoded before it
    // stays, in well-formed files.
    let mut writers = Vec::new();
    let result = if options.keep_going {
        decode_with_losses(input, &options, &mut writers)
    } else {
        decode_all(input, &options, &mut writers).map(|()| false)
    };
    // Every file is finished, even after an error; the first one is reported.
    let finished = writers.into_iter().map(Output::finish);
    finished.fold(result, |result, finished| {
        let lost = result?;
        finished.map(|()| lost)
    })
}

/// The presentation asked for.
fn presentation_of<'a>(
    options: &DecodeOptions,
    programme: impl FnOnce() -> std::result::Result<Option<Programme<'a>>, Error>,
) -> Result<Option<Presentation<'a>>> {
    let Some(number) = options.presentation else { return Ok(None) };
    let presentations = programme()?.map(|programme| programme.presentations);
    let found = presentations.and_then(|p| p.into_iter().nth(number));
    Ok(Some(found.ok_or(format!("the stream has no presentation {number}"))?))
}

/// The elements to write.
fn elements_of(
    options: &DecodeOptions,
    head: &Head,
    presentation: Option<&Presentation>,
) -> Vec<usize> {
    let Some(presentation) = presentation else {
        return options.elements.clone().unwrap_or_else(|| (0..head.elements()).collect());
    };
    let mut played: Vec<usize> = presentation.elements.iter().map(|&e| e.into()).collect();
    played.sort_unstable();
    played
}

/// The presentation, if its level is accepted and that of the stream is not.
fn goes_by<'p, 'a>(
    head: &Head,
    presentation: Option<&'p Presentation<'a>>,
) -> Option<&'p Presentation<'a>> {
    let limits = Limits::default();
    presentation.filter(|p| !limits.accept_level(head.level) && limits.accept_level(p.level))
}

/// A decoder for a stream that may claim no level, if `head` does not go by that of a
/// presentation. Section 10 then allows two cases: it was read through first, or the user
/// asked to try.
fn decoder_for(
    start: &[u8],
    units: &mut Units,
    head: &Head,
    elements: &[usize],
    attempt: bool,
) -> Result<Decoder> {
    let limits = Limits { without_level: true, ..Limits::default() };
    let decoder = Decoder::for_elements(head, &limits, elements)?;
    if head.level == 0 && attempt {
        warn("the stream claims no level: decoding may stop on the way");
    } else if head.level == 0 {
        read_through(start, units).map_err(|error| {
            format!("the stream claims no level, and cannot be read through: {error}")
        })?;
    }
    Ok(decoder)
}

/// Reads every block of the input, and decodes no sound. HEAD gives all that
/// [`Limits`] bounds; the rest of the stream is then whole.
fn read_through(start: &[u8], units: &mut Units) -> Result<()> {
    units.each(&Reader::open(start)?, None, |_, _, _| Ok(()))?;
    Ok(())
}

fn warn(message: &str) {
    let _ = writeln!(io::stderr(), "opy: {message}");
}

fn write_unit(writers: &mut [Output], elements: &[usize], unit: &DecodedUnit) -> Result<()> {
    for (&element, writer) in elements.iter().zip(writers) {
        writer.write(unit.samples(element).unwrap_or_default())?;
    }
    Ok(())
}

fn decode_all(input: Input, options: &DecodeOptions, writers: &mut Vec<Output>) -> Result<()> {
    let Input { start, mut units } = input;
    let mut reader = Reader::open(&start)?;
    let presentation = presentation_of(options, || reader.programme())?;
    if let Some(presentation) = goes_by(reader.head(), presentation.as_ref()) {
        reader.go_by(presentation)?;
    }
    let head = reader.head().clone();
    let elements = elements_of(options, &head, presentation.as_ref());
    let mut decoder = decoder_for(&start, &mut units, &head, &elements, options.attempt)?;
    let coverage = units.each(&reader, options.from_unit, |unit, _, _| {
        let index = unit.index;
        let unit = decoder.decode(unit).map_err(|error| format!("unit {index}: {error}"))?;
        if writers.is_empty() {
            *writers = create_outputs(options, &elements, head.sample_rate)?;
        }
        write_unit(writers, &elements, &unit)
    })?;
    if let Units::Track(_) = units {
        if coverage.units == 0 {
            return Err("the track holds no unit".into());
        }
        if !coverage.is_whole(&head, options.from_unit.unwrap_or(0)) {
            warn(&format!(
                "not one whole track; its units are written one after the other: {coverage}"
            ));
        }
    }
    Ok(())
}

/// Section 11. What is lost is silent, and reported.
fn decode_with_losses(
    input: Input,
    options: &DecodeOptions,
    writers: &mut Vec<Output>,
) -> Result<bool> {
    let Input { start, mut units } = input;
    let mut recovery = Recovery::open(&start)?;
    let presentation = presentation_of(options, || recovery.programme())?;
    let level_of = goes_by(recovery.head(), presentation.as_ref());
    if let Some(presentation) = level_of {
        recovery.go_by(presentation)?;
    }
    // Whatever comes after it.
    let head = recovery.head().clone();
    let elements = elements_of(options, &head, presentation.as_ref());
    let mut decoder = decoder_for(&start, &mut units, &head, &elements, options.attempt)?;
    // Silence not written yet: nothing may come after it.
    let mut silence = 0;
    // There may be no element to write.
    let mut decoded = false;
    let report = |start: u64, count: u64, what: &str| {
        warn(&format!("lost: samples {start} to {}, {what}", start + count - 1));
    };
    let losses = units.pieces(&start, level_of, |piece| {
        let unit = match piece {
            Piece::Missing { start, count } => {
                report(*start, *count, "every element");
                silence += count;
                return Ok(());
            }
            Piece::Unit(unit) => decoder.decode(unit),
            Piece::Damaged(unit) => decoder.decode_damaged(unit),
        }?;
        let lost: Vec<usize> = elements.iter().copied().filter(|&e| unit.is_lost(e)).collect();
        if !lost.is_empty() {
            report(unit.start, unit.count as u64, &format!("elements {lost:?}"));
        } else if matches!(piece, Piece::Damaged(_)) {
            let end = unit.start + unit.count as u64 - 1;
            warn(&format!("damage in samples {} to {end}, no sound asked for lost", unit.start));
        }
        if !std::mem::replace(&mut decoded, true) {
            *writers = create_outputs(options, &elements, head.sample_rate)?;
        }
        write_silence(writers, std::mem::take(&mut silence))?;
        write_unit(writers, &elements, &unit)
    })?;
    if let Some(error) = &losses.unread {
        warn(&format!("the rest of the track is lost: {error}"));
    }
    if losses.damaged > 0 {
        warn(&format!("{} damaged Blocks in the track", losses.damaged));
    }
    if losses.undeclared > 0 {
        warn(&format!(
            "{} Blocks of a track that the file does not declare: they may be damaged ones of \
             this track",
            losses.undeclared
        ));
    }
    if losses.left_out > 0 {
        warn(&format!("left out: {} units that go back in the stream", losses.left_out));
    }
    if losses.moved > 0 {
        warn(&format!(
            "the times of the track are not used: units are not where their number or time says, {} times",
            losses.moved
        ));
    }
    if losses.more {
        warn("more data follows the track in the file, and is not read");
    }
    if !decoded && silence == 0 {
        return Err("nothing could be decoded".into());
    }
    if !decoded {
        // HEAD alone may ask for 2^40 samples of silence.
        if silence > head.unit_size as u64 {
            return Err("no unit could be read: nothing is written".into());
        }
        *writers = create_outputs(options, &elements, head.sample_rate)?;
    }
    write_silence(writers, silence)?;
    if losses.any && head.total == 0 {
        warn("the length is not stated: units may be missing at the end");
    }
    Ok(losses.any)
}

fn write_silence(writers: &mut [Output], count: u64) -> Result<()> {
    const PART: u64 = 1 << 16;
    for writer in writers {
        let mut left = count;
        while left > 0 {
            let part = left.min(PART);
            writer.write(&[0; PART as usize][..part as usize])?;
            left -= part;
        }
    }
    Ok(())
}

/// All the files, or none: those created before a failure are removed.
fn create_outputs(
    options: &DecodeOptions,
    elements: &[usize],
    sample_rate: u32,
) -> Result<Vec<Output>> {
    std::fs::create_dir_all(options.out)?;
    let extension = if options.raw { "pcm" } else { "wav" };
    let mut created: Vec<PathBuf> = Vec::new();
    let outputs = elements
        .iter()
        .map(|element| {
            let path = options.out.join(format!("element-{element:03}.{extension}"));
            let output = Output::create(&path, options.raw, sample_rate)
                .map_err(|error| format!("{}: {error}", path.display()))?;
            created.push(path);
            Ok(output)
        })
        .collect::<Result<_>>();
    if outputs.is_err() {
        for path in created {
            let _ = std::fs::remove_file(path); // the first error is reported
        }
    }
    outputs
}

/// One element, as WAV or raw samples.
struct Output {
    file: BufWriter<File>,
    raw: bool,
    sample_rate: u32,
    /// Bytes of samples written.
    size: u32,
}

impl Output {
    const WAV_HEADER: usize = 44;

    /// Never touches a file that exists.
    fn create(path: &Path, raw: bool, sample_rate: u32) -> io::Result<Self> {
        let mut file = BufWriter::new(File::create_new(path)?);
        if !raw {
            file.write_all(&[0; Self::WAV_HEADER])?; // see `finish`
        }
        Ok(Output { file, raw, sample_rate, size: 0 })
    }

    fn write(&mut self, samples: &[i32]) -> Result<()> {
        if self.raw {
            for sample in samples {
                self.file.write_all(&sample.to_le_bytes())?;
            }
            return Ok(());
        }
        // A WAV file states its sizes in 32 bits.
        self.size = u32::try_from(samples.len() * 3)
            .ok()
            .and_then(|size| self.size.checked_add(size))
            .filter(|&size| size <= u32::MAX - 64)
            .ok_or("too long for a WAV file, use --raw")?;
        for sample in samples {
            self.file.write_all(&sample.to_le_bytes()[..3])?;
        }
        Ok(())
    }

    fn finish(mut self) -> Result<()> {
        if !self.raw {
            let padding = self.size % 2;
            if padding == 1 {
                self.file.write_all(&[0])?;
            }
            let mut header = Vec::with_capacity(Self::WAV_HEADER);
            header.extend(b"RIFF");
            header.extend((self.size + padding + 36).to_le_bytes());
            header.extend(b"WAVEfmt ");
            header.extend(16u32.to_le_bytes());
            header.extend(1u16.to_le_bytes()); // PCM
            header.extend(1u16.to_le_bytes()); // channels
            header.extend(self.sample_rate.to_le_bytes());
            header.extend((self.sample_rate * 3).to_le_bytes());
            header.extend(3u16.to_le_bytes()); // bytes per sample
            header.extend(24u16.to_le_bytes());
            header.extend(b"data");
            header.extend(self.size.to_le_bytes());
            self.file.seek(SeekFrom::Start(0))?;
            self.file.write_all(&header)?;
        }
        self.file.flush()?;
        Ok(())
    }
}

/// `CodecPrivate` and Blocks, one after the other, are the file. The metadata
/// are checked as `info` does; the coded audio is not decoded.
fn extract(path: &str, target: &str) -> Result<()> {
    let Input { start, mut units } = Input::open_track(path)?;
    let reader = Reader::open(&start)?;
    let programme = reader.programme()?;
    let file = File::create_new(target).map_err(|error| format!("{target}: {error}"))?;
    let mut write = || -> Result<()> {
        let mut file = BufWriter::new(&file);
        file.write_all(&start)?;
        units.every(&reader, |unit, block| {
            check_metadata(unit, programme.as_ref(), reader.head())?;
            Ok(file.write_all(block)?)
        })?;
        Ok(file.flush()?)
    };
    let result = write();
    if result.is_err() {
        let _ = std::fs::remove_file(target); // the first error is reported
    }
    result
}

/// The hash takes the elements one after the other, while units interleave
/// them. Each pass over the file hashes one element as it is decoded, and holds
/// the samples of the next ones as far as the memory allowed goes.
fn hash(path: &str, out: &mut StdoutLock) -> Result<()> {
    const SAMPLES_HELD: u64 = 1 << 28;

    let Input { start, mut units } = Input::open(path)?;
    let reader = Reader::open(&start)?;
    let head = reader.head().clone();
    let elements: Vec<usize> = (0..head.elements()).collect();
    // HEAD may not state the length. Nothing is decoded to find it. The file is
    // then read through, so it needs no level.
    let limits = Limits { without_level: true, ..Limits::default() };
    let mut total = 0;
    units.every(&reader, |unit, _| {
        total += unit.count as u64;
        Ok(())
    })?;
    let per_pass = 1 + (SAMPLES_HELD / total).min(254) as usize;

    let mut hash = 0xcbf2_9ce4_8422_2325u64;
    let mut add = |samples: &[i32]| {
        for byte in samples.iter().flat_map(|sample| sample.to_le_bytes()) {
            hash = (hash ^ u64::from(byte)).wrapping_mul(0x0100_0000_01b3);
        }
    };
    for pass in elements.chunks(per_pass) {
        let mut decoder = Decoder::for_elements(&head, &limits, pass)?;
        let mut held = vec![Vec::new(); pass.len() - 1];
        units.every(&reader, |unit, _| {
            let unit = decoder.decode(unit)?;
            add(unit.samples(pass[0]).unwrap_or_default());
            for (&element, held) in pass[1..].iter().zip(&mut held) {
                let samples = unit.samples(element).unwrap_or_default();
                if held.capacity() == 0 {
                    held.try_reserve_exact(total as usize)?; // at most SAMPLES_HELD
                }
                held.extend_from_slice(samples);
            }
            Ok(())
        })?;
        held.iter().for_each(|samples| add(samples));
    }
    writeln!(out, "{hash:016x}")?;
    Ok(())
}

fn bench(path: &str, out: &mut StdoutLock) -> Result<()> {
    let Input { start: bytes, mut units } = Input::open(path)?;
    let reader = Reader::open(&bytes)?;
    let head = reader.head();
    let elements: Vec<usize> = (0..head.elements()).collect();
    let mut decoder = decoder_for(&bytes, &mut units, head, &elements, false)?;
    let mut best = f64::INFINITY;
    let mut slowest_unit = 0f64;
    let mut samples = 0;
    for _ in 0..3 {
        let start = Instant::now();
        let mut slowest = 0f64;
        samples = 0;
        // The time of a unit includes reading it and verifying its checks.
        let mut unit_start = start;
        units.every(&reader, |unit, _| {
            let count = decode_and_drop(&mut decoder, unit)?;
            samples += count as u64;
            let duration = count as f64 / f64::from(head.sample_rate);
            let unit_end = Instant::now();
            slowest = slowest.max((unit_end - unit_start).as_secs_f64() / duration);
            unit_start = unit_end;
            Ok(())
        })?;
        // Up to the end of the last unit, as the time of the units is.
        let elapsed = (unit_start - start).as_secs_f64();
        if elapsed < best {
            (best, slowest_unit) = (elapsed, slowest);
        }
    }
    writeln!(
        out,
        "{} elements: {:.1} times real time, slowest unit {:.1} times (one thread, best of 3)",
        head.elements(),
        seconds(head, samples) / best,
        1.0 / slowest_unit
    )?;
    Ok(())
}

fn decode_and_drop(decoder: &mut Decoder, unit: &Unit) -> std::result::Result<usize, Error> {
    let decoded = decoder.decode(unit)?;
    std::hint::black_box(decoded.samples(0));
    Ok(decoded.count)
}
