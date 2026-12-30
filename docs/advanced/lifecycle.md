---
level: advanced
---

# When the host goes away

A program can be gone without switching anything off: it crashed, its PC went to sleep, or its cable was pulled. This
page shows how the author of an API declares what is safe then, and what the device does on its own.

How a program asks for this protection is the subject of [arming a level](arming.md). The older way, with requests of
its own, is [holds](holds.md). Both use the declarations of this page.

## Declaring it in the API

The author of the API declares two things: which level can be armed, and which values are safe. The bench supply lets a
program arm each of its output channels:

```rust
--8<-- "examples/bench_supply_api/src/lib.rs:hold"
```

`#[lifecycle(..)]` goes on a `ww_impl!`, as here, or on a trait. The one on the `ww_impl!` replaces the trait's. In an
[[array]] every element is armed on its own, so two programs can each arm a channel.

| Argument | Meaning |
|---|---|
| `hold = optional` | A program may arm the level. Without one, the level works as any other. |
| `hold = required` | The device refuses calls and writes with the effect `actuate` unless a program has armed the level. |
| `time = "2 s"` | How long the device waits for a ping. It has no default, and leaving it out is a compile error. |
| `time_max = "10 s"` | The longest time that a program may ask for. Without it, `time` is the longest. |
| `keep_going = allowed` | A person may choose that the level goes on without a host. |
| `steps = ".."`, `limit = ".."` | The driver has work to do on the way, see [Steps](#steps-on-the-way-to-the-safe-values). |
| `none = ".."` | The level needs no declaration, and why. It stands alone. |

Consider `hold = required` for whatever moves or heats by itself. In an API that is in use, adding it breaks the
programs that do not arm, because the device now refuses them.

### Safe values

`#[safe(..)]` on a writable [[property]] names the value that the device writes. The output switch of a channel is off
when it is safe:

```rust
--8<-- "examples/bench_supply_api/src/lib.rs:safe"
```

The value is a Rust expression of the property's own type. A value of another type or out of its bounds doesn't
compile. The device writes it through the property's own [[handler]], so the handler's checks hold for it too.

A safe value can differ by event:

| Event | When | Value written |
|---|---|---|
| `lost` | The program is gone: no ping for the time in force, or the hub saw its process end. | `lost` |
| `closed` | The program disarmed the level as done. | `closed`, or `lost` without it |
| `going_down` | The device is about to restart, to take an update, or to lose its power. | `going_down`, or `lost` without it |
| `start` | The device started. | `start`, or nothing without it |

`#[safe(false)]` is short for `#[safe(lost = false, start = false)]`, which covers all four events.

Off is not always the safe value. A heater is safe when it is off, but a fan or a brake may not be. Only the author
knows, so no tool guesses a value.

### Levels under a level

An arming covers its level and every level under it. With [arming](arming.md), a level that has a declaration of its own
cannot be inside another one that has: one deadline has to say when an output goes safe. A level without a declaration
takes over its parent's protection:

- A requirement of the parent holds there too, and writes are refused while the parent goes to its safe values.
- The parent never writes a value of such a level, so its outputs stay as they are.
- `#[lifecycle(none = "indication only")]` takes a level out of its parent's protection, for example a status LED.

With [holds](holds.md) a level may declare something inside another one that does. The levels then act children first,
and two programs can each hold one of them.

## Choosing the time

The device starts to act one time after the last ping. The output is off when the steps are done and the values are
written. Start from what the output can do in that time, and then check that the [[medium]] can keep up.

A program pings every quarter of the time, so two pings in a row may get lost. For that, the time has to be at least four
times the slowest round trip to the device and back.

| Medium | Advice for the time | Why |
|---|---|---|
| USB | 100 ms and longer | The PC can be busy for some 10 ms. |
| LAN by cable | 200 ms and longer | A busy PC leaves longer gaps here. |
| Wi-Fi | 1 s and longer | Roaming and interference leave gaps of some 100 ms. |
| CAN, a link session | 100 ms and longer | Each ping takes a share of the bus. |

These values are advice from experience, not limits that the code checks. For a level that several media reach, use the
time of the slowest one. A device grants no time below 10 ms. Through the hub the time stays the same, but a crash is
noticed at once.

A ping of a hold and its answer cost this much on classic CAN and in a packet of USB:

```console
--8<-- "docs/generated/lifecycle/sign_of_life.txt"
```

## What the device does on its own

The device alone knows when it starts and when it is about to restart, so the firmware says so. `on_device_start` comes
before the server's loop and writes the `start` values. Call `on_going_down` before a reset, an update, or the end of the
power:

```rust
--8<-- "tests/lifecycle/src/engine_tests.rs:going_down"
```

It returns when the values are written. The levels then stay closed until `on_device_start` is called again, for example
after an update that failed.

### Steps on the way to the safe values

Some outputs must not simply go off. A motor at speed may need a ramp first. Its level declares `steps`, a text for
people, and `limit`, the longest time that the steps may take:

```rust
--8<-- "tests/lifecycle_api/src/lib.rs:motor"
```

The driver then implements [`wire_weaver::lifecycle::Lifecycle`]. Only `on_host_lost` has to be written, because the
other events fall back to it. The start is the exception: it takes no steps.

```rust
--8<-- "tests/lifecycle/src/generated_server.rs:steps"
```

A step returns at once. `Step::Again` asks for another call after a time, and `Step::Done` ends the ramp. A step must not
wait, write flash, call the host, or switch anything on. The server struct names the driver of the level, and a missing
one does not compile:

```rust
--8<-- "tests/lifecycle/src/generated_server.rs:accessor"
```

The steps are only the way, and the declared values are the promise. The device writes them after the last step, and also
when a step fails or the limit has passed.

### A choice of a person

With `keep_going = allowed`, a person can choose that a level keeps its outputs when its program is gone. This suits a
test that runs over a weekend while the PC restarts. The firmware applies the choice with `set_without_host` on its
table, at its start and whenever the choice changes. It counts at once, for an armed level too. A level whose API does
not allow it stays protected.

A person can also choose the time of a program that asks for none, with `set_time`. It counts from the next arming on,
and the device cuts it to the level's `time_max`.

A property that stores such a choice gets the effect `unprotect`, because writing it turns a protection off. Tools can
then ask a person before they write it ([Effects](../basic/effects.md)).

Store the choice under the level's `key`, which every entry of the generated server's `levels()` has, and the index of the
element in an array. The key is a CRC-32C of the names on the path from the root, such as `bay.slot`. The place and the
ids of the path are positions: in another version of the API they can be those of another level.

- The key stays when levels are added, removed, or reordered.
- A renamed level has a new key, so it has no stored choice and stops without its program.
- An API with two levels of the same key does not compile.

The device itself cannot tell a person from a program. Leave `keep_going` out when no program may ever switch the
protection off. A program that asks for a shorter time, on the other hand, always gets it, down to 10 ms.

## This is not a safety system

Arming protects against programs and links that end. It is software on both sides, and it must not be the only thing
between a fault and an injury or a fire. It doesn't replace any of these:

- A watchdog
- A current limit
- A hardware break input
- An emergency stop
- A pull-down on a gate driver

These faults are not covered:

- **A firmware that hangs.** The code that ends the arming does not run either. A watchdog has to reset the device.
- **A handler that waits longer than the time.** The device never stops a handler, so the safe values wait until it
  returns. With [holds](holds.md), another server of the device can take over where each server has a task and a backend
  of its own. Keep handlers short: start long work, and answer it later with a [deferred](../api/methods.md#deferred)
  method.
- **A write to a medium that never ends.** A host that stops reading can block a server. Arming needs a
  [send limit](arming.md#in-the-firmware), and a blocking driver that serves holds has to keep to its own
  [limit](holds.md#in-the-firmware).
- **What a handler has already taken.** Items in a buffer of the driver and a stream that it started go on. Stop them
  in the steps, or in the handler that gets the safe value.
- **What is behind a [[mount slot]].** An arming does not reach the device that is mounted there: arm that device's
  own level. The parent also lets a stream in the slot open without a program. It doesn't know the effects of the
  mounted API, so a call that resets the mounted device is not refused because a program has a level elsewhere.
- **Arrays of a server that forwards to a [[local trait]].** Credit sinks under such an array stay open at the end of an
  arming. The steps and the safe values also run for elements that the device doesn't have.
- **A failed output stage.** The device writes "off" to a transistor that no longer opens.
- **Wrong values from a program that is alive.** The signs of life arrive, so the device sees no reason to act.
- **A main loop that hangs while the library gives the signs.** Give them from the loop itself to cover it.
- **A safe value that is itself wrong.** The device writes what the API declares.
- **A level without a declaration.** Its outputs stay as they are.
- **Power that is lost at once.** No code runs. `going_down` helps only when the firmware sees the supply fail with
  milliseconds to spare.
- **Anything faster than the time.** The device notices a loss only after that time, and then it needs the time
  of the steps. What must be off within microseconds belongs in an interrupt or in hardware.
- **Setpoints broadcast on a CAN bus.** Nothing is armed for them, so nothing happens when their sender is gone.
- **Someone who reads the network.** The link is not encrypted. Whoever sees a program's id in the traffic can keep
  its levels armed or disarm them.
- **A host that blocks on purpose.** A program that has a level keeps others from arming it, and it blocks restarts.
  The device names it, and a power cycle ends the arming.

## Where to go next

- [Arming a level](arming.md) shows what a program does and how to write the firmware.
- [Holds](holds.md) is the older way.
- [Claims](hub_claims.md) keeps other programs from writing to a level.
- [Effects](../basic/effects.md) explains `actuate`, `reset`, and `unprotect`.
- [Staged and timed writes](staged.md) covers the requests that wait on a device, which the end of an arming drops.
