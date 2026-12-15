---
level: advanced
---

# Batching streams

A [[stream]] sends each item in an [[event]] of its own. For a few items a second that is fine. For thousands of small
items, the event [[heads]] cost more than the items: a reading of four bytes with a head of several more.

A batched
stream collects its items on the device and sends a [[batch]] of them in one event, as one compressed
[`Series`](../serdes/series.md). The head is paid once per batch. The series stores each item as its change from
the one before, which is often a few bits.

Batching is the same mechanism that sends [every sample](every_sample.md) of an [[observed]] [[property]], applied to a
stream. Nothing changes for the host program. It still receives the items one by one, each with its own position and
time, or a whole batch at once when it prefers. This chapter declares batched streams, feeds them on the device, and
reads them on the host.

The chapter's API is the test crate `streams_batched_api` in [`tests/streams_batched_api/src/lib.rs`], and its
device and host are in [`tests/streams_batched/src/lib.rs`].

## Declaring a batched stream

`#[batched]` next to a [[stream]]'s other attributes turns batching on. It works for plain, counted and
[reliable](lossless.md) streams:

```rust
--8<-- "tests/streams_batched_api/src/lib.rs:api"
```

By default a batched stream is [[timed]]: each item gets the device's time when it was pushed, and the item travels as a
`Timed<Sample>`. The time is a `DeviceMicros<u32>`, microseconds since the device started, which wraps every 71.6
minutes. `batched(untimed)` leaves the time out, for an item that carries its own position, such as a frame number.
`batched(time = ..)` picks another [time point](../std_library/time_points.md#which-time-point). `slow` above is timed in milliseconds in a `u16`, which suits a stream with another resolution, or one that is quiet
for longer than half the wrap.

The item type needs `series` in its `#[derive_shrink_wrap(..)]`, so that its items can be stored and encoded column
by column. A type without a bound on its size, such as a string or a byte list, can't be batched. The derive refuses
it at compile time.

## The device side

The [[stream]]'s state, what the `stream_<name>()` [[handler]] returns, becomes a `Batched<Sink, Item, N>`. `Sink` is the
state an unbatched stream would have: `Plain`, `Counted` or `Reliable<Store>`. `N` is the number of items per [[batch]],
the [[server]]'s own [[constant]] and not part of the API:

```rust
--8<-- "tests/streams_batched/src/lib.rs:fields"
```

`Batched::new` takes the [[sink]] and the policy that picks how the series is compressed:

```rust
--8<-- "tests/streams_batched/src/lib.rs:new"
```

The device pushes items through the stream's serializer. `<name>_push(stream, item, t)` takes one item and its time,
`<name>_push_many(stream, t0, dt, items)` a block of regularly sampled items, item `i` at `t0 + i * dt`.
`frames_push` takes no time, since `frames` is untimed:

```rust
--8<-- "tests/streams_batched/src/lib.rs:push"
```

A push copies the item's fields and does two atomic operations. It takes no lock, so an interrupt can push. It
returns a `Seal`: whether this push sealed a batch, and whether an item was lost.

The [[event]] loop sends sealed batches with `poll_streams`. A batched server calls it with one more argument, a
`Scratch` where `poll_streams` rebuilds a batch while it encodes it:

```rust
--8<-- "tests/streams_batched/src/lib.rs:poll"
```

One `Scratch` serves every batched stream of a server, as big as the biggest batch. When a stream closes, its close
handler can call `batcher.flush()` to send a half-full batch at once instead of waiting for it to age.

## The host side

Opening a batched [[stream]] is like opening any other, with one more setting. `max_age` is how long an item may wait
on the device before its [[batch]] goes out. The device clamps it to its limits and answers with what it granted:

```rust
--8<-- "tests/streams_batched/src/lib.rs:open"
```

Items then come one at a time from `recv()` and `recv_event()`, exactly as from an unbatched stream. Each has its own
position and its time, unwrapped across the device clock's wraps. A host that handles many items prefers a whole
batch at once:

```rust
--8<-- "tests/streams_batched/src/lib.rs:recv_batch"
```

`recv_batch()` returns the position of the first item and the items, oldest first. A batch taken in part, after a
`recv()` of its first items, returns the rest. The [[dynamic client]] and Python have the same two ways, Python with
numpy columns ([Streams from Python](python_streams.md)), and `ww stream PATH --batches` prints whole batches.

A program on the host that serves the API from its [[local trait]] batches the same way: the trait gives one item at
a time, and the [[server]] generated from it packs them into batches ([Batched streams](serve_trait.md#batched-streams)).
A request by path gives the items one by one, whichever side serves them.

## Changing a stream to batched

Adding or removing `batched`, or switching between [[timed]] and untimed, changes the [[stream]]'s item type on the wire:
one `Series` per [[event]] instead of one item. That breaks the [[API crate]] as any change of an item type does
([the rules](../evolution/rules_api.md#streams-and-properties)). The [[batch]] size `N` is the device's own and not in the API, so changing it
is never a break.

## Where to go next

- [Inside batching](batching_inside.md): how a [[batch]] is sealed, stored and encoded, and what it costs a
  microcontroller.
- [Running totals](totals.md): small changes many times a second, over a [[sink]] that may lose some.
