// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright 2026 The OPY format authors

//! Writes the units of the result.

use opy_decoder::{BlockType, Decoder, Digest, Head, Unit};
use opy_encoder::analysis::prediction::Limits;
use opy_encoder::block::{
    self, put_block, put_unit, put_uv, seal_blocks, Reader as Fields, UnitChecks,
};
use opy_encoder::encoder::audio_blocks;
use opy_encoder::header::Header;

use crate::compare::{limits, Metadata};
use crate::input::{self, Packet, Start};
use crate::plan::{Part, Plan};

/// Those of the encoder: they are within every level.
const CHOICES: Limits = Limits {
    order: 24,
    references: 4,
};

/// Writes units; one for all threads.
pub struct Composer<'a> {
    starts: &'a [Start],
    plan: &'a Plan<'a>,
    head: Head,
    checks: UnitChecks,
}

/// A unit of the result.
pub struct Composed {
    /// The whole block.
    pub block: Vec<u8>,
    pub samples: usize,
    /// For each part of the plan, whether its sound was coded again.
    pub again: Vec<bool>,
}

/// One unit of one file.
struct Piece<'a> {
    unit: Unit<'a>,
    digest: Option<Digest<'a>>,
    metadata: Metadata<'a>,
}

impl<'a> Composer<'a> {
    pub fn new(starts: &'a [Start], plan: &'a Plan<'a>) -> Result<Self, String> {
        let payload = plan.header.write();
        Ok(Composer {
            starts,
            plan,
            head: Head::parse(&payload).map_err(|e| e.to_string())?,
            checks: UnitChecks::of(&payload).map_err(|e| e.to_string())?,
        })
    }

    /// The unit made from one of every file. What was coded again is decoded and
    /// compared, by the reference decoder.
    pub fn compose(&self, packets: &[Packet]) -> Result<Composed, String> {
        let mut pieces = vec![];
        for (packet, start) in packets.iter().zip(self.starts) {
            let unit = input::unit(packet, start)?;
            let metadata = Metadata::of(&unit, start, &start.programme())?;
            let digest = unit
                .digest(&start.head)
                .map_err(|e| format!("{}: unit {}: {e}", start.name, unit.index))?;
            pieces.push(Piece {
                unit,
                digest,
                metadata,
            });
        }
        let first = &pieces[0].unit;
        let phase = first.step_phase;
        let mut payload = vec![];
        for field in [first.index, first.start, first.count as u64, phase as u64] {
            put_uv(&mut payload, field);
        }
        let check = self.checks.of_fields(&payload);
        payload.extend(check.to_le_bytes());
        let fields = payload.len();

        let mut again = vec![];
        let mut coded = vec![];
        for part in &self.plan.parts {
            let piece = &pieces[part.file];
            // The cuts between the steps are the same for all elements of a unit.
            let code = part.again || piece.unit.step_phase != phase;
            if code {
                let samples = self.decode(part, &piece.unit)?;
                payload.extend(self.encode(part, phase, &samples));
                coded.extend(part.elements.iter().map(|e| usize::from(e.1)).zip(samples));
            } else {
                copy(part, &piece.unit, &mut payload)?;
            }
            again.push(code);
        }
        self.put_metadata(&pieces, &mut payload);
        self.put_digest(&pieces, &coded, &mut payload);
        seal_blocks(&mut payload[fields..], check);

        let bug = |e: &dyn std::fmt::Display| {
            format!(
                "unit {} was not written right (a bug of this program): {e}",
                first.index
            )
        };
        let written = Unit::parse(&payload, &self.head).map_err(|e| bug(&e))?;
        if !coded.is_empty() {
            let elements: Vec<usize> = coded.iter().map(|c| c.0).collect();
            let mut decoder =
                Decoder::for_elements(&self.head, &limits(), &elements).map_err(|e| bug(&e))?;
            let decoded = decoder.decode(&written).map_err(|e| bug(&e))?;
            if coded
                .iter()
                .any(|(e, samples)| decoded.samples(*e) != Some(samples))
            {
                return Err(bug(&"other samples"));
            }
        }
        let mut block = vec![];
        put_unit(&mut block, &payload, self.checks);
        Ok(Composed {
            block,
            samples: first.count,
            again,
        })
    }

    fn decode(&self, part: &Part, unit: &Unit) -> Result<Vec<Vec<i32>>, String> {
        let start = &self.starts[part.file];
        let failed = |e| format!("{}: unit {}: {e}", start.name, unit.index);
        let elements: Vec<usize> = part.elements.iter().map(|e| e.0).collect();
        let mut decoder =
            Decoder::for_elements(&start.head, &limits(), &elements).map_err(failed)?;
        let decoded = decoder.decode(unit).map_err(failed)?;
        let samples = elements
            .iter()
            .map(|&e| decoded.samples(e).unwrap_or_default().to_vec());
        Ok(samples.collect())
    }

    fn encode(&self, part: &Part, phase: usize, samples: &[Vec<i32>]) -> Vec<u8> {
        let header = Header {
            groups: vec![0; samples.len()],
            ..self.plan.header.clone()
        };
        let numbers: Vec<u8> = part.elements.iter().map(|e| e.1).collect();
        audio_blocks(&header, phase, samples, CHOICES, &numbers)
    }

    /// DIGEST: the values of the files for the sound that is copied, new ones for what was
    /// coded again. None if a file does not have those of the sound copied from it: what a
    /// decoder finds there would prove nothing.
    fn put_digest(&self, pieces: &[Piece], coded: &[(usize, Vec<i32>)], payload: &mut Vec<u8>) {
        let mut values = vec![None; self.head.elements()];
        for part in &self.plan.parts {
            for &(element, place) in &part.elements {
                let digest = pieces[part.file].digest;
                values[usize::from(place)] = digest.and_then(|digest| digest.value(element));
            }
        }
        for (place, samples) in coded {
            values[*place] = Some(block::digest_value(samples));
        }
        if let Some(values) = values.into_iter().collect::<Option<Vec<_>>>() {
            block::put_digest(payload, values);
        }
    }

    /// MOTION, CURVES and SOURCE, with the new numbers. An element that several files
    /// have takes them from the first one, where they are the same.
    fn put_metadata(&self, pieces: &[Piece], payload: &mut Vec<u8>) {
        let mut stored: Vec<_> = self
            .plan
            .parts
            .iter()
            .flat_map(|part| {
                part.elements
                    .iter()
                    .map(|&(element, place)| (place, part.file, element))
            })
            .collect();
        stored.sort_unstable();
        let (mut motion, mut curves) = ((0, vec![]), (0, vec![]));
        for (place, file, element) in stored {
            let metadata = &pieces[file].metadata;
            if let Some(record) = metadata.motion[element] {
                motion.0 += 1;
                put_uv(&mut motion.1, place.into());
                put_uv(&mut motion.1, record.len() as u64);
                motion.1.extend(record);
            }
            for rest in &metadata.curves[element] {
                curves.0 += 1;
                let mut curve = vec![];
                put_uv(&mut curve, place.into());
                curve.extend(*rest);
                put_uv(&mut curves.1, curve.len() as u64);
                curves.1.extend(curve);
            }
        }
        // Curves need a MOTION before them.
        let has_curves = curves.0 > 0;
        for (kind, (count, items), needed) in [
            (block::MOTION, motion, has_curves),
            (block::CURVES, curves, false),
        ] {
            if count > 0 || needed {
                let mut data = vec![];
                put_uv(&mut data, count);
                data.extend(items);
                put_block(payload, kind, &data);
            }
        }
        for (piece, numbers) in pieces.iter().zip(&self.plan.sources) {
            for &(source, rest) in &piece.metadata.sources {
                if let Some(number) = numbers[source] {
                    let mut data = vec![];
                    put_uv(&mut data, number);
                    data.extend(rest);
                    put_block(payload, block::SOURCE, &data);
                }
            }
        }
    }
}

/// Copies the coded sound of a part, in its order.
fn copy(part: &Part, unit: &Unit, payload: &mut Vec<u8>) -> Result<(), String> {
    let mut blocks = unit.blocks();
    while let Some(block) = blocks.next_block().map_err(|e| e.to_string())? {
        if block.kind != BlockType::Audio {
            continue;
        }
        let mut fields = Fields::new(block.payload);
        let element = fields.uv().map_err(|e| e.to_string())? as usize;
        if let Some((_, place)) = part.elements.iter().find(|e| e.0 == element) {
            let mut data = vec![];
            put_uv(&mut data, (*place).into());
            data.extend(fields.rest());
            put_block(payload, block::AUDIO, &data);
        }
    }
    Ok(())
}
