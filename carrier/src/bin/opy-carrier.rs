// SPDX-License-Identifier: Apache-2.0
// Copyright 2026 The OPY format authors

//! Turns a file into the bytes of a carrier, and back.

use opy_carrier::{Carrier, Deframer, Event, File, Limits, Loss, Receiver, Sender, Settings};
use opy_decoder::{Blocks, Head};
use std::error::Error;
use std::ffi::{OsStr, OsString};
use std::fs::OpenOptions;
use std::io::{self, BufWriter, Read, Write};
use std::path::Path;
use std::process::ExitCode;

const HELP: &str = "\
Private IEC 61937 encapsulation of the OPY format (IEC61937.md).

opy-carrier plan FILE.opy            the least delay on the usual carriers, and
                                     the period, in frames as wrap takes them
opy-carrier wrap FILE.opy -o OUT     the carrier, as raw 16-bit little-endian words
opy-carrier unwrap CARRIER -o OUT    the file again; refused if anything is missing

Options of wrap:
  --channels N         words per frame (default 8)
  --rate N             frames per second (default: that of the file)
  --period N           frames per burst (default: 20 ms, or less on a wide carrier)
  --delay N            frames from sending to playing (default: the least that works)
  --from-unit N        first unit

A carrier is not sound: played on loudspeakers, it is noise near full scale.
Files are never replaced.
";

type Outcome<T> = Result<T, Box<dyn Error>>;

/// The options of wrap that take a number.
const NUMBERS: [&str; 5] = ["--channels", "--rate", "--period", "--delay", "--from-unit"];

fn main() -> ExitCode {
    let mut out = io::stdout().lock();
    let result = run(std::env::args_os().skip(1).collect(), &mut out);
    match result.and_then(|()| Ok(out.flush()?)) {
        Ok(()) => ExitCode::SUCCESS,
        // The reader of a pipe has seen enough.
        Err(error) if is_broken_pipe(&*error) => ExitCode::SUCCESS,
        Err(error) => {
            // Without a panic if nobody reads it.
            let _ = writeln!(io::stderr(), "opy-carrier: {error}");
            ExitCode::FAILURE
        }
    }
}

fn is_broken_pipe(error: &(dyn Error + 'static)) -> bool {
    let error = error.downcast_ref::<io::Error>();
    error.is_some_and(|error| error.kind() == io::ErrorKind::BrokenPipe)
}

fn run(args: Vec<OsString>, out: &mut dyn Write) -> Outcome<()> {
    if args.is_empty() || args.iter().any(|arg| arg == "--help" || arg == "-h") {
        return Ok(out.write_all(HELP.as_bytes())?);
    }
    let command = args[0].to_string_lossy();
    // Whether it takes `-o`, and its other options.
    let (writes, options): (bool, &[&str]) = match &*command {
        "plan" => (false, &[]),
        "wrap" => (true, &NUMBERS),
        "unwrap" => (true, &[]),
        other => return Err(format!("unknown command {other}, see --help").into()),
    };
    let (mut files, mut output, mut numbers) = (Vec::new(), None, Vec::new());
    let mut rest = args[1..].iter();
    while let Some(arg) = rest.next() {
        // A path need not be valid text.
        if !arg.as_encoded_bytes().starts_with(b"-") {
            files.push(Path::new(arg));
            continue;
        }
        let name = arg.to_string_lossy();
        let option = options.iter().find(|&&option| *option == *name);
        if option.is_none() && !(writes && name == "-o") {
            return Err(format!("{command} has no option {name}, see --help").into());
        }
        let value = rest.next().ok_or(format!("{name} needs a value"))?;
        match option {
            None => output = Some(Path::new(value)),
            Some(&option) => {
                let number = value.to_str().and_then(|value| value.parse::<u64>().ok());
                numbers.push((option, number.ok_or(format!("{name} needs a whole number"))?));
            }
        }
    }
    let [input] = files[..] else { return Err("one input file is needed, see --help".into()) };
    if !writes {
        return plan(input, out);
    }
    let output = output.ok_or("-o OUT is needed")?;
    write_new(output, |out| match &*command {
        "unwrap" => unwrap(input, out),
        _ => wrap(input, &numbers, out),
    })
}

/// Writes to a file next to `path`, which gets that name once it is complete,
/// and only if no file has it by then.
fn write_new(path: &Path, write: impl FnOnce(&mut dyn Write) -> Outcome<()>) -> Outcome<()> {
    if std::fs::symlink_metadata(path).is_ok() {
        return Err(format!("{} exists already", path.display()).into());
    }
    let mut partial = path.as_os_str().to_owned();
    partial.push(format!(".{}.partial", std::process::id()));
    let file = OpenOptions::new().write(true).create_new(true).open(&partial);
    let mut out = BufWriter::new(file.map_err(|error| at(&partial, error))?);
    let result = write(&mut out).and_then(|()| Ok(out.flush()?));
    drop(out);
    let link = |from: &Path, to: &Path| std::fs::hard_link(from, to);
    let result = result.and_then(|()| {
        publish(Path::new(&partial), path, link).map_err(|error| at(path, error).into())
    });
    if result.is_err() {
        let _ = std::fs::remove_file(&partial);
    }
    result
}

/// Gives the file `partial` the name `path`, unless a file has it.
fn publish(
    partial: &Path,
    path: &Path,
    link: impl Fn(&Path, &Path) -> io::Result<()>,
) -> io::Result<()> {
    match link(partial, path) {
        Ok(()) => std::fs::remove_file(partial),
        Err(error) if error.kind() == io::ErrorKind::AlreadyExists => Err(error),
        // Not every file system has hard links. An empty file takes the name first,
        // since renaming replaces what is there.
        Err(_) => {
            drop(OpenOptions::new().write(true).create_new(true).open(path)?);
            std::fs::rename(partial, path).inspect_err(|_| {
                let _ = std::fs::remove_file(path);
            })
        }
    }
}

/// An error, with the file that it is about.
fn at(path: impl AsRef<OsStr>, error: io::Error) -> String {
    format!("{}: {error}", Path::new(path.as_ref()).display())
}

fn open(input: &Path) -> Outcome<File<std::fs::File>> {
    let file = std::fs::File::open(input).map_err(|error| at(input, error))?;
    Ok(File::open(file)?)
}

fn plan(input: &Path, out: &mut dyn Write) -> Outcome<()> {
    let mut file = open(input)?;
    let head = file.head().clone();
    writeln!(
        out,
        "elements: {}, units: {} of {} samples at most",
        head.elements(),
        file.units(),
        head.unit_size
    )?;
    writeln!(out, "longest unit: {} bytes", file.longest_unit())?;
    let own = head.sample_rate;
    let narrow = [(own, 2), (own, 8), (own, 16), (own, 32)];
    for (rate, channels) in narrow.into_iter().chain([(4 * own, 2), (4 * own, 8)]) {
        if rate > 192_000 {
            continue;
        }
        write!(out, "{channels:3} channels at {rate:6} Hz: ")?;
        match Sender::new(&mut file, Settings::new(Carrier { rate, channels }, 0)) {
            Ok(sender) => {
                let summary = sender.summary();
                let ms = |frames: u64| frames as f64 * 1000.0 / f64::from(rate);
                let (delay, period) = (summary.delay, summary.period);
                writeln!(
                    out,
                    "delay {delay} frames ({:.0} ms), bursts of {period} frames ({:.0} ms)",
                    ms(delay),
                    ms(period.into())
                )?;
            }
            Err(error) => writeln!(out, "{error}")?,
        }
    }
    Ok(())
}

fn fit<T: TryFrom<u64>>(option: &str, value: u64) -> Outcome<T> {
    value.try_into().map_err(|_| format!("{option}: {value} is too large").into())
}

fn wrap(input: &Path, numbers: &[(&str, u64)], out: &mut dyn Write) -> Outcome<()> {
    let mut file = open(input)?;
    let carrier = Carrier { rate: file.head().sample_rate, channels: 8 };
    // Two runs must not have the same epoch: the clock tells them apart.
    let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH)?;
    let mut settings = Settings::new(carrier, now.as_millis() as u32);
    for &(option, value) in numbers {
        match option {
            "--channels" => settings.carrier.channels = fit(option, value)?,
            "--rate" => settings.carrier.rate = fit(option, value)?,
            "--period" => settings.period = Some(fit(option, value)?),
            "--delay" => settings.delay = Some(value),
            // `NUMBERS` has no other.
            _ => settings.start = (value, 0),
        }
    }
    let mut sender = Sender::new(&mut file, settings)?;
    let mut slot = Vec::new();
    while sender.next_slot(&mut slot)? {
        out.write_all(&slot)?;
        slot.clear();
    }
    // For information: it does not matter if nobody reads it.
    let _ = writeln!(io::stderr(), "delay: {} frames", sender.summary().delay);
    Ok(())
}

fn unwrap(input: &Path, out: &mut dyn Write) -> Outcome<()> {
    let mut carrier = std::fs::File::open(input).map_err(|error| at(input, error))?;
    let mut deframer = Deframer::new();
    let mut receiver = Receiver::new(Limits::default());
    let mut rebuilt = Rebuilt::default();
    let mut chunk = vec![0; 1 << 16];
    let mut events = Vec::new();
    out.write_all(b"OPY1")?;
    loop {
        let read = carrier.read(&mut chunk)?;
        deframer.push(&chunk[..read]);
        let next = |deframer: &mut Deframer| match read {
            0 => deframer.last_burst(),
            _ => deframer.next_burst(),
        };
        while let Some(burst) = next(&mut deframer) {
            receiver.push(&burst.payload, &mut events);
            for event in events.drain(..) {
                rebuilt.take(event, out)?;
            }
        }
        if read == 0 {
            return rebuilt.finish();
        }
    }
}

/// What has been written of a file.
#[derive(Default)]
struct Rebuilt {
    opened: bool,
    /// The samples that HEAD announces; 0 if it does not.
    total: Option<u64>,
    /// The units written, and their samples.
    next: u64,
    samples: u64,
    ended: bool,
}

impl Rebuilt {
    fn take(&mut self, event: Event, out: &mut dyn Write) -> Outcome<()> {
        match event {
            Event::Epoch { .. } if self.opened => {
                return Err("the carrier holds more than one stream".into())
            }
            Event::Epoch { .. } => self.opened = true,
            Event::Head(block) => {
                let read = Blocks::new(&block).next_block()?.ok_or("no HEAD")?;
                self.total = Some(Head::parse(read.payload)?.total);
                out.write_all(&block)?;
            }
            Event::Programme(block) | Event::Other(block) => {
                if self.total.is_none() {
                    return Err("the start of the file is missing".into());
                }
                out.write_all(&block)?;
            }
            Event::Unit(unit) if (unit.index, unit.start) != (self.next, self.samples) => {
                return Err(format!("unit {} is missing", self.next).into())
            }
            Event::Unit(unit) => {
                self.next += 1;
                self.samples += unit.count as u64;
                if self.total.is_some_and(|total| total != 0 && self.samples > total) {
                    return Err("there are more samples than the file announces".into());
                }
                out.write_all(&unit.block)?;
            }
            Event::Lost(Loss::Refused(error)) => return Err(error.into()),
            Event::Lost(loss) => return Err(format!("damaged carrier: {loss:?}").into()),
            Event::Again => {}
            Event::End => self.ended = true,
        }
        Ok(())
    }

    /// Whether it is the whole file.
    fn finish(&self) -> Outcome<()> {
        match self.total {
            _ if !self.ended => {
                Err("the carrier has no stream of this format, or not its end".into())
            }
            None => Err("the carrier has no file: no HEAD".into()),
            Some(_) if self.next == 0 => Err("the carrier has no unit".into()),
            Some(total) if self.samples < total => {
                Err(format!("samples {} to {} are missing", self.samples, total - 1).into())
            }
            Some(_) => Ok(()),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::publish;
    use std::fs;
    use std::io;

    /// With hard links or without, a file is given its name whole, and never the
    /// name of another.
    #[test]
    fn a_name_is_taken_with_or_without_links() {
        let folder = std::env::temp_dir().join(format!("opy-carrier-{}", std::process::id()));
        fs::create_dir_all(&folder).unwrap();
        let (partial, path) = (folder.join("partial"), folder.join("path"));
        for links in [true, false] {
            let link = |from: &_, to: &_| match links {
                true => fs::hard_link(from, to),
                false => Err(io::ErrorKind::PermissionDenied.into()),
            };
            fs::write(&partial, b"new").unwrap();
            publish(&partial, &path, link).unwrap();
            assert_eq!(fs::read(&path).unwrap(), b"new");
            assert!(!partial.exists());

            fs::write(&partial, b"other").unwrap();
            let error = publish(&partial, &path, link).unwrap_err();
            assert_eq!(error.kind(), io::ErrorKind::AlreadyExists);
            assert_eq!(fs::read(&path).unwrap(), b"new");
            assert!(partial.exists());
            fs::remove_file(&path).unwrap();
        }
        fs::remove_dir_all(&folder).unwrap();
    }
}
