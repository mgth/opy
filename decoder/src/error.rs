// SPDX-License-Identifier: Apache-2.0
// Copyright 2026 The OPY format authors

use crate::head::VERSION;
use core::fmt;

/// Why a stream cannot be decoded.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum Error {
    /// The file does not start with `OPY` and a digit.
    NotThisFormat,
    /// The data ends inside a field, a block, or before the last sample.
    Truncated,
    /// A `uv` longer than nine bytes.
    IntegerTooLong,
    /// A `str` that is not UTF-8.
    InvalidText,
    /// The check of a block of this type is wrong: the data is damaged or, for
    /// a UNIT (type 3), it may belong to a stream with other settings.
    Damaged(u64),
    /// A block of an unknown odd type, which a decoder must not skip.
    UnknownBlock(u64),
    /// A block of a known type where it is not allowed, or once too often.
    MisplacedBlock(u64),
    /// A format version other than that of this decoder, in the signature or in HEAD.
    UnsupportedVersion(u8),
    /// The stream uses prediction between elements, and this decoder was built
    /// without it (INT-2d).
    CrossPredictionLeftOut,
    /// The stream goes beyond what the level that it claims allows (section 10).
    LevelExceeded(Limit),
    /// A UNIT of this many bytes, more than HEAD states.
    UnitLargerThanStated(u64),
    /// A field of HEAD, named here, has a value not allowed in version 1.
    InvalidHead(&'static str),
    /// The stream is valid but larger than this decoder accepts (PL-1).
    LimitExceeded(Limit),
    /// The system refused the memory needed.
    OutOfMemory,
    /// The number of a unit is not the one expected.
    InvalidUnitIndex(u64),
    /// A unit does not start where the one before ends, or where a stream may
    /// still have samples.
    InvalidUnitStart(u64),
    /// The sample count of a unit is 0, above the unit size, or beyond the end
    /// that HEAD states.
    InvalidUnitCount(u64),
    /// `step_phase` is above 159.
    InvalidStepPhase(u64),
    /// An element index not below the number of elements.
    InvalidElement(u64),
    /// A unit has no AUDIO block for this element.
    MissingElement(usize),
    /// The coded data of this element holds a value that is not allowed.
    InvalidAudio(usize),
    /// The bytes of the unit are as they were written, and yet the samples of this
    /// element are not those that its DIGEST tells (5.8): this decoder or the encoder is
    /// at fault.
    WrongDigest {
        /// Number of the unit.
        unit: u64,
        /// Index of the element.
        element: usize,
    },
    /// A block of this name (sections 5.8 to 9) holds a value that is not
    /// allowed.
    InvalidMetadata(&'static str),
    /// There is metadata, but no PROGRAMME to interpret it.
    MissingProgramme,
}

/// The limit that a stream exceeds: one of [`crate::Limits`], or of its level.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum Limit {
    /// Number of elements.
    Elements,
    /// Sample rate.
    SampleRate,
    /// Samples per unit, of one element.
    UnitSize,
    /// Samples held in memory for one unit, over the elements decoded.
    UnitSamples,
    /// Total taps of the adaptive filters.
    Taps,
    /// The level that the stream claims, or that it claims none.
    Level,
    /// Elements of one coding group.
    GroupElements,
    /// References of an element in one prediction block.
    References,
    /// UNIT blocks that begin in one second.
    UnitsPerSecond,
    /// Bytes of a UNIT block.
    UnitBytes,
    /// Events of an element in one second.
    Events,
    /// Curves of a property of an element in one second.
    Curves,
    /// Bytes of PROGRAMME and of the SOURCE blocks before the first unit.
    ConfigurationBytes,
}

impl fmt::Display for Limit {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Limit::Elements => "elements",
            Limit::SampleRate => "sample rate",
            Limit::UnitSize => "samples per unit",
            Limit::UnitSamples => "samples per unit over all elements",
            Limit::Taps => "taps of the adaptive filters",
            Limit::Level => "level",
            Limit::GroupElements => "elements of a coding group",
            Limit::References => "references of an element",
            Limit::UnitsPerSecond => "units per second",
            Limit::UnitBytes => "bytes of a unit",
            Limit::Events => "motion events per second",
            Limit::Curves => "curves per second",
            Limit::ConfigurationBytes => "bytes of the programme description",
        })
    }
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Error::NotThisFormat => write!(f, "not a file of this format"),
            Error::Truncated => write!(f, "the data ends too early"),
            Error::IntegerTooLong => write!(f, "integer longer than nine bytes"),
            Error::InvalidText => write!(f, "text that is not UTF-8"),
            Error::Damaged(3) => {
                write!(f, "wrong check of a unit: damaged, or from a stream with other settings")
            }
            Error::Damaged(t) => write!(f, "damaged block (type {t}): wrong check"),
            Error::UnknownBlock(t) => write!(f, "unknown block that must be understood (type {t})"),
            Error::MisplacedBlock(t) => write!(f, "misplaced or repeated block (type {t})"),
            Error::UnsupportedVersion(v) => {
                write!(f, "unsupported format version {v}, this program reads version {VERSION}")
            }
            Error::CrossPredictionLeftOut => write!(
                f,
                "the stream uses prediction between elements, \
                 which was left out of this decoder when it was built"
            ),
            Error::InvalidHead(field) => write!(f, "invalid header field: {field}"),
            Error::LimitExceeded(limit) => {
                write!(f, "the stream exceeds a limit of this decoder: {limit}")
            }
            Error::LevelExceeded(limit) => {
                write!(f, "the stream goes beyond the level that it claims: {limit}")
            }
            Error::UnitLargerThanStated(bytes) => {
                write!(f, "a unit of {bytes} bytes, larger than the header states")
            }
            Error::OutOfMemory => write!(f, "not enough memory"),
            Error::InvalidUnitIndex(i) => write!(f, "unexpected unit number {i}"),
            Error::InvalidUnitStart(start) => write!(f, "a unit at the wrong sample: {start}"),
            Error::InvalidUnitCount(k) => write!(f, "wrong sample count in a unit: {k}"),
            Error::InvalidStepPhase(h) => write!(f, "invalid step phase {h}"),
            Error::InvalidElement(e) => write!(f, "invalid element index {e}"),
            Error::MissingElement(e) => write!(f, "a unit has no audio for element {e}"),
            Error::InvalidAudio(e) => write!(f, "invalid coded audio in element {e}"),
            Error::WrongDigest { unit, element } => write!(
                f,
                "wrong samples in element {element} of unit {unit}, though the data is not \
                 damaged: a fault of this decoder or of the encoder"
            ),
            Error::InvalidMetadata(name) => write!(f, "invalid value in a {name} block"),
            Error::MissingProgramme => write!(f, "metadata without a programme description"),
        }
    }
}

impl core::error::Error for Error {}
