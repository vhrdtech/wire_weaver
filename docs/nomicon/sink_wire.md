---
level: nomicon
---

# Credit sinks on the wire

A [[credit sink]] is its own [[resource]] kind, `ApiItemKind::FlowSink { ty, flow: FlowControl::Credit }` in
[the API model](../nomicon/model_bundle.md). It speaks the protocol of [reliable streams](stream_acks.md) the other way
round: the host is the sender and the device the receiver, with the same `Ack`, `Resend` and `Query`.

The state machines are [`SinkCredit`] on the device and [`SinkTx`] on the host, which is sans-IO. Generated code and
the host runtime drive both.

## Units and bytes

Positions count units, named by the host. Grants count bytes of items as written, the serialized value of each write,
since what runs out on the device is its buffer.

## Writes

Each write is its own [[request]] kind:

| Request                                          | Item of            | Position |
|--------------------------------------------------|--------------------|----------|
| `SinkWrite { pos: UVlq32, data: TailBytes }`     | one unit           | `pos`    |
| `SinkWriteUnits { units: UVlq64, pos, data }`    | any number of units | `pos`   |

`SinkWrite` is exactly as long as a plain `Write` of the same data in every request. A variant of its own costs
nothing, while a flag for the units would cost a byte whenever the [[discriminant]] ends a byte.

`pos` is the position of the item's first unit, modulo 2^28 ([see below](sink_positions.md)). It takes
1 byte for a session's first 128 units, 2 up to 16 Ki, 3 up to 2 Mi, and at most 4.

## Messages

| Message                                                         | Direction     | Meaning |
|-----------------------------------------------------------------|---------------|---------|
| `StreamOpen { resume: Some(StreamCursor { session, pos }) }`    | host → device | opens the host's session: a new one at 0, or its own again |
| `StreamOpened { session, live_from, capacity, .. }`             | device → host | the answer: where the device is in that session, a full `u64` position, and its buffer in bytes |
| `Ack { have, backfill: None, grant }`                           | device → host | every unit before `have` accepted in order; the host may have up to `grant` bytes in flight beyond them |
| `Query { sent, backfill: None }`                                | host → device | "I have sent up to unit `sent`, where are you?", answered with `Ack` or `Resend` |
| `Resend { from, grant }`                                        | device → host | writes from unit `from` on were lost: send again from there, an item boundary, with up to `grant` bytes in flight |
| `Close`                                                         | both          | the host ends the session; from the device: it has no session for a write (rebooted, or closed), open again |

All of them carry the whole state, so losing one is harmless: the next one, or the answer to the next query, replaces
it. Positions in `Ack`, `Query` and `Resend` are `UVlq64`, holding values below 2^28 for [[sinks]].

## A session, step by step

1. **The host names the session**, random and never 0, or picked by user code, and opens it with its cursor. The device
   keeps a session it is in. The same session again changes nothing and answers where it is, and any other session
   starts at 0. It answers with `StreamOpened`, then an `Ack` with the grant. The host takes in [[sideband]] only after the
   answer, so an `Ack` before it is never mistaken for one of an earlier session.
2. **A device answering behind what the host had acknowledged** has lost the session, a reboot say. The host reports it
   as `StreamError::SinkSessionLost` and user code decides. A device answering ahead of what the host sent is a host
   bug. The exception is a restarted host that opens with a saved cursor: it continues from where the device is.
3. **The host sends an item** while the bytes in flight plus its length stay within the grant, and while at most
   `MAX_WINDOW` units are in flight. It keeps a copy of everything not acknowledged for a resend.
4. **The device counts** accepted units (`have`), accepted bytes and bytes it freed, consumed by writing them to
   flash say. Its byte limit is `freed + capacity`. When the limit has moved by at least `threshold` since the last
   grant, it sends a new `Ack`. A large threshold means few acknowledgements over a slow link, and a small one keeps
   the link full.
5. **When the host is out of credit** and nothing arrives for `query_interval`, it sends `Query`, and the open again
   when it wasn't answered. This recovers from a lost `Ack` or answer, and from a device that freed less than
   `threshold`, and finds lost data at the end of a transfer. `flush()` sends `Query` and waits until `have == sent`.
6. **`Close` ends the session** on the device. A later write there answers `Close` once, and the host opens its session
   again, nothing lost. A read on the [[sink]] returns its `StreamStatus`: open, session, position, bytes buffered and
   capacity.

## On a lossy medium

On UDP, LoRa or LTE-M the device accepts a write only at `pos == have`:

- One before it is a duplicate from a resend, and is dropped.
- One after it means something was lost. It is dropped too, and the device sends `Resend`, once per gap.
- A `Query { sent }` whose `sent` is above `have` shows that writes were lost after the last one that arrived. The device answers with
  `Resend` instead of `Ack`.

On `Resend` the host goes back to `from` and sends everything again from its copy: go-back-N. [[Requests|request]] are processed in
order, so when the device sees a `Query`, everything sent before it has arrived or is lost. An `Ack` never rewinds the
host, since the rest may still be in flight.

## A run

The messages of a device with a 2 KiB buffer that takes 1 KiB writes, loses one of them and frees what it consumed.
It is the output of [`tests/book_protocol/src/lib.rs:exchange`]:

```text
--8<-- "docs/generated/protocol/credit_exchange.txt"
```

- The open is acknowledged with the whole buffer as grant.
- Two writes fill the buffer. Freeing 1024 bytes moves the limit by the threshold, so an `Ack` grants 1024 more.
- The write at 2 is lost. The write at 3 arrives, the device asks for a resend once, and the one at 4 is dropped
  quietly.
- The `Query` of the host gets the same `Resend`, and the three writes then go in order.
