---
level: nomicon
---

# Timestamps of stream events

The [[head|stream head]] of every [[event]] of a counted or [[reliable stream]] may carry `t`, the device time of the event's first unit. It is
a `ww_si::Second` in the storage the device's timer gives cheaply: `Second { Micro, U32 }` on most microcontrollers.
That is 5 bytes, and it wraps every 71.6 minutes. A device uses one clock for every stream, so the items of different
[[streams]] line up.

## How the client unwraps a time

The [[client]] unwraps every device time it gives out by one rule. The rule is the same for [[event]] [[heads|stream head]], the items
of batched [[streams]] and [[observe]] updates:

- A time in wrapping storage (`U32` microseconds, `U16` milliseconds) comes as a `U64` in the same prefix, counting on
  across wraps.
- Each time is taken as the one closest to the previous with the same low bits (`ww_si::Unwrapper` without an anchor).
- This holds while consecutive times are less than half a wrap apart: 35.8 minutes for `U32` microseconds, 32.7 seconds
  for `U16` milliseconds. The device may change the prefix and the storage on the way.
- Each stream handle (each half of a split) and each observe level counts on its own. The count starts over after a
  disconnect, since the device may have rebooted, and at a new clock epoch in a head's `ext`.
- `U64` and float times come as they are.

The items of a [[Timed]] batched stream carry a time point instead,
`DeviceMicros<u32>` by default, whose step and storage the type fixes. The typed client unwraps it with
`ww_si::TimeUnwrapper` into the same point in 64 bits, `DeviceMicros<u64>`. The [[dynamic client]] and Python give a
`Second` `U64` in the point's step, by the same rule.

## Three granularities

A [[stream]] chooses how often it stamps time:

| Granularity | How | Cost | For |
|---|---|---|---|
| Per anchor | `t` in every N-th event, for example every 50 ms. The host interpolates by position and the configured rate. | About 5 B per anchor. | Streams of a fixed rate: ADC, logic analyzer. |
| Per event | `t` in every event. | 5 B per event. | UART chunks, where a chunk ends when the line goes idle and `t` is its first byte, and sensor readings. |
| Per item | `t` per event, and each item's offset from it inside the item, in the head's unit, as a `Series` column (delta of delta). | About 1.2 B per item for jittered gaps of 100 µs, 1.9 B for random gaps of 20 to 2020 µs, 0.23 B for a regular rate. | Monitors: I2C transactions, GPIO edges. |

## Two budgets

An ADC at 500 kS/s, 12 bits packed, one channel, makes 750 KB/s. In blocks of 1024 samples (1.5 KiB), the [[event]] header
and [[head|stream head]] take 0.7 %. A `t` in every event adds 0.3 %. A timestamp per sample would take 15 % and tell nothing, since
the rate is fixed. Use blocks of about 1 KiB and an anchor every 50 ms.

An I2C monitor at 1 MHz with about 20 000 transactions per second, in chunks of 32, sends 625 events per second. Each
has about 15 bytes of header, head and `t`, 9.4 KB/s in all. The time of each transaction adds about 1.5 B each, 30 KB/s,
against about 10 bytes of data per transaction, 200 KB/s.

## Stored events keep their time

A [stream store](stream_stores.md) keeps [[events]] as they are sent, [[head|stream head]] included. A resent event is therefore
bit-identical to the first send. Its timestamp is the device's time when the data was made, never when it was sent.

A reboot restarts the device's clock. The first event after one carries the new clock epoch in `HeadExt::clock_epoch`,
so the host can tell the two timelines apart.
