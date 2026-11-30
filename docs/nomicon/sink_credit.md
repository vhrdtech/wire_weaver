---
level: nomicon
---

# Credit sinks

A plain [[sink]], see [Streams](../api/streams.md#sinks), sends what the host writes and hopes the device keeps up. A
[[credit sink]] lets the device say how much it can take, and resends what a lossy link lost. It is for bulk
transfers into a device over slow or lossy links, such as:

- a firmware [[update plan]] streamed into a single-bank MCU that stalls on every flash write;
- bytes for a UART bridge;
- frames for a CAN transmitter.

## Declaring one

A [[sink]] marked `#[credit]` gets flow control and acknowledgements built in. The test API has a bulk byte sink, typed
values, an array of [[credit sinks]], a plain sink for comparison, and bounded chunks:

```rust
--8<-- "tests/credit_sink_api/src/lib.rs:sinks"
```

Turning a plain sink into a credit sink is an API break: its writes change.

## Credit is in bytes

The device grants the host credit in bytes: the bytes of the [[sink]]'s items. One item is the serialized value of one
write, as sent. The host sends an item only when all of it fits into the credit left, and never splits one. Out of
credit, `send()` waits, `send_blocking()` blocks and `try_send()` returns `Ok(false)`. The host never outruns the
device's receive buffer, however slow the device or fast the link.

Positions count units, which the host names for each item:

- one per value by default;
- the bytes of the payload on a byte sink (`[u8]`, a UART's tx);
- what `send_units(value, units)` says, at least one.

So the device's position, its `have`, means something to user code on both sides: bytes on the line, samples,
segments. Credit stays in bytes, positions in units.

## The host names the session

Every open is a `StreamOpen` with the host's session and position. `open()` and the first `send()` take a new random
session at 0. User code can instead pick one with `open_session(session)`, from a hash of the data for example.

The device keeps a session it is in. An open of the same session, a repeated or late one or a reconnect, changes
nothing and answers where the device is. Any other session starts at 0.

## Why bytes and not values

What runs out on a device is RAM: the bytes of its receive buffer. Counting values, one slot per write, would make the
device size every slot for the largest value. A buffer that holds sixteen 1 KiB pieces would then also hold only
sixteen 20-byte ones. Counting bytes, the same buffer holds as many items as fit.

## The largest item

The host never splits an item, so there is one rule. The device must always be able to grant at least its largest item,
or the host could never send it. Three things keep a transfer from getting stuck.

1. **The buffer holds the largest item.** The generated `<SINK>_MAX_ITEM_BYTES: Option<u32>` on the level's [[stream]]
   serializer is the largest item, from the type's `MAX_SIZE`. `MaxLen<RefVec<'i, u8>, N>` gives `N`, and a type
   without an upper bound (`[u8]`) gives `None`. [`SinkCredit::sized_for`] checks it as a compile error in a `const`,
   and `try_sized_for()` returns an error for a size known at run time. For an unbounded type the host checks: a value
   bigger than the device's buffer fails `send()` with `StreamError::ItemTooBig` instead of waiting forever.
2. **A re-grant lets the largest item in.** The device re-grants once it freed `threshold` bytes, half the buffer by
   default. `sized_for` caps the threshold at `buffer - largest item + 1`, so a host waiting for room for a big item
   gets it with the next grant. With an unbounded type, set the threshold that way yourself with `with_threshold`, or a
   waiting host learns of the room only from its next `Query`.
3. **The device consumes without waiting for more.** A device that fills a flash page writes it out once the largest
   item no longer fits. The host can't send the next item before that.

## The window

A buffer is at most 64 MiB, `ww_stream::sink::MAX_WINDOW`. `sized_for` doesn't compile with a larger one, and
`try_sized_for` and `set_capacity` return `SinkCreditError::BufferTooLarge`. That keeps positions on the wire short and
unambiguous, see [Positions wrap](sink_positions.md). The host also keeps at most `MAX_WINDOW` units in flight, and
refuses an item of more. A session itself has no size limit.
