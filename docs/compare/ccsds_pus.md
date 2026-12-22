---
level: basic
---

# WireWeaver and spacecraft telemetry

Spacecraft talk to the ground through standards. CCSDS, the Consultative Committee for Space Data Systems, defines the
packets and the links. ESA's PUS defines the services on top: commands, housekeeping reports, events and parameters. A
ground system decodes it all with a mission database, often written in XTCE.

Together they solve the problem WireWeaver solves, for a device far away on a slow link that can drop data. They differ
in where the description of the data lives.

## What each one is

A CCSDS space packet has a 6-byte primary header. It names the application process that sent or receives the packet, an
11-bit APID, and holds a 14-bit sequence count and the packet's length. PUS adds a secondary header with a service type
and a message subtype, such as `TC[3,5]` to enable a housekeeping report. Below the packets, transfer frames carry them
over the radio link, and COP-1 retransmits commands that were lost.

A WireWeaver API is a Rust trait with [[method]], [[property]], [[stream]] and [[sink]] items. One macro generates the
device's [[server]] and the host's [[client]], and [[ShrinkWrap]] encodes the values.

## Services and API items

PUS services cover the same ground as a WireWeaver API. The table maps the main ones.

| PUS service | What it does | WireWeaver |
|---|---|---|
| ST[01] request verification | Reports acceptance, start, progress and completion of a command | A method's reply, with its result or error |
| ST[03] housekeeping | Sends sets of parameters periodically, each set named by a structure id | Properties the host [[observes]], periodically or on change |
| ST[05] event reporting | Sends events at four levels of severity | A stream; the standard library's `ww_log` for logs |
| ST[08] function management | Performs a function with arguments | A method |
| ST[12] on-board monitoring | Checks parameters against limits on board | [[bounds]] checked on decode; limits in the type |
| ST[20] parameter management | Reports and sets parameter values | Properties with get and set |
| ST[23] file management | Manages files on board | No built-in counterpart |

## Side by side

| | CCSDS packets with PUS | WireWeaver |
|---|---|---|
| Definition | The standards, tailored per mission; a mission database, often in XTCE | A Rust trait and Rust types |
| Naming an item | An APID, a service type and subtype, and ids assigned per mission | A path of indices into the trait's tree |
| Encoding | Parameters packed to the bit, as the mission database describes | ShrinkWrap: bits packed, lengths as 4-bit nibbles at the back |
| Units and calibration | In the ground database: units, alarm limits, polynomials from raw to engineering values | In the type: `Fixed<Volt, Milli, i16>` with [[bounds]] |
| How the ground learns the format | From the mission database, built and kept on the ground | From the [[API crate]]; optionally the device keeps its [[introspection]] data in flash and sends it on request |
| Versions | A version field for the packet format, not for its content; database versions by mission practice | [[wire version]] lines checked at [[connection]]; the [[evolution checker]] |
| Reliability | COP-1 retransmits commands; telemetry frames are not retransmitted | Per stream: counted, reliable or plain |
| Security | Optional link-layer authentication and encryption (SDLS) | None on device links; services on a PC have an [[authorization hook]] |
| Links | Space data links: TM, TC, AOS, USLP, Proximity-1 | USB, RTT, UDP, WebSocket |

## The mission database

A housekeeping report holds a structure id followed by values. The packet doesn't say their types: the standard says
they are deduced from the structure's definition. A ground system such as Yamcs decodes them with the mission database.
That database describes every parameter to the bit, with its byte order, its unit and its alarm limits. It also holds
the calibration that turns a raw count into volts or degrees.

PUS can report a structure's definition on request, with `TC[3,9]` and `TM[3,10]`, as a list of parameter ids. The types
of those parameters still come from the database. XTCE exists so that two organizations can exchange such a database
without tools of their own, and the spacecraft never sends it.

In WireWeaver, the [[API crate]] is the database. The Rust types carry the unit, the bounds and the bit layout, and the
compiler checks them on both ends. A device built with [[introspection]] also keeps its model in flash, so a host reads
it from the device without the API crate. A build without it saves that flash.

## Changes over a mission

The space standards version their formats: a 3-bit version in the packet header and a 4-bit PUS version in each
secondary header. What a packet holds is the mission's own business. Missions keep the database under version control
and assign APIDs and structure ids so that changes stay apart.

WireWeaver checks changes of content. A struct grows by appending fields with a default, and an old reader skips them.
`ww api check` compares each change with the saved [[snapshot]] and names the version bump it needs. The two ends
compare their [[wire version]] lines when they connect.

## Types and the shape of an API

| | CCSDS packets with PUS | WireWeaver |
|---|---|---|
| Types | Booleans, enumerations of 1 to 64 bits, integers of 4 to 16, 24, 32, 48 or 64 bits, reals, strings, times and fields deduced from others; XTCE adds integers of any width and calibrations | Integers of any width up to 64 bits and 128-bit ones, `f32`, `f64`, strings, lists, fixed arrays, `Option`, `Result`, tuples, structs, enums with data, generics and recursive types; [[bounds]] and units in the type; no map type |
| Many instances of one interface | Services per application process (APID); housekeeping structures numbered by the mission | An [[array]] of traits, properties, streams or sinks, such as `port[]`; the device checks each index before a handler runs |
| Items found by a key | Parameter ids unique across the spacecraft; message types by service and subtype | A [[keyed array]]: elements found by any key without a float; the client caches each key's index |
| APIs attached at run time | No new services; reports, limit checks and schedules defined by telecommand in flight | A [[mount slot]]: an API served by another process or a loaded module, learned at run time |
| Identity of an API | The PUS version in each packet; no hash; database versions kept on the ground | The [[wire version]], checked at link setup, and the [[API hash]], 8 bytes of SHA-256 over the API's description |
| Shared interfaces | The standard services ST[01] to ST[23], tailored per mission; service numbers from 128 for a mission's own | Traits of any crate, attached with `ww_impl!`; the [[standard library]]'s traits have [[global trait paths]], so tools find them on any device |
| Errors | Verification reports with failure codes that each mission defines | Each method's own error type, [[common errors]] such as `Busy`, and framework errors that name where they arose |

PUS can define new reports in flight. `TC[3,1]` creates a housekeeping structure from a list of parameter ids, and
`TC[12,5]` adds a limit check. WireWeaver fixes its items when the firmware is built, and a host picks which ones to
[[observe]] and how often.

Neither PUS nor XTCE identifies a database revision on the wire. A packet carries only the PUS version, 2 for the 2016
edition, and the ground must load the database that matches the flight software. A WireWeaver device reports its
[[API hash]] at link setup.

## Calls over time

| | CCSDS packets with PUS | WireWeaver |
|---|---|---|
| Timeouts | None in a telecommand; ST[11] runs a command at an absolute time; the ground system checks each stage within a time window | Set per call by the [[client]]; a [[server]] on a PC also receives the deadline with the request and drops the request when it runs out; a device does not |
| Cancelling a call | No general cancel; ST[11] deletes a scheduled command, and some services abort their own work, such as a memory dump | A call whose future is dropped is cancelled; a server on a PC learns of it and stops the [[handler]]; a device does not |
| Flow control | None in PUS; a mission's link layer and its ground system limit what is sent | Chosen per [[stream]]: a host queue that drops and counts each loss, a window of bytes for [[reliable streams]], or credit in bytes for [[credit sinks]] |
| Large data | ST[13] splits a large packet into parts; files go over CFDP or another file protocol below ST[23] | Each side states its longest message at link setup, and the framer splits a message over packets; streams carry results longer than that |
| Several items in one request | ST[20] reports or sets several parameters in one telecommand; ST[3] groups many parameters into one housekeeping report | A [[multi request]] reads, writes or calls several items at one level, or one item across a whole [[array]]; each item answers in its own slot, and a [[server]] opts in with `multi_req = true` |
| Small messages in one packet | Space Packets fill fixed-length telemetry frames sent at a constant rate; idle data fills the gaps | The [[framer]] packs requests, replies and events into one frame during the [[accumulation window]], 1 ms on full-speed USB; a small message's head is 1 byte |
| Urgent traffic | Virtual channels share the link in an order each mission chooses; telecommand bypass frames skip retransmission, not the queue | A priority from 0 to 7 on every request; 4 and up skips the accumulation window, and so does its reply; the host sends waiting requests by priority, and a device can serve them so |

[Packing messages into packets](framing.md) compares how each framework fills its packets.

PUS reports each stage of a command: accepted, started, progressed and completed. Each report is asked for
by a bit in the command, and the ground system waits for each within a window. A WireWeaver call has a single
answer, and a [[stream]] carries progress where an API needs it. PUS schedules commands on board by absolute time,
which WireWeaver does not do.

## Metadata, languages and tools

| | CCSDS packets with PUS | WireWeaver |
|---|---|---|
| Metadata of an item | None in packets; XTCE holds units, calibrators, valid ranges, alarm levels and long descriptions | Doc comments, optional in the [[introspection]] data; units and [[bounds]] in the type; [[effects]], [[claims]] and labels as typed attributes, with the effects mapped to MCP tool annotations |
| Languages | No official code; open-source libraries in C++ and Rust; Yamcs in Java | Rust on devices and hosts; Python and other dynamic clients without generated code; C99 reads and writes [[ShrinkWrap]] |
| Tools | Yamcs' web interface for commands, telemetry and alarms; Wireshark decodes the space packet header | `ww`: list, introspect, call, observe and stream; `ww api check` and `diff` for API changes; a Python console; a [[hub]] that shares a device between programs |
| Maturity | PUS issued by ECSS in 2003, its C version in 2016; ESA's missions use it | Started in 2020; pre-1.0, 0.4 on crates.io; each wire break starts a new [[wire version]] line |

The mission database holds what the packets do not: units, calibrators, alarm levels and descriptions.
WireWeaver puts units and [[bounds]] into the type, and the device carries its doc comments in its [[introspection]]
data. PUS has two decades of flight heritage at ESA, while WireWeaver is pre-1.0.

## Which one fits

CCSDS and PUS fit spacecraft. Ground stations, relay networks and mission control software speak them, and agencies
require them. Their links and their retransmission are built for long delays and frames lost in space.

WireWeaver fits a device and its host on the ground: a laboratory instrument, a test bench, or the ground support
equipment around a satellite. A WireWeaver API could also be carried inside space packets, with its encoding as their
data, but no such [[transport]] exists yet.

## Good reads

- CCSDS 130.0-G-4, *Overview of Space Communications Protocols*, the best map of the whole stack:
  <https://public.ccsds.org/Pubs/130x0g4e1.pdf>
- CCSDS 133.0-B-2, *Space Packet Protocol*, short and precise: <https://ccsds.org/Pubs/133x0b2e2.pdf>
- ECSS-E-ST-70-41C, the Packet Utilization Standard. Clause 5 explains the concepts, and clause 8 lays out every packet:
  <https://ecss.nl/wp-content/uploads/2016/06/ECSS-E-ST-70-41C15April2016.pdf>
- CCSDS 660.1-G-2, the XTCE element description: <https://public.ccsds.org/Pubs/660x1g2.pdf>
- The Yamcs server manual on its mission database: <https://docs.yamcs.org/yamcs-server-manual/mdb/>
- NASA's cFE Application Developer's Guide, on messages and tables in flight software:
  <https://github.com/nasa/cFE/blob/main/docs/cFE%20Application%20Developers%20Guide.md>

## Sources

- Space Packet Protocol, CCSDS 133.0-B-2: <https://ccsds.org/Pubs/133x0b2e2.pdf>
- Overview of space communications protocols, CCSDS 130.0-G-4: <https://public.ccsds.org/Pubs/130x0g4e1.pdf>
- ECSS-E-ST-70-41C, Packet Utilization Standard: <https://ecss.nl/wp-content/uploads/2016/06/ECSS-E-ST-70-41C15April2016.pdf>
- XTCE, OMG specification: <https://www.omg.org/spec/XTCE>
- Yamcs mission database: <https://docs.yamcs.org/yamcs-server-manual/mdb/>
- Space Data Link Security, CCSDS 355.0-B-2: <https://public.ccsds.org/Pubs/355x0b2.pdf>
- XTCE schema 1.2: verifiers, units, alarms and calibrators: <https://www.omg.org/spec/XTCE/20180204/SpaceSystem.xsd>
- Yamcs command verification: <https://github.com/yamcs/yamcs/blob/master/docs/server-manual/mdb/loaders/sheet/command-verification.rst>
- Yamcs CFDP: <https://github.com/yamcs/yamcs/blob/master/docs/server-manual/services/instance/cfdp.rst>
- The Wireshark CCSDS dissector: <https://www.wireshark.org/docs/dfref/c/ccsds.html>
- ESA missions on PUS, 2014: <https://indico.esa.int/event/40/contributions/2415/attachments/1948/2257/02-Session_1_-_SAVOIR_Mass_Memory_Day_-_File_based_Operations_-_Is1.pdf>
