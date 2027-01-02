# OPY: technical guide

*[Version française](GUIDE.fr.md)*

OPY stores spatial sound without loss: fixed
channels, moving objects and ambisonic components, with their motion, languages and
presentations.

- **Part 1** explains the format in a few minutes.
- **Part 2** gives everything needed to write a decoder, and **part 3** what an encoder adds.
- **Part 4** says how to test an implementation.

This guide describes version 1, as of 2026-12-28. The authority is
[BITSTREAM.md](BITSTREAM.md): if the two disagree, it is right. A later version may not read
the files of this one, and the number goes up whenever that happens, except for a new level (2.11). Files of version 0, the
drafts up to 2026-12-25, are refused for their version and have to be encoded again.

---

# Part 1. The format in brief

## 1.1 What a stream holds

An **element** is one mono signal of 24-bit samples: a loudspeaker channel, an object or an
ambisonic component. A stream has 1 to 255 of them. They are never mixed together: a
separate renderer turns them into loudspeaker or headphone signals. No renderer is part of
the format yet.

```
file   "OPY1" | HEAD | PROGRAMME | SOURCE… | UNIT 0 | UNIT 1 | UNIT 2 | …
                 │       │                     │
                 │       │                     └─ about half a second of every element, decodes alone
                 │       └─ names, languages, presentations, loudness, grids
                 └─ sample rate, sizes, number of elements, filters, level

UNIT   position, length | AUDIO × number of elements | MOTION | CURVES | SOURCE… | DIGEST | crc32
```

| Block | Role | A sample decoder | A simple player |
|---|---|---|---|
| HEAD | coding parameters | reads | reads |
| PROGRAMME | description of the elements and presentations | skips | reads |
| UNIT | container for one slice of time | reads | reads |
| AUDIO | samples of one element | reads | reads |
| MOTION | position, gain, size… as jumps and linear ramps | skips | reads |
| CURVES | optional smooth paths that replace some ramps | skips | skips |
| SOURCE | metadata of the original format, kept as opaque bytes | skips | skips |
| DIGEST | crc32 of the decoded samples | if it verifies | if it verifies |

## 1.2 The ideas that shape it

- **Every unit stands alone.** All decoder state is reset at the start of a unit, and
  MOTION states every value in force. To seek, jump to a unit and decode it.
- **Everything is an integer.** Two correct decoders give the same bits. Only the final
  conversion of a gain from dB uses real numbers.
- **Unknown data can be skipped.** Each block has a type and a length. A decoder skips an
  unknown *even* type and refuses an unknown *odd* type. Records have a length too, so
  fields can be added at their end.
- **A unit belongs to its header.** Its checks start from bytes of HEAD, so a unit pasted
  after another stream's header is refused instead of being decoded wrongly.
- **Metadata keeps the codes of its source.** A position is stored as the original integer
  and its denominator, so nothing is rounded.

## 1.3 How a sample is coded

```
          other elements, same instant      32 past samples      0 to 4 adaptive filters
                      │                           │                       │
                      ▼                           ▼                       ▼
prediction P =   weighted mix        +     linear prediction   +    LMS corrections
                                                                          │
x − P, in multiples of 2^step ──► symbol + plain bits ──► rANS coder, with fixed tables
```

The *step* is the number of low bits that are zero, tracked for each 160 samples: many
sources use fewer than 24 bits. Each of these pieces also states a *law*, which selects the table that
codes it. The coded values can be read without any prediction, so a decoder can read them all first.
The coefficients change every B samples, usually 100 ms.

On 42 two-minute extracts from 14 films, the project measured 15.6 % less than FLAC -8
applied to each element, 16.7 % less with three adaptive filters, and 10.6 % less without
prediction between elements (REQUIREMENTS.md, LL-M). That was with an earlier coding of the residuals.
In a later trial, on 42 windows of 20 s from 14 films, the present one is 0.13 % smaller than that
one, and decodes 2 to 3 times as fast without adaptive filters (PROPOSALS.md, B-13).

---

# Part 2. Writing a decoder

**Invalid** means: stop with an error and do not output the unit concerned. A decoder only
checks the blocks that it reads. Section 2.12 gives the one exception, for players that go
on after damage.

## 2.1 Conventions

- Signed 64-bit integers are enough, except where a wrap is stated.
- `>>` is an arithmetic shift (towards minus infinity). `/` truncates towards zero.
  `floor(a / b)` is one exact operation, rounded towards minus infinity.
- `clamp(v, a, b)` includes both bounds. `bitlen(v)` is the number of bits without leading
  zeros, and `bitlen(0)` = 0.

| Type | Coding |
|---|---|
| `u8` `u16` `u32` | fixed size, little-endian |
| `uv` | unsigned, 7 bits per byte, least significant group first, bit 7 set on every byte but the last. At most 9 bytes, longer is invalid. Leading zero groups are allowed: `80 00` is 0 |
| `sv` | signed v, as the `uv` of 2v if v ≥ 0, −2v − 1 otherwise |
| `str` | `uv` byte count, then UTF-8. Anything else is invalid |

| Check | Definition | Of "123456789" |
|---|---|---|
| `crc16` | polynomial 0x1021, initial value 0xFFFF, most significant bit first, no reflection, no final XOR | 0x29B1 |
| `crc16 from s` | the same with initial value s | |
| `crc32` | IEEE 802.3, reflected, initial value and final XOR 0xFFFFFFFF (zlib) | 0xCBF43926 |

A field or structure that does not fit in what holds it is invalid.

## 2.2 Blocks

The file is `4F 50 59 31` ("OPY1"), then blocks:

| Field | Type | |
|---|---|---|
| type | uv | |
| length | uv | bytes of the payload |
| payload | bytes | |
| check | u16, or u32 for a UNIT | covers type, length and payload |

The check starts from a value that depends on where the block is:

| Block | Check |
|---|---|
| HEAD, PROGRAMME, SOURCE and skipped blocks outside units | `crc16` |
| UNIT | `crc32(H ‖ type ‖ length ‖ payload)`, H being defined in 2.3 |
| any block inside a UNIT | `crc16 from fields_check`, see 2.4 |

| Type | Name | Where |
|---|---|---|
| 1 | HEAD | first block of the file, once |
| 2 | PROGRAMME | at most once, between HEAD and the first UNIT |
| 3 | UNIT | file |
| 5 | AUDIO | UNIT, exactly once per element |
| 4 | MOTION | UNIT, at most once, after every AUDIO |
| 6 | CURVES | UNIT, at most once, after MOTION, which it requires |
| 10 | SOURCE | between HEAD and the first UNIT, or in a UNIT after every AUDIO |
| 14 | DIGEST | UNIT, at most once, after every AUDIO |
| 16 | GAINS | UNIT, at most once, after every AUDIO; gains for listeners who want less dynamic range (section 9a of BITSTREAM.md): a player that does not offer them ignores what it holds |

- After HEAD, skip an unknown even type wherever it stands. An unknown odd type is invalid.
- A known type in the wrong place, or too many times, is invalid.
- A wrong check is invalid, whatever the type. A decoder that jumps to a later unit need
  not verify the blocks it passes.
- Ignore bytes left at the end of a payload after the known fields. UNIT, AUDIO and SOURCE
  are exceptions: their content runs to the end.

## 2.3 HEAD

| Field | Type | Allowed | |
|---|---|---|---|
| version | u8 | 1 | |
| tools | uv | bit 0 only | bit 0: prediction between elements is used |
| sample_rate | uv | 8000 to 192000 | Hz |
| bit_depth | uv | 24 | |
| unit_size | uv | 1 to 960000 | **U**, most samples in a unit |
| block_size | uv | 64 to 65536 | **B**, samples per prediction block |
| step_size | uv | 160 | |
| total | uv | 0 to 2^40 | **N**, samples per element in the file; 0: not stated |
| largest_unit | uv | any | bytes of the largest whole UNIT block; 0: not stated |
| elements | uv | 1 to 255 | **M** |
| coding_group | uv × M | 0 to M − 1 | an element may only refer to elements of its group |
| stages | uv | 0 to 4 | number of adaptive filters |
| taps, rate | (uv, uv) × stages | 1 to 1024, 1 to 65535 | |
| level | uv | 0 to 3 | see 2.11; 0: none. If the payload ends before it: 0 |

Any other value is invalid. A decoder built without prediction between elements reads
`tools` right after `version`, and refuses the stream with an error of its own if bit 0 is
set. The `check` of HEAD comes before both: a damaged HEAD is reported as damaged. A UNIT block larger than a stated `largest_unit` is invalid.

**H** is the payload of HEAD as written, without the bytes of `total` and `largest_unit`,
and including any unknown fields at the end. Use the bytes, not the values: `80 00` and `00`
give different H.

Usual values at 48 kHz: U = 24000 (half a second), B = 4800 (100 ms).

## 2.4 UNIT

| Field | Type | |
|---|---|---|
| index | uv | unit number |
| start | uv | position of its first sample in the stream |
| count | uv | **K**, samples in this unit: 1 to U |
| step_phase | uv | **F**, 0 to 159 |
| fields_check | u16 | `crc16 from crc16(H)` of the four fields above, as written |
| blocks | | every AUDIO, then MOTION, CURVES, SOURCE and DIGEST under the rules of 2.2 |

- `start + count` is at most 2^40. A wrong `fields_check` is invalid even if `check` is right.
- **In a file**, `index` and `start` begin at 0, `index` goes up by one, and each unit starts
  where the one before ends. If N ≠ 0, the counts add up to exactly N: a unit that goes beyond is
  invalid, and so is a file that ends before, though its units remain valid. If N = 0, the file ends
  after a whole unit and has at least one. In a container, a track may begin,
  jump and end anywhere (2.14).
- The AUDIO blocks are in **decoding order**, which may change from unit to unit.
- To play some elements only, skip the coding groups that hold none of them, and in a
  group the blocks after the last element needed. If bit 0 of `tools` is clear, skip every
  element not needed. The data of a skipped block is not examined.

## 2.5 AUDIO

The payload is the element index (`uv`, 0 to M − 1), then coded data to the end. It gives K
signed 24-bit samples x[0] … x[K−1]. Every state below is reset for each AUDIO block.

Empty coded data gives silence. Otherwise it is the length of the first part in bytes (`uv`, more
than there are is invalid), the first part, then the second part, which is the rest:

```
first part, binary decoder:    the steps of all pieces
                               the law of each piece whose step is not -1
                               the coefficients of each prediction block that has some
second part, table decoder:    one value v for each sample of those pieces

for each prediction block, for each sample:  predict, turn v into the sample, update the filters
```

The values need no prediction: read them before, or as you go. If every step is −1, all samples are 0
and nothing more is read.

### Binary decoder

It reads the first part. `code` and `range` are unsigned 32 bits, wrapping. Past the end of the part,
read zero bytes. An empty first part is legal. Leftover bytes in it are not an error.

```
start:    range = 0xFFFFFFFF;  code = next 4 bytes, first byte most significant

renorm:   while range < 2^24:  range = range << 8;  code = (code << 8) | next byte

bit(P):   m = (range >> 16) * P                  # P / 65536 is the probability of a 1
          if code < m:  range = m;                 b = 1
          else:         code -= m;  range -= m;    b = 0
          renorm;  return b

raw(n):   range = range >> n                     # 1 <= n <= 16
          v = min(code / range, 2^n - 1);  code -= v * range
          renorm;  return v
```

### Adaptive models

A model is a pair (a, b) of 16-bit probabilities, both 32768 at the start unless stated.

```
value(m)      = (a + b) >> 1
update(m, 1):   v = v + ((65535 - v) >> r)       # r = 4 for a, r = 7 for b
update(m, 0):   v = v - (v >> r)

abit(m):      b = bit(clamp(value(m), 48, 65488));  update(m, b);  return b

number(E):    # signed integer; E is an array of 26 models
    k = 0;  while k < 24 and abit(E[k]) = 1:  k = k + 1
    if k > 16:       h = raw(k - 16);  r = (h << 16) | raw(16)
    else if k > 0:   r = raw(k)
    else:            r = 0
    v = 2^k + r - 1
    if v = 0:  return 0
    return -v if abit(E[25]) = 1, else v
```

### Steps

The unit is cut at F, F + 160, F + 320… The first piece is 0 to F − 1 (absent if F = 0) and
the last ends at K − 1. If K ≤ F there is a single piece. `step` is the number of low bits
at zero, or −1 if the whole piece is zero.

```
Same: 25 models;   S: 25 rows of 32 models;   prev = 0

for each piece:
    if abit(Same[prev]) = 0:
        k = 1;  5 times:  k = 2k + abit(S[prev][k])
        prev = k - 32;  if prev > 24: invalid
    step = prev - 1
```

### Coefficients

Prediction blocks are cut every B samples **from 0**, independently of F; the last may be
shorter. They come block after block at the end of the first part, after the laws. If at least one
sample of the block lies in a piece whose step is not −1, read:

```
Keep: 1 model;   C: 4 arrays of 26 models;   W: 26 models;   Ref: 2 models
own = [], cross = {} at the start of the unit;  units of 1/1024

if abit(Keep) = 0:
    p = [0, 4, 8, 12, 16, 20, 24, 32][raw(3)]
    before = references in cross;  empty own and cross
    for i = 0 .. p-1:
        own[i] = number(C[c])        # c = 0 if i < 2;  1 if i < 6;  2 if i < 14;  else 3
    if bit 0 of tools is set:
        for each element j of the same coding group already decoded in this unit, in decoding order:
            if abit(Ref[1 if j in before, else 0]) = 1:  cross[j] = number(W)
```

Otherwise, and when `Keep` gives 1, the previous coefficients stay. A reference of weight 0
is still in `cross`.

### Prediction

```
mix(t) = clamp((512 + sum over cross of weight * x_ref[t]) >> 10, -2^25, 2^25)
d(t)   = x[t] - mix(t) for t >= 0,   0 for t < 0

step = -1:   x[t] = 0;  every filter learns (0, 0);  read nothing
otherwise:
    q1   = clamp(((512 + sum for i < p of own[i] * d(t-1-i)) >> 10) + mix(t), -2^25, 2^25)
    f[s] = output of filter s, for each s
    P    = clamp(q1 + sum of f[s], -2^23, 2^23 - 1)
    x[t] = sample(v[t], P, step)          # v[t]: value read from the second part
    r    = x[t] - q1
    for each filter s, in order:  e = r - f[s];  filter s learns (r, e);  r = e
```

**Trap:** `d` uses the weights of the *current* block for past samples too. When `cross`
changes, recompute the last 32 values of `d`.

### Adaptive filters

A filter of n taps and rate mu has weights w (signed 32 bits), inputs h (h[0] the oldest)
and an energy E (64 bits). All are zero at the start of the unit, and carry over from block
to block.

```
output:   s = sum of w[k] * h[k]                                  (64 bits, wrapping)
          clamp((s + 2^23) >> 24, -2^25, 2^25)                    (this addition wraps too)

learn (v, e):
    v  = clamp(v, -2^25, 2^25)
    T  = E + v*v + 65536;   nb = bitlen(T);   m = T >> (nb - 16)
    g  = (e * mu * 65536) / m                                     (towards zero)
    sh = nb - 8
    o  = max(0, bitlen(max(|g|, 1)) - 30);   g = g >> o;   sh = sh - o
    if g != 0 and sh > 0:
        for each k:  w[k] += (g * h[k] + 2^(sh-1)) >> sh          (w wraps on 32 bits)
    E  = E + v*v - h[0]*h[0]
    drop h[0], shift, h[n-1] = v
```

### Laws

Each piece whose step is not −1 has a law, which says how its values are coded: a scale, 0 to 99
(four for each doubling of the values), and a shape, 0 to 2. They follow the steps in the first part.

- `E`: 26 models. Both probabilities of `E[i]` start at value i of the table `scale`.
- `H[3][2]`: models. Those of `H[h][i]` start at value 2h + i of the table `shape`.
- T is the table of `residual` that the law selects.

```
law():                                              # scale = 30, shape = 0 before the first piece
    scale = scale + number(E);          if scale < 0 or scale > 99:  invalid
    h = shape;  shape = 0
    while shape < 2 and abit(H[h][shape]) = 1:  shape = shape + 1

T = 3 * (scale if scale < 24, else 24 + ((scale - 10) & 3)) + shape
```

### Values

The second part is read from both ends, over all the pieces that have a law, in the order of the samples.

- From the start come **words** of 16 bits, least significant byte first.
- From the end come **plain bits**: the least significant bit of the last byte first, then up that
  byte, then the byte before.
- Bits and bytes beyond the other end are zero. The two may overlap in damaged data, which is no
  error by itself. Ignore bytes left between them.

F[T][0..63] are the frequencies of table T, and C[T][y] is the sum of those before y.

```
start:     for i = 0, 1:  low = word();  R[i] = (word() << 16) | low
           n = 0                                    # values read since the start of the unit

plain(c):  the next c plain bits, the first one least significant

value(scale, T):
    i = n & 1;  n = n + 1
    slot = R[i] & 4095
    y = the symbol for which  C[T][y] <= slot < C[T][y] + F[T][y]
    R[i] = F[T][y] * (R[i] >> 12) + slot - C[T][y]
    if R[i] < 2^16:  R[i] = (R[i] << 16) | word()   # once at most, even if it stays below
    if y = 63:                                      # escape
        c = plain(5);  if c > 26:  invalid
        y = plain(c)
    if scale < 10:                                  # 0, 1, -1, 2, -2...
        return (y + 1) >> 1 if y is odd, else -(y >> 1)
    k = (scale - 10) >> 2
    v = (y << k) | plain(k)                         # up to 48 bits
    if v != 0 and plain(1) = 1:  v = -v
    return v
```

### From a value to a sample

v is the distance from the prediction, in steps, positive on the side to which the prediction leans.

```
sample(v, P, s):                                    # s = step, 0 to 23
    half = 2^(s-1) if s > 0, else 0
    pq = (P + half) >> s
    if P < (pq << s):  v = -v
    x = (pq + v) << s
    if x < -2^23 or x > 2^23 - 1:  invalid
    return x
```

A v of 2^26 or more in size is invalid. Check it before calling `sample`, whose shift could wrap.

### Tables

[tables/v1.txt](tables/v1.txt) is normative, and a decoder needs it: `residual` was learned from real
sound and follows no formula. It has one table per line: its name, then its values.

| Table | Values | crc32, values as 32-bit little-endian integers |
|---|---|---|
| `residual` | 84 tables of 64 frequencies, one after the other; each adds up to 4096 | 0xAB0D48A3 |
| `scale` | 9775, 15941, 14835, 24562, 351, 1598, 32768 (19 times), 35851 | 0x592D7DDC |
| `shape` | 7572, 9921, 57167, 844, 51235, 57722 | 0x5EE762EC |

## 2.6 DIGEST

`method` (`uv`), then for method 0 one `u32` per element, in index order: the crc32 of its
samples in this unit, each as a signed 32-bit little-endian integer. The samples 1, −1,
8388607 give 0xB297FDB3. Ignore a block with another method.

A decoder that verifies, or that goes on after damage, compares the elements that it decodes;
any other may. If the UNIT `check` is right and a value differs, the encoder or the decoder is
at fault: treat the unit as invalid, with an error of its own that names the unit and the
element.

## 2.7 PROGRAMME

Not needed to decode samples. A file with a MOTION, SOURCE or GAINS block must have one.
The block types are enough to see it, so a reader of whole files refuses a file without it, even if it
only decodes samples. A decoder that is given units alone, by a container, cannot tell and decodes them.

| Field | Type | |
|---|---|---|
| tool | str | program that wrote the stream |
| start | sv | sample of the picture clock at which sample 0 plays |
| fps_num, fps_den | uv, uv | frame rate; 0 and 0 if unknown, a single 0 is invalid |
| grids | uv count, then each | |
| elements | M times, no count | in index order |
| groups | uv count, then each | |
| presentations | uv count, then each | the first is the default. Without any, play every element |
| sources | uv count, then each | |

**Each** grid, element, group, presentation and source is preceded by its length in bytes
(`uv`). An index that names no element or no grid is invalid.

**Grid**: what metadata codes are worth. A value is exactly `code / denominator`.

| Field | Type | |
|---|---|---|
| system | uv | 0: room, Cartesian; 1: around the listener, polar; others invalid |
| d_pos | uv × 3 | denominators of the coordinates |
| d_size, d_gain, d_scalar | uv × 3 | of size, of gain in dB, and of importance, screen, depth, decorrelation and divergence |

- Cartesian: x −1 left to 1 right, y −1 back to 1 front, z −1 floor, 0 ears, 1 ceiling.
- Polar: azimuth in turns (0 in front, positive to the right), elevation in turns (positive
  upwards), distance (1.0 is the reference).
- Denominators are 1 to 2^24. The absolute value of a coordinate or size is below 2, that
  of a gain in dB below 128; anything else is invalid. `d_scalar` values are not bounded.

**Element**

| Field | Type | |
|---|---|---|
| kind | uv | 0 fixed channel, 1 object, 2 ambisonic component; others invalid |
| grid | uv | index of a grid |
| name | str | may be empty |
| *kind 0:* label | uv | |
| *kind 0:* has_pose, [azimuth, elevation] | uv, [sv, sv] | 0 or 1; angles only if 1, in 1/100 degree, directions as in a polar grid |
| *kind 2:* order, component, norm | uv × 3 | ACN number, order² to order² + 2·order; 0 SN3D, 1 N3D, others invalid |

Labels: 0 L, 1 R, 2 C, 3 LFE, 4 Ls, 5 Rs, 6 Tfl, 7 Tfr, 8 Tsl, 9 Tsr, 10 Tbl, 11 Tbr,
12 Lsc, 13 Rsc (both in front, between C and L or R), 14 Lb, 15 Rb, 16 Cb, 17 Tc, 18 Lsd,
19 Rsd, 20 Lw, 21 Rw, 22 Tfc, 23 LFE2, 25 Lh, 26 Rh, 27 Ch, 28 Lhs, 29 Rhs, 255 unknown.
Read any other label, 24 included, as 255.

**Group**: role (`uv`: 0 unstated, 1 dialogue, 2 music and effects, 3 audio description,
4 commentary; others read as 0), language (`str`), name (`str`), lowest and highest gain that
a listener may apply (`sv`, `sv`, 1/4 dB, lowest above highest is invalid), number of
elements (`uv`), indices (`uv` each).

**Presentation**: name (`str`), language (`str`), number of elements (`uv`), indices of
every element that it plays (`uv` each), number of measurements (`uv`), each as kind (`uv`)
and value (`sv`, 1/100), then `level` (`uv`, 0 to 3, 0 if absent, see 2.11). Kinds:
0 integrated loudness (LKFS), 1 dialogue-gated loudness (LKFS), 2 loudness range (LU),
3 true peak (dBTP), 5 dialogue level stated by the source (LKFS): copied, not measured, so
kind 1 goes first if both are there. Of several of kind 5, the first one counts. Ignore others, 4
included. Then, if anything is left, the number of its gain sequences (`uv`) and, for each, its
length (`uv`), number (`uv`), strength (`uv`), scope (`uv`) and label (`str`): see sections 6.3 and
9a of BITSTREAM.md.

An element listed twice in a group or a presentation is invalid. Languages are BCP 47 tags,
or empty; a decoder never refuses a malformed one.

**Source**: format (`str`), flags (`uv`: bit 0, its audio was lossy; bit 1, its samples were
rounded before coding; ignore others), number of channels (`uv`), then for each channel the
element that holds it (`uv`). The same element may appear several times.

## 2.8 MOTION

A count (`uv`) of records, at most one per element:

| Field | Type | |
|---|---|---|
| element | uv | below M |
| length | uv | bytes of the rest of the record; ignore those left at its end |
| state | uv byte count, then its content | values just before the first sample of the unit |
| events | uv count, then each | in time order |

An element without a record, or in a unit without MOTION, has the default values for the
whole unit.

**Event**: length in bytes (`uv`), delay in samples since the previous event of the element or,
for the first, since the start of the unit (`uv`), `ramp` in samples (`uv`, at most 2^28), `mask`
(`uv`), then the value of each property in `mask`, lowest bit first. Events fall on samples below
K. Several may fall on the same sample and apply in order. Skip values of unknown bits, which
come last, by the length.

| Bit | Property | Value | Ramps | Default |
|---|---|---|---|---|
| 0 | position | sv × 3 | yes | 0, 0, 0; polar: distance 1.0 |
| 1 | gain | uv: 0 is silence, otherwise 1 + the dB code mapped as in `sv` | yes | 0 dB |
| 2 | size | uv × 3 | yes | 0, 0, 0 |
| 3 | active | uv, 0 or 1 | no | 1 |
| 4 | importance | uv | no | d_scalar (1.0) |
| 5 | snap | uv, 0 or 1 | no | 0 |
| 6 | zones | uv, code of the source | no | 0 |
| 7, 8, 9, 10 | screen, depth, decorrelation, divergence | uv each | no | 0 |
| 11 | content | uv: bit 0 dialogue, bit 1 music | no | 0 |
| 12 | no_trim | uv, 0 or 1 | no | 0 |

A flag (bits 3, 5, 12) other than 0 or 1 is invalid. A property in the event starts a new ramp
from the value *it has reached* to the value given; `ramp` = 0 is a jump. A property not in the
event is untouched, and a ramp under way goes on. Properties that do not ramp change at once.

**State**: `mask` (`uv`), `ramping` (`uv`: each of its bits is also in `mask`, and bits 3 to 12 are
0), then for each bit of `mask`, lowest first:

1. the target value, as in an event;
2. if it is ramping: elapsed samples (`uv`), total samples (`uv`, 1 to 2^28, above elapsed),
   and the starting value in fixed point: `sv` × 3 for position and size, level (`sv`) and fade
   (`uv`, at most 2^30) for gain. At sample t of the unit, tau is elapsed + t.

Properties not in `mask` have their default. Always take the state written, even if it
differs from the end of the previous unit: there may have been a join. It is not an event.
Skip values of unknown bits, which come last, by the byte count.

**Fixed point**: 2^30 is 1.0 for coordinates, sizes and fades, one turn for an azimuth, and
256 dB for a gain level. A code c of denominator D becomes `floor((c * 2^31 + D) / (2D))`;
for a gain, replace D by 256 D. A fixed-point value written in the stream must be below 2^31 in
absolute value.

**Value of a ramp** of L samples, tau samples after its start:

```
value(tau) = from + floor(((to - from) * tau * 2 + L) / (2L))     0 <= tau < L
value(tau) = to                                                   tau >= L
```

At the sample of an event, tau is 0. A ramp is still at the value that it starts from. After a jump,
or for a property that does not ramp, that sample already has the new value.

- **Azimuth** is not reduced during a ramp, so a target may be a turn away. When the ramp
  ends or a new one starts, bring it back to −1/2 (included) … 1/2 (excluded).
- **Gain** is a pair, level and fade. Amplitude = `10^(level * 256 / 2^30 / 20) * fade / 2^30`,
  in real numbers. Level and fade ramp together:
  - towards a dB value, the level goes to it and the fade to 2^30. If the fade is 0 at the
    start, the level takes its target at once. Apply this to a state read as ramping too;
  - towards silence, the level stays during the ramp and the fade goes to 0;
  - at rest in silence, once the ramp has ended or after a jump, the level is 0.

A player may evaluate ramps once per audio block, in floating point. Conformance tests
compare the exact law.

## 2.9 CURVES

Optional: a player that skips this block follows the ramps of MOTION. A count (`uv`) of curves,
ordered by element, then property, then `begin`, each preceded by its length (`uv`):

| Field | Type | |
|---|---|---|
| element, property | uv, uv | 0 position, 1 gain, 2 size |
| begin | sv | from the start of the unit; negative if it began earlier |
| duration | uv | L, 1 to 2^28 |
| deviation | uv | largest gap from the base ramps, in 1/1024 of 1.0, a turn or 256 dB; information only |
| path | uv | 1 straight line, 2 cubic Bezier |
| P0, P3, then P1, P2 if path = 2 | sv | in this order; fixed point; 3 values each, 1 for gain |
| progress | uv | |
| x1, y1, x2, y2 | u16 × 4 | only if progress = 15 |

| Progress | x1, y1, x2, y2 (1/65535) |
|---|---|
| 0 linear | none, s = w |
| 1 slow start | 27525, 0, 65535, 65535 |
| 2 slow end | 0, 0, 38010, 65535 |
| 3 slow start and end | 27525, 0, 38010, 65535 |
| 15 free | in the stream |

From `begin` to `begin + L − 1` the curve replaces the base value, which goes on underneath: an
event always starts from the *base* value. A gain curve acts on the level only. A curve touches
its unit (`begin` < K and `begin + L` > 0) and is written again in every unit that it touches.
Curves out of order, outside the unit, or overlapping for one property of one element are
invalid. Ignore a curve with an unknown property, path or progress, but still check its order, its place and
  that it does not overlap. Ignore bytes left at the end of a curve.

```
mixto(a, b, u) = a + (((b - a) * u + 2^29) >> 30)
bez(a, b, c, d, u):  e = mixto(a,b,u);  f = mixto(b,c,u);  g = mixto(c,d,u)
                     h = mixto(e,f,u);  i = mixto(f,g,u);  return mixto(h,i,u)
fix(k) = (k * 2^31 + 65535) / 131070

at tau = 0 the value is P0;  for 0 < tau < L:
    w = floor(tau * 2^30 / L)
    lo = 0;  for n = 29 down to 0:
                 if bez(0, fix(x1), fix(x2), 2^30, lo + 2^n) <= w:  lo = lo + 2^n
    s = bez(0, fix(y1), fix(y2), 2^30, lo)            (progress 0:  s = w)
    path 1:  mixto(P0, P3, s)          path 2:  bez(P0, P1, P2, P3, s)
```

Compute each coordinate alone, then reduce an azimuth to −1/2 … 1/2.

## 2.10 SOURCE

Source index (`uv`, in the list of PROGRAMME), tag (`str`, names the original format and
structure), delay in samples from the start of the unit (`uv`, below K; 0 outside units), then
opaque bytes to the end. A player ignores it. Tools keep the order of the blocks of one source.

## 2.11 Levels

A level bounds what a stream asks of a decoder, so that it knows before it starts whether it can
play to the end.

**The figures are provisional.** They have never been measured on a small device, such as an
embedded player. If measurements ask for others, they come either as a level 4, which leaves the
files of levels 1 to 3 as they are and which a decoder that does not know it refuses, or, if a
figure of these three levels changes, with a version 2, which decoders of version 1 refuse.

| Largest value allowed | 1 compact | 2 home | 3 production |
|---|---|---|---|
| elements M | 16 | 32 | 128 |
| sample_rate, Hz | 48000 | 96000 | 192000 |
| U | 1 s | 1 s | 1 s |
| M × U, samples | 768000 | 3072000 | 12288000 |
| elements of one coding group, if bit 0 of `tools` is set | 8 | 8 | 16 |
| references of an element in one prediction block | 4 | 4 | 8 |
| taps, all filters together | 1024 | 1024 | 1024 |
| units that begin in one second | 20 | 20 | 50 |
| bytes of a UNIT block (and `largest_unit`) | 3072000 | 12288000 | 49152000 |
| events of one element in one second | 250 | 250 | 1000 |
| curves of one property of one element that begin in one second | 50 | 50 | 200 |
| bytes of PROGRAMME and the SOURCE blocks before the first UNIT | 65536 | 65536 | 1048576 |

- Sizes in bytes are those of whole blocks, from type to check.
- "One second" is any run of `sample_rate` samples, or the whole stream if it is shorter. A curve counts once, where it begins; one
  that began before the first unit that holds it counts at the first sample of that unit. So a
  unit may hold one curve more than the bound: one that an earlier unit has already counted. A
  decoder may check each unit alone.
- A stream that goes beyond the level it claims is invalid.
- A decoder states the highest level it accepts and refuses higher ones before decoding.
- It refuses a stream without a level, unless it goes by the level of a presentation that it
  accepts (below), it has read it all through within its limits, or its user asked to try.
- **Level of a presentation**: it claims what playing that presentation alone takes.
  Elements, M × U, group size, references, events and curves are then counted over the
  elements it needs: those it plays plus, if bit 0 of `tools` is set, their whole coding
  groups. The other bounds stay those of the whole stream. A decoder that does not accept
  the level of HEAD, or finds none there, may go by this one if it accepts it, and then decodes nothing else. It checks only the level
  that it goes by. If it changes to another presentation, at the start of a unit, it counts the units
  per second afresh from there.

## 2.12 Damage

By default, a decoder gives the units before the first defect, then stops. **Stop here for a
first implementation.** The rest is for a player that is asked to go on.

**Damage or defect?** Damage is a wrong check, bytes that cannot be read as a block, or missing
data. Invalid content under right checks is a defect, and always stops the player. If the `check`
of a UNIT is right, any problem inside it is a defect. If it is wrong, nothing inside it stops
the player.

**Time never moves.** Lost sound is silence of the same length, up to the `start` of the next good
unit, or N at the end. If N is not stated, the sound ends at the last known length and the player
says that more may be missing.

**Order of work**: find the next unit; if its `check` is wrong, read its blocks one by one; list what
is missing; apply the table of effects.

### Which unit comes next

A UNIT is *known by its first fields* if `fields_check` is right, the fields are possible
(K from 1 to U, `start + count` ≤ 2^40, F ≤ 159), it does not start before the end of the last unit
used, its `index` is possible, and it does not go beyond N.

- **Possible index**: with g samples missing since the end of the last unit used, good or damaged, the number of missing
  units n satisfies ceil(g / U) ≤ n ≤ g. If a level is claimed, those n units must also have
  room under its bound on units per second (that of the presentation, for a player that goes by one), taken with the units found. A good unit
  with another `index` is a defect. The samples missing before a stated N follow the same rule.
- **Length of a damaged file block**: believe it only if the file ends just after it, or if one of
  these starts there: a UNIT with a right `check`, a UNIT known by its first fields, or a HEAD or
  PROGRAMME with a right check. Do not believe it if a UNIT known by its first fields *and* with a
  right `check` starts inside what was read as the type, the length and, if the damaged block is
  known by them, the first fields (after their first byte).
- **Otherwise search** for the next place where a UNIT is known by its first fields and has a right
  `check`. The damaged unit then extends to that place or to the end of the file, less 4 bytes.
  Other damaged units in between are lost, and their bytes count as a damaged block at its end.
- Before the first UNIT, while no PROGRAMME was read, a PROGRAMME with a right check counts
  as such a UNIT in both cases.
- Do not use a damaged unit if the next one starts before its end.

In a container, each packet is one unit, and there is nothing to search for.

### Inside a damaged unit

If `fields_check` is wrong, the whole unit is lost. Otherwise read its blocks in turn:

- A block with a wrong check gives nothing, not even its type. Believe its length only if a good
  block starts just after it, or if the unit ends there. But if a good block starts inside the bytes
  read as the type and length, after the first one, go on from that block. Failing both, the rest is
  lost.
- The **whole unit** is lost if no inner check shows where the damage is: the good blocks follow
  each other from the first one up to the `check` of the UNIT. They do if, 4 bytes after the last of
  them, the UNIT ends by its length, the file or packet ends, or something starts that is right only
  outside a unit: a UNIT with a right `check`, or with a right `fields_check` and possible fields
  (without regard to its place), or another block whose check is right from 0xFFFF.
- It is lost too if the good blocks break the order in a way that the damaged ones do not explain:
  an element repeated or ≥ M; a second MOTION, CURVES, DIGEST or GAINS; MOTION after CURVES; type 1 to 3 or
  an unknown odd type; AUDIO after MOTION, CURVES, SOURCE, DIGEST or GAINS; or one of these five with fewer
  damaged blocks before it than blocks that must stand there and do not (every AUDIO and, before
  CURVES, the MOTION).
- A block with a right check but invalid content, or beyond the level, is lost at a known place. For
  AUDIO, the element is silent and, if bit 0 of `tools` is set, so are those of its group that come
  later. A DIGEST with a right check that contradicts an element has the same effect.
- **Everything else that has no good block is lost at an unknown place**, even if a damaged block seems
  to be the right one: whole blocks may be missing without a trace. In particular, in a stream with a
  PROGRAMME, a damaged unit without a good MOTION has always lost its motion.

| Lost | Effect in that unit |
|---|---|
| AUDIO: no good block for an element | the element is silent and, if bit 0 of `tools` is set, so is its whole coding group |
| MOTION: no good block, in a stream with a PROGRAMME | go on from the end of the previous unit as if there were no event, without the curves |
| MOTION, if that of the previous unit was lost too, or there is none (after a seek) | every element is silent until a unit gives a state |
| CURVES | follow the base ramps |
| SOURCE, DIGEST | none |
| GAINS | for a listener who asked for them, the ramp under way goes on, then holds |
| first fields, or the whole unit | every element is silent, and its motion is lost |
| HEAD | nothing can be decoded |
| PROGRAMME | nothing plays, over the whole stream, though the samples can still be decoded |

If no PROGRAMME was found, any damage before the first UNIT may have been one. The exception is up
to 8 bytes of 0x80 or more just before that UNIT, as long as no unit needs a PROGRAMME.

The next good unit restores everything exactly. The decoder reports which elements and samples
were lost; it does not guess or fade.

## 2.13 Cuts and joins

Streams are cut and joined between units, and units may have any length, so a cut can fall on any
sample by coding one unit again.

- **Both sides must share** the sample rate, U, B, `tools`, elements, coding groups and filters; and
  in PROGRAMME the grids, elements, groups, presentations (apart from measurements, level stated
  by the source, gain sequences and levels), frame rate and, if SOURCE blocks point to them, the source lists.
- **Rewrite** `index` and `start` of the units that move, `total` and `largest_unit`. If the H of
  the two sides are not the same byte for byte, keep one HEAD and rewrite the checks of the units that
  came with the other.
- **Rewriting the checks of a unit** goes in this order: `fields_check`, the check of every block
  inside (they start from it), then `check`. The sound is not coded again.
- **PROGRAMME**: drop or redo the measurements. The level stated by the source (kind 5) is not one: a
  cut keeps it, a join keeps it only if both sides state the same. A join keeps the gain
  sequences only if each presentation has the same ones on both sides; else it removes them all, and their
  GAINS. Removing the first n samples adds n
  to `start`.
- **Levels**: claim the higher of the two, or none if one side claims none and was not read through
  and found within a level. Count units, events and
  curves again over the seconds around the join, and after a cut alone: a curve under way at the
  new start begins to count there. Do the same for each presentation.
  If there are too many units, short neighbouring ones may be coded again as one, but only if one unit
  can state exactly the same metadata. Otherwise, or if events or curves are over the bound, claim a higher
  level or none, or refuse the join. Another level in HEAD changes H:
  every unit made with another H gets new checks, on both sides if need be. The level of a
  presentation is not in H.
- **SOURCE at file level** of the second side goes into the first unit after the join, after its
  AUDIO blocks and before its other SOURCE blocks, with a delay of 0.
- **Curves cut by the join** keep their fields. They no longer meet the base ramps at the end that
  was cut off.

[BITSTREAM.md, section 12](BITSTREAM.md#12-cuts-and-joins) has the corner cases.

## 2.14 Transport

**Matroska** ([MATROSKA.md](MATROSKA.md)): the bytes before the first UNIT are the
`CodecPrivate`, and each UNIT is one Block, with the skippable blocks that follow it. Putting them
back together gives the `.opy` file byte for byte.

| Element | Value |
|---|---|
| `CodecID` | `A_OPY1` (provisional) |
| `TrackType`, `Channels` | 2; and always 2, which readers ignore |
| `SamplingFrequency`, `BitDepth` | those of HEAD |
| `DefaultDuration` | U × 10^9 / sample_rate, to the nearest nanosecond |
| Block | keyframe, no lacing, no `ContentEncodings`. `SimpleBlock` if K = U, otherwise `BlockGroup` with `BlockDuration` |
| Timestamp | (PROGRAMME `start` + UNIT `start`) / sample_rate, rounded to the nearest tick, 1 ms at most |

- A track may be cut anywhere between Blocks, or join parts with the same `CodecPrivate`: accept
  any first unit, a jump in `index`, and an early end.
- Play consecutive units end to end by counting samples. Go back to the timestamp only past a gap
  or overlap of more than 2 ms, or a drift of more than 20 ms.
- With a negative `start`, shift the other tracks later: Matroska has no negative time.

**IEC 61937** ([IEC61937.md](IEC61937.md)): a private encapsulation for a synchronous link between
two machines that both know it. It was tested in memory and on files, **never on a real link**.
Other equipment plays it as loud noise. The MP4 binding is not
written yet.

---

# Part 3. Writing an encoder

The coder is symmetrical: run the decoder of 2.5 with the samples known, and replace each read by
the matching write. All states then evolve in the same way.

## 3.1 Range encoder

```
start:     low = 0 (64 bits);  range = 0xFFFFFFFF;  held = 0;  n = 1;  out = []

shift:     if low < 0xFF000000 or low >= 2^32:
               c = low >> 32
               append (held + c) & 255 to out;  n - 1 times:  append (255 + c) & 255
               held = (low >> 24) & 255;  n = 0
           n = n + 1;  low = (low & 0x00FFFFFF) << 8

renorm:    while range < 2^24:  range = range << 8;  shift

put_bit(P, b):    m = (range >> 16) * P
                  if b = 1:  range = m      else:  low += m;  range -= m
                  renorm
put_raw(n, v):    range = range >> n;  low += v * range;  renorm

finish:    shift 5 times;  remove the first byte of out;  remove the zero bytes at its end
```

## 3.2 Inverse of the readers

- **number(v)**: m = |v| + 1, k = bitlen(m) − 1. Write k ones with E[0] … E[k−1], then a zero with
  E[k] if k < 24. Write m − 2^k in k raw bits (above 16 bits: k − 16 bits, then 16). If v ≠ 0, write
  the sign with E[25]. |v| is at most 2^25 − 2.
- **value of a sample**: v = (x >> s) − pq, with pq as in `sample`, negated if P < (pq << s).
- **symbol of a value**: for scale < 10, y = 2|v| − 1 if v > 0, else 2|v|. Otherwise y = |v| >> k, then the
  k low bits of |v| as plain bits, then a sign bit (1 if v < 0) if v ≠ 0. If y ≥ 63 or F[T][y] = 0, the symbol
  is 63, and these plain bits come first: c = bitlen(y) on 5 bits, then y on c bits.
- **step** of a piece: the number of zero bits at the bottom of the OR of its samples, or −1.

## 3.3 Writing the second part

Write the plain bits in the order in which they are read, lowest bit of each byte first, then reverse the
order of these bytes. The symbols are coded **from the last to the first**:

```
start:   R = [2^16, 2^16];  words = []
for each value, from the last to the first (i = its number, from 0; y, T = its symbol and table):
    r = R[i & 1];  f = F[T][y];  c = C[T][y]
    if r >= f * 2^20:  append r & 65535 to words;  r = r >> 16
    R[i & 1] = ((r / f) << 12) + (r mod f) + c
end:     R[0], R[1] (u32 each), the words in reverse order (u16 each), then the reversed plain bytes
```

The coded data of the AUDIO block is then the length of the first part (`uv`), the first part and this one.
For a silent element, write only the steps, or nothing at all. No byte may be added after the second part, which
is read from its end.

## 3.4 What an encoder must respect

- Units of U samples, except the last one and around a join. A usual U is half a second, or one second at an
  odd sample rate.
- If bit 0 of `tools` is set, all the elements of a coding group belong to the same presentations:
  muting a language then never requires decoding it.
- The state of MOTION is exactly the end of the previous unit, sample for sample. An element that
  is not at its defaults has a record in every unit.
- A target repeated during a ramp restarts it: write the event.
- Where a curve starts and ends, the base has the same value (azimuth modulo one turn) and a ramp
  starts or ends. A gain curve needs a fade of 2^30. Never fit a curve onto the ramps of a source.
- `total` is stated if it is known. To fill in `total` and `largest_unit` at the end, reserve their
  bytes with leading zero groups, then rewrite the check of HEAD.
- DIGEST should be written, from the samples given to the coder and not from a decoder.
- The level claimed is the lowest that the stream meets. It is part of H, so choose it first.
- Measurements are written for presentations of fixed channels only (ITU-R BS.1770-5, EBU Tech
  3342; details in BITSTREAM.md, 6.3).

## 3.5 Choices that work

None of this is normative: any choice gives a valid stream. The [encoder](encoder/) does as follows.

| Choice | Method |
|---|---|
| step_phase | try F = 0, 8, … 152; keep the one where the two halves of each 160-sample piece have the most similar number of zero low bits |
| own | for each order p, weighted least squares (Cholesky, slightly regularised), rounded to 1/1024; weight = inverse of the local error energy, over about 64 samples, the same over each 32 |
| cost of a candidate | ½ · n · log2(error energy / n) + Σ (2 · log2(\|c\| + 1) + 1.2) bits. The previous coefficients cost nothing |
| cross | start from every reference, after own prediction of all signals; drop the least useful one at a time; keep the cheapest set. Alternate with `own`, 3 rounds |
| law | try the scales around the one that the mean of \|v\| suggests, within 2, with the three shapes; keep the shortest |
| decoding order | search in groups of up to 8 elements, otherwise loudest first |
| groups | at most 8 elements, at most 4 references per block |
| filters | none (simple), 32 and 16 taps (medium), or 256, 32 and 16 (full), rate 330 |

A minimal encoder can write `tools` = 0, no filter, p = 0, F = 0, and one law for all pieces, such as scale 98
and shape 0. Its files are valid, only larger.

---

# Part 4. Testing

## 4.1 A whole file, byte by byte

[header-lowest.opy](vectors/v1/accepted/header-lowest.opy) has 62 bytes: one element, one sample,
8 kHz, no level. The sample is **−3532**.

```
4f505931                "OPY1"
01 14                   HEAD, 20 bytes
   01 00                version 1, tools 0
   c03e 18              8000 Hz, 24 bits
   01 40 a001           U = 1, B = 64, step_size = 160
   01 808080808000      total = 1; largest_unit = 0, with room reserved
   01 00 00 00          M = 1, group 0, no filter, level 0
   24 ae                check 0xAE24
03 1c                   UNIT, 28 bytes
   00 00 01 00          index 0, start 0, count 1, step_phase 0
   97 0a                fields_check 0x0A97
   05 12                AUDIO, 18 bytes
      00                element 0
      06                length of the first part
      f007a54e9757      step 2;  scale 44, shape 0;  Keep = 1, so no coefficients
      f0ec 0700         R[0] = 0x0007ECF0
      0000 0100         R[1] = 0x00010000
      01 73             plain bits, read from the 73
      d5 f0             check 0xF0D5, from 0x0A97
   c9 0d d8 3c          check 0x3CD80DC9, crc32 of H and of the block

H = 01 00 c03e 18 01 40 a001 01 00 00 00          crc16(H) = 0xE98C

T = 78;  slot = 0xCF0 = 3312, y = 3;  k = 8, plain(8) = 0x73, plain(1) = 1
v = -((3 << 8) | 0x73) = -883;  P = 0;  x = -883 << 2 = -3532
```

## 4.2 Order of work

1. Integers, checks, blocks, HEAD and UNIT: the file above.
2. Binary decoder, models, steps, laws, values: `accepted/silence`, then `plain.opy`.
3. Filters: `filters.opy`. Prediction between elements: `cross.opy`, then `cross-filters.opy`.
4. PROGRAMME and MOTION: the `base` lines of `accepted/`. Then CURVES: the `curves` lines.
5. Everything in `refused/`, then `damaged/` if the player goes on after damage.

The four files at the root of [vectors/v1/](vectors/v1/README.md) decode to the same samples. Their
FNV-1a 64 hash, over signed 32-bit little-endian samples, element after element, is
`3b594d833d77289a`.

## 4.3 Frequent mistakes

- The models of the laws start at the values of `scale` and `shape`, all others at 32768.
- The two states R take turns over the whole unit: n is not reset at each piece.
- The second part is found by the length of the first one, and its plain bits are read from the very last byte.
- Prediction blocks start at 0, step pieces at F.
- A piece of step −1 still makes the filters learn (0, 0).
- `d` is computed with the current weights, for past samples too.
- `/` truncates in the filter; `floor` and `>>` round down everywhere else.
- H is made of bytes as written, not of values encoded again.
- The checks inside a unit start from `fields_check`, not from 0xFFFF.
- The dB code of a gain is shifted by one: 0 is silence, 1 is 0 dB.
- Bound every size read from the file before reserving memory for it.

## 4.4 State of the project on 2026-12-26

| Subject | State |
|---|---|
| Blocks, HEAD, UNIT, AUDIO, DIGEST, PROGRAMME, MOTION, SOURCE | written by the encoder, read by the reference decoder |
| CURVES | read by the reference decoder; written only by test programs |
| `level` of a presentation | written by the encoder; the reference decoder goes by it if asked for a presentation |
| 24-bit samples only, measured at 48 kHz only | 32-bit samples and other rates are open points |
| Lossy mode, trims and downmix, MP4, reference renderer | not defined yet |

**Patents.** No guarantee is given that the format is free of patent claims, in particular for
prediction between elements, which can be left out (`tools` = 0). No lawyer has reviewed the
format. `opy-encode` uses that prediction by default; `--no-cross-prediction` turns it off. Read
the [notice](decoder/README.md#patent-notice) before distributing an implementation.

## Licence

Apache-2.0, see [LICENSE](LICENSE).
