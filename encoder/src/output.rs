// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright 2026 The OPY format authors

//! Where the stream goes: a file of its own, or a Matroska track.

use std::io::{self, Seek, Write};
use std::path::Path;

use opy_matroska::{largest_block, track_language, Track, Writer};

use crate::block::SIGNATURE;
use crate::encoder::{Error, Settings};
use crate::header::{Header, MAX_ELEMENTS};
use crate::level;
use crate::programme::Programme;

/// Takes a stream piece by piece, in order.
pub trait Output {
    /// Everything before the first unit, as bytes, and what they say.
    fn start(
        &mut self,
        header: &Header,
        programme: Option<&Programme>,
        start: &[u8],
    ) -> io::Result<()>;
    /// The next UNIT block, of `samples` samples per element.
    fn unit(&mut self, samples: usize, unit: &[u8]) -> io::Result<()>;
    /// Called once, after the last unit. `head` is the HEAD block, then PROGRAMME if there
    /// is one, that state what was not known at the start; as long as the first ones.
    fn finish(&mut self, head: &[u8]) -> io::Result<()>;
}

/// The stream as it is: a `.opy` file. The blocks before the units stay those of the
/// start, as not every output can go back: see [`Report::head`](crate::encoder::Report::head).
impl<W: Write> Output for W {
    fn start(&mut self, _: &Header, _: Option<&Programme>, start: &[u8]) -> io::Result<()> {
        self.write_all(start)
    }

    fn unit(&mut self, _: usize, unit: &[u8]) -> io::Result<()> {
        self.write_all(unit)
    }

    fn finish(&mut self, _: &[u8]) -> io::Result<()> {
        self.flush()
    }
}

/// A Matroska file with the stream as its only track (`MATROSKA.md`).
pub struct Matroska<W> {
    /// Until the start is written.
    out: Option<W>,
    /// Until the end is.
    writer: Option<Writer<W>>,
    /// What comes before the first unit.
    start: Vec<u8>,
}

impl<W: Write + Seek> Matroska<W> {
    pub fn new(out: W) -> Self {
        Matroska {
            out: Some(out),
            writer: None,
            start: vec![],
        }
    }
}

fn out_of_order() -> io::Error {
    io::Error::other("the pieces of the stream come in the wrong order")
}

impl<W: Write + Seek> Output for Matroska<W> {
    fn start(
        &mut self,
        header: &Header,
        programme: Option<&Programme>,
        start: &[u8],
    ) -> io::Result<()> {
        let presentations = programme.map_or(&[][..], |p| &p.presentations);
        let track = Track {
            codec_private: start,
            sample_rate: header.sample_rate,
            bit_depth: 24,
            unit_size: header.unit_size as u64,
            level: header.level,
            start: programme.map_or(0, |p| p.start),
            language: track_language(presentations.iter().map(|p| p.language.as_str())),
            application: concat!("opy-encode ", env!("CARGO_PKG_VERSION")),
        };
        let out = self.out.take().ok_or_else(out_of_order)?;
        self.writer = Some(Writer::new(out, &track)?);
        self.start = start.to_vec();
        Ok(())
    }

    fn unit(&mut self, samples: usize, unit: &[u8]) -> io::Result<()> {
        let writer = self.writer.as_mut().ok_or_else(out_of_order)?;
        writer.write_unit(unit, samples as u64)
    }

    fn finish(&mut self, head: &[u8]) -> io::Result<()> {
        let mut writer = self.writer.take().ok_or_else(out_of_order)?;
        let after = self.start.get_mut(SIGNATURE.len()..);
        let place = after.and_then(|after| after.get_mut(..head.len()));
        place.ok_or_else(out_of_order)?.copy_from_slice(head);
        writer.set_codec_private(&self.start)?;
        writer.finish().map(drop)
    }
}

/// Whether the name of an output asks for a Matroska file. That of a film is
/// refused.
pub fn is_matroska(output: &Path) -> Result<bool, String> {
    // The whole name, not its extension: `.mka` alone has none.
    let name = output
        .file_name()
        .unwrap_or_default()
        .as_encoded_bytes()
        .to_ascii_lowercase();
    if name.ends_with(b".mkv") {
        return Err(format!(
            "{}: this program does not write films; write an .mka file and add it to \
             the film with mkvmerge",
            output.display()
        ));
    }
    Ok(name.ends_with(b".mka"))
}

/// A track cannot begin before the file. Says how to add one that should to a
/// picture; `None` if there is nothing to say.
pub fn early_start(start: i64, sample_rate: u32) -> Option<String> {
    if start >= 0 {
        return None;
    }
    // Up to a whole millisecond: with less, the sound would still be early.
    let samples = u128::from(start.unsigned_abs());
    let milliseconds = (samples * 1000).div_ceil(u128::from(sample_rate));
    Some(format!(
        "the sound starts {samples} samples before the picture, which this file cannot say; \
         delay the picture by {milliseconds} ms, that time rounded up: \
         mkvmerge -o OUTPUT --sync -1:{milliseconds} FILM SOUND"
    ))
}

/// Samples per unit for a track, where none are asked for: half a second (one
/// second at an odd sample rate), or less if units of noise would then be too
/// large for a Block. Without this, an
/// encoding could stop at a loud passage near its end. A number of elements that
/// the format does not take is refused.
pub fn unit_size(elements: usize, sample_rate: u32, settings: &Settings) -> Result<usize, Error> {
    if !(1..=MAX_ELEMENTS).contains(&elements) {
        return Err(Error::Refused(format!(
            "{elements} elements; the format takes 1 to {MAX_ELEMENTS}"
        )));
    }
    let usual = Settings::default().unit_size(sample_rate);
    let most = match settings.level.and_then(level::bounds) {
        // The bound on the samples of a unit keeps it within that on its bytes.
        Some(level) => level.unit_samples as usize,
        // The stream may meet no level. Some room is left for the metadata.
        None => {
            let room = 1 << 20;
            let bytes = largest_block(0) - room - level::audio_bytes(elements as u64, 0) as usize;
            bytes / 25 * 8
        }
    };
    let size = usual.min(most / elements);
    // Whole prediction blocks, if there is room for one.
    let block = settings
        .block_size
        .unwrap_or(sample_rate as usize / 10)
        .max(1);
    Ok(if size == usual || size < block {
        size
    } else {
        size - size % block
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn units_that_fit_in_a_block() {
        let size = |elements, rate, level| {
            let settings = Settings {
                level,
                ..Settings::default()
            };
            unit_size(elements, rate, &settings).unwrap()
        };
        // Half a second where it fits, with or without a level.
        for (elements, rate) in [(1, 8000), (16, 48_000), (209, 48_000), (52, 192_000)] {
            assert_eq!(size(elements, rate, None), rate as usize / 2);
        }
        for (elements, rate) in [(128, 96_000), (128, 192_000)] {
            assert_eq!(size(elements, rate, Some(3)), rate as usize / 2);
        }
        assert_eq!(size(32, 96_000, Some(2)), 48_000);
        // Half of it would not fall on whole frames of a link.
        assert_eq!(size(2, 11_025, None), 11_025);
        // Whole blocks of 100 ms, within the bound of the level.
        assert_eq!(size(200, 192_000, Some(3)), 57_600);
        for (elements, rate, level) in [
            (210, 48_000, None),
            (255, 48_000, None),
            (255, 192_000, None),
            (210, 48_000, Some(0)),
            (64, 192_000, Some(0)),
        ] {
            let samples = size(elements, rate, level);
            let bytes = level::audio_bytes(elements as u64, (elements * samples) as u64);
            assert!(bytes as usize + (1 << 20) <= largest_block(0));
            // Not much shorter than needed.
            assert!(samples < rate as usize / 2);
            assert!(samples * 2 >= (15 << 20) / 4 / elements);
        }
        assert_eq!(size(1, 48_000, Some(0)), 24_000);
        for elements in [0, 256, 252_000, usize::MAX] {
            let refused = unit_size(elements, 48_000, &Settings::default());
            assert!(matches!(refused, Err(Error::Refused(_))), "{elements}");
        }
    }
}
