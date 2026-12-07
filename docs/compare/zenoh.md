---
level: basic
---

# WireWeaver and Zenoh

Zenoh is a protocol for publishing, storing and querying data across a network of machines and devices. It comes from
the Eclipse Foundation, and ROS 2 supports it as a middleware. Zenoh moves bytes between keys such as
`robot/arm/joint3/angle`, from any number of publishers to any number of subscribers. WireWeaver defines one typed API
per device instead. The two overlap where a host reads values from devices, and they differ in what they know about
those values.

## What each one is

Zenoh names data with key expressions: paths with `/` between their parts and wildcards such as `*` and `**`. A
publisher puts values on a key, and every subscriber whose expression matches gets them. A queryable answers `get`
requests on its keys, and a storage keeps the latest values for later queries. Peers find each other by multicast or
through routers, and routers form a mesh between networks.

A WireWeaver API is a Rust trait with [[method]], [[property]], [[stream]] and [[sink]] items. One macro generates the
device's [[server]] and the host's [[client]]. A host connects to one device at a time. The device can keep its
[[introspection]] data in flash and send it on request, so that tools know every item and its type.

## Side by side

| | Zenoh | WireWeaver |
|---|---|---|
| Model | Keys with publishers, subscribers, queryables and storages | One API per device: methods, properties, streams and sinks |
| Who talks to whom | Any node to any node, routed through a mesh | A host and a device; a [[hub]] shares a device between programs on a PC |
| Payloads | Opaque bytes with an optional encoding tag | Typed values in [[ShrinkWrap]] |
| Schema and evolution | None in the protocol | Types that grow with defaults, [[wire version]] lines, the [[evolution checker]] |
| Request and reply | A `get` with an untyped parameter string, zero or more replies | A method call with typed arguments and a typed result or error |
| Watching a value | Subscribe to its key | [[observe]] a property with a mode: on change, periodic, or on change with a heartbeat |
| Discovery | Multicast or gossip scouting; wildcard queries list keys | Optional: the device keeps its [[introspection]] data in flash and sends it on request |
| Transports | TCP, UDP, QUIC, TLS, WebSocket, serial, shared memory, Unix sockets | USB, RTT, UDP, WebSocket; TCP and local sockets on a PC |
| Microcontrollers | zenoh-pico in C, on Zephyr, FreeRTOS, ESP-IDF, Arduino and more | `no_std` Rust without an allocator |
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

## Which one fits

Zenoh fits systems of many machines that share data without knowing each other: robots, vehicles and fleets, from cloud
to microcontroller. Its routing, storage and access control per key serve that well.

WireWeaver fits a device and the host that controls it, with an API whose types every tool knows. It also fits
microcontrollers without an RTOS or a network stack.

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
