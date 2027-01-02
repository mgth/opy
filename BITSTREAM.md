# OPY format — bitstream, version 1

Status: working draft, 2026-12-25. Lossless mode only. Nothing here is frozen:
a later version may not read the files of this one. The number of the version changes
whenever that happens (section 2).

This document says what is written, bit by bit, for the requirements of
[REQUIREMENTS.md](REQUIREMENTS.md). Requirement identifiers are given in
parentheses. "Invalid" means that a decoder MUST stop with an error and MUST
NOT output the unit concerned. This holds for what the decoder reads: one that
only gives samples need not read the content of the blocks of sections 6 to 9,
a simple player need not read that of CURVES, and one that does not compare its
samples need not read that of DIGEST (5.8). One exception is allowed: a
player may go on after damage, under the rules of section 11.

| Part | State |
|---|---|
| Blocks, header, units (sections 2 to 4) | implemented in the [reference decoder](decoder/) and in the [encoder](encoder/); the trial codec writes the UNIT of before 2026-12-23, without `start` and `fields_check`: its files are refused |
| Audio (section 5) | implemented in the encoder, with a decoder that checks what it writes, and in the reference decoder; both agree on the test vectors and on fuzzed streams, and share their tables. A third decoder, written from this text alone, gives the samples of every accepted vector. The two parts and 5.7 are of 2026-12-25 (B-13): the trial codec has the residuals of before |
| Motion and curves (sections 7 and 8) | read by the reference decoder; motion written by the [encoder](encoder/), curves only by test programs: the tests of the decoder and the generator of the test vectors |
| Programme description, source data (sections 6 and 9) | read by the reference decoder; written by the encoder, with measurements for the presentations of fixed channels |
| The dialogue level stated by the source (6.3, kind 5), decided on 2027-01-02 | written by the encoder; given by the reference decoder; handed over by the bridge; a test vector |
| The dynamic range control of the source (6.3 and 9a), decided on 2027-01-02 | written by the encoder from the metadata of the source; read by the reference decoder; handed over by the bridge; `opy-add` refuses a file that has some; test vectors |
| DIGEST (5.8), decided on 2026-12-25 | written by the encoder, compared by the reference decoder, kept by the program that joins versions; test vectors |
| The `level` of a presentation (6.3, section 10), decided on 2026-12-25 | written by the encoder and by the program that joins versions; a decoder can go by it, as the reference decoder does if asked for a presentation; test vectors. The bridge goes by the level of HEAD alone |

## 1. Conventions

- All arithmetic is on integers. `>>` is an arithmetic shift (rounds towards
  minus infinity). `/` between integers truncates towards zero,
  except in `floor(a / b)`, which is one operation: the exact quotient rounded
  towards minus infinity (`floor(-1 / 2)` is -1). This is about computed
  formulas: where the text says what a number is worth (`code / denominator`,
  1/4 dB, 1/65535), the ratio is exact, and no integer is to be derived from it.
  `clamp(v, a, b)` limits v to the range a to b, both included. `bitlen(v)`
  is the number of bits of v without leading zeros; `bitlen(0)` is 0.
- Signed 64-bit integers are sufficient everywhere, except where a wrap is
  stated.
- `u8`, `u16`, `u32`: fixed-size unsigned integers, little-endian.
- `uv`: unsigned integer of variable length. Seven bits per byte, least
  significant group first, bit 7 set on every byte but the last. At most
  nine bytes; longer is invalid. Leading zero groups are allowed: `80 00` is 0.
- `sv`: signed integer v written as the `uv` of `2v` if v >= 0, `-2v - 1`
  otherwise.
- `str`: `uv` byte count, then UTF-8 text; other bytes are invalid.
- `crc16`: polynomial 0x1021, initial value 0xFFFF, most significant bit
  first, no reflection, no final XOR (CRC-16/IBM-3740: "123456789" gives
  0x29B1). `crc16 from s` is the same with initial value s.
- `crc32`: the usual CRC-32 of IEEE 802.3, polynomial 0x04C11DB7, reflected,
  initial value and final XOR 0xFFFFFFFF ("123456789" gives 0xCBF43926). Both
  detect damage, not tampering.
- A field, or a structure of stated length, that does not fit in what holds it
  is invalid.

## 2. File and blocks

A file is the four bytes `OPY1`, then blocks. The last of the four is the version of the
format, as a digit; the first field of HEAD states it again (section 3), and so does the
codec ID of a Matroska track.

**The number goes up at every break**, except for a new level. A change to this text, or to that of the
[Matroska track](MATROSKA.md), MUST raise the number in all these places if a decoder of
before would refuse a new file or play it wrong, or if a valid file of before becomes invalid
or gets another meaning. An addition keeps the number if a decoder of before skips it by the
rules below, and what it plays without it is still right. The number has one digit: what
follows 9 is to be settled before then.

*The exception*: a level above 3, added beside the others (section 10), keeps the number, although a
decoder of before refuses a stream that claims it in HEAD, or for any of its presentations if it reads
PROGRAMME. It refuses it by that `level`, before it plays anything, and reads all other files as it did.
A decoder that only gives samples need not read PROGRAMME: it goes by HEAD alone, so it decodes a
stream where only a presentation claims a level that it does not know. A program that hands over a
stream after changing PROGRAMME, to keep one presentation for example, MUST refuse such a level
itself, in the presentations that it takes out too.

A decoder MUST refuse a stream whose number it does not know, in the signature or in HEAD,
before it decodes any sound, and SHOULD say that the version is the reason.

Version 0 was that of the drafts up to 2026-12-25. They broke several times under that
one number, so it does not say how to read a file. No decoder of version 1 reads them.

A block is:

| Field | Type | Meaning |
|---|---|---|
| type | uv | see the table below |
| length | uv | number of bytes of `payload` |
| payload | bytes | |
| check | u16; u32 for a UNIT | crc16 of every byte of the block before this field; inside a UNIT, `crc16 from fields_check` of these bytes; for a UNIT, crc32 of H followed by them, see below |

**Units belong to their HEAD.** The `check` of a UNIT covers more than the block:
the bytes H, taken from HEAD (section 3), come first in the computation. They are
not written in the block. The first fields of a UNIT have a check of their own,
which depends on H too (section 4). A program that does
not know the format may join two streams and keep the HEAD of the first. If the
second was coded with other settings, its units then have a wrong `check`, and are
refused instead of being decoded with the wrong header. HEAD alone is still
enough to verify any unit and to decode its samples, so a cut between units leaves
each of them readable; MOTION also needs the PROGRAMME (section 6).

- H leaves out `total` and `largest_unit`. So both may be written or changed
  afterwards without touching the units.
- Streams whose H is the same are not told apart. The bytes count, not the
  values: a tool that writes an integer of HEAD in another way (`80 00` for 0)
  changes H. The samples of a unit are then exact all the same, since they depend
  on nothing else in HEAD; but the PROGRAMME that was kept may not be that of the
  unit, and MOTION is read with its grids.
- PROGRAMME is left out on purpose: the loudness is written there once it has
  been measured, and the units need not be touched for that.
- A tool that changes a byte of H MUST write the `fields_check`, the checks of the
  blocks inside and the `check` of every UNIT again. One that changes a byte of a unit
  does it for that unit. The audio is not coded again.
- A wrong `check` does not say whether the unit is damaged or comes from
  another stream.

**Blocks inside a unit belong to it.** Their crc16 starts from the `fields_check` of
the unit (section 4) instead of 0xFFFF; so it depends on H, `index`, `start`, `count`
and `step_phase` too. Bytes lost, or put in another place, may bring whole blocks of one
unit into another. They would be right there, and be taken for its own sound and
motion (section 11). With this start their check is wrong whenever the two units have a
different `fields_check`. It has only 16 bits: two given units, of one stream or of two, have
the same one by chance one time in 65536, and a block of one is then right in the other. The other blocks of the file (HEAD, PROGRAMME, SOURCE before the
first UNIT, those to be skipped between units) start from 0xFFFF. A tool that
writes another `fields_check` writes the check of every block of the unit again, then that of the UNIT.

A UNIT has a crc32 because it is the only check that covers all of it. The
blocks inside keep a crc16, which says where damage is. The two do not use the
same polynomial, so what one cannot see is not for that reason hidden from the other.

**Skipping rule (PL-4).** A decoder skips a block of unknown type if the type
is even, wherever it stands after HEAD. An unknown odd type is invalid. So is a
known type found where it is not allowed, or more often than allowed; a type of
the table that is reserved counts as unknown, wherever it stands. A wrong
`check` makes the block invalid, whatever its type; a decoder that goes to a
later unit need not verify the blocks it passes. Bytes left at the end of a
payload, after the fields known to a decoder, are ignored: later editions
of this text may add fields there, under the same number. Such bytes, and blocks of an
unknown even type, are kept for these editions: an encoder MUST NOT write any that this text
does not define, and a stream that has some is not a valid file of before in the sense above. UNIT, AUDIO and SOURCE
are the exceptions: their blocks or data run to the end of the payload.

| Type | Name | Found in | Section |
|---|---|---|---|
| 1 | HEAD | file, first block | 3 |
| 2 | PROGRAMME | file, at most once, between HEAD and the first UNIT | 6 |
| 3 | UNIT | file | 4 |
| 4 | MOTION | UNIT, at most once | 7 |
| 5 | AUDIO | UNIT | 5 |
| 6 | CURVES | UNIT, at most once, after a MOTION | 8 |
| 10 | SOURCE | file (between HEAD and the first UNIT) or UNIT | 9 |
| 12 | reserved | | was kept for gains; unknown, so skipped |
| 14 | DIGEST | UNIT, at most once, after every AUDIO | 5.8 |
| 16 | GAINS | UNIT, at most once, after every AUDIO | 9a |

A container (TR-1) carries what comes before the first UNIT as codec
configuration, and one UNIT per packet, with the blocks to be skipped that
follow it. [MATROSKA.md](MATROSKA.md) says how for Matroska. The binding for MP4
is not written yet.

On a synchronous link between two machines, the blocks travel in the bursts of a
private encapsulation: [IEC61937.md](IEC61937.md).

## 3. HEAD

| Field | Type | Allowed in version 1 | Meaning |
|---|---|---|---|
| version | u8 | 1 | other values are invalid, see section 2 |
| tools | uv | bits 0 | bit 0: prediction between elements is used (INT-2d). Any other bit set is invalid |
| sample_rate | uv | 8000 to 192000 | Hz |
| bit_depth | uv | 24 | |
| unit_size | uv | 1 to 960000 | samples per unit, called U |
| block_size | uv | 64 to 65536 | samples per prediction block, called B |
| step_size | uv | 160 | samples per step block |
| total | uv | 0 to 2^40 | samples per element in the file, called N; 0: not stated |
| largest_unit | uv | any | size in bytes of the largest UNIT block, all its fields included; 0: not stated |
| elements | uv | 1 to 255 | called M |
| coding_group | uv, M times | 0 to M - 1 | joint-coding group of each element (INT-3) |
| stages | uv | 0 to 4 | number of adaptive filters |
| taps, rate | uv, uv, `stages` times | 1 to 1024; 1 to 65535 | length and adaptation rate of each filter |
| level | uv | 0 to 3 | the level that the stream claims (section 10); 0: none. A HEAD that ends before this field claims none |

A decoder built without prediction between elements MUST read `tools` before
anything else in the stream after `version`, and refuse the stream with its
own error if bit 0 is set. (The `check` of the block comes before both: a
damaged header is reported as damaged.) When bit 0 is clear, `coding_group`
has no effect, but its range still applies.

**`total` = 0.** The length is not known, for example because the stream is written
as it is made. The stream then ends with the file, or with the track that carries
it, after a whole unit, and has at least one. A file that lost its last units cannot be told from a
whole one, so an encoder that knows the length states it.

**`largest_unit`** lets a receiver choose its delay and its memory without reading the
whole stream. A UNIT block larger than a stated `largest_unit` is invalid. The value may
be too high, after a cut for example. An encoder that learns it at the end may
reserve its place with leading zero groups (section 1), then write it and the
`check` of HEAD again.

**H, which the checks of a UNIT depend on (sections 2 and 4)**, is the payload of HEAD
as written, without the bytes of `total` and `largest_unit`: those before them,
then those after them up to the end of the payload, fields unknown to the decoder
included. The type, the length and the `check` of the HEAD block are not part of
it. The `check` of HEAD itself covers its whole block, as that of any block.

Usual values at 48 kHz: U = 24000 (half a second), B = 4800 (100 ms).

## 4. UNIT

A unit holds 1 to U samples of every element. Its samples decode without any other
unit, with HEAD alone: every state below is reset at its start (TR-2). Its MOTION
also needs the PROGRAMME. Its checks depend on HEAD (section 2).

| Field | Type | Meaning |
|---|---|---|
| index | uv | unit number |
| start | uv | position in the stream of the first sample |
| count | uv | samples in this unit, called K: 1 to U |
| step_phase | uv | 0 to 159, called F, see 5.3 |
| fields_check | u16 | `crc16 from crc16(H)` of the four fields above, as written |
| blocks | | AUDIO, exactly once per element; then MOTION, CURVES, SOURCE, GAINS, DIGEST in any number allowed by their sections, SOURCE, GAINS and DIGEST anywhere among them. CURVES needs a MOTION before it |

`start + count` is at most 2^40.

**In a file**, units follow each other with nothing missing: the first has `index` 0
and `start` 0, and each next one has the `index` that follows and starts where the
one before ends. If `total` is not 0, the counts add up to N: a UNIT that goes beyond N
is invalid, and so is a file that ends before. The units before the defect remain
valid. `index` does not give a time: only `start` does. To reach an instant, a
reader goes from block to block by their lengths, or uses the index of its
container. In a container, what is carried may start with any unit, end with
any, or come from several streams (section 12); its binding says what holds there.

**Rule for encoders.** An encoder SHOULD make units of U samples, except the last
one and around a join (section 12). Each unit costs the start of its AUDIO blocks,
and the level bounds how many begin in one second (section 10).

**`fields_check`** tells that these four fields are right when `check` is wrong
(section 11), and that the blocks inside, whose checks start from it, are those of
this unit. A wrong `fields_check` makes the unit invalid, even if `check` is
right.

Example, one element at 48 kHz, U = 48000, B = 4800, no filter, level 0, in
hexadecimal:

| | |
|---|---|
| payload of HEAD, `total` = 48000, `largest_unit` = 0 | `01 00 80f702 18 80f702 c025 a001 80f702 00 01 00 00 00` |
| H | `01 00 80f702 18 80f702 c025 a001 01 00 00 00` |
| crc16(H) | 0x3B92 |
| `index`, `start`, `count`, `step_phase` of the first unit | `00 00 80f702 00` |
| `fields_check` | 0x53BF, written `bf53` |
| the UNIT with one empty AUDIO block, before `check` | `03 0d 000080f70200 bf53 0501006cd1` |
| `check` | 0x07926DA3, written `a36d9207` |

The AUDIO blocks are in decoding order, which may differ from one unit to the
next. An element may only refer to elements of the same coding group that
come before it in the same unit. A decoder that does not need any element of a
coding group skips the AUDIO blocks of that group (INT-4). It may also skip
those that come after the last element it needs in a group and, when bit 0 of
`tools` is clear, every element it does not need. The coded data of a skipped
block is not examined.

**Rule for encoders (INT-4).** When bit 0 of `tools` is set, all elements of a
coding group MUST belong to the same presentations (section 6). Muting a
language then never requires decoding it. When the bit is clear, coding groups
have no effect and the rule does not apply. A decoder does not check it.

## 5. AUDIO

The payload is the element index (`uv`, 0 to M - 1), then coded data up to the
end. The result is K samples x[0] to x[K-1], signed, 24 bits.

Empty coded data decodes to silence. Otherwise it has two parts:

| Part | Content |
|---|---|
| length | `uv`: bytes of the first part; more than there are is invalid |
| first | binary decoder of 5.1: the steps (5.3), then the law of each piece whose step is not -1, in order (5.7), then the coefficients of the blocks (5.4) |
| second | the rest: one value for each sample of those pieces (5.7) |

The values need neither the prediction nor the samples: a decoder can read all of
them first. If every step is -1, the second part is not read.

Every AUDIO block starts afresh: the models, the coefficients, the filters and
the other states of this section are never shared between two elements. "The
start of the unit" below means the start of the AUDIO block.

### 5.1 Binary decoder

It reads the first part. State: `code` and `range`, unsigned 32 bits, wrapping.
Reading past the end of the part gives zero bytes (the encoder drops trailing zero
bytes). So an empty part is legal; it decodes to silence. Bytes left in it when the
last coefficient has been decoded are not an error. `code` can reach or exceed `range`, in damaged data
for instance; the operations below hold as written.

```
start:    range = 0xFFFFFFFF; code = next 4 bytes, first byte most significant

renorm:   while range < 2^24:
              range = range << 8;  code = (code << 8) | next byte

bit(P):   m = (range >> 16) * P            # P/65536: probability of a 1
          if code < m:  range = m;                     b = 1
          else:         code -= m;  range -= m;        b = 0
          renorm;  return b

raw(n):   range = range >> n               # n bits, 1 <= n <= 16
          v = min(code / range, 2^n - 1)
          code -= v * range
          renorm;  return v
```

### 5.2 Adaptive models

A model holds two probabilities `a` and `b` of 16 bits. Its value is
`(a + b) >> 1`. After a bit has been decoded, both are updated, `a` with
r = 4 and `b` with r = 7:

```
if bit: v = v + ((65535 - v) >> r)     else: v = v - (v >> r)
```

Every model starts at a = b = 32768, except where stated.

```
abit(model):  P = clamp(value(model), 48, 65488);  b = bit(P);  update(model, b);  return b

number(E):    # signed integer, E is an array of 26 models
    k = 0;  while k < 24 and abit(E[k]) = 1:  k = k + 1
    if k > 16:      h = raw(k - 16);  r = (h << 16) | raw(16)
    else if k > 0:  r = raw(k)
    else:           r = 0
    v = (2^k + r) - 1
    if v = 0:  return 0
    return -v if abit(E[25]) = 1, else v
```

(E[24] is never used. The clamp in `abit` never acts either: the updates keep every value
between 71 and 65464. It only states the bounds that `bit` relies on.)

### 5.3 Steps

Most sources leave low bits at zero, and how many changes over time. The
samples of a unit are cut at F, F + 160, F + 320 and so on. The first piece is
0 to F - 1 (absent if F = 0), the last one ends at K; if K <= F, there is one
piece, 0 to K - 1. For each piece, in
order, a value `step` from -1 to 23 is read: the number of low bits that are
zero, or -1 for a piece that is all zero.

```
S: 25 rows of 32 models;  Same: 25 models;  prev = 0 at the start of the unit

for each piece:
    if abit(Same[prev]) = 0:
        k = 1;  5 times:  k = 2k + abit(S[prev][k])
        prev = k - 32;   if prev > 24: invalid
    step = prev - 1
```

If every piece has step -1, all samples are zero and the data is not read any
further.

### 5.4 Prediction coefficients

The samples are also cut in prediction blocks of B samples, starting at 0; the
last one may be shorter. For a prediction block from a to z - 1, coefficients
are read if at least one of its samples lies in a piece whose step is not -1.
Otherwise the block keeps the coefficients of the previous block. They come
block after block at the end of the first part, after the laws (5.7).

Coefficients are: `own`, a list of p integers, and `cross`, a set of
(reference, weight) pairs. Both are empty at the start of the unit. All are
in units of 1/1024.

```
Keep: 1 model;  C: 4 arrays of 26 models;  W: array of 26 models;  Ref: 2 models

if abit(Keep) = 1:  same coefficients as the previous block
else:
    p = [0, 4, 8, 12, 16, 20, 24, 32][raw(3)]
    before = the references in `cross`;  empty `own` and `cross`
    for i = 0 to p - 1:
        own[i] = number(C[c]),  c = 0 if i < 2;  1 if i < 6;  2 if i < 14;  else 3
    if tools bit 0 is set:
        for each possible reference j, in decoding order:
            was = 1 if j is in `before`, else 0
            if abit(Ref[was]) = 1:  add (j, number(W)) to `cross`
```

The possible references are the elements of the same coding group that come
before this one in the unit. A reference of weight 0 is still in `cross`.

### 5.5 Prediction

For the current block, let the mix at instant t be

```
mix(t) = clamp((512 + sum over cross of weight * x_ref[t]) >> 10, -2^25, 2^25)
d(t)   = x[t] - mix(t)     for t >= 0;      d(t) = 0 for t < 0
```

`d` uses the weights of the current block for past samples too, including
those of earlier blocks. For a sample in a piece of step -1, x[t] = 0. For
the others:

```
q1  = clamp(((512 + sum for i = 0..p-1 of own[i] * d(t-1-i)) >> 10) + mix(t), -2^25, 2^25)
for each stage s, in order:  f[s] = output of the filter (5.6)
P   = clamp(q1 + sum of f[s], -2^23, 2^23 - 1)
x[t] = sample(v[t], P, step)                                   (5.7)
r = x[t] - q1
for each stage s, in order:  e = r - f[s];  filter s learns (r, e);  r = e
```

For a sample in a piece of step -1, every filter learns (0, 0), and nothing is
read.

### 5.6 Adaptive filters

A filter of n taps with rate mu holds n weights w (signed 32 bits), its last n
inputs h, and an energy E (64 bits). All start at zero at the start of the
unit and carry over from block to block. w[k] goes with h[k], where h[0] is
the oldest input and h[n-1] the newest.

```
output:   s = sum of w[k] * h[k]          (64 bits, wrapping)
          clamp((s + 2^23) >> 24, -2^25, 2^25)       (the addition wraps too)

learn (v, e):
    v  = clamp(v, -2^25, 2^25)
    T  = E + v*v + 65536;   nb = bitlen(T);   m = T >> (nb - 16)
    g  = (e * mu * 65536) / m              (truncates towards zero)
    sh = nb - 8
    o  = max(0, bitlen(max(|g|, 1)) - 30);   g = g >> o;   sh = sh - o
    if g != 0 and sh > 0:
        for each k:  w[k] = w[k] + ((g * h[k] + 2^(sh-1)) >> sh)     (32 bits, wrapping)
    E  = E + v*v - h[0]*h[0]
    drop h[0], shift, h[n-1] = v
```

### 5.7 Residual

Each sample of a piece whose step is not -1 has a value v: its distance from the
prediction, in steps, positive on the side to which the prediction leans once it
is rounded to a step.

```
sample(v, P, s):   # s = step, 0 to 23
    half = 2^(s-1) if s > 0, else 0
    pq = (P + half) >> s
    if P < (pq << s):  v = -v
    x = (pq + v) << s
    if x < -2^23 or x > 2^23 - 1:  invalid
    return x
```

**Laws.** Each such piece has a scale, 0 to 99 (four for each doubling of the
values), and a shape, 0 to 2. They are in the first part, after the steps. Models:
`E` (26) and `H[3][2]`. Both probabilities of `E[i]` start at value i of the table
`scale`, those of `H[h][i]` at value 2h + i of the table `shape` (tables, below; not the
scale and shape of a piece). Before the first piece, scale = 30 and shape = 0.

```
law():
    scale = scale + number(E);          if scale < 0 or scale > 99:  invalid
    h = shape;  shape = 0
    while shape < 2 and abit(H[h][shape]) = 1:  shape = shape + 1
```

**Tables.** `residual` (84 tables of 64 frequencies, table after table), `scale` (26 values) and
`shape` (6 values) are in [tables/v1.txt](tables/v1.txt), one per line, name first.
They are normative. The frequencies F[T][0..63] of a table add up to 4096; C[T][y] is the
sum of those before y. The table of a law is

```
T = 3 * (scale if scale < 24, else 24 + ((scale - 10) & 3)) + shape
```

**Second part.** It is read from both ends. From the start come words of 16 bits,
least significant byte first. From the end come plain bits: first the least
significant bit of the last byte, then the others of that byte upwards, then the
byte before. Bits and bytes beyond the other end of the part are zero. The two may
overlap in damaged data, which is not an error by itself; bytes left between
them are ignored.

```
start:     for i = 0, 1:  low = word();  R[i] = (word() << 16) | low
           n = 0                        # values read since the start of the unit

plain(c):  the next c plain bits, the first one least significant

value(scale, T):
    i = n & 1;  n = n + 1
    slot = R[i] & 4095
    y = the symbol for which C[T][y] <= slot < C[T][y] + F[T][y]
    R[i] = F[T][y] * (R[i] >> 12) + slot - C[T][y]
    if R[i] < 2^16:  R[i] = (R[i] << 16) | word()
    if y = 63:                          # escape
        c = plain(5);  if c > 26:  invalid
        y = plain(c)
    if scale < 10:                      # 0, 1, -1, 2, -2...
        return (y + 1) >> 1 if y is odd, else -(y >> 1)
    k = (scale - 10) >> 2
    v = (y << k) | plain(k)             # up to 48 bits
    if v != 0 and plain(1) = 1:  v = -v
    return v
```

There is one renormalization at most for each value. It is enough if R was 2^16 or
more; in damaged or missing data R may stay below, and is used as it is. The values are read in the order of the
samples, over all the pieces that have a law.

A `v` whose size is 2^26 or more never gives a sample of 24 bits: it is invalid.
A decoder has to find that before the shift of `sample`, which could wrap: `v` can
have 48 bits, and the step can be 23.

An encoder writes any value by the escape, and has to if its symbol has frequency 0.

### 5.8 DIGEST

The checks of section 2 cover coded bytes. This block covers what comes out of the
decoder, so that a fault of the decoder itself can be seen.

| Field | Type | Meaning |
|---|---|---|
| method | uv | 0: crc32. A block with another method is ignored |
| values | u32, M times | method 0: one per element, in index order |

The value of an element is the crc32 of its samples x[0] to x[K-1] in this unit, each
written as a signed 32-bit integer, little-endian: the samples 1, -1, 8388607 give
0xB297FDB3. It does not depend on H, on the place
of the unit, or on how the sound was coded. It finds faults, not forgery: it proves
nothing about where a file comes from.

- An encoder SHOULD write this block. It computes the values from the samples that it
  codes, not from the output of a decoder. If it rounds them first (CQ-2a), they are
  the rounded ones.
- A decoder that verifies, and a player that goes on after damage (section 11), MUST
  compare the elements that they decode; any other one MAY. None decodes more elements
  for that.
- If the `check` of the UNIT is right and a value differs, the bytes are as they were
  written: the decoder or the encoder is at fault. A decoder that compares treats the unit
  as invalid. Its error is not that of damaged data, and names the unit and the element.
- If the `check` of the UNIT is wrong, section 11 says what a value that differs means.

## 6. PROGRAMME

Optional for decoding samples, needed to play them. A file that holds a MOTION,
a SOURCE or a GAINS block MUST have one: the grids, the sources and the sequences are there. The types
of the blocks are enough to see that, so a reader of whole files refuses such a
file even if it only decodes samples. A decoder that is given units alone, by a
container for example, cannot tell and decodes them. A reader that starts at a later
unit only judges the units that it reads. Fields in order:

| Field | Type | Meaning |
|---|---|---|
| tool | str | tool that wrote the stream (FI-2) |
| start | sv | sample of the picture clock at which sample 0 plays (TR-4) |
| fps_num, fps_den | uv, uv | frame rate of the picture, 0 and 0 if unknown; only one of them at 0 is invalid |
| grids | uv, then each grid | see 6.1 |
| M elements | | see 6.2, in index order |
| groups | uv, then each group | see 6.3 |
| presentations | uv, then each one | see 6.3 |
| sources | uv, then each one | see 6.4 |

Elements, groups, presentations, sources and grids are each preceded by their
length in bytes (`uv`), so that fields can be added to them. An index that names
no element or no grid is invalid.

### 6.1 Grids

A source states its positions as integer codes. The stream keeps those codes
and says what they are worth (FI-1): a value is exactly the ratio
`code / denominator`, not an integer division.

The grid may be finer than that of the source, if each of its denominators is a
whole multiple of the one of the source: several sources can then share a grid, and
elements. Each code is then multiplied by the ratio of its own denominator here to
that of the source, so its value is the same, exactly. The ratios of one grid may
differ: 5 for a position beside 1 for a gain, for example. The denominators of the
source follow from its format, or from its own data (section 9), and dividing each
code by its ratio gives the original one back.

| Field | Type | Meaning |
|---|---|---|
| system | uv | 0: room, Cartesian; 1: around the listener, polar; others invalid |
| d_pos | uv, 3 times | denominators of the three coordinates |
| d_size, d_gain | uv, uv | denominators of size and of gain in dB |
| d_scalar | uv | denominator of importance, screen, depth, decorrelation and divergence |

- **Cartesian:** x from -1 (left) to 1 (right), y from -1 (back) to 1
  (front), z from -1 (floor) through 0 (ears) to 1 (ceiling).
- **Polar:** azimuth in turns, 0 in front, positive to the right; elevation in
  turns, positive upwards; distance, 1.0 being the reference distance.

Denominators are from 1 to 2^24. The absolute value of `code / denominator` is
below 2 for a coordinate or a size, and below 128 for a gain in dB. Other
values are invalid. Version 1 sets no bound on the values that use `d_scalar`
(B-9).

### 6.2 Elements

| Field | Type | Meaning |
|---|---|---|
| kind | uv | 0: fixed channel; 1: object; 2: ambisonic component; others invalid |
| grid | uv | grid of its metadata: 0 for the first one written, up to the number of grids - 1 |
| name | str | may be empty |
| kind 0: label | uv | see below |
| kind 0: has_pose, then azimuth, elevation | uv, sv, sv | 0 or 1; the two angles are written only if it is 1, in 1/100 degree, with the directions of a polar grid |
| kind 2: order, component, norm | uv, uv, uv | ACN component number, from order^2 to order^2 + 2 x order; norm 0: SN3D, 1: N3D, others invalid (O-5) |

Labels: 0 L, 1 R, 2 C, 3 LFE, 4 Ls, 5 Rs, 6 Tfl, 7 Tfr, 8 Tsl, 9 Tsr, 10 Tbl,
11 Tbr, 12 Lsc, 13 Rsc, 14 Lb, 15 Rb, 16 Cb, 17 Tc, 18 Lsd, 19 Rsd, 20 Lw,
21 Rw, 22 Tfc, 23 LFE2, 25 Lh, 26 Rh, 27 Ch, 28 Lhs, 29 Rhs, 255 unknown.
A label not listed (24 included) is read as 255. Lsc and Rsc are in front, between C
and L or R.

### 6.3 Groups and presentations

A group: role (`uv`: 0 unstated, 1 dialogue, 2 music and effects, 3 audio
description, 4 commentary), language (`str`, see below), name
(`str`), lowest and highest gain a listener may apply (`sv`, `sv`, in 1/4 dB,
RE-4), number of elements (`uv`) and their indices (`uv` each). An unknown role
is read as 0. A lowest gain above the highest is invalid.

A presentation (LA-2): name (`str`), language (`str`, see below), number of
elements (`uv`) and their indices (`uv` each; every element it plays), number
of measurements (`uv`), then each measurement as kind (`uv`) and value (`sv`, 1/100): 0 integrated loudness
(LKFS), 1 dialogue-gated loudness (LKFS), 2 loudness range (LU), 3 true peak
(dBTP) (LD-1), 5 dialogue level stated by the source (LKFS, see below). Other kinds are ignored, 4
included: the test vectors use it as an unknown one. Then its `level` (`uv`, 0 to 3; others invalid):
the level that it claims for itself (section 10), 0 for none. A presentation that ends
before this field claims none. Then the number of its gain sequences (`uv`) and, for each, its
length in bytes (`uv`) and its fields: number (`uv`), strength (`uv`: 0 unstated, 1 light, 2 strong;
others are read as 0), scope (`uv`: 0 the whole presentation; an entry with another scope is ignored)
and label (`str`, may be empty). Section 9a says what they are. A presentation that ends before this
field has none. The first presentation is the default
one. Without any, a player plays every element.

An element index written twice in a group or in a presentation is invalid.

**Languages.** The language of a group or of a presentation is a BCP 47 tag
(`fr-CA`), or empty when it is not stated. This binds encoders: a decoder MUST
NOT refuse a stream for a malformed tag (`en_US`), and gives the text as
written.

**What is measured.** Integrated loudness and true peak are those of ITU-R
BS.1770-5, the loudness range that of EBU Tech 3342 (2023). They are made on
the signals of the loudspeakers, so a file must say what these are:

- **A presentation of fixed channels only** is measured on its channels as a simple
  player gives them, without any other rendering: the samples multiplied by the gain
  of section 7, ramps included (7.3), and silence while `active` is 0. The curves of
  section 8 do not count: what is measured is the same with and without them. Labels
  Ls, Rs, Lsd, Rsd, Lw and Rw have the weight 1.41, LFE and LFE2 are left out of
  the loudness, and the others have the weight 1. A channel that is unknown and
  has a pose takes the weight of its direction in BS.1770-5; without a pose, the
  presentation is not measured. The true peak is the highest of all channels, LFE
  and LFE2 included.
- **Any other presentation** has to be rendered first, and the layout is not
  decided (O-11). Until then an encoder measures nothing for it: it writes none of the
  kinds 0 to 3.

Boundary n, from 0, is sample `floor((n * rate + 5) / 10)`: every 100 ms, at the
nearest sample. A block of BS.1770-5 goes from a boundary to the fourth one after it,
a block of EBU Tech 3342 to the thirtieth. One begins at each boundary, and only whole
blocks count. For the loudness range alone, the signal is followed by silence, as EBU
Tech 3342 recommends for files: up to the first boundary that is 1.5 s or more after
the end of the signal, no further.

The filters are not fixed to the last digit: BS.1770-5 gives its K-weighting at 48 kHz
only, and leaves the interpolation of the true peak open. At 48 kHz, the results MUST
be within the tolerances that EBU Tech 3341 and 3342 state for their test signals. At
another rate, the K-weighting follows the same frequency response. The true peak is
read at 192 kHz or more: from that sample rate on, the samples are enough. So two
encoders may write slightly different figures for the same presentation, and another
meter may not find them again exactly.

A measurement that does not exist, such as the loudness of silence or the range of
less than three seconds without that silence, is left out.

**What the source states.** Kind 5 is no measurement. It is a number copied from the
source: the level that the source gives for its dialogue, such as the dialogue
normalisation of a home format. It may be wrong, or a default value that nobody chose.

- An encoder writes it as the source states it, and MUST NOT put there what it
  measured. Any presentation may have it, with objects or not, if it plays all the
  elements of that source and no other element: the number says nothing of another mix.
  If the source changes it on the way, the first one counts. A source that states none gives none.
- A presentation MUST NOT have it twice. A reader that finds several goes by the first.
- A program that changes what a presentation plays leaves it out. Section 12 says what becomes
  of it after a cut or a join.
- Decoding never applies it. A player that brings dialogue to a common level goes by kind 1
  if the presentation has it, since that was measured on what it plays, and by kind 5 otherwise.
- A decoder that does not know it ignores it, and gives the same samples. A player then goes
  by kind 1 if the presentation has it, and otherwise plays it at its own level, as one that
  states nothing.

### 6.4 Sources

A source is what one set of elements was made from, complete by itself: one
stream, for example, or the files of one mix. A file with two language versions
that were delivered apart has two sources. An encoder that does not know such
versions apart, and has no source data to keep, may list them as one. Each source:

| Field | Type | Meaning |
|---|---|---|
| format | str | its format (FI-2) |
| flags | uv | bit 0: its audio was itself lossy (FI-2, O-2). Bit 1: its samples were rounded before they were coded (CQ-2a). Other bits are ignored |
| channels | uv | number of its channels of samples |
| element | uv, `channels` times | the element that holds each of them, in the order of the source |

This list links the source data of section 9, which counts the elements in the
order of its own source, to those of the file. An element may stand in several
sources, and several times in one: the same samples were then stored once (LA-3).
An element that no source holds is of unstated origin. Sources say nothing of what
plays together: only presentations do.

## 7. MOTION: what a simple player reads

At most one per unit. It holds only jumps and linear ramps, and is complete by
itself (SM-5a). It is a count (`uv`) of element records:

| Field | Type | Meaning |
|---|---|---|
| element | uv | index |
| length | uv | bytes of the rest of the record |
| state | uv byte count, then 7.2 | everything in force just before the first sample of the unit |
| events | uv, then each event | in time order |

`element` is below M, with at most one record each. Bytes left in a record after its
last event are ignored: later editions may add fields there. Every event falls on a
sample of the unit (below K). An event on the first sample is not part of the
state: it applies after it.

An element without a record keeps the default values of 7.1 throughout the
unit. So does every element of a unit without a MOTION.

### 7.1 Events

An event: its length in bytes (`uv`), delay in samples since the previous
event of the element, or since the start of the unit for the first (`uv`),
`ramp` in samples (`uv`), `mask` (`uv`), then the value of each property whose
bit is set, lowest bit first.

A flag (bits 3, 5 and 12) other than 0 or 1 is invalid.

| Bit | Property | Value | Ramps | Default |
|---|---|---|---|---|
| 0 | position | 3 sv | yes | 0, 0, 0; in a polar grid, distance 1.0 |
| 1 | gain | uv: 0 is silence, otherwise sv code of the dB value, as uv, plus 1 | yes | 0 dB |
| 2 | size | 3 uv | yes | 0, 0, 0 |
| 3 | active | uv, 0 or 1 | no | 1 |
| 4 | importance | uv | no | d_scalar (1.0) |
| 5 | snap | uv, 0 or 1 | no | 0 |
| 6 | zones | uv, code of the source (RE-2a) | no | 0 |
| 7 | screen | uv | no | 0 |
| 8 | depth | uv | no | 0 |
| 9 | decorrelation | uv | no | 0 |
| 10 | divergence | uv | no | 0 |
| 11 | content | uv, bit 0 dialogue, bit 1 music | no | 0 |
| 12 | no_trim | uv, 0 or 1 | no | 0 |

- A property absent from an event is untouched; a ramp under way goes on.
- A property present starts, at the sample of the event, a new ramp of `ramp`
  samples from the value it has reached to the value given. `ramp` = 0 is a
  jump. Properties that do not ramp change at the sample of the event. `ramp`
  is at most 2^28, even where nothing ramps.
- A target that the source repeats while a ramp of the property is under way
  restarts the ramp: a transcoder writes it again. Repeated at rest, a value
  may be left out, and so may an event left without any value, only if the
  trajectory is the same without it (it is not for a polar azimuth target such
  as 3/4 turn repeated with a ramp: 7.3 has brought the azimuth back to -1/4,
  so it goes another turn) and the message of the source that states it is kept
  in a SOURCE block (FI-1). Without that block, the event is written, with an
  empty mask if nothing changes.
- Several events may fall on the same sample; they apply in order.
- Values for bits unknown to a decoder come last in the event and are skipped
  by its length.

### 7.2 State at the start of a unit

`mask` (`uv`): properties that differ from their default, or that are ramping.
A property at its default value may be there too. `ramping` (`uv`): those under
way; each of its bits is also in `mask`, and bits 3 to 12 are 0. Then for each bit of
`mask`, lowest first: the target value, as in 7.1, and if the property is
ramping: elapsed samples (`uv`), total samples (`uv`), and the starting value
in the fixed point of 7.3: 3 `sv` for position and size; for gain, level
(`sv`) and fade (`uv`, at most 2^30). The starting gain is the one the ramp
uses, after the rule of 7.3 for a ramp from silence: if its fade is 0 and the
target is in dB, its level is that of the target. A decoder applies the rule
again, so another level there has no effect. Elapsed counts from the event to the first
sample of the unit; it is below total, and total is from 1 to 2^28. A ramp that
ends on that sample or before is no longer under way.
Values for unknown bits come last and are skipped by the byte count.

**A decoder always takes the state written in the unit**, even if it has read the unit
before: after a join (section 12) the two may differ. Where there was no join, the
state repeats what the unit before gives, and an encoder MUST make the values the
same, sample for sample. So an element that is not at its default values has a
record in every unit. The state is not an event, and MUST NOT be reported as one.

### 7.3 Value during a ramp

Fixed point: 2^30 stands for 1.0 (coordinates, sizes and fades), a full turn
(azimuth), or 256 dB (gain levels, in sections 7 and 8 alike): 1 dB is 2^22. A
code c of denominator D is `floor((c * 2^31 + D) / (2 D))`. For a gain, whose
unit here is 256 dB, 256 D takes the place of D:
`floor((c * 2^31 + 256 D) / (512 D))`. The code c itself is never divided.
Every fixed-point value written in the stream is below 2^31 in absolute value;
otherwise it is invalid.

```
value(tau) = from + floor(((to - from) * tau * 2 + L) / (2 L)),   0 <= tau < L
value(tau) = to,                                                  tau >= L
```

L is `ramp`, at most 2^28. The source ramps follow the same law.

- **Azimuth** is not reduced during a ramp: the encoder chooses the way round
  by adding or removing one turn to the target code. Once a ramp has ended,
  or when a new one starts, it is brought back to -1/2 (included) to 1/2
  (excluded).
- **Gain** is a pair: a level in dB, and a fade from 0 (silence) to 2^30
  (full). The amplitude is `10^(level * 256 / 2^30 / 20) * fade / 2^30`, with
  `level` in the fixed point. This formula alone is in real numbers: its
  divisions are exact, not integer ones, and its precision is the player's
  choice. Level and fade ramp at the same time by the law above:
  - towards a value in dB, the level goes to it and the fade goes to 2^30. If
    the fade is 0 when the ramp starts, the level takes its target at once;
  - towards silence, the level stays where it is and the fade goes to 0;
  - at rest in silence, once the ramp has ended or after a jump, the level is
    0. (The state of 7.2 could not say another.)

  So a ramp to or from silence is linear in amplitude, and can be interrupted
  and restated exactly.

A player is free to evaluate a ramp once per audio block, in floating point.
The exact law above is what conformance tests compare.

## 8. CURVES: for players that can

At most one per unit, after MOTION. The type is even: a simple player skips
the block and follows the ramps of section 7. A count (`uv`) of curves, in order
of element, then property, then `begin`, each preceded by its length in bytes
(`uv`):

| Field | Type | Meaning |
|---|---|---|
| element, property | uv, uv | property: 0 position, 1 gain, 2 size |
| begin | sv | first sample, from the start of the unit; negative if the curve began in an earlier unit |
| duration | uv | samples, called L, 1 to 2^28 |
| deviation | uv | largest gap between curve and base ramps, see below |
| path | uv | 1: straight line; 2: cubic Bezier |
| P0, P3 | sv | start and end, fixed point of 7.3 |
| P1, P2 | sv | control points, path 2 only |
| progress | uv | see below |
| x1, y1, x2, y2 | u16 | progress 15 only, in 1/65535 |

(Each point is 3 values for position and size, 1 for gain.) Bytes left in a curve
after its last field are ignored: later editions may add fields there.

From `begin` to `begin + duration` - 1, the curve replaces the base ramps of
that property for playback; from `begin + duration` on, the base applies
again. The base state goes on underneath: the value from which an event starts
its ramp is always the base value. At both ends the base MUST have the same
value as the curve (azimuth modulo one turn), and a ramp MUST start or end
there. The azimuth of a curve is not reduced while it is computed; the result
is. A curve is written again, identical but for `begin`, in every
unit it touches, so that playback can start anywhere. It is written in no other:
`begin` is below K, and `begin + duration` above 0. Two curves of the same
property of an element never overlap. A gain curve acts on the level only, and
is allowed only where the fade stays at 2^30.

Curves out of order, overlapping in the same unit, or outside the unit are
invalid, known or not. A join cuts curves: section 12 says what then holds. The rules on the base ramps (same value at both ends, fade at 2^30) bind
encoders; a decoder need not check them.

**Deviation** tells how far a simple player strays. At each sample from `begin`
to `begin + duration` - 1, in this unit or not, and for each coordinate alone,
the gap is the absolute difference between the value of the curve and the base
value, both in the fixed point of 7.3. For an azimuth, it is the shorter way
round, at most 2^29. For a gain, it is that of the levels. `deviation` is the
largest gap G over all those samples and coordinates, not a distance in space,
in units of 2^20 (1/1024 of 1.0, of a turn or of 256 dB), rounded up:
`floor((G + 2^20 - 1) / 2^20)`. It is information: a decoder need not check
it.

**Progress** turns time into a position s along the path, from 0 to 2^30. It is
a cubic curve through (0, 0), (x1, y1), (x2, y2), (1, 1):

| Code | Name | x1, y1, x2, y2 (1/65535) |
|---|---|---|
| 0 | linear | none: s = w |
| 1 | slow start | 27525, 0, 65535, 65535 |
| 2 | slow end | 0, 0, 38010, 65535 |
| 3 | slow start and end | 27525, 0, 38010, 65535 |
| 15 | free | given in the stream |

A curve with an unknown property, path or progress is ignored.

```
mixto(a, b, u) = a + (((b - a) * u + 2^29) >> 30)
bez(a, b, c, d, u):  e = mixto(a,b,u); f = mixto(b,c,u); g = mixto(c,d,u)
                     h = mixto(e,f,u); i = mixto(f,g,u);  return mixto(h,i,u)
fix(k) = (k * 2^31 + 65535) / 131070

w = floor(tau * 2^30 / L)
progress:  lo = 0
           for n = 29 down to 0:
               if bez(0, fix(x1), fix(x2), 2^30, lo + 2^n) <= w:  lo = lo + 2^n
           s = bez(0, fix(y1), fix(y2), 2^30, lo)
path 1:    value = mixto(P0, P3, s)
path 2:    value = bez(P0, P1, P2, P3, s)          (each coordinate on its own)
```

This holds for 0 < tau < L. At tau = 0 the value is exactly P0. P3 is reached
at tau = L, where the base takes over.

The speed along a Bezier path is not constant when s is linear. An encoder
that wants an even speed uses the progress curve, or several shorter curves.

A curve is never fitted onto the ramps of a source: those stay in section 7
alone.

## 9. SOURCE

Metadata of the source that this format does not interpret, kept as it was
(SM-8, LD-2a, SM-4a): source (`uv`, index in the list of 6.4, where the first
source is 0; the number of sources and above are invalid), tag (`str`, naming the source format and the structure), delay in
samples from the start of the unit (`uv`, below K; 0 at file level; other values
are invalid), then the bytes, up to the end of the block. A player ignores it.
Several are allowed. The order of the blocks of one source counts, whatever their
delays: it is that of the source, and an encoder MUST keep it, from one unit to the
next and inside a unit. A tool that copies a unit keeps it too. The order between two
sources says nothing.

## 9a. GAINS

The dynamic range control of the source (LD-2): how much louder or softer everything gets, over time,
for a listener who wants less difference between loud and soft. Decoding never applies it. A player
applies it only if the listener asks, to the presentation that it plays (6.3). Without that, the samples
are the same as in a stream without GAINS.

The block holds a number of records (`uv`, 0 to 16), in increasing order of their sequence. Each:

| Field | Type | Meaning |
|---|---|---|
| sequence | uv | its number, as in 6.3 |
| length | uv | bytes of what follows; those left after the known fields are ignored |
| measure | uv | what the codes count: 1 octaves (gain = 2^v), 2 dB (gain = 10^(v/20)), 3 the gain itself (gain = v); others invalid |
| per | uv | v = code / `per`; 1 to 1000000 |
| code | sv | where the gain stands, or goes, at the start of the unit |
| ramp | uv | samples of the whole ramp that is under way there; 0 if none |
| elapsed, from | uv, uv | only if `ramp` is not 0: the samples of it that are over, below `ramp`, and the gain from which it started, in 1/2^24 |
| events | uv | their number, then for each: |
| delay | uv | samples from the event before, or from the start of the unit for the first one |
| ramp | uv | samples that the gain takes to go to the new value; 0: it has it at once |
| code | sv | the new value |

Times are below K. Ramps last 2^28 samples at most, and a gain is from 0 to 256. Two events of a
sequence in one unit are at least 32 samples apart.

**Values are copied.** `measure` and `per` are chosen so that `code` is the number that the source
states, without rounding: 1/64 octave, 1/4 dB, 1/512 or 1/4096 of the gain. An encoder MUST NOT write
here a gain that it computed from the sound. A word that repeats the value of a gain at rest may be
left out.

**Ramps** are straight in the gain itself, not in dB. Let g be the gain of the sample before t, 1 before
the first one. After an event at sample t, with a ramp of r samples, the gain of sample t + i is
g + (new - g) x (i + 1) / r for i from 0 to r - 1, and the new value from then on. An event during a ramp
ends it. In the state, `from` is that g to the nearest 1/2^24, halves up, and sample 0 of the unit is i =
`elapsed`. A player that comes from the unit before may keep its own g. For an event on sample 0, g is
what the state gives, after a cut or a join too.

**What it applies to.** The same gain for every element of the presentation, LFE included, before
rendering. It adds to the gains of section 7 and of the listener, and to those of loudness, kind 5 of 6.3
included, which a source states apart.

**Which one.** Strong if the listener wants strong, or light if the presentation has no strong one. Light
if they want light; if there is only a strong one, none. Two sequences of one presentation MUST NOT have
the same strength, unless it is 0; a player goes by the first.

**Who has them.** Only a presentation that plays all the elements of one source and no other element, as
for kind 5 (6.3): the gains were made for that mix. A stream with GAINS has a PROGRAMME.

**What is missing.** In a good unit, a sequence without a record, or a unit without GAINS, has the gain 1
throughout. So a source that states nothing costs nothing. In a damaged unit GAINS is not read: the gain goes on
with the ramp under way, then holds, and the next good unit states it again.

## 10. Levels

A decoder has to know before it starts whether it can play a stream to its end
(PL-1). HEAD gives a part of what that takes; the `level` that it claims bounds the
rest.

**The figures of the three levels are provisional.** They come from estimates and from
measurements on a desktop processor. They have never been measured on a small device, such as an
embedded player, and none is promised to play a level to its end (B-1). If measurements ask
for other figures, there are two ways:

- *A level 4*, beside these three, with figures of its own. Files of levels 1 to 3 stay as
  they are. A decoder that does not know level 4 refuses a stream that claims it, as section 2
  says, before it plays anything. The number of the format stays: this is the exception of section 2.
- *A version 2*, if a figure of level 1, 2 or 3 changes, up or down: a stream that claims
  that level would no longer mean the same to every decoder. Decoders of version 1 then
  refuse the new files, and say that the version is the reason.

| Bound | 1, compact | 2, home | 3, production |
|---|---|---|---|
| elements, M | 16 | 32 | 128 |
| sample_rate, Hz | 48000 | 96000 | 192000 |
| unit_size, U | 1 s | 1 s | 1 s |
| samples of a unit over all elements, M x U | 768000 | 3072000 | 12288000 |
| elements of one coding group, if bit 0 of `tools` is set | 8 | 8 | 16 |
| references of an element in one prediction block | 4 | 4 | 8 |
| taps, sum over the filters | 1024 | 1024 | 1024 |
| UNIT blocks that begin in one second | 20 | 20 | 50 |
| bytes of a UNIT block | 3072000 | 12288000 | 49152000 |
| events of one element in one second | 250 | 250 | 1000 |
| curves of one property of one element in one second | 50 | 50 | 200 |
| bytes of PROGRAMME and of the SOURCE blocks before the first UNIT, together | 65536 | 65536 | 1048576 |

- Each figure is the largest one allowed. Sizes in bytes are those of whole blocks,
  all their fields included. `largest_unit`, if stated, is within the bound too.
- M counts every element of the stream, even if no presentation plays them all. A
  presentation may claim a level of its own, see below.
- **One second** is any run of `sample_rate` samples of the stream, wherever it
  starts, or the whole stream if it is shorter. For U, it is `sample_rate` samples. A
  UNIT counts where its first sample is. The state of 7.2 is not an event. A curve
  counts where it begins, once, even if later units write it again; if it began
  before the first unit that holds it, it counts at the first sample of that unit.
- So a unit, which lasts one second at most, holds no more than the bound in
  events, and in curves the bound and one more: the one under way at its start. In
  the unit of `index` 0 that one counts too, since no unit before holds it. A decoder
  may check each unit alone, and need not look for a burst of events or curves
  across two units.
- A level does not promise anything about prediction between elements: a decoder
  built without it refuses a stream that uses it, whatever its level (INT-2d).

**Streams.** A stream that goes beyond a bound of the level it claims is invalid. An
encoder claims the lowest level that the stream meets, and 0 if it meets none. If it is
asked to, it claims a higher one, or none: a decoder may then refuse a stream that it could play. For a level that it is asked for, it chooses its coding groups,
references and filters within the bounds. `level` is a part of H, so it is chosen
before the first unit is written.

**Decoders.** A decoder states the highest level that it accepts, and refuses a
stream of a higher level before decoding, unless it goes by the level of a presentation. If it meets more than the level allows, it
stops with an error. It may have other limits of its own, which it also states.

**Without a level**, nothing says before the start that the whole stream can be
played, even if HEAD is within all limits. So a decoder refuses the stream, except
in three cases: it goes by the level of a presentation that it accepts (below); it has
read all of it through and found it within its limits; or its user asked to try, and it
says that it may stop on the way.

**Levels of presentations.** A player decodes only the elements that it needs (INT-4), but
the level of HEAD counts them all. So a presentation may claim a level too (6.3), which
says what it takes to play it alone. The level of HEAD keeps its meaning: it is enough for
any presentation.

The elements that a presentation *needs* are those that it plays and, if bit 0 of `tools`
is set, all those of their coding groups. The table above then holds, counted in this way:

| Bounds | Counted over |
|---|---|
| elements; samples of a unit (elements needed x U); elements of one coding group; references; events; curves | the elements needed |
| sample_rate; unit_size; taps; UNIT blocks that begin in one second; bytes of a UNIT block, and `largest_unit` if it is stated; bytes of PROGRAMME and of the SOURCE blocks before the first UNIT | the whole stream |

- A UNIT is counted whole, since its `check` cannot be verified without reading all of it.
- A container binding goes by the level of HEAD alone, as MATROSKA.md does for the size
  of a Block (2.1), which holds more than the UNIT. The level of a presentation bounds the
  UNIT, not the rest: a player that goes by it MAY refuse a Block larger than that bound.
- If the level of HEAD is 0 or higher than a decoder accepts, the decoder may go by that of
  the presentation asked for. It then decodes nothing else. It may change to another
  presentation at the start of a unit, if it accepts the level of that one. It then counts
  the units that begin in one second from that unit on.
- A presentation that goes beyond the level that it claims is invalid. A decoder checks
  only the one that it goes by.
- An encoder claims the lowest level that the presentation meets, and 0 if it meets none.
  As for the stream, it claims a higher one, or none, if it is asked to. It does so too
  if it cannot know the lowest one: PROGRAMME is written before the first unit.
- What is said above of a stream without a level holds for a presentation without one, if
  the level of HEAD does not suit the decoder either.
- PROGRAMME is not part of H: a program that has read a stream through may write these
  levels, and the units are not touched.

## 11. Damaged data

A decoder that verifies, or for which bit-exactness is claimed, stops at the
first defect. So does any decoder by default. A player may be asked to go on after
damage (PL-3); it then MUST follow this section. That is for damage only, seen by a
wrong check, by bytes that cannot be read as a block, or by data that is missing: a
defect under right checks always stops it.
The `check` of the UNIT says which it is for all that the unit holds. If it is right, the unit is as it was
written, and a wrong check or a block that cannot be read inside it is a defect. If it is wrong, the
unit is damaged, and nothing inside it stops the player: what follows says what is lost.

**Time never moves.** What is lost still lasts as long as it did, so what comes after
stays in its place (TR-4): the `start` of the next good unit says where that is, or N
at the end. If N is not stated and no good unit follows, nothing may give the length
of what is lost at the end: the sound ends after the last length that is known, and the
player says that more may be missing. It says so too if there is no unit at all.

**Units are counted too.** Units missing between two that are found hold from 1 to U samples
each. So `index` goes up by one if no sample is missing, and otherwise by a number that the
missing samples allow. A good unit with any other `index` is a defect, not damage. So it is if the
stream claims a level and the missing units have no room: wherever they began, more units than the
level allows would begin in one second. A player that goes by the level of a presentation (section 10)
applies this to that level. A decoder MUST see
this for the units missing between two that follow each other among those found, taken with all those found; it may
leave out what follows only from several such holes together. The samples missing before N, if it is stated, count in the
same way: it takes at least one unit for every U of them, and one for the rest.

**What is lost is silent, and only that.** The player reads the blocks inside the
unit one after the other.

- *Where the next block starts.* The length of a block whose check is wrong may be
  wrong too. It is believed only if a block with a right check starts just after it, or
  if what holds the block ends there. Otherwise everything from the damaged block to
  the end of the unit is lost. But if a block with a right check starts after the first byte of what was
  read as the type and the length, it is the next one, and the length is not believed: bytes added before a
  block may be read as one with it.
- *What a damaged block was.* Its type and its element may be wrong too. They are not
  used: the player looks at what is missing.
- *Damage that no inner check sees.* If the `check` of the UNIT is wrong, and
  `fields_check` and those of all its blocks are right, the place of the damage is
  not known: the whole unit is lost. This is so if the good blocks that follow each other
  from the first one go up to the `check` of the UNIT. They do if, 4 bytes after the last of them, the
  UNIT ends by its length, or the file or the packet ends, or something starts that is right only outside a
  unit: a UNIT with a right `check`, or with a right `fields_check` and possible fields (`count` from 1
  to U, `start + count` at most 2^40, `step_phase` at most 159), or another block whose check is right
  from 0xFFFF. So it is if the good blocks break the rules of
  section 4 in a way that the damaged ones do not explain: an element given twice, or that is M or more,
  a second MOTION, CURVES, GAINS or DIGEST, a MOTION after CURVES, a block of type 1 to 3 or of an unknown odd type, an AUDIO
  after a MOTION, CURVES, SOURCE, GAINS or DIGEST, or one of these five with fewer damaged blocks before it than
  blocks that must stand there and do not (the sounds of all elements and, before CURVES, the MOTION).
- *Blocks of another unit* have a wrong check here (section 2): they are damaged blocks. The checks
  do not tell the order of the blocks inside one unit: if blocks trade places there, and other damage
  comes with it, an element that refers to others may be wrong. Damage that loses, adds or changes bytes does
  not do that.
- *Where a missing block was.* It is not known. Bytes may be missing, and a whole block with them:
  even if a damaged block stands where the sound of an element could have been, that sound may have
  come before, and left no trace. The same goes for a MOTION.
- *A right check around invalid data.* In a unit whose `check` is wrong, a block with a
  right check may still hold data that sections 5 to 8 call invalid, or that goes beyond the level
  claimed (references, events, curves): 16 bits let some damage through. That does not stop the
  player. Such an AUDIO block is lost at a known place:
  its element is silent and, if bit 0 of `tools` is set, so are the elements of its
  coding group whose block comes later. Invalid MOTION is lost motion, and invalid CURVES are
  lost curves. An invalid DIGEST is a lost one.
- *A sound that its DIGEST contradicts.* In a unit whose `check` is wrong, a player compares the
  elements that it decodes with a DIGEST whose check is right. One whose value differs is lost at a
  known place, as an AUDIO block that holds invalid data is.

| Lost | Effect, for that unit |
|---|---|
| sound of an element: no good AUDIO block | the element is silent. If bit 0 of `tools` is set, so are all the elements of its coding group: any of them may refer to it |
| motion: no good MOTION, in a stream with a PROGRAMME | sound plays. Each element starts from its state at the end of the unit before and goes on as if there were no event: a ramp under way continues, then holds. The curves of the unit are not used |
| the same, when the motion of the unit before was lost too, or when there is none, as after a seek | every element is silent, until a unit gives a state: a default position or gain, or an old one, may be very wrong |
| curves | the base ramps, as in a simple player |
| source data | none |
| gains | for a listener who asked for them: the ramp under way continues, then holds (9a) |
| digest | none: the samples are not compared |
| the first fields (wrong `fields_check`, or fields that are not possible), or the whole unit | every element is silent, and its motion is lost: if the next unit loses its motion too, that one is silent as well |
| HEAD or PROGRAMME | nothing plays. Repeating them is the work of the container. If no PROGRAMME is found, any damage before the first UNIT may have been one, except up to 8 bytes of 0x80 or more just before that UNIT, which make one type with its own, as long as no unit needs a PROGRAMME |

**The next good unit restores everything**, exactly: it decodes alone, and its MOTION
states each element again (7.2).

**The decoder says what it did**: which elements, which samples. It does not fill
the hole with a guess and does not fade. A player may fade around it.

**Finding the next unit in a file.** The length of a damaged block of the file is
believed only if a UNIT with a right `check`, or one known by its first fields, or a HEAD or
PROGRAMME with a right `check`, starts just after it, or if the file ends there. Blocks of other types do not
count: they are found inside units too, where a wrong length may lead. It is not believed either if a UNIT
that is known by its first fields and has a right `check` starts after the first byte of what was read as the
type, the length and, if the damaged block is known by them, the first fields: bytes added before a unit may
be read as one block with it, whose length and fields then look right. If the length is not believed, the
next unit is the next place where a UNIT is known by its first fields and has a right
`check`; there may be none. Before the first UNIT, and as long as no PROGRAMME was read, a PROGRAMME with a right
`check` counts in both cases as such a UNIT does. A UNIT is known by its first fields here if `fields_check` is right, the fields are
possible, and so is its place, since units only go forward: it does not start before
the end of the last one, its `index` is possible after it, and it does not go beyond N. A damaged unit is not used if the next
one starts before its end.

A damaged unit whose length is not believed goes up to the next unit found in this way, or to
the end of the file, less the 4 bytes of its `check`. If other damaged units stand in between,
they are passed over: their bytes count as a damaged block at the end of the first one, and their own samples
are lost. The good blocks of the first one are used, unless they go up to its `check`: then no inner check sees the damage. In a container each packet is a unit, and
there is nothing to look for.

A wrong check is never ignored: damaged AUDIO gives noise, up to full scale.

## 12. Cuts and joins

A stream may be cut between two units, and streams may be joined there (TR-3).
A unit holds from 1 to U samples, so a program with an encoder can put a cut
on any sample: it decodes the unit concerned and codes the part it keeps again,
without loss. Nothing is dropped in the decoder, and nothing overlaps.

**Both sides of a join must share** the sample rate, U, B, `tools`, the elements, their
coding groups and the filters, in HEAD; the grids, elements, groups and
presentations apart from their measurements, the dialogue level stated by the source (6.3, kind 5),
their gain sequences and their levels, and the frame rate, in PROGRAMME. The rest of HEAD and PROGRAMME may differ: the
next paragraphs say what the result states. An encoder chooses coding groups from the content:
for versions made to be joined, it must be given the same ones. Streams that differ in what must be
shared are not joined; a player
may still play one after the other without a gap, and sets its decoder up again.

**What a join writes again.** In a file, `index` and `start` of the units after
the join, with their `fields_check`, the checks of the blocks inside and `check`, and
`total` and `largest_unit` in HEAD. A cut that removes the first units does the same for those that
are left. No sound is coded again. If H is not the same **byte for byte** on both sides, one
HEAD is kept, and every unit that came with another H gets new checks. The source lists of PROGRAMME
(6.4) and the SOURCE blocks that point into them must agree too. The values of a DIGEST (5.8) stay
right in a unit that is copied; a unit that is coded again gets new ones.

**What PROGRAMME says of the result.**

- *Measurements* (6.3) are those of a whole signal. After a cut or a join they are no longer
  right, even if both sides had the same ones: they are made again on the result, or left out.
- *The dialogue level stated by the source* (6.3, kind 5) is no measurement, and is never made again. A
  cut keeps it. A join keeps it in a presentation if both sides state the same, and leaves it out if they
  differ or if only one states it.
- *Gain sequences* (6.3, 9a) need nothing after a cut: each unit states where its gains stand. A unit that is
  cut and coded again states them at its new start. A join keeps them only if each presentation has
  the same ones on both sides, with the same numbers, strengths and labels. Otherwise it leaves them all
  out, in PROGRAMME and in the units. A program may first number them alike.
- *`start`* is the time of sample 0. A cut that removes the first n samples adds n to it. A join
  keeps that of the first side: the picture clock of the other side is lost, unless it goes on from
  there. A program that finds a jump says so.
- *`level`* of a presentation follows the rules given below for that of the stream, each presentation
  on its own.
- *`tool`* is that of the first side, or the program that joins.

**Levels.** Two sides that claim levels may claim different ones: the result claims the higher
one, or one above. If a side claims none, the result claims none either, unless the
program has read that side through and found it within a level, which then counts as its claim. Joining is no reason to
refuse a stream without a level, even one beyond every level: it is for the player to decide (section 10).

The bounds hold for the result too. A cut alone can break them: a curve under way at the
start of a unit begins to count when that unit becomes the first one (section 10), and may be one too many.
Two sides may each
meet the bounds in one second (units, events, curves) and break them together. The
program that joins counts all three over the second before and after the join. If there
are too many units, it may code short neighbouring ones again as one, but only if one unit can
state exactly the same metadata. Across the join it often cannot: a unit gives a state at its
start only, so a jump at the join has no place inside it, and the pieces of two cut curves
of one property would overlap. Otherwise the program claims a higher level or none, which changes H,
or refuses the join. A decoder may not notice events and curves in
excess across two units (section 10): it is for the program that joins to look. It counts for the
level of each presentation too. If one is broken, that presentation claims a higher level or none, which
does not change H.

**Source data at file level.** The result has one place for it, before its first unit: that of the
first side stays there. That of the second side goes into the first unit after the join: after its
sounds and before its other SOURCE blocks, in the same order, with a delay of 0. The blocks of one
source may be left out if the first side has the same ones at file level, byte for byte and in the
same order, and no SOURCE block of that source in its units: they would say nothing new. That unit is
larger then, which counts for `largest_unit` and for the level.

**Metadata.** The state written in the first unit after the join holds (7.2). If the
MOTION of that unit is damaged, a player cannot know that there was a join, and goes on with
the ramps of the other side for one unit. Curves that the join cuts keep their
fields, so that every sample kept has the value it had:

| | Before the join | After the join |
|---|---|---|
| a curve is cut if | `begin + duration` is K or more in the last unit | `begin` is negative in the first unit |
| it is written | in every unit that it touches, up to the join | in every unit that it touches, from the join on |
| the base has the value of the curve | at its start only: its end point is not kept, even if it falls on the first sample of the other side | at its end only |
| overlap | looked for in each unit alone | the same |
| `deviation` | unchanged: it may be too large for the part that is kept, never too small | the same |

A curve cut at both ends has neither value to share with the base. No decoder needs
to know that there is a join.

## 13. Open points

- **B-1** The figures of the levels (section 10), after a measurement on ARM.
  That measurement also decides whether the adaptive filters stay. To check on
  real streams: 250 events per second, 65536 bytes of PROGRAMME, and a film with
  three languages or more, whose elements all count against M for the level of HEAD.
  Versions that share nothing (LA-M) count in full there; the level of a presentation
  counts only what it needs.
- **B-2** step_size and block_size at 44.1, 88.2, 96, 176.4 and 192 kHz.
  Version 1 has only been measured at 48 kHz.
- **B-3** 32-bit samples (CQ-2, a SHOULD).
- **B-5** Gains for a part of a presentation (LD-2c): the scopes of 6.3 other than 0.
- **B-8** The review of curves (OP-2a).
- **B-9** The meaning of zones, content and scalars for production masters,
  of which the corpus holds none.
- **B-11** Trims and static downmix of the author (SM-4, FI-4). They are carried in SOURCE
  only, so nothing yet states the trims that `no_trim` (7.1) exempts an object from. The
  shape of native fields, at the end of a presentation, is agreed in
  [PROPOSALS.md](PROPOSALS.md#b-11-trims-and-downmix-of-the-author). They are not part of
  the format: they wait for the review of OP-2a, and for a master that has trims.

## Licence

Apache-2.0, see [LICENSE](LICENSE).
