---
level: advanced
---

# Staged and timed writes

Some changes only make sense together. A power stage that gets a new voltage and a new current limit should switch to
both at the same moment. It should not run for a while with the new voltage and the old limit. A host, however, sends one write
per [[property]]. This page shows two tools that let several writes take effect as one change:

- A [[staged property]] keeps the value of a write and applies it only when a [[commit]] arrives. The commit applies
  every staged value at once.
- A [[timed request]] runs when the device's shared clock reaches a time that the host chose. A commit sent this way
  applies its values at that time, and several devices with the same clock apply theirs together.

The examples come from the tests `tests/staged` and the firmware bench `qemu-staged`. Run the tests from the
`wire_weaver` repository:

```sh
cargo nextest run -p staged
```

## Staged properties

A staged property is a writable property marked `#[staged]` in the [[API trait]]. A write to it is decoded and its
bounds are checked when it arrives, as for any property. The device then keeps the value in a shadow instead of
calling the handler. Until the commit, a read returns the value that was applied last, not the staged one.

The API of the tests is a power stage with three legs. Its voltage, its limit, the gate delay of each leg, and the duty
cycle and state of each leg are staged. The ramp time and the fan are written at once:

```rust
--8<-- "tests/staged_api/src/lib.rs:api"
```

A staged property can be read-write or write-only, at the root, in a nested trait, or in a resource array. A staged
property may also return an error of its own, such as `LimitError` here. The handler runs at the commit, so the
commit answers with that error.

### The server's shadows

The generated server keeps the shadows in a type of its own, `api_impl::StagedState`. Your server holds it and hands it
out through one more handler, `staged_state`:

```rust
--8<-- "tests/staged/src/servers.rs:state"
```

`StagedState::new()` is a `const fn`, so a firmware sets it up in place in a `static`. Its size is fixed when the
firmware is built. A plain staged property has one shadow. A staged property under a resource array has
`staged_elements` shadows, 4 unless the `ww_codegen!` call says otherwise:

```rust
--8<-- "tests/staged/src/servers.rs:codegen"
```

Here two legs can wait for a commit at the same time. A write to a third leg is refused with `Overloaded` until the
next commit frees the shadows. A second write to the same property before the commit replaces the staged value.
`StagedState::clear()` forgets every staged value, for example when the device starts over.

`ww api scaffold` prints the `staged_state` handler together with the others.

### Committing

A commit is a request of its own kind, `RequestKind::Commit`, sent to a path. It applies everything staged at or
under that path. The root path commits the whole API, and the path of a trait or an array element commits that part
only. The handlers run in the order that the API declares the properties, so the voltage above is always applied
before the limit.

<figure class="vz-figure" markdown="0">
--8<-- "docs/figures/staged_commit.svg"
<figcaption>Two staged writes wait in the shadows; the commit runs their handlers in the order of the API.</figcaption>
</figure>


A generated client sends a commit with `commit_staged()` at the level that it commits:

```rust
--8<-- "tests/staged/src/client_tests.rs:commit"
```

The commit of `leg(1)` applies the duty cycle of that leg only. The commit of the root applies the voltage and the duty
cycle of leg 0, which is still staged. A dynamic client calls `commit` on a `DynResource` of the API or of a trait.

The device answers a commit with `Written` once every handler ran. A commit with nothing staged also answers
`Written`. When a handler returns an error, the commit still runs the handlers after it, and it answers with the first
error. A commit to a path with no staged property under it is refused with `OperationNotSupported`.

### Staged values in a mount slot

Values staged in a [[mount module]] go when the module is replaced, also by the same module loaded again. A slot that
counts its loads tells the two apart, and a [[client]] names the count in each commit that it sends there. The slot
compares it before the commit runs. When the count is another one, the slot applies nothing and answers
`MountChanged`.

A slot that forwards to another process has a link to that [[backend]] for each client. When the link fails, the values
that the client staged through it count as lost, even if the backend itself goes on: it may keep them for each
connection. The next commit that names the count of that time is answered `MountChanged`, and the slot counts one more
load for this client. The other clients have links of their own, so their count and their values stay. A link that no
write went through loses nothing.

A host server's slot therefore answers its `presence` with `Forwarder::presence`, which knows the count of the client.
`Mounts::backend_presence` tells the state of the backend alone, for logs and status lines.

A commit by a [[global trait path]] names no count. The slot can't tell which load its values were staged in, so nothing
protects it. After the module was replaced, such a commit applies what is staged in the new module, and it answers
`Written` even when that is nothing. A slot in firmware refuses it only while no write has reached the module since its
load. A slot that forwards to another process always passes it on. Open a view of the slot to commit there safely.

The client's view of a slot remembers which staged values were written through it. A commit through the view that would
miss some of them fails with `Error::StagedLost`, which lists their names. Write those values again and send the commit
again. A commit that ran before the module was replaced succeeds as usual, also when its answer comes later.

After a reconnect the client counts every staged value of a mounted API as lost. The device may have started again, and
then its slot counts the first load again, with nothing staged. The link doesn't tell a start from a short gap, so a
commit after a gap fails too.

A device that counts loads but is too old to know them in a commit refuses the commit with `OperationNotSupported`.

The count is one byte and wraps. A module replaced exactly 256 times, or a multiple of that, while one commit is on its
way isn't noticed.

## Requests at a shared time

A timed request carries a time and another request: `RequestKind::At { t, kind }`. The time is UTC in microseconds, as
the device's shared clock (`Clock::shared_now` of `ww_timebase`) counts it. [Device time and clock
sync](device_time.md) explains how a device gets onto that timescale.

The device keeps a timed request in a queue and runs it when its shared clock reaches `t`. It first answers with
`Queued`, which says how long the request waits. When the request runs, the device answers again under the same
sequence number, as it answers the inner request.

<figure class="vz-figure" markdown="0">
--8<-- "docs/figures/timed_request.svg"
<figcaption>A timed commit: <code>Queued</code> at once, <code>Written</code> when the shared clock reaches <code>t</code>.</figcaption>
</figure>
 A generated client shows both answers:

```rust
--8<-- "tests/staged/src/client_tests.rs:at"
```

`queued()` waits for the first answer and `done()` for the second. The client's timeout for the request starts at
`t`, not when it was sent. A read sent this way samples the value at its time. Every write, read, and call of a
generated client takes `.at(t)` the same way, and a dynamic client sends through `cmd.at(t)`.

These rules decide whether a timed request runs:

| Case | What the device does |
|---|---|
| `t` is in the future, the shared clock is locked | It answers `Queued`, and runs the request at `t`. |
| `t` passed already | It runs the request at once, without `Queued`. |
| The shared clock isn't locked (free running or in holdover) | It refuses the request with `ClockNotLocked`. |
| The clock goes into holdover while the request waits | The request still runs at `t`, by the holdover clock. |
| The clock loses its time while the request waits | It drops the request and answers `ClockNotLocked`. |
| The queue is full | It refuses the request with `AtQueueFull`. |
| The request is longer than a slot of the queue | It refuses the request with `OperationNotSupported`. |
| The link drops | It forgets every request in the link's queue, without an answer. |

Only calls, reads, writes, their multi forms, and commits can wait. Opening a stream, observing, and introspection
are refused with `OperationNotSupported`. A hub or a mount between the host and the device counts those requests by
their kind, and a timed request would hide the kind. A request that waits can't be cancelled.

### The queue on a device

A device takes timed requests only on a link that has a queue. The queue is an `AtQueue<SLOTS, BYTES>` of
`ww_client_server`, 4 slots of 64 bytes unless you choose other sizes. Its `new()` is a `const fn`, so the queue lives
in a `static`, and an empty queue is all zeros, which costs no flash. The firmware hands it to the server of the link
with `with_timed`, together with a function that reads the shared clock:

```rust
--8<-- "examples_mcu/mcu_qemu/src/bin/staged.rs:timed"
```

`with_timed` belongs to `ww_device`'s feature `timed`, on both the async `Server` and `blocking::Server`. A server
without it has no code for timed requests, and its dispatcher refuses them as an unknown kind. The firmware calls
`poll_timed(now, backend)` next to `poll`, and at the latest at `timed_timeout()`. A request runs between two other
requests, never inside a handler, so a handler that takes long delays it.

The queue asks for a wake-up a little early when the time is far away, because the device measures its sleep with its
own clock. That clock can run up to 2,000 parts per million (ppm) away from the shared one. At the wake-up it checks
again.

## What it costs a firmware

The numbers below come from Cortex-M0+ builds of `examples_mcu/mcu_qemu` (`thumbv6m-none-eabi`) at the firmware's
profiles, `fw-z` (`opt-level = "z"`) and `fw-3`. Flash is the size of each image. Instructions and stack come from the
same code run on a Cortex-M3 under QEMU, which has no Cortex-M0+ board. Instructions are not cycles.

- **Flash of a property.** `Props8` and `Props16` of `tests/flash_budget_api` have 8 and 16 read-write properties;
  `Staged8` and `Staged16` have the same properties staged. The difference over 8 properties is the cost of one more.
- **Flash of the queue.** `qemu-flash-staged-link` is a server of `staged_api` behind its link, built with and without
  `with_timed`.
- **Steps.** `qemu-staged` runs a host and that server in one image, and checks every answer. Each step is one
  request through the link: the host builds it, the server decodes it, runs the handlers, and the host reads the
  answer. The instructions are those of a second run, with warm caches.

--8<-- "docs/generated/measured/staged_commit.txt"

```console
--8<-- "docs/generated/measured/staged.txt:2:18"
```

??? note "At `fw-3`, and with `use_async = true`"

    ```console
    --8<-- "docs/generated/measured/staged.txt:20:23"

    --8<-- "docs/generated/measured/staged.txt:25:46"
    ```

A staged write costs no more than a plain one. A commit of one property costs about as much as a write. Each further
property in the same commit adds about 170 instructions at `fw-z`. A timed commit uses less stack when it arrives
than a plain request, because the dispatcher does not run then. Checking a queue with nothing due costs 280 to 720
instructions. Most of the stack is the generated dispatcher's frame at `fw-z`: about 700 bytes, the same with or
without staged properties, and about 1 KB with the queue, which serves through it too.

At `fw-z`, eight staged properties take about 1.4 KB more flash than eight plain ones. Each further staged property
takes about 240 bytes more than a plain one. The queue adds about 3.9 KB of code, and 360 bytes of RAM for 4 slots of
64 bytes. The shadows of `staged_api` take 80 bytes.

## In the API model and across versions

`#[staged]` is stored in the item's metadata, `ww_self::Meta::staged`, and only where it is set
([Effects and the API model](../api/metadata.md#in-the-api-model)). It is the one attribute there that a client must
know, because a write to a staged property does nothing visible until a commit.

The [[evolution checker]] treats `#[staged]` as part of the property. Adding it or taking it away breaks the
[[API crate]], because a client of the other version would not send the commit ([Rules for APIs](../evolution/rules_api.md#streams-and-properties)).
