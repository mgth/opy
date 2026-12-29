# Add a language

Puts the languages of a film in one file of the format of
[BITSTREAM.md](../BITSTREAM.md). Each input holds the common part of the film (music and
effects) and the voices of one language. The result holds the common part once, the
voices of every language, and one presentation for each. Rust, no `unsafe`.

> **Patents.** This format was designed to avoid techniques known to be
> patented, but no guarantee is given that it is free of patent claims: read the
> [patent notice](../decoder/README.md#patent-notice) before using, distributing or
> selling this program. Prediction between elements is on by default. It is left out
> with `--no-default-features`; the program then refuses the files that use it.

## Use

```
cargo build --release
target/release/opy-add -o film.mka french.mka \
  --language en --name English english.mka --language de --name Deutsch german.mka
```

Inputs and output may be streams (`.opy`) or Matroska files; an output whose name ends in
`.mka` is a Matroska file. An input may hold several languages already, so a language can
be added later: `opy-add --force -o film.mka film.mka italian.mka`.

- `--language TAG` and `--name TEXT` come before the input that they describe, which must
  have one presentation. The language becomes that of its presentation and of its groups
  marked as dialogue. Two presentations with the same name and the same language are refused,
  unless they play the same elements: a film without voices that every file has is stored once.
- `--first N`: the presentation that comes first, which is the one that players start with.
  Presentations are numbered from 1 in the order of the inputs; one that several inputs have counts once.
- `--force`: replace the output if it exists. It may be one of the inputs, unless that is a
  Matroska file that also holds other tracks, chapters, tags or attachments: only the sound
  goes into the result, so they would be lost.
- `--keep-different`: see below.
- `--threads N`.

The program prints the size, the level and the presentations, then notes on what the
user should know: a higher level, sound that had to be coded again, or inputs of which none
states its length, so that nothing tells whether their end is missing.

## What is shared

Each file is read twice. The first pass decodes all of it, so that no defect is carried over,
and compares the elements with those of the other files. **Two elements are the same if they
have the same kind, the same samples and the same metadata (MOTION, CURVES, grid) from the
first sample to the last.**
Names and places do not count: the name kept is that of the first file.

- The elements of a group marked as **dialogue** are never shared, even if they are the
  same. All the others that every presentation of a file plays are its common part.
- **If the common parts are not the same, nothing is written.** The program says which
  elements differ and from which sample on. A group of the common part must also have the same
  elements, role, language and gains in all files; its name may differ. With `--keep-different`,
  what differs is stored once for each file, with the other elements of the same groups.
- **Source data** (6.4 and section 9) is stored once if two files have the same, byte for byte,
  for the same elements. If only the data differ, both are kept, and the program says so.
- **Near-lossless files** (`opy-encode --near-lossless`) go together: the encoder rounds the
  common part without regard to the voices, and the result still says which sources were
  rounded. One that is rounded does not go with one that is not: their common parts differ,
  and the program says that this is why.
- **Groups, gains and measurements** stay as they are: each presentation plays the same
  signals as before, so its loudness is still right.

## What is coded again

Coded sound is copied by whole coding groups, with new element numbers and new checks. It is
decoded and coded again, without loss, only where it cannot be copied:

- a coding group holds voices and elements of the common part, in a file from an encoder
  that did not keep them apart. An element of a coding group may only be predicted from others
  that the same presentations play (INT-4);
- the file has other adaptive filters or another prediction block than the first one:
  HEAD states them once for all;
- a unit has its steps at another place than in the first file: a unit states its step phase
  once. The encoder chooses it without the voices, so this is for files from before it did.

The program says so in each case. What was coded again is decoded by the reference decoder
and compared before it is written.

The digest of each unit (BITSTREAM.md, 5.8) takes the values of the files for the sound that is
copied, and new ones for what was coded again. A unit has none if a file has none for the sound
copied from it. A digest made by a later method, or bytes added after the values, are left out.

## What is refused

- different sample rates, unit sizes, lengths, starts on the picture clock or frame rates
  (one that is not stated agrees with any);
- units that are not cut at the same samples, even if only the last one differs. One of the
  files has to be encoded again with the length, the `--unit-size` and the `--cut-at` of the other: this
  program does not do it;
- more than 255 elements in all;
- a file without a description of its programme, with a defect, cut or joined, or whose track was
  moved in time;
- a presentation that goes beyond the level that it claims: the levels of the result rest on
  these claims;
- blocks of later editions of the format, under the same version, and fields that these add
  to HEAD, PROGRAMME, MOTION and CURVES: they may name elements by their numbers, which change here. Fields added to the
  record of one element, or to a curve, are carried as they are.

The result is written next to the output as `opy-add-*.partial`, and takes its name once it
is complete.

**Level.** It counts every element, even those of the languages that are not played. The result
claims the highest level of its inputs, or a higher one if it no longer meets that one, and the
program then says why: level 1 stops at 16 elements and level 2 at 32. If an input claims none,
the result claims none.

Each presentation claims a level of its own too, which counts only the elements that it takes to
play it: a decoder that does not accept the level of the file may go by that one. For each of
these elements, an input claims a level, in its header or for a presentation that needs the
element: the lowest one counts. The presentation claims the highest of those of its elements, or
a higher one if it does not meet that one in the result. It never claims a lower one, even if it
would meet it: this program does not count what an element takes. It claims none if no level is
claimed for one of its elements.

## Measurements

2026-12-24, one film at 48 kHz: 12 elements of common part, 5 voices for each language. Matroska
files, on 5 threads at the lowest priority of a Ryzen 9 9950X that was busy with other work:

| Extent | Languages | Separate files | One file | Size | Times real time |
|---|---|---|---|---|---|
| whole, 1 h 50 | 2 | 12.39 GB | 7.32 GB | 59 % | 31 |
| 40 s | 3 | 138.6 MB | 59.9 MB | 43 % | 14 |
| 40 s | 3 | 113.2 MB | 49.2 MB | 43 % | 20 |
| 40 s, near-lossless | 3 | 56.2 MB | 23.0 MB | 41 % | 14 |
| 40 s, near-lossless | 3 | 41.0 MB | 17.4 MB | 42 % | 34 |

The whole film took 215 s and 112 MB of memory. All sound was copied, and every element of the
results has the samples of its own file. On files from the encoder as it was before it kept the
dialogue apart, a first version of this program coded the mixed groups again at 3 times real time.

Also checked on 31 s with the metadata of 11 objects, two languages: the same events and the same 969
blocks of source data for each presentation, stored once. The Omniphony bridge plays the
first presentation of a result as it plays the file that it came from.

## Limits

- The opposite, taking one language out of a file, is not done. It would need its own rules, on
  the level and on what is left of the sources.
- Voices are not predicted from those of another language.

## Tests

```
cargo test
cargo test --no-default-features
```

The tests read each presentation of the result with the reference decoder and compare it with its
own file: samples, values of the metadata at every 50th sample, events, curves, groups,
measurements and source data.

## Licence

GPL-3.0-or-later, see [LICENSE](LICENSE).
