# OPY format — requirements

Status: draft 4, 2026-12-25. The bitstream itself is described in
[BITSTREAM.md](BITSTREAM.md). Working title only; the format has no name yet.

This document states what the format must do and why. It does not design the
bitstream. Each requirement has an identifier so that later design documents
and conformance tests can point at it. MUST, SHOULD and MAY are used in their
usual sense.

## 1. Purpose

A free, openly specified format for object-based and channel-based spatial
audio that:

- re-encodes every spatial audio format we know without losing what the
  source says;
- carries several languages in one stream at little more than the cost of
  their dialogue;
- uses the redundancy between objects to make the stream smaller;
- offers a lossless tier, and a lossy tier whose best quality cannot be told
  from lossless by expert listeners.

## 2. What the existing formats taught us

Drawn from existing decoders and encoders of these formats.

| Source | Audio coding | Scene description | Consequence here |
|---|---|---|---|
| Lossless home object format (MLP family) | lossless, integer matrices | at most 16 elements; positions as integer codes (1/62 of the room in x and y, 1/15 in z); up to 8 updates per access unit, each dated to the sample, with a ramp; zones, snap, size, screen anchoring | keep source codes, sample-accurate events |
| Lossy home object format (parametric objects over a 5.1/7.1 core) | lossy core, at most 15 objects rebuilt parametrically | same object payload | the source is already degraded |
| DTS:X | lossless or lossy carrier | polar positions; objects folded into the bed and removed by stated rows or by re-rendering | native polar coordinates; objects unfolded by the transcoder |
| Auro-3D | channels hidden in PCM low bits | channels only, two height tiers | beds with explicit poses |
| IAMF | Opus, FLAC, LPCM; elements coded independently | beds, ambisonics, objects (v2.0), mix presentations | the open reference point; no joint coding |
| Production masters (ADM/BW64, master file sets) | PCM | superset: importance, decorrelation, trims, warp, binaural modes, dialogue and music flags | target metadata model |

Three lessons paid for in measurements:

- **Unspecified rendering is expensive.** Fold laws had to be measured.
  Without a normative renderer, fidelity cannot be verified.
- **Embedded folds cost bitrate.** A 2/6/8-channel presentation hierarchy
  added 38.8 % to a lossless stream before optimisation, 5.8 % after.
- **Object caps force clustering**, the largest loss of spatial fidelity in
  the whole delivery chain.

## 3. Scope

- **SC-1** In scope: file storage and on-demand streaming.
- **SC-2** Out of scope: low-latency live use. The format MAY use long frames
  and look-ahead.
- **SC-3** Out of scope: digital rights management, stream signatures tied to
  a vendor key, and S/PDIF or HDMI transport to third-party equipment. One
  private encapsulation in IEC 61937 bursts is defined
  ([IEC61937.md](IEC61937.md)), for a synchronous link between two machines
  that both know this format. No other equipment recognises it.
- **SC-4** Source formats the format MUST be able to re-encode faithfully
  (see FI-1):
  - the consumer formats for which a decoder was at hand: the lossless and
    lossy home object formats, DTS:X on both carriers, Auro-3D, IAMF;
  - production masters: ADM/BW64 and master file sets;
  - cinema object formats (IAB / SMPTE ST 2098-2 class), up to 118 objects
    over a bed.
- **SC-5** MPEG-H 3D Audio, AC-4 and 360 Reality Audio are in scope for the
  scene model only: every scene feature they define MUST have a
  representation. No decoder of them was at hand, so round-trip fidelity for
  these is a stated goal, not a verified claim, until a decoder exists.

## 4. Scene model

- **SM-1** A programme is a set of elements. An element is one of: a fixed
  channel with an explicit pose, a dynamic object, or an ambisonic scene of
  stated order and normalisation.
- **SM-2** Fixed channels MUST carry a label and MAY carry an explicit pose
  (azimuth, elevation). Height-tier and top-tier speakers are distinct.
  LFE channels are identified as such.
- **SM-3** Object positions MUST be expressible natively in both room-relative
  Cartesian and listener-relative polar coordinates, including positions
  below the floor and an explicit distance. A stream states which it uses per
  object; no conversion is forced on encode.
- **SM-4** The object metadata set MUST be a superset of the production
  masters: gain, size (scalar and per axis), zone constraints, snap,
  screen anchoring and scaling, decorrelation,
  importance, divergence, dialogue and music flags, and downmix and trim
  hints. Every field is **carried**, with the meaning its source gives it
  documented. Which fields the normative renderer acts on is a separate
  matter, set by RE-2. For now, downmix and trim hints are carried only inside
  the opaque source metadata of SM-8, which a player ignores: native fields wait
  (BITSTREAM.md, B-11).
- **SM-4b** The scene model has no "elevation enabled" field. In the
  source that has one (ETSI TS 103 420, clause 5.6.1.6.2) it is the
  vertical zone constraint: false excludes the top-bottom zone. Measured
  over our corpus it is only ever false while the object sits at height
  zero (17 tracks, 4 films, never with a height above zero), so the
  position already says it. A transcoder writes the object at height zero
  and keeps the source flag only inside the opaque source metadata of SM-8.
- **SM-4a** Per-object headphone settings of a source (binaural render
  mode, a stereo-instead-of-binaural flag, head-tracking mode) are not
  fields of the scene model. They survive only inside the opaque source
  metadata of SM-8, which a decoder passes through and the normative
  renderer never parses.
- **SM-5** Metadata events are dated to the sample and carry an explicit ramp
  length and interpolation rule. Several events per frame per object are
  allowed.
- **SM-5a** The interpolation rule goes beyond linear ramps, and keeps two
  things apart:
  - the **path** in space: jump, straight line, or cubic Bezier curve with
    two control points;
  - the **progress** along it in time: linear, a small set of named easings,
    or a free curve with two control points. The same progress curves apply
    to gain and size.

  A simple player MUST be able to follow every trajectory with linear
  ramps alone. The base metadata therefore holds only jumps and linear
  ramps, and is complete by itself. A curve is an optional addition, in a
  block that a simple player skips by its length: it replaces a run of base
  ramps, with the same start and end points and times, and states the
  largest distance between the two. The encoder computes the base ramps.

  Curves are evaluated in integers with a stated rounding, so every decoder
  obtains the same position. Ramps of a source format are stored as they
  are, never refitted into curves (FI-1): curves serve native authoring and
  conversions that declare themselves lossy.
- **SM-6** The syntax MUST NOT cap the number of elements. Decoder capability
  is bounded by profiles and levels (PL-1).
- **SM-7** The stream never stores an element folded into other elements.
  A source that does (DTS:X-style carriers) is unfolded by the transcoder,
  and the stream stores the unfolded elements. Fidelity under FI-1 is
  judged on those decoded elements.
- **SM-8** Metadata a source format defines that this model does not
  interpret MUST be carried verbatim in a tagged, skippable container, so
  that a transcode back to the source is possible. When a stream holds
  versions that come from different sources, the container says which source
  it belongs to.

## 5. Fidelity

- **FI-1** "Faithful re-encoding" of a source means, in lossless mode: the
  decoded PCM of every element is reproduced bit for bit, every metadata
  event is reproduced with its original integer code (or that code times the
  whole ratio of its denominator in the stream to that of the source, where the
  grid of the stream is finer), sample position and
  ramp, and stream-level properties (loudness, dialogue level, dynamic range
  data, presentation list) are preserved. What the source repeats without any
  effect on playback (a value stated again at rest, an event left without any
  value) MAY be left out of the events, if the message of the source that
  states it is kept in a SOURCE block (SM-8). Without that block, the event is
  written.
- **FI-2** The stream records provenance: the tool that produced the stream
  and, for each source, its format, whether its audio was itself lossy, and
  which elements come from it. A lossy-source flag tells a player that
  bit-exactness is relative to the decoded source, not to a master. Another one
  tells that the encoder rounded the samples (CQ-2a): bit-exactness is then
  relative to the rounded samples, and the file is not the faithful
  re-encoding of FI-1.
- **FI-3** Conformance for FI-1 is an automated round trip per source format:
  decode source, encode, decode, compare PCM and every event. An event left
  out under FI-1 is looked for in the source data.
- **FI-4** No embedded channel presentations. Lower layouts are obtained by
  rendering, driven by author downmix coefficients and trims in the
  metadata. A source's stated downmix behaviour MUST be representable that
  way. For now, these coefficients and trims are carried only inside the
  opaque source metadata of SM-8, so no renderer of this format can act on
  them yet (BITSTREAM.md, B-11).

## 6. Coding modes and quality

- **CQ-1** Two coding modes share the scene model, the metadata syntax and
  the container bindings: a lossless mode and a lossy mode. There is no
  lossy core with a lossless residual layer.
- **CQ-2** Lossless mode: bit-exact for integer PCM up to 24 bits (32 SHOULD
  be supported) at 44.1 to 192 kHz.
- **CQ-2a** Near-lossless: an encoder MAY, if the user asks for it, round the
  samples to fewer bits before it codes them in the lossless mode. The file
  then says so (BITSTREAM.md, section 6.4). Nothing else changes: the format,
  the decoders, and what is decoded, which is exactly what was coded. The
  choice of the bits belongs to the encoder. The one in this repository relies
  on masking by the whole mix, as CQ-4 allows and CQ-3 does not: it makes no
  claim of transparency, least of all for one element alone, and it is never
  the default. No listening test has been made yet (CQ-5).
- **CQ-3** Lossy mode has several quality tiers. The top tier MUST be
  transparent **per element in isolation**: an expert listener cannot tell
  any single decoded element from its source. It therefore stays transparent
  under any rendering and any interaction (a language muted, dialogue
  raised, head tracking).
- **CQ-4** Lower lossy tiers MAY exploit masking across elements in the
  rendered mix, and MAY be layered (a base plus enhancement) so that one
  encode serves several bitrates. They use no parametric object or
  parametric spatial coding tool. It is accepted that, at streaming
  bitrates, the format is less efficient than codecs that use them; this
  can be revisited in a later version, after the review of OP-2a.
  Measured on 2026-12-15 on 42 two-minute windows of 14 films (12 to 14
  elements each, from the lossless home format), every element coded alone
  as mono Opus, variable rate, no joint tool: the sum averages 323 kbit/s
  at a nominal 32 kbit/s per element, 488 at 48, 671 at 64 and 1 014 at 96
  (worst window 1 324). The parametric lossy tracks of the same films run
  at 768 or 1 024 kbit/s. Bitrate only: no listening test ties these
  figures to a quality level. The rule therefore costs little down to
  about 500 kbit/s for a dozen elements and starts to bind below about
  400 kbit/s, where waveform coding leaves under 32 kbit/s per element.
- **CQ-5** Transparency under CQ-3 is demonstrated by ABX or ITU-R BS.1116
  tests with expert listeners on a published critical corpus, on loudspeakers
  and on binaural rendering, with elements auditioned alone as well as in
  the mix. MUSHRA is used for the lower tiers only.
- **CQ-6** Target bitrates per tier are to be set once the coding toolbox is
  known.

## 7. Inter-element redundancy

- **INT-1** The format MUST provide tools that remove redundancy between
  elements, in both coding modes.
- **INT-2** Lossless and top-tier lossy coding may only remove redundancy,
  never rely on masking by other elements. The rounding of CQ-2a comes before
  the coding, and is not bound by this. Expected tools: adaptive integer
  matrices over element groups; detection of identical or scaled copies.
  Prediction of one element from another with a delay is deferred (INT-2b).
- **INT-2a** In both coding modes, matrices and rotations across elements
  change at block boundaries only, implicitly. They are not interpolated
  between updates, and the stream carries no start time, end time or
  duration for a change of matrix.
- **INT-2b** Prediction between elements with a delay is deferred to a
  later version of the format, not before 2028-09, and after the review of OP-2a.
  The bitstream reserves room for it under PL-4. Reason:
  it saves only 0.8 % more than the same prediction without delay (LL-M).
- **INT-2c** Prediction between elements without delay is part of the
  format. It, and the way its reference elements are signalled, MUST be
  designed from pre-2000 prior art (lossless matrixing, lifting). That is a
  rule of design, not a guarantee: see the patent notice (OP-5), and INT-2d
  for leaving the tool out, which costs 5.9 % in bitrate (LL-M).
- **INT-2d** Prediction between elements can be left out, so that users can
  act on the patent notice (OP-5). This covers INT-2c.
  - The stream header carries a flag stating whether the stream uses it. A
    stream whose flag is clear MUST NOT use it anywhere, and every decoder
    of the matching profile and level can play it.
  - The reference encoder has an option that produces such streams.
  - The reference decoder and encoder have a build option that leaves the
    code of the tool out. A decoder built that way MUST read the flag before
    decoding any audio, and refuse a stream that uses the tool with an error
    that names the reason. It MUST NOT play it with missing or wrong
    elements.
- **INT-M** (measurement, 2026-12-15, not a requirement) On 42 two-minute
  windows of 14 films from the lossless home format (12 to 14 elements,
  already reduced by the source's own object clustering; mean absolute
  correlation between elements 0.14), a block-wise zero-lag prediction of
  each element from the louder ones, kept per block only when it saves
  bits, shrinks a per-element FLAC encode by 2.5 % on average (median
  window 1.6 %, best 21 %, worst film 0 %). Adding one delay per reference
  brought nothing with a simple search. A Gaussian rate model of a per-band
  rotation across elements, at equal distortion, predicts 11 to 16 % for
  the lossy mode (a model, not an encoder). Weights chosen to minimise
  plain energy made the lossless encode larger: they must be fitted after
  the element's own short-term predictor and must respect its sample step
  (most elements here use 20 of 24 bits). Not measured: production masters
  with many objects.
- **LL-M** (measurement, 2026-12-22, not a requirement) An integer lossless
  encoder and decoder were written and run on 42 two-minute windows of 14
  films from the lossless home format, every window decoded back bit-exact.
  Candidate scheme, per element, with an access point every second:
  1. the sample step (unused low bits) is coded per block of 160 samples; in
     10 of the 14 films it changes at that rate;
  2. a weighted sum of the elements already decoded, at the same instant, is
     subtracted (integer weights, constant within a 100 ms block);
  3. the difference is predicted from at most its 24 previous samples, with
     coefficients sent in the same block;
  4. the residual goes through an adaptive binary arithmetic coder (replaced
     on 2026-12-25, see section 14).

  | Coder | kbit/s | Against FLAC -8 |
  |---|---|---|
  | FLAC -8, per element | 2819 | |
  | Scheme above | 2379 | -15.6 % (by film: -7.2 to -23.5 %) |
  | + adaptive filters of 32 and 16 taps | 2366 | -16.1 % |
  | + adaptive filters of 256, 32 and 16 taps | 2348 | -16.7 % |
  | Heavy floating-point reference (ideal code length) | 2288 | -18.8 % |
  | Scheme above, without step 2 (no prediction between elements) | 2520 | -10.6 % |
  | + adaptive filters of 256, 32 and 16 taps, without step 2 | 2485 | -11.8 % |
  | Lossless home format, elements and object metadata | 3302 | +17.1 % |
  | Same, with its 2.0, 5.1 and 7.1 presentations | 3733 | +32.4 % |

  The last two rows re-encode the same elements in the home format with an
  encoder of that format at its strongest setting; its elements decode back bit-exact.
  At equal elements the scheme is 28.0 % smaller (by film: 13.5 to 35.8 %;
  smaller on all 42 windows), and 23.7 % smaller without prediction between
  elements. Two differences favour the scheme: it does not write object
  metadata yet (moving instead of static objects costs the home format about
  2 kbit/s), and it has an access point every second where the home format
  restarts about every 0.1 s. The presentations have no counterpart here,
  since the renderer computes them; 12 windows lack them in a few intervals.

  Decoding 16 elements runs at 33, 20 and 8 times real time for the three
  integer variants, on one core of a Ryzen 9 9950X with 128-bit SIMD. On 16
  other films: adding delays between elements saves 0.8 % more, and an access
  point every second costs 0.5 % against one every ten seconds. A small
  neural network on top of a reference like the last row saved 1.0 to 1.2 %
  for 10 000 to 48 000 operations per sample: not retained for the lossless
  mode. Not measured: embedded hardware (PL-2). Here an element could refer to
  every element decoded before it; GR-M gives the cost of limiting that. Block-wise weights are fitted after the
  short-term predictor, as INT-M found necessary; INT-M's 2.5 % came from a
  simpler search on top of FLAC.
- **LA-M** (measurement, 2026-12-16, not a requirement) On 32 two-minute
  windows of 16 films carrying two lossless object tracks in different
  languages (12 elements each), after aligning the versions and predicting
  each element of the second version from all elements of the first
  (block-wise, zero lag), the second version shrinks by 15.7 % on average
  (median window 12 %; from 0 % to 60 % by film), so the pair shrinks by
  9 %. The lossy rate model gives 12 to 14 % on the pair. Only 5 of 12
  elements on average have a counterpart correlated above 0.99: each
  version was reduced to its elements separately by the source's own
  clustering, so the shared music and effects no longer sit in matching
  elements. This is a floor for re-encoded discs. A stream authored from
  masters, which shares music and effects elements before any reduction
  (LA-3), is expected to do far better; that case is not measured. This gain
  is given up: see LA-4.
- **INT-3** Element grouping for joint coding is a property of the stream,
  chosen by the encoder and signalled, not fixed by element type.
- **INT-4** Dropping an element at playback (a muted language) MUST NOT
  require decoding elements outside its joint-coding group and its declared
  references.
- **GR-M** (measurement, 2026-12-23, not a requirement) Cost of limiting
  prediction between elements, scheme of LL-M, 30 seconds of each of the 42
  windows, bitrate against no limit. Groups are fixed for the window and
  chosen by the encoder, which joins the elements that predict each other
  best.

  | Limit | Average | Worst window |
  |---|---|---|
  | groups of at most 8 elements | +0.5 % | +1.7 % |
  | groups of at most 6 | +0.8 % | +2.1 % |
  | groups of at most 4 | +1.3 % | +9.6 % |
  | groups of at most 3 | +1.9 % | +9.6 % |
  | groups of at most 2 | +2.6 % | +11.3 % |
  | at most 4 references per element and block, no groups | +0.04 % | +0.3 % |
  | at most 2 references | +0.3 % | +1.4 % |
  | at most 1 reference | +1.0 % | +9.3 % |
  | no prediction between elements | +5.3 % | +27.1 % |

  Cutting a single element off from all the others, as a dialogue element
  that can be muted would be, costs 0.8 % on average and 0.15 % in the
  median case (172 cases: every element of one window per film; 90 % are
  below 1.9 %, the worst is 15.1 %, for an element correlated at
  0.94 with another one). Which elements carry dialogue is not known in this
  corpus, so these figures cover all elements alike.

## 8. Languages and alternate content

- **LA-1** Elements belong to groups tagged with a role (dialogue, music and
  effects, audio description, commentary, and extensible) and a BCP 47
  language.
- **LA-2** The stream declares a list of presentations. Each presentation
  is complete and self-contained: it names every element it plays, with its
  own loudness data (LA-5). A language version is one presentation. The
  format does not describe a presentation as a common bed plus a selectable
  subset of objects, and carries no metadata that conditions which choices
  a player offers. Sharing of elements between presentations (LA-3)
  is a coding matter, invisible at this level.
- **LA-3** When a dubbed version shares its music and effects with the
  original, those elements are stored once.
- **LA-4** Withdrawn on 2026-12-24. It let the elements of a complete dubbed
  mix be predicted from those of the original. Languages are meant to share
  the elements without speech (LA-3) and to have their voices in elements of
  their own: nothing common is left to predict. No version of the bitstream
  ever had it. Two complete mixes may still stand in one file, each at its
  full cost.
- **LA-5** Loudness, dialogue level and dynamic range data are stated per
  presentation.

## 9. Rendering and interaction

- **RE-1** Decoding is normative and bit-exact: integer arithmetic, one
  correct output per stream.
- **RE-2** The specification includes a normative reference renderer for a
  set of standard loudspeaker layouts and for binaural output. It is the
  yardstick for fidelity tests. It defines normative behaviour only for some
  of the metadata: position, gain, distance, snap to the nearest loudspeaker,
  extent by a spread-based method, screen scaling, static downmix and
  trims. It has no model of speaker zones, and it never chooses a rendering
  path from a content type (dialogue, music). Its first version leaves out
  snap, extent, screen scaling, and the downmix and trims of the author;
  until a later one has them, they are treated as the fields of RE-2a, and
  the reference renderer does not apply the downmix and trims of FI-4. The
  measurement in RE-2a covers none of screen scaling, downmix and trims.
- **RE-2a** For the remaining fields of SM-4 (zone constraints,
  decorrelation, virtual-source size) the specification documents the source's meaning and gives informative
  guidance only. The reference renderer ignores them or approximates them
  with the normative set. A fidelity test therefore compares decoded elements
  and metadata exactly, and compares rendered output only for content that
  uses the normative set. A later version may add to it, after the review of
  OP-2a.
  Measured on 2026-12-15 over the metadata of 636 consumer tracks of the
  lossless and lossy home object formats (447 films, 7 618 objects, about
  13 000 object-hours): no object ever carries a zone constraint, a
  non-zero size or the snap flag; the only rendering constraint in use is
  "elevation disabled", on 145 objects in 4 films (2.2 % of object time in
  the lossless format). Consumer streams therefore lose nothing under this
  rule; the cost falls on production masters and cinema sources (SC-4),
  of which the corpus holds none, so it is still unmeasured there.
- **RE-3** Players are free to use another renderer. Conformance of a player
  covers decoding and metadata interpretation, not its rendering.
- **RE-4** Interaction is limited to two things: choosing one presentation
  from the list of LA-2, and applying a gain to an element group within a
  fixed minimum and maximum stated for that group. The gain is keyed to the
  group's identity, not to its role or content type. The format defines no
  channel for carrying user control data and no time-varying interaction
  rules.

## 10. Loudness and dynamics

- **LD-1** Integrated loudness (ITU-R BS.1770), dialogue-gated loudness,
  loudness range and true peak are carried per presentation. A presentation
  made only of fixed channels is measured on these channels, without a
  renderer. The others wait for O-11.
- **LD-1a** A presentation may also carry the dialogue level that its source states, as
  a copied number, apart from what was measured.
- **LD-2** Dynamic range control is metadata. Decoding never applies it:
  the decoder outputs every element untouched, in both coding modes. A
  renderer applies it, and only when the listener or the player asks for a
  playback target.
- **LD-2a** Source data. The dynamic range data of a source format is
  carried verbatim per presentation: original integer codes, original
  timing, original scope (per frame, per block), in the tagged container
  of SM-8. A transcode back to the source restores it bit for bit (FI-1).
  The format does not interpret it and keeps no name for the profile that
  produced it; a transcoder MAY also translate it into native sequences
  (LD-2b), and then records that they are derived. *Not done yet*: the
  encoder writes only the native sequences of LD-2b. They have the numbers,
  times and ramps of the source, but leave out a word that repeats the gain,
  so the original bytes cannot be made again. GAINS holds nothing but what a
  source states (BITSTREAM.md, 9a), so nothing else says that it is derived.
- **LD-2b** Native data. A presentation carries zero or more gain
  sequences. A sequence is a list of breakpoints: a sample position, a gain
  as the source states it, and a ramp to it. Nothing ties a breakpoint to a
  frame boundary. A sequence is declared with a number, a strength (light or
  strong, so that a player can choose) and a free-text label.
- **LD-2c** Scope. A sequence applies either to the whole presentation or
  to one element group, identified as in RE-4. A target can therefore
  compress music and effects and leave the dialogue alone. The gain is
  authored and fixed in the stream: it is not interaction, and RE-4's
  static bounds still apply to what the listener adds on top.
- **LD-2d** The format carries gains only: no compressor model, no
  transfer curve, no attack or release constants, and none of the syntax
  of MPEG-D DRC. A player that wants its own compression computes it from
  the decoded audio and the measurements of LD-1.
- **LD-3** Protection against clipping after rendering is the player's
  job. With free layouts and free renderers (RE-3) the encoder cannot know
  the output peak, so the format carries no peak-limiting gain. The true
  peak of LD-1 is stated for the reference renderer on declared layouts
  (see open point O-11).

## 11. Transport

- **TR-1** Bindings for Matroska and ISO BMFF (MP4, CMAF segments).
- **TR-2** Random access points at a bounded interval; a decoder started at
  one produces correct output from that point, metadata state included.
- **TR-3** Gapless concatenation, and seamless joins between segments
  (branching), without overlap or duplicated samples.
- **TR-4** The stream carries what is needed to keep sync with picture:
  sample-exact start offset and the frame rate the programme was mixed
  against.
- **TR-5** A private IEC 61937 encapsulation, for a link whose clock is that
  of the converter (SC-3).

## 12. Complexity, profiles, robustness

- **PL-1** Profiles and levels bound element count, sample rate, joint-coding
  group size and memory, so that a constrained decoder can refuse a stream
  it cannot play before it starts. The level of the stream counts all its
  elements. A presentation MAY claim a level of its own, which counts only the
  elements that it takes to play it.
- **PL-2** Real-time decoding of a home-level stream on embedded hardware,
  with bounded memory and no allocation in steady state.
- **PL-3** Every frame is protected by a checksum. A decoder can conceal a
  lost frame and resynchronise at the next access point.
- **PL-3a** A stream can state a digest of the decoded samples, for each
  element and each access unit, so that a fault of a decoder can be seen. An
  encoder SHOULD write it. It detects faults, not forgery.
- **PL-4** Every structure carries a type and a length so that an older
  decoder skips what it does not know. The stream carries a format version,
  which goes up at every change that a decoder of before cannot read, and a
  decoder refuses a version that it does not know. One change is exempt: a
  new level above the others (PL-1), which a decoder that does not know it
  refuses by its number before it starts.

## 13. Openness

- **OP-1** The specification is published under an open licence, readable
  and implementable by anyone without fee: Apache-2.0, for its text, its
  tables and the conformance vectors.
- **OP-2** The format is meant to be built only from old techniques or
  explicitly royalty-free ones. Parametric object coding tools are excluded (CQ-4).
  This is a design aim, not a guarantee, and one exception to it is accepted:
  prediction between elements (INT-2c). See the notice of OP-5.
- **OP-2a** Some tools wait for a legal review, which has not taken place.
  - Not to be added to the format or to the reference renderer before it, nor
    without a decision recorded in section 14: prediction with a delay
    (INT-2b); native fields for the trims and downmix of the author (SM-4,
    FI-4); lossy coding of element pairs by a rotation (O-9); the rule for
    objects in a room (RE-2, O-4); a normative rendering of the fields of
    RE-2a; parametric tools (CQ-4).
  - In the format already, by decision of the maintainer, with their review
    still to come: prediction without delay (INT-2c), before the bitrates of
    CQ-6 are set; the framing of the rANS coder (B-13); curved paths (SM-5a).
  - Decided, not written yet: the use of an external renderer (O-4). The review
    covers the terms of its licences, and the methods that it uses.
- **OP-3** A reference decoder and reference renderer are published under a
  permissive licence with a patent grant (Apache-2.0). The reference encoder
  MAY be under a copyleft licence.
- **OP-4** A public conformance suite: streams, expected decoder output, and
  renderer test vectors. It includes streams with and without prediction
  between elements, and the refusal required by INT-2d.
- **OP-5** The specification, the reference software and its binary releases
  carry a patent notice, in a visible place (README, download page). It
  informs; it does not replace the design rule of OP-2. Its text, which no
  lawyer has read:

  > **Patents.** This format was designed to avoid techniques known to be
  > patented, but no guarantee is given that it is free of patent claims.
  > Patent law differs from country to country. Some techniques, in
  > particular prediction between audio elements, may be covered by patents
  > still in force in some countries, including the United States. The
  > open-source licence grants rights only under the patents of the
  > contributors, not under those of third parties. Before using,
  > distributing or selling an implementation, it is your responsibility to
  > check that you may do so in your country and, if needed, to obtain the
  > necessary licences. Prediction between audio elements can be turned off
  > when encoding, and left out when building the software. This notice is
  > not legal advice.

## 14. Decisions on record

| Date | Decision |
|---|---|
| 2026-12-15 | A true bit-exact lossless tier exists. |
| 2026-12-15 | Two separate coding modes, not a lossy core plus residual. |
| 2026-12-15 | A new bitstream, not an extension of IAMF. |
| 2026-12-15 | Scope: the consumer formats of SC-4, masters, cinema, and MPEG-H / AC-4 / 360RA for the scene model. |
| 2026-12-15 | File and on-demand streaming only. |
| 2026-12-15 | Bit-exact decoding, normative reference renderer, free player renderers. |
| 2026-12-15 | Dubs: shared music and effects, plus inter-version prediction. |
| 2026-12-15 | Top lossy tier transparent per element in isolation. |
| 2026-12-15 | Permissive reference decoder; encoder may be copyleft. |
| 2026-12-15 | Draft 3: snap back in the normative renderer; per-object headphone settings out of the scene model (SM-4a); language versions as self-contained presentations (LA-2); no transition signalling for matrices in either mode (INT-2a). |
| 2026-12-15 | No "elevation enabled" field: height zero carries it (SM-4b). Measured: zones, size and snap unused on 636 consumer tracks (RE-2a). |
| 2026-12-16 | Dynamic range control: never applied in decoding; source data verbatim (LD-2a); native authored gain sequences per target, optionally per element group (LD-2b, LD-2c); no compressor model, no MPEG-D DRC syntax (LD-2d); clip protection left to the player (LD-3). |
| 2026-12-15 | Draft 2: no folded elements (SM-7); all metadata carried but only a subset rendered normatively (RE-2, RE-2a); static interaction bounds only (RE-4); block-wise matrices, delay prediction put off (INT-2a, INT-2b); no parametric tools on lower tiers (CQ-4). |
| 2026-12-22 | Lossless mode: candidate scheme measured (LL-M); prediction between elements with a delay deferred (INT-2b); prediction without delay kept (INT-2c); no neural network in the lossless mode. |
| 2026-12-23 | Added to LL-M: comparison with the lossless home format, and the cost of leaving out prediction between elements. |
| 2026-12-23 | Prediction between elements without delay is kept (INT-2c), as a stated exception to OP-2. A patent notice tells users to check the situation in their own country (OP-5). |
| 2026-12-23 | Prediction between elements can be left out: header flag, encoder option, build option (INT-2d). |
| 2026-12-23 | First version: lossless mode only, fed with the elements and metadata that a decoder of the source delivers. Lossy sources kept bit-exact and flagged (O-2 settled). Working name for now; the name is OPY since 2026-12-28. Reference decoder Apache-2.0, encoder GPL. |
| 2026-12-23 | Object trajectories: Bezier paths and non-linear progress, beside the plain ramps of the sources (SM-5a). Linear ramps always present, so that a simple player needs no curve computation. |
| 2026-12-23 | Events that repeat the state of the source without any effect may be left out when the source message is kept (FI-1, FI-3). Measured on three streams: 94 to 99.9 % of the statements, about 19 kbit/s. |
| 2026-12-23 | A private IEC 61937 encapsulation, for a player machine and an audio machine on one synchronous link (SC-3 amended). Units cut over bursts of about 20 ms, each with the date at which it is due; files unchanged. |
| 2026-12-23 | Decided under delegation, confirmed by the maintainer on 2026-12-28, for that encapsulation: files keep units of 1 s by default (half a second since 2026-12-25, see below); at most 16 MiB sent from the end of a unit to that of the next, configuration included; a sender that does not know the sizes of the units, and whose HEAD does not state the largest, refuses those of more than 1.9 s, so that the delay stays within 4 s after a seek; if it states the largest, it refuses a file for which the delay could pass 4 s; a playback end inside a unit is exact to a slot of the link only (IEC61937.md, I-5). |
| 2026-12-23 | The check of a unit starts from a value made from the header, so that after a join by a general program the units of a stream with other settings are refused instead of decoded with the wrong header. No byte more. The length of the stream stays out of it, so that it can be written or changed without touching the units; so does PROGRAMME, where loudness is written after the measurement. Changing another field of the header means writing the checks of the units again. |
| 2026-12-23 | One file may hold several versions that each have their own source and object metadata. The programme lists the sources, and source data says which one it comes from (FI-2, SM-8). That this takes a list of sources in PROGRAMME was decided under delegation, confirmed by the maintainer on 2026-12-28. |
| 2026-12-23 | Versions share a grid that may be finer than that of their source: each denominator is a whole multiple of that of the source, each code is multiplied by its own ratio, and values stay exact (FI-1). It was already so inside one stream, where some positions are finer than others. Decided under delegation, confirmed by the maintainer on 2026-12-28. |
| 2026-12-23 | Loudness of presentations made only of fixed channels: measured on their channels, with the gains stated for them and no other rendering (LD-1). The rest of O-11 stays open. |
| 2026-12-23 | Checks of a unit: `fields_check`, a CRC-16 of its place in the stream, and a CRC-32 of the whole block, both started from the header. This replaces the CRC-16 of the decision above ("no byte more"): a unit is large, and one wrong unit in 65536 damaged ones would have been accepted (PL-3). *Decided under delegation, confirmed by the maintainer on 2026-12-28.* |
| 2026-12-23 | A unit holds any number of samples from 1 to the unit size, and states its first sample. A cut may then fall on any sample without a decoder that drops some, and a join is made without coding sound again (TR-3). *Decided under delegation, confirmed by the maintainer on 2026-12-28.* |
| 2026-12-23 | The header may leave out the length of the stream (0), and may state the size of the largest unit, for the delay and memory of a receiver. Both stay out of the checks of the units. *Decided under delegation, confirmed by the maintainer on 2026-12-28.* |
| 2026-12-23 | Three levels bound what a decoder needs (PL-1). A stream claims one, or none. A decoder refuses what it cannot play before it starts, and refuses a stream that breaks its claim. Only figures that the header alone gives are bounds on the unit size. The bound on filter taps is provisional. *Decided under delegation, confirmed by the maintainer on 2026-12-28.* |
| 2026-12-23 | Damage: a decoder stops at the first defect. A player may be asked to go on: time never moves, what is lost is silent and nothing else, and the next good unit restores everything (PL-3, TR-4). *Decided under delegation, confirmed by the maintainer on 2026-12-28.* |
| 2026-12-23 | SOURCE blocks of one source follow its order, unit after unit; their dates inside a unit may go back (FI-1). *Decided under delegation, confirmed by the maintainer on 2026-12-28.* |
| 2026-12-24 | The checks of the blocks inside a unit start from its `fields_check`. Before, a whole block of one unit that damage brought into another was right there, and a player asked to go on gave its sound or motion as good (PL-3). No byte more; a tool that changes the place or the header of a unit writes these checks again. *Decided under delegation, confirmed by the maintainer on 2026-12-28.* |
| 2026-12-24 | No prediction between language versions (LA-4 withdrawn, O-8 closed): the common part is stored once and each language has its own voice elements. The levels still count every element of the file. Decided by the maintainer. |
| 2026-12-24 | Near-lossless, asked for by the maintainer: an option of the encoder rounds the samples first, by the level of the whole mix, and the file says so (CQ-2a). Off by default, and not recommended before a blind listening test. The rule was fitted to the steps found in 10 consumer streams. |
| 2026-12-25 | Reference renderer (RE-2, O-4): the Open Audio Renderer of the Alliance for Open Media, at a fixed version, for polar objects, fixed channels, ambisonics and headphones; a rule of our own for objects in a room, to loudspeakers, not written yet, and not to be before the review of OP-2a; size, snap, screen scaling, author downmix and trims in a later version; layouts 2.0, 5.1, 7.1, 5.1.4, 7.1.4 and headphones. Decided by the maintainer; reasons and open points in [PROPOSALS.md](PROPOSALS.md#o-4-the-reference-renderer). |
| 2026-12-25 | A digest of the decoded samples: a CRC-32 per element in each unit (PL-3a), which encoders SHOULD write. The checks covered coded bytes only. Decided by the maintainer; reasons in [PROPOSALS.md](PROPOSALS.md#b-10-a-digest-of-the-decoded-samples). |
| 2026-12-25 | Trims and downmix of the author (SM-4, FI-4): the shape of native fields is agreed, static and in the presentation, but they are not part of the format before the review of OP-2a, and before a master with trims has been seen. Until then, SOURCE only. Measured: none in 48 streams of the lossless home format. Decided by the maintainer. |
| 2026-12-25 | A presentation may claim a level of its own, which counts the elements that it needs (PL-1). That of HEAD still counts every element of the file, as confirmed on 2026-12-24. Decided by the maintainer. |
| 2026-12-25 | The residuals are coded apart from the prediction, by rANS with fixed tables (B-13), instead of the adaptive binary coder with a mixer that LL-M measured. On the 42 windows of LL-M, 0.13 % smaller; the reference decoder is 3 times as fast without adaptive filters, and a decoder optimized for both formats 2 times. Decided by the maintainer; the framing of rANS still waits for the review of OP-2a, and the time on ARM for a measurement. Reasons in [PROPOSALS.md](PROPOSALS.md#b-13-residuals-apart-with-fixed-tables). |
| 2026-12-25 | Units of half a second by default, instead of one second (decision of 2026-12-23): damage silences half as much, a cut falls closer to the picture, and the delay of the IEC 61937 link is about halved, for 0.35 % more bitrate in the simple profile and 0.5 % in the full one, for the sound alone. The format does not change, only what the encoder does unless asked otherwise; files of both sizes cannot be joined by opy-add. Decided by the maintainer after the measurement ([IEC61937.md](IEC61937.md), section 2). |
| 2026-12-28 | The format goes from version 0 to version 1 for its publication, and its number goes up at every break from then on, except for a new level (PL-4). Files of version 0 are refused and have to be encoded again. *Confirmed by the maintainer on 2026-12-28.* |
| 2026-12-28 | The specification, its tables and the conformance vectors are under Apache-2.0, like the reference decoder (OP-1). Decided by the maintainer. |
| 2026-12-28 | The figures of the three levels stay provisional in version 1: no embedded device has been measured (B-1). Other figures come as a level 4, which does not raise the number of the format, or with a version 2 (PL-4; BITSTREAM.md, sections 2 and 10). |
| 2026-12-28 | Publication without a review by a lawyer. Prediction between elements stays on by default in the encoder, and the notice of OP-5 stays in view with the way to turn it off. What waits for a legal review (OP-2a) stays out of the format. Decided by the maintainer. |
| 2027-01-02 | The dialogue level that a source states is carried per presentation (LD-1a), under a kind of its own, so that a copied number never passes for a measurement. A measured dialogue loudness goes before it. The version stays 1: decoders of before ignore it. Decided by the maintainer. |
| 2027-01-02 | The dynamic range control of a source is carried as the numbers that it states, each sequence with its own measure and step, and not in one fixed unit, which would round them: this closes O-12. Ramps are straight in the gain, as the engine applies them. A sequence says whether it is the light or the strong control (LD-2b). The block has the number 16: the 12 that was kept for it stands in a published vector as a block to be skipped, and stays one. The version stays 1: decoders of before skip the block. Decided by the maintainer. |

## 15. Open points

- **O-1** Patents. No lawyer has reviewed the format. OP-2a says what waits for
  that review, and the notice of OP-5 what its absence means for those who use
  the format.
- **O-7** Closed in draft 3: the lossy mode keeps to basic forms (fixed bands,
  Fischer pyramid vector quantiser, band energies coded apart, plain noise
  filling). A design rule for the codec specification.
- **O-9** Lossy joint coding of element pairs by a rotation: not decided, and not
  before the review of OP-2a.
- **O-8** Closed on 2026-12-24: it was about publishing the scheme of LA-4,
  now withdrawn.
- **O-2** Lossy sources: FI-1 and FI-2 propose "decoded PCM kept bit-exact,
  flagged as lossy-source". The alternative, re-coding
  them in lossy mode, adds tandem loss. Settled on 2026-12-23: kept
  bit-exact and flagged, as FI-1 and FI-2 propose.
- **O-3** The critical corpus and listening panel for CQ-5.
- **O-4** Reference renderer (RE-2). Settled on 2026-12-25: its sources and
  its layouts, 2.0, 5.1, 7.1, 5.1.4, 7.1.4 and headphones. Open: the version
  of the Open Audio Renderer and which of its binaural filter profiles is
  normative; how objects in a room are placed on headphones; the rule for
  these objects and its licence; whether the code of the Open Audio Renderer
  meets OP-3;
  channels with a pose or a label that this renderer does not have. See
  [PROPOSALS.md](PROPOSALS.md#still-open).
- **O-5** Ambisonics: maximum order, and whether joint coding applies to it.
- **O-6** Governance of the specification, and where it is
  hosted. Its licence is settled (OP-1).
- **O-11** Loudness and peak after rendering, for presentations that need
  it: for which layouts LD-1 states its figures (reference renderer on
  which declared layouts, binaural included or not), and whether a gain
  sequence of LD-2b may be limited to some output layouts.

## Licence

Apache-2.0, see [LICENSE](LICENSE).
