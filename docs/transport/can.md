---
level: advanced
---

# CAN

A [[client]] on a PC reaches a [[server]] on one node of a CAN or CAN FD bus. It names the node by its [[node id]],
the node's 7-bit address on the bus (TR-6). Requests and replies are the same `ww_client_server` messages as over USB,
on the link's data channels: requests on Data0, and what the node sends on Data2. The bus link of `ww_link` carries them
in CAN frames. Several hosts and nodes can share one bus, and so can other protocols such as Cyphal. Two nodes can also
call each other: [every message tells its direction](../advanced/link_layer.md#who-sent-a-message).

A node can also be on two or three buses at once, so that a broken bus fails no call: see
[Redundant CAN](redundant_can.md).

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
  bxCAN's `FOVR`). `has_frame` is optional. It says whether a frame waits, so that
  [redundant buses](redundant_can.md) spend little time on an empty one.

Both halves can also note when a frame started on the wire, which [the time of the bus](#the-time-of-the-bus) needs.

`CanSink` and `CanSource` put the bus link on these halves, and `FramedTx` and `FramedRx` do the framing on top, as on
the other media. The `mcu/wire_weaver_can_mcan` crate implements both halves for the M_CAN controllers of the STM32G0
and STM32H7, on the `canzone` driver. On the STM32H7, its `set_filters` makes the controller reject the frames for other
nodes. A device that also serves the requests of a bus API is described in
[Serving the bus](../api/chorus.md#serving-the-bus).

To choose the bit rate of such a bus before you build it, compute its load with
[`ww bus budget`](../reference/cli/bus.md#ww-bus-budget).

The `can_blinky` firmware in `examples_mcu/nucleo_g0b1re` serves the blinky example as node 16 of a 1 Mbit/s bus, on an
STM32G0B1. These are its sizes:

```rust
--8<-- "examples_mcu/nucleo_g0b1re/src/bin/can_blinky.rs:sizes"
```

It sets up the controller:

```rust
--8<-- "examples_mcu/nucleo_g0b1re/src/bin/can_blinky.rs:controller"
```

Its function `start` writes the filters and hands the controller to the driver:

```rust
--8<-- "examples_mcu/nucleo_g0b1re/src/bin/can_blinky.rs:driver"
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
each share one. A repeat has the same count and the same content, which the
receiver compares by a hash of 16 bits. The count table holds 3 bytes per sender, so 3 times `SOURCES` times `LEVELS`
bytes. The node above keeps 64 x 3 x 3 = 576 B, enough for any host. A host keeps 64 x 8 x 3 = 1.5 KB.

Each class assembles one split message at a time. A message of a higher class can therefore arrive while a long one
of a lower class is still coming in. The assembly buffer holds a message slot for each class.

A small node can have fewer slots, even one. A one-frame message, such as an alarm, still arrives while a long one
fills the only slot, and neither is lost. Two split messages at once need two slots: with one, the second drops the
first.

### What goes first

The identifier decides which node's frame goes first. Inside one node, the messages wait for each other, so a long
reply could hold back an alarm. Two optional parts of `ww_device` change that. Firmware that uses neither pays
nothing for them.

- **Urgent events pass a long reply.** `can::UrgentQueue`, behind the feature `urgent`, is a `static` queue that any
  task or interrupt can push an event into. `CanSink::with_urgent` sends its events before everything else, also
  between two frames of a split message. An event must fit one frame. It passes only a message of a class that every
  receiver keeps apart from its own. It waits at most for the frames that the controller already holds, and one more.
- **Requests are served by priority.** `waiting::RequestQueue`, behind the feature `waiting`, takes in the requests
  that have arrived, and the server serves the one with the highest priority first. Both servers take the queue with
  `with_waiting`. At most 16 requests in a row overtake an older one, so none waits forever. The queue also empties
  the controller's receive FIFO while the requests wait.

Requests of one priority keep their order in both cases. On a 32-bit device, a `RequestQueue` takes
`SLOTS * (BYTES + 16) + 8` bytes of RAM, and an `UrgentQueue` takes `BYTES` and at most 20 bytes more per slot.

The host does the same without any setup. Its requests and the messages of a `CanBus` go out by priority, and an
urgent message of one frame passes a split one.

### What it costs

Measured on the `can_blinky` firmware with `opt-level = "z"` and fat LTO, the release profile of the board's crate:

| What | Size |
|---|---|
| Flash (text and read-only data) | 52,864 B |
| RAM (data and bss) | 6,980 B |
| Flash of the RTT blinky on the same board, for comparison | 46,340 B |
| The main task's stack frame | 1,032 B |
| The stack frame of `McanTx::send` | 136 B |
| The count table, in RAM | 576 B |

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
| `ww_can[:SERIAL][#CHANNEL]@BITRATE[/DATA_BITRATE]` | A board that serves the `ww_can_bus` API, for example `ww_can@500k`, through ww_stdlib's `ww_can_bridge` | `can` |

`can::list_adapters()` finds the buses this PC can open, without opening one: each with its bus name, what sets its
bit rate, and whether it is free. SocketCAN interfaces come with their state and bit rates, which the kernel tells
over rtnetlink. A bus name that opens nothing fails with a `can::UnknownBus`: it has the closest name and that list.

Other crates add kinds of interfaces without a dependency in either direction (TR-38). A crate registers a
`CanOpener` with `inventory::submit!`: a prefix of bus names, a function that opens the interface and attaches it as
the bus name, and a function that lists the adapters such names open now (TR-42). A name that is the prefix, or
starts with it and one of `:`, `#`, and `@`, goes to that opener, before the built-in gs_usb and SocketCAN names.
The opener runs on the tokio runtime of the connection, so it can connect to a device itself. A program gets an
opener by linking the crate that registers it: the `ww` tool links ww_stdlib's `ww_std_cli`, which registers
`ww_can`.

```rust
--8<-- "crates/host/wire_weaver_client/src/can/tests/openers.rs:register"
```

An interface that changes its controller's setup when it opens, such as `ww_can`, puts it back in
`CanInterface::close`. `CanBus::close` stops the bus for every holder, then awaits that close. A program awaits
`can::close_all()` before it ends: `ww` does after each command, the hub before it exits. Dropping the last
`CanBus` only stops its tasks, and a restore started there may not finish before the program ends (TR-40).

The [[hub]] reaches a node by the key `can:<bus>:<node>`, with the node id in decimal: `can:can0:16`.

A node has one [[connection]] at a time. Several programs share it through the hub. When the user's hub runs, a
connection to a node goes through it, and the hub opens the interface. A process that has the bus open itself uses its
own bus. `WW_HUB=off` connects directly.

### Several programs on one bus

A bus has one host: one node id, one allocator, and one source of the time. Two programs that each open the interface
are two hosts, which [settle who does what](#several-hosts-on-one-bus) but share nothing. The [[hub]] makes them one
host. It opens the interface once and
shares the bus between the programs.

`CanBus::open_shared(name)` gives a program its part of the bus. When the user's hub runs, the program goes through it.
Without a hub, the call opens the interface as `CanBus::open_named` does. Discovery and the
[client of a bus API](../api/chorus.md#asking-many-nodes-from-a-host) work the same way on both:

```rust
--8<-- "tests/chorus/tests/it/hub.rs:program"
```

The test connects to a hub in its own process with `CanBus::over_hub`, which takes the `ClientConfig` of the hub.

The hub divides the work like this:

- **Requests:** Each program gets a block of request ids. The hub reads the id of an answer and passes the answer only
  to the program that asked. It refuses a request with an id of another program.
- **Events:** Heartbeats and published values go to every program. A program that starts later first gets the nodes that
  the hub knows.
- **The host's part:** The hub reads the node info, serves the allocator, and gives the bus its time as long as one
  program wants that. Without such a program, the hub only listens.
- **Load:** The messages of all programs wait in one queue, by priority. The hub does not limit a program's share.
- **The end of a program:** When a program ends or crashes, its connection closes, and the hub frees its request ids.
  The hub closes the interface 30 s after the last program left (`WW_HUB_LINGER`), as it does a USB device. The next
  program thus finds the bus open and its nodes known. A connection to a node counts as a program here. The hub also
  closes its buses before it exits. To free the adapter at once, stop the hub with `ww hub stop`.

The adapter of a bus can be a WireWeaver device itself, such as a `ww_can` board with a USB side. The hub's bus is then
one more program of that device: other programs use the board while its bus is open, and `ww hub status` lists the bus as
`CAN bus <name>`. When the hub lends the board to another program, the bus closes, and its programs get an error with the
reason. A bus can't go through a node of another CAN bus in the hub. With `WW_HUB=off`, a program holds the board alone,
for its bus as for anything else.

When the hub restarts, a program attaches again by itself. A request that is sent in between fails at once. The bus
closes when no hub is there for 10 s. A program also attaches again when the hub leaves its node id to another host,
and goes on with the new one.

In the hub, a bus has the key `can:<bus>`, and a node of it has the key `can:<bus>:<unique id>`. A node keeps this key
when it gets another node id. `HubClient` lists the buses with their nodes in `buses().list()`.

Some operations need the interface itself, so they fail through the hub: `CanBus::set_bit_rates`,
`BusDiscovery::switch_bit_rate`, `BusDiscovery::set_bit_rate`, `BusDiscovery::keep_bit_rate`, and `BusTime`. The bit
rates of one node need an interface that follows the node, so the host returns an error before it sends anything. Open
the bus directly for them, with `WW_HUB=off`. A connection to one node goes through the hub by its key, not through
the shared bus. The allocator's table starts empty when the hub starts.

### Requests in flight per node

The bus has no flow control, and a node's server reads no frames while it sends a long reply or runs a [[handler]].
The FIFO of an STM32G0 holds only 3 frames. The interrupt of `wire_weaver_can_mcan` therefore moves received frames into
an `RxQueue`, a `static` whose size the firmware chooses. A request that loses a frame is answered only by its timeout.

The queue has places of three kinds:

| Places | Parameter of `RxQueue` | For |
|---|---|---|
| Stops | `STOPS`, a part of `FRAMES` | [Stops](can_stop.md), when the node has a `StopReceiver` |
| Urgent | `URGENT`, 8 by default, in addition to `FRAMES` | Frames of priority 6: the slots of a [schedule](time_triggered.md) and the time of the bus |
| Others | The rest of `FRAMES` | All other frames |

The server reads stops first, then urgent frames, then the others. A stop or a slot therefore passes frames that the node
received before it. Frames of one priority keep their order.

An ordinary frame that finds no room is dropped and counted, and `McanCan::rx_lost` tells which kind of frame was lost.
Make `URGENT` large enough for the slots of one cycle that the node receives. With 0, those frames wait among the others,
and frames that find no room stay in the controller until there is some.

When the urgent places are full, a new slot value or time sync replaces the oldest one of its sender, or else the oldest
one. The dropped frame counts as lost, and no stop is replaced.

The node therefore tells each host how many frames of requests it has room for, in `LinkConfig::rx_frames`. The host
counts the frames of its requests in flight and holds back a request that doesn't fit until an earlier one is
answered or times out. A request longer than the whole room goes alone. The requests held back go out by priority.

A held-back request keeps its timeout: the wait counts, and the node gets what is left of it. It is never sent once it
timed out or its caller went away. At most 1024 requests wait on a connection. The client refuses another one at once
with `Error::TooManyWaiting`.

When the caller of a request in flight goes away, the request may still wait in the node. The host keeps its room taken
until the answer or the timeout.

Set `rx_frames` to the frames that the queue holds divided by the number of hosts that talk to the node at once, less
one for a ping. The `can_blinky` firmware serves 2 hosts from a queue of 32 frames, so it sets 15. At 0, the default,
hosts don't limit themselves.

Two things are outside this count:

- Messages without a reply, such as a call that expects none, take no room. A program that sends many of them in a row
  can still overrun a slow node.
- A call that the node answers later, from a deferred [[handler]], takes its room until the answer comes. With a small
  `rx_frames`, such a call holds back the ones after it.

## Bus-off

A CAN controller counts the errors of the frames it sends. After too many of them it goes [[bus-off]]: it leaves the bus
so that it can't disturb the other nodes. The usual causes are a short between the wires, a broken wire, and a node
with another bit rate.

The firmware decides when the controller returns. Returning at once is a poor choice while the fault is still there:
the node then sends damaged frames without a pause, about 600 times per second in a test with a shorted bus.

`wire_weaver_can_mcan` therefore waits. The first wait is 10 ms. Each further bus-off doubles it, up to 200 ms. After
one second without a bus-off the next wait is 10 ms again. A short disturbance costs little time that way, and
after a long one the node is back within about 200 ms. In a test with 18 shorts of up to 2 s, an STM32G0B1 went bus-off
54 times with these waits, and about 4000 times when it returned at once.

A firmware sets other waits with `McanCan::with_bus_off_recovery`, and reads how often the controller went bus-off with
`McanCan::take_bus_offs`. A count that keeps growing points to the wiring.

The frames that wait in the controller at that moment stay there and go out when it is back. On a single bus that is the
better choice: a message that lost a frame in its middle ends its session. A frame can be late by the whole wait
that way. If the server sends more meanwhile and finds no room for 100 ms, the driver drops the waiting frames and the
send fails.

When one of two redundant buses goes bus-off, late frames do harm instead. The other bus delivered them already, and a
receiver would take a late copy for a new frame. `McanCan::split_redundant`, behind the crate's `redundant` feature,
therefore gives halves for that use: the interrupt drops all waiting frames as soon as the controller goes bus-off.
[Redundant CAN](redundant_can.md) explains the whole setup, also for a receiver on a bus with a
[schedule that it doesn't know](redundant_can.md#copies-that-a-schedule-holds-back).

## Discovery

Discovery (CBUS-2) gives a bus plug-and-play node ids, a list of the nodes that are there, and a way to change the
node id and bit rate of any node from the host. It runs on the link's second data channel (Data1), as
[Chorus](../api/chorus.md) messages of two roles that every node serves: `BusNode` and `Allocator` of `ww_chorus_api`.
`ww_chorus::discovery` holds both sides without I/O: `NodeDiscovery` for a node, and `Roster`, `IdAllocator` and
`BitRateSwitch` for a host or for the node that serves the allocator role.

### Addresses

The 7 bits of the destination and the source mean:

| Address | As a destination | As a source |
|---|---|---|
| 1 to 63 (0x01 to 0x3F) | a node | a node |
| 0x40 to 0x5F | reserved | reserved |
| 0x60 to 0x7D | a Chorus group | a node without a node id (anonymous) |
| 0x7E | the allocator | a node without a node id (anonymous) |
| 0x7F | All: every node | a node without a node id (anonymous) |

A node without a node id sends from an anonymous address that it picks at random. Two such nodes that pick the same
address garble each other's split messages, whose CRC then fails, and both ask again later. The link's
`CanReceiver::with_allocator` takes frames to the allocator address from anonymous sources too.

### Heartbeat

A node with a node id sends a heartbeat to All once a period, which is usually a second. It is one classic frame of 8 bytes and holds:

```rust
--8<-- "crates/protocol/ww_chorus_api/src/heartbeat.rs:heartbeat"
```

The host marks a node offline when it has heard no heartbeat from it for 3.5 periods, so after 3 missed heartbeats.
The uptime counts seconds in 23 bits and wraps after 97 days: the host unwraps it, and a node whose uptime goes back
by less than half the range has rebooted. The `fixed` bit says whether the node may leave its node id by itself, as
[Two boards on one node id](#two-boards-on-one-node-id) explains.

When a node joins, reboots or sends another API hash, the host reads its `BusNode::info`: its unique id, its serial
number, its firmware version and its API. It asks again until the node answers. A roll call reads the info of
every node at once.

### Several hosts on one bus

Two PCs on one bus are two hosts. Both start with node id 63 and may both be set up to hand out node ids. Without an
agreement they would give two boards the same id, and each would take the answers to the other for its own.

A host therefore announces itself once a second, as a node does with its heartbeat. The announcement goes to All and
is one classic frame of 8 bytes, which is less than 0.02 % of a bus at 1 Mbit/s:

```rust
--8<-- "crates/protocol/ww_chorus_api/src/heartbeat.rs:host_heartbeat"
```

A host that starts says so. A host that is there answers at once when both have the same node id. The new host
therefore knows after about 100 ms whether the node id is its own, or has another one after about 200 ms. Until then it
sends nothing else: connections, bus requests and the time wait. A node could otherwise take a connection of the new host
for the one it already has with the other host, and end it. A program without `BusDiscovery` never waits.

The new host listens for 1.5 to 1.8 s before it takes a role. The `host` number is random and decides between two hosts
that are otherwise equal: the lower one goes first.

| What | Who has it |
|---|---|
| The node id | A board, before any host. A running host, before one that starts. Between two alike, the lower number |
| The allocator's role | The host that has it, before one that starts. Between two that have it, the lower number |
| The time | The leader that [the election](#who-the-leader-is) finds. The announcement only tells it |

A host that doesn't get the node id takes the highest free one, for example 62. Its connections to nodes end with the
reason, because a node knows a connection by the host's node id. A host that doesn't get the allocator's role waits,
and takes it when the other host has been silent for 3.5 s.

A running host gives up its node id or its role only when a second such message follows within 3.5 s. A single stray
frame, or a false one, changes nothing. A message with the same uptime as the first one is taken for a copy of it, from
another bus of the host, and doesn't count.

The programs that share a bus through the hub are one host with one announcement. A program that only listens
(`ww list --can` without `--roll-call`) announces nothing. `ww list --can` and
[`ww bus watch`](../reference/cli/bus.md#ww-bus-watch) show the other hosts.

An earlier version of WireWeaver skips the announcement as an unknown message, so old and new nodes and hosts work on
one bus. An old host announces nothing, so a new one can't see it: update both PCs before they share a bus.

### Node ids by plug-and-play

A node without a node id sends `Allocator::allocate` with its unique id, and the node id it had last if it knows one,
from an anonymous address to the allocator. It asks again after a random 1 to 2.05 s until it gets an answer. The
allocator answers with `BusNode::set_node_id` to All, naming the node by its unique id. The node keeps the new id over
reboots. The allocator is the host (`DiscoveryConfig::allocator`) or one node, never both on one bus.

The allocator keeps a table from unique id to node id, so a board gets the same node id each time. It picks, in this
order:

1. the node id the table has for the board;
2. the node id the board asks for;
3. the highest node id that is not in the table and was never heard;
4. the highest node id that is not in the table and whose node is offline;
5. a node id that another host had, because that host may come back.

It never gives a node id on which it hears another board, nor its own or that of another host. It also never gives 63,
because every host starts on it.

Any sender can ask for an id, in the name of any board. A board that is new to the table therefore waits in one of 8
places (`UNCONFIRMED_MAX`). It gets into the table when its own heartbeat comes from the id it was given, and loses
its place after 5 s without one (`UNCONFIRMED_FOR`), or later on a bus with slow heartbeats, where a board with a fixed
id listens longer (`unconfirmed_for`). A node id that a person gives gets into the table in the same way, so a board that
refuses it keeps its place in the table. False requests thus take no ids for good. While they fill all 8
places, a new board gets no answer and asks again, and a board of the table still gets its id at once.

### Fixed and movable node ids

A node keeps its node id together with who gave it:

```rust
--8<-- "crates/protocol/ww_chorus_api/src/node.rs:id_origin"
```

An id that a person set is fixed: the node never leaves it by itself, because a person or a program counts on finding
that board there. This holds for an id set with a tool, stored in the node's settings, or built into its firmware. An
id that the allocator gave may move, because the board asked for any free one. The setting `NodeConfig::id_policy`
overrides this in both directions: `Fixed` keeps an allocated id too, and `Movable` lets go of a set one.

A node with a fixed id listens before it uses the id. It sends nothing for one and a half heartbeat periods, and up to
262 ms more that depend on its unique id. With a heartbeat each second, it is on the bus 1.5 to 1.8 s after it
starts. A node with a movable id sends at once.

A node with a fixed id refuses a `set_node_id` from the allocator. `BusDiscovery::set_node_id` of the host sends the
id as a person's, so it moves any node, and the new id is fixed unless the node's setting says otherwise.

### Two boards on one node id

Two boards can end up on one node id, for example when both have the same id built in. Each heartbeat carries a
16-bit hash of the sender's unique id and the `fixed` bit, so a node that hears a heartbeat from its own id knows that
another board has it. What happens then depends on the two ids:

| This node | The other board | Who keeps the id |
|---|---|---|
| Fixed | Movable | This node, and it sends a heartbeat at once |
| Movable | Fixed | The other board |
| Fixed, still listening | Fixed | The other board, whatever the hashes |
| Both fixed or both movable, both in use | | The board with the lower hash |

A node that has to leave its id does so only after a second heartbeat of the same other board within 3.5 periods. After
the first one it sends a heartbeat of its own at once, reports `Event::OwnIdHeard`, and counts it
(`NodeDiscovery::own_id_heard`). One false heartbeat therefore changes nothing. While the node still listens, the first
one makes it listen for longer.

A node on [several buses](#several-buses) gets a copy of each heartbeat from every bus. Copies have the same uptime, in
seconds, and count as one heartbeat. A second heartbeat within the same second also counts as a copy, so the next one
decides.

A node with a movable id then drops it and asks the allocator for a new one. A node with a fixed id becomes silent
instead: it sends nothing under that id, answers no request, and reports the conflict. The report is
`Allocator::id_conflict` with its unique id and the node id, sent from an anonymous address every 1 to 2.05 s.

A silent board still runs the requests to All and to its groups, because a stop to everybody must reach it and these
requests do not depend on its id. It answers none of them. A request to the lost id reaches only the other board.

Two boards with one fixed id that start together both listen. The one with the lower hash listens for a shorter time,
so it gets the id and the other becomes silent. When their starts differ by more than their listening times do, the
board that is ready first gets the id.

#### Resolving the conflict

A person resolves the conflict, because no program can know which board belongs on the id:

1. The host sends `DiscoveryEvent::Silent` with the unique id of the silent board, and that of the board that uses the
   id once it is known. `BusDiscovery::silent` lists these boards, and `ww list --can` warns about each.
2. The person chooses the board that gets another id, and calls `BusDiscovery::set_node_id` with its unique id. A
   silent board takes messages to All, so it hears this too.
3. If the person moved the board that used the id, the silent board needs a `set_node_id` too, with the id it had. It
   also takes the id after a restart, when it hears nobody there.

#### Conflicts that show late

Some conflicts take longer to show:

- **Equal hashes.** Two unique ids with the same hash look to each node like its own frames once both use the id. This
  needs a simultaneous start, or two movable ids, because a listening node takes any heartbeat on its id for another
  board's. The host catches them when it reads the node's info: the two boards answer with different unique ids, and the
  host sends `DiscoveryEvent::Conflict`. The allocator moves one of them if the ids are movable, and only when the
  heartbeat heard on that id has the hash of both unique ids. An answer that names any other board moves nobody. The
  board that its table has on that id keeps it, else the one with the lower unique id. For fixed ids, a person calls
  `set_node_id`.
- **Overlapping answers.** A node waits a random 0 to 65 ms before it answers an info read, because two answers at the
  same time would interleave from one source and spoil each other. About one time in 64 the
  two answers still overlap, and the next roll call catches the conflict.
- **A lost heartbeat.** A node that misses the other board's heartbeat while it listens starts to use the id. The next
  heartbeat shows the conflict, and the hashes decide it.

### The bit rate of a whole bus

A node set to another bit rate than the rest of the bus can't talk to it, so the whole bus changes together, or
nothing changes. The host takes the bus through these steps:

1. **Stage.** The host sends `BusNode::switch_bit_rate` inside an `At` request to All. Its time, at least a second
   ahead, names the switch. Each node answers whether it can run at the new bit rates. Staging changes nothing by
   itself: a node forgets the switch when its time passes without a commit.
2. **Commit.** Once every node staged the switch, the host sends `BusNode::switch_step` with `Commit`, and each node
   answers.
3. **Switch.** At the shared time, every committed node takes the new bit rates on trial, and so does the host. The
   host sends the commit again there. An answer proves that the node arrived.
4. **Keep.** Once every node answered at the new bit rates, the host sends `Keep`, and each node stores them.

```rust
--8<-- "crates/protocol/ww_chorus_api/src/roles.rs:switch_step"
```

The host repeats each step every 100 ms until every node answered. It counts on the nodes that its roster has online,
and on every node that joins before the switch. A node that refuses or stays silent before `Keep` calls the switch
off for all: the host sends `CallOff`, and `switch_bit_rate` reports the node.

A node on trial that gets no `Keep` within 4 seconds of its own clock returns to the bit rates it stores. It does so
even when it hears other nodes, because those may have switched by mistake too. That is why no single loss leaves a
node behind:

| What is lost | What happens |
|---|---|
| Some copies of any step, or of its answers | The next copy arrives, and the switch goes on |
| Every commit to a node | The host calls the switch off before its time, and no node switches |
| Every call-off to a node that committed | The node switches alone and returns after 4 seconds |
| The host, between staging and commit | No node switches |
| The host, after the commit and before `Keep` | Every node switches and returns after 4 seconds |
| A node, between its commit and the switch | The host doesn't find it at the new bit rates, and every node returns |
| Every `Keep` to one node | The node returns alone: the outcome `Unconfirmed` names it |

The last row is the one loss that the steps don't cover. The node answered at the new bit rates, and then every copy
of `Keep` failed to reach it within 3.5 seconds, for example because it lost power at that moment. The host and the
other nodes are at the new bit rates by then. A host that dies while it sends `Keep` can leave the same split. To
bring such a node back, set the host alone to the old bit rates and
[give the node the new ones](#the-bit-rate-of-one-node).

A node that runs at another bit rate than the bus disturbs it with error frames, for up to 4 seconds in the third
row. A node without a node id can't answer. It takes part when it hears the steps, but the host doesn't count on it.

The host's own interface has to switch at the same time as the nodes, or it loses the bus. So the host stages a
change only on an interface that can switch its bit rates by itself (CBUS-15). A gs_usb adapter and a board serving
`ww_can_bus` can do this, and so can the SocketCAN interface of a CAN controller. A virtual interface such as `vcan0`
has no bit rate to switch.

Linux lets a program change a SocketCAN interface only with the `CAP_NET_ADMIN` capability. The host asks the kernel for
that before it sends the first step, so without the capability `switch_bit_rate` returns an error and no node hears of
the switch. Run the program as root, or give it the capability with `setcap cap_net_admin+ep PROGRAM`. The switch takes
the interface down and up again. This has effects outside of the program:

- Other programs on the same interface get the error `ENETDOWN` once and lose the frames of that moment.
- The interface keeps the new bit rates after the program ends, as if `ip link` had set them.
- The kernel chooses the sample points for new bit rates. When the host returns to the bit rates that it found, it
  also restores their sample points.
- A program that is killed between the switch and `Keep` leaves the interface at the new bit rates, while the nodes
  return to theirs. `ip link` sets it back.

### The bit rate of one node

`BusNode::set_bit_rate` names one node by its unique id and gives it other bit rates. It is for a board alone with the
host on a bench, or for a node that a switch of the bus left behind. A wrong bit rate would cut the node off, so the new
ones are on trial, as in a switch of the whole bus (CBUS-25):

1. The host sends `set_bit_rate`. The node answers, takes the new bit rates and doesn't store them.
2. The host switches its own interface to them.
3. The host sends `BusNode::keep_bit_rate` with the same unique id and bit rates. When it arrives, the new bit rates
   work, and the node stores them. The node refuses it in the first 50 ms of the trial (`KEEP_WAIT`): it may have
   waited in the node's queue since the old bit rates, and then it proves nothing. `BusDiscovery::keep_bit_rate` waits
   100 ms before each of its three copies.

The host waits for the answer to each of the two messages. `BusDiscovery` returns an error when the node refuses or when
no answer comes. After a refused `keep_bit_rate` the node returns to its old bit rates.

A node that gets no `keep_bit_rate` within 4 seconds of its own clock returns to the bit rates it stores. A node that
restarts in the middle of the trial starts with the stored ones. A repeated `set_bit_rate` doesn't lengthen the trial.
A node that is committed to a switch of the whole bus, or on trial with it, refuses `set_bit_rate`, and a node on a
trial of its own refuses to stage a switch of the bus.

Nodes of versions before the trial store the bit rates of `set_bit_rate` at once, and ignore `keep_bit_rate`. A host
of an earlier version doesn't send `keep_bit_rate`, so a newer node returns to its old bit rates after 4 seconds.

### On a node

A node takes part in discovery through `ww_device`'s server, the async or the
[blocking one](../api/chorus.md#without-an-async-runtime). `Server::with_discovery` adds a `NodeDiscovery` to a
server that serves the bus with `with_chorus`. The discovery state is static, like the node's: `NodeDiscovery::new`
is a `const fn`. It takes the node's unique id, its serial number, its API hash and versions, and the `KeptId` that the
node kept from its last run, if any. An id built into the firmware is `KeptId::set`. Give a board with USB the serial
number of its USB descriptor here: hosts then see that the USB device and the CAN node are one board.

```rust
--8<-- "tests/chorus/tests/it/bus.rs:discovery"
```

A node without a node id starts with `CanSource::unaddressed` and `CanSink::anonymous`. The server then sends the
allocation requests and the heartbeats by itself, and answers the info reads and the `BusNode` calls before the
generated dispatcher sees them. When the node id changes, or the node has listened long enough to use a fixed one, the
server sets it as the source of the sink and as the own address of the receiver. A node that loses its id or gets
another one drops the requests to its old id that
[wait for a shared time](../api/chorus.md#requests-at-a-shared-time), without an answer. Those to All and to its groups
still run. The values of staged writes stay, and `StagedState::clear()` forgets them.

`take_event` returns what the firmware has to keep or apply. The firmware stores a new node id with its origin over
reboots. On `IdConflict`, another board uses the node's fixed id: the firmware turns on its fault lamp and leaves the
stored id as it is. `NodeDiscovery::conflict` gives the same state at any time, until the node gets an id. The three
events about bit rates tell the firmware what to do with its CAN controller and with its settings:

| Event | CAN controller | Settings |
|---|---|---|
| `SetBitRate` | Set these bit rates | Store them |
| `TryBitRate` | Set these bit rates | Leave them |
| `ReturnBitRate` | Set the stored bit rates | Leave them |

A node refuses bit rates its controller can't run at (`NodeConfig::can_run_at`), so a host knows before the bus
changes. A node whose clock is not locked refuses to stage a switch, and a node whose clock is no longer locked at
that time drops it.

The node reads discovery messages with the same small reader as its other bus requests, so the whole message
envelope is not decoded. On a Cortex-M0+ at `fw-z`, discovery adds about 6.7 KB of flash and 296 bytes of static
memory to the joint board of [Chorus](../api/chorus.md#what-it-costs). A heartbeat costs about 2,600 instructions.

Discovery reads every message before the node does, so each step of the board costs about 1,000 instructions more.
The figures below come from the same program as those of Chorus, with discovery added:

```console
--8<-- "docs/generated/measured/chorus.txt:45:64"
```

### Host side { #discovery-host-side }

`wire_weaver_client::can::discovery::BusDiscovery` runs discovery on a `CanBus`, from the host's own node id. While it
runs, the host announces itself:

```rust
--8<-- "crates/host/wire_weaver_client/src/can/tests/discovery.rs:start"
```

It keeps the roster (`roster`) and sends `DiscoveryEvent`s when a node joins, reboots, goes offline, sends its info or
shares its node id with another board, and when a board is silent because its fixed id is in use. It also tells when a
node [stops publishing a role](../api/chorus.md#nodes-that-stop-publishing) that the bus API gives a period. `hosts`
lists the other hosts, with events when one comes, changes and leaves, and `OwnNodeMoved` tells that this host has
another node id. It serves the allocator role if the configuration says so and no other host has it (`allocates`,
`allocations`, `insert_allocation` to keep the table over restarts). `set_node_id` and `set_bit_rate` reach one node by
its unique id, `keep_bit_rate` confirms [the bit rates of one node](#the-bit-rate-of-one-node), and `switch_bit_rate`
changes the bit rate of the whole bus and says how that ended (`SwitchOutcome`).

The three requests to one node wait for its answer and return a `BoardError` when it did not do what it was asked for:

| Error | Meaning |
|---|---|
| `Locked` | The [lock](../advanced/lock.md) of the node is closed. Press the button of the device |
| `NodeIdFixed`, `NodeIdOutOfRange` | The node can't take this node id |
| `BitRateNotSupported` | The controller of the node can't run at these bit rates |
| `SwitchRuns` | The node takes part in another switch |
| `NotKept` | The node refused `keep_bit_rate`, for example because its trial is over. It returns to its old bit rates |
| `NoAnswer` | Nothing came back in time. The node may still have done it |
| `ThroughHub` | The bus goes through the hub, which can't follow one node to other bit rates. Nothing was sent |

`set_node_id` takes about 2 s, because the node listens on its new id first. The table of the allocator follows only when
the node answered or sent its heartbeat from the new id.

At the shared time, `switch_bit_rate` switches the host's interface with `CanBus::set_bit_rates`. Tokio's timer has a
step of 1 ms, so the host switches up to 1 ms after the nodes. The call returns once the bus is on one bit rate: soon
after the shared time, or about 5 seconds after it when a node may have missed the call-off. The shared time is the
host's UTC by default, for nodes whose clocks are synced to it, over their sessions or by [the time of the
bus](#the-time-of-the-bus). `DiscoveryConfig::clock(SharedClock::Since { start, at
})` counts on tokio's clock instead, from the shared time `at` at the instant `start`, for simulated nodes. Before it
sends anything, `switch_bit_rate` refuses an interface that can't switch or that the program may not switch, a time
less than a second ahead, and bit rates that don't keep the format the bus was attached with: a data bit rate on
CAN FD only. `CanBus::set_bit_rates` switches the host alone, for example after `set_bit_rate` moved the only board on
a bench. Call `keep_bit_rate` after it, within the 4 seconds of the trial.

A program that asks many nodes at once builds its [bus client](../api/chorus.md#asking-many-nodes-from-a-host) on the
`BusDiscovery`. From a shell, [`ww bus ls` and `ww bus watch`](../reference/cli/bus.md) show the roster and its events,
and [`ww bus assign`](../reference/cli/bus.md#ww-bus-assign) gives a board another node id.

### Who may re-address a node

A node takes another node id or another bit rate for itself (`BusNode::set_node_id`, `BusNode::set_bit_rate`) only from a
sender that has a node id and asks for a reply. It ignores the request otherwise, because nobody could be told what became
of it. One exception is the answer of the allocator to a node that asked for an id.

A node with a [lock](../advanced/lock.md) gives it to discovery with `NodeDiscovery::with_lock`. While the node is locked
and its lock is closed, it answers `Denied` to these two requests and to `BusNode::switch_bit_rate`. One such node with a
node id therefore keeps the whole bus at its bit rate, because the host calls a switch off when a node refuses it. A
locked node without a node id can't send a refusal, so it goes along with the switch. It would otherwise stay alone at
the old bit rate and disturb the bus. A locked node still does what discovery needs:

- It asks the allocator for an id and takes the answer.
- It gives its id up in a conflict, and reports the conflict if the id is fixed.
- It returns from a bit rate switch that failed.
- It keeps the bit rates of a [trial](#the-bit-rate-of-one-node) that began while the lock was open.

A silent board without a node id can't send the refusal of a new id, so the host gets `NoAnswer`. Open its lock before
you give it one.

The allocator can't move a locked node either. When two boards whose unique ids have the same hash use one node id, the
allocator gives one of them another id. A locked board answers `Denied` and keeps the id, so the conflict stays until a
person opens its lock.

Give the sender of such a request a `seq` other than 0. The host's `BusDiscovery` does so.

#### What stays open

Neither the lock nor discovery checks who sent a message. A CAN frame carries no proof of its sender, so a program on the
bus can send from any node id. The unique id of a node is not a secret, since every node tells it to all. These remain
open (CBUS-12):

- A program that sends from another node's id passes every check above. On an open node it can re-address the node and
  change its bit rate. `IdOrigin` is a field of the message, so a sender can also claim that a person set the id.
- A bit rate that nobody confirms is undone after 4 seconds, so a mistake cuts no node off. A sender that confirms it can.
- A node that answers in the allocator's place, from its own node id, with node ids it chooses.
- A flood of `Allocator::allocate` that doesn't end. It keeps new boards from getting an id, but not the boards in the
  allocator's table.
- Two forged heartbeats in a row on a node's id with a lower unique-id hash, which make the node drop its id, or become
  silent if the id is fixed.
- Two forged host announcements in a row, which take the node id or the allocator's role from a host. It takes the role
  back when the announcements stop.
- A flood of `Allocator::id_conflict` with forged unique ids, which hides a real silent board among them.
- `BusNode::switch_bit_rate` from any sender, which takes the open nodes that commit to it off the bus: for 4 seconds, or
  for good with a `Keep`. A `BusNode::switch_step` from any sender also ends or keeps a switch that runs.
- An info answer with a forged unique id that has the 16-bit hash of the board's heartbeat, which makes the allocator
  move a board off its node id.
- A forged `TimeSync` with a better quality, 0 being the best, which moves the clock of every node that follows the bus.
  This also moves the moment at which a request at a shared time or a bit rate switch happens. A node with a
  [list of leaders](#whose-time-a-node-takes) ignores the sync of any other node, but not one forged with the node id
  of a listed leader.
- Daily control: every sender can move what a node drives, also on a locked node.

The following change nothing, whether they are an accident or an attack:

- One heartbeat or one host announcement on a used node id
- A burst of false allocation requests, which expire after 5 s, or later with slow heartbeats
- An info answer that disagrees with the board's heartbeat
- A second host with the same node id or the allocator's role, see
  [Several hosts on one bus](#several-hosts-on-one-bus)

A frame with a receiver's own node id as its source is counted in [`CanStats::own_source`](#lost-and-repeated-frames).
A counter that grows shows that another sender uses the id.

A host announces itself only while `BusDiscovery` runs. A program that only opens a connection to a node, or a node
that serves the allocator's role itself, announces nothing.

## The time of the bus

Requests at a shared time and the switch of a bus's bit rate need every node to have the same time. A host can give
the time to one node over its [[link session]], but then it needs a session with every node. On the bus, one sender
gives the time to all nodes at once, without a session (CBUS-5). That sender is the time leader.

The leader sends a `TimeSync` message to every node, four times a second by default. The message goes out at priority 6
(`time::SYNC_PRIORITY`), in one classic frame:

| Field | Bits | What it holds |
|---|---|---|
| Kind | 4 | 11, `TimeSync` among the Chorus messages |
| `seq` | 4 | A count of the leader's syncs |
| `quality` | 4 | How good the leader's clock is; lower is better |
| `prev` | 52 | UTC in µs when the sync before this one started on the wire, or 0 when the leader doesn't know it |

Level 7, the highest, is left to a stop. Level 6 is for the sync and for the frames of a schedule. Both take their
transfer count from one counter, in the order in which they are queued
([Holding frames back for a schedule](#holding-frames-back-for-a-schedule)).

Nodes and hosts of earlier versions send the sync at level 7. A receiver takes it at any level, so old and new versions
work on one bus, whichever of them is the leader. A bus with a node that
[handles stops in an interrupt](can_stop.md) is the exception: all its nodes and hosts need a version that sends the
sync at level 6.

A sync can't hold its own time, because the sender doesn't know when the bus becomes free. So each sync tells the time
of the one before. The CAN controllers of the leader and of every node note when the start of a frame passed. A node
that hears two syncs in a row therefore has a pair of times for the first one: the leader's and its own. No time in
the pair was read by software, so interrupts and queues don't add to the error.

A node keeps the last 16 pairs and fits a line through them, with the same estimator the host uses for a device
(`ww_clock_fit`), in integers. The line gives the node the offset of its clock and the rate of its crystal. A lost sync
costs one or two pairs. A pair that lies more than 50 µs from the line is dropped, and three of them in a row start a
new line.

On the simulated bus, nodes whose crystals are off by up to 50 ppm stay within 3 µs of UTC. The precision on hardware
is not measured yet (CBUS-6).

### Who the leader is

Any node whose controller stamps what it sends can be the leader, and so can the host. The one with the best clock is:

| Quality | Clock |
|---|---|
| 0 | Of the node or host that is set to be the leader, see below |
| 2 | On a sync line, such as IRIG-B or PPS |
| 6 | Given by a PC: the host itself, or a node that a host steers |
| One more than its leader's | A node that followed the bus |
| 15 | Without a source for 10 seconds (`time::HOLDOVER`) |

The boards agree on it without a host, and no message is needed for it but the syncs and the heartbeats (STD-51). Among
clocks of the same quality, the board with the lowest hash of its unique id is the best; its
heartbeat tells the hash. A board that sends no heartbeat comes after those that do, by its node id, and so does
the host.

- **The leader leaves.** The nodes notice after 3 seconds of silence. The best one sends its first sync at most
  3.32 seconds after the last one of the old leader (`time::TAKEOVER`). It goes on with the time of the bus and with
  the rate it learned, so the time doesn't jump. A node that never had the time sends nothing.
- **Two leaders hear each other**, for example when the two halves of a split bus are joined again. The worse one stops
  as soon as it knows that it is the worse one. For two clocks of the same quality that is after the next heartbeat of
  the other, within a second.
- **A better clock appears.** Its node takes over after its clock was better than the leader's for 5 seconds
  (`time::HOLD`). A clock of the same quality never takes over from a leader.
- **A clock comes and goes**, such as a sync line with a loose contact. If a node took over and lost its clock again
  within a minute, it waits twice as long the next time, up to 80 seconds. After a minute as the leader, it is 5 seconds
  again.
- **The leader loses its sync line or its PC**, but stays on the bus. It counts as good as before for 10 seconds, and
  then as the worst clock. A node that a PC steers, for example, takes over 5 seconds later. A node that carries on the
  time of a leader that left does the same. If no better clock is there, it goes on with the time.

An installation can also choose the leader itself:

| `Leadership` | What the node or host does |
|---|---|
| `Auto` | It takes part as above. This is the default |
| `Explicit` | It is the leader while it has a time from a sync line or from a PC, before all others |
| `Never` | It only follows |

A node sets it with `NodeTime::set_leadership`, and the host with `BusTimeConfig::leadership`. If the explicit leader
leaves, the others go on without it. Two explicit leaders on a bus are settled like any two clocks of one quality.

A firmware's clock should therefore count as on its source for `time::HOLDOVER` after the last point, before it reports
`TimeSource::Free`. It keeps its time after that too.

### Whose time a node takes

By default a node follows the best clock, whoever has it, and takes any time that its leader sends. So one board with a
wrong clock and the best quality moves the clocks of the whole bus. The feature `time-limits` of `ww_device` adds two
settings against that (CBUS-25). A firmware without the feature contains no code and no memory for them.
On a Cortex-M0+ at `fw-z`, both settings together take about 1.1 KB of flash and 136 bytes of static memory.

```rust
--8<-- "tests/chorus/tests/it/time.rs:leaders"
```

**The leaders a node may follow.** `NodeTime::set_leaders` takes a list of node ids. The node ignores the syncs of all
others, however good their clocks are, and `NodeTime::refused_leader` names the last one of them. Without a listed
leader the node carries the time on itself, also beside a wrong leader. Three things to know about the list:

- It names every node that may give the time, the standbys included.
- Those nodes need the same list. A leader without one gives way to the wrong clock, and then the nodes with a list have
  no leader any more.
- It goes by node id. List boards with fixed ids, because the allocator may give a movable one to another board. The
  node id of a host can move by itself, when [another host](#several-hosts-on-one-bus) has it already. So don't list a
  host, or start the listed host before all others.

The host itself has no list: `BusTime` gives way to any better clock.

**The largest step.** `NodeTime::set_step_max` takes a limit, for example 1 ms. While the node follows a leader, it
refuses a time that is farther from its own than that. It keeps its own time, at the rate that it learned, and
`NodeTime::refused_step` tells the leader and the distance. A node with a schedule leaves its slots meanwhile, because
the others may have taken the step. The refusal ends when the leader's time is right again, when the firmware calls
`NodeTime::accept_step`, or in one of the cases below.

In these cases the node takes any time, whatever the limit is:

- It heard no leader for 2.5 seconds or more: the old leader went, or the node was away. A standby takes over after
  3 seconds at the earliest.
- A board took over and carried the time of the old leader on, and then gives the time of its own source.
- The leader lost its source, and another leader with a better clock takes over.
- The node was the leader itself.

**Silence ends a refusal.** A refused leader that sends nothing for 2.5 seconds gets its time in when it returns, and so
does the standby that carries on its wrong time. Without this rule, a bus could stay without a common time for good. The
limit therefore stops a sudden step, but not a leader that pauses. Only the list of leaders keeps such a node out.

A leader whose own clock loses its source and gets it back is not such a case. When its time is then over the limit, the
nodes refuse it until the firmware calls `NodeTime::accept_step`, or until the leader is silent.

A better clock that takes over from a leader that still sends is not such a case either. So the limit has to be larger
than the difference between two good clocks of the bus, or the nodes refuse the better one. The same holds for the two
halves of a split bus that are joined again. A slow drift is no step: the limit doesn't stop a leader whose clock runs
a little fast. While it refuses, a node adds 50 ppm of the time since then to the limit, for its own crystal may be
what is off.

### On a node

`Server::with_time` adds a `NodeTime` to a server that serves the bus with `with_chorus`, async or blocking. The state is
static, like the node's:

```rust
--8<-- "tests/chorus/tests/it/time.rs:time"
```

The second argument is the shared clock of the firmware, the one it serves as `ww_timebase::Clock` and gives to
`with_chorus`. It implements `BusClock`: where its time comes from, what the shared time of its line is at a time
since boot, and how to take a new point of the line. The clock has to slew to the point, because the line of a new
leader may be far from the time it shows. `ww_chorus::time::SlewClock` does this: it goes to a new line with 0.5 % of its
rate, so 1 ms takes 0.2 seconds, and its time neither jumps nor runs backwards. Only an offset of more than
128 ms is set at once.
A leader that still slews sends the time it goes to, `line_at`, so the nodes don't learn the rate of its slew.

A `&Cell<SlewClock>` is a `BusClock` as it is. This one, from a test, keeps it in an `Rc`:

```rust
--8<-- "tests/chorus/tests/it/time.rs:clock"
```

A clock that is on a sync line ignores `steer` and reports `TimeSource::Line`. A clock that has both the bus and a host
takes the bus, unless the point's `quality` is worse than a host's. A clock that a host steers reports
`TimeSource::Host`. `SlewClock` reports `TimeSource::Free` 10 seconds after its last point. The shared clock's
`SyncSource` is `Bus` while it follows the leader.

The CAN driver has to give the timestamps:

- `CanRxFrame::stamp` is when the frame started on the wire, on the clock of the server. A node without it knows who
  the leader is and can't follow it.
- `CanTx::send` gets a mark with a sync. `CanTx::take_tx_stamp` later returns that mark and when its frame started. A
  driver that has this returns true from `CanTx::stamps_tx`. A node without it follows and is never the leader.
  `BlockingCanTx` of the blocking server has the same three methods.

A 16-bit counter at 1 MHz wraps every 65 ms. `ww_device::can::instant_of` turns its value into the server's time, if
the driver reads the frame before the counter wraps. On the STM32G0 and STM32H7, `wire_weaver_can_mcan` stamps
received and sent frames after `McanCan::with_timestamps`. It takes a function that reads the server's clock and TIM3
together. The firmware runs TIM3 at 1 MHz over all 16 bits and selects it with `TimestampSource::FromTIM3` in the
configuration of the `canzone` driver. The STM32H7 also needs a TX event FIFO in its message RAM layout. Without one,
the node follows and is never the leader.

A signal takes about 5 ns for each metre of cable. At 100 m that is half a microsecond, and `NodeTime::set_delay`
takes it off for a node far from the leader.

### What it costs

At `fw-z`, the bus's time adds about 11.0 KB of flash and 972 bytes of static memory to the joint board. A sync that
steers the clock costs about 32,000 instructions, and the other steps cost about 300 more than without it:

```console
--8<-- "docs/generated/measured/chorus.txt:65:84"
```

### On the host

`wire_weaver_client::can::time::BusTime` makes the host a leader of a `CanBus`:

```rust
--8<-- "tests/chorus/tests/it/time.rs:host"
```

It needs an interface with timestamps: `CanInterface::stamps_tx`, `send_marked`, and `take_tx_stamp`, whose time is
UTC. SocketCAN and gs_usb interfaces don't give it, and `BusTime::start` returns an error there. A host with such an
interface steers one node over its session, and that node gives the time to the bus.

The host leaves the bus to a node on a sync line, unless `BusTime::start_with` makes it the explicit leader. It doesn't take its own time from the bus.

## Holding frames back for a schedule

A schedule reserves short blocks of the bus's time for frames that must go out at a set moment. Each such moment is a
slot, and the frame that a node sends there is the slot's frame. The controller sends a node's frames in the order of
its queue, so one ordinary frame in that queue would delay the slot. The node therefore takes its waiting frames back
from the controller before a block, and returns them after it. `ww_device::can::hold` does this for any controller
(TR-51). Firmware that doesn't use it pays nothing for it. [Time-triggered CAN](time_triggered.md) tells what a
schedule gives and how to use one; this section is about the driver.

An interrupt runs the five steps of the trait `CanHold` for each block:

1. **Hold.** The controller gives every waiting frame back, and the node keeps them. A frame that is on the wire at
   that moment ends its attempt, so the hold comes one longest frame before the block.
2. **Prepare.** Shortly before its slot, the node writes the slot's frame into the controller, which doesn't send it yet.
3. **Start.** At the slot, the node only tells the controller to send that frame, on several buses one controller after
   the other. When a stop took its place in between,
   the frame is prepared again after the stop. When the controller doesn't have it at the slot, it is queued then.
   A [timer and DMA](time_triggered.md#the-start-by-hardware) can do this step too.
4. **Close.** A slot's frame that still waits is cancelled and counted as dropped. The next cycle has a newer value.
5. **Release.** The kept frames return to the controller in their old order, with their old identifiers.

The simulated bus has the trait in `ww_can_sim::HoldDriver`. On an STM32G0 and an STM32H7, the feature `hold` of
`wire_weaver_can_mcan` has it: `McanCan::split_held` gives a transmit half, `McanHeldTx`, which is the `CanHold`. A `static` `McanHold` is the memory
for the frames it keeps.
How exact slots are on boards is in [Measured on boards](time_triggered.md#measured-on-boards).

### Which level a frame has

| Level | Frames | During a block |
|---|---|---|
| 7 | [The stop](#sending-a-stop), and nothing else | Goes out at once, before all others of its node |
| 6 | Slots and the time sync | Go out at once |
| 4 and 5 | Urgent events of one frame | Held |
| 0 to 4 | All other messages, split ones too | Held |

A receiver keeps the frames of a slot apart from a split message only when the message has level 4 or lower. A driver
with a schedule therefore sets `CanTx::IS_SCHEDULED`, and `CanSink` then sends the server's messages at level 4 at
most. Urgent events go out at level 5 at most, so none of them enters a block. Without a schedule, every message keeps
its level.

Slots and the sync share the transfer count of level 6. The interrupt sends the slots and the server sends the sync, so
neither can know the count in advance. `SlotNumbers` gives a frame its count at the moment it is queued or prepared. No
sync is queued between the preparation of a slot and its start, because its count would be the later one. A sync that
waits when a hold begins goes out before the first slot, because its count is the older one.

### Why no frame is lost or sent twice

A frame may be cancelled while it is on the wire. The reference manuals of the STM32G0 (RM0444) and the STM32H7
(RM0468) describe what the controller does then. The attempt goes on to its end and is not repeated. Afterwards the
register `TXBCF` tells that the cancellation is finished, and `TXBTO` tells that the frame was sent all the same.

The node waits for that answer before it decides. A frame that was sent is forgotten. A frame that was not sent is the
first one to return at the release. Until the answer is there, no later ordinary frame is queued.

The same manuals say that cancelling is "not intended for Tx FIFO operation". One frame cancelled in the middle of the
FIFO would leave a hole in it. The hold therefore always cancels all waiting frames, which empties the FIFO, and
queues again those that shall still go out.

After the cancellations ended, the STM32 driver waits at most 10 µs for the controller to tell that the TX FIFO is empty.
When that takes longer, the waiting frames go back later, and a slot may be late. `McanHeldTx::late_levels` counts it.

A node that goes [[bus-off]] during a hold treats the kept frames like waiting ones. They go out when the node is
back, or they are dropped where the driver drops its waiting frames. A slot at that time is dropped and counted.

A new node id or bit rate takes the controller through its configuration mode, which clears `TXBRP`, `TXBTO` and
`TXBCF`. An answer that nobody read by then never comes. The driver therefore calls `Hold::reset`. A kept frame without
an answer then counts as not sent and goes out again at the release. Receivers that have it already drop the second
copy by its transfer count. A slot that was in the controller counts as dropped.

**A node that changes from ordinary messages to slots** may have an older value of a scheduled item waiting. After the
release it would arrive behind a newer one that went out in a slot. `CanHold::drop_held`, called right after the hold,
drops the ordinary frames that its caller picks. A frame that is on the wire at that moment may still get through, but
it is not repeated. The dropped frames count as waiting until a later one was sent, so a dead bus does not look alive.

### Sending a stop

A stop is one frame of level 7. A node sends it with `CanStop::send_stop`, from a task or from an interrupt (TR-53). No
hold and no schedule is needed for it.

A frame of level 7 wins against every other node's frame. On its own node it would still wait behind the frames that
are in the controller already, because the FIFO keeps its order. The node therefore takes these back, queues the stop,
and queues the others again behind it. They keep their order and their identifiers. A slot of the node waits too, and
it is not dropped as long as there is memory for it. `SlotCounts::stops` counts the stops that were sent during a block,
since each may have delayed a slot by its own length.

The node keeps a copy of the stop until the controller reports that another node acknowledged it. The stop therefore
survives what ends the wait of other frames:

- **A reset of the controller**, for a new bit rate or node id. The stop is queued again. With a new node id,
  `Hold::readdress_stops` gives it the new source.
- **A bus-off.** The stop goes out when the node is back, also with a driver that drops its other frames.
- **A cancel** of all waiting frames, as `CanQueue::cancel_waiting` does it.

`CanStop::stop` tells whether a stop still waits, and `CanStop::drop_stop` gives it up. The same stop sent again while
it waits doesn't go out twice.

Publish a stop, to all nodes or to a group, and write its handler so that a second call does no harm. A node that starts
again counts its frames from 0 again, so its first stop can have the count of its last one before. A receiver can't tell
that from CAN's double reception of a frame, and it delivers both. The other repeats are dropped, also a stop to a single
node, because that is a call. On several buses the first stop after a restart is lost in one case: the last one before had
the same count and came less than two [copy windows](redundant_can.md#how-copies-are-told-apart) earlier, which is 4.2 ms
at 1 Mbit/s. When the receiver votes, an earlier stop within that time is enough.

This path complements a stop circuit in hardware and does not replace one. A bus that is broken carries no stop.

### What a stop still waits for

**The frame on the wire.** CAN never interrupts a frame, so the stop waits for its end. When it is a frame of another
node, the stop goes next.

**One more frame, in one case.** A cancelled frame gives its place in the FIFO back at once only when it is the first
one there. While a frame of the node itself is on the wire, that frame is the first one, and the places behind it stay
taken until it ends. A FIFO that was full has no room for the stop until then. The interrupt at the end of the frame
queues it. The pause between two frames is 3 bits long, which is 6 µs at 500 kbit/s. When the interrupt needs more time
than that, a waiting frame of another node goes first, whatever its level. The same holds for a slot.

Three more things delay a stop, and none of them is a queue: critical sections of the firmware before the call, attempts
that fail and are repeated, and stops of other nodes with a lower identifier.

**A controller with a buffer for the stop** has no such second case. An STM32H72x or H73x can have a dedicated transmit
buffer beside its FIFO. The controller then sends the frame with the lower identifier next, whether the FIFO is full or
not. Erratum 2.22.2 of ES0491 applies: "Two consecutive messages from the Tx FIFO may be inverted" beside a dedicated
buffer with a higher priority. Its first workaround allows only one pending frame in the FIFO. A driver that sets
`TakeBack::HAS_STOP_BUFFER` keeps to that while a stop is in the buffer. An STM32G0 has no dedicated buffers. On the STM32H7, `McanCan::split_held_with_stop_buffer` of
`wire_weaver_can_mcan` uses one for the stop.

### Several buses

An array of controllers has the trait `CanHold` too, for any number of buses. All of them start and end a block
together, and a slot has one identifier on every bus. The count of level 6 then belongs to the node, so there is one
`SlotNumbers` for all its buses. It has the count of level 7 too.

A stop goes through the `RedundantCan` of the node, `(&can).send_stop(..)`, also from an interrupt. It goes out on every
bus, and `StopState::SomeBuses` tells that some of them delivered it. Two rules decide how long the others try:

- **No bus delivered it yet:** every bus keeps the stop, without a limit.
- **One bus delivered it:** the others have one [copy window](redundant_can.md#how-copies-are-told-apart) left, and then
  give it up by themselves. Otherwise a bus that comes back minutes later would stop a machine that was started again.
  `RedundantCan::run` or a polled receiving half does this.

The same stop, sent again after a bus delivered it, is a new one. It replaces the copy that still waits on the other
buses, with a count of its own, and the two rules start again for it.

`drop_stop` gives a stop up earlier, on all buses. When the buses of a node lead to different nodes, each of them has to
deliver the stop. A `Hold` made with `with_stops_on_every_bus` keeps it until then, however late that is.

### Writing a driver

A driver implements `TakeBack` over the controller's registers and keeps a `Hold` beside its queue, in the same lock.
`TakeBack` has these calls: how many frames wait, queue a frame, queue one and watch what becomes of it, take all frames
back, read or forget one of those, and tell the outcome of one. Three more let a slot start on time, and two are for a
controller with a buffer for the stop. A driver without either leaves them out. The place of a cancelled or watched frame must stay unused until its outcome was
read, because a new request clears the two registers.

The number of frames a `Hold` can keep is a parameter. It is the depth of the controller's queue and at least 3 more, so
that a stop, a slot and a sync can wait beside a full queue. That makes 6 frames for the 3 places of an STM32G0. A
sync leaves the places of the other two free, and a slot that of the stop.

### One frame for each critical section

Copying a CAN FD frame to or from the controller takes longer than all the rest,
and a stop has to wait for it. So the calls of a `Hold` only note what is to be done, and `Hold::go_on` moves at most one
frame. The driver calls it after each of the others until it returns false, and masks interrupts for each call by itself.
A stop that comes between two calls goes first. `CanHold::go_on` passes this on to the interrupt of the schedule.

Other long work is split in the same way. A call takes the frames back that a stop has to pass, or takes them back for a
value that is too old, or drops one such value. A driver that offers a new frame uses `Hold::try_send_step`: it returns
`None` while old values are in the way, and `Hold::tidy_step` then removes them. Behind a `RedundantCan` the driver does
that in `CanQueue::tries_again`.

Between two such calls a frame that was taken back may still be in the controller. It counts as waiting, no other frame
gets its place, and `Hold::go_on` reads it before any ordinary frame goes back. One that was sent after all is never read.

A stop, a sync or a slot doesn't wait until all of them were read. The controller puts the next frame into one certain
place, and a driver that knows which one names the frame in it with `TakeBack::read_first`. That one is read, and then the
waiting frame goes in beside the others. `Hold::clear_way` reads it before a slot is there to wait.

A driver that doesn't know the place has all of them read first, as by default. That is also what the M_CAN driver does with
`McanCan::with_tx_waits`, and when the TX FIFO doesn't tell in time that it is empty.

A driver has to call `Hold::reset` each time the controller forgets its frames, before it is back on the bus. Before that
it calls `Hold::save` until that returns false, as long as the memory of the controller can be read.

For several buses it sets `CanQueue::KEEPS_STOP` and passes on `delivered_stop` and `limit_stops`. For a
[maximum age](#how-old-a-published-value-may-get) it sets `CanTx::DROPS_OLD`, passes on `set_age`, `drop_if_old` and `has_only_dropped`, and calls
`Hold::next_is_value` at the start of its `send_frame`. It also needs a timer that calls `Hold::go_on` at
the time that `Hold::next_old` gave. It asks for that time again after each frame it queued and after a release: on a
bus that is down, nothing else would set the timer.

## How old a published value may get

A controller repeats a frame until another node acknowledges it. A frame can therefore wait for minutes on a cable that
is cut, and it also stays in the controller during a [[bus-off]]. Requests, answers and split messages need that. A
published value does not: its receivers would take an old value for a new one, although the next value is ready.

A driver whose `Hold` has a `MaxAge` drops such a value (TR-54), as a `McanHold` with one does. It needs no schedule. The limit is one publish period,
given to `MaxAge::new`, and `with_limit` sets another one. The driver has one limit for all values, so values with
different periods take the shortest.

| Frame | Has a limit |
|---|---|
| A publication of the bus API that fits one frame | Yes |
| A publication that is split into several frames | No |
| Requests, answers, urgent events, streams | No |
| Slots, dropped at the [close](#holding-frames-back-for-a-schedule) of their block | No |
| The time sync and the stop | No |

`CanSink` recognizes the values and tells the driver, so the code that publishes doesn't change.

**What counts as waiting.** The age starts when the sink hands the value to the driver. It goes on while the value waits
for room, in the controller, and during a fault. It stands still from a hold to its release. The time before the sink
counts only when the server tells it: `CanTx::set_age` says how old the next value is. A value that is
older than the limit by then is never queued.

**What happens then.** The controller can't cancel one frame in the middle of its FIFO. The driver takes all waiting
frames back, drops the old values, and queues the others again in their order. A value whose frame is on the wire ends its
attempt. If it was sent, it counts as sent. If not, it isn't repeated, and it counts as dropped only then.
`Hold::values_dropped` has the number.

Receivers see a dropped value as a gap in the transfer counts of its sender. On several buses each bus drops its values
by itself. A bus that only drops values isn't taken for one that works.

When all buses are down for longer than the limit, only values are lost. Every other frame stays queued as it would
without a limit, and once a bus works again the next frame goes out at once.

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
| `duplicates` | Dropped as repeats, by count and content: CAN's [[double reception]] |
| `gaps` | After a gap in their sender's counts: frames to other destinations, or lost ones |
| `foreign` | Of other protocols: a standard identifier, bit 23 clear (Cyphal), or a frame of the other form |
| `not_for_us` | Of the bus link to another destination, or from a source that is no node id |
| `own_source` | From the receiver's own node id: another sender on the bus uses it too |

A gap in a sender's counts drops the split message that the sender's class was assembling. The framer is told of the
gap before it takes the frame, so the frame after a gap can start a new message. The CRC-16 of a split message
catches a frame that was lost or repeated in a way the counts did not show.

These limits remain:

- A sender's counts run per priority level, across all destinations, and come back after 64 frames. A frame with the
  count last heard is a repeat only when its content is the same too, by a hash of 16 bits. A new request always differs,
  because its sequence number does. A published value that is equal to the last one received is dropped when exactly 63
  frames to other nodes were between the two.
- A [[link session]] starts with a message that makes the receiver forget the sender's old counts, so no request or
  answer of a new session is taken for a repeat. Bus messages have no session. The first one after a
  restart is dropped when both its count and its content are those of the last one heard. A host starts its counts at
  random, and a node at 0.

## How long frames wait

When a node answers late, the bus may be the reason: its frames wait while others are sent. A probe in the
`wire_weaver_can_mcan` driver shows which frames wait, for how long, and at which priority (TR-50). It is a tool for
debugging a bus, behind the feature `tx-waits`. A firmware without the feature contains no code and no memory for it.

The driver stamps a frame when its `send` is called. It then gives the frame a marker, and the controller reports with
that marker when the frame started on the wire. The probe splits the wait into two parts:

- **Before the controller** (`before`) is the time from the call of `send` until the controller takes the frame. The
  frame waits here while the TX FIFO is full, which has 3 elements on an STM32G0.
- **In the controller** (`in_controller`) is the time from there to the start of the frame on the wire.

For each priority, the probe keeps a histogram of both parts and the identifier of the frame that waited longest. The
buckets start at 0, at 32 µs and then at each power of two up to 131,072 µs. The probe also counts two kinds of frames
without a time. A frame in `never_sent` was cancelled or found no room within the send timeout. A frame in `events_lost`
went out, but the controller lost its report. A frame that a [hold](#holding-frames-back-for-a-schedule) takes back is
not counted in `never_sent`, because it returns to the controller later.

While the probe is on, a schedule prepares no slot ahead of its time. Each slot's frame then starts as late as an
unprepared frame takes.

### What the times can't tell

The controller reports only the start of the attempt that succeeded. The time in the controller therefore holds
several causes, and the probe can't separate them:

- The node's own frames that were queued before this one
- Frames of other nodes with a lower identifier, or one that was already on the wire
- Failed attempts of the frame itself, with their error frames
- A [bus-off](#bus-off), when the frame stayed in the controller until the node was back

To tell them apart, compare the priorities and look at other counts. If the most urgent frames wait long as well, other
traffic is not the only reason. `McanCan::take_bus_offs` counts the times the node was off the bus.

Some waits are not in the numbers at all. The time a message spends in the server or in an `UrgentQueue` comes before
the call of `send`. On [redundant buses](redundant_can.md), each bus has its own numbers. There `before` is about zero,
because the driver sees a frame only when the controller has room for it.

### Turning it on

1. Turn on the feature `tx-waits` of `wire_weaver_can_mcan`.
2. Give the driver timestamps with `McanCan::with_timestamps`, as for [the time of the bus](#the-time-of-the-bus). An
   STM32H7 needs a TX event FIFO in its message RAM layout.
3. Pass a `static` `TxWaits` to `McanCan::with_tx_waits`.
4. Mount the trait `ww_chorus_api::TxWaits` in the node's API:

```rust
--8<-- "tests/tx_waits_api/src/lib.rs:mount"
```

The handlers read the numbers from the driver. This is the node of the test, which has no driver:

```rust
--8<-- "tests/tx_waits/src/node.rs:handlers"
```

A node on two buses mounts the trait as an array, with one element for each bus. The trait is `#[optional]` here, so a
build without the probe [leaves it out](../api/optional_items.md).

### Reading it

The generic commands of `ww` are enough. The index is the priority, from 0 for the lowest to 7 for the highest:

```sh
ww call 'tx_waits.waits[2]'     # the frames of the normal priority
ww call 'tx_waits.reset()'      # starts all numbers again at zero
```

A bucket without frames is left out. The identifier of the longest wait is printed in hexadecimal, as a bus monitor
shows it.

With the probe, every frame puts a report into the controller's TX event FIFO, not only the marked ones. That FIFO holds
3 reports on an STM32G0. If the interrupt comes too late, the controller drops the next reports. The frames leave in the
order they were queued, so the driver sees which reports are missing, and the times of the other frames stay right. A
sync of the time leader can lose its stamp in the same way.

A lost report of the last frame in a burst has no later one that reveals it. It is counted when the numbers are read
twice, at least 1 ms apart, while the controller is idle. The interrupt also has to read a report within 65 ms of the
frame's start, as with every timestamp of this driver. The wait itself can be longer than that.

Measured on an STM32G0B1 (firmware for two redundant buses, CAN FD at 500 kbit/s and 2 Mbit/s, 28 Dec 2026), while a
host called the node one call after the other. Each answer is a message of two frames. The numbers of one bus, at normal
priority:

| Wait in the controller | Frames |
|------------------------|--------|
| below 32 µs            | 9856   |
| 64 to 127 µs           | 9801   |
| 128 µs and more        | 9      |

Half of the frames went out at once. The other half waited for the first frame of their message. The longest wait was
522 µs. Every frame got into the controller within 32 µs, and no event was lost.

The probe took 3.9 KB of flash and 3.2 KB of RAM there, for two controllers and with its API. Without the feature the
firmware has the same size as before the probe existed. The interrupt time it adds is not measured (TR-50).

## What only hardware can check

Everything above runs on the simulated bus of `ww_can_sim` ([Simulated CAN bus](simulated_can.md)), and the
firmware builds for the STM32G0B1. The hardware check is CBUS-6, with B129 nodes and the B135 USB-CAN bridge. It
covers what the simulation leaves out:

- Edge filtering stays off. Erratum 2.15.1 of ES0548, "Desynchronization under specific condition with edge filtering
  enabled", says the FDCAN "may desynchronize and incorrectly receive the first bit of the frame". The `canzone` driver
  keeps `CCCR.EFBI` at 0. The check reads it back.
- Frames leave in the order they were queued, across a count wrap from 63 to 0, on the TX FIFO.
- A full RX FIFO sets `RF0L`, and `CanStats::rx_lost` counts it.
- The bit timing: 1 Mbit/s from the 12 MHz crystal, with the sample point at 83 %, against other nodes.
- The interrupt that empties the 3-frame RX FIFO at a CPU clock of 64 MHz, under a burst of back-to-back frames.
- The SocketCAN and gs_usb backends of the host, against B135. `just hw-vcan` runs the SocketCAN tests on a virtual
  interface, `vcan0`, which root adds first.
- The [hold](#holding-frames-back-for-a-schedule) on an STM32G0 and an STM32H7: frames
  cancelled at every moment of a frame, with `TXBCF` and `TXBTO` read after each.
- The precision of [the time of the bus](#the-time-of-the-bus), with a logic analyzer on two nodes.
- The [waits of the frames](#how-long-frames-wait) on an STM32G0 and an STM32H7, with classic CAN and CAN FD, and on two
  redundant buses.
- The `ww_can` backend: `ww` reaches a B129 node through a B135 that serves `ww_can_bus`.
