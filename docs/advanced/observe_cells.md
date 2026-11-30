---
level: advanced
---

# Sampling in an interrupt

A power converter computes its inductor current and its voltages once per switching period. It does so in an
interrupt that runs hundreds of thousands of times a second. `sample(t, values)` from [Every sample](every_sample.md)
takes the whole row as one value. The interrupt first builds the row on its stack, and the sampler then copies it into
the [[batch]].

For a level sampled in an interrupt, [[observe cells]] avoid that copy. The interrupt writes each value
into a ring of atomics where it computes it, and `poll_properties` reads the ring later, in the [[event]] loop.

The API and the wire don't change. Cells are the firmware's choice per level, and a host can't tell which one a
device uses. This chapter shows the cells of a buck converter's power stage, and then a firmware that takes no
samples at all.

The API is [`examples/power_stage_api/src/lib.rs`], three `+observe+batched` values of a buck converter. The firmware
is the high-rate benchmark of the Cortex-M examples in [`examples_mcu/mcu_qemu/src/high_rate.rs`], which counts what
each step costs on a Cortex-M3, a Cortex-M4F and an STM32H725.

```rust
--8<-- "examples/power_stage_api/src/lib.rs:api"
```

## Choosing cells

`observe_cells` in the `ww_codegen!` call names the levels that use cells, by their field name in `ObserveState`.
The root level is `root`, and the motor demo's `foc` is `root_foc`. Several names are separated by commas.

```rust
--8<-- "examples_mcu/mcu_qemu/src/high_rate.rs:codegen"
```

`observe_batch` sets the rows of a [[batch]] and `observe_outbox` the bytes of the level's outbox, as for a level without
cells.

## On a microcontroller

The cells, the [[batches]] and the [[observe]] state are big: a few kilobytes each. On a microcontroller they live in
`static`s, built in place. The cells' type has a `const fn new`, so it is a plain `static`. The batches and the state
are built into `StaticCell`s:

```rust
--8<-- "examples_mcu/mcu_qemu/src/high_rate.rs:statics"
```

`ObserveBatches::init` and `ObserveState::init` write each part where it stays, with a few dozen bytes of stack. The
cells' reader goes into the batches, and the cells' writer to the interrupt:

```rust
--8<-- "examples_mcu/mcu_qemu/src/high_rate.rs:setup"
```

Never build the state by value with `new` and move it into place on a microcontroller. Building it on the stack
needs a few times its size in stack: 31.6 KB for the motor demo's `foc` level. That is more than a small part has. The
`init` functions take 8 bytes of stack at `opt-level = 3` and 72 bytes at `"z"` for the same level on a Cortex-M4F.

## Writing a row

The interrupt has one setter per `+batched` [[property]] of the level, and `commit(t)` ends the row:

```rust
--8<-- "examples_mcu/mcu_qemu/src/high_rate.rs:row"
```

Each setter is a few relaxed stores into the row being written. `commit` publishes the row between two fences when
a host [[observes]] the level in `Samples` mode and `t` is on its grid; otherwise it drops it. There is no lock and no
read-modify-write, and nothing but the values on the stack. A debug build panics at `commit` when a setter of the row
was not called; a release build pays nothing for that check.

With nobody observing, the setters still store. An interrupt that computes a value only to observe it can skip the
work with `if w.is_sampling() { .. }`.

`<Level>Cells::writer()` hands out the one writer. It is `Send` but not `Sync`, so it moves into the interrupt and no
second writer can exist. Dropping it gives it back.

## Reading the ring

Each `poll_properties` copies the rows committed since the last one into a staging [[batch]]: the time and the columns
of the [[observed]] [[properties]] only. It then encodes and sends the batch as the sampler's batches are sent, with the
same bytes on the wire.

A ring of `R` rows, `<Level>Cells<R>`, holds what the interrupt commits between two calls of `poll_properties`, and
`R - 1` rows can wait. A row the interrupt writes over before it was read is dropped and counted in `missed`. A row
is never sent with the values of two different rows.

While a sealed batch waits for budget or room, the sampler of [Every sample](every_sample.md) fills its second batch
and loses the rows past it. The cells keep up to `R - 1` rows in the ring and send them later, so they lose fewer.
When nothing waits, both send the same bytes.

The property types need `SeriesCells`, which `#[derive_shrink_wrap(.., series(cells))]` gives a struct; `ww_si`
quantities, numbers and `bool` have it. `ww api scaffold --observe-cells root` writes the `static`, the state's type
and the `ww_codegen!` argument.

## What cells cost

The table shows the motor demo's 21 `foc` values, measured with the cycle counter on an STM32H725 at 540 MHz. A row
through cells takes fewer cycles and much less stack than a row through `sample()`:

| A row of 21 values, observed | `opt-level = "z"` | `opt-level = 3` | Stack |
|---|---|---|---|
| `sample()` | 412 cycles | 419 cycles | 108-116 B |
| cells | 354 cycles | 328 cycles | 44-52 B |

The copy moves into `poll_properties`, so the total CPU is about the same. What the interrupt saves, the [[event]] loop
spends copying the ring: about 440 cycles a row at `opt-level = 3` with all 21 values [[observed]]. Both send the same
bytes and take the same RAM, 8 656 bytes for this level. [Inside
batching](batching_inside.md#observe-cells-measured) has the full table.

## A firmware that takes no samples

`+batched` says two things. It sets the API's shape, a `Batched` slot that a host may fill with samples, and it lets
a device keep every sample. The second is the firmware's choice. A firmware that never takes samples, for example
because they are an optional feature of the product, leaves them out with `observe_samples = false`:

```rust
--8<-- "examples_mcu/mcu_qemu/src/bin/flash_batched_no_samples.rs:no_samples"
```

The [[batches]], the samplers, the outboxes and the scratch are then not generated. `ObserveState` and `poll_properties`
are those of an API without `+batched` [[properties]], so no batch or `Series` encoder is linked. On a Cortex-M0+ at
`opt-level = "z"` this saves about 20 KB of flash on a level of four properties, as [the flash
budget](../nomicon/flash_left_out.md#no-samples-no-encoder-srv-56) measures. `observe_batch`, `observe_outbox` and
`observe_cells` size batches that no longer exist, so each is a compile error next to it.

Everything a host sees of the API stays the same: the [[introspection]] data, the API hash and the [[snapshot]]. The other
modes send `One` values, byte for byte what a firmware with samples sends. A [[request]] for `Samples` mode is refused for
that property with `ModeNotSupported`, and the rest of the request applies.

The firmware also says so when a host connects, in `ImageFacts::no_observe_samples` of the link's device info. The
API hash can't say it, since two [[firmware images]] of one API share it. A client that asks for `Samples` from such a
device stops before sending, with `Error::Unsupported`. That covers generated [[clients]], the [[dynamic client]],
`ww observe --samples` and Python.

The switch belongs to the firmware's `ww_codegen!` call, not to the [[API crate]]. The API crate is shared with every
client, so an attribute there would change the API for a choice one firmware makes.

## Where to go next

- [Inside batching](batching_inside.md): sealing, the store, and the measured cost per sample on a microcontroller.
- [Batching streams](batched_streams.md): the same [[batches]] for a [[stream]].
