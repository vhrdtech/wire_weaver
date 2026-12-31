---
level: nomicon
---

# The request

Every generated [[server]] and [[client]] speaks one protocol underneath a device's own API, provided by the crate
`ww_client_server`. It is "an API for an API": a [[request]] and [[event]] pair that addresses a [[resource]]. The pair carries a
[[method]]'s arguments or return value as opaque bytes, and leaves their meaning to the code generated for the API.
This chapter shows what a call, a [[property]] write and a [[stream]] item look like on the wire. It stops at the
message: how messages are packed into packets is the chapter on [the framer](framer_head.md).

The crate is `no_std` by default for firmware (`default-features = false`) and is mostly used by generated code.
A few of its types, such as `StreamCursor` and `SinkCredit`, are meant for user code too.

```toml title="sketch: Cargo.toml of a firmware"
[dependencies]
ww_client_server = { version = "0.3", default-features = false }
```

## What a request holds

A [[request]] is a struct of five fields:

```rust
--8<-- "crates/protocol/ww_client_server/src/lib.rs:request"
```

| Field | What it says |
|---|---|
| `seq` | The request's number. The reply carries the same one, so a client matches them. 0 means no answer is expected. |
| `priority` | How soon the request and its reply go out, 0 to 7. 2 is the default, 4 and up are sent at once instead of waiting for other messages to join. |
| `context` | A trace and the time budget left, only for a server that announced it reads one. A firmware reads one flag bit here, always `false`. |
| `path_kind` | Which resource the request is for, see [Paths and request kinds](wire_paths.md). |
| `kind` | What to do with it: call, read, write, and so on. |

## A call, byte by byte

The test crate `dispatch_golden` holds a corpus of [[requests]] and the replies a [[server]] gives. One of its cases is a
call of `with_args(a: u8, b: u16) -> u32` with `a` = 5 and `b` = 300. The request, 7 bytes, is below. Its bytes come
from a real run, and the same case is checked against the [[dispatcher]]'s [[golden bytes]].

```bits
--8<-- "docs/generated/protocol/call_request_bits.txt"
```

Read it from the top:

- `seq` takes one byte while it is 127 or less.
- `priority`, the `context` flag and the path kind's [[discriminant]] share the second byte.
- The path is a list of [[resource]] indices, one nibble each while an index is 7 or less. This call goes to resource 1.
- The request kind, `Call`, takes the next nibble. The arguments follow, serialized like any [[ShrinkWrap]] struct.
- The path's length, 1, sits in the last nibble. Lengths go to the back of a message, as
  [the introduction to the wire format](../intro/wire_format.md) explains. A reader then finds the path without
  knowing where the arguments end.

The reply is on [the next pages](wire_event.md#a-call-and-its-reply).

## The sequence number is filled in last

A [[client]] serializes a [[request]] with `seq` set to 0, which takes 5 bytes, and puts the real number in right before it
sends. `Request::set_seq` writes the number into the padded bytes and returns the slice that starts at its shortest
form. A client therefore builds a request once and numbers it when a [[connection]] is free. `Request::peek_seq` and
`peek_priority` read the two without decoding the rest.

The smallest requests are 3 bytes: a `seq` of 127 or less, an empty path, a kind without data. A call with one
byte of arguments to a [[resource]] on the first level is 4 bytes.
