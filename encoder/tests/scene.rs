// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright 2026 The OPY format authors

//! From the metadata payloads of a source to the blocks of the file.

#[path = "common/payloads.rs"]
mod payloads;

mod matroska;

use opy_encoder::block::{
    put_block, put_sv, put_unit, put_uv, seal_blocks, Budget, Reader, UnitChecks, AUDIO, CURVES,
    DIGEST, HEAD, MOTION, PROGRAMME, SIGNATURE, SOURCE, UNIT,
};
use opy_encoder::decoder::{decode_file, read_scene, UnitMetadata};
use opy_encoder::description::Description;
use opy_encoder::encoder::{encode, encode_to, Error, Settings};
use opy_encoder::motion::{Event, Flat, Gain, State, Values};
use opy_encoder::object_metadata::{convert, Converted, Described, Input, Payloads, TAG};
use opy_encoder::programme::{
    Element, Grid, Kind, Label, Measure, Measurement, Programme, SourceStream,
};
use opy_encoder::scene::SceneWriter;
use opy_encoder::source::{MemorySource, Source};

use payloads::{assemble, description, object_element, payload, repeated, stream, Bits, Object};

const ONE: i64 = 1 << 30;

fn silence(elements: usize, length: usize) -> MemorySource {
    MemorySource {
        sample_rate: 48_000,
        samples: vec![vec![0; length]; elements],
    }
}

fn settings() -> Settings {
    Settings {
        unit_size: Some(1000),
        block_size: Some(100),
        ..Settings::default()
    }
}

fn file(payloads: &Payloads, source: &mut MemorySource) -> (Vec<u8>, Converted) {
    let converted = convert(payloads, None, source, &settings()).unwrap();
    let mut file = vec![];
    // A caller may know no more of its destination than this.
    let output: &mut (dyn std::io::Write + Send) = &mut file;
    let report = encode(source, Some(&converted.scene), output, &settings()).unwrap();
    // The Matroska track holds the same bytes, metadata included, with the header
    // that is known at the end.
    let mut track = std::io::Cursor::new(vec![]);
    let mut output = opy_encoder::output::Matroska::new(&mut track);
    encode_to(source, Some(&converted.scene), &mut output, &settings()).unwrap();
    let mut completed = file.clone();
    completed[4..4 + report.head.len()].copy_from_slice(&report.head);
    assert!(matroska::stream(track.get_ref()) == completed);
    (file, converted)
}

fn events(units: &[UnitMetadata], element: usize) -> Vec<Event> {
    let records = units.iter().flat_map(|u| &u.motion);
    let records = records.filter(|r| r.element == element);
    records.flat_map(|r| r.events.clone()).collect()
}

/// Codes 31, 31, 0 are the centre of the room.
const CENTRE: Object = Object::At([31, 31, 0], Some(0));

#[test]
fn statements_become_events() {
    let far = Object::At([62, 0, 15], Some(-6));
    let muted = Object::At([62, 0, 15], None);
    let payloads = stream(vec![
        (0, payload(0, &[(0, 0, vec![CENTRE, CENTRE])])),
        (500, payload(8, &[(0, 1536, vec![far, CENTRE])])),
        // The target of the first object again, while its ramp is under way.
        (1500, payload(8, &[(0, 1536, vec![far, CENTRE])])),
        // Two updates in one payload.
        (
            4000,
            payload(
                5,
                &[
                    (1, 100, vec![muted, Object::Inactive]),
                    (10, 50, vec![far, CENTRE]),
                ],
            ),
        ),
    ]);
    let mut source = silence(3, 5500);
    let (file, converted) = file(&payloads, &mut source);
    assert_eq!((converted.unreadable, converted.scene.after_end), (0, 0));
    assert_eq!(decode_file(&file).unwrap().1, source.samples);

    let (programme, units) = read_scene(&file).unwrap().unwrap();
    let grid = Grid {
        position: [31, 31, 15],
        size: 31,
        gain: 1,
        scalar: 32,
    };
    let lfe = Kind::Channel(Label::from_name("LFE").unwrap());
    let elements = [lfe, Kind::Object, Kind::Object].map(Element::from);
    let mut expected = Programme::new(grid, elements.into());
    expected.sources = vec![SourceStream::new("some format".into(), false, 0..3)];
    assert_eq!(programme, expected);
    assert_eq!(units.len(), 6);

    let event = |at, ramp, position, gain| Event {
        at,
        ramp,
        values: Values {
            position,
            gain,
            ..Values::default()
        },
    };
    let far = Some([31, 31, 15]);
    let expected = vec![
        event(508, 1536, far, Some(Gain::Level(-6))),
        event(1508, 1536, far, Some(Gain::Level(-6))),
        event(4037, 100, None, Some(Gain::Silence)),
        event(4325, 50, None, Some(Gain::Level(-6))),
    ];
    assert_eq!(events(&units, 1), expected);

    // Statements that change nothing give no event.
    let mut inactive = event(4037, 100, None, None);
    inactive.values.set(Flat::Active, 0);
    let mut active = event(4325, 50, None, None);
    active.values.set(Flat::Active, 1);
    assert_eq!(events(&units, 2), [inactive, active]);

    // The payloads, byte for byte.
    let data: Vec<(u64, Vec<u8>)> = units
        .iter()
        .flat_map(|u| &u.data)
        .map(|d| (d.at, d.bytes.to_vec()))
        .collect();
    assert!(units.iter().flat_map(|u| &u.data).all(|d| d.tag == TAG));
    assert_eq!(data, payloads.payloads);
}

/// An object is not heard before the source has said where it is; a channel of
/// the bed is.
#[test]
fn objects_are_silent_until_the_first_statement() {
    let muted = |at| {
        let mut event = Event {
            at,
            ramp: 0,
            values: Values::default(),
        };
        event.values.set(Flat::Active, 0);
        event
    };
    let far = Object::At([62, 0, 15], Some(0));
    let late = |sample| stream(vec![(sample, payload(8, &[(0, 1536, vec![far, CENTRE])]))]);
    let events_of = |payloads: &Payloads| {
        let (file, _) = file(payloads, &mut silence(3, 5500));
        let (_, units) = read_scene(&file).unwrap().unwrap();
        [0, 1, 2].map(|element| events(&units, element))
    };

    // Dated 2508: they are silent over two units, then heard with their ramp.
    let [bed, first, second] = events_of(&late(2500));
    assert_eq!(bed, []);
    let mut placed = Event {
        at: 2508,
        ramp: 1536,
        values: Values {
            position: Some([31, 31, 15]),
            ..Values::default()
        },
    };
    placed.values.set(Flat::Active, 1);
    assert_eq!(first, [muted(0), placed]);
    let mut heard = Event {
        at: 2508,
        ramp: 1536,
        values: Values::default(),
    };
    heard.values.set(Flat::Active, 1);
    assert_eq!(second, [muted(0), heard]);

    // Nothing to add to a source that starts with its statement, or that has
    // none before the end.
    let at_once = stream(vec![(0, payload(0, &[(0, 0, vec![CENTRE, CENTRE])]))]);
    assert_eq!(events_of(&at_once), [vec![], vec![], vec![]]);
    assert_eq!(events_of(&late(5495)), [vec![], vec![], vec![]]);

    // A channel that only the description knows is heard throughout.
    let description = br#"{"elements": [{}, {}, {}, {"label": "C"}]}"#;
    let description = Description::read(&description[..]).unwrap();
    let mut source = silence(4, 5500);
    let converted = convert(&late(2500), Some(&description), &source, &settings());
    let mut file = vec![];
    let scene = converted.unwrap().scene;
    encode(&mut source, Some(&scene), &mut file, &settings()).unwrap();
    let (_, units) = read_scene(&file).unwrap().unwrap();
    assert_eq!(events(&units, 2)[0], muted(0));
    assert_eq!(events(&units, 3), []);
}

/// The state written at the start of a unit gives the same values as a decoder
/// that comes from the first one.
#[test]
fn units_start_anywhere() {
    // Statements that cut ramps short, to and from silence, at dates that fall
    // before, on and after the starts of units.
    let mut payloads = vec![];
    let mut at = 0;
    for i in 0..60u32 {
        let state = |k: u32| {
            let gain = [Some(0), None, Some(-9), Some(15), None][((i + k) % 5) as usize];
            Object::At([(i * 7 + k * 5) % 63, (i * 11) % 63, i % 16], gain)
        };
        let ramp = [0, 1, 200, 700, 2047][(i / 2 % 5) as usize];
        payloads.push((at, payload(0, &[(0, ramp, vec![state(0), state(1)])])));
        at += [100, 150, 250, 500, 999, 1][(i % 6) as usize];
    }
    let mut source = silence(3, at as usize + 3000);
    let (file, _) = file(&stream(payloads), &mut source);
    let (programme, units) = read_scene(&file).unwrap().unwrap();
    let grid = &programme.grid;

    let mut ramps = 0;
    let mut running = vec![State::new(grid); 3];
    for (index, unit) in units.iter().enumerate() {
        let start = index as u64 * 1000;
        for (element, running) in running.iter_mut().enumerate() {
            let record = unit.motion.iter().find(|r| r.element == element);
            let mut fresh = record.map_or(State::new(grid), |r| r.state.clone());
            let events = record.map_or(&[][..], |r| &r.events);
            let mut events = events.iter().peekable();
            for t in start..start + 1000 {
                while let Some(event) = events.next_if(|e| e.at == t) {
                    fresh.apply(grid, event);
                    running.apply(grid, event);
                }
                assert_eq!(fresh.position(grid, t), running.position(grid, t));
                assert_eq!(fresh.gain(grid, t), running.gain(grid, t));
                assert_eq!(fresh.size(grid, t), running.size(grid, t));
                let fade = fresh.gain(grid, t).fade;
                ramps += u32::from(fade != 0 && fade != ONE);
            }
        }
    }
    assert!(ramps > 1000, "the case has no fades to speak of");
}

/// The state of a ramp from silence states the level the ramp uses, that of its
/// target (7.2).
#[test]
fn ramp_from_silence_across_units() {
    let object = |gain| vec![Object::At([31, 31, 0], gain)];
    let payloads = stream(vec![
        (0, payload(0, &[(0, 0, object(None))])),
        (900, payload(0, &[(0, 500, object(Some(-6)))])),
    ]);
    let (file, _) = file(&payloads, &mut silence(2, 2000));
    // One record: the object, with a state of 11 bytes and no event.
    let mut expected = vec![1, 1, 13, 11];
    expected.extend([2, 2]); // the gain, ramping
    expected.extend([12, 100]); // -6 dB, 100 samples after the event
    expected.extend([0xF4, 0x03]); // of 500
    put_sv(&mut expected, -6 << 22);
    expected.extend([0, 0]); // from silence; no event
    let mut block = vec![];
    put_block(&mut block, MOTION, &expected);
    block.truncate(block.len() - 2); // the check, which depends on the unit
    let found = file.windows(block.len()).filter(|w| *w == block).count();
    assert_eq!(found, 1);

    // What it gives on the first sample: a fifth of the fade, rounded.
    let (programme, units) = read_scene(&file).unwrap().unwrap();
    let gain = units[1].motion[0].state.gain(&programme.grid, 1000);
    assert_eq!((gain.level, gain.fade), (-6 << 22, (ONE + 2) / 5));
}

/// The law of 7.3, on values worked out by hand.
#[test]
fn values_during_a_ramp() {
    let grid = Grid {
        position: [2, 2, 2],
        size: 4,
        gain: 1,
        scalar: 32,
    };
    let mut state = State::new(&grid);
    let event = |at, ramp, position, gain| Event {
        at,
        ramp,
        values: Values {
            position: Some(position),
            gain: Some(gain),
            ..Values::default()
        },
    };
    state.apply(&grid, &event(10, 4, [2, -2, 1], Gain::Silence));
    assert_eq!(state.position(&grid, 10), [0, 0, 0]);
    assert_eq!(state.position(&grid, 11), [ONE / 4, -ONE / 4, ONE / 8]);
    assert_eq!(state.gain(&grid, 11).fade, ONE * 3 / 4);
    // Cut short half way, towards the start again.
    state.apply(&grid, &event(12, 2, [0, 0, 0], Gain::Level(-128 + 1)));
    assert_eq!(state.position(&grid, 13), [ONE / 4, -ONE / 4, ONE / 8]);
    assert_eq!(state.gain(&grid, 13).fade, ONE * 3 / 4);
    assert_eq!(state.gain(&grid, 13).level, -127 * (ONE / 256) / 2);
    assert_eq!(state.position(&grid, 14), [0, 0, 0]);
    // At rest in silence the level is 0; from there, a level is taken at once.
    state.apply(&grid, &event(20, 0, [0, 0, 0], Gain::Silence));
    assert_eq!(
        (state.gain(&grid, 20).level, state.gain(&grid, 20).fade),
        (0, 0)
    );
    state.apply(&grid, &event(21, 2, [0, 0, 0], Gain::Level(-64)));
    let half = state.gain(&grid, 22);
    assert_eq!((half.level, half.fade), (-ONE / 4, ONE / 2));
}

#[test]
fn what_cannot_be_read_is_kept_as_it_is() {
    let left = Object::At([0, 31, 0], Some(0));
    let good = payload(0, &[(0, 0, vec![left, CENTRE])]);
    let bad = vec![0xC0, 1, 2, 3];
    let twice = repeated(2, 0, &[(0, 0, vec![CENTRE, CENTRE])]);
    let payloads = stream(vec![
        (0, good.clone()),
        (1200, bad.clone()),
        (1300, twice.clone()),
        // In range, with updates that are not.
        (2495, payload(8, &[(0, 0, vec![left, CENTRE])])),
    ]);
    let (file, converted) = file(&payloads, &mut silence(3, 2500));
    assert_eq!(converted.unreadable, 2);
    // The three statements of the last payload come after the last sample.
    assert_eq!(converted.scene.after_end, 3);
    let (_, units) = read_scene(&file).unwrap().unwrap();
    assert_eq!(
        (units[1].data[0].at, units[1].data[0].bytes),
        (1200, &bad[..])
    );
    assert_eq!(units[2].data[0].at, 2495);
}

#[test]
fn metadata_that_is_only_partly_translated() {
    let one = [(0, 0, vec![CENTRE])];
    let described = |dialogue: &[&[bool]]| {
        assemble(
            1,
            &[(1, object_element(0, &one)), (4, description(dialogue))],
        )
    };
    let partly = [
        // Two indications and one update.
        described(&[&[false, false], &[false, true]]),
        // Trims, a description and extended metadata with no object update.
        assemble(
            1,
            &[(2, {
                let mut trim = Bits::default();
                trim.put(0, 1).put(0, 6).put(1, 1).put(1, 2);
                trim
            })],
        ),
        assemble(1, &[(4, description(&[&[false], &[true]]))]),
        assemble(
            1,
            &[(5, {
                let mut extended = Bits::default();
                extended.put(0, 2);
                extended
            })],
        ),
    ];
    // What repeats the indication of the update loses nothing.
    let whole = [
        described(&[&[false], &[true]]),
        described(&[&[false, false], &[true, true]]),
    ];
    let dated = |payloads: &[Vec<u8>]| (0..).step_by(100).zip(payloads.to_vec()).collect();
    let payloads: Vec<Vec<u8>> = whole.iter().chain(&partly).cloned().collect();
    let (file, converted) = file(&stream(dated(&payloads)), &mut silence(2, 2000));
    assert_eq!(converted.unreadable, partly.len() as u64);
    let (_, units) = read_scene(&file).unwrap().unwrap();
    let found = events(&units, 1);
    assert_eq!(found.len(), 1);
    assert_eq!(found[0].values.get(Flat::Content), Some(1));
    let kept: Vec<&[u8]> = units
        .iter()
        .flat_map(|u| &u.data)
        .map(|d| d.bytes)
        .collect();
    assert_eq!(kept, payloads);
}

#[test]
fn what_does_not_fit_is_refused() {
    let one = payload(0, &[(0, 0, vec![CENTRE])]);
    let two = payload(0, &[(0, 0, vec![CENTRE, CENTRE])]);
    let refusal = |payloads: &Payloads, elements| {
        convert(payloads, None, &silence(elements, 2000), &settings()).unwrap_err()
    };
    let mixed = stream(vec![(0, two.clone()), (100, one)]);
    assert!(refusal(&mixed, 3).contains("change at sample 100"));
    let same = stream(vec![(0, two)]);
    assert!(refusal(&same, 4).contains("3 elements and there are 4"));
    let mut slower = same.clone();
    slower.sample_rate = 44_100;
    assert!(refusal(&slower, 3).contains("44100 Hz"));
    assert!(refusal(&stream(vec![]), 3).contains("no readable metadata"));

    // A scene cut for other units.
    let converted = convert(&same, None, &silence(3, 2000), &settings()).unwrap();
    let other = Settings::default();
    let mut source = silence(3, 2000);
    let result = encode(&mut source, Some(&converted.scene), &mut vec![], &other);
    assert!(matches!(result, Err(Error::Refused(_))));
}

#[test]
fn input_file() {
    let header = r#"{"format":"harletty-object-metadata-payloads","version":1,"codec":"some format","sample_rate":48000}"#;
    let read = |text: String| Payloads::read(text.as_bytes(), &mut Budget::new(u64::MAX));
    let payloads = read(format!("{header}\n{{\"sample\":7,\"payload\":\"00fF\"}}\n"));
    assert_eq!(payloads, Ok(stream(vec![(7, vec![0x00, 0xFF])])));
    for (text, reason) in [
        (String::new(), "empty"),
        ("{}\n".into(), "not a file of format"),
        (header.replace(":1,", ":2,"), "version 2"),
        (format!("{header}\nnothing\n"), "line 2"),
        (format!("{header}\n{{\"sample\":7}}\n"), "line 2"),
        (
            format!("{header}\n{{\"sample\":7,\"payload\":\"0\"}}\n"),
            "line 2",
        ),
    ] {
        let error = read(text).unwrap_err();
        assert!(error.contains(reason), "{error}");
    }
}

/// Units that begin where the caller asks hold the same metadata: the same
/// events, on the same samples, and the state of each element at the cut.
#[test]
fn metadata_across_cuts() {
    let far = Object::At([62, 0, 15], Some(-6));
    let one = stream(vec![
        (0, payload(0, &[(0, 0, vec![CENTRE])])),
        (500, payload(8, &[(0, 1536, vec![far])])),
        (2500, payload(8, &[(0, 0, vec![CENTRE])])),
    ]);
    let mut source = silence(2, 4000);
    let (plain, _) = file(&one, &mut source);
    let settings = Settings {
        // In the ramp, on an event, and one sample after it.
        cuts: vec![777, 2508, 2509],
        ..settings()
    };
    let converted = convert(&one, None, &source, &settings).unwrap();
    let mut cut = vec![];
    encode(&mut source, Some(&converted.scene), &mut cut, &settings).unwrap();
    let (_, plain) = read_scene(&plain).unwrap().unwrap();
    let (_, units) = read_scene(&cut).unwrap().unwrap();
    assert_eq!((plain.len(), units.len()), (4, 6));
    for element in 0..2 {
        assert_eq!(events(&units, element), events(&plain, element));
    }
    let data = |units: &[UnitMetadata]| -> Vec<(u64, Vec<u8>)> {
        let all = units.iter().flat_map(|u| &u.data);
        all.map(|d| (d.at, d.bytes.to_vec())).collect()
    };
    assert_eq!(data(&units), data(&plain));
    // Cut for other units than those of the sound.
    let other = encode(
        &mut source,
        Some(&converted.scene),
        &mut vec![],
        &self::settings(),
    );
    assert!(matches!(other, Err(Error::Refused(_))));
}

/// Many events of one element raise the level.
#[test]
fn events_count_for_the_level() {
    let level = |every: u64| {
        let mut writer = SceneWriter::new(two_objects(), 48_000, 48_000, 96_000).unwrap();
        for i in 0..96_000 / every {
            for element in 0..2 {
                let mut values = Values::default();
                values.set(Flat::Active, i % 2);
                writer.state(element, i * every, 0, values).unwrap();
            }
        }
        let scene = writer.finish().unwrap();
        let mut file = vec![];
        let mut source = silence(2, 96_000);
        let settings = Settings {
            unit_size: Some(48_000),
            ..Settings::default()
        };
        let report = encode(&mut source, Some(&scene), &mut file, &settings).unwrap();
        // The reference decoder counts them too.
        let mut reader = opy_decoder::Reader::open(&file).unwrap();
        while reader.next_unit().unwrap().is_some() {}
        report.header.level
    };
    assert_eq!([192, 191, 48, 47].map(level), [1, 3, 3, 0]);
}

/// The size of a unit counts as it is coded, not as it might be: 16 silent
/// elements leave almost all the bytes of level 1 to the source data.
#[test]
fn coded_sizes_count_for_the_level() {
    const MOST: u64 = 3_072_000;
    let coded = |bytes: usize, level| {
        let mut programme = Programme::new(two_objects().grid, vec![Kind::Object.into(); 16]);
        programme.sources = vec![SourceStream::new("x".into(), false, 0..16)];
        let mut writer = SceneWriter::new(programme, 48_000, 48_000, 96_000).unwrap();
        writer.data(0, "t", 50_000, &vec![7; bytes]).unwrap();
        let scene = writer.finish().unwrap();
        let settings = Settings {
            level,
            unit_size: Some(48_000),
            ..Settings::default()
        };
        let mut file = vec![];
        let report = encode(&mut silence(16, 96_000), Some(&scene), &mut file, &settings)?;
        let mut reader = opy_decoder::Reader::open(&file).unwrap();
        while reader.next_unit().unwrap().is_some() {}
        Ok::<_, Error>((report.header.level, report.header.largest_unit))
    };
    let (level, size) = coded(3_000_000, None).unwrap();
    assert_eq!(level, 1);
    let most = 3_000_000 + (MOST - size) as usize;
    assert_eq!(coded(most, None).unwrap(), (1, MOST));
    assert_eq!(coded(most, Some(1)).unwrap(), (1, MOST));
    assert_eq!(coded(most + 1, None).unwrap(), (2, MOST + 1));
    let Err(Error::Refused(reason)) = coded(most + 1, Some(1)) else {
        panic!("a unit too large for level 1");
    };
    assert!(reason.contains("3072001 bytes in a unit"), "{reason}");
}

fn two_objects() -> Programme {
    let grid = Grid {
        position: [31, 31, 15],
        size: 31,
        gain: 1,
        scalar: 32,
    };
    let mut programme = Programme::new(grid, vec![Kind::Object.into(); 2]);
    programme.sources = vec![SourceStream::new("x".into(), false, 0..2)];
    programme
}

/// Without metadata nothing changes in the file, and a decoder of samples
/// passes over the metadata.
#[test]
fn files_without_metadata() {
    let mut source = silence(2, 1500);
    let mut file = vec![];
    encode(&mut source, None, &mut file, &settings()).unwrap();
    assert!(read_scene(&file).unwrap().is_none());
    assert_eq!(source.total(), 1500);
    let (_, head) = Reader::new(&file[4..]).block().unwrap().unwrap();
    let checks = UnitChecks::of(head).unwrap();
    put_unit(&mut file, &[], checks);
    assert!(read_scene(&file).is_err());
}

/// A source that states its size and has no sample to give.
struct Stated {
    sample_rate: u32,
    total: u64,
}

impl Source for Stated {
    fn elements(&self) -> usize {
        2
    }

    fn sample_rate(&self) -> u32 {
        self.sample_rate
    }

    fn total(&self) -> u64 {
        self.total
    }

    fn read(&mut self, _: u64, _: usize) -> std::io::Result<Vec<Vec<i32>>> {
        panic!("nothing is read before the refusal")
    }
}

#[test]
fn sizes_are_checked_before_the_scene_is_built() {
    let one = payload(0, &[(0, 0, vec![CENTRE])]);
    let refusal = |sample_rate, total, unit_size| {
        let mut payloads = stream(vec![(0, one.clone())]);
        payloads.sample_rate = sample_rate;
        let settings = Settings {
            unit_size,
            ..Settings::default()
        };
        convert(&payloads, None, &Stated { sample_rate, total }, &settings).unwrap_err()
    };
    assert!(refusal(1, 1 << 40, None).contains("1 Hz"));
    assert!(refusal(48_000, 1 << 40, Some(0)).contains("unit of 0"));
    assert!(refusal(48_000, 1 << 41, None).contains("2^40"));
    for total in [(1 << 20) + 1, 1 << 32, 1 << 40] {
        assert!(refusal(48_000, total, Some(1)).contains("units"), "{total}");
    }
}

#[test]
fn payloads_dated_past_the_end() {
    let one = payload(1, &[(0, 0, vec![CENTRE])]);
    for at in [1500, 1501, u64::MAX] {
        let payloads = stream(vec![(0, one.clone()), (at, one.clone())]);
        let refusal = convert(&payloads, None, &silence(2, 1500), &settings()).unwrap_err();
        let dated = format!("sample {at} and there are 1500");
        assert!(refusal.contains(&dated), "{refusal}");
        // An unreadable payload has a date to keep too.
        let payloads = stream(vec![(0, one.clone()), (at, vec![0xC0])]);
        assert!(convert(&payloads, None, &silence(2, 1500), &settings()).is_err());
    }
}

/// The assignment of a payload that gives no event counts too.
/// SOURCE blocks follow the units: an order that they cannot keep is refused,
/// any other is the one of the input.
#[test]
fn the_order_of_the_payloads() {
    let at = |x, offset| payload(offset, &[(0, 0, vec![Object::At([x, 31, 0], None)])]);
    let settings = Settings {
        unit_size: Some(1000),
        ..settings()
    };
    let converted = |dates: [u64; 2]| {
        let given = stream(vec![(dates[0], at(0, 2)), (dates[1], at(62, 4))]);
        convert(&given, None, &silence(2, 3000), &settings)
    };
    let refused = converted([1001, 999]).unwrap_err();
    assert!(
        refused.contains("999") && refused.contains("1001"),
        "{refused}"
    );
    // Within one unit, and into a later one.
    for dates in [[1003, 1001], [999, 1001]] {
        let scene = converted(dates).unwrap().scene;
        let mut bytes = vec![];
        encode(&mut silence(2, 3000), Some(&scene), &mut bytes, &settings).unwrap();
        let (_, units) = read_scene(&bytes).unwrap().unwrap();
        let found: Vec<u64> = units.iter().flat_map(|u| &u.data).map(|s| s.at).collect();
        assert_eq!(found, dates);
    }
}

#[test]
fn assignments_of_payloads_without_events() {
    let two = payload(0, &[(0, 0, vec![CENTRE])]);
    let three = repeated(2, 0, &[(0, 0, vec![CENTRE, CENTRE])]);
    let payloads = stream(vec![(0, two), (100, three.clone())]);
    let refusal = convert(&payloads, None, &silence(2, 2000), &settings()).unwrap_err();
    assert!(refusal.contains("change at sample 100"), "{refusal}");
    // Alone, it gives nothing to translate.
    let payloads = stream(vec![(0, three)]);
    let refusal = convert(&payloads, None, &silence(3, 2000), &settings()).unwrap_err();
    assert!(refusal.contains("no readable metadata"), "{refusal}");
}

#[test]
fn a_scene_for_another_sample_rate() {
    let one = stream(vec![(0, payload(0, &[(0, 0, vec![CENTRE])]))]);
    let converted = convert(&one, None, &silence(2, 2000), &settings()).unwrap();
    let mut source = silence(2, 2000);
    source.sample_rate = 24_000;
    let result = encode(
        &mut source,
        Some(&converted.scene),
        &mut vec![],
        &settings(),
    );
    assert!(matches!(result, Err(Error::Refused(_))));
}

/// The blocks of a file, whole.
fn blocks(data: &[u8]) -> Vec<(u64, Vec<u8>)> {
    blocks_of(Reader::new(data))
}

fn blocks_of(mut reader: Reader) -> Vec<(u64, Vec<u8>)> {
    let mut found = vec![];
    while let Some((kind, payload)) = reader.block().unwrap() {
        found.push((kind, payload.to_vec()));
    }
    found
}

fn joined(blocks: &[(u64, Vec<u8>)]) -> Vec<u8> {
    let mut file = SIGNATURE.to_vec();
    let mut checks = None;
    for (kind, payload) in blocks {
        if *kind == UNIT {
            put_unit(&mut file, payload, checks.unwrap());
            continue;
        }
        put_block(&mut file, *kind, payload);
        if *kind == HEAD {
            checks = UnitChecks::of(payload).ok();
        }
    }
    file
}

#[test]
fn the_structure_is_checked_without_the_audio() {
    let left = Object::At([0, 31, 0], Some(0));
    let one = stream(vec![(0, payload(0, &[(0, 500, vec![left])]))]);
    let (file, _) = file(&one, &mut silence(2, 2000));
    let whole = blocks(&file[4..]);
    let kinds: Vec<u64> = whole.iter().map(|b| b.0).collect();
    assert_eq!(kinds, [HEAD, PROGRAMME, UNIT, UNIT]);
    assert_eq!(joined(&whole), file);
    let refused = |file: &[u8], what: &str| {
        assert!(read_scene(file).is_err(), "{what}");
        assert!(decode_file(file).is_err(), "{what}");
    };

    let mut unsigned = file.clone();
    unsigned[0] = b'X';
    refused(&unsigned, "signature");
    refused(&joined(&whole[..3]), "a unit less");
    let swapped = [0, 1, 3, 2].map(|i| whole[i].clone());
    refused(&joined(&swapped), "units out of order");
    let again = [0, 1, 2, 2].map(|i| whole[i].clone());
    refused(&joined(&again), "a unit twice");
    let more = [0, 1, 2, 3, 3].map(|i| whole[i].clone());
    refused(&joined(&more), "a unit too many");
    let late = [0, 2, 1, 3].map(|i| whole[i].clone());
    refused(&joined(&late), "a late programme");

    // The first unit: four integers and their check, then its blocks.
    let unit = &whole[2].1;
    let mut reader = Reader::new(unit);
    let numbers: Vec<u64> = (0..4).map(|_| reader.uv().unwrap()).collect();
    reader.fields_check().unwrap();
    let checks = UnitChecks::of(&whole[0].1).unwrap();
    let inner = blocks_of(reader);
    let kinds: Vec<u64> = inner.iter().map(|b| b.0).collect();
    assert_eq!(kinds, [AUDIO, AUDIO, MOTION, SOURCE, DIGEST]);
    let with = |numbers: &[u64], inner: &[&(u64, Vec<u8>)]| {
        let mut payload = vec![];
        numbers.iter().for_each(|&n| put_uv(&mut payload, n));
        let check = checks.of_fields(&payload);
        payload.extend(check.to_le_bytes());
        let fields = payload.len();
        for (kind, block) in inner {
            put_block(&mut payload, *kind, block);
        }
        seal_blocks(&mut payload[fields..], check);
        let mut changed = whole.clone();
        changed[2].1 = payload;
        joined(&changed)
    };
    let [a, b, motion, source, digest] = [0, 1, 2, 3, 4].map(|i| &inner[i]);
    assert_eq!(with(&numbers, &[a, b, motion, source, digest]), file);
    for (i, wrong) in [(0, 1), (1, 1), (2, 999), (3, 160)] {
        let mut changed = numbers.clone();
        changed[i] = wrong;
        refused(&with(&changed, &[a, b, motion, source]), "unit header");
    }
    let programme = &whole[1];
    let curves = (CURVES, vec![0]);
    for (what, inner) in [
        ("no audio", vec![motion, source]),
        ("audio missing", vec![a, motion]),
        ("audio twice", vec![a, b, a]),
        ("early motion", vec![a, motion, b]),
        ("early source", vec![source, a, b]),
        ("motion twice", vec![a, b, motion, motion]),
        ("early curves", vec![a, b, &curves, motion]),
        ("early digest", vec![a, digest, b]),
        ("digest twice", vec![a, b, digest, digest]),
        ("misplaced programme", vec![a, b, programme]),
    ] {
        refused(&with(&numbers, &inner), what);
    }
    // A SOURCE of the file, before the programme: right, of a source that the
    // programme does not have, and with a delay that is not 0.
    let mut given = whole.clone();
    given.insert(1, (SOURCE, vec![]));
    for (payload, right) in [([0, 0, 0], true), ([1, 0, 0], false), ([0, 0, 1], false)] {
        given[1].1 = payload.into();
        assert_eq!(read_scene(&joined(&given)).is_ok(), right, "{payload:?}");
    }
}

/// A description completes what the metadata says, and may add channels.
#[test]
fn metadata_with_a_description() {
    let one = stream(vec![(0, payload(0, &[(0, 0, vec![CENTRE])]))]);
    let described = |description: &str, elements| {
        let description = Description::read(description.as_bytes()).unwrap();
        convert(
            &one,
            Some(&description),
            &silence(elements, 2000),
            &settings(),
        )
        .map(|c| c.scene.programme().clone())
    };
    let plain = described("{}", 2).unwrap();
    let names = r#"{"elements": [{"name": "Low"}, {}, {"name": "Commentary", "label": "C"}]}"#;
    let mut expected = plain.clone();
    expected.elements[0].name = "Low".into();
    expected.elements.push(Element {
        kind: Kind::Channel(Label::from_name("C").unwrap()),
        name: "Commentary".into(),
    });
    let mut other = SourceStream::new("WAV".into(), false, 2..3);
    expected.sources.push(other.clone());
    assert_eq!(described(names, 3), Ok(expected.clone()));
    let source = r#"{"source": {"format": "x", "lossy": true}, "#;
    (other.format, other.lossy) = ("x".into(), true);
    expected.sources[1] = other;
    assert_eq!(described(&names.replacen('{', source, 1), 3), Ok(expected));

    for (description, elements, reason) in [
        ("{}", 1, "describes 2 elements"),
        ("{}", 3, "element 2 needs a label"),
        (
            r#"{"elements": [{}, {}, {}]}"#,
            3,
            "element 2: needs a label",
        ),
        (
            r#"{"elements": [{"label": "LFE"}, {}]}"#,
            2,
            "takes no label",
        ),
        (
            r#"{"source": {"format": "x", "lossy": false}}"#,
            2,
            "of every element already",
        ),
    ] {
        let refusal = described(description, elements).unwrap_err();
        assert!(refusal.contains(reason), "{refusal}");
    }
}

/// Channels after those of the metadata, whose file says what they are.
struct Labelled(MemorySource, Vec<Option<Label>>);

impl Source for Labelled {
    fn elements(&self) -> usize {
        self.0.elements()
    }
    fn sample_rate(&self) -> u32 {
        self.0.sample_rate()
    }
    fn total(&self) -> u64 {
        self.0.total()
    }
    fn labels(&self) -> Vec<Option<Label>> {
        self.1.clone()
    }
    fn read(&mut self, start: u64, count: usize) -> std::io::Result<Vec<Vec<i32>>> {
        self.0.read(start, count)
    }
}

#[test]
fn metadata_and_labels_of_the_input() {
    let one = stream(vec![(0, payload(0, &[(0, 0, vec![CENTRE])]))]);
    let [left, right, centre] = ["L", "R", "C"].map(Label::from_name);
    // The metadata describes the first two, whatever their file says.
    let source = Labelled(silence(4, 2000), vec![left, right, left, right]);
    let kinds = |description: &str| {
        let description = Description::read(description.as_bytes()).unwrap();
        let converted = convert(&one, Some(&description), &source, &settings()).unwrap();
        let elements = &converted.scene.programme().elements;
        elements.iter().map(|e| e.kind).collect::<Vec<_>>()
    };
    let lfe = Kind::Channel(Label::from_name("LFE").unwrap());
    let channel = |label: Option<Label>| Kind::Channel(label.unwrap());
    let expected = [lfe, Kind::Object, channel(left), channel(right)];
    assert_eq!(kinds("{}"), expected);
    // What the user says goes first.
    let given = r#"{"elements": [{}, {}, {"label": "C"}, {}]}"#;
    let expected = [lfe, Kind::Object, channel(centre), channel(right)];
    assert_eq!(kinds(given), expected);
}

#[test]
fn elements_to_compare_exist() {
    let left = Object::At([0, 31, 0], Some(0));
    let payloads = stream(vec![(0, payload(0, &[(0, 0, vec![left])]))]);
    let input = Input {
        payloads: &payloads,
        channels: None,
    };
    let source = silence(2, 100);
    let described = Described::new(&[input], None, &source, &settings()).unwrap();
    let mut pairs = vec![(0, 1)];
    described.keep_same_motion(&mut pairs).unwrap();
    assert_eq!(pairs, []);
    for pair in [(1, 2), (2, 0), (usize::MAX, 1)] {
        let refused = described.keep_same_motion(&mut vec![pair]).unwrap_err();
        assert!(refused.contains("the programme has 2"), "{refused}");
    }
}

/// A caller of the library gets the level that the metadata states. Another one takes
/// its place, and two cannot be written.
#[test]
fn the_level_stated_by_the_source() {
    let here = Object::At([0, 31, 0], Some(0));
    let mut payloads = stream(vec![(0, payload(0, &[(0, 0, vec![here])]))]);
    payloads.dialogue_level = Some(-2700);
    let source = silence(2, 2000);
    let mut programme = convert(&payloads, None, &source, &settings())
        .unwrap()
        .scene
        .programme()
        .clone();
    let stated = |value| Measurement {
        kind: Measure::Stated,
        value,
    };
    assert_eq!(programme.presentations[0].elements, [0, 1]);
    assert_eq!(programme.presentations[0].measurements, [stated(-2700)]);
    assert!(programme.state_source_levels(&[Some(-2400)]));
    assert_eq!(programme.presentations[0].measurements, [stated(-2400)]);
    programme.write().unwrap();
    programme.presentations[0].measurements.push(stated(-2700));
    let refusal = programme.write().unwrap_err();
    assert!(refusal.contains("2 levels stated"), "{refusal}");
    assert!(!programme.state_source_levels(&[None]));
    assert_eq!(programme.presentations[0].measurements, []);
}
