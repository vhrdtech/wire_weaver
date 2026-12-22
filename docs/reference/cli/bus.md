---
level: advanced
---

# `ww bus` { #ww-bus }

`ww bus` works on a bus of nodes that serve a bus API, as [Chorus](../../api/chorus.md) describes it.

```text title="ww bus --help"
--8<-- "docs/generated/cli/bus.txt"
```

## `ww bus budget` { #ww-bus-budget }

`ww bus budget <path>` computes how busy a CAN bus will be, from the source of the crate that defines its bus API. It
needs no device, so you can choose the bit rate before any board exists.

The bus API says which nodes there are and how long the messages are. It does not say how often they are sent, so you
give the rates in hertz:

```sh
ww bus budget tests/chorus_bus_api --sync step=500 --write joint.torque=500 --publish joint.angle=50 --nodes imu=2
```

You name an item by a role or a group, and by its path in the trait of the role:

| Option | What it counts |
|---|---|
| `--sync step=500` | A sync of the sync point `step`, 500 times a second |
| `--write leg.torque=500` | A message to each leg, with a value for each joint of the leg |
| `--write joint.torque=500` | The same for every group of the role `joint` |
| `--publish joint.angle=50` | A message from each node that serves `joint`, 50 times a second |
| `--heartbeat 1` | A heartbeat from each node, once a second by default |
| `--time-sync 4` | The time master's messages, 4 a second by default, 0 without a master |

A role has as many nodes as its groups have members. For a role without groups, `--nodes imu=2` says how many there are.
A board that serves two roles counts as two nodes, so give `--nodes-total` when there are such boards. The command lists
every number that it did not get as "Not counted", because it never guesses one.

The table shows the load of each item and of all together, for each bit rate. The first number is the worst case: the
frames have the most stuff bits that their length allows. The second number is typical, with random data. Both take the
longest value of the item's type. A type that can grow without a limit, such as a `String`, needs `--size` with the most
bytes a value takes.

A bit rate fits when the worst case of all items is at most `--limit`, 70 % by default. The rest of the time is for what
the command does not count: requests and their replies, link sessions, and frames that are sent again after an
error. The command exits with 1 when no bit rate fits, so a script can check the bit rate that you chose:

```sh
ww bus budget tests/chorus_bus_api --sync step=500 --write joint.torque=500 --bit-rate 1M/5M --limit 50
```

```text title="ww bus budget --help"
--8<-- "docs/generated/cli/bus_budget.txt"
```
