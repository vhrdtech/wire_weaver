---
level: basic
---

# WireWeaver and F Prime

F Prime, written F´, is a framework for flight software from NASA's Jet Propulsion Laboratory. It runs on CubeSats,
small spacecraft and instruments, and JPL lists the Mars helicopter Ingenuity among its projects. Of the frameworks in
this section, F Prime is the closest to WireWeaver in what a device offers to the ground. Commands, telemetry channels,
events and parameters correspond to [[methods]], [[observed]] values, logs and settings. The two differ in how the ground learns
the device's model and in how the model changes.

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
| Definition | FPP models of components, ports and topologies | A Rust trait |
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

A WireWeaver [[method]] returns its result in the reply, with its own type and its own error type. Telemetry is a [[property]]
that the host [[observes]]. Its type carries its unit and its bounds, so the host knows that a value is in millivolts and
can never exceed 3300. F Prime keeps limits on the ground as alarm levels, and units stay in the format string and the
documentation.

## The dictionary and the device's model

F Prime's dictionary is a file built with the flight software. The ground must load the dictionary of exactly the build
that is flying. Its metadata records the framework and project versions for an operator to compare. Command opcodes and
channel ids are numbers fixed in the model.

A WireWeaver host knows the model from the [[API crate]] that the firmware was built from. A device built with
[[introspection]] also keeps the model in flash and sends it when a host asks. The `ww` tool and Python then read its
items, types, units and documentation without the API crate. A build without it saves that flash.

The two ends also compare [[wire version]] lines when they connect, so a host refuses a device it cannot talk to. The
`ww api check` command compares each change with the saved [[snapshot]] and names the version bump it needs.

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
