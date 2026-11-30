---
level: advanced
---

# Running totals

A pointer, a scroll wheel or a jog dial sends small changes, many per second. Over TCP, a lost segment holds every
later change until it is resent, and the pointer stutters. Over UDP, a plain [[sink]] skips a lost write, and its
change is gone for good. The pointer ends up somewhere else than the hand moved it.

Sending [[running totals]] fixes both. Each write carries the sum of every change so far, not the change itself. The device
applies the difference to the last write it applied, so the next write that arrives brings what a lost one had.
Nothing is resent and nothing waits, and a plain sink carries it. This chapter sends a pointer's moves as running
totals, with the API in [`tests/totals_api/src/lib.rs`] and the device and host in [`tests/totals/src/lib.rs`].

## Declaring a sink of totals

A [[sink]] of [[running totals]] takes a `Totals<T>`:

```rust
--8<-- "tests/totals_api/src/lib.rs:api"
```

`T` must implement `Accumulate`: adding a change to a total, wrapping at the ends of the type, and the difference of
two totals. `ww_api` implements it for the integers, for `Fixed` over an integer without [[bounds]], and for [[arrays]] of
them. A struct of several totals implements it field by field:

```rust
--8<-- "tests/totals_api/src/lib.rs:delta"
```

Floats have no `Accumulate`. Their sum loses the small changes once it is large, so the device could not get the
change back. A `Fixed` with a `Range` has none either, since a total that wraps would leave the range.

## On the wire

`Totals<T>` is the sender's session, a `u16`, then the total `T`. It is `final_structure`, so there is no length:
`Totals<Fixed<Item, One, i32>>` of session `0xBEEF` and total -5 is `ef be fb ff ff ff`, as the conformance case
`api.totals.item` checks.

## Sessions

A total only means something next to the first total the device saw: the device applies differences, not sums. The
first write of a session therefore only sets where the device's totals start. From the next write on, the device
applies the change since the last one.

A write of another session starts the totals anew, so the device needs no signal when a host connects. A host
program that restarts, a second program reaching the device through the [[hub]], and a reconnect all write a new
session. The device doesn't apply changes made while no link is up, or before a session's first write went out. A
pointer does not jump by what a hand did while the device was away.

One device serves one sender at a time. Two senders writing the same [[sink]] by turns change the session with every
write, and nothing is applied.

## The device side

`ww_stream::totals::TotalsRx<T>` turns each write back into the change to apply. It needs no `std` and no
allocation:

```rust
--8<-- "tests/totals/src/lib.rs:receive"
```

`receive` returns `None` for the first write of a session and for a write that brings no change, such as a
duplicate or a repeat. A device without `std` that sends totals itself keeps a `TotalsTx<T>`, the sending end's
state. It has `add`, `new_session`, `take` for the next write and `repeat` for the last one again.

## The host side

`wire_weaver_client::TotalsSender<T>` adds changes up from any thread and sends them through the [[sink]]:

```rust
--8<-- "tests/totals/src/lib.rs:sender"
```

`run` takes the [[client]]'s [[connection]], best one that [keeps trying](../basic/connection_loss.md). It starts a new
session every time the connection comes up, then sends the latest totals whenever they changed, one write at a time.
Changes made while a write is on its way go together into the next one. `sender.add(change)` never waits, so a
pointer's [[event]] [[handler]] can call it directly.

A plain sink acknowledges nothing, so a lost last write would leave its change behind until the next change. After
50 ms without a change, the sender repeats its last write, at most twice; `with_repeats(after, max)` sets both. A
repeat that arrives brings no change, so the device ignores it.

`sender.retry_now()` hurries a reconnect while the link is down. Input that waits for the link, such as a hand on
the pointer, then need not wait for the next retry.

## Counting what happened

Both ends count, `TotalsTxStats` on the sender and `TotalsRxStats` on the device:

| Sender | What |
|---|---|
| `adds` | changes added |
| `writes` | writes taken, the first of every session included |
| `merged` | changes that went out in a write with an earlier one |
| `unsent` | changes made without a session or before its first write: never applied |
| `repeats` | writes repeated after a quiet while |
| `sessions` | sessions started |

| Device | What |
|---|---|
| `writes` | writes received |
| `applied` | writes that brought a change |
| `unchanged` | writes that brought none: a duplicate or a repeat |
| `sessions` | writes that started a session |

The writes lost on the way are the sender's `writes` and `repeats` less the device's `writes`. The device alone can't
tell a lost write from merged changes, since a write carries no [[sequence number]]; the link counts its own lost
[[datagrams]].

## Why a write has no sequence number

A [[sequence number]] would let the device drop a duplicate or a late write. The links already do that:

| Link | Duplicates and late writes |
|---|---|
| UDP | the link's frame counter drops duplicated, late and previous-session datagrams ([UDP](../transport/udp.md#reliability)) |
| WebSocket, TCP | ordered and without duplicates; a reconnect is a new session |
| USB, RTT, local socket | ordered and without duplicates |

A duplicate would do no harm anyway: it brings no change. One case gets past the link: a datagram held back by more
than 8 others on UDP. The link's 4-bit frame counter takes it for one ahead (TR-33). The device then steps back
by what the later writes brought, and forward again with the next write, so nothing is lost. `tests/totals` shows
both cases with a simulated UDP link that drops and reorders [[datagrams]].

## Where to go next

- [Stream compression](stream_compression.md): a [[counted stream]] of text in a third of the bytes.
- [Streams and sinks](../basic/streams.md): plain [[sinks]] and flow control.
