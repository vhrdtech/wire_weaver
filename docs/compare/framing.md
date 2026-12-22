---
level: basic
---

# Packing messages into packets

A [[medium]] moves [[frames|frame]] up to a largest size: a 64 byte USB packet, an 8 byte CAN frame, a UDP
[[datagram]]. Messages rarely have that size. A small message alone in a packet wastes most of it, and on USB or a
radio the number of packets per second limits throughput. A large message doesn't fit in one packet at all.

Every framework that runs over such a medium answers four questions:

- **Packing.** Do several small messages share one packet?
- **Splitting.** How does a message larger than a packet travel?
- **Time window.** Does the sender wait a little to collect messages before it sends?
- **Priority.** Can an urgent message skip that wait, or go out before others?

This page compares the answers. The data formats (Protocol Buffers, FlatBuffers and ASN.1) leave all four to the
protocol that carries them, so they have no row here.

## What WireWeaver's framer does

The [[framer]], the crate `ww_framer`, answers all four in one `no_std` crate without an allocator. It runs the same
way on the device and on the host:

- **Packing.** A [[message head]] takes 1 byte for up to 7 bytes of data, and 2 bytes for up to 1023 bytes.
  Requests, replies and events share one 64 byte USB packet. Throughput is then limited by the bus and
  not by the packet rate.
- **Splitting.** A large message travels as `Start`, `Continue` and `End` pieces that fill their frames to the end.
  The `large` and `very_large` features raise the limit to 16 MiB. A checksum per message and a [[frame prefix]] are
  chosen per medium: none on USB, a CRC-32 and a frame counter on UDP.
- **Time window.** Both sides collect messages for the [[accumulation window]] and send a frame when it is full or
  the window is over. The device sets the window at link setup, 1 ms on full-speed USB.
- **Priority.** Every request has a priority from 0 to 7, 2 by default. A request of priority 4 or more is urgent and
  goes out at once, with what was already waiting. The device sends its reply at once too.

The receiver drops a split message whose pieces don't follow each other. With a frame prefix, it never delivers a
message twice or out of order. Two fuzz targets check this, one over a channel that loses, repeats, delays and
corrupts frames. [The framer](../advanced/framer.md) shows the frames and how to configure them for another medium.

## How each framework does it

| Framework | Small messages share a packet | Large messages | Time window | Priority |
|---|---|---|---|---|
| [gRPC](grpc.md) | Write buffers put HTTP/2 frames of many calls into one socket write | Split into HTTP/2 frames of 16 KiB by default | None; TCP_NODELAY is set | None in gRPC; HTTP/2 deprecated its own |
| [Cap'n Proto](capnproto.md) | The C++ RPC writes the messages of one event-loop turn together | Never split; 64 MiB at most by default | Until the end of the turn; TCP_NODELAY is set | None |
| [postcard-rpc](postcard.md) | No: one message per frame | One USB bulk transfer of many packets | None | None |
| [eRPC](erpc.md) | No: one message per frame | Never split; 256-byte buffers by default | None | None |
| [Binder](binder.md) | No packets: one transaction per call | Never split; 1 MB shared by all calls in flight | None | Android kernels pass the caller's thread priority on |
| [MAVLink](mavlink.md) | No: one message per packet | 255-byte payloads; files through MAVLink FTP | None; message rates set by command | None |
| [Bluetooth GATT](ble_gatt.md) | One ATT message per L2CAP packet; several packets per connection event | L2CAP splits over link-layer packets of 27 to 251 bytes | The connection interval, 7.5 ms to 4 s; from 375 µs since Bluetooth 6.2 | None; one request at a time per bearer |
| [Zenoh](zenoh.md) | Batches of up to 64 KiB while the link pushes back | Fragments, up to 1 GiB by default | 1 ms at most, under back-pressure only | 7 levels, a queue each, served in order; `express` skips batching |
| [CCSDS](ccsds_pus.md) | Space Packets fill fixed-length telemetry frames | A packet continues in the next frame; telecommands in segments | Frames at a constant rate, idle data fills the gaps | Virtual channels in a mission-specific order |
| [F Prime](fprime.md) | ComAggregator packs packets into fixed-size frames | Split across frames when spanning is on; files in 512-byte packets | A rate-group tick sends a partly filled frame | ComQueue serves events, files and telemetry by priority |
| WireWeaver | The [[framer]] packs every message, with a 1-byte head for small ones | `Start`, `Continue` and `End` pieces, up to 16 MiB | The [[accumulation window]], 1 ms on full-speed USB | 8 levels; urgent requests and their replies skip the window |

The calling frameworks written for PCs, gRPC and Cap'n Proto, leave packets to TCP. They turn off Nagle's algorithm
and coalesce writes in their own buffers instead. The microcontroller frameworks postcard-rpc, eRPC and MAVLink send
one message per frame and pack nothing.

## The closest relatives

Zenoh does all four, like WireWeaver. Its transport fills batches of up to 64 KiB, and fragments a message that
doesn't fit an empty batch. It holds a batch only while the link pushes back, and for 1 ms at most. A message
published with `express(true)` is never batched. Each of its seven priorities, from `RealTime` to `Background`, has
its own queue, and the sender always takes the most urgent queue first.

CCSDS telemetry packs on a fixed schedule. Space Packets sit back to back in frames of a constant length, and a
pointer in each frame header says where the first packet starts. Frames leave at a constant rate, and idle data fills
what nobody sent. Virtual channels share the link in an order that each mission chooses. Telecommands have a bypass
frame type, which skips retransmission but, as the standard notes, is not sent any sooner.

Bluetooth's time window is the connection interval. The two sides meet once per interval, and either side can ask
for more packets in the same meeting. Each ATT message travels in one L2CAP packet, which the link layer splits as
needed. A bearer carries one request at a time; Enhanced ATT, since Bluetooth 5.2, opens several bearers.

F Prime orders its downlink by priority. `ComQueue` takes events first, then files, then telemetry by default, and a
command changes the order at run time. A full queue drops the newest message by default. `ComAggregator` then packs
packets into fixed-size frames.

## Where WireWeaver differs

- **One framer on every medium.** USB, UDP, RTT and the planned CAN transport use the same crate. Type parameters
  set it up per medium, so a firmware links one implementation.
- **A window on an idle link.** Zenoh batches only under back-pressure, so a lone message on an idle link goes out
  at once. In WireWeaver a message of default priority waits for the window, at most 1 ms on full-speed USB. An urgent
  request skips it.
- **Priority decides when and in which order.** The host sends its waiting requests by priority. A device serves
  them so when its firmware adds a queue for it. The [[hub]] doesn't yet order the requests of different programs:
  SRV-45 hub-priority-queue in [FEATURES.md](https://github.com/vhrdtech/wire_weaver/blob/master/FEATURES.md). Zenoh
  and F Prime also serve their queues in priority order.
- **The reply follows the request.** The device sends its reply to an urgent request at once. A [[handler]] reads the
  priority with `cx.priority()`.

## Sources

- gRPC over HTTP/2: <https://github.com/grpc/grpc/blob/master/doc/PROTOCOL-HTTP2.md>
- HTTP/2 frames and deprecated priorities, RFC 9113: <https://www.rfc-editor.org/rfc/rfc9113>
- grpc-core's write path: <https://github.com/grpc/grpc/blob/master/src/core/ext/transport/chttp2/transport/writing.cc>
- grpc-java's write queue: <https://github.com/grpc/grpc-java/blob/master/netty/src/main/java/io/grpc/netty/WriteQueue.java>
- Cap'n Proto's batching of small messages: <https://github.com/capnproto/capnproto/blob/2170707c15/c++/src/capnp/rpc-twoparty.c++>
- postcard-rpc over USB: <https://github.com/jamesmunns/postcard-rpc/blob/2469ebc/source/postcard-rpc/src/server/impls/embassy_usb_v0_6.rs>
- eRPC's framed transport: <https://github.com/EmbeddedRPC/erpc/blob/e07c7fe6d7/erpc_c/infra/erpc_framed_transport.cpp>
- Binder's transaction buffer: <https://developer.android.com/reference/android/os/TransactionTooLargeException>
- Binder's priority inheritance: <https://source.android.com/docs/core/architecture/hidl/binder-ipc>
- MAVLink packets: <https://mavlink.io/en/guide/serialization.html>
- MAVLink in PX4, one packet per write: <https://github.com/PX4/PX4-Autopilot/blob/main/src/modules/mavlink/mavlink_main.cpp>
- Bluetooth Core 6.3, ATT over L2CAP and the link layer: <https://www.bluetooth.com/wp-content/uploads/Files/Specification/HTML/Core_v6.3/out/en/>
- Zenoh's default configuration: <https://github.com/eclipse-zenoh/zenoh/blob/c244dd2ced40d7d9db41180783ea0ab9605e9097/DEFAULT_CONFIG.json5>
- Zenoh's transmit pipeline: <https://github.com/eclipse-zenoh/zenoh/blob/c244dd2ced40d7d9db41180783ea0ab9605e9097/io/zenoh-transport/src/common/pipeline.rs>
- Zenoh's priorities: <https://docs.rs/zenoh/1.10.2/zenoh/qos/enum.Priority.html>
- Telemetry transfer frames, ECSS-E-ST-50-03C: <https://ecss.nl/standard/ecss-e-st-50-03c-space-data-links-telemetry-transfer-frame-protocol/>
- Telecommand frames and segments, ECSS-E-ST-50-04C (2008)
- F Prime's ComQueue: <https://github.com/nasa/fprime/blob/2954641/Svc/ComQueue/docs/sdd.md>
- F Prime's ComAggregator: <https://github.com/nasa/fprime/blob/2954641/Svc/ComAggregator/docs/sdd.md>
