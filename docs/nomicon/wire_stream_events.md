---
level: nomicon
---

# Stream and observe messages

Four things in `ww_client_server` exist for [[streams]] and [[observed]] [[properties]]:

- the [[stream head]] of a stream item;
- the messages that open and resume a stream;
- the observe protocol;
- the writes of a [[credit sink]].

This page shows the
types and one item on the wire. How the sender and the receiver use them, with acknowledgements and resends, is
in [The stream protocol](stream_open.md).

## A stream item

A plain [[stream]] sends `StreamData`. A counted or [[reliable stream]] sends `StreamItem` instead, whose `head` says where
the item's units sit in the stream, so a host can tell what it lost. One item, two bytes of data, at position 9:

```bits
--8<-- "docs/generated/protocol/stream_item_bits.txt"
```

The [[stream head|head]] is laid out by hand so its flags share a byte with the length of `pos`:

| Field | Holds |
|---|---|
| `pos` | The position of the item's first unit since the session started, below 2⁵⁷. |
| `units` | The item's units; 1 costs nothing on the wire. |
| `lost` | Units the device dropped right before the item. `pos` counts them. |
| `t` | The device time of the first unit. |
| `ext` | Rare markers, evolvable. |

The smallest head, one unit at a position below 2, is one byte. Every 8 bits more of `pos` cost another byte, up to
8. The item's bytes follow the head directly.

## Opening, resuming and the cursor

`StreamOpen` calls the [[stream]] function. With `resume` set it continues a session from a `StreamCursor`, a `session`
and a `pos` the host kept. Its answer is a `Value` [[event]] holding a `StreamOpened`:

| Field | Holds |
|---|---|
| `session` | The session the stream is in now: a new one, or the cursor's when resumed. |
| `oldest` | The oldest position the device still has. |
| `live_from` | Where the live run starts. |
| `resume_from` | Where a backfill starts, or `None`. |
| `capacity` | For a credit sink, the device's buffer in bytes. |
| `max_age`, `codec` | For a batched or compressed stream, what the device granted. |
| `result` | The stream function's own serialized return value. |

A read of a [[sink]] or stream returns a `StreamStatus`. It says whether a host has the stream open and which
session it is in. It also holds the next position, the oldest and newest kept, the bytes in flight and the store's state.

## Observed properties

The `observe` module sets how a [[trait level]]'s [[properties]] are sent, any subset in one [[event]]. A level is one trait,
addressed by its path; its properties are named by their [[resource]] index in the level. Only properties declared
with `+observe` can be [[observed]]. [Observing properties](../advanced/observe_levels.md) shows how a device and a host
use it.

| Type | Holds |
|---|---|
| `ObserveRequest` | The body of `RequestKind::Observe`: an `ObserveEntry { index, mode }` per property, `patch` (unlisted properties keep their setting, or go `Off`) and `budget`, the bytes per second the level's updates may take. |
| `ObserveMode` | `Off`, `OnChange { min }`, `Periodic { every }`, `OnChangeOrBeat { min, max }` or `Samples { every, max_age }`. A mode from a newer host reads as `Unknown` and is refused. |
| `ObserveGranted` | The answer, in a `Value` event: every property observed now with its mode as the device clamped it, the refused ones with a reason (`NoSuchIndex`, `NotObservable`, `ModeNotSupported`, `Duplicate`) and the granted budget. |

An update is `EventKind::PropertyUpdate { path, t, missed, sample_times, data }`. Its fields are:

- `path`, the trait level whose properties it carries;
- `t`, the device time;
- `missed`, how many sends were due since the previous update but did not fit the budget;
- `sample_times`, the sample times of [[batched properties]];
- `data`, one slot per resource index, present for the properties sent this time.

Without `t` and `missed`, an update costs 4 bytes plus its data for a level one deep. An old host never sends `Observe`, so it never receives an update. A device without
observe answers `OperationNotSupported`.

## Credit sinks

A [[credit sink]] uses the messages of [[reliable streams]] the other way round. The host opens its session with
`StreamOpen { resume: Some(cursor) }`, answered with a `StreamOpened` whose `capacity` is the [[sink]]'s buffer. It
writes with `SinkWrite { pos, data }` for an item of one unit, or `SinkWriteUnits { units, pos, data }`, and the
device answers with `Ack`, `Resend` and `Query`. [Credit sinks](sink_credit.md) explains the exchange.
