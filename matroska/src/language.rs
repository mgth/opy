// SPDX-License-Identifier: Apache-2.0
// Copyright 2026 The OPY format authors

//! The form of a BCP 47 tag (RFC 5646, section 2.1).

/// The tags of old that do not follow the rule. The others do.
const IRREGULAR: [&str; 17] = [
    "en-GB-oed",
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
    "sgn-BE-FR",
    "sgn-BE-NL",
    "sgn-CH-DE",
];

/// The language of a track, from those of the presentations of its stream: the
/// one that they state, `mul` if they state several, `und` if none does. A text
/// that is not a well-formed tag states nothing.
pub fn track_language<'a>(presentations: impl IntoIterator<Item = &'a str>) -> &'a str {
    let states = |tag: &&str| is_well_formed(tag) && !tag.eq_ignore_ascii_case("und");
    let mut stated = presentations.into_iter().filter(states);
    let Some(first) = stated.next() else { return "und" };
    if stated.all(|tag| tag.eq_ignore_ascii_case(first)) {
        first
    } else {
        "mul"
    }
}

/// Whether `tag` is well-formed. Its parts are not looked up in the registry.
pub fn is_well_formed(tag: &str) -> bool {
    IRREGULAR.iter().any(|irregular| tag.eq_ignore_ascii_case(irregular)) || follows_rule(tag)
}

fn follows_rule(tag: &str) -> bool {
    let letters = |part: &str| part.bytes().all(|byte| byte.is_ascii_alphabetic());
    let digits = |part: &str| part.bytes().all(|byte| byte.is_ascii_digit());
    let is_private = |part: &str| part.eq_ignore_ascii_case("x");
    let fits = |part: &str| {
        (1..=8).contains(&part.len()) && part.bytes().all(|byte| byte.is_ascii_alphanumeric())
    };
    if !tag.split('-').all(fits) {
        return false;
    }
    let mut parts = tag.split('-').peekable();

    let language = parts.next().unwrap_or_default();
    if !is_private(language) {
        if language.len() < 2 || !letters(language) {
            return false;
        }
        if language.len() <= 3 {
            for _ in 0..3 {
                parts.next_if(|part| part.len() == 3 && letters(part));
            }
        }
        parts.next_if(|part| part.len() == 4 && letters(part)); // script
        parts.next_if(|part| match part.len() {
            2 => letters(part),
            3 => digits(part),
            _ => false,
        }); // region
        let is_variant = |part: &&str| {
            part.len() >= 5 || (part.len() == 4 && part.as_bytes()[0].is_ascii_digit())
        };
        while parts.next_if(is_variant).is_some() {}
        while parts.next_if(|part| part.len() == 1 && !is_private(part)).is_some() {
            // An extension has at least one part.
            if parts.next_if(|part| part.len() >= 2).is_none() {
                return false;
            }
            while parts.next_if(|part| part.len() >= 2).is_some() {}
        }
        match parts.next() {
            None => return true,
            Some(part) if is_private(part) => {}
            Some(_) => return false,
        }
    }
    // Private use: anything, but something.
    parts.next().is_some()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tags() {
        for tag in [
            "fr",
            "FR-ca",
            "zh-Hant-TW",
            "zh-cmn-Hans-CN",
            "zh-min-nan",
            "es-419",
            "sl-rozaj-biske",
            "de-CH-1901",
            "en-a-bbb-x-a-ccc",
            "de-DE-u-co-phonebk",
            "x-whatever",
            "i-klingon",
            "en-gb-OED",
            "root",
            "abcdefgh",
            "und-Latn",
            "art-lojban",
        ] {
            assert!(is_well_formed(tag), "{tag}");
        }
        for tag in [
            "",
            "-",
            "f",
            "fr-",
            "-fr",
            "fr--CA",
            "English (US)",
            "fr_CA",
            "abcdefghi",
            "12",
            "f1",
            "x",
            "en-x",
            "en-a",
            "en-a-x-b",
            "de-419-DE",
            "a-DE",
            "i-other",
            "fran\u{e7}ais",
            "fr ",
            "fr\0",
            "en-123456789",
            "zh-abc-def-ghi-jkl",
        ] {
            assert!(!is_well_formed(tag), "{tag}");
        }
    }
}
