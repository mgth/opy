// SPDX-License-Identifier: Apache-2.0
// Copyright 2026 The OPY format authors

//! Section 5.8: DIGEST, by which a fault of the decoder itself can be seen.

use crate::blocks::{crc32_of_words, Fields};
use crate::Error;

const DIGEST: Error = Error::InvalidMetadata("DIGEST");

/// What the samples of a unit must be, by element.
#[derive(Debug, Clone, Copy)]
pub struct Digest<'a> {
    /// Four bytes per element.
    values: &'a [u8],
}

impl<'a> Digest<'a> {
    /// Reads the payload of a DIGEST block. `None` if it has another method than that of
    /// this version: the block is then ignored.
    pub(crate) fn parse(payload: &'a [u8], elements: usize) -> Result<Option<Self>, Error> {
        let mut fields = Fields::new(payload);
        if fields.uv()? != 0 {
            return Ok(None);
        }
        let values = fields.bytes(4 * elements as u64).map_err(|_| DIGEST)?;
        Ok(Some(Digest { values }))
    }

    /// The crc32 of the samples of an element, or `None` if there is no such element.
    pub fn value(&self, element: usize) -> Option<u32> {
        let value = self.values.chunks_exact(4).nth(element)?;
        Some(u32::from_le_bytes([value[0], value[1], value[2], value[3]]))
    }

    /// Whether these are the samples of the element.
    pub(crate) fn is_of(&self, element: usize, samples: &[i32]) -> bool {
        self.value(element) == Some(crc32_of_words(samples))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn check_value_of_the_text() {
        let digest = Digest { values: &0xB297_FDB3u32.to_le_bytes() };
        assert!(digest.is_of(0, &[1, -1, 8_388_607]));
        assert!(!digest.is_of(0, &[1, -1, 8_388_606]));
        assert!(!digest.is_of(1, &[1, -1, 8_388_607]));
    }

    #[test]
    fn payloads() {
        let read = |payload: &[u8]| Digest::parse(payload, 2).map(|d| d.and_then(|d| d.value(1)));
        assert_eq!(read(&[0, 1, 0, 0, 0, 2, 0, 0, 0]), Ok(Some(2)));
        assert_eq!(read(&[0, 1, 0, 0, 0, 2, 0, 0, 0, 9]), Ok(Some(2)));
        assert_eq!(read(&[0, 1, 0, 0, 0, 2, 0, 0]), Err(DIGEST));
        assert_eq!(read(&[1]), Ok(None));
        assert!(read(&[]).is_err());
    }
}
