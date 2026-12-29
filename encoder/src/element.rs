// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright 2026 The OPY format authors

//! One element in one unit: the coded data of an AUDIO block (section 5).
//!
//! The first part holds the steps, the laws of the residuals and the prediction
//! coefficients. The second one holds the residuals, which are read without any
//! prediction.

use std::ops::Range;

use crate::block::{put_uv, Reader, StreamError};
use crate::coefficients::{CoefficientModels, Coefficients, MAX_ORDER};
use crate::cross::References;
use crate::filter::{AdaptiveFilter, FilterShape};
use crate::linear::Linear;
use crate::range_coder::{RangeDecoder, RangeEncoder};
use crate::residual::{self, Law, LawModels};
use crate::steps::Steps;

/// What the header and the unit say about the samples to come.
#[derive(Clone, Copy)]
pub struct Layout<'a> {
    /// `step_phase`, F.
    pub phase: usize,
    pub block_size: usize,
    pub filters: &'a [FilterShape],
}

/// Encodes `samples`. `choose` gives the coefficients of each active block,
/// from the range of the block and the coefficients of the one before.
pub fn encode<F>(
    samples: &[i32],
    steps: &Steps,
    references: &References,
    layout: Layout,
    choose: F,
) -> Vec<u8>
where
    F: FnMut(Range<usize>, &Coefficients) -> Coefficients,
{
    let mut coder = RangeEncoder::new();
    Steps::code(&mut coder, Some(steps), samples.len(), layout.phase).expect("steps are valid");
    if steps.is_silent() {
        return join(&coder.finish(), &[]);
    }
    let (values, blocks) = differences(samples, steps, references, layout, choose);

    let mut models = LawModels::new();
    let mut before = residual::START;
    let mut laws = vec![];
    for (piece, _) in steps.active(samples.len()) {
        before = residual::choose(&values[piece], before);
        models
            .code(&mut coder, before)
            .expect("the scales chosen exist");
        laws.push(before);
    }
    let mut models = CoefficientModels::new();
    let mut previous = &Coefficients::default();
    for coefficients in &blocks {
        models.code(&mut coder, coefficients, previous, references);
        previous = coefficients;
    }

    let pieces = steps.active(samples.len()).zip(&laws);
    let pieces = pieces.map(|((piece, _), &law)| (law, &values[piece]));
    join(&coder.finish(), &residual::encode(pieces))
}

/// The two parts. The first one is preceded by its length; nothing stands for
/// silence.
fn join(first: &[u8], second: &[u8]) -> Vec<u8> {
    let mut out = vec![];
    if !first.is_empty() || !second.is_empty() {
        put_uv(&mut out, first.len() as u64);
        out.extend(first);
        out.extend(second);
    }
    out
}

/// What the residuals of an element are: for each sample, [`residual::leaning`],
/// 0 in a silent piece; and the coefficients of the active blocks.
pub fn differences<F>(
    samples: &[i32],
    steps: &Steps,
    references: &References,
    layout: Layout,
    mut choose: F,
) -> (Vec<i32>, Vec<Coefficients>)
where
    F: FnMut(Range<usize>, &Coefficients) -> Coefficients,
{
    let mut values = vec![0; samples.len()];
    let mut blocks = vec![];
    let mut copy = samples.to_vec();
    predict::<false>(
        &mut copy,
        steps,
        references,
        layout,
        |block, previous| {
            let coefficients = choose(block, previous);
            blocks.push(coefficients.clone());
            Ok(coefficients)
        },
        |t, sample, prediction, step| {
            values[t] = residual::leaning(sample, prediction, step);
            Ok(sample)
        },
    )
    .expect("24-bit samples can always be coded");
    (values, blocks)
}

/// Decodes `length` samples.
pub fn decode(
    data: &[u8],
    length: usize,
    references: &References,
    layout: Layout,
) -> Result<Vec<i32>, StreamError> {
    let mut samples = Vec::new();
    samples
        .try_reserve_exact(length)
        .map_err(|_| StreamError::OutOfMemory)?;
    samples.resize(length, 0);
    if data.is_empty() {
        return Ok(samples);
    }
    let mut reader = Reader::new(data);
    let mut coder = RangeDecoder::new(reader.sized()?.rest());
    let steps = Steps::code(&mut coder, None, length, layout.phase)?;
    if steps.is_silent() {
        return Ok(samples);
    }

    let mut models = LawModels::new();
    let laws = steps
        .active(length)
        .map(|_| models.code(&mut coder, Law::default()))
        .collect::<Result<Vec<_>, _>>()?;
    // The residuals take the place of the samples, then become them.
    let mut residuals = residual::Reader::new(reader.rest());
    let mut odd = false;
    for ((piece, _), law) in steps.active(length).zip(laws) {
        residuals.read(law, &mut odd, &mut samples[piece])?;
    }
    let mut models = CoefficientModels::new();
    predict::<true>(
        &mut samples,
        &steps,
        references,
        layout,
        |_, previous| Ok(models.code(&mut coder, &Coefficients::default(), previous, references)),
        |_, leaning, prediction, step| residual::sample(leaning, prediction, step),
    )?;
    Ok(samples)
}

/// Runs the prediction over an element that is not silent. `coefficients` gives
/// those of each active block, from its range and those before. `sample` gets the
/// place, what `samples` holds there, the prediction and the step; it returns the
/// sample, which takes that place. Unless `DECODING`, `samples` holds the samples
/// from the start.
#[inline(always)]
fn predict<const DECODING: bool>(
    samples: &mut [i32],
    steps: &Steps,
    references: &References,
    layout: Layout,
    mut coefficients: impl FnMut(Range<usize>, &Coefficients) -> Result<Coefficients, StreamError>,
    mut sample: impl FnMut(usize, i32, i32, u32) -> Result<i32, StreamError>,
) -> Result<(), StreamError> {
    let length = samples.len();
    let mut current = Coefficients::default();
    let mut filters: Vec<_> = layout
        .filters
        .iter()
        .map(|&f| AdaptiveFilter::new(f))
        .collect();
    let mut linear = Linear::new(layout.block_size);
    let mut mix = vec![0i32; MAX_ORDER + layout.block_size];
    let mut ahead = vec![0i32; layout.block_size];

    for start in (0..length).step_by(layout.block_size) {
        let end = (start + layout.block_size).min(length);
        if steps.block_is_active(start, end) {
            current = coefficients(start..end, &current)?;
        }

        // Entry MAX_ORDER of `mix` is sample `start`. Past samples are
        // differenced again with the weights of this block.
        let past = start.min(MAX_ORDER);
        let first = MAX_ORDER - past;
        let used = first..MAX_ORDER + end - start;
        current.cross.mix(references, start - past, &mut mix[used]);
        linear.begin(&current.own, past);
        for i in 0..past {
            linear.push(samples[start - past + i] - mix[first + i]);
        }
        let mix = &mix[MAX_ORDER..];
        // An encoder knows all the samples, and so all these predictions.
        if !DECODING {
            linear.outputs(&samples[start..end], mix, &mut ahead);
        }

        for (part, step) in steps.parts(start..end) {
            let entries = part.start - start..part.end - start;
            let first = part.start;
            let samples = &mut samples[part];
            if step < 0 {
                samples.fill(0);
                for &mixed in &mix[entries] {
                    if DECODING {
                        linear.push(-mixed);
                    }
                    for filter in &mut filters {
                        filter.learn(0, 0);
                    }
                }
                continue;
            }
            let part = Part {
                first,
                step: step as u32,
                mix: &mix[entries.clone()],
                ahead: &ahead[entries],
            };
            let (linear, sample) = (&mut linear, &mut sample);
            match filters.as_mut_slice() {
                [] => part.predict::<DECODING, 0>(samples, linear, sample, []),
                [a] => part.predict::<DECODING, 1>(samples, linear, sample, [a]),
                [a, b] => part.predict::<DECODING, 2>(samples, linear, sample, [a, b]),
                [a, b, c] => part.predict::<DECODING, 3>(samples, linear, sample, [a, b, c]),
                [a, b, c, d] => part.predict::<DECODING, 4>(samples, linear, sample, [a, b, c, d]),
                _ => unreachable!("the header allows no more filters"),
            }?;
        }
    }
    Ok(())
}

/// Samples of the same step.
struct Part<'a> {
    /// The place of the first one.
    first: usize,
    step: u32,
    mix: &'a [i32],
    /// The linear predictions, for an encoder only.
    ahead: &'a [i32],
}

impl Part<'_> {
    /// Kept apart for each number of filters: without any, nothing is left of
    /// them in the loop.
    #[inline(never)]
    fn predict<const DECODING: bool, const N: usize>(
        &self,
        samples: &mut [i32],
        linear: &mut Linear,
        sample: &mut impl FnMut(usize, i32, i32, u32) -> Result<i32, StreamError>,
        mut filters: [&mut AdaptiveFilter; N],
    ) -> Result<(), StreamError> {
        let known = self.mix.iter().zip(self.ahead);
        for ((t, x), (&mixed, &ahead)) in (self.first..).zip(samples).zip(known) {
            let linear_output = if DECODING {
                linear.output(mixed)
            } else {
                ahead
            };
            let outputs = filters.each_ref().map(|filter| filter.output());
            let prediction = linear_output + outputs.iter().sum::<i32>();
            let prediction = prediction.clamp(-(1 << 23), (1 << 23) - 1);

            *x = sample(t, *x, prediction, self.step)?;

            // Each filter predicts what the ones before it left over.
            let mut left = *x - linear_output;
            for (filter, output) in filters.iter_mut().zip(outputs) {
                let error = left - output;
                filter.learn(left, error);
                left = error;
            }
            if DECODING {
                linear.push(*x - mixed);
            }
        }
        Ok(())
    }
}
