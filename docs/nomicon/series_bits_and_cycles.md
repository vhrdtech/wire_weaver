---
level: nomicon
---

# Series: the bits and the cycles

The wire format's reference for `Series<T>` is in
[Encodings of the special types](../serdes/wire_format_encodings.md#seriest). What a codec choice, the store writer
and a prefix cost on a microcontroller is in
[What a series costs on a microcontroller](../serdes/series_cost.md). This page is the rest: a batch bit by bit, what
each coder is good at, how the encoder got fast, and the measurements behind the observe path.
[Everything `Series`](../articles/series.md) tells the story without the bits.

## The column layout, bit by bit

A `Series` is a count, the columns, and padding to the next byte:

```text
n:          UNib32 (nibble-aligned)     number of items; 0: nothing else follows
group(T):   the columns of T over all n items
padding:    zero bits to the next byte
```

The group of a type is written by its own rule, recursively: a struct is its fields' groups in declaration order
(an evolvable one first writes its field count, or its bit length when nested, so an older reader can skip what it
doesn't know); an enum is a tag run, then each variant's fields over only the items in that variant; `Option` is the
same with two variants. Columns come depth first, which lets a reader find every column's start in **one forward
pass** without a directory of offsets: the skim validates every code, records a cursor per column, and `iter()` then
steps all columns in parallel, zero-copy, without allocating.

Four `IvSample`s, `v` = 3300, 3301, 3301, 3299 mV as `U16` and `i` = 152 000, 152 002, 151 999, 152 001 µA as `I32`,
are 14 bytes against 33 for the smallest plain form:

```bits
head  0100              n = 4
head  0010              `IvSample` field count = 2
run   0001 0            `v.prefix` run: `Milli`, end
run   0010 0            `v.value` tag run: `U16`, end
head  01 01             `v.value` `U16` column: delta, packed
value 0000110011100100  3300
width 00010             block width 2
delta 10 00 11          +1 0 -2 (zigzag 2 0 3)
run   0010 0            `i.prefix` run: `Micro`, end
run   0110 0            `i.value` tag run: `I32`, end
head  01 01             `i.value` `I32` column: delta, packed
value 00000000000000100101000111000000  152000
width 000011            block width 3
delta 100 101 100       +2 -3 +2 (zigzag 4 5 4)
pad   00                padding
bytes 42 11 14 33 90 51 91 8a 00 04 a3 80 1c b0
```

The first values and the 4.5 bytes of count, runs and headers are paid once per batch: that is why 4 items are 2.4x
smaller and 100 items 7.7x. The full reference is [`Series<T>` in the wire format](../serdes/wire_format_encodings.md#seriest).

## Predictors and coders

### Predictors

A numeric column header is 4 bits: 2 for the predictor, 2 for the coder.

- **raw**: every value as it is (zigzag for signed types).
- **delta**: the segment's first value in full, then the zigzag of each difference to the previous value.
- **delta of delta**: the zigzag of the change of that difference. A regular clock becomes all zeros, a ramp after a
  step too; on a flat noisy signal it amplifies the noise (a second difference), so it's no universal win.

A **segment** starts at the first item and at every restart; the predictor state starts over there. The fourth
predictor code, `11`, is reserved as an escape for later column modes, so a new mode never changes what an existing
code means.

### Coders

- **prefix**: each residual in the variable-length delta code (`0` for zero, `10` + 7 bits, `110` + 9, ...).
- **packed**: blocks of 8 residuals, a width field (5 bits for 16-bit values, 6 for 32), then each residual at
  exactly that width. A block of zeros costs only its width field.
- **constant**: the first residual once; every later one equals it. Delta + constant is `t0 + period`.
- **plain**: every residual at full width.

Packing is where most of the gain over the older prefix code came from: a ±1 LSB delta costs 9 bits as a prefix code
and 2 to 3 packed. Over 100 values, a steady voltage column is 659 bits with the prefix code and 359 packed. The
prefix code still wins on flat data with rare jumps (235 against 433 bits), because a single jump widens a whole
block of 8, which is why the writer can choose per column, and why columns restart at a range switch: 110 B with
restarts against 118 B without on the range-switch signal.

### XOR floats

A float column is plain, or the XOR code known from Gorilla: each value XORed with the previous one, then only the
meaningful bits between the leading and trailing zeros, reusing the previous window when it fits. A repeated value is
one bit. It does what it can, but a noisy float changes most of its mantissa every sample: on the motor demo,
batching `f32` values only went from 4.57 to 3.42 bytes per value, while the same values as `I32` with a prefix went
to 1.74. Integers with a prefix were about 60 % of the whole gain. The [`Series` page](../serdes/series.md#timestamps-and-floats)
shows XOR-coded temperatures.

## How the encoder got 6x faster and 6x smaller

The first encoder was correct and slow. Profiled under QEMU, a 32-item batch with `fixed(delta, packed)` took
63 359 instructions on a Cortex-M3, and they went to:

- 27 %: restart checks building the tag arrays of every field, per item per column, also for fields that can't have
  a tag;
- 24 %: the packed coder's look-ahead, which ran the predictor twice per item;
- 20 %: nested walks over the items of each field;
- 15 %: the bit writer, a read-modify-write per byte with 64-bit masks.

Flash had its own story: 16 copies of a ~4 KB column writer, one per leaf position and sink, each with all codecs
and the trials. The fixes, each measured on its own: packed blocks buffered instead of looked ahead; restarts
compare only fields that can carry a tag; enums write only the variants their tag run saw; the predictor works on
left-aligned values in a `u32` for leaves up to 32 bits; `SMALLEST` sizes the four coders of a predictor in one
pass; the bit writer keeps the open byte in a register; column writers are small structs stepped per item, one
copy per word size; and policies became types (`FixedCodecs`), so a firmware links only its codecs. The bytes are
the same as before, down to the golden vectors.

| Cortex-M3, instructions, n = 8 / 32 / 64 | before                     | after                   |
|------------------------------------------|----------------------------|-------------------------|
| `SMALLEST`                               | 53 873 / 213 233 / 428 825 | 8 894 / 31 014 / 60 813 |
| `fixed(delta, packed)`                   | 16 488 / 63 359 / 126 075  | 3 274 / 10 922 / 21 272 |
| `DeltaPacked` (compile time)             | -                          | 3 250 / 10 920 / 21 306 |

| encoder flash      | before   | after, `CodecPolicy` | after, `DeltaPacked` |
|---------------------|----------|----------------------|-----------------------|
| Cortex-M3           | 90 752 B | 25 436 B             | 14 976 B              |
| Cortex-M4F          | 68 460 B | 17 596 B             | 9 820 B               |

Per item at 32: 1 980 → 341 instructions with a fixed codec (5.8x), 6 663 → 969 with `SMALLEST` (6.9x); flash 6.1x
(M3) and 7.0x (M4F) smaller. An STM32H725 (Cortex-M7 at 540 MHz, caches on) counts the same work in cycles with its
DWT counter:

| STM32H725, cycles, n = 8 / 32 / 64 | before                      | after                     |
|-------------------------------------|-----------------------------|---------------------------|
| `SMALLEST`                          | 117 219 / 441 512 / 885 873 | 19 969 / 60 784 / 115 305 |
| `fixed(delta, packed)`              | 27 706 / 104 027 / 205 922  | 8 732 / 26 664 / 50 792   |
| `fixed(delta-of-delta, packed)`     | 30 153 / 110 380 / 216 670  | 8 759 / 26 406 / 49 943   |
| `DeltaPacked` (compile time)        | -                           | 8 293 / 25 241 / 47 929   |

A batch of 32 with `DeltaPacked` is 25 241 cycles, 47 µs; a cold first run is within 1 to 10 % of these warm
numbers. All built at `opt-level = "z"`; at `opt-level = 3` the encoder was 2.4x faster. The M7 spends about 2 to
2.5 cycles per QEMU instruction here (three flash wait states, a call per value written, branchy code), more than
the 1 to 1.5 first guessed.

## Two more codec measurements

`RawPlain`, which predicts nothing and packs nothing, is not the escape it looks like for the CPU. On an STM32H725 one
level batch takes 567 k cycles with it against 529 k with `DeltaPacked`, for 2.8 times the bytes: writing more bits
costs more than predicting saves.

The fixed codecs lose the most on a regular clock. `SMALLEST` writes it as delta and constant, zero bits per item,
while `DeltaPacked` has no constant coder and pays a packed residual per tick. The 32 motor currents of
[the essay](../articles/series.md#what-it-saves) take 34 B with `SMALLEST` and 65 B with `DeltaPacked`. Without
their times they take 27 B and 30 B, and that gap is what the shared clock of an observe level takes away.

## Straight from the store

Which part of that is the codec and which is walking items? Two experiments on the same FOC level batch answer it.

The first is a **column-wise writer**: instead of rebuilding each item from the batcher's struct-of-arrays store and
walking the items once per column, it reads each column's array straight from the store, one pass per column. It
writes the same bytes as the item walk (a property test over every policy checks it) whenever no enum or `Option`
tag changes inside the batch; a batch with such a change, strings, or the odd-width `UN`/`IN` numbers still takes the
walk. The second is **aligned plain**: values copied byte-aligned in their own width, no prediction, no bit packing,
behind the predictor escape. Below both, an upper bound: the 22 payload arrays of the batch copied with `memcpy`.

| one FOC level batch                  | bytes | H725 cycles, `opt-level = 3` | H725 cycles, `"z"` | Cortex-M3 instructions |
|--------------------------------------|-------|------------------------------|--------------------|------------------------|
| `DeltaPacked`, item walk             | 1 251 | 125 300                      | 302 200            | 143 463                |
| `DeltaPacked`, column-wise           | 1 251 | 59 900                       | 100 400            | 74 898                 |
| aligned plain, item walk             | 2 882 | 44 400                       | 323 500            | 73 071                 |
| aligned plain, from the store        | 2 882 | 34 200                       | 128 700            | 40 987                 |
| `memcpy` of the arrays, with framing | 2 861 | 7 000                        | 8 800              | 10 609                 |
| `memcpy` of the arrays, bare         | 2 816 | 2 800                        | 2 900              | 3 911                  |

The surprise is the third row: walking items with aligned columns is already 44 k cycles at `opt-level = 3`. So the
item walk was not the main cost; the **bit writer** and the codec are. Column-wise, a column still costs about 3.3 k
instructions on a Cortex-M3: about 1.2 k for the delta and block code, 1.2 k for writing bits (24 bits per push,
one byte per loop), and 0.8 k for the column's own `Series` framing (count, two tag runs, the checks). The bit
writer part is what [SW-68](#the-bit-writer-and-reader-a-word-at-a-time) took down: a column is 1 601 instructions
on the Cortex-M4F model now, against 2 510 before.

**Aligned plain was measured and is not recommended.** From the store it was 1.75x cheaper than column-wise
`DeltaPacked` at `opt-level = 3` (34 k against 60 k cycles; since SW-68 `DeltaPacked` is 37 k), but slower at `"z"`
(129 k against 100 k; 53 k now), and it
sends 2.3x the bytes: 2.25 MB/s for the FOC level at 25 kHz, more than a full-speed USB link carries. It wasn't a
plain copy either: when it was measured, the store kept every `NumericValue` payload as a `u64` (firmware carried
64-bit numbers for the protocol's own types, since dropped), so an `I32` column was narrowed value by value, and the
framing of 22 separate series, their
tag runs and checks, already costs 5x the `memcpy` bound. And a new wire form is one that every older reader
rejects. It stays an option for a device on USB HS or Ethernet that needs the last bit of CPU. The column-wise
writer, in contrast, changes no byte on the wire: it is purely a faster way to write the same `Series`, and it is
what the batcher uses.

Before the word-wide bit writer (SW-68) the item walk of this batch took 324 000 cycles at `"z"` and 126 700 at `3`,
and the column-wise writer 98 500 and 58 900. `opt-level = "z"`, the release profile of the firmware examples, makes
the encoder 1.4 times (column-wise) to 2.7 times (item walk) slower than `3`.

## Why the shared clock halves the CPU

A `Timed<T>` item has a time column next to its value, itself a quantity: a prefix run, a storage tag run and a
value column, the same three columns as the value. So the time was half of the columns an encoder walks per item,
and sharing one time column across a level's properties removed nearly half the work. (`Timed.t` is now one `u32`
column; the level batch's shared `sample_times` is still a `Series<Second>`.) On the H725, one `foc` level batch
(21 properties, 32 samples):

| `DeltaPacked`, one level batch          | bytes              | cycles                      |
|------------------------------------------|--------------------|------------------------------|
| 21 × `Series<Timed<T>>`                  | 1 965              | 528 538                      |
| 21 × `Series<T>` + one `Series<Second>`  | 1 214 + 37 = 1 251 | 242 631 + 11 803 = 254 434   |
| saved                                    | **36 %**           | **52 %**                     |

Per sample that is 786 → 379 cycles, and the full 25 kHz FOC rate went from about 77 % of the H725 to 37 % (both at
`opt-level = "z"`; QEMU agrees, 46 % fewer instructions on the M3 and M4F). The bytes drop more than expected
because `DeltaPacked` has no constant coder: each 40 µs step is a 7-bit residual, so each property's own time
column cost about 36 B per batch, 38 % of the update; one shared column is 37 B for the whole level. The same bench
rebuilt later took 302 k cycles for the shared form, with QEMU's instruction count unchanged: at `"z"` the timing of
the M7 moves with the code layout, the work does not.

## Observe cells: the interrupt side

Cells were measured against `sample()` on a no_std copy of the motor demo's 21 FOC properties: 64 real FOC ticks,
a host observing all 21 in `Samples` mode, `poll_properties` every 16 rows. Both servers send the same 2 021 bytes
in 2 updates for the 64 rows, with the same hash. Per row on the STM32H725, in cycles:

| one FOC row (21 values) | `sample()`, `"z"` | cells, `"z"` | `sample()`, `3` | cells, `3` |
|---------------------------|--------------------|--------------|------------------|------------|
| warm mean                 | 1 400              | **357**      | 423              | **342**    |
| cold (the first row)      | 1 725               | 412          | 976              | 486        |
| worst                     | 1 631               | 643          | 795              | 588        |
| nobody observes           | 180                 | 310          | 189              | 303        |
| stack of a row            | 388 B               | **44 B**     | 116 B            | **52 B**   |

The Cortex-M4F model agrees in instructions: 189 against 1 122 at `"z"`, 206 against 260 at `3`. The cold row
matters most, since a real 25 kHz interrupt mostly runs with cold caches: cells take half the cycles at `3` and a
quarter at `"z"` there.

Three details from the measurement:

- **Inlining decides `"z"`.** With plain `#[inline]` the setters called the cell writes out of line, and cells
  were no faster than `sample()` (2 055 against 2 022 cycles). The setters and the writes are `#[inline(always)]`
  now; `sample()`'s own copy into the store has the same problem at `"z"` (1 122 instructions against 260 at `3`).
- **Nobody observing costs cells more.** `sample()` returns before copying when no host wants the row; the setters
  store anyway: 310 against 180 cycles at `"z"`, 303 against 189 at `3`. Wrap them, or the expensive values, in
  `if w.is_sampling() { .. }`.
- **The work moves, it doesn't vanish.** A poll copies the waiting rows from the ring, about 440 cycles a row at
  `3` with all 21 observed (10.1 k against 3.1 k cycles for 16 rows; only the observed columns are copied, 4.4 k
  for 3 of them), and the poll that encodes costs about 7 % more.

Before 64-bit payloads left the firmware, the same row took 445 cycles with them against 435 without at `3`, and the
samples of the level took 14.3 KB of RAM against 8.6 KB.

## What a struct series costs: the restart check

The obvious alternative, the level batch as one `Series<Timed<LevelRow>>` with an `Option<T>` field per property,
was measured and dropped. It is a little smaller (1 233 B against 1 251 B) but took about 2.0 M cycles on the H725
against 0.3 M: inside a struct, a column restarts its predictor when a tag of an *earlier* field changes, and with
21 tagged quantity fields that check is quadratic per item, with a decimated property's `None` rows restarting
every later column's deltas. Restarts are the right rule for a quantity's own prefix; across unrelated properties
they're pure cost, so a level is separate series per column.

## The bit writer and reader, a word at a time

After the column-wise writer, the bits themselves were the biggest cost left: in the FOC poll's profile on the
Cortex-M4F model (104.8 k instructions), `put_bits` alone was 29.3 k and the packed blocks around it 27.2 k. SW-68
rewrote `shrink_wrap`'s writers and readers to move a word at a time, with the same bytes (every golden vector, the
conformance corpus and the fuzz round trips unchanged, no `unsafe`):

- **`BitWriter`** (the `Series` sink) keeps a 32-bit accumulator in registers and stores four bytes when it fills,
  instead of a byte; the room left is cached, so a push is one compare, a shift and an or.
- **`BitSink::put_block`** writes a packed block (its width field and all residuals) in one call: one bounds check
  for the block, the accumulator in locals for the loop. `delta_packed_slice` and the packed coder use it.
- **`BufWriter::write_un*`, `write_bool`** (requests, replies, the non-`Series` paths) do one read-modify-write of
  a 4-byte big-endian window instead of a loop per byte, with one bounds check per call; only the last 3 bytes of
  a buffer take a cold byte-wise path.
- **`UNib32`** writes its nibbles as one run of bits, and `BufReader::take_unib32` reads one in a single loop.
- **`BufReader::read_un32` / `read_un64`** read through the same 4-byte window, one bounds check, and a failing
  read moves nothing.

Per operation, Cortex-M4F instructions (QEMU) and STM32H725 cycles (DWT, warm), before and after:

| per case (ops)                       | M4F `3`           | M4F `"z"`         | H725 `3`        | H725 `"z"`       |
|----------------------------------------|-------------------|-------------------|-----------------|------------------|
| `write_un32`, 1-24 bits (64)          | 6 306 → 4 100     | 6 179 → 4 952     | 5 936 → 3 809   | 6 264 → 5 141    |
| `write_un32`, 25-32 bits (64)         | 8 178 → 5 386     | 7 470 → 6 073     | 6 875 → 5 175   | 6 936 → 6 113    |
| `write_bool` (64)                     | 1 836 → 1 259     | 3 592 → 3 664     | 1 110 → 730     | 3 916 → 3 841    |
| `write_unib32` (32)                   | 5 385 → 3 703     | 13 645 → 4 966    | 4 652 → 3 744   | 13 137 → 4 762   |
| bytes + rev len `finish` (16)         | 3 609 → 3 686     | 5 764 → 5 151     | 3 599 → 3 683   | 6 105 → 5 739    |
| `Series` encode, `DeltaPacked` (32)   | 10 960 → 9 363    | 21 854 → 19 876   | 10 851 → 8 586  | 24 153 → 22 087  |
| `read_un32`, 1-24 bits (64)           | 7 720 → 4 225     | 10 123 → 5 524    | 6 570 → 4 247   | 8 280 → 5 408    |
| `read_un32`, 25-32 bits (64)          | 12 617 → 4 719    | 16 921 → 6 083    | 9 317 → 4 896   | 12 764 → 6 078   |
| `read_un64`, 1-24 bits (64)           | 9 918 → 4 420     | 14 627 → 6 421    | 7 848 → 4 373   | 13 644 → 6 583   |
| `read_bool` (64)                      | 3 297 → 2 425     | 3 223 → 2 487     | 3 268 → 2 460   | 3 281 → 3 281    |
| `read_unib32` (32)                    | 7 900 → 4 633     | 11 949 → 4 763    | 8 892 → 3 651   | 10 880 → 3 778   |
| request decode, a call with args (1)  | 1 272 → 1 189     | 1 775 → 1 445     | 1 644 → 1 537   | 2 268 → 1 962    |
| `Series` decode, `DeltaPacked` (32)   | 89 924 → 81 760   | 138 467 → 125 634 | 116 076 → 103 631 | 172 457 → 163 211 |

`write_nib`, `read_nib` and `read_bytes` are unchanged (a nibble is already one byte's read-modify-write); the
2-nibble length `finish` stays within 2 %. `Series` decode gains least: most of it is the series machinery (runs,
predictors, the item builders), not reading bits. What it does where it matters, the observe polls (warm, the poll
that encodes):

| before → after SW-68                  | M4F instr., `3`   | M4F instr., `"z"`  | H725 cycles, `3`  | H725 cycles, `"z"`  |
|------------------------------------------|-------------------|--------------------|--------------------|---------------------|
| FOC level from the store (21 + clock)    | -                 | -                  | 58 900 → 36 800    | 98 500 → 53 200     |
| FOC poll, `sample()`                     | 104 800 → 74 800  | 157 600 → 106 800  | 99 900 → 75 500    | 172 200 → 121 500   |
| FOC poll, cells                          | 115 300 → 85 300  | 170 400 → 119 600  | 107 600 → 83 300   | 182 100 → 132 900   |
| high rate, 3 values at 400 kHz           | 22 900 → 18 400   | 35 500 → 27 400    | 23 500 → 19 900    | 42 000 → 35 100     |
| one store column (M4F)                   | 2 510 → 1 601     | 4 073 → 2 262      | -                  | -                   |

The cost is flash at `"z"`: the word paths and `put_block` are out of line there and take about 1.5 KB more, 2 %
of the FOC bench (72.7 → 74.2 KB on the M4F, 84.9 → 86.5 KB on the H725); at `opt-level = 3` the firmware got 0.2
to 0.4 KB smaller. What is left in the poll is about as much column framing as codec, which is the next thing to cut.

## The whole poll

The encode tables of this page count the `Series` writes of a batch. The whole `poll_properties` that sends it costs more:
75.5 k cycles for a 32-row FOC batch on the H725 at `opt-level = 3` ([a few properties](#a-few-properties-of-a-level),
a batch with a current ramp, so more than the quiet one above), 13 % of the core at 25 kHz with the rows; 121.5 k at
`"z"`, 20 %. With the bit writer before SW-68 it was 99.9 k and 172.2 k (17 % and 27 %), and until
[API-52](https://github.com/vhrdtech/wire_weaver/blob/master/FEATURES.md) 191 k and 513 k (30 % and 77 %): whenever a batch's worst case
didn't fit the outbox's free room, the poll measured it first by rebuilding each column of the batch into a scratch
and walking it, and the outbox walked its entries for every lookup. Now a batch is written straight into the free
room and measured only when it doesn't fit, a measure counts from the store's arrays, and the outbox keeps its
offsets. In the profile of that poll on the Cortex-M4F model (74.8 k instructions; 104.8 k before SW-68, 207 k before
API-52) the packed blocks and the delta code take 25.8 k (56.5 k before SW-68, when one `put_bits` per residual was
29.3 k alone), each column's framing and the scratch around it 11 k, `memcpy` 5.8 k; the rest is the update, its
length and the outbox.

## A few properties of a level

Observing only some properties of a level is supported, and it is the usual case: a host asks for `i_a`, `i_b` and
`i_c` in `Samples` mode and leaves the other 18 values of the FOC level alone. Only properties in `Samples` mode get a
column in the level's batch, are encoded and sent. The others still cost CPU where the row is captured: `sample()`
takes the whole row (`FocSamples`, all 21 values) and copies it into the batch store, and with observe cells the
interrupt writes every cell. The poll copies only the observed columns out of the cells' ring. Measured on the
STM32H725 at `opt-level = 3`, the FOC bench with the host observing all 21, then only `i_a`, `i_b`, `i_c`:

| FOC level (21 values), H725 cycles                  | all 21 observed   | 3 observed      |
|-----------------------------------------------------|-------------------|-----------------|
| a row, `sample()`                                   | 408               | 386             |
| a row, observe cells                                | 333               | 316             |
| a poll that drains 16 rows from the cells' ring     | 10 100 - 10 300   | 4 370 - 4 460   |
| the poll that encodes a 32-row batch, `sample()`    | 100 200           | 24 500 - 24 900 |
| the same with cells (it also drains 16 rows)        | 107 400           | 26 200 - 26 300 |
| bytes sent for 64 rows                              | 2 021             | 419             |

So the encode, the cells' drain and the bytes follow what is observed (4x fewer cycles and 5x fewer bytes here),
the capture doesn't: a row costs the same whether a host watches 3 values or 21. At 25 kHz that makes 3 of the 21
FOC values about 6 % of the H725 (rows plus polls, `sample()` or cells alike), against 17 % for all 21 through
`sample()` and 19 % with cells. A property a host starts to observe while a batch fills still gets that batch's
earlier samples, as with `sample()`: the poll copies its column for the rows already staged from the ring (if the
interrupt wrote over them meanwhile, the batch goes without it and the next one has it). To make the unobserved
values free, put the ones that are rarely watched in a level of their own (a level is the unit a gate opens for), or
skip computing them when nobody samples the level at all (`if w.is_sampling()`).

## High rates: a few values at 400 kHz to 2 MHz

A power converter switches at 400 kHz to 2 MHz and samples a few values once per period: inductor current, output
and input voltage. Can those be observed at every period? Measured on the STM32H725 (540 MHz, caches on,
`opt-level = 3`, DWT cycles), one observe level with its shared clock, observe cells as the capture, the column-wise
`DeltaPacked` writer as the encode, 32 rows per batch, `poll_properties` every 16 rows; next to it a raw copy, the
interrupt storing the time and the values into a ring of words and the event loop copying 32 rows out of it. The
values are a synthetic buck stage (48 V to 12 V, 8 A, a load step to 12 A in the second batch, a few LSB of noise):

| H725 cycles                                 | 3 values, 400 kHz | 3 values, 1 MHz | 2 values, 2 MHz |
|---------------------------------------------|-------------------|-----------------|-----------------|
| capture: a cells row, warm (cold)           | 163 (456)         | 158 (178)       | 152 (313)       |
| capture: a raw row                          | 57                | 58              | 52              |
| a poll that drains 16 rows                  | 3 770             | 3 650           | 3 144           |
| the poll that drains 16 rows, encodes 32    | 19 945            | 19 498          | 17 316          |
| a raw copy of 32 rows                       | 369               | 382             | 295             |

Per rate, with the capture of every row and both polls of every batch:

| per rate                                  | 3 values, 400 kHz | 3 values, 1 MHz | 2 values, 2 MHz |
|-------------------------------------------|-------------------|-----------------|-----------------|
| one period                                | 1 350 cycles      | 540 cycles      | 270 cycles      |
| capture, share of a period: cells / raw   | 12 % / 4.2 %      | 29 % / 11 %     | 56 % / 19 %     |
| **CPU of the H725, `Series`**             | **67 %**          | **163 %**       | **293 %**       |
| CPU of the H725, raw copy                 | 5.1 %             | 13 %            | 23 %            |
| bytes per row, `Series` / raw             | 5.5 / 16          | 5.3 / 16        | 3.9 / 12        |
| on the wire, `Series`                     | 2.2 MB/s          | 5.3 MB/s        | 7.8 MB/s        |
| on the wire, raw (no framing at all)      | 6.4 MB/s          | 16 MB/s         | 24 MB/s         |

What carries it: USB full speed (about 1 MB/s in practice) carries none of them. Ethernet (the H725 has a 10/100
MAC, 12.5 MB/s line rate) carries every `Series` row of the table and the raw copy at 400 kHz. USB high speed
(480 Mbit/s, 60 MB/s line rate; on the H725 it needs an external ULPI PHY) carries all of them, raw included.

What limits first:

- **`Series`: the encode in the event loop.** The capture fits at every rate (a cells row is 12 to 53 % of a
  period; at 2 MHz half the period is a lot for an interrupt that also runs the control loop). The polls don't: 3
  values at 400 kHz take 67 % of the core, which leaves little for the converter, and 1 MHz and 2 MHz need 1.6x and
  2.9x the core. Per row the polls cost about 4.5 times the capture.
- **Raw: the link.** 4.5 to 19 % of the CPU, but 6.4 to 24 MB/s: Ethernet up to 400 kHz, USB HS above.
- **The `Series` bytes are 2.9x to 3.1x fewer** than raw, which is what moves 1 and 2 MHz from USB HS to Ethernet,
  if the CPU were there.

Where a poll's cycles go, from its profile on the Cortex-M4F model (18 400 instructions for a 3-value batch, 22 900
before the word-wide bit writer of SW-68): the codec itself (delta, packed blocks, bit writer, runs) about 5 100,
9 300 before; each column's own framing (count, tag runs, the check that no tag changes) 2 000, the ring copy 1 800,
the update's framing, the outbox and the poll's own code the rest. [API-52](https://github.com/vhrdtech/wire_weaver/blob/master/FEATURES.md) took 3 to 6 % off these
polls (the FOC poll lost half, see above): this bench's 4 KB outbox always had room for a batch's worst case, so its
batches were never measured. SW-68 took 13 to 15 % off them on the H725 (17 % at `"z"`), and what is left is about
as much codec as framing around it: less framing per column would move it next. So today a device observes a few values at every period up to a few
hundred kHz, and above that decimates (`every`, a grid in whole µs) or sends raw over a fast link.

Flash for the encoder is 15.0 KB on a Cortex-M3 with `DeltaPacked` (9.8 KB on an M4F), 25.4 KB (17.6 KB) with a
run-time `CodecPolicy`. A firmware no longer carries 64-bit numbers for the protocol's own types: a `NumericValue`
takes 8 bytes instead of 16, and the H725 firmware got 7.7 KB smaller in flash. Every sample taken is encoded, also when its batch is later dropped for lack of budget, so an
MCU sets a floor on the rate it accepts (`ObserveLimits::samples_min_every_us`): otherwise any host can ask for more
encoding than the CPU has.

## Ahead

- **More from cells.** The snapshot modes (periodic, on change) could read a cells level's latest row instead of
  calling getters, and batched streams fed from an interrupt (ADC samples) could get the same cells.
- **Strings and frames in batches.** Codecs across items (API-51, a "same" bit per string, a frame XOR'd with the
  last one) and dictionary compression for strings (SW-28) would make text cheaper per item; frame splitters for
  byte streams (STD-41: newline, idle gap, length field, CRC frames, COBS, Modbus RTU) would cut a UART or CAN
  byte stream into bounded frames, which a batched stream can take.
- **Less framing per column.** With the poll's own bookkeeping gone (API-52), what is left around the codec is
  each column's framing: its count, its tag runs and the check that no tag changes, about 500 instructions a
  column on a Cortex-M4F; one framing for a whole level would make the high rates cheaper.
- **Room kept in the format.** The reserved predictor escape is for a common factor per column, the values divided
  by it before the predictor, as [ALP](../articles/series.md#compared-with-alp) chooses its scale per block; the
  float codes have room for better float coders (Chimp, ALP). Diffs across batches would save the first values,
  about 8 B per batch, but only on reliable streams and with resync rules after a gap; not worth it at 32 items.

The feature tracker has the state of all of this: SW-60, SW-62, SW-63, SW-64, SW-68 for the type, the store, the
fast encoder, the column-wise writer and the word-wide bit writer, API-41, API-39, API-49 and API-50 for batched
streams, batched observe, the shared clock and observe cells.
