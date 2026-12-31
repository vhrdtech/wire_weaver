---
level: advanced
---

# Budgets and missed updates

A host can ask for more than a link carries. The 21 values of the motor demo's current loop take about 150 kB/s
when sent every millisecond. A UART at 921 600 baud carries only about 92 kB/s. The device therefore gives every [[observed]] level an
[[observe budget]]: the bytes per second its updates may take. This chapter shows what the device grants, how it
keeps a level within its budget, and how a host learns what did not fit.

The chapter goes on with the motor controller of [Observing a whole level](observe_levels.md). Its outputs come
from the tests in [`examples/motor_demo/tests/it/book_tiers.rs`] and [`examples/motor_demo/tests/it/book.rs`].

## What the device allows

The device's limits are an `ObserveLimits`, a [[constant]] of the firmware. The motor demo sets its own:

```rust
--8<-- "examples/motor_demo/src/device.rs:limits"
```

| Field | What it limits |
|---|---|
| `min_period_us` | the shortest period or `min` a mode may have; a shorter one is raised to it |
| `default_budget` | the budget of a level whose host doesn't ask for one, in bytes per second |
| `max_level_budget` | the most one level may get |
| `total_budget` | the most all levels together may get: the share of the link that observing takes |
| `timestamps` | whether updates carry the device's time `t` |
| `samples_max_age_us`, `samples_min_every_us` | the limits of `Samples` mode, see [Every sample](every_sample.md) |

The motor demo's shortest period is one PWM period of 40 µs, so the 25 kHz loop can be [[observed]] at its full rate.
Its times and budgets are in simulated time, as [The motor controller](../examples/motor_demo.md#the-device)
explains.

## Asking for too much

A [[request]] outside these limits is not refused as a whole. The device clamps what it can and refuses only the
entries it can't apply. This request asks for `i_q` every 10 µs, a budget of 10 MB/s, and every sample of
`fault`, which is not `+batched`:

```rust
--8<-- "examples/motor_demo/tests/it/book_tiers.rs:too_much"
```

The [[observers]]' `granted()` show what the device applied:

```ww
--8<-- "docs/generated/motor_demo/granted.txt"
```

The device raised the period to 40 µs and lowered the budget to `max_level_budget`. It refused `fault`,
[[property]] 11 of `Telemetry`, with `ModeNotSupported`, and the rest of the request still applies. The device refuses an entry when:

- its index is not a property of the level;
- the property has no `+observe`;
- its mode is unknown to the device or not supported;
- the request lists it twice.

A request that can't be decoded at all changes nothing and fails with an error. So does one with more than 16
refused entries. A device without any `+observe` property answers every [[observe]] request with `BadPath`, which a
client reads as every entry refused.

An [[observer]] has the refused entries by name in `refusals()`. When the device observes none of the [[properties]] asked
for, `subscribe()` fails with `Error::Unsupported`, which names them, instead of returning an observer that never gets an
update. That happens with a device older than the [`+observe`](../evolution/rules_api.md#streams-and-properties) of a
property. Reading the property still works.

## How a level keeps to its budget

Each level has a [[token bucket]]: a store of bytes that fills at the level's budget. It holds up to a tenth of a second
of the budget, and at least 64 bytes. An update may go out only when the bucket holds its bytes, and sending it takes them out.
A level can therefore send a short burst, but over a second it never sends more than its budget.

When several [[properties]] are due, the device takes them earliest deadline first. The property that has waited
longest goes first, and the device takes as many as fit the bucket and the message. What is left out keeps its deadline, so it goes
first next time and no property starves.

## A level short of budget holds

A level whose due [[properties]] don't all fit sends nothing at that moment. It waits until they all fit or its bucket
is full, and then sends one fuller update. Sending what fits at once would also stay within the budget. But then every
update would carry a few values and pay the [[head]] for each few. Holding sends fewer, fuller updates, so more of the
budget goes into values.

This run asks for eight `foc` properties every millisecond, within a budget of 30 kB/s:

```sh
cargo run --release -p motor_demo -- observe --foc 1ms --control off --telemetry off --budget 30000 \
    --prop i_a,i_b,i_c,i_alpha,i_beta,i_d,i_q,v_d
```

--8<-- "docs/generated/motor_demo/budget.md"

Every update carries all eight values, and the head is paid once for eight. The same values as one `StreamData`
[[event]] each would take more than the budget.

## Missed sends

What does not fit is counted, and the count travels in the next update's `missed`. A periodic [[property]] counts one
missed send for each whole period it fell behind. An on-change property counts one once it was held back for its
`min` or longer.

A property held back for less than that is only late, not missed. A device that polls often therefore doesn't
inflate the count. In the run above, `missed` says how many sends the budget cost each second.

On the host, `Observed::missed` is the count of one update. A plot can mark the missed sends, and a logger can record
their count next to the values.

## Timestamps

With `ObserveLimits::timestamps` set, every update carries `t`, the device's clock in microseconds when it took the
values. On the wire it is a `u32` that wraps every 71.6 minutes, 5 bytes in all. The host unwraps it into a
`u64` per level that counts on across wraps. Without
timestamps, each update is 6 bytes shorter: the motor demo measures the [[head]] with and without them in
[Where the bytes go](../examples/motor_demo.md#where-the-bytes-go).

## Where to go next

- [The device's side of observing](observe_device.md): the state that holds the buckets and deadlines, and the loop
  that sends.
- [Every sample](every_sample.md): every value the device takes, in [[batches]], within the same budget.
