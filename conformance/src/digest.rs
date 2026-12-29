// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright 2026 The OPY format authors

//! Section 5.8, DIGEST, and what section 11 says of it.

use crate::common::*;
use crate::damage::{film, left, units, with_blocks, with_payload, Damaged, Left, Motion, Span};
use crate::damage::{GOOD, NOTHING};
use crate::scene::Film;
use crate::sound::{any_coefficients, tone, Sound};
use crate::Accepted;

/// The film with a DIGEST in every unit, in every place that it may have. That of the
/// last unit has a method that version 1 does not know.
fn digested(film: &Film) -> Vec<u8> {
    let plain = film.write();
    let samples = &film.sound.as_ref().unwrap().1;
    let mut start = 0;
    let head = film.head.as_ref().unwrap();
    let parts = units(&plain);
    let mut blocks = vec![plain[4 + block(1, head).len()..parts[0].0.start].to_vec()];
    for (index, (_, inside)) in parts.iter().enumerate() {
        let count = 200.min(750 - start);
        let of_unit: Samples = samples.iter().map(|s| s[start..start + count].to_vec()).collect();
        let digest = match index {
            2 => {
                let whole = digest(&of_unit);
                block(14, &[&whole[2..whole.len() - 2], &[0xEE, 0x81]].concat())
            }
            3 => block(14, &[1, 0xEE, 0xEE]),
            _ => digest(&of_unit),
        };
        let mut inside: Vec<(u64, Vec<u8>)> =
            inside.iter().map(|b| (b.code, plain[b.start..b.check + 2].to_vec())).collect();
        let at = match index {
            0 => inside.iter().position(|b| b.0 != 5),
            1 => inside.iter().position(|b| b.0 == 6),
            _ => None,
        };
        inside.insert(at.unwrap_or(inside.len()), (14, digest));
        let inside: Vec<_> = inside.into_iter().map(|b| b.1).collect();
        blocks.push(unit(index as u64, start as u64, count as u64, 0, &inside));
        start += count;
    }
    file(head, &blocks)
}

/// Sound alone: a file may have DIGEST without a PROGRAMME.
fn alone() -> Accepted {
    let mut random = Random(33);
    let samples: Samples = (0..2).map(|_| tone(&mut random, 500, 12)).collect();
    let mut sound = Sound::new(samples.clone());
    sound.header.unit_size = 200;
    let head = sound.header.write();
    let mut out = sound.vector(
        "digest-alone",
        &["5.8-values", "5.8-compare"],
        "A DIGEST in each unit of a file without PROGRAMME.",
        &mut |_, _, n, last| any_coefficients(&mut random, n, last),
    );
    let units = Parts::of(&out.file).units;
    let digested = units.iter().zip(samples[0].chunks(200)).enumerate().map(|(i, (parts, of))| {
        let first = i * 200;
        let of_unit =
            samples.iter().map(|s| s[first..first + of.len()].to_vec()).collect::<Vec<_>>();
        let mut blocks: Vec<_> = parts.audio.iter().map(|(e, data)| audio(*e, data)).collect();
        blocks.push(digest(&of_unit));
        unit(i as u64, first as u64, of.len() as u64, parts.phase, &blocks)
    });
    out.file = file(&head, &digested.collect::<Vec<_>>());
    out
}

pub fn accepted() -> [Accepted; 2] {
    let film = film(false);
    let mut out = film.vector(
        "digest",
        &["5.8-values", "5.8-method", "5.8-compare", "2.later-fields"],
        "A DIGEST in each unit: after the last AUDIO, between MOTION and CURVES, and as the last \
         block, with two bytes after its values. That of the last unit has a method that version \
         1 does not know, and is ignored.",
    );
    out.file = digested(&film);
    [out, alone()]
}

pub fn damaged() -> Vec<Damaged> {
    let mut out = Vec::new();
    let film_of = film;
    let film = film_of(false);
    let good = digested(&film);
    let inside = units(&good);
    let of = |code: u64| *inside[1].1.iter().find(|b| b.code == code).unwrap();
    let flip = |file: &[u8], span: Span| {
        let mut file = file.to_vec();
        file[(span.payload + span.check) / 2] ^= 0x10;
        file
    };
    let mut add = |name, rules, about, film: &Film, file, second: Left| {
        let output = left(film, 1, 750, &[GOOD, second, GOOD, GOOD]);
        let points = vec![0, 199, 200, 399, 400, 749];
        out.push(Damaged { name, rules, about, file, output, points });
    };
    add(
        "digest-damaged",
        &["11.digest"],
        "One byte of the DIGEST of the second unit: nothing is lost.",
        &film,
        flip(&good, of(14)),
        GOOD,
    );
    let short = &good[of(14).payload..of(14).check - 1];
    add(
        "digest-invalid",
        &["11.digest"],
        "The DIGEST of the second unit is one byte too short under a right check, and the SOURCE is \
         damaged: nothing is lost.",
        &film,
        with_payload(&flip(&good, of(10)), inside[1].0, of(14), short),
        GOOD,
    );
    let twice = good[of(14).start..of(14).check + 2].repeat(2);
    add(
        "digest-twice",
        &["11.order"],
        "Two DIGEST blocks in the second unit, whose SOURCE is damaged: no loss explains that.",
        &film,
        with_blocks(&flip(&good, of(10)), inside[1].0, of(14), &twice),
        NOTHING,
    );
    // The blocks of the second unit in another order, or without some of them. The checks
    // inside are those of blocks of this unit wherever they are.
    let ordered = |blocks: &[Span], damaged: &[u64]| {
        let mut from = good.clone();
        for &code in damaged {
            from = flip(&from, of(code));
        }
        let all = &inside[1].1;
        let new = blocks.iter().map(|b| &from[b.start..b.check + 2]).collect::<Vec<_>>().concat();
        [&good[..all[0].start], &new, &good[inside[1].0.check..]].concat()
    };
    let sounds = &inside[1].1[..4];
    add(
        "sound-gone-before-digest",
        &["11.order"],
        "The AUDIO block of element 2 is no longer in the second unit, and only MOTION and CURVES, \
         after the DIGEST, are damaged: no damaged block before it can be the sound that is missing.",
        &film,
        ordered(&[&sounds[1..], &[of(14), of(4), of(6), of(10)]].concat(), &[4, 6]),
        NOTHING,
    );
    add(
        "sound-after-digest",
        &["11.order"],
        "The first AUDIO block and the SOURCE of the second unit are damaged, the SOURCE comes \
         before the DIGEST, and an AUDIO block after it.",
        &film,
        ordered(&[&sounds[..3], &[of(10), of(14), sounds[3], of(4), of(6)]].concat(), &[5, 10]),
        NOTHING,
    );
    add(
        "digest-contradicts",
        &["11.contradicted"],
        "The AUDIO block of element 2 in the second unit holds its sound of the third one, under a \
         right check, and the SOURCE is damaged. It decodes, but the DIGEST tells other samples.",
        &film,
        other_sound(&good),
        (&[2], Motion::Whole),
    );
    let referring = film_of(true);
    add(
        "reference-contradicted",
        &["11.contradicted", "11.invalid"],
        "The same with prediction between elements: element 3, which comes later in the group, is \
         lost too.",
        &referring,
        other_sound(&digested(&referring)),
        (&[2, 3], Motion::Whole),
    );
    out
}

/// Element 2 comes first in every unit: it refers to no other one. A block has to be
/// damaged too: if every check inside the unit is right, all of it is lost (section 11).
fn other_sound(file: &[u8]) -> Vec<u8> {
    let inside = units(file);
    let [second, third] = [inside[1].1[0], inside[2].1[0]];
    let source = inside[1].1.iter().find(|b| b.code == 10).unwrap();
    let mut damaged = file.to_vec();
    damaged[(source.payload + source.check) / 2] ^= 0x10;
    with_payload(&damaged, inside[1].0, second, &file[third.payload..third.check])
}
