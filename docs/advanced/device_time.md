---
level: advanced
---

# Device time and clock sync

Every timestamp that a device reports, such as the time of a [[stream]] item, counts from the moment its own clock started. Two devices therefore disagree about "now", and neither agrees with your computer. The standard trait `Clock` of the crate `ww_timebase` lets a host read the clock of a device, and it lets the device follow a common timescale. This chapter explains how a device reports its time, where the common timescale comes from, and how a host steers a device onto it.

The examples come from the tests of the crate `io_timebase`. A [[simulated device]] with a clock that runs 1 % fast serves `Clock` next to a generated [[client]], over a simulated USB link. Run the tests from the `wire_weaver` repository:

```sh
cargo nextest run -p io_timebase
```

## One clock per device

A device has exactly one free-running clock. Every timestamp elsewhere in its API is a `Second` since that clock started, stored in whatever width fits the field. A narrow field wraps: microseconds in 32 bits wrap every 71.6 minutes. `Clock::now` returns the full-width value, so a host can unwrap the narrow timestamps and compare them with its own time.

A device puts the trait into its API like any other trait:

```rust
--8<-- "tests/io_timebase_api/src/lib.rs:api"
```

The trait has three groups of calls:

| Calls                                          | What they are for                                              |
|------------------------------------------------|----------------------------------------------------------------|
| `now`, `info`                                  | reading the clock and what it is made of                       |
| `configure_sync`, `sync_config`, `sync_status`, `set_time_of_day`, `time_map` | a sync line between several devices |
| `steer`, `shared_now`, `set_sources`, `sources` | a host that sets the device onto UTC; optional, group `host_sync` |

The full trait is in the [reference page](../std_library/ww_timebase.md#clock).

## The shared timescale

Shared time is UTC. A device follows one source of it at a time and only measures the others. Every source is an estimate with an error bound, and the ranking decides which one wins:

1. A **sync line** that the device is locked to as a slave, either IRIG-B or PPS. Boards on one line agree to a few microseconds.
2. **Host steering**, where the host sets the device's clock over its API. Over USB, the host agrees with the device to tens of microseconds. The host's own UTC, however, is only as good as its network time (NTP): a few milliseconds.
3. **Holdover**, which continues on the last source with its last offset and rate.
4. **Free**, which means no shared time yet.

Switching from one source to another slews the shared clock, which means it runs a little faster or slower until it catches up. It never jumps, except for an offset beyond one second.

## Reading the state of a device

`sync_status` says how far the shared time of a device can be trusted. Its `state` is one of these:

| State       | Meaning                                                                                  |
|-------------|------------------------------------------------------------------------------------------|
| `Free`      | nothing was followed yet, or holdover lasted too long                                     |
| `Acquiring` | the device follows a source but is not yet within its lock tolerance, for example still slewing |
| `Locked`    | the device is within its lock tolerance of the source, so animations and scheduled actions line up |
| `Holdover`  | the source stopped; the device coasts on the last offset and rate, and its error grows     |
| `Conflict`  | a master on a sync line sees a second master on the same line                              |

The status also names the source, the estimated error against UTC, and the offset that is still to slew in. `Locked` says only that the device agrees with its source. How close the source is to UTC is the `error` field.

## Mapping device time to shared time

The [[stream]] `time_map` sends one map entry, a `TimeMapPoint`, about once a second and at every change of state or source. Each map entry pairs the local time of the device with the shared time. A host uses the map entries to place the timestamps of several devices on one timeline, and to see where a device was not synced. A change of `source` from one map entry to the next marks a seam, where the clock was slewed.

The test device is a sync master. It locks at once and publishes a map entry:

```rust
--8<-- "tests/io_timebase/src/lib.rs:master"
```

On the device side, a [[handler]] sends a map entry whenever its state changes, like any other stream item:

```rust
--8<-- "tests/io_timebase/src/lib.rs:send_point"
```

## Joining several devices with a sync line

A sync line has exactly one master, and you choose it with `configure_sync`. The master drives the line from its own shared clock, which follows its host. Slaves lock to the line. IRIG-B and PPS are one-way, so boards cannot elect a master among themselves. Two masters on one line show as `Conflict` and are not resolved.

Take two computers, each with one board, and the boards joined by an IRIG-B line. Configure one board as `Master { format: IrigB }` and the other as `Slave { format: IrigB }`. The slave ignores its own computer while the line is locked. Both boards then agree to microseconds on the timescale of the master's computer, whatever the two computers think.

## Choosing which sources a device may follow

By default a device uses the ranking above. `set_sources` replaces it with an explicit list, best first:

| List                                                  | Meaning                                                  |
|-------------------------------------------------------|----------------------------------------------------------|
| `None`                                                | any locked line, then the host, then holdover, then free |
| `[Line { format: IrigB }, Host]`                      | the IRIG-B line when locked, else the host               |
| `[Line { format: IrigB }]`                            | never let a computer steer this device                   |
| `[Host, Line { format: Pps }]`                        | the host even while the line is locked                   |

A source that the list leaves out is never followed. A `steer` from a host that is not allowed only gets the answer with the source that the device follows instead. The test sets the list to the line alone and shows that a `SteerPoint` is noted but not followed:

```rust
--8<-- "tests/io_timebase/src/lib.rs:only_line"
```

## Steering from the host

A host reads `now` a few times a second and stamps each [[request]] and answer with its own monotonic clock. It keeps the readings with the shortest round trips, because their midpoint is the closest to the moment the device read its clock. It fits a line through them, which gives an offset and a rate. About once a second it sends the fit to the device as a `SteerPoint`, together with the UTC time of the same moment. The device then computes shared time from it on its own.

You rarely write this yourself. A program that connects directly to a device steers it with no code of its own, when the device serves `Clock` with the group `host_sync`. The [[connection]] runs the steering in a task and never keeps itself open. The test connects and waits until the device is locked onto its host:

```rust
--8<-- "tests/io_timebase/src/lib.rs:steering"
```

To switch the steering off, call `ClientConfig::clock_sync(false)` or set `WW_CLOCK_SYNC=off`. A program that reaches a device through the [ww hub](hub_clock_sync.md) does not steer it directly. The [[hub]] is the one steerer for the devices it holds.

A device follows one steerer at a time. Each `SteerPoint` carries the identity of its sender: a random identifier, the host, the program and the process. While the followed steerer keeps sending, the messages of another one are only noted and appear in `SyncStatus::noted`. The next steerer takes over when the first has been quiet for the holdover time of the device. A host can therefore see whether it is the steerer that is followed.

## Watching it with ww

The command [`ww sync`](../reference/cli/sync.md) keeps several devices steered and shows how well they follow, with the residual offset of each against the host. The residual is the device's shared time minus the host's UTC at the middle of a round trip. `ww sync` also shows who steers each device and whether a second steerer is only noted.

## The rate cache

A fit needs about a second of readings before its rate is worth anything. The rate of a device against a computer changes slowly. The [[client]] therefore keeps the last rate for each device serial in the state directory of the user. A new [[connection]] then starts from the cached rate and sends its first `SteerPoint` one round trip after connecting. After 20 seconds the readings' own rate takes over.

[The reference page](../std_library/ww_timebase.md#the-rate-cache) lists the directory and its options.

## Where to go next

- [The reference page of `ww_timebase`](../std_library/ww_timebase.md) lists every type and error.
- [A logic analyzer capture](../std_library/logic_capture.md) puts the timestamps of device time to use.
