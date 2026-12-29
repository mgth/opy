# Carrier

Sender and receiver of the private IEC 61937 encapsulation of
[IEC61937.md](../IEC61937.md), version 0, for streams of version 1. The text is the authority. Rust, no
`unsafe`; the only dependency is the [reference decoder](../decoder/), which reads
the headers. No sound is decoded here, and no sound device is ever opened.

**A carrier is not sound.** Played on loudspeakers, it is noise near full scale.
That is why the program writes raw words, without a header that a player would
recognise.

```
cargo build --release
opy-carrier plan FILE.opy                       # the least delay on the usual carriers
opy-carrier wrap FILE.opy -o OUT --channels 16  # the carrier: 16-bit little-endian words
opy-carrier unwrap CARRIER -o OUT               # the file again, bit for bit
```

`Sender` gives the carrier slot by slot, holding one unit of the file in memory.
It refuses a file before it sends anything, with the reason: a carrier too narrow
(and how many channels would do), or a file past its limits. Those are 16 MiB for
a unit with all that is sent since the one before, however wide the carrier,
because a receiver need not hold more (section 4); 4 194 304 units, for its
index; and 2^32 bursts.
`Deframer` finds the bursts in the bytes of a carrier; a program that already has
an IEC 61937 parser gives its payloads straight to `Receiver`, which returns the
blocks of the file, each unit with the date at which it is due, and says what is
lost, or goes against the text. A receiver reserves nothing for a size that is
only stated. `unwrap` writes a file only if all of it is there.

`cargo build --release --no-default-features` refuses streams that use
prediction between elements, as the decoder does (INT-2d).

The tests cover the bytes of a burst against the text, the round trip, the dates,
the largest unit of each carrier, joining late, a seek, a cut at any byte, each
burst lost and each byte damaged, hostile data, the limits and the refusals. They
run on synthetic files, in memory; nothing here has been tried on a real link.

Apache-2.0, see [LICENSE](LICENSE).
