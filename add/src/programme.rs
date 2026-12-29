// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright 2026 The OPY format authors

//! Writes the PROGRAMME block (section 6), for all that the reference decoder reads
//! of it. The encoder has a writer of its own, for the kinds of elements that it makes.

use opy_decoder::{Element, Grid, Kind, Normalisation, Programme, Role, System};
use opy_encoder::block::{put_str, put_sv, put_uv};

/// The payload, with `tool` as the program that wrote the stream. A presentation without
/// a level says so, or else ends before it, as those written before there was one.
pub fn payload(programme: &Programme, tool: &str, say_none: bool) -> Vec<u8> {
    let mut out = vec![];
    put_str(&mut out, tool);
    put_sv(&mut out, programme.start);
    for number in programme.frame_rate.unwrap_or([0, 0]) {
        put_uv(&mut out, number);
    }
    put_items(&mut out, &programme.grids, put_grid);
    // Their number is in HEAD.
    for element in &programme.elements {
        put_sized(&mut out, element, put_element);
    }
    put_items(&mut out, &programme.groups, |out, group| {
        let role = match group.role {
            Role::Unstated => 0,
            Role::Dialogue => 1,
            Role::MusicAndEffects => 2,
            Role::AudioDescription => 3,
            Role::Commentary => 4,
        };
        put_uv(out, role);
        put_str(out, group.language);
        put_str(out, group.name);
        put_sv(out, group.gain_range[0]);
        put_sv(out, group.gain_range[1]);
        put_list(out, &group.elements);
    });
    put_items(&mut out, &programme.presentations, |out, presentation| {
        put_str(out, presentation.name);
        put_str(out, presentation.language);
        put_list(out, &presentation.elements);
        put_uv(out, presentation.measurements.len() as u64);
        for measurement in &presentation.measurements {
            put_uv(out, measurement.kind);
            put_sv(out, measurement.value);
        }
        if say_none || presentation.level != 0 {
            put_uv(out, presentation.level.into());
        }
    });
    put_items(&mut out, &programme.sources, |out, source| {
        put_str(out, source.format);
        put_uv(
            out,
            u64::from(source.lossy) | u64::from(source.rounded) << 1,
        );
        put_list(out, &source.elements);
    });
    out
}

/// A structure after its length.
fn put_sized<T>(out: &mut Vec<u8>, item: &T, put: impl Fn(&mut Vec<u8>, &T)) {
    let mut field = vec![];
    put(&mut field, item);
    put_uv(out, field.len() as u64);
    out.extend(field);
}

/// A count, then as many structures.
fn put_items<T>(out: &mut Vec<u8>, items: &[T], put: impl Fn(&mut Vec<u8>, &T)) {
    put_uv(out, items.len() as u64);
    for item in items {
        put_sized(out, item, &put);
    }
}

fn put_list(out: &mut Vec<u8>, elements: &[u8]) {
    put_uv(out, elements.len() as u64);
    for &element in elements {
        put_uv(out, element.into());
    }
}

fn put_grid(out: &mut Vec<u8>, grid: &Grid) {
    let system = match grid.system {
        System::Cartesian => 0,
        System::Polar => 1,
    };
    let [x, y, z] = grid.position;
    for value in [system, x, y, z, grid.size, grid.gain, grid.scalar] {
        put_uv(out, value.into());
    }
}

fn put_element(out: &mut Vec<u8>, element: &Element) {
    let kind = match element.kind {
        Kind::Channel { .. } => 0,
        Kind::Object => 1,
        Kind::Ambisonic { .. } => 2,
    };
    put_uv(out, kind);
    put_uv(out, element.grid as u64);
    put_str(out, element.name);
    match element.kind {
        Kind::Channel { label, pose } => {
            put_uv(out, label.into());
            put_uv(out, pose.is_some().into());
            for angle in pose.into_iter().flatten() {
                put_sv(out, angle);
            }
        }
        Kind::Object => {}
        Kind::Ambisonic {
            order,
            component,
            normalisation,
        } => {
            put_uv(out, order);
            put_uv(out, component);
            put_uv(out, (normalisation == Normalisation::N3d).into());
        }
    }
}
