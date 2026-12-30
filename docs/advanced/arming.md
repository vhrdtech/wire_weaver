---
level: advanced
---

# Arming a level

A script switches a power supply on, starts a test that runs for hours, and crashes. The supply knows nothing of it and
stays on. That is often what you want, because a tool that sets a voltage and exits must not switch the supply off. For
a motor or a heater it is not.

To **arm** a [[trait level]] is to tell the device that your program is in charge of it. The device then writes the
level's **[[safe values|safe value]]** by itself when your program is gone. This page shows what a program does, what
the device does, and what the firmware has to provide.

The example is the bench supply. Its API is [`examples/bench_supply_api/src/lib.rs`], and its simulated device and
programs are in `examples/bench_supply`.

## What arming does

A program draws one random number, its id, and uses it for every level that it arms. The id is a secret, because
whoever knows it can keep the level armed or end the arming. The time from `arm` to its end is one **[[arming]]**.

The API's author mounts the trait `ww_arming::Arming` in a level. It has three calls.

| Call | What it does |
|---|---|
| `arm(id, take)` | Takes the level for the program. `take` has the program's name and the time it asks for. |
| `ping(id)` | A sign of life. The device waits for the next one for the time in force. |
| `disarm(id, how)` | Ends the arming, and says whether the program is done, is gone, or leaves the outputs on. |

The **time in force** is the time the device granted. A program pings every quarter of it, so two pings in a row may get
lost. It pings every level that it armed, because each level has a deadline of its own.

<figure class="vz-figure" markdown="0">
--8<-- "docs/figures/arming_end.svg"
<figcaption>The pings stop. At the deadline the device closes the level, lets the driver ramp the speed down, and writes
the safe values. A ping in between is too late.</figcaption>
</figure>

A program does not use the three calls directly. The client library has `arm(who)` on every level that mounts the
trait, and adds the pings, the id, and the refusals that this page describes. The raw calls are for tests only.

## In a program

`arm` takes the name that other programs see. Arm the channel before you switch anything on. If another program has the
level, `arm` fails with `InUse` and that program's name, while your output is still off.

### Ping from your own loop

A program that pings from the loop that does the work loses the level when that loop hangs. This is the protection that
you usually want:

```rust
--8<-- "examples/bench_supply/examples/arm.rs:loop"
```

`alive` sends a ping when one is due, and fails once the level is lost. Call it every `ping_every`, which is a quarter
of the time in force.

### Let the library ping

`auto_ping` lets the client library ping from its event loop:

```rust
--8<-- "examples/bench_supply/examples/arm.rs:auto_ping"
```

A ping from the library says only that the process runs and the link works. It goes on when your own loop hangs, so use
it for a program that has no loop to call `alive` from, such as a script that waits for a key.

### Disarming

```rust
--8<-- "examples/bench_supply/examples/arm.rs:disarm"
```

| How the arming ends | What the device does |
|---|---|
| `End::Closed` | Writes the `closed` values. |
| `End::Leave` | Writes nothing: the output stays on, and nobody watches it. Refused where a program is required. |
| The `Armed` handle is dropped | Writes the `lost` values, because the program did not say that it is done. |
| The program is killed | Writes the `lost` values after the time in force, or at once through the hub. |

`Armed` has `time`, the time in force, and `keeps_going`, which [a person's choice](#levels-that-keep-going) sets.
`time(..)` on the request asks for another time, and the device cuts it to the longest one the level allows.

## When the arming is lost

A ping never arms a level. When the time is over the end is final, and the device answers a late ping with `NotArmed`,
which says why the arming ended and whether the safe values are written. After a restart the device no longer knows the
id.

In the client library, a lost arming is the error `Error::ArmingLost`. It says which level, why, how long ago, and how
many safe values failed. After a loss these rules apply:

- `alive` and `check` on the handle fail with `ArmingLost`.
- Every call and write at or under the level through this connection fails with it too, also one that waits to be sent.
  Reading goes on.
- The library never arms the level again by itself. The program arms it again, and switches its outputs on again.
- The refusal lasts until the program arms the level again or drops the old handle.

The refusal helps the program and is no protection. Where a program is required, the device refuses the writes itself.
Where it is optional, the level is open again on the device, so this check is what keeps a lost program from switching
the output on.

## What the device does when a program dies

When a program is killed, its pings stop. The device waits for the time in force, then writes the `lost` values. It does
this also when no host is connected, and when the link is down.

A program that loses its link and is back within the time goes on with the same arming, and the output never changed.
The arming belongs to the program, not to its [[connection]].

### What the ww hub adds

A program that connects through the [[hub]] needs nothing more. Before it arms a level, the client library tells the hub
which level it arms. The hub then does three things:

- When the program's process ends, the hub disarms the level at once and does not wait for the time to run out.
- A level with `#[claim]` is claimed together with the arming, so other programs cannot write to it meanwhile.
  `without_claim` arms the level alone. A level of an API mounted in a slot takes no claim.
  See [claims](hub_claims.md).
- `ww hub armed` lists who has armed which level, and `ww hub disarm` ends an arming for a person. The device records
  that a person stopped it.

The hub never pings for a program, so a hub that hangs cannot hide a crash. An older hub does not know this call. It
passes the pings on, and the library writes one warning. The device alone then ends the arming, after the time in force.
On such a hub, another program's claim on the level keeps the pings out, and the arming is lost.

## Levels that keep going

With `keep_going = allowed` in the declaration, a person can choose that a level stays on when its program is gone. This
suits a test that runs over a weekend while the PC restarts. The device then answers `arm` with `keeps_going`, which
`Armed::keeps_going` returns. A program that relies on the safe values checks it first.

## Devices that serve holds

[Holds](holds.md) are the older way to the same protection, with requests of their own. A device serves one of the two,
not both. The client library, `ww`, and Python choose by the device's API: a level with the trait is armed.

A device with holds is reached with `hold(who)`, as [its page](holds.md) describes. It refuses an arming, and a device
that is armed refuses a hold. The simulated bench supply serves holds with `--holds`:

```sh
cargo run -p bench_supply --example bench_supply_sim -- --holds
```

## Python and `ww`

In Python, `level.arm("name")` is a `with` block. A normal end of the block disarms the level, and an exception counts
as a loss. A script that pings from its own loop says `auto_ping=False`, and `ping()` raises `wire_weaver.ArmingLost` once
the level is lost:

```python
--8<-- "examples/bench_supply_py/arm.py:loop"
```

A script with no such loop lets the library ping:

```python
--8<-- "examples/bench_supply_py/arm.py:arm"
```

`ww arm motor -- ./spin.py` runs any program with the level armed. The level is disarmed when that program ends with 0,
and counts as lost otherwise. `ww lifecycle show` prints the values that a level declares, and `ww lifecycle test`
tries them on a device.

## From the firmware of another board

A controller can arm a level of the board that it drives. When the controller resets or its cable breaks, the other
board writes the safe values. The [client for firmware](board_calls_board.md) does this with the feature `arming` of
`ww_device`.

The firmware makes one `Program` at its start, from 64 random bits and a name. Take new bits after every reset, for
example from the random number generator of the chip. With the same bits after a reset, the board would continue the
arming from before it. The generated client of a level that mounts the trait has the method `arm_path`, which says where
the level is.

In async firmware, one task pings while another future does the work:

```rust
--8<-- "tests/board_peers/src/arming_tests.rs:arm_async"
```

The pings are sent ahead of calls that wait for their answers. Each ping needs a free slot, so give the `Peer` one slot
more than the number of calls that run at once. A slot of `ARMING_SLOT_LEN` bytes, which is 64, is long enough for the
calls of the trait.

This task keeps pinging when another task hangs. To cover that case, let the loop that does the work call `ping`
instead of `ping_while_armed`. Blocking firmware always works this way:

```rust
--8<-- "tests/board_peers/src/arming_tests.rs:arm_blocking"
```

`ping` sends nothing until a ping is due, so the loop can call it on every pass. It has to do so more often than every
quarter of the time in force. A blocking call sends no pings while it waits, so its timeout has to be shorter than that
too.

The rules after a loss differ from those of the client library on a PC:

- `ping` returns `ArmingLost`, which says that the other board ended the arming, or that no ping was answered in time.
  The loss is final for this `Armed`.
- The client does not refuse later calls to the level. Where a program is optional, the other board takes such a write,
  so the firmware itself has to stop writing.
- A dropped `Armed` sends nothing. The level stays armed until the time in force is over. Call `disarm` to end the
  arming at once.

## In the API

A level opts in by mounting the trait next to its declaration of the time and the safe values. The bench supply lets a
program arm each output channel:

```rust
--8<-- "examples/bench_supply_api/src/lib.rs:hold"
```

The channel mounts the trait as one of its items:

```rust
--8<-- "examples/bench_supply_api/src/lib.rs:arming"
```

The declaration and its values are those of [the lifecycle attributes](lifecycle.md). Their argument `hold = ..` says
whether a program is required: `required` refuses to move anything on the level until a program has armed it, and
`optional` lets the level work without a program too.

The code generator binds the trait to the level around it, so the firmware has no [[handler]] for the three calls. It
refuses an API where that cannot work:

- A level has the trait and no `hold = ..`. When the trait is mounted with `#[optional]`, the server leaves it out there
  instead. A reusable trait can offer the arming this way, and each API that mounts it decides.
- One level of the API has the trait, and another level with `hold = ..` does not.
- A level with a declaration is inside another one. Both would write the same outputs, with two deadlines.
- The trait is mounted twice in one level, or as an array.

A level without the trait generates nothing and costs 0 bytes.

### Showing who has a level

The trait has a fourth, optional item: the property `state`. For an armed level it has the program's name, the time in
force, and how long ago the program took the level. After an arming it says how long ago and why that ended:

| Reason | What happened | Values written |
|---|---|---|
| `Closed` | The program was done. | `closed` |
| `TimeOver` | No ping came in time. | `lost` |
| `Lost` | A hub said that the program is gone, or its link went down. | `lost` |
| `Stopped` | A person ended it. | `lost` |
| `Left` | The program left the outputs on. | none |
| `GoingDown`, `Start` | The device was about to restart, or started. | `going_down`, `start` |

The end also has how the driver's steps went, how many safe values failed, and whether the outputs stayed on (`kept`).

Viewers can [[observed|observe]] `state`. A ping sends them no update, so an age counts from when its value was sent. A
small firmware leaves the property out with `omit = ["motor.arming.state"]` in its `ww_codegen!` call.

## In the firmware

The feature `arming` of `ww_device` has the table of the armed levels. The table is a `static`, sized by the generated
constant `PLACES`, and it reads the declared values from the generated `ARMING`:

```rust
--8<-- "examples/bench_supply/src/lib.rs:arms"
--8<-- "examples/bench_supply/src/bin/hub_device.rs:arms"
```

The server struct hands out the table's gate. The generated code asks it before it runs a handler, which is how a level
refuses a write while it goes to its safe values:

```rust
--8<-- "examples/bench_supply/src/lib.rs:gate"
```

The bench supply answers holds as well, so its gate is that of whichever table the device serves. A device that only
arms returns `self.arms.gate()`. A device that shows `state` also hands out the table:

```rust
--8<-- "examples/bench_supply/src/lib.rs:state"
```

The backend hands out the generated levels, with their declared values:

```rust
--8<-- "examples/bench_supply/src/lib.rs:levels"
```

Each server of the device gets the same table with `with_arming`, so a level armed over USB counts on Ethernet too. Up
to four servers share one table:

```rust
--8<-- "examples/bench_supply/src/lib.rs:serve"
```

Call `on_device_start` before the server's loop, which writes the `start` values, and `on_going_down` before a restart.
The safe value of an output arrives in the ordinary handler of the property:

```rust
--8<-- "examples/bench_supply/src/lib.rs:set_output_on"
```

The protection holds under these conditions:

- Every write to a medium ends in time. A host that stops reading can block a server in the middle of a write.
  `with_send_limit`, from the feature `send-limit`, gives up such a write and drops the link. Its time adds to the time
  that the safe values take.
- Every handler returns in time, because the device never interrupts one.
- All servers with one table run at one priority on one core.
- A server that armed a level keeps running, because it ends the arming. The levels of a dropped server go to the
  others.

The link sessions of armed programs are safe from other hosts. When a new host finds every session taken, it never gets
the one of a program that has a level.

## When an arming ends on the device

The device ends an arming at its deadline, when `disarm` arrives, and when it is about to restart. It then does the
following in this order:

1. It drops what still waits for the level: requests at a [shared time](staged.md), staged values, and open sinks. A
   write that was sent before the end cannot switch the output on after it.
2. It calls the driver, when the declaration has `steps = ".."`.
3. It writes the safe values, each through the property's own handler. It counts the ones that fail, and `state` and
   `NotArmed` show the count.

Until this is over, the level refuses every write, and the device refuses a reset.

A busy device can come to its deadline while a ping waits in its receive queue. It reads what has arrived first, so such
a ping still counts. A host that never stops sending cannot use this to keep an output on: the device stops after 64
messages or 100 ms.

The three calls run as they arrive. The device refuses them in a multi request and at a shared time, because a ping that
waits in the device could outlive its program.

### Work before the safe values

Some outputs cannot just be switched off, because the driver of a motor may have to ramp the speed down first. Such a
level declares the steps and their limit:

```rust
--8<-- "tests/arming_api/src/lib.rs:motor"
```

The driver implements [`wire_weaver::lifecycle::Lifecycle`], and the device calls it until it is done or until the
`limit` of the declaration is over:

```rust
--8<-- "tests/arming/src/machine.rs:hook"
```

This driver asks for another call after 100 ms, until the motor stands still. When the motor never does, the limit of
800 ms ends the wait. The device writes the safe values in any case, also when a step fails.

### Showing all levels in one place

The table also answers for the whole device, without the property `state`. A firmware can build a property of its own
from these:

- `armed` lists the armed levels, each with the program, the time in force, and its age.
- `last_end` has the last arming that ended, also when a program has the level again. After a restart it is the start.
- `changes` counts when one of the two changes.

### What a person can choose

The firmware can offer two settings for each level, and keep them in its [settings](../basic/settings.md):

- `set_time` changes the time that a program gets when it asks for none.
- `set_without_host` lets the level go on without a program. The API has to allow it with `keep_going = allowed`.

## What it costs

A level that can be armed costs flash for the calls and the table, static memory for each level, and a little time for
each ping. The numbers below come from a board with three such levels, which also observes a property and streams. Its
twin without the trait `Arming` has the same resources.

The steps in the lower half run in QEMU, with a program on its link and all three levels armed. For each step you see
three numbers:

- The instructions, from the packet that arrives to the answer that leaves. QEMU doesn't count cycles, and a Cortex-M7
  needs another number of them.
- The stack that the step uses below the task's own frame.
- The largest stack frame that one of the called functions can have, with its name. A function that returns early may
  use less than its frame.

--8<-- "docs/generated/measured/holds_commit.txt"

These are the blocking server's costs at the firmware's profile `fw-z` (`opt-level = "z"`):

```console
--8<-- "docs/generated/measured/holds.txt:58:75"

--8<-- "docs/generated/measured/holds.txt:134:151"
```

??? note "The async server at `fw-z`"

    ```console
    --8<-- "docs/generated/measured/holds.txt:77:94"

    --8<-- "docs/generated/measured/holds.txt:153:170"
    ```

??? note "Both servers at `fw-3`"

    ```console
    --8<-- "docs/generated/measured/holds.txt:96:132"

    --8<-- "docs/generated/measured/holds.txt:172:208"
    ```

The client library sends a ping each quarter of the level's time. A level with 500 ms gets eight pings a second, and the
row with three levels adds them up. The blocking server looks at the deadlines in a call of its own, so its rows for
pings include one deadline check for each ping.

A ping stays off the dispatcher, the function that decodes requests and calls your handlers. This keeps its stack
small: no function in the path of a ping has a frame over 1 KB, and the measurement fails when one does. Leave stack
for the write of a safe value all the same, because that one runs your handler.

[What holds cost](holds.md#what-it-costs) compares the trait with holds on the same board, and has the row for a limit
on a stuck send. To measure again, run `just holds-budget`, or `cargo run --release -- --arming` in
`examples_mcu/fw_budget` for this part alone.

## Where to go next

- [When the host goes away](lifecycle.md) explains the declarations in full, how to choose the time, and the limits of
  the protection.
- [Holds](holds.md) is the older way.
- [Staged and timed writes](staged.md) covers the requests that the end of an arming drops.
