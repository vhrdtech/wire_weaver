---
level: basic
---

# Everything `Series`: why sequences shrink

*Roman Isaikin, 18 October 2026*

A motor controller measures its phase current 25 000 times a second. Written one value after another, 32 of those
readings with their timestamps take 321 bytes. As a `Series`, the same 32 readings take 34. Nothing is thrown away and
nothing is rounded: the reader gets back exactly what the device measured. The bytes were redundancy all along.

This essay tells what `Series<T>` is for, what it saves, what it costs, and how it compares with other ways of moving
fast signals. How to use it, and how it was measured, have pages of their own:

| You want to | Read |
|---|---|
| Use a `Series` in your types | [`Series<T>`](../serdes/series.md) and [Sizes of series](../serdes/series_sizes.md) |
| Batch a stream or observe every sample | [Batching streams](../advanced/batched_streams.md) and [Every sample](../advanced/every_sample.md) |
| Capture in an interrupt | [Sampling in an interrupt](../advanced/observe_cells.md) |
| Size a microcontroller | [Inside batching](../advanced/batching_inside.md) and [What a series costs](../serdes/series_cost.md) |
| See the bits and the cycle counts | [Series: the bits and the cycles](../nomicon/series_bits_and_cycles.md) |

The numbers on this page were measured on the running code, except where a sentence says that a number is worked out
from the layout.

## Values over time

Most of what a device sends is a sequence of values over time: currents, voltages, temperatures, counters, encoder
positions and timestamps. Consecutive values are close to each other, a timestamp grows by the same step every time,
and the unit or range of a reading almost never changes. A `Vec<T>` knows none of this and writes every item in full.

`Series<'i, T>` is a list of `T` that does know. It writes the list column by column instead of item by item: all the
timestamps, then all the units, then all the values, each column compressed with the code that fits it best. A
timestamp that ticks at a fixed rate can cost nothing per item. A unit that does not change costs about 5 bits for the
whole batch, and a slowly moving reading costs a few bits per item instead of 4 bytes.

<figure class="vz-figure" markdown="0">
--8<-- "target/ww_book/snippets/shrink_wrap/docs/generated/series/numbers.svg"
<figcaption>Five readings as a series: the first value, then steps from the one before.</figcaption>
</figure>

It is still `shrink_wrap`. It reads without copying, runs on a device without the standard library or an allocator, and
evolves the way `T` does: an older reader skips a field that you append to `T` later.

## One line

You use a `Series` where you would use a list: as a method argument or return value, a property, a stream item or a
field of another struct. `ww_si` quantities and `Timed<T>` can be items, and your own types can be once their derive
says `series`. [`Series<T>`](../serdes/series.md#a-list-of-numbers) shows the code.

## What it saves

Take the 32 currents from the top of the page: a motor's phase current in milliamps as an `I32`, around 5 A on a slow
sine with a few milliamps of noise, one sample every 40 µs.

| 32 × `Timed<Ampere>`              | Bytes | Per sample |
|-----------------------------------|-------|------------|
| `Vec<Timed<Ampere>>`              | 321   | 10.0       |
| `Series`, current stored as `f32` | 104   | 3.3        |
| `Series`, current as `I32` mA     | 34    | 1.1        |

Recorded test signals with a voltage and a current per item, 100 items, give the same picture.

| 100 items                             | `Vec<T>` | Smallest plain form | `Series` |
|---------------------------------------|----------|---------------------|----------|
| steady (±1 mV, ±2 µA)                 | 902 B    | 802 B               | 104 B    |
| noisy (slow sine and noise)           | 902 B    | 802 B               | 251 B    |
| range switches (µA to mA for 40 items) | 902 B   | 802 B               | 110 B    |

Three to eight times smaller is the rule of thumb, 7.7 times on a steady signal and 3.2 times on a noisy one. A single
item costs one byte more than in a list, because the column headers are paid once. Two items are already smaller, and
most of the gain is there by 32 items per batch. That is why 32 is the default batch size.

## Integers with a prefix, not floats

One piece of advice comes out of every measurement: store integers with a prefix. A steady `f32` voltage of 100 values
takes 136 B, while the same signal in millivolts as a `U16` takes 45 B; with noise it is 277 B against 82 B. The
prefix sets the resolution, and noise below the resolution costs nothing. An `f32` pays for every mantissa bit that
the noise of the converter touches.

That is what a [`ww_si`](../std_library/ww_si.md) quantity is: an SI prefix and a number, usually an integer. A
firmware typically enables the `I32`, `U32` and `F32` number types.
`Ampere::milli(4980)` is 4 980 mA, and the unit itself takes no bits. In a `Series` the prefix and the number type
are runs that cost a few bits per batch while they do not change, and the integer column carries only the changes.

## Batching a live signal

You rarely build a `Series` by hand for a live signal. A stream marked `batched` collects items on the device: you
push them wherever they appear, an interrupt included, and the push takes no lock. The host still receives items one
by one, each with its own time, or a whole batch when it prefers. The API names no batch size. The device owns it, and
the host picks only how long a batch may wait. See [Batching streams](../advanced/batched_streams.md).

Observing a property sends its current value at the rate a host asks for, so a value that changes faster, such as a
current sampled in a 25 kHz control loop, loses everything in between. A property marked `+batched` can send every
sample instead. A host may observe just a part of a level, and only those properties are encoded and sent. See
[Every sample](../advanced/every_sample.md).

<figure class="vz-figure" markdown="0">
--8<-- "docs/generated/motor_demo/batched.svg"
<figcaption>Samples of the speed taken once a millisecond, and the three updates that carried them: each update holds the samples of about 20 ms.</figcaption>
</figure>

On the [motor demo](../examples/motor_demo.md), observing every sample of the field-oriented control level is
4.6 times smaller batched than one update per sample, 812 kB/s against 3.73 MB/s. The
[measured table](../advanced/batching_inside.md#the-motor-demo-measured) has both rate tiers. The other side of the
coin: unbatched, a quantity is a little bigger than a bare `f32`, since it carries its prefix and number type. The
demo's `foc` level observed every millisecond went from 96 to 117 kB/s when it moved to quantities. Quantities pay off
inside a `Series`, where a value costs its change from the previous one, not its width.

## Smallest or fixed codecs

Each numeric column is written with a predictor (raw, delta or delta of delta) and a coder. The writer either tries
every combination and keeps the smallest, which is the default on a PC, or uses one codec that is fixed at compile
time. The second links only that codec and costs about a third of the CPU, for 1.2 to 1.7 times the bytes. The wire
format is the same either way, since the column headers say what was used.
[What a series costs](../serdes/series_cost.md#choosing-the-codecs) has the table, and the Nomicon
[two more measurements](../nomicon/series_bits_and_cycles.md#two-more-codec-measurements).

## Quantities, autoranging and restarts

A quantity has three columns: the prefix, the number type and the number itself. The first two are runs, written once
and then only where they change. Measured on the motor demo, the prefix and type runs of a quantity and its timestamp
cost 3 B per series per update, 5 % of the bytes at 32 items. That is not worth a wire form with a fixed prefix,
which would give up autoranging.

A device may change a prefix on the fly: microamps while a current is small, milliamps once it grows. A numeric column
then restarts with a full value, so 480 µA followed by 120 mA is not written as a meaningless delta of -360 across
two units. A switch costs about 6 B, worked out from the layout.

What that means in practice was measured on the motor demo's simulated `foc` level of 21 values at 25 kHz, 7 of
them currents, with the currents stored three ways. The setup was an early prototype of batched observing, with a time
column per property.

| Currents                             | Bytes of the level per second | Prefix switches per second |
|--------------------------------------|-------------------------------|----------------------------|
| fixed mA                             | 913.1 kB/s                    | 0                          |
| fixed µA                             | 1 126.7 kB/s                  | 0                          |
| µA below 1 A, mA above (autoranging) | 1 114.4 kB/s                  | 528                        |

Autoranging switched 528 times a second and still came out 12.3 kB/s below a fixed microamp range, because the
switches pay for themselves through the coarser range above 1 A. It costs about what fixed microamps cost, because 91
to 100 % of the current samples were below 1 A and went at microamp resolution. Resolution decides the bytes, not
switching: pick the prefix for the resolution you need, and let the device range freely where its measurement does.

## Compared with ALP

ALP (Afroozeh, Kuffó, Boncz: [*ALP: Adaptive Lossless floating-Point Compression*](https://doi.org/10.1145/3626717),
SIGMOD 2024) is the state of the art for compressing doubles in analytical databases. It turns doubles that started
out as decimals into integers. For each vector of 1 024 values it finds an exponent `e` and a factor `f`, by sampling
first per row group and then per vector, so that `round(n × 10^e × 10^-f)` decodes back to exactly `n`. Values that
do not round-trip are stored as exceptions of 64 bits with a 16-bit position each. The integers are bit packed with a
frame of reference, and doubles that are not decimals go to a second scheme, ALP<sub>rd</sub>, which compresses their
front bits.

A `ww_si` quantity does ALP's first step at the producer. The device already holds an integer, such as an ADC count
scaled to milliamps or a time in microseconds, and the SI prefix is the decimal exponent, in steps of 1 000 (with
deci, centi, deca and hecto around the unit). So there is no search and there are no exceptions, it is lossless by
construction, and the exponent may change per sample, where ALP keeps one per vector. ALP has one thing beyond that: a
scale chosen from the data per block, at any power of ten. The planned common factor column mode would add it, and the
predictor code `11` is kept free for that.

## Collecting a batch

A device collects items in a store that holds one array per leaf field, without padding. A `Timed<Ampere>` takes 12
bytes per item there, against 24 in an array of `Timed<Ampere>`. A batched stream holds two such stores: the producer
fills one while the event loop encodes the other, and one atomic word swaps them. If the spare store is still being
encoded when the next batch seals, that batch is lost and counted. The producer never blocks.
[The store](../advanced/batching_inside.md#two-stores-and-a-seal) has the details.

A batch is sealed when it is full, when one more item could pass the event's byte budget, when it gets as old as the
host allows, or when the code flushes it. The worst case of a series, every column at its longest code, is far from
real data: the 32 currents above take 34 B against a bound of 1 272 B. So the batcher starts from the bound, then
seals by the measured bytes per item of the last batch, with a margin that aims at 80 % of the budget. A batch that
still turns out too big is split, so nothing is lost or sent twice.

The batched properties of an observe level are sampled together, so they share their times. A level batch is one
series per observed property and one series of times. With that, the motor demo's `control` level went from 238
updates a second, sealed out of step property by property, to 48. With the smallest codec, which already wrote each
regular clock almost for free, it still saved 17 % of the `foc` bytes and 26 % of the `control` bytes. A property that
needs sample times of its own belongs in a level of its own; levels are the rate tiers.

<figure class="vz-figure" markdown="0">
--8<-- "docs/generated/motor_demo/observe_tiers.svg"
<figcaption>Updates of the three observed levels of the motor demo over 40 ms: one bar per update, as high as its bytes.</figcaption>
</figure>

## A few properties of a level

Observing only some properties of a level is the usual case: a host asks for three currents and leaves the other 18
values alone. The encoding and the bytes follow what is observed, 4 times fewer cycles and 5 times fewer bytes for 3
of the 21 values. The capture does not: the interrupt takes a whole row, whether a host watches 3 values or 21. To
make unobserved values free, put the ones that are rarely watched in a level of their own, or skip computing them when
nobody samples the level. The [table](../nomicon/series_bits_and_cycles.md#a-few-properties-of-a-level) has the
cycles.

## Without generated code

A `Series` in an API is part of its introspection data, so tools that only have that read and write it too. `ww stream
PATH --batches` prints whole batches and `ww observe PATH --samples MS` one line per sample. The dynamic client decodes
items or columns, and it writes a series from a dynamic value with the same bytes as the generated code. Python shows a
`Series<T>` as a list and as numpy columns ([Python: observing](../advanced/python_observing.md),
[reading a series without the type](../serdes/series.md#reading-it-without-the-type)).

## What it costs a microcontroller

Pushing a value is cheap and flat. Encoding is where the CPU goes, and it grows with samples per second, which is
properties times rate. With a fixed codec a timed stream item costs about 341 instructions on a Cortex-M3 and about
790 cycles on an STM32H725 at 540 MHz. A sample of an observed level costs about half, because of the shared clock.
Encoding the 21 values of the motor demo's `foc` level at 25 kHz takes 5.3 % of that chip at `opt-level = 3`, and the
whole poll that sends them, with the capture of the rows, about 13 %. Build firmware that encodes at that rate at `opt-level = 3`: at `"z"` the
encoder is 1.4 to 2.7 times slower. [Which rates fit](../advanced/batching_inside.md#which-rates-fit-an-mcu) has the
table, and [the Nomicon](../nomicon/series_bits_and_cycles.md#straight-from-the-store) shows where the cycles go.

A power converter that samples a few values once per switching period at 400 kHz to 2 MHz is at the limit. The capture
fits at every rate, but the encoding of 3 values takes 67 % of the core at 400 kHz and more than the whole core at
1 MHz. So a device observes a few values at every period up to a few hundred kilohertz. Above that it takes every
nth sample, or sends raw copies over a fast link.
[The high-rate measurements](../nomicon/series_bits_and_cycles.md#high-rates-a-few-values-at-400-khz-to-2-mhz) have
the tables.

## When not to batch

- **The latest value is enough.** If the host wants to see a value rather than every sample of it, the plain observe
  modes are smaller and simpler. Batch what you would plot or analyze.
- **One value at a time.** A batch of one costs a byte more than the plain value. Batching pays from two items on, and
  most of the gain is there at 16 to 32.
- **Latency matters more than bytes.** A batch waits up to its maximum age before it goes. An event that must arrive
  now is a plain stream item or a method's answer.
- **Strings, byte lists and opaque fields.** A `Series<T>` carries them, as runs, in a method's answer or a property.
  A batched stream or a `+batched` property does not take them, because the batcher needs the worst case of an item,
  and a string has none. Observe cells need a cell of a fixed size per value. A fixed-size array has both, at a column
  per byte.
- **The CPU cannot keep up.** Take every nth sample, or observe fewer properties.

## Compared with raw globals

The usual way to get fast signals out of a controller is to use no protocol at all: copy the variables into a RAM
buffer and send it as it is, as a VESC-style sample buffer does, or let a debugger read RAM while the core runs. The
table compares both for one batch of the motor demo's `foc` level, 21 values and their time over 32 samples, on the
STM32H725 at `opt-level = 3`, with 781 batches a second.

| One batch                              | Cycles | Bytes | CPU at 25 kHz | Link at 25 kHz |
|----------------------------------------|--------|-------|---------------|----------------|
| raw copy of the 22 arrays (`memcpy`)   | 2 800  | 2 816 | 0.4 %         | 2.2 MB/s       |
| `Series`, column-wise `DeltaPacked`    | 36 800 | 1 251 | 5.3 %         | 0.98 MB/s      |
| the whole `poll_properties` with cells | 83 300 | -     | about 14 %    | -              |

The link decides first. USB full speed carries about 1 MB/s in practice, so the raw copy at full rate does not fit it
and the `Series` just does. Over USB high speed or Ethernet both fit. There raw wins on CPU, by about 13 times for the
encode and about 30 times counting the whole poll that sends the batch.

What that CPU buys:

- **Meaning on the wire.** Types, names, units and prefixes come with the device's introspection data, so `ww`,
  Python and a dynamic client show `4980 mA` without a hand-kept list of offsets and scale factors.
- **True time and counted losses.** Every sample carries its device time, and a sample that could not be sent is
  counted. A buffer read by a debugger can tear a row or skip samples without telling anyone.
- **Mixed rates.** Each trait level is observed at its own rate and budget, a 25 kHz tier next to a 1 kHz one.
- **Autoranging.** A value may change its prefix from sample to sample, at almost no cost.
- **An API that evolves.** Fields and properties can be added without breaking older hosts or devices.
- **Tooling.** `ww observe --samples`, and numpy columns in Python.

It also costs RAM and flash. The two batches of the `foc` level, or a ring and one staging batch with
[observe cells](../advanced/observe_cells.md), take 8.4 to 8.6 KB at 32 samples, and the level's outbox takes 4 KB
by default. The encoder with `DeltaPacked` is 15.0 KB of flash on a Cortex-M3 and 9.8 KB on a Cortex-M4F, without the observe
and batcher code around it. The capture gap closes with
cells: the interrupt writes each value into its cell as it would write a global, then commits the row. What stays is
the encoding in the event loop.

## The bit writer and reader, a word at a time

The writer and reader of `shrink_wrap` move a word at a time, which is what makes the encoder fast enough for the
rates above. [The measurements](../nomicon/series_bits_and_cycles.md#the-bit-writer-and-reader-a-word-at-a-time)
are in the Nomicon.

## What comes next

The next steps are less framing per column, text and frames in batches, and the common factor column mode.
[Ahead](../nomicon/series_bits_and_cycles.md#ahead) lists them with their feature items.
