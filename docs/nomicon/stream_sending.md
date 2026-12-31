---
level: nomicon
---

# Sending: producers, the event loop and priorities

This page is about the device's side of a [[stream]]: the state a producer pushes into, the loop that sends, and which
stream goes first. It ends with the `ww_stream` crate's modules.

## One state, two users

A `ww_stream::tx::Reliable` is one state. The producer pushes [[events]] into it, whether a host is there or not. The
event loop reads the next event out of it and sends it.

Shared between tasks, the state sits behind the firmware's async mutex. The firmware holds the mutex only for a push
or a store read, never while the link is busy. A slow link therefore never stalls a producer.

Generated code drives it: `stream_data_ser().<name>_push(..)` pushes, the [[server]]'s `poll_streams` sends, and the
[[dispatcher]] feeds it the host's [[sideband]] ([Reliable streams](../advanced/lossless_device.md#pushing-into-a-reliable-stream)).
Underneath, and for a device without generated code, it is:

```rust title="sketch: Reliable driven by hand"
use ww_stream::{store::RamRing, sched::Priority, tx::{Reliable, Pushed}, Run};

let mut samples: Reliable<RamRing<{ 256 * 1024 }>> = Reliable::new(RamRing::new()).priority(Priority::Low);

// producer: units and time given here, nothing in the item type
if samples.push(&block_bytes, sets, Some(t)).await? == Pushed::Lost { /* counted, reported to the host */ }
samples.lost(dropped_sets); // the producer's own ring overflowed: goes into the next event's `lost`

// event loop: what may go out now, the host's Ack / Resend, a Query when the host went silent
if let Some(ev) = samples.next_event(Run::Live, &mut buf).await? { /* send ev.head and ev.item */ }
samples.on_host_sideband(&sideband).await?;
if let Some(query) = samples.poll_query(now_ms) { /* send it */ }
```

`ww_stream::tx::Counted` is the same for [[counted streams]], without a store:

- `head(units, t)` returns the [[head|stream head]] of the next event, or `None` while no host has the [[stream]] open: the units count as
  lost.
- `lost(units)` counts drops.
- `unsent(&head)` turns an event that couldn't be sent into lost units.

## Which stream goes next

With several [[streams]], `ww_stream::sched::Scheduler` decides:

1. By priority class: `High`, `Normal`, `Low`. The device sets it, not the API.
2. Within a class, the live run before the [[backfill]] run.
3. Round-robin between streams of one class, up to a byte budget per turn so that [[requests]] are read in between.

A device puts its log stream above a bulk ADC stream, a logger the other way round. Plain streams write directly and
are not scheduled: data that needs a priority is counted or reliable.

## The host's receiver

On the host, [`Receiver`] takes each [[event]]'s [[head|stream head]] (`on_item`) and returns a `Verdict`:

- accept, with the gaps before it, each with its run, position, size and cause: `Device`, `Link`, `Store` or `Host`;
- duplicate, already had, late or out of order.

`poll(now_ms)` returns the next `Ack` or `Resend` to send. It runs in the [[client]]'s event loop behind every
`PositionedStream`, see [Counted and reliable streams on the host](../advanced/lossless_host.md).

## The `ww_stream` crate

The crate is `no_std` and sans-IO. Generated code, or a test, feeds the state machines what arrived and sends what they
return, and passes the time in milliseconds where timing matters. The wire types live in `ww_client_server::stream`.

| Module     | What                                                                          | Used by |
|------------|-------------------------------------------------------------------------------|---------|
| `tx`       | `Counted`, `Reliable`: sender state machines (runs, credit, go-back-N, sessions) | device  |
| `rx`       | `Receiver`: in order per run, gaps by cause, duplicates, `Ack` timing         | host    |
| `store`    | `StreamStore`, `RamRing`                                                      | device  |
| `sched`    | `Scheduler`: which stream sends next, by priority                             | device  |
| `counters` | `StreamCnt` (`cnt` instance counters with the `cnt` feature), `TxStats`       | device  |

The protocol is tested with a seeded simulation of a lossy, duplicating and reordering link, with reconnects and
resumes: [`crates/protocol/ww_stream/src/tests/sim.rs`]. `SIM_SEEDS=20000` runs more seeds.
