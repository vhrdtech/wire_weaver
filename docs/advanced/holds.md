---
level: advanced
---

# Holds, the older way

A **[[hold]]** protects the outputs of a device from a program that is gone, with requests of its own. It is the older way:
[arming](arming.md) does the same with the trait `ww_arming::Arming`, and is what new APIs use. A device serves one of
the two.

This page is for a device that serves holds, and for the programs that reach it. The declarations that say what is safe
are the same for both ways, and [When the host goes away](lifecycle.md) explains them. The example is the bench supply,
whose simulated device serves holds with `--holds`.

## What a hold is

A program that is in charge of a [[trait level]] takes a [[hold]] on it. It then gives the device a **sign of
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

## In the firmware

The holds are a table with a place for each level that has a declaration. It is a `static` of the firmware, sized by
the generated constant `PLACES`:

```rust
--8<-- "examples/bench_supply/src/lib.rs:holds"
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
--8<-- "examples/bench_supply/src/lib.rs:serve_holds"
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

To see it work, start the simulated device with `--holds`, run the script in a second terminal, and kill it:

```sh
cargo run -p bench_supply --example bench_supply_sim -- --holds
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

## Older hosts and older devices

A device whose firmware knows no holds refuses `take` with `OperationNotSupported`. The program then knows that nothing
protects its outputs, and it can stop or ask the person.

An old host on a new device works as before where the hold is optional. Where it is required, the device refuses what the
old host sends to the outputs.

An older hub passes the signs of life on, so a hold works through it. The device then notices a killed program after the
hold time instead of at once.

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
costs by far the most. A second async server adds its own share: each one has to give up a write when a hold ends. The rows with the trait
`Arming` are for [arming](arming.md).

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

- [Arming a level](arming.md) is the newer way, with ordinary calls and less flash.
- [When the host goes away](lifecycle.md) explains the declarations and the limits of the protection.
- [Claims](hub_claims.md) keeps other programs from writing to a level.
