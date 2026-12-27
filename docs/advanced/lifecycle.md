---
level: advanced
---

# When the host goes away

A script switches a power supply on, starts a test that runs for hours, and crashes. The supply knows nothing of it
and stays on. That is often what you want: a tool that sets a voltage and exits should not switch the supply off. For
a motor or a heater it is not.

This page shows how a program tells a device that it is in charge, and how the device acts by itself when that program
is gone. The author of a firmware declares what is safe, and the author of a host program asks for the protection.

The example is the bench supply. Its API is [`examples/bench_supply_api/src/lib.rs`], and its simulated device and
host programs are in `examples/bench_supply`.

## What a hold is

A program that is in charge of a [[trait level]] takes a **[[hold]]** on it. It then gives the device a **sign of
life** again and again, which is a small request. When no sign arrives for the **hold time**, the device ends the hold
and writes the **[[safe values|safe value]]** that its API declares.

<figure class="vz-figure" markdown="0">
--8<-- "docs/figures/hold_lost.svg"
<figcaption>The program is killed. One hold time after its last sign of life, the device switches the output off by
itself.</figcaption>
</figure>

Only the program with the hold counts. A viewer that reads the same device has no hold, so nothing happens when it
closes. A program that takes no hold gets no protection, and its outputs stay as it left them.

A hold belongs to the program and not to its [[connection]]. A program that loses its connection and is back within
the hold time still has its hold, and the output never changed.

### Holds and claims

A [[claim]] also puts one program in charge, but it answers another question:

| | [[Claim|claim]] | [[Hold|hold]] |
|---|---|---|
| Question | Who else may write? | What happens when I am gone? |
| Kept by | the [[hub]] | the device |
| Refuses other programs' writes | yes | no |
| Acts on the outputs | never | when it ends |
| Needs a declaration | `#[claim]` | `#[lifecycle(hold = ..)]` |

So a hold alone doesn't stop another program from writing to the level. On a level that also has `#[claim]`, the client
takes the claim together with the hold when it is connected through the hub, and releases both together. On a direct
connection there is no claim. [Claims](hub_claims.md) explains what one refuses.

### When to take one

Take a hold when an output must not stay on without your program. Examples are a long test at a high current, a motor,
and a heater. Don't take one in a tool that sets a value and exits, because the output would go off with the tool.

A hold can also end when nothing is wrong with the program's logic. A PC that goes to sleep, a debugger that stops the
program at a breakpoint, and a Wi-Fi network that stalls all stop the signs of life. This is why a program has to ask
for a hold, unless the API's author requires one.

## Declaring it in the API

The author of the API declares two things: which level can be held, and which values are safe. The bench supply lets a
program hold each of its output channels:

```rust
--8<-- "examples/bench_supply_api/src/lib.rs:hold"
```

`#[lifecycle(..)]` goes on a `ww_impl!`, as here, or on a trait. The one on the `ww_impl!` replaces the trait's. In an
[[array]] every element is held on its own, so two programs can each hold a channel.

| Argument | Meaning |
|---|---|
| `hold = optional` | A program may take a hold. Without one, the level works as any other. |
| `hold = required` | The device refuses calls and writes with the effect `actuate` unless a program holds the level. |
| `time = "2 s"` | The hold time. It has no default, and leaving it out is a compile error. |
| `time_max = "10 s"` | The longest time that a program may ask for. Without it, `time` is the longest. |
| `keep_going = allowed` | A person may choose that the level goes on without a host. |
| `steps = ".."`, `limit = ".."` | The driver has work to do on the way, see [Steps](#steps-on-the-way-to-the-safe-values). |
| `none = ".."` | The level needs no declaration, and why. It stands alone. |

Consider `hold = required` for whatever moves or heats by itself. In an API that is in use, adding it breaks the
programs that take no hold, because the device now refuses them.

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
| `lost` | The holder is gone: no sign of life for the hold time, or the hub saw its process end. | `lost` |
| `closed` | The holder ended its hold itself. | `closed`, or `lost` without it |
| `going_down` | The device is about to restart, to take an update, or to lose its power. | `going_down`, or `lost` without it |
| `start` | The device started. | `start`, or nothing without it |

`#[safe(false)]` is short for `#[safe(lost = false, start = false)]`, which covers all four events.

Off is not always the safe value. A heater is safe when it is off, but a fan or a brake may not be. Only the author
knows, so no tool guesses a value.

### Levels under a level

A hold covers its level and every level under it. A second program that asks for a level above or below a held one is
refused with `InUse`, which names the holder. The program with the hold may take such a level too. The device tells
programs apart by a secret number, the token, which a client draws once and uses for all its holds. Two clients that a
program connects separately have two tokens, so to the device they are two programs: take all holds from one client.

What the declaration means for the levels under it depends on whether they have one of their own:

- A level with its own `#[lifecycle(..)]` or `#[safe(..)]` runs its own action. The children act before their parent. It
  still needs the hold that its parent requires, unless it has a `hold = ..` of its own.
- A level without a declaration takes over its parent's protection, but not its action. A hold that the parent
  requires is required there too, and writes there are refused while the parent is on its way to the safe state. The
  parent never writes a value of such a level, so its outputs stay as they are.
- `#[lifecycle(none = "indication only")]` takes a level out of its parent's protection, for example a status LED.

## Choosing the hold time

The device starts to act one hold time after the last sign of life. The output is off when the steps are done and the
values are written. The time that the device waits in its sends can add 100 ms at most, and another server that takes
over adds 100 ms. Start from what the output can do in that time, and then check that the [[medium]] can keep up.

The client gives a sign every quarter of the hold time, so two in a row may get lost. For that, the hold time has to be
at least four times the slowest round trip to the device and back.

| Medium | Advice for the time | Why |
|---|---|---|
| USB | 100 ms and longer | The PC can be busy for some 10 ms. |
| LAN by cable | 200 ms and longer | A busy PC leaves longer gaps here. |
| Wi-Fi | 1 s and longer | Roaming and interference leave gaps of some 100 ms. |
| CAN, a link session | 100 ms and longer | Each sign takes a share of the bus. |

These values are advice from experience, not limits that the code checks. For a level that several media reach, use
the time of the slowest one. A device grants no time below 10 ms.

Through the hub the time stays the same, but a crash is noticed sooner. The hub sees the program's socket close and
tells the device at once. It never gives a sign of life for a program, so a hub that hangs can't hide a crash.

A call or write that waits in the hub while its hold ends is refused with `WrongState`, not sent after the safe values.
After a handover the new hub knows only the longest time the level allows, so for a shorter hold it can notice this late.

A sign of life and its answer cost this much on classic CAN and in a packet of USB:

```console
--8<-- "docs/generated/lifecycle/sign_of_life.txt"
```

A sign names the level by its path, so each further id in the path adds bytes to it. The load doubles at 500 kbit/s, and
every held level has its own signs.

## In the firmware

The holds are a table with a place for each level that has a declaration. It is a `static` of the firmware, sized by
the generated constant `PLACES`:

```rust
--8<-- "examples/bench_supply/src/lib.rs:holds"
--8<-- "examples/bench_supply/src/bin/hub_device.rs:holds"
```

An array has places for 4 elements unless `hold_elements` in the `ww_codegen!` call says otherwise. A device has at most
32 places.

The device can't protect an element without a place, so it doesn't let anybody drive one. Such an element refuses a hold
and every request that changes something, also a write to a property that needs no hold. Reading works. The error names
the element and `hold_elements`. Where the API labels the elements, more labels than places fail the build.

Such an element gets no safe value at the start of the device either. The firmware itself has to start it switched off.

The server struct hands out the table's gate. The generated code asks it before it runs a handler, which is how a
level without its required hold refuses a write, with the [[common error]] `WrongState` and the reason "needs a hold":

```rust
--8<-- "examples/bench_supply/src/lib.rs:gate"
```

The backend hands out the generated levels, with their declared values:

```rust
--8<-- "examples/bench_supply/src/lib.rs:levels"
```

Finally, each link's server gets the table with `with_lifecycle`, from the feature `lifecycle` of `ww_device`. Give
the same table to every link of the device, so that a hold taken over USB counts on CAN too:

```rust
--8<-- "examples/bench_supply/src/lib.rs:serve"
```

One table serves up to four async servers. The third parameter of `Holds` changes this number, and `with_lifecycle`
panics for a server too many. Blocking servers don't count. Make the servers once at the start of the firmware, not one
for each connection.

The hold times run in the server's own loop, also when no host is connected and when the medium is down.

The device never ends a session with a hold to make room for a new host. A program that comes back from a new address,
which is common over UDP, therefore needs a free session. While all of them are taken, it waits until its old one ends,
and it can lose its hold meanwhile. Give the server one session more than it has programs.

A host that stops reading must not hold up the safe state. An async server gives up a send that still waits when a hold
ends, and drops the link. Requests that still wait on that link then don't run. A sign of life among them still counts,
but every end counts as a loss, `Leave` included.

While the server brings levels to their safe state, all its sends together may take 100 ms. Slow handlers and the
pauses between steps don't count. When less than half of that time is left, the server drops further messages and keeps
the link.

A dropped message shows at the host. The answer to a call can be missing although the call ran, and a plain [[stream]]
loses items. A [[reliable stream]] sends them again, and an [[observed]] property sends its newest value as soon as the
link takes it.

On a slow medium, the 100 ms can be used up early in a long ramp. The answers to other programs then stop until the ramp
is over, those to their signs of life included, and their clients take their own holds for lost. Give the levels of such
a device a hold time that is longer than the longest ramp.

A `blocking::Server` can't give up a send by itself, so its `with_lifecycle` compiles only when the driver implements
`LimitWait`, which has two methods:

- `limit_wait` tells the driver the moment when a write that still waits has to fail. That moment counts for all packets
  together, until the server gives a new one.
- `now` returns the time on the driver's clock. The server asks for it before and after a write, to count what the write
  took.

A driver that never waits leaves `limit_wait` empty and returns `None` from `now`.

The write of the safe value arrives in the ordinary handler of the property:

```rust
--8<-- "examples/bench_supply/src/lib.rs:set_output_on"
```

### Starting and going down

The device alone knows when it starts and when it is about to restart, so the firmware says so. `on_device_start`
comes before the server's loop, as above, and it writes the `start` values. Call `on_going_down` before a reset, an
update, or the end of the power:

```rust
--8<-- "tests/lifecycle/src/engine_tests.rs:going_down"
```

It returns when the values are written. The levels then stay closed until `on_device_start` is called again, for
example after an update that failed.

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

A step returns at once. `Step::Again` asks for another call after a time, and `Step::Done` ends the ramp. A step must
not wait, write flash, call the host, or switch anything on. The server struct names the driver of the level, and a
missing one doesn't compile:

```rust
--8<-- "tests/lifecycle/src/generated_server.rs:accessor"
```

The steps are only the way, and the declared values are the promise. The device writes them after the last step, and
also when a step fails or the limit has passed.

## In a host program

The [[client]] has a `hold` method on every level that declares a hold. It takes the name that other programs see:

```rust
--8<-- "examples/bench_supply/examples/hold.rs:take"
```

Take the hold before you switch anything on. If another program has it, `take` fails with `InUse` while the output is
still off.

`auto_feed()` lets the client library give the signs of life. When the program is done, it ends the hold:

```rust
--8<-- "examples/bench_supply/examples/hold.rs:end"
```

| How the hold ends | What the device does |
|---|---|
| `HoldEnd::Closed` | It writes the `closed` values. |
| `HoldEnd::Leave` | It writes nothing: the output stays on, and nobody watches it. Refused where a hold is required, unless a person allowed the level to go on without a host. |
| The `Hold` is dropped | It writes the `lost` values, because the program didn't say that it was done. |
| The process is killed | It writes the `lost` values after the hold time, or at once through the hub. |

### A program that hangs

The library's signs of life show that the process runs. They go on when only your main loop hangs. To cover that case
too, leave out `auto_feed()` and give the sign from the loop that does the work:

```rust
--8<-- "examples/bench_supply/examples/hold.rs:feed"
```

`alive()` fails once the hold is lost. So does the next call or write at or under the level, with `Error::HoldLost`,
which says when and why the hold ended. Reading still works. Nothing turns on again by itself: the program has to
take a new hold and switch the output on. A call or write that still waits in the client when the hold is lost is not
sent, and it fails with the same error.

A program can hold a level and one under it, and lose only the upper hold. Calls and writes on the lower level then
still go out. The rest of the upper level is refused until the program takes it again.

This refusal is a help to the program and no protection. It comes from the client that took the hold, as long as the
program keeps the `Hold`, and only for calls and writes whose path the client knows. A request that names a trait by
its global id goes out where the client doesn't know the device's API and so the path. The opening of a stream always
goes out. The device decides about these: it refuses them where the hold is required, and takes them where it is
optional.

### A PC that sleeps

A sleeping PC gives no signs of life, so the device ends the hold as lost and writes the safe values. After the wake-up,
a client on Linux or Windows knows this at once and refuses calls and writes on the level. On macOS the client's clock
leaves the sleep out, so it learns of the loss only from the first answer to a sign. A write before that answer still
goes out: the device refuses it where the hold is required, and takes it where it is optional.

### From Python

In Python a hold is a `with` block. Leaving the block ends the hold in order, and an exception counts as a loss:

```python
--8<-- "examples/bench_supply_py/hold.py:hold"
```

A script can give the signs from its own loop as well. `time` is in seconds, and the device cuts it to `time_max`:

```python
--8<-- "examples/bench_supply_py/hold.py:feed"
```

`feed()`, and any later call on the level, raises `wire_weaver.HoldLost` after a loss.

To see it work, start the simulated device, run the script in a second terminal, and kill it:

```sh
cargo run -p bench_supply --example bench_supply_sim
python examples/bench_supply_py/hold.py
```

The test [`examples/bench_supply_py/tests/test_hold.py`] does the same and then reads the output from a new
connection.

### From the command line

[`ww hold`](../reference/cli/devices.md#ww-hold) runs any program under a hold, so a shell script is protected too.

[`ww lifecycle test`](../reference/cli/devices.md#ww-lifecycle) tries the protection on a real device. It moves the
outputs, stops the signs of life on purpose, and compares what the device did with what its API promises for `lost`.

### Values of the program itself

A program can also give the device values of its own for its loss, such as a lower voltage. The method is
`hold.values(..)` in Rust and in Python. They are property writes at or under the held level, never calls, and the
device checks them when they arrive. The device writes them after the steps and before the declared values, so the
declared ones win. A property with the [effect](../basic/effects.md) `reset`, `unprotect` or `permanent` is refused
there, because the device would write it without a person being asked.

A small device can leave this part out ([A small table](#a-small-table)).

## What happens at the end of a hold

The device takes these steps in this order:

1. It drops the writes and calls that still wait for the level, such as [[timed requests|timed request]] and values
   that wait for a [[commit]], whichever program sent them. A dropped request is answered with `InUse`. A queued "on"
   can therefore not undo the safe state. It also closes the open [[credit sinks]] of the level.
2. It goes through the levels, children before their parent. A motor ramps down before its supply goes off. A start
   runs the other way round.
3. In each level it runs the steps, then writes the holder's own values, and then the declared values.

Until this is over, writes of other programs to the level are refused with `InUse`. A value that a handler refuses is
recorded, and the device goes on with the rest. `ww lifecycle show` prints how the last hold of a level ended
([`ww lifecycle`](../reference/cli/devices.md#ww-lifecycle)).

With several programs on one device, these rules apply:

| Case | Result |
|---|---|
| A viewer closes | Nothing happens. |
| A second program asks for the hold | It gets `InUse` with the name of the holder. |
| A person wants a program out | [`ww hub end-hold`](../reference/cli/hub.md#holds) ends a hold taken through the hub, and the device writes the `lost` values. The program may take the level again. |
| The holder takes a level above or under its own | Both holds stand, and each ends by itself. |
| Another program writes to a held level | The device takes the write. Only a claim refuses it. |
| Another program writes after the safe state | Taken where the hold is optional, refused where it is required. |
| Any program calls a method with the effect `reset` | Refused while any hold is open and until the last level has reached its safe state, also to the holder: to restart or update the device, it ends its hold first. |

## Showing the holds of a device

`Describe` answers for one level. A firmware can show all of them in properties of its own, so that every client sees
them without asking each level. `open_holds()` of the table lists the levels that are held, with the holder's name and
the hold time. `open_changes()` counts the holds taken and ended, never a sign of life, so an observed property is sent
only when the list is another one.

`last_action()` is the last action of any level: what happened, at which place, who held it, how long ago, how it went,
and how many values failed. `ends()` counts when an action begins and when it is over.

- When two holds end at once, it is the one that changed outputs.
- A lost level that keeps its outputs is a loss with `kept`.
- An action of the whole device, a start or going down, has no place.

None of them shows the token of a hold.

## What a person may change

With `keep_going = allowed`, a person can choose that a level keeps its outputs when its holder is lost. This suits a
test that runs over a weekend while the PC restarts. The firmware applies the choice with `set_without_host` on its
table, at its start and whenever the choice changes. It counts at once, for an open hold too. A place whose API
doesn't allow it stays protected.

A person can also choose the hold time of a program that asks for none. The firmware applies it with `set_time`. It
counts from the next hold on: an open hold keeps the time it was granted. The device cuts it to the level's `time_max`,
and a program can still ask for another time.

A property that stores this choice gets the effect `unprotect`, because writing it turns a protection off. Tools can
then ask a person before they write it ([Effects](../basic/effects.md)).

Store the choice under the level's `key`, which every entry of the generated server's `levels()` has, and the index of
the element in an array. The key is a CRC-32C of the names on the path from the root, such as `bay.slot`. The place and
the ids of the path are positions: in another version of the API they can be those of another level.

- The key stays when levels are added, removed or reordered.
- A renamed level has a new key, so it has no stored choice and stops without its host.
- An API with two levels of the same key doesn't compile.

The device itself can't tell a person from a program. Leave `keep_going` out when no program may ever switch the
protection off. A program that asks for a shorter hold time, on the other hand, always gets it, down to 10 ms.

## This is not a safety system

A hold protects against programs and links that end. It is software on both sides, and it must not be the only thing
between a fault and an injury or a fire. It doesn't replace any of these:

- A watchdog
- A current limit
- A hardware break input
- An emergency stop
- A pull-down on a gate driver

These faults are not covered:

- **A firmware that hangs.** The code that ends the hold doesn't run either. A watchdog has to reset the device.
- **A handler that waits longer than the hold time.** The device never stops a handler. With one server, or with several
  in one task or behind one lock, the safe state waits until the handler returns. Another server of the device takes
  over only where each server has a task and a backend of its own. What the backends share is then locked for a moment
  only, never while a handler waits. Keep handlers short: start long work, and
  answer it later with a [deferred](../api/methods.md#deferred) method.
- **A blocking driver that ignores its limit.** The author of the driver has to keep to it, as described
  [above](#in-the-firmware). The compiler only checks that the methods are there.
- **What a handler has already taken.** Items in a buffer of the driver and a stream that it started go on. Stop them
  in the steps, or in the handler that gets the safe value.
- **What is behind a [[mount slot]].** A hold doesn't reach the device that is mounted there: take a hold on that
  device's own level. The parent also lets a stream in the slot open without a hold. It doesn't know the effects of the
  mounted API, so a call that resets the mounted device is not refused because of a hold elsewhere.
- **Arrays of a server that forwards to a [[local trait]].** Credit sinks under such an array stay open at the end of a
  hold. The steps and the safe values also run for elements that the device doesn't have.
- **A failed output stage.** The device writes "off" to a transistor that no longer opens.
- **Wrong values from a program that is alive.** The signs of life arrive, so the device sees no reason to act.
- **A main loop that hangs while the library gives the signs.** Give them from the loop itself to cover it.
- **A safe value that is itself wrong.** The device writes what the API declares.
- **A level without a declaration.** Its outputs stay as they are.
- **Power that is lost at once.** No code runs. `going_down` helps only when the firmware sees the supply fail with
  milliseconds to spare.
- **Anything faster than the hold time.** The device notices a loss only after that time, and then it needs the time
  of the steps. What must be off within microseconds belongs in an interrupt or in hardware.
- **Setpoints broadcast on a CAN bus.** They have no holder, so no hold ends when their sender is gone.
- **Someone who reads the network.** The link is not encrypted. Whoever sees a program's token in the traffic can
  keep its holds alive or end them.
- **A host that blocks on purpose.** A program that holds a level keeps others away from its hold, and it blocks
  restarts. The device names it, and a power cycle ends its hold.

## Old hosts and old devices

A device whose firmware knows no holds refuses `take` with `OperationNotSupported`. The program then knows that nothing
protects its outputs, and it can stop or ask the person.

An old host on a new device works as before where the hold is optional. Where it is required, the device refuses what
the old host sends to the outputs.

An older hub passes the signs of life on, so a hold works through it. The device then notices a killed program after
the hold time instead of at once.

## What it costs

A device whose API declares nothing has no code and no data for holds. With a declaration, the firmware has the table,
the code that keeps it, and the declared values.

The numbers below come from Cortex-M0+ builds of `examples_mcu/mcu_qemu` (`thumbv6m-none-eabi`) at the firmware's profile
`fw-z` (`opt-level = "z"`), for a `blocking::Server` and for an async one. Each row is the difference between two
images: the first column is flash, the second static memory.

--8<-- "docs/generated/measured/holds_commit.txt"

```console
--8<-- "docs/generated/measured/holds.txt:2:27"
```

??? note "At `fw-3`"

    ```console
    --8<-- "docs/generated/measured/holds.txt:29:54"
    ```

The first row is a firmware that has the feature `lifecycle` on and declares no level. Leave the feature off there, and
it adds 0 bytes. The first level brings the code that keeps the table, takes the requests and runs the actions, so it
costs by far the most. A second async server adds its own share: each one has to give up a write when a hold ends. The
rows with the trait `Arming` are for [the other way](arming.md) to protect a level.

### A small table

Two parts of the table can be left out, code and memory alike. A hold protects as well without them:

| Parameter of `Holds` | With 0 | What is missing then |
|---|---|---|
| The second, `BYTES` | No [values of the program itself](#values-of-the-program-itself) | The device refuses them with `OperationNotSupported`. The hold stands. |
| The fourth, `REPORT` | No detailed report | `Describe` names neither the declared values nor the writes that failed. It still counts the failures. |

Both parts are in by default. `SmallHolds` is the table without them, and takes the same place:

```rust
--8<-- "tests/lifecycle/src/server.rs:small"
```

Without the report, `ww lifecycle show` prints the values as the API declares them and says that the device describes
none. `ww lifecycle test` stops before it changes anything, for it has nothing to compare with.

### A firmware without holds

A small firmware can serve an API with such levels and take no holds at all. It says so with `holds = false`:

```rust
--8<-- "tests/lifecycle/src/no_holds_tests.rs:codegen"
```

- It has no table, no `lifecycle_gate`, and doesn't need the feature `lifecycle`.
- A level with an optional hold is open, and its checks cost nothing. The row `holds = false`
  above is below zero because the handlers of the closed levels are left out too.
- A level that requires a hold stays closed: the device refuses everything there that would need one. It still answers
  reads.
- `take` is refused with `OperationNotSupported` at every level, and `ww lifecycle show` says that the device knows no
  holds.
- Nothing happens when a program is lost. The safe values for `lost`, `closed` and `going_down` are never written.

The `start` values are written only when the firmware asks for them. Call the generated `write_start_values` once at
the start of the device, before a host can reach it. It gives the values to the ordinary handlers, those of closed
levels too:

```rust
--8<-- "tests/lifecycle/src/no_holds_tests.rs:outputs_off"
```

The compiler warns that the function is never used when the call is missing. `ww api scaffold --no-holds` prints a
reminder.

## Where to go next

- [Arming a level through a trait](arming.md) is the same protection with ordinary calls and less flash.
- [Claims](hub_claims.md) keeps other programs from writing to a level.
- [Effects](../basic/effects.md) explains `actuate`, `reset`, and `unprotect`.
- [Staged and timed writes](staged.md) covers the requests that wait on a device, which the end of a hold drops.
