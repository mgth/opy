# Tables of the format

`v1.txt` holds the tables that a decoder of version 1 needs, one per line, name first.
[BITSTREAM.md](../BITSTREAM.md) says how they are read (section 5.7). The decoder and the
encoder compile them in.

They are numbers only: how often each value occurs, counted over real sound by
[learn_tables](../encoder/examples/learn_tables.rs). They hold no piece of the sounds that
they were learned from.

## Licence

Apache-2.0, see [LICENSE](../LICENSE).
