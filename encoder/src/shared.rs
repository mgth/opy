// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright 2026 The OPY format authors

//! Channels that several presentations have in common, stored once (LA-3).

use std::io;

use crate::encoder::{check_groups, plan, read_unit, Error, Groups, Plan, Settings};
use crate::loudness::Meters;
use crate::object_metadata::Described;
use crate::programme::{Group, Kind, Label, Programme};
use crate::scene::check_units;
use crate::source::Source;

/// Some of the elements of a source.
pub struct Selection<'a> {
    source: &'a mut (dyn Source + Send),
    /// Their indices in it.
    kept: &'a [usize],
}

impl<'a> Selection<'a> {
    /// Refuses an index that the source does not have, or given twice.
    pub fn new(source: &'a mut (dyn Source + Send), kept: &'a [usize]) -> Result<Self, Error> {
        let mut seen = vec![false; source.elements()];
        for &element in kept {
            let refused = match seen.get_mut(element) {
                None => "the source has no element",
                Some(true) => "selected twice: element",
                Some(seen) => {
                    *seen = true;
                    continue;
                }
            };
            return Err(Error::Refused(format!("{refused} {element}")));
        }
        Ok(Selection { source, kept })
    }
}

impl Source for Selection<'_> {
    fn elements(&self) -> usize {
        self.kept.len()
    }

    fn sample_rate(&self) -> u32 {
        self.source.sample_rate()
    }

    fn total(&self) -> u64 {
        self.source.total()
    }

    fn labels(&self) -> Vec<Option<Label>> {
        let labels = self.source.labels();
        self.kept.iter().map(|&e| labels[e]).collect()
    }

    fn validate(&self) -> Result<(), String> {
        self.source.validate()
    }

    fn read(&mut self, start: u64, count: usize) -> io::Result<Vec<Vec<i32>>> {
        let mut samples = self.source.read(start, count)?;
        let missing = || io::Error::other("the source returned too few elements");
        self.kept
            .iter()
            .map(|&e| samples.get_mut(e).map(std::mem::take).ok_or_else(missing))
            .collect()
    }
}

/// What [`store_once`] decides, by index in the source.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Stored {
    /// The elements to store.
    pub kept: Vec<usize>,
    /// For each element, the position in `kept` of the one that stands for it.
    pub stands: Vec<usize>,
    /// Pairs of elements kept that have the same samples, kind and motion, and never
    /// play together, but are not in the same groups. For the user to know: this may
    /// be an oversight.
    pub apart: Vec<(usize, usize)>,
}

impl Stored {
    /// The number of an element among those kept, if it is one of them.
    pub fn place(&self, element: usize) -> Option<usize> {
        let place = *self.stands.get(element)?;
        (self.kept.get(place) == Some(&element)).then_some(place)
    }
}

/// Whether two elements may be the same one, if their samples and what is known of
/// their motion say so too. An unknown label may stand for different channels, and
/// objects are only compared where their motion is known: `described`.
fn same_kind(a: Kind, b: Kind, described: bool) -> bool {
    a == b
        && match a {
            Kind::Channel(label) => label != Label::UNKNOWN,
            Kind::Object => described,
        }
}

/// Finds the elements to store: of those that have the same samples, the same
/// kind, label included, and the same motion, the first one stands for the
/// others, and takes their name if it has none. Both stay:
///
/// - if they play together, in some presentation: one alone would sound softer.
///   Without presentations everything plays together;
/// - if they are not in the same groups: a listener could otherwise apply to one
///   version the gains that were allowed for another one (RE-4).
///
/// Leaves in `programme` and in the coding groups of `settings` only the
/// channels kept, numbered anew. Coding groups given are split where the
/// presentations now ask for it. `described` tells the motion of the elements;
/// without it, none has any. The source is read as far as some channels may still
/// be the same, and to its end if there is something to measure: `meters` take
/// the samples in the same reading.
pub fn store_once(
    source: &mut (dyn Source + Send),
    programme: &mut Programme,
    settings: &mut Settings,
    described: Option<&Described>,
    mut meters: Option<&mut Meters>,
) -> Result<Stored, Error> {
    let Plan { header, units } = plan(source, settings)?;
    let count = header.elements();
    if programme.elements.len() != count {
        return Err(Error::Refused(format!(
            "the programme has {} elements and the source {count}",
            programme.elements.len()
        )));
    }
    check_units(units.count())?;
    programme.check().map_err(Error::Refused)?;
    if let Some(Groups::Given(groups)) = settings.cross_prediction.as_ref().map(|c| &c.groups) {
        // While the numbers are those that the user knows.
        check_groups(groups, &programme.memberships()).map_err(Error::Refused)?;
    }
    let mut plays: Vec<Vec<bool>> = (0..count).map(|e| programme.played_by(e)).collect();
    let together = |a: &[bool], b: &[bool]| a.is_empty() || a.iter().zip(b).any(|(&a, &b)| a && b);
    let mut pairs: Vec<(usize, usize)> = (0..count)
        .flat_map(|b| (0..b).map(move |a| (a, b)))
        .filter(|&(a, b)| {
            let kind = |e: usize| programme.elements[e].kind;
            same_kind(kind(a), kind(b), described.is_some())
        })
        .filter(|&(a, b)| !together(&plays[a], &plays[b]))
        .collect();
    if let Some(described) = described {
        described
            .keep_same_motion(&mut pairs)
            .map_err(Error::Refused)?;
    }
    let measuring = meters.as_ref().is_some_and(|m| !m.is_empty());
    for unit in 0..units.count() {
        if pairs.is_empty() && !measuring {
            break;
        }
        let (_, samples) = read_unit(source, &header, &units, unit)?;
        if let Some(meters) = &mut meters {
            meters.add(&samples)?;
        }
        pairs.retain(|&(a, b)| samples[a] == samples[b]);
    }

    let in_group = |g: &Group, e: usize| g.elements.iter().any(|&other| usize::from(other) == e);
    let (pairs, apart): (Vec<_>, Vec<_>) = pairs.into_iter().partition(|&(a, b)| {
        let mut groups = programme.groups.iter();
        groups.all(|g| in_group(g, a) == in_group(g, b))
    });

    let mut kept: Vec<usize> = vec![];
    let mut stands = vec![];
    for element in 0..count {
        let same = kept.iter().position(|&first| {
            pairs.contains(&(first, element)) && !together(&plays[first], &plays[element])
        });
        stands.push(same.unwrap_or(kept.len()));
        match same {
            None => kept.push(element),
            Some(at) => {
                let more = plays[element].clone();
                let all = plays[kept[at]].iter_mut();
                all.zip(more).for_each(|(all, more)| *all |= more);
            }
        }
    }
    // As stored: a channel of a pair may be one that another stands for, and then
    // play with the other one of the pair, which is reason enough to keep both.
    let mut pairs = vec![];
    for (a, b) in apart {
        let (a, b) = (stands[a], stands[b]);
        let pair = (kept[a.min(b)], kept[a.max(b)]);
        if !pairs.contains(&pair) && !together(&plays[pair.0], &plays[pair.1]) {
            pairs.push(pair);
        }
    }
    let apart = pairs;
    if kept.len() == count {
        return Ok(Stored {
            kept,
            stands,
            apart,
        });
    }

    let mut elements = std::mem::take(&mut programme.elements);
    for (element, &at) in stands.iter().enumerate() {
        let name = std::mem::take(&mut elements[element].name);
        let first = &mut elements[kept[at]].name;
        if element == kept[at] || first.is_empty() {
            *first = name;
        }
    }
    // One entry per channel of a source, also for those stored once.
    for source in &mut programme.sources {
        for element in &mut source.elements {
            *element = stands[usize::from(*element)] as u8;
        }
    }
    programme.elements = kept.iter().map(|&e| elements[e].clone()).collect();
    let groups = programme.groups.iter_mut().map(|g| &mut g.elements);
    let presentations = programme.presentations.iter_mut().map(|p| &mut p.elements);
    for list in groups.chain(presentations) {
        let mut renumbered: Vec<u8> = vec![];
        for &element in list.iter() {
            let element = stands[usize::from(element)] as u8;
            if !renumbered.contains(&element) {
                renumbered.push(element);
            }
        }
        *list = renumbered;
    }
    if let Some(Groups::Given(groups)) = settings.cross_prediction.as_mut().map(|c| &mut c.groups) {
        let memberships = programme.memberships();
        let given: Vec<_> = kept.iter().map(|&e| groups[e]).zip(memberships).collect();
        let first = |group| given.iter().position(|g| g == group).unwrap_or(0) as u8;
        *groups = given.iter().map(first).collect();
    }
    Ok(Stored {
        kept,
        stands,
        apart,
    })
}
