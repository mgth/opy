# Reference decoder

Decodes the format of [BITSTREAM.md](../BITSTREAM.md), version 1. The text is
the authority; the code follows its sections and names.

| Part | State |
|---|---|
| Blocks, HEAD, UNIT, AUDIO (sections 1 to 5) | done |
| DIGEST (section 5.8) | done: every element decoded is compared, for about 4 % of the time of the simple profile |
| PROGRAMME, MOTION, CURVES, SOURCE (sections 6 to 9) | done; CURVES tested with streams written by the tests, as no encoder writes them yet |
| Levels (section 10) | done |
| Damaged data (section 11) | done for the sound; for lost motion the library says so, and a player goes on with the track of the unit before |

Rust library without dependencies, for `no_std` with `alloc`, no `unsafe`.

- Every unit decodes alone, and some elements can be decoded without the
  others.
- Motion is read in place, unit by unit, with or without the curves.
- All memory is reserved when the decoder is created, after the stream has been
  checked against `Limits`. Decoding a unit allocates nothing.
- Every defect of a stream is a typed error, never a panic.
- `Reader` stops at the first defect. `Recovery` goes on after damage: what is
  lost is silent and reported, the rest is exact, and nothing moves in time.
- A presentation may claim a lower level than the stream, or one where that claims none.
  With `Reader::go_by`, or `Head::for_presentation` for units that come from a container, a
  decoder goes by it, and decodes only what the presentation needs.
- `Limits` refuses a stream of a level above the one that it accepts, and by default a
  stream without a level. A caller accepts those with `without_level`, once it has read
  the stream through or its user has asked to try (section 10).

## Patent notice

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

This is the text of [OP-5](../REQUIREMENTS.md). No lawyer has read it, nor reviewed the
format.
Prediction between elements is **on** by default; the first option below
leaves it out.

## Build options

| Feature | Default | Effect |
|---|---|---|
| `cross-prediction` | on | prediction between elements. Without it, the code of the tool is left out, and a stream that uses it is refused with `Error::CrossPredictionLeftOut` |
| `cli` | on | the program `opy`, which needs `std` and the crate [matroska](../matroska/) |

```
cargo build --release
cargo build --release --no-default-features --features cli   # without prediction between elements
cargo build --lib --no-default-features                      # library alone, no_std
```

## Command line

```
opy info FILE
opy decode FILE --out DIR [--raw] [--elements 0,3,4 | --presentation N] [--from-unit N | --keep-going] [--try]
opy hash FILE
opy bench FILE
opy extract FILE --out FILE
```

`FILE` is a file of the format, or a Matroska file (`.mka`, `.mkv`) that has
it as a track ([MATROSKA.md](../MATROSKA.md)). Such a track is read one unit at
a time, and may have been cut or joined: `decode` then writes the units that
are there, one after the other, and says so; `hash`, `bench` and `extract`
refuse, also when all the units are there, in order, but with a gap or an
overlap in time between them, as when the parts of a cut film are joined again. The
whole track may have been moved. `info` gives the length that the header states, then
what the track holds. A track joined from two streams is not valid: units coded with
another HEAD are refused where they begin. If the HEADs differ in the length or the
largest unit only, or the programme alone differs, `opy` cannot tell, and warns of a
break at most. `extract` gives back the file of the format, byte for byte. It checks
the metadata as `info` does, and leaves no file if they are invalid; it does not
decode the audio.

`--from-unit N` starts at the first unit of that number in the file, which a
joined track may hold more than once. It reads the track from the beginning to
find it. Damaged units before it are passed over, but damage to the file around
them may hide it, or an earlier one of its number. Damage of the unit itself is
reported, unless the unit comes again further on. Without the option, `decode`
starts at the beginning of the track, whatever number is there.

`decode` writes one mono file per element. It never replaces a file:
one that exists already is an error. It stops at the first defect, unless it is given
`--keep-going`: what is lost is then silent and listed, and the exit code is 2.
In a Matroska track, each Block is recovered alone: what a cut has removed counts
as lost, units that go back, after a join, are left out and counted, and so are the
Blocks of a track that the file does not declare, which may be damaged ones of this
track. Gaps in the times or the numbers of the track are reported and not kept. Its `CodecPrivate` has to be whole.
Only damage is passed over: a Block that breaks the rules under right checks, or is
too large, stops the program, as a failure of the system does. The container is not
repaired: from a place that cannot be read, or a Block that the end of the file
cuts, all is lost.
`hash` prints the value listed in
[vectors/v1](../vectors/v1/README.md).

## Licence

Apache-2.0, see [LICENSE](LICENSE).
