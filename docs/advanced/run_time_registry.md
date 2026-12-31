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

With its feature `rtt`, `ww_sketch` serves over a debug probe. [A prototype in one file](../basic/sketch.md) runs a sketch over the USB of a Raspberry Pi Pico. For another medium a firmware implements `ww_sketch::Port`: read a packet, write a packet, and tell the time.

When the API has settled, `ww api trait` prints it as an API crate. [From a prototype to a project](prototype_to_project.md) shows the steps.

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
- **In a [[mount slot]].** `freeze_module(clock)` gives a [[mount module]] for the slot of a device with an API of its own ([A module slot](module_slot.md)). The slot also reads the model without docs, so the storage holds two models when there are docs. The `clock` is a function that returns the time, because a slot does not pass it on.

Both give a `runner`. The firmware's loop calls `runner.run()` to run the methods. Next to each poll of the server, `Frozen::poll` sends what they returned, the [[observed]] properties that changed, and the batches of streams. An async firmware waits for the first two with `runner.called()` and `runner.replied()`. While `is_watched()` is true, it also polls every few milliseconds, because a changed cell wakes nobody.

An API never changes after `freeze`.

## Live values and plots

A client can observe any property. When the cell changes, the next poll sends its value to the client, and the firmware does nothing for it. Several changes between two polls give one update with the last value. An observed property therefore suits a display, but not a plot that needs every sample.

A [[stream]] carries every sample. The firmware declares a queue in a `static`, for example `static LEVEL: Stream<Celsius, 64> = Stream::new();`, and registers it with `app.stream("level", &LEVEL).batched(Millis::new(50))`. The loop or an interrupt then calls `LEVEL.push(21.5)`, which never waits. Every 50 ms a poll sends the samples in the queue as one batch, or earlier when the queue is half full.

A full queue drops the new sample and counts it, and the client sees a gap of that length. While no client has the stream open, each poll empties the queue. A stream carries numbers and `bool`. A text or an enum is a mistake that `setup_error` names.

Up to four clients can observe properties and open streams at the same time. A fifth one gets `Overloaded`. The clients share the rates: the last request to observe a property sets how often it is sent. Together, the updates take at most 5,000 bytes each second unless a client asks for another limit, and never more than 20,000.

### A firmware without live values

Live values cost about 10 KB of flash, also in a firmware that registers no stream, because every property can be observed. A firmware that needs the space turns off the cargo feature `live` of `ww_sketch`, `ww_registry`, or `ww_registry_c` with `default-features = false`. Clients then read properties as before, and the model tells them that nothing can be observed.

## Mistakes

The first mistake stays, and later calls do nothing, so a sketch needs no error handling. After a mistake the device doesn't serve half an API. It serves one property, `setup_error`, whose text names the item and the reason:

```text
two items are named `temp`
```

Someone who sees only the board can count blinks. `app.blink_error(..)` blinks the number of the mistake on an LED, from 1 for a full table to 11 for one stream under two names. `app.error()` returns the mistake itself.

## C and Arduino

`crates/device/ww_registry_c/include/ww_registry.h` is the same registry for C. Variables become properties, functions become methods, and the medium is packets in and out:

```c
--8<-- "tests/run_time_registry/c/oven.c:start"
```

The unit is its symbol. A symbol the library doesn't know is a mistake, not a new unit. Every call returns a number, 0 for no error. The loop calls `ww_run` to run the methods, and `ww_method_in_interrupt` registers one that can't wait. None of the other calls waits. `arduino/WireWeaver` has a thin C++ layer over the header. On boards whose `delay()` calls `yield()`, a sketch serves its clients and runs its methods during every `delay()`; on others it calls `WireWeaver.delay()`.

The C interface also has the other number types, texts, enums, methods with arguments, streams, and serial and UDP framing. [An API in C](registry_c.md) describes it and the static library. The Arduino library is at its beginning (`SRV-127` in [the feature trackers](../reference/feature_trackers.md)): it has no transport of its own yet.

## Cost on a Cortex-M0+

The bench `just registry-budget` builds an API of eight properties with six types, two methods, and a stream, and measures it for `thumbv6m`. Flash is the whole image. The *floor* beside it is an image with a generated server of one method on the same bench. The stack is painted below each step under QEMU.

| | `fw-z` | `fw-3` |
|---|---:|---:|
| Flash, bytes | 63,518 | 118,466 |
| Flash with the short SHA-256, bytes | 54,566 | 109,386 |
| Flash without the feature `live`, bytes | 53,330 | 102,898 |
| Flash of the floor, bytes | 14,366 | 19,882 |
| Storage in RAM, bytes | 3,600 | 3,600 |
| Stack of the registration, bytes | 572 | 524 |
| Stack of `freeze`, bytes | 2,280 | 2,232 |
| Stack of a read, bytes | 508 | 296 |
| Stack of a write, bytes | 528 | 288 |
| Stack of the poll that takes a call, bytes | 508 | 304 |
| Stack of the loop that runs it, bytes | 708 | 576 |
| Stack of the poll that sends its reply, bytes | 720 | 600 |
| Stack of a push into a stream, bytes | 64 | 64 |
| Stack of the poll that sends a batch, bytes | 1,048 | 1,076 |
| Stack of the poll that sends an update, bytes | 776 | 740 |

The queue of four calls takes 496 bytes of the storage. The instructions are counted on a Cortex-M3 under QEMU:

| Instructions | `fw-z` | `fw-3` |
|---|---:|---:|
| `freeze`, once at start | 699,191 | 517,635 |
| A read | 3,297 | 1,775 |
| A write | 3,666 | 2,477 |
| A call: the poll that takes it, the loop, and the reply | 7,027 | 4,284 |
| A push into a stream | 47 | 49 |
| A poll that sends a batch of ten `f32` | 8,319 | 5,481 |
| A poll that sends one update | 4,279 | 2,559 |
| A poll with nothing to send, one property observed | 1,765 | 1,234 |
| A request to observe eight properties | 54,721 | 43,554 |

These numbers explain the defaults. At `fw-z`, 5,000 bytes each second are about 500 updates of 10 bytes, or 2.1 million instructions each second. That is an estimated 6 % of a 48 MHz Cortex-M0+. A batch every 50 ms takes 166,000 instructions each second for each stream.

The API's hash is a SHA-256, and its fast form takes 9 KB of flash. The compiler flag `--cfg sha2_backend_soft="compact"` in the firmware's `.cargo/config.toml` selects a short form. The hash then takes 107,000 more instructions, once at start.
