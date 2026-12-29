// SPDX-License-Identifier: Apache-2.0
// Copyright 2026 The OPY format authors

//! Section 9: SOURCE.

use crate::blocks::{Block, BlockType, Fields};
use crate::Error;

/// Metadata of the source, kept as it was.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Source<'a> {
    /// Index in [`Programme::sources`](crate::Programme::sources).
    pub source: usize,
    /// Names the source format and the structure.
    pub tag: &'a str,
    /// Samples from the start of the unit; 0 at file level.
    pub delay: usize,
    /// The bytes of the source.
    pub data: &'a [u8],
}

impl<'a> Source<'a> {
    /// Reads the payload of a SOURCE block. `count` is the number of samples
    /// in the unit that holds the block, or `None` at file level; `sources` is
    /// the number of sources of the programme.
    pub fn parse(payload: &'a [u8], count: Option<usize>, sources: usize) -> Result<Self, Error> {
        let mut fields = Fields::new(payload);
        let source = fields.uv()?;
        let tag = fields.str()?;
        let delay = fields.uv()?;
        if source >= sources as u64 || delay >= count.unwrap_or(1) as u64 {
            return Err(Error::InvalidMetadata("SOURCE"));
        }
        Ok(Source { source: source as usize, tag, delay: delay as usize, data: fields.rest() })
    }
}

/// Reads the SOURCE blocks among `blocks`. They need the programme: `sources` is
/// the number of its sources.
pub(crate) fn read_all<'a>(
    blocks: impl Iterator<Item = Block<'a>>,
    count: Option<usize>,
    sources: Option<usize>,
) -> impl Iterator<Item = Result<Source<'a>, Error>> {
    blocks.filter(|block| block.kind == BlockType::Source).map(move |block| match sources {
        Some(sources) => Source::parse(block.payload, count, sources),
        None => Err(Error::MissingProgramme),
    })
}
