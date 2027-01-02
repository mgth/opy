// SPDX-License-Identifier: Apache-2.0
// Copyright 2026 The OPY format authors

//! The conformance vectors, `vectors/v1/accepted` and `vectors/v1/refused`:
//! see `vectors/v1/README.md`.

mod common;

use common::dump::{points_of, sequences, Output, Recovered};
use common::*;
use opy_decoder::{
    BlockType, Decoder, Error, GainScale, Gains, Limits, Piece, Programme, Reader, Recovery,
    Source, Track, Unit, Values,
};
use std::path::{Path, PathBuf};

fn directory() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../vectors/v1")
}

/// Name, file and expected text of the streams of `part`.
fn streams(part: &str) -> Vec<(String, Vec<u8>, String)> {
    let mut out = Vec::new();
    for entry in std::fs::read_dir(directory().join(part)).unwrap() {
        let path = entry.unwrap().path();
        if path.extension().is_some_and(|extension| extension == "opy") {
            let name = path.file_stem().unwrap().to_str().unwrap().to_string();
            let text = std::fs::read_to_string(path.with_extension("txt")).unwrap();
            out.push((name, std::fs::read(path).unwrap(), text));
        }
    }
    assert!(out.len() > 15);
    out
}

/// The refused streams that a player goes on after, as listed in the same place.
const PLAYED_ON: [&str; 9] = [
    "cut-check",
    "damaged-unit",
    "damaged-skipped-block",
    "damaged-programme",
    "no-unit",
    "unit-of-another-stream",
    "check-without-head",
    "file-ends-early",
    "last-unit-short",
];

/// The streams that a decoder without prediction between elements refuses for
/// that reason, as listed in `vectors/v1/README.md`; the last is refused by all.
const CROSS_PREDICTION: [&str; 23] = [
    "references",
    "references-pauses",
    "reference-sizes",
    "random-data-references",
    "reference-damaged",
    "reference-gone",
    "references-damaged",
    "reference-damaged-later",
    "reference-invalid",
    "reference-invalid-last",
    "reference-contradicted",
    "references-beyond-the-level",
    "level-1-references",
    "level-2-references",
    "level-3-references",
    "level-1-group",
    "level-2-group",
    "level-3-group",
    "presentation-level-alone",
    "presentation-needed-elements",
    "presentation-group",
    "presentation-references",
    "head-tools-only",
];

/// Whether this build leaves out a tool that the stream uses.
fn left_out(name: &str) -> bool {
    !cfg!(feature = "cross-prediction") && CROSS_PREDICTION.contains(&name)
}

/// The values of every element at every sample of a unit.
fn play<'a>(unit: &Unit<'a>, reader: &Reader, programme: &Programme, curved: bool) -> Tracks {
    let motion = unit.motion(Some(programme)).unwrap().unwrap();
    let curves = unit.curves(reader.head()).unwrap();
    let track = |element| match curved {
        true => motion.track_with_curves(element, &curves).unwrap(),
        false => motion.track(element).unwrap(),
    };
    let elements = 0..reader.head().elements();
    elements
        .map(|e| (0..unit.count).scan(track(e), |track, t| Some(track.at(t))).collect())
        .collect()
}

/// The gain of a sequence (section 9a), at every sample.
#[derive(Default)]
struct Heard {
    /// First sample of the ramp, its length, the gains from which and to which it goes.
    way: (usize, u32, f64, f64),
    values: Vec<f64>,
}

impl Heard {
    fn play(&mut self, count: usize) {
        for _ in 0..count {
            let (begin, ramp, from, to) = self.way;
            let (done, ramp) = ((self.values.len() + 1 - begin) as f64, f64::from(ramp));
            self.values.push(if done < ramp { from + (to - from) * done / ramp } else { to });
        }
    }

    /// Follows a unit, which says all that there is to know.
    fn unit(&mut self, gains: Option<Gains>, count: usize) {
        let start = self.values.len();
        let Some(gains) = gains else {
            self.way = (start, 0, 1.0, 1.0);
            return self.play(count);
        };
        let factor = |code: i64| match gains.scale {
            GainScale::Octaves(per) => (code as f64 / f64::from(per)).exp2(),
            GainScale::Decibels(per) => 10f64.powf(code as f64 / f64::from(per) / 20.0),
            GainScale::Factors(per) => code as f64 / f64::from(per),
        };
        let to = factor(gains.code);
        let [ramp, elapsed, from] = gains.ramping.unwrap_or_default();
        let from = from as f64 / f64::from(1 << 24);
        // The ramp may have begun before the file.
        let share = (to - from) / ramp.max(1) as f64;
        self.way = (start, (ramp - elapsed) as u32, from + share * elapsed as f64, to);
        for event in gains.events() {
            self.play(start + event.time - self.values.len());
            // That of the sample before, if need be from the unit before.
            let (begin, ramp, from, to) = self.way;
            let before = (self.values.len() - begin) as f64 / f64::from(ramp.max(1));
            let now = if before < 1.0 && ramp > 0 { from + (to - from) * before } else { to };
            self.way = (self.values.len(), event.ramp, now, factor(event.code));
        }
        self.play(start + count - self.values.len());
    }
}

/// By element, then by sample.
type Tracks = Vec<Vec<Values>>;

fn extend<T>(all: &mut [Vec<T>], part: Vec<Vec<T>>) {
    all.iter_mut().zip(part).for_each(|(all, part)| all.extend(part));
}

/// All that a decoder finds in a file, each unit read alone by a new decoder.
fn output(file: &[u8]) -> Output<'_> {
    let mut reader = Reader::open(file).unwrap();
    let mut count = 0;
    while reader.next_unit().unwrap().is_some() {
        count += 1;
    }
    let elements = reader.head().elements();
    let programme = reader.programme().unwrap();
    let mut out = Output {
        samples: vec![Vec::new(); elements],
        sources: reader.sources(programme.as_ref()).map(|source| (None, source.unwrap())).collect(),
        ..Output::default()
    };
    let (mut base, mut curves) = (vec![Vec::new(); elements], vec![Vec::new(); elements]);
    let mut curved = false;
    let numbers = programme.as_ref().map(sequences).unwrap_or_default();
    let mut heard: Vec<_> = numbers.iter().map(|&n| (n, Heard::default())).collect();
    for index in 0..count {
        reader.seek(index).unwrap();
        let unit = reader.next_unit().unwrap().unwrap();
        let mut decoder = Decoder::new(reader.head(), &any_level()).unwrap();
        let decoded = decoder.decode(&unit).unwrap();
        assert_eq!((unit.index, unit.start), (index, out.samples[0].len() as u64));
        out.units.push(unit.count);
        extend(
            &mut out.samples,
            (0..elements).map(|e| decoded.samples(e).unwrap().into()).collect(),
        );
        out.sources
            .extend(unit.sources(programme.as_ref()).map(|source| (Some(index), source.unwrap())));
        for (sequence, heard) in &mut heard {
            let gains = unit.gains(*sequence).unwrap();
            out.gains.extend(gains.clone().map(|gains| (index, *sequence, gains.into())));
            heard.unit(gains, unit.count);
        }
        let Some(programme) = &programme else { continue };
        let motion = unit.motion(Some(programme)).unwrap().unwrap();
        for element in 0..elements {
            let events = motion.events(element).into_iter().flatten();
            out.events.extend(events.map(|event| (index, element, event)));
        }
        curved |= any_curves(&unit);
        extend(&mut base, play(&unit, &reader, programme, false));
        extend(&mut curves, play(&unit, &reader, programme, true));
    }
    if programme.is_some() {
        out.base = base;
        out.curves = curved.then_some(curves);
    }
    out.programme = programme;
    out.heard = heard.into_iter().map(|(n, heard)| (n, heard.values)).collect();
    out
}

fn any_curves(unit: &Unit) -> bool {
    let mut blocks = unit.blocks();
    while let Some(block) = blocks.next_block().unwrap() {
        if block.kind == BlockType::Curves {
            return true;
        }
    }
    false
}

#[test]
fn accepted_streams_give_what_is_expected() {
    for (name, file, text) in streams("accepted") {
        if left_out(&name) {
            let error = Reader::open(&file).err();
            assert_eq!(error, Some(Error::CrossPredictionLeftOut), "{name}");
            continue;
        }
        let (_, expected) = text.split_once('\n').unwrap(); // after the comment
        let found = output(&file).text(&points_of(expected));
        for (found, expected) in found.lines().zip(expected.lines()) {
            assert_eq!(found, expected, "{name}");
        }
        assert_eq!(found.lines().count(), expected.lines().count(), "{name}");
    }
}

/// One decoder for the whole file, then one element at a time (INT-4).
#[test]
fn accepted_streams_in_one_go_and_by_element() {
    for (name, file, _) in streams("accepted") {
        if left_out(&name) {
            continue;
        }
        let all = decode(&file).unwrap();
        let (found, damaged) = recover(&file).unwrap();
        assert!(!damaged && found.samples == all, "{name}");
        assert!(found.lost.iter().flatten().all(|lost| !lost), "{name}");
        let whole = output(&file);
        assert!(all == whole.samples && found.heard == whole.heard, "{name}");
        // The motion too: each unit states it again.
        for (found, whole) in [
            (&found.base, &whole.base),
            (&found.curves, whole.curves.as_ref().unwrap_or(&whole.base)),
        ] {
            assert_eq!(found.len(), whole.len(), "{name}");
            for (found, whole) in found.iter().zip(whole) {
                assert!(found.iter().map(Option::as_ref).eq(whole.iter().map(Some)), "{name}");
            }
        }
        for (element, expected) in all.iter().enumerate() {
            let mut reader = Reader::open(&file).unwrap();
            let limits = any_level();
            let mut decoder = Decoder::for_elements(reader.head(), &limits, &[element]).unwrap();
            let mut samples = Vec::new();
            while let Some(unit) = reader.next_unit().unwrap() {
                samples.extend_from_slice(decoder.decode(&unit).unwrap().samples(element).unwrap());
            }
            assert!(samples == *expected, "{name}, element {element}");
        }
    }
}

/// A decoder that goes by the level of a presentation gives the same.
#[test]
fn presentations_play_within_their_level() {
    let mut played = Vec::new();
    for (name, file, _) in streams("accepted").into_iter().filter(|(name, ..)| !left_out(name)) {
        let first = Reader::open(&file).unwrap();
        let Some(programme) = first.programme().unwrap() else { continue };
        for (index, presentation) in programme.presentations.iter().enumerate() {
            if presentation.level == 0 {
                continue;
            }
            played.push((name.clone(), index));
            let mut whole = first.clone();
            let mut all = Decoder::new(whole.head(), &any_level()).unwrap();
            let mut reader = first.clone();
            reader.go_by(presentation).unwrap();
            let mut recovery = Recovery::open(&file).unwrap();
            recovery.go_by(presentation).unwrap();
            assert_eq!(reader.head(), recovery.head());
            let head = reader.head().clone();
            // Not one that is only asked to try.
            let mut decoder = Decoder::new(&head, &Limits::default()).unwrap();
            while let Some(unit) = whole.next_unit().unwrap() {
                let all = all.decode(&unit).unwrap();
                let found = reader.next_unit().unwrap().unwrap();
                let decoded = decoder.decode(&found).unwrap();
                for element in 0..head.elements() {
                    let expected = all.samples(element).filter(|_| head.counted.holds(element));
                    assert_eq!(decoded.samples(element), expected, "{name}, element {element}");
                }
                for &element in &presentation.elements {
                    assert!(decoded.samples(element.into()).is_some(), "{name}");
                }
                found.motion(Some(&programme)).unwrap();
                found.curves(&head).unwrap();
                assert!(matches!(recovery.next_piece(), Ok(Some(Piece::Unit(_)))), "{name}");
            }
            assert!(reader.next_unit().unwrap().is_none() && !recovery.is_damaged());
        }
    }
    assert!(played.len() >= 3, "{played:?}");
}

/// Valid units before the first defect that a decoder meets if it reads the
/// samples, and the blocks named `reads`.
fn first_defect(file: &[u8], reads: &str) -> (usize, Result<(), Error>) {
    let mut units = 0;
    let all = |mut sources: Box<dyn Iterator<Item = Result<Source, Error>> + '_>| match reads {
        "source" => sources.try_for_each(|source| source.map(drop)),
        _ => Ok(()),
    };
    let mut read = || {
        let mut reader = Reader::open(file)?;
        let programme = if reads == "samples" { None } else { reader.programme()? };
        let presentation = reads == "presentation";
        if let Some(programme) = programme.as_ref().filter(|_| presentation) {
            reader.go_by(&programme.presentations[0])?;
        }
        let mut decoder = Decoder::new(reader.head(), &any_level())?;
        all(Box::new(reader.sources(programme.as_ref())))?;
        while let Some(unit) = reader.next_unit()? {
            decoder.decode(&unit)?;
            all(Box::new(unit.sources(programme.as_ref())))?;
            if reads == "motion" || presentation {
                unit.motion(programme.as_ref())?;
            }
            if reads == "gains" {
                unit.gains(0)?;
            }
            if reads == "curves" || presentation {
                unit.curves(reader.head())?;
            }
            units += 1;
        }
        Ok(())
    };
    let result = read();
    (units, result)
}

/// What a player finds that goes on after damage, and whether it met any.
fn recover(file: &[u8]) -> Result<(Recovered, bool), Error> {
    let mut recovery = Recovery::open(file)?;
    let head = recovery.head().clone();
    let elements = head.elements();
    let (programme, lost) = match recovery.programme() {
        Ok(programme) => (programme, false),
        Err(Error::Damaged(_)) => (None, true),
        Err(error) => return Err(error),
    };
    let programme = programme.as_ref();
    let described = lost || programme.is_some();
    let mut decoder = Decoder::new(&head, &any_level())?;
    let none = || vec![Vec::new(); elements];
    let mut out = Recovered {
        valid: first_defect(file, "samples").0,
        samples: none(),
        lost: vec![Vec::new(); elements],
        base: vec![Vec::new(); elements],
        curves: vec![Vec::new(); elements],
        heard: vec![],
    };
    let numbers = programme.map(sequences).unwrap_or_default();
    let mut heard: Vec<_> = numbers.into_iter().map(|n| (n, Heard::default())).collect();
    // Of the unit before, and how many samples it had.
    let mut before: Option<(Vec<Track>, usize)> = None;
    while let Some(piece) = recovery.next_piece()? {
        for (sequence, heard) in &mut heard {
            match &piece {
                Piece::Unit(unit) => heard.unit(unit.gains(*sequence)?, unit.count),
                Piece::Damaged(unit) => heard.play(unit.count),
                Piece::Missing { count, .. } => heard.play(*count as usize),
            }
        }
        let (decoded, motion, curves) = match &piece {
            // If the description is lost, a player has no use for the motion.
            Piece::Unit(unit) => {
                let motion = if lost { None } else { unit.motion(programme)? };
                (decoder.decode(unit)?, motion, Some(unit.curves(&head)?))
            }
            Piece::Damaged(unit) => {
                // Invalid data is lost here, whatever its check says.
                let motion = programme.and_then(|p| unit.motion(Some(p)).ok().flatten());
                (decoder.decode_damaged(unit)?, motion, unit.curves(&head).ok())
            }
            Piece::Missing { start, count } => {
                assert_eq!(*start, out.samples[0].len() as u64);
                let end = out.samples[0].len() + *count as usize;
                out.samples.iter_mut().for_each(|samples| samples.resize(end, 0));
                out.lost.iter_mut().for_each(|lost| lost.resize(end, true));
                out.base.iter_mut().for_each(|values| values.resize(end, None));
                out.curves.iter_mut().for_each(|values| values.resize(end, None));
                before = None;
                continue;
            }
        };
        assert_eq!(decoded.start, out.samples[0].len() as u64);
        let count = decoded.count;
        let known = motion.is_some();
        let tracks: Option<(Vec<Track>, Vec<Track>, usize)> = match motion {
            Some(motion) => Some((
                (0..elements).map(|e| motion.track(e).unwrap()).collect(),
                (0..elements)
                    .map(|e| match &curves {
                        Some(curves) => motion.track_with_curves(e, curves).unwrap(),
                        None => motion.track(e).unwrap(),
                    })
                    .collect(),
                0,
            )),
            None => before.take().map(|(tracks, count)| (tracks.clone(), tracks, count)),
        };
        for element in 0..elements {
            out.samples[element].extend(decoded.samples(element).unwrap());
            let end = out.samples[element].len();
            out.lost[element].resize(end, decoded.is_lost(element));
            out.base[element].resize(end, None);
            out.curves[element].resize(end, None);
        }
        let Some((base, curved, from)) = tracks else { continue };
        for (all, tracks) in [(&mut out.base, &base), (&mut out.curves, &curved)] {
            for (values, track) in all.iter_mut().zip(tracks) {
                let mut track = track.clone();
                let first = values.len() - count;
                let values = values[first..].iter_mut().enumerate();
                values.for_each(|(t, value)| *value = Some(track.at(from + t)));
            }
        }
        // Only for one unit.
        before = known.then_some((base, count));
    }
    if !described {
        out.base.clear();
        out.curves.clear();
    }
    out.heard = heard.into_iter().map(|(n, heard)| (n, heard.values)).collect();
    Ok((out, recovery.is_damaged()))
}

#[test]
fn damaged_streams_give_what_is_left() {
    for (name, file, text) in streams("damaged") {
        if left_out(&name) {
            assert_eq!(recover(&file).err(), Some(Error::CrossPredictionLeftOut), "{name}");
            continue;
        }
        let (_, expected) = text.split_once('\n').unwrap();
        let (found, damaged) = recover(&file).unwrap_or_else(|error| panic!("{name}: {error}"));
        assert!(damaged, "{name}");
        let found = found.text(&points_of(expected));
        for (found, expected) in found.lines().zip(expected.lines()) {
            assert_eq!(found, expected, "{name}");
        }
        assert_eq!(found.lines().count(), expected.lines().count(), "{name}");
        // Without being asked to, a decoder stops there.
        assert!(first_defect(&file, "samples").1.is_err(), "{name}");
    }
}

/// The audio of a group that is not wanted is not examined (INT-4).
fn first_element_is_silent(file: &[u8]) {
    let mut reader = Reader::open(file).unwrap();
    let mut decoder = Decoder::for_elements(reader.head(), &any_level(), &[0]).unwrap();
    let mut units = 0;
    while let Some(unit) = reader.next_unit().unwrap() {
        let decoded = decoder.decode(&unit).unwrap();
        assert!(decoded.samples(0).unwrap().iter().all(|&sample| sample == 0));
        units += 1;
    }
    assert_eq!(units, 2);
}

#[test]
fn refused_streams_are_refused_for_their_defect() {
    let list = std::fs::read_to_string(directory().join("refused.txt")).unwrap();
    let (mut count, mut selected) = (0, 0);
    for line in list.lines().filter(|line| !line.starts_with('#')) {
        let fields: Vec<_> = line.split('\t').collect();
        let [name, reads, units, _, error, _] = fields[..] else { panic!("{line}") };
        let file = std::fs::read(directory().join(format!("refused/{name}.opy"))).unwrap();
        let error = if left_out(name) { "CrossPredictionLeftOut" } else { error };
        let (valid, result) = first_defect(&file, reads);
        let found = format!("{:?}", result.expect_err(name));
        assert_eq!((valid.to_string().as_str(), found.as_str()), (units, error), "{name}");
        // The defect is in no other block.
        for other in ["samples", "programme", "motion", "curves", "source", "gains"] {
            let concerned = match reads {
                _ if left_out(name) => true,
                "samples" => true,
                "programme" => other != "samples",
                // The reference decoder always compares.
                "digest" => true,
                reads => other == reads,
            };
            let refused = first_defect(&file, other).1.is_err();
            assert_eq!(refused, concerned, "{name}, reading {other}");
        }
        let stopped_by = recover(&file).err();
        if left_out(name) {
            assert_eq!(stopped_by, result.err(), "{name}");
        } else if PLAYED_ON.contains(&name) || ["source", "presentation", "gains"].contains(&reads)
        {
            // This player does not read SOURCE, nor the gains that no presentation has, and
            // goes by the level of HEAD.
            assert_eq!(stopped_by, None, "{name}");
        } else if ["level-1-hole", "level-1-cut"].contains(&name) {
            let error = Error::LevelExceeded(opy_decoder::Limit::UnitsPerSecond);
            assert_eq!(stopped_by, Some(error), "{name}");
        } else if ["hole", "start-from-1"].contains(&name) {
            // For a player, a wrong count of the missing units.
            assert!(matches!(stopped_by, Some(Error::InvalidUnitIndex(_))), "{name}");
        } else {
            assert_eq!(stopped_by, result.err(), "{name}");
        }
        if error == "InvalidAudio(1)" {
            first_element_is_silent(&file);
            selected += 1;
        }
        count += 1;
    }
    let files = std::fs::read_dir(directory().join("refused")).unwrap();
    assert_eq!(count, files.count());
    assert!(selected >= 4);
}
