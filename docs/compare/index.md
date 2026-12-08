---
level: basic
---

# Comparisons

These pages compare WireWeaver with other frameworks and formats that solve a part of the same problem. Each page says
what the other one is and sets the two side by side in a table. It then explains the differences that matter when you
choose. Further tables compare the types and the parts of an API, how calls behave over time, and the metadata,
languages, tools and maturity of each. The pages are meant for an engineer who knows one of the two and wants to place
the other.

[All frameworks at a glance](at_a_glance.md) puts every framework into two tables, one row each. [Packing messages
into packets](framing.md) compares how each framework packs small messages, splits large ones and treats urgent
ones.

Some pages compare whole frameworks: an interface definition, generated code and a way to make calls. Others compare
data formats only, and there the comparison is with [[ShrinkWrap]], WireWeaver's [[wire format]]. Facts about the other
projects come from their own documentation, listed at the end of each page, and were checked in December 2026.

| Page | What the other one is | The main difference |
|---|---|---|
| [Binder](binder.md) | Android's calls between processes, through a kernel driver | Binder passes object references between processes on one Linux system; WireWeaver serves a fixed tree of resources over a link |
| [Protocol Buffers](protobuf.md) | Google's schema-based data format | Protobuf tags every field with a number; ShrinkWrap packs fields by position and bit |
| [gRPC](grpc.md) | Remote calls between services over HTTP/2 | gRPC needs an HTTP/2 stack; a WireWeaver server runs on a microcontroller |
| [Cap'n Proto](capnproto.md) | A format read without decoding, and calls with object references | Cap'n Proto lays data out as in memory, with alignment and pointers; ShrinkWrap packs bits and reads in order |
| [FlatBuffers](flatbuffers.md) | A format with direct access to any field | FlatBuffers trades size for random access; ShrinkWrap does the opposite |
| [postcard and postcard-rpc](postcard.md) | A compact serde format and calls for microcontrollers | A changed postcard type stops working for old peers; a ShrinkWrap type can grow |
| [eRPC](erpc.md) | NXP's remote calls for multicore and multichip systems in C | eRPC needs both ends built from the same interface; WireWeaver connects different versions |
| [MAVLink](mavlink.md) | Messages for drones and ground stations | MAVLink defines messages and conventions; WireWeaver defines typed calls, properties and streams |
| [Bluetooth GATT](ble_gatt.md) | The attribute model of Bluetooth Low Energy devices | GATT values are opaque bytes; WireWeaver values have types that every tool knows |
| [Zenoh](zenoh.md) | Publish, subscribe and query over keys, across a mesh of machines | Zenoh moves untyped bytes between any nodes of any network; WireWeaver's planned bus protocol sends typed requests to the nodes of one bus |
| [ASN.1](asn1.md) | The ITU-T's notation for messages, with several encoding rules | ASN.1 types grow only where their first version allows it; ShrinkWrap types grow by default |
| [CCSDS and PUS](ccsds_pus.md) | The packet and service standards of spacecraft telemetry and telecommand | Spacecraft packets are decoded with a ground database; a WireWeaver device can describe itself |
| [F Prime](fprime.md) | NASA JPL's framework for flight software | F Prime commands answer with a status; WireWeaver methods return typed results |

For sizes on the wire, [Why a wire format of its own](../intro/wire_format.md) measures ShrinkWrap against eight other
formats on the same messages.
