// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright 2026 The OPY format authors

//! Which presentation to play (6.3).

use opy_decoder::Programme;
use std::fmt;

/// What the user asked for.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub enum Choice {
    /// The first one, which is the default one.
    #[default]
    Default,
    /// By its number, from 0.
    Number(usize),
    /// By its language, a BCP 47 tag.
    Language(String),
}

/// The registered tags that no rule describes and that start with `i-` (RFC 5646,
/// section 2.2.8). The others look like ordinary ones.
const IRREGULAR: [&str; 13] = [
    "i-ami",
    "i-bnn",
    "i-default",
    "i-enochian",
    "i-hak",
    "i-klingon",
    "i-lux",
    "i-mingo",
    "i-navajo",
    "i-pwn",
    "i-tao",
    "i-tay",
    "i-tsu",
];

/// By its number, or the default one.
impl From<Option<usize>> for Choice {
    fn from(number: Option<usize>) -> Self {
        number.map_or(Choice::Default, Choice::Number)
    }
}

impl Choice {
    /// `best`, a number, or a language tag.
    pub fn parse(text: &str) -> Option<Self> {
        if text == "best" {
            return Some(Choice::Default);
        }
        if let Ok(number) = text.parse() {
            return Some(Choice::Number(number));
        }
        // Tags start with a language of two letters or more, or with `x-`.
        let mut subtags = text.split('-');
        let first = subtags.next()?;
        let letters = first.bytes().all(|b| b.is_ascii_alphabetic());
        let private = first.eq_ignore_ascii_case("x") && text.len() > 2;
        let valid = |subtag: &str| {
            (1..=8).contains(&subtag.len()) && subtag.bytes().all(|b| b.is_ascii_alphanumeric())
        };
        let tag = letters && ((2..=8).contains(&first.len()) || private) && subtags.all(valid);
        let irregular = IRREGULAR.iter().any(|tag| tag.eq_ignore_ascii_case(text));
        (tag || irregular).then(|| Choice::Language(text.to_string()))
    }

    /// The number of the presentation that was asked for, if the programme has
    /// it.
    pub fn among(&self, programme: &Programme) -> Option<usize> {
        let presentations = &programme.presentations;
        let found = match self {
            Choice::Default => 0,
            Choice::Number(number) => *number,
            Choice::Language(wanted) => {
                let languages: Vec<&str> = presentations.iter().map(|p| p.language).collect();
                by_language(wanted, &languages)?
            }
        };
        (found < presentations.len()).then_some(found)
    }
}

impl fmt::Display for Choice {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Choice::Default => write!(f, "best"),
            Choice::Number(number) => number.fmt(f),
            Choice::Language(tag) => tag.fmt(f),
        }
    }
}

/// The first language that is `wanted` or a kind of it: `fr-CA` for `fr`. If
/// there is none, the same for what is left of `wanted` without its last part:
/// `fr`, then `fr-FR`, for `fr-CA`. Streams may have malformed tags: `en_US` is
/// read as `en-US`.
fn by_language(wanted: &str, languages: &[&str]) -> Option<usize> {
    let mut wanted = wanted;
    loop {
        // How the bytes go on after `wanted`, if they start with it.
        let after = |language: &str| {
            let same = |(a, b): (u8, u8)| a.eq_ignore_ascii_case(&b) || (a, b) == (b'_', b'-');
            let starts =
                language.len() >= wanted.len() && language.bytes().zip(wanted.bytes()).all(same);
            starts.then(|| language.as_bytes().get(wanted.len()).copied())
        };
        let is = |language: &&str| after(language) == Some(None);
        let is_kind = |language: &&str| matches!(after(language), Some(Some(b'-' | b'_')));
        let found = languages.iter().position(is);
        if let Some(found) = found.or_else(|| languages.iter().position(is_kind)) {
            return Some(found);
        }
        wanted = wanted.rsplit_once('-')?.0;
        // `x` alone says nothing, nor does what a single letter introduced.
        while let Some((before, last)) = wanted.rsplit_once('-') {
            if last.len() > 1 {
                break;
            }
            wanted = before;
        }
        if wanted.len() < 2 {
            return None;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn what_can_be_asked_for() {
        assert_eq!(Choice::parse("best"), Some(Choice::Default));
        assert_eq!(Choice::parse("12"), Some(Choice::Number(12)));
        for tag in [
            "fr",
            "fr-CA",
            "gsw",
            "zh-Hant-TW",
            "es-419",
            "x-first",
            "de-x-ab",
            "i-default",
            "I-Mingo",
            "en-GB-oed",
        ] {
            assert_eq!(Choice::parse(tag), Some(Choice::Language(tag.into())), "{tag}");
        }
        for wrong in [
            "",
            "x",
            "x-",
            "f",
            "fr-",
            "-fr",
            "fr_CA",
            "1x",
            "-1",
            "fr CA",
            "français",
            "i",
            "i-",
            "i-fr",
        ] {
            assert_eq!(Choice::parse(wrong), None, "{wrong}");
        }
    }

    #[test]
    fn the_nearest_language() {
        let languages = [
            "en",
            "fr-CA",
            "fr",
            "pt-BR",
            "",
            "en_US",
            "zh-Hant-TW",
            "frr",
            "x-b",
            "ja_jp",
            "i-default",
        ];
        for (wanted, found) in [
            ("en", Some(0)),
            ("EN-gb", Some(0)),
            ("fr", Some(2)),
            ("fr-ca", Some(1)),
            ("fr-FR", Some(2)),
            ("pt", Some(3)),
            ("pt-PT", Some(3)),
            ("zh-Hant", Some(6)),
            ("zh-Hans-CN", Some(6)),
            ("frr", Some(7)),
            ("de", None),
            ("fr-x-ab", Some(2)),
            ("x-b", Some(8)),
            ("x-a", None),
            ("ja-JP", Some(9)),
            ("ja", Some(9)),
            ("I-DEFAULT", Some(10)),
            ("i-mingo", None),
        ] {
            assert_eq!(by_language(wanted, &languages), found, "{wanted}");
        }
    }
}
