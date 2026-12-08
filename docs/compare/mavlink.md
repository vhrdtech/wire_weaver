---
level: basic
---

# WireWeaver and MAVLink

MAVLink is a message protocol for drones, their ground stations and the components on board. Its messages are defined in
XML files, and generators write code for them in C, Python, Rust and a dozen other languages. Like WireWeaver, it links
small embedded systems to a host and lets message definitions grow over time. It differs in its unit of design: MAVLink
defines messages and conventions around them, while WireWeaver defines an API of [[methods]], [[properties]] and
[[streams]].

## What each one is

A MAVLink definition is a dialect: an XML file of messages and enums that usually includes the shared `common.xml`. Each
message has a 24-bit id and fixed fields. On top of the messages, MAVLink defines microservices, which are conventions
for a task. They include a command protocol, a parameter protocol, a mission protocol, a file transfer protocol and a
heartbeat. Any component may send any message, and a field in the payload names the target system and component.

A WireWeaver API is a Rust trait. The host calls [[method]] items on the device, reads and sets [[property]] items and
[[observes]] them, and receives [[stream]] items. The trait's code generator writes the device's [[server]] and the
host's [[client]]. A command and its reply are then one typed call, not two messages matched by convention.

## Side by side

| | MAVLink | WireWeaver |
|---|---|---|
| Definition | XML dialect files | A Rust trait and Rust types |
| Unit of design | A message with a numeric id | Methods, properties, streams and sinks in a tree |
| Calls and replies | Conventions: `COMMAND_LONG` answered by `COMMAND_ACK` | A method call with a typed result or error |
| Settings | The parameter protocol: names of up to 16 characters, every value in a `float` field | Properties of any type, with get, set and observe |
| Addressing | A system id and a component id per sender; 0 in a target field broadcasts | A path of indices into the API's tree; one device per connection |
| Encoding | Fields sorted by size, little-endian, trailing zero bytes cut | [[ShrinkWrap]]: bits packed, lengths as 4-bit nibbles at the back |
| Framing | A header of 10 bytes, a CRC-16 and an optional 13-byte signature | A [[framer]] that packs small messages and splits large ones |
| Adding fields | Extension fields after `<extensions/>`; old readers ignore them | Fields appended with a default; old readers skip them |
| Units | An optional `units` attribute; generators put it in comments or tables | A unit type, such as `Fixed<Volt, Milli, i16>`, checked by the compiler |
| Security | Message signing with SHA-256, no encryption | None on device links; services on a PC have an [[authorization hook]] |
| Languages | C, C++, Python, C#, Java, JavaScript, Rust and more | Rust server and client; Python and the `ww` tool without generated code |

## Messages and calls

MAVLink's command protocol shows the difference. The sender puts a command id and seven `float` parameters into a
`COMMAND_LONG` message. The receiver answers with a `COMMAND_ACK` that holds a result code, and the sender resends when
no answer comes. Each parameter's meaning comes from the command's definition in XML, not from its type on the wire.

A WireWeaver [[method]] has its own arguments and its own return type, each of any type the [[wire format]] can carry.
The [[request]] carries a [[sequence number]], and the [[client]] matches the reply to the call. A timeout on the client
turns a lost reply into an error of that call.

## How messages grow

Both protocols let a definition gain fields without breaking old readers. In MAVLink, fields after the `<extensions/>`
marker are appended in order, and a reader that lacks them ignores them. A reader that expects them from an older sender
reads them as zero. Every other change to a message, such as a new type for a field, needs a new message.

A WireWeaver struct gains fields the same way, at its end, but each new field names its default, not zero. An enum gains
variants, and an old reader takes an unknown one as its catch-all variant. At [[connection]], the [[link layer]]
compares the [[wire version]] of the two ends and refuses ends from different lines.
[Versions](../evolution/versions.md) explains the rules.

## Units

MAVLink records a field's unit, such as `cdegC` or `mV`, in an optional XML attribute. The C generator copies it into a
comment, and the Python generator into a table that a program can read at run time. In neither is the unit part of the
field's type.

WireWeaver puts the unit into the type: a temperature in hundredths of a degree is a `Fixed<Kelvin, Centi, i16>` with a
Celsius origin. It costs no byte on the wire. The compiler refuses to add it to a voltage, and the `ww` tool and Python
print it with its unit. [Units](../basic/units.md) shows how.

## Types and the shape of an API

| | MAVLink | WireWeaver |
|---|---|---|
| Types | 8- to 64-bit integers, floats, `char` and fixed arrays of them; no nested structs, variable-length lists or unions; at most 255 bytes | Integers of any width up to 64 bits and 128-bit ones, `f32`, `f64`, strings, lists, fixed arrays, `Option`, `Result`, tuples, structs, enums with data, generics and recursive types; [[bounds]] and units in the type; no map type |
| Many instances of one interface | Component ids, and an `instance` field such as the battery id in `BATTERY_STATUS` | An [[array]] of traits, properties, streams or sinks, such as `port[]`; the device checks each index before a handler runs |
| Items found by a key | Parameters named by up to 16 characters, each value carried in a `float` with its type beside it | A [[keyed array]]: elements found by any key without a float; the client caches each key's index |
| APIs attached at run time | Components found by their heartbeat at run time; metadata files fetched from them; messages fixed by the dialect | A [[mount slot]]: an API served by another process or a loaded module, learned at run time |
| Identity of an API | An 8-bit `CRC_EXTRA` per message, over its name and fields, mixed into each frame's checksum | The [[wire version]], checked at link setup, and the [[API hash]], 8 bytes of SHA-256 over the API's description |
| Shared interfaces | `common.xml` and the dialects that include it, with id ranges per dialect; microservices for missions, parameters and cameras | Traits of any crate, attached with `ww_impl!`; the [[standard library]]'s traits have [[global trait paths]], so tools find them on any device |
| Errors | `MAV_RESULT` in `COMMAND_ACK`; `STATUSTEXT` with a severity | Each method's own error type, [[common errors]] such as `Busy`, and framework errors that name where they arose |

MAVLink checks each message by itself. `CRC_EXTRA` hashes the message's name and its fields' types and names into 8
bits, and a receiver whose definition differs drops the frame as corrupted. Extension fields are left out of it, so a
message can grow at its end. A WireWeaver device checks the whole API once, at link setup, and a host refuses a mismatch
by name.

MAVLink shares an API by including `common.xml`: a vehicle that speaks it works with ground stations written for others.
The [[standard library]]'s traits serve the same purpose in WireWeaver, at any place in an API.

## Calls over time

| | MAVLink | WireWeaver |
|---|---|---|
| Timeouts | Kept by the sender, which sends a command again when no ACK arrives; a long command reports progress | Set per call by the [[client]]; a [[server]] on a PC also receives the deadline with the request and drops the request when it runs out; a device does not |
| Cancelling a call | `COMMAND_CANCEL`, still marked work in progress, answered with `MAV_RESULT_CANCELLED` | A call whose future is dropped is cancelled; a server on a PC learns of it and stops the [[handler]]; a device does not |
| Flow control | Message rates set by command; a radio reports its free buffer space | Chosen per [[stream]]: a host queue that drops and counts each loss, a window of bytes for [[reliable streams]], or credit in bytes for [[credit sinks]] |
| Large data | 255-byte payloads; files go through MAVLink FTP in parts of about 239 bytes | Each side states its longest message at link setup, and the framer splits a message over packets; streams carry results longer than that |
| Several items in one request | `PARAM_REQUEST_LIST` asks for every parameter, and each comes back in a message of its own; one command per message | A [[multi request]] reads, writes or calls several items at one level, or one item across a whole [[array]]; each item answers in its own slot, and a [[server]] opts in with `multi_req = true` |
| Small messages in one packet | No: one message per packet, and PX4 writes each packet by itself | The [[framer]] packs requests, replies and events into one frame during the [[accumulation window]], 1 ms on full-speed USB; a small message's head is 1 byte |
| Urgent traffic | None defined | A priority from 0 to 7 on every request; 4 and up skips the accumulation window, and so does its reply; queues served in priority order are planned |

[Packing messages into packets](framing.md) compares how each framework fills its packets.

MAVLink resends a command until an ACK arrives and counts the attempts in the command. A WireWeaver client sends a call
once and reports a timeout to the caller, which decides whether to call again. MAVLink sets each message's rate by
command, and a WireWeaver host [[observes]] a property with its own mode and rate.

## Metadata, languages and tools

| | MAVLink | WireWeaver |
|---|---|---|
| Metadata of an item | Units, multipliers, minimum and maximum, sentinel values, descriptions and deprecation in the XML; units reach C as comments | Doc comments, optional in the [[introspection]] data; units and [[bounds]] in the type; [[effects]], [[claims]] and labels as typed attributes, with the effects mapped to MCP tool annotations |
| Languages | About 13 from the project, such as C, C++, Python, Java and Rust; more from others, such as Go | Rust on devices and hosts; Python and other dynamic clients without generated code; C99 reads and writes [[ShrinkWrap]] |
| Tools | QGroundControl's MAVLink Inspector; MAVProxy; a generated Wireshark dissector | `ww`: list, introspect, call, observe and stream; `ww api check` and `diff` for API changes; a Python console; a [[hub]] that shares a device between programs |
| Maturity | Released in 2009; part of the Dronecode Project of the Linux Foundation; PX4, ArduPilot and QGroundControl | Started in 2020; pre-1.0, 0.4 on crates.io; each wire break starts a new [[wire version]] line |

MAVLink's XML carries units and ranges next to each field, as WireWeaver's types do. In MAVLink they reach
the generated code as comments. In WireWeaver they are part of the type: the decoder checks the bounds, and every tool
shows the unit.

## Which one fits

MAVLink fits drones and vehicles that should work with existing ground stations, autopilots and tools. Its shared
messages are the point: a vehicle that speaks `common.xml` works with software written for other vehicles. It also fits
radio links where several systems share one channel.

WireWeaver fits a device whose API is its own, reached by one host over USB, a network or a [[debug probe]]. It gives
each command its own types, and it can give the host the device's API at run time.

## Sources

- MAVLink overview and MAVLink 2: <https://mavlink.io/en/>, <https://mavlink.io/en/guide/mavlink_2.html>
- Serialization and frame format: <https://mavlink.io/en/guide/serialization.html>
- Message definitions and extension fields: <https://mavlink.io/en/guide/define_xml_element.html>
- XML schema and units: <https://mavlink.io/en/guide/xml_schema.html>
- Command and parameter protocols: <https://mavlink.io/en/services/command.html>, <https://mavlink.io/en/services/parameter.html>
- Message signing: <https://mavlink.io/en/guide/message_signing.html>
- Routing and addressing: <https://mavlink.io/en/guide/routing.html>
- Rust implementation: <https://github.com/mavlink/rust-mavlink>
- MAVLink FTP: <https://mavlink.io/en/services/ftp.html>
- The Wireshark dissector: <https://mavlink.io/en/guide/wireshark.html>
- QGroundControl's MAVLink Inspector: <https://docs.qgroundcontrol.com/master/en/qgc-user-guide/analyze_view/mavlink_inspector.html>
