---
level: advanced
---

# `ww bus` { #ww-bus }

`ww bus` works on a bus of nodes that serve a bus API, as [Chorus](../../api/chorus.md) describes it.

```text title="ww bus --help"
--8<-- "docs/generated/cli/bus.txt"
```

`ww bus schedule` draws a schedule from a bus API, and compares the nodes of a bus when you give it one.

Four commands work on a bus with real nodes, so they need a CAN bus: `--can can0`, or another name that
[`ww list --can`](devices.md#ww-list) prints. When the user's [[hub]] runs, they
[share the bus](../../transport/can.md#several-programs-on-one-bus) with other programs, else they open the interface
themselves. The others need no bus:
`ww bus budget` reads a bus API, and `ww bus decode` reads a capture.

## `ww bus ls` { #ww-bus-ls }

`ww bus ls` prints the [[roster]] of a bus: one line for each node that is there. It listens for the heartbeats first,
then asks all nodes for their node info in one request.

```sh
ww bus ls --can can0 --api tests/chorus_bus_api
```

The table shows the state and the uptime from the heartbeat, and the product, the unique id, the firmware, and the wire
version of the bus API from the node info. A node knows its groups only by number. With `--api`, the command reads the
bus API from its crate and prints the names: `leg[1] #2` is the member with rank 2 of the second leg.

A board can be silent because another board uses its fixed node id. The command warns of such a board when it hears it,
which takes up to 2.1 s, so give `--listen-ms 2500` when a board seems to be missing. With `--listen-only` the command
sends nothing, and the columns of the node info stay empty.

When the bus closes while the command listens, for example because the adapter was unplugged, it prints the nodes it
heard until then. Then it fails with the reason and exit code 1.

```text title="ww bus ls --help"
--8<-- "docs/generated/cli/bus_ls.txt"
```

## `ww bus watch` { #ww-bus-watch }

`ww bus watch` prints a line for each thing that happens on the bus, until you stop it: a node joins, starts again, goes
offline, or changes its mode or its health. It also tells when two boards use one node id.

Another PC on the bus gets a line too, when it comes, changes what it does, and leaves:

```text
another host is on this bus as node 63: it hands out the node ids
node id 63 is taken by another host or a board: this PC is node 62 now
```

The second line means that this PC goes on with another node id.
[Several hosts on one bus](../../transport/can.md#several-hosts-on-one-bus) explains who gives way.

With `--api`, it also watches the roles that have a `liveliness!` in the bus API. A node that does not publish such a
role within its period gets a line with the time since when, and another line when it publishes again. See
[nodes that stop publishing](../../api/chorus.md#nodes-that-stop-publishing).

Use it to find a board that restarts at random. Such a board looks healthy in `ww bus ls`, but `ww bus watch` prints
"started again" each time.

```text title="ww bus watch --help"
--8<-- "docs/generated/cli/bus_watch.txt"
```

## `ww bus call` { #ww-bus-call }

`ww bus call <target> <what>` sends one request to many nodes and prints what each of them answered. The target is
`all`, a group such as `leg[1]`, or a node id. The request starts with the role in the bus API, and `--api` names the
crate that defines that bus API, by default the current folder:

```sh
ww bus call --can can0 all joint.angle
ww bus call --can can0 'leg[1]' 'joint.freeze()'
```

The first command reads the angle of every joint on the bus. The second one calls a method on the three joints of one
leg. The quotes keep the shell from reading the brackets itself.

Each node gets a line, also a node that did not answer:

| Result | What it means |
|---|---|
| A value, or `()` | The node ran the request. |
| `no answer` | The node is known, but its answer did not arrive in time. |
| `incompatible: ..` | The firmware was built for a bus API without this item, or for another line of it. |
| `no longer a member of the group` | The node answered to a group that its node info does not list. |
| Another text | The node refused the request, or ran it and it failed. |

The command computes how long to wait from the bit rate of the bus and the number of nodes. It prints that time when a
node did not answer, and `--deadline-ms` replaces it. The exit code is 0 only when every node ran the request, so a
script can rely on it.

A write of a [staged](../../advanced/staged.md) item does not take effect at once. Each node keeps the value until the
next sync of its sync point, and the command names that sync point. The command itself cannot send a sync, a value for
each member of a group, or a request at a shared time. The [generated
client](../../api/chorus.md#asking-many-nodes-from-a-host) does all three.

```text title="ww bus call --help"
--8<-- "docs/generated/cli/bus_call.txt"
```

## `ww bus assign` { #ww-bus-assign }

`ww bus assign <unique id> <node>` gives a board a node id. The board keeps the id after a restart, and the allocator
does not move it.

```sh
ww bus assign --can can0 1e0038 5
```

You name the board by its unique id, because its node id is what changes. The first digits are enough when only one
board on the bus has them. The command refuses a node id that another board uses, and it waits until it hears the board
under its new id. A board that refuses keeps its node id, and the command tells why. For a
[locked](../../advanced/lock.md) board it prints `locked: press the button of the device`.

This command also resolves a conflict between
[two boards on one node id](../../transport/can.md#two-boards-on-one-node-id): give the silent board a free id.

```text title="ww bus assign --help"
--8<-- "docs/generated/cli/bus_assign.txt"
```

## `ww bus budget` { #ww-bus-budget }

`ww bus budget <path>` computes how busy a CAN bus will be, from the source of the crate that defines its bus API. It
needs no device, so you can choose the bit rate before any board exists.

The bus API says which nodes there are and how long the messages are. It does not say how often they are sent, so you
give the rates in hertz:

```sh
ww bus budget tests/chorus_bus_api --sync step=500 --write joint.torque=500 --publish imu.tilt=100 --nodes imu=2
```

The publications of a [schedule](../../transport/time_triggered.md) are counted without an option, once a period from
each node of their groups. A `--publish` for such a property adds nothing for the nodes that have a slot.

You name an item by a role or a group, and by its path in the trait of the role:

| Option | What it counts |
|---|---|
| `--sync step=500` | A sync of the sync point `step`, 500 times a second |
| `--write leg.torque=500` | A message to each leg, with a value for each joint of the leg |
| `--write joint.torque=500` | The same for every group of the role `joint` |
| `--timed step` | The sync or write of that name runs [at a shared time](../../api/chorus.md#requests-at-a-shared-time), so its messages are longer |
| `--publish imu.tilt=100` | A message from each node that serves `imu`, 100 times a second |
| `--heartbeat 1` | A heartbeat from each node, once a second by default |
| `--time-sync 4` | The time leader's messages, 4 a second by default, 0 without a leader |

A role has as many nodes as its groups have members. For a role without groups, `--nodes imu=2` says how many there are.
A board that serves two roles counts as two nodes, so give `--nodes-total` when there are such boards.

A sync point or a staged property without a rate, and a role without a number of nodes, are listed as "Not counted",
because the command never guesses a number. The bus API does not say which properties are published, so a property that
you give no `--publish` for is not in that list. A request that is sent several times against a lost frame, with
`repeat(2)`, has a message for each time: give it twice its rate.

The table shows the load of each item and of all together, for each bit rate. The first number is the worst case: the
frames have the most stuff bits that their length allows. The second number is typical, with random data. Both take the
longest value of the item's type. A type that can grow without a limit, such as a `String`, needs `--size` with the most
bytes a value takes. A type whose values all have the same size takes no `--size`.

A bit rate fits when the worst case of all items is at most `--limit`, 70 % by default. The rest of the time is for what
the command does not count: requests and their replies, link sessions, and frames that are sent again after an
error. While something is listed as "Not counted", the result holds for the counted messages alone, and the command says
so. The command exits with 1 when no bit rate fits, so a script can check the bit rate that you chose:

```sh
ww bus budget tests/chorus_bus_api --sync step=500 --write joint.torque=500 --bit-rate 1M/5M --limit 50
```

```text title="ww bus budget --help"
--8<-- "docs/generated/cli/bus_budget.txt"
```

## `ww bus schedule` { #ww-bus-schedule }

`ww bus schedule` shows the cycle of a bus's [schedule](../../transport/time_triggered.md): the hold, each slot with the
node and the property that use it, the reserve, the free time, and the two jitter bounds. It reads the bus API from its
crate, or from a saved snapshot (`--api FILE.ron`, see [`ww api save`](api.md#ww-api-save)).

```sh
ww bus schedule --api tests/chorus_bus_api
```

With `--can`, it also asks every node on the bus for its
[`SlotSchedule`](../../transport/time_triggered.md#how-to-read-the-counts), over a session of its own.

```sh
ww bus schedule --can can0 --api tests/chorus_bus_api
```

The command compares the hash of each node's table with the one of `--api`. It names each node that has another table,
and each node whose API does not mount the trait. Then it prints the counts of each slot. The exit code is 1 unless every
node has the same table. With `--json`, it prints one JSON value with a version field `v`.

```text title="ww bus schedule --help"
--8<-- "docs/generated/cli/bus_schedule.txt"
```

## `ww bus decode` { #ww-bus-decode }

`ww bus decode` shows what the nodes of a CAN bus say to each other with [Chorus](../../api/chorus.md). It reads a
capture of the bus and prints one line for each message: when it was sent, by whom, to whom, and what it says. It needs
no device, so it also reads a capture from another computer.

Record the bus with `candump -L` of the Linux `can-utils`, and give the bus API:

```sh
candump -L can0 > bus.log
ww bus decode bus.log --api tests/chorus_bus_api
candump -L can0 | ww bus decode - --api tests/chorus_bus_api     # live
```

This is a host that gives the three joints of a leg a torque each, applies them, and asks for their angles:

```text
--8<-- "docs/generated/chorus/decoded.txt"
```

### Where the names come from

The bus API names the roles, their items, the groups and the sync points, and it has the types of the values. It comes
from the crate that defines the `#[chorus_bus]` trait (`--api DIR`, with `--name TRAIT` when the crate has more than
one), or from a saved bundle (`--bundle FILE`, see [`ww api save`](api.md#ww-api-save)). `ww` knows the
[discovery roles](../../api/chorus.md#discovery-roles) itself.

Without the bus API, a group shows as its number, an item as `#1`, and a value as bytes.

A reply holds only the number of its request. `ww` remembers the last 1024 requests, so that a reply shows the item it is
about. A reply whose request is not in the capture shows as bytes.

Nodes answer a request for a later time twice: when they queued it, and when it ran. If the sender gave both the same
number, the two answers cannot be told apart, and `ww` reads both as the result.

### What else is on the bus

Nothing in the capture stops the command. These show in their place:

| Line | What happened |
|---|---|
| `frames lost before this one` | The sender's frame counter jumped. The capture or the bus lost frames, or the sender started again. |
| `broken message` | A message of several frames that cannot be put together, with the reason. |
| `repeated frame dropped` | A frame came twice, as [CAN allows](../../transport/can.md). It can also be a new frame, see below. |
| `client-server message`, `link message` | Traffic of a [[link session]] with one node. Its content is not decoded. |
| `foreign frame` | A frame of another protocol, with its identifier and bytes. |
| `error frame` | An error that the CAN interface reports. |
| `line 12: ...` | A line of the file that is no frame. |

A repeated frame is known by its content and by the sender's frame counter, which counts to 63 and starts again at 0. So
a frame equal to the one before also shows as `repeated frame dropped` when the sender started again at the same count,
or when exactly 63 frames between them were lost.

The messages whose end has not come take 64 MiB of memory together at most. Above that, `ww` gives up the oldest one and
shows it as a `broken message` with the reason `given up, too much was unfinished at once`.

```text title="ww bus decode --help"
--8<-- "docs/generated/cli/bus_decode.txt"
```
