---
level: advanced
---

# Locking a device

Any program that reaches a device can call its methods. On a bus this is every node, and a mistake in one program can
erase the settings of a board that nobody meant to touch. A device with a **lock** refuses such requests until a
person at the device opens it.

The lock is off by default. A device has a mode, which its firmware keeps over reboots:

- `Open` is the default. The device takes every request, as a device without a lock does.
- `Locked` protects what leaves a lasting change. The device takes such a request only while its lock is open.

There is no key and no password. The device never asks who sent a request, only whether its lock is open. The lock
therefore protects against mistakes and against programs that only reach the bus. It does not protect against a person
who stands at the device.

## What is protected

The [effects](../api/metadata.md#effect-what-an-item-does) of an item decide. The code generator knows them, so the
device needs no table for this.

| Item | On a locked device |
|---|---|
| Property reads, streams, and methods with the effect `read` | Free |
| `edit`, `actuate`, `outbound`, `job`, `unprotect` alone | Free: this is daily control |
| `persist`, `destructive`, `permanent`, `reset`, also together with others | Needs the open lock |
| Everything of a firmware update trait of `ww_dfu` that is not a read | Needs the open lock |
| An item whose effect is not known, such as a request into a [[mount slot]] | Needs the open lock |

The answer to a refused request is `ErrorKind::Denied`, with a text that says that the device is locked. The handler
does not run.

A stop is never refused. [Arming a level](arming.md) and disarming it are daily control, and the device writes the
[[safe values|safe value]] of a level by itself, whatever effects their properties have. Give a method that stops
something the effect `actuate`, and never `persist` or `reset`.

### Transfers

A [[credit sink]] asks the lock when its session starts, and not for each write. A transfer that began with the lock
open therefore finishes after the lock closed, also when the host connects again in between. The next session is refused
at its open, so the host's `open()` or first `send()` fails with `Denied`. A session is open until the host closes it.
If a host may disappear in mid transfer, let the firmware end the session with `SinkCredit::close`.

A credit sink of an API in a mount slot is an exception. The device does not know the effect of an item in a slot, so the
session opens on a locked device, but its writes are dropped. The host sees a timeout after 30 s, not the refusal.

A plain [[sink]] has no session, so the device asks the lock for every write. A write gets no answer, and the host does
not learn that it was refused.

## Opening the lock

The firmware opens the lock when something happens that needs a person at the device:

- A button opens it for some minutes. `BUTTON_WINDOW_DEFAULT` is 5 minutes.
- Power-on opens it for a short time. `START_WINDOW_DEFAULT` is 1 minute, and `with_start_window` changes it. A time of
  zero turns this off.

A software reset does not open the lock, because a request can cause one. A watchdog reset, a crash, a brown-out, and
the reset pin do not open it either.

An update with two slots needs one more line. The new image starts on trial after a software reset, so the lock is
closed. The host could then neither confirm nor revert the image, and the next reset would bring back the old one. A
firmware whose image is on trial therefore [opens the lock itself](#an-image-on-trial). A request cannot misuse this,
because only an update that the lock permitted brings on a trial.

Another mode needs the open lock too, in both directions. A program on the bus can neither unlock a device nor lock
one.

## In the firmware

The `lock` argument adds the checks to a server. It works with async and with blocking handlers:

```rust
--8<-- "tests/chorus/src/locked_board.rs:codegen"
```

The generated code asks the lock that `node_lock` returns:

```rust
--8<-- "tests/chorus/src/locked_board.rs:node_lock"
```

One lock in a `static` serves all servers of the device. The firmware gives it a clock and tells it three things: how
the device started, when the button was pressed, and which mode the person chose:

```rust
--8<-- "tests/chorus/tests/it/lock.rs:firmware"
```

Call `start` before a host can reach the device. Until then the device counts as locked, and its lock is closed. The
lock reads the clock each time it is asked, so no task has to close it.

Turn on the feature `lock` of `ww_device`, which lets a device without the standard library send the refusal. `ww api
scaffold --lock` prints all of this for your API. A server without the argument has none of this code.

On a Cortex-M0+ at `fw-z`, the lock takes about 760 bytes of flash and 28 bytes of static memory in a node with
discovery. A server with six items that the lock guards takes about 760 bytes of flash too.

### An image on trial

A firmware with an update in two slots asks its bootloader whether the image is on trial, and opens the lock for as
long as the host needs to confirm it:

```rust
--8<-- "tests/chorus/tests/it/lock.rs:trial"
```

## On a bus

A node of a [Chorus](../api/chorus.md) bus checks the same lock for requests on both data channels. `with_lock` gives
it to the node's [discovery](../transport/can.md#who-may-re-address-a-node) too, which then protects the node id and
the bit rate. `ww bus assign` then says `locked: press the button of the device`. Two cases need care:

- A locked board that has a node id refuses a bit rate switch of the whole bus, and the host then calls the switch off.
  A board without a node id cannot send a refusal, so it goes along.
- A locked board keeps its node id when the allocator wants to give it another one. If two boards share an id because
  their unique ids have the same hash, open the lock of the locked one to resolve it.

[What stays open](../transport/can.md#what-stays-open) lists what the lock does not protect.

## Where to go next

- [Who may call](service_access.md) decides by who sent a request, for a service on a PC.
- [Effects and the API model](../api/metadata.md) explains each effect.
