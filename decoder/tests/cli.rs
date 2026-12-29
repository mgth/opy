// SPDX-License-Identifier: Apache-2.0
// Copyright 2026 The OPY format authors

//! The program `opy`.
#![cfg(feature = "cli")]

mod common;

use common::writer::{grid_bytes, sized};
use common::*;
use opy_decoder::{Grid, System};
use std::path::PathBuf;
use std::process::{Command, Output, Stdio};

fn opy(arguments: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_opy")).args(arguments).output().unwrap()
}

fn path_of(name: &str) -> String {
    format!("{}/../vectors/v1/{name}.opy", env!("CARGO_MANIFEST_DIR"))
}

/// A directory that does not exist yet.
fn empty_directory(name: &str) -> PathBuf {
    let directory = PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join(name);
    let _ = std::fs::remove_dir_all(&directory); // left by a failed run
    directory
}

#[test]
fn hash_and_info() {
    for name in playable() {
        let output = opy(&["hash", &path_of(name)]);
        assert_eq!(output.stdout, format!("{VECTOR_HASH:016x}\n").as_bytes());
        assert!(opy(&["info", &path_of(name)]).status.success());
    }
}

#[cfg(not(feature = "cross-prediction"))]
#[test]
fn refusal_names_the_reason() {
    let output = opy(&["hash", &path_of("cross")]);
    assert!(!output.status.success());
    let message = String::from_utf8(output.stderr).unwrap();
    assert!(message.contains("prediction between elements"));
}

#[test]
fn decode_writes_the_samples() {
    let directory = empty_directory("decode");
    let out = directory.to_str().unwrap();
    let file = vector("plain");
    let expected = decode(&file).unwrap();
    let from = head_of(&file).unit_size;

    let input = path_of("plain");
    let raw = ["decode", &input, "--out", out, "--raw", "--elements", "1", "--from-unit", "1"];
    assert!(opy(&raw).status.success());
    let bytes: Vec<u8> = expected[1][from..].iter().flat_map(|s| s.to_le_bytes()).collect();
    assert!(std::fs::read(directory.join("element-001.pcm")).unwrap() == bytes);

    assert!(opy(&["decode", &input, "--out", out]).status.success());
    for (element, expected) in expected.iter().enumerate() {
        let wav = std::fs::read(directory.join(format!("element-{element:03}.wav"))).unwrap();
        let bytes: Vec<u8> = expected.iter().flat_map(|s| s.to_le_bytes()[..3].to_vec()).collect();
        assert_eq!(wav[..4], *b"RIFF");
        assert_eq!(wav[4..8], (wav.len() as u32 - 8).to_le_bytes());
        assert_eq!(wav[40..44], (bytes.len() as u32).to_le_bytes());
        assert!(wav[44..] == bytes);
    }
    std::fs::remove_dir_all(directory).unwrap();
}

/// Files that exist are never replaced, and a failure leaves nothing behind.
#[test]
fn decode_protects_existing_files() {
    let directory = empty_directory("protect");
    let input = directory.join("no-audio.opy");
    std::fs::create_dir_all(&directory).unwrap();
    let head = head_payload(0, 600, 64, 600, 1);
    std::fs::write(&input, file(&head, &[unit(0, 0, 600, 0, &[])])).unwrap();
    let (good, bad) = (path_of("plain"), input.to_str().unwrap());

    for (extension, options) in [("wav", &[][..]), ("pcm", &["--raw"])] {
        let out = directory.join(extension);
        let run = |input: &str| {
            opy(&[&["decode", input, "--out", out.to_str().unwrap()], options].concat())
        };
        // Nothing decoded, nothing created.
        assert!(!run(bad).status.success());
        assert!(!out.exists());

        // The second file is in the way: the first one does not stay behind.
        std::fs::create_dir_all(&out).unwrap();
        let second = out.join(format!("element-001.{extension}"));
        std::fs::write(&second, b"mine").unwrap();
        let refused = run(&good);
        assert!(!refused.status.success());
        assert!(String::from_utf8(refused.stderr).unwrap().contains("element-001"));
        assert_eq!(std::fs::read(&second).unwrap(), b"mine");
        assert_eq!(std::fs::read_dir(&out).unwrap().count(), 1);

        // Out of the way, all goes well; a second time, all is in the way.
        std::fs::remove_file(second).unwrap();
        assert!(run(&good).status.success());
        assert!(!run(&good).status.success());
    }
    std::fs::remove_dir_all(directory).unwrap();
}

/// Without the option, decode stops; with it, the files have their whole length,
/// and what is lost is named.
#[test]
fn decode_goes_on_after_damage_if_asked() {
    let directory = empty_directory("damage");
    std::fs::create_dir_all(&directory).unwrap();
    let mut file = vector("plain");
    let expected = decode(&file).unwrap();
    let unit_size = head_of(&file).unit_size;
    // In the last unit, and in the check of the first one.
    let last = file.len() - 200;
    file[last] ^= 1;
    let (at, length) = uv_at(&file, 5).unwrap();
    let first = at + length as usize + 2;
    let end = first + unit_fields(&file[first..]).unwrap().2;
    file[end - 1] ^= 1;
    let input = directory.join("damaged.opy");
    std::fs::write(&input, &file).unwrap();
    let input = input.to_str().unwrap();
    let out = directory.join("out");
    let arguments = ["decode", input, "--out", out.to_str().unwrap(), "--raw"];

    let stopped = opy(&arguments);
    assert_eq!(stopped.status.code(), Some(1));
    assert!(!out.exists());
    let mixed = opy(&[&arguments[..], &["--keep-going", "--from-unit", "1"]].concat());
    assert_eq!(mixed.status.code(), Some(1));

    let output = opy(&[&arguments[..], &["--keep-going"]].concat());
    assert_eq!(output.status.code(), Some(2));
    let message = String::from_utf8(output.stderr).unwrap();
    let lines: Vec<_> = message.lines().collect();
    assert_eq!(lines.len(), 2, "{message}");
    assert_eq!(lines[0], format!("opy: lost: samples 0 to {}, every element", unit_size - 1));
    let start = expected[0].len() / unit_size * unit_size;
    let lost = format!("opy: lost: samples {start} to {}, elements [", expected[0].len() - 1);
    assert!(lines[1].starts_with(&lost), "{message}");
    for (element, expected) in expected.iter().enumerate() {
        let path = out.join(format!("element-{element:03}.pcm"));
        let bytes = std::fs::read(path).unwrap();
        let samples: Vec<i32> =
            bytes.chunks(4).map(|b| i32::from_le_bytes(b.try_into().unwrap())).collect();
        assert_eq!(samples.len(), expected.len());
        assert!(samples[..unit_size].iter().all(|&sample| sample == 0));
        assert!(samples[unit_size..start] == expected[unit_size..start]);
        let silent = samples[start..].iter().all(|&sample| sample == 0);
        assert!(silent || samples[start..] == expected[start..]);
    }

    // Nothing is lost in a whole file.
    let good = directory.join("good");
    let good = ["decode", &path_of("plain"), "--out", good.to_str().unwrap(), "--keep-going"];
    let output = opy(&good);
    assert!(output.status.success() && output.stderr.is_empty());
    std::fs::remove_dir_all(directory).unwrap();
}

/// Every unit is lost, but how long they were is known.
#[test]
fn silence_alone_is_written() {
    let directory = empty_directory("silence");
    std::fs::create_dir_all(&directory).unwrap();
    let input = directory.join("lost.opy");
    let run = |file: &[u8], out: &str| {
        std::fs::write(&input, file).unwrap();
        let out = directory.join(out);
        let paths = [input.to_str().unwrap(), "--out", out.to_str().unwrap()];
        let output = opy(&[&["decode"], &paths[..], &["--raw", "--keep-going", "--try"]].concat());
        (output.status.code(), std::fs::read(out.join("element-000.pcm")).ok())
    };
    for total in [0, 100] {
        let head = head_payload(0, 600, 64, total, 1);
        let mut file = file(&head, &[unit(0, 0, 100, 0, &[audio(0, &[])])]);
        *file.last_mut().unwrap() ^= 1;
        assert_eq!(run(&file, &format!("out-{total}")), (Some(2), Some(vec![0; 400])));
    }
    // How long this one was is not.
    let empty = file(&head_payload(0, 600, 64, 0, 1), &[]);
    assert_eq!(run(&empty, "nothing"), (Some(1), None));
    std::fs::remove_dir_all(directory).unwrap();
}

/// Section 10: read through first, or tried because the user asks for it.
#[test]
fn a_stream_without_a_level() {
    let directory = empty_directory("no-level");
    std::fs::create_dir_all(&directory).unwrap();
    let sound = |index: u64| unit(index, 600 * index, 600, 0, &[audio(0, &[])]);
    let good = file(&head_payload(0, 600, 64, 1200, 1), &[sound(0), sound(1)]);
    let mut bad = good.clone();
    *bad.last_mut().unwrap() ^= 1;
    let input = directory.join("input.opy");
    let run = |file: &[u8], out: &str, options: &[&str]| {
        std::fs::write(&input, file).unwrap();
        let out = directory.join(out);
        let paths = [input.to_str().unwrap(), "--out", out.to_str().unwrap()];
        let output = opy(&[&["decode"], &paths[..], options].concat());
        let message = String::from_utf8(output.stderr).unwrap();
        (output.status.code(), message.contains("claims no level"), out.exists())
    };
    assert_eq!(run(&good, "good", &[]), (Some(0), false, true));
    assert_eq!(run(&good, "tried", &["--try"]), (Some(0), true, true));
    assert_eq!(run(&bad, "bad", &[]), (Some(1), true, false));
    assert_eq!(run(&bad, "bad", &["--keep-going"]), (Some(1), true, false));
    // What comes before the defect is written.
    assert_eq!(run(&bad, "bad-tried", &["--try"]), (Some(1), true, true));
    assert_eq!(run(&bad, "bad-whole", &["--try", "--keep-going"]), (Some(2), true, true));
    for command in ["hash", "bench"] {
        for (file, code) in [(&good, 0), (&bad, 1)] {
            std::fs::write(&input, file).unwrap();
            assert_eq!(opy(&[command, input.to_str().unwrap()]).status.code(), Some(code));
        }
    }
    std::fs::remove_dir_all(directory).unwrap();
}

/// The level of the presentation asked for does where the stream claims none.
#[test]
fn a_presentation_with_a_level() {
    let directory = empty_directory("presentation-level");
    std::fs::create_dir_all(&directory).unwrap();
    // No tool, start or frame rate, one grid, two objects, no group.
    let mut programme = uvs(&[0, 0, 0, 0, 1]);
    let grid = Grid { system: System::Polar, position: [360; 3], size: 10, gain: 4, scalar: 10 };
    programme.extend(sized(&grid_bytes(&grid)));
    (0..2).for_each(|_| programme.extend(sized(&[1, 0, 0])));
    // Element 1 at level 1, element 0 at none; no source.
    programme.extend([0, 2]);
    programme.extend(sized(&[0, 0, 1, 1, 0, 1]));
    programme.extend(sized(&[0, 0, 1, 0, 0, 0]));
    programme.push(0);
    let sounds = [audio(0, &[]), audio(1, &[])];
    let sound = |index: u64| unit(index, 600 * index, 600, 0, &sounds);
    let blocks = [block(2, &programme), sound(0), sound(1)];
    let good = file(&head_payload(0, 600, 64, 1200, 2), &blocks);
    let mut bad = good.clone();
    *bad.last_mut().unwrap() ^= 1;
    let input = directory.join("input.opy");
    let run = |file: &[u8], out: &str, options: &[&str]| {
        std::fs::write(&input, file).unwrap();
        let out = directory.join(out);
        let paths = [input.to_str().unwrap(), "--out", out.to_str().unwrap()];
        let output = opy(&[&["decode"], &paths[..], options].concat());
        let message = String::from_utf8(output.stderr).unwrap();
        let written = [0, 1].map(|e| out.join(format!("element-00{e}.wav")).exists());
        (output.status.code(), message.contains("claims no level"), written)
    };
    let of = |number| ["--presentation", number];
    assert_eq!(run(&good, "one", &of("0")), (Some(0), false, [false, true]));
    assert_eq!(run(&good, "none", &of("1")), (Some(0), false, [true, false]));
    // It is not read through first: what comes before the defect is written.
    assert_eq!(run(&bad, "bad-one", &of("0")), (Some(1), false, [false, true]));
    let going = |number| [&of(number)[..], &["--keep-going"]].concat();
    assert_eq!(run(&bad, "bad-going", &going("0")), (Some(2), false, [false, true]));
    // Without a level, as before.
    assert_eq!(run(&bad, "bad-none", &of("1")), (Some(1), true, [false; 2]));
    assert_eq!(run(&bad, "bad-none", &going("1")), (Some(1), true, [false; 2]));
    assert_eq!(run(&bad, "bad-all", &[]), (Some(1), true, [false; 2]));
    // One without any element is played all the same.
    let full = std::fs::read(path_of("accepted/programme-full")).unwrap();
    assert_eq!(run(&full, "empty", &of("1")), (Some(0), false, [false; 2]));
    assert_eq!(run(&full, "empty", &going("1")), (Some(0), false, [false; 2]));
    let nothing = file(&head_payload(0, 600, 64, 0, 2), &blocks[..1]);
    assert_eq!(run(&nothing, "nothing", &going("0")), (Some(1), false, [false; 2]));
    // One that is not there, and two choices at once.
    assert_eq!(run(&good, "other", &of("2")), (Some(1), false, [false; 2]));
    let both = ["--presentation", "0", "--elements", "0"];
    assert_eq!(run(&good, "both", &both), (Some(1), false, [false; 2]));
    std::fs::remove_dir_all(directory).unwrap();
}

#[test]
fn info_refuses_malformed_units() {
    let directory = empty_directory("malformed");
    std::fs::create_dir_all(&directory).unwrap();
    let path = directory.join("malformed.opy");
    let head = head_payload(0, 600, 64, 600, 1);
    let units = [
        vec![],
        vec![audio(0, &[]), audio(0, &[])],
        vec![audio(0, &[]), block(1, &head)],
        vec![audio(0, &[]), block(6, b"")],
    ];
    for blocks in units {
        std::fs::write(&path, file(&head, &[unit(0, 0, 600, 0, &blocks)])).unwrap();
        assert!(!opy(&["info", path.to_str().unwrap()]).status.success());
    }
    std::fs::remove_dir_all(directory).unwrap();
}

/// A file of the format may come through a pipe, which cannot go back.
#[cfg(unix)]
#[test]
fn a_pipe_is_read() {
    let mut command = Command::new(env!("CARGO_BIN_EXE_opy"));
    let command = command.args(["hash", "/dev/stdin"]).stdin(Stdio::piped()).stdout(Stdio::piped());
    let mut child = command.spawn().unwrap();
    std::io::Write::write_all(&mut child.stdin.take().unwrap(), &vector("plain")).unwrap();
    let output = child.wait_with_output().unwrap();
    assert_eq!(output.stdout, format!("{VECTOR_HASH:016x}\n").as_bytes());
}

/// What is not a file of the format is refused from its first bytes: the rest may
/// be larger than the memory.
#[cfg(unix)]
#[test]
fn the_rest_of_another_file_is_not_read() {
    use std::io::Write;

    let plain = vector("plain");
    let mut damaged_head = plain.clone();
    damaged_head[6] ^= 1;
    let damaged_matroska = [0x1A, 0x45, 0xDF, 0xA2];
    let extract = ["extract", "/dev/stdin", "--out", "unused.opy"];
    for (arguments, start, says) in [
        (&["info", "/dev/stdin"][..], &damaged_matroska[..], "not a file of this format"),
        (&["hash", "/dev/stdin"], b"RIFF", "not a file of this format"),
        (&["info", "/dev/stdin"], b"OPY0", "unsupported format version 0"),
        (&["bench", "/dev/stdin"], &damaged_head, "damaged"),
        (&extract, &damaged_matroska, "not a file of this format"),
        (&extract, &plain, "of the format already"),
    ] {
        let mut command = Command::new(env!("CARGO_BIN_EXE_opy"));
        let command = command.args(arguments).stdin(Stdio::piped()).stderr(Stdio::piped());
        let mut child = command.spawn().unwrap();
        let mut input = child.stdin.take().unwrap();
        // Far more than a pipe holds: writing fails once the program has ended.
        let rest = vec![0; 1 << 24];
        let written = input.write_all(start).and_then(|()| input.write_all(&rest));
        drop(input);
        let output = child.wait_with_output().unwrap();
        let message = String::from_utf8(output.stderr).unwrap();
        assert!(!output.status.success() && message.contains(says), "{arguments:?}: {message}");
        assert!(written.is_err(), "{arguments:?}: everything was read");
    }
    // Shorter than a signature.
    let short = empty_directory("short");
    std::fs::write(&short, b"OPY").unwrap();
    let output = opy(&["info", short.to_str().unwrap()]);
    assert!(String::from_utf8(output.stderr).unwrap().contains("not a file of this format"));
    std::fs::remove_file(short).unwrap();
}

/// `opy info FILE | head -1` ends without a message.
#[test]
fn closed_pipe_is_not_an_error() {
    let input = path_of("plain");
    for arguments in [&["info", &input][..], &["hash", &input], &["help"]] {
        let mut command = Command::new(env!("CARGO_BIN_EXE_opy"));
        let output = command.args(arguments).stdout(closed_pipe()).stderr(Stdio::piped()).output();
        let output = output.unwrap();
        assert!(output.status.success(), "{arguments:?}");
        assert!(output.stderr.is_empty(), "{arguments:?}");
    }
}

/// A pipe that nobody reads: the standard input of a program that has ended.
/// (`std::io::pipe` is younger than the oldest compiler supported.)
fn closed_pipe() -> Stdio {
    let mut command = Command::new(env!("CARGO_BIN_EXE_opy"));
    let mut child =
        command.arg("help").stdin(Stdio::piped()).stdout(Stdio::null()).spawn().unwrap();
    let writer = child.stdin.take().unwrap();
    child.wait().unwrap();
    writer.into()
}

/// HEAD alone would have terabytes of silence written.
#[test]
fn a_header_alone_writes_nothing() {
    let out = empty_directory("header-alone");
    std::fs::create_dir_all(&out).unwrap();
    let path = out.join("header.opy");
    let head = head_payload(0, 48_000, 4800, 1 << 40, 1);
    std::fs::write(&path, file(&head, &[])).unwrap();
    let to = out.join("out");
    let paths = [path.to_str().unwrap(), "--out", to.to_str().unwrap()];
    let output = opy(&[&["decode"], &paths[..], &["--raw", "--keep-going", "--try"]].concat());
    assert_eq!(output.status.code(), Some(1));
    assert!(String::from_utf8_lossy(&output.stderr).contains("no unit"));
    assert!(!to.exists());
    std::fs::remove_dir_all(out).unwrap();
}
