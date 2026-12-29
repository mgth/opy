// SPDX-License-Identifier: Apache-2.0
// Copyright 2026 The OPY format authors

//! The normative tables of section 5.7, read from `tables/v1.txt` when the
//! library is compiled: there is no second copy to keep in step.

const TEXT: &[u8] = include_bytes!("../../tables/v1.txt");

/// Tables of 5.7: 28 classes of scale by 3 shapes.
pub(crate) const TABLES: usize = 84;
/// Symbols of a table; the last one is the escape.
pub(crate) const SYMBOLS: usize = 64;
/// Bits of a slot: the frequencies of a table add up to 2^12.
pub(crate) const SLOT_BITS: u32 = 12;

/// Sum of the frequencies before each symbol of each table, then 4096.
pub(crate) static STARTS: [[u16; SYMBOLS + 1]; TABLES] = {
    let frequencies = line::<{ TABLES * SYMBOLS }>(TEXT, b"residual ");
    let mut starts = [[0; SYMBOLS + 1]; TABLES];
    let mut t = 0;
    while t < TABLES {
        let mut s = 0;
        while s < SYMBOLS {
            let frequency = frequencies[t * SYMBOLS + s];
            assert!(frequency >= 0 && frequency <= 1 << SLOT_BITS);
            starts[t][s + 1] = starts[t][s] + frequency as u16;
            s += 1;
        }
        assert!(starts[t][SYMBOLS] == 1 << SLOT_BITS);
        assert!(starts[t][SYMBOLS - 1] < 1 << SLOT_BITS);
        t += 1;
    }
    starts
};

/// The symbol at slot 16 i, for each i: where the search for a slot begins.
pub(crate) static FIRST: [[u8; 256]; TABLES] = {
    let mut first = [[0; 256]; TABLES];
    let mut t = 0;
    while t < TABLES {
        let mut i = 0;
        let mut s = 0;
        while i < 256 {
            while STARTS[t][s + 1] as usize <= 16 * i {
                s += 1;
            }
            first[t][i] = s as u8;
            i += 1;
        }
        t += 1;
    }
    first
};

/// Start of the models of the change of scale and of the shape.
pub(crate) static SCALE: [u16; 26] = probabilities(b"scale ");
pub(crate) static SHAPE: [u16; 6] = probabilities(b"shape ");

/// A line of values strictly between 0 and 65536.
const fn probabilities<const N: usize>(name: &[u8]) -> [u16; N] {
    let wide = line::<N>(TEXT, name);
    let mut table = [0; N];
    let mut i = 0;
    while i < N {
        assert!(wide[i] > 0 && wide[i] < 65_536);
        table[i] = wide[i] as u16;
        i += 1;
    }
    table
}

/// The N numbers of the line of `text` that starts with `name`.
#[allow(long_running_const_eval)]
const fn line<const N: usize>(text: &[u8], name: &[u8]) -> [i32; N] {
    let mut at = 0;
    while !starts_with(text, at, name) {
        while text[at] != b'\n' {
            at += 1;
        }
        at += 1;
    }
    at += name.len();

    let mut values = [0; N];
    let mut i = 0;
    while i < N {
        let negative = text[at] == b'-';
        if negative {
            at += 1;
        }
        let mut value = 0;
        while text[at].is_ascii_digit() {
            value = value * 10 + (text[at] - b'0') as i32;
            at += 1;
        }
        values[i] = if negative { -value } else { value };
        i += 1;
        // One space between numbers, the end of the line after the last one.
        // Git may have turned it into CR LF.
        if i == N && text[at] == b'\r' {
            at += 1;
        }
        assert!(text[at] == if i < N { b' ' } else { b'\n' });
        at += 1;
    }
    values
}

const fn starts_with(text: &[u8], at: usize, name: &[u8]) -> bool {
    let mut i = 0;
    while i < name.len() {
        if text[at + i] != name[i] {
            return false;
        }
        i += 1;
    }
    true
}

#[cfg(test)]
mod tests {
    #[test]
    fn either_line_ending() {
        for text in [&b"a 1 -2\nb 3 4\n"[..], b"a 1 -2\r\nb 3 4\r\n"] {
            assert_eq!(super::line::<2>(text, b"a "), [1, -2]);
            assert_eq!(super::line::<2>(text, b"b "), [3, 4]);
        }
    }
}
