---
level: advanced
---

# The device side

A counted or [[reliable stream]] keeps state on the device. That state is the counters that number its units, and,
for a reliable [[stream]], a store of what the host hasn't confirmed yet. This page shows where that state lives, how
the analyzer sends into each kind of stream, and what its [[event]] loop adds. The code is the simulated analyzer,
[`examples/capture/src/device.rs`].

## The streams feature

Counted and [[reliable streams]] need the `streams` feature of `ww_client_server` and of `ww_stream`. Hosts have it
through `std`, as the simulated analyzer does. A firmware built with `default-features = false` turns it on in
both:

```toml
ww_client_server = { version = "..", default-features = false, features = ["streams"] }
ww_stream = { version = "..", default-features = false, features = ["streams"] }
```

Without it, a [[server]] with such a stream stops with a compile error that names the stream and the feature. A firmware
with only plain [[streams]] leaves it off, and saves the flash and cycles that
[what streams cost](../nomicon/stream_cost.md) measures.

## The state of each stream

Each [[stream]]'s state is a field of the [[server]] struct. The analyzer has one of each kind, and a counter for session
numbers:

```rust
--8<-- "examples/capture/src/device.rs:state"
```

A [`ww_stream::tx::Counted`] only numbers what it sends and counts what it drops. A [`ww_stream::tx::Reliable`] also owns a store, here a
[`RamRing`] of 8 KiB in RAM. A firmware picks the [[stream store]] per stream. `PersistentRamRing` survives a soft reset,
and `LogStore` keeps data on an SD card or flash across power cuts ([Stream stores](../nomicon/stream_stores.md)). Stores
are async, so a [[reliable stream]] needs an async server (`use_async = true`).

## The handlers

Besides the open and close [[handlers]] every [[stream]] has, a counted or [[reliable stream]] needs `stream_<name>()`, which
hands its state to the generated code. The [[server]] needs one `new_stream_session()`, which numbers a new
[[stream session]] each time a host opens such a stream. The analyzer's handlers for `samples`:

```rust
--8<-- "examples/capture/src/device.rs:samples"
```

The open handler `samples` checks the configuration and answers with the rate. The generated code then starts a new
session on the state that `stream_samples` returns. `stream_<name>()` may return anything that dereferences to the
state, such as a mutex guard when a producer task shares it. `ww api scaffold` prints these handlers for any API
([Streams in depth](../api/streams.md#device-side)).

A session number should never repeat across reboots, or a host's old [[cursor]] could match a new session. A firmware
puts a boot counter into the high bits; the simulation, which never reboots, only counts.

## Sending into a counted stream

The generated `stream_data_ser()` has a `<name>_send` for each [[counted stream]]. It takes the [[stream]]'s state,
the item and its number of units. It also takes the device time of its first unit if there is one, and where to
send. The analyzer sends the
edges of a burst from the `record` [[handler]]:

```rust
--8<-- "examples/capture/src/device.rs:edges"
```

A counted stream sends right away. While no host has the stream open, `edges_send` doesn't send, and counts the units
as lost instead. A producer that drops data on its own, here every edge past the eighth of a burst, reports it with
`lost(units)`. Either way the host learns of the loss with the next item that reaches it, as a [[gap]] at the right
position.

A synchronous [[server]] sends with `<name>_send_blocking` instead.

## Pushing into a reliable stream

A [[reliable stream]]'s producer never waits for the link. `<name>_push` serializes the item into the store, and the
[[event]] loop sends it from there. The analyzer pushes each block of a burst:

```rust
--8<-- "examples/capture/src/device.rs:record"
```

`buf` is room for one serialized item on its way into the store. When the store is full, the push returns
`Ok(Pushed::Lost)` and counts the units, which the host sees as a [[gap]] of cause `Device`. A push returns an error
only when the item doesn't fit `buf`, or when the store itself fails, such as a flash write. The analyzer answers both
with a fault.

A reliable stream only stores while it has a session: from the first time a host opens it. A data logger that records
before any host connects starts a session at boot, with `start_session(new_stream_session())`. With a store that
survives reboots, `continue_stored_session()` goes on with the session the store holds.

## The event loop

The generated `poll_streams` sends what the stores hold. The analyzer calls it from its [[event]] loop, with the time
now, room for the largest item, and a budget of bytes per turn:

```rust
--8<-- "examples/capture/src/device.rs:poll"
```

`poll_streams` sends the newest items first and a backlog after them, within the budget, by each [[stream]]'s priority.
It also asks a host that went silent where it is. The host's acknowledgements and [[requests]] to resend reach the store
through the generated [[dispatcher]], with no code of the firmware's.

What the firmware does do is tell the streams when the link goes down:

```rust
--8<-- "examples/capture/src/device.rs:serve"
```

A detached stream sends nothing. A reliable stream keeps its data for the host's resume, and a [[counted stream]] counts
what it would have sent. With several [[reliable streams]], `Reliable::new(store).priority(..)` puts one before the
others ([Stream protocol](../nomicon/stream_sending.md#sending-producers-the-event-loop-and-priorities)).

## Where to go next

- [Reading on the host](lossless_host.md) receives these [[streams]].
- [Stream stores](../nomicon/stream_stores.md) covers the [[stream stores]] and what happens when one is full.
