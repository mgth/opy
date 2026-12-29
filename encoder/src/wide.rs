// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright 2026 The OPY format authors

//! Copies of the hot loops for wider vectors, chosen when the program runs.
//!
//! A program built for every x86-64 processor may only use vectors of 128
//! bits. [`wide!`] compiles a loop three times, for 128, 256 and 512 bits, and
//! calls the widest copy that the processor has. All copies do the same
//! operations in the same order, so the stream never depends on the machine:
//! in particular, none fuses a multiplication with an addition.

/// Vectors that this processor has. Only this module makes one, from what the
/// processor answers: that is what makes the calls of [`wide!`] sound.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Width(Kind);

/// What a [`Width`] stands for. Having one of these proves nothing.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    /// What the whole crate is built for.
    Base,
    /// AVX2: 256 bits.
    #[cfg(target_arch = "x86_64")]
    Avx2,
    /// AVX-512 F, BW, DQ and VL: 512 bits.
    #[cfg(target_arch = "x86_64")]
    Avx512,
}

impl Width {
    /// The widest that this processor has. The standard library remembers the
    /// answer of the processor: this costs a few instructions.
    #[inline]
    pub fn detect() -> Self {
        #[cfg(target_arch = "x86_64")]
        {
            // Also asked of a processor with AVX-512: `at_most_256` relies on it.
            if is_x86_feature_detected!("avx2") {
                if is_x86_feature_detected!("avx512f")
                    && is_x86_feature_detected!("avx512bw")
                    && is_x86_feature_detected!("avx512dq")
                    && is_x86_feature_detected!("avx512vl")
                {
                    return Width(Kind::Avx512);
                }
                return Width(Kind::Avx2);
            }
        }
        Width(Kind::Base)
    }

    #[cfg(target_arch = "x86_64")]
    #[inline]
    pub fn kind(self) -> Kind {
        self.0
    }

    /// The same without vectors of 512 bits.
    pub fn at_most_256(self) -> Self {
        match self.0 {
            #[cfg(target_arch = "x86_64")]
            Kind::Avx512 => Width(Kind::Avx2),
            _ => self,
        }
    }

    /// All that this processor has, for tests.
    #[cfg(test)]
    pub fn all() -> Vec<Self> {
        match Self::detect().0 {
            Kind::Base => vec![Width(Kind::Base)],
            #[cfg(target_arch = "x86_64")]
            Kind::Avx2 => vec![Width(Kind::Base), Width(Kind::Avx2)],
            #[cfg(target_arch = "x86_64")]
            Kind::Avx512 => vec![Width(Kind::Base), Width(Kind::Avx2), Width(Kind::Avx512)],
        }
    }
}

/// `wide!(fn name(a: A) -> R = base, avx2, avx512);` defines `name(width, a)`,
/// which runs one of the three given functions, compiled for that width. They
/// must be `#[inline(always)]`, and are usually one generic function with
/// different numbers of variables to keep in registers.
macro_rules! wide {
    ($(#[$meta:meta])* $vis:vis fn $name:ident($($arg:ident: $type:ty),* $(,)?) $(-> $result:ty)?
        = $base:expr, $avx2:expr, $avx512:expr;) => {
        $(#[$meta])*
        #[inline]
        #[allow(clippy::too_many_arguments)]
        $vis fn $name(width: $crate::wide::Width, $($arg: $type),*) $(-> $result)? {
            #[cfg(target_arch = "x86_64")]
            {
                #[target_feature(enable = "avx2")]
                fn avx2($($arg: $type),*) $(-> $result)? {
                    ($avx2)($($arg),*)
                }
                #[target_feature(enable = "avx512f,avx512bw,avx512dq,avx512vl")]
                fn avx512($($arg: $type),*) $(-> $result)? {
                    ($avx512)($($arg),*)
                }
                match width.kind() {
                    // SAFETY: only `Width::detect` makes this kind of width, once
                    // the processor has said that it has these features.
                    $crate::wide::Kind::Avx512 => return unsafe { avx512($($arg),*) },
                    // SAFETY: as above.
                    $crate::wide::Kind::Avx2 => return unsafe { avx2($($arg),*) },
                    $crate::wide::Kind::Base => {}
                }
            }
            let _ = width;
            ($base)($($arg),*)
        }
    };
}
pub(crate) use wide;
