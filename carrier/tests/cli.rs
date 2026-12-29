// SPDX-License-Identifier: Apache-2.0
// Copyright 2026 The OPY format authors

//! The command line.

mod common;

use common::*;
use opy_carrier::Settings;
use std::ffi::OsString;
use std::path::PathBuf;
use std::process::{Command, Output};

/// A directory of its own for each test, removed at the end.
struct Folder(PathBuf);

impl Folder {
    fn new(name: &str) -> Self {
        let name = format!("cli-{name}-{}", std::process::id());
        let path = PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join(name);
        std::fs::create_dir_all(&path).unwrap();
        Folder(path)
    }

    /// A path in it, and a file there if `bytes` are given.
    fn file(&self, name: impl Into<OsString>, bytes: Option<&[u8]>) -> OsString {
        let path = self.0.join(name.into());
        if let Some(bytes) = bytes {
            std::fs::write(&path, bytes).unwrap();
        }
        path.into()
    }
}

impl Drop for Folder {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

fn command(args: &[OsString]) -> Command {
    let mut command = Command::new(env!("CARGO_BIN_EXE_opy-carrier"));
    command.args(args);
    command
}

fn run(args: &[OsString]) -> Output {
    command(args).output().unwrap()
}

/// An option that the command does not have is refused, not passed over, and
/// before the input is opened.
#[test]
fn options_are_those_of_the_command() {
    let refused = [
        &["plan", "none", "--unknown", "12"][..],
        &["plan", "none", "--channels", "16"],
        &["plan", "none", "-o", "out"],
        &["wrap", "none", "-o", "out", "--unknown", "12"],
        &["wrap", "none", "-o", "out", "--rate", "x"],
        &["unwrap", "none", "-o", "out", "--rate", "48000"],
    ];
    for args in refused {
        let output = run(&args.iter().map(OsString::from).collect::<Vec<_>>());
        assert_eq!(output.status.code(), Some(1), "{args:?}");
        let message = String::from_utf8(output.stderr).unwrap();
        assert!(message.contains(args[args.len() - 2]), "{message}");
    }

    // So is a number that no carrier has.
    let folder = Folder::new("number");
    let input = folder.file("in", Some(&Made::new(4800, &[100]).bytes()));
    for option in ["--channels", "--rate", "--period"] {
        let output = folder.file("out", None);
        let number = OsString::from("4300000000");
        let done = run(&["wrap".into(), input.clone(), "-o".into(), output, option.into(), number]);
        let message = String::from_utf8(done.stderr).unwrap();
        assert!(!done.status.success() && message.contains(option), "{message}");
    }
}

/// What `plan` says can be given to `wrap` as it is.
#[test]
fn plan_gives_what_wrap_takes() {
    let folder = Folder::new("plan");
    // The least delay is no whole number of milliseconds.
    let file = Made::new(1000, &[100, 100]).bytes();
    let input = folder.file("in", Some(&file));
    let plan = String::from_utf8(run(&["plan".into(), input.clone()]).stdout).unwrap();
    let line = plan.lines().find(|line| line.starts_with("  8 channels at  48000 Hz")).unwrap();
    let after = |word: &str| -> u64 {
        let rest = &line[line.find(word).unwrap() + word.len()..];
        rest.split(' ').next().unwrap().parse().unwrap()
    };
    let (delay, period) = (after("delay "), after("bursts of "));
    assert_ne!(delay % 48, 0, "{line}");
    for (delay, works) in [(delay, true), (delay - 1, false)] {
        let output = folder.file(format!("out{delay}"), None);
        let mut args = vec!["wrap".into(), input.clone(), "-o".into(), output];
        for (option, value) in [("--delay", delay), ("--period", period)] {
            args.extend([option.into(), value.to_string().into()]);
        }
        assert_eq!(run(&args).status.success(), works, "{line}: {delay}");
    }
}

#[cfg(unix)]
#[test]
fn a_path_need_not_be_text() {
    use std::os::unix::ffi::OsStringExt;
    let folder = Folder::new("path");
    let bytes = Made::new(4800, &[100, 50]).bytes();
    let input = folder.file(OsString::from_vec(b"in\xFF".to_vec()), Some(&bytes));
    let output = folder.file(OsString::from_vec(b"out\xFE".to_vec()), None);
    assert!(run(&["plan".into(), input.clone()]).status.success());
    let done = run(&["wrap".into(), input, "-o".into(), output.clone()]);
    assert!(done.status.success(), "{done:?}");
    assert_eq!(stream(&std::fs::read(&output).unwrap()), bytes[4..]);
    let again = folder.file(OsString::from_vec(b"again\xFD".to_vec()), None);
    let done = run(&["unwrap".into(), output, "-o".into(), again.clone()]);
    assert!(done.status.success(), "{done:?}");
    assert_eq!(std::fs::read(again).unwrap(), bytes);
}

/// The same, without its length in HEAD.
fn made_open(made: &Made) -> Made {
    let mut open = made.clone();
    open.set_head(&head(4800, 4800, 0, 0));
    open
}

/// A file is written only if it is whole.
#[test]
fn unwrap_gives_a_whole_file_or_none() {
    let folder = Folder::new("whole");
    let made = Made::new(4800, &[100, 50]);
    let sent = payloads(&send(&made.bytes(), &Settings::new(USUAL, 1)).0);
    let alone = |flags: u8, data: &[u8]| {
        let first = if data.is_empty() { 0xFFFF } else { 0 };
        let (due, flags) = if flags & 8 == 0 { (0, flags) } else { (5000, flags) };
        vec![payload(header(1, 0, first, flags, due, 0), data)]
    };
    let preamble = made.preamble.concat();
    let another = block(1, &head(4800, 2400, 9599, 0));
    let mut other_head = sent.clone();
    let end = sent.len() as u32 - 1;
    *other_head.last_mut().unwrap() = payload(header(1, end, 0, 0b0110, 0, 0), &another);
    let cut = [&preamble[..], &made.units[0][..50]].concat();
    let longer = Made::cut(4800, &[(4800, 100), (4800, 50)]);
    let mut stated = longer.clone();
    stated.set_head(&head(4800, 4800, 9599, 0));
    // The checks of the units do not cover `total`.
    assert_eq!(stated.units, longer.units);
    let open = made_open(&made);
    // Files whose first unit is not the first of the stream.
    let second = |fields| {
        let unit = unit(&head_of(&open.preamble[0]), fields, &block(5, &[0, 1]));
        alone(0b1110, &[open.preamble.concat(), unit].concat())
    };
    // A whole file in one burst, with something before its HEAD.
    let file = [&preamble[..], &made.units.concat()].concat();
    let before = |first: u16, early: &[u8]| {
        vec![payload(header(1, 0, first, 0b1110, 5000, 0), &[early, &file].concat())]
    };
    let empty = payload(header(1, 0, 0xFFFF, 0b0010, 0, 0), &[]);
    let stray = payload(header(1, 1, 0xFFFF, 0b0010, 0, 0), &block(12, &[]));
    let after = payload(header(1, 2, 0, 0b1110, 5000, 0), &file);
    let whole = before(0, &[]);
    let refused = [
        ("no unit, and no length stated", alone(0b0110, &open.preamble.concat())),
        ("the index of another unit", second([1, 0, 4800, 0])),
        ("the start of another unit", second([0, 100, 4800, 0])),
        (
            "more than HEAD states",
            alone(0b1110, &[stated.preamble.concat(), longer.units.concat()].concat()),
        ),
        ("less than HEAD states", alone(0b1110, &[&preamble[..], &made.units[0]].concat())),
        ("PROGRAMME before HEAD", before(0, &block(2, &noise(50, 9)))),
        ("SOURCE before HEAD", before(0, &made.preamble[1])),
        ("a skipped block before HEAD", before(0, &block(12, &[]))),
        ("a block before `first`", before(4, &block(12, &[]))),
        ("a burst that goes on with nothing", vec![empty, stray, after]),
        ("the last slot", sent[sent.len() - 1..].to_vec()),
        ("a pause", alone(0b0101, &[])),
        ("no unit", alone(0b0110, &preamble)),
        ("half a unit", alone(0b1110, &cut)),
        ("another HEAD", other_head),
        ("no end", sent[..sent.len() - 1].to_vec()),
    ];
    let output = folder.file("out", None);
    let unwrap = |bytes: &[u8]| {
        let input = folder.file("in", Some(bytes));
        run(&["unwrap".into(), input, "-o".into(), output.clone()])
    };
    for (what, payloads) in refused {
        let done = unwrap(&on_carrier(&payloads));
        assert_eq!(done.status.code(), Some(1), "{what}: {done:?}");
        // Nothing but the input is left.
        assert_eq!(std::fs::read_dir(&folder.0).unwrap().count(), 1, "{what}");
    }

    // The end of a stream whose length is not stated.
    let done = unwrap(&send(&open.bytes(), &Settings::new(USUAL, 1)).0);
    assert!(done.status.success(), "{done:?}");
    assert_eq!(std::fs::read(&output).unwrap(), open.bytes());
    std::fs::remove_file(&output).unwrap();

    // Two streams, or a part of one, are not a file.
    let other = payloads(&send(&made.bytes(), &Settings::new(USUAL, 2)).0);
    let twice = [sent.clone(), other].concat();
    let part = Settings { start: (1, 0), ..Settings::new(USUAL, 1) };
    let part = payloads(&send(&made.bytes(), &part).0);
    for (payloads, why) in [(twice, "more than one stream"), (part, "unit 0 is missing")] {
        let done = unwrap(&on_carrier(&payloads));
        let message = String::from_utf8(done.stderr).unwrap();
        assert!(!done.status.success() && message.contains(why), "{message}");
    }

    // Bursts that came again are not in the file twice.
    let again = [&sent[..2], &sent[..2], &sent[2..], &sent[1..]].concat();
    let done = unwrap(&on_carrier(&again));
    assert!(done.status.success(), "{done:?}");
    assert_eq!(std::fs::read(&output).unwrap(), made.bytes());
    std::fs::remove_file(&output).unwrap();

    // The same burst without anything before HEAD.
    let done = unwrap(&on_carrier(&whole));
    assert!(done.status.success(), "{done:?}");
    assert_eq!(std::fs::read(&output).unwrap(), made.bytes());
    std::fs::remove_file(&output).unwrap();

    // A build that leaves the prediction between elements out says so.
    let cross = uvs(&[1, 1, 48_000, 24, 4800, 4800, 160, 9600, 0, 1, 0, 0]);
    let done = unwrap(&on_carrier(&alone(0b0100, &block(1, &cross))));
    let message = String::from_utf8(done.stderr).unwrap();
    if !cfg!(feature = "cross-prediction") {
        assert!(message.contains(&opy_decoder::Error::CrossPredictionLeftOut.to_string()));
    }

    // So does one that does not know a block.
    let data = [&preamble[..], &block(7, &[0])].concat();
    let message = String::from_utf8(unwrap(&on_carrier(&alone(0b0110, &data))).stderr).unwrap();
    assert!(message.contains(&opy_decoder::Error::UnknownBlock(7).to_string()), "{message}");

    // After a burst cut short that claims more than is left.
    let mut claim = on_carrier(&sent[..1]);
    claim.truncate(40);
    claim[6..8].copy_from_slice(&15_000u16.to_le_bytes());
    let short = Settings { lead_in: Some(1), ..Settings::new(NARROW, 1) };
    let file = Made::new(480, &[100]).bytes();
    let bytes = [claim, send(&file, &short).0].concat();
    assert!(bytes.len() < 15_000);
    let done = unwrap(&bytes);
    assert!(done.status.success(), "{done:?}");
    assert_eq!(std::fs::read(&output).unwrap(), file);
}

/// Pipes that nobody reads: no panic, and no partial file left.
#[cfg(unix)]
#[test]
fn a_closed_pipe_is_no_failure() {
    let folder = Folder::new("pipe");
    let input = folder.file("in", Some(&Made::new(4800, &[100, 50]).bytes()));
    let output = folder.file("out", None);
    let closed = || {
        let (reader, writer) = std::os::unix::net::UnixStream::pair().unwrap();
        drop(reader);
        std::process::Stdio::from(std::os::fd::OwnedFd::from(writer))
    };
    for args in [vec!["--help".into()], vec!["plan".into(), input.clone()]] {
        assert_eq!(command(&args).stdout(closed()).status().unwrap().code(), Some(0));
    }
    let wrap = ["wrap".into(), input, "-o".into(), output.clone()];
    assert_eq!(command(&wrap).stderr(closed()).status().unwrap().code(), Some(0));
    assert_eq!(command(&wrap).stderr(closed()).status().unwrap().code(), Some(1));
    // The input and the output.
    assert_eq!(std::fs::read_dir(&folder.0).unwrap().count(), 2);
}
