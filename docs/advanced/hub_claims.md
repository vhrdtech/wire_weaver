---
level: advanced
---

# Claims

Several programs share a device through the [[hub]]. Sometimes one of them needs part of it to itself for a while. A
test sequence that reconfigures a CAN bus needs that, and so does a firmware update. That program then takes a
[[claim]] on the [[resource]] through the hub. Until it lets go, the hub answers the other programs' calls there itself,
without reaching the device.

This chapter claims a bus of the shared bench and shows what the claim refuses and what it
leaves open. It then claims or lends the whole device. It builds on [Sharing a device](hub_sharing.md).

## What may be claimed

The device's API says which [[resources|resource]] may be claimed, in which mode, and what they share. The shared bench
marks its `bus[]` [[array]]:

```rust
--8<-- "examples/shared_bench_api/src/lib.rs:root"
```

`#[claim]` makes each bus a resource one program may hold exclusively. `#[shares]` names the pins and peripherals
each bus uses, so a [[claim]] on another resource that drives the same pins overlaps it. `#[label]` names each bus to
a person, and the [[hub]] shows the [[label]] with the claim. [Metadata](../api/claims.md)
is the reference of the three attributes. The root of a device may always be claimed, exclusively.

## Taking a claim

A [[claim]] names its [[resource]] by a path, as a [[request]] does. The path is the resource ids from the root of the
API down to it, [[array]] indices included. `bus` is item 1 of the bench's root trait, so `bus[0]` is the path 1, 0:

```rust
--8<-- "examples/shared_bench/src/lib.rs:bus_path"
```

The sweep in [`examples/shared_bench/examples/sweep.rs`] claims bus 0 through its [[hub]] [[client]], for at most 600 s:

```rust
--8<-- "examples/shared_bench/examples/sweep.rs:claim"
```

A claim belongs to the client instance that took it: the instance id of its [[client meta]]
([Who connects](hub_captures.md#who-connects-client-meta)). Every [[connection]] of that instance may use the resource,
to the hub's API and to devices alike. That is why the sweep gives its hub client and its device client clones of one
`ClientMeta`, as [its `main`](hub_reaching.md#by-key) shows. Its own calls on bus 0 then go through:

```rust
--8<-- "examples/shared_bench/examples/sweep.rs:sweep"
```

When it is done, the sweep lets go:

```rust
--8<-- "examples/shared_bench/examples/sweep.rs:release"
```

```console
--8<-- "docs/generated/shared_bench/sweep.txt"
```

A claim never ends another program's hold on a trait level. A claim at, above or under a held level is refused, and so
is a lend of the device. Once a program has a hold, its signs of life, its values and the end of the hold pass every
claim: the hold's token proves the holder.

A claim also goes when its time to live runs out, and when its instance's last connection to the hub closes. So a
crash or `kill -9` frees it too. One instance may nest and overlap its own claims.

## What a claim refuses

For every program but the holder, the [[hub]] refuses [[requests|request]] at or under the claimed path. What it
refuses depends on the mode the API gave the [[resource]]:

| Mode | Calls, property and sink writes | Reads, streams, observing |
|---|---|---|
| `exclusive` | refused | open |
| `shared` | refused for programs holding no claim on it; several programs claim it together | open |
| `observe` | refused | refused |

A call of a [[method]] marked `#[effect(read)]` counts as a read. That is why the bench's `sent` stays open while the
sweep holds the bus. The refusal is the protocol's [[common error]] `InUse`, naming the holder, whatever the item's own
error type. Another program's send on bus 0 gets it as `CallError::Common`, here in the test
[`examples/shared_bench/tests/it/main.rs`]:

```rust
--8<-- "examples/shared_bench/tests/it/main.rs:in_use"
```

Python gets the same error in the `.common` of a `RemoteError`
([Python and notebooks](hub_python.md#a-refused-call)). The hub needs nothing of the device's [[API crate]] for any of
this. It reads the device's API from its [[introspection]] data once and keeps it.

Requests addressed by trait are placed with the device's API. A request that acts on several items at once is
refused when a claim is at, above or under its path. A newer program may send a request the hub can't read.
Such a request is refused anywhere on the device while other programs hold [[claims|claim]] on it. When nobody does,
it passes as it is.

## When a claim is refused

`claim(key, path, purpose, ttl_s)` returns the [[claim]]'s id, or a `ClaimError` naming what is in the way:

| `ClaimError` | Why |
|---|---|
| `UnknownDevice` | the hub has no device with this key |
| `ApiUnknown` | the device sent no introspection data, so only its root may be claimed |
| `BadPath` | the path names no item of the device's API |
| `NotClaimable` | neither the item nor its trait has `#[claim]`, so a typo can't take a whole board |
| `InUse` | another program holds this resource, or has a hold on a level at, above or under it: `claim.id` is 0 then |
| `Overlap` | another program holds a resource above or below it, or one that shares a pin or peripheral with it |

`claims(key)` lists every claim on a device: path, mode, the [[resource]]'s [[label]], purpose, holder, since when and
until when. `registry().events()` says `Claimed` and `Released`.

## Hub claims and device claims

A [[claim]] in the hub is one program's hold on a part of the device. A device can also have claims of its own, between
functions inside the firmware. A UART and a pin test may both want the same pin, for example. The two layers don't know
each other:

- The [[hub]] layer is between programs: which program may command this part of the device. It comes first, and another
  program's claim is answered by the hub, naming the program.
- The device layer is between functions: what the firmware may do with its pins and peripherals right now. A [[request]]
  that passed the hub reaches the device, whose own checks may refuse it, naming the function.
- A hub claim makes no claim on the device, and a device claim doesn't show in the hub's `claims`. A program connected
  directly, without a hub, holds the whole device, so only the device layer applies.

## The whole device

A firmware update or a settings write needs the whole device to itself. That is a [[claim]] on the device's root, an
empty path. Every other program's calls and writes anywhere on the device are refused with `InUse`. Their reads,
[[streams|stream]] and [[observing|observe]] go on, and the [[hub]] pauses its [clock steering](hub_clock_sync.md) of
the device while the claim lasts.

`wire_weaver_client::hub::Exclusive::take(key, meta, purpose)` takes such a claim when a hub runs and holds the device.
Otherwise the program holds the device directly, which is exclusive by itself, and gets `None`. With `WW_HUB=off` it
gets `None` without asking the hub, and finds the device busy if the hub holds it. `meta` must be the
`ClientMeta` the device connection was made with, so that this [[connection]]'s calls go through. `ww dfu` takes the
whole device this way, and keeps the claim across the device's reset into a trial image, since the claim is by
[[device key]].

## Lending to another program

probe-rs, dfu-util or a serial terminal can't go through the hub: they open the device themselves and fail while the
[[hub]] holds it. `ww hub lend DEVICE -- CMD` asks the hub to let go of the device for one command:

1. The hub takes a [[claim]] on the root marked lent, refused like any claim when another program holds one on the
   device. Then it closes the device and ends every tunnel to it with the reason "lent".
2. While the device is lent, the hub doesn't open it. A new tunnel to it gets the preamble status "lent", and claims
   of others are refused naming the lend.
3. `ww hub lend` runs `CMD` with the terminal, and exits with `CMD`'s exit code.
4. When `CMD` exits, the claim is released and the device returned. The hub opens it again if it held it before, so
   the programs that were connected find it when they reconnect. A borrower that crashes returns the device the same
   way.

`wire_weaver_client::hub::Lend::take(key, purpose)` does the same from a program; with `WW_HUB=off` it gets `None`,
while `ww hub lend` asks the hub whatever `WW_HUB` says. Programs that reconnect wait while
the device is lent and come back when it is returned, as [Handover](hub_handover.md#reconnect-after-a-hub-restart)
describes. For example, a board lent to probe-rs for a reset:

```sh
ww hub lend 204B319B5431 -- probe-rs reset --probe 1366:0105 --chip STM32G0B1RETx
```

The hub closed the device 7 ms after the ask and had it open again 3 ms after the return.

A program that reaches a device through the hub can also take it into its own process for good, with
`Commander::move_to_direct()`. That is a lend to the program itself, which the hub refuses while other programs use the
device. [Handover](hub_handover.md#moving-a-device-back-into-the-program) describes it.

## Limits

- A [[claim]] names its [[resource]] by ids, not by name: `bus_path` above writes the path by hand. A path by item names
  is still to come.
- In Python, a claim taken through `hub()` doesn't cover the same script's device [[connection]], as
  [Python and notebooks](hub_python.md#limits) explains.

## Where to go next

- [Clock sync in the hub](hub_clock_sync.md): the steering a whole-device [[claim]] pauses.
- [Captures and who holds a device](hub_captures.md): the [[client meta]] a claim belongs to.
