---
level: advanced
---

# One board calls another

A [[client]] usually runs on a computer. Firmware can have one too. A bootloader then reads its new image from the
main board, and a controller follows the readings of a sensor board. Both use the same [[API trait]] and the same
bytes as a client on a computer, so the board that is called can't tell them apart.

The client for firmware needs no allocator and no operating system. All of its memory is set aside when you build
the firmware. This page starts with the smallest client, which blocks. It then shows calls from async tasks, streams,
observed properties, and sinks. The last part is about the nodes of one bus.

## A client that blocks

A bootloader does one thing at a time. It has no executor, so its client waits inside each call. The API that it calls is
an ordinary one:

```rust
--8<-- "examples/boot_api/src/lib.rs:api"
```

The argument `client = "embedded"` generates a client for firmware, and `use_async = false` makes its calls block:

```rust
--8<-- "examples/boot_loader/src/lib.rs:client"
```

The macro writes the struct `MainMcu` with one method per item of the trait. It also writes two things that the client
is set up with. `MESSAGE_LEN` is the longest message of this API, which the receive buffer must hold. The function
`link_config` says which API the client expects at the other end.

`MainMcu::connect` takes the line, a clock, and the buffers, and sets up the link. Each call then borrows the client:

```rust
--8<-- "examples/boot_loader/src/lib.rs:update"
```

The client never repeats a call by itself, because a repeated call can do its work twice. Reading an image changes
nothing, so this function asks again after a timeout.

A line is anything that sends and receives packets, such as a UART with [packet framing](../transport/uart.md).
Run `cargo nextest run -p boot_loader` to see the update over a simulated line that loses packets.

## Calls from async tasks

In async firmware several tasks may call the same board. One loop owns the line, and the tasks reach it through
memory that they share. The figure shows the parts.

<figure class="vz-figure" markdown="0">
--8<-- "docs/figures/board_client.svg"
<figcaption>Tasks never touch the line. A call waits in a slot of <code>Peer</code>, and the items of a stream wait in
the ring of <code>Stream</code>. Only the loop talks to the other board.</figcaption>
</figure>

With `use_async = true` each call is a future:

```rust
--8<-- "tests/client_routes/src/harness.rs:codegen"
```

A `Peer` stands for the board to call, and firmware keeps it in a `static`. It has a fixed number of slots, two here. A slot
holds one request and later its answer, so two calls can be under way at once. A third one waits until a slot is free.
`SLOT_LEN` is the length that the longest request or answer of the API needs.

A task that stops waiting, for example because of a timeout, simply drops the future. The slot belongs to the
static, not to the future, so the loop never writes into memory that is gone.

The loop runs in a task of its own. A `Client` waits for something to do, then does it:

```rust
--8<-- "tests/client_routes/src/harness.rs:loop"
```

The loop connects, and it connects again after the link was lost. `with_routes` is needed only for streams, observed
properties, and sinks. A client without it has no code for them.

### A board that is called too

A board can serve an API and call other boards on the same line or bus. It then needs no `Client`. Its server takes
the links instead, with `Server::with_peers`, and one loop does both.

A handler of that server must not wait for a call. The loop runs the handler, so nobody would send the request. The
handler answers later instead, and hands the question to a task:

```rust
--8<-- "tests/board_peers/src/board.rs:deferred"
```

The task calls the other board and hands the answer back to the loop:

```rust
--8<-- "tests/board_peers/src/board.rs:ask_other"
```

Two boards can wait for each other this way. Suppose a method calls its caller back before it answers, and both boards
call it. Each such call takes one of the requests in flight until its answer comes. When they take all of them on both
boards, neither can call back, and the calls end with a timeout. A link has one request in flight by default. Allow
more with `PeerLink::with_in_flight_max`, and make fewer calls of such methods at a time than that.

On CAN, the driver must also keep every frame that arrives while the loop sends. On an STM32 this is the `RxQueue` of
`wire_weaver_can_mcan`. It needs room for the frames of one request and one answer for each request in flight.

## Following streams and properties

A [[stream]], an observed property, and a [[sink]] stay open for a long time. Each one is a `static` that you
declare, and the loop gets a list of them:

```rust
--8<-- "tests/client_routes/src/book.rs:statics"
```

The generated module `request` has a type for each stream and sink, which names the item to open. The numbers are bytes
of memory. An `Observed` holds one value, so it needs none.

All three open when a task asks for them, and close when the task drops what it got. After a lost link the loop opens
them again without the task's help. Streams and sinks need the feature `client-streams` of `ww_device`; observed
properties work without it.

### A stream

The generated method opens the stream and returns a reader:

```rust
--8<-- "tests/client_routes/src/book.rs:stream"
```

Items wait in the ring until the task takes them. When the ring is full, the newest item is dropped and counted.
The reader then returns `StreamError::Missed` at the place where items are missing, so the task never takes two
items for neighbours that are not.

A [[reliable stream]] loses nothing while its session lasts. The ring is its window: the other board sends only as
much as the ring can hold, and keeps each item until this board has taken it.

### An observed property

A task that follows a property wants its newest value, not every value on the way:

```rust
--8<-- "tests/client_routes/src/book.rs:observe"
```

`changed` returns the newest value that the task hasn't seen. If the property changed three times meanwhile, the task
gets the third value only. A task that needs every value of a `+batched` property uses `Samples` instead of
`Observed`. It has a ring, as a stream does.

### A sink

A sink goes the other way: this board sends, and the other one receives. A [[credit sink]] sends no more than the
receiver has room for, and sends again what was lost.

What was sent has to stay available until the receiver has it. A `Sink` keeps it in a ring in memory. An image is in
flash already, so a `SinkFrom` reads it from there whenever it needs a piece:

```rust
--8<-- "tests/client_routes/src/book.rs:read_flash"
```

The task only says how far to send:

```rust
--8<-- "tests/client_routes/src/book.rs:sink"
```

## A node that asks the others of its bus

On a bus with [Chorus](../api/chorus.md) one request can reach many nodes. A node of that bus can send such requests too, not
only the host. `client = "embedded_bus"` generates the client from the bus API:

```rust
--8<-- "examples_mcu/mcu_qemu/src/bin/flash_bus_caller.rs:codegen"
```

This control loop reads the angle of every joint, gives each joint of one leg its torque, and applies the torques
together:

```rust
--8<-- "examples_mcu/mcu_qemu/src/bin/flash_bus_caller.rs:task"
```

`collect::<NODES>(WITHIN)` waits until every node that was asked has answered, or until the time is over. The number of
nodes is fixed when you build the firmware, and an answer from one node more is counted and left out.

The state is a `BusCaller` in a `static`, and the node's server takes it with `with_caller`. A node asks one question at a time.

## What it costs

Each part that you don't use is left out by the linker. The sizes below are for a Cortex-M0+, built for size with
`opt-level = "z"`. `just client-budget` measures them.

--8<-- "docs/generated/measured/client_commit.txt"

The blocking client is the smallest:

```console
--8<-- "docs/generated/measured/client.txt:2:16"
```

The figure "in that board" is what the client adds to firmware that has a server already. It is smaller, because the
client and the server share the link and the framing. The limits are those of the command: it fails when a change to
WireWeaver makes a client larger than that.

The async client needs more flash, and a static `Peer`:

```console
--8<-- "docs/generated/measured/client.txt:25:44"
```

The rows from "a plain stream" to "a credit sink from flash" say what the first one of each kind adds to a client that
only calls. Part of that is code that all kinds share, so a second kind costs less than its row says.

## Two boards on a real bus

Two boards called each other for an hour on a CAN bus at 1 Mbit/s, each as fast as the answers came. One has an
STM32G0B1 at 64 MHz, the other an STM32H725 at 520 MHz. On each board, three tasks shared two requests in flight, and a
request or its answer carried up to 100 bytes. The boards answered more than 2.8 million requests. No answer was wrong,
and no slot of a `Peer` stayed taken.

| Calls from | Calls per second | Under 10 ms | Under 20 ms | Longest group |
|---|---|---|---|---|
| The STM32G0B1 | 336 | 68 % | 99.6 % | 20 to 50 ms |
| The STM32H725 | 461 | 91 % | 99.7 % | 20 to 50 ms |

The table is from five undisturbed minutes. Such a call waits for its turn on a full bus, so most of its time is the
bus, not the processor. The loop of the STM32H725 used 24 % of its processor time.

During the hour, the transceiver of one board was switched off for 0.3 s, 3 s, and 20 s, and that board was reset once.
Some calls then ended with a timeout or a lost link. Each time, the loops connected again and the calls went on. In the
undisturbed stretches between, no call timed out.

In a second test, a terminator of the bus was switched off and on again during the calls, which damages the frames on
the wire. After 15 short breaks no call had timed out, since the CAN controllers send a damaged frame again by
themselves. With the terminator off for 0.1 s to 12 s, the calls stopped. The first frames came through 3 ms after
it was back. After a break of 5 s the boards set up their link again, and the first new requests followed after 14 ms.

In a third test, a relay shorted the two wires of the bus for up to 2 s, with 120 Ω at each end. A short stops a
controller that sends within a few milliseconds: it goes [[bus-off]] and stays off the bus until its firmware starts the recovery.
The STM32G0B1 waits [10 ms to 200 ms](../transport/can.md#bus-off), longer while the fault stays, and the STM32H725
100 ms. The usual traffic was back within 195 ms after the end of the short, however long the short was.

In a fourth test, the boards used [CAN FD](../transport/can.md#can-fd), with 1 Mbit/s for the start of a frame and
2 or 5 Mbit/s for its data. In one minute at each data rate, no call timed out, and every call took less than 50 ms.

| Calls from | Classic CAN | CAN FD, 2 Mbit/s | CAN FD, 5 Mbit/s |
|---|---|---|---|
| The STM32G0B1, calls per second | 336 | 471 | 449 |
| The STM32H725, calls per second | 461 | 631 | 657 |

The faster data rate gives hardly more calls here. The messages are short, so other parts of a call take most of its
time. No answer was wrong in any of the tests.

## What comes next

* [Streams](../api/streams.md) explains what streams and sinks are, and how a board serves them.
* [Chorus](../api/chorus.md) shows requests to many nodes, and the client on a computer.
* [Streams that lose nothing](lossless.md) explains positions, sessions, and gaps.
