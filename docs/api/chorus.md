---
level: advanced
---

# Chorus: one request to many nodes

On a shared medium, such as CAN, RS-485 or UDP multicast, every node keeps its point-to-point API. Chorus adds what
one link to one device can't say. A host or a node can:

* send a request to every node, to a group of nodes, or to one node;
* write a different value to each member of a group, in one frame;
* collect one reply from every node it reached;
* stage writes that all nodes apply together at a sync, or act at a shared time;
* publish a value to whoever listens.

Chorus messages travel on `ww_link`'s Data1 channel, beside the point-to-point requests of Data0 and their replies on
Data2. The crate
`ww_chorus` holds the message envelope. The bus address, meaning the source, the destination and the priority,
travels in the medium's own header: the CAN ID on CAN. A message carries none of it.

## Roles are traits with global ids

Nodes on one bus often run different firmware. What they share are traits. A request names a trait by its id in the
`ww_global` ledger, the same id that `GlobalCompact` paths use point-to-point. It names an item by its resource
path inside that trait. Each node resolves the id to its own path, so nodes of different firmware answer one request
with the handlers they already have. A trait with an id below 64 takes one byte on the wire.

## The bus API

A bus API crate declares what the nodes of one bus share. Its root is a `#[chorus_bus]` trait:

```rust
--8<-- "tests/chorus_bus_api/src/lib.rs:bus"
```

* The roles are the root's `ww_impl!` items. Each role is a trait with a `ww_global` id, and a trait is a role once.
* The groups come from `group!`. `group!(leg[4]: Joint, members = 3)` declares four groups of three joints each.
  Each member has a rank, 0 to 2 here. A request to a group names no trait, since the group's role fixes it.
  Group ids count up from 0 in declaration order: `leg` takes 0 to 3 and `spine` takes 4. On CAN, group `g` is
  the destination address `0x60 + g`. A bus has 30 group addresses, so a bus API declares 30 groups at most.
* The sync points come from `sync!`. `sync!(step: joint.torque, joint.limits.max)` names the role properties that the
  sync point's `Sync` message applies together on every node. Each one is a [`#[staged]`](../advanced/staged.md) property: its
  writes wait on the node, and a `Sync` is a commit of them.
* A role that has to publish all the time says so with `liveliness!`. `liveliness!(imu, within = 100 ms)` means that
  every node with the `imu` role publishes one of its items every 100 ms or more often. The period is a whole number of
  `us`, `ms`, or `s`. The host [flags a node that does not](#nodes-that-stop-publishing). Leave room for a late or lost
  message: declare two to three times the period at which the nodes really publish.
* What the nodes send in every cycle of a control loop comes from `schedule!`, once per bus. Each member of the
  listed groups gets [a slot of its own](#a-schedule-of-slots).

The roles are ordinary traits:

```rust
--8<-- "tests/chorus_bus_api/src/lib.rs:roles"
```

The root's wire version lives in its crate's `Cargo.toml`, as for any API root. The groups, sync points,
periods, and the schedule go into the API model (`ApiBundle::bus`). The evolution checker keeps the groups and sync points
[append-only](../evolution/rules_api.md#a-bus-api).

### A schedule of slots

`schedule!(control, every = 10 ms, at_least = 500 kbit/s / 2 Mbit/s, leg.angle, spine.angle)` divides each 10 ms of the
[shared time](../transport/can.md#the-time-of-the-bus) into slots. The first cycle starts at time 0. The items take their
slots in the order they are listed, group by group, and in each group by rank. `at_least` is the slowest bit rate the slots
are long enough for. The second rate is the one of the data phase, and with it the slots hold CAN FD frames.

With a second rate, every frame on the bus has to be a CAN FD frame that switches to it. At 500 kbit/s without the
switch, an 8-byte frame takes 340 µs, longer than its 231 µs slot. A classic frame of another device can also be longer
than the hold allows for.

`ww_codegen!(.., chorus = chorus_bus_api::Robot)` makes the table in a `const`, `Server::CHORUS_SCHEDULE`. Every board has
the same one, and a node finds its slots by its groups and ranks. A bus without a schedule adds nothing to the firmware.
For the bus above, a cycle has these parts:

| Part    | Length            | Why                                                                          |
|---------|-------------------|------------------------------------------------------------------------------|
| Hold    | 661 µs            | the longest ordinary frame, 452 µs, a time sync, 189 µs, and 20 µs of clock error |
| Slots   | 14 × 231 µs       | one for each joint: a frame of 159 µs, 32 µs for a late start, 20 µs of clock error on both sides |
| Reserve | 452 µs            | a frame that lost its slot to an error can still go out                       |
| Free    | the rest, 5653 µs | all other messages                                                           |

Each part is counted with the longest time its frames can take, with every stuff bit. The build stops with an error when:

* the parts don't fit into the period, or the period is shorter than 1 ms or longer than 1 s;
* a value has no fixed size, or doesn't fit into one frame;
* an item is not a property that nodes publish, is listed twice, or names a role instead of a group.

A value that the firmware did not renew since the last cycle is not sent. `keep leg.angle` sends it again instead, and
then the value has no maximum age.

`ww_chorus::schedule::hash` gives a hash of the table, `ScheduleHash`. Two nodes with the same hash have the same slots.
The table and its checks are in `ww_can_schedule`.

### Sending in the slots

A timer interrupt of the node sends each frame at the start of its slot, so neither the tasks nor the ordinary messages
move it. The feature `schedule` of `ww_device` has the parts, and a firmware makes a `static` of each:

| Part            | What it is                                                                                  |
|-----------------|---------------------------------------------------------------------------------------------|
| `SlotClock`     | the shared clock, which knows how far it may be from the time of the bus                    |
| `Slot`          | the newest value of one property, made from `Server::SLOT_JOINT_ANGLE`                      |
| `Schedule`      | the table, the clock and the `Slot`s, with the state of the node's own slots                |
| `SlotInterrupt` | the steps of the timer interrupt; its handler is one line, `on_interrupt()`                 |

`ww_codegen!` makes a `SLOT_` const only for a property that is in the schedule, so a `Slot` for another one doesn't
compile. The server gets the schedule with `with_schedule`, after `with_time`, and the clock is the same `SlotClock` in
both.

`ANGLE.set(angle, clock.now())` gives the value for the next slot, from any task or interrupt, with the time of its
measurement. The newest value wins. To measure just in time, a task waits with
`ANGLE.before(Micros::new(300)).await`, and sets the value then. The 300 µs count from the moment when the interrupt
prepares the frame. Run that task in an interrupt executor above the CAN controller's interrupt, which on a full bus can
run for over 1 ms without a break: the value would come too late, and the slot stays empty.

The interrupt runs twice for each slot. It takes the newest value and gives the frame to the controller 300 µs before the
slot, and at the slot it only starts the frame. A value that is set in between goes out in the next cycle.
`SlotInterrupt::with_lead` sets another time than 300 µs. When two slots of a node are closer together than that, the
second frame is prepared right after the first one started. It is late if the time between them is too short.

A value older than one period when its frame is prepared is not sent, neither in a slot nor as an ordinary message.
So a value from before a sensor failed does not go out later as a new one. With `keep` an old value is repeated on
purpose: put the time of the measurement or a state into the value when receivers have to know its age.

Two parts depend on the chip. `SlotTimer` is one channel of a hardware timer: it tells the time and sets the next wake-up.
`CanHold` is the CAN driver's part, which [holds ordinary frames back](../transport/can.md#holding-frames-back-for-a-schedule).
A driver without it doesn't compile with a schedule. On STM32, `wire_weaver_can_mcan` has both: `McanSlotTimer`
(feature `slot-timer`) and `McanHeldTx` (feature `hold`).

#### When a node does not use its slots

A node sends in its slots only when it is sure to meet them, else the server publishes the same values as ordinary
messages. [Time-triggered CAN](../transport/time_triggered.md#what-a-node-does-without-a-clock) lists the reasons, what
receivers see, and what a node counts.

#### How exact a slot is

A slot's frame starts at most 20 µs before and 52 µs after its time while every node keeps to the schedule.
[Time-triggered CAN](../transport/time_triggered.md#how-exact-a-slot-is) has the bound with a node that does not.

## Messages

A `ChorusMessage` starts with its kind, one nibble, followed only by what that kind needs.

| Kind          | Sent by   | What it does                                                               |
|---------------|-----------|----------------------------------------------------------------------------|
| `Call`        | requester | calls a method with the same arguments on every node reached               |
| `Read`        | requester | reads a property: every node reached answers with its value, a roll call   |
| `Write`       | requester | writes the same value of a property on every node reached                  |
| `WriteEach`   | requester | writes one value per group member, in rank order                           |
| `Sync`        | requester | applies the writes staged for a sync point                                 |
| `At`          | requester | runs another request when the node's shared time reaches `t`               |
| `Publish`     | node      | a node's own update of an item at the top level of a trait, never answered |
| `PublishPath` | node      | the same, for an item deeper in a trait                                    |
| `Value`       | node      | a reply: the request ran, with the value it returned                       |
| `Refused`     | node      | a reply: the request did not run, or failed, with a `ChorusError`          |
| `Heartbeat`   | node      | a node's sign of life to All, for [discovery](#discovery-roles)            |
| `Bulk`        | anyone    | a part of a [bulk transfer](bulk.md), or a node's report about one         |
| `Host`        | a host    | a host's sign of life with its roles, for [several hosts](../transport/can.md#several-hosts-on-one-bus) |
| `TimeSync`    | the time leader | when its last `TimeSync` started, for [the time of the bus](../transport/can.md#the-time-of-the-bus) |

A request carries a `seq`, the requester's id for it. With `seq` 0 no node replies. With any other value, every node
that runs the request answers with `Value` or `Refused` of the same `seq`, sent to the requester alone. Replies are
keyed by the node and the `seq`, so the requests of different requesters don't collide.

A request's `target` is one of four forms:

| Target      | Used for                                                | Carries                   |
|-------------|---------------------------------------------------------|---------------------------|
| `GroupItem` | an item at the top level of the group's trait           | the item's resource index |
| `GroupPath` | an item deeper in the group's trait                     | the item's path           |
| `Item`      | an item at the top level of a trait, to all or one node | the trait's id, the index |
| `Path`      | an item deeper in a trait, to all or one node           | the trait's id, the path  |

`WriteEach` holds the values of ranks 0, 1, 2 and so on, one after another. A node takes its own value at
`rank × size`, so the property's type has a fixed size. A node without a rank in the group, or without a value for
its rank, refuses with `NoSlot`.

`At` holds another request. A node whose shared clock is not locked refuses it with `ClockNotLocked`, since acting at
an unknown time is worse than not acting.

## Bytes on the wire

The bytes below come from the `ww_chorus` tests, which check each message against them. Trait id 50 stands for a
joint trait with a low `ww_global` id. The payload of a classic CAN frame is 8 bytes.

| Message                                          | Bytes                           | Size |
|--------------------------------------------------|---------------------------------|------|
| `freeze()` to every joint, no reply              | `00 1a 60`                      | 3 B  |
| the same, trait id 517                           |                                 | 4 B  |
| torques to one leg of three joints (`WriteEach`) | `30 01` and 6 B of values       | 8 B  |
| torques to 12 joints by trait (`WriteEach`)      | `30 1a 61` and 24 B of values   | 27 B |
| `Sync` of sync point 0, sync number 5            | `40 00 05`                      | 3 B  |
| temperature roll call (`Read`, `seq` 5)          | `15 1a 63`                      | 3 B  |
| one joint's reply to it                          | `85 12 34`                      | 3 B  |
| a reply without a value                          | `85`                            | 1 B  |
| `TraitNotHere`                                   | `95 10`                         | 2 B  |
| a request error: operation not supported         | `95 03 00 01`                   | 4 B  |
| a call to one node with 2 B of arguments         | `05 1a 64 aa bb`                | 5 B  |
| a call to item 2.1 of the trait                  | `05 3a 62 10 02`                | 5 B  |
| a joint's state, published                       | `6a 63` and 6 B of state        | 8 B  |
| the same, item 2.1                               | `7a 62 10` and 6 B, then `02`   | 10 B |
| `freeze()` at 1 s on the shared clock            | `50`, 8 B of time, `00 1a 60 03` | 13 B |
| a heartbeat: up 1 h, `Advisory`, `Operational`  | `a0 00 e1 04 cd ab 34 12`       | 8 B  |

The hot messages fit one classic CAN frame. A group request saves the trait id, which is why torques to one leg fit
too. Torques to every joint need a CAN FD frame or a multi-frame transfer.

## A node's table

The firmware of a node keeps its own API, in which the bus's roles are ordinary `ww_impl!` items at any depth. The
`chorus` argument names the bus API its server also serves:

```rust
--8<-- "tests/chorus/src/joint_board.rs:codegen"
```

This generates `JointBoard::CHORUS`, a table kept in flash:

* where each role of the bus is in the node's API, found by its `ww_global` id;
* the role and the number of members of every group;
* the staged properties that each sync point commits, by their paths in the node's API;
* the items of each role that leave a lasting change.

Each `group!` also becomes a const: `JointBoard::CHORUS_LEG.at(1)` is the second leg. The roles have to come from the
same version of their crate in both APIs. A role inside an array is not found, since the bus has no index for it.

A server with `no_alloc = false` can be a node as well. The table is the same, because it holds paths and sizes and no
values. The size of a property is what lets a node take its own value out of a `WriteEach`. A type with a lifetime, such
as a string, has no fixed size, so a node refuses a `WriteEach` of it with
`KindNotSupported`.

## Serving the bus

A `ww_chorus::Node` holds the state of one node: the table, the groups it is in with its rank in each, and the last
sync number of every sync point. It has a `const fn new`, so it is built in place in a `static`:

```rust
--8<-- "examples_mcu/mcu_qemu/src/bin/chorus.rs:node"
```

This board is the second member of its leg, rank 1. It is also number 4 of all joints, for a `WriteEach` that is sent
to every joint by trait. A membership that the bus API doesn't allow fails to compile here. Firmware that learns its
place at run time, from its settings for example, calls `join`, `join_role`, and `leave` instead.

The node's id on the bus is not part of `Node`. It belongs to the medium, which puts it in every frame.

The server of `ww_device` takes the node with `with_chorus` (feature `chorus`):

```rust
--8<-- "tests/chorus/tests/it/bus.rs:server"
```

* `with_groups` makes the source accept frames to groups. Without it, the node only takes frames to itself and to all.
* `with_sessions::<N>` sets how many hosts can hold a [link session](../advanced/link_layer.md) for point-to-point
  requests. With `N = 0` the device serves the bus only, and the code for sessions is left out.
* `shared` returns the shared time, or says that the clock is not locked.

The server then runs each bus request through the same generated dispatcher and the same handlers as a point-to-point
request. A handler sees the node that asked in `cx.call().peer`. A deferred method works too: its later answer goes to the
node that asked.

### Without an async runtime

A firmware with a plain loop uses `ww_device::blocking::Server`. `Server::on_bus` makes one for a CAN bus, and
`with_chorus` gives it the node:

```rust
--8<-- "tests/chorus/tests/it/blocking.rs:server"
```

The source has no driver, `()`, because the loop hands each received frame to the server. After every wake-up, the loop
does this:

```rust
--8<-- "tests/chorus/tests/it/blocking.rs:loop"
```

`count_rx_lost` tells the server how many frames the controller dropped. `poll` moves the time of the link session on.
`poll_timed` runs the requests whose shared time came, and sends what the node has to say by itself. The loop then
sleeps until the next frame, or until the earlier one of `poll_timeout` and `timed_timeout`.

`with_discovery` and `with_time` work as on the async server. The blocking server holds a link session with one host at
a time, so it has no `with_sessions`. Its sink waits in `BlockingCanTx::send` until the controller takes a frame.

On an STM32, `McanCan::split_blocking` of `wire_weaver_can_mcan` gives the sink and the received frames.

A bootloader has no role on the bus, but a host must find it and give it a node id. It calls `with_discovery_only` in
place of `with_chorus` and `with_discovery`. It then gives no answer to requests for roles, in groups or alone. A node
made with `NodeDiscovery::movable` also has no code for a fixed node id and for a change of the bit rate.

### What a node does with a request

| Request                                          | Sent to this node alone   | Sent to a group or to all  |
|--------------------------------------------------|---------------------------|----------------------------|
| For a role that the node has                     | runs, then replies        | runs, then replies         |
| For a role that the node lacks                   | refused, `TraitNotHere`   | ignored                    |
| To a group that the node is not in               |                           | ignored                    |
| With `seq` 0                                     | runs, no reply            | runs, no reply             |
| A lasting change with `seq` 0, or from an anonymous address | ignored        | runs, no reply             |

A lasting change is a call or a write of an item with the effect `persist`, `destructive`, `permanent`, or `reset`, or of a
firmware update trait. Sent to one node, it needs a sender with a node id that waits for the reply, because the sender
would otherwise never learn what became of it. A node with a [lock](../advanced/lock.md) that is closed refuses such a
request with `Denied`, also when it was sent to a group or to all.

A `Sync` runs the [commit](../advanced/staged.md) of each staged property of the sync point that the node has. A
property without a staged write keeps its value. The node counts the syncs it missed from the gaps in the sync
numbers, and `missed_syncs` returns the count. A jump to 0 does not count, because a requester that starts again
numbers its syncs from 0.

### Requests at a shared time

`At` needs a place to wait. `Node<8, 4, 64, 2>` keeps two requests of up to 64 bytes each. The last parameter is 0 by
default: such a node refuses every `At` and has no code for it. The time is a `UnixMicros<u64>`, microseconds since
the Unix epoch. The nodes get the time from the bus itself, see
[the time of the bus](../transport/can.md#the-time-of-the-bus), or from a host with a session.

### Filtering in the CAN controller

A node on a busy bus should not wake for frames that are meant for others. `ww_device::can::CanFilters` makes the
identifier and mask pairs for the controller's filters: `CanFilters::<8>::of_node(Some(own), groups)` takes the frames
to the node itself, to all nodes and to its groups, where `groups` is `node.groups().map(|group| group.0)`. With more
groups than the 8 filters have room for, it takes the frames of every group, and the node drops those it is not in.
On the STM32G0 and H7, `wire_weaver_can_mcan::set_filters` writes them.
A node that gets another node id, bit rate or group while it runs writes them again in `McanCan::reconfigure`.

The filters also hide the counts of the frames they reject. When exactly 63 of a sender's frames are hidden and the next
one has the same content as the last one heard, the node drops it as a repeat, and keeps the equal value it has. See
[Lost and repeated frames](../transport/can.md#lost-and-repeated-frames).

### What it costs

The figures are of the joint board above, for a Cortex-M0+ in QEMU, with CAN frames passed in memory. They count
instructions, not cycles, from the first received frame until the reply is queued. `just chorus-budget` measures
them.

--8<-- "docs/generated/measured/chorus_commit.txt"

```console
--8<-- "docs/generated/measured/chorus.txt:2:44"
```

??? note "At `fw-3`"

    ```console
    --8<-- "docs/generated/measured/chorus.txt:86:128"
    ```

At `fw-z`, the node adds about 3.8 KB of flash to a device that already serves link sessions. A device that serves
the bus only is about 4.9 KB smaller than one that serves sessions only. A request for a role that the node lacks
costs a third of one that runs.

The stack figures include the future of the async server, about 1.2 KB, because the measured program polls it from
its own stack. In firmware that future is part of an embassy task, which is in static memory.

## Asking many nodes from a host

A host asks the nodes with a client that is generated from the bus API. The client has a type for each role, a type for
each `group!`, and a method for each sync point. `client = "bus_client"` generates it, in a crate that depends on
`wire_weaver` and on `wire_weaver_client` with the feature `can`:

```rust
--8<-- "tests/chorus/tests/it/robot.rs:codegen"
```

`RobotBus::new(discovery, RobotBus::config())` makes the client. The first argument is the
[`BusDiscovery`](../transport/can.md#discovery-host-side) of the bus, which knows the nodes that are there. A program
that has just started calls `client().wait_nodes(count, wait)` first, because the client cannot miss a node that it has
never heard.

Several programs can ask the nodes of one bus at the same time when they
[share the bus through the hub](../transport/can.md#several-programs-on-one-bus).

You choose who is asked, then what: `all()` is every node with the role, `node(id)` is one node, and `group(..)` is the
members of one group. This function gives a torque to each joint of one leg, in one message, and applies them together:

```rust
--8<-- "tests/chorus/tests/it/client.rs:ask"
```

A request does nothing until you call `collect` or `send`. With `collect`, the client waits for the answers and returns
a `Collected`. With `send`, it asks for no answer, for example for an emergency stop.

### One result for each node

A `Collected<T>` has a `NodeResult` for each node that the request was for, not only for those that answered:

| `NodeResult` | Meaning |
|---|---|
| `Ok(value)` | The node ran the request. |
| `Err(error)` | The request ran and failed, with the same error as in a point-to-point call. |
| `Refused(error)` | The node did not run it, for a reason that only a bus has, such as a clock that is not locked. |
| `Missing` | The node is known, but no answer came before the deadline, or the node is offline. |
| `NotMember` | The node answered to a group that its node info does not list. |
| `Incompatible { wire }` | The node was built for another line of the bus API, or before the item was added. |

The client finds an incompatible node before it sends anything. It compares the wire version that the node told
discovery with the `#[since]` of the item.

`collect` returns as soon as every node has answered. It waits until the deadline only when a node is missing, or
when discovery has not heard any node. When no online node has the role or is in the group, it returns at once. An
answer that comes after the deadline does not change the result, and `wait_late` collects such answers separately.

### The deadline

You do not have to choose a deadline. The client computes one from the bit rate of the bus, the length of the request
and of the replies, the number of nodes, and the time that a handler may take. `budget()` returns it with its parts, so
you can print it. `deadline(..)` on the request replaces it.

### Nodes that stop publishing

A node whose application hangs may still send its heartbeats, so it looks healthy in the roster. The generated client
makes discovery watch the roles that have a `liveliness!` in the bus API. When an online node does not publish such a
role within its period, discovery sends `DiscoveryEvent::PublishMissed` once, with the node, the role, and the time of
its last publication (`since`). When the node publishes the role again, `DiscoveryEvent::PublishResumed` tells for how
long it did not. `BusDiscovery::missed_publications` lists the nodes that are flagged now.

* Discovery watches a node for a role as soon as the node says that it is in one of the role's groups. It watches a node
  outside these groups from the first item that it publishes. A discovery that only listens does not read the groups,
  so it starts with the first item for every node.
* A node that goes offline is no longer flagged. `DiscoveryEvent::Offline` tells about it instead. After a node joins or
  restarts, it has a whole period to publish.
* When the host itself falls behind or misses messages, every node gets a new period, so the host does not blame the
  nodes for its own delay. The same holds while a hub that shares the bus is away.

A program without the generated client gives the roles to `BusDiscovery::watch_liveliness` itself.

### Nodes without Chorus

A node that has no Chorus code can take part when you give the client a connection to it, with
`BusClientConfig::session`. The client then sends such a node a point-to-point request, and puts the answer in the same
`Collected`.

### What the client leaves out

The generated types have methods and properties. They leave out streams, sinks, and mounted APIs, because a bus request
has one answer from each node. The documentation of each generated type names the items that it leaves out. You reach
them through a [connection to one node](../transport/can.md#host-side).

The commands [`ww bus ls`, `watch`, `call`, and `assign`](../reference/cli/bus.md) do the same from a shell, without a
program of your own.

### A node that asks

A node can ask the other nodes too, for example a controller board that runs the control loop of a robot. Its client
comes from the same bus API, with `client = "embedded_bus"`, and has the same methods.
[One board calls another](../advanced/board_calls_board.md#a-node-that-asks-the-others-of-its-bus) shows it.

## Discovery roles

Two roles of `ww_chorus_api` serve discovery (CBUS-2): every node serves `BusNode` (`ww_global` id 56), and the host
or one node serves `Allocator` (id 57). A node serves them itself, without generated dispatch, through
`ww_chorus::discovery::NodeDiscovery`, which the server takes with `with_discovery`.

```rust
--8<-- "crates/protocol/ww_chorus_api/src/roles.rs:roles"
```

A `Heartbeat` message is a node's sign of life, sent to All about once a second. Its bytes are in the table above. A
host sends a `Host` message in the same way, which says whether it is the allocator and the time leader. A second host
sees it and takes neither role ([several hosts on one bus](../transport/can.md#several-hosts-on-one-bus)).
[Discovery on CAN](../transport/can.md#discovery) shows the addresses, node ids by plug-and-play, the roster of a
host, two boards on one node id, the bit-rate change of a whole bus and of one node, and
[what stays open](../transport/can.md#what-stays-open) to every sender.

## Bus load

The bus API and the rates of its messages are enough to compute how busy a CAN bus will be, before any board exists.
[`ww bus budget`](../reference/cli/bus.md#ww-bus-budget) does it for a crate with a bus API, and
`wire_weaver_client::can::budget::compute` for a program:

```sh
ww bus budget tests/chorus_bus_api --sync step=500 --write joint.torque=500 --publish imu.tilt=100 --nodes imu=2
```

The result is the load of each item and of all together, in the worst case and typically, at each bit rate. The bus API
doesn't say how often an item is written, synced, or published, so the command lists the sync points and staged
items that it got no rate for. The publications of a
[schedule](../transport/time_triggered.md) are counted without an option.

## Reading a capture

[`ww bus decode`](../reference/cli/bus.md#ww-bus-decode) shows a capture of the bus with the names of the bus API: each
message with its nodes, role, item and values. The `ww_chorus_decode` crate does the same for a program of your own.

## What comes next

* [Bulk transfer](bulk.md) sends the same bytes, such as a firmware image, to many nodes at once.
* [Traits](traits.md) shows the `ww_impl!` items that roles are.
* [Rules for an API](../evolution/rules_api.md#a-bus-api) lists what a bus API may change.
