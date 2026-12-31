---
level: advanced
---

# ww_timebase

Part of the [IO trait family](io_family.md). `ww_timebase` is a global WireWeaver trait for a device's clock. It reads
device time and synchronises it with other devices over a
[sync line](../advanced/device_time.md#joining-several-devices-with-a-sync-line) such as IRIG-B or PPS. A device's
host can also steer its clock onto UTC. It is `no_std` by default and depends only on `wire_weaver`,
`ww_si` (for the [Second](ww_si.md) timestamp type) and `ww_date_time` (for `set_time_of_day`).

Add it to a device [[API crate]] with:

```toml
[dependencies]
ww_timebase = "0.1"
```

## Device time (D6)

Every device has exactly one free-running clock. Every timestamp it reports elsewhere in its API, such as captures
or [[stream]] items, is a `ww_si::Second` since that clock started. It has whatever fixed width fits the field, so it
wraps: a `U32` of microseconds wraps every 71.6 minutes. There is no separate `Ticks` type and no unbounded `UVlq64`,
since the width is picked per field. `Clock::now()` always returns the full-width value, so a host can unwrap a
truncated timestamp and correlate device time with its own.

## `Clock`

```rust
--8<-- "crates/protocol/ww_timebase/src/lib.rs:trait"
```

The calls:

* `now()` - device time now, full width.
* `info()` - static description of this clock: its resolution, what it calls itself, and which `SyncFormat`s it
  supports.
* `time_map` - local time mapped to the shared sync time. The device sends it about once a second while synced and
  on every `SyncState` change. A host lines up this device's timeline with others by it and sees the unsynced spans.
* `configure_sync` / `sync_config` - switches sync off, or makes this device the master or a slave on the sync line,
  in a given `SyncFormat`. `sync_config()` reads back the last accepted configuration.
* `sync_status()` - current sync state, with the offset and local time of the last lock, when known.
* `set_time_of_day` - sets the time of day that a sync master sends on the sync line. It has no effect on a slave
  or while sync is off.
* `steer(point)` - sends a host's fit of this device's clock. The device follows it when it has no better source and
  its source list allows the host. It returns the source the device follows, `None` for nothing. See
  [host sync](#host-sync-std-49); optional (group `host_sync`, left out with `omit = ["clock.host_sync"]`).
* `shared_now()` - the device's shared time now in UTC µs, `None` while it runs free; optional (group `host_sync`).
* `set_sources(list)` / `sources()` - an explicit ordered list of the sources the device may follow, `None` for the
  fixed ranking, see [choosing the sources](#choosing-the-sources); optional (group `host_sync`).

## Types

* `ClockInfo<'i>` - `resolution: Second`, `source: MaxLen<&'i str, 32>` (e.g. `"RP2350 TIMER0"`), `sync_formats:
  MaxLen<RefVec<'i, SyncFormat>, 8>` (empty without a sync line).
* `SyncConfig` - `Off`, `Master { format: SyncFormat }`, `Slave { format: SyncFormat }`; `unib32` [[discriminant]],
  [[evolvable]].
* `SyncFormat` - `IrigB`, `Pps`; `unib32` discriminant, evolvable.
* `SyncSource` - `Host`, `Line { format }`, `Bus`: what the shared clock follows; `unib32` discriminant, evolvable.
* `SyncStatus<'i>` - the sync state and what the clock follows:
    * `state: SyncState`, `offset: Option<Second>` (local minus shared time at the last lock) and
      `last_lock: Option<Second>`;
    * `source: Option<SyncSource>` and `error: Option<Second>`, the estimated bound against UTC;
    * `slew: Option<Micros<i32>>`, the offset still to slew in;
    * `steerer: Option<Steerer>`, the host whose points it follows, and `noted: Option<Steerer>`, another one it only
      notes (see [one steerer at a time](#one-steerer-at-a-time)).

    All fields but the first three are `#[default = None]` and read as `None` from older devices.
* `SyncState` - `Free`, `Acquiring`, `Locked`, `Holdover`, `Conflict` (two masters on the line), see
  [States](#states); `unib32` discriminant, evolvable.
* `TimeMapPoint` - one `time_map` item: `local: Second`, `shared: Second` (UTC, in the [[prefix]] and storage of
  `local`), `state: SyncState`, `source: Option<SyncSource>` (`#[default = None]`).
* `SteerPoint<'i>` - `local: Second`, `shared: UnixMicros<u64>` (UTC), `rate: Ppb<i32>`, `error: Micros<u32>`: device time `local`
  is shared time `shared`, and shared time runs `rate` parts per billion faster than local time from there
  on; `steerer: Option<Steerer>` (`#[default = None]`) says who sends it.
* `Steerer<'i>` - `id: u64` (random per steering program, what the device tells steerers apart by), `host: &str`,
  `program: &str` (`ww hub`, `ww`, an app), `pid: u32`.
* No error enum of its own: the [common errors](../api/errors.md#common-errors) are all a clock call fails with.

All enums and structs are behind `#[derive_shrink_wrap]` with `owned(feature = "std")`, so [[owned]] (`*Owned`)
variants are available by enabling the crate's `std` feature.

## Host sync (STD-49)

### One timescale, ranked sources

Shared time is UTC, whatever it comes from, and every source of it is an estimate with an error bound. A device
follows its best source and only measures the others:

1. a sync line it is locked to as a slave (IRIG-B, PPS): µs between the boards on the line;
2. the time leader of its CAN bus, whose frames both controllers stamp
   ([the time of the bus](../transport/can.md#the-time-of-the-bus)): µs between the nodes of the bus. Against UTC it is
   as good as the master's own source;
3. its host, steering it over the API (`steer`): tens of µs to the host over USB. Against UTC it is only as good as
   the host's NTP, which is ms;
4. **holdover** on the last source, with its last offset and rate;
5. **free**: no shared time yet.

A line has exactly one master, set explicitly with `configure_sync`. The master's own shared clock follows its host,
or later a GPS receiver, and the master drives the line from it. Slaves follow the line and fall back to their host
when the line is lost. A master that sees another master's signal on its line reports `SyncState::Conflict`.

Switching from one source to another slews the shared clock instead of stepping it. The switch shows in `time_map` as
a change of `TimeMapPoint::source`, so a host sees the seam. Boards on one line therefore agree to µs, whatever PCs
they hang on. Boards only on different PCs agree to those PCs' NTP, which is good to ms and plenty for LEDs (see
[`ww_indication`](ww_indication.md#animations-in-phase-std-50)).

`configure_sync` stays the line's role (`Off`, `Master`, `Slave` in `IrigB` or `Pps`); host steering needs no
configuration. `sync_status()` says which source the device follows (`source`) and its estimated error (`error`).

### States

`sync_status().state` and `TimeMapPoint::state` say how far a device's shared time can be trusted:

| State       | Source followed | Means                                                                                        |
|-------------|-----------------|----------------------------------------------------------------------------------------------|
| `Free`      | none            | never steered (or in holdover too long): shared time, if any, is nobody's                    |
| `Acquiring` | yes             | following the source, but not within the lock tolerance yet: still slewing, or the source's error is too large |
| `Locked`    | yes             | within the lock tolerance of the source: LEDs are in phase, scheduled actions line up          |
| `Holdover`  | the last one    | the points stopped: coasting on the last offset and rate, the error grows with time            |
| `Conflict`  | -               | the master of a line sees another master on it                                               |

The lock tolerance is the device's own. To enter `Locked`, `slew` (what is left to slew in) plus the source's own
error must be within it. A new point that finds the clock more than twice that far off, or steps it, goes back to
`Acquiring`.

Bedrock boards (`bedrock_sync`) use 2 ms, plenty for LEDs, since a full-speed USB board's own error bound is about
1 ms. They slew 5 % while acquiring, so 250 ms are gone in 5 s, and 1 % once locked. Shared time never jumps or goes
back, except for a step beyond 1 s.

A host steers more often while a device is acquiring: `clock_sync` sends 10 Hz, then 1 Hz once locked. `Locked` only
says the device agrees with its source. How close the source is to UTC is `error`. What the host measures is the
residual of `shared_now()` against its own clock, and `ww sync` shows both.

### Choosing the sources

The ranking above is the default. `set_sources` replaces it with an explicit list, best first, of the sources the
device may follow:

| List                                         | Meaning                                                         |
|----------------------------------------------|-----------------------------------------------------------------|
| `None` (default, also after a reset)         | any locked line, then the host, then holdover, then free        |
| `[Line { format: IrigB }, Host]`             | the IRIG-B line when locked, else the host                      |
| `[Line { format: Pps }, Line { format: IrigB }, Host]` | PPS first, IRIG-B next, the host last                 |
| `[Line { format: IrigB }]`                   | never let a PC steer me: only the line, else holdover and free  |
| `[Host, Line { format: Pps }]`               | the host even while the line is locked, the line as a fallback  |

The device never follows a source the list leaves out. A `steer` from a host that isn't allowed answers with the
source the device follows, or `None`. The device only notes the point, as a line-locked device does. Holdover and
free always come after the list.

A new list that leaves out the source being followed puts the clock into holdover on that source. It stays there
until an allowed source steers it, slewed as any switch. `sources()` reads the list back, and `sync_status()` reports
the effective source and its error as before.

### Two PCs, two boards, one line

Take two PCs, each with one board, with the boards joined by an IRIG-B line. Every clock is equally bad: both PCs'
NTP and both boards' oscillators. Exactly one board is configured `Master { format: IrigB }`. Its shared clock follows
its own PC (`steer`), and it drives the line from it.

The other board is `Slave { format: IrigB }` and ignores its PC's steering while the line is locked. The fixed ranking
does this, and `set_sources([Line { format: IrigB }])` makes it explicit, also when the line drops. Both boards then
agree to µs, on the master PC's timescale, whatever the two PCs think. The second PC keeps reading its board's `now()`
and `time_map`, which gives it its own offset from the master PC and so from the boards. A host never steers a device
that follows something better; it only correlates.

You choose the master explicitly, with `configure_sync`. IRIG-B and PPS are one-way: a slave can't tell its master
anything, so boards can't hold an election over the line. A device detects and reports two masters on one line
(`SyncState::Conflict`) but doesn't resolve them. An automatic choice like PTP's best master clock algorithm
needs a two-way link between the boards: CAN, Ethernet or USB through one host. The boards
of a [CAN bus](../transport/can.md#who-the-leader-is) do this; Ethernet and USB don't have it yet (STD-51).

### Steering from the host

The host steers a device in a loop:

1. It reads the device's `now()` a few times a second and timestamps every [[request]] and answer with its own
   monotonic clock.
2. It keeps the readings with the shortest round trips, whose midpoint is closest to when the device read its clock.
3. It fits a line through them over a sliding window: an offset and a rate.
4. About once a second it sends the fit as a `SteerPoint`: the device's `local` time, its UTC `shared` in µs,
   `rate`, and the host's own error estimate `error`.

The host adds the wall clock's offset from the monotonic clock as it sends. A step of the wall clock therefore moves
the points without disturbing the fit.

On its own, the device runs `utc(t) = shared + (t - local) * (1 + rate * 1e-9)`. It answers with the source
it follows: `Host` when it took the point. It answers with a `Line` when it is locked to something better and only
noted the point. The host then correlates the device through `time_map` instead of steering it.

### Where the steering runs

The fit from the readings with the shortest round trips comes from Klipper's clock sync. Around it, `ww_timebase`
adds one UTC timescale shared by every host, sources ranked against sync lines, holdover, and steering shared through
the [[hub]].

* `SteerPoint::local` is in the [[prefix]] and storage of the device's `now()`. A device without 64-bit numbers,
  such as a Cortex-M0+ answering `U32` µs, gets 32 bits that wrap as its `now()` does. The host unwraps its readings
  ([`ww_si::Unwrapper`](ww_si.md)). `shared` is a `UnixMicros<u64>`, since UTC needs all 64 bits. A `Second` in a `U64`
  would make such a device enable 64-bit numbers for one field.
* The host side is `wire_weaver_client::clock_sync`, behind its `clock_sync` feature, which is on by default. The
  `ww_clock_sync` crate re-exports it for any process holding a device [[connection]]: the `ww` CLI, or a device's own
  CLI or GUI.
* Every direct connection steers its device by itself ([below](#steering-in-every-direct-connection)).
  `ClockSync::start(&cmd, Options::default())` does the same with a program's own options: it polls, fits and steers
  in a tokio task. Its `Status` has the fit, the followed source, and the residual offset it measures with
  `shared_now()`. It also says whether the device follows it (`followed`).
* Every process steers its devices onto the same UTC. On a PC with a [ww hub](../advanced/hub_clock_sync.md), the hub
  is the one steerer for the devices it holds.
* `Estimator`, `DeviceTime` and `HostClock` are the parts. The first two take time as numbers, so tests drive them
  with a simulated device clock. It models an HSI 1 % fast, a crystal drifting with temperature, and USB full-speed
  jitter of up to 2 ms a round trip.
* `ww sync` ([CLI](../reference/cli/sync.md)) keeps several devices steered and shows how well they follow; with
  a hub it shows the hub's steering instead.
* On the device, embedded_bedrock's `bedrock_sync` crate keeps the shared clock (with an optional backend that
  steers the oscillator itself where a chip has a fractional PLL).

### Steering in every direct connection

A program that connects to a device directly, not through the [ww hub](../advanced/hub_clock_sync.md), steers the
device's clock onto the PC's UTC by itself (CLT-46). The [[connection]] checks whether the device serves
`Clock` with `host_sync` in its [[introspection]] data. A connection without that data (`traits_only`) tries `now()`
once instead. When the device serves it, the connection runs a sync in a task of its own. It uses the
[rate cache](#the-rate-cache) of the device's serial and the connection's `ClientMeta` as its
[steerer](#one-steerer-at-a-time).

```rust
--8<-- "tests/io_timebase/src/lib.rs:steering"
```

* `ClientConfig::clock_sync(false)` switches the steering off, and `WW_CLOCK_SYNC=off` does for every connection
  that doesn't say. `ClientConfig::clock_sync_options` sets the pace. `ww sync` steers with a `ClockSync` of its own
  and switches it off; the [[hub]] does for the connections it opens, since it steers them itself.
* A connection through the hub doesn't steer (`Phase::ThroughHub`): the hub does. A reconnect that reaches the device
  directly again starts steering again, and the other way round.
* The steering never keeps the connection open. The task holds the connection weakly, for one round of calls at a time. The
  connection closes with the program's last `Commander`, and the steering stops with it. The device then goes on in
  holdover.
* The steering pauses while the program changes the device. `ww dfu` pauses its connection's steering when it holds
  the device directly, as the hub pauses under a device-wide [[claim]].

### One steerer at a time

Steer points say who sends them: `SteerPoint::steerer` holds a random id per steering program, its host, program
name and pid. Two hosts may reach one device, such as one PC over USB and another over UDP. So may a
[[hub]] and a program on another link. With the steerer, it doesn't flip between their fits.

The device follows one steerer. While that one's points keep coming, another one's points are only noted: answered
with the source the device follows (`Host`) and reported in `SyncStatus::noted`. On bedrock boards, points keep
coming when they arrive within 3 s, their holdover time. Once the followed steerer has been quiet that long, the next
steerer's point takes over, slewed like any switch of source. Points without a steerer, from older hosts, count as
one steerer of their own.

`SyncStatus::steerer` names the one followed, so a host sees whether it is followed (`clock_sync::Status::followed`)
and who is instead. `ww sync` shows it in its `STEERED BY` column.

### The rate cache

A fit needs about a second of readings before its rate is worth anything. A young fit's rate is off by the jitter
over its span: 100 µs over 1 s is 100 ppm. A device's rate against a PC's clock changes slowly, with temperature and
ageing. `clock_sync::RateCache` therefore keeps the last rate each PC measured per device serial.

The cache lives in the user's state directory: `$XDG_STATE_HOME/ww/clock_rates/<serial>.toml`,
`~/Library/Application Support/ww` on macOS, `%LOCALAPPDATA%\ww\state` on Windows, or `WW_STATE_DIR` to move it.
Each write goes to a temporary file that is then renamed. The [[hub]] and every program that steers directly share
the cache.

With `Options::rate_cache` set, the fit takes the cached rate and fits only the offset from the first reading on
(`Estimator::set_prior`). The first steer point then goes out a round trip after connecting. After 20 s
(`EstimatorConfig::prior_span`) the readings' own rate takes over, and the cache saves it again every minute. Between
[[connections]] the device keeps its last rate in holdover. A new connection or a restarted hub therefore finds it close,
and quickly pulls it back within its lock tolerance.

The simulation shows what to expect on a full-speed link with up to 2 ms of jitter per round trip. After 10 s the
offset is good to a few hundred µs and the rate to tens of ppm. After half a minute the rate is good to a few ppm.
Real USB bulk transfers run anywhere in a frame that has spare bandwidth, not only at frame starts, so real links do
better. `ww sync` shows the measured residual.

## Composing into a device API

A device exposes its clock once at the root (or nested, if grouped with other traits):

```rust
--8<-- "tests/io_timebase_api/src/lib.rs:api"
```

## Server and client usage (`tests/io_timebase`)

No example crate covers `ww_timebase`, since no device in this repository has a sync line. `tests/io_timebase` is
the reference mock [[server]] and [[client]], driven through `tests_common::start_device` like a real device over USB.
Here a sync master locks immediately, then publishes a `time_map` point:

```rust
--8<-- "tests/io_timebase/src/lib.rs:master"
```

On the server side, a [[handler]] sends a `time_map` update whenever it decides the sync state changed, as it sends
any other [[stream]] item:

```rust
--8<-- "tests/io_timebase/src/lib.rs:send_point"
```

See `tests/io_timebase/src/lib.rs` for the full mock (a real `Instant`-backed clock, an `IrigB`-only sync line
to exercise `ClockError::Unsupported`, and a slave that locks right away instead of staying `Acquiring`).
