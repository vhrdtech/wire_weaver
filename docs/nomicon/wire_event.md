---
level: nomicon
---

# Events and errors

A [[server]] answers a [[request]] with an [[event]], and sends events by itself for [[streams]] and [[observed]] [[properties]]. An
event has a number and either a kind or an error:

```rust
--8<-- "crates/protocol/ww_client_server/src/lib.rs:event"
```

`seq` is the request's number, or 0 for an event nobody asked for. `result` is a `Result`, so the first bit after
`seq` says whether a kind or an error follows.

## What an event can be

| # | `EventKind` | Sent |
|--:|---|---|
| 0 | `Value` | As the answer to a call or a read: the serialized return value or property. Also answers the multi requests, an `Introspect`, an `Observe` and a `StreamOpen`. |
| 1 | `Written` | As the answer to a write. |
| 2 | `StreamData` | When a plain stream or property has an update: its path and data. |
| 3 | `StreamSideband` | For a stream's flow control and close. |
| 4 | `StreamItem` | For an item of a counted or reliable stream, with a head that says where it sits, see [Stream events](wire_stream_events.md). |
| 5 | `PropertyUpdate` | For the observed properties of one trait level, see [Observe messages](wire_stream_events.md#observed-properties). |

## A call and its reply

The reply to the call on [the previous page](wire_request.md#a-call-byte-by-byte) is 6 bytes:

```bits
--8<-- "docs/generated/protocol/call_reply_bits.txt"
```

The `Ok` bit and the kind's nibble are far apart: after a bit, the next [[discriminant]] starts at a nibble, so three
bits are padding. The return value is the whole rest of the [[event]], 300005 as a `u32`.

## A property write and a read

A [[property]] is read with `Read` and written with `Write`. The thermometer's property is not needed here: the same
test crate has a property `plain: u8` at [[resource]] 5.

```bits
--8<-- "docs/generated/protocol/write_request_bits.txt"
```

The [[server]] confirms with an [[event]] that has no data:

```bits
--8<-- "docs/generated/protocol/write_reply_bits.txt"
```

A read has no data in the [[request]], and the reply holds the value:

```bits
--8<-- "docs/generated/protocol/read_request_bits.txt"
```

```bits
--8<-- "docs/generated/protocol/read_reply_bits.txt"
```

A write with a `seq` of 0 is not answered. A read with a `seq` of 0 is an error, as there would be nobody to send
the value to: the server answers `ReadPropertyWithSeqZero`.

## Errors

An error is a struct of `err_seq` and a kind. `err_seq` names the place in the generated [[server]] that raised it.
These places are numbered the same in every server, so a report from the field points at one line of generated code.
[Where an error came from](../api/errors.md#where-on-the-device-an-error-came-from) lists the numbering.

`ErrorKind` has one variant for each thing that can go wrong while a [[request]] is handled:

- A path that doesn't exist, a bad index of a [[resource]] array, a request kind that makes no sense for the resource.
- Arguments, a path or a [[property]] value that didn't decode.
- `Unimplemented`, for an [optional item](../api/optional_items.md) the device leaves out.
- `TraitNotFound`, for a global path to a trait the device doesn't serve in a compatible version.
- `UserBytes` and `UserStr`, an API's own error, forwarded as it is.
- The session errors of [[streams]], and `Common`, the [[common error]]s every API shares.
- `Overloaded`, `Denied`, `DeadlineExceeded`, `Cancelled`, `Internal` and `Unavailable`.

## Building an event while its payload is written

The generated [[server]] often doesn't know which variant it builds until the payload is partly written: a call may
fail while it serializes its answer. `EventBuilder`, `EventKindBuilder` and `ErrorBuilder` reserve the place of the
`Ok` bit and the [[discriminant]] first, with `BufWriter::save_state`, and patch them in afterwards. It is the same
[discriminant patching](../serdes/showcase_borrow.md#choosing-the-variant-after-the-payload) as elsewhere in the
[[wire format]]. The crate's tests check that the result is byte for byte the same as building the value first and
calling `to_ww_bytes()`.

## Sizes known at compile time

For a given path and argument type, `max_len::call_request` and `value_event` compute the largest a [[request]] or
[[event]] can get, or `None` when something in them has no bound. They back the generated
`<METHOD>_REQUEST_MAX_LEN` and `<METHOD>_RESPONSE_MAX_LEN` constants, which a firmware uses to size its buffers
ahead of time. A generated client counts every request with the same functions, see
[Requests without a client](../advanced/bounded_values.md#requests-without-a-client).

## Why the layout is so small

`PathKind`, `RequestKind` and `EventKind` are `final_structure` with a one-nibble [[discriminant]]. A message is always
the last thing written in a packet, so a discriminant never needs a length of its own. `StreamSideband` and
`ErrorKind` pick a width, a nibble or a byte, by how many variants they have and how often each is sent.

The protocol has a version of its own, built with `wire_weaver::full_version!()` like every `#[ww_trait]`'s. Both
sides exchange and check it when a link is set up, independently of the version of any user API.
