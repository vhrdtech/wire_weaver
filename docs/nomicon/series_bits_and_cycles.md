---
level: nomicon
---

# Series: the bits and the cycles

The bit-level layout of `Series<T>` is in [Encodings of the special types](../serdes/wire_format_encodings.md#seriest),
with a worked example in [Series: items that are structs](../serdes/series.md#items-that-are-structs); what a codec
choice, the store writer and a prefix cost on a microcontroller is in
[What a series costs on a microcontroller](../serdes/series_cost.md). This page is the rest: how the encoder got
fast, why a level shares one clock column, what the interrupt side of observe costs, and the word-wide bit writer
that both of those build on.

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
column cost about 36 B per batch; one shared column is 37 B for the whole level.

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
to 0.4 KB smaller.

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
streams, batched observe, the shared clock and observe cells. The full essay, with the motor demo context and the
`ALP` comparison this page assumes, is [Everything `Series`](../articles/series.md#nomicon-the-bits-and-the-cycles).
