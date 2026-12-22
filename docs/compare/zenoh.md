---
level: basic
---

# WireWeaver and Zenoh

Zenoh is a protocol for publishing, storing and querying data across a network of machines and devices. It comes from
the Eclipse Foundation, and ROS 2 supports it as a middleware. Zenoh moves bytes between keys such as
`robot/arm/joint3/angle`, from any number of publishers to any number of subscribers. A WireWeaver [[connection]]
joins one host and one device, so the closer counterpart to Zenoh is WireWeaver on a shared bus.

Part of WireWeaver on a bus exists today, and its bus protocol is planned. This page compares Zenoh with both and marks
what is planned.

## What each one is

Zenoh names data with key expressions: paths with `/` between their parts and wildcards such as `*` and `**`. A
publisher puts values on a key, and every subscriber whose expression matches gets them. A queryable answers `get`
requests on its keys, and a storage keeps the latest values for later queries. Peers find each other by multicast or
through routers, and routers form a mesh between networks.

A WireWeaver API is a Rust trait with [[method]], [[property]], [[stream]] and [[sink]] items. One macro generates the
device's [[server]] and the host's [[client]]. The device can keep its [[introspection]] data in flash and send it on
request, so that tools know every item and its type.

## WireWeaver on a bus

A bus such as CAN joins many nodes on one medium, and WireWeaver reaches it in three steps. The first exists today,
and the other two are planned in the
[feature tracker](https://github.com/vhrdtech/wire_weaver/blob/master/FEATURES.md):

- **[`ww_can_bus`](../std_library/ww_can_bus.md)**, the [[standard library]]'s API of CAN controllers. A USB-CAN
  adapter, a gateway or a node with a CAN port serves it. A host configures the bus, sends frames and receives them
  with their times and losses. WireWeaver types the adapter here, while the frames on the bus carry whatever the nodes
  speak.
- **Calls to one node** (TR-6, planned). A host calls one node of a CAN or CAN FD bus by its node id, as it calls a
  USB device. The source, the destination and the priority go into the 29-bit CAN identifier.
- **Chorus** (CBUS-1 to CBUS-10, partly built), the bus counterpart of the one-to-one protocol. A request goes to one node,
  a group or all nodes, and the host collects one reply from each. Nodes run different firmware and share traits,
  which a request names by a short global id.

Chorus is the part that Zenoh resembles: both send one request to many nodes and gather the answers. They differ in
scale. Zenoh routes between networks of any size, while Chorus serves the nodes of one bus with tight timing.

## Side by side

The WireWeaver column describes Chorus, unless a cell says otherwise. Its messages and the node side are built, while the
host client, discovery, and time sync are planned.

| | Zenoh | WireWeaver on a bus |
|---|---|---|
| Model | Keys with publishers, subscribers, queryables and storages | Traits on each node; requests to one node, a group or all nodes |
| Who talks to whom | Any node to any node, routed through a mesh | A host and the nodes of one bus; today a host reaches a bus through a `ww_can_bus` adapter |
| Payloads | Opaque bytes with an optional encoding tag | Typed values in [[ShrinkWrap]] |
| One request, many answers | A `get` reaches every matching queryable, and the answers end with a final message or at the timeout | A request to a group, and a result per node: answered, failed, missing, incompatible or late |
| Writing many values | A put on a key: every subscriber gets the same value | One frame with a value for each member of a group, applied together at a sync |
| Who is there | Liveliness tokens: subscribers see a token appear, and see it vanish when its node leaves | A heartbeat from every node and a roster on the host, which also flags a node that stops publishing a role |
| Time | Timestamps from a hybrid logical clock; routers stamp the data that has none | Sync frames with hardware timestamps steer each node's clock, and requests can run at a shared time |
| Schema and evolution | None in the protocol | Types that grow with defaults, [[wire version]] lines, the [[evolution checker]] |
| Media | TCP, UDP, QUIC, TLS, WebSocket, serial, shared memory, Unix sockets; no CAN link | CAN and CAN FD first, then RS-485 and UDP multicast |
| Microcontrollers | zenoh-pico in C, on Zephyr, FreeRTOS, ESP-IDF, Arduino and more | `no_std` Rust without an allocator; today, one-to-one links only |
| Rust | The `zenoh` crate needs `std` and tokio; a `no_std` port is in early development | Server `no_std`, client `std` |
| Security | TLS and mutual TLS, user and password, access control per key | None on device links; services on a PC have an [[authorization hook]] |

## Keys and typed items

In Zenoh, the key is the whole contract. A subscriber to `robot/**/temperature` receives every value published under a
matching key. It must already know how to decode the bytes, because the protocol does not say. The optional encoding tag
names a format, such as JSON, CBOR or protobuf, and the documentation of Zenoh's own serializer calls Zenoh an untyped
protocol.

In WireWeaver, the API is the contract. Each item has a Rust type, and the type carries its unit and its bounds. A
temperature is a `Fixed<Kelvin, Centi, i16>` with a Celsius origin, and a host knows it from the [[API crate]] or from
the device's [[introspection]] data. In exchange, a WireWeaver item lives on one device, and a host reaches it there.

## Small devices

zenoh-pico brings Zenoh to microcontrollers that run an RTOS or Arduino, over TCP, UDP or a serial line. A 2022 post
puts its full feature set under 50 KB of flash. A 2025 post measures about 80 KB of flash and 12 KB of RAM on the
Raspberry Pi Pico W board. The device then joins the same key space as the rest of the system.

The smallest WireWeaver [[server]] with one [[method]] takes 13 206 bytes of flash on a Cortex-M0+, without an RTOS or a
network stack. Over USB it needs no IP at all. [What a server costs in flash](../articles/flash_budget.md) breaks down
that number. The measurements differ in chip, compiler and features, so they show the scale, not a ratio.

## Using both

The two can work together. A program on a PC can hold a WireWeaver [[connection]] to a device and publish the values it
[[observes]] on Zenoh keys. Other machines then subscribe to them, and the program turns their requests into calls on
the device. The device keeps its small, typed API, and the network sees the device's data like any other.

## Types and the shape of an API

| | Zenoh | WireWeaver |
|---|---|---|
| Types | Bytes; the zenoh-ext serializer adds integers, floats, strings, lists, maps and tuples, without a schema | Integers of any width up to 64 bits and 128-bit ones, `f32`, `f64`, strings, lists, fixed arrays, `Option`, `Result`, tuples, structs, enums with data, generics and recursive types; [[bounds]] and units in the type; no map type |
| Many instances of one interface | Keys that differ in one chunk, matched with wildcards such as `room275/*/temperature` | An [[array]] of traits, properties, streams or sinks, such as `port[]`; the device checks each index before a handler runs |
| Items found by a key | Keys are the only addressing; a query reaches every queryable whose key matches | A [[keyed array]]: elements found by any key without a float; the client caches each key's index |
| APIs attached at run time | Any node declares or retracts subscribers and queryables at any time | A [[mount slot]]: an API served by another process or a loaded module, learned at run time |
| Identity of an API | None for payloads; an encoding tag with a free-form schema string | The [[wire version]], checked at link setup, and the [[API hash]], 8 bytes of SHA-256 over the API's description |
| Shared interfaces | None in the protocol; conventions such as ROS 2's key layout, which puts a type hash in each key | Traits of any crate, attached with `ww_impl!`; the [[standard library]]'s traits have [[global trait paths]], so tools find them on any device |
| Errors | A reply can be an error with any payload; no standard codes | Each method's own error type, [[common errors]] such as `Busy`, and framework errors that name where they arose |

Zenoh's only structure is the key. Many instances are keys that differ in one chunk, and a query reaches every queryable
whose key matches. A WireWeaver array and its keyed form live on one device, and the device lists the valid indices.

Zenoh carries no schema identity: the payload has an encoding tag and a free-form schema string. ROS 2 over Zenoh adds a
type hash to each key, so that publishers and subscribers of different types never meet. WireWeaver compares the
[[wire version]] once per link, and the [[API hash]] names the exact revision.

## Calls over time

| | Zenoh | WireWeaver |
|---|---|---|
| Timeouts | A query carries its timeout, and routers end a query with a timeout reply when it runs out; 10 seconds by default | Set per call by the [[client]]; a [[server]] on a PC also receives the deadline with the request and drops the request when it runs out; a device does not |
| Cancelling a call | Local only: the querier drops the query, and queryables never learn of it | A call whose future is dropped is cancelled; a server on a PC learns of it and stops the [[handler]]; a device does not |
| Flow control | Per publisher: drop or block when a queue is full, and seven priorities with a queue each | Chosen per [[stream]]: a host queue that drops and counts each loss, a window of bytes for [[reliable streams]], or credit in bytes for [[credit sinks]] |
| Large data | Messages larger than a batch or the link's MTU travel in fragments | Each side states its longest message at link setup, and the framer splits a message over packets; streams carry results longer than that |
| Several items in one request | A query on a key expression with wildcards gets one reply per matching key; a put writes one key | A [[multi request]] reads, writes or calls several items at one level, or one item across a whole [[array]]; each item answers in its own slot, and a [[server]] opts in with `multi_req = true` |
| Small messages in one packet | Batches of up to 64 KiB while the link pushes back, held 1 ms at most; `express` skips batching | The [[framer]] packs requests, replies and events into one frame during the [[accumulation window]], 1 ms on full-speed USB; a small message's head is 1 byte |
| Urgent traffic | Seven priorities, each with its own queue, served most urgent first | A priority from 0 to 7 on every request; 4 and up skips the accumulation window, and so does its reply; queues served in priority order are planned |

[Packing messages into packets](framing.md) compares how each framework fills its packets.

Zenoh carries a query's timeout to the routers, as a WireWeaver client carries a deadline to a service on
a PC. A Zenoh publisher chooses whether to drop or wait when its queue is full. A WireWeaver [[stream]] chooses
between dropping and counting losses, a window, and credit.

## Metadata, languages and tools

| | Zenoh | WireWeaver |
|---|---|---|
| Metadata of an item | None in the protocol; a payload has a free-form encoding string and optional attachments | Doc comments, optional in the [[introspection]] data; units and [[bounds]] in the type; [[effects]], [[claims]] and labels as typed attributes, with the effects mapped to MCP tool annotations |
| Languages | A Rust core with Python, C, C++, Java, Kotlin, Go and TypeScript; zenoh-pico in C for microcontrollers | Rust on devices and hosts; Python and other dynamic clients without generated code; C99 reads and writes [[ShrinkWrap]] |
| Tools | The `zenohd` router with storage and REST plugins; a Wireshark dissector | `ww`: list, introspect, call, observe and stream; `ww api check` and `diff` for API changes; a Python console; a [[hub]] that shares a device between programs |
| Maturity | First released in 2020, 1.0 in 2024, an Eclipse project; a Tier 1 middleware of ROS 2 since Kilted | Started in 2020; pre-1.0, 0.4 on crates.io; each wire break starts a new [[wire version]] line |

Zenoh carries bytes and leaves their meaning to the application, so its tools show keys and payloads. A
WireWeaver tool shows each item with its type, unit and doc comment, because the API describes them. Zenoh has many
more languages and a large community around ROS 2.

## Which one fits

Zenoh fits systems of many machines that share data without knowing each other: robots, vehicles and fleets, from cloud
to microcontroller. Its routing, storage and access control per key serve that well.

WireWeaver fits a device and the host that controls it, with an API whose types every tool knows. It also fits
microcontrollers without an RTOS or a network stack. On a CAN bus it types the adapter today. Chorus, once built, will
fit the nodes of one bus that act together on tight timing.

## Sources

- What Zenoh is: <https://zenoh.io/docs/overview/what-is-zenoh/>
- Abstractions: <https://zenoh.io/docs/manual/abstractions/>
- Deployment and topologies: <https://zenoh.io/docs/getting-started/deployment/>
- Payload encoding: <https://spec.zenoh.io/spec/1.0.0/concepts/encoding.html>
- Serialization and the untyped protocol: <https://github.com/eclipse-zenoh/roadmap/blob/main/rfcs/ALL/Serialization.md>
- Access control: <https://zenoh.io/docs/manual/access-control/>
- zenoh-pico: <https://github.com/eclipse-zenoh/zenoh-pico>
- zenoh-pico footprint, 2022: <https://zenoh.io/blog/2022-06-09-zenoh-pico-above-and-beyond/>
- zenoh-pico on the Raspberry Pi Pico, 2025: <https://zenoh.io/blog/2025-01-08-introducing-raspberry-pi-pico-support-in-zenoh-pico/>
- The `no_std` port: <https://github.com/eclipse-zenoh/zenoh-nostd>
- ROS 2 middleware tiers: <https://www.ros.org/reps/rep-2000.html>
- Request extensions: timeout, target and budget: <https://docs.rs/zenoh-protocol/latest/src/zenoh_protocol/network/request.rs.html>
- Congestion control: <https://docs.rs/zenoh/latest/zenoh/qos/enum.CongestionControl.html>
- Query targets: <https://docs.rs/zenoh/latest/zenoh/query/enum.QueryTarget.html>
- Consolidation: <https://docs.rs/zenoh/latest/zenoh/query/enum.ConsolidationMode.html>
- Liveliness: <https://docs.rs/zenoh/latest/zenoh/liveliness/index.html>
- Timestamps: <https://docs.rs/zenoh/latest/zenoh/time/index.html>
- Links: <https://github.com/eclipse-zenoh/zenoh/tree/main/io/zenoh-links>
- The Wireshark dissector: <https://github.com/eclipse-zenoh/zenoh-dissector>
- ROS 2 Kilted with Zenoh as Tier 1: <https://discourse.openrobotics.org/t/ros-2-kilted-kaiju-release/43902>
