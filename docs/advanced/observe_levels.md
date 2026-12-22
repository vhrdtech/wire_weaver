---
level: advanced
---

# Observing a whole level

[Watching a value](../basic/observing.md) [[observed]] one [[property]] of the thermometer, which changes a few times a
minute. A motor controller is a different case. It has about fifty values, and they change at three rates. The
current loop runs 25 000 times a second, the speed loop 1 000 times, and the counters 50 times. A host that plots
the currents wants some values every millisecond, while a dashboard wants the counters ten times a second.

This chapter observes such a device. It shows how a host asks for many values at their own rates in one [[request]].
It also shows what the device sends back, and what that costs on the link. The next chapters cover the
[budget](observe_budget.md) that keeps the updates within what the link carries, [the device's
side](observe_device.md), and [arrays](observe_arrays.md).

The chapter uses the motor controller demo in two crates. `motor_demo_api` holds the API in
[`examples/motor_demo_api/src/lib.rs`], and `motor_demo` a controller with a simulated motor, the device in
[`examples/motor_demo/src/device.rs`] and the host side. [The motor controller](../examples/motor_demo.md) describes the demo in full.
The test that writes every output of this chapter runs with:

```sh
cargo nextest run -p motor_demo book_output_tiers
```

## One trait level per rate

An [[observe]] [[request]] names a [[trait level]], not a single property. A trait level is the root trait of the API, or
one trait nested in it with `ww_impl!`. The host picks an [[observe mode]] for each `+observe` property of the
level. The device then sends one update per level whenever any of those [[properties]] is due.

The motor controller puts its values into one trait per rate, so each rate is one level:

```rust
--8<-- "examples/motor_demo_api/src/lib.rs:root"
```

`Foc` holds the 21 values of the current loop, `Control` the setpoints and the values of the speed loop, and
`Telemetry` the counters. A level's properties are declared as in Basic. The first three of `Foc` are the phase
currents:

```rust
--8<-- "examples/motor_demo_api/src/lib.rs:foc"
```

The `+batched` after `+observe` lets a host get every sample of a value, not only the latest one;
[Every sample](every_sample.md) explains it. Until then, a `+batched` property is observed like any other.

## What an update carries

An update carries only the [[properties]] that are due at that moment. When `i_q` is due every millisecond and
`v_bus` every ten, nine updates in ten carry `i_q` alone. A property that is not due costs about one bit in the
update, so a level can hold many properties that are rarely sent.

This is why the level is the unit. Sending each value in an [[event]] of its own would repeat the event's [[head]] for every
value. An update pays its head once, however many values it carries. [Where the bytes
go](../examples/motor_demo.md#where-the-bytes-go) measures both on the motor demo.

## Asking for three levels

Every level with `+observe` [[properties]] has `observe(cfg)` on its generated [[client]]. `cfg` is the level's
`<Trait>Observe` struct, built with one [[method]] per property, each taking a mode. The motor demo's host [[observes]]
two currents every millisecond, the speed every ten milliseconds, and two counters on change:

```rust
--8<-- "examples/motor_demo/tests/it/book_tiers.rs:subscribe"
```

`FocObserve`, `ControlObserve` and `TelemetryObserve` are generated in each level's client module. A property left
out of the struct is not observed. `budget(40_000)` asks for 40 000 bytes per second for the `foc` level, and the
other two levels leave the budget to the device. `subscribe()` sends the [[request]] and returns an [[observer]] of the
level.

The device answers with what it applied, which an observer keeps as its `granted()`:

```rust
--8<-- "examples/motor_demo/tests/it/book_tiers.rs:granted"
```

`Granted` holds the modes the device applied, the budget in bytes per second, and the entries it refused. The
`control` level got the device's default budget of 20 000 bytes per second.

## Receiving updates

An observer's `recv()` returns the next update as an `Observed`. Its `value` is the level's `<Trait>Update`, with
one `Option` per `+observe` [[property]]: `Some` for each property the update carries. `t` is the device's time when it
took the values, and `missed` counts sends that were due but did not fit the budget. The test waits on the three
[[observers]] at once and turns each update into a line:

```rust
--8<-- "examples/motor_demo/tests/it/book_tiers.rs:recv"
```

It prints the first 11 ms after the motor has started, then the counts of one second:

```ww
--8<-- "docs/generated/motor_demo/tiers.txt"
```

Each level sends at its own rate. `foc` sends `i_q` and `phase` together every millisecond, in 25 bytes. `control`
sends the speed every 10 ms, and `telemetry` the time every 20 ms. The fault never changed, so after the first update
it costs nothing. The figure draws 40 ms of these updates.

<figure class="vz-figure" markdown="0">
--8<-- "docs/generated/motor_demo/observe_tiers.svg"
<figcaption>Updates of the three observed levels over 40 ms: one bar per update, as high as its bytes.</figcaption>
</figure>

## The latest values

An [[observer]] also keeps the latest value of each [[property]] in the level's `<Trait>Latest`. `with_latest(|l| ..)`
reads it without waiting for an update, which suits a display that redraws at its own pace. Each entry is a
`Sample` with the value, the device time and when it arrived.

## Several observers of one level

A program may [[observe]] one level from several places: a plot in one task, a logger in another. Each [[observer]] asks
for its own modes, and the host merges them into one [[request]] to the device. The merge takes the shortest period
and the biggest budget any observer asked for. The host sends the merged request again whenever the set of observers
changes:

- an observer comes;
- an observer changes its modes with `configure(cfg)`;
- an observer goes.

When the last observer is gone, the host turns the level off.

Every observer of a level receives every update of it, so an observer may get a [[property]] more often than it asked
for. A property observer, from `observe_<name>(mode)` as in Basic, receives only the updates that carry its
property.

## When the link goes down

[[Observers]] outlive a disconnect made with `disconnect().keep_streams()`. On the next [[connection]],
`resume_streams()` sends every level's [[request]] again, and each observer receives `ObserveEvent::Resumed` from
`recv_event()`. The device may or may not have kept what it [[observed]] before, so the host always asks again. A link
that is down for good ends the observers.

A device whose API predates observing, built with `ww_client_server` older than 0.2, can't be observed:
`subscribe()` fails with `Error::Unsupported`.

## From the command line and Python

`ww observe PATH` [[observes]] a level of any device it reaches, from the device's [[introspection]] data, without
generated code. `--rate MS` asks for every [[property]] periodically; without it, every property is sent on change. It
prints one line per update, with the updates per second and the bytes per second on the link. The Python module
observes a level the same way, as [Observing from Python](python_observing.md) shows. Both share one device
subscription per level with any generated [[observers]] of that level in the same program.

A program that forwards an API it wasn't compiled with observes a level by its path and gets the values as bytes, as
[Observing by path](in_process_levels.md#observing-by-path) shows.

The motor demo has a command of its own that observes its levels and counts what each costs. Its default run asks
for `foc` and `control` every 10 ms and for `telemetry` on change:

```sh
cargo run --release -p motor_demo -- observe --compare
```

## On the wire

An update is a `PropertyUpdate` [[event]]: the level's path, the time `t`, the `missed` count, and the update's data.
The data is a [`sparse` struct](../serdes/sparse.md): a header of presence
bits, then the present values in declaration order.

A `bool` takes one bit, but a value of a byte or more starts on a byte. A `bool` between two currents therefore
costs a byte of [[padding]]. Declare the `bool` [[properties]] of a level next to each other, so that their bits share a
byte.

## Where to go next

- [Budgets and missed updates](observe_budget.md): what the device grants, and what happens when a level asks for
  more than its budget.
- [The device's side of observing](observe_device.md): the device's state, its loop, and changes from an
  interrupt.
