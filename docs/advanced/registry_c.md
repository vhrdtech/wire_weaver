---
level: advanced
---

# An API in C

A firmware in C can have an API too. `ww_registry_c` is the C interface of [the registry](run_time_registry.md): the firmware hands its variables and functions to a library at start, and clients see properties, methods, and streams with units and docs. The library allocates nothing, and none of its calls waits for a client.

This page builds an API step by step. The header [`ww_registry.h`](https://github.com/vhrdtech/wire_weaver/blob/master/crates/device/ww_registry_c/include/ww_registry.h) describes every call. Its functions and error numbers don't change between versions.

## A first API

The memory comes from the firmware. `WW_STORAGE(memory, 6, 1024)` declares room for six items and for 1,024 bytes of the *model*, the description that clients download. The app is put together, started, and never freed:

```c
--8<-- "tests/run_time_registry/c/oven.c:start"
```

Each variable stays an ordinary C variable. The library copies it between `ww_port_lock` and `ww_port_unlock`, two functions that the firmware provides. The firmware takes the same lock where it needs more than one access of the CPU, such as for a `double` on a 32-bit core or for a text.

The library does nothing but copy while it holds the lock for a property. The longest text takes the longest, 200 bytes in one copy. The library checks and encodes the text after it has released the lock.

## Types and units

There is one call for each type, from `ww_property_bool` to `ww_property_f64`. The last argument is the symbol of the unit, such as `"V"`, `"ms"`, or `"%"`. A symbol that the library doesn't know is an error, not a new unit.

Three kinds of property need more than a pointer and a unit:

- **A range.** `ww_range_i64(app, -10, 10)` limits the number registered last. The device refuses other values, and clients refuse them before they send. An end of `ww_range_u64` is `INT64_MAX` at most, because the model holds the ends as signed numbers.
- **A text.** `ww_property_text` takes an array of `char` and its size, 200 bytes at most.
- **An enum.** `ww_property_choice(app, "mode", &mode, "Mode", "Off, Heat, Hold")` gives names to the values 0, 1, and 2 of a `uint8_t`.

The names of an enum need room in the storage. `WW_ITEMS_CHOICE(3)` says how many items an enum with three names counts for.

## Methods with arguments

A method without arguments is a function that gets a context pointer. One with arguments also gets a *call*, from which it asks for each argument by its position:

```c
--8<-- "tests/run_time_registry/c/lab.c:function"
```

The registration names the arguments and then declares a type for each of them, in order. The return value comes last:

```c
--8<-- "tests/run_time_registry/c/lab.c:method"
```

The library decodes and checks all arguments before it runs the function. `ww_arg_f32` fails only when the function asks for another type than it declared. A method that returns nothing although it declared a return value gives its caller an error.

A method counts for `WW_ITEMS_METHOD(2)` items, with the number of its arguments in the parentheses.

Methods run in the loop, inside `ww_run`. `ww_method_in_interrupt` and `ww_method_with_in_interrupt` register the few that can't wait. [Methods run in the loop](run_time_registry.md#methods-run-in-the-loop) explains the difference and its limits.

## Streams

A stream sends every item, for example to plot a signal. Its queue is memory of the firmware, and pushing an item needs no app and never waits:

```c
--8<-- "tests/run_time_registry/c/lab.c:stream"
```

The queue holds what the firmware pushes between two batches, twice. This one has 16 places, which is enough for 1,000 items each second at a batch every 5 ms:

```c
--8<-- "tests/run_time_registry/c/lab.c:register-stream"
```

A push into a full queue returns `WW_QUEUE_FULL` and drops the item. Clients see a gap of the right length in the stream, and `ww_dropped` gives the total.

## The medium

The library doesn't know the hardware. The firmware passes what it receives to `ww_received`, and the library sends through a callback. The start call selects how messages are framed:

| Start call | `send` gets | `ww_received` takes |
|---|---|---|
| `ww_start` | A USB packet of up to 64 bytes | One USB packet |
| `ww_start_serial` | The next bytes of a serial line (UART) | Bytes in pieces of any length |
| `ww_start_udp` | A datagram of up to 1,452 bytes | One datagram |

On a serial line every packet has a checksum, so a damaged byte costs one packet. Nothing is sent again: the request in that packet times out at the client.

Over UDP the firmware remembers the address of its client. It takes a datagram from another address only while `ww_is_connected` returns `false`. The two buffers for whole datagrams come from `WW_UDP_BUFFERS`, 3,160 bytes. Anyone who reaches the port can use the device, because UDP has no authentication.

A firmware links the code of the one framing that it starts.

## Which call belongs where

Calls for one app may come from the loop and from interrupts. A call that finds another one running returns `WW_BUSY` and does nothing, so no context waits for another.

| Call | At start | In the loop | In an interrupt | While a method runs |
|---|---|---|---|---|
| `ww_new`, registrations, start calls | Yes | No | No | No |
| `ww_received`, `ww_poll` | After the start | Yes | Yes | Yes, for a method in the loop |
| `ww_run` | After the start | Yes | No | Returns `WW_BUSY` |
| `ww_push_f32` and its relatives | After `ww_stream` | Yes | Yes | Yes |
| `ww_is_connected`, `ww_dropped` | Yes | Yes | Yes | Yes |

A layer over this interface, such as an Arduino library, follows from the table:

- **`setup()`** makes the app, registers the items, and starts.
- **`yield()`**, which a waiting loop calls, passes on what was received, then calls `ww_poll` and `ww_run`. Inside a method `ww_run` does nothing, and the clients are still served.
- **A periodic interrupt** passes on what was received and calls `ww_poll`. It never calls `ww_run`, because methods would then run in the interrupt.

An interrupt that receives a packet while the loop is inside the library gets `WW_BUSY`. It keeps the packet and offers it again at its next turn. A firmware avoids this case when all calls after the start come from one context.

## Errors

Every call returns a number, and `WW_OK` is 0. The numbers from 1 to 11 are mistakes of the registration. The first one stays: later calls return it too, and the device serves the property `setup_error`, which explains it in words. A firmware may therefore ignore the results.

The numbers from 100 on concern only the call that returned them, such as a null pointer or a call at the wrong time. That call did nothing.

## The static library

`just registry-c` builds the library for five kinds of core and puts it beside its header into `target/registry-c/out`:

| Target | Cores | Examples |
|---|---|---|
| `thumbv6m-none-eabi` | Cortex-M0, M0+ | RP2040, SAMD21, STM32G0 |
| `thumbv7m-none-eabi` | Cortex-M3 | STM32F1, SAM3X |
| `thumbv7em-none-eabihf` | Cortex-M4F, M7F | STM32F4, SAMD51, nRF52 |
| `thumbv8m.main-none-eabihf` | Cortex-M33F | RP2350 |
| `riscv32imc-unknown-none-elf` | RV32IMC | ESP32-C3 |

A firmware without streams and observed properties saves about 10 KB of flash with a library built without the cargo feature `live`: add `--no-default-features` to the `cargo rustc` line of the recipe. The calls `ww_stream` and `ww_push_*` are missing from that library.

The firmware provides three functions. `ww_port_lock` turns interrupts off and returns their state before, and `ww_port_unlock` restores it. Pairs of them may be inside each other. `ww_port_panic` runs when the library finds a fault in itself. It brings the outputs to their safe state and resets the chip.

The cores with a floating-point unit use the hard-float calling convention, so the firmware must be compiled for it as well.
