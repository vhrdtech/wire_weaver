---
level: basic
---

# WireWeaver and Bluetooth GATT

GATT, the Generic Attribute Profile, is how a Bluetooth Low Energy device exposes its data. A heart-rate strap, a
thermometer or a lock shows its values to a phone as characteristics, which the phone reads, writes and subscribes to.
GATT is the device API that most engineers have met, and WireWeaver's [[property]] works much like a GATT
characteristic. The two differ in how values are described, in what else an API can hold, and in the links they run on.

## What each one is

A GATT server holds a table of attributes. Each attribute has a 16-bit handle, a type named by a UUID, a value and its
permissions. Attributes are grouped into services, and each service holds characteristics. A characteristic's properties
say whether a client may read it, write it, or subscribe to notifications and indications of its changes. Descriptors
next to the value add a description, a subscription switch or a presentation format.

A WireWeaver API is a Rust trait. A property in it has a Rust type and an access mode: read, write or both, and
optionally [[observe]]. Next to properties, the trait holds [[method]] items with arguments and results, and [[stream]]
and [[sink]] items for data that flows continuously. Nested traits group them, as services group characteristics.

## Side by side

| | Bluetooth GATT | WireWeaver |
|---|---|---|
| Definition | An attribute table, built in code or from a config | A Rust trait and Rust types |
| Names on the wire | 16-bit handles; UUIDs found during discovery | A path of indices into the trait's tree |
| Values | Bytes whose meaning the characteristic's specification defines | Typed values in [[ShrinkWrap]] |
| Value size | Up to 512 bytes; 20 bytes per packet at the default MTU | Bounded by the device's buffers; the [[framer]] splits large messages |
| Watching a value | Notify (no acknowledgement) or indicate (acknowledged) | [[observe]] with a mode: on change, periodic, or on change with a heartbeat |
| Calls | None; a control-point characteristic carries commands by convention | Methods with typed arguments, results and errors |
| Streams | Notifications on a characteristic | Streams and sinks, with counted, reliable and credit kinds |
| Units | The presentation format descriptor: format, exponent and a unit UUID | A unit type, such as `Fixed<Volt, Milli, i16>`, checked by the compiler |
| Discovery | Services and characteristics found at connection, cached by bonded clients | The [[API crate]]; optionally the device keeps its [[introspection]] data in flash and sends it on request |
| Versioning | A later service version may only add optional parts; Service Changed and a database hash report changes | [[wire version]] checked at connection; fields appended with defaults |
| Security | Pairing, bonding, encryption, permissions per attribute | None on device links; services on a PC have an [[authorization hook]] |
| Links | Bluetooth only | USB, RTT, UDP, WebSocket |

## Typed values and opaque bytes

To the attribute protocol, a value is a string of bytes. Its meaning comes from the characteristic's definition. The
Bluetooth SIG defines the standard ones in the GATT Specification Supplement. Its Temperature characteristic, for
example, is a signed 16-bit number of hundredths of a degree Celsius, with `0x8000` for "not known".

A vendor's own characteristic has no such definition anywhere a tool can read it. The presentation format descriptor
adds a format code, a power-of-ten exponent and a unit, which covers a single number. A struct, a list or an enum is
still a blob that only the vendor's app can decode.

In WireWeaver, every value has a Rust type, and the device can describe its whole API to the host with its
[[introspection]] data. The same temperature is a `Fixed<Kelvin, Centi, i16>` with a Celsius origin, and the `ww` tool
and Python print it with its unit. Structs, enums and lists decode the same way, without an app written for the device.
Bounds on a value are checked when it is decoded, so the device refuses an out-of-range write before its [[handler]]
runs.

## Commands without methods

GATT has no method calls. A command is written into a control-point characteristic, and its result comes back as an
indication on the same characteristic. The Record Access Control Point of the Glucose service shows the pattern. The
write holds an operation code, an operator and an operand, and the indication holds a response code. Each such protocol
defines its own codes, errors and ordering rules.

A WireWeaver [[method]] is that pattern built in. It has typed arguments and a typed result or error. Each [[request]]
carries a [[sequence number]], so several calls can be in flight, and each reply finds its call.

## Types and the shape of an API

| | Bluetooth GATT | WireWeaver |
|---|---|---|
| Types | Presentation formats of 2 to 128 bits, including 12-, 24- and 48-bit integers, floats, medical floats and UTF-8 strings; fields laid out by each characteristic's specification, with flags for optional ones | Integers of any width up to 64 bits and 128-bit ones, `f32`, `f64`, strings, lists, fixed arrays, `Option`, `Result`, tuples, structs, enums with data, generics and recursive types; [[bounds]] and units in the type; no map type |
| Many instances of one interface | Several instances of one service, told apart by handle and a description such as `main` or `backup` | An [[array]] of traits, properties, streams or sinks, such as `port[]`; the device checks each index before a handler runs |
| Items found by a key | 16-bit handles assigned by the server; UUIDs name the types | A [[keyed array]]: elements found by any key without a float; the client caches each key's index |
| APIs attached at run time | Services added or removed while connected, announced with Service Changed | A [[mount slot]]: an API served by another process or a loaded module, learned at run time |
| Identity of an API | UUIDs name services and characteristics; a 128-bit Database Hash covers the table's layout, not the value formats | The [[wire version]], checked at link setup, and the [[API hash]], 8 bytes of SHA-256 over the API's description |
| Shared interfaces | Adopted services and profiles with 16-bit UUIDs; included services for composition | Traits of any crate, attached with `ww_impl!`; the [[standard library]]'s traits have [[global trait paths]], so tools find them on any device |
| Errors | One-byte ATT error codes, with a range for each service's own errors | Each method's own error type, [[common errors]] such as `Busy`, and framework errors that name where they arose |

A device with two batteries declares the Battery Service twice. The specification tells the instances apart by a
description such as `main` or `backup`, in the Presentation Format descriptor of each Battery Level characteristic. A
WireWeaver API declares `battery[]` once, and the device decides at run time which indices exist.

The Database Hash lets a client check its cached copy of the attribute table without discovering it again. It covers the
declarations of services and characteristics, so a changed value layout behind the same UUID leaves it unchanged. The
[[API hash]] covers every type, so any change to a value's layout changes it.

## Calls over time

| | Bluetooth GATT | WireWeaver |
|---|---|---|
| Timeouts | 30 seconds for every request, kept locally; after a timeout the bearer takes no more requests | Set per call by the [[client]]; a [[server]] on a PC also receives the deadline with the request and drops the request when it runs out; a device does not |
| Cancelling a call | None, except that a client may drop the writes it has prepared | A call whose future is dropped is cancelled; a server on a PC learns of it and stops the [[handler]]; a device does not |
| Flow control | One request at a time per bearer, and an indication waits for its confirmation; notifications are not acknowledged | Chosen per [[stream]]: a host queue that drops and counts each loss, a window of bytes for [[reliable streams]], or credit in bytes for [[credit sinks]] |
| Large data | Values up to 512 bytes, read and written in parts larger than the MTU of 23 bytes or what both sides agree | Each side states its longest message at link setup, and the framer splits a message over packets; streams carry results longer than that |
| Several items in one request | Read Multiple reads several values in one request; prepared writes queue several writes, then one request carries them out together | A [[multi request]] reads, writes or calls several items at one level, or one item across a whole [[array]]; each item answers in its own slot, and a [[server]] opts in with `multi_req = true` |
| Small messages in one packet | One ATT message per L2CAP packet; several packets go in one connection event, the link's time window | The [[framer]] packs requests, replies and events into one frame during the [[accumulation window]], 1 ms on full-speed USB; a small message's head is 1 byte |
| Urgent traffic | None in ATT; one request at a time per bearer, several bearers with Enhanced ATT since Bluetooth 5.2 | A priority from 0 to 7 on every request; 4 and up skips the accumulation window, and so does its reply; queues served in priority order are planned |

[Packing messages into packets](framing.md) compares how each framework fills its packets.

GATT allows one request at a time per bearer, and a request that takes 30 seconds ends the bearer. A
WireWeaver client sends many requests at once, each with its own timeout. GATT values stop at 512 bytes, while a
WireWeaver message reaches the limit that both sides agree on, and the framer splits it over packets.

## Metadata, languages and tools

| | Bluetooth GATT | WireWeaver |
|---|---|---|
| Metadata of an item | Properties such as read, write and notify; a user description; a presentation format with a unit and an exponent; all read from the device | Doc comments, optional in the [[introspection]] data; units and [[bounds]] in the type; [[effects]], [[claims]] and labels as typed attributes, with the effects mapped to MCP tool annotations |
| Languages | None generated: each stack declares its attributes in code, such as Zephyr's `BT_GATT_SERVICE()` | Rust on devices and hosts; Python and other dynamic clients without generated code; C99 reads and writes [[ShrinkWrap]] |
| Tools | nRF Connect browses, reads and writes any device; Wireshark dissects ATT | `ww`: list, introspect, call, observe and stream; `ww api check` and `diff` for API changes; a Python console; a [[hub]] that shares a device between programs |
| Maturity | Part of Bluetooth since 4.0 in 2009, from Nokia's Wibree; in every phone | Started in 2020; pre-1.0, 0.4 on crates.io; each wire break starts a new [[wire version]] line |

GATT and WireWeaver both describe an item to the host at run time. GATT's presentation format gives a unit
and an exponent, as a WireWeaver `Fixed` does. GATT tools are everywhere, because every phone speaks it, while
WireWeaver tools need its own `ww` or Python module.

## Which one fits

GATT fits any device that talks to phones over Bluetooth Low Energy. It also fits any device that must work with
standard profiles, such as heart rate, battery, glucose or device information. Its pairing and encryption also protect a
radio link that anyone nearby can hear.

WireWeaver fits a device reached over USB, a network or a [[debug probe]], whose API is its own and has structured
values, calls and [[streams]]. A Bluetooth [[transport]] for WireWeaver does not exist; the
[transports](../transport/overview.md) page lists those that do.

## Sources

- Bluetooth Core Specification 5.4, Attribute Protocol: <https://www.bluetooth.com/wp-content/uploads/Files/Specification/HTML/Core-54/out/en/host/attribute-protocol--att-.html>
- Bluetooth Core Specification 5.4, Generic Attribute Profile: <https://www.bluetooth.com/wp-content/uploads/Files/Specification/HTML/Core-54/out/en/host/generic-attribute-profile--gatt-.html>
- GATT Specification Supplement: <https://www.bluetooth.com/specifications/gss/>
- Assigned Numbers, including units and format types: <https://www.bluetooth.com/specifications/assigned-numbers/>
- Glucose Service, Record Access Control Point: <https://www.bluetooth.com/wp-content/uploads/Files/Specification/HTML/GLS_v1.0.1/out/en/index-en.html>
- trouble, a Bluetooth Low Energy host in Rust: <https://github.com/embassy-rs/trouble>
- Bluetooth Core 6.2, Attribute Protocol: timeouts, MTU, long values: <https://www.bluetooth.com/wp-content/uploads/Files/Specification/HTML/Core-62/out/en/host/attribute-protocol--att-.html>
- Bluetooth Core 6.2, Generic Attribute Profile: descriptors: <https://www.bluetooth.com/wp-content/uploads/Files/Specification/HTML/Core-62/out/en/host/generic-attribute-profile--gatt-.html>
- Zephyr's GATT API: <https://docs.zephyrproject.org/latest/services/connectivity/bluetooth/api/gatt.html>
- nRF Connect for Mobile: <https://www.nordicsemi.com/Products/Development-tools/nRF-Connect-for-mobile>
