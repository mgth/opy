// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright 2026 The OPY format authors

//! Command line.

use std::ffi::OsString;
use std::fs::File;
use std::io::{self, BufWriter, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::time::Instant;

use opy_add::compare::{bounded, compare, read_together};
use opy_add::input;
use opy_add::parallel;
use opy_add::plan::{check_alike, plan, start, Naming, Plan};
use opy_add::unit::Composer;
use opy_encoder::level::bounds;
use opy_encoder::output::{early_start, is_matroska};
use opy_encoder::partial::Partial;
use opy_encoder::pipeline::MAX_THREADS;
use opy_encoder::programme::language;
use opy_matroska::{track_language, Track, Writer};

const USAGE: &str = "\
Usage: opy-add [options] -o OUTPUT [naming] INPUT [naming] INPUT...

Puts the languages of a film in one file. Each INPUT, .opy or .mka, holds the common
part of the film and the voices of a language, in a group marked as dialogue. The
result holds the common part once, the voices of every language, and a presentation
for each. An INPUT may hold several languages already.

  -o, --output FILE    file to write; one that ends in .mka is a Matroska file
  -f, --force          replace OUTPUT if it exists; it may be one of the inputs
  --language TAG       language of the INPUT that follows, such as de or fr-CA: of its
                       presentation and of its voices
  --name TEXT          name of the presentation of the INPUT that follows
  --first N            put the presentation number N first, from 1 in the order of the
                       inputs, one that several have only once: players start with it
                       (default: 1)
  --keep-different     store the elements of the common part that are not the same in
                       all files once for each, with the other elements of their
                       groups, instead of refusing
  --threads N          1 to 256 (default: one per processor, 16 at most)
  -h, --help           this text
";

struct Arguments {
    inputs: Vec<PathBuf>,
    namings: Vec<Naming>,
    output: PathBuf,
    force: bool,
    /// From 0.
    first: usize,
    keep_different: bool,
    threads: usize,
}

/// `None`: help was asked for.
fn parse(mut words: impl Iterator<Item = OsString>) -> Result<Option<Arguments>, String> {
    let mut output = None;
    let mut naming = Naming::default();
    let mut arguments = Arguments {
        inputs: vec![],
        namings: vec![],
        output: PathBuf::new(),
        force: false,
        first: 0,
        keep_different: false,
        threads: std::thread::available_parallelism().map_or(1, |n| n.get().min(16)),
    };
    while let Some(word) = words.next() {
        let Some(option) = word
            .to_str()
            .filter(|w| w.starts_with('-'))
            .map(String::from)
        else {
            arguments.inputs.push(PathBuf::from(word));
            arguments.namings.push(std::mem::take(&mut naming));
            continue;
        };
        let mut value = || {
            words
                .next()
                .ok_or_else(|| format!("{option} needs a value"))
        };
        let mut text = || {
            value()?
                .into_string()
                .map_err(|_| format!("{option}: the value is not text"))
        };
        let number = |text: String, most: usize| match text.parse() {
            Ok(number) if (1..=most).contains(&number) => Ok(number),
            _ => Err(format!("{option}: {text} is not a number from 1 to {most}")),
        };
        match option.as_str() {
            "-h" | "--help" => return Ok(None),
            "-f" | "--force" => arguments.force = true,
            "-o" | "--output" => output = Some(PathBuf::from(value()?)),
            "--language" => naming.language = Some(language(&text()?)?),
            "--name" => naming.name = Some(text()?),
            "--first" => arguments.first = number(text()?, usize::MAX)? - 1,
            "--keep-different" => arguments.keep_different = true,
            "--threads" => arguments.threads = number(text()?, MAX_THREADS)?,
            _ => return Err(format!("unknown option {option}")),
        }
    }
    if naming.language.is_some() || naming.name.is_some() {
        return Err("--language and --name come before the file that they describe".into());
    }
    if arguments.inputs.len() < 2 {
        return Err("give two files or more".into());
    }
    arguments.output = output.ok_or("no output file (-o)")?;
    Ok(Some(arguments))
}

/// Where the result goes.
enum Sink<'a> {
    Stream(BufWriter<&'a File>),
    Track(Box<Writer<BufWriter<&'a File>>>),
}

impl<'a> Sink<'a> {
    /// Writes the start, up to the first unit.
    fn new(file: &'a File, matroska: bool, plan: &Plan, start: &[u8]) -> io::Result<Self> {
        let mut out = BufWriter::new(file);
        if !matroska {
            out.write_all(start)?;
            return Ok(Sink::Stream(out));
        }
        let presentations = plan.programme.presentations.iter().map(|p| p.language);
        let track = Track {
            codec_private: start,
            sample_rate: plan.header.sample_rate,
            bit_depth: 24,
            unit_size: plan.header.unit_size as u64,
            level: plan.header.level,
            start: plan.programme.start,
            language: track_language(presentations),
            application: concat!("opy-add ", env!("CARGO_PKG_VERSION")),
        };
        Ok(Sink::Track(Box::new(Writer::new(out, &track)?)))
    }

    fn unit(&mut self, block: &[u8], samples: u64) -> io::Result<()> {
        match self {
            Sink::Stream(out) => out.write_all(block),
            Sink::Track(track) => track.write_unit(block, samples),
        }
    }

    /// Writes the start again, as long as the first one.
    fn finish(self, start: &[u8]) -> io::Result<()> {
        match self {
            Sink::Stream(mut out) => {
                out.seek(SeekFrom::Start(0))?;
                out.write_all(start)?;
                out.flush()
            }
            Sink::Track(mut track) => {
                track.set_codec_private(start)?;
                track.finish().map(drop)
            }
        }
    }
}

/// Whether both names lead to the same file, now.
fn same_file(one: &Path, other: &Path) -> bool {
    let [one, other] = [one, other].map(|path| path.canonicalize().ok());
    one.is_some() && one == other
}

/// Writes the file, and says what it holds. The inputs are read twice; `between` is
/// called before the second time, for a test.
fn run(arguments: &Arguments, between: impl FnOnce()) -> Result<String, String> {
    let clock = Instant::now();
    let matroska = is_matroska(&arguments.output)?;
    let mut starts = vec![];
    let mut units = vec![];
    for path in &arguments.inputs {
        let (start, its_units) = input::open(path)?;
        starts.push(start);
        units.push(its_units);
    }
    check_alike(&starts)?;
    let (partial, file) = Partial::begin(&arguments.output, arguments.force, "opy-add")?;
    let failed = |e: io::Error| format!("{}: {e}", arguments.output.display());

    let threads = bounded(arguments.threads, &starts);
    let comparison = compare(&starts, &mut units, threads)?;
    let mut notes = vec![];
    for (path, units) in arguments.inputs.iter().zip(&units) {
        if units.holds_others() {
            let name = path.display();
            let what = format!("{name} also holds other tracks, chapters, tags or attachments");
            if same_file(path, &arguments.output) {
                return Err(format!(
                    "{what}, which would be lost: write another file, and put its track in \
                     this one with a program such as mkvmerge"
                ));
            }
            notes.push(format!("{what}, which are not in the result"));
        }
    }
    // The result states one, which must not hide this. One input is enough to know: the
    // others have the same length.
    if starts.iter().all(|start| start.head.total == 0) {
        let what = "no input states its length: units missing at the end were not noticed";
        notes.push(what.into());
    }
    let mut plan = plan(
        &starts,
        &comparison,
        &arguments.namings,
        arguments.first,
        arguments.keep_different,
    )?;
    between();
    for (start, units) in starts.iter().zip(&mut units) {
        units.rewind(start)?;
    }
    let mut start = start(&plan.header, &plan.configuration);
    let mut sink = Sink::new(&file, matroska, &plan, &start).map_err(failed)?;
    let composer = Composer::new(&starts, &plan)?;
    let most = bounds(plan.header.level).map_or(u64::MAX, |level| level.unit_bytes);
    let mut largest = 0;
    let mut samples = 0;
    let mut size = start.len() as u64;
    let mut again = vec![0u64; plan.parts.len()];
    parallel::each(
        threads,
        || read_together(&starts, &mut units),
        |packets| composer.compose(packets),
        |unit| {
            let bytes = unit.block.len() as u64;
            if bytes > most {
                return Err(format!(
                    "a unit of {bytes} bytes, and level {} allows {most}",
                    plan.header.level
                ));
            }
            largest = largest.max(bytes);
            size += bytes;
            samples += unit.samples as u64;
            again
                .iter_mut()
                .zip(unit.again)
                .for_each(|(sum, again)| *sum += u64::from(again));
            sink.unit(&unit.block, unit.samples as u64).map_err(failed)
        },
    )?;
    if samples != plan.header.total {
        return Err("an input changed while it was read".into());
    }
    // The size of the largest unit is known now, and what it allows the presentations to
    // claim; the start has room for them.
    plan.header.largest_unit = largest;
    plan.claim_levels(largest);
    let written = std::mem::replace(&mut start, self::start(&plan.header, &plan.configuration));
    assert_eq!(start.len(), written.len(), "the start has another length");
    sink.finish(&start)
        .and_then(|()| file.sync_all())
        .map_err(failed)?;
    drop(units);
    partial.end()?;
    if matroska {
        plan.notes
            .extend(early_start(plan.programme.start, plan.header.sample_rate));
    }
    for (file, start) in starts.iter().enumerate().skip(1) {
        let of_file = plan
            .parts
            .iter()
            .zip(&again)
            .filter(|(p, _)| p.file == file && !p.again);
        let units = of_file.map(|(_, &units)| units).max().unwrap_or(0);
        if units > 0 {
            plan.notes.push(format!(
                "{}: {units} of {} units have their steps at another place than in {}: their \
                 sound was coded again, without loss",
                start.name, comparison.units, starts[0].name
            ));
        }
    }
    for note in notes.iter().chain(&plan.notes) {
        complain(note);
    }
    Ok(report(&plan, size, clock.elapsed().as_secs_f64()))
}

fn report(plan: &Plan, size: u64, elapsed: f64) -> String {
    let header = &plan.header;
    let seconds = header.total as f64 / f64::from(header.sample_rate);
    let mut text = format!(
        "{} elements, {seconds:.1} s: {size} bytes, {:.1} kbit/s, {:.1} times real time\n",
        header.elements(),
        size as f64 * 8. / seconds / 1000.,
        seconds / elapsed
    );
    text += &match header.level {
        0 => "level: none claimed\n".into(),
        level => format!("level: {level}\n"),
    };
    text += &format!(
        "elements that several files have, stored once: {}\n",
        plan.shared
    );
    for (number, presentation) in (1..).zip(&plan.programme.presentations) {
        text += &format!(
            "presentation {number}: \"{}\", language {}, {} elements, {}\n",
            presentation.name,
            if presentation.language.is_empty() {
                "not stated"
            } else {
                presentation.language
            },
            presentation.elements.len(),
            match presentation.level {
                0 => "no level".into(),
                level => format!("level {level}"),
            }
        );
    }
    text
}

/// Writes a diagnostic. If that fails, the exit status still tells.
fn complain(message: &str) {
    let _ = writeln!(io::stderr(), "opy-add: {message}");
}

fn main() -> ExitCode {
    let arguments = match parse(std::env::args_os().skip(1)) {
        Ok(Some(arguments)) => arguments,
        Ok(None) => return say(USAGE),
        Err(message) => {
            complain(&format!("{message}\nTry opy-add --help."));
            return ExitCode::from(2);
        }
    };
    match run(&arguments, || ()) {
        Ok(report) => say(&report),
        Err(message) => {
            complain(&message);
            ExitCode::FAILURE
        }
    }
}

/// Writes to the standard output. A reader that has gone away is not an error: by then
/// the work is done.
fn say(text: &str) -> ExitCode {
    match io::stdout().write_all(text.as_bytes()) {
        Err(e) if e.kind() != io::ErrorKind::BrokenPipe => {
            complain(&format!("standard output: {e}"));
            ExitCode::FAILURE
        }
        _ => ExitCode::SUCCESS,
    }
}

#[cfg(test)]
#[path = "../tests/common/mod.rs"]
mod common;

#[cfg(test)]
mod tests {
    use std::fs::{read_dir, write, File};

    use opy_encoder::block::{put_uv, Reader, UNIT};

    use super::common::{blocks, edited, film, folder, without_length};
    use super::{parse, run};

    /// The header states the length found the first time: it must still be right.
    #[test]
    fn inputs_that_change_between_the_two_readings() {
        let dir = folder("changes");
        let [output, a, b] = ["out.opy", "a.opy", "b.opy"].map(|name| dir.join(name));
        // Where the last unit begins.
        let mut ends = vec![];
        for (path, language) in [(&a, "fr"), (&b, "en")] {
            let file = edited(&film(language, 3, 1).stream(), without_length, |_, _| {});
            let last = blocks(Reader::new(&file[4..])).pop().unwrap().1.len();
            let mut header = vec![];
            put_uv(&mut header, UNIT);
            put_uv(&mut header, last as u64);
            ends.push((path, (file.len() - header.len() - last - 4) as u64));
            write(path, file).unwrap();
        }
        let words = [
            "-o".into(),
            output.clone().into(),
            a.clone().into(),
            b.clone().into(),
        ];
        let arguments = parse(words.into_iter()).unwrap().unwrap();
        // Whole streams both times, but shorter ones.
        let shorten = || {
            for (path, end) in &ends {
                File::options()
                    .write(true)
                    .open(path)
                    .unwrap()
                    .set_len(*end)
                    .unwrap();
            }
        };
        let said = run(&arguments, shorten).unwrap_err();
        assert_eq!(said, "an input changed while it was read");
        assert_eq!(read_dir(&dir).unwrap().count(), 2);
        // They are still good inputs.
        run(&arguments, || ()).unwrap();
        assert!(output.exists());
    }
}
