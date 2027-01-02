# Omniphony bridge

Makes `orender` play the format of [BITSTREAM.md](../BITSTREAM.md), version 1.
A plugin of its own, loaded by Omniphony through `bridge_api` 0.6; it decodes
with the reference [decoder](../decoder/).

> **Patents.** No guarantee is given that the format is free of patent claims:
> read the [notice of the decoder](../decoder/README.md#patent-notice) before
> using, distributing or selling this software. `--no-default-features` leaves
> out the code of prediction between elements.

```
cargo build --release
orender check-bridges --bridge-path "$PWD/target/release/libopy_bridge.so"
```

`bridge_api` is a git dependency on a fixed revision of the public Omniphony
repository. It is GPL-3.0-or-later, so this bridge is too; the Apache-2.0
licence of the decoder allows it. A host loads a bridge only if both have the
same minor version of `bridge_api`: when Omniphony moves on, change `rev` in
[Cargo.toml](Cargo.toml).

The end of a file is also tested in the real hosts: in `orender`, and in `liborender`
with its decode thread and without. These tests need both, from that revision on, and
the release build above:

```
ORENDER=/path/to/orender LIBORENDER=/path/to/liborender.so \
    cargo test --test host -- --ignored
```

## What it accepts

- **Raw transport:** the bytes of a file cut anywhere, or the packets of a
  container: HEAD and PROGRAMME first, with or without the four bytes `OPY1`,
  then units, from any one of them. After a reset, a host may give the header
  again or not. The codec is called `opy`. `OPY` and another digit start a stream
  too, which is refused: what is said below of where `OPY1` stands holds for them.
- **IEC 61937:** the bursts of [IEC61937.md](../IEC61937.md), type 0x1E; see
  below. Those of another type are refused.
- **A level** (section 10): a stream that claims none is refused, since nothing says
  that all of it can be played. The option `without_level` set to `try` plays it
  nevertheless, and the log says that it may stop on the way. Omniphony has no way to
  set that option, so the environment variable `OPY_WITHOUT_LEVEL=try` does the same.
- A block of an unknown even type is passed over, its check verified, whatever its size.
  In a stream that plays, no other block but a HEAD may be larger than 64 MiB: such a
  length is taken for damage.
- A HEAD may have up to 64 KiB, with fields that this version does not know. The stream of
  a longer one is refused, and what it holds is data, as in a block of an unknown type.
  One of more than 65,530 bytes without `OPY1` before it plays only if the host is told the
  codec: to recognise it, all of it is needed, and the host stops trying after 65,536 bytes.
  If one of more than 64 KiB starts with the first fields of a unit of the last stream, it is
  a HEAD only if its version is a digit. So a damaged unit whose type has become 1, with a
  number from 0 to 9, may hide what follows up to the length that it states.
- A right check decides before anything else: under it, what the format forbids
  stops the stream, whatever it looks like, and a unit larger than its level
  allows is an error of its own. So are a MOTION, a SOURCE or a GAINS in a stream without a
  PROGRAMME, and a hole where more units are missing than the level has room for.
- The length that the header states bounds the units of a file. After a header without
  `OPY1`, as in a container, it says nothing.
- What a block holds is data, even a copy of a whole stream: nothing in it is
  played before the block is known to be damaged. A UNIT whose length is wrong
  shows it by the blocks inside. Its length is then believed or not by what comes at its
  end, so this end is awaited, unless it is beyond `largest_unit`. If the header does
  not state it, the bound is 4 bytes for each sample of a unit, and 1 MiB; once units
  have come, it is at most four times the largest of them, or 64 KiB. The other
  blocks are opaque, so a wrong length hides what follows until as many bytes have
  come. The log warns if a stream seems to start in there.
- A block larger than 64 MiB is not awaited: its length is taken for damage as soon as a
  right unit of this stream is found in there and leads, over right blocks only, to
  another one, to `OPY1` or to the end of the input; or as soon as the input ends inside the
  block, whatever comes after that unit, as in the decoder. The stream then goes on from the
  first right unit in the block, or from the PROGRAMME before it if that was still to come, at
  most 64 MiB back. If another header comes before, all is data up to the length that the
  block states; without `OPY1`, that header is only known if it has at most 64 KiB. If the
  whole block has come and its check is wrong, right units in there that lead to nothing stay
  lost, unless they follow the PROGRAMME that was still to come.
- The blocks of a stream that is refused are data too, of any type and any size: nothing
  in them is played, nor after a reset to the start of one. A unit there is known by its
  first fields alone, whatever its size, its number and what it holds. What damage, or a
  reset, may still let through:
  - A damaged block ends where it says if a unit, a right block of at most 1 MiB or the
    signature of a file starts there and no unit of the stream starts before. If not, the
    next unit of the stream is looked for. A signature is `OPY` and any digit here, even that
    of a version that is refused. A stream that starts before the place so found, in the
    damaged block or in what follows it, may play. So may one in any block after a signature
    and a damaged header that the damaged block holds: they begin another file, whose units
    nothing tells. So may one in a block whose end has not come when the input ends. And
    bytes of the damaged block may be like the first fields of a unit, whose check is right
    by chance once in 65,536: a stream that starts in a block after it may then play.
  - If a length over 64 MiB is wrong, what follows is lost up to that length, or to a
    reset. If it leads inside another block, a stream that starts in there may play.
  - After a reset to a block of more than 64 MiB, which is no HEAD and no unit, nothing
    tells it from sound: a stream that it holds may play. So may one that follows two good
    units in a row of the refused stream inside a smaller block, as said below of resets.
    After a reset inside a block, bytes may look like another one, whose check is right by
    chance once in 65,536: a stream that starts in a block after it may play.
  - Where no block has to start, after damage, a refused header without `OPY1` is only
    known if it has at most 4 KiB, and once the block after it has shown that it is right,
    with at most 64 MiB, or that it starts with the right first fields of a unit. Until
    then, the header of the last stream stays, after a reset too. So it does while damage
    that looks like a header of at most 4 KiB hides a new one, even with `OPY1`.
- A damaged block that starts with the right first fields of a unit is taken for a unit,
  whatever its type. Their check has two bytes: one block of another type in 65,536 at most
  has them by chance. If such a one stands damaged before PROGRAMME, the stream stays
  silent, with an error, up to the next header.
- So what is played does not depend on where the packets are cut, with three exceptions.
  One comes after a reset, below. In strict mode, a host drops the frames of a packet that
  comes with an error, so the next ones begin a segment. And a damaged block that fills a
  packet exactly is passed whole at once, as those of a container. That is not so once a
  right block has gone from one packet to the next since the reset, or while something
  before the packet is awaited: then only what follows tells where the damaged one ends.
- A reset may lead anywhere, even inside a unit, or back to the PROGRAMME of the stream,
  which has to be the same, and to come once. The first bytes are read as a block like any
  other, with one exception, so as not to wait for the end of what only looks like one: if
  two good units in a row are inside before that end has come, the stream goes on from the
  first one. A true block that holds such copies is told from this only if it comes in one
  packet. What looks like a HEAD only gives way to units of the last stream, and so does any
  block if that stream is refused. With less than 13 bytes, or a version above 9, a HEAD is
  none.
- One packet begins one programme only, after the end of another one if need be: the
  interface says what the channels are once for a packet, and hosts apply it from the
  first frame of a segment on. One more waits for the next packet, unless its poses
  and tags are the same; the log says so.
- A file that ends before the length that its header states is said to at the empty
  packet: in the log, and by an error in strict mode. So is one without any unit, at
  the second empty packet, for the reason below.
- One packet gives 2^25 samples over all channels, and one unit more, at most;
  the rest comes with the next packets. The memory of a unit counts too, for each new
  description after the first one: a few bytes ask for it. Only long silences are that small: 64 KiB of
  ordinary sound hold a fraction of a second. More than 64 MiB waiting is an error.
- **An empty packet says that the stream ends there.** It gives what still waits, and
  what follows a block that will never be complete. A host gives empty packets until
  one of them has no frames. `orender` does, from the revision in
  [Cargo.toml](Cargo.toml) on: a file is rendered to its end. A host that plays through
  `liborender` must push them itself, with `orender_process`, and drain after each one;
  `ABI.md` of Omniphony has the sequence. Without them, what waits at the end is lost:
  long silences, a second programme that starts in the last packet, what a wrong length
  hides, a damaged last unit. The log says when something waits.
- **A unit in slices:** a host that gives an empty packet right after a header that
  the bridge can play, before any unit and without a reset in between, says two
  things, until a reset or another header. It will ask for the rest of each unit, with
  empty packets: a unit then gives 40 ms, and so does each empty packet, until one has
  no frames. What the host changes live is so heard after a slice and not after a unit.
  And it puts each unit at its time, as a container says it: missing units are not
  replaced by silence, which it would hear twice, and the next frame starts a new
  segment. Nothing else changes in the frames.
  - Its packets are whole blocks, with one unit at most, as those of a container.
    After a piece of a unit, the last empty packet says as ever that nothing follows,
    and the unit is damaged. It does not say that the file ends: a missing end is
    not told of.
  - Bytes that are left at the end of a packet are damage, never the start of a new
    header.
  - The end of a file without any unit looks the same. So the log only says then that
    no unit has come, and a second empty packet in a row shows that none will. A host
    that stops at the first one, since it gives no frames, only has the log.
  - If it gives the next unit too early, the rest comes first, and the unit with the
    next packet.
  - Frames that come with an error are not cut.
  - A reset drops the rest and the choice: such a host gives the header again, and the
    empty packet after it. So do bursts of IEC 61937.
- After `OPY1` or a good HEAD, the header of the last stream no longer serves. A damaged
  HEAD without `OPY1` may be another block, whose type is wrong. The last header then
  stays until something tells. A right unit that goes on from the last one shows that
  the stream is the same: the checks of units depend on their header. A unit with
  number 0, or one that goes back, or a PROGRAMME, shows that it is another one, unless
  the PROGRAMME of the last stream was still to come: nothing plays until a good header.
  Until then, each packet that gives no frames gives an error; one that has the end of
  the last stream gives it without one. A reset
  before anything has told leaves no header, and so does one before the end of a new
  one. Two cases are not told apart from a damaged block of the same stream, and
  the new one plays with the description of the last: the type of its HEAD is
  damaged, or both its HEAD and its PROGRAMME are, and a good unit is found whose number
  goes on from the last one. Such streams have the same HEAD but for `total` and `largest_unit`, and
  no `OPY1` between them.
- Without a header, nothing tells the units of a stream, and one that they hold may play.
  But a stream that is refused stays so after a damaged HEAD without `OPY1`, even if a reset
  comes next.
- The length that the header of a file states holds only if the header comes right
  after `OPY1`.
- Where no block has to start, after a reset or damage, ordinary sound may look like the
  first bytes of a HEAD. Without `OPY1`, a damaged or cut one then only counts if it is
  like the last header, but for a few bytes, from the fourth one of its payload on;
  `total` and `largest_unit` may differ. If it is unlike it, the last header stays, and
  plays none of the new units: their checks differ.
- A stream that cannot be played (another version, too large, beyond the level
  it claims, ambisonic components) gives an error that says why, at every packet.
  So does a defect under right checks, until a seek or a new header. If only a unit
  or a later block shows it, the error comes with that very packet, and a host drops
  what the packet gave before. What follows it waits for the next one.
- The key `presentation` chooses a presentation by its number, from 0, or by its
  language: `fr` takes the first one in `fr`, else in `fr-CA` or another `fr-…`;
  `fr-CA` falls back on `fr`. If there is none, and by default, the first one is
  played, or every element if the stream has no presentation. `orender
  --presentation` only hands over numbers up to 255: it silently takes a language
  for `best`, so a language needs a change there, or another host.

## Bursts of IEC 61937

The host hands over the payload of each burst, and counts time from burst to
burst. So does the bridge, by section 8 of [IEC61937.md](../IEC61937.md):

- Nothing comes out before the description of the stream is there. From the next
  burst on, each payload gives the samples whose instants lie in its slot, or
  silence.
- A unit is decoded in the packet that completes it, then waits for its date. A
  payload may be damaged, or a burst missing: the units that it had a part of
  are silent, and nothing moves. No part of a damaged unit is played here.
- A defect under a right check is no damage: it stops the stream (section 11 of
  [BITSTREAM.md](../BITSTREAM.md)), here until the next epoch. What came before it
  still plays.
- A burst that never came gives nothing, since the host fills its time. What was
  due then is passed over, and the objects are told again after it. If it was the
  last burst before a new epoch, nothing says so: what is left to play then comes
  that much too late.
- After a new epoch, what is left of the one before is played on its dates, under
  its own description, unless the epoch asks to drop it, or the rate of the
  carrier changes. Files may so follow each other without a gap, in the middle of
  a packet. The new one starts a segment.
- Bursts that come again, the last one or several, cost their slots, which are silent:
  nothing is lost or heard twice, and all that follows is that much later.
- `fixed_channel_poses`, `channel_tags` and `has_objects` describe the last
  frames given, not the last units received. A host asks once for a packet: if two
  files start in one slot, the first of them, shorter than the slot, is heard with
  the poses of the second.
- An empty packet gives nothing: the sender goes on until the last sample has been
  played.
- A host that goes from bytes to bursts, or back, without a reset begins another stream:
  a new segment, and nothing of what was held or in doubt, nor of a unit in slices. An
  empty packet of the other kind changes nothing, and never asks for slices.
- More than 2^26 samples waiting, over all channels, are refused.
- A stream that cannot be played, or has stopped, gives its error at every packet as
  long as nothing has played. After that, its slots are silent, and only the log says why,
  since a host drops the frames that come with an error. In strict mode the error
  comes with them.

Omniphony does not know the type 0x1E yet: section 8 says what it needs.

## Damage

The bridge is a player that goes on after damage, by the rules of section 11 of
[BITSTREAM.md](../BITSTREAM.md). A test compares its samples and its silences
with those of the reference decoder on damaged files.

- **Time does not move.** What is lost is silent for as long as it lasted: the
  start of the next unit tells how long. The host hears of no reset.
- **Only what is lost is silent.** The elements left of a damaged unit play, except
  in bursts of IEC 61937 (above). A block that came from another unit is wrong
  there, and does not. If no block of the unit shows the damage, all of it is lost.
  If only its motion is lost, that of the unit before goes on; if that one was lost
  too, everything is silent until the next good unit. If that is
  how a file with `OPY1` starts, or what follows a reset, the objects take the default
  values of the format, not their last places.
- **It is said:** the log tells which samples and which elements. In strict mode
  it is an error too; a host drops the sound that comes with an error.

Some things differ from reading a whole file:

- For the bridge, a damaged unit larger than the bound above has a wrong length. A
  damaged unit is lost whole if the next good one is far: 2 MiB and 8 bytes for each
  sample of a unit.
- A hole of more than 60 seconds is not filled, nor can a unit that starts before
  the end of the last one follow it. Both are taken for a seek that the host did
  not tell of: the next frame starts a new segment.
- If nothing is left of the first unit after a header or a seek, the bridge does
  not know that there was one: playing starts with the next. If the file before has
  the same description and ends where that unit would start, nothing tells the two
  apart: no new segment begins. If the second one starts with `OPY1`, no motion goes on
  from one to the other.
- What is lost at the very end is not replaced by silence. A damaged last unit is
  told at once, but only what follows it, or an empty packet, shows that it ends
  where it says; until then it waits, unless it is a whole packet.

## How it is told to the host

- A fixed channel keeps its label and its pose; an object is an object, with
  the index of the element for number. Without a PROGRAMME, nothing is known of
  the elements, and their labels are unknown.
- The fixed channels come first, then the objects, each in the order of the
  elements: hosts look for the channels before the first object only.
- The frames last 10 ms, or less. One starts on the very sample where a gain is set,
  and before the events of an object are more than the host can hold. Each one tells
  every channel again, so the frames of a unit times its channels are 2^19 at most.
  Beyond that, a gain set less than 32 samples after another one waits for that long,
  the host may start an event up to 10 ms too early, and a repeated target is not told.
- The state written in a unit holds. Where units of two files are joined, an object
  that is not where the host was told, or not on its way to the same place, is told
  again on the first sample.
- A position event keeps its sample and its ramp. A repeated target starts the
  ramp again, as the format says. An element without metadata has the default
  values of the format: 0 dB, and the position 0, 0, 0, or straight ahead at the
  distance 1 on a polar grid.
- Hosts want one coordinate system for all their bridges, so polar positions
  are converted, and a polar ramp, which is an arc, becomes straight pieces of
  256 samples.
- Groups with a role become channel tags, and the dialogue-gated loudness of
  the presentation the dialogue level. Without that measurement, it is the level stated by
  the source (kind 5).
- If the host asks for less dynamic range (`standard/line` or `heavy/RF`), it is told the light
  or the strong gains of the presentation (section 9a), and applies them. Without strong ones,
  the light ones serve for both. Frames are cut where a gain starts, and last 256 samples at
  most during a ramp. A host whose gain is another one, or unknown, gets the right one with a
  frame of one sample.

## What `bridge_api` 0.6 cannot say

| In the format | In the interface | What the bridge does |
|---|---|---|
| gains in fractions of a dB, ramps in dB and fades | whole dB, from the start of a frame, no ramp | rounds; steps of 10 ms during a ramp |
| gains of a programme without objects | metadata makes the host take it for objects | none is applied; a warning |
| separate ramps of position and size | one for both | the position is exact, the size arrives with it |
| ramps along an arc | straight lines | pieces of 256 samples |
| a repeated target starts the ramp again | ignored by the host | tells another target first, on the same sample, which the host never plays: another place if the object moves, else another size |
| any number of events | 8 waiting in the host for each object | cuts the frames so that there are never more; gives up to 2^18 for a unit, all objects and pieces of arcs together: a stream with more is refused |
| importance, snap, zones, screen, depth, decorrelation, divergence, content, no_trim | nothing | left out |
| range of gain of a group | nothing | left out |
| a pose for each element, with any elevation | one for each label, up to the vertical | the same direction, turned round if it is past the vertical; none for unknown labels |
| ambisonic components | nothing | the stream is refused |
| curves (section 8) | straight lines | the base ramps of MOTION are played |

A curve would be played like an arc: its values at regular samples (the decoder
gives them, `Motion::track_with_curves`), as straight pieces. Unlike an arc it
may also carry a gain, for which the first line of the table holds.

## Cost

A unit is decoded whole, when its last byte arrives, even for a host that takes its
frames in slices. So a unit is a burst of work, and its first sample waits for the
whole unit to be read. With IEC 61937, the sound of the slot at hand waits for that
work: the host needs as much in reserve. On one core of a desktop computer of 2024,
with units of one second:

| Elements | Adaptive filters | Time for a unit |
|---|---|---|
| 12 | none | 30 to 50 ms |
| 120 | none | 360 to 410 ms |
| 120 | three | 1.3 to 1.4 s: too slow to be played |

The time is that of the decoder; the rest is not measurable. The buffers are
allocated once, for the largest unit. What is given to the host is allocated for
each frame, because the host frees it. A unit may hold 2^24 samples over all its
elements at most; a stream with larger ones is refused.

`cargo run --release --example measure -- FILE...` gives these figures for a
file. With `--hash FOLDER` before the files, it adds the hash of the samples, to
be compared with `opy hash`; they wait in FOLDER meanwhile, four bytes each.
