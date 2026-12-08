---
level: basic
---

# WireWeaver and eRPC

eRPC (Embedded RPC) is a remote procedure call system from NXP for systems made of several chips or several cores. You
describe functions in an interface file, and its generator `erpcgen` writes C or C++ code for both ends. Of the
frameworks in this section, eRPC is the closest to WireWeaver in purpose: both put a [[server]] on a microcontroller.
They differ in what an API can hold and in what happens when one side changes before the other.

## What each one is

An eRPC interface is a `.erpc` file that declares functions grouped into interfaces. `erpcgen` turns it into C or C++
for the firmware, and into Python or Java for a host. The runtime is written in C and C++, and its README puts its code
size under 5 kB. Its transports cover the links between chips and cores: RPMsg between the cores of one chip, UART, SPI,
I2C, USB CDC and TCP.

A WireWeaver API is a Rust trait. One macro generates the [[server]] for the firmware and the [[client]] for the host
from it. The server runs in `no_std` Rust without an allocator. A host also reaches the device without generated code,
through the [[dynamic client]], the `ww` tool or Python.

## Side by side

| | eRPC | WireWeaver |
|---|---|---|
| Interface definition | A `.erpc` file | A Rust trait and Rust types |
| Generated code | C or C++ on both ends; Python and an experimental Java for hosts | Rust server and client; `ww` and Python need no generated code |
| Firmware language | C or C++ | Rust, `no_std` |
| What an API holds | Functions, `oneway` functions and callbacks | Methods, properties that can be observed, streams, sinks and constants |
| Device transports | RPMsg, NXP's messaging unit, UART, SPI, I2C, USB CDC, TCP, Zephyr IPC | USB, RTT, UDP, WebSocket |
| Encoding | Byte-aligned values in the host's byte order, a 32-bit length before each string or list | [[ShrinkWrap]]: bits packed, lengths as 4-bit nibbles at the back of the buffer |
| Addressing a call | An 8-bit service id and an 8-bit function id | A path of indices into the trait's tree |
| Memory | Allocates by default; the static policy is "not fully supported yet" | No allocator; strings and lists are read where they lie in the buffer |
| Interface changes | A CRC of the interface file must match on both ends | Fields appended with defaults, wire versions checked at connection, the evolution checker |
| Introspection | None on the wire | Optional: the device keeps its [[introspection]] data in flash and sends it on request |
| Security | None | None on device links; services on a PC have an [[authorization hook]] |

## Calls in both directions

In eRPC, either end can call the other. A function can take a callback, and the server calls it back while it handles
the request. Such two-way calls need an arbitrated client manager on each end, so that both ends run a client and a
server over one transport.

A WireWeaver device does not call functions on the host. It sends data to the host as [[event]] messages: a new value of
a [[property]] the host [[observes]], or the items of a [[stream]]. The host calls [[methods]] and sets properties on
the device. This shape fits a device that measures and controls, with a host that watches and commands it.

## When the interface changes

eRPC can compute a CRC-16 over the text of the interface file and its own version. Both ends seed the framed transport's
checksum with it. If the two ends were built from different interface files, every frame then fails its check. This
catches a mismatch at no run-time cost, but the two ends must match exactly. Nothing in the interface can change while
old firmware is still in the field.

In WireWeaver, a type can grow. A struct gets new fields at its end with a default value. An enum gets new variants, and
an old reader takes an unknown one as its catch-all variant.

At [[connection]], the [[link layer]] compares the [[wire version]] of the two ends, connects any revisions of one line
and refuses different lines. The `ww api check` command compares an API with its saved [[snapshot]] and names the
version bump a change needs. [Versions](../evolution/versions.md) explains the rules.

## Code size

eRPC's runtime is smaller. Its footprint page lists 1702 bytes of code for a client and 1976 bytes for a server in a
two-function example, built with IAR. The smallest WireWeaver server with one [[method]] takes 13 206 bytes of flash on
a Cortex-M0+, built with `opt-level = "z"`. The two figures come from different compilers, cores and examples, so they
show the scale, not an exact ratio. [What a server costs in flash](../articles/flash_budget.md) breaks down the
WireWeaver number.

## Types and the shape of an API

| | eRPC | WireWeaver |
|---|---|---|
| Types | 8- to 64-bit integers, floats, `bool`, strings, binary, lists with a length, fixed arrays, structs, unions with a discriminator, enums and callbacks; no maps, generics, defaults or units | Integers of any width up to 64 bits and 128-bit ones, `f32`, `f64`, strings, lists, fixed arrays, `Option`, `Result`, tuples, structs, enums with data, generics and recursive types; [[bounds]] and units in the type; no map type |
| Many instances of one interface | None: each interface has one fixed 8-bit id | An [[array]] of traits, properties, streams or sinks, such as `port[]`; the device checks each index before a handler runs |
| Items found by a key | None | A [[keyed array]]: elements found by any key without a float; the client caches each key's index |
| APIs attached at run time | Services added and removed at run time, with ids fixed by the generator; no discovery | A [[mount slot]]: an API served by another process or a loaded module, learned at run time |
| Identity of an API | Optional: a CRC-16 of the interface files seeds each frame's CRC | The [[wire version]], checked at link setup, and the [[API hash]], 8 bytes of SHA-256 over the API's description |
| Shared interfaces | `import` of other interface files; types from C headers | Traits of any crate, attached with `ww_impl!`; the [[standard library]]'s traits have [[global trait paths]], so tools find them on any device |
| Errors | `erpc_status_t` codes for the transport; application errors are return values | Each method's own error type, [[common errors]] such as `Busy`, and framework errors that name where they arose |

eRPC folds its interface check into its framing. With `@crc`, the generator computes a CRC-16 over the bytes of the
interface files, comments included. Both ends use it as the start value of every frame's CRC. A mismatch fails every
frame with `kErpcStatus_CrcCheckFailed`, the same error that a corrupted frame gives.

A WireWeaver device reports its [[wire version]] and its [[API hash]] at link setup, and a host refuses a mismatch by
name. The hash leaves doc comments out, so a changed comment changes nothing on the wire.

## Calls over time

| | eRPC | WireWeaver |
|---|---|---|
| Timeouts | Only in the transports, which return a timeout status; no deadline in a message | Set per call by the [[client]]; a [[server]] on a PC also receives the deadline with the request and drops the request when it runs out; a device does not |
| Cancelling a call | None; a `oneway` function does not wait for a reply | A call whose future is dropped is cancelled; a server on a PC learns of it and stops the [[handler]]; a device does not |
| Flow control | None: no streams, and each call blocks | Chosen per [[stream]]: a host queue that drops and counts each loss, a window of bytes for [[reliable streams]], or credit in bytes for [[credit sinks]] |
| Large data | 256-byte buffers by default; the framed transport takes frames up to 64 KB | Each side states its longest message at link setup, and the framer splits a message over packets; streams carry results longer than that |
| Several items in one request | One call per message; `oneway` functions return without waiting for a reply | A [[multi request]] reads, writes or calls several items at one level, or one item across a whole [[array]]; each item answers in its own slot, and a [[server]] opts in with `multi_req = true` |
| Small messages in one packet | No: one message per frame, behind a 6-byte header | The [[framer]] packs requests, replies and events into one frame during the [[accumulation window]], 1 ms on full-speed USB; a small message's head is 1 byte |
| Urgent traffic | None | A priority from 0 to 7 on every request; 4 and up skips the accumulation window, and so does its reply; queues served in priority order are planned |

[Packing messages into packets](framing.md) compares how each framework fills its packets.

eRPC keeps calls simple: each one blocks, and nothing cancels it. WireWeaver calls run side by side, each
with its own timeout, and [[streams]] and [[sinks]] add flow control. eRPC sizes its buffers at build time, as
WireWeaver's `no_alloc` servers do.

## Metadata, languages and tools

| | eRPC | WireWeaver |
|---|---|---|
| Metadata of an item | Annotations such as `@length`, `@max_length`, `@nullable` and `@crc`; Doxygen comments reach the header; no units or bounds | Doc comments, optional in the [[introspection]] data; units and [[bounds]] in the type; [[effects]], [[claims]] and labels as typed attributes, with the effects mapped to MCP tool annotations |
| Languages | C and C++, Python, and Java as an experiment | Rust on devices and hosts; Python and other dynamic clients without generated code; C99 reads and writes [[ShrinkWrap]] |
| Tools | `erpcgen`, and `erpcsniffer`, which prints decoded calls with their arguments and times | `ww`: list, introspect, call, observe and stream; `ww api check` and `diff` for API changes; a Python console; a [[hub]] that shares a device between programs |
| Maturity | Released by NXP in 2016, 1.14 in 2025; middleware of the MCUXpresso SDK and a Zephyr module | Started in 2020; pre-1.0, 0.4 on crates.io; each wire break starts a new [[wire version]] line |

eRPC's annotations shape the generated C, such as a list's length field or shared memory. WireWeaver puts
[[bounds]] into the type and checks them on decode. eRPC reaches Python through generated code, while WireWeaver's
Python module reads any device's API at run time.

## Which one fits

eRPC fits firmware written in C or C++, and especially RPC between the cores of one NXP chip over RPMsg. It also fits a
product whose two ends are always built and updated together.

WireWeaver fits firmware written in Rust, and devices that a host meets in several versions over their lifetime. It also
fits an API that is mostly data: values to [[observe]] and [[streams]] of samples, rather than function calls alone.

## Sources

- eRPC repository and README: <https://github.com/EmbeddedRPC/erpc>
- IDL reference, including `@crc` and callbacks: <https://github.com/EmbeddedRPC/erpc/wiki/IDL-Reference>
- eRPC's infrastructure, including calls in both directions: <https://github.com/EmbeddedRPC/erpc/wiki/eRPC-infrastructure>
- Footprint measurements: <https://github.com/EmbeddedRPC/erpc/wiki/eRPC-footprint>
- `erpcsniffer`: <https://github.com/EmbeddedRPC/erpc/wiki/erpcsniffer>
