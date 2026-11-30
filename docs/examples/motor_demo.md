---
level: advanced
---

# The motor controller

A field oriented controller like the VESC firmware's drives a simulated motor, and a host
[observes](../advanced/observe_levels.md) its 52 variables. The host asks for each variable at the rate it wants, within a
budget of bytes per second for each [[trait level]]. The demo shows what [[observing]] many fast variables costs on the link,
and what the same values cost as one `StreamData` [[event]] each.

The demo is two crates in the repository's `examples/`:

- [`motor_demo_api`](https://github.com/vhrdtech/wire_weaver/tree/master/examples/motor_demo_api): the API, 52
  `+observe` [[properties]] in three trait levels, one per rate tier.
- [`motor_demo`](https://github.com/vhrdtech/wire_weaver/tree/master/examples/motor_demo): the controller, a small
  motor model, the device (in this process or on a UDP socket), the host side that counts, and the `motor_demo`
  command.

The motor model has these parts:

- a permanent magnet motor in the rotor frame, with an average inverter;
- one rotating mass with a load;
- current and voltage readings with offsets and noise;
- an encoder, and faults a host can inject. A fuller
simulator of motors, with the same demo on it, is [motor_sim](https://github.com/vhrdtech/motor_sim).

## Run it

```sh
cargo run --release -p motor_demo -- observe --compare        # a device in this process, 3 tiers, 1 s reports
cargo run --release -p motor_demo -- device --listen 127.0.0.1:9000
cargo run --release -p motor_demo -- observe --udp 127.0.0.1:9000 --prop i_q=every:1ms,speed_electrical,fault
cargo run --release -p motor_demo -- list                     # every property with the unit it is shown in
source <(COMPLETE=bash target/release/motor_demo)             # completion of commands and property names
```

## One trait level per rate tier

The VESC firmware (vedderb/bldc) computes its variables in three tiers, and so does this controller:

| Level | Rate | Properties | What |
|---|---|---|---|
| `foc` | 25 kHz, every PWM period | 21 | phase, αβ and dq currents, dq and αβ voltages, duties, the angle in use, the flux observer's and the encoder's angles, observer state, bus voltage, the true angle |
| `control` | 1 kHz | 18 | setpoints (`mode`, `sensor_mode`, duty, current, speed, all `rw`), speed estimate, current setpoints, filtered currents, input current, duty, torque, position, observer error, the true speed |
| `telemetry` | 50 Hz | 13 | time, charge and energy drawn and returned, tachometer, input voltage and power, averaged currents, `fault`, the real time factor |
| `sim` | | 4 + 2 methods | `time_scale`, `load`, `motor`, `profile`; `inject(fault)`, `reset()` |

The root holds one trait per tier:

```rust
--8<-- "examples/motor_demo_api/src/lib.rs:root"
```

Each tier's trait lists its values as [[properties]]. The first three of `Foc`:

```rust
--8<-- "examples/motor_demo_api/src/lib.rs:foc"
```

Each level is one [[observe]] subscription. Whatever is due in a level goes out in one `PropertyUpdate`, so a host asks
for each tier at its own rate. A scope wants `foc` every millisecond, a dashboard `telemetry` ten times a second.

## Values are quantities

Every physical value is a [`ww_si`](../std_library/ww_si.md) quantity: `Ampere`, `Volt`, `Radian`, `Weber`,
`AngularVelocity`, `Degree`, `Torque`, `Coulomb`, `Joule`, `Watt`, `Second`, and `Ratio` for duties, probabilities
and the time scale. VESC's own units become SI units. Erpm (electrical revolutions per minute) is `speed_electrical`
in rad/s. Amp hours are `charge_drawn` in coulombs, and watt hours are `energy_drawn` in joules.

The docs of each [[property]] give the [[prefix]] and the number type the device sends it in:

| Number type | For | Examples |
|---|---|---|
| `I32` at a fixed prefix | every signed physical value | currents and voltages in mA and mV, angles in µrad, speeds in mrad/s, flux in nWb, duties in millionths |
| `U32` | totals that only grow | `time` in ms, `charge_drawn` in C, `energy_drawn` in J |
| `F32` | values that span decades | `time_scale`, `real_time_factor`; setpoints the host writes |

The prefix sets the resolution, so noise below it costs nothing: the device marks a value as changed only when its
quantity changes. Setters take any prefix and number type, and the command line writes `F32` in the base unit. A
firmware of this API builds `ww_si` with only the `i32`, `u32` and `f32` number types. The command shows values in
the old units (erpm, rpm, amp hours, watt hours, degrees), as VESC Tool does.

A value that is not a [[physical quantity]] has a unit of its own. The tachometer counts sixths of an electrical turn,
and an injected current offset names one of the inverter's three legs:

```rust
--8<-- "examples/motor_demo_api/src/lib.rs:units"
```

```rust
--8<-- "examples/motor_demo_api/src/lib.rs:tachometer"
```

## The device

The device's clock is simulated time, one PWM period of 40 µs per step. Simulated time follows real time times
`sim.time_scale`. In every step:

1. The controller runs on the sensor readings. In the first 0.1 s it measures current offsets. Then it runs the
   Clarke and Park transforms, a flux [[observer]] with a phase-locked loop, the current loops and space vector
   modulation. The speed loop runs every 25th step and the counters every 500th. The motor model then steps with the duties it gives.
2. Every value of a tier that ran and changed is marked, `mark_changed_<name>()`, so that `change:` observers get
   it. Every sample also goes to the [[batches]] a `samples:` observer gets. `foc` writes its 21 values into its
   [[observe cells]] and commits the row, as a current loop
   interrupt would. `control` hands its row to `sample(t, ControlSamples { .. })`.
3. `poll_properties` sends what is due, with the simulated microseconds as the time.

The [[server]] is generated with both paths in it:

```rust
--8<-- "examples/motor_demo/src/device.rs:server"
```

Messages are up to 4 KiB each way. That holds the whole `foc` level in one batched update, where a series of 32
values per [[property]] takes about 1.3 kB.

The shortest observe period is one PWM period, so the 25 kHz tier can be [[observed]] at every step. Periods, timestamps
and budgets are in device time. With `time_scale` 0.01, `every:40us` arrives 250 times a second, and the command
converts `--budget` from real bytes per second. When the device can't keep up, the simulation falls behind instead
of catching up in a burst later. `telemetry.real_time_factor` says how fast it really runs.

The controller's gains come from the motor parameters, as VESC's motor detection would set them. The current loops
have a 0.2 ms time constant, and the speed loop runs at 10 Hz. The phase-locked loop is faster than VESC's default, because the light
outrunner accelerates fast enough to make the default slip.

## Measured

The demo's tests write every number in this section. They run the device and the host on a paused clock. The VESC outrunner drives a propeller through the built-in
speed steps, so the same run comes out on every PC. Rates are
per second of real time, which equals device time at `time_scale` 1.

Bytes are whole messages, serialized `Event`s rebuilt on the host from what arrived. Every message in a USB packet or UDP
[[datagram]] shares that packet's framing, so the numbers leave it out. "As StreamData" is the same values sent as one
`StreamData` [[event]] each, as `stream_data_ser()` sends a [[property]]'s change, without a timestamp.

The command's default run asks for `foc` and `control` every 10 ms and for `telemetry` on change:

```text
--8<-- "docs/generated/motor_demo/observe_compare.txt"
```

Faster rates take a bigger budget. Here each level has 200 kB/s, and the 25 kHz tier runs in slow motion with a
budget the host never reaches:

--8<-- "docs/generated/motor_demo/measured.md"

## Where the bytes go

A `PropertyUpdate` has a [[head]] with the [[sequence number]], the result, the level's path and the time. The values follow,
after a header that says which are present.

--8<-- "docs/generated/motor_demo/overhead.md"

A current in mA is a quantity of 5 bytes: its [[prefix]] and number type, then 4 bytes of integer. The `foc` and
`control` values are `+batched`. A value sent by itself in an update therefore also carries a tag byte that says it
is one sample, and half a byte for its length. [Every sample](../advanced/every_sample.md) sends the samples of a [[property]]
together and pays that once per [[batch]]. There the cost of a value is its change from the previous one, not its width.

## A level short of budget

Eight `foc` [[properties]] every millisecond ask for more than a budget of 30 kB/s:

```sh
cargo run --release -p motor_demo -- observe --foc 1ms --control off --telemetry off --budget 30000 \
    --prop i_a,i_b,i_c,i_alpha,i_beta,i_d,i_q,v_d
```

--8<-- "docs/generated/motor_demo/budget.md"

A level short of budget holds until all its due properties fit, or until its budget has built up as far as it goes
(`ww_stream::observe`, SRV-18). Each update then carries every property, so the [[head]] is paid once for eight values
instead of once per value. What does not fit is reported in `missed`. A property held back counts as missed only once
it falls a whole period behind, so polling often does not inflate the count.

## Faster than real time

With `--time-scale 200` the simulator and the controller run as fast as one thread allows, and the device reports the
factor it reaches in `telemetry.real_time_factor`:

```sh
cargo run --release -p motor_demo -- observe --time-scale 200 --prop telemetry.real_time_factor
```

A release build on an Apple M1 Max reaches a factor of about 25 over real time. Asking for more than the PC reaches costs only the
difference: the device falls behind and says so.

## Tests

`cargo nextest run -p motor_demo` runs:

- `tests/it/controller.rs`: the controller against the motor model without WireWeaver. It checks current, speed and duty
  control, and the [[observer]] tracking the angle without the encoder. It also checks a start from standstill, every
  motor, and the counters against the model's energy.
- `tests/it/observe.rs`: through the generated [[client]] on a paused clock. It checks each tier at its rate, a budget below what
  is asked for, and slow motion and fast forward. It also checks every sample in [[batches]], an injected fault and UDP.
- `tests/it/cli.rs`: the command as a person runs it.
- `tests/it/book.rs`: the outputs this page includes.

## Where the demo appears

| Chapter | What it shows of the demo |
|---|---|
| [Observing a whole level](../advanced/observe_levels.md) | the three levels observed at their own rates |
| [Budgets and missed updates](../advanced/observe_budget.md) | the device's limits, and a level short of its budget |
| [The device's side of observing](../advanced/observe_device.md) | the state, the marks and the poll after each PWM period |
| [Every sample](../advanced/every_sample.md) | the speed loop's values, sample by sample, in batches |
| [Sampling in an interrupt](../advanced/observe_cells.md) | the `foc` level on observe cells |
| [Inside batching](../advanced/batching_inside.md) | what batches of the `foc` level cost a microcontroller |

## Where to go next

The next chapter, [Settings and flash](../advanced/settings_store.md), leaves [[streams]] behind and keeps a device's settings
in its flash across a reboot.
