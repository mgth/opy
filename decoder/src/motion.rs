// SPDX-License-Identifier: Apache-2.0
// Copyright 2026 The OPY format authors

//! Section 7: MOTION. Everything is read in place: following the elements
//! allocates nothing (PL-2).

use crate::blocks::Fields;
use crate::curves::{CurveCursor, Curves, Property};
use crate::programme::{Grid, Programme, System};
use crate::{Elements, Error};

/// 1.0, a full turn, or 256 dB, in the fixed point of 7.3.
pub const ONE: i64 = 1 << 30;

/// Longest ramp or curve, in samples.
pub(crate) const LONGEST: u64 = 1 << 28;

const MOTION: Error = Error::InvalidMetadata("MOTION");

/// A gain as the source states it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum GainCode {
    /// No sound at all.
    Silence,
    /// The code of a value in dB.
    Level(i64),
}

/// Codes of the properties set by an event; `None` for those left alone. A
/// value is code / denominator, see [`Grid`].
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
#[allow(missing_docs)]
pub struct Codes {
    pub position: Option<[i64; 3]>,
    pub gain: Option<GainCode>,
    pub size: Option<[i64; 3]>,
    pub active: Option<bool>,
    pub importance: Option<u64>,
    pub snap: Option<bool>,
    pub zones: Option<u64>,
    pub screen: Option<u64>,
    pub depth: Option<u64>,
    pub decorrelation: Option<u64>,
    pub divergence: Option<u64>,
    pub content: Option<u64>,
    pub no_trim: Option<bool>,
}

/// An event of 7.1.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Event {
    /// Sample of the unit at which it applies.
    pub time: usize,
    /// Samples.
    pub ramp: u32,
    /// The new targets.
    pub codes: Codes,
}

/// A gain in the fixed point of 7.3. The level is in dB, [`ONE`] standing for
/// 256 dB. In real numbers, the amplitude is
/// `10^(level * 256 / 2^30 / 20) * fade / 2^30`:
///
/// ```
/// use opy_decoder::{Gain, ONE};
/// let amplitude = |gain: Gain| {
///     let decibels = gain.level as f64 * 256.0 / ONE as f64;
///     10f64.powf(decibels / 20.0) * gain.fade as f64 / ONE as f64
/// };
/// let minus_six = Gain { level: -6 * ONE / 256, fade: ONE };
/// assert!((amplitude(minus_six) - 0.501187).abs() < 1e-6);
/// ```
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[allow(missing_docs)]
pub struct Gain {
    pub level: i64,
    pub fade: i64,
}

/// The properties of an element at one sample. `position` and `size` are in
/// the fixed point of 7.3; the scalars are codes over [`Grid::scalar`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[allow(missing_docs)]
pub struct Values {
    pub position: [i64; 3],
    pub gain: Gain,
    pub size: [i64; 3],
    pub active: bool,
    pub importance: u64,
    pub snap: bool,
    pub zones: u64,
    pub screen: u64,
    pub depth: u64,
    pub decorrelation: u64,
    pub divergence: u64,
    pub content: u64,
    pub no_trim: bool,
}

/// Where a position or a size is going, seen from one sample.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Heading {
    /// The target, in the fixed point of 7.3. During a ramp, an azimuth is
    /// not reduced: it tells the way round.
    pub target: [i64; 3],
    /// Samples left before the target is reached; 0 at rest.
    pub left: u32,
}

/// A code in the fixed point of 7.3. `code` is below 2^31 in absolute value,
/// and the denominator at most 2^32.
fn fixed(code: i64, denominator: i64) -> i64 {
    (code * (1 << 31) + denominator).div_euclid(2 * denominator)
}

/// Brings an azimuth back to -1/2 (included) to 1/2 (excluded).
pub(crate) fn reduce(system: System, mut position: [i64; 3]) -> [i64; 3] {
    if system == System::Polar {
        position[0] = (position[0] + ONE / 2).rem_euclid(ONE) - ONE / 2;
    }
    position
}

/// A ramp of 7.3, or a value at rest if `length` is 0.
#[derive(Debug, Clone, Copy)]
struct Ramp<const N: usize> {
    from: [i64; N],
    to: [i64; N],
    /// First sample, from the start of the unit; it may be negative.
    begin: i64,
    length: i64,
}

impl<const N: usize> Ramp<N> {
    fn at_rest(to: [i64; N]) -> Self {
        Ramp { from: to, to, begin: 0, length: 0 }
    }

    /// The value at `t`, or `None` once the ramp has ended.
    fn under_way(&self, t: i64) -> Option<[i64; N]> {
        let tau = t - self.begin;
        if tau >= self.length {
            return None;
        }
        // Values are below 2^31, tau and the length at most 2^28.
        Some(core::array::from_fn(|i| {
            let (from, to) = (self.from[i], self.to[i]);
            from + ((to - from) * tau * 2 + self.length).div_euclid(2 * self.length)
        }))
    }

    /// Samples left at `t`, at most 2^28.
    fn left(&self, t: i64) -> u32 {
        (self.begin + self.length - t).max(0) as u32
    }
}

/// A ramp under way at the start of a unit, as written.
#[derive(Debug, Clone, Copy)]
struct Underway<const N: usize> {
    elapsed: i64,
    total: i64,
    from: [i64; N],
}

impl<const N: usize> Underway<N> {
    fn read(
        fields: &mut Fields,
        ramping: bool,
        from: impl FnOnce(&mut Fields) -> Result<[i64; N], Error>,
    ) -> Result<Option<Self>, Error> {
        if !ramping {
            return Ok(None);
        }
        let elapsed = fields.uv()?;
        let total = fields.uv()?;
        if elapsed >= total || total > LONGEST {
            return Err(MOTION);
        }
        Ok(Some(Underway { elapsed: elapsed as i64, total: total as i64, from: from(fields)? }))
    }

    fn to(self, to: [i64; N]) -> Ramp<N> {
        Ramp { from: self.from, to, begin: -self.elapsed, length: self.total }
    }
}

/// What follows `mask`: the codes, and in a state the ramps under way.
#[derive(Clone, Copy)]
struct Targets {
    codes: Codes,
    position: Option<Underway<3>>,
    gain: Option<Underway<2>>,
    size: Option<Underway<3>>,
}

impl Targets {
    /// `ramping` is 0 in an event. Values of unknown bits come after those
    /// read here.
    fn read(fields: &mut Fields, mask: u64, ramping: u64, grid: &Grid) -> Result<Self, Error> {
        let has = |bit: u32| mask >> bit & 1 != 0;
        let ramps = |bit: u32| ramping >> bit & 1 != 0;
        let three = |fields: &mut Fields| {
            Ok([fields.fixed(MOTION)?, fields.fixed(MOTION)?, fields.fixed(MOTION)?])
        };
        let mut codes = Codes::default();
        let (mut position, mut gain, mut size) = (None, None, None);
        if has(0) {
            let mut code = [0; 3];
            for (code, &denominator) in code.iter_mut().zip(&grid.position) {
                *code = bounded(fields.sv()?, 2, denominator)?;
            }
            codes.position = Some(code);
            position = Underway::read(fields, ramps(0), three)?;
        }
        if has(1) {
            codes.gain = Some(match fields.uv()? {
                0 => GainCode::Silence,
                code => GainCode::Level(bounded(Fields::signed(code - 1), 128, grid.gain)?),
            });
            gain = Underway::read(fields, ramps(1), |fields| {
                let level = fields.fixed(MOTION)?;
                match fields.uv()? {
                    fade if fade <= ONE as u64 => Ok([level, fade as i64]),
                    _ => Err(MOTION),
                }
            })?;
        }
        if has(2) {
            let mut code = [0; 3];
            for code in &mut code {
                let written = i64::try_from(fields.uv()?).map_err(|_| MOTION)?;
                *code = bounded(written, 2, grid.size)?;
            }
            codes.size = Some(code);
            size = Underway::read(fields, ramps(2), three)?;
        }
        let flag = |fields: &mut Fields, bit| match has(bit) {
            true => fields.flag(MOTION).map(Some),
            false => Ok(None),
        };
        let number = |fields: &mut Fields, bit| match has(bit) {
            true => fields.uv().map(Some),
            false => Ok(None),
        };
        codes.active = flag(fields, 3)?;
        codes.importance = number(fields, 4)?;
        codes.snap = flag(fields, 5)?;
        codes.zones = number(fields, 6)?;
        codes.screen = number(fields, 7)?;
        codes.depth = number(fields, 8)?;
        codes.decorrelation = number(fields, 9)?;
        codes.divergence = number(fields, 10)?;
        codes.content = number(fields, 11)?;
        codes.no_trim = flag(fields, 12)?;
        Ok(Targets { codes, position, gain, size })
    }

    fn read_state(fields: &mut Fields, grid: &Grid) -> Result<Self, Error> {
        let mask = fields.uv()?;
        let ramping = fields.uv()?;
        // A ramping property is in the mask, and bits 3 to 12 never ramp.
        if ramping & !mask != 0 || ramping & 0x1FF8 != 0 {
            return Err(MOTION);
        }
        Self::read(fields, mask, ramping, grid)
    }
}

/// `code`, if its value is below `limit` in absolute value.
fn bounded(code: i64, limit: u64, denominator: u32) -> Result<i64, Error> {
    if code.unsigned_abs() < limit * u64::from(denominator) {
        Ok(code)
    } else {
        Err(MOTION)
    }
}

/// The events of a record, in time order.
#[derive(Debug, Clone)]
pub struct Events<'a> {
    fields: Fields<'a>,
    left: u64,
    time: u64,
    count: usize,
    grid: Grid,
}

impl Events<'_> {
    fn read(&mut self) -> Result<Option<Event>, Error> {
        if self.left == 0 {
            return Ok(None);
        }
        let mut fields = self.fields.sized()?;
        let time = self.time.checked_add(fields.uv()?).filter(|&time| time < self.count as u64);
        let time = time.ok_or(MOTION)?;
        let ramp = fields.uv()?;
        if ramp > LONGEST {
            return Err(MOTION);
        }
        let mask = fields.uv()?;
        let codes = Targets::read(&mut fields, mask, 0, &self.grid)?.codes;
        self.left -= 1;
        self.time = time;
        Ok(Some(Event { time: time as usize, ramp: ramp as u32, codes }))
    }
}

impl Iterator for Events<'_> {
    type Item = Event;

    fn next(&mut self) -> Option<Event> {
        self.read().ok().flatten() // no error: `Motion::parse` has read it all
    }
}

/// A MOTION block, entirely checked.
#[derive(Debug, Clone, Copy)]
pub struct Motion<'a, 'p> {
    records: &'a [u8],
    record_count: u64,
    /// Samples in the unit, K.
    count: usize,
    programme: &'p Programme<'p>,
}

/// The parts of a record.
struct Record<'a> {
    element: usize,
    state: Targets,
    events: Events<'a>,
}

impl<'a, 'p> Motion<'a, 'p> {
    /// Reads the payload of a MOTION block in a unit of `count` samples. The bounds
    /// of a level are checked by [`Unit::motion`](crate::Unit::motion).
    /// Without a payload, every element keeps its default values.
    pub fn parse(
        payload: Option<&'a [u8]>,
        count: usize,
        programme: &'p Programme<'p>,
    ) -> Result<Self, Error> {
        let mut fields = Fields::new(payload.unwrap_or(&[0]));
        let record_count = fields.uv()?;
        let motion = Motion { records: fields.rest(), record_count, count, programme };
        let mut seen = [false; 255];
        for _ in 0..record_count {
            let mut record = motion.record(&mut fields)?;
            if core::mem::replace(&mut seen[record.element], true) {
                return Err(MOTION);
            }
            while record.events.read()?.is_some() {}
        }
        Ok(motion)
    }

    fn record(&self, fields: &mut Fields<'a>) -> Result<Record<'a>, Error> {
        let element = fields.element(self.programme.elements.len())?;
        let grid = *self.programme.grid_of(element).ok_or(MOTION)?;
        let mut fields = fields.sized()?;
        let state = Targets::read_state(&mut fields.sized()?, &grid)?;
        let left = fields.uv()?;
        let events = Events { fields, left, time: 0, count: self.count, grid };
        Ok(Record { element, state, events })
    }

    fn find(&self, element: usize) -> Option<Record<'a>> {
        let mut fields = Fields::new(self.records);
        (0..self.record_count)
            .map_while(|_| self.record(&mut fields).ok())
            .find(|record| record.element == element)
    }

    /// The largest number of events of one of these elements.
    pub(crate) fn most_events(&self, counted: &Elements) -> u64 {
        let mut fields = Fields::new(self.records);
        let records = (0..self.record_count).map_while(|_| self.record(&mut fields).ok());
        let records = records.filter(|record| counted.holds(record.element));
        records.map(|record| record.events.left).max().unwrap_or(0)
    }

    /// The events of an element, for a transcoder. The state at the start of
    /// the unit is not one of them.
    pub fn events(&self, element: usize) -> Option<Events<'a>> {
        self.find(element).map(|record| record.events)
    }

    /// Follows the base ramps of an element: all that a simple player needs.
    /// `None` if there is no such element.
    pub fn track(&self, element: usize) -> Option<Track<'a>> {
        let grid = *self.programme.grid_of(element)?;
        let mut track = Track::new(grid);
        if let Some(record) = self.find(element) {
            track.load(&record.state);
            track.events = Some(record.events);
            track.step();
        }
        Some(track)
    }

    /// Follows an element with its curves (section 8). It looks for them from the first
    /// curve of the unit: following every element takes a time that grows with the
    /// number of elements times that of curves.
    pub fn track_with_curves(&self, element: usize, curves: &Curves<'a>) -> Option<Track<'a>> {
        let mut track = self.track(element)?;
        track.curves = Some(
            [Property::Position, Property::Gain, Property::Size]
                .map(|property| curves.cursor(element, property)),
        );
        Some(track)
    }
}

/// Gives the values of an element, sample after sample, within a unit.
#[derive(Debug, Clone)]
pub struct Track<'a> {
    grid: Grid,
    position: Ramp<3>,
    gain: Ramp<2>,
    size: Ramp<3>,
    /// The properties that do not ramp; the three others are not up to date.
    values: Values,
    events: Option<Events<'a>>,
    next: Option<Event>,
    /// Of position, gain and size.
    curves: Option<[CurveCursor<'a>; 3]>,
}

impl Track<'_> {
    /// The default values of 7.1.
    fn new(grid: Grid) -> Self {
        let position = match grid.system {
            System::Cartesian => [0, 0, 0],
            System::Polar => [0, 0, ONE],
        };
        Track {
            grid,
            position: Ramp::at_rest(position),
            gain: Ramp::at_rest([0, ONE]),
            size: Ramp::at_rest([0; 3]),
            values: Values {
                position,
                gain: Gain { level: 0, fade: ONE },
                size: [0; 3],
                active: true,
                importance: u64::from(grid.scalar),
                snap: false,
                zones: 0,
                screen: 0,
                depth: 0,
                decorrelation: 0,
                divergence: 0,
                content: 0,
                no_trim: false,
            },
            events: None,
            next: None,
            curves: None,
        }
    }

    /// 7.2
    fn load(&mut self, state: &Targets) {
        self.set(&state.codes, 0, 0);
        if let Some(underway) = state.position {
            self.position = underway.to(self.position.to);
        }
        if let (Some(underway), Some(code)) = (state.gain, state.codes.gain) {
            self.gain = self.gain_ramp(code, underway.from, -underway.elapsed, underway.total);
        }
        if let Some(underway) = state.size {
            self.size = underway.to(self.size.to);
        }
    }

    fn step(&mut self) {
        self.next = self.events.as_mut().and_then(Iterator::next);
    }

    fn position_at(&self, t: i64) -> [i64; 3] {
        self.position.under_way(t).unwrap_or(reduce(self.grid.system, self.position.to))
    }

    /// Silence at rest has the level 0.
    fn gain_at(&self, t: i64) -> [i64; 2] {
        self.gain.under_way(t).unwrap_or(match self.gain.to {
            [_, 0] => [0, 0],
            to => to,
        })
    }

    fn size_at(&self, t: i64) -> [i64; 3] {
        self.size.under_way(t).unwrap_or(self.size.to)
    }

    /// A ramp of the gain. From silence, the level takes its target at once.
    fn gain_ramp(&self, code: GainCode, from: [i64; 2], begin: i64, length: i64) -> Ramp<2> {
        let [level, fade] = from;
        let to = match code {
            GainCode::Silence => [level, 0],
            GainCode::Level(code) => [fixed(code, 256 * i64::from(self.grid.gain)), ONE],
        };
        let from = if fade == 0 { [to[0], 0] } else { from };
        Ramp { from, to, begin, length }
    }

    /// Applies an event at sample `t`.
    fn set(&mut self, codes: &Codes, t: i64, length: i64) {
        if let Some(code) = codes.position {
            let from = reduce(self.grid.system, self.position_at(t));
            let denominators = self.grid.position;
            let to = core::array::from_fn(|i| fixed(code[i], i64::from(denominators[i])));
            self.position = Ramp { from, to, begin: t, length };
        }
        if let Some(code) = codes.gain {
            self.gain = self.gain_ramp(code, self.gain_at(t), t, length);
        }
        if let Some(code) = codes.size {
            let from = self.size_at(t);
            let to = code.map(|code| fixed(code, i64::from(self.grid.size)));
            self.size = Ramp { from, to, begin: t, length };
        }
        let values = &mut self.values;
        fn put<T: Copy>(value: &mut T, code: Option<T>) {
            *value = code.unwrap_or(*value);
        }
        put(&mut values.active, codes.active);
        put(&mut values.importance, codes.importance);
        put(&mut values.snap, codes.snap);
        put(&mut values.zones, codes.zones);
        put(&mut values.screen, codes.screen);
        put(&mut values.depth, codes.depth);
        put(&mut values.decorrelation, codes.decorrelation);
        put(&mut values.divergence, codes.divergence);
        put(&mut values.content, codes.content);
        put(&mut values.no_trim, codes.no_trim);
    }

    /// Where the position is going, on the base ramps. `t` must be the sample
    /// of the last call of [`Track::at`]. For a player that hands the ramps to
    /// something else, from a unit it starts at.
    pub fn position_heading(&self, t: usize) -> Heading {
        match self.position.left(t as i64) {
            0 => Heading { target: reduce(self.grid.system, self.position.to), left: 0 },
            left => Heading { target: self.position.to, left },
        }
    }

    /// The same for the size.
    pub fn size_heading(&self, t: usize) -> Heading {
        Heading { target: self.size.to, left: self.size.left(t as i64) }
    }

    /// The values at sample `t` of the unit. A track only goes forward: `t`
    /// must not be smaller than in the call before. Clone the track to come
    /// back later to where it stands.
    ///
    /// `t` may go past the end of the unit: there are no more events, a ramp under
    /// way continues, then holds. When the motion of the next units is lost, a
    /// player goes on so (section 11), with the [`Motion::track`] without curves.
    pub fn at(&mut self, t: usize) -> Values {
        while let Some(event) = self.next.filter(|event| event.time <= t) {
            self.set(&event.codes, event.time as i64, i64::from(event.ramp));
            self.step();
        }
        let t = t as i64;
        let [level, fade] = self.gain_at(t);
        let mut values = Values {
            position: self.position_at(t),
            gain: Gain { level, fade },
            size: self.size_at(t),
            ..self.values
        };
        if let Some([position, gain, size]) = &mut self.curves {
            if let Some(value) = position.at(t) {
                values.position = reduce(self.grid.system, value);
            }
            if let Some([level, ..]) = gain.at(t) {
                values.gain.level = level;
            }
            if let Some(value) = size.at(t) {
                values.size = value;
            }
        }
        values
    }
}
