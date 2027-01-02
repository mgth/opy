// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright 2026 The OPY format authors

//! Writes the conformance vectors, `vectors/v1/accepted` and
//! `vectors/v1/refused`, and the table of the rules that they cover:
//!
//! ```text
//! cargo run --release
//! ```
//!
//! The same files come out each time. The tests compare them with those of the
//! repository; those of the decoder, and of any other one, read them.

#[path = "../../decoder/tests/common/mod.rs"]
mod common;
mod damage;
mod digest;
mod gains;
mod level;
mod refuse;
mod refuse_metadata;
mod rules;
mod scene;
mod sound;

use common::{dump::Output, identity, uv_at};
use opy_decoder::{crc16, crc16_from, crc32};
use rules::{NOT_FOR_DECODERS, RULES};
use std::collections::BTreeMap;
use std::fmt::Write;
use std::path::{Path, PathBuf};

/// A stream that decodes.
pub struct Accepted {
    pub name: &'static str,
    /// Identifiers of [`RULES`].
    pub rules: &'static [&'static str],
    pub about: &'static str,
    pub file: Vec<u8>,
    pub output: Output<'static>,
    /// Samples whose values are written in full.
    pub points: Vec<usize>,
}

/// A stream that does not.
pub struct Refused {
    pub name: String,
    pub rule: &'static str,
    /// What a decoder must read to meet the defect: `samples`, or a block.
    pub reads: &'static str,
    /// Valid units before the defect.
    pub units: usize,
    /// The error of the reference decoder.
    pub error: String,
    pub about: &'static str,
    pub file: Vec<u8>,
}

/// The payload of a UNIT block, whose checks are not looked at.
pub fn payload(unit: &[u8]) -> &[u8] {
    let (start, _) = uv_at(unit, 1).unwrap();
    &unit[start..unit.len() - 4]
}

/// How many checks are wrong, those in units included, as far as the file can be
/// cut into blocks. Those of a unit depend on H, that of the last HEAD.
fn wrong_checks(blocks: &[u8], h: Option<Vec<u8>>) -> usize {
    wrong_from(0xFFFF, blocks, h)
}

/// The same with the value from which the checks start, but for those of a UNIT.
fn wrong_from(start: u16, mut blocks: &[u8], mut h: Option<Vec<u8>>) -> usize {
    let mut wrong = 0;
    while let Some((at, code)) = uv_at(blocks, 0) {
        let Some((from, length)) = uv_at(blocks, at) else { break };
        let end = from.saturating_add(length as usize);
        let after = end.saturating_add(if code == 3 { 4 } else { 2 });
        let Some(check) = blocks.get(end..after) else { break };
        let payload = &blocks[from..end];
        if code == 3 {
            let h = h.as_deref().unwrap_or_default();
            wrong += usize::from(crc32(&[h, &blocks[..end]].concat()).to_le_bytes() != check);
            let fields = (0..4).try_fold(0, |at, _| Some(uv_at(payload, at)?.0));
            if let Some(at) = fields.filter(|at| at + 2 <= payload.len()) {
                let right = crc16_from(crc16(h), &payload[..at]).to_le_bytes();
                wrong += usize::from(payload[at..at + 2] != right);
                let start = u16::from_le_bytes([payload[at], payload[at + 1]]);
                wrong += wrong_from(start, &payload[at + 2..], Some(h.into()));
            }
        } else {
            wrong += usize::from(crc16_from(start, &blocks[..end]).to_le_bytes() != check);
        }
        if code == 1 {
            h = identity(payload);
        }
        blocks = &blocks[after..];
    }
    wrong
}

/// The four files of `vectors/v1` that are older than this program.
const OLDER: [(&str, &[&str]); 4] = [
    ("plain", &["3.level", "3.largest-unit", "4.lengths", "5.3-steps", "5.7-law"]),
    ("filters", &["5.5-stages", "5.6-filter"]),
    ("cross", &["3.tools", "5.4-cross", "5.5-mix"]),
    ("cross-filters", &["3.tools", "5.4-cross", "5.5-mix", "5.6-filter"]),
];

/// Every file, by its path in `vectors/v1`.
fn files() -> BTreeMap<String, Vec<u8>> {
    let (mut accepted, mut refused) = (sound::vectors(), refuse::vectors());
    accepted.extend(scene::vectors());
    accepted.extend(level::accepted());
    accepted.extend(digest::accepted());
    accepted.extend(gains::accepted());
    refused.extend(level::refused());
    refused.extend(refuse_metadata::vectors());
    let mut out = BTreeMap::new();
    let mut add = |name: String, bytes: Vec<u8>| {
        assert!(out.insert(name.clone(), bytes).is_none(), "{name} twice");
    };
    let mut damaged = damage::vectors();
    damaged.extend(digest::damaged());
    damaged.extend(gains::damaged());
    add("RULES.md".into(), table(&accepted, &refused, &damaged).into_bytes());
    let mut list = String::from("# name\treads\tunits\trule\terror\tdefect\n");
    for v in refused {
        // A check is wrong only where that is the defect.
        let wrong = match (v.rule, &v.name[..]) {
            (_, "unit-of-another-stream" | "block-check-without-unit") => 2,
            ("1.check" | "3.unit-checks", _) => 1,
            _ => 0,
        };
        assert_eq!(wrong_checks(&v.file[4..], None), wrong, "{}", v.name);
        let about = if v.about.is_empty() { "-" } else { v.about };
        let line = [&v.name, v.reads, &v.units.to_string(), v.rule, &v.error, about].join("\t");
        writeln!(list, "{line}").unwrap();
        add(format!("refused/{}.opy", v.name), v.file);
    }
    add("refused.txt".into(), list.into_bytes());
    for v in accepted {
        assert_eq!(wrong_checks(&v.file[4..], None), 0, "{}", v.name);
        let text = format!("# {}\n{}", v.about, v.output.text(&v.points));
        add(format!("accepted/{}.txt", v.name), text.into_bytes());
        add(format!("accepted/{}.opy", v.name), v.file);
    }
    for v in damaged {
        let text = format!("# {}\n{}", v.about, v.output.text(&v.points));
        add(format!("damaged/{}.txt", v.name), text.into_bytes());
        add(format!("damaged/{}.opy", v.name), v.file);
    }
    out
}

fn table(accepted: &[Accepted], refused: &[Refused], damaged: &[damage::Damaged]) -> String {
    let of = |rule: &str| {
        let older = OLDER.iter().filter(|(_, rules)| rules.contains(&rule));
        let mut accept: Vec<&str> = older.map(|(name, _)| *name).collect();
        accept.extend(accepted.iter().filter(|v| v.rules.contains(&rule)).map(|v| v.name));
        accept.extend(damaged.iter().filter(|v| v.rules.contains(&rule)).map(|v| v.name));
        let refuse = refused.iter().filter(|v| v.rule == rule).map(|v| &v.name[..]).collect();
        [accept, refuse]
    };
    let named = accepted.iter().flat_map(|v| v.rules).chain(refused.iter().map(|v| &v.rule));
    let named = named.chain(damaged.iter().flat_map(|v| v.rules));
    for rule in named.chain(OLDER.iter().flat_map(|(_, rules)| *rules)) {
        assert!(RULES.iter().any(|known| known.id == *rule), "no rule {rule}");
    }
    let mut out = String::from(
        "# Rules and their vectors\n\nWritten by `conformance/`: do not edit. Each rule of \
         [BITSTREAM.md](../../BITSTREAM.md) that binds a decoder, by section, with the streams \
         that show it. *Not shown* says what no stream of this suite shows. For section 11, the \
         streams are those of `damaged/`.\n\n\
         | Rule | | Accepted | Refused | Not shown |\n|---|---|---|---|---|\n",
    );
    for rule in RULES {
        let [accept, refuse] = of(rule.id);
        let none = accept.is_empty() && refuse.is_empty();
        assert!(!none || !rule.gap.is_empty(), "{} has no vector and no reason", rule.id);
        let [accept, refuse] = [accept, refuse].map(|names| names.join(", "));
        writeln!(out, "| {} | {} | {accept} | {refuse} | {} |", rule.id, rule.text, rule.gap)
            .unwrap();
    }
    write!(out, "\n{NOT_FOR_DECODERS}").unwrap();
    out
}

fn directory() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../vectors/v1")
}

/// The two files at the top, and all that is in the directories.
fn present() -> Vec<String> {
    let mut out = vec!["RULES.md".to_string(), "refused.txt".to_string()];
    for part in ["accepted", "damaged", "refused"] {
        let entries = std::fs::read_dir(directory().join(part)).into_iter().flatten();
        out.extend(entries.map(|e| format!("{part}/{}", e.unwrap().file_name().display())));
    }
    out.sort();
    out
}

fn main() {
    let files = files();
    for part in ["accepted", "damaged", "refused"] {
        std::fs::create_dir_all(directory().join(part)).unwrap();
    }
    for (name, bytes) in &files {
        std::fs::write(directory().join(name), bytes).unwrap();
    }
    println!("{} files", files.len());
    // They may be someone's work: they are not removed.
    for name in present().iter().filter(|name| !files.contains_key(*name)) {
        println!("not one of them, to be moved or removed by hand: {name}");
    }
}

#[test]
fn the_repository_holds_these_files() {
    let files = files();
    assert!(files.keys().eq(present().iter()), "files were added or removed");
    for (name, bytes) in files {
        assert!(std::fs::read(directory().join(&name)).unwrap() == bytes, "{name} differs");
    }
}
