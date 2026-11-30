---
level: advanced
---

# Inside batching

A batched [[stream]] and a batched [[observed]] level share one mechanism on the device. A [[batcher]] collects items,
seals a [[batch]], and hands it to the [[event]] loop to encode. This chapter explains when a batch is sealed, how it is
stored, and what each step costs on a microcontroller. With these numbers you can pick rates a device can afford.

## Two stores and a seal

A [[batcher]] holds two stores of `N` items: one filling, one spare. Sealing a [[batch]] swaps them. The filling store
becomes the sealed batch, and the spare, now empty, starts filling. The swap is one atomic word, so a push stays
quick and safe in an interrupt; the module documentation of `ww_stream::batch` gives the bit layout.

A batch is sealed for one of four reasons, `ww_stream::batch::Cause`:

| Cause | When |
|---|---|
| `Full` | the batch holds `N` items |
| `Budget` | one more item would make the batch too big for one event |
| `Age` | the batch's first item is as old as the host allows (`max_age`) |
| `Flush` | the device's code asked for it, for example when the stream closes |

A push decides `Full` and `Budget` itself. The [[event]] loop's next poll decides `Age` and `Flush`.

When a batch should seal but the spare is still being encoded, the batch's items are lost instead, and the store
starts over. The push returns `Seal::Lost`, and the next batch reports the count: a [[stream]] as its `missed`, an
[[observed]] level in its update's `missed`.

## Keeping a batch within one event

The event loop gives the [[batcher]] a byte budget per [[event]], and the push seals at the most items that fit it.
Before anything was encoded, the batcher uses the worst case. That is the most bytes a series of that many items can
take, from the type's [size bounds](../serdes/series_sizes.md#the-most-a-batch-can-take). It is always safe but far
from what real data takes.

After the first [[batch]], the batcher uses the measured bytes per item of the last batch. Its margin aims at 80 % of
the budget. Real data is almost always much smaller than the worst case, so the measured limit soon lets a batch hold
its whole `N` items.

A sealed batch may still turn out bigger than its room. Then the batcher splits it: the largest part that fits goes
out, and the rest waits for the next call. Nothing is lost or sent twice when the data surprises the estimate.

For an [[observed]] level, the budget is also the level's [[observe budget]], shared with the level's other [[properties]].
A sample taken is always encoded. A batch that then doesn't fit the level's outbox is dropped, oldest first, and
counted as missed.

## The store

A [[batcher]]'s stores keep their items as a struct of [[arrays]]: one array per field of the item, with no padding between
items. That is usually less RAM than two arrays of whole items, and encoding reads each column straight from its
array. The [`SeriesStore` section](../serdes/series_store.md) of the `Series` page
has the size per item.

Columns where an enum's or an `Option`'s tag changes are rebuilt in the shared `Scratch` and written from there.
`scratch_bytes::<T>(N)` gives the size for one batcher; a [[server]] with several batchers shares one `Scratch` as big as
its biggest. An item type aligned to more than 16 bytes, or a store that doesn't fit the scratch, fails to compile.

An [[observed]] level adds an outbox after the batcher. Each sealed [[batch]] is encoded into it once: the time column, then
the column of each [[property]] in `Samples` mode. The batches wait there, oldest first, for `poll_properties` to send
each one whole as the budget allows. A [[stream]] has no outbox: its encoded batch goes into the stream's store, for a
[[reliable stream]], or straight into the next [[event]].

## What a push and a poll cost

Pushing an item and polling for a seal cost the same however big the [[batch]] is. On a Cortex-M3 at `opt-level = "z"`
with fat LTO, counted under QEMU with a `Timed<Ampere>` item:

| Step | Instructions |
|---|---|
| a push | about 75 |
| the push that fills and seals a batch | about 77 |
| a poll that seals nothing | about 95 |
| a poll that seals a due batch | about 143 |

No interrupt is masked: the swap uses the core's exclusive load and store. Cortex-M0 and M0+ cores have no
compare-and-swap, and there a short critical section takes its place.

Encoding is where the cost grows with the batch. [CPU and flash on an MCU](../serdes/series_cost.md)
on the `Series` page has the measured table per codec and core. The `DeltaPacked` codec is the default without `std`. On a Cortex-M3 it costs about 341 instructions per item at
32 items, and links about 15 KB of flash. The [[batcher]]'s
own work, rebuilding a batch into the scratch, is a small part of the encode.

## Which rates fit an MCU

Count the samples per second: [[properties]] times rate, or a [[stream]]'s items per second. A [[timed]] stream encodes each
item with its own time. That costs about 341 instructions per item on a Cortex-M3 or M4F, and about 790 cycles on an
STM32H725.

The `+batched` properties of one [[observed]] level share one time column, which halves that. The measurement takes
the motor demo's 21 `foc` values with `DeltaPacked` at 32 rows. A level [[batch]] then takes about 213 instructions per sample on a Cortex-M3 or M4F under QEMU. On the STM32H725 it
takes about 380 cycles per sample. With a time column per property it
was 395 instructions and 786 cycles, and 36 % more bytes:

| Observed, one level | Samples/s | Cortex-M3/M4F, instructions/s | STM32H725 at 540 MHz, cycles/s | Fits |
|---|---|---|---|---|
| 2 currents at 1 kHz | 2 000 | about 0.4 M | about 0.8 M | any Cortex-M |
| 4 values at 4 kHz | 16 000 | about 3.4 M | about 6.1 M | any Cortex-M, with room to spare |
| 5 values at 25 kHz | 125 000 | about 27 M | about 48 M, 9 % of the core | a fast M4F, an M7 with ease |
| all 21 `foc` values at 25 kHz | 525 000 | about 112 M | about 199 M, 37 % of the core | a fast M7 beside the control loop |

On a small microcontroller, observe or stream a handful of values at a few kHz, or take every tenth sample with
`every`. Every sample taken is encoded, whether its batch then fits or not. A device that samples faster than its CPU
encodes therefore needs a floor on what it accepts: `ObserveLimits::samples_min_every_us`.

## Observe cells, measured

[Observe cells](observe_cells.md) move the copy of a row out of the interrupt. The table measures the motor demo's 21
`foc` values with a host [[observing]] all of them in `Samples` mode. It polls every 16 rows, with 32 rows per [[batch]]
and a ring of 32 rows (`examples_mcu`: `stm32h725ig-foc-observe-cycles`, cycles with caches on):

| STM32H725, cycles | `"z"`, `sample()` | `"z"`, cells | `3`, `sample()` | `3`, cells |
|---|---|---|---|---|
| a row, observed: mean (first, worst) | 412 (576, 641) | 354 (426, 545) | 419 (545, 858) | 328 (422, 598) |
| a row, nobody observes | 204 | 300 | 153 | 284 |
| a poll that encodes a batch | 107-122 k | 116-133 k | 65-76 k | 72-83 k |
| a poll with nothing to send, 16 rows waiting | 5.1 k | 15.3 k | 3.1 k | 10.1-10.3 k |
| stack of a row | 108 B | 44 B | 116 B | 52 B |

On the Cortex-M3 and M4F models under QEMU, a row on cells takes 189 instructions at `opt-level = "z"`, against 250
through `sample()`. At `3` it takes 206 against 260. Both send the same 2 021 bytes for 64 rows, and both take 8 656 bytes
of RAM. Without [[observers]], the cells' setters still store, while the sampler returns before copying: skip the
setters with `is_sampling()`.

## The motor demo, measured

On a PC, the motor demo's levels [[observed]] in `Samples` mode take far fewer bytes than the same values observed
one sample per update. The table comes from the full simulator of the
[motor_sim](https://github.com/vhrdtech/motor_sim) repository, run through the generated code. Each run observes one
level, with 32 rows per [[batch]] and the codec `std` uses:

| | `foc`, 21 values | `control`, 13 measured values |
|---|---|---|
| every sample, one update each | 3.73 MB/s | 99.0 kB/s |
| `Samples` mode, a time column per property | 983 kB/s | 25.8 kB/s |
| `Samples` mode, one time column per level | 812 kB/s | 19.0 kB/s |
| gain over one update each | 4.6 times | 5.2 times |

A `ww_si` quantity sent alone is bigger on the wire than a bare `f32`: its [[prefix]] and number type come with it. In a
batch the series pays those once per column, and what is left is each value's change from the one before. Quantities
pay off once they are batched, as [integer storage](../serdes/series_sizes.md#integers-beat-floats) on the `Series`
page explains.

## Where to go next

- [Running totals](totals.md): small changes many times a second, over a [[sink]] that may lose some.
- [The motor controller](../examples/motor_demo.md): the demo these numbers come from.
