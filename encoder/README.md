# Encoder

Writes the format of [BITSTREAM.md](../BITSTREAM.md), version 1, lossless unless asked
otherwise (`--near-lossless`).
Rust, no `unsafe`. The audio needs no dependency; Matroska files are written by
the crate [matroska](../matroska/); the metadata uses
[oamd](https://github.com/harletty/oamd) to parse the payloads of the source,
`serde` and `serde_json`, and `language-tags` to check the languages.

> **Patents.** This format was designed to avoid techniques known to be
> patented, but no guarantee is given that it is free of patent claims. Patent
> law differs from country to country. Some techniques, in particular
> prediction between audio elements, may be covered by patents still in force in
> some countries, including the United States. The open-source licence grants
> rights only under the patents of the contributors, not under those of third
> parties. Before using, distributing or selling an implementation, it is your
> responsibility to check that you may do so in your country and, if needed, to
> obtain the necessary licences. Prediction between audio elements can be turned
> off when encoding (`--no-cross-prediction`), and left out when building the
> software (`--no-default-features`). This notice is not legal advice.

No lawyer has read this notice, nor reviewed the format. Prediction between elements is
**on** by default.

| Part of the format | State |
|---|---|
| HEAD, UNIT, AUDIO (sections 2 to 5) | done |
| DIGEST (section 5.8) | done, in every unit |
| PROGRAMME, MOTION, SOURCE (sections 6, 7 and 9) | done, from the object audio metadata of ETSI TS 103 420 |
| Names, groups, presentations, picture clock (section 6) | done, from a description that the user writes |
| Loudness of the presentations (section 6) | done for the presentations of fixed channels; the others wait for O-11 |
| Dialogue level stated by the source (section 6) | done, from the metadata of the source or an option |
| Dynamic range control of the source (sections 6 and 9a) | done, from the metadata of the source |
| CURVES (section 8) | not written: a source ramp never becomes a curve |

## Use

```
cargo build --release
target/release/opy-encode -o film.opy bed.wav object1.wav object2.wav
```

The input is one or several 24-bit WAV files (RIFF, RF64 or BW64) of the same
length. Every channel of every file is one element. In the extensible format,
the sub-format must be integer PCM. Nothing is read past the size that the file
states for itself. A RIFF file from a program that could not go back to state
the sizes is read to its end; an RF64 or BW64 file must state them in its ds64
chunk.

An output whose name ends in `.mka` is a Matroska file with the same stream as
its track ([MATROSKA.md](../MATROSKA.md)). To add it to a film:

```
mkvmerge -o with-sound.mkv film.mkv --default-track-flag 0:no film.mka
```

The track has the language that all the presentations share (`mul` if they have
several), and starts where the description says that the sound does. A Matroska file
cannot say that it starts before the picture: the encoder then prints the option of
`mkvmerge` that delays the picture, by that time rounded up to a millisecond.

A unit fits in such a track within the bound of the level, or 16 MiB without one.
Unless you ask for a `--level` from 1 to 3, units are made shorter than half a second
where noise could pass 16 MiB: above about 200 elements at 48 kHz, or 50 at
192 kHz. With a `--unit-size` of your own that is too large, the
encoder stops at the first unit that does not fit, and writes no file.

`--help` lists the options:

- `--metadata`: the object metadata of the source, see below. Several times for
  several versions.
- `--profile simple|medium|full`: adaptive filters, none, two or three. More of
  them make smaller files and slower decoders.
- `--near-lossless`: rounds the samples before coding them, see below.
- `--no-cross-prediction`: no element refers to another, and the header says so
  (INT-2d).
- `--groups`, `--max-group`, `--max-references`: joint-coding groups, given or
  chosen (INT-3, INT-4). By default, groups of at most 8 elements and at most 4
  references, the limits that GR-M found to cost little. All elements of a group
  belong to the same presentations, so that playing one presentation decodes
  nothing that only the others play; groups given otherwise are refused. Chosen
  groups also keep apart the elements of a dialogue group whose language is stated,
  even in a file with one presentation: another language can then be added without
  coding any sound again. `--groups` may join them to the rest.
- `--cut-at 48000,96001`: a unit begins at each of these samples, so the file can
  be cut and joined there without coding any sound again (section 12). The unit
  before is shorter. For versions made to be joined, give all of them the same
  `--groups` and `--level`.
- `--level 1|2|3|0`: the level to claim (section 10), or none. By default, the
  lowest one that the file meets, and none if it meets none. No more references
  are used than the level claimed allows. For a level asked for, chosen groups
  are kept within its bounds too, and a file that still goes beyond is refused,
  with the reason. Whatever it is, each presentation claims the lowest level that it
  meets with the elements that it needs.
- `--unit-size`, `--block-size`, `--threads`. A unit is half a second unless you ask for
  another length, or one second if the sample rate is odd. To join a version with a file,
  give the unit size of that file.

`cargo build --release --no-default-features` leaves out the code of prediction
between elements.

## Programme

`--programme FILE` states what neither the samples nor the metadata of the source
say, in JSON. A programme in two languages, where music and effects are stored
once (LA-3):

```json
{
  "source": {"format": "FLAC", "lossy": false},
  "picture": {"frame_rate": [24000, 1001], "start": 0},
  "elements": [
    {"label": "L", "name": "Music and effects, left"},
    {"label": "R", "name": "Music and effects, right"},
    {"label": "C", "name": "Voix"},
    {"label": "C", "name": "Voice"}
  ],
  "groups": [
    {"name": "Dialogues", "role": "dialogue", "language": "fr-CA",
     "gain_range": [-6, 6], "elements": [2]},
    {"name": "Dialogue", "role": "dialogue", "language": "en",
     "gain_range": [-6, 6], "elements": [3]}
  ],
  "presentations": [
    {"name": "Version française", "language": "fr-CA", "elements": [0, 1, 2]},
    {"name": "English version", "language": "en", "elements": [0, 1, 3]}
  ]
}
```

Elements are numbered from 0, in the order of the input. Every part may be left
out, except as said here:

- **source**: the format the audio comes from, and whether it was itself lossy
  (FI-2). Without it, "WAV" and not lossy. `"rounded": true` says that the samples were
  decoded from a near-lossless file (see below). With `--metadata`, which states both
  for the elements it describes, this is about the other channels.
- **picture**: frame rate, as a fraction, and the sample of the picture clock at
  which the first sample plays (TR-4).
- **elements**: all of them, or none. The ones that `--metadata` describes take
  a name only. The others are fixed channels and need a label of section 6.2,
  such as `L`, `LFE` or `Tfl`, unless their file gives one (see below); they come
  after the ones of the metadata. `unknown` is refused: nothing here could say where
  such a channel plays.
- **groups**: a name and elements; a role (`dialogue`, `music-and-effects`,
  `audio-description`, `commentary`), a language, and the gains in dB that a
  listener may apply, in steps of 0.25 and with 0 among them (RE-4). Without a
  range, none may be applied.
- **presentations**: a name and every element that it plays (LA-2), and a
  language. The first one is the default one.

What the format would accept but is most likely a mistake is refused: an unknown
or repeated field, an element that is in no presentation while there are some, two
presentations or two groups with the same name and language (whatever its case), a language that is
not a valid BCP 47 tag (`fr_CA`, `fre`). Languages are checked against the IANA
registry as `language-tags` 0.3.2 holds it, so a very recent code may be refused.

**Labels from the file.** A WAV file of several channels in the extensible
format may say what they are, in its channel mask. Its channels then need no
label. The two at the back are Ls and Rs if there are none on the sides, Lb and Rb
otherwise. One such file alone, in stereo, 5.1 or 7.1.4 for example, makes a
labelled programme without any description. A mask that does not fit the number of
channels, or that has a loudspeaker without a label in section 6.2, is ignored.

**Common elements.** Two complete mixes can be given as they are, one set of files
per language, each with its presentation. Channels with the same label and the same
samples from end to end are stored once (LA-3), and so are objects with the same
samples. For all that have metadata, it must also give them the same motion. No
presentation may play both: one alone would sound softer. They must also be in the
same groups, that is, in a group that lists the copy of each language, or in none.
Otherwise a listener could apply to one language the gains allowed for another, so
both are stored. The encoder warns in that last case only, since a group may have
forgotten a copy. It says which elements it kept; they are then numbered anew. A name
that only a copy has goes to the element kept; of two names, the first one stays.

**Loudness.** A presentation made only of fixed channels, all with a known label, is
measured before the encoding, with the gains that metadata may give them: integrated
loudness and true peak (ITU-R BS.1770-5), loudness range (EBU Tech 3342). `opy info`
shows them. This
reads the input once more. A labelled programme without any presentation gets one
that plays everything, without a name, to hold its measurements. Presentations with
objects are not measured yet: that takes a renderer (O-11). Nor is the loudness of the
dialogue, which takes a detector of speech.

**Dialogue level of the source.** Many home formats state the level of their dialogue, and
players use it to play all films at the same level. It is copied as such, never
measured (section 6.3). If the header of the `--metadata` file has a `dialogue_level`,
in LKFS, the presentations that play all the elements of that source and nothing else
get it. `--dialogue-level -27` gives it by hand, for every source, in place of what the metadata
says; the same presentations get it, and the command is refused if there is none. All the
channels that no metadata describes count as one source. Where no presentation is described and
there is one source, a presentation that plays everything is made, without a name, to hold it.

**Dynamic range control of the source.** The gains that a home format states for listening at
a low level are copied too, number by number, and never applied here. They are read from the lines of the `--metadata`
file that have a `gain`, `line` for the light control or `rf` for the strong one. The same presentations get them as the dialogue
level. `harletty decode` writes these lines with `--dynamic-range`. They take 0.01 to 0.02 % of a
file.

## Near-lossless

`--near-lossless` first rounds every sample, then codes the result without loss
(CQ-2a). **The decoded sound is no longer exactly that of the input**, and the file
says so: `opy info` shows `rounded` beside each source. No listening test has been made
yet, so nothing is claimed about how it sounds.

About every 10 ms (7 to 20 ms below 32 kHz), and for each element, 15 to 20 bits are kept: fewer where the whole mix is
loud, a little fewer if the element itself is, and fewer in a bass channel. The rule was
fitted to 10 films in a consumer lossless format, where the bits in use vary in about
this way; on a film left out of the fit, it finds the same number 57 % of the time, and
the same within one bit 96 % of the time. What is below 150 Hz counts for little.
Elements that are coarser already stay as they are.

The voices (elements of a group whose role is `dialogue`, `audio-description` or
`commentary`) are not counted on to hide the rest. So two languages of a film can be
encoded apart, and what they share stays the same in both, to be stored once. On three
extracts of 40 s, that costs 1 to 3 % in size; with the voices counted, about a fifth of
the shared sound was different. Voices without such a group are counted like the rest.

What is hidden by the rest of the mix can come out if that rest is taken away. So the
level is that of the quietest presentation that plays the element, with the gains of the
metadata, and with the elements at the lowest gain that their groups allow to a listener;
the noise of an element is counted at its highest one. Other changes
are not: an element played alone, or heard from another place than the others, may
let its noise be heard sooner. **Do not use this option for an archive or for
a mix that will be worked on again.**

The elements must be described (`--programme`, `--metadata`, or one file that says what
its channels are). The loudness that the file states is that of the input.

## Metadata

```
harletty decode --metadata-payloads film.jsonl --mono-prefix film --output-path film film.thd
target/release/opy-encode --metadata film.jsonl -o film.opy film_0.wav film_1.wav ...
```

The metadata file holds every payload of the source as it was sent, with its
date. [harletty](https://github.com/harletty/harletty-bridge/blob/main/docs/harletty-cli.md),
a program of another project, writes such a file. The elements must be the ones it describes: the channels of the bed, then
the objects. Further channels need a label (see above); any other number is
refused, and so is a stream whose elements change on the way. Mind the order of the
files: a shell expands `film_*.wav` with 10 before 2.

**Several versions**, each with its own objects, go in one file. Each `--metadata`
comes just before the files that it describes, and a description says what plays
together; without one, all versions would play at once, so it is asked for:

```
opy-encode -o film.opy --programme versions.json \
  --metadata fr.jsonl fr_0.wav fr_1.wav ... --metadata en.jsonl en_0.wav en_1.wav ...
```

Elements are numbered through all files. The programme lists the sources (section
6.4), each with its format and its elements; their payloads are all kept, each
with its source. Elements that the versions have in common are stored once, see
above. All files must have the same length.

What no metadata describes makes one source, of format `WAV` unless the description
says otherwise, even if it comes from several mixes. The limits of the format, such as
255 elements, apply to the input: before common elements are found.

- **Codes** stay integers. The grid is the source's own: 1/31 for x, y and size,
  1/15 for z, 1 dB for gain, 1/32 for importance. Positions are five times finer
  (1/155, 1/155, 1/75) if the stream uses extended positions, and importance goes by
  1/1000000 if it uses divergence. **All versions share one grid**: if any of them
  needs the finer steps, they serve for all. Each code is then multiplied by the
  whole ratio of the two denominators, which leaves its value the same, and dividing
  gives the code of the source back (section 6.1).
- **Every statement that has an effect** gives an event, with its date and its
  ramp. The event holds the values that change, and those whose ramp the
  statement restarts. What the source repeats at rest changes no sample of any
  trajectory and is left out; it can be found in the payloads.
- **Before the first statement of a source**, its objects are written as not active:
  the format would play them from its default position, which the source never gave.
  It is the case of a stream cut from a longer one. The channels of the bed are
  heard. It is the only event that the source does not state. A file without any
  statement before its end is left as it is.
- **Every payload** is kept whole in a SOURCE block, tag `oamd`, whose delay
  is the sample its own offsets count from. This keeps what the scene model
  leaves out: trims, headphone modes, distance factor, elevation flag (SM-4b).
  The blocks give the payloads in the order of the input, unit after unit. A
  payload dated in an earlier unit than one before it, as at a join that repeats
  time, would lose that order: the file is refused, and another unit size, which
  may put both in one unit, can accept it.
- A payload that the parser cannot read, or that cannot be translated whole, is
  kept in SOURCE only, with a warning. The latter: several descriptions of the
  objects, extended metadata, trims or object descriptions, of which the parser
  keeps the last; extended metadata, trims or descriptions without an object
  update; or dialogue indications that differ past the last update block.
  Statements dated after the last sample are left out, with a warning: the format
  has no place for them. A payload that is itself dated after the last sample is
  refused, since its source data could not keep its date.

## What it guarantees

- Every unit is decoded again and compared with the source before it is
  written, and every MOTION block is read back and compared with the events it
  codes. The PROGRAMME block is read back too. SOURCE blocks are not; only the tests
  do that.
  A file only gets its final name once it is complete.
- The header states the size of the largest unit. It is only known at the end, so
  the header is then written again, on as many bytes. A program that uses the
  library without going back leaves it as not stated.
- The level is chosen before the first unit is written. The size of a unit only
  matters with a lot of metadata: the units that may be too large, at 25 bits per
  sample of sound, are then coded a first time to know their real size. The levels of
  the presentations are first those that any size of unit allows; they are written again
  with the header, for the largest unit and the references that were used.
- Without `--force`, no file is ever replaced, not even one that appears during
  the encoding. This takes a file system with hard links; where there are none,
  the encoder says so before it starts.
- The file is first written next to the output, as `opy-encode-*.partial`, under
  a name that no file had. It is removed on failure; one that is interrupted
  leaves it behind.
- The bytes do not depend on the number of threads. They may differ from one
  kind of processor or system to another, since the choices use floating point;
  any such file decodes to the same samples.
- Memory does not depend on the length: one unit per thread, and a few coded
  units. The metadata is the exception: it is held in memory, about 1 MB for
  three minutes of 12 elements. A file with metadata has at most 2^20 units and
  2^20 motion events in a unit, and its metadata at most 4 GiB of memory: the
  payloads, the coded blocks, the texts and what reading them back takes. A line
  of the metadata file has at most 64 KiB, over three times the longest that a
  stream can give. More is refused,
  when writing and when reading the metadata back. A film of three hours with 30
  elements takes under 1 GiB if a few percent of the statements change
  something, and under 3.5 GiB if all of them do.

## How it chooses

- **Groups**, once for the file, from at most 32 seconds and 64 units spread over it: the
  elements that predict each other best are joined.
- **Step phase**, per unit: the grid on which the unused low bits change. A dialogue
  with a stated language does not count, unless there is nothing else: versions of a film
  then have the same phases, and one can take the units of another.
- **Decoding order**, per unit: the order with the lowest estimated cost, over
  all orders of a group of up to 8 elements; larger groups go loudest first.
- **Coefficients**, per block: weighted least squares, in turn on the own
  coefficients and on the references, all after the element's own prediction.

## Measurements

2026-12-23, first 30 seconds of 7 of the windows of LL-M (12 to 14 elements,
48 kHz), 24 own coefficients, groups of 8, 4 references, no adaptive filter,
against the trial codec behind LL-M with the same settings:

- 0.21 to 1.03 % smaller, 0.58 % on average. All of the gain comes from the
  search for the decoding order; the trial codec keeps the loudest first.
- without prediction between elements: the same size, within 0.001 %.

2026-12-24, keeping the dialogue in coding groups of its own: 8 extracts of 40 seconds
of one film, 12 elements without the voices and 5 channels of a dub. The groups chosen
without that rule mixed voices and other elements in 3 extracts. With it, those are 12 to
61 parts in a million smaller, and the 5 others are the same.

Speed on 30 seconds of 12 elements, simple profile, the check included, on a
Ryzen 9 9950X (16 cores, 32 threads). The machine was busy with other work
(load average around 45) and the encoder ran at the lowest priority, so these
are lower bounds:

| Threads | Time | Times real time | Peak memory |
|---|---|---|---|
| 1 | 10.5 s | 2.9 | 11 MB |
| 4 | 2.8 s | 10.6 | 21 MB |
| 8 | 1.5 s | 20 | 41 MB |
| 16 | 1.0 s | 29 | 79 MB |

On 240 seconds with 16 threads: 5.0 s, 48 times real time, 78 MB.

Metadata, on three real 60-second streams of one LFE channel and 11 objects,
with 31 payloads per second: 16 to 18 kbit/s, which is 0.6 to 1.3 % of the file.
SOURCE takes 15 of them and MOTION 1 to 3, in units of one second: the usual ones of half a
second state the objects again twice as often, about 1 kbit/s more by estimate. The source states every element in
every payload, 1536 samples apart; only 0.06 to 5.8 % of these statements change
something, and give an event.

On these streams the reference decoder finds at every sample the position that a
separate reading of all the payloads gives, within 1e-9, and the bytes and date
of every payload.

## Limits

- 24-bit input only.
- Metadata of elements in an intermediate spatial format is refused.
- At sample rates other than 48 kHz, unit and block keep their durations, except
  that a unit is one second at an odd rate; no other choice has been measured (B-2).
- Choosing the groups takes time that grows with the square of the number of
  elements. It has only been measured with 12 to 14.

## Tests

```
cargo test
cargo test --no-default-features
```

`src/decoder.rs` serves the checks. The reference decoder is a separate program,
written independently.
The check decoder of `src/decoder.rs`
refuses more than 2^26 samples in one unit, and more than 2^28 in a file that
it is asked to decode whole, over all elements.

## Licence

GPL-3.0-or-later, see [LICENSE](LICENSE).
