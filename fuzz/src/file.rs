// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright 2026 The OPY format authors

//! A file read by the two decoders, which were written apart: that of
//! `decoder/` and the one with which the encoder checks what it writes. They
//! must agree on whether it is valid, on the samples and on the metadata.

use crate::blocks::repaired;
use crate::common::{decode_with, uv_at, writer::curve_by_definition};
use crate::recovery;
use opy_decoder::{
    BlockType, Blocks, Curves, Decoder, Error, Gain, Head, Kind, Limits, Motion, Programme,
    Property, Reader, Source, System, Unit, Values, ONE,
};
use opy_encoder::decoder::{decode_file, read_scene, UnitMetadata};
use opy_encoder::motion::{Flat, Record, State};
use opy_encoder::programme::{self, Label};

/// Small enough for many runs per second. A stream beyond them is refused
/// before anything else is done with it, which is checked too.
pub const LIMITS: Limits = Limits {
    elements: 40,
    sample_rate: 192_000,
    unit_size: 8192,
    unit_samples: 1 << 14,
    taps: 1100,
    level: 3,
    without_level: true,
};
const MOST_SAMPLES: u64 = 1 << 15;
/// Instants at which the values of an element are compared, in a unit.
const MOST_INSTANTS: usize = 60;

/// What was in the files that both decoders could read, so that a run can tell
/// whether it compared anything.
#[derive(Debug, Default)]
pub struct Seen {
    pub files: usize,
    /// Files with sound other than silence.
    pub loud: usize,
    pub events: usize,
    pub curves: usize,
    pub gains: usize,
}

/// `data` as it is, then with right lengths and checks if it had others.
pub fn forms(data: &[u8]) -> Vec<Vec<u8>> {
    let mut forms = vec![data.to_vec(), repaired(data)];
    forms.dedup();
    forms
}

/// Checks `data` in all its forms.
pub fn check(data: &[u8], seen: &mut Seen) {
    forms(data).iter().for_each(|file| compare(file, seen));
}

/// HEAD, even if the rest of the file is wrong.
fn head(file: &[u8]) -> Option<Head> {
    let block = Blocks::new(file.strip_prefix(b"OPY1")?).next_block().ok()??;
    (block.kind == BlockType::Head).then(|| Head::parse(block.payload).ok())?
}

/// Whether the decoders could give more samples, or reserve more memory, than is
/// wanted here. Says so whatever else is wrong with the file, since one decoder may go
/// on where the other one stops, at the bounds of a level for example.
fn is_too_large(file: &[u8]) -> bool {
    let (elements, unit_size, length) = extent(file);
    elements > LIMITS.elements as u64
        || unit_size > LIMITS.unit_size as u64
        || length.saturating_mul(elements) > MOST_SAMPLES
}

/// What the fields of HEAD and of the units say, read without judging anything:
/// elements, samples per unit, and samples per element. 0 for what is not there.
/// Only the first block may be HEAD: no decoder uses a later one.
fn extent(file: &[u8]) -> (u64, u64, u64) {
    let (mut elements, mut unit_size, mut length, mut sum) = (0, 0, 0, 0u64);
    let mut rest = file.get(4..).unwrap_or(&[]);
    let mut first = true;
    while let Some((at, code)) = uv_at(rest, 0) {
        let Some((payload, size)) = uv_at(rest, at) else { break };
        let mut field = payload;
        let mut fields = [0; 10];
        for value in fields.iter_mut().take(if code == 1 { 10 } else { 3 }) {
            let Some((next, found)) = uv_at(rest, field) else { break };
            (field, *value) = (next, found);
        }
        if code == 1 && first {
            (unit_size, elements) = (fields[4], fields[9]);
            length = fields[7];
        } else if code == 3 {
            let [_, start, count, ..] = fields;
            sum = sum.saturating_add(count);
            length = length.max(sum).max(start.saturating_add(count));
        }
        first = false;
        let check = if code == 3 { 4 } else { 2 };
        let size = usize::try_from(size).ok().and_then(|size| size.checked_add(check));
        let end = size.and_then(|size| payload.checked_add(size));
        let Some(after) = end.and_then(|end| rest.get(end..)) else { break };
        rest = after;
    }
    (elements, unit_size, length)
}

/// Checks one file.
pub fn compare(file: &[u8], seen: &mut Seen) {
    if let Some(head) = head(file) {
        let taps: usize = head.stages.iter().map(|stage| stage.taps).sum();
        let elements = head.elements();
        let longest = match head.total {
            0 => head.unit_size,
            total => total.min(head.unit_size as u64) as usize,
        };
        let beyond = elements > LIMITS.elements
            || head.unit_size > LIMITS.unit_size
            || elements * longest > LIMITS.unit_samples
            || taps > LIMITS.taps;
        // Without decoding: the file may be longer than what is allowed below.
        let refused = matches!(Decoder::new(&head, &LIMITS), Err(Error::LimitExceeded(_)));
        assert_eq!(refused, beyond);
        if beyond {
            return;
        }
    }
    // The other decoder has limits of its own, which are larger, and reserves what
    // HEAD states before it reads on.
    if is_too_large(file) {
        return;
    }
    recovery::check(file);
    samples(file, seen);
    metadata(file, seen);
}

fn samples(file: &[u8], seen: &mut Seen) {
    let ours = decode_with(file, &LIMITS);
    match (ours, decode_file(file)) {
        (Ok(ours), Ok((_, theirs))) => {
            assert!(ours == theirs, "different samples");
            let range = -(1 << 23)..1 << 23;
            assert!(ours.iter().flatten().all(|sample| range.contains(sample)));
            in_part(file, &ours);
            let cross_prediction = Reader::open(file).unwrap().head().cross_prediction;
            recovery::check_valid(file, &ours, cross_prediction);
            seen.files += 1;
            seen.loud += usize::from(ours.iter().flatten().any(|&sample| sample != 0));
        }
        (Err(_), Err(_)) => {}
        // The other one does not look at the bounds of a level.
        (Err(Error::LevelExceeded(_)), Ok(_)) => {}
        (Ok(_), Err(error)) => panic!("only ours reads it: {error}"),
        (Err(error), Ok(_)) => panic!("only ours refuses it: {error}"),
    }
}

/// One unit alone, then one element alone, must give the same samples.
fn in_part(file: &[u8], all: &[Vec<i32>]) {
    let mut reader = Reader::open(file).unwrap();
    let head = reader.head().clone();
    let mut units = Vec::new();
    while let Some(unit) = reader.next_unit().unwrap() {
        units.push(unit);
    }
    let (element, index) = (file.len() % all.len(), file.len() % units.len());

    reader.seek(index as u64).unwrap();
    let unit = reader.next_unit().unwrap().unwrap();
    let start = unit.start as usize;
    let mut decoder = Decoder::new(&head, &LIMITS).unwrap();
    let decoded = decoder.decode(&unit).unwrap();
    for (element, all) in all.iter().enumerate() {
        assert!(decoded.samples(element).unwrap() == &all[start..][..unit.count], "one unit");
    }

    let mut decoder = Decoder::for_elements(&head, &LIMITS, &[element]).unwrap();
    for unit in units {
        let all = &all[element][unit.start as usize..][..unit.count];
        assert!(decoder.decode(&unit).unwrap().samples(element).unwrap() == all, "one element");
    }
    by_presentation(file, all);
}

/// A decoder that goes by the level of a presentation gives the same samples of what this
/// one plays, unless it goes beyond that level.
fn by_presentation(file: &[u8], all: &[Vec<i32>]) {
    let first = Reader::open(file).unwrap();
    let Ok(Some(programme)) = first.programme() else { return };
    for presentation in &programme.presentations {
        let mut reader = first.clone();
        let mut play = || {
            reader.go_by(presentation)?;
            let mut decoder = Decoder::new(reader.head(), &LIMITS)?;
            while let Some(unit) = reader.next_unit()? {
                let decoded = decoder.decode(&unit)?;
                for &element in &presentation.elements {
                    let all = &all[usize::from(element)][unit.start as usize..][..unit.count];
                    assert!(decoded.samples(element.into()).unwrap() == all, "one presentation");
                }
            }
            Ok(())
        };
        let result = play();
        assert!(matches!(result, Ok(()) | Err(Error::LevelExceeded(_))), "{result:?}");
    }
}

/// The metadata of a file, entirely read.
struct Metadata<'a> {
    programme: Option<Programme<'a>>,
    units: Vec<Unit<'a>>,
}

fn read(file: &[u8]) -> Result<Metadata<'_>, Error> {
    let mut reader = Reader::open(file)?;
    let programme = reader.programme()?;
    reader.sources(programme.as_ref()).try_for_each(|source| source.map(drop))?;
    let mut units = Vec::new();
    while let Some(unit) = reader.next_unit()? {
        unit.motion(programme.as_ref())?;
        unit.sources(programme.as_ref()).try_for_each(|source| source.map(drop))?;
        units.push(unit);
    }
    Ok(Metadata { programme, units })
}

/// The decoder gives 255 for a label that 6.2 does not list, and not its code.
fn same_label(ours: u8, theirs: Label) -> bool {
    match ours {
        255 => theirs == Label::UNKNOWN,
        code => theirs != Label::UNKNOWN && theirs == Label::from_code(code.into()),
    }
}

#[test]
fn one_code_for_each_label() {
    for code in 0..=255 {
        let label = Label::from_code(code);
        let same: Vec<u8> = (0..=255).filter(|&ours| same_label(ours, label)).collect();
        assert_eq!(same, [if label == Label::UNKNOWN { 255 } else { code as u8 }]);
    }
}

/// Whether the encoder can write such a programme: its decoder reads no other.
fn is_simple(programme: &Programme) -> bool {
    let known = |kind| matches!(kind, Kind::Object | Kind::Channel { pose: None, .. });
    programme.grids.len() == 1
        && programme.grids[0].system == System::Cartesian
        && programme.elements.iter().all(|element| known(element.kind))
}

fn metadata(file: &[u8], seen: &mut Seen) {
    let theirs = read_scene(file);
    let ours = match read(file) {
        Ok(ours) => ours,
        Err(Error::LevelExceeded(_)) => return,
        Err(error) => return assert!(theirs.is_err(), "only ours refuses it: {error}"),
    };
    let head = Reader::open(file).unwrap().head().clone();
    if let Some(programme) = &ours.programme {
        for unit in &ours.units {
            let motion = unit.motion(Some(programme)).unwrap().unwrap();
            if let Ok(curves) = unit.curves(&head) {
                curved(unit, programme, &motion, &curves);
                seen.curves += curves.iter().count();
            }
            let uses = programme.presentations.iter().flat_map(|one| &one.gains);
            for used in uses.take(16) {
                let Ok(Some(gains)) = unit.gains(used.sequence) else { continue };
                let times: Vec<_> = gains.events().map(|event| event.time).collect();
                assert!(times.is_sorted_by(|a, b| a + 32 <= *b));
                assert!(times.iter().all(|&time| time < unit.count));
                seen.gains += 1;
            }
        }
        if !is_simple(programme) {
            return;
        }
    }
    let theirs = theirs.unwrap_or_else(|error| panic!("only ours reads it: {error}"));
    let Some((theirs, units)) = theirs else {
        return assert!(ours.programme.is_none());
    };
    let programme = ours.programme.as_ref().unwrap();
    described(programme, &theirs);
    assert_eq!(ours.units.len(), units.len());
    for (unit, found) in ours.units.iter().zip(&units) {
        let start = unit.start;
        sources(unit, programme, found);
        let motion = unit.motion(Some(programme)).unwrap().unwrap();
        for element in 0..head.elements() {
            let record = found.motion.iter().find(|record| record.element == element);
            followed(unit, &motion, element, record, &theirs.grid, start);
            seen.events += record.map_or(0, |record| record.events.len());
        }
    }
}

fn described(ours: &Programme, theirs: &programme::Programme) {
    assert_eq!((ours.start, ours.frame_rate), (theirs.start, theirs.frame_rate));
    let (grid, other) = (&ours.grids[0], &theirs.grid);
    assert_eq!((grid.position, grid.size), (other.position, other.size));
    assert_eq!((grid.gain, grid.scalar), (other.gain, other.scalar));
    for (ours, theirs) in ours.elements.iter().zip(&theirs.elements) {
        assert_eq!(ours.name, theirs.name);
        match (ours.kind, theirs.kind) {
            (Kind::Object, programme::Kind::Object) => {}
            (Kind::Channel { label, .. }, programme::Kind::Channel(l)) if same_label(label, l) => {}
            _ => panic!("different elements"),
        }
    }
    assert_eq!(ours.groups.len(), theirs.groups.len());
    for (ours, theirs) in ours.groups.iter().zip(&theirs.groups) {
        assert_eq!(ours.role as u64, theirs.role as u64);
        assert_eq!((ours.language, ours.name), (&theirs.language[..], &theirs.name[..]));
        assert_eq!((ours.gain_range, &ours.elements), (theirs.gain_range, &theirs.elements));
    }
    assert_eq!(ours.presentations.len(), theirs.presentations.len());
    for (ours, theirs) in ours.presentations.iter().zip(&theirs.presentations) {
        assert_eq!((ours.name, ours.language), (&theirs.name[..], &theirs.language[..]));
        assert_eq!((&ours.elements, ours.level), (&theirs.elements, theirs.level));
        let gains = ours.gains.iter().map(|g| (g.sequence, g.strength, g.label));
        assert!(gains.eq(theirs.gains.iter().map(|g| (g.sequence, g.strength, &g.label[..]))));
        let ours = ours.measurements.iter().map(|m| (m.kind, m.value));
        assert!(ours.eq(theirs.measurements.iter().map(|m| (m.kind as u64, m.value))));
    }
    assert_eq!(ours.sources.len(), theirs.sources.len());
    for (ours, theirs) in ours.sources.iter().zip(&theirs.sources) {
        assert_eq!(ours.format, theirs.format);
        assert_eq!((ours.lossy, ours.rounded), (theirs.lossy, theirs.rounded));
        assert_eq!(ours.elements, theirs.elements);
    }
}

fn sources(unit: &Unit, programme: &Programme, found: &UnitMetadata) {
    let ours: Vec<Source> = unit.sources(Some(programme)).map(Result::unwrap).collect();
    assert_eq!(ours.len(), found.data.len());
    for (ours, theirs) in ours.iter().zip(&found.data) {
        assert_eq!((ours.source, ours.tag), (theirs.source, theirs.tag));
        assert_eq!((unit.start + ours.delay as u64, ours.data), (theirs.at, theirs.bytes));
    }
}

/// Where the values of an element are compared: around its events, the ends of
/// their ramps, and here and there.
fn instants(motion: &Motion, element: usize, count: usize) -> Vec<usize> {
    let events = motion.events(element).into_iter().flatten().take(MOST_INSTANTS / 3);
    let mut out: Vec<usize> = events
        .flat_map(|event| [event.time, event.time + 1, event.time + event.ramp as usize])
        .chain((0..count).step_by(count.div_ceil(MOST_INSTANTS)))
        .chain([count - 1])
        .filter(|&t| t < count)
        .collect();
    out.sort_unstable();
    out.dedup();
    out
}

/// One element, from the state at the start of the unit.
fn followed(
    unit: &Unit,
    motion: &Motion,
    element: usize,
    record: Option<&Record>,
    grid: &programme::Grid,
    start: u64,
) {
    let mut state = record.map_or_else(|| State::new(grid), |record| record.state.clone());
    let theirs = record.map_or(&[][..], |record| &record.events);
    let ours: Vec<_> = motion.events(element).into_iter().flatten().collect();
    assert_eq!(ours.len(), theirs.len());
    for (ours, theirs) in ours.iter().zip(theirs) {
        assert_eq!((ours.time as u64, ours.ramp), (theirs.at - start, theirs.ramp));
    }
    let mut track = motion.track(element).unwrap();
    let mut events = theirs.iter().peekable();
    for t in instants(motion, element, unit.count) {
        let at = start + t as u64;
        while let Some(event) = events.next_if(|event| event.at <= at) {
            state.apply(grid, event);
        }
        let gain = state.gain(grid, at);
        let flat = |property| state.flat(property);
        let expected = Values {
            position: state.position(grid, at),
            gain: Gain { level: gain.level, fade: gain.fade },
            size: state.size(grid, at),
            active: flat(Flat::Active) == 1,
            importance: flat(Flat::Importance),
            snap: flat(Flat::Snap) == 1,
            zones: flat(Flat::Zones),
            screen: flat(Flat::Screen),
            depth: flat(Flat::Depth),
            decorrelation: flat(Flat::Decorrelation),
            divergence: flat(Flat::Divergence),
            content: flat(Flat::Content),
            no_trim: flat(Flat::NoTrim) == 1,
        };
        assert_eq!(track.at(t), expected, "element {element}, sample {t}");
    }
}

/// The encoder does not read CURVES: here the other side is the base ramps,
/// and the formulas of section 8 written again for the tests.
fn curved(unit: &Unit, programme: &Programme, motion: &Motion, curves: &Curves) {
    for element in 0..programme.elements.len() {
        let polar = programme.grid_of(element).unwrap().system == System::Polar;
        let mut base = motion.track(element).unwrap();
        let mut track = motion.track_with_curves(element, curves).unwrap();
        for t in instants(motion, element, unit.count) {
            let mut expected = base.at(t);
            for curve in curves.iter().filter(|curve| curve.element == element) {
                let tau = t as i64 - curve.begin;
                if !(0..curve.duration).contains(&tau) {
                    continue;
                }
                let mut value: [i64; 3] =
                    curve_by_definition(&curve, tau.into()).try_into().unwrap();
                match curve.property {
                    Property::Position => {
                        if polar {
                            value[0] = (value[0] + ONE / 2).rem_euclid(ONE) - ONE / 2;
                        }
                        expected.position = value;
                    }
                    Property::Gain => expected.gain.level = value[0],
                    Property::Size => expected.size = value,
                }
            }
            assert_eq!(track.at(t), expected, "element {element}, sample {t}");
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn vector(name: &str) -> Vec<u8> {
        let root = concat!(env!("CARGO_MANIFEST_DIR"), "/../vectors/v1/");
        std::fs::read(format!("{root}{name}.opy")).unwrap()
    }

    /// The other decoder reads these to their end.
    #[test]
    fn beyond_a_level_is_not_beyond_the_count() {
        // Units that come too fast, more than one second of them.
        assert_eq!(extent(&vector("refused/level-1-units")), (1, 48_000, 95_099));
        // HEAD alone is beyond the level.
        assert_eq!(extent(&vector("refused/level-1-unit-size")), (1, 44_101, 300));
        for name in ["level-1-units", "level-1-unit-size", "level-1-events", "level-1-curves"] {
            assert!(is_too_large(&vector(&format!("refused/{name}"))), "{name}");
        }
        assert_eq!(extent(&vector("accepted/join")), (3, 100, 280));
        assert!(!is_too_large(&vector("accepted/join")));
    }

    #[test]
    fn units_count_even_if_no_field_is_right() {
        let mut file = vector("accepted/join");
        let whole = extent(&file);
        // The last block cut short, then its check wrong.
        assert_eq!(extent(&file[..file.len() - 5]), whole);
        file[4..].iter_mut().rev().take(4).for_each(|byte| *byte ^= 1);
        assert_eq!(extent(&file), whole);
        assert_eq!(extent(&[]), (0, 0, 0));
    }

    /// The units before it are decoded with the first one.
    #[test]
    fn a_second_head_changes_nothing() {
        let mut file = vector("refused/level-1-units");
        let whole = extent(&file);
        // Without fields, then with small ones.
        file.extend([1, 0, 0, 0]);
        assert_eq!(extent(&file), whole);
        file.extend([1, 10, 0, 0, 0, 0, 1, 0, 0, 0, 0, 0, 0, 0]);
        assert_eq!(extent(&file), whole);
        assert!(is_too_large(&file));
    }
}
