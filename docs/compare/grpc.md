---
level: basic
---

# WireWeaver and gRPC

gRPC is a remote procedure call framework for services, first built at Google. A `.proto` file declares services and
their methods, and generated code calls them over HTTP/2 with [protobuf](protobuf.md) messages. It is the common choice
between services in a data centre. WireWeaver solves the same problem for a different pair of ends. Its ends are a host
and a microcontroller, joined by a USB cable, a network or a [[debug probe]].

## What each one is

A gRPC method is one of four kinds. It takes a single request and reply, a stream of replies, a stream of requests, or
streams in both directions. Each call is an HTTP/2 stream, with metadata in headers and a status in trailers. Around the
calls, gRPC provides deadlines, cancellation, retries, name resolution, load balancing, health checks and TLS.

A WireWeaver API is a Rust trait with [[method]], [[property]], [[stream]] and [[sink]] items. One macro generates the
device's [[server]] and the host's [[client]]. The server needs no operating system, network stack or allocator, so it
runs on a microcontroller, and over USB it needs no IP at all.

## Side by side

| | gRPC | WireWeaver |
|---|---|---|
| Definition | A `service` in a `.proto` file | A Rust trait and Rust types |
| Where the server runs | A computer with an HTTP/2 stack | A microcontroller, `no_std` and without an allocator; also a PC |
| Transport | HTTP/2 over TCP; browsers through a gRPC-Web proxy | USB, RTT, UDP, WebSocket; TCP and local sockets on a PC |
| Calls | Unary, server streaming, client streaming, bidirectional | Methods, properties with get, set and observe, streams and sinks |
| Encoding | Protobuf by default, each message with a 5-byte prefix | [[ShrinkWrap]] |
| Deadlines and cancellation | Remaining time sent with each call; either side can cancel | A client-side timeout; services on a PC also take the remaining time and a cancel |
| Retries | Configured per method in the service config | None by the framework |
| Errors | 17 status codes, plus details in trailers | Common errors plus each method's own error type |
| Introspection | Server reflection, off by default | Optional: the device keeps its [[introspection]] data in flash and sends it on request, with docs and units |
| Security | TLS, optional client certificates, tokens in metadata | None on device links; services on a PC have an [[authorization hook]] |
| Service infrastructure | Name resolution, load balancing, health checks | A [[hub]] that shares a device between programs on one PC |
| Languages | C++, Java, Go, Python, C#, Rust (tonic) and more | Rust; Python and the `ww` tool without generated code |

## Where each one runs

A gRPC server needs HTTP/2, which needs TCP, which needs an IP stack and an operating system or a large network library.
No official gRPC implementation targets microcontrollers. An unofficial port to the ESP32 exists on top of Espressif's
own SDK, and it calls itself a work in progress. One C++ server's own report puts gRPC's share of its binary at about 2
MiB.

A WireWeaver server needs a buffer and a [[transport]]. The smallest one with a single [[method]] takes 13 206 bytes of
flash on a Cortex-M0+, and it speaks USB directly. [What a server costs in flash](../articles/flash_budget.md) breaks
down that number.

Pigweed's `pw_rpc` takes gRPC's model to microcontrollers. It reads services from `.proto` files, has the same four
kinds of call and runs over serial lines and other packet links. It uses its own packets, not gRPC's HTTP/2 framing.

## Streams and observed values

gRPC's server streaming gives a host a stream of messages from a method call. A value to watch, such as a temperature,
becomes a method that streams updates, and each service defines its own rules for how often.

WireWeaver models a watched value directly. The host [[observes]] a [[property]] with a mode: on every change with a
minimum interval, periodically, or on change with a heartbeat. The device enforces a budget of bytes per second for all
[[observers]].

Continuous data, such as the samples of an ADC, goes through a stream. The stream's kind says whether loss is counted,
prevented by acknowledgement, or ignored. [Observing](../basic/observing.md) and [streams](../basic/streams.md) show
both.

## Types and the shape of an API

| | gRPC | WireWeaver |
|---|---|---|
| Types | Protobuf's: 32- and 64-bit integers, floats, strings, bytes, lists, maps and `oneof`; one message in and one out per method | Integers of any width up to 64 bits and 128-bit ones, `f32`, `f64`, strings, lists, fixed arrays, `Option`, `Result`, tuples, structs, enums with data, generics and recursive types; [[bounds]] and units in the type; no map type |
| Many instances of one interface | None: a field in each request names the instance | An [[array]] of traits, properties, streams or sinks, such as `port[]`; the device checks each index before a handler runs |
| Items found by a key | Resource names in request fields, such as `publishers/123/books/les-miserables`, by convention | A [[keyed array]]: elements found by any key without a float; the client caches each key's index |
| APIs attached at run time | Services added while a server runs in some languages; proxies take unknown methods with a fallback handler | A [[mount slot]]: an API served by another process or a loaded module, learned at run time |
| Identity of an API | The method's path, `/package.Service/Method`; no hash and no handshake | The [[wire version]], checked at link setup, and the [[API hash]], 8 bytes of SHA-256 over the API's description |
| Shared interfaces | Standard health, reflection and channelz services; shared messages in googleapis; no service inheritance | Traits of any crate, attached with `ww_impl!`; the [[standard library]]'s traits have [[global trait paths]], so tools find them on any device |
| Errors | 17 status codes, with details such as `BadRequest` or `RetryInfo` | Each method's own error type, [[common errors]] such as `Busy`, and framework errors that name where they arose |

gRPC has no instances or object references. A [[request]] names what it acts on in a field, and Google's API design
guide gives that field a path such as `publishers/123/books/les-miserables`. WireWeaver puts the instance into the
request's path. The device checks the index before any [[handler]] runs, and a host can list the valid ones.

A gRPC call names its method as `/package.Service/Method`, and nothing checks the message types behind it. An unknown
method answers `UNIMPLEMENTED`, and a changed field follows protobuf's rules for unknown fields. A WireWeaver device
reports its [[wire version]] and its [[API hash]] when the link is set up.

## Which one fits

gRPC fits services on servers and in containers that call each other over a network, written in many languages. There
its retries, load balancing, TLS and tooling matter.

WireWeaver fits a microcontroller and the host that controls it, over a link without IP or with a small one. Its host
side can also serve an API from a PC program, so one model covers a device and the service next to it.

## Sources

- Core concepts and call types: <https://grpc.io/docs/what-is-grpc/core-concepts/>
- gRPC over HTTP/2: <https://github.com/grpc/grpc/blob/master/doc/PROTOCOL-HTTP2.md>
- Deadlines, status codes and retries: <https://grpc.io/docs/guides/deadlines/>, <https://grpc.io/docs/guides/status-codes/>, <https://grpc.io/docs/guides/retry/>
- Authentication: <https://grpc.io/docs/guides/auth/>
- Reflection: <https://grpc.io/docs/guides/reflection/>
- gRPC-Web: <https://github.com/grpc/grpc-web>
- tonic, the Rust implementation: <https://github.com/hyperium/tonic>
- An unofficial ESP32 port: <https://github.com/chrisomatic/esp-grpc>
- A user report of gRPC's code size: <https://groups.google.com/g/grpc-io/c/r7dcGF-FzXM/m/8BJA_pcRAQAJ>
- Pigweed pw_rpc: <https://pigweed.dev/pw_rpc/design.html>
