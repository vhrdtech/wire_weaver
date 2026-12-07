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
| Definition | XML dialect files | A Rust trait |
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
