// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright 2026 The OPY format authors

//! The metadata of a whole file, cut into units: PROGRAMME, then a MOTION
//! block and SOURCE blocks (sections 6, 7 and 9) for each unit.

use crate::block::{
    self, put_block, put_str, put_uv, Budget, Reader, StreamError, MAX_METADATA_BYTES,
};
use crate::decoder::UnitMetadata;
use crate::encoder::Error;
use crate::level::MOST_EVENTS;
use crate::motion::{self, Event, Record, State, Values, MAX_RAMP, MAX_UNIT_EVENTS};
use crate::programme::Programme;
use crate::units::{Place, Recent, Units};

/// Most units of a file with metadata: its blocks are all held in memory. Over
/// 6 days in units of half a second.
pub const MAX_UNITS: u64 = 1 << 20;
/// Most samples per element that the format takes (section 3).
const MAX_TOTAL: u64 = 1 << 40;

/// The metadata, coded, ready to be put after the audio of each unit.
///
/// The motion blocks are coded for the programme, which therefore cannot change:
///
/// ```compile_fail,E0616
/// fn change(scene: &mut opy_encoder::scene::Scene) {
///     scene.programme.grid.size = 1;
/// }
/// ```
#[derive(Debug, Clone)]
pub struct Scene {
    pub(crate) programme: Programme,
    pub(crate) sample_rate: u32,
    pub(crate) places: Units,
    /// The blocks of each unit.
    pub(crate) units: Vec<Vec<u8>>,
    /// Most events of each element in one second, counted as far as the levels
    /// need.
    pub(crate) most_events: Vec<usize>,
    /// Statements dated after the last sample. The format has no place for
    /// them.
    pub after_end: u64,
}

impl Scene {
    pub fn programme(&self) -> &Programme {
        &self.programme
    }
}

/// Builds a [`Scene`]. Memory holds the coded blocks and the statements of one
/// unit. The budget is charged with these blocks, and with what
/// [`read_scene`](crate::decoder::read_scene) will hold of them, so that it
/// reads whatever is written.
pub struct SceneWriter {
    scene: Scene,
    states: Vec<State>,
    /// The last events of each element.
    recent: Vec<Recent>,
    /// The unit being filled.
    unit: usize,
    /// Its events, and the state each element had before them.
    records: Vec<Record>,
    /// SOURCE blocks of each unit, and its GAINS.
    data: Vec<Vec<u8>>,
    /// Date of the last statement.
    last_state: u64,
    /// Latest date of the data of each source.
    latest_data: Vec<u64>,
    /// Events of the unit being filled.
    unit_events: u64,
    budget: Budget,
    /// Pairs of elements whose motion is the same in every unit closed so far,
    /// among those that the caller asks about.
    pub(crate) same: Vec<(usize, usize)>,
    /// A unit could not be closed: accepted statements may be missing, and
    /// nothing more is accepted.
    failed: bool,
}

/// Refuses more units than a file with a programme may have.
pub(crate) fn check_units(units: u64) -> Result<(), Error> {
    if units > MAX_UNITS {
        return Err(Error::Refused(format!(
            "{units} units; a file that describes its elements has at most {MAX_UNITS}, \
             so choose a larger unit"
        )));
    }
    Ok(())
}

impl SceneWriter {
    /// Refuses a programme that the format cannot state, a unit of no sample,
    /// more than 2^40 samples and more than [`MAX_UNITS`] units.
    pub fn new(
        programme: Programme,
        sample_rate: u32,
        unit_size: usize,
        total: u64,
    ) -> Result<Self, Error> {
        if unit_size == 0 {
            return Err(Error::Refused("a unit holds at least one sample".into()));
        }
        Self::with_units(programme, sample_rate, Units::new(unit_size, total))
    }

    /// The same, for units that do not all have the same size. They must be
    /// those that [`Settings::units`](crate::encoder::Settings::units) gives.
    pub fn with_units(programme: Programme, sample_rate: u32, units: Units) -> Result<Self, Error> {
        let budget = Budget::new(MAX_METADATA_BYTES);
        Self::within(budget, programme, sample_rate, units)
    }

    /// The same, with what is left of a memory budget.
    pub(crate) fn within(
        mut budget: Budget,
        programme: Programme,
        sample_rate: u32,
        places: Units,
    ) -> Result<Self, Error> {
        let refuse = |reason: String| Err(Error::Refused(reason));
        let payload = programme.write().map_err(Error::Refused)?;
        let total = places.total();
        if total > MAX_TOTAL {
            return refuse(format!("{total} samples; the format takes at most 2^40"));
        }
        let units = places.count();
        check_units(units)?;
        let units = units as usize;
        // Its strings and lists read back.
        programme.charge(&mut budget).map_err(|_| too_much())?;
        let unlimited = &mut Budget::new(u64::MAX);
        match Programme::read(&payload, programme.elements.len(), unlimited) {
            Err(StreamError::OutOfMemory) => return Err(out_of_memory()),
            found => assert_eq!(
                found.as_ref(),
                Ok(&programme),
                "the programme does not read back"
            ),
        }
        // Its coded blocks here, its metadata once read back.
        let unit = 2 * size_of::<Vec<u8>>() + size_of::<UnitMetadata>();
        charge(&mut budget, units, unit)?;
        let (mut coded, mut data) = (Vec::new(), Vec::new());
        coded
            .try_reserve_exact(units)
            .map_err(|_| out_of_memory())?;
        data.try_reserve_exact(units).map_err(|_| out_of_memory())?;
        data.resize(units, Vec::new());
        let states = vec![State::new(&programme.grid); programme.elements.len()];
        let recent = Recent::new(sample_rate.into(), MOST_EVENTS as usize + 1);
        let recent = vec![recent; programme.elements.len()];
        let latest_data = vec![0; programme.sources.len()];
        let mut writer = SceneWriter {
            scene: Scene {
                programme,
                sample_rate,
                places,
                units: coded,
                most_events: vec![],
                after_end: 0,
            },
            states,
            recent,
            unit: 0,
            records: vec![],
            data,
            last_state: 0,
            latest_data,
            unit_events: 0,
            budget,
            same: vec![],
            failed: false,
        };
        writer.start_unit();
        Ok(writer)
    }

    /// What the source states for an element at sample `at`; dates never go
    /// back. Refused, with nothing changed, if they do, or if the programme has
    /// no such element, or a MOTION block cannot state the ramp or a value. Only what has an effect is written. The rest must be found in the
    /// source data (7.1): the caller gives it to [`Self::data`]. Refused past
    /// [`MAX_UNIT_EVENTS`] events in a unit, or past the memory budget. If that
    /// happens while a unit is being closed, the writer has failed: every later
    /// call is refused, [`Self::finish`] included.
    pub fn state(
        &mut self,
        element: usize,
        at: u64,
        ramp: u32,
        mut values: Values,
    ) -> Result<(), Error> {
        let refuse = |reason: String| Err(Error::Refused(reason));
        self.usable()?;
        if element >= self.states.len() {
            return refuse(format!(
                "element {element}; the programme has {}",
                self.states.len()
            ));
        }
        if at < self.last_state {
            return refuse(format!(
                "a statement at sample {at} after one at sample {}",
                self.last_state
            ));
        }
        if ramp > MAX_RAMP {
            return refuse(format!("ramp of {ramp} samples; at most {MAX_RAMP}"));
        }
        if !motion::can_state(&values, &self.scene.programme.grid) {
            return refuse(format!(
                "a value of element {element} at sample {at} is out of range"
            ));
        }
        self.last_state = at;
        if at >= self.scene.places.total() {
            self.leave_out(at);
            return Ok(());
        }
        while at >= self.place().end() {
            self.end_unit()?;
            self.unit += 1;
            self.start_unit();
        }
        self.states[element].keep_effective(at, &mut values);
        if values == Values::default() {
            return Ok(());
        }
        if self.unit_events >= MAX_UNIT_EVENTS {
            return Err(Error::Refused(format!(
                "more than {MAX_UNIT_EVENTS} metadata events in unit {}; \
                 choose a smaller unit",
                self.unit
            )));
        }
        charge(&mut self.budget, 1, size_of::<Event>())?;
        self.unit_events += 1;
        let events = &mut self.records[element].events;
        // Before the event is applied: a state never holds one that is not kept.
        events.try_reserve(1).map_err(|_| out_of_memory())?;
        let event = Event { at, ramp, values };
        self.states[element].apply(&self.scene.programme.grid, &event);
        events.push(event);
        self.recent[element].add(at);
        Ok(())
    }

    /// Counts a statement that is not written, if that is because of its date.
    pub(crate) fn leave_out(&mut self, at: u64) {
        self.scene.after_end += u64::from(at >= self.scene.places.total());
    }

    /// Data of a source of the programme, to keep as it is (SM-8), in the order
    /// of that source. Its blocks follow the order of the units, and within one
    /// that of the calls: refused if dated in an earlier unit than data given
    /// before for the same source, since that order would be lost. Refused too
    /// if dated after the last sample: no unit can state that date.
    pub fn data(&mut self, source: usize, tag: &str, at: u64, bytes: &[u8]) -> Result<(), Error> {
        self.usable()?;
        if at >= self.scene.places.total() {
            return Err(Error::Refused(format!(
                "source data is dated at sample {at} and there are {} samples: \
                 it cannot be kept with its date",
                self.scene.places.total()
            )));
        }
        let Some(&latest) = self.latest_data.get(source) else {
            return Err(Error::Refused(format!(
                "data of source {source}; the programme has {}",
                self.latest_data.len()
            )));
        };
        let unit = self.scene.places.holding(at);
        if unit < self.scene.places.holding(latest) {
            return Err(Error::Refused(format!(
                "source data dated at sample {at} follows data dated at sample {latest}, \
                 in a later unit: their order would be lost; choose another unit size"
            )));
        }
        // The entry read back, in a list up to twice as long as needed; the
        // block here, likewise, with its framing and tag.
        charge(&mut self.budget, 2, size_of::<SourceData>())?;
        charge(&mut self.budget, 2, bytes.len() + tag.len() + 32)?;
        let mut payload = Vec::new();
        payload
            .try_reserve_exact(bytes.len() + tag.len() + 24)
            .map_err(|_| out_of_memory())?;
        put_uv(&mut payload, source as u64);
        put_str(&mut payload, tag);
        let start = self.scene.places.place(unit).map_or(0, |place| place.start);
        put_uv(&mut payload, at - start);
        payload.extend_from_slice(bytes);
        let blocks = &mut self.data[unit as usize];
        blocks
            .try_reserve(payload.len() + 16)
            .map_err(|_| out_of_memory())?;
        put_block(blocks, block::SOURCE, &payload);
        self.latest_data[source] = latest.max(at);
        Ok(())
    }

    /// The GAINS block of a unit.
    pub(crate) fn gains(&mut self, unit: u64, payload: &[u8]) -> Result<(), Error> {
        charge(&mut self.budget, 2, payload.len() + 16)?;
        let blocks = &mut self.data[unit as usize];
        blocks
            .try_reserve(payload.len() + 16)
            .map_err(|_| out_of_memory())?;
        put_block(blocks, block::GAINS, payload);
        Ok(())
    }

    pub fn finish(self) -> Result<Scene, Error> {
        Ok(self.finish_and_compare()?.0)
    }

    /// Also gives what is left of `same`.
    pub(crate) fn finish_and_compare(mut self) -> Result<(Scene, Vec<(usize, usize)>), Error> {
        self.end_unit()?;
        while self.unit + 1 < self.data.len() {
            self.unit += 1;
            self.start_unit();
            self.end_unit()?;
        }
        for (unit, data) in self.scene.units.iter_mut().zip(self.data) {
            unit.try_reserve_exact(data.len())
                .map_err(|_| out_of_memory())?;
            unit.extend(data);
        }
        self.scene.most_events = self.recent.iter().map(Recent::most).collect();
        Ok((self.scene, self.same))
    }

    /// Of the unit being filled. A stream without any sample has an empty one.
    fn place(&self) -> Place {
        let index = self.unit as u64;
        self.scene.places.place(index).unwrap_or(Place {
            index,
            start: self.scene.places.total(),
            count: 0,
        })
    }

    fn start_unit(&mut self) {
        self.unit_events = 0;
        let start = self.place().start;
        // A ramp that has ended may leave an element at its default values.
        for state in &mut self.states {
            state.settle(start);
        }
        let states = self.states.iter().cloned().enumerate();
        self.records = states
            .map(|(element, state)| Record {
                element,
                state,
                events: vec![],
            })
            .collect();
    }

    fn usable(&self) -> Result<(), Error> {
        if self.failed {
            return Err(Error::Refused(
                "an earlier refusal left the metadata incomplete".into(),
            ));
        }
        Ok(())
    }

    /// A failure is for good: the records of the unit are gone.
    fn end_unit(&mut self) -> Result<(), Error> {
        self.usable()?;
        self.failed = true;
        self.close_unit()?;
        self.failed = false;
        Ok(())
    }

    fn close_unit(&mut self) -> Result<(), Error> {
        let Place { start, count, .. } = self.place();
        let grid = &self.scene.programme.grid;
        // An element without a record has the default values throughout.
        let default = State::new(grid);
        let mut records = std::mem::take(&mut self.records);
        self.same.retain(|&(a, b)| {
            let (a, b) = (&records[a], &records[b]);
            a.state == b.state && a.events == b.events
        });
        records.retain(|r| r.state != default || !r.events.is_empty());
        let mut unit = Vec::new();
        if !records.is_empty() {
            charge(&mut self.budget, records.len(), size_of::<Record>())?;
            let payload = motion::write(&mut records, grid, start);
            // What is read back was charged already.
            let budget = &mut Budget::new(u64::MAX);
            match motion::read(&payload, self.states.len(), grid, start, count, budget) {
                Err(StreamError::OutOfMemory) => return Err(out_of_memory()),
                found => assert_eq!(
                    found.as_ref(),
                    Ok(&records),
                    "the motion of unit {} does not read back",
                    self.unit
                ),
            }
            charge(&mut self.budget, 2, payload.len() + 16)?;
            unit.try_reserve_exact(payload.len() + 16)
                .map_err(|_| out_of_memory())?;
            put_block(&mut unit, block::MOTION, &payload);
        }
        self.scene.units.push(unit);
        Ok(())
    }
}

fn charge(budget: &mut Budget, count: usize, size: usize) -> Result<(), Error> {
    budget.charge(count, size).map_err(|_| too_much())
}

fn too_much() -> Error {
    Error::Refused(
        "the metadata of the file needs more memory than is accepted; \
         split the file"
            .into(),
    )
}

fn out_of_memory() -> Error {
    Error::Refused("out of memory for the metadata".into())
}

/// A SOURCE block read back.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SourceData<'a> {
    /// Index in [`Programme::sources`].
    pub source: usize,
    pub tag: &'a str,
    /// Sample of the file.
    pub at: u64,
    pub bytes: &'a [u8],
}

impl<'a> SourceData<'a> {
    /// Of a unit of `length` samples that begins at `start`, in a file of
    /// `sources` sources.
    pub fn read(
        payload: &'a [u8],
        start: u64,
        length: usize,
        sources: usize,
    ) -> Result<Self, StreamError> {
        let mut reader = Reader::new(payload);
        let source = reader.uv()?;
        if source >= sources as u64 {
            return Err(StreamError::Invalid("data of an unknown source"));
        }
        Ok(SourceData {
            source: source as usize,
            tag: reader.str()?,
            at: start + reader.uv_within(0, length as u64 - 1)?,
            bytes: reader.rest(),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::motion::{Flat, Gain};
    use crate::programme::{Grid, Kind, SourceStream};

    fn programme() -> Programme {
        let grid = Grid {
            position: [31, 31, 15],
            size: 31,
            gain: 1,
            scalar: 32,
        };
        let mut programme = Programme::new(grid, vec![Kind::Object.into()]);
        programme.sources = vec![SourceStream::new(String::new(), false, 0..1)];
        programme
    }

    /// One object, in one unit longer than the events it is given.
    fn writer() -> SceneWriter {
        SceneWriter::new(programme(), 48_000, 1 << 21, 1 << 21).unwrap()
    }

    /// An event: the element goes on or off.
    fn toggle(writer: &mut SceneWriter, at: u64) -> Result<(), Error> {
        let mut values = Values::default();
        values.set(Flat::Active, at % 2);
        writer.state(0, at, 0, values)
    }

    fn refused<T>(result: Result<T, Error>) -> bool {
        matches!(result, Err(Error::Refused(r)) if r.contains("more memory"))
    }

    #[test]
    fn events_of_a_unit() {
        let mut writer = writer();
        for at in 0..MAX_UNIT_EVENTS {
            toggle(&mut writer, at).unwrap();
        }
        let refused = toggle(&mut writer, MAX_UNIT_EVENTS);
        assert!(matches!(refused, Err(Error::Refused(r)) if r.contains("smaller unit")));
    }

    #[test]
    fn memory_of_the_writer() {
        let within = |bytes, units| {
            let budget = Budget::new(bytes);
            SceneWriter::within(budget, programme(), 48_000, Units::new(1, units))
        };
        // The units alone.
        assert!(refused(within(10_000, 1000)));
        // A state set once is a record, without events, in every unit after.
        let mut writer = within(150_000, 1000).unwrap();
        toggle(&mut writer, 0).unwrap();
        assert!(refused(writer.finish()));
        // Events, and what changes nothing is not charged.
        let mut writer = within(1000, 1).unwrap();
        let mut values = Values::default();
        values.set(Flat::Active, 1);
        for _ in 0..1000 {
            writer.state(0, 0, 0, values.clone()).unwrap();
        }
        assert!(refused((0..10).try_for_each(|_| {
            toggle(&mut writer, 0)?;
            writer.state(0, 0, 0, values.clone())
        })));
        // Source data.
        let mut writer = within(1000, 1).unwrap();
        assert!(refused(writer.data(0, "t", 0, &[0; 1000])));
        // Gains.
        let mut writer = within(1000, 1).unwrap();
        assert!(refused(writer.gains(0, &[0; 1000])));
        let mut writer = within(10_000, 1).unwrap();
        assert!(refused((0..100).try_for_each(|_| writer.data(
            0,
            "t",
            0,
            &[]
        ))));
    }

    /// Whatever the budget, a writer that goes on after a refusal does not
    /// lose what it accepted.
    #[test]
    fn a_unit_that_cannot_be_closed() {
        let run = |budget| {
            let budget = Budget::new(budget);
            let mut writer =
                SceneWriter::within(budget, programme(), 48_000, Units::new(100, 200)).ok()?;
            // Off, then on: the unit ends at the default values.
            toggle(&mut writer, 0).ok()?;
            toggle(&mut writer, 1).ok()?;
            let next = toggle(&mut writer, 102);
            let closed = writer.unit == 1;
            if !closed {
                assert!(refused(next));
                let after = "incomplete";
                assert!(refusal(toggle(&mut writer, 103)).contains(after));
                assert!(refusal(writer.data(0, "t", 0, &[])).contains(after));
                assert!(refusal(writer.finish()).contains(after));
                return Some((closed, None));
            }
            Some((closed, writer.finish().ok()))
        };
        let whole = run(u64::MAX).unwrap().1.unwrap();
        assert!(!whole.units[0].is_empty());
        let mut failures = 0;
        for budget in 0..4000 {
            match run(budget) {
                Some((false, _)) => failures += 1,
                Some((true, Some(scene))) => assert_eq!(scene.units[0], whole.units[0]),
                _ => {}
            }
        }
        assert!(failures > 0);
    }

    fn refusal<T>(result: Result<T, Error>) -> String {
        match result {
            Err(Error::Refused(reason)) => reason,
            _ => panic!("not refused"),
        }
    }

    #[test]
    fn programmes_that_cannot_be_stated() {
        let new = |programme| SceneWriter::new(programme, 48_000, 10, 10);
        for (count, valid) in [(0, false), (1, true), (255, true), (256, false)] {
            let mut given = programme();
            given.elements = vec![Kind::Object.into(); count];
            assert_eq!(new(given).is_ok(), valid, "{count} elements");
        }
        for (denominator, valid) in [(0, false), (1 << 24, true), ((1 << 24) + 1, false)] {
            for place in 0..6 {
                let mut given = programme();
                let grid = &mut given.grid;
                let [x, y, z] = &mut grid.position;
                let fields = [x, y, z, &mut grid.size, &mut grid.gain, &mut grid.scalar];
                *fields.into_iter().nth(place).unwrap() = denominator;
                assert_eq!(new(given).is_ok(), valid, "{denominator} at {place}");
            }
        }
        let long = SceneWriter::new(programme(), 48_000, 1 << 30, (1 << 40) + 1);
        assert!(refusal(long).contains("2^40"));
    }

    #[test]
    fn statements_that_cannot_be_written() {
        let mut writer = SceneWriter::new(programme(), 48_000, 1000, 3000).unwrap();
        let set = |property, value| {
            let mut values = Values::default();
            values.set(property, value);
            values
        };
        let off = set(Flat::Active, 0);
        let bad = [
            Values {
                position: Some([62, 0, 0]),
                ..Values::default()
            },
            Values {
                size: Some([0, -1, 0]),
                ..Values::default()
            },
            Values {
                gain: Some(Gain::Level(128)),
                ..Values::default()
            },
            set(Flat::Active, 2),
            set(Flat::Importance, u64::MAX),
        ];
        writer.state(0, 1500, 0, off.clone()).unwrap();
        assert!(refusal(writer.state(1, 2500, 0, off.clone())).contains("element 1"));
        assert!(refusal(writer.state(0, 1499, 0, off.clone())).contains("after one"));
        assert!(refusal(writer.state(0, 2500, MAX_RAMP + 1, off.clone())).contains("ramp"));
        for values in bad {
            for at in [2500, 3000] {
                let refused = writer.state(0, at, 0, values.clone());
                assert!(refusal(refused).contains("out of range"), "{values:?}");
            }
        }
        // Nothing of what was refused is left.
        assert_eq!(writer.unit, 1);
        writer.state(0, 1500, MAX_RAMP, set(Flat::Snap, 1)).unwrap();
        assert_eq!(writer.finish().unwrap().after_end, 0);
    }

    /// Each source has an order of its own.
    #[test]
    fn data_of_several_sources() {
        let mut two = programme();
        two.sources.push(two.sources[0].clone());
        let mut writer = SceneWriter::new(two, 48_000, 1000, 3000).unwrap();
        writer.data(0, "t", 2500, b"last").unwrap();
        writer.data(1, "t", 1500, b"first").unwrap();
        assert!(refusal(writer.data(0, "t", 1500, &[])).contains("order would be lost"));
        assert!(refusal(writer.data(2, "t", 2999, &[])).contains("source 2"));
        writer.data(1, "t", 1000, &[]).unwrap();
        let scene = writer.finish().unwrap();
        assert!(scene.units[0].is_empty());
        for sources in [1, 2] {
            let read = SourceData::read(b"\x01\x01t\x05first", 1000, 6, sources);
            let expected = SourceData {
                source: 1,
                tag: "t",
                at: 1005,
                bytes: b"first",
            };
            assert_eq!(read.ok(), (sources == 2).then_some(expected));
        }
    }

    #[test]
    fn ramps_that_end_at_the_default() {
        let mut writer = SceneWriter::new(programme(), 48_000, 1000, 4000).unwrap();
        let at_x = |x| Values {
            position: Some([x, 0, 0]),
            size: Some([x, 0, 0]),
            gain: Some(Gain::Level(x)),
            ..Values::default()
        };
        writer.state(0, 0, 0, at_x(31)).unwrap();
        writer.state(0, 10, 50, at_x(0)).unwrap();
        let scene = writer.finish().unwrap();
        assert!(!scene.units[0].is_empty());
        assert!(scene.units[1..].iter().all(Vec::is_empty));
    }

    /// The figures of [`MAX_METADATA_BYTES`].
    #[test]
    fn memory_of_a_film() {
        // Three hours, two units a second, a message every 1536 samples.
        let (seconds, messages, elements) = (10_800, 337_500, 30);
        let units = 2 * seconds;
        let bytes = |events: usize| {
            events * (size_of::<Event>() + 2 * 32)
                + units * elements * (size_of::<Record>() + 2 * 256)
                + units * (2 * size_of::<Vec<u8>>() + size_of::<UnitMetadata>())
                // Source data at 15 kbit/s: the input, its blocks, the entries.
                + messages * 2 * (size_of::<SourceData>() + 32)
                + 3 * 2 * 1875 * seconds
        };
        let most = bytes(messages * elements) as u64;
        assert!(most < MAX_METADATA_BYTES * 9 / 10, "{most}");
        let usual = bytes(messages * elements * 6 / 100) as u64;
        assert!(usual < MAX_METADATA_BYTES / 4, "{usual}");
    }
}
