---
level: advanced
---

# Large messages and result sets

Every message on a link has a limit. This page explains where the limit comes from, what happens at it, and how to
return results that grow with the data.

## The link's limit

Each side says the longest message it takes during link setup:

- The device's limit is `dev_max_message_len` in its `DeviceInfo`. On `ww_device` it is the size of the receive buffer
  (`MessageRx::max_message_len`).
- The host's limit is `ClientConfig::max_message_len`, 16 KiB by default (`DEFAULT_MAX_MESSAGE_LEN`). It is sent in
  `LinkSetup`, and the [[transport]] sizes its receive buffers for it.

The link's limit is the smaller of the two, and it holds both ways:

```rust
--8<-- "tests/large_messages/src/lib.rs:limit"
```

On the host, `DeviceApiInfo::message_limit()` gives a `MessageLimit` with both limits, `agreed()` and `set_by()`. On
the device, it is `DeviceLink::agreed_max_message_len`.

A [[hub]] carries messages on a link of its own to the device, with its own limit. A [[client]] that asks for more
through a hub is still bound by that link.

## Over the limit

Nothing over the limit is sent, and the call fails at once instead of waiting for its timeout:

- The host refuses a [[request]] over the limit before it sends it.
- The device refuses a reply over the limit, and answers with `ResponseSerFailed` at `err_seq::REPLY_OVER_LIMIT`.

Both reach the caller as `Error::MessageTooBig`. Its text names both numbers and the side that set the limit:

```text
reply is over the link's message limit of 16384 bytes, set by the host (device 65536 from its DeviceInfo, host 16384 from ClientConfig::max_message_len)
```

Through a [[local trait]] ([errors](../advanced/call_context.md#errors)) the same error is `ErrorKind::MessageTooBig` (and `CallError::MessageTooBig`), which carries the numbers. `error.too_big()` gives which message it was (`MessageKind::Request` or `Reply`), its length when known and the link's limit, as `Bytes<u32>`. The test checks both forms:

```rust
--8<-- "tests/large_messages/src/lib.rs:over_limit"
```

Raise the smaller limit, or better, stop sending the result as one message, see [Result sets](#result-sets).

## Replies longer than the scratch buffer

A `no_alloc` [[server]] writes a reply into the fixed `scratch` buffer given to `ww_device::Server`, so that buffer also
limits its replies. The server answers a reply that doesn't fit with `ResponseSerFailed`.

A `no_alloc = false` server writes a [[handler]]'s [[owned]] value into a growable buffer first:

- A value that fits is copied into `scratch` and goes out as usual.
- A longer one goes out from the growable buffer as a whole [[event]], up to the link's limit, without a copy into
  `scratch`. So `scratch` can stay small while the link's limit is large.

This covers [[method]] returns, [[property]] reads and the deferred `<method>_send_return`, which also answers the call with
the over-limit error when the [[sink]] refuses the reply. Three cases stay bound by a fixed buffer:

- An item of a [multi request](multi_requests.md) goes into the one reply the [[request]] shares, in `scratch`.
- An [[event]] a handler sends through `cx` goes through `event_scratch`, sent on whenever the next one doesn't fit
  (`EventBuffer::serve`), so each has to fit there. A deferred reply longer than `event_scratch` is kept on the heap
  until it is sent, and one sent later through `Server::sink()` isn't bound by it.
- A [[stream]] item goes through `event_scratch`, as it does in a `no_alloc` server.

## Result sets

A result that grows with the data doesn't belong in one reply, whatever the limit is. A big message holds up every
other call on the [[connection]] while it is sent, and the limit is hit one day in production. There are two idioms for
it, and both keep each message small.

### A stream of rows

A [stream function](streams.md#stream-functions) takes the query as arguments, and each item is one row:

```rust
--8<-- "tests/large_messages_api/src/lib.rs:archive"
```

The device sends the rows after the open is answered, then closes the stream:

```rust
--8<-- "tests/large_messages/src/lib.rs:send_rows"
```

On the host, the end of the result is the end of the [[stream]]. A plain `Stream` shows the device's `Close` to
`recv_any()` as `Sideband(Close)`. The [[local trait]] ([in process](../advanced/in_process.md)) maps the stream form to
an `ItemStream`, which ends there. A local implementation and the [[client]] then look the same to a call site:

```rust
--8<-- "tests/large_messages/src/lib.rs:scan_all"
```

A plain stream doesn't promise delivery: a lost row is gone unnoticed, and the host drops items beyond
`ClientConfig::stream_queue_bytes`. A result that must arrive whole goes in pages, or in a [[counted stream]] or
[[reliable stream]] ([streams that lose nothing](../advanced/lossless.md)).

### Pages with a cursor

A [[method]] takes a cursor and answers with a page and the next cursor. The `page` method of the test API is the last one of the trait above, and its result is this struct:

```rust
--8<-- "tests/large_messages_api/src/lib.rs:page"
```

The host calls it until `next` is `None`:

```rust
--8<-- "tests/large_messages/src/lib.rs:page_all"
```

Each page is an ordinary reply, so calls from other tasks run between pages. A cursor costs the device nothing
between calls and needs no open [[stream]]. That fits a device that serves many hosts or loses its link. Pick a page
length well under the link's limit.

`tests/large_messages` has all of this in working code. It sends a long reply through each path, hits both
over-limit errors, and returns 10 000 rows as a stream and as pages. One generic call site runs on the [[client]] and
on a local implementation.

## Keeping an eye on version skew

A long-running [[server]] sees [[clients]] of different ages. A client built against an older API may ask for what no
longer fits. `DeviceLink` keeps who is connected for each session:

- `peer_version()` gives the user API version the host connected with (`PeerVersion`).
- `peer_meta()` gives the program, its `app_version`, the user and the host, as the host said in link setup.

## Where to go next

[Optional items](optional_items.md), the next page, lets a firmware leave items of its API out.
