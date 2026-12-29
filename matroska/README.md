# Matroska track

Writes and reads the track that [MATROSKA.md](../MATROSKA.md) describes. The
text is the authority.

Rust library, `std` only, no dependency, no `unsafe`. It knows the container
and not the stream, which it carries as bytes: the encoder writes `.mka` files with
it, and the program `opy` reads `.mka` and `.mkv` files. The decoder library
does not use it, and so stays `no_std` and without dependency.

- **Writer**: one track, nothing else. Clusters of a second or 5 MB, or of one
  unit if it is longer, with one cue each. Units may have any length, less than a
  tick included. One above the size that the level allows (3 to 49 MB, or 16 MiB
  without a level) is refused with the error `UnitTooLarge`. The `CodecPrivate` may
  be replaced at the end by one of the same length. A film gets the track from
  `mkvmerge`: this is not a general muxer.
- **Reader**: the first track of the format in any Matroska file, one Block at a
  time. It takes sizes that are not stated, as in a live recording, and files
  without Cues. Lacing and `ContentEncodings` are refused. A Block of a track that the
  file does not declare is an error, after which the reader can go on.
- Every defect of a file is a typed error, never a panic. A size is compared
  with the element around it, the file and a limit (16 MiB for `CodecPrivate`, the
  size that the level allows for a Block) before memory is reserved for it.

## Tests

`cargo test` here for the container alone. The tests of the
[decoder](../decoder/) take whole streams through it, and through `mkvmerge`,
FFmpeg and mpv if they are installed; with `OPY_TEST_TOOLS` set, the absence of
the first two is a failure.

## Licence

Apache-2.0, see [LICENSE](LICENSE).
