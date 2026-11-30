---
level: advanced
---

# Every sample

The [observe modes](../basic/observing.md#modes) send a [[property]]'s current value, at most once per update. That suits
a value a host reads as a state: a mode, a fault, a temperature. A value sampled faster than updates go out loses
everything between two updates. Take a host that plots the speed of a motor every millisecond, at the speed loop's rate.
It would need a thousand updates a second for one value.

A [[batched property]] keeps every sample. The device collects the samples of a level in a [[batch]] and sends the
batch in one update. A thousand samples a second then take about fifty updates. This chapter [[observes]] two values of the
motor demo's speed loop sample by sample, and shows what the device does to collect them.

The host side is in [`examples/motor_demo/tests/it/book_samples.rs`]. The device side comes from the logic analyzer
example in [`examples/capture/src/device.rs`], which samples its supply voltage once per recorded block.

## Declaring a batched property

`+batched` after `+observe` marks a [[property]] whose samples a host may ask for:

```rust
--8<-- "examples/capture_api/src/lib.rs:observed"
```

Every measured value of the motor demo's `Foc` and `Control` levels is `+batched` too. `+batched` alone, without
`+observe`, is an error. A property whose type borrows, such as bytes, a string or a vector, can't be `+batched`.

The property's slot in the level's `<Trait>Update` becomes a `BatchedOwned<T>`. `One(value)` is a single value, as
every other mode sends it. `Samples(series)` is a [[batch]] of samples, written as a compressed
[`Series`](../serdes/series.md).

## Asking for every sample

The [[observe mode]] `samples(max_age)` asks for every sample of a `+batched` [[property]]. `max_age` is how long a sample
may wait on the device before its [[batch]] goes out: the latency the host accepts. The motor demo's host asks for the
speed and the torque, each sample at most 20 ms old:

```rust
--8<-- "examples/motor_demo/tests/it/book_samples.rs:subscribe"
```

`samples_every(every, max_age)` takes the first sample in each `every` instead of all of them. For a whole level,
`ControlObserve::default().samples(max_age)` puts every `+batched` property of `Control` into this mode.

## Receiving the samples

The samples of one level are taken together, so an update carries their times once, in `Observed::sample_times`.
`into_samples` pairs each sample with its time:

```rust
--8<-- "examples/motor_demo/tests/it/book_samples.rs:recv"
```

`into_samples` also handles `One`, which comes with the update's own `t`. A number of samples that doesn't match the
times is an error: the update is malformed.

The speed loop runs at 1 kHz, and the speed arrives in [[batches]] of about 20 samples:

```ww
--8<-- "docs/generated/motor_demo/samples.txt"
```

Twenty-one samples of both values took 72 bytes. A value of the speed alone, sent in an update of its own, takes
about 19 bytes. The figure shows the samples taken over 60 ms and the updates that carried them.

<figure class="vz-figure" markdown="0">
--8<-- "docs/generated/motor_demo/batched.svg"
<figcaption>Samples of the speed taken once a millisecond, and the three updates that carried them: each update holds the samples of about 20 ms.</figcaption>
</figure>

A [[property]] [[observer]], from `observe_speed(samples(max_age))`, receives one `Observed` per sample instead, each with
its own `t`, whether the device sent one value or a batch. The level's `<Trait>Latest` keeps the newest sample.

## Taking samples on the device

The generated code has a `<Level>Sampler` for each level with `+batched` [[properties]]. Its `sample(t, values)` takes
one row: the time and one value per `+batched` property of the level, in the level's `<Trait>Samples` struct. The
logic analyzer measures its supply once per recorded block and hands the value to the root level's sampler:

```rust
--8<-- "examples/capture/src/device.rs:vio_sample"
```

`sample` is quick and takes no lock. One atomic load tells whether any host wants this sample. A host wants it when a
property of the level is in `Samples` mode and the sample is on the level's grid. Then the row goes into
the [[batch]] being filled. Nothing is encoded yet.

The batches live in the [[observe]] state, built with the level's `ObserveBatches`:

```rust
--8<-- "examples/capture/src/device.rs:batches"
```

`DEFAULT_POLICY` picks how the `Series` columns are compressed. `poll_properties` encodes the sealed [[batches]] and
sends them. It takes one more argument for that: a `Scratch`, where it rebuilds one column of a batch while it writes
it. `ww api scaffold` writes the batches, the scratch size and the `ww_codegen!` arguments for an API.

## How batches fill and go

Each level with `+batched` [[properties]] has two [[batches]] of `observe_batch` rows, 32 by default, set in the
`ww_codegen!` call. The sampler fills one while `poll_properties` encodes the other. A batch is sealed when it is
full, when its worst case reaches what fits one update, or when its first sample is `max_age` old.

`poll_properties` encodes a sealed batch, column by column, into the level's outbox: the time column once, then the
column of each property in `Samples` mode. The outbox holds `observe_outbox` bytes, 4 096 by default, and sends its
batches whole, one per update, as the budget allows.

Samples are lost in two cases, and both count in the next update's `missed`:

- The sampler fills both batches before `poll_properties` takes one: the rows past them are lost.
- The outbox is full, or the budget can't keep up: the oldest batches go.

The two batches take RAM for two times `observe_batch` rows, each row the time and every value. For the motor demo's
21 `foc` values at 32 rows, that is about 8.4 KB.

## Limits the device sets

Encoding costs the device CPU for every sample it takes, also for a [[batch]] the budget then drops. A host could ask
for more than the CPU has, so `ObserveLimits` restricts `Samples` mode:

| Limit | What it does |
|---|---|
| `samples_max_age_us` | the range `max_age` is clamped to: 1 ms to 10 s by default |
| `samples_min_every_us` | the shortest `every`: 0 by default, every sample |

The `Samples` entries of one level share one grid and one age. The device gives them the finest `every` and the
shortest `max_age` any of them asked for, and `granted()` says so. Set `samples_min_every_us` on a microcontroller
from what its CPU affords: [Inside batching](batching_inside.md#which-rates-fit-an-mcu) has the measured cost per
sample.

`Samples` mode is refused with `ModeNotSupported` for a [[property]] without `+batched`, as
[Budgets](observe_budget.md#asking-for-too-much) shows, and for a `+batched` property under a [[resource]] [[array]]
(API-64).

## From the command line and Python

`ww observe PATH --samples MS` prints one line per sample, with `MS` as the maximum age. The Python module gives the
samples one by one, or a whole [[batch]] as numpy columns with `recv_batch()`, as
[Observing from Python](python_observing.md) shows.

## Where to go next

- [Sampling in an interrupt](observe_cells.md): [[observe cells]], which an interrupt writes value by value, and a
  firmware that takes no samples.
- [Inside batching](batching_inside.md): how a [[batch]] is sealed and encoded, and what it costs a microcontroller.
