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
| Interface definition | A `.erpc` file | A Rust trait |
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
