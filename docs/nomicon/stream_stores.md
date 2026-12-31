---
level: nomicon
---

# Stream stores

A [[reliable stream]] keeps every [[event]] it sends until the host acknowledges it. It can then send the event again
after a loss, and send the backlog after a reconnect. Where it keeps them is a [[stream store]]: the `S` of the
[[stream]]'s `ww_stream::tx::Reliable<S>`. [Pushing into a reliable stream](../advanced/lossless_device.md#pushing-into-a-reliable-stream)
shows it.

The device picks the store for each stream, and the API does not change with it. The same stream can keep 256 KB in RAM
on one device and 32 GB on an SD card on another.

| Store | Where | Survives | Feature |
|---|---|---|---|
| `RamRing<N>` | `N` bytes of RAM | A reconnect of the host. | Always there. |
| `PersistentRamRing<N>` | `N` bytes of `.uninit` RAM | A soft reset (a fault, then a reset), not a power cut. | `persistent-ram` |
| `LogStore<M, BUF>` | An SD card or NOR flash | A reboot and a power cut. | `log-store`, with `sdmmc` or `nor-flash` |

All three keep events as they go on the wire, [[head|stream head]] included, so a resent event is bit-identical to the first send. The
pages that follow cover [the RAM ring](stream_stores.md#the-ram-ring), [the persistent RAM ring](stream_persistent_ram.md)
and [the log on a card or flash](stream_log_store.md).

## When a store is full

A full store does what its `FullPolicy` says:

- **`DropNewest`**, the default, refuses the new [[event]] with `PushError::Full`. The sender counts its units as lost and
  reports them in the next event's `lost`. What is kept stays contiguous.
- **`DropOldest`** forgets the oldest events to make room, so the store is a ring of the most recent data. It counts
  their units in `StoreState::dropped_units`.

Either way the host learns exactly how much is missing and where. This is a ring of 256 bytes under each policy, with ten
events of ten units pushed into it, as the test [`examples/capture/tests/it/stores.rs`] runs it:

```text
--8<-- "docs/generated/stores/full_policy.txt"
```

With `DropNewest` the store keeps events 0 to 3 and refuses six. With `DropOldest` it keeps the newest events, from
position 60, and has forgotten 60 units. The host's gap says the same in both cases: the units are missing.

## The RAM ring

`RamRing<N>` is `N` bytes in RAM, a ring. Each [[event]] takes its item, its encoded [[head|stream head]] and 21 bytes
(`RECORD_OVERHEAD`). The ring is built in a `static` so that it never travels over the stack:

```rust
--8<-- "examples/capture/tests/it/stores.rs:ram_ring"
```

## Your own store

Any storage can hold a [[reliable stream]] by implementing `StreamStore`. For a block device, implementing `LogMedium` for
`LogStore` is usually less work.

```rust
--8<-- "crates/protocol/ww_stream/src/store/mod.rs:stream_store"
```

A full store either refuses the push with `PushError::Full`, or forgets its oldest [[events]] and moves `state().oldest` on,
counting their units in `dropped_units`.
