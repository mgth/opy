// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright 2026 The OPY format authors

//! WAV input and the command line.

mod matroska;

use std::path::{Path, PathBuf};
use std::process::{Command, Output, Stdio};

use opy_encoder::decoder::decode_file;
use opy_encoder::source::Source;
use opy_encoder::wav::WavSource;

/// A folder of its own for each test.
fn folder(name: &str) -> PathBuf {
    let path = Path::new(env!("CARGO_TARGET_TMPDIR")).join(name);
    let _ = std::fs::remove_dir_all(&path);
    std::fs::create_dir_all(&path).unwrap();
    path
}

const PCM_GUID: [u8; 16] = [
    1, 0, 0, 0, 0, 0, 0x10, 0, 0x80, 0, 0, 0xAA, 0, 0x38, 0x9B, 0x71,
];

fn chunk(name: &[u8; 4], stated: u32, body: &[u8]) -> Vec<u8> {
    let mut out = name.to_vec();
    out.extend(stated.to_le_bytes());
    out.extend(body);
    if body.len() % 2 == 1 {
        out.push(0);
    }
    out
}

fn format_chunk(channels: u16, bits: u16, extensible: bool) -> Vec<u8> {
    let mut body = vec![];
    body.extend(if extensible { 0xFFFEu16 } else { 1 }.to_le_bytes());
    body.extend(channels.to_le_bytes());
    body.extend(48_000u32.to_le_bytes());
    let frame = channels * (bits / 8);
    body.extend((48_000 * u32::from(frame)).to_le_bytes());
    body.extend(frame.to_le_bytes());
    body.extend(bits.to_le_bytes());
    if extensible {
        body.extend([22, 0, bits as u8, 0, 0, 0, 0, 0]);
        body.extend(PCM_GUID);
    }
    chunk(b"fmt ", body.len() as u32, &body)
}

fn interleaved(channels: &[Vec<i32>]) -> Vec<u8> {
    (0..channels[0].len())
        .flat_map(|t| channels.iter().map(move |c| c[t]))
        .flat_map(|s| s.to_le_bytes().into_iter().take(3))
        .collect()
}

fn file(kind: &[u8; 4], chunks: &[Vec<u8>]) -> Vec<u8> {
    let mut body = b"WAVE".to_vec();
    chunks.iter().for_each(|c| body.extend(c));
    let size = if kind == b"RIFF" {
        body.len() as u32
    } else {
        u32::MAX
    };
    chunk(kind, size, &body)
}

fn plain(channels: &[Vec<i32>]) -> Vec<u8> {
    let data = interleaved(channels);
    let format = format_chunk(channels.len() as u16, 24, false);
    file(b"RIFF", &[format, chunk(b"data", data.len() as u32, &data)])
}

fn tones(count: usize, length: usize) -> Vec<Vec<i32>> {
    (0..count)
        .map(|c| {
            let tone = |t: usize| (t as f64 * 0.01 * (c + 1) as f64).sin() * 8_388_607.;
            (0..length).map(|t| tone(t) as i32 >> c).collect()
        })
        .collect()
}

#[test]
fn all_forms_of_wav_are_read() {
    let folder = folder("forms");
    let samples = tones(3, 501);
    let data = interleaved(&samples);
    let size = data.len() as u32;
    let odd = chunk(b"junk", 5, b"12345");
    let after = chunk(b"LIST", 4, b"INFO");
    let format = |extensible| format_chunk(3, 24, extensible);
    for (name, bytes) in [
        ("plain", plain(&samples)),
        (
            "extensible",
            file(b"RIFF", &[format(true), chunk(b"data", size, &data)]),
        ),
        (
            "chunks",
            file(
                b"RIFF",
                &[
                    odd,
                    format(false),
                    chunk(b"data", size, &data),
                    after.clone(),
                ],
            ),
        ),
        (
            "streamed",
            file(
                b"RIFF",
                &[
                    format(false),
                    chunk(b"data", u32::MAX, &data)[..8 + data.len()].to_vec(),
                ],
            ),
        ),
        (
            "streamed and padded",
            file(b"RIFF", &[format(false), chunk(b"data", u32::MAX, &data)]),
        ),
        (
            "bytes after the container",
            [plain(&samples), b"more".to_vec()].concat(),
        ),
        (
            "rf64",
            large(
                b"RF64",
                u64::from(size),
                &[],
                &[format(true), chunk(b"data", u32::MAX, &data), after],
            ),
        ),
        (
            "bw64",
            large(
                b"BW64",
                u64::from(size),
                &[(b"junk", 5), (b"junk", 2)],
                &[
                    chunk(b"junk", u32::MAX, b"12345"),
                    chunk(b"junk", u32::MAX, b"12"),
                    format(false),
                    chunk(b"data", u32::MAX, &data),
                ],
            ),
        ),
    ] {
        let path = folder.join(name);
        std::fs::write(&path, bytes).unwrap();
        let mut source = WavSource::open(&[&path]).unwrap();
        assert_eq!(
            (source.elements(), source.total(), source.sample_rate()),
            (3, 501, 48_000)
        );
        assert!(source.read(0, 501).unwrap() == samples, "{name}");
        let middle: Vec<Vec<i32>> = samples.iter().map(|s| s[100..350].to_vec()).collect();
        assert!(source.read(100, 250).unwrap() == middle, "{name}");
        // More than can be held in memory is an error, not a panic.
        for count in [usize::MAX / 2, usize::MAX] {
            assert!(source.read(0, count).is_err(), "{name}");
        }
    }
}

#[test]
fn unusable_input_is_refused() {
    let folder = folder("refused");
    let samples = tones(1, 300);
    let good = plain(&samples);
    let sixteen = file(
        b"RIFF",
        &[format_chunk(1, 16, false), chunk(b"data", 4, &[0; 4])],
    );
    for (name, bytes) in [
        ("cut", good[..good.len() - 3].to_vec()),
        ("sixteen", sixteen),
        ("text", b"this is not a WAV file at all".to_vec()),
        ("empty", vec![]),
    ] {
        let path = folder.join(name);
        std::fs::write(&path, bytes).unwrap();
        assert!(WavSource::open(&[&path]).is_err(), "{name}");
    }
    let (long, short) = (folder.join("long"), folder.join("short"));
    std::fs::write(&long, &good).unwrap();
    std::fs::write(&short, plain(&tones(1, 299))).unwrap();
    assert!(WavSource::open(&[long, short]).is_err());
}

/// An RF64 or BW64 file, with its ds64 chunk first.
fn large(kind: &[u8; 4], data: u64, table: &[(&[u8; 4], u64)], chunks: &[Vec<u8>]) -> Vec<u8> {
    let length: usize = chunks.iter().map(Vec::len).sum();
    let riff = 4 + 36 + 12 * table.len() + length;
    let mut sizes = vec![];
    for size in [riff as u64, data, 0] {
        sizes.extend(size.to_le_bytes());
    }
    sizes.extend((table.len() as u32).to_le_bytes());
    for (name, size) in table {
        sizes.extend(*name);
        sizes.extend(size.to_le_bytes());
    }
    let mut all = vec![chunk(b"ds64", sizes.len() as u32, &sizes)];
    all.extend_from_slice(chunks);
    file(kind, &all)
}

/// Writes the bytes and opens them: the error, if they are refused.
fn refusal(folder: &Path, bytes: &[u8]) -> Option<String> {
    let path = folder.join("in.wav");
    std::fs::write(&path, bytes).unwrap();
    WavSource::open(&[&path]).err()
}

fn assert_refused(folder: &Path, reason: &str, bytes: &[u8]) {
    let error = refusal(folder, bytes).unwrap_or_else(|| panic!("accepted: {reason}"));
    assert!(error.contains(reason), "{error}, not {reason}");
}

#[test]
fn sixty_four_bit_sizes_come_from_ds64() {
    let folder = folder("ds64");
    let samples = tones(1, 4);
    let data = interleaved(&samples);
    let format = format_chunk(1, 24, false);
    let audio = chunk(b"data", u32::MAX, &data);
    let chunks = [format.clone(), audio.clone(), chunk(b"LIST", 4, b"INFO")];
    let good = large(b"BW64", 12, &[], &chunks);
    assert_eq!(refusal(&folder, &good), None);

    let missing = "missing or incomplete ds64";
    assert_refused(&folder, missing, &file(b"BW64", &chunks));
    let short = chunk(b"ds64", 16, &[0; 16]);
    let after_short = [short, format.clone(), audio.clone()];
    assert_refused(&folder, missing, &file(b"RF64", &after_short));
    // Lengths of the table that the chunk cannot hold.
    for entries in [1, 1025, u32::MAX] {
        let mut bytes = good.clone();
        bytes[44..48].copy_from_slice(&entries.to_le_bytes());
        assert_refused(&folder, missing, &bytes);
    }
    // A size that is stated nowhere.
    let unstated = [chunk(b"junk", u32::MAX, b"12"), format, audio];
    let past = "past the end";
    assert_refused(&folder, past, &large(b"BW64", 12, &[], &unstated));
    let other = large(b"BW64", 12, &[(b"else", 2)], &unstated);
    assert_refused(&folder, past, &other);
    let huge = large(b"BW64", 12, &[(b"junk", u64::MAX)], &unstated);
    assert_refused(&folder, past, &huge);
    let long = large(b"BW64", u64::MAX, &[], &chunks);
    assert_refused(&folder, "shorter than stated", &long);
    // The container ends before the audio.
    let mut bytes = good;
    bytes[20..28].copy_from_slice(&40u64.to_le_bytes());
    assert_refused(&folder, "no audio data", &bytes);
}

#[test]
fn nothing_is_read_past_the_container() {
    let folder = folder("container");
    let good = plain(&tones(1, 300));
    let resized = |size: u32| {
        let mut bytes = good.clone();
        bytes[4..8].copy_from_slice(&size.to_le_bytes());
        bytes
    };
    assert_refused(&folder, "no audio data", &resized(4));
    assert_refused(&folder, "past the end", &resized(12));
    assert_refused(&folder, "shorter than stated", &resized(100));
    // The writer could not state the size of the container.
    assert_eq!(refusal(&folder, &resized(u32::MAX)), None);
}

#[test]
fn only_padding_is_dropped_from_a_stream() {
    let folder = folder("padding");
    for (channels, length, last, accepted) in [
        (1, 3, 0, true),
        (1, 3, 1, false),
        // An even payload is never padded.
        (1, 2, 0, false),
        (2, 2, 0, false),
        (2, 2, 7, false),
    ] {
        let mut data = interleaved(&tones(channels, length));
        data.push(last);
        let audio = chunk(b"data", u32::MAX, &data)[..8 + data.len()].to_vec();
        let bytes = file(b"RIFF", &[format_chunk(channels as u16, 24, false), audio]);
        let error = refusal(&folder, &bytes);
        assert_eq!(error.is_none(), accepted, "{channels} {length} {last}");
        assert!(error.is_none_or(|e| e.contains("within a sample")));
    }
}

#[test]
fn extensible_formats_are_checked_in_full() {
    let folder = folder("extensible");
    let format = format_chunk(1, 24, true)[8..].to_vec();
    let with = |format: &[u8]| {
        let format = chunk(b"fmt ", format.len() as u32, format);
        file(b"RIFF", &[format, chunk(b"data", 6, &[0; 6])])
    };
    let changed = |at: usize, value: u8| {
        let mut bytes = format.clone();
        bytes[at] = value;
        with(&bytes)
    };
    assert_eq!(refusal(&folder, &with(&format)), None);
    // Fewer valid bits than the 24 that hold them.
    assert_eq!(refusal(&folder, &changed(18, 20)), None);
    for length in [18, 26, 39] {
        assert_refused(&folder, "incomplete format", &with(&format[..length]));
    }
    for extension in [0, 21, 23] {
        assert_refused(&folder, "incomplete format", &changed(16, extension));
    }
    for bits in [0, 25] {
        assert_refused(&folder, "valid bits", &changed(18, bits));
    }
    for at in [24, 26, 39] {
        assert_refused(&folder, "only 24-bit integer", &changed(at, 3));
    }
}

#[test]
fn damaged_headers_do_no_harm() {
    let folder = folder("damaged");
    let data = interleaved(&tones(2, 5));
    let chunks = [
        format_chunk(2, 24, true),
        chunk(b"junk", u32::MAX, b"123"),
        chunk(b"data", u32::MAX, &data),
    ];
    let good = large(b"RF64", data.len() as u64, &[(b"junk", 3)], &chunks);
    assert_eq!(refusal(&folder, &good), None);
    for at in 0..good.len() {
        refusal(&folder, &good[..at]);
        for value in [0, 1, 0x7F, 0xFF] {
            let mut bytes = good.clone();
            let end = bytes.len().min(at + 8);
            bytes[at..end].fill(value);
            refusal(&folder, &bytes);
        }
    }
}

fn run(folder: &Path, arguments: &[&str]) -> Output {
    let program = env!("CARGO_BIN_EXE_opy-encode");
    Command::new(program)
        .current_dir(folder)
        .args(arguments)
        .output()
        .unwrap()
}

#[test]
fn command_line() {
    let folder = folder("command");
    let samples = tones(4, 5000);
    std::fs::write(folder.join("a.wav"), plain(&samples[..1])).unwrap();
    std::fs::write(folder.join("b.wav"), plain(&samples[1..])).unwrap();

    let basic = ["--no-cross-prediction", "-o", "x.opy", "a.wav", "b.wav"];
    assert!(run(&folder, &basic).status.success());
    let (header, decoded) = decode_file(&std::fs::read(folder.join("x.opy")).unwrap()).unwrap();
    assert!(decoded == samples && !header.cross_prediction);

    // An existing file is only replaced on request.
    assert_eq!(run(&folder, &basic).status.code(), Some(1));
    let mut forced = vec!["-f", "--profile", "full", "--threads", "2"];
    forced.extend(basic);
    assert!(run(&folder, &forced).status.success());

    for wrong in [
        &["-o", "y.opy"][..],
        &["a.wav"],
        &["--what", "-o", "y.opy", "a.wav"],
        &[
            "--no-cross-prediction",
            "--max-group",
            "2",
            "-o",
            "y.opy",
            "a.wav",
        ],
    ] {
        assert_eq!(run(&folder, wrong).status.code(), Some(2), "{wrong:?}");
    }
    assert_eq!(
        run(&folder, &["-o", "y.opy", "missing.wav"]).status.code(),
        Some(1)
    );
    // Only the inputs and the one good output are left.
    assert_eq!(std::fs::read_dir(&folder).unwrap().count(), 3);
}

/// The name of the output chooses the container, not the stream.
#[test]
fn matroska_on_the_command_line() {
    let folder = folder("matroska");
    std::fs::write(folder.join("a.wav"), plain(&tones(2, 100_000))).unwrap();
    let encode = |output: &str, more: &[&str]| {
        let basic = [
            "--threads",
            "2",
            "--block-size",
            "4410",
            "-o",
            output,
            "a.wav",
        ];
        run(&folder, &[&basic[..], more].concat())
    };
    let read = |name: &str| std::fs::read(folder.join(name)).unwrap();
    // 0.7 s: neither the units nor the length fall on whole ticks.
    let units = ["--unit-size", "33333"];
    for output in ["x.opy", "x.mka", "Y.MKA"] {
        assert!(encode(output, &units).status.success(), "{output}");
    }
    // The header states the largest unit in both.
    let head = opy_decoder::Reader::open(&read("x.opy"))
        .unwrap()
        .head()
        .clone();
    assert!(head.largest_unit > 0 && head.level == 1);
    assert!(matroska::stream(&read("x.mka")) == read("x.opy"));
    assert!(read("x.mka") == read("Y.MKA"));
    assert!(!encode("x.mka", &units).status.success());

    // A name that is nothing but the suffix asks for the same.
    assert!(encode(".mka", &units).status.success());
    assert!(read(".mka") == read("x.mka"));
    std::fs::write(folder.join(".mkv"), "film").unwrap();
    assert!(!encode(".mkv", &["--force"]).status.success());
    assert_eq!(read(".mkv"), b"film");

    // Nobody loses a film to --force.
    std::fs::write(folder.join("film.mkv"), "film").unwrap();
    let refused = encode("film.mkv", &["--force"]);
    assert!(String::from_utf8(refused.stderr)
        .unwrap()
        .contains("mkvmerge"));
    assert_eq!(read("film.mkv"), b"film");

    // Units shorter than a tick, and units that begin where the caller asks.
    let short = ["--unit-size", "40", "--level", "0"];
    for (name, more) in [("short", &short[..]), ("cut", &["--cut-at", "1,30,70000"])] {
        let (file, track) = (format!("{name}.opy"), format!("{name}.mka"));
        for output in [&file, &track] {
            let output = encode(output, more);
            let errors = String::from_utf8_lossy(&output.stderr);
            assert!(output.status.success(), "{errors}");
        }
        assert!(matroska::stream(&read(&track)) == read(&file), "{name}");
    }
    assert_eq!(std::fs::read_dir(&folder).unwrap().count(), 11);

    // More channels than the size of a unit can be worked out for.
    std::fs::write(folder.join("wide.wav"), plain(&vec![vec![0]; 21_000])).unwrap();
    let wide = [&["-o", "wide.mka"][..], &["wide.wav"; 12]].concat();
    let refused = run(&folder, &wide);
    let errors = String::from_utf8(refused.stderr).unwrap();
    assert_eq!(refused.status.code(), Some(1), "{errors}");
    assert!(errors.contains("252000 elements"), "{errors}");
    assert_eq!(std::fs::read_dir(&folder).unwrap().count(), 12);
    std::fs::remove_dir_all(folder).unwrap();
}

#[test]
fn threads_are_bounded() {
    let folder = folder("threads");
    std::fs::write(folder.join("a.wav"), plain(&tones(1, 4))).unwrap();
    for threads in ["0", "257", "18446744073709551615"] {
        let output = run(&folder, &["--threads", threads, "-o", "x.opy", "a.wav"]);
        assert_eq!(output.status.code(), Some(2), "{threads}");
    }
    assert_eq!(std::fs::read_dir(&folder).unwrap().count(), 1);
    let most = ["--threads", "256", "-o", "x.opy", "a.wav"];
    assert!(run(&folder, &most).status.success());
}

#[test]
fn other_files_are_left_alone() {
    let folder = folder("alone");
    let input = plain(&tones(1, 500));
    // An input under the name of the output followed by ".partial".
    std::fs::write(folder.join("x.opy.partial"), &input).unwrap();
    let encode = ["-o", "x.opy", "x.opy.partial"];
    assert!(run(&folder, &encode).status.success());
    // A failure after the temporary file was made.
    let failing = ["-f", "--unit-size", "0", "-o", "x.opy", "x.opy.partial"];
    assert_eq!(run(&folder, &failing).status.code(), Some(1));
    assert_eq!(std::fs::read(folder.join("x.opy.partial")).unwrap(), input);
    assert_eq!(std::fs::read_dir(&folder).unwrap().count(), 2);
}

#[test]
fn an_unusable_output_is_refused_before_the_work() {
    let folder = folder("unusable");
    std::fs::write(folder.join("a.wav"), plain(&tones(1, 500))).unwrap();
    std::fs::create_dir(folder.join("taken")).unwrap();
    let long = "x".repeat(300);
    // A unit size that encoding refuses: the name must be refused first.
    for (output, reason) in [
        ("new/", "names a folder"),
        (long.as_str(), long.as_str()),
        ("taken", "is a folder"),
    ] {
        let arguments = ["-f", "--unit-size", "0", "-o", output, "a.wav"];
        let refused = run(&folder, &arguments);
        assert_eq!(refused.status.code(), Some(1));
        let message = String::from_utf8(refused.stderr).unwrap();
        assert!(message.contains(reason), "{message}");
    }
    assert_eq!(std::fs::read_dir(&folder).unwrap().count(), 2);
}

#[test]
fn closed_pipes_change_nothing() {
    let folder = folder("pipes");
    std::fs::write(folder.join("a.wav"), plain(&tones(1, 500))).unwrap();
    for (arguments, code) in [
        (&["--help"][..], 0),
        (&["-o", "x.opy", "a.wav"], 0),
        (&["-o", "x.opy", "a.wav"], 1),
        (&["--no-such-option"], 2),
    ] {
        let mut child = Command::new(env!("CARGO_BIN_EXE_opy-encode"))
            .args(arguments)
            .current_dir(&folder)
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap();
        drop(child.stdout.take());
        drop(child.stderr.take());
        assert_eq!(child.wait().unwrap().code(), Some(code), "{arguments:?}");
    }
}

#[cfg(unix)]
#[test]
fn links_are_not_followed() {
    use std::os::unix::fs::symlink;
    let folder = folder("links");
    std::fs::write(folder.join("a.wav"), plain(&tones(1, 500))).unwrap();
    std::fs::write(folder.join("other"), "kept").unwrap();
    symlink("other", folder.join("x.opy.partial")).unwrap();
    symlink("nowhere", folder.join("x.opy")).unwrap();

    // A link that leads nowhere is an existing output.
    let output = run(&folder, &["-o", "x.opy", "a.wav"]);
    assert_eq!(output.status.code(), Some(1));
    assert!(String::from_utf8(output.stderr).unwrap().contains("exists"));
    assert!(folder.join("x.opy").is_symlink() && !folder.join("nowhere").exists());

    assert!(run(&folder, &["-f", "-o", "x.opy", "a.wav"])
        .status
        .success());
    assert!(!folder.join("x.opy").is_symlink() && !folder.join("nowhere").exists());
    assert!(folder.join("x.opy.partial").is_symlink());
    assert_eq!(std::fs::read(folder.join("other")).unwrap(), b"kept");
    assert_eq!(std::fs::read_dir(&folder).unwrap().count(), 4);
}

#[cfg(feature = "cross-prediction")]
#[test]
fn groups_on_the_command_line() {
    let folder = folder("groups");
    std::fs::write(folder.join("a.wav"), plain(&tones(3, 5000))).unwrap();
    assert!(run(&folder, &["--groups", "0,1,0", "-o", "x.opy", "a.wav"])
        .status
        .success());
    let (header, _) = decode_file(&std::fs::read(folder.join("x.opy")).unwrap()).unwrap();
    assert_eq!(header.groups, [0, 1, 0]);
    let both = [
        "--groups",
        "0,1,0",
        "--max-group",
        "2",
        "-o",
        "y.opy",
        "a.wav",
    ];
    assert_eq!(run(&folder, &both).status.code(), Some(2));
}

#[test]
fn metadata_on_the_command_line() {
    let folder = folder("metadata");
    std::fs::write(folder.join("in.wav"), plain(&tones(2, 500))).unwrap();
    // A payload that no parser reads, whatever the elements.
    let header = r#"{"format":"harletty-object-metadata-payloads","version":1,"codec":"x","sample_rate":48000}"#;
    let line = r#"{"sample":0,"payload":"ff"}"#;
    std::fs::write(folder.join("in.jsonl"), format!("{header}\n{line}\n")).unwrap();
    for (file, reason) in [
        ("in.jsonl", "in.jsonl: no readable metadata"),
        ("absent.jsonl", "absent.jsonl: "),
        ("in.wav", "in.wav: "),
    ] {
        let output = run(&folder, &["--metadata", file, "-o", "out.opy", "in.wav"]);
        assert_eq!(output.status.code(), Some(1));
        let message = String::from_utf8(output.stderr).unwrap();
        assert!(message.contains(reason), "{message}");
        assert!(!folder.join("out.opy").exists());
    }
}

#[test]
fn dialogue_levels_that_are_refused() {
    let folder = folder("dialogue-level");
    std::fs::write(folder.join("in.wav"), plain(&tones(2, 500))).unwrap();
    for (level, reason) in [
        ("3", "from -127 to 0"),
        ("-128", "from -127 to 0"),
        ("NaN", "from -127 to 0"),
        ("loud", "not a valid number"),
        // These channels may be anything.
        ("-27", "describe them"),
    ] {
        let options = ["--dialogue-level", level, "-o", "out.opy", "in.wav"];
        let output = run(&folder, &options);
        assert!(!output.status.success());
        let message = String::from_utf8(output.stderr).unwrap();
        assert!(message.contains(reason), "{message}");
    }
    for level in ["\"-27\"", "1", "-127.5"] {
        let header = format!(
            r#"{{"format":"harletty-object-metadata-payloads","version":1,"codec":"x","sample_rate":48000,"dialogue_level":{level}}}"#
        );
        std::fs::write(folder.join("in.jsonl"), header).unwrap();
        let options = ["--metadata", "in.jsonl", "-o", "out.opy", "in.wav"];
        let output = run(&folder, &options);
        let message = String::from_utf8(output.stderr).unwrap();
        assert!(message.contains("in.jsonl: dialogue_level"), "{message}");
    }
}

/// `--cut-at` and `--level`, and a header completed at the end.
#[test]
fn units_and_level_on_the_command_line() {
    let folder = folder("level");
    let samples = tones(2, 1000);
    std::fs::write(folder.join("in.wav"), plain(&samples)).unwrap();
    let done = run(&folder, &["-o", "x.opy", "--cut-at", "300,301", "in.wav"]);
    assert!(done.status.success(), "{done:?}");
    assert!(String::from_utf8_lossy(&done.stdout).contains("level: 1\n"));
    let (header, found) = decode_file(&std::fs::read(folder.join("x.opy")).unwrap()).unwrap();
    assert_eq!(found, samples);
    assert_eq!(header.level, 1);
    assert!(header.largest_unit > 0);

    for (arguments, reason) in [
        (["--cut-at", "1000"], "cut at sample 1000"),
        (["--cut-at", "5,x"], "not a valid number"),
        (["--level", "4"], "1 to 3"),
        (["--level", "one"], "not a valid number"),
    ] {
        let mut all = vec!["-o", "y.opy", "in.wav"];
        all.extend(arguments);
        let done = run(&folder, &all);
        assert!(!done.status.success());
        let said = String::from_utf8_lossy(&done.stderr).into_owned();
        assert!(said.contains(reason), "{said}");
    }
    let none = ["--level", "0", "-o", "z.opy", "in.wav"];
    let done = run(&folder, &none);
    assert!(String::from_utf8_lossy(&done.stdout).contains("level: none claimed"));
}
