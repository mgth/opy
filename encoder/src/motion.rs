// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright 2026 The OPY format authors

//! The MOTION block (section 7): jumps and linear ramps, and the exact value
//! they give at every sample.
//!
//! Dates are samples from the start of the file here; the block counts them
//! from the start of its unit.

use crate::block::{self, put_sv, put_uv, Budget, Limit, Reader, StreamError};
use crate::programme::{put_sized, Grid};

/// Fixed point of 7.3.
const ONE: i64 = 1 << 30;
/// Longest ramp.
pub const MAX_RAMP: u32 = 1 << 28;
/// Most events of one MOTION block, about 230 MB once read: over 100 seconds of
/// 300 events every 1536 samples at 48 kHz.
pub const MAX_UNIT_EVENTS: u64 = 1 << 20;

const POSITION: usize = 0;
const GAIN: usize = 1;
const SIZE: usize = 2;
/// Bit of the first property that does not ramp.
const FIRST_FLAT: usize = 3;
const FLAT_COUNT: usize = 10;

/// The properties that do not ramp, bits 3 to 12 of `mask`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Flat {
    Active,
    Importance,
    Snap,
    Zones,
    Screen,
    Depth,
    Decorrelation,
    Divergence,
    Content,
    NoTrim,
}

/// Codes of the source, for the properties an event gives.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Values {
    pub position: Option<[i32; 3]>,
    pub gain: Option<Gain>,
    pub size: Option<[i32; 3]>,
    /// The others, by the number of their [`Flat`].
    pub flat: [Option<u64>; FLAT_COUNT],
}

impl Values {
    pub fn set(&mut self, property: Flat, value: u64) {
        self.flat[property as usize] = Some(value);
    }

    pub fn get(&self, property: Flat) -> Option<u64> {
        self.flat[property as usize]
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Gain {
    Silence,
    /// Code of the value in dB.
    Level(i32),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Event {
    pub at: u64,
    /// Samples; 0 is a jump.
    pub ramp: u32,
    pub values: Values,
}

/// A ramp under way.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Ramp<V> {
    /// Negative if the ramp began before the first sample of the file.
    start: i64,
    length: u32,
    from: V,
}

impl<V> Ramp<V> {
    /// Samples from the start of the ramp to `at`, which is not before it.
    fn elapsed(&self, at: u64) -> u64 {
        (at as i64 - self.start) as u64
    }
}

/// A property that ramps: the target it was last given, and the way there.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Track<T, V> {
    target: T,
    ramp: Option<Ramp<V>>,
}

impl<T, V> Track<T, V> {
    fn at_rest(target: T) -> Self {
        Track { target, ramp: None }
    }

    /// Forgets a ramp that has ended.
    fn settle(&mut self, at: u64) {
        if let Some(ramp) = &self.ramp {
            if ramp.elapsed(at) >= u64::from(ramp.length) {
                self.ramp = None;
            }
        }
    }
}

/// Level in dB and fade, both in fixed point.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Loudness {
    pub level: i64,
    pub fade: i64,
}

/// The fixed point of a gain code.
fn level(grid: &Grid, code: i32) -> i64 {
    fixed(code, 256 * i64::from(grid.gain))
}

impl Loudness {
    /// 7.3: a ramp that starts from silence takes the level of its target at
    /// once.
    fn take_level_from_silence(&mut self, grid: &Grid, target: Gain) {
        if let (0, Gain::Level(code)) = (self.fade, target) {
            self.level = level(grid, code);
        }
    }
}

/// Everything in force for one element.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct State {
    position: Track<[i32; 3], [i64; 3]>,
    gain: Track<Gain, Loudness>,
    size: Track<[i32; 3], [i64; 3]>,
    flat: [u64; FLAT_COUNT],
}

fn fixed(code: i32, denominator: i64) -> i64 {
    ((i64::from(code) << 31) + denominator).div_euclid(2 * denominator)
}

fn between(from: i64, to: i64, elapsed: u64, length: u32) -> i64 {
    // Up to 2^32 * 2^28 * 2.
    let length = i128::from(length);
    let run = i128::from(to - from) * i128::from(elapsed) * 2 + length;
    from + run.div_euclid(2 * length) as i64
}

fn point(track: &Track<[i32; 3], [i64; 3]>, denominators: [u32; 3], at: u64) -> [i64; 3] {
    std::array::from_fn(|i| {
        let to = fixed(track.target[i], i64::from(denominators[i]));
        match &track.ramp {
            Some(r) if r.elapsed(at) < u64::from(r.length) => {
                between(r.from[i], to, r.elapsed(at), r.length)
            }
            _ => to,
        }
    })
}

impl State {
    /// The default values of 7.1.
    pub fn new(grid: &Grid) -> State {
        let mut flat = [0; FLAT_COUNT];
        flat[Flat::Active as usize] = 1;
        flat[Flat::Importance as usize] = u64::from(grid.scalar);
        State {
            position: Track::at_rest([0; 3]),
            gain: Track::at_rest(Gain::Level(0)),
            size: Track::at_rest([0; 3]),
            flat,
        }
    }

    pub fn position(&self, grid: &Grid, at: u64) -> [i64; 3] {
        point(&self.position, grid.position, at)
    }

    pub fn size(&self, grid: &Grid, at: u64) -> [i64; 3] {
        point(&self.size, [grid.size; 3], at)
    }

    pub fn gain(&self, grid: &Grid, at: u64) -> Loudness {
        let ramp = self.gain.ramp.as_ref();
        let ramp = ramp.filter(|r| r.elapsed(at) < u64::from(r.length));
        let to = match self.gain.target {
            Gain::Level(code) => Loudness {
                level: level(grid, code),
                fade: ONE,
            },
            Gain::Silence => Loudness {
                level: ramp.map_or(0, |r| r.from.level),
                fade: 0,
            },
        };
        ramp.map_or(to, |r| Loudness {
            level: between(r.from.level, to.level, r.elapsed(at), r.length),
            fade: between(r.from.fade, to.fade, r.elapsed(at), r.length),
        })
    }

    /// Whether the gain still moves at `at`.
    pub(crate) fn gain_moves(&self, at: u64) -> bool {
        let ramp = self.gain.ramp.as_ref();
        ramp.is_some_and(|r| r.elapsed(at) < u64::from(r.length))
    }

    /// What the samples are multiplied by at `at` (7.3): nothing is heard of an
    /// element that is not active.
    pub(crate) fn amplitude(&self, grid: &Grid, at: u64) -> f64 {
        if self.flat(Flat::Active) == 0 {
            return 0.;
        }
        let Loudness { level, fade } = self.gain(grid, at);
        let [level, fade] = [level, fade].map(|v| v as f64 / ONE as f64);
        10f64.powf(level * 256. / 20.) * fade
    }

    /// Bounds of [`Self::amplitude`] from `from` to `last`, both counted, if nothing
    /// is stated in between. The lowest is exact; the highest may be too high where
    /// the fade and the level move against each other.
    pub(crate) fn amplitude_bounds(&self, grid: &Grid, from: u64, last: u64) -> [f64; 2] {
        // Each part goes one way only, and the logarithm of their product is concave:
        // the lowest is at an end.
        let ends = [from, last].map(|at| self.amplitude(grid, at));
        if self.flat(Flat::Active) == 0 {
            return ends;
        }
        let parts = [from, last].map(|at| self.gain(grid, at));
        let level = parts[0].level.max(parts[1].level) as f64 / ONE as f64;
        let fade = parts[0].fade.max(parts[1].fade) as f64 / ONE as f64;
        let high = 10f64.powf(level * 256. / 20.) * fade;
        [ends[0].min(ends[1]), high]
    }

    pub fn flat(&self, property: Flat) -> u64 {
        self.flat[property as usize]
    }

    /// Forgets the ramps that have ended at `at`.
    pub(crate) fn settle(&mut self, at: u64) {
        self.position.settle(at);
        self.gain.settle(at);
        self.size.settle(at);
    }

    /// Removes from `values`, stated at sample `at`, what changes nothing: a
    /// value already in force, unless a ramp towards it is under way, which
    /// the statement restarts. So in room coordinates, the only ones written
    /// here; a polar azimuth repeated at rest can go round again (7.3).
    pub fn keep_effective(&mut self, at: u64, values: &mut Values) {
        self.settle(at);
        let rests =
            |track: &Track<[i32; 3], _>, v: &[i32; 3]| track.ramp.is_none() && track.target == *v;
        values.position = values.position.filter(|v| !rests(&self.position, v));
        values.size = values.size.filter(|v| !rests(&self.size, v));
        values.gain = values
            .gain
            .filter(|v| self.gain.ramp.is_some() || self.gain.target != *v);
        for (value, current) in values.flat.iter_mut().zip(self.flat) {
            *value = value.filter(|&v| v != current);
        }
    }

    pub fn apply(&mut self, grid: &Grid, event: &Event) {
        let (at, values) = (event.at, &event.values);
        fn ramp<V>(event: &Event, from: V) -> Option<Ramp<V>> {
            (event.ramp > 0).then_some(Ramp {
                start: event.at as i64,
                length: event.ramp,
                from,
            })
        }
        if let Some(target) = values.position {
            let ramp = ramp(event, self.position(grid, at));
            self.position = Track { target, ramp };
        }
        if let Some(target) = values.size {
            let ramp = ramp(event, self.size(grid, at));
            self.size = Track { target, ramp };
        }
        if let Some(target) = values.gain {
            let mut from = self.gain(grid, at);
            from.take_level_from_silence(grid, target);
            let ramp = ramp(event, from);
            self.gain = Track { target, ramp };
        }
        for (current, value) in self.flat.iter_mut().zip(values.flat) {
            *current = value.unwrap_or(*current);
        }
    }
}

/// What a MOTION block says of one element.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Record {
    pub element: usize,
    /// In force just before the first sample of the unit.
    pub state: State,
    pub events: Vec<Event>,
}

/// The payload of the MOTION block of the unit that starts at sample `start`.
pub fn write(records: &mut [Record], grid: &Grid, start: u64) -> Vec<u8> {
    let mut out = vec![];
    put_uv(&mut out, records.len() as u64);
    for record in records {
        let mut body = vec![];
        record.state.settle(start);
        put_sized(&mut body, &write_state(&record.state, grid, start));
        put_uv(&mut body, record.events.len() as u64);
        let mut previous = start;
        for event in &record.events {
            let mut field = vec![];
            put_uv(&mut field, event.at - previous);
            put_uv(&mut field, u64::from(event.ramp));
            put_values(&mut field, &event.values);
            put_sized(&mut body, &field);
            previous = event.at;
        }
        put_uv(&mut out, record.element as u64);
        put_sized(&mut out, &body);
    }
    out
}

fn put_position(out: &mut Vec<u8>, codes: [i32; 3]) {
    codes.iter().for_each(|&c| put_sv(out, i64::from(c)));
}

fn put_size(out: &mut Vec<u8>, codes: [i32; 3]) {
    codes.iter().for_each(|&c| put_uv(out, c as u64));
}

fn put_gain(out: &mut Vec<u8>, gain: Gain) {
    match gain {
        Gain::Silence => put_uv(out, 0),
        Gain::Level(code) => {
            put_uv(out, block::signed_code(i64::from(code)) + 1);
        }
    }
}

fn put_values(out: &mut Vec<u8>, values: &Values) {
    let mut mask = 0;
    let mut mark = |bit: usize, present: bool| mask |= u64::from(present) << bit;
    mark(POSITION, values.position.is_some());
    mark(GAIN, values.gain.is_some());
    mark(SIZE, values.size.is_some());
    for (i, value) in values.flat.iter().enumerate() {
        mark(FIRST_FLAT + i, value.is_some());
    }
    put_uv(out, mask);
    if let Some(codes) = values.position {
        put_position(out, codes);
    }
    if let Some(gain) = values.gain {
        put_gain(out, gain);
    }
    if let Some(codes) = values.size {
        put_size(out, codes);
    }
    for &value in values.flat.iter().flatten() {
        put_uv(out, value);
    }
}

/// 7.2, for a state whose ended ramps are forgotten.
fn write_state(state: &State, grid: &Grid, start: u64) -> Vec<u8> {
    let default = State::new(grid);
    let ramping = [
        state.position.ramp.is_some(),
        state.gain.ramp.is_some(),
        state.size.ramp.is_some(),
    ];
    let differs = [
        state.position != default.position,
        state.gain != default.gain,
        state.size != default.size,
    ];
    let bits = |set: &[bool]| (0..).zip(set).map(|(i, &b)| u64::from(b) << i).sum::<u64>();
    let mut mask = bits(&differs);
    for i in 0..FLAT_COUNT {
        mask |= u64::from(state.flat[i] != default.flat[i]) << (FIRST_FLAT + i);
    }
    let mut out = vec![];
    put_uv(&mut out, mask);
    put_uv(&mut out, bits(&ramping));
    let put_progress = |out: &mut Vec<u8>, elapsed: u64, length: u32| {
        put_uv(out, elapsed);
        put_uv(out, u64::from(length));
    };
    if differs[POSITION] {
        put_position(&mut out, state.position.target);
        if let Some(ramp) = &state.position.ramp {
            put_progress(&mut out, ramp.elapsed(start), ramp.length);
            ramp.from.iter().for_each(|&v| put_sv(&mut out, v));
        }
    }
    if differs[GAIN] {
        put_gain(&mut out, state.gain.target);
        if let Some(ramp) = &state.gain.ramp {
            put_progress(&mut out, ramp.elapsed(start), ramp.length);
            put_sv(&mut out, ramp.from.level);
            put_uv(&mut out, ramp.from.fade as u64);
        }
    }
    if differs[SIZE] {
        put_size(&mut out, state.size.target);
        if let Some(ramp) = &state.size.ramp {
            put_progress(&mut out, ramp.elapsed(start), ramp.length);
            ramp.from.iter().for_each(|&v| put_sv(&mut out, v));
        }
    }
    for i in 0..FLAT_COUNT {
        if state.flat[i] != default.flat[i] {
            put_uv(&mut out, state.flat[i]);
        }
    }
    out
}

/// Reads the payload of a MOTION block back. At most [`MAX_UNIT_EVENTS`], and
/// the records and events are charged to `budget`.
pub fn read(
    payload: &[u8],
    elements: usize,
    grid: &Grid,
    start: u64,
    length: usize,
    budget: &mut Budget,
) -> Result<Vec<Record>, StreamError> {
    let mut reader = Reader::new(payload);
    let count = reader.uv_within(0, elements as u64)?;
    let mut seen = vec![false; elements];
    let mut room = MAX_UNIT_EVENTS;
    let count = count as usize;
    budget.charge(count, size_of::<Record>())?;
    let mut records = Vec::new();
    records
        .try_reserve_exact(count)
        .map_err(|_| StreamError::OutOfMemory)?;
    for _ in 0..count {
        let element = reader.uv_within(0, elements as u64 - 1)? as usize;
        if std::mem::replace(&mut seen[element], true) {
            return Err(StreamError::Invalid("element given twice"));
        }
        let mut body = reader.sized()?;
        let state = read_state(body.sized()?, grid, start)?;
        let mut at = start;
        let stated = body.uv()?;
        room = room
            .checked_sub(stated)
            .ok_or(StreamError::LimitExceeded(Limit::UnitEvents))?;
        // An event takes at least 4 bytes.
        if stated > body.rest().len() as u64 / 4 {
            return Err(StreamError::Invalid("truncated"));
        }
        let stated = stated as usize;
        budget.charge(stated, size_of::<Event>())?;
        let mut events = Vec::new();
        events
            .try_reserve_exact(stated)
            .map_err(|_| StreamError::OutOfMemory)?;
        for _ in 0..stated {
            let mut field = body.sized()?;
            at += field.uv_within(0, start + length as u64 - 1 - at)?;
            let ramp = field.uv_within(0, u64::from(MAX_RAMP))? as u32;
            let mask = field.uv()?;
            let values = read_values(&mut field, grid, mask, |_, _| Ok(()))?;
            events.push(Event { at, ramp, values });
        }
        records.push(Record {
            element,
            state,
            events,
        });
    }
    Ok(records)
}

/// Whether a MOTION block of `grid` can state `values`: whether they read back.
pub(crate) fn can_state(values: &Values, grid: &Grid) -> bool {
    let mut out = vec![];
    put_values(&mut out, values);
    let mut reader = Reader::new(&out);
    let found = reader
        .uv()
        .and_then(|mask| read_values(&mut reader, grid, mask, |_, _| Ok(())));
    found.as_ref() == Ok(values)
}

/// Reads the values of `mask`, checks their ranges (6.1, 7.1), and after each
/// one reads what `more` reads.
fn read_values(
    reader: &mut Reader,
    grid: &Grid,
    mask: u64,
    mut more: impl FnMut(&mut Reader, usize) -> Result<(), StreamError>,
) -> Result<Values, StreamError> {
    // A code whose magnitude is below `limit`, at most 2^31.
    let code = |v: i64, limit: i64| {
        if v.unsigned_abs() < limit as u64 {
            Ok(v as i32)
        } else {
            Err(StreamError::Invalid("value out of range"))
        }
    };
    let twice = |denominator: u32| 2 * i64::from(denominator);
    let mut values = Values::default();
    if mask >> POSITION & 1 == 1 {
        let mut next = |i: usize| code(reader.sv()?, twice(grid.position[i]));
        values.position = Some([next(0)?, next(1)?, next(2)?]);
        more(reader, POSITION)?;
    }
    if mask >> GAIN & 1 == 1 {
        let limit = 128 * i64::from(grid.gain);
        // Below 2^62.
        let next = reader.uv()?;
        values.gain = Some(match next {
            0 => Gain::Silence,
            v if v % 2 == 1 => Gain::Level(code((v / 2) as i64, limit)?),
            v => Gain::Level(code(-((v / 2) as i64), limit)?),
        });
        more(reader, GAIN)?;
    }
    if mask >> SIZE & 1 == 1 {
        let mut next = || code(reader.uv()? as i64, twice(grid.size));
        values.size = Some([next()?, next()?, next()?]);
        more(reader, SIZE)?;
    }
    let flags = [Flat::Active, Flat::Snap, Flat::NoTrim].map(|f| f as usize);
    for (i, value) in values.flat.iter_mut().enumerate() {
        if mask >> (FIRST_FLAT + i) & 1 == 1 {
            let most = if flags.contains(&i) { 1 } else { u64::MAX };
            *value = Some(reader.uv_within(0, most)?);
        }
    }
    Ok(values)
}

/// A fixed-point value of the stream (7.3).
fn read_fixed(reader: &mut Reader) -> Result<i64, StreamError> {
    let value = reader.sv()?;
    if value.unsigned_abs() < 1 << 31 {
        Ok(value)
    } else {
        Err(StreamError::Invalid("value out of range"))
    }
}

fn read_state(mut reader: Reader, grid: &Grid, start: u64) -> Result<State, StreamError> {
    let mask = reader.uv()?;
    let ramping = reader.uv()?;
    // Bits 3 to 12 never ramp; those above are extensions, skipped.
    if ramping & !mask != 0 || ramping & 0x1FF8 != 0 {
        return Err(StreamError::Invalid("ramp of a property not given"));
    }
    let mut points = [None; 3];
    let mut loudness = None;
    let values = read_values(&mut reader, grid, mask, |reader, property| {
        if ramping >> property & 1 == 0 {
            return Ok(());
        }
        // The ramp may have begun before the file.
        let elapsed = reader.uv_within(0, u64::from(MAX_RAMP) - 1)?;
        let length = reader.uv_within(elapsed + 1, u64::from(MAX_RAMP))? as u32;
        let start = start as i64 - elapsed as i64;
        if property == GAIN {
            let level = read_fixed(reader)?;
            let fade = reader.uv_within(0, ONE as u64)? as i64;
            let from = Loudness { level, fade };
            loudness = Some(Ramp {
                start,
                length,
                from,
            });
        } else {
            let from = [
                read_fixed(reader)?,
                read_fixed(reader)?,
                read_fixed(reader)?,
            ];
            points[property] = Some(Ramp {
                start,
                length,
                from,
            });
        }
        Ok(())
    })?;
    let mut state = State::new(grid);
    if let Some(target) = values.position {
        let ramp = points[POSITION];
        state.position = Track { target, ramp };
    }
    if let Some(target) = values.gain {
        let mut ramp: Option<Ramp<Loudness>> = loudness;
        if let Some(ramp) = &mut ramp {
            ramp.from.take_level_from_silence(grid, target);
        }
        state.gain = Track { target, ramp };
    }
    if let Some(target) = values.size {
        let ramp = points[SIZE];
        state.size = Track { target, ramp };
    }
    for (current, value) in state.flat.iter_mut().zip(values.flat) {
        *current = value.unwrap_or(*current);
    }
    Ok(state)
}

#[cfg(test)]
mod tests {
    use super::*;

    const GRID: Grid = Grid {
        position: [31, 31, 15],
        size: 31,
        gain: 1,
        scalar: 32,
    };

    /// A block with one record of element 0: this state, and one event on the
    /// first sample of the unit, or none.
    fn block(state: &[u8], event: Option<&[u8]>) -> Vec<u8> {
        let mut body = vec![];
        put_sized(&mut body, state);
        put_uv(&mut body, u64::from(event.is_some()));
        if let Some(event) = event {
            put_sized(&mut body, &[&[0, 0], event].concat());
        }
        let mut out = vec![1, 0];
        put_sized(&mut out, &body);
        out
    }

    fn uvs(values: &[u64]) -> Vec<u8> {
        let mut out = vec![];
        values.iter().for_each(|&v| put_uv(&mut out, v));
        out
    }

    fn sv(value: i64) -> u64 {
        block::signed_code(value)
    }

    fn read_all(payload: &[u8], start: u64) -> Result<Vec<Record>, StreamError> {
        let budget = &mut Budget::new(u64::MAX);
        read(payload, 1, &GRID, start, 1000, budget)
    }

    fn read_one(payload: &[u8]) -> Result<Record, StreamError> {
        Ok(read_all(payload, 1000)?.remove(0))
    }

    /// The mask and values of an event are also those of a state at rest.
    #[test]
    fn value_ranges() {
        let gain = |code: i64| sv(code) + 1;
        let good: [&[u64]; 8] = [
            &[1, sv(61), sv(-61), sv(29)],
            &[2, gain(127)],
            &[2, gain(-127)],
            &[4, 61, 0, 61],
            &[8 | 32 | 4096, 1, 1, 0],
            &[16, u64::from(u32::MAX) + 1],
            &[64 | 1024, (1 << 63) - 1, 1 << 40],
            &[2048, 3],
        ];
        let bad: [&[u64]; 10] = [
            &[1, sv(62), 0, 0],
            &[1, 0, sv(-62), 0],
            &[1, 0, 0, sv(30)],
            &[2, gain(128)],
            &[2, gain(-128)],
            &[4, 0, 62, 0],
            &[4, 0, 0, (1 << 63) - 1],
            &[8, 2],
            &[32, 2],
            &[4096, 2],
        ];
        for (values, valid) in good
            .iter()
            .map(|v| (v, true))
            .chain(bad.iter().map(|v| (v, false)))
        {
            let event = uvs(values);
            let state = uvs(&[&[values[0], 0], &values[1..]].concat());
            let in_event = read_one(&block(&[0, 0], Some(&event)));
            let in_state = read_one(&block(&state, None));
            assert_eq!(in_event.is_ok(), valid, "event {values:?}");
            assert_eq!(in_state.is_ok(), valid, "state {values:?}");
        }
        let record = read_one(&block(&[0, 0], Some(&uvs(&[16, 1 << 40])))).unwrap();
        assert_eq!(record.events[0].values.get(Flat::Importance), Some(1 << 40));
    }

    #[test]
    fn fixed_point_origins() {
        let most = (1i64 << 31) - 1;
        for (origin, valid) in [(most, true), (-most, true), (most + 1, false)] {
            // Position, size, then the level of a gain, one sample into ramps.
            for state in [
                uvs(&[1, 1, 0, 0, 0, 1, 4, sv(origin), 0, 0]),
                uvs(&[4, 4, 0, 0, 0, 1, 4, 0, 0, sv(-origin)]),
                uvs(&[2, 2, 1, 1, 4, sv(origin), 1]),
            ] {
                assert_eq!(read_one(&block(&state, None)).is_ok(), valid, "{origin}");
            }
        }
    }

    /// 7.2: a ramping property is in the mask and is not one of bits 3 to 12;
    /// the values of unknown bits come last and are skipped.
    #[test]
    fn unknown_ramping_properties() {
        let unknown = 1 << 40;
        let state = uvs(&[8 | unknown, unknown, 0, 1, 2, 3]);
        let record = read_one(&block(&state, None)).unwrap();
        assert_eq!(record.state.flat(Flat::Active), 0);
        for state in [
            uvs(&[8, 8, 0]),
            uvs(&[4096, 4096, 1]),
            uvs(&[8, unknown, 0]),
        ] {
            assert!(read_one(&block(&state, None)).is_err(), "{state:?}");
        }
    }

    /// 7.2: elapsed is below total, wherever the file starts.
    #[test]
    fn ramps_older_than_the_file() {
        // Position, gain and size, 5 samples into ramps of 10, from 0 or
        // silence.
        let state = uvs(&[
            7,
            7,
            sv(62 / 2),
            0,
            0,
            5,
            10,
            0,
            0,
            0,
            1,
            5,
            10,
            0,
            0,
            31,
            0,
            0,
            5,
            10,
            0,
            0,
            0,
        ]);
        let record = read_all(&block(&state, None), 0).unwrap().remove(0);
        let state = record.state;
        assert_eq!(state.position(&GRID, 0), [ONE / 2, 0, 0]);
        assert_eq!(state.gain(&GRID, 0).fade, ONE / 2);
        assert_eq!(state.size(&GRID, 0), [ONE / 2, 0, 0]);
        assert_eq!(state.gain(&GRID, 5).fade, ONE);
        // Written again, it is the same.
        let mut records = [Record {
            element: 0,
            state,
            events: vec![],
        }];
        let again = write(&mut records, &GRID, 0);
        assert_eq!(read_all(&again, 0).unwrap()[..], records);
        for (elapsed, total) in [(10, 10), (1 << 28, 1 << 28)] {
            let state = uvs(&[4, 4, 0, 0, 0, elapsed, total, 0, 0, 0]);
            assert!(read_one(&block(&state, None)).is_err(), "{elapsed}");
        }
    }

    /// The number of events is refused before they are read.
    #[test]
    fn too_many_events() {
        let mut body = vec![];
        put_sized(&mut body, &[0, 0]);
        put_uv(&mut body, MAX_UNIT_EVENTS + 1);
        let mut payload = vec![1, 0];
        put_sized(&mut payload, &body);
        let refused = Err(StreamError::LimitExceeded(Limit::UnitEvents));
        assert_eq!(read_one(&payload), refused);
    }

    /// 7.2: whatever level a ramp from silence states, the target's is used.
    #[test]
    fn gain_from_silence_in_a_state() {
        let target = sv(-6) + 1;
        for stated in [0, 1 << 22, -40 << 22] {
            let state = uvs(&[2, 2, target, 1, 4, sv(stated), 0]);
            let record = read_one(&block(&state, None)).unwrap();
            let gain = record.state.gain(&GRID, 1000);
            assert_eq!((gain.level, gain.fade), (-6 << 22, ONE / 4), "{stated}");
        }
    }
}
