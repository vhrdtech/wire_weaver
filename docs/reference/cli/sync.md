---
level: advanced
---

# `ww sync` { #ww-sync }

`ww sync` keeps the clocks of several devices on the host's UTC at once, with `wire_weaver_client::clock_sync`. It
reads the `ww_timebase::Clock::now()` of each device a few times a second. It fits the readings against the monotonic
clock of the host, offset and rate, from the readings with the shortest round trips. Then it steers the device with
`Clock::steer`: ten times a second while the device is acquiring, and once a second once it says locked. [Host
sync](../../std_library/ww_timebase.md#host-sync-std-49) and its [states](../../std_library/ww_timebase.md#states)
explain how this works.

The command works with any device that serves `Clock` with the `host_sync` group anywhere in its API. A device locked to
a sync line only takes note of the host (source `line`). Devices with a shared clock align their animations to UTC, so
they run in phase ([`ww_indication`](../../std_library/ww_indication.md#animations-in-phase-std-50)). With the commands
of the [[standard library]] linked into `ww`, `--mode all-off`, `only-essential` or `normal` also writes the indication
mode of the devices.

## What it shows

The output looks like this; the values are for illustration, not a measurement:

```ww
$ ww sync --mode normal
Steered by ww sync (no ww hub runs): they go on in holdover once it stops
DEVICE                STATE   SOURCE  STEERED BY      RESIDUAL          ERROR    RATE            SLEW     RTT     SAMPLES  NOTE
B135 USB-FDCAN 3445   locked  host    ww pid 81234    -31 µs ±75 µs     95 µs    +4.612 ppm      +0 µs    150 µs  240
rePort bench-2        locked  host    ww pid 81234    +84 µs ±400 µs    480 µs   +12.880 ppm     +3 µs    800 µs  240
Portwright A1B2C3     locked  host    ww pid 81234    -620 µs ±700 µs   1.10 ms  -2003.204 ppm   -41 µs   1.40 ms 240
✓ all 3 within 2.00 ms for 4.1 s
Phase: 704 µs apart across 3 devices (±700 µs)
q or Ctrl+C to stop
```

| Column | What it is |
|---|---|
| `STATE` | The device's own `sync_status`: `acquiring` until it is within its lock tolerance, then `locked`. |
| `RESIDUAL` | The shared time of the device minus the host's UTC at the middle of a `shared_now()` round trip, plus or minus half that round trip: what the sync achieves, and how far the device leads UTC. |
| `ERROR` | The device's own error bound: the error estimate of the host in the last point, plus the slew left and holdover. |
| `RATE` | How much faster shared time runs than the clock of the device. An internal oscillator that runs 1 % fast is about -9900 ppm. |
| `SLEW` | The offset that the device still slews in (5 % of its clock while acquiring, 1 % once locked). |
| `RTT` | The shortest round trip of the fit. |
| `STEERED BY` | Whose steer points the device follows, by its own word (program, process id, and host when another PC). `NOTE` names a second steerer that it only notes. |

A device has converged once it says `locked` and its residual is within `--within-us`. All devices have converged once
every device that serves a clock has. A check whose half round trip is beyond `--within-us` cannot tell either way and
changes nothing; a hiccup of USB causes such a check.

The phase is the spread of the residuals. The devices may start
something on UTC multiples of a period: an animation, a sample, a frame. Those starts are apart by the difference of
their residuals.

On a terminal, this one view is all there is, from the start, redrawn every second. It shows who steers the devices,
the table, how far they have converged, and the spread of the phase. The progress line reads `2 of 3 within 2.00 ms,
waiting for Portwright A1B2C3` until all are within, and then since when.

Into a pipe, the command prints lines instead, without colour. It prints who steers and a line each time a device
converges or falls out. It prints a line when all of them are within, and the table once at the end:

```ww
✓ B135 USB-FDCAN 3445 converged after 1.2 s: locked, residual -31 µs (within 2.00 ms)
✓ all 3 within 2.00 ms after 6.3 s, phase 704 µs apart (±700 µs)
```

## Stopping, and the hub

The command runs until `q`, Ctrl+C or `--duration`, and the last view stays on the screen. Without a [[hub]], nothing
steers the devices after that. They go on in holdover from their last steer point, and `ww sync` says so when it starts
and when it stops.

With a [ww hub](../../advanced/hub_clock_sync.md) running, the hub is the steerer. `ww sync` opens each device through
the hub, which then steers it. `ww sync` shows the steering of the hub from its `sync().stats()` [[stream]] and never
steers by itself, so a PC never has a second steerer. `--poll-ms` and `--steer-ms` are then the pace of the hub. After
Ctrl+C, the hub keeps steering the devices for its sync linger of 30 minutes.

Without a hub, or with `WW_HUB=off`, `ww sync` steers directly. Either way, it starts from the
[rate cache](../../std_library/ww_timebase.md#the-rate-cache). It steers a device that this PC has seen before right
after the first reading.

Every other `ww` command that holds a device directly also steers it while it runs. The [[connection]] of any program
does the same ([steering in every direct connection](../../std_library/ww_timebase.md#steering-in-every-direct-connection)).
`WW_CLOCK_SYNC=off` leaves the clock alone. `ww sync` is for watching this and for keeping devices steered.

The [[device selection]] flags, such as `--product` and `--api`, narrow the devices that the arguments name.

```text title="ww sync --help"
--8<-- "docs/generated/cli/sync.txt"
```
