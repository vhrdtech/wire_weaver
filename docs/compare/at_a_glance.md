---
level: basic
---

# All frameworks at a glance

This page puts every framework of the comparison pages into two tables, one row each. The cells are short, so each row
links to its page, where the full comparison and the sources are. The first table says what each framework is and how
it names an API. The second says how calls behave over time and which languages each framework reaches.
[Packing messages into packets](framing.md) has a third table, on how each framework fills its packets.

## What each one is and its identity

The identity of an API is what tells two sides that they speak the same version of it. A framework without one finds
a mismatch only when a value fails to decode, or not at all.

| Framework | What it is | Defined in | Identity of an API | Since |
|---|---|---|---|---|
| [Binder](binder.md) | Calls between processes on one Android system | AIDL files | A descriptor in each call; stable AIDL adds a SHA-1 hash | 2015 in mainline Linux |
| [Protocol Buffers](protobuf.md) | A data format with numbered fields | `.proto` files | None: field numbers only | 2008 |
| [gRPC](grpc.md) | Calls over HTTP/2 | Services in `.proto` files | The method's path; no hash | 2015 |
| [Cap'n Proto](capnproto.md) | A data format, and calls that pass capabilities | `.capnp` files | A 64-bit interface id in each call | 2013 |
| [FlatBuffers](flatbuffers.md) | A data format with access to any field | `.fbs` files | An optional 4-byte file identifier | 2014 |
| [postcard and postcard-rpc](postcard.md) | A serde format, and calls for microcontrollers | Rust types and macros | A hash of path and schema per endpoint | 2023 for postcard-rpc |
| [eRPC](erpc.md) | Calls in C for multicore and multichip systems | eRPC's IDL | An optional CRC-16 of the IDL in every frame | 2016 |
| [MAVLink](mavlink.md) | Messages for drones and ground stations | XML dialect files | An 8-bit `CRC_EXTRA` per message | 2009 |
| [Bluetooth GATT](ble_gatt.md) | The attribute tables of Bluetooth Low Energy devices | Attribute tables in code | A database hash over the declarations | 2009, Bluetooth 4.0 |
| [Zenoh](zenoh.md) | Publish, subscribe and query over keys | Nothing: keys only | None | 2020 |
| [ASN.1](asn1.md) | A notation for messages, with several encodings | ASN.1 modules | Object identifiers name modules; a PER message carries none | 1984 |
| [CCSDS and PUS](ccsds_pus.md) | Packet services of spacecraft | The standards and a mission database | A PUS version; none per API | 2003 for PUS |
| [F Prime](fprime.md) | A framework for flight software | FPP models | Versions in the dictionary's metadata; no hash | 2017 on GitHub |
| WireWeaver | Typed calls, properties and streams to a device | A Rust trait and Rust types | The [[wire version]] and an 8-byte [[API hash]], at link setup | 2020 |

Most frameworks here name an API by its path or by a small checksum. Binder's stable AIDL and WireWeaver hash the
whole API. A Binder client compares that hash if it chooses, and a WireWeaver device reports it at link setup.

## Calls over time and languages

A deadline in the request lets the other side stop work that nobody waits for. A cancel that reaches the other side
does the same before the deadline. The data formats have no calls, so their cells say so.

| Framework | Deadline in the request | Cancel reaches the other side | Flow control | Several items in one request | Languages |
|---|---|---|---|---|---|
| [Binder](binder.md) | No | No; a death notification tells a client its service is gone | None; bulk data in shared-memory queues | No | Java, C++ and Rust |
| [Protocol Buffers](protobuf.md) | A data format | A data format | A data format | A data format | 10 from Google, many more from others |
| [gRPC](grpc.md) | Yes, `grpc-timeout` | Yes | HTTP/2 windows per stream | No; calls share a connection | 13 official |
| [Cap'n Proto](capnproto.md) | No | `Finish`, which the callee may honour | `-> stream` methods in C++ | Promise pipelining for dependent calls | C++ and JavaScript; others from third parties |
| [FlatBuffers](flatbuffers.md) | A data format | A data format | A data format | A data format | 14 |
| [postcard and postcard-rpc](postcard.md) | No | No | None on topics | No | Rust |
| [eRPC](erpc.md) | No | No | None | No | C, C++ and Python; Java as an experiment |
| [MAVLink](mavlink.md) | No; the sender retries | `COMMAND_CANCEL`, still work in progress | Message rates set by command | No; all parameters on request | About 13 from the project |
| [Bluetooth GATT](ble_gatt.md) | No; 30 seconds, kept locally | No | One request at a time | Read Multiple, prepared writes | None generated |
| [Zenoh](zenoh.md) | Yes, a query's timeout | No | Drop or block per publisher | Queries with wildcards | A Rust core and seven bindings; zenoh-pico in C |
| [ASN.1](asn1.md) | A notation | ROSE's cancel operation | A notation | A notation | Compilers from several vendors |
| [CCSDS and PUS](ccsds_pus.md) | No; commands can run at a set time | No; some services abort their own work | None in PUS | Several parameters in ST[20] and ST[3] | No official code |
| [F Prime](fprime.md) | No | Only sequences and file transfers | A queue that waits for the radio | No; sequences on board | C++ on board; Python on the ground |
| WireWeaver | To a [[server]] on a PC; not to a device | To a server on a PC; not to a device | Chosen per [[stream]]: drop and count, a window, or credit | Yes, [[multi requests]] at one level or across an [[array]] | Rust; Python through the [[dynamic client]]; C99 for data |

gRPC and Zenoh carry a deadline in the request, and gRPC also carries a cancel. WireWeaver does both towards a service
on a PC and keeps a device's handlers free of them. Protobuf, gRPC and FlatBuffers reach the most languages, while
WireWeaver reaches other languages through the dynamic client instead of generated code.

WireWeaver, GATT and PUS put several named items into one request, and a Zenoh query reaches every key its
wildcards match. Cap'n Proto saves round trips the other way: it chains calls that depend on each other.
