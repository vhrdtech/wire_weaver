---
level: basic
---

# WireWeaver and Cap'n Proto

Cap'n Proto is a data format and a remote procedure call system. Its messages are laid out in memory as they travel, so
a reader uses them without a decoding step. Its RPC system passes references to remote objects and lets a caller chain
calls on results that have not arrived yet. Both it and WireWeaver read data in place and let schemas grow. They differ
in what they spend bytes on and in where their RPC can run.

## What each one is

A Cap'n Proto schema declares structs, enums and interfaces in its own language, with every field numbered `@0`, `@1`
and so on. The encoding is built from 8-byte words. Each struct has a data section of fixed-width fields, and a section
of 64-bit pointers to its strings, lists and nested structs. An optional packing step removes zero bytes for links where
size matters.

A WireWeaver API is a Rust trait. One macro generates the device's [[server]] and the host's [[client]] from it.
[[ShrinkWrap]] encodes the values. It packs bits and writes numbers at their declared width. It keeps the lengths of
strings and lists as 4-bit nibbles at the back of the buffer.

## Side by side

| | Cap'n Proto | WireWeaver |
|---|---|---|
| Definition | A `.capnp` schema | A Rust trait and Rust types |
| Encoding | 8-byte words, fixed-width fields, 64-bit pointers; optional packing | ShrinkWrap: bits packed, variable lengths as nibbles |
| Reading | In place, through pointers checked as they are followed | In place, walking from the front |
| Optional fields | None: every primitive field takes its space | `Option<T>` costs one bit when absent |
| Adding fields | New fields with the next number; older code ignores them | Fields appended with a default; older code skips them |
| RPC model | Interfaces passed as object references, promise pipelining | Methods, properties and streams addressed by path |
| Fewer round trips | Promise pipelining: dependent calls in one round trip | Multi requests: independent items in one request and one reply |
| RPC on a microcontroller | The Rust RPC crate needs `std` | The server runs in `no_std` without an allocator |
| Transport | Any two-way byte stream | USB, RTT, UDP, WebSocket, and byte streams on a PC |
| Introspection | Schemas compiled into the program; no schema sent at run time | Optional: the device keeps its [[introspection]] data in flash and sends it on request |
| Security | Capabilities: holding a reference grants the right to call it | None on device links; services on a PC have an [[authorization hook]] |
| Languages | C++, Rust and many others | Rust; Python and the `ww` tool without generated code |

## What the bytes are spent on

Cap'n Proto's layout matches the layout of a struct in memory: integers at their full width, aligned to their size, with
pointers between the parts. That is what makes reading free of a decoding step. Its own documentation names the cost:
fixed-width integers, unset fields and padding take space, and packing brings the size back near protobuf's.

[[ShrinkWrap]] spends its bytes the other way round. A `bool` takes one bit, an absent `Option` one bit, and a number
can be given the exact width its values need. A reader walks the message from the front instead of following pointers,
so it reads fields in order rather than any field directly. For a device that sends small messages over a 64-byte USB
packet or an 8-byte CAN [[frame]], the bytes cost more than the walk.

## Remote objects and resource paths

In Cap'n Proto, an interface reference is a value. A method can return a new object, and the caller can pass it on to a
third party. The references also carry the security model: only a holder of a reference can call the object behind it.

A WireWeaver device exposes one tree of [[resources]], fixed when the firmware is built. A [[request]] names a resource
by its path, such as the second channel's gain, rather than by a reference handed out earlier. This fits a device whose
parts are fixed in hardware. The device also never has to track references that hosts hold.

## Saving round trips

Cap'n Proto's RPC documentation calls promise pipelining time travel. A call returns a promise at once. The client can
call methods on that promise, or pass it into another call, before the first result arrives. The whole chain goes to the
server together, so a chain of dependent calls costs one round trip instead of one per step.

WireWeaver saves round trips for items that don't depend on each other. A [[multi request]] reads or writes several
[[properties]], or calls several [[methods]], at one level of the API in one request and one reply. It also covers one
property across a whole [[array]], such as the voltage limit of every channel of an instrument. The device answers each
item on its own, so one failing item doesn't fail the others.

The two solve different cases. Independent calls need no pipelining in Cap'n Proto: the client sends them without
waiting, each as a message of its own. A multi request packs them into one request and one reply, which saves a message
per item on a small link. It can't feed one step's result into the next.

A WireWeaver [[server]] opts in with `multi_req = true`, because the feature costs flash.
[Multi requests](../api/multi_requests.md) shows a bench supply that sets both channels in one request.

## Types and the shape of an API

| | Cap'n Proto | WireWeaver |
|---|---|---|
| Types | 8- to 64-bit integers, floats, `Bool`, `Text`, `Data`, lists, structs with unions, enums, generics over pointer types; no fixed arrays, maps, optional values, bounds or units | Integers of any width up to 64 bits and 128-bit ones, `f32`, `f64`, strings, lists, fixed arrays, `Option`, `Result`, tuples, structs, enums with data, generics and recursive types; [[bounds]] and units in the type; no map type |
| Many instances of one interface | A list of capabilities, or a method that returns one per index | An [[array]] of traits, properties, streams or sinks, such as `port[]`; the device checks each index before a handler runs |
| Items found by a key | A method that returns a capability per key, such as `open(name)` | A [[keyed array]]: elements found by any key without a float; the client caches each key's index |
| APIs attached at run time | Capabilities passed at run time, also to a third party; interfaces called or served from schemas loaded at run time | A [[mount slot]]: an API served by another process or a loaded module, learned at run time |
| Identity of an API | A 64-bit interface id and a 16-bit method number in each call; no handshake | The [[wire version]], checked at link setup, and the [[API hash]], 8 bytes of SHA-256 over the API's description |
| Shared interfaces | Imports and interface inheritance, multiple included; random 64-bit ids, no registry | Traits of any crate, attached with `ww_impl!`; the [[standard library]]'s traits have [[global trait paths]], so tools find them on any device |
| Errors | Exceptions of four types such as `overloaded`; application errors go in results | Each method's own error type, [[common errors]] such as `Busy`, and framework errors that name where they arose |

Cap'n Proto builds instances and keys from capabilities. A method returns a capability for each channel or name, and
capabilities move between parties at run time. WireWeaver addresses instances by index or key inside one tree, and
[[mount slots]] attach whole APIs below a path.

Every Cap'n Proto interface has a 64-bit id, random or derived from its parent's id and its name. A call carries it with
the method's number, and an unknown pair raises `unimplemented`. Nothing compares schemas when a connection starts. A
WireWeaver device reports its [[API hash]] at link setup, so a host knows the exact revision before its first call.

## Calls over time

| | Cap'n Proto | WireWeaver |
|---|---|---|
| Timeouts | Local to the caller: no deadline in the protocol | Set per call by the [[client]]; a [[server]] on a PC also receives the deadline with the request and drops the request when it runs out; a device does not |
| Cancelling a call | The caller sends `Finish`, and the callee may stop early, but implementations need not | A call whose future is dropped is cancelled; a server on a PC learns of it and stops the [[handler]]; a device does not |
| Flow control | `-> stream` methods in C++ wait while the socket's send buffer is full; other languages leave flow control to the application | Chosen per [[stream]]: a host queue that drops and counts each loss, a window of bytes for [[reliable streams]], or credit in bytes for [[credit sinks]] |
| Large data | The reader stops at 64 MiB and a nesting depth of 64 by default; nothing splits a message | Each side states its longest message at link setup, and the framer splits a message over packets; streams carry results longer than that |
| Several items in one request | Independent calls go out without waiting, each a message of its own; promise pipelining chains dependent calls in one round trip | A [[multi request]] reads, writes or calls several items at one level, or one item across a whole [[array]]; each item answers in its own slot, and a [[server]] opts in with `multi_req = true` |
| Small messages in one packet | The C++ RPC holds messages until the end of the event loop's turn and writes them together; no timer | The [[framer]] packs requests, replies and events into one frame during the [[accumulation window]], 1 ms on full-speed USB; a small message's head is 1 byte |
| Urgent traffic | None | A priority from 0 to 7 on every request; 4 and up skips the accumulation window, and so does its reply; queues served in priority order are planned |

[Packing messages into packets](framing.md) compares how each framework fills its packets.

Cap'n Proto cancels a call when the caller drops its promise, as WireWeaver does when a call's future is
dropped. Neither carries a deadline to a device. A Cap'n Proto `-> stream` method gives flow control in C++, while
each WireWeaver stream or sink declares its own.

## Metadata, languages and tools

| | Cap'n Proto | WireWeaver |
|---|---|---|
| Metadata of an item | Typed annotations on any element, readable at run time; doc comments reach code generator plugins; no units, bounds or deprecated marker | Doc comments, optional in the [[introspection]] data; units and [[bounds]] in the type; [[effects]], [[claims]] and labels as typed attributes, with the effects mapped to MCP tool annotations |
| Languages | C++ and JavaScript from the author; Rust, Go, Python and others from third parties | Rust on devices and hosts; Python and other dynamic clients without generated code; C99 reads and writes [[ShrinkWrap]] |
| Tools | The `capnp` tool compiles, decodes and encodes; third-party Wireshark dissector and language server | `ww`: list, introspect, call, observe and stream; `ww api check` and `diff` for API changes; a Python console; a [[hub]] that shares a device between programs |
| Maturity | First release in 2013, 1.0 in 2023; Cloudflare Workers use it heavily | Started in 2020; pre-1.0, 0.4 on crates.io; each wire break starts a new [[wire version]] line |

A Cap'n Proto annotation is typed, like a WireWeaver attribute, but its meaning is up to the tool that reads
it. WireWeaver's [[effects]] and [[claims]] have one meaning for every tool: the [[hub]], `ww`, GUIs and MCP clients
read them the same way.

## Which one fits

Cap'n Proto fits services on computers that pass large messages and many calls. There, reading without a decoding step
saves time, and promise pipelining saves round trips. Its capabilities fit systems where access control between parties
matters.

WireWeaver fits a microcontroller that serves its API over a small link. It keeps messages small and keeps the
[[server]] free of an allocator and of reference tracking.

## Sources

- Cap'n Proto overview: <https://capnproto.org/>
- Encoding: <https://capnproto.org/encoding.html>
- Schema language and evolution rules: <https://capnproto.org/language.html>
- RPC protocol, pipelining and security: <https://capnproto.org/rpc.html>
- Frequently asked questions, on optional fields and size: <https://capnproto.org/faq.html>
- Rust implementation: <https://github.com/capnproto/capnproto-rust>
- The RPC protocol schema, with `Finish`: <https://github.com/capnproto/capnproto/blob/v2/c%2B%2B/src/capnp/rpc.capnp>
- Streaming in 0.8: <https://capnproto.org/news/2020-04-23-capnproto-0.8.html>
- Other languages: <https://capnproto.org/otherlang.html>
- The `capnp` tool: <https://capnproto.org/capnp-tool.html>
- Release 1.0: <https://capnproto.org/news/2023-07-28-capnproto-1.0.html>
