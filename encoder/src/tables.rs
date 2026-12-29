// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright 2026 The OPY format authors

//! Normative tables, read from the file that is part of the specification.

use std::sync::OnceLock;

/// Tables of section 5.7: 28 classes of scale by 3 shapes.
pub const TABLES: usize = 84;
/// Symbols of a table; the last one is the escape.
pub const SYMBOLS: usize = 64;
/// Bits of a frequency: those of a table add up to 2^12.
pub const FREQUENCY_BITS: u32 = 12;

pub struct Tables {
    /// Frequency of each symbol; 0 for one that is only written by the escape.
    pub frequencies: [[u16; SYMBOLS]; TABLES],
    /// Sum of the frequencies before each symbol, and 4096.
    pub starts: [[u16; SYMBOLS + 1]; TABLES],
    /// The symbol at slot 16 i, for each i: where the search for a slot begins.
    pub first: [[u8; 256]; TABLES],
    /// Length of each symbol in 1/256 bit; the largest value for a frequency of 0.
    pub lengths: [[u16; SYMBOLS]; TABLES],
    /// Start of the models of the change of scale.
    pub scale: [u16; 26],
    /// Start of the models of the shape, two for each shape before.
    pub shape: [u16; 6],
}

/// The tables of `tables/v1.txt`.
pub fn tables() -> &'static Tables {
    static PARSED: OnceLock<Tables> = OnceLock::new();
    PARSED.get_or_init(|| {
        let text = include_str!("../../tables/v1.txt");
        let flat: [u16; TABLES * SYMBOLS] = row(text, "residual");
        let mut tables = Tables {
            frequencies: [[0; SYMBOLS]; TABLES],
            starts: [[0; SYMBOLS + 1]; TABLES],
            first: [[0; 256]; TABLES],
            lengths: [[u16::MAX; SYMBOLS]; TABLES],
            scale: row(text, "scale"),
            shape: row(text, "shape"),
        };
        for (t, frequencies) in flat.chunks(SYMBOLS).enumerate() {
            tables.frequencies[t].copy_from_slice(frequencies);
            let mut start = 0;
            for (s, &frequency) in frequencies.iter().enumerate() {
                tables.starts[t][s] = start;
                for slot in (start..start + frequency).filter(|slot| slot % 16 == 0) {
                    tables.first[t][usize::from(slot / 16)] = s as u8;
                }
                if frequency > 0 {
                    let bits = f64::from(FREQUENCY_BITS) - f64::from(frequency).log2();
                    tables.lengths[t][s] = (256. * bits).round() as u16;
                }
                start += frequency;
            }
            assert_eq!(start, 1 << FREQUENCY_BITS, "frequencies of table {t}");
            assert!(frequencies[SYMBOLS - 1] > 0, "escape of table {t}");
            tables.starts[t][SYMBOLS] = start;
        }
        tables
    })
}

/// The line that starts with `name`. The file is fixed when the crate is built
/// and a test reads it, so a fault in it is a programming error.
fn row<T, const N: usize>(text: &str, name: &str) -> [T; N]
where
    T: std::str::FromStr + Copy + Default,
{
    let mut words = text
        .lines()
        .map(str::split_whitespace)
        .find_map(|mut words| (words.next() == Some(name)).then_some(words))
        .expect("table present");
    let mut values = [T::default(); N];
    for value in &mut values {
        *value = words
            .next()
            .and_then(|w| w.parse().ok())
            .expect("table complete");
    }
    assert!(words.next().is_none(), "table too long");
    values
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_slot_is_found_from_the_first_symbol() {
        let tables = tables();
        for t in 0..TABLES {
            for slot in 0..1u16 << FREQUENCY_BITS {
                let mut symbol = usize::from(tables.first[t][usize::from(slot / 16)]);
                assert!(tables.starts[t][symbol] <= slot);
                while tables.starts[t][symbol + 1] <= slot {
                    symbol += 1;
                }
                assert!(tables.frequencies[t][symbol] > 0);
            }
        }
    }
}
