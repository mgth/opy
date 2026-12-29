# Changes to mpv

Ten commits that make mpv play a track of this format out of `.mka` and `.mkv`,
rendered by Omniphony. They are in no branch of the fork yet, so they are kept here as
patches. This is a copy: nothing builds or tests it here.

| Patch | What it does |
|---|---|
| 0001 | Recognises the track, hands it to the engine, keeps the dates, seeks |
| 0002 | In an overlap, the new unit prevails, as [MATROSKA.md](../MATROSKA.md) says |
| 0003 | Renders a long unit piece by piece, so that a live setting is heard sooner |
| 0004 | A comment |
| 0005 | Tells the engine where the track ends |
| 0006 | Ticks longer than 20 ms make no gaps |
| 0007 | Reads the presentations of a header, with a test |
| 0008 | One audio track for each presentation |
| 0009 | In a timeline (EDL, ordered chapters), finds the same language in each file |
| 0010 | In an EDL, languages do not count as tracks to choose the file that gives the track list |

They apply to commit `1b7665e32c` of [mgth/mpv](https://github.com/mgth/mpv), branch
`orender`:

```
git switch -c opy-track 1b7665e32c
git am /path/to/opy/mpv/*.patch
```

On the branch `release/0.42` of the same fork (not the one of mpv itself, which has
no `ad_orender.c`), the first one conflicts, in `audio/decode/ad_orender.c` and
`demux/demux_mkv.c`.

## Languages

A track with several presentations appears as several audio tracks, in their order,
each with its name and its language, as [MATROSKA.md](../MATROSKA.md) says in 1.4. So the
menu, the key `#`, `--alang=fr` and `--aid=2` choose a language. The properties `src-id` and
`ff-index` are those of the Matroska track, the same for all of them. A stream with one
presentation, with none or with more than 255 is a single track. So is one whose header
mpv cannot read: it verifies the blocks, their checks and the presentations. The bridge
verifies the rest, such as the values in HEAD and the grids, so a stream that breaks the
format there may show several tracks, none of which plays.

The engine takes a presentation from its configuration only (`render.presentation`), when
it starts. mpv therefore gives the bridge a header of its own: the `CodecPrivate` with a
PROGRAMME that lists the chosen presentation alone, and a new `check` for that block. No
other check covers PROGRAMME ([BITSTREAM.md](../BITSTREAM.md), section 2). What comes out
is the same, bit for bit, as from a file that holds that presentation alone.

So the track chosen in mpv prevails over `render.presentation`. If that asks for
another number than 0, the bridge warns that there is no such presentation, and plays the
right one. The setting no longer chooses the language in mpv either: `--alang` does.

With a key `presentation` in `orender_set_option`, taken before the first packet and with
the values that the [bridge](../bridge/README.md) accepts, mpv could state the number of the
track and leave the header as it is.

## Limits

Where they do less than [MATROSKA.md](../MATROSKA.md) asks of a reader:

- A track of another version, such as `A_OPY0`, is one of an unknown codec: nothing says that
  its version is the reason (1.1).
- The time of the first unit is the one of its Block, exact to the tick, not to the
  sample (2.4, step 1).
- `CueCodecState` is not looked for before a seek (section 3). A `CodecState` stops the
  track only once its Block is read; after a seek past it, the units that follow are
  still handed to the engine.
- A track in which `TrackNumber`, `CodecID`, `CodecPrivate` or `TrackTimestampScale` is
  repeated is not refused (section 4).
- A Block whose track number is that of no `TrackEntry` is passed over without a word
  (section 4). If it was the last unit of the track, in a stream that does not state its
  length, nothing tells that it is lost.

In a timeline, a file that lacks the language chosen is silent while it lasts, as
one that lacks an audio track is. This is so if one of the files has several languages in
one track, and both state theirs. Regions do not count: `fr-CA` stands in for `fr`.

To play, mpv also needs the [bridge](../bridge/) and an Omniphony that has
mgth/Omniphony#1131, for the end of a file.

They do not need mgth/mpv#50, which closes a gap in mpv itself: a play that `--length`
or `--end` bounds could stay stuck at its end. 12 of 383 short plays did on a loaded
machine, none of 600 later on a calmer one, with units of 1 s and of 0.1 s. A track
that plays to its own end does not go through that code.

Each patch is under the licence of the files that it changes.
