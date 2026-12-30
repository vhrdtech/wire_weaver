---
level: advanced
---

# Arming a level through a trait

A motor must stop when the program that drives it crashes. The device can do that by itself when it knows two things:
which program is in charge, and which values are safe. The trait `ww_arming::Arming` gives an API three calls for the
first, and `#[safe(..)]` declares the second.

This page is for the author of an API and of its firmware. It shows how a [[trait level]] opts in, what the device
does when a program is gone, and what the firmware has to provide.

## The three calls

A program is in charge of a level from its `arm` until the end of this **[[arming]]**. It draws one random number, its id,
and uses it for every level that it arms. The id is a secret: whoever knows it can keep the level armed or end it.

| Call | What it does |
|---|---|
| `arm(id, take)` | Takes the level for the program. `take` has the program's name and the time it asks for. The answer has the time in force, and whether the outputs stay on without the program. |
| `ping(id)` | A sign of life. The device waits for the next one for the time in force. |
| `disarm(id, how)` | Ends the arming. `how` says whether the program is done, is gone, leaves the outputs on, or was stopped by a person. |

A program pings every quarter of the time in force, so two pings in a row may get lost. It has to ping every level that
it armed, because each level has a deadline of its own.

A ping never arms a level. When the time is over, the end is final, and a late ping is answered with the error
`NotArmed`. The error says why the arming ended and whether the safe values are written. The program then has to arm the
level again, so it can't miss that the outputs were off meanwhile. After a restart of the device the answer is
`NotArmed::UnknownId`.

Sending `arm` or `disarm` twice does the same as sending it once, so a program repeats a call whose answer got lost.
While one program has the level, `arm` of another is refused with `InUse` and the name of the first.

!!! note "Two ways to the same protection"

    [Holds](lifecycle.md) protect a level too, with requests of their own that `ww` and Python know as well. `Arming`
    is a trait like any other and takes less flash. A device uses one of the two, not both.

## Opting in

A level opts in by mounting the trait next to its declaration of the time and the safe values:

```rust
--8<-- "tests/arming_api/src/lib.rs:motor"
```

The arguments of `#[lifecycle(..)]` and the events of `#[safe(..)]` are those of
[holds](lifecycle.md#declaring-it-in-the-api). With `hold = required`, the device refuses to move anything on this
level until a program has armed it. With `hold = optional`, the level works without a program too.

The code generator binds the trait to the level around it, so the firmware has no [[handler]] for the three calls. It
refuses an API where that can't work:

- A level has the trait and no `hold = ..`. When the trait is mounted with `#[optional]`, the server leaves it out
  there instead. A reusable trait can offer the arming this way, and each API that mounts it decides. Once one level has the trait, every level with a `hold = ..` needs it too.
- A level with a declaration is inside another one. Both would write the same outputs, with two programs in charge.
- The trait is mounted twice in one level, or in an array.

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

It also says how the driver's steps went, how many safe values failed, and whether the outputs stayed on (`kept`).

Viewers can [[observed|observe]] it. A ping sends them no update, so an age counts from when its value was sent. A small firmware leaves it out with
`omit = ["motor.arming.state"]` in its `ww_codegen!` call.

## When an arming ends

The device ends an arming at its deadline, when `disarm` arrives, and when it is about to restart. It then does the
following in this order:

1. It drops what still waits for the level: requests at a [shared time](staged.md), staged values, and open sinks. A
   write that was sent before the end can't switch the output on after it.
2. It calls the driver, when the declaration has `steps = ".."`.
3. It writes the safe values, each through the property's own handler. It counts the ones that fail, and `state` and
   `NotArmed` show the count.

Until this is over, the level refuses every write, and the device refuses a reset.

<figure class="vz-figure" markdown="0">
--8<-- "docs/figures/arming_end.svg"
<figcaption>The pings stop. At the deadline the device closes the level, lets the driver ramp the speed down, and writes
the safe values. A ping in between is too late.</figcaption>
</figure>

A busy device can come to its deadline while a ping waits in its receive queue. It reads what has arrived first, so
such a ping still counts. A host that never stops sending can't use this to keep an output on: the device stops after
64 messages or 100 ms.

The three calls run as they arrive. The device refuses them in a multi request and at a shared time, because a ping
that waits in the device could outlive its program.

### Work before the safe values

Some outputs can't just be switched off. The driver of a motor may have to ramp the speed down first. It implements
[`wire_weaver::lifecycle::Lifecycle`], and the device calls it until it is done or until the `limit` of the
declaration is over:

```rust
--8<-- "tests/arming/src/machine.rs:hook"
```

This driver asks for another call after 100 ms each time and never finishes, so the limit of 800 ms ends its work. The
device writes the safe values in any case, also when a step fails.

## In the firmware

The feature `arming` of `ww_device` has the table of the armed levels. The table is a `static`, sized by the generated
constant `PLACES`, and it reads the declared values from the generated `ARMING`:

```rust
--8<-- "tests/arming/src/blocking_tests.rs:table"
```

The generated code asks the server struct for the table's gate before it runs a handler. A device that shows `state`
also hands out the table:

```rust
--8<-- "tests/arming/src/machine.rs:gate"
--8<-- "tests/arming/src/machine.rs:state"
```

Each server of the device then gets the same table with `with_arming`, so a level armed over USB counts on Ethernet
too. Up to four servers share one table. Call `on_device_start` before the server's loop, which writes the `start`
values, and `on_going_down` before a restart.

The protection holds under these conditions:

- Every write to a medium ends in time. A host that stops reading can block a server in the middle of a write.
  `with_send_limit`, from the feature `send-limit`, gives up such a write and drops the link. Its time adds to the
  time that the safe values take.
- Every handler returns in time, because the device never interrupts one.
- All servers with one table run at one priority on one core.
- A server that armed a level keeps running, because it ends the arming. The levels of a dropped server go to the
  others.

### Showing all levels in one place

The table also answers for the whole device, without the property `state`. A firmware can build a property of its own
from these:

- `armed` lists the armed levels, each with the program, the time in force and its age.
- `last_end` has the last arming that ended, also when a program has the level again. After a restart it is the start.
- `changes` counts when one of the two changes.

### What a person can choose

The firmware can offer two settings for each level, and keep them in its [settings](../basic/settings.md):

- `set_time` changes the time that a program gets when it asks for none.
- `set_without_host` lets the level go on without a program. The API has to allow it with `keep_going = allowed`. A
  program that arms the level hears of it in `keeps_going` of the answer.

The link sessions of armed programs are safe from other hosts: when a new host finds every session taken, it never
gets the one of a program that has a level.

## From a program

The generated client has `arm(who)` for each level that mounts the trait. It answers an `Armed`, the program's handle of
the level:

```rust
--8<-- "tests/arming/src/client_tests.rs:arm"
```

- `auto_ping` lets the client library ping by itself. Without it, the program calls `alive` in the loop that does the
  work, so a loop that hangs loses the level too.
- After a loss, writes to the level and calls on it fail with `Error::ArmingLost`, until the program arms it again.
- Dropping the handle tells the device that the program is lost. `disarm` ends the arming in order.

A program behind the ww hub needs nothing more. The client library tells the hub which level it arms. When the program
is killed, the hub disarms the level at once and does not wait for the time to run out. A hub older than this version
can't help, so the library writes one warning and the device alone ends the arming.

## What it costs

The rows with "the trait Arming" below come from the same board as those for holds, with three armed levels. Each
size is the difference to a firmware that takes no holds.

--8<-- "docs/generated/measured/holds_commit.txt"

```console
--8<-- "docs/generated/measured/holds.txt"
```

## Where to go next

- [When the host goes away](lifecycle.md) explains the declarations in full, and how to choose the time.
- [Staged and timed writes](staged.md) covers the requests that the end of an arming drops.
