# OPY format — Matroska binding

Status: working draft, 2026-12-23, for version 1 of the
[bitstream](BITSTREAM.md). Nothing here is frozen.

This document says how a stream is stored as one audio track of a Matroska file (RFC
9559): alone in an `.mka`, or next to a picture in an `.mkv` (TR-1). The words HEAD,
PROGRAMME, UNIT, U, K, N and H are those of [BITSTREAM.md](BITSTREAM.md): U is the
most samples that a unit may have, K those that it has. Here, s is the field `start`
of a UNIT, the position of its first sample in the stream, and `start` alone is that
of PROGRAMME, the place of the stream against the picture. Other names in `code` are
Matroska elements. A *skippable block* is one that a version 1 decoder skips: of an
unknown even type, or GAINS. Rounding to the nearest takes halves up: floor(x +
1/2). No WebM profile is defined.

In short: the start of the `.opy` file, up to its first UNIT, is the
`CodecPrivate`; every UNIT, with the skippable blocks that follow it, is one
Block; nothing is changed on the way. Putting the `CodecPrivate` and all the
Blocks back together gives the `.opy` file, byte for byte.

## 1. TrackEntry

| Element | Value |
|---|---|
| `TrackType` | 2 (audio) |
| `CodecID` | `A_OPY1`, see 1.1 |
| `CodecPrivate` | see 1.2 |
| `SamplingFrequency` | `sample_rate` of HEAD |
| `Channels` | 2, whatever the stream holds, see 1.3 |
| `BitDepth` | `bit_depth` of HEAD (SHOULD be written) |
| `FlagLacing` | 0 |
| `DefaultDuration` | U x 10^9 / `sample_rate`, rounded to the nearest nanosecond (SHOULD be written) |
| `CodecDelay`, `SeekPreRoll` | absent or 0: a unit gives all its samples, and needs none before it |
| `ContentEncodings` | absent, see 2.2 |
| `TrackTimestampScale` | absent or 1; a reader MUST refuse another value |
| `Language`, `FlagDefault` | see 1.4 |

Where an element disagrees with HEAD, HEAD is right. A reader ignores a
`CodecDelay`, a `SeekPreRoll` or a `DiscardPadding` (2.4) that it meets: every
sample of a unit is to be played.

### 1.1 Codec ID

`A_OPY1` is provisional. The digit is the version of the bitstream, and changes with it (BITSTREAM.md, section 2): the drafts had
`A_OPY0`. A reader that finds no track of its version, but one whose codec ID is
`A_OPY` and another digit, SHOULD say so instead of finding no track. The final
format will have an identifier of its own, to be registered.

### 1.2 CodecPrivate

The bytes of the file from the first one up to the first UNIT, excluded: the
four bytes `OPY1`, the HEAD block, then PROGRAMME, the SOURCE blocks of the
file and any skippable block, in their order, each whole with its `check`.

HEAD may leave `total` and `largest_unit` at 0, "not stated". A writer that learns
them at the end SHOULD write them then, if it has kept room for them in HEAD with
leading zero groups (BITSTREAM.md, section 1): the `CodecPrivate` keeps its size, and
no Block changes, since H does not cover them.

A track has one `CodecPrivate`, so one HEAD. A reader MUST refuse one that holds
a UNIT or anything but whole, valid blocks after `OPY1`. A writer MUST NOT
exceed 16 MiB, and a reader MAY refuse more.

### 1.3 Channels

Elements are not loudspeaker channels: a stream of 14 elements has no
14-channel layout. Matroska does not allow 0. The value is therefore always 2,
as in the mapping proposed for IAMF, and a reader MUST NOT use it. The number
of elements is in HEAD.

Writing the number of elements would also do harm: some programs choose, among
the audio tracks, the one with the most channels, even when they cannot
decode it.

### 1.4 Language, presentations, default track

A stream is one track, however many presentations it has (LA-2). Matroska does
not see them: a player reads them from PROGRAMME and offers the choice.

When there are several, a player SHOULD show each one as if it were a track, with its
own name and language, in the order of PROGRAMME: its usual means to choose a track, a
preferred language among them, then work. The first one stands for the track where the
player looks for a default one (`FlagDefault`). The language of the track is about
all of them together, so one that states no language does not take that of the track:
its language is unknown. A single presentation is the track itself, and gives it its
language if `Language` is `und`. Here, a presentation states a language if its text is
neither empty nor `und`. A player shows the text as written, malformed or not (BITSTREAM.md,
section 6.3), and need not find a preferred language in a malformed one.

The language of a presentation is a BCP 47 tag, or empty when it is not stated
(BITSTREAM.md, section 6.3). That binds the encoder of the stream, and a stream
is not refused for a malformed tag, so a writer of the track may still meet one:
`en_US`, `English (US)`. It MUST NOT copy it to the track. For the writer, a presentation
states a language only if its text is a well-formed tag (RFC 5646, section 2.1)
other than `und`; any other text counts as not stated, like an empty one. The
stream itself is stored as it is. The language of the track comes from the
presentations that state one:

- they all state the same tag, upper and lower case being equal: that one, as
  the first of them writes it;
- they state several: `mul`;
- none does, or there is no presentation: `und`.

`Language` MUST be written, since a track without it counts as English. For
`mul` and `und` it is enough, and `LanguageBCP47` is left out. For any other
language, `LanguageBCP47` holds the tag, and readers then ignore `Language`;
that one is `und`, or the ISO 639-2 code (bibliographic form, `fre`) if the
writer knows it.

These elements help to choose a track. A user may correct them, and that does
not change what the stream says of itself. A writer SHOULD leave some room
(`Void`) after `Tracks` for that; a reader finds a `Tracks` or `Info` that was
moved behind the Clusters through the `SeekHead`.

Next to another audio track, `FlagDefault` SHOULD be 0 as long as few players
decode this format, and that other track SHOULD have it at 1: a player that
decodes one of them then starts with sound.

## 2. Blocks

### 2.1 Content

A Block (`SimpleBlock`, or `Block` in a `BlockGroup`) holds exactly one UNIT
block, whole: type, length, payload and `check`. The skippable blocks that
follow the UNIT in the file, up to the next UNIT or to the end of the file,
follow it in the Block, whole and in their order.

So a reader MUST accept one UNIT followed by any number of valid skippable
blocks, none included, up to its limit. It MUST refuse a Block that holds
anything else: one that does not start with a UNIT, a second UNIT, another known
type, a block that is invalid or cut short. The `check` of a UNIT is verified
with H, from the HEAD of the `CodecPrivate` (BITSTREAM.md, sections 2 and
3): this is where a UNIT that was coded with another HEAD is refused, see section
3 below.

**Size.** The content of a Block, UNIT and skippable blocks together, is at most what
the level of the stream allows for a UNIT block (BITSTREAM.md, section 10), or
16 MiB if HEAD claims no level. The track number, the timestamp and the flags of the
Block are not counted.

| `level` of HEAD | Largest content of a Block, in bytes |
|---|---|
| 1 | 3 072 000 |
| 2 | 12 288 000 |
| 3 | 49 152 000 |
| 0, none | 16 777 216 |

A writer MUST NOT write a larger one. It refuses the stream, which has to be coded
with shorter units. For readers, see section 4.

### 2.2 No lacing, no encoding

Lacing MUST NOT be used. Neither may `ContentEncodings`, header stripping
included: it would save a byte or two per unit. (Tools add neither to such a
track unless asked.) A reader that meets one of them MAY undo it; otherwise it
MUST refuse the track, and not hand the bytes to a decoder.

### 2.3 Keyframes and Cues

Every unit decodes with the `CodecPrivate` alone, motion included. So every Block
is a keyframe: the flag of a `SimpleBlock` is set, and a `BlockGroup` has no
`ReferenceBlock`. A reader need not look.

Any Block may start a Cluster and be the target of a `CuePoint`. A file without
a picture SHOULD have `Cues`, with a point every one or two seconds, or for
every Block if units are longer. With a picture, the points of the picture are
enough.

A writer SHOULD name every `Cluster` in a `SeekHead`, as RFC 9559, section 6.3,
asks of a file that has one. A writer that cannot list them in the first one
writes a second `SeekHead`, which may follow the `Cues`, and names it in the
first. A reader MUST NOT expect this: programs that add a picture, mkvmerge
among them unless told otherwise, leave the `Cluster`s out. A `Cluster` SHOULD
hold no more than 5 MB, unless a single Block is larger.

### 2.4 Timestamps

This is the rule for a whole track, as an encoder writes it. Section 3 gives
that of a track that was moved, cut or joined.

Let sample 0 of the stream play at sample `start` of the picture clock (PROGRAMME,
TR-4; 0 without PROGRAMME). The Block of a unit that begins at sample s has the
timestamp

```
origin + s / sample_rate          origin = start / sample_rate if start >= 0
```

rounded to the nearest tick. Each one is computed from s, never by adding
rounded durations, nor from the `index`, which gives no time: units may have any
length. At 44.1 kHz with units of 7000 samples and ticks of 1 ms, the timestamps
are 0, 159, 317, 476. At 48 kHz with units of 48 samples and a `start` of 24, they
are 1, 2, 3, 4.

A writer MUST NOT use ticks longer than 1 ms; 1 ms (`TimestampScale` 1 000 000)
is the usual value.

**Units shorter than a tick** are allowed, as around a join (BITSTREAM.md, section
12). Several Blocks of the track may then have the same timestamp. A reader MUST
accept them; their order is that of the file, and a program MUST keep it. Finer ticks
would not prevent this: programs that add a picture go back to 1 ms.

**Negative start.** Matroska has no place for a unit that starts before 0, and
programs drop it. When `start` is negative, all the tracks of the file are
shifted later by the same time D, a whole number of ticks, at least
-`start` / `sample_rate`; the origin is then
`start` / `sample_rate` + D. A stream alone in its file has the origin 0 instead, and
whoever adds the picture delays the picture, by such a D: rounded up, never down.

**Short units.** A unit with K = U is written in a `SimpleBlock`, and lasts what
`DefaultDuration` says. One with K less than U, wherever it stands, is written in a
`BlockGroup` with a `BlockDuration`: the difference between its rounded end and its
rounded start, which may be 0. There is no `DiscardPadding`: the unit has no
sample too many. K in the UNIT is what counts; a program may drop the
`BlockDuration` when it cuts the file.

**What a player does.** The container says when a unit plays, and
UNIT says exactly how many samples it has:

1. At the start, the first unit, which begins at sample s, plays at the timestamp T of
   its Block, exact to the tick. If `start` is not negative and T is
   (`start` + s) / `sample_rate` rounded to the nearest tick, as above, it plays at
   that time instead: the sound is then exact to the sample against the picture.
   Otherwise a program has moved, cut or joined the track, or `start` could not be
   written. `start` is never added to T. After a seek, section 3 says when the first
   unit plays.

   So with a negative `start` the unit plays at T, in shifted tracks too: from one
   file, a reader cannot tell a shift of the tracks from a delay of the picture.
   The sound is then exact to the tick, like the picture, and not to the sample.
2. For every later Block, let E be the time at which the unit before it ends,
   counted in samples (its K) from the unit of step 1, and let P be the timestamp
   of the Block before it plus the K samples of that unit. If T is within the
   tolerance of P, and within 20 ms of E (or one tick, if ticks are longer than
   that), the unit plays at E, without a gap, and
   T is not used. This depends neither on the index nor on s: units of two runs
   (section 3) that were joined end to end play end to end.
3. Otherwise there is a gap or an overlap: back to 1 with this unit. A player
   gives silence during a gap. In an overlap, the new unit prevails.

The tolerance is 2 ms, or one tick if a program has made ticks longer than that.
It covers the roundings of two timestamps. So a gap or an overlap of 2 ms or less
that a program makes on purpose is not played: it cannot be told from rounding.

P is taken from the Block before, so that roundings do not add up against the
tolerance: a program that joins tracks rounds anew at each joint, and may add up
to a tick after a very short last unit. E keeps the sound exact to the sample;
the 20 ms keep it near the picture. Past them, a player takes the time of the
container again, by step 3.

The picture has its own timestamps. The frame rate of PROGRAMME is information
on the origin of the mix, and changes nothing in playback.

## 3. Cut and joined files

General programs cut and join tracks between Blocks, without knowing the format.
They copy the `CodecPrivate`; so N, `index` and s still describe the stream that was
encoded. The rule that section 4 of BITSTREAM.md gives for a file, every unit from
the first to the last, does not apply to a track. A *run* is a series of Blocks in
which each unit has the `index` that follows that of the one before, and begins where
it ends (s is the s before plus its K), with timestamps within the tolerance of 2.4
both of those that s gives from the first Block of the run, and of that of the Block
before plus its K samples: within a run, 2.4 plays no gap and no overlap. A *break*
separates two runs. For a track:

| Track | Valid | |
|---|---|---|
| whole: a single run, from `index` 0 and s = 0 to N if it is stated | yes | converts to `.opy` without loss; the track may have been moved as a whole |
| **cut**: one run, not all of the stream | **yes** | every unit present gives its exact samples, with its motion |
| **joined, same `CodecPrivate`**, byte for byte: runs in any order, repeated or not | **yes** | a break where the indices, the samples or the times do not follow each other |
| **joined, different `CodecPrivate`** | **no** | the second part would be read with the HEAD and the PROGRAMME of the first; a reader refuses its units in most cases, not in all, see below |

A short unit is no break, wherever it stands. If N is not stated, nothing tells a
stream that was cut at its end from a whole one. The same goes for one whose last
`Cluster` cannot be recognised, because its ID is damaged: Matroska asks readers to pass
over the elements that they do not know. And for one whose last Block has got the number
of another track. This is why an encoder that knows the length states it (BITSTREAM.md,
section 3).

So in a track, `index` and s are the place of a unit in the encoded stream and not in
the file. A reader MUST accept any first unit, a jump and an early end. It still
refuses a unit that goes beyond N, if N is stated. It MUST NOT take N for the
duration of the track.

- **Timestamps** are those of the new file, here and in a track that was moved.
  The formula of 2.4 holds with an origin for each run: a run that begins with
  sample f at time R has R + (s - f) / `sample_rate`. The program that moves, cuts or
  joins chooses R; `start` has no part in it, and the units do not change. A run MUST
  NOT begin before the end of the one before it, so its first timestamp is not earlier
  than that of the Block before it. A general program may round otherwise: the
  tolerance is there for that.
- **The bounds of a level** (BITSTREAM.md, section 10) that count over one second
  hold within a run. A reader counts afresh at a break: a general program does not
  know them.
- **At a break**, the decoder starts afresh, as after a seek: the unit before is
  not the one that its metadata continues, so only the state in MOTION and the
  curves of the unit itself hold.
- **After a seek** to a time X, a track plays as it does from the beginning.
  Timestamps are rounded and several Blocks may share one, so they lead to the place
  only; samples give the times there:
  1. The reader takes the last Block whose timestamp is X or earlier, then goes back
     to the first of the Blocks that follow each other up to it with this same
     timestamp. If no Block has such a timestamp, it takes the first Block of the track.
  2. It finds when this Block plays. It knows one Block that comes earlier, the first
     of the track if no other: let f be its first sample, and R the time at which it
     plays. If s of the Block taken is f or more, and its timestamp is within the
     tolerance of R + (s - f) / `sample_rate`, it plays at that time. Otherwise,
     step 1 of 2.4 gives it.
  3. From there, steps 2 and 3 of 2.4 give the times of the Blocks that follow, by
     their K. The reader starts with the last one that plays at X or earlier. If the
     Block taken already plays later, the reader takes the one just before it in the
     file, goes back from there as in 1 to the first with the same timestamp, and does
     2 and 3 again. If there is none before, there is silence until the first Block
     plays.

  Samples before X are dropped. Decoding needs no other unit. For instance, a cut may
  leave a track that begins with several units of one sample, all at time 0, whose s is
  far from 0: a seek to 0 starts with the first one, and gives them all. In one run
  whose timestamps are, to the rounding, those of the formula above, with ticks of 1 ms
  or less, the times are exactly those of playback from the beginning. Past a break, with longer ticks, or if a program has
  rounded otherwise, the Block taken plays within the tolerance of its timestamp, or
  one tick, where playback from the beginning may have moved up to 20 ms away (2.4).

  A reader that looks for a given unit uses times to get near it, and the
  index to know that it has found it. A joined track can hold that unit more
  than once: only reading from the beginning finds the first one.
- **A cut** falls between units: every half second at the usual size, which may leave
  up to half a second between the cut of the picture and that of the sound. The
  timestamps keep both in sync.
- **A `.opy` file** cannot be made from a cut or joined track by copying alone:
  N, `index` or s would be false or, if every unit is there once and in order but
  with a break in time, the gap or the overlap would be lost. A tool MUST refuse, or
  write a new stream as section 12 of BITSTREAM.md says:
  - `index` and s of the units; `total` and `largest_unit` in HEAD; in PROGRAMME, if
    there is one, `start`, and the measurements, made again or left out. The sound is
    not coded again.
  - The `check` of HEAD and of PROGRAMME, if they change. Every check of a unit in which
    something changes, and of all units if a byte of H does, such as the level claimed:
    `fields_check`, then the check of each block inside, which starts from it, then
    `check`. The skippable blocks after a UNIT keep theirs. If the first run begins with
    unit 0, its units need no change as long as H stays the same.
  - Times become samples in one manner: the time at which 2.4 plays a unit, times
    `sample_rate`, rounded to the nearest. So are found the new `start`, from the
    first unit, and the length of a gap, filled with units of silence, or of an
    overlap, in which the later unit prevails: the end of the one before it is cut,
    and what is left of that one is coded again.
  - The result, and each of its presentations, is within the level that it claims.
- **A program that knows the format** may join streams whose `CodecPrivate` differ,
  where section 12 of BITSTREAM.md allows the join. It then writes one stream, with
  one `CodecPrivate` that is right for all its units, and `index` and s that follow
  each other: a whole track, not a joined one. The checks inside the units are
  written again as above, also for units that came with another H.
- **Different `CodecPrivate`**, the last case of the table, is a faulty join. A
  program that joins tracks without knowing the format MUST refuse it, however
  little the two `CodecPrivate` differ. mkvmerge only warns: it says that the codec's
  private data does not match, writes the file all the same, and exits with 1.
  The file then has the first `CodecPrivate` only, and nothing says
  that there was another. What a reader can tell depends on what differed:
  - **HEAD, elsewhere than in `total` and `largest_unit`**: H differs, so the units of
    the second part have a wrong `check`, and a reader refuses each of them; the
    units before them remain valid. Both `check` and `fields_check` would have to
    agree by chance for one to pass. The checks of the blocks inside add nothing here:
    they start from `fields_check`, and are right whenever it is.
  - **Only these two, or what follows HEAD** (PROGRAMME, SOURCE, skippable blocks):
    the checks are right, and the join is not detected as such. It is not valid
    all the same. The samples of a unit that is accepted are exact, since they
    depend on nothing that differs. But its MOTION is read with the grids of
    the first PROGRAMME, and the names, languages and loudness are those of the
    first stream. N and `largest_unit` are too: a unit of the second one that goes
    beyond either is refused. A reader may thus take the track for one joined from
    parts of one stream, and need not do better.
- **A wrong `check`** has two possible causes, damage and a faulty join, and
  nothing in the unit tells them apart. A reader MUST refuse the unit either way,
  and its message SHOULD name both. By default it stops there. A player that was asked
  to go on after damage follows section 11 of BITSTREAM.md, for each Block alone: the
  next unit is that of the next Block, what is lost is silent, and a unit is never put
  together from several Blocks. The skippable blocks that follow the UNIT are outside
  it: nothing in them is used for it, but one with a right check shows where the UNIT
  ends. If the good blocks inside the UNIT follow each
  other up to its `check`, no inner check sees the damage, and the whole unit is lost.
  The time of a later unit is still that of 2.4. The rules of that section on `index`,
  and on the room that missing units have within the level, hold within a run only: a
  good unit that is not possible after the one before begins another run, and stops
  nothing. A Block with right checks that breaks
  the rules of 2.1, one that is too large (section 4), lacing or a `CodecState` is no
  damage, and stops the player.

A track cannot change its HEAD or PROGRAMME in the course of a Segment: a new
stream needs a new Segment. So `CodecState` MUST NOT be used, whatever it holds,
nor a `CueCodecState` other than 0. The Blocks after a `CodecState` depend on it
as much as the one that carries it: a reader that meets one of the two for the
track MUST refuse the track from then on. It gives neither that Block nor any
other, wherever it seeks; the units given before remain valid. A reader that
uses `Cues` looks for `CueCodecState` before it seeks. One that jumps over
a `CodecState` that no `CuePoint` states cannot know of it. The units after it are
then like those of a faulty join: refused by their `check` if H differs, and
otherwise not told apart.

A reader of one Segment SHOULD say so when the file holds more after it.

## 4. Limits for readers

Sizes in Matroska come from the file: a reader checks each one against the
element around it, the size of the file and a limit of its own before it
reserves memory. It MUST NOT follow a position of a `SeekHead` or of the `Cues`
out of the Segment. It refuses a file without `Info`, and a track in which one of
`TrackNumber`, `CodecID`, `CodecPrivate` or `TrackTimestampScale` is repeated.

A reader refuses a Block whose track number is that of no `TrackEntry`: it may be a Block
of this track whose number is damaged, and at the end of a stream that does not state N,
nothing else would tell that a unit is lost. One that goes on after damage passes over it
and says so. The Blocks of the other tracks that the file declares are passed over; so is
such a Block if the number of a `TrackEntry` cannot be read, as it may be of that one.

A reader compares the size of a Block with a limit before it reserves memory, and
refuses a larger Block with an error of its own. A reader that plays the streams of a
level MUST accept Blocks up to the size that 2.1 gives for it, and one that plays
streams without a level, up to 16 MiB. It MAY refuse more. It takes the level from
HEAD, and nothing else there as the size of a Block: `largest_unit` helps to reserve
memory, and a UNIT above it is invalid, but it does not count the skippable
blocks, and may be too high or not stated.

Encryption is not defined.

## 5. Practice

Tried with mkvmerge 103 and builds of FFmpeg and mpv of December 2026:

- **Adding the track to a film** takes no program of ours. mkvmerge carries a
  track of an unknown codec without changing `CodecPrivate` or the Blocks;
  timestamps and `BlockDuration` keep their values, rounded to its own ticks:

  ```
  mkvmerge -o with-sound.mkv film.mkv --default-track-flag 0:no film.mka
  ```

- It also cuts and joins such a track, with the results of section 3. When it
  joins the parts of a file that it cut with its picture, it may leave a gap
  of a fraction of a second, in all the tracks.
- To move the sound, give a positive delay to it, or to the picture. With
  a negative one (`--sync 0:-200`), mkvmerge drops every unit that would begin
  before 0, a second of sound each.
- mkvextract refuses the track, unless told to write it as it is, with its
  number as `mkvmerge -i` gives it:

  ```
  mkvextract film.mka tracks --fullraw 0:film.opy
  ```

  That gives the `CodecPrivate` and the content of every Block: the `.opy` file,
  byte for byte, if the track is whole. It checks nothing: from a cut or joined
  track, it makes a file that is not valid, or that has lost a gap, without a
  word (`--raw` leaves out the `CodecPrivate`). `opy extract` gives the same
  file, and refuses such a track:

  ```
  opy extract film.mka --out film.opy
  ```
- FFmpeg and mpv say that the codec is unknown and play the other tracks, but for a
  [fork of mpv](mpv/README.md) that plays this one. FFmpeg
  cannot copy the track to another file, and refuses to begin if told to
  copy everything; the other tracks have to be named.

- mkvmerge keeps Blocks of one timestamp, and their order: when it adds the track to
  a film, delays it, cuts it, also at the time that they share, and joins it.

## 6. Points that needed a change of the format

All three are settled by the revision of 2026-12-23 of BITSTREAM.md.

- **M-1 A unit did not say which stream it belongs to.** After a faulty join
  (section 3), the units of the second part had right checks. In a trial, up to
  one second of wrong samples came out before an error. Now the checks of a UNIT
  depend on H. Section 3 says what this tells a reader, and what it does not: two
  streams that differ in `total`, `largest_unit` or PROGRAMME only still look like
  one.
- **M-2 N had to be known before the first unit is written.** Now it may be 0, "not
  stated".
- **M-3 Only the last unit could be short.** Now every unit states where it begins and
  how many samples it has, 1 to U.

## Licence

Apache-2.0, see [LICENSE](LICENSE).
