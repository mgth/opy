// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright 2026 The OPY format authors

//! What the result holds: which elements, under which number, and what is copied.

use std::collections::HashSet;

use opy_decoder::{Group, Measurement, Presentation, Programme, Role, SourceStream};
use opy_encoder::block::{self, put_block, put_uv, SIGNATURE};
use opy_encoder::header::{Header, HIGHEST_LEVEL, MAX_ELEMENTS};
use opy_encoder::level::{audio_bytes, bounds};

use crate::compare::{is_voice, Comparison, Of, What};
use crate::input::Start;
use crate::programme::payload;

/// What is written in the result as the tool.
const TOOL: &str = concat!(env!("CARGO_PKG_NAME"), " ", env!("CARGO_PKG_VERSION"));

/// What the user states about one file.
#[derive(Debug, Clone, Default)]
pub struct Naming {
    /// Of its presentation, and of the groups of its voices.
    pub language: Option<String>,
    /// Of its presentation.
    pub name: Option<String>,
}

/// Elements of one file that are in one coding group of the result.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Part {
    pub file: usize,
    /// The number of each in its file, and in the result.
    pub elements: Vec<(usize, u8)>,
    /// Their sound cannot be copied: it is coded again in every unit.
    ///
    /// Otherwise, whoever writes a unit still has to compare its `step_phase` in this
    /// file with that in the first one, which the unit of the result takes: it states
    /// one for all elements (BITSTREAM.md, 5.3). Where they differ, the sound of that
    /// unit is coded again too. The plan cannot tell: this changes from unit to unit.
    pub again: bool,
}

pub struct Plan<'a> {
    pub programme: Programme<'a>,
    /// Without the size of the largest unit.
    pub header: Header,
    pub parts: Vec<Part>,
    /// For each source of each file, its number in the result, unless another file
    /// gives its data.
    pub sources: Vec<Vec<Option<u64>>>,
    /// The blocks of PROGRAMME and SOURCE before the first unit.
    pub configuration: Vec<u8>,
    /// For each element, the lowest level that its file claims for it: that of HEAD or of
    /// a presentation that needs it. 0 if there is none.
    levels: Vec<u8>,
    /// See [`Comparison::units_per_second`].
    units_per_second: u64,
    /// Elements that several files have, stored once.
    pub shared: usize,
    /// What the user should know.
    pub notes: Vec<String>,
}

impl Plan<'_> {
    /// Each presentation claims the lowest level that it meets, from those that the files
    /// claim for its elements up, if no unit has more than `unit` bytes. The length of the
    /// configuration stays the same.
    pub fn claim_levels(&mut self, unit: u64) {
        let old = programme_block(&self.programme).len();
        let header = &self.header;
        for presentation in &mut self.programme.presentations {
            let groups = presentation
                .elements
                .iter()
                .map(|&e| header.groups[usize::from(e)]);
            let groups: HashSet<u8> = groups.collect();
            let needed = |&element: &usize| {
                presentation.elements.contains(&(element as u8))
                    || header.cross_prediction && groups.contains(&header.groups[element])
            };
            let needed: Vec<usize> = (0..header.elements()).filter(needed).collect();
            let levels = needed.iter().map(|&element| self.levels[element]);
            // Without any element, only the whole stream counts.
            let from = match levels.clone().min() {
                Some(0) => 0,
                _ => levels.max().unwrap_or(1),
            };
            let asked = Asked {
                elements: needed.len() as u64,
                configuration: self.configuration.len() as u64,
                unit,
                units: self.units_per_second,
            };
            presentation.level = lowest_level(from, header, asked).0;
        }
        let block = programme_block(&self.programme);
        self.configuration.splice(..old, block);
    }
}

fn programme_block(programme: &Programme) -> Vec<u8> {
    let mut out = vec![];
    put_block(&mut out, block::PROGRAMME, &payload(programme, TOOL, true));
    out
}

/// See [`Plan::levels`].
fn levels_of(starts: &[Start], given: &[Programme], stored: &[Of]) -> Result<Vec<u8>, String> {
    let mut needed = vec![];
    for (start, programme) in starts.iter().zip(given) {
        let mut heads = vec![start.head.clone()];
        for presentation in &programme.presentations {
            let head = start.head.for_presentation(presentation);
            heads.push(head.map_err(|e| format!("{}: {e}", start.name))?);
        }
        heads.retain(|head| head.level > 0);
        needed.push(heads);
    }
    let level = |&(file, element): &Of| {
        let heads = needed[file].iter().filter(|h| h.counted.holds(element));
        heads.map(|head| head.level).min().unwrap_or(0)
    };
    Ok(stored.iter().map(level).collect())
}

/// Refuses files that cannot go together, from what they say before the first unit.
pub fn check_alike(starts: &[Start]) -> Result<(), String> {
    let first = &starts[0];
    for start in &starts[1..] {
        let programmes = [first.programme(), start.programme()];
        let differ = |what: &str, one: &dyn std::fmt::Display, other: &dyn std::fmt::Display| {
            Err(format!(
                "{what}: {one} in {} and {other} in {}",
                first.name, start.name
            ))
        };
        let (a, b) = (&first.head, &start.head);
        if a.sample_rate != b.sample_rate {
            return differ(
                "the sample rates differ, in Hz",
                &a.sample_rate,
                &b.sample_rate,
            );
        }
        if a.unit_size != b.unit_size {
            let what = "the unit sizes differ, so one file has to be encoded again with the \
                        `--unit-size` of the other";
            return differ(what, &a.unit_size, &b.unit_size);
        }
        if a.total != 0 && b.total != 0 && a.total != b.total {
            let what = "the lengths differ, in samples, so one file has to be encoded again with \
                        the length of the other";
            return differ(what, &a.total, &b.total);
        }
        let [one, other] = programmes.each_ref().map(|p| p.start);
        if one != other {
            let what = "the sound does not start at the same sample of the picture clock";
            return differ(what, &one, &other);
        }
    }
    // The first one that states a frame rate speaks for all: not every file must.
    let rates = starts
        .iter()
        .filter_map(|s| Some((&s.name, s.programme().frame_rate?)));
    let rates: Vec<_> = rates.collect();
    if let Some(((first, one), others)) = rates.split_first() {
        for (name, other) in others {
            // As fractions: 48/2 is 24/1.
            if u128::from(one[0]) * u128::from(other[1])
                != u128::from(other[0]) * u128::from(one[1])
            {
                return Err(format!(
                    "the frame rates differ: {}/{} in {first} and {}/{} in {name}",
                    one[0], one[1], other[0], other[1]
                ));
            }
        }
    }
    Ok(())
}

/// Whether every version of a file plays this element, and it is no voice: the other
/// files must have it too.
fn is_common(programme: &Programme, element: usize) -> bool {
    let plays = |p: &Presentation| p.elements.iter().any(|&e| usize::from(e) == element);
    !is_voice(programme, element) && programme.presentations.iter().all(plays)
}

/// Decides everything. `first` is the presentation of the result to put first. Unless
/// `keep_different`, all files must have the same common part.
pub fn plan<'a>(
    starts: &'a [Start],
    comparison: &Comparison,
    namings: &'a [Naming],
    first: usize,
    keep_different: bool,
) -> Result<Plan<'a>, String> {
    let mut given: Vec<Programme<'a>> = starts.iter().map(Start::programme).collect();
    for ((programme, naming), start) in given.iter_mut().zip(namings).zip(starts) {
        rename(programme, naming).map_err(|e| format!("{}: {e}", start.name))?;
    }
    let mut notes = vec![];

    // Elements. `places` gives the number in the result of each one of each file.
    let mut stored: Vec<Of> = vec![];
    let mut places: Vec<Vec<u8>> = vec![];
    let equal = comparison
        .pairs
        .iter()
        .filter(|pair| pair.difference().is_none());
    let equal: HashSet<_> = equal.map(|pair| (pair.first, pair.second)).collect();
    let alike = alike(&given, &equal);
    let mut shared = HashSet::new();
    for (file, programme) in given.iter().enumerate() {
        let mut mine: Vec<u8> = vec![];
        for element in 0..programme.elements.len() {
            let find = |pairs: &HashSet<(Of, Of)>| {
                let same = |(place, from): &(usize, &Of)| {
                    pairs.contains(&(**from, (file, element))) && !mine.contains(&(*place as u8))
                };
                stored.iter().enumerate().find(same)
            };
            // One that is only the same sound leads to a refusal, which says why.
            let found = find(&alike);
            let found = found.or_else(|| find(&equal).filter(|_| !keep_different));
            let place = match found {
                Some((place, _)) => {
                    shared.insert(place as u8);
                    place
                }
                None => {
                    stored.push((file, element));
                    stored.len() - 1
                }
            };
            if place >= MAX_ELEMENTS {
                return Err(format!("the format holds {MAX_ELEMENTS} elements at most"));
            }
            mine.push(place as u8);
        }
        places.push(mine);
    }
    if !keep_different {
        for file in 1..given.len() {
            check_common(starts, &given, comparison, &places, file)?;
        }
    }

    let mut programme = Programme {
        tool: TOOL,
        start: given[0].start,
        frame_rate: given.iter().find_map(|p| p.frame_rate),
        grids: vec![],
        elements: vec![],
        groups: vec![],
        presentations: vec![],
        sources: vec![],
    };
    for &(file, element) in &stored {
        let grid = given[file].grids[given[file].elements[element].grid];
        let known = programme.grids.iter().position(|g| *g == grid);
        let mut element = given[file].elements[element];
        element.grid = known.unwrap_or_else(|| {
            programme.grids.push(grid);
            programme.grids.len() - 1
        });
        programme.elements.push(element);
    }
    let mut sources = vec![];
    // The file that each presentation comes from.
    let mut origins: Vec<usize> = vec![];
    for (file, from) in given.iter().enumerate() {
        let place = |list: &[u8]| -> Vec<u8> {
            list.iter().map(|&e| places[file][usize::from(e)]).collect()
        };
        let before = |e: &u8| stored[usize::from(*e)].0 < file;
        let known: HashSet<u8> = places[file].iter().copied().filter(before).collect();
        add_groups(&mut programme, from, &place, &known)
            .map_err(|e| format!("{}: {e}", starts[file].name))?;
        for presentation in &from.presentations {
            let elements = place(&presentation.elements);
            let measurements = with_one_stated_level(&presentation.measurements);
            let same = |other: &Presentation| {
                other.name == presentation.name
                    && other.language.eq_ignore_ascii_case(presentation.language)
            };
            if let Some(index) = programme.presentations.iter().position(same) {
                let known = &programme.presentations[index];
                let set = |elements: &[u8]| elements.iter().copied().collect::<HashSet<u8>>();
                // One that plays the common part alone, for example: all files have it.
                if set(&known.elements) != set(&elements) {
                    let one_of = [origins[index], file].map(|f| given[f].presentations.len() == 1);
                    return Err(same_name(presentation, one_of.contains(&true)));
                }
                if known.measurements != measurements {
                    notes.push(format!(
                        "{}: the measurements of the presentation \"{}\" are not those of {}, \
                         which are kept",
                        starts[file].name, presentation.name, starts[origins[index]].name
                    ));
                }
                continue;
            }
            origins.push(file);
            programme.presentations.push(Presentation {
                elements,
                measurements,
                ..presentation.clone()
            });
        }
        let mut numbers = vec![];
        let others = programme.sources.len();
        for (number, source) in from.sources.iter().enumerate() {
            let mut source = source.clone();
            source.elements = place(&source.elements);
            // The same data of the same elements, from a file before this one.
            let same = comparison.same_sources.iter().any(|[one, other]| {
                *other == (file, number)
                    && given[one.0].sources[one.1]
                        .elements
                        .iter()
                        .map(|&e| places[one.0][usize::from(e)])
                        .eq(source.elements.iter().copied())
            });
            if same {
                numbers.push(None);
                continue;
            }
            // Another file has other data for these elements.
            let set = |source: &SourceStream| source.elements.iter().copied().collect();
            let mine: HashSet<u8> = set(&source);
            let others = &programme.sources[..others];
            if !mine.is_empty() && others.iter().any(|other| set(other) == mine) {
                notes.push(format!(
                    "{}: the source data of the common part are not those of the files before, so \
                     both are kept",
                    starts[file].name
                ));
            }
            numbers.push(Some(programme.sources.len() as u64));
            programme.sources.push(source);
        }
        sources.push(numbers);
    }
    let presentations = programme.presentations.len();
    if first >= presentations {
        return Err(format!(
            "--first {}: there are {presentations} presentations",
            first + 1
        ));
    }
    programme.presentations[..=first].rotate_right(1);

    let parts = parts(starts, &stored, &programme, &mut notes);
    let mut configuration = programme_block(&programme);
    for (start, numbers) in starts.iter().zip(&sources) {
        for data in start.sources() {
            let (source, rest) = crate::compare::source(data).map_err(|e| e.to_string())?;
            if let Some(number) = numbers[source] {
                let mut data = vec![];
                put_uv(&mut data, number);
                data.extend(rest);
                put_block(&mut configuration, block::SOURCE, &data);
            }
        }
    }
    let mut groups = vec![0; stored.len()];
    for (group, part) in parts.iter().enumerate() {
        for &(_, place) in &part.elements {
            groups[usize::from(place)] = group as u8;
        }
    }
    let mut header = Header {
        cross_prediction: starts.iter().any(|s| s.header.cross_prediction),
        total: comparison.total,
        largest_unit: 0,
        groups,
        level: 0,
        ..starts[0].header.clone()
    };
    // No unit is that large, but its size is not known yet.
    let elements = header.elements() as u64;
    let unit = audio_bytes(elements, elements * header.unit_size as u64) + comparison.most_metadata;
    let asked = Asked {
        elements,
        configuration: configuration.len() as u64,
        unit,
        units: comparison.units_per_second,
    };
    header.level = level(starts, &header, asked, &mut notes);
    // Whoever writes the units keeps to what the level of HEAD allows.
    let unit = bounds(header.level).map_or(unit, |level| level.unit_bytes.min(unit));
    let shared = shared.len();
    let mut plan = Plan {
        levels: levels_of(starts, &given, &stored)?,
        units_per_second: comparison.units_per_second,
        programme,
        header,
        parts,
        sources,
        configuration,
        shared,
        notes,
    };
    plan.claim_levels(unit);
    Ok(plan)
}

/// Of the pairs of elements that are the same, those that can be shared: their groups are
/// the same too, and hold elements that can be shared.
fn alike(given: &[Programme], equal: &HashSet<(Of, Of)>) -> HashSet<(Of, Of)> {
    let mut alike = equal.clone();
    loop {
        let kept = alike.iter().copied();
        let kept = kept.filter(|&(first, second)| grouped_alike(given, &alike, first, second));
        let kept: HashSet<_> = kept.collect();
        if kept.len() == alike.len() {
            return alike;
        }
        alike = kept;
    }
}

/// Whether two elements are in the same groups, as far as these pairs tell.
fn grouped_alike(given: &[Programme], equal: &HashSet<(Of, Of)>, first: Of, second: Of) -> bool {
    let groups = |(file, element): Of| {
        let holds = move |g: &&Group| g.elements.iter().any(|&e| usize::from(e) == element);
        given[file].groups.iter().filter(holds)
    };
    let same_group = |one: &Group, other: &Group| {
        described(one) == described(other)
            && one.elements.len() == other.elements.len()
            && other.elements.iter().all(|&b| {
                let same = |&a: &u8| equal.contains(&((first.0, a.into()), (second.0, b.into())));
                one.elements.iter().any(same)
            })
    };
    groups(first).count() == groups(second).count()
        && groups(second).all(|other| groups(first).any(|one| same_group(one, other)))
}

/// What a group states of its elements. Its name may be in the language of the file.
fn described<'a>(group: &Group<'a>) -> (Role, &'a str, [i64; 2]) {
    (group.role, group.language, group.gain_range)
}

/// The signature and the blocks before the first unit.
pub fn start(header: &Header, configuration: &[u8]) -> Vec<u8> {
    let mut start = SIGNATURE.to_vec();
    put_block(&mut start, block::HEAD, &header.write());
    start.extend(configuration);
    start
}

/// A reader that finds several levels stated by the source goes by the first (6.3), and a
/// presentation must not have several: the others are left out.
fn with_one_stated_level(measurements: &[Measurement]) -> Vec<Measurement> {
    const STATED_BY_THE_SOURCE: u64 = 5;
    let mut found = false;
    let keep =
        |m: &&Measurement| m.kind != STATED_BY_THE_SOURCE || !std::mem::replace(&mut found, true);
    measurements.iter().filter(keep).copied().collect()
}

/// Applies what the user states to the only presentation of a file, and to the groups
/// of its voices.
fn rename<'a>(programme: &mut Programme<'a>, naming: &'a Naming) -> Result<(), String> {
    if programme.presentations.is_empty() {
        // A player then plays everything. In the result, something must say so.
        programme.presentations.push(Presentation {
            name: "",
            language: "",
            elements: (0..programme.elements.len()).map(|e| e as u8).collect(),
            measurements: vec![],
            level: 0,
            gains: vec![],
        });
    }
    if naming.language.is_none() && naming.name.is_none() {
        return Ok(());
    }
    let [presentation] = &mut programme.presentations[..] else {
        return Err(format!(
            "it has {} presentations, and --language and --name are for a file with one",
            programme.presentations.len()
        ));
    };
    if let Some(name) = &naming.name {
        presentation.name = name;
    }
    if let Some(language) = &naming.language {
        presentation.language = language;
        for group in programme
            .groups
            .iter_mut()
            .filter(|g| g.role == Role::Dialogue)
        {
            group.language = language;
        }
    }
    Ok(())
}

/// Refuses a file whose common part is not that of the first one, and says where they
/// differ.
fn check_common(
    starts: &[Start],
    given: &[Programme],
    comparison: &Comparison,
    places: &[Vec<u8>],
    file: usize,
) -> Result<(), String> {
    let has = |file: usize, place: u8| places[file].contains(&place);
    let common =
        |file: usize| (0..given[file].elements.len()).filter(move |&e| is_common(&given[file], e));
    let called = |file: usize, element: usize| match given[file].elements[element].name {
        "" => format!("element {element}"),
        name => format!("element {element} ({name})"),
    };
    let rounded = |file: usize, element: usize| {
        let mut sources = given[file].sources.iter().filter(|s| s.rounded);
        sources.any(|s| s.elements.iter().any(|&e| usize::from(e) == element))
    };
    // The file that is near-lossless, if only one of the two is.
    let mut only_rounded = None;
    let mut reasons = vec![];
    for element in common(file).filter(|&e| !has(0, places[file][e])) {
        // The one it is most like: the last to differ, then the one in the same place.
        let pairs = comparison.pairs.iter();
        let mine = pairs.filter(|p| p.second == (file, element) && p.first.0 == 0);
        let differ = mine.filter_map(|p| Some((p.first.1, p.difference()?)));
        let closest = differ.max_by_key(|&(other, (at, _))| (at, other == element));
        let mine = called(file, element);
        reasons.push(match closest {
            None => format!("{mine} has no counterpart of the same kind"),
            Some((other, (at, what))) => {
                let what = match what {
                    What::Sound => {
                        match (rounded(0, other), rounded(file, element)) {
                            (true, false) => only_rounded = Some((0, file)),
                            (false, true) => only_rounded = Some((file, 0)),
                            _ => {}
                        }
                        "sound"
                    }
                    What::Motion => "metadata",
                };
                let rate = u64::from(starts[0].head.sample_rate);
                let milliseconds = at * 1000 / rate;
                let (seconds, thousandths) = (milliseconds / 1000, milliseconds % 1000);
                format!(
                    "{mine} has another {what} than {} from sample {at} on ({}:{:02}:{:02}.{:03})",
                    called(0, other),
                    seconds / 3600,
                    seconds / 60 % 60,
                    seconds % 60,
                    thousandths
                )
            }
        });
    }
    if reasons.is_empty() {
        let missing = common(0).filter(|&e| !has(file, places[0][e]));
        reasons.extend(missing.map(|e| format!("{} of the first file is missing", called(0, e))));
    }
    if reasons.is_empty() {
        return Ok(());
    }
    let why = only_rounded.map(|(one, other)| {
        format!(
            "\n{} is near-lossless: its samples were rounded, and those of {} were not. Encode \
             both with `--near-lossless`, or both without",
            starts[one].name, starts[other].name
        )
    });
    Err(format!(
        "{} does not have the same common part as {}:\n  {}{}\nOnly the elements of a group marked as \
         dialogue may differ. --keep-different stores the others once for each file",
        starts[file].name,
        starts[0].name,
        reasons.join("\n  "),
        why.unwrap_or_default()
    ))
}

/// Adds the groups of a file. One that is there already, with the same elements, is not
/// written twice, and keeps its first name. The elements that a file before has too,
/// `known`, must be in the same groups in both: a listener could otherwise apply to one
/// language the gains allowed for another.
fn add_groups<'a>(
    programme: &mut Programme<'a>,
    from: &Programme<'a>,
    place: &impl Fn(&[u8]) -> Vec<u8>,
    known: &HashSet<u8>,
) -> Result<(), String> {
    let before = programme.groups.len();
    let mut found = vec![false; before];
    for group in &from.groups {
        let mut group = group.clone();
        group.elements = place(&group.elements);
        let mut others = programme.groups[..before].iter().zip(&found);
        let same = others.position(|(other, &found)| {
            let mut lists = [other.elements.clone(), group.elements.clone()];
            lists.iter_mut().for_each(|list| list.sort_unstable());
            !found && lists[0] == lists[1] && described(other) == described(&group)
        });
        match same {
            Some(index) => found[index] = true,
            None if group.elements.iter().any(|e| known.contains(e)) => {
                return Err(group_differs(group.name))
            }
            None => programme.groups.push(group),
        }
    }
    let mut missing = programme.groups[..before]
        .iter()
        .zip(found)
        .filter(|(_, found)| !found);
    match missing.find(|(group, _)| group.elements.iter().any(|e| known.contains(e))) {
        Some((group, _)) => Err(group_differs(group.name)),
        None => Ok(()),
    }
}

fn group_differs(name: &str) -> String {
    format!(
        "the group \"{name}\" holds elements of the common part, and has not the same elements, role, \
         language and gains in all files. --keep-different stores such elements once for each file"
    )
}

/// A listener could not tell such presentations apart. `can_be_named`: one of the two is
/// alone in its file.
fn same_name(presentation: &Presentation, can_be_named: bool) -> String {
    let what = match can_be_named {
        true => "say which is which with --language and --name before a file that has one",
        false => {
            "they do not play the same elements, and --language and --name are for a file with \
             one: encode one of the files again with other names"
        }
    };
    format!(
        "two presentations are called \"{}\", in the language \"{}\": {what}",
        presentation.name, presentation.language
    )
}

/// The coding groups of the result (INT-4): all elements of one belong to the same
/// presentations. A group of a file stays as it is if it can.
fn parts(
    starts: &[Start],
    stored: &[Of],
    programme: &Programme,
    notes: &mut Vec<String>,
) -> Vec<Part> {
    let played_by = |place: usize| -> Vec<bool> {
        let plays = |p: &Presentation| p.elements.iter().any(|&e| usize::from(e) == place);
        programme.presentations.iter().map(plays).collect()
    };
    let mut parts: Vec<Part> = vec![];
    for (file, start) in starts.iter().enumerate() {
        let (header, first) = (&start.header, &starts[0].header);
        let coded_otherwise =
            header.block_size != first.block_size || header.filters != first.filters;
        if coded_otherwise {
            notes.push(format!(
                "{}: coded with other filters or prediction blocks than {}, which the file \
                 cannot mix: its own elements are coded again",
                start.name, starts[0].name
            ));
        }
        // Without prediction between elements, each one stands alone.
        let group_of = |element: usize| match header.cross_prediction {
            true => header.groups[element].into(),
            false => element,
        };
        let from = parts.len();
        let mut keys = vec![];
        for (place, &(_, element)) in stored.iter().enumerate().filter(|(_, s)| s.0 == file) {
            let key = (group_of(element), played_by(place));
            let member = (element, place as u8);
            match keys.iter().position(|k| *k == key) {
                Some(part) => parts[from + part].elements.push(member),
                None => {
                    keys.push(key);
                    parts.push(Part {
                        file,
                        elements: vec![member],
                        again: coded_otherwise,
                    });
                }
            }
        }
        let mut split = vec![];
        for part in &mut parts[from..] {
            let group = group_of(part.elements[0].0);
            let size = (0..header.elements())
                .filter(|&e| group_of(e) == group)
                .count();
            if size != part.elements.len() && !part.again {
                part.again = true;
                split.extend(part.elements.iter().map(|e| e.0));
            }
        }
        if !split.is_empty() {
            split.sort_unstable();
            notes.push(format!(
                "{}: elements {split:?} shared a coding group with others that not all \
                 presentations play: they are coded again, without loss",
                start.name
            ));
        }
    }
    parts
}

/// The lowest level that the result meets, from that of the files up. What the files
/// claim holds for each element and each second of the result too.
fn level(starts: &[Start], header: &Header, asked: Asked, notes: &mut Vec<String>) -> u8 {
    if let Some(start) = starts.iter().find(|s| s.header.level == 0) {
        notes.push(format!(
            "{} claims no level, so the result claims none",
            start.name
        ));
        return 0;
    }
    let highest = starts.iter().map(|s| s.header.level).max().unwrap_or(0);
    let (level, reason) = lowest_level(highest, header, asked);
    if level == 0 {
        notes.push(format!("the result claims no level: {reason}"));
    } else if level > highest {
        notes.push(format!(
            "the level goes up from {highest} to {level}: {reason}; a player that stops at level \
             {highest} will refuse the file"
        ));
    }
    level
}

/// What the header does not say of a stream, or of one of its presentations.
#[derive(Clone, Copy)]
struct Asked {
    /// Those that count.
    elements: u64,
    /// Bytes before the first unit, after HEAD.
    configuration: u64,
    /// Bytes of the largest unit.
    unit: u64,
    /// That begin in one second.
    units: u64,
}

/// The lowest level from this one up that allows as much, or 0, and what the one below
/// it does not allow. The other bounds of section 10 are on one element or one coding group:
/// nothing is added there to what the files have.
fn lowest_level(highest: u8, header: &Header, asked: Asked) -> (u8, String) {
    let Asked {
        elements,
        configuration,
        unit,
        units,
    } = asked;
    let (rate, unit_size) = (u64::from(header.sample_rate), header.unit_size as u64);
    let samples = elements * unit_size;
    let taps = header.filters.iter().map(|f| f.taps as u64).sum();
    let mut reason = String::new();
    for level in highest..=HIGHEST_LEVEL as u8 {
        let Some(bounds) = bounds(level) else { break };
        let needs = [
            ("elements", elements, bounds.elements),
            ("Hz", rate, bounds.sample_rate),
            ("samples in a unit of one element", unit_size, rate),
            ("units in one second", units, bounds.units),
            ("samples in a unit", samples, bounds.unit_samples),
            ("filter taps", taps, bounds.taps),
            (
                "bytes before the first unit",
                configuration,
                bounds.configuration,
            ),
            ("bytes in a unit", unit, bounds.unit_bytes),
        ];
        let beyond = needs
            .into_iter()
            .find(|(_, needed, allowed)| needed > allowed);
        match beyond {
            None => return (level, reason),
            Some((what, needed, allowed)) => {
                reason = format!("{needed} {what}, and level {level} allows {allowed}");
            }
        }
    }
    (0, reason)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_bound_of_a_level() {
        let of = |from, elements: usize, unit_size, configuration, metadata, sample_rate, units| {
            let header = Header {
                cross_prediction: true,
                sample_rate,
                unit_size,
                block_size: 480,
                total: 0,
                largest_unit: 0,
                groups: vec![0; elements],
                filters: vec![],
                level: 0,
            };
            let elements = elements as u64;
            let unit = audio_bytes(elements, elements * unit_size as u64) + metadata;
            let asked = Asked {
                elements,
                configuration,
                unit,
                units,
            };
            lowest_level(from, &header, asked)
        };
        let level = |from, elements, unit_size: usize, configuration, metadata| {
            let rate = 192_000.min(unit_size.max(48_000) as u32);
            of(from, elements, unit_size, configuration, metadata, rate, 20)
        };
        let below = String::new();
        // Those of the whole stream hold without any element too.
        for (rate, unit_size, units, expected) in [
            (48_000, 48_000, 20, 1),
            (48_001, 48_000, 20, 2),
            (96_001, 48_000, 20, 3),
            (48_000, 48_001, 20, 0),
            (48_000, 48_000, 21, 3),
            (48_000, 48_000, 51, 0),
        ] {
            assert_eq!(of(1, 0, unit_size, 0, 0, rate, units).0, expected);
        }
        assert_eq!(level(1, 16, 48_000, 65_536, 0), (1, below.clone()));
        assert_eq!(level(2, 16, 48_000, 65_536, 0), (2, below.clone()));
        assert_eq!(level(2, 32, 96_000, 65_536, 0), (2, below));
        for (found, expected, reason) in [
            (
                level(1, 17, 100, 0, 0),
                2,
                "17 elements, and level 1 allows 16",
            ),
            (
                level(1, 33, 100, 0, 0),
                3,
                "33 elements, and level 2 allows 32",
            ),
            (
                level(3, 129, 100, 0, 0),
                0,
                "129 elements, and level 3 allows 128",
            ),
            (
                level(1, 16, 48_001, 0, 0),
                2,
                "48001 Hz, and level 1 allows 48000",
            ),
            (
                level(3, 65, 192_000, 0, 0),
                0,
                "12480000 samples in a unit, and level 3 allows 12288000",
            ),
            (
                level(1, 2, 100, 65_537, 0),
                3,
                "65537 bytes before the first unit, and level 2 allows 65536",
            ),
        ] {
            assert_eq!(found, (expected, reason.to_string()));
        }
        let (found, reason) = level(1, 2, 100, 0, 3_072_000);
        assert_eq!(found, 2);
        assert!(
            reason.ends_with(" bytes in a unit, and level 1 allows 3072000"),
            "{reason}"
        );
    }
}
