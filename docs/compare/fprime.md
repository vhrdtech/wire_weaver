---
level: basic
---

# WireWeaver and F Prime

F Prime, written F´, is a framework for flight software from NASA's Jet Propulsion Laboratory. It runs on CubeSats,
small spacecraft and instruments, and JPL lists the Mars helicopter Ingenuity among its projects. Of the frameworks in
this section, F Prime is the closest to WireWeaver in what a device offers to the ground. Commands, telemetry channels,
events and parameters correspond to [[methods]], [[observed]] values, logs and settings. The two differ in how the
ground learns the device's model and in how the model changes.

## What each one is

An F Prime system is a set of components connected through typed ports, and the graph of them is a topology. You
describe components, ports and types in FPP, F Prime's modeling language. Its tools generate C++ classes and a JSON
dictionary for the ground. The ground system, `fprime-gds`, is written in Python and decodes everything it receives with
that dictionary.

A WireWeaver API is a Rust trait with [[method]], [[property]], [[stream]] and [[sink]] items. One macro generates the
device's [[server]] and the host's [[client]]. The host knows the model from the [[API crate]], and a device can also
keep its model in flash and send it on request.

## Side by side

| | F Prime | WireWeaver |
|---|---|---|
| Definition | FPP models of components, ports and topologies | A Rust trait and Rust types |
| Firmware language | C++ | Rust, `no_std` |
| Commands | An opcode and arguments; the reply is a status code | A method with typed arguments and a typed result or error |
| Telemetry | Channels sent down at the rate of a rate group, with limits in yellow, orange and red | Properties the host [[observes]] on change, periodically or both; [[bounds]] in the type |
| Events | Severity, arguments and a format string | Streams; the standard library's `ww_log` trait for logs |
| Parameters | Set and saved to a file by generated commands | Properties, kept in flash with `ww_settings` |
| Encoding | Big-endian by default, fixed sizes, no padding | [[ShrinkWrap]]: bits packed, lengths as 4-bit nibbles at the back |
| Units | None in FPP; telemetry has a format string | Unit types such as `Fixed<Volt, Milli, i16>` |
| How the ground learns the model | A JSON dictionary generated at build time | The API crate; optionally the device's own model, sent on request |
| Versions | Framework and project versions in the dictionary; compared by people | [[wire version]] lines checked at [[connection]]; the [[evolution checker]] |
| Links | F Prime framing, or CCSDS space packets, TM, TC and AOS frames | USB, RTT, UDP, WebSocket |
| Security | Optional CCSDS link security with AES-GCM | None on device links; services on a PC have an [[authorization hook]] |
| Platforms | Linux, VxWorks, FreeRTOS, Zephyr, bare metal | Bare-metal microcontrollers, Embassy; PCs |

## Commands, telemetry and their types

An F Prime command answers with a status: done, invalid opcode, validation error, busy and a few more. Data that a
command produces comes back separately, as an event or a telemetry value. This fits operations over a slow and
intermittent link, where an operator sends a command and watches its effects later.

A WireWeaver [[method]] returns its result in the reply, with its own type and its own error type. Telemetry is a
[[property]] that the host [[observes]]. Its type carries its unit and its bounds, so the host knows that a value is in
millivolts and can never exceed 3300. F Prime keeps limits on the ground as alarm levels, and units stay in the format
string and the documentation.

## The dictionary and the device's model

F Prime's dictionary is a file built with the flight software. The ground must load the dictionary of exactly the build
that is flying. Its metadata records the framework and project versions for an operator to compare. Command opcodes and
channel ids are numbers fixed in the model.

A WireWeaver host knows the model from the [[API crate]] that the firmware was built from. A device built with
[[introspection]] also keeps the model in flash and sends it when a host asks. The `ww` tool and Python then read its
items, types, units and documentation without the API crate. A build without it saves that flash.

The two ends also compare [[wire version]] lines when they connect, so a host refuses a device it cannot talk to. The
`ww api check` command compares each change with the saved [[snapshot]] and names the version bump it needs.

## Types and the shape of an API

| | F Prime | WireWeaver |
|---|---|---|
| Types | 8- to 64-bit integers, `F32`, `F64`, `bool`, strings with a maximum size, fixed arrays, structs, enums; no unions, optional values or variable-length lists | Integers of any width up to 64 bits and 128-bit ones, `f32`, `f64`, strings, lists, fixed arrays, `Option`, `Result`, tuples, structs, enums with data, generics and recursive types; [[bounds]] and units in the type; no map type |
| Many instances of one interface | Component instances, each with a base id added to its command, event and channel ids; port arrays | An [[array]] of traits, properties, streams or sinks, such as `port[]`; the device checks each index before a handler runs |
| Items found by a key | Numeric ids for commands, channels, events and parameters | A [[keyed array]]: elements found by any key without a float; the client caches each key's index |
| APIs attached at run time | None: the topology is fixed when the software is built | A [[mount slot]]: an API served by another process or a loaded module, learned at run time |
| Identity of an API | Framework and project versions in the dictionary; no hash | The [[wire version]], checked at link setup, and the [[API hash]], 8 bytes of SHA-256 over the API's description |
| Shared interfaces | Framework components such as the command dispatcher and the parameter database, reused across missions | Traits of any crate, attached with `ww_impl!`; the [[standard library]]'s traits have [[global trait paths]], so tools find them on any device |
| Errors | A command response code such as `VALIDATION_ERROR`; events with a severity | Each method's own error type, [[common errors]] such as `Busy`, and framework errors that name where they arose |

F Prime reuses components, not interfaces. A mission instantiates the framework's command dispatcher, telemetry channel
and parameter database, and each instance gets a base id. The ids of all instances form one flat numeric space, fixed
when the software is built. A WireWeaver API attaches traits from other crates by path. Tools find the
[[standard library]]'s traits on any device by their [[global trait paths]].

F Prime has no union, optional value or variable-length list, and a command returns only a status code such as
`VALIDATION_ERROR`. A WireWeaver [[method]] returns its own type, which can be an enum with data, a list or an `Option`.
It also has its own error type.

## Calls over time

| | F Prime | WireWeaver |
|---|---|---|
| Timeouts | None in a command; the on-board sequencer can give each command of a sequence a timeout | Set per call by the [[client]]; a [[server]] on a PC also receives the deadline with the request and drops the request when it runs out; a device does not |
| Cancelling a call | None for one command; a running sequence and a file transfer can be cancelled, and the dispatcher can clear its pending commands | A call whose future is dropped is cancelled; a server on a PC learns of it and stops the [[handler]]; a device does not |
| Flow control | A priority queue sends the next message only after the radio reports success; fixed-size buffers come from a buffer manager | Chosen per [[stream]]: a host queue that drops and counts each loss, a window of bytes for [[reliable streams]], or credit in bytes for [[credit sinks]] |
| Large data | Files go up and down in packets; a file can reach 4 GiB | Each side states its longest message at link setup, and the framer splits a message over packets; streams carry results longer than that |
| Several items in one request | One command per packet; a command sequence on board runs many commands in order | A [[multi request]] reads, writes or calls several items at one level, or one item across a whole [[array]]; each item answers in its own slot, and a [[server]] opts in with `multi_req = true` |
| Small messages in one packet | ComAggregator packs packets into fixed-size frames, sent when full or on a rate-group tick | The [[framer]] packs requests, replies and events into one frame during the [[accumulation window]], 1 ms on full-speed USB; a small message's head is 1 byte |
| Urgent traffic | ComQueue serves events, files and telemetry by priority, changed by command; a full queue drops | A priority from 0 to 7 on every request; 4 and up skips the accumulation window, and so does its reply; queues served in priority order are planned |

[Packing messages into packets](framing.md) compares how each framework fills its packets.

F Prime commands carry no deadline, and timeouts live in the sequencer on board or in the ground system.
A WireWeaver client keeps each call's timeout. F Prime's communications queue waits for the radio before it sends
more, a kind of flow control that WireWeaver leaves to each [[stream]] and [[sink]].

## Metadata, languages and tools

| | F Prime | WireWeaver |
|---|---|---|
| Metadata of an item | Annotations written as `@` comments reach the C++ code and the JSON dictionary; telemetry has a display format and yellow, orange and red limits; no units | Doc comments, optional in the [[introspection]] data; units and [[bounds]] in the type; [[effects]], [[claims]] and labels as typed attributes, with the effects mapped to MCP tool annotations |
| Languages | C++ on board; the FPP compiler in Scala; ground tools in Python | Rust on devices and hosts; Python and other dynamic clients without generated code; C99 reads and writes [[ShrinkWrap]] |
| Tools | The ground data system's browser UI for commands, events, channels and files; `fprime-cli` | `ww`: list, introspect, call, observe and stream; `ww api check` and `diff` for API changes; a Python console; a [[hub]] that shares a device between programs |
| Maturity | Developed at JPL, on GitHub since 2017, 4.4 in 2026; flew on Ingenuity, ASTERIA and ISS-RapidScat | Started in 2020; pre-1.0, 0.4 on crates.io; each wire break starts a new [[wire version]] line |

F Prime's dictionary carries doc annotations and telemetry limits to the ground system, as WireWeaver's
[[introspection]] data carries doc comments and [[bounds]] to its tools. F Prime has flown on several missions,
including the Mars helicopter Ingenuity. WireWeaver puts units into the type, which F Prime's dictionary does not
hold.

## Which one fits

F Prime fits flight software: a whole spacecraft or instrument built from components, on links where CCSDS framing is
required. It brings rate groups, command sequencing, file transfer and a ground system that missions have flown.

WireWeaver fits a single device and the host that controls it, over USB, a network or a [[debug probe]]. Its typed
results, units in types and optional model on the device suit laboratory instruments and test benches. A WireWeaver
device can also sit inside a larger system as one of its parts.

## Sources

- F Prime repository and README: <https://github.com/nasa/fprime>
- Projects using F Prime: <https://fprime.jpl.nasa.gov/overview/projects/>
- Commands, events, channels and parameters: <https://fprime.jpl.nasa.gov/latest/docs/user-manual/overview/04-cmd-evt-chn-prm/>
- FPP User's Guide, including serialization: <https://nasa.github.io/fpp/fpp-users-guide.html>
- JSON dictionary: <https://fprime.jpl.nasa.gov/latest/docs/reference/fpp-json-dict/>
- CCSDS protocols and link security: <https://fprime.jpl.nasa.gov/latest/docs/reference/system-functional/ccsds-protocol/>
- Supported platforms: <https://fprime.jpl.nasa.gov/latest/docs/user-manual/framework/supported-platforms/>
- The 2018 SmallSat paper: <https://digitalcommons.usu.edu/smallsat/2018/all2018/328>
- The command sequencer, with timeouts and cancel: <https://github.com/nasa/fprime/blob/devel/Svc/CmdSequencer/docs/sdd.md>
- The communications queue: <https://github.com/nasa/fprime/blob/devel/Svc/ComQueue/docs/sdd.md>
- The JSON dictionary: <https://github.com/nasa/fprime/blob/devel/docs/reference/fpp-json-dict.md>
- The ground data system: <https://github.com/nasa/fprime/blob/devel/docs/user-manual/overview/gds-introduction.md>
