# Fuzzing the decoder

Two targets. Neither may panic, use more memory than a small limit, or take
long, whatever the bytes; and each compares what the
[reference decoder](../decoder/) gives with something written apart from it.

| Target | Input | Compared with |
|---|---|---|
| `file` | a whole file, as it is and then with its lengths and checks made right | the decoder with which the [encoder](../encoder/) checks what it writes: both refuse the file, or both give the same samples, the same description of the programme, the same source blocks and events (time and ramp) in the units, and the same values of the elements, near the events and at some other instants. Also one unit alone and one element alone, against the whole; and the file as a player reads it that goes on after damage, see below |
| `scene` | a list of events, and curves that begin and end on their ramps as section 8 asks, written as a stream in one unit and in several | the model of the decoder's tests, which follows a scene in one pass, the formulas of the curves, and the curves as they were written |

The mutator of `file` changes the inside of one block at a time and writes the
lengths and checks again. Without it, almost every input would stop at the
first check.

**Damage** (section 11). On any file, the player that goes on must leave no hole in
time, and give silence where it says that something is lost. On a valid file it must give
the same samples as the decoder. Then one byte inside a block of a unit is
changed: nothing but that unit may lose anything, the rest is exact, and without
prediction between elements a damaged sound costs that sound alone. There is one
exception, in section 11: if something that is right only outside a unit starts 4 bytes
after the last good block, all of the unit must be lost. What the player does with
the motion is not checked here. The byte is always in a
unit that is followed by another one or by the end of the file: if a block of an unknown
type follows, the length of the unit is not believed, and the player may find right
blocks inside that one.

What one side alone reads is not compared: the decoder of the encoder does not
know curves, polar grids, poses, ambisonics, nor the bounds of the levels. Nor does it
read the gains of section 9a: only the order and the bounds of their events are checked.
`scene` covers the first two, with valid streams. Not compared by either
target: which curves are refused; the name of the tool; the source blocks before the
first unit. The [vectors](../vectors/v1/RULES.md) check those. The decoders share
their tables.

## Running

`cargo test --release` runs both on some thousand inputs, the same each time,
with a stable compiler. The search itself needs a nightly compiler and
[cargo-fuzz](https://github.com/rust-fuzz/cargo-fuzz), from this directory:

```
mkdir -p corpus/file
for part in ../vectors/v1/*/; do
    for vector in "$part"*.opy; do
        cp "$vector" "corpus/file/$(basename "$part")-$(basename "$vector")"
    done
done
cp ../vectors/v1/*.opy corpus/file
cargo +nightly fuzz run --fuzz-dir . --features targets file -- \
    -max_len=20000 -timeout=30 -rss_limit_mb=2048 -malloc_limit_mb=256
cargo +nightly fuzz run --fuzz-dir . --features targets scene -- \
    -max_len=600 -len_control=0 -timeout=30 -rss_limit_mb=2048 -malloc_limit_mb=256
```

The limits that the target gives to the decoder are small, for speed: 40
elements, 8192 samples per unit, 2^14 samples per unit over all elements, 1100
taps. Files beyond them must be refused as such, and are not decoded; nor are
those of more than 2^15 samples over all elements. So long filters in full, element
numbers of two bytes and long files are not fuzzed.

An input that fails is made smaller with `cargo fuzz tmin`, then becomes a test
of the decoder, or a [conformance vector](../vectors/v1/README.md) if the text
decides what it means.

## Runs

On a desktop processor, with AddressSanitizer, one process each. No crash, no
disagreement, no input over the limits of time or memory; no input took as long as
one second. The memory is measured with `ASAN_OPTIONS=quarantine_size_mb=32`: by default,
AddressSanitizer alone keeps up to 256 MB of freed memory.

| Target | Longest input | Date | Time | Inputs | Peak memory |
|---|---|---|---|---|---|
| `file` | 20000 bytes | 2026-12-24 | 1 h | 451 254 | 220 MB |
| `file` | 4000 bytes | 2026-12-24 | 1 h | 1 109 738 | 192 MB |
| `scene` | 600 bytes | 2026-12-24 | 1 h | 172 703 | 204 MB |

All started from the vectors or from the corpus of earlier runs, with the reference
decoder of that day, where the checks inside a unit start from its
`fields_check`.

## Licence

GPL-3.0-or-later, like the encoder that it is linked with.
