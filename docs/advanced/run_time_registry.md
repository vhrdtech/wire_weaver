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

`let app = app.start(port)` then fixes the API and serves it on a medium. The loop keeps `app`. The unit comes from the type of the cell, and the firmware reads and writes plain numbers. `SETPOINT.get()` gives an `f32` in °C. The device checks the range at every write, and clients refuse a value outside it before they send it.

The mediums that come with `ww_sketch` are planned (`SRV-125` in [the feature trackers](../reference/feature_trackers.md)). Until then a firmware implements `ww_sketch::Port` for its own: read a packet, write a packet, and tell the time.

## The server beside a blocking loop

A prototype's loop waits: it reads a sensor, then waits 10 ms. `ww_sketch::poll()` serves the clients during the wait, in one of two ways, or in both:

- **An interrupt.** A periodic interrupt of the lowest priority calls `poll` every few milliseconds. Clients are served whatever the loop does.
- **The delay.** `app.delay_ms(10)` calls `poll` until the time is over. This needs no interrupt, but a loop that blocks elsewhere serves nobody meanwhile.

Each poll answers the [[request]]s that arrived. A poll that finds another one running returns at once, so nothing waits for a lock.

## Methods run in the loop

A poll copies the value of a property, but it does not run a method. The call waits in a queue, and `app.delay_ms` or `app.run` runs it in the loop. The next poll sends the reply. A method can therefore take its time and use whatever the loop uses, because the two never run at the same moment. A method that takes 200 ms delays the loop by 200 ms, and other clients still get their answers when an interrupt polls or the method waits with `app.delay_ms`.

The queue has limits, and a person sees them at the client:

| What happens | What the client shows |
|---|---|
| Four calls wait already. | The next call fails with `Overloaded`. |
| The loop does not run the method within the client's timeout, 1 s by default. | The call fails with a timeout. The method still runs when the loop comes to it, so a second call makes a second run. |
| The client disconnects while its call waits. | The call is forgotten and does not run. |

A call keeps its arguments and its return value in the queue, 64 bytes each at most. A method with longer ones is a mistake that `setup_error` names.

### A method that can't wait

A stop must not wait for the loop. `method_in_interrupt` registers a function that runs inside the poll, before the reply goes out. It sets a cell or a pin, and returns. While it runs, nothing else is served, and interrupts of the same or a lower priority wait:

| The function blocks for | What the client shows |
|---|---|
| Less than 1 s | Every reply is late by that time. |
| 1 s or more | The call fails with a timeout, although the function runs to its end. A request that waits as long times out too. |
| 10 s or more | The link is lost as well, and the client connects again when the function returns. |

`trigger` registers a method that only sets a flag. Its caller gets the answer at once, and the loop asks `HOMING.take()` when it is ready for the work.

## A registry of one's own

`ww_sketch` keeps its memory in the crate and serves one API. `ww_registry::Registry` underneath leaves both to the firmware. Its `Storage<ITEMS, MODEL>` has room for a number of items and for the bytes of the model. A `static_cell::ConstStaticCell` hands it out: the storage takes RAM, but neither flash nor stack.

`freeze` fixes the API and writes its model into the storage. The result serves in two places:

- **As the whole device.** `Frozen` is a backend of `ww_device`'s blocking and async servers, and `link_config` gives them the version and the hash. The properties are at the root, so a path is `setpoint`.
- **In a [[mount slot]].** `freeze_module` gives a [[mount module]] for the slot of a device with an API of its own ([A module slot](module_slot.md)). The slot also reads the model without docs, so the storage holds two models when there are docs.

Both give a `runner`. The firmware's loop calls `runner.run()` to run the methods, and `send_replies` next to each poll of the server sends what they returned. An async firmware waits for the two with `runner.called()` and `runner.replied()`.

An API never changes after `freeze`. Streams and [[observed]] properties are planned (`SRV-124`).

## Mistakes

The first mistake stays, and later calls do nothing, so a sketch needs no error handling. After a mistake the device doesn't serve half an API. It serves one property, `setup_error`, whose text names the item and the reason:

```text
two items are named `temp`
```

Someone who sees only the board can count blinks: `app.error()` returns the mistake, and `SetupError::blinks` is its number, from 1 for a full table to 10 for a method with too long arguments.

## C and Arduino

`ww_registry_c/include/ww_registry.h` is the same registry for C. Variables become properties, functions become methods, and the medium is packets in and out:

```c
--8<-- "tests/run_time_registry/c/oven.c:start"
```

The unit is its symbol. A symbol the library doesn't know is a mistake, not a new unit. Every call returns a number, 0 for no error. The loop calls `ww_run` to run the methods, and `ww_method_in_interrupt` registers one that can't wait. None of the other calls waits. `arduino/WireWeaver` has a thin C++ layer over the header. On boards whose `delay()` calls `yield()`, a sketch serves its clients and runs its methods during every `delay()`; on others it calls `WireWeaver.delay()`.

Both are at their beginning (`SRV-126` and `SRV-127`): `bool` and `float` properties and methods without arguments work, but there is no ready static library and no Arduino transport.

## Cost on a Cortex-M0+

The bench `just registry-budget` builds an API of eight properties with six types and two methods, and measures it for `thumbv6m`. Flash is the whole image. The *floor* beside it is an image with a generated server of one method on the same bench. The stack is painted below each step under QEMU.

| | `fw-z` | `fw-3` |
|---|---:|---:|
| Flash, bytes | 51,078 | 95,694 |
| Flash with the short SHA-256, bytes | 42,126 | 86,614 |
| Flash of the floor, bytes | 13,786 | 18,362 |
| Storage in RAM, bytes | 3,184 | 3,184 |
| Stack of the registration, bytes | 556 | 524 |
| Stack of `freeze`, bytes | 2,200 | 2,192 |
| Stack of a read, bytes | 532 | 296 |
| Stack of a write, bytes | 552 | 288 |
| Stack of the poll that takes a call, bytes | 532 | 304 |
| Stack of the loop that runs it, bytes | 708 | 560 |
| Stack of the poll that sends its reply, bytes | 256 | 184 |

The queue of four calls takes 496 bytes of the storage. At `fw-z`, `freeze` takes 663,990 instructions once at start, and a read or a write takes 2,430 to 2,800. A call takes 2,265 in the poll, 1,914 in the loop, and 360 for its reply.

The API's hash is a SHA-256, and its fast form takes 9 KB of flash. The compiler flag `--cfg sha2_backend_soft="compact"` in the firmware's `.cargo/config.toml` selects a short form. The hash then takes 107,000 more instructions, once at start.
