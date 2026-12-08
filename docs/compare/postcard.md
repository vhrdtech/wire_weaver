---
level: basic
---

# WireWeaver and postcard-rpc

postcard is a compact [[wire format]] for Rust's serde, and postcard-rpc builds a remote procedure call layer on it for
microcontrollers. Both are written in Rust, run in `no_std` firmware and talk to a host over USB, as WireWeaver does. Of
the frameworks in this section, they are the nearest to WireWeaver in language, target and [[transport]]. They differ
most in what happens when a type changes.

## What each one is

postcard encodes any type that implements serde's `Serialize`, with no field names and no type tags. Integers wider than
a byte are variable-length, and the fields of a struct follow each other in order. The format is stable: a change to the
bytes of any value would need a new major version of its specification.

postcard-rpc adds endpoints and topics. An endpoint is a request type and a response type under a path, and each request
gets one response. A topic is a one-way message under a path, sent in either direction. Each message starts with a key,
a hash of its path and its schema, and the device answers an unknown key with an error.

A WireWeaver API is a Rust trait with [[method]], [[property]], [[stream]] and [[sink]] items. One macro generates the
device's [[server]] and the host's [[client]] from it, and [[ShrinkWrap]] encodes the values.

## Side by side

| | postcard and postcard-rpc | WireWeaver |
|---|---|---|
| Definition | Types with serde derives, endpoints and topics declared with macros | A Rust trait and Rust types |
| What an API holds | Endpoints (request and response) and topics (one-way, either direction) | Methods, properties with get, set and observe, streams and sinks |
| Encoding | serde's data model in order, variable-length integers | ShrinkWrap: bits packed, lengths as 4-bit nibbles at the back |
| Adding a field | Changes the bytes; keeping revisions compatible is up to the user | Append it with a default; old readers skip it, new readers fill it in |
| Naming a call | A key of 1 to 8 bytes, hashed from path and schema | A path of indices into the trait's tree |
| Changed types | Any change gives a new key; the old one is answered `UnknownKey` | Compatible changes keep working; [[wire version]] lines are checked at connection |
| Device transports | USB through embassy-usb, a UART with COBS framing | USB, RTT, UDP, WebSocket |
| Host client | Rust, async with tokio | Rust (async, blocking or promise), the `ww` tool, Python |
| Introspection | Standard endpoints report every type, endpoint and topic | Optional: the device keeps its [[introspection]] data in flash and sends it on request, with docs and units |
| Firmware | `no_std`, no allocator; strings and bytes borrowed from the buffer | `no_std`, no allocator; strings and lists read in place |
| Version | postcard 1.2, postcard-rpc 0.12 | 0.6, before 1.0 |

## When a type changes

postcard writes the fields of a struct one after another, with nothing between them. A new field at the end of a message
is ignored by an old reader, because postcard leaves trailing bytes unread. A new reader fails on an old, shorter
message, and a field in the middle breaks both. The specification says so directly: users who need compatible revisions
of a schema must keep them compatible themselves.

postcard-rpc catches a mismatch instead of misreading it. The key of each endpoint covers the names and types of its
schema, so a changed schema gets a new key. An old host then gets `UnknownKey` for the changed endpoint. Its other
endpoints keep working. A compatible change, such as an added enum variant, also changes the key, so the endpoint stops
working for old hosts as well.

WireWeaver makes most changes compatible by default. A struct is [[evolvable]] unless it is marked otherwise, and it
stores its size. An old reader skips the fields it does not know. A new reader takes defaults for the fields an old
writer did not send.

The cost is a length per nested struct, often a single 4-bit nibble. The `ww api check` command compares the API with
its saved [[snapshot]] and names the version bump each change needs. [Versions](../evolution/versions.md) explains the
rules.

## Sizes

The `examples/compare_wire_formats` example encodes eight messages. On them, postcard and [[ShrinkWrap]] without layout
directives are close. On average, postcard is about 18 % above the smallest encoding, and plain ShrinkWrap 29 %.

Plain ShrinkWrap keeps the ability to add fields, which postcard lacks. With layout directives, which set the width of
each number, ShrinkWrap is the smallest or tied for the smallest on every message.
[Why a wire format of its own](../intro/wire_format.md) has the chart.

## Types and the shape of an API

| | postcard and postcard-rpc | WireWeaver |
|---|---|---|
| Types | serde's data model: integers up to 128 bits, floats, `char`, strings, bytes, `Option`, lists, maps, tuples, structs and enums with data; recursive types derive no schema; no bounds or units | Integers of any width up to 64 bits and 128-bit ones, `f32`, `f64`, strings, lists, fixed arrays, `Option`, `Result`, tuples, structs, enums with data, generics and recursive types; [[bounds]] and units in the type; no map type |
| Many instances of one interface | None: each endpoint has one path fixed at compile time; an index goes in the request | An [[array]] of traits, properties, streams or sinks, such as `port[]`; the device checks each index before a handler runs |
| Items found by a key | Endpoint and topic paths only, fixed at compile time | A [[keyed array]]: elements found by any key without a float; the client caches each key's index |
| APIs attached at run time | None: the dispatch table is fixed at compile time | A [[mount slot]]: an API served by another process or a loaded module, learned at run time |
| Identity of an API | A key per endpoint: 64-bit FNV-1a over its path and its schema, shortened to 1, 2, 4 or 8 bytes | The [[wire version]], checked at link setup, and the [[API hash]], 8 bytes of SHA-256 over the API's description |
| Shared interfaces | A standard set of endpoints (ping, schemas, logging) in every device | Traits of any crate, attached with `ww_impl!`; the [[standard library]]'s traits have [[global trait paths]], so tools find them on any device |
| Errors | `WireError` for framework failures; an application's errors in its response type | Each method's own error type, [[common errors]] such as `Busy`, and framework errors that name where they arose |

postcard-rpc identifies each endpoint by a hash of its path and its schema. A type that changes gives a new key, and the
device answers `UnknownKey`: a mismatch shows per call, not at connection. The server picks the shortest key length
without collisions, down to one byte. WireWeaver compares the [[wire version]] once per link, and the [[API hash]] names
the exact revision.

An endpoint has one path, fixed when it is compiled. Four channels are therefore four endpoints, or an index inside each
request. A WireWeaver [[array]] declares the items once for all channels, and the device lists the valid indices.

## Calls over time

| | postcard and postcard-rpc | WireWeaver |
|---|---|---|
| Timeouts | Kept by the host: a call waits forever unless the caller adds a timeout | Set per call by the [[client]]; a [[server]] on a PC also receives the deadline with the request and drops the request when it runs out; a device does not |
| Cancelling a call | None in the protocol | A call whose future is dropped is cancelled; a server on a PC learns of it and stops the [[handler]]; a device does not |
| Flow control | Topics without flow control; a full subscription queue on the host drops messages | Chosen per [[stream]]: a host queue that drops and counts each loss, a window of bytes for [[reliable streams]], or credit in bytes for [[credit sinks]] |
| Large data | Set by each transport's buffers; a frame too long is an error | Each side states its longest message at link setup, and the framer splits a message over packets; streams carry results longer than that |
| Several items in one request | One request per frame; several can be in flight, told apart by their sequence numbers | A [[multi request]] reads, writes or calls several items at one level, or one item across a whole [[array]]; each item answers in its own slot, and a [[server]] opts in with `multi_req = true` |
| Small messages in one packet | No: one message per frame, COBS on serial and one bulk transfer on USB | The [[framer]] packs requests, replies and events into one frame during the [[accumulation window]], 1 ms on full-speed USB; a small message's head is 1 byte |
| Urgent traffic | None | A priority from 0 to 7 on every request; 4 and up skips the accumulation window, and so does its reply; queues served in priority order are planned |

[Packing messages into packets](framing.md) compares how each framework fills its packets.

postcard-rpc and WireWeaver both run on embassy with Rust on both ends. postcard-rpc leaves timeouts to
the caller and has no flow control on topics. WireWeaver gives each call a timeout and each [[stream]] a flow control
of its own.

## Metadata, languages and tools

| | postcard and postcard-rpc | WireWeaver |
|---|---|---|
| Metadata of an item | Names and types only: no doc comments, units or bounds | Doc comments, optional in the [[introspection]] data; units and [[bounds]] in the type; [[effects]], [[claims]] and labels as typed attributes, with the effects mapped to MCP tool annotations |
| Languages | Rust; other languages through Poststation's HTTP and WebSocket bridge | Rust on devices and hosts; Python and other dynamic clients without generated code; C99 reads and writes [[ShrinkWrap]] |
| Tools | Poststation, a commercial device manager with a CLI and an SDK | `ww`: list, introspect, call, observe and stream; `ww api check` and `diff` for API changes; a Python console; a [[hub]] that shares a device between programs |
| Maturity | First released in 2023, 0.12 in 2025; probe-rs uses it | Started in 2020; pre-1.0, 0.4 on crates.io; each wire break starts a new [[wire version]] line |

postcard-rpc's schemas carry names and types, which is enough to compute its keys. WireWeaver's
[[introspection]] data also carries doc comments, units and [[effects]], so that a generic tool can show a device's
API to a person.

## Which one fits

postcard-rpc fits firmware whose host software is built and shipped with it. Both ends then always agree, and a mismatch
only needs to be caught, not bridged. postcard alone also fits data that both ends see in one version, such as messages
between two parts of one program.

WireWeaver fits devices whose firmware and host tools are updated at different times, and APIs that grow over a
product's life. It also fits APIs built from values to [[observe]] and [[streams]] of samples, which WireWeaver models
directly.

## Sources

- postcard repository and README: <https://github.com/jamesmunns/postcard>
- postcard wire specification, including schema evolution: <https://postcard.rs/wire/1.1/>
- postcard-rpc repository: <https://github.com/jamesmunns/postcard-rpc>
- postcard-rpc 0.12.1 header: <https://github.com/jamesmunns/postcard-rpc/blob/v0.12.1/source/postcard-rpc/src/header.rs>
- postcard-rpc 0.12.1 standard endpoints: <https://github.com/jamesmunns/postcard-rpc/blob/v0.12.1/source/postcard-rpc/src/standard_icd.rs>
- Schema keys: <https://github.com/jamesmunns/postcard/blob/main/spec/tracey/schema/02-keys.md>
- `NamedType` in postcard-schema: <https://docs.rs/postcard-schema/latest/postcard_schema/schema/struct.NamedType.html>
- Poststation: <https://poststation.rs/>
