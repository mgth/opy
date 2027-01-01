# Playing a track in mpv

The branch [`orender`](https://github.com/mgth/mpv/tree/orender) of
[mgth/mpv](https://github.com/mgth/mpv) plays a track of this format out of `.mka` and
`.mkv`, rendered by Omniphony. No released version of mpv does, nor does the branch
`release/0.42` of that fork.

## What it takes

| | From | |
|---|---|---|
| mpv | [mgth/mpv](https://github.com/mgth/mpv), branch `orender` | to be built, commit `85a057bd66` or later |
| the engine, `liborender` | [Omniphony](https://github.com/mgth/Omniphony) | v0.8.0 or later |
| the bridge | [bridge/](../bridge/) of this repository | to be built, for the same minor version of `bridge_api` as the engine: 0.6 |

With everything built by hand:

```
git clone -b orender https://github.com/mgth/mpv
(cd mpv && meson setup build && meson compile -C build)

git clone https://github.com/mgth/Omniphony
(cd Omniphony/omniphony-renderer && cargo build --release -p orender_ffi)

git clone https://github.com/mgth/opy
(cd opy/bridge && cargo build --release)
```

What each build needs is said in the
[README of mpv](https://github.com/mgth/mpv/blob/orender/README.md#compilation) and in the
[quick start of Omniphony](https://github.com/mgth/Omniphony/blob/main/omniphony-renderer/QUICKSTART.md#2-build).
Then, on Linux:

```
mpv/build/mpv --ad=orender \
    --ad-orender-library="$PWD/Omniphony/omniphony-renderer/target/release/liborender.so" \
    --ad-orender-bridge-path="$PWD/opy/bridge/target/release/libopy_bridge.so" \
    film.mkv
```

If the film has other audio tracks, mpv may well play one of those: this one is often not
the default track. At its start, mpv lists them, with a full circle before those that play:

```
● Audio  --aid=1  --alang=en  (flac 1ch 44100 Hz) [default]
○ Audio  --aid=2  --alang=fr  (flac 1ch 44100 Hz)
○ Audio  --aid=3  --alang=en  'p0' (opy 48000 Hz)
○ Audio  --aid=4  --alang=fr  'p1' (opy 48000 Hz)
```

Here `--aid=3` plays this format. `--alang=fr` would take track 2, the first one in
French. The key `#` goes from one to the next during playback.

The loudspeakers come from the configuration of Omniphony, 7.1.4 if there is none. Its
[page on mpv](https://github.com/mgth/Omniphony/blob/main/docs/mpv-omniphony.md) says where
the engine and the bridges are looked for without these options. The bridge has to be given
by its path, or stand in the folder that holds the other ones.

## Languages

Each presentation of a track that has 2 to 255 of them is an audio track of its own in mpv,
in their order, with its name and its language, as [MATROSKA.md](../MATROSKA.md) says in
1.4. So the menu, the key `#` and `--aid` choose a language, and so does `--alang` if no
other track has it. That choice prevails over `render.presentation` in the configuration of
Omniphony. If that asks for another number than 0, the bridge warns that there is no such
presentation, and the right one plays.

A track with one presentation, none or more than 255 is a single audio track, and so is one
whose header mpv cannot read. There, mpv chooses nothing: `render.presentation` does. By
default, the first presentation plays, or every element if there is none.

## Limits

Where it does less than [MATROSKA.md](../MATROSKA.md) asks of a reader:

- A track of another version, such as `A_OPY0`, is one of an unknown codec: nothing says
  that its version is the reason (1.1).
- A damaged `CodecPrivate` is not refused with a clear message: the track plays anyway, or is
  silent with an error of the engine. Nor is a Block refused that holds anything but one
  UNIT and the skippable blocks after it (2.1).
- The time of the first unit is the one of its Block, exact to the tick, not to the sample
  (2.4, step 1).
- If the index does not mention a `CodecState`, what was read past it before it was found
  still plays from the cache (section 3).
- A Block whose track number is that of no `TrackEntry` is passed over without a word
  (section 4).

The [description of the change](https://github.com/mgth/mpv/pull/52) lists the others, such
as those of playback backwards and of timelines (EDL, ordered chapters), and what was
checked. All of that was on Linux, into files, with Omniphony `main` of 2026-12-30. With v0.8.0,
only short files were tried: start to end, a seek, a gap, a damaged last unit. Not tried
at all: listening, a real audio device, Windows, macOS, a file as long as a film, and one
read over a network.
