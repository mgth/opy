# OPY (Omniphony Spatial Stream)

A free, openly specified format for spatial audio made of objects and of channels, with
several languages in one file. Lossless: what is decoded is, bit for bit, what was encoded,
unless you ask the encoder to round first.

> **This is a draft, not a finished format.** Nothing is frozen. A file made today may become
> unreadable with a later version of these programs, and no conversion is promised. See
> [Versions](#versions). Keep the originals: never let a file of this
> format be your only copy.

## Try it

You need Rust 1.89 or later. The first build fetches the dependencies from crates.io and
GitHub. From the root of this repository:

```
(cd encoder && cargo build --release)
(cd decoder && cargo build --release)

encoder/target/release/opy-encode -o mix.opy mix.wav     # 24-bit WAV, one element per channel
decoder/target/release/opy info mix.opy                  # what the file holds
decoder/target/release/opy decode mix.opy --out decoded  # one mono WAV per element
```

`opy-encode` takes 24-bit WAV files only. It decodes each unit again and compares it with the
source before writing it. An output named `.mka` is a Matroska file, which `mkvmerge` can add
to a video. The [README of the encoder](encoder/README.md) says how to state names,
languages, presentations and moving objects.

`opy decode` gives the elements, not a mix for your loudspeakers: that takes a renderer. To
listen, there are two ways:

- [Omniphony](https://github.com/mgth/Omniphony), with the [bridge](bridge/) of this
  repository;
- mpv built from the branch [`orender`](https://github.com/mgth/mpv/tree/orender) of a fork,
  which also needs Omniphony and the bridge: [how to build and use it](mpv/README.md). No
  released version of mpv plays the format.

## What works, and what does not

| | State |
|---|---|
| Encoding from 24-bit WAV, with fixed channels, objects and their motion, languages, presentations | works |
| Reading `.opy` files: reference decoder, `opy` program | works; checked with synthetic [vectors](vectors/v1/README.md) and by [fuzzing](fuzz/README.md), whose long runs are older than the last change of the format |
| Reading Matroska files | works; checked by the tests of the Matroska crate and of the programs. The container is neither fuzzed nor covered by the vectors |
| Adding a language to a file ([opy-add](add/)) | works |
| Bridge for Omniphony, [fork of mpv](mpv/README.md) | work, to be built by hand |
| Curved paths of objects | read, but the encoder does not write them |
| Loudness | measured for presentations of fixed channels only, not for those with objects; these can have the dialogue level that their source states |
| Dynamic range control of the source | kept from the metadata of the source, and applied by the host of the bridge if the listener asks; no listening test, and `opy-add` refuses such files |
| Lossy mode, trims and downmix, MP4, reference renderer | not written |
| `--near-lossless` | works, but **no listening test has been made** |
| [Link between two machines](IEC61937.md) | tested in memory and on files, never on a real link |
| Sample rates other than 48 kHz | accepted, but the settings were chosen at 48 kHz |
| Systems | developed and tested on Linux, x86-64. Windows: built with MinGW and tested under Wine, never on a real machine. macOS and ARM: not tried |

The limits stated by the [levels](BITSTREAM.md#10-levels) are provisional: they have never been
measured on a small device. Section 10 says what a change of them would do.

## Versions

A stream states its version twice: by the digit of its first four bytes, `OPY1`, and by the
first field of its header, 1. A `.opy` file starts with them. In a Matroska file, which has a
signature of its own, they are in the `CodecPrivate` of the track, and the codec identifier of
the track, `A_OPY1`, states the version a third time.

**The number goes up at every break**, that is, at every change after which an old reader
cannot read a new file, or a new reader an old one. A reader refuses a number that it does not
know before it decodes any sound: `unsupported format version 2, this program reads version 1`,
for example. Smaller additions keep the number: a reader skips the blocks and the fields
that it does not know, where the text allows it. One exception: a new
[level](BITSTREAM.md#10-levels) would keep the number, and an old reader would refuse the files
that claim it by their level.

**Version 0** was that of the drafts, up to 2026-12-25. They changed several times without a new
number, so nothing can read them all. The programs of today refuse them by their number.
Encode those files again from their source.

## Documents

- [GUIDE.md](GUIDE.md), [GUIDE.fr.md](GUIDE.fr.md): technical guide, in English and in
  French. Start here.
- [BITSTREAM.md](BITSTREAM.md): the format itself. This is the text that decides, with the
  normative tables in [tables/](tables/).
- [MATROSKA.md](MATROSKA.md): the format as a track of a Matroska file.
- [mpv/README.md](mpv/README.md): how to play such a track in mpv.
- [IEC61937.md](IEC61937.md): a private encapsulation for a link between two machines.
- [REQUIREMENTS.md](REQUIREMENTS.md): what the format must do, with the measurements and
  the decisions behind it.
- [PROPOSALS.md](PROPOSALS.md): working notes, the reasons for the changes of December 2026.

## Folders and licences

| Folder | What it is | Licence |
|---|---|---|
| [decoder/](decoder/) | reference decoder, library and `opy` program | Apache-2.0 |
| [matroska/](matroska/) | reads and writes the Matroska track | Apache-2.0 |
| [carrier/](carrier/) | sender and receiver of the link between two machines | Apache-2.0 |
| [encoder/](encoder/) | `opy-encode` | GPL-3.0-or-later |
| [add/](add/) | `opy-add`, puts the languages of a film in one file | GPL-3.0-or-later |
| [bridge/](bridge/) | plugin that lets Omniphony play the format | GPL-3.0-or-later |
| [conformance/](conformance/) | writes the test vectors | GPL-3.0-or-later |
| [fuzz/](fuzz/README.md) | fuzzing of the decoder | GPL-3.0-or-later |
| the documents above, [tables/](tables/README.md), [vectors/](vectors/v1/README.md) | the format | Apache-2.0 |

What another program needs to read and write the format is under Apache-2.0: the documents,
the tables, the vectors, the decoder, the Matroska crate and the carrier. So any program,
free or proprietary, may include that code or write its own from the documents, as long as
it keeps the notices that the licence asks for. The encoder, the program that joins
languages, the bridge and the test tools are under GPL-3.0-or-later: anyone may use them, sell
the files that they write, and run them from any other program, but a program that includes
their code must be under the GPL too when it is distributed.

The [LICENSE](LICENSE) at the root is that of the format: its documents, tables and vectors.
Each folder of code is a Rust crate of its own and holds its licence. Its `Cargo.toml` lists
its direct dependencies, its `Cargo.lock` all of them. The decoder, the carrier and the
Matroska crate depend on nothing outside this repository.

## Patents

No guarantee is given that the format is free of patent claims, and no lawyer has reviewed
it. Prediction between elements, which is on by default, may be covered by patents still in
force in some countries, including the United States. It can be turned off when encoding
(`--no-cross-prediction`) and left out when building. Read the
[patent notice](decoder/README.md#patent-notice) before you use, distribute or sell anything
made with this.
