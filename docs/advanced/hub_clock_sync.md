---
level: advanced
---

# Clock sync in the hub

A device that serves [`ww_timebase::Clock`](../std_library/ww_timebase.md) with its `host_sync` group can be steered
onto the PC's UTC by a host. When the [[hub]] holds such a device, the hub steers it on its own [[connection]] to the
device. The [[local socket]] hop of the programs is then not in its round trips. The hub is the one steerer for the
devices of its user: programs see its steering through the hub's API instead of steering themselves.

This chapter covers
what the hub does, how to watch and switch it, and what it measured. It builds on
[Device tunnels](hub_tunnels.md).

## What the hub does

The [[hub]] finds the clock anywhere in a device's API, from the [[introspection]] data it fetches once when it opens
the device. It then runs a `wire_weaver_client::clock_sync::ClockSync` on the device.

- **Steering outlives commands.** A steered device stays open for the *sync linger* after its last program left:
  30 minutes, which `WW_HUB_SYNC_LINGER` (seconds, or `forever`) or `HubConfig::sync_linger` changes. A board used by
  short commands now and then so stays on UTC instead of coasting between them. When the sync linger runs out, the
  hub closes the device, which goes on in holdover.
- **Fast start.** The hub uses the [rate cache](../std_library/ww_timebase.md#the-rate-cache) in the user's state
  directory, shared with programs that steer directly. A device the PC has seen before gets its first [[steer point]] a
  round trip after the hub opens it.
- **Who steers.** The hub's steer points name it: `ww hub`, its pid and a random id. A device that another host
  reaches too follows [one steerer at a time](../std_library/ww_timebase.md#one-steerer-at-a-time) and says which.
- **Pace.** Ten readings and steer points a second until the device says `Locked`, then five readings and one steer
  point a second. `HubConfig::sync_options` changes it.

A program that holds a device directly steers it the same way on its own [[connection]], as
[steering in every direct connection](../std_library/ww_timebase.md#steering-in-every-direct-connection) describes. A
connection through the hub leaves it to the hub, and `ww sync` with a hub running only shows the hub's steering.

## Watching it

The [[hub]]'s API has the group `sync`. `sync().devices()` returns a `SyncEntry` per steered device, here in the hub's
test [`tests/hub/src/clock_sync.rs`]:

```rust
--8<-- "tests/hub/src/clock_sync.rs:devices"
```

A `SyncEntry` says:

- the `phase`: `Starting`, `Steering`, `Off`, `Paused`, `Unsupported` or `Failed` with why;
- the device's `SyncState` and source, the steerer it follows, and whether it follows the hub;
- the rate in ppb, and whether it still is the cached one;
- the shortest round trip of the fit, and the residual against the PC's UTC, good to half a round trip;
- the device's error bound, the slew left, the samples and [[steer points|steer point]], the restarts and the last
  error.

`sync().stats()` is a [[stream]] of the same entries as they change, about four a second at most.

## Switching it

`WW_HUB_SYNC=off`, or `HubConfig::sync`, starts the [[hub]] with steering off for every device. At run time,
`sync().set_enabled(key, on)` switches it for one device, or for all with `None`:

```rust
--8<-- "tests/hub/src/clock_sync.rs:set_enabled"
```

A device whose steering goes off coasts in holdover and lingers like any other device. `sync().linger` changes the
sync linger at run time. `Some(0)` keeps a device open only while programs are connected, and `None` keeps steered
devices open for ever:

```rust
--8<-- "tests/hub/src/clock_sync.rs:linger"
```

## While a program has the whole device

While one program has the whole device to itself, by a [[claim]] on its root or a lend (see
[Claims](hub_claims.md#the-whole-device)), the [[hub]]'s steering is `Paused`. The device is still read, so the fit
stays current, but no [[steer point]] is sent and the device coasts in holdover. `ww dfu` takes such a claim, so a
firmware update isn't disturbed. Steering goes on as soon as the claim goes. A lent device is closed, so its steering
stops, and starts again when the hub opens it after the lend.

## What it measured

Two USB full-speed boards, with `ww sync` as the view:

| | Portwright | B135 |
|---|---|---|
| `Locked` after the hub opened it, no cached rate | 2.6 s | 1.4 s |
| the same with a cached rate, also after a hub restart or 60 s closed in holdover | 0.4 s to 1.4 s | 0.4 s |
| residual against the PC's UTC, locked | within ±1.2 ms | −5 µs to −16 µs (±55 µs) |
| shortest round trip | 1.4 ms to 1.6 ms | 120 µs to 160 µs |

A loop of short `ww` calls goes through the [[hub]] from its third call, by the
[open counter](hub_reaching.md#repeated-opens). The board then stays open and steered without programs until the sync
linger runs out. A single command, with no hub holding the device, opens it directly and isn't steered.

## Where to go next

- [Captures and who holds a device](hub_captures.md): how the [[hub]] keeps a device's traffic in a file, and the
  lock files that say who holds what.
