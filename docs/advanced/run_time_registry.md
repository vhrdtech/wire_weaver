---
level: advanced
---

# An API built at start

An [[API crate]] and `ww_codegen!` suit a product: the API is a trait, and the compiler checks the firmware against it. A prototype changes its API every hour, and some firmware learns only at start which sensors are connected. For both, `ww_registry` builds the API at run time with a few calls, without a trait, a macro or a heap.

Clients can't tell the difference. The device sends the same model a generated server sends, so `ww`, Python, and the dynamic client show names, docs, units, and ranges.

## A prototype

`ww_sketch` is the shortest way. A *cell* is a value in a `static` that the firmware and its clients share. The sketch registers cells as properties and functions as methods:

```rust
--8<-- "tests/run_time_registry/src/sketch.rs:sketch"
```

`app.start(port)` then fixes the API and serves it on a medium. The unit comes from the type of the cell, and the firmware reads and writes plain numbers. `SETPOINT.get()` gives an `f32` in °C. The device checks the range at every write, and clients refuse a value outside it before they send it.

The mediums that come with `ww_sketch` are planned (`SRV-125` in [the feature trackers](../reference/feature_trackers.md)). Until then a firmware implements `ww_sketch::Port` for its own: read a packet, write a packet, and tell the time.

## The server beside a blocking loop

A prototype's loop waits: it reads a sensor, then calls `delay_ms(10)`. The server runs beside it. A periodic interrupt of the lowest priority calls `ww_sketch::poll()` every few milliseconds, and each poll answers the [[request]]s that arrived. The loop itself may call `poll` as well. A poll that finds another one running returns at once, so nothing waits for a lock.

A method's function runs inside the poll. It sets cells or starts something, and returns. Longer work belongs in the loop: `trigger` registers a method that only sets a flag, and the loop asks `HOMING.take()`.

A function that blocks all the same delays everything the server does, and interrupts of the same or a lower priority too. This is what a person sees at the client:

| The function blocks for | What the client shows |
|---|---|
| Less than 1 s | Every reply is late by that time. |
| 1 s or more | The call fails with a timeout, although the function runs to its end. A request that waits as long times out too. 1 s is the client's default request timeout. |
| 10 s or more | The link is lost as well, and the client connects again when the function returns. |

## A registry of one's own

`ww_sketch` keeps its memory in the crate and serves one API. `ww_registry::Registry` underneath leaves both to the firmware. Its `Storage<ITEMS, MODEL>` has room for a number of items and for the bytes of the model. A `static_cell::ConstStaticCell` hands it out: the storage takes RAM, but neither flash nor stack.

`freeze` fixes the API and writes its model into the storage. The result serves in two places:

- **As the whole device.** `Frozen` is a backend of `ww_device`'s blocking and async servers, and `link_config` gives them the version and the hash. The properties are at the root, so a path is `setpoint`.
- **In a [[mount slot]].** `freeze_module` gives a [[mount module]] for the slot of a device with an API of its own ([A module slot](module_slot.md)). The slot also reads the model without docs, so the storage holds two models when there are docs.

An API never changes after `freeze`. Streams and [[observed]] properties are planned (`SRV-124`).

## Mistakes

The first mistake stays, and later calls do nothing, so a sketch needs no error handling. After a mistake the device doesn't serve half an API. It serves one property, `setup_error`, whose text names the item and the reason:

```text
two items are named `temp`
```

Someone who sees only the board can count blinks: `start` returns the mistake, and `SetupError::blinks` is its number, from 1 for a full table to 9 for an item the build can't serve.

## C and Arduino

`ww_registry_c/include/ww_registry.h` is the same registry for C. Variables become properties, functions become methods, and the medium is packets in and out:

```c
--8<-- "tests/run_time_registry/c/oven.c:start"
```

The unit is its symbol. A symbol the library doesn't know is a mistake, not a new unit. Every call returns a number, 0 for no error, and none of them waits. `arduino/WireWeaver` has a thin C++ layer over the header.

Both are at their beginning (`SRV-126` and `SRV-127`): `bool` and `float` properties and methods without arguments work, but there is no ready static library and no Arduino transport.

## Cost on a Cortex-M0+

The bench `just registry-budget` builds an API of eight properties with six types and two methods, and measures it for `thumbv6m`. Flash is the whole image. The *floor* beside it is an image with a generated server of one method on the same bench. The stack is painted below each step under QEMU.

| | `fw-z` | `fw-3` |
|---|---:|---:|
| Flash, bytes | 48,890 | 92,542 |
| Flash with the short SHA-256, bytes | 39,938 | 83,462 |
| Flash of the floor, bytes | 13,786 | 18,362 |
| Storage in RAM, bytes | 2,688 | 2,688 |
| Stack of the registration, bytes | 548 | 420 |
| Stack of `freeze`, bytes | 2,184 | 2,184 |
| Stack of a read, bytes | 524 | 304 |
| Stack of a write, bytes | 544 | 288 |
| Stack of a call, bytes | 524 | 280 |

At `fw-z`, `freeze` takes 663,980 instructions once at start, and a read, a write, or a call takes 2,394 to 2,768.

The API's hash is a SHA-256, and its fast form takes 9 KB of flash. The compiler flag `--cfg sha2_backend_soft="compact"` in the firmware's `.cargo/config.toml` selects a short form. The hash then takes 107,000 more instructions, once at start.
