---
level: nomicon
---

# Opening a stream and its event heads

This page is the wire side of [counted and reliable streams](../advanced/lossless.md). It shows how a [[stream]] opens
and closes, and how the [[head|stream head]] of each [[event]] tells the host where it stands. The messages are types of `ww_client_server`;
[Requests and events](wire_request.md) lists them.

## Opening and closing

Opening a [[stream]] is a `RequestKind::StreamOpen { resume, args }` [[request]]. The device answers with a
`StreamOpened`, which holds the session and the positions and is empty for a plain stream, followed by the stream
function's result. Closing is a `StreamSideband::Close` request from the host, or a `Close` [[event]] from the device when
the stream ends on its own.

## The head

A counted or [[reliable stream]] sends `EventKind::StreamItem` instead of `StreamData`. Its [[head|stream head]] says where the [[event]]'s
units sit in the [[stream session]]:

```rust
--8<-- "crates/protocol/ww_client_server/src/stream.rs:head"
```

A host turns a run of heads into "what did I just lose": the next head's `pos` is `pos + units` of this one plus its
own `lost`. A jump that `lost` doesn't explain was lost on the link, and a `pos` below the expected one is a
duplicate.

## The head's bytes

The [[head|stream head]] is laid out by hand, so that its four flags share the first byte with the length of `pos`:

```text
 byte 0:  L T X U n n n p      L, T, X, U: lost, t, ext, units follow (units only when not 1)
                               nnn: bytes of pos after this one (0..7), p: the top bit of pos
 then:    n bytes of pos (1 + 8n bits in all, big endian)
          units: UVlq64             if U
          lost:  UVlq64             if L
          t:     ww_si::Second      if T (starts on a byte, so its prefix and type tag share one byte)
          ext:   HeadExt            if X (unsized: fields can be appended later)
```

Take the [[event]] at `pos` 2^33 with 3 units, 7 units lost before it and a device time of `0x12345678` µs. Its head,
from [`tests/book_protocol/src/lib.rs:head`], takes 13 bytes:

```bits
--8<-- "docs/generated/protocol/stream_head_bits.txt"
```

With the event header and a one-element path, 17 bytes come before the item's data.

## What the head costs

`pos` takes the bytes it needs: 1 bit in the first byte, then up to 7 more bytes.

| `pos` below                                  | 2 | 512 | 128 Ki | 32 Mi | 8 Gi | 2 Ti | 512 Ti | 2⁵⁷ |
|----------------------------------------------|---|-----|--------|-------|------|------|--------|-----|
| Head bytes (one unit, no `lost`, `t`, `ext`) | 1 | 2   | 3      | 4     | 5    | 6    | 7      | 8   |

- `units`, when not 1, and `lost` add 1 byte each below 128, 2 below 16 Ki, and so on.
- `t` as `Second { Micro, U32 }` adds 5 bytes, as `U64` 9.
- A [[stream]] of single items pays nothing for `units`, a byte stream 1 to 2 bytes.
- A position of 2⁵⁷ or more is a serialization error.

A `StreamData` [[event]] costs 3 to 5 bytes of header and path before its data. A long-running [[counted stream]] with a
timestamp pays about 15 bytes per event: 3 % of a 512-byte item, 1 % of 1.5 KiB. Send small items in chunks, an item
of type `MaxLen<RefVec<'i, Record>, N>` counted in records, not one event per record.
