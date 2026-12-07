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
| Definition | An attribute table, built in code or from a config | A Rust trait |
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
