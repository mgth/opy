# Proposals for open points

Proposals of 2026-12-23, kept as a record of the reasons. **All were accepted on
the same day, under delegation, and confirmed by the maintainer on 2026-12-28**: questions 1 to 8
yes, with option B for joins and figures of the levels that are provisional until the
ARM measurement; question 9: elements are counted over the whole stream, confirmed on 2026-12-24
(languages share all but their voices). The small gaps are
settled as proposed.

What is in force is only what [BITSTREAM.md](BITSTREAM.md) says. One revision of
the format brings there all that is accepted, with the decisions in section 14 of
[REQUIREMENTS.md](REQUIREMENTS.md). If the two differ from this text, they are right:
the revision also adds a field to HEAD, `largest_unit`, left out of H like
`total`, and lets `total` be 0 for a length that is not stated. Figures marked (e)
are estimates.

One later proposal stands apart: [the reference renderer](#o-4-the-reference-renderer),
of 2026-12-24. It was decided in four points by the maintainer on 2026-12-25, and
several points stay open. It changes nothing in the bitstream.

[Three additions](#three-additions-2026-12-25), of 2026-12-25, were decided by
the maintainer on the same day: a digest of the decoded samples and a level for each
presentation are taken; the trims and downmix of the author are held back.

[Coding made for parallel machines](#coding-made-for-parallel-machines-2026-12-25), of
2026-12-25: B-13, the residuals coded apart from the prediction, was taken by the maintainer on the
same day. It makes every file written before unreadable. The rest is not decided.

## Summary

| Point | Proposal | Cost in the stream | Changes the format |
|---|---|---|---|
| B-6, behaviour | a player keeps the timeline, silences what is damaged and says so; a verifier stops, as today | none | no, but sections 1 and 2 say that a decoder MUST stop, and would allow this |
| B-6, small part | a check over the first fields of a UNIT, tied to its HEAD | 2 bytes per unit: 16 bit/s | yes |
| B-6, strength | CRC-32 for the UNIT block | 2 bytes per unit: 16 bit/s | yes |
| B-7 | units of any length from 1 to U, each with its position | about 4 bytes per unit: 32 bit/s; about 1.6 kB per join (e) | yes |
| B-1 | three levels, and a `level` field in HEAD | 1 byte per file | an added field, which version 0 ignores |

For comparison, a home stream of 12 to 14 elements takes about 2400 kbit/s on
average (LL-M).

## B-6: a damaged unit

### What happens today

A UNIT whose check is wrong is refused, and everything after it with it, unless
the caller goes to a later unit. Each AUDIO, MOTION, CURVES and SOURCE block
inside has a check of its own, which tells which of them are damaged; nothing
uses it for that yet.

### Proposed behaviour of a player

1. **Time never moves.** A damaged or missing unit still lasts its K samples:
   sound after it stays in its place (TR-4). K comes from HEAD and the number of
   the unit; if B-7 is accepted, from the `start` of the next good unit, the
   container, or N. At the end of a stream that states no length (`total` is 0), in
   a file without a container, none of the three may exist. Then nothing later has
   a place to keep: the sound ends after the last good unit, and the player reports
   that what followed is lost and that its length is unknown, without a
   figure. A player that must put out sound before it has the next unit gives
   silence until it knows.
2. **What is lost is silent**, and only that, if the inner checks say what is lost.
   The player reads the blocks of the unit one after the other:

   - *Where the next block starts.* The length of a block whose check is wrong may
     be wrong too. It is believed only if a block with a right check starts just
     after it, or if the unit ends there. Otherwise everything from the damaged
     block to the end of the unit is lost.
   - *What a damaged block was.* Its type and its element may be wrong too. The
     player does not use them: it looks at what is missing.
   - *Damage that no inner check sees.* If the check of UNIT is wrong and those
     of all its blocks are right, the damage is somewhere unknown: the whole unit
     is lost, and reported as such.

   | Lost | Effect, for that unit |
   |---|---|
   | sound of an element: no good AUDIO block | the element is silent. If bit 0 of `tools` is set, so is every element of its group that comes later in the unit, since it may refer to the lost one. If the place of the lost block in the order is not known, every element of the group after the first damaged block is silent |
   | motion: no good MOTION and at least one damaged block, in a stream with a PROGRAMME | sound plays. Each element starts from the state at the end of the unit before, and goes on as if there were no event: a ramp under way continues, then holds |
   | the same, when the motion of the unit before was lost too, or there is none, as after a seek | every element is silent, until a unit gives a state: a default position or gain, or an old one, may be very wrong |
   | curves | the base ramps, as in a simple player |
   | source data | none |
   | the first fields of the UNIT, or the whole unit | every element is silent, and its motion is lost |
   | HEAD or PROGRAMME | nothing plays. Repeating them is the work of the container |

3. **The next good unit restores everything**, exactly: it decodes alone, and its
   MOTION states each element again (7.2).
4. **The decoder says what it did**: which elements, which samples. A decoder that
   verifies, and any use where bit-exactness is claimed, stops at the first
   defect, as today; that stays the default of the reference decoder.
5. **No invention.** The decoder does not fill the hole with a guess, and does not
   fade. A player may fade around the hole: it knows where it is one unit
   ahead. A guess over a second would be noise, and could not be the same in
   every player.
6. **Finding the next unit** in a file whose lengths are damaged: look for a block
   of type 3 whose first fields are possible and whose check is right. In a
   container, each packet is a unit and there is nothing to look for.

The elements do not have to know each other's fate: a small group limits what is
lost, one more reason for groups of 8 at most (+0.5 % of bitrate, GR-M).

A limit on damage that a check does not see: decoding it gives noise, up to full
scale. So a wrong check is never ignored.

### Two weaknesses of the checks

- **When the check of the UNIT is wrong, nothing says that `index`, `count` and
  `step_phase` are right.** A wrong `step_phase` gives noise in every element,
  whose own checks are right. So today a player could not use what point 2
  allows. Proposed: a field `fields_check` (u16) after `step_phase`: the crc16 of
  the bytes of the payload before it. It depends on HEAD too, as shown below, so
  that the fields of a unit from another stream are not taken for good ones.
- **The two checks around an AUDIO block are not two chances.** They use the same
  polynomial: a change inside the coded data that one does not see, the other
  does not see either. Tried: the polynomial itself, added to three bytes of an
  AUDIO block of `plain.opy`, passes both, and the file decodes to other samples
  without an error. Two wrong bits 4096 bytes apart, less one bit, do it too,
  and an AUDIO block of one second is about 23 kB. Random damage passes
  one time in 65536. Proposed: CRC-32 for the `check` of UNIT alone, on 4 bytes.
  Section 2 would state this exception. It sees any two wrong bits at these
  sizes, and random damage passes one time in 4 x 10^9. The blocks inside keep
  their crc16, which then only has to say where the damage is. The work, one more
  pass over 300 kB per second of sound, is small beside the decoding.

**How both are tied to HEAD.** Let H be the bytes of the payload of HEAD without
those of `total` (decided on 2026-12-23).

- `fields_check`: crc16 of the fields, from the initial value crc16(H).
- `check` of the blocks inside a unit: crc16 from `fields_check` (decided on 2026-12-24).
  Otherwise a whole block that damage brings into another unit is right there, and its
  sound is given as good. Two units have the same `fields_check` one time in 65536.
- `check` of UNIT: CRC-32 of H followed by the bytes of the block before `check`.
  This is the usual CRC-32 (IEEE 802.3, reflected, initial value and final XOR
  0xFFFFFFFF: "123456789" gives 0xCBF43926), written little-endian. H is not in
  the block: it only comes first in the computation.

Example, one element at 48 kHz, U = 48000, B = 4800, in hexadecimal:

| | |
|---|---|
| H | `00 00 80f702 18 80f702 c025 a001 01 00 00` |
| crc16(H) | 0x7725 |
| fields of unit 0: `index`, `count`, `step_phase` | `00 80f702 00` |
| `fields_check` | 0x2CC1, written `c12c` |
| a UNIT with one empty AUDIO block, before `check` | `03 0c 0080f70200 c12c 050100030e` |
| `check` | 0x673C589E, written `9e583c67` |

### To decide

1. The behaviour above, for players that choose it?
2. `fields_check`, tied to HEAD?
3. CRC-32 for UNIT?

Without 2, a damaged unit is silent as a whole, whatever its inner checks say.
With 2 and without 3, both checks start from crc16(H).

## B-7: joins inside a unit

Every unit but the last has U samples, so a stream can only be cut and joined
every U samples: one second as a rule. TR-3 asks for seamless joins without
overlap or repeated samples. It does not say that they can fall on any sample: that
is the choice to make here. Keeping joins on unit boundaries costs nothing, but a
join can then be up to half a second away from the cut of the picture.

### Options

| | A. Drop samples | B. Units of any length (proposed) |
|---|---|---|
| Principle | the unit, or the container, says how many samples to drop at its start and end | the encoder cuts the unit at the join: a unit holds 1 to U samples |
| Who can make the join | any program that copies units | a program with the encoder. It decodes the two units at the join and codes them again, without loss |
| Bytes per join, 12 to 14 elements | what is dropped is carried all the same: one second on average, 300 kB (e) | one more unit start, about 1.6 kB (e) |
| Work of the decoder at the join | two whole units, whatever is kept of them: twice the usual load if one second of the two is kept, ten times if 0.2 s is | none more |
| Overlap | in the stream, not in the sound | none |
| Metadata | exact: the state of the first unit is followed through the samples dropped | exact: MOTION at the start of a unit may already state a ramp under way |

The 1.6 kB come from LL-M: one access point per second costs 0.5 % against one
every ten. To be measured on units of a tenth of a second, whose models learn
less, before the text is final.

A costs nothing to forbid nor to allow: Matroska and the link to a receiver can
already skip samples. B is what makes TR-3 true without overlap.

### Proposed text for B

- UNIT gains a field `start` (`uv`), after `index`: the position of its first
  sample. `count` is 1 to U. In a file, `start` is the sum of the counts before,
  the first is 0, and the counts add up to N, if N is stated.
- `index` counts units and no longer gives a time. To reach an instant, a reader
  goes from block to block by their lengths, or uses the index of its container.
- An encoder SHOULD make units of U samples, except before and after a join and at
  the end. The level bounds how many units begin in one second (B-1), whatever
  U is. A passage between two joins thus needs no minimum length by itself.
  **The bound holds for the result of a join**: both sides may meet it alone and
  break it together. The program that joins counts over the second before and
  after the join, for each of the three rates of B-1: units, events of an element,
  curves of a property. If there are too many units, it codes neighbouring short ones
  again as one, **but only if one unit can state exactly the same metadata**: a unit
  has one state, at its start, and its curves of a property do not overlap. So two
  units of the same side can be made one. Two units on either side of a join in general
  cannot: the state may jump there, and curves that the join cuts may overlap once they
  are in one unit. Where it cannot, the boundary stays.
  Events and curves are not its own to remove. If a rate is still
  too high, it writes in HEAD the higher level that allows it, or refuses the join.
- **The state always counts.** 7.2 lets a decoder choose between the state written in
  the unit and what it knows from the unit before, since both are equal. After a
  join they are not. The text would say: a decoder takes the state written in the
  unit. If the MOTION just after a join is damaged, a player cannot know that there
  was a join and goes on with the wrong ramps for one unit.
- **Curves cut by a join keep their fields**, so that every sample that is kept has
  the value that it had. A curve counts only in the units that hold it, and only
  on their samples. Section 8 changes in this way:

  | | Before the join | After the join |
  |---|---|---|
  | the curve | reaches the join or goes past it: `begin + duration` is K or more in the last unit. If it is K, all its samples are kept, but its end point falls on the first sample of the other side | began before the first sample kept: `begin` is negative in the first unit, by the samples cut and those before |
  | written again | in every unit that it touches, up to the join | in every unit that it touches, from the join on |
  | base ramps at its ends | the rule holds at its start only: the end point is not kept, K included | at its end only: `begin` is below 0. A curve that begins on the first sample is whole |
  | overlap | looked for among the curves of the same unit, never across the join | the same |
  | `deviation` | unchanged: the largest gap over the whole curve as first written. It may be too large for the part that is kept, never too small | the same |

  A curve whose two ends are cut has neither rule. No decoder has to know that
  there is a join: the reference decoder already reads the curves of each unit
  alone.
- **What both sides must share:** the sample rate, U, B, `tools`, the elements, their
  coding groups and the filters in HEAD; grids, elements, groups,
  presentations apart from their measurements, and the frame rate in PROGRAMME. The sources of the audio, with the flags that say that one
  was itself lossy (FI-2) or was rounded (CQ-2a), must be the same too: one PROGRAMME cannot
  say that a part of the file is lossless and another not. The encoder
  chooses the coding groups from the sound, and the lowest `level` that fits (B-1),
  so versions of a film made to be joined must be given the same ones. Other
  streams need a new stream: a
  player joins them without a gap, but sets its decoder up again.
- **What a join writes again.** The check of a UNIT will depend on HEAD, but not on
  `total` (both decided on 2026-12-23). So a join, which changes N, does not by
  itself touch the units. In a file, `index` and `start` change in the units after
  the join, and their checks with them, those of the blocks inside too; no sound is coded again. Where each part
  keeps its numbers, as a container could allow, the units are copied as they are.
  That needs the same H on both sides, **byte for byte**, since the checks of the units
  depend on it. Equal values are not enough: `uv` allows leading zero groups, and a
  `level` left out is not the byte 0. If H differs, one HEAD is kept, and every unit
  that came with another H gets a new `fields_check`, new checks of the blocks inside, which
  start from it, and a new `check`. If the levels
  differ, the HEAD kept claims at least the higher one; if that changes it, the
  units before the join get new checks too.

- **What PROGRAMME says of the result**, where the two sides may differ:

  | Field | After a join |
  |---|---|
  | loudness measurements | made again on the result, or left out. They are those of a whole signal, so they are no longer right even if both sides had the same |
  | `start`, the picture clock of sample 0 | that of the first side. The clock of the other side is lost, unless it goes on from there: the program that joins compares the two, and tells its user if there is a jump |
  | `tool` | that of the first side, or the program that joins |

  The SOURCE blocks that the second side has at file level, before its first unit, cannot
  stay there. They go into the first unit after the join, after its sounds and before
  its other SOURCE blocks, in their order and with delay 0 as before: the order of the
  blocks of one source counts (section 9). That unit is written again, so its size
  counts for `largest_unit` and for the level. The blocks of one source may be left out only if
  the first side has the same ones at file level, in the same order, and no SOURCE block of
  that source in its units: one of those may have replaced the data since.

  A cut has the same effect on the measurements. If it removes the first n samples,
  it adds n to `start`.

### Consequences elsewhere

- Reference decoder: `Head::unit_count` and its callers. The decoding of a unit
  does not change, since the last one can already be short.
- Matroska: times come from `start`; `DefaultDuration` is no longer exact for
  every Block.
- Link to a receiver: a unit has to start on a whole frame of the carrier. That
  still holds for a carrier at the rate of the stream, or a multiple of it. For a
  slower one, the header of the burst would have to state the remainder.
- Version 0 files can be converted by adding `start`; the audio is not touched.

### To decide

4. Option B?
5. The conditions on both sides, as listed?

## B-1: levels

### What a level has to bound

A decoder must know before it starts whether it can play the stream (PL-1).
HEAD already gives M, the sample rate, U, B, the groups and the filters: a decoder
can refuse them one by one, but nobody can say what a device plays without a name
for a set of bounds. And HEAD does not give what else costs memory or time:
references per element and block, the size of a UNIT in bytes, units per second,
events, curves and the size of PROGRAMME.
With 255 elements in one group, each can refer to all those before it: over 32000
multiplications more at every sample, for all elements together. A level bounds
those too.

Memory of the reference decoder: 4 x M x U bytes for the samples of a unit, about
75 kB of models, 12 bytes per tap, 12 bytes per sample of B, and
the coded unit itself.

### Proposed levels

| | 1, compact | 2, home | 3, production | none |
|---|---|---|---|---|
| Elements | 16 | 32 | 128 | 255 |
| Sample rate | 48 kHz | 96 kHz | 192 kHz | 192 kHz |
| Unit, at most | 1 s | 1 s | 1 s | 960000 samples |
| Units that begin in one second | **open**, 20 to start from | **open**, 20 | **open**, 50 | |
| Samples in a unit, all elements | 768 000 | 3 072 000 | 12 288 000 | |
| Elements per coding group | 8 | 8 | 16 | |
| References per element and block | 4 | 4 | 8 | |
| Coded UNIT, bytes | 3 072 000 | 12 288 000 | 49 152 000 | |
| Memory for the samples of a unit, bytes | 3 072 000 | 12 288 000 | 49 152 000 | |
| Total taps of the filters | **open** | **open** | 1024, **open** | 4096 |
| Events per element and second | **open**, 250 to start from | **open**, 250 | 1000 | |
| Curves per element, property and second | **open**, 50 | **open**, 50 | 200 | |
| PROGRAMME and the SOURCE blocks before the first unit, bytes together | 65 536 | 65 536 | 1 048 576 | |

- **One second** is any run of at most `sample_rate` samples of the stream, wherever it
  starts. So the whole bound, and not a part of it, holds for a stream or a
  unit shorter than a second. What is counted:
  - units: those whose first sample is in it;
  - events: those of one element that fall in it. The state of 7.2 is not an event;
  - curves: those of one property of one element that begin in it. A curve that is
    written again in a later unit is not counted again. One that began before the
    first unit that holds it, after a join, counts at the first sample of that unit.

  So a unit of K samples holds at most ceil(K / `sample_rate`) times the bound, plus
  one curve per property that is under way. This is a consequence of the bound, not
  the bound itself: two units can each respect it and break the rate together,
  across their boundary. So there are two checks:

  - **what a decoder needs for its memory**: each unit alone. It reserves that much
    and MUST refuse a unit that holds more;
  - **whether the stream is of its level**: every second, across units. That is
    the duty of whoever writes the stream, an encoder or a program that joins, and of
    a verifier. A decoder that plays need not look, and a burst across units is no
    risk for its memory, only for its time.
- **Short units** cost even if they are small: about 75 kB of models to reset per
  element that sounds, and 1.65 kB of stream for 12 to 14 elements. At 20 per second
  with 16 elements, that is 24 MB written per second and about 300 kbit/s (e).
  This also bounds U from below: 50 ms at levels 1 and 2 for a steady stream.
- **PROGRAMME** has lists of any length, and the decoder keeps them. Each entry of a
  list takes at least one byte, so the bound in bytes bounds the lists too. 65 536
  bytes are a guess, to be compared with a film of many languages; SOURCE
  blocks that do not fit there go into the units.
- Level 1 holds the usual home source: 12 to 16 elements at 48 kHz. Level 3 holds
  a cinema master: 128 elements at 48 kHz or 96 kHz, 64 at 192 kHz.
- Groups of 8 cost 0.5 % of bitrate and 4 references 0.04 % (GR-M). Both were
  measured with home sources; the 16 and the 8 of level 3 are a guess.
- Home sources send a message about 31 times per second, with up to 8 updates in
  each: 250 leaves no margin if a source uses them all. To check on real streams.
- **Languages.** The bound is on the elements of the stream. A film with two whole
  versions of 12 elements has 24, so it is of level 2, although a player decodes 12 of
  them. The other way is to bound the elements of each presentation, with a second
  bound on those of the stream: better for such films, but a player must then know
  from PROGRAMME, and not from HEAD alone, what it can play.
- A level does not promise prediction between elements: a decoder built without it
  refuses the stream by bit 0 of `tools`, whatever its level (INT-2d).
- The size of a coded unit is 4 bytes per sample, more than noise at full
  scale takes. With the bound on PROGRAMME, a receiver can then reserve its memory
  from the level alone.
- **What waits for the ARM measurement:** the taps of levels 1 and 2, and with them
  whether the filters stay; whether level 1 can take 96 kHz with fewer elements;
  events and curves. On one core of a desktop processor, 16 elements decode at 33
  times real time without filters, 20 with 48 taps and 8 with 304 (LL-M). If
  the ARM core is ten times slower, 304 taps are out and 48 are doubtful.
- If 3 MB are too much for level 1, units of half a second halve it and cost about
  0.5 % more (e).

### Proposed text

- HEAD gains a last field, `level` (`uv`): 0 if none is claimed, else 1 to 3. A HEAD
  that ends before it means 0. Version 0
  ignores what follows its fields, so its decoders still read the file. A
  stream that says less than it needs is invalid.
- A decoder states its level. It refuses, before decoding, a stream of a higher
  level. It stops with an error at a unit that alone holds more than the level
  allows. It may, and a verifier must, do the same for a rate exceeded across units:
  such a stream is invalid, but a decoder that plays it is not at fault.
- **Without a level** (`level` is 0), nothing says before the
  start that the whole stream can be played, and PL-1 asks for that. So a decoder
  refuses the stream, except in two cases: it has read all of it through and found
  it within its limits; or its user asked to try, and it then says that it may stop
  on the way. Being within the limits of HEAD is not enough. The reference decoder,
  which takes its memory as it needs it, would be of the second kind.
- An encoder writes the lowest level that the stream meets, or a higher one if asked,
  and chooses its groups, references and filters for the level asked for.

### To decide

6. Three levels with these elements, rates and units?
7. The `level` field?
8. Groups of 8 and 4 references at levels 1 and 2, now, without waiting for ARM?
9. Elements counted over the stream, or over each presentation?

## Order

2, 3 and 4 make today's files and vectors unreadable: they are best made
together, once, before files are kept, and without a new `version` as long as the
format is not published. 7 adds a field that today's decoders ignore without harm,
and 1 can come at any time.

## Small gaps in the text

Found while writing the vectors. The suite avoids them: no vector depends on
the answer. Each needs a sentence in BITSTREAM.md.

| Section | Gap | Proposed |
|---|---|---|
| 7 | a MOTION record has a length, but nothing says what a decoder does with bytes left after its last event | ignored, as at the end of a payload, so that fields can be added |
| 8 | the same for the length of a curve | the same |
| 7 | MOTION in a file without PROGRAMME is invalid. The introduction lets a decoder of samples ignore the content of the block, but does not say whether its presence counts; the two decoders differ | the defect counts only for a decoder that reads the motion |
| 2 | GAINS is found in UNIT, and is also "unknown, so skipped": is one at file level valid? | yes: until it is defined, it is an unknown even type |
| 5.2 | the clamp to 48 and 65488 never acts: the value of a model stays between 71 and 65464 | say so, or leave it out |
| 1 | curves are said to be written by the tests of the decoder only; the generator of the vectors writes them too | say so |

## O-4: the reference renderer

Proposal of 2026-12-24, **decided by the maintainer on 2026-12-25**: see
[Decided](#decided-on-2026-12-25) and [Still open](#still-open) at the end. It changes
nothing in the bitstream, and no renderer is written yet. It says where the rules of the normative renderer (RE-2) could come
from, now that the Alliance for Open Media has published the
[Open Audio Renderer](https://aomedia.org/specifications/oar/1.0.0/) (OAR) 1.0, on
2026-05-27. The specification was read, and part of its reference code
([C](https://github.com/AOMediaCodec/oar) at `3ef592f`,
[Rust port](https://github.com/AOMediaCodec/roar) at `9db9db3`, `aom-roar` 1.2.1).
Neither was run or listened to.

### Why OAR is not enough alone

**Objects placed in a room.** OAR turns a Cartesian position into angles by the point
conversion of ITU-R BS.2127, then pans on the angles. In that conversion the back
corners of the room are at 110 degrees and the middle of a side wall at 70. The
loudspeakers of 7.1 are at 90 and 135, so an object placed on one of them does not
come out of it alone. Calculated from the conversion and pairwise panning at
distance 1. Names and angles of the loudspeakers are those of ITU-R BS.2051: in 7.1,
Lss at 90 degrees and Lrs at 135, which are Ls and Lb in the labels of this format; in
5.1, Ls at 110:

| Position | Expected in 7.1 | OAR, 7.1 | OAR, 5.1 |
|---|---|---|---|
| front left corner (-1, 1, 0) | L | L | L |
| middle of the left wall (-1, 0, 0) | Lss | Lss -1.1 dB, L -6.6 dB | L -3.0 dB, Ls -3.0 dB |
| back left corner (-1, -1, 0) | Lrs | Lss -2.2 dB, Lrs -4.0 dB | Ls |

The sources of the home formats use such positions.

**What it does not have:** size, snap, screen scaling, and downmix coefficients or
trims given by the author, other than those of IAMF. RE-2 wants all of them.

**A loose yardstick.** The text leaves the panning law between layers open ("such as
the tangent law can be used"), and only recommends listening tests for another
implementation of its loudspeaker and binaural parts. A fidelity test needs figures.

### The split

| What is rendered | Rule | State |
|---|---|---|
| objects on a Cartesian (room) grid, to loudspeakers | our own: panning in the frame of the room | to be written, see below |
| objects on a polar grid, to loudspeakers | OAR | azimuth changes sign: ours is positive to the right |
| fixed channels, to loudspeakers | OAR, by the renderer of BS.2127 | a channel with a pose, or with a label that no layout of OAR has, is open |
| ambisonics | OAR | N3D is converted to SN3D first; order 4 at most for headphones |
| headphones | OAR, whose binaural filters are published with its code | distances from 0.1 to 1.0 sound the same; which filter profile is open, and how the place of an object in a room becomes a direction |
| gain, ramps and curves | sections 7 and 8 of BITSTREAM.md | positions are computed before they are given to OAR |
| size, snap, screen scaling, author downmix and trims | our own, later | size and snap are never used in the 636 consumer tracks of RE-2a |

**The room law.** A panner in the cube of the room: between the two layers around the
height, the two rows around the depth, then the two loudspeakers around the width, each
with equal power. An object on the place of a loudspeaker comes out of it alone, and power
is constant. It is not written yet, and is not to be before the review of
[OP-2a](REQUIREMENTS.md#13-openness). The reference renderer is to be under Apache-2.0 (OP-3),
so the law has to be written for it.

### Conditions for using OAR

- **A fixed version.** Our specification names one revision of the code, and the
  expected output of the test vectors comes from it, with a tolerance. The code is
  young: most of its corrections date from the second half of 2026. One known defect is
  still open, [loudspeaker positions that differ between headphones and
  loudspeakers](https://github.com/AOMediaCodec/oar/issues/61).
- **Licence.** BSD 3-Clause Clear: the code may be reused, and no patent right comes
  with it. OP-3 wants a reference renderer under a licence with a patent grant: whether
  one that contains this code meets it is open.
- **No headphone setting per object** is given to OAR: SM-4a keeps these out of the
  scene model.

### What it would settle

- **O-4**, in part: the layouts are chosen, and OAR brings a set of binaural filters.
  Which of its filter profiles is the normative one remains to be chosen.
- **O-11** becomes possible: with a renderer and declared layouts, presentations that
  contain objects can state their loudness and true peak.

### Decided on 2026-12-25

1. OAR is taken, at a fixed version, for polar objects, fixed channels, ambisonics and
   headphones. Which version is not chosen yet.
2. Objects in a room get a rule of our own, to loudspeakers. It is
   written **only after the review of OP-2a, which is not done** (see above).
3. Size, snap, screen scaling, and the downmix and trims of the author wait for a later
   version of the renderer, though RE-2 lists them.
4. The normative layouts are 2.0, 5.1, 7.1, 5.1.4, 7.1.4 and headphones.

### Still open

- **Room law and licence:** whether the law above is the one for point 2, and whether a
  renderer that contains the code of OAR meets OP-3.
- **Review (OP-2a):** the room law, the terms under which OAR may be used, and the panning
  methods that it contains.
- **Objects in a room, on headphones:** OAR would turn their place into angles by the
  same conversion as above, with the back corners at 110 degrees. Whether that is kept,
  or a direction of our own is given to OAR, is not decided.
- **Technical:** the version of OAR, the filter profile for headphones, and the channels
  with a pose or with a label that no layout of OAR has.

## Three additions, 2026-12-25

Proposals after a review of the format, **decided by the maintainer on the same day**: see
[the end of this section](#decided-on-2026-12-25-1). The numbers B-10 to B-12 are given
here. B-10 and B-12 are now in [BITSTREAM.md](BITSTREAM.md), sections 5.8, 6.3 and 10,
which is right if this text differs. All three only add
a block or a field that version 0 already skips (sections 2 and 6; vectors
`skipped-blocks` for blocks, `programme-full` for fields of presentations): today's
decoders read the new files, and the files of today's encoder stay valid.

One vector does not. `programme-full` puts the byte 0xEE after the fields of each
presentation, as a later field. B-11 or B-12 would read it as the start of its own field,
which then does not fit: the file would be invalid. With either of them, this vector is
generated again, with valid new fields before its extra bytes.

| Point | Proposal | Cost in the stream | Advice |
|---|---|---|---|
| B-10 | a digest of the decoded samples, per element and unit | 53 bytes per unit for 12 elements: 424 bit/s, 0.02 % | take it now |
| B-11 | trims and static downmix of the author, in the presentation | a few tens of bytes per file (e) | agree on the shape, write it only after the review of OP-2a |
| B-12 | a level for each presentation, beside that of the stream | 1 byte per presentation | take it before the figures of the levels are final |

### B-10: a digest of the decoded samples

**The gap.** Every check of the format covers coded bytes. None covers the samples that
come out. A decoder with a fault, in one SIMD path or on one processor, gives wrong
sound from a file whose checks are all right, and nothing in the file can tell. The
encoder decodes each unit again before it writes it, so the file is good; the user
cannot know that of the player. `opy hash` gives a value for the whole file, but the
file does not hold the one to expect. FLAC holds one, an MD5 of the samples.

**Proposed.** A block DIGEST, type 14, in a UNIT, at most once, after the AUDIO blocks:

| Field | Type | Meaning |
|---|---|---|
| method | uv | 0: crc32 of section 1. A block with another method is ignored |
| values | u32, M times | method 0: one per element, in index order |

The value of an element is the crc32 of its K samples x[0] to x[K-1], each written as a
signed integer of 32 bits, little-endian. It depends on nothing else: not on H, nor on
the place of the unit, nor on how the sound was coded.

- **Per element**, because a player may leave out the elements of another language
  (INT-4). One value for all would be of no use to it.
- **Per unit**, because units can be cut and joined. A tool that copies a unit copies
  its digest. One value for the whole file, as in FLAC, is wrong after the first cut,
  and says nothing before the end.
- **A crc32 is enough**: this is to find faults, not forgery. It is not a cryptographic
  hash and MUST NOT be presented as a proof of origin. `method` leaves room for another.
- After `--near-lossless`, it is that of the rounded samples: those that were coded.

**Who does what.**

- An encoder SHOULD write it, from its input and not from the output of its own check
  decoder.
- A decoder that verifies MUST compare the elements that it decodes. A player MAY.
- If the `check` of the UNIT is right and a value differs, the bytes are as they were
  written: the decoder or the encoder is at fault. The error is one of its own, and names
  the unit and the element.
- A player that goes on after damage (section 11) compares too, when the block is good.
  An element whose value differs is lost at a known place, as with invalid data. This
  closes the case, one in 65536, of a damaged AUDIO block that passes its crc16.

**Elsewhere:** section 11 names DIGEST beside SOURCE among the blocks that come after the
sounds; the vectors gain a file with digests, and one refused for a wrong value under
right checks.

### B-11: trims and downmix of the author

**The gap.** SM-4 and FI-4 ask for the downmix coefficients and the trims of the author.
BITSTREAM.md has no field for them: they stay in the SOURCE blocks, which a player
ignores. It does have `no_trim` (7.1, bit 12), which exempts an object from trims that
nothing states.

**How much is lost today: nothing, in the home streams measured.** Measured on
2026-12-25 on 48 films in the lossless home format, 20 seconds
of each, 40 minutes into the film: 29 310 metadata messages. None holds a trim
element, nor a bed downmix element. The lossy home format was not measured. In production
masters, one example of the trim map has been seen, and it is empty. The need is
therefore that of masters which the corpus does not have.

**What a source can say.** The payload of the home formats has nine cases, three classes
of surrounds by three of heights. For each: the default of the renderer, no trim, or up
to five values:

| Value | Codes of the source | Exact in |
|---|---|---|
| trim of centre, surrounds, heights | 16 steps, from +6 to -36 dB | 1/100 dB |
| front-back balance, for heights and for the listener's plane | sign, and 1/16 to 16/16 | 1/16 |

A payload may state them again at any time; a master states them once. A bed has its own
gains towards smaller layouts, as 3-bit codes, 5 bits for the LFE.

**Options.**

| | A. SOURCE only (today) | B. Static, in the presentation | C. Dated, in the units |
|---|---|---|---|
| A player can apply them | no | yes | yes |
| Says all that a source can say | yes, for the way back to it | all but changes on the way, which stay in SOURCE | yes |
| Work of a simple player | none | one table read at the start | one more kind of event |

**Proposed: B.** Two lists at the end of a presentation (6.3), after its measurements.
Its length already allows added fields, and a presentation that ends before them has none.

- *Trims*: a count (`uv`), then each entry, preceded by its length in bytes (`uv`):

  | Field | Type | Meaning |
  |---|---|---|
  | surrounds, heights | uv, uv | class of the layout played: 0 none, 1 some, 2 many. A pair stands at most once |
  | mode | uv | 0: no trim; 1: the values below. A case left to the renderer has no entry |
  | mask | uv | mode 1: which of the five values follow, lowest bit first |
  | centre, surround, height | sv each | 1/100 dB |
  | balance of heights, of the listener's plane | sv each | 1/16, from -16 to 16 |

- *Downmix*: a count (`uv`), then each entry, preceded by its length: layout of
  destination (`uv`: 0 for 2.0, 1 for 5.1, 2 for 7.1, 3 for 5.1.4, 4 for 7.1.4, the
  loudspeaker layouts of O-4), number of rows (`uv`), then each row: element (`uv`),
  label of the loudspeaker (`uv`, 6.2), gain (`uv`: 0 is silence, otherwise `sv` in
  1/100 dB, as `uv`, plus 1). Fixed channels only.

An entry of either list with an unknown mode, class or layout is ignored: its length says
where the next one starts.

`no_trim` then has a meaning: the trims of the presentation do not apply to that object.
Trims that change on the way are not translated: the encoder leaves the list out, keeps
them in SOURCE and says so.

**Reasons to wait before writing it.**

- *Nobody would apply it.* Trims and downmix were left to a later version of the reference
  renderer on 2026-12-25.
- *Waiting costs nothing.* The fields can be added at any time, and a file made before
  keeps its payloads in SOURCE, from which they can be written later without touching the
  units.

Until then, SM-4 and FI-4 should say that these two are carried in SOURCE only: as they
stand, the bitstream does not meet them.

**Not checked:** that every downmix code of the sources, the 5-bit ones of the LFE
included, is exact in 1/100 dB; that the sources have no downmix towards another layout
than those listed; the limits between "some" and "many", to be taken from the text of the
source format.

### B-12: a level for each presentation

**The gap.** M counts every element of the file, whatever plays (section 10). A decoder
skips the coding groups that it does not need (INT-4), so a language that is not played
costs it bytes to read and check, and no decoding. It may still have to refuse the file:

| File | M | Level of the stream | Elements of one presentation | Level that they need |
|---|---|---|---|---|
| 12 shared, 1 voice per language, 5 languages | 17 | 2 | 13 | 1 |
| 12 shared, 5 voice channels per language, 5 languages | 37 | 3 | 17 | 2 |
| 3 versions of 12 that share nothing | 36 | 3 | 12 | 1 |
| cinema master of 128, and one voice in another language | 129 | none | 128 | 3 |

(By the number of elements alone, at 48 kHz.) Level 3 asks for 128 elements at up to
192 kHz: a home player will not claim it for the sake of a fifth language.

**This looks again at question 9**, settled on 2026-12-23 and confirmed on 2026-12-24:
elements are counted over the stream, since languages share all but their voices. That
answer stands for the `level` of HEAD, which does not change here. What is new is that
the first two rows of the table share all but the voices, and are refused all the same.

**Options.**

| | A. Count per presentation in HEAD's `level` | B. A `level` in each presentation (proposed) |
|---|---|---|
| `level` of HEAD | changes its meaning | unchanged: enough to play any presentation |
| Decoders of today | refuse the file as invalid: more elements than its claim allows | ignore the field, and refuse the file as too high, as now |
| What the player needs | PROGRAMME, always | HEAD; PROGRAMME only if HEAD is not enough |
| A tool that adds a presentation | may have to change H, so every check of the units | writes PROGRAMME alone, if the elements are there |

**Proposed: B.** A presentation gains a field `level` (`uv`), 0 to 3, after its
measurements. 0, or a presentation that ends before it: none is claimed. If B-11 is taken
too, `level` comes first.

The elements **needed** by a presentation are those that it plays and, if bit 0 of `tools`
is set, all those of their coding groups. The encoder rule of section 4 makes the two the
same; a decoder does not check that rule, so the definition does not rest on it.

| Bounds of section 10 | For the level of a presentation, counted over |
|---|---|
| elements; samples of a unit (elements x U); elements of a group; references; events; curves | the elements needed |
| sample rate; U; taps; units per second; bytes of a UNIT; bytes of PROGRAMME and SOURCE before the first unit | the whole stream, as now |

The bytes of a UNIT stay counted whole, since the player has to read them all to verify the
`check`. The bound leaves room: level 1 allows 3 072 000 bytes, and three versions of 12
elements take about 900 000 for one second at the average rate of LL-M.

- A player looks at the `level` of HEAD. If it is too high, or 0, it looks at that of the
  presentation asked for, and refuses only if this one does not suit either. It then
  decodes nothing else, and may change to another presentation, at the start of a unit, if
  the level of that one suits it.
- A presentation that goes beyond the level that it claims is invalid, like a stream. An
  encoder claims the lowest level that it meets.
- What BITSTREAM.md says of a claimed level holds for that of each presentation too.
  - *Join* (section 12): the result claims the higher one, or one above. If a side claims
    none, the result claims none, unless the program has read that side through and found
    it within a level, which then counts as its claim. So `level` joins the measurements
    among the fields of a presentation that may differ on both sides.
  - *Cuts and joins*: the bounds per second are counted again for each presentation, since
    a cut alone can break them. If one is broken, the program claims a higher level for
    that presentation, or none.
  - *Damage* (section 11): a player that goes by the level of a presentation applies to it
    the rule on units missing, which would begin more often than the level allows.
  - *Without a level* (section 10): a presentation read through and found within the
    limits of the player may be played.
- PROGRAMME is not part of H: a tool can write these levels into a file that exists without
  touching its units, once it has read them through.

**Elsewhere:** the reference decoder already holds samples only for the elements that it
may decode (`for_elements`). Its limit on elements and on the level, and its check of the
bounds of HEAD's level, go by M: they would go by the elements needed and the level of the
presentation. B-1 still has to measure the figures.

### Decided on 2026-12-25

The answer to the five questions is yes.

10. The DIGEST block is taken, with a crc32 per element and unit.
11. An encoder SHOULD write it. It is not a MUST.
12. The shape of option B of B-11 is agreed, and held back until the review of
    OP-2a is done and a master with trims has been seen. It is not in the format.
13. SM-4 and FI-4 say, until then, that trims and downmix are carried in SOURCE only.
14. Each presentation may claim a `level`. That of HEAD is unchanged.

## Coding made for parallel machines, 2026-12-25

**B-13 is taken** (2026-12-25); B-14 is not decided, and B-15 falls with it. "Today" below is the format before
B-13. The question was: what could the format change so that a GPU encodes
faster, or can decode? The short answer:

- **Encoding on a GPU is not held back by the format.** Nothing has to change for it.
- **Decoding many files on a GPU already works with the format of today**, faster than on 16
  cores. Nothing has to change for it either.
- **Playing on a GPU is held back by the format**: one unit alone gives it too little to do at
  once. No use was found for it that a processor does not serve.
- What holds it back there also slows every processor down. Changing it makes decoding on one core
  two to three times as fast, at the same size. That is the reason to consider
  B-13, with or without a GPU.

| Point | Proposal | Size | Decoding, one core | Advice |
|---|---|---|---|---|
| B-13 | residuals coded apart from the prediction, with fixed tables | -0.13 % (whole files) | 3 times as fast, no filter, 2 times against an optimized decoder of today; 1.2 times with three | **taken** |
| B-14 | adaptive filters on 16-bit operands | at most +0.03 % | filters 2.4 times as fast with 128-bit vectors; not compared with wider ones | measure it with B-1 |
| B-15 | the models of today, with starting values learned from sound | -0.2 % | no change | only if B-13 is refused |

All three change what is decoded from the same bytes: files and vectors of today become
unreadable. They are best taken together, once.

### How this was measured

Throwaway programs outside the repository, on 16 films of the lossless home format, 12 to
16 elements, 48 kHz, 10 seconds of each unless stated, units of 500 ms, blocks of 100 ms.

- **Ideal**: sum of the code lengths, without a real coder. For the format of today it is
  within 0.04 % of the size of real files (three films compared).
- **Real**: bytes written, then decoded back to the same samples.
- Learned tables are always tested on films that they were not learned from.
- Times: one core of a desktop processor, 128-bit vectors, under the lock of the common
  bench, best of several passes, three films. They count seconds of sound of one element
  decoded in one second. (e) marks an estimate.

### What is sequential today

| Scale | Encoder | Decoder |
|---|---|---|
| Binary decision | the range coder, and the models and mixer that each decision updates (5.1, 5.2, 5.7) | the same |
| Sample | the averages `A` and the filters | the same, and **the entropy decoder needs the prediction of each sample before it can read it**: `fi`, `fs` and `A` come from P (5.7). P needs the samples before |
| Block of 100 ms | `Keep`, and the coefficients of the block before as a candidate: a very short step | models and filters carry on through the unit |
| Element | the coding order in a group, a small search | an element waits for its references, whole chain of a group: 8 at most at levels 1 and 2 |
| Unit | nothing between units | nothing |

The encoder knows every sample beforehand. So the prediction, the references and the
search for coefficients are parallel over all samples, blocks, elements and units. Only the
adaptive state is not, and it is reset at each AUDIO block.

What is parallel already, without any change: units x elements to encode; units x groups to
decode, and also the elements of a group if bit 0 of `tools` is clear. A film of two hours
has about 200 000 AUDIO blocks of 500 ms.

### What a GPU is good for

**Encoding.** A trial was made apart, on the format of today: 20 minutes of 16
elements, no filter, 16 threads, transfers and check included, disk excluded.

| | Time |
|---|---|
| processor alone | 29.3 s |
| coefficients searched on the GPU | 8.0 s |
| the same, and coded on the GPU | 8.1 s |

Its author finds nothing in the format that blocks it. It needs thousands of AUDIO blocks at
once, and a film has them. What is left on the processor is mostly the check, which
decodes every unit: there a faster decoder helps. Faster searches on the processor,
in other branches, take away most of the advantage of the GPU.

**Decoding.** Another trial decodes the format of today on a GPU, with the same samples as the
reference decoder. For 16 elements, copies included, it runs at about 2200 times real time without
filter and 780 with three: 35 000 and 12 500 element-seconds per second. It takes many
units at a time. Units of 500 ms are as good for it as units of 1 s, and prediction between elements costs
it almost nothing.

| Use | Processor | GPU |
|---|---|---|
| playing 8 to 16 elements | 2 to 5 % of one core today | works on one unit at a time, so far from full. Nothing to gain |
| playing 120 elements with three filters | 1.3 to 1.4 s per second on one core: too slow. But 15 groups of 8 decode apart, so a few threads are enough today | not needed |
| checking or converting many files, no filter | 350 to 430 on each core today, so 5500 to 6900 on 16 cores at best (e), and up to twice that when built for the processor at hand; with B-13, about 26 000 (e) | **35 000 today**, about 74 000 with B-13, if the files can be read that fast |
| the same with three filters | about 100 on each core, 1600 on 16 (e), and up to twice that | **12 500 today**, about 16 700 with B-13 |
| embedded players (PL-2) | the case that matters | there is none to use |

So a GPU is worth having for decoding in bulk, and it needs no change of the format for that. What
the format prevents is the rest: since entropy decoding needs P, it cannot be left to the
processor while the GPU runs the filters, nor run ahead of them. B-13 removes that: measured on a
GPU, it doubles the bulk speed without filter and halves the delay of one unit; with three filters
it gains a third and a fifth (see B-13).

### B-13: residuals apart, with fixed tables

**Proposed.** Section 5.7 is replaced. The coded data of an AUDIO block has two parts: the
steps and coefficients, coded as today; then the residuals, which can all be read without
any prediction.

1. **An index that does not need P.** For a sample with step s, the values allowed are
   numbered by their distance from P: 0 is the nearest, 1 the next, on the side to which P leans,
   2 the one after, on the other side, and so on. The stream holds this number. The decoder
   reads it first and turns it into a sample later, when it knows P. So what `fs` says is
   kept, and the two stages are separate. Above a certain scale, where it brings nothing,
   the plain size and a sign are written.
2. **A scale sent for each piece of 160 samples**, as the difference from the one before,
   instead of the averages `A`. The encoder chooses the shortest.
3. **Fixed tables**, normative, one per scale: no model is updated and there is no mixer.
   Large scales share four tables and send their low bits as they are.
4. **One symbol per sample**, by a plain rANS coder with two interleaved states, instead of
   several binary decisions.

**Full trial, 2026-12-25** (encoder, reference decoder, vectors, text of section 5). The figures above come from prototypes; these come from whole files, against the
format of today, units of 500 ms. 84 tables, learned from 2 s of each of 356 other films. Every
decoded sample is the same.

| Sound | Size, no filter | Size, three filters |
|---|---|---|
| 42 test windows of 20 s, 14 films | **-0.13 %**; worst film +0.24 %, worst window +0.62 % | -0.13 %; worst film +0.23 %, worst window +0.62 % |
| 16 films used for the choices | -0.13 %; worst +0.06 % | -0.11 %; worst +0.07 % |
| the same, units of 1 s | -0.07 %; worst +0.13 % | not measured |
| 36 recordings of piano and violin, 44.1 to 96 kHz | -0.21 %; worst +0.46 % | not measured |

| Reference decoder, one core | Today | B-13 |
|---|---|---|
| no filter, times real time, 3 films | 23 / 32 / 29 | 71 / 95 / 79 (**3 times as fast**) |
| three filters | 5.5 / 7.2 / 6.2 | 6.7 / 8.5 / 7.2 (1.2 times) |

- *Encoder*, its own check included: 17 % fewer cycles without filter, 10 % with three.
- *Small tables*: these times are with 16 kB of tables and a short search. A direct look-up of 344 kB
  more gains 4 to 5 %.
- *Artificial signals* are where fixed tables lose: full-scale white noise +0.8 %, a sine +7 to +10 %, a
  square wave +32 %. Clicks on a quiet ground gain.
- *Bytes left over* in an AUDIO block can no longer follow the data, whose end is read backwards. They
  go at the end of the first part.
- *Not measured*: ARM, near-lossless files, speech alone.

**Against a faster decoder of the format of today.** The figures above compare plain decoders. The loops of
the encoder and of its check decoder have since been made much faster without changing the format, on
branches that are not merged. Both formats were built on top of all of them (linear
prediction, filters, vectors of up to 512 bits), so that only the residuals differ. Same samples, one core:

| | Today, optimized | B-13, same optimizations | Gain |
|---|---|---|---|
| decoding, no filter, element-seconds per second, 3 films | 379 / 563 / 449 | 762 / 1082 / 861 | **1.9 to 2.0 times** |
| decoding, three filters | 203 / 304 / 234 | 265 / 385 / 287 | 1.2 to 1.3 times |
| encoding, check included, no filter | 14.7 Gcycles | 10.8 | -27 % |
| encoding, check included, three filters | 24.7 Gcycles | 20.6 | -17 % |

So part of the gain of 3 is also within reach of the format of today, but not all of it. The loop that reads
the residuals of B-13 had not been tuned then, while that of today had.

**The loop that reads the residuals, tuned after the trial.** It takes the values two by two, one from each
state, without a branch on their sign, and leaves escapes and the ends of the data to a plain loop. It is 1.8 to
1.9 times as fast: 2.3 ns for each sample instead of 4.5 at most. The tables take 32 kB instead of 16; with a direct
look-up of 344 kB it would be 1.9 ns. What is left is mostly the prediction, so whole decoding gains less:

| Without filter, 3 films | Before | After |
|---|---|---|
| reference decoder, times real time | 73 / 98 / 82 | 82 / 113 / 90 |
| optimized decoder, element-seconds per second | 780 / 1139 / 896 | 850 / 1247 / 969 |
| optimized decoder of the format of before B-13, same run | 392 / 591 / 472 | |

| With three filters, element-seconds per second | Before | After |
|---|---|---|
| optimized decoder | 283 / 410 / 309 | 292 / 420 / 312 |
| optimized decoder of the format of before B-13, same run | 214 / 317 / 240 | |

So B-13 is 2.1 to 2.2 times as fast as the format of before, both optimized, and 1.3 to 1.4 times with three
filters.

**On a GPU**, measured by another trial, whose code is not here, with its own transcoder and
tables, so not the files of the table above. 16 elements, units of 1 s, times real time, copies
included, reading the file left out; the samples are the same:

| Profile | GPU, today | GPU, B-13 | 16 threads, today | 16 threads, B-13 |
|---|---|---|---|---|
| simple | 2202 | **4649** | 409 | 1363 |
| medium | 2021 | 2757 | 261 | 459 |
| full | 777 | 1041 | 169 | 272 |

One unit alone, 120 elements of 1 s, takes 51 ms instead of 101 without filter, 122 instead of 155 with
three: a processor with several threads is still ahead there.

**Size of the prototypes**, against the format of today:

| Variant | No filter | Three filters (4 s) | Worst film |
|---|---|---|---|
| 1 to 3, one table per scale, ideal | +0.02 % | +0.06 % | +0.65 % |
| the same with three shapes of table per scale, ideal | -0.05 % | -0.01 % | +0.40 % |
| **1 to 4, real coder, 28 tables in all** (12 films, 4 s, no prediction between elements) | **+0.38 %** | not measured | +0.83 % |
| without the index of point 1, ideal | +0.25 % | +0.30 % | +1.44 % |

The real coder is rough: tables learned from 12 seconds of sound, one shape, side information
as today, 9 bytes per AUDIO block for its two states and the end of its bits. A careful one should come
to about +0.1 % (e); the full trial does better.

**Time of the prototype**, one core, elements without filter:

| Film | Reference decoder | B-13 | of which entropy | of which prediction |
|---|---|---|---|---|
| 1 | 349 | 1662 | 6804 | 2199 |
| 2 | 427 | 1698 | 6846 | 2259 |
| 3 | 422 | 1625 | 6802 | 2136 |

The B-13 column leaves out the checks, the steps and the coefficients, which the reference
decoder counts: about 1 % of the bits. The gain is a little less than it looks. Another trial has made
the loop of today about 25 % faster, without changing a byte, and finds it close to its floor: against that
loop the gain is about 3 times (e).

**What else it brings**

- *Several threads.* The entropy stage of all elements is parallel, even inside a coding group.
- *SIMD.* Several elements can be read at once, one per lane, without a word in the format.
- *Embedded.* About 75 kB of models to reset for each AUDIO block disappear. The work per
  sample no longer depends on the bitrate: one symbol, whatever the sound. That makes a
  level much easier to guarantee (PL-1).
- *Encoder.* Coding and check are 23 % of its time without filter: it would be about 1.2 times as
  fast (e), and more once the search is faster.
- *Short units* cost slightly less, since nothing is learned again: units of 100 ms cost 1.7 %
  against units of 1 s, instead of 1.9 % (3 s of each film, ideal). The coefficients are most of that.

**What it costs**

- *Fixed tables know only what they were learned from*: here, home films. Music lost nothing in the full trial; speech alone,
  production masters and near-lossless files were not tested. A model
  that adapts forgives a wrong start; a fixed table does not. This is the main risk.
- *Memory for tables*: the 84 tables of 64 symbols took 16 kB in the full trial and take 32 kB since the loop was tuned, with a short search for each
  symbol. A direct look-up takes 344 kB more, too much for an embedded device; the small form
  costs 4 to 5 % of the time (full trial).
- *An encoder writes the residuals from last to first*, so it holds a whole unit. It does already.

Damage, checks, DIGEST, units, containers and the link are not touched.

### B-14: adaptive filters on 16-bit operands

**The gap.** Weights of 32 bits times inputs of 26 bits need products of 64 bits: two per
instruction in 128-bit vectors, and slow on most GPUs and small processors.

**Proposed.** Each AUDIO block states a shift for the inputs of its filters. Inputs and errors are
shifted, rounded and limited to 16 bits. The weights are kept in 32 bits, but only their high
16 bits enter the products. Sums and updates fit in 32 bits.

An integer version was written and run, 2 seconds of three films. Size against no filter;
time of the filters alone:

| Filters | Size today | Size in 16 bits | Time today | Time in 16 bits |
|---|---|---|---|---|
| 256, 32, 16 | -0.72, -0.67, -1.50 % | -0.72, -0.67, -1.47 % | 129 to 144 | 322 to 344 |
| 32, 16 | -0.49, -0.45, -0.62 % | -0.49, -0.45, -0.61 % | 541 to 581 | 833 to 864 |

On the 16 films, a close emulation of the three filters gives 0.05 % less than those of today.
With B-13, a stream with three filters would decode 2.6 to 2.9 times as fast as today, and
120 elements would take about 0.45 s per second on one core (e).

**A limit of this comparison.** Both versions were built for 128-bit vectors, by the compiler alone.
Another trial rewrote the filters of today for vectors of 256 and 512 bits, with the same bytes: the
one of 256 taps goes from 129 to 34.5 ns per sample, and the three from 179 to 68. The 16-bit version
above takes 61 to 65. So on
a recent desktop processor most of this gain can be had without touching the format, and what 16 bits would
add there is not known. The proposal stands for processors with 128-bit vectors, such as ARM.

**This bears on B-1.** The measurement on ARM is to say whether the filters stay. Made with the
filters of today, it would judge an arithmetic that can be replaced at almost no cost in size. They save 1.3 %
over these 16 films. So B-1 should measure both.

### B-15: learned starting values, if B-13 is refused

Every model of section 5.7 starts at `run[u]` or 32768, and learns again in each unit. Starting
values learned from films, with a first scale sent in 5 bits, save 0.20 % with units of 500 ms,
0.13 % with units of 1 s and 0.65 % with units of 100 ms (5 s of each film), all ideal. So they pay for
more than half of the move to 500 ms. The cost is about 36 kB of normative tables. Nothing goes
faster. If B-13 is taken, only the few models of the coefficients could still use this.

### Set aside

| Idea | Measured, ideal, no filter | Why not |
|---|---|---|
| models reset at each block of 100 ms, each with its own length | +0.69 %; -0.05 % with learned starts | more streams, but encoding has enough, and decoding still waits for the prediction |
| the same at 50 ms, learned starts | +0.13 % | the same |
| today's adaptive models with the residual apart, no index by distance | +0.29 %; +0.15 % with learned starts | still one decision after the other: none of the speed |
| fixed tables, scale taken from past samples | +0.35 % (without the index) | larger than a scale that is sent, and sequential |
| Rice codes, one parameter per 160 samples | +6.4 % | gives away most of what the format is for |
| fully independent blocks of 100 ms | near units of 100 ms: +1.9 % | more parallel streams than anyone needs |
| many interleaved states in one AUDIO block | not measured: 4 bytes each, 0.03 % (e) | elements give the lanes for nothing |
| a table of positions of the AUDIO blocks | not measured | each block states its length: walking through them costs nothing |
| no prediction between elements, to free the elements | +5.3 % (GR-M) | groups of 8 already bound the chain |
| both coders, by a bit of `tools` or per element | not measured | every decoder has to hold both, and the slow one sets what a level can promise |

### To decide

15. Does B-13 replace section 5.7 before the format is frozen? **Yes, decided by the maintainer on
    2026-12-25.** Still to do: the time on ARM, near-lossless files, speech alone, and the
    review of the framing of rANS (OP-2a).
16. What loss is acceptable for a faster decoder? Settled by the measurement: there is none on
    average, and no film loses more than 0.24 %.
17. Does B-1 measure the 16-bit filters of B-14 beside those of today?
18. If both are taken: they replace the tools of today, without an option, in one revision with
    every other change that breaks files?
19. Does the format stay without any provision made for a GPU alone? Bulk work does not need one.

The advice is yes to 17, 18 and 19.

## Licence

Apache-2.0, see [LICENSE](LICENSE).
