---
level: advanced
---

# Device tunnels

A [[device tunnel]] is a program's [[connection]] to a device through the [[hub]]. To the program it is the device
itself: link setup, calls, [[streams|stream]] and [[properties|property]] work as over a direct link. This chapter shows
what the hub does to make several tunnels share one device link, where that has limits, and what it costs. It builds on
[Reaching devices through the hub](hub_reaching.md).

## What the hub does

The [[hub]] runs one [[client]] [[event loop]] per open device. It gives each program a link endpoint of its own, as
a device has. It never links the device's [[API crate]]: it reads only a [[request]]'s seq, path and kind.

- **Link setup.** The hub answers a tunnel's link setup with the device's own info. That is its API version and hash,
  its API model version and its accumulation window. It checks the program's link setup against them, as the device
  would.
- **Seq remap.** Every request goes to the device with a seq of the hub's own. Each answer gets the program's seq back
  and goes to that program only.
- **Priority.** The remap keeps a request's priority bits. Requests a program flushed together go on to the device as
  they came, and an urgent request goes out at once. The hub serves its queue to the device in arrival order, not sorted
  by priority across programs.
- **[[Streams|stream]].** The first program that opens a stream opens it on the device. Later programs get the device's
  answer to that open, and the stream's data goes to every program that opened it. The last close closes it on the
  device.
- **[[Observed|observe]] [[properties|property]].** The hub merges every program's observe settings per [[trait level]].
  The latest setting of a property wins, and the budget is the largest asked for. Updates go to every program that
  observes the level.
- **[[Mount slot|mount slot]].** Requests into a slot can name the API they were built for. Only programs that name the
  same API share a stream or an observed level there. The hub sends one that names another API to the device on its
  own, and the device refuses it unless that API is mounted now. The hub's own requests into the slot, such as the last
  close, name the API of the program they are for.
- **[[Introspection|introspection]]** is fetched from the device once and answered from the hub's copy afterwards.
  That of a [[mount slot]] is fetched each time, as another module can be mounted there.
- **Queues.** What goes to a program waits in its queue. Stream data and property updates beyond 1 MiB are dropped
  and counted. A program that doesn't read thus can't hold up the device or the others. Answers and stream sidebands
  are never dropped.
- **Newer programs.** A request whose envelope the hub can't decode goes to the device as it is, with only its seq
  changed.

## Open and close

The [[hub]] opens a device when the first program asks for it. It closes the device 30 s after the last one left, the
*linger*, which `WW_HUB_LINGER` (seconds) or `HubConfig::linger` changes. A device whose clock the hub steers stays
open longer, as [Clock sync in the hub](hub_clock_sync.md) explains, and `ww hub take` keeps one open without
programs.

While the hub holds a device, it writes the device's lock file with mode `hub`. A program that opens the device
directly gets a busy error naming the hub ([Who holds a device](hub_captures.md#who-holds-a-device)). To the hub,
a program killed in the middle of a [[stream]] is a closed socket. Its streams and [[observe]] settings are dropped as
if it had closed them.

## Limits

- [[Stream|stream]] [[sinks|sink]] and the [[sideband]] of a shared stream belong to the first program that opened
  the stream. So do the acknowledgements, resend [[requests|request]] and credit of a [[counted stream]] or a
  [[reliable stream]].
- Streams opened on a trait path are not counted per program. Each open and close goes to the device.
  [[Events|event]] of a path the [[hub]] didn't see opened go to every program.
- Loopback test messages are echoed to the program that sent the last ones, so `ww usb-loopback` through the hub runs
  one at a time.

## What it costs

Every message crosses a [[local socket]] twice more, program to [[hub]] and hub to program, and each crossing wakes
another process. The hub serves on one thread (`ww_hub::run_blocking`), so inside it a message moves from task to task
without waking another thread. What a tunnel costs depends more on how deeply the CPU sleeps between messages than on
the hub's own work:

- With a device in the hub's own process, the hub adds about 35 µs per round trip on an idle PC.
- Over USB, the hub's round trip to the device is as fast as a direct [[client]]'s. The two extra wakes cut 16-byte
  round trips by 10 % to 25 % on an idle PC. While other programs keep the cores busy, the cut is 3 % to 13 %.
- Messages that don't wait for each other, such as [[stream]] data or several [[requests|request]] sent together, are
  not slowed down. Their throughput is the same as direct within the run-to-run spread.

`tests/hub/examples/hub_loopback.rs` runs the test of `ww usb-loopback` directly and through a hub of its own in
alternating rounds, and compares the medians:

```sh
cargo run --release -p hub --example hub_loopback -- usb:c0de:cafe:<serial> [seconds] [packet size|max] [rounds]
```

Medians of 7 rounds of 2 s per stage on an idle Apple M1 under Asahi Linux, direct and then through the hub:

| Device | Size | Round trips/s | Host to device | Device to host |
|---|---|---|---|---|
| portwright (USB FS) | 16 B | 3373 → 2883 (−15 %) | 8859 → 7440 msg/s | 26118 → 26111 msg/s |
| portwright (USB FS) | max | 350 → 345 (−1 %) | 735 → 767 kB/s | 537 → 535 kB/s |
| b200 (USB FS) | 16 B | 2461 → 1886 (−23 %) | 12554 → 10087 msg/s | 38429 → 38614 msg/s |
| b200 (USB FS) | max | 112 → 131 (+17 %) | 362 → 457 kB/s | 547 → 552 kB/s |
| B135 (USB HS) | 16 B | 6252 → 4474 (−28 %) | 16701 → 16013 msg/s | 159730 → 159029 msg/s |
| B135 (USB HS) | max | 1060 → 1088 (+3 %) | 11.0 → 12.7 MB/s | 18.9 → 20.4 MB/s |
| in the hub's process | 16 B | 36771 → 16131 (−56 %) | 25620 → 25489 msg/s | 698446 → 667606 msg/s |

Single runs swing by ±15 % on a PC that does other work, so compare medians of several rounds.

## The bytes of a connection

Every [[connection]] to the [[hub]], or to any process serving on a [[local socket]], starts with a preamble from
the [[client]]. The [[server]] answers it, and then the connection carries [link layer](link_layer.md) messages. A
local socket delivers every byte in order, so the [framer](framer.md) isn't used.

| Direction | Bytes |
|---|---|
| client → server | `"WWHB"`, version (u8, 2), target (u8), key length (u16 LE), key (UTF-8), trailer length (u16 LE), entries |
| each entry | tag (u8), length (u8), value |
| server → client | `"WWHB"`, version (u8, 2), status (u8), hub version length (u8), hub version (UTF-8) |
| then, both ways | length (u32 LE, counting kind and payload), kind (u8), payload |

- **Target.** 0 is the hub's own API, without a [[device key]]. 1 is a device by its device key; a process serving a
  single device accepts any device key, and the client sends an empty one. 2 is a service by its name, one of several
  APIs a server serves on one listener ([byte streams](../transport/byte_streams.md)).
- **Trailer.** Tags 1 and 2 carry the client's `ww_link` and `ww_client_server` versions, each as three u32 LE. Tag 3
  names an adopted link ([Handover](hub_handover.md#live-handover)). Tag 4 carries the client's
  [[generations|generation]], the bytes of its [link hello](link_sessions.md#the-hello). A reader skips the tags it
  doesn't know.
- **Status.** One of the codes in the table below. The server closes the connection after any status but 0, and
  the client's connect error says which.
- **Frozen.** What is in the preamble never changes. Later fields come only as new trailer entries, so two programs
  built years apart can at least tell each other what they are. A server reads version 1 too, which has no trailer.

| Status | Meaning |
|---|---|
| 0 | ok |
| 1 | no such device |
| 2 | held by another program |
| 3 | preamble version not served |
| 4 | the client's versions not served ([Version skew](hub_handover.md#version-skew)) |
| 5 | the device is lent for a while ([Claims](hub_claims.md#lending-to-another-program)) |
| 6 | target not served |
| 7 | no service of that name |
| 8 | the server is busy |

## Where to go next

- [Handover](hub_handover.md): what happens to the tunnels when the [[hub]] restarts, and how a direct holder hands its
  device to the hub.
- [Claims](hub_claims.md): [[resources|resource]] one program has to itself while others share the device.
