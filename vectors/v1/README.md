# Conformance vectors, version 1

Small synthetic streams, with what a decoder must give for each, for the rules
of [BITSTREAM.md](../../BITSTREAM.md) (OP-4). [RULES.md](RULES.md) links every
rule that binds a decoder to its streams, and says what is not shown. The
format is not frozen, so neither are these files.

| Files | |
|---|---|
| `accepted/NAME.opy`, `accepted/NAME.txt` | a valid stream, and the expected output |
| `refused/NAME.opy`, `refused.txt` | streams with one defect, and where it is |
| `damaged/NAME.opy`, `damaged/NAME.txt` | streams damaged on the way, and what a player that goes on finds (section 11) |
| `plain`, `filters`, `cross`, `cross-filters` (`.opy`) | older and larger ones, audio alone, see below |

[conformance/](../../conformance/) writes them, except the older ones. It takes
the expected samples from the signals that it codes, and the expected motion
from a model that follows the scene without reading the stream. Two vectors of
random bytes, `random-data` and `random-data-references`, and the end of
`raw-limit`, have no such source: their samples are those on which two decoders
written apart agree.

## Accepted streams

A decoder passes if it gives the whole expected output. It must also give it
when it starts at any unit (TR-2), and for each element decoded alone (INT-4).
A decoder that goes by the level that a
presentation claims must give the same for the elements that it needs. Most of these streams claim no level, so a decoder has to be asked to try them
(section 10); `header-highest` is at the largest values of HEAD, beyond every level, and a
decoder with lower limits refuses it. Those with bytes after the known fields, or blocks of an unknown
even type, stand for streams of a later edition: an encoder writes none (section 2). The damaged streams that claim one have `level` in their
names.
A decoder that only gives samples checks the `samples` lines, a simple player
the `base` lines, one that follows curves the `curves` lines.

The text has one item per line, fields separated by a space. The first line,
with `#`, says what the stream is about. Indices count from 0. Numbers are in
decimal, hashes in 16 lower-case hexadecimal digits. The lines are in the order
of this table; `samples` lines go by element, then by unit, `event` lines by
unit, then by element, then in time. Texts are in double quotes, and hold no
quote, backslash or control character. A field that is not there, such as the
pose of a channel without one, leaves nothing. Times are in samples.

| Line | Fields |
|---|---|
| `unit` | unit, `start`, `count` |
| `samples` | unit, element, hash of its samples in that unit, each as 32 bits, signed |
| `tool`, `start`, `frame_rate` | `tool`; `start`; `fps_num` and `fps_den` (section 6) |
| `grid` | `cartesian` or `polar`, the six denominators in the order of 6.1 |
| `element` | name, `grid`, index of the grid, then `object`; or `channel`, label, pose; or `ambisonic`, order, component, `Sn3d` or `N3d` |
| `group` | name, language, role (`Unstated`, `Dialogue`, `MusicAndEffects`, `AudioDescription` or `Commentary`), lowest and highest gain, `:`, elements |
| `presentation` | name, language, `level`, `:`, elements, `:`, measurements as kind`=`value |
| `sequence` | one of the gain sequences of the presentation above: number, strength (0 to 2), label |
| `origin` | a source of 6.4: format, bits 0 and 1 of its `flags`, `:`, the element of each channel |
| `source` | unit, or `-` at file level; index of its source; delay; tag; bytes in hexadecimal, after a space even if there are none |
| `event` | unit, element, time in the unit, ramp, then the name of each property given, as in 7.1, and its codes; a gain is `silence` or the code of its dB value |
| `base` | element, `hash`, hash of its values at every sample of the file |
| `base` | element, sample of the file, the 18 values below |
| `curves` | the same as `base`, with the curves of section 8. Only for streams that have some |
| `gains` | unit, number of a sequence that a presentation has, `octaves`, `decibels` or `factor`, `per`, `code`; then `ramp`, `elapsed` and `from` if a ramp is under way; `:`, and for each event its time in the unit, ramp and code (section 9a) |
| `gain` | number of the sequence, sample of the file, the gain there, to five decimals |

The 18 values are the position (3), the gain (level, then fade) and the size
(3), in the fixed point of 7.3; then `active`, `importance`, `snap`, `zones`,
`screen`, `depth`, `decorrelation`, `divergence`, `content` and `no_trim`, as
codes. They are integers, to be compared exactly. The hash covers them all,
sample after sample, each as 64 bits signed. The lines with a sample are those
where something starts or ends, to find where two decoders part.

A gain of section 9a is no integer: a player passes if it is within 0.00002 of that of its
`gain` line, or within one part in a million if that is more. It is given apart, and is not in the samples. A decoder that does
not offer these gains leaves out the lines `sequence`, `gains` and `gain`.

Hashes are FNV-1a, 64 bits, over little-endian integers.

## Refused streams

`refused.txt` has one line per stream, fields separated by a tab:

| Field | Meaning |
|---|---|
| name | of the file |
| reads | what a decoder must read to meet the defect: `samples`, the block `programme`, `motion`, `curves`, `source`, `gains` or `digest`, or a `presentation`, see below |
| units | valid units before the defect: a decoder gives these |
| rule | the one that is broken, as in `RULES.md` |
| error | that of the reference decoder, as information |
| defect | more about it, or `-` |

A decoder passes if it gives those units, then stops with an error. To meet
every defect, it decodes all the elements and reads the file to its end. The
defect is in no other place: a decoder that only gives samples decodes the
streams of the other kinds to their end. So does one that does not compare its
samples with DIGEST (5.8), for those of the kind `digest`: `digest-wrong` and
`digest-short`.

Where it is a `presentation`, the decoder goes by the level of the first one (section 10):
it decodes the elements that this one needs, and reads their MOTION and CURVES. The level of
HEAD is right, so a decoder that goes by that one decodes the stream to its end.

`presentation-group`, `presentation-needed-elements`, `presentation-references` and the
accepted stream `presentation-level-alone` break the rule for encoders of section 4 (INT-4) on
purpose: the elements of a coding group belong to the same presentations. Only without it does
a presentation need elements that it does not play. A decoder does not check that rule.

A decoder that is given units alone, by a container for example, cannot see that
PROGRAMME is missing (section 6): it decodes the four streams named
`…-without-programme`.

In the streams whose error is `InvalidAudio(1)`, the defect is in the audio of
element 1, which is alone in its coding group. A decoder that is asked for
element 0 alone must not examine it (INT-4): it gives both units, silent.

## Damaged streams

By default a decoder stops at the first defect, here too: it gives the units
before it, then an error. A player that is asked to go on follows section 11, and passes if
it gives what the text says:

| Line | Fields |
|---|---|
| `valid` | units before the first defect |
| `length` | samples of the stream, what is lost included |
| `lost` | element, first sample lost, first sample after that is not |
| `unknown` | the same two samples: there a unit is lost whole, or its motion is not known, and every element is silent. Only in streams with a PROGRAMME |
| `samples` | element, hash of all its samples, those lost being 0. Where only the motion is not known, they are those that were decoded, though a player does not let them be heard |
| `base`, `curves` | as above, without the samples of the `unknown` lines. Both are there in every stream with a PROGRAMME, the same if it has no curves |
| `gain` | as above, for a listener who asked for these gains: through a damaged unit, the ramp under way goes on, then holds |

Of the refused streams, this player goes on after the damage of nine, where a block of
the file other than HEAD is damaged, or something is missing: `cut-check`, `damaged-unit`,
`damaged-skipped-block`, `damaged-programme`, `no-unit`, `unit-of-another-stream`,
`check-without-head`, `file-ends-early` and `last-unit-short`. All the others stop
it with an error, if it reads the blocks concerned. A defect under right checks is no
damage: so it is if a block inside a unit has a wrong check but the `check` of the UNIT is
right, as in `damaged-audio`. Without HEAD nothing plays. The level has no room for
what is missing in `level-1-hole` and `level-1-cut`. It gives the accepted streams whole.

## Without prediction between elements (INT-2d)

A decoder built without this tool must refuse `cross`, `cross-filters`,
`references`, `references-pauses`, `reference-sizes`, `random-data-references`,
`reference-damaged`, `reference-gone`, `reference-damaged-later`, `references-damaged`, `reference-invalid`, `reference-invalid-last`, `reference-contradicted`, `references-beyond-the-level`, the three `level-N-references`,
the three `level-N-group`, `presentation-level-alone`, `presentation-needed-elements`,
`presentation-group` and `presentation-references` with an error of its own, that names the tool. It gives the same error for `head-tools-only`,
whose HEAD ends after `tools`, and not that of a header cut short. In
`damaged-tools` it is the damage that it must report.

## The older streams

Full-scale noise, impulses, noise with a step that changes every 160 samples, a
scaled copy, a silent element. 5 elements, 30000 samples. HEAD, UNIT and AUDIO
blocks only. Units of 7000 samples; level 1 and the size of the largest
unit are stated.

| File | Prediction between elements | Adaptive filters |
|---|---|---|
| plain.opy | no | none |
| filters.opy | no | 3 |
| cross.opy | yes, two coding groups | none |
| cross-filters.opy | yes, two coding groups | 3 |

All four decode to the same samples. FNV-1a, 64 bits, over the samples as
signed 32-bit little-endian, element 0 entirely, then element 1, and so on:
`3b594d833d77289a`.

## Licence

Apache-2.0, see [LICENSE](../../LICENSE).
