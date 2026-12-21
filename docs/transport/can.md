---
level: advanced
---

# CAN

A [[client]] on a PC reaches a [[server]] on one node of a CAN or CAN FD bus. It names the node by its [[node id]],
the node's 7-bit address on the bus (TR-6). Requests and replies are the same `ww_client_server` messages as over USB,
on the link's first data channel (Data0). The bus link of `ww_link` carries them in CAN frames. Several hosts and nodes
can share one bus, and so can other protocols such as Cyphal.

Node ids run from 1 to 63. A host is node 63 unless it is configured otherwise, so that nodes can number from 1.

## The frames of a call

This is a call of a method with a `u16` argument, its reply, and one item of a counted stream of `u16`. The host
(0x3F) calls node 0x10 at the normal priority. `ww_client_server` wrote the messages and a real framer split them into
frames, which the test `examples/link_tour/tests/it/framer_wire.rs` reads back:

```text
--8<-- "docs/generated/can/calls.txt"
```

The 29-bit identifier carries what other media put in front of the data: the priority, the framer's head, the
destination, the source, and a count of the sender's frames. [The framer on CAN](../nomicon/framer_can.md#the-identifier)
shows its bits. A message that fits in one frame is a `Full` frame with no checksum, because CAN checks each frame by
itself. A longer message is split into a `Start`, which holds the total length, and an `End`, which holds a CRC-16
of the whole message.

The call and its reply take one frame each. A request of `ww_client_server` to a method or property at depth 1 or 2
takes 4 to 7 bytes, so it fits one classic frame. A counted stream item with a `u16` takes 9 bytes, one more than a
classic frame holds, so each item takes two frames. On classic CAN, a stream of small items should therefore batch
its items (API-41) or run on CAN FD, whose frames hold up to 64 bytes.

## Device side

The `can` module of `ww_device` is the device's end. A CAN driver gives it two halves:

- `CanTx` queues a frame. Frames must go on the bus in the order they were queued, never by identifier. A message's
  count wraps from 63 to 0, and the frame after the wrap has the lower identifier. A controller that sends by
  identifier would send it before the frames that come before it. A bxCAN controller needs `TXFP = 1`, and an M_CAN
  controller sends from its TX FIFO.
- `CanRx` reads a frame. It also says how often the controller lost frames to a full receive FIFO (M_CAN's `RF0L`,
  bxCAN's `FOVR`).

`CanSink` and `CanSource` put the bus link on these halves, and `FramedTx` and `FramedRx` do the framing on top, as on
the other media. The `mcu/wire_weaver_can_mcan` crate implements both halves for the M_CAN controllers of the STM32G0
and STM32H7, on the `mcan` driver. On the STM32H7, its `set_filters` makes the controller reject the frames for other
nodes. A device that also serves the requests of a bus API is described in
[Serving the bus](../api/chorus.md#serving-the-bus).

The `can_blinky` firmware in `examples_mcu/nucleo_g0b1re` serves the blinky example as node 16 of a 1 Mbit/s bus, on an
STM32G0B1. These are its sizes:

```rust
--8<-- "examples_mcu/nucleo_g0b1re/src/bin/can_blinky.rs:sizes"
```

It sets up the controller and starts the driver:

```rust
--8<-- "examples_mcu/nucleo_g0b1re/src/bin/can_blinky.rs:controller"
```

Then it builds the server in place, in a `static`, with a session for each of `HOSTS` hosts:

```rust
--8<-- "examples_mcu/nucleo_g0b1re/src/bin/can_blinky.rs:server"
```

### Hosts, priorities, and the count table

The node tells hosts apart by their node ids and keeps a [[link session]] for each, as a UDP device does for each
address. A reply goes to the host that asked, and an [[event]] of a [[stream]] goes to each host whose session is up.

A receiver checks each frame's count against the last count heard from the same sender. A sender is a source node and
a priority class. `LEVELS` classes split the 8 priority levels: with 3 classes, levels 0 to 2, 3 to 5, and 6 and 7
each share one. The count table holds one byte per sender, `SOURCES` times `LEVELS` bytes. The node above keeps
64 x 3 = 192 B, enough for any host. A host keeps 64 x 8 = 512 B.

Each class assembles one split message at a time. A message of a higher class can therefore arrive while a long one
of a lower class is still coming in. The assembly buffer holds a message slot for each class.

### What it costs

Measured on the `can_blinky` firmware with `opt-level = "z"` and fat LTO, the release profile of the board's crate:

| What | Size |
|---|---|
| Flash (text and read-only data) | 52,864 B |
| RAM (data and bss) | 6,980 B |
| Flash of the RTT blinky on the same board, for comparison | 46,340 B |
| The main task's stack frame | 1,032 B |
| The stack frame of `McanTx::send` | 104 B |
| The count table, in RAM | 192 B |

Building the server by value and moving it into place made the main task's frame 2,288 B. `Server::init` builds it
in place instead.

## Host side

The `can` feature of `wire_weaver_client` adds the transport. A `CanBus` owns a `CanInterface`, which sends and
receives the frames, and is the host's node on that bus. `ClientConfig::can(bus, node)` connects to a node of the bus
by its node id. Each connection runs an [[event loop]] of its own. The bus receives every frame, keeps those for the
host, drops repeats, and hands each frame to the event loop of its source node.

A connection to a bus that no `CanBus` is attached as opens the interface that the bus name names, and attaches it.
The next connection to a node of that bus shares it.

| Bus name | Interface | Feature |
|---|---|---|
| `can0`, `vcan0`, any other name | The SocketCAN interface of that name on Linux, already set up and up | `socketcan` |
| `gs_usb[:SERIAL][#CHANNEL]@BITRATE[/DATA_BITRATE]` | A gs_usb adapter, for example `gs_usb@500k` or `gs_usb:0035003A#1@1M/5M` for CAN FD | `gs_usb` |

The [[hub]] reaches a node by the key `can:<bus>:<node>`, with the node id in decimal: `can:can0:16`.

A node has one [[connection]] at a time. Several programs share it through the hub.

### One request in flight per node

The bus has no flow control. A node drops frames once its receive FIFO is full, for example while it sends a long
reply. An STM32G0's FIFO holds 3 frames. Until TR-37 sizes a window of requests from the node's device info, keep
one request in flight per node: the client does not hold back a second one. A request that loses a frame is answered
by its timeout.

## CAN FD

On a CAN FD bus, `CanSink`, `CanSource`, and the host's `CanBus` take the packed form, `ww_link::CanFdFraming`. The
host picks it with `CanBusConfig::format`, and a bus opened by name takes it when its interface has CAN FD. A frame
then holds up to 64 bytes and several messages, each with its head in the data.
[The framer on CAN](../nomicon/framer_can.md#can-fd) shows the frames. A bus carries the link's classic frames or its
packed ones, never both. A receiver of one form drops the frames of the other as foreign.

## Lost and repeated frames

The receiver counts what it drops in `CanStats`. A node reads them with `CanSource::stats`, and a host with
`CanBus::stats`.

| Field | Frames |
|---|---|
| `rx_lost` | Lost by the controller to a full receive FIFO, as its driver reports them |
| `duplicates` | Dropped as repeats: CAN's [[double reception]] |
| `gaps` | After a gap in their sender's counts: frames to other destinations, or lost ones |
| `foreign` | Of other protocols: a standard identifier, bit 23 clear (Cyphal), or a frame of the other form |
| `not_for_us` | Of the bus link to another destination, or from a source that is no node id |

A gap in a sender's counts drops the split message that the sender's class was assembling. The framer is told of the
gap before it takes the frame, so the frame after a gap can start a new message. The CRC-16 of a split message
catches a frame that was lost or repeated in a way the counts did not show.

These limits remain:

- A sender's counts run per priority level, across all destinations. After exactly 64 frames to other nodes at the
  same level, a frame's count matches the last one heard, and the frame is dropped as a repeat. A request it belongs
  to is answered by its timeout.
- A host starts its counts at random, so that its first frame after a restart is rarely taken for a repeat of its
  last one. A node starts its counts at 0 after a reset. If the host last heard 0 from it, the node's first frame is
  dropped.

## What only hardware can check

Everything above runs on the simulated bus of `ww_can_sim` ([Simulated CAN bus](simulated_can.md)), and the
firmware builds for the STM32G0B1. The hardware check is CBUS-6, with B129 nodes and the B135 USB-CAN bridge. It
covers what the simulation leaves out:

- Edge filtering stays off. Erratum 2.15.1 of ES0548, "Desynchronization under specific condition with edge filtering
  enabled", says the FDCAN "may desynchronize and incorrectly receive the first bit of the frame". The `mcan` driver
  keeps `CCCR.EFBI` at 0. The check reads it back.
- Frames leave in the order they were queued, across a count wrap from 63 to 0, on the TX FIFO.
- A full RX FIFO sets `RF0L`, and `CanStats::rx_lost` counts it.
- The bit timing: 1 Mbit/s from the 12 MHz crystal, with the sample point at 83 %, against other nodes.
- Recovery from [[bus-off]].
- The 3-frame RX FIFO at a CPU clock of 64 MHz, under a burst of back-to-back frames.
- The SocketCAN and gs_usb backends of the host, against B135. `just hw-vcan` runs the SocketCAN tests on a virtual
  interface, `vcan0`, which root adds first.
