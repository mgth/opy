// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright 2026 The OPY format authors

//! Command line of the encoder.

use std::fs::File;
use std::io::{self, BufReader, BufWriter, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::time::Instant;

use opy_encoder::block::{Budget, MAX_METADATA_BYTES, SIGNATURE};
use opy_encoder::description::Description;
use opy_encoder::encoder::{
    check_source, encode_to, CrossSettings, Error, Groups, Profile, Report, Settings,
};
use opy_encoder::loudness::Meters;
use opy_encoder::object_metadata::{dialogue_level, Described, Input, Payloads};
use opy_encoder::output::{early_start, is_matroska, unit_size, Matroska, Output};
use opy_encoder::partial::Partial;
use opy_encoder::pipeline::MAX_THREADS;
use opy_encoder::rounding::{Rounded, Rounding};
use opy_encoder::scene::{Scene, SceneWriter};
use opy_encoder::shared::{store_once, Selection};
use opy_encoder::source::Source;
use opy_encoder::wav::WavSource;

const USAGE: &str = "\
Usage: opy-encode [options] -o OUTPUT INPUT...

Lossless encoder for the OPY format, version 1, unless you ask
for --near-lossless.
INPUT: 24-bit WAV files, all of the same length. Each channel of each file is
one element, in the order given.

  -o, --output FILE        file to write; one that ends in .mka is a Matroska
                           file with the stream as its track
  --metadata FILE          object metadata of the source, as written by harletty
                           decode --metadata-payloads; the elements are then the
                           channels of its bed followed by its objects. Given
                           several times, each one just before the files that it
                           describes
  --programme FILE         names, labels, groups, presentations and picture rate,
                           in JSON; see the README of the encoder
  --dialogue-level DB      level that every source states for its dialogue, such
                           as -27, for the presentations that play one source,
                           whole and alone (default: what the metadata says)
  -f, --force              replace OUTPUT if it exists
  --profile NAME           simple (default), medium or full: smaller files, more
                           work for the decoder
  --near-lossless          first round the samples to 15 to 20 bits, fewer where
                           the whole mix is loud: smaller files, whose sound is
                           no longer exactly that of the input. The file says so
  --no-cross-prediction    never predict an element from another one
  --groups LIST            joint-coding group of each element, such as 0,0,1
                           (default: chosen from the signals)
  --max-group N            most elements in a chosen group (default 8)
  --max-references N       most references per element and block (default 4)
  --unit-size N            samples per unit (default: half a second, or one second
                           at an odd sample rate; less in an .mka file where noise
                           could make them too large)
  --cut-at LIST            samples where a unit must begin, such as 48000,96001:
                           the file can be cut and joined there
  --level N                level to claim, 1 to 3, or 0 for none; refused if the
                           file cannot keep within it (default: the lowest one)
  --block-size N           samples per prediction block (default: 100 ms)
  --threads N              1 to 256 (default: one per processor, 16 at most)
  -h, --help               this text

Prediction between elements may be covered by patents still in force in some
countries. See the patent notice in the README of the encoder.
";

struct Arguments {
    inputs: Vec<PathBuf>,
    output: PathBuf,
    /// With the number of input files named before each.
    metadata: Vec<(PathBuf, usize)>,
    programme: Option<PathBuf>,
    /// In 1/100 LKFS.
    dialogue_level: Option<i64>,
    force: bool,
    near_lossless: bool,
    settings: Settings,
}

/// `None`: help was asked for.
fn parse(mut words: impl Iterator<Item = std::ffi::OsString>) -> Result<Option<Arguments>, String> {
    let mut inputs = vec![];
    let mut output = None;
    let mut metadata = vec![];
    let mut programme = None;
    let mut level = None;
    let mut force = false;
    let mut near_lossless = false;
    let mut without_cross = false;
    let mut given_groups = None;
    let mut largest = None;
    let mut references = None;
    let mut settings = Settings {
        threads: std::thread::available_parallelism().map_or(1, |n| n.get().min(16)),
        ..Settings::default()
    };

    while let Some(word) = words.next() {
        let Some(option) = word
            .to_str()
            .filter(|w| w.starts_with('-'))
            .map(String::from)
        else {
            inputs.push(PathBuf::from(word));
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
        match option.as_str() {
            "-h" | "--help" => return Ok(None),
            "-f" | "--force" => force = true,
            "-o" | "--output" => output = Some(PathBuf::from(value()?)),
            "--metadata" => {
                let file = PathBuf::from(value()?);
                metadata.push((file, inputs.len()));
            }
            "--programme" => programme = Some(PathBuf::from(value()?)),
            "--dialogue-level" => {
                let stated = dialogue_level(number(&option, &text()?)?);
                level = Some(stated.ok_or("--dialogue-level must be from -127 to 0")?);
            }
            "--profile" => {
                settings.profile = match text()?.as_str() {
                    "simple" => Profile::Simple,
                    "medium" => Profile::Medium,
                    "full" => Profile::Full,
                    other => return Err(format!("unknown profile {other}")),
                }
            }
            "--near-lossless" => near_lossless = true,
            "--no-cross-prediction" => without_cross = true,
            "--groups" => {
                let list = text()?;
                let groups = list
                    .split(',')
                    .map(|g| number(&option, g))
                    .collect::<Result<_, _>>()?;
                given_groups = Some(groups);
            }
            "--max-group" => largest = Some(number(&option, &text()?)?),
            "--max-references" => references = Some(number(&option, &text()?)?),
            "--unit-size" => settings.unit_size = Some(number(&option, &text()?)?),
            "--cut-at" => {
                let list = text()?;
                let cuts = list.split(',').map(|c| number(&option, c));
                settings.cuts = cuts.collect::<Result<_, _>>()?;
            }
            "--level" => settings.level = Some(number(&option, &text()?)?),
            "--block-size" => settings.block_size = Some(number(&option, &text()?)?),
            "--threads" => {
                settings.threads = number(&option, &text()?)?;
                if !(1..=MAX_THREADS).contains(&settings.threads) {
                    return Err(format!("--threads must be from 1 to {MAX_THREADS}"));
                }
            }
            _ => return Err(format!("unknown option {option}")),
        }
    }

    let about_cross = given_groups.is_some() || largest.is_some() || references.is_some();
    if without_cross {
        if about_cross {
            return Err("--no-cross-prediction leaves nothing to group or limit".into());
        }
        settings.cross_prediction = None;
    } else if about_cross {
        let mut cross = CrossSettings::default();
        cross.groups = match (given_groups, largest) {
            (Some(_), Some(_)) => {
                return Err("--groups and --max-group exclude each other".into());
            }
            (Some(groups), None) => Groups::Given(groups),
            (None, Some(largest)) => Groups::Automatic { largest },
            (None, None) => cross.groups,
        };
        cross.references = references.unwrap_or(cross.references);
        settings.cross_prediction = Some(cross);
    }
    if inputs.is_empty() {
        return Err("no input file".into());
    }
    if let [(_, before)] = metadata[..] {
        // Before or after all of them, it can only describe the first ones.
        if (1..inputs.len()).contains(&before) {
            return Err("--metadata comes before the files it describes, which come first".into());
        }
    } else {
        let before = metadata.iter().map(|(_, before)| *before);
        let after = before.clone().skip(1).chain([inputs.len()]);
        if metadata.first().is_some_and(|m| m.1 > 0)
            || before.zip(after).any(|(from, to)| from == to)
        {
            return Err(
                "with several --metadata, each one comes just before the files it describes".into(),
            );
        }
    }
    let output = output.ok_or("no output file (-o)")?;
    Ok(Some(Arguments {
        inputs,
        output,
        metadata,
        programme,
        dialogue_level: level,
        force,
        near_lossless,
        settings,
    }))
}

fn number<T: std::str::FromStr>(option: &str, text: &str) -> Result<T, String> {
    text.parse()
        .map_err(|_| format!("{option}: {text} is not a valid number"))
}

/// What to encode.
struct Prepared {
    /// What is known about the elements, if anything is.
    scene: Option<Scene>,
    /// The channels of the input to store: all but copies.
    kept: Vec<usize>,
    /// How to round the samples, if asked for.
    rounding: Option<Rounding>,
    settings: Settings,
}

fn prepare(
    arguments: &Arguments,
    source: &mut WavSource,
    matroska: bool,
) -> Result<Prepared, String> {
    let named = |path: &Path, e: String| format!("{}: {e}", path.display());
    let open = |path: &Path| File::open(path).map_err(|e| named(path, e.to_string()));
    let mut settings = arguments.settings.clone();
    if matroska && settings.unit_size.is_none() {
        let size = unit_size(source.elements(), source.sample_rate(), &settings);
        settings.unit_size = Some(size.map_err(|e| e.to_string())?);
    }
    check_source(source, &settings).map_err(|e| e.to_string())?;
    let description = match &arguments.programme {
        None => None,
        Some(path) => Some(Description::read(open(path)?).map_err(|e| named(path, e))?),
    };

    let mut payloads = vec![];
    let mut budget = Budget::new(MAX_METADATA_BYTES);
    for (path, _) in &arguments.metadata {
        let read =
            Payloads::read(BufReader::new(open(path)?), &mut budget).map_err(|e| named(path, e))?;
        payloads.push(read);
    }
    let described = if payloads.is_empty() {
        None
    } else {
        // The last one may be followed by channels that it does not describe.
        let channels = source.channels();
        let before = arguments.metadata.iter().map(|(_, before)| *before);
        let files = before.clone().zip(before.skip(1));
        let channels = files.map(|(from, to)| Some(channels[from..to].iter().sum()));
        let inputs: Vec<_> = payloads
            .iter()
            .zip(channels.chain([None]))
            .map(|(payloads, channels)| Input { payloads, channels })
            .collect();
        let described = Described::new(&inputs, description.as_ref(), source, &settings);
        Some(described.map_err(|e| {
            // Any of the files may be the wrong one.
            let files = arguments.metadata.iter().map(|(path, _)| path);
            let files = files.chain(&arguments.programme);
            let files: Vec<_> = files.map(|f| f.display().to_string()).collect();
            format!("{}: {e}", files.join(", "))
        })?)
    };
    let labels = source.labels();
    let mut programme = match (&described, &description, &arguments.programme) {
        (Some(described), ..) => described.programme.clone(),
        (None, Some(description), Some(path)) => description
            .programme(None, &labels)
            .map_err(|e| named(path, e))?,
        // One file that says what its channels are is a whole programme. Several
        // files may be anything.
        _ if arguments.inputs.len() == 1 && labels.iter().all(Option::is_some) => {
            Description::default().programme(None, &labels)?
        }
        _ if arguments.near_lossless => {
            return Err(
                "--near-lossless has to know what plays together, and the file has to say \
                 that it was rounded: describe the elements with --programme or --metadata"
                    .into(),
            )
        }
        _ if arguments.dialogue_level.is_some() => {
            return Err(
                "--dialogue-level is that of a mix, and nothing says what these elements \
                 are: describe them with --programme or --metadata"
                    .into(),
            )
        }
        _ => {
            return Ok(Prepared {
                scene: None,
                kept: (0..source.elements()).collect(),
                rounding: None,
                settings,
            })
        }
    };
    if let Some(level) = arguments.dialogue_level {
        let levels = vec![Some(level); programme.sources.len()];
        if !programme.state_source_levels(&levels) {
            return Err(
                "--dialogue-level: no presentation plays all the elements of one source and \
                 no other"
                    .into(),
            );
        }
    }
    let refused = |e: Error| e.to_string();
    let rate = source.sample_rate();
    let mut meters =
        Meters::new(source, &settings, &programme, described.as_ref()).map_err(refused)?;
    let stored = store_once(
        source,
        &mut programme,
        &mut settings,
        described.as_ref(),
        Some(&mut meters),
    )
    .map_err(refused)?;
    meters.finish(&mut programme).map_err(refused)?;
    if !stored.apart.is_empty() {
        complain(format_args!(
            "elements {:?} of the input are the same, two by two, but not in the same \
             groups: all are stored",
            stored.apart
        ));
    }
    let rounding = if arguments.near_lossless {
        for source in &mut programme.sources {
            source.rounded = true;
        }
        let rounding = Rounding::new(rate, &programme, described.as_ref(), &stored.kept);
        Some(rounding.map_err(refused)?)
    } else {
        None
    };
    let scene = match &described {
        Some(described) => described.scene(programme, |element| stored.place(element))?,
        None => settings
            .units(rate, source.total())
            .and_then(|units| SceneWriter::with_units(programme, rate, units))
            .and_then(SceneWriter::finish)
            .map_err(refused)?,
    };
    let unreadable = described.map_or(0, |d| d.unreadable);
    if unreadable > 0 {
        complain(format_args!(
            "{unreadable} metadata payloads cannot be read in full; kept as source data only"
        ));
    }
    if scene.after_end > 0 {
        complain(format_args!(
            "{} metadata statements left out: they come after the last sample",
            scene.after_end
        ));
    }
    Ok(Prepared {
        scene: Some(scene),
        kept: stored.kept,
        rounding,
        settings,
    })
}

/// Writes under a temporary name first, so that a failure never leaves a file
/// that looks complete. Returns the channels stored, too, if some are not.
fn run(arguments: &Arguments) -> Result<(Report, Option<Vec<usize>>), String> {
    let output = &arguments.output;
    let matroska = is_matroska(output)?;
    let (partial, file) = Partial::begin(output, arguments.force, "opy-encode")?;
    let failed = |e: io::Error| format!("{}: {e}", output.display());
    let mut source = WavSource::open(&arguments.inputs)?;
    let Prepared {
        scene,
        kept,
        rounding,
        settings,
    } = prepare(arguments, &mut source, matroska)?;
    let copies = kept.len() < source.elements();
    let mut source = Selection::new(&mut source, &kept).map_err(|e| e.to_string())?;
    let mut rounded;
    let source: &mut (dyn Source + Send) = match rounding {
        Some(rounding) => {
            rounded = Rounded::new(&mut source, rounding).map_err(|e| e.to_string())?;
            &mut rounded
        }
        None => &mut source,
    };
    let mut stream = BufWriter::new(&file);
    let mut track;
    let writer: &mut (dyn Output + Send) = if matroska {
        track = Matroska::new(stream);
        &mut track
    } else {
        &mut stream
    };
    let report = encode_to(source, scene.as_ref(), writer, &settings).map_err(|e| e.to_string())?;
    let mut file = &file;
    if !matroska {
        // The size of the largest unit is known now.
        file.seek(SeekFrom::Start(SIGNATURE.len() as u64))
            .and_then(|_| file.write_all(&report.head))
            .map_err(failed)?;
    }
    file.sync_all().map_err(failed)?;
    partial.end()?;
    if let (true, Some(scene)) = (matroska, &scene) {
        if let Some(advice) = early_start(scene.programme().start, report.header.sample_rate) {
            complain(format_args!("{advice}"));
        }
    }
    Ok((report, copies.then_some(kept)))
}

/// Writes to the standard output. A reader that has gone away is not an error:
/// by then the work, if any, is done.
fn say(text: std::fmt::Arguments) -> ExitCode {
    match io::stdout().write_fmt(text) {
        Err(e) if e.kind() != io::ErrorKind::BrokenPipe => {
            complain(format_args!("standard output: {e}"));
            ExitCode::FAILURE
        }
        _ => ExitCode::SUCCESS,
    }
}

/// Writes a diagnostic. If that fails, the exit status still tells.
fn complain(message: std::fmt::Arguments) {
    let _ = writeln!(io::stderr(), "opy-encode: {message}");
}

fn main() -> ExitCode {
    let arguments = match parse(std::env::args_os().skip(1)) {
        Ok(Some(arguments)) => arguments,
        Ok(None) => return say(format_args!("{USAGE}")),
        Err(message) => {
            complain(format_args!("{message}\nTry opy-encode --help."));
            return ExitCode::from(2);
        }
    };
    let start = Instant::now();
    match run(&arguments) {
        Ok((report, stored)) => {
            let Report {
                header,
                bytes,
                metadata_bytes,
                ..
            } = report;
            let seconds = header.total as f64 / f64::from(header.sample_rate);
            let elapsed = start.elapsed().as_secs_f64();
            let metadata = if metadata_bytes > 0 {
                let rate = metadata_bytes as f64 * 8. / seconds / 1000.;
                format!("metadata: {metadata_bytes} bytes, {rate:.1} kbit/s\n")
            } else {
                String::new()
            };
            let level = match header.level {
                0 => "level: none claimed\n".into(),
                level => format!("level: {level}\n"),
            };
            let groups = if header.cross_prediction {
                format!("groups: {:?}\n", header.groups)
            } else {
                String::new()
            };
            let stored = stored.map_or(String::new(), |kept| {
                format!("channels of the input stored: {kept:?}; the others are copies of them\n")
            });
            say(format_args!(
                "{} elements, {seconds:.1} s: {bytes} bytes, {:.1} kbit/s, {:.1} times real time\n{level}{metadata}{groups}{stored}",
                header.elements(),
                bytes as f64 * 8. / seconds / 1000.,
                seconds / elapsed,
            ))
        }
        Err(message) => {
            complain(format_args!("{message}"));
            ExitCode::FAILURE
        }
    }
}
