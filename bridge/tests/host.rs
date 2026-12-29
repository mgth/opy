// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright 2026 The OPY format authors

//! The end of a file in the real hosts, `orender` and `liborender`: they render what the
//! bridge was still holding. Needs both, from the revision of Omniphony in Cargo.toml or
//! a later one, and the plugin in its release build:
//!
//! ```sh
//! cargo build --release
//! ORENDER=/path/to/orender LIBORENDER=/path/to/liborender.so \
//!     cargo test --test host -- --ignored
//! ```

mod common;

use common::format::writer::{put_sv, sized};
use common::format::*;
use libloading::Library;
use std::ffi::{c_char, c_int, c_void, CString};
use std::mem::ManuallyDrop;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::ptr::null;
use std::sync::Once;

/// Panning needs three speakers or more.
const LAYOUT: &str = "\
speakers:
  - {name: FL, azimuth: -30, elevation: 0, distance: 1}
  - {name: FR, azimuth: 30, elevation: 0, distance: 1}
  - {name: BL, azimuth: -110, elevation: 0, distance: 1}
  - {name: BR, azimuth: 110, elevation: 0, distance: 1}
";
const SPEAKERS: u32 = 4;

fn from_environment(name: &str) -> PathBuf {
    std::env::var_os(name).unwrap_or_else(|| panic!("{name} is not set")).into()
}

fn plugin() -> PathBuf {
    let (prefix, suffix) = (std::env::consts::DLL_PREFIX, std::env::consts::DLL_SUFFIX);
    let plugin = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join(format!("target/release/{prefix}opy_bridge{suffix}"));
    assert!(plugin.is_file(), "no plugin: cargo build --release");
    plugin
}

/// A folder with a layout, and a configuration that keeps the run off that of the user.
fn folder(name: &str) -> PathBuf {
    let work = Path::new(env!("CARGO_TARGET_TMPDIR")).join(name);
    let _ = std::fs::remove_dir_all(&work);
    std::fs::create_dir_all(&work).unwrap();
    std::fs::write(work.join("layout.yaml"), LAYOUT).unwrap();
    std::fs::write(work.join("config.yaml"), "render:\n  osc: false\n").unwrap();
    work
}

/// How many samples `orender` renders of a stream.
fn by_the_program(name: &str, stream: &[u8]) -> u64 {
    let work = folder(&format!("program_{name}"));
    let (input, output) = (work.join("in.opy"), work.join("out.f32"));
    std::fs::write(&input, stream).unwrap();
    let status = Command::new(from_environment("ORENDER"))
        .arg("render")
        .arg(&input)
        .arg("--bridge-path")
        .arg(plugin())
        .args(["--enable-vbap", "--speaker-layout"])
        .arg(work.join("layout.yaml"))
        .args(["--output-backend", "file", "--output-file-format", "raw_f32", "--output-file"])
        .arg(&output)
        .args(["--no-osc", "--loglevel", "warn"])
        .env("OMNIPHONY_CONFIG_DIR", &work)
        // It lists the sound devices even to write a file: it finds no server.
        .env("PIPEWIRE_REMOTE", "none-for-this-test")
        .stdin(Stdio::null())
        .status()
        .unwrap();
    assert!(status.success(), "{status}");
    let size = std::fs::metadata(&output).unwrap().len();
    std::fs::remove_dir_all(&work).unwrap();
    size / (4 * u64::from(SPEAKERS))
}

/// `OrenderConfig` of `orender.h`, frozen at version 0 of that interface.
#[repr(C)]
struct Configuration {
    sample_rate: u32,
    config_yaml_path: *const c_char,
    speaker_layout_path: *const c_char,
    bridge_path: *const c_char,
    codec: *const c_char,
    osc_enabled: c_int,
    osc_port_in: u16,
    osc_port_out: u16,
    osc_bind: *const c_char,
    osc_host: *const c_char,
}

type Session = *mut c_void;
type Create = unsafe extern "C" fn(*const Configuration) -> Session;
type Destroy = unsafe extern "C" fn(Session);
type SetOption = unsafe extern "C" fn(Session, *const c_char, *const c_char) -> c_int;
type Process = unsafe extern "C" fn(
    Session,
    *const u8,
    usize,
    i64,
    *mut f32,
    usize,
    *mut usize,
    *mut u32,
    *mut i64,
) -> c_int;
type Drain =
    unsafe extern "C" fn(Session, *mut f32, usize, *mut usize, *mut u32, *mut i64) -> c_int;

/// Calls again with more room as long as there is too little, and gives the samples.
fn with_room(
    room: &mut Vec<f32>,
    call: impl Fn(*mut f32, usize, *mut usize, *mut u32, *mut i64) -> c_int,
) -> u64 {
    loop {
        let (mut frames, mut channels, mut time) = (0, 0, 0);
        match call(room.as_mut_ptr(), room.len(), &mut frames, &mut channels, &mut time) {
            0 => {
                assert!(frames == 0 || channels == SPEAKERS, "{channels} channels");
                return frames as u64;
            }
            error if error < 0 => panic!("error {error}"),
            _ => room.resize(2 * room.len(), 0.0),
        }
    }
}

/// How many samples `liborender` renders of a stream: before its end is said, then in all.
fn by_the_library(name: &str, stream: &[u8], thread: bool) -> (u64, u64) {
    let work = folder(&format!("library_{name}_{thread}"));
    let text = |path: &Path| CString::new(path.to_str().unwrap()).unwrap();
    let (config, layout) = (text(&work.join("config.yaml")), text(&work.join("layout.yaml")));
    let bridge = text(&plugin());
    // SAFETY: the types above are those of `orender.h`; the pointers live through the calls.
    let counts = unsafe {
        // Never unloaded: some of its threads end on their own, after the session.
        let library = ManuallyDrop::new(Library::new(from_environment("LIBORENDER")).unwrap());
        let create = library.get::<Create>(b"orender_create\0").unwrap();
        let destroy = library.get::<Destroy>(b"orender_destroy\0").unwrap();
        let set_option = library.get::<SetOption>(b"orender_set_option\0").unwrap();
        let process = library.get::<Process>(b"orender_process\0").unwrap();
        let drain = library.get::<Drain>(b"orender_drain\0").unwrap();
        let session = create(&Configuration {
            sample_rate: 48_000,
            config_yaml_path: config.as_ptr(),
            speaker_layout_path: layout.as_ptr(),
            bridge_path: bridge.as_ptr(),
            codec: null(),
            osc_enabled: 0,
            osc_port_in: 0,
            osc_port_out: 0,
            osc_bind: null(),
            osc_host: null(),
        });
        assert!(!session.is_null());
        let value = if thread { c"on" } else { c"off" };
        assert_eq!(set_option(session, c"decode_thread".as_ptr(), value.as_ptr()), 0);
        let mut room = vec![0.0; 1 << 16];
        let mut push = |packet: &[u8]| {
            with_room(&mut room, |out, size, frames, channels, time| {
                let (data, length) = (packet.as_ptr(), packet.len());
                process(session, data, length, 0, out, size, frames, channels, time)
            })
        };
        let mut room = vec![0.0; 1 << 16];
        let mut drained = || {
            let mut sum = 0;
            loop {
                let count = with_room(&mut room, |out, size, frames, channels, time| {
                    drain(session, out, size, frames, channels, time)
                });
                if count == 0 {
                    return sum;
                }
                sum += count;
            }
        };
        let before: u64 = stream.chunks(1 << 16).map(&mut push).sum::<u64>() + drained();
        // The end, as ABI.md of Omniphony says it.
        let mut all = before;
        loop {
            let count = push(&[]) + drained();
            if count == 0 {
                break;
            }
            all += count;
        }
        destroy(session);
        (before, all)
    };
    std::fs::remove_dir_all(&work).unwrap();
    counts
}

/// Both hosts render `total` samples, which they could not without the end.
fn check(name: &str, stream: &[u8], total: u64) {
    // These streams claim no level. Once, before any host runs and reads it.
    static LEVEL: Once = Once::new();
    LEVEL.call_once(|| std::env::set_var("OPY_WITHOUT_LEVEL", "try"));
    for thread in [false, true] {
        let (before, all) = by_the_library(name, stream, thread);
        assert_eq!(all, total, "library, decode thread {thread}");
        assert!(before < total, "nothing was waiting: this says nothing on the end");
    }
    // Without a decode thread: it has no option for one.
    assert_eq!(by_the_program(name, stream), total, "program");
}

const COUNT: u64 = 960_000;

fn silences(units: u64) -> Vec<u8> {
    let silence: Vec<_> = (0..12).map(|element| audio(element, &[])).collect();
    let units: Vec<_> =
        (0..units).map(|index| unit(index, index * COUNT, COUNT, 0, &silence)).collect();
    file(&head_payload(0, COUNT, 64, units.len() as u64 * COUNT, 12), &units)
}

/// The last silences do not fit what one packet gives.
#[test]
#[ignore = "needs ORENDER and LIBORENDER"]
fn long_silences_are_rendered_to_the_end() {
    check("silences", &silences(4), 4 * COUNT);
}

/// Two short programmes in one packet, which gives one only: a channel with
/// a place, then one that nothing describes.
#[test]
#[ignore = "needs ORENDER and LIBORENDER"]
fn the_second_of_two_programmes_is_rendered() {
    // On the left, 30 degrees from the front.
    let mut left = vec![0, 0, 0, 0, 1];
    put_sv(&mut left, -3000);
    put_sv(&mut left, 1000);
    // One grid, this element, and no group, presentation or source.
    let grid = sized(&uvs(&[0, 1, 1, 1, 1, 1, 1]));
    let programme = block(2, &[vec![0, 0, 0, 0, 1], grid, sized(&left), vec![0; 3]].concat());
    let silence = unit(0, 0, 9600, 0, &[audio(0, &[])]);
    let head = head_payload(0, 9600, 64, 9600, 1);
    let first = file(&head, &[programme, silence.clone()]);
    let second = file(&head, &[silence]);
    check("two", &[first, second].concat(), 2 * 9600);
}

/// A block whose length is wrong hides what follows until the end of the file.
#[test]
#[ignore = "needs ORENDER and LIBORENDER"]
fn what_a_wrong_length_hides_is_rendered() {
    let silence = [audio(0, &[])];
    let units: Vec<_> = (0..3).map(|index| unit(index, index * 4800, 4800, 0, &silence)).collect();
    let good = file(&head_payload(0, 4800, 64, 14_400, 1), &units);
    // After a unit: before the first one, it might be the PROGRAMME.
    let start = good.len() - units[1..].concat().len();
    let wrong = [&uvs(&[8, 3_000_000])[..], &[0; 1000]].concat();
    let stream = [&good[..start], &wrong, &good[start..], &good].concat();
    check("wrong_length", &stream, 2 * 14_400);
}
