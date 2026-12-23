---
level: advanced
---

# The link layer

Every [[transport]] of WireWeaver carries the same messages: [[requests|request]] and replies of your API, and a
few messages that keep the [[connection]] itself going. The [[link layer]], the crate `ww_link`, defines those
messages and how they go into [[frames|frame]]. This chapter shows them by hand, with no device, on one PC. Read it
to write a transport of your own, or to read the bytes of a link that a tap recorded.

The chapter uses the example `link_tour`, in [`examples/link_tour/src/lib.rs`]. Run it to see everything this chapter
and [The framer](framer.md) show:

```sh
cargo run -p link_tour --example link_tour
```

## Where it sits

A message passes four layers on its way to the [[medium]]. Each one only knows the one below it.

| Layer | Crate | Does |
|---|---|---|
| Your API | generated code, `ww_client_server` | Requests, replies, events and stream items as bytes. |
| Link | `ww_link` | Gives each message a kind; opens, checks and ends the connection. |
| [[Framer]] | `ww_framer` | Packs messages into frames of the medium's size, splits large ones. |
| Medium | USB, UDP, RTT, WebSocket | Moves frames. |

The API's bytes are all one kind of link message, data. The [[link layer]] adds nothing to them. A [[request]]
crosses the link as the bytes `ww_client_server` wrote, after a [[message head]] of one or two bytes that the
[[framer]] adds.

## Message kinds

A link message is a kind and a payload. The kind is a number from 0 to 14, and the [[framer]] carries it in the
[[message head]] next to the payload's length. [`ww_link::Message`] is a decoded message and [`ww_link::Kind`] its number.

| Kind | Name | Sent by | Payload |
|---|---|---|---|
| 0 | `Data0` | host | Bytes of your API: [[requests|request]]. |
| 1 | `Data1` | hosts and nodes of a bus | [Chorus](../api/chorus.md) messages, to a node, a group or every node; they need no session. A device without a Chorus node drops them. |
| 2 | `Data2` | device | Bytes of your API: replies, [[events|event]], and stream items. |
| 3 | `Nop` | both | None: sent alone right before a hello. |
| 4 | `Hello` | both | The frozen hello, see [Link sessions](link_sessions.md). |
| 5 | `DeviceInfo` | device | Its versions, its API hash, its largest message. |
| 6 | `LinkSetup` | host | Its versions and its largest message. |
| 7 | `LinkReady` | device | The setup token: the link is up. |
| 8 | `Ping` | host | None: sent when nothing else was for 3 s. |
| 9, 10 | `GetStats`, `Stats` | host, device | Statistics of the link, not defined yet. |
| 11 | `Loopback` | host | Test data, to be sent back as many times as asked. |
| 12 | `Disconnect` | both | Why: the program stops, the device reboots, the versions don't match. Then the role of the sender, in one byte. |
| 13 | `DevicePing` | device | None: the device's ping. |
| 14 | `DeviceLoopback` | device | The answer to `Loopback`. |

Kinds 0 to 2 are data, the rest control the link. Only data reaches your code. The link sends control messages as
soon as they are written, while data waits a moment to share a [[frame]], as [The framer](framer.md#latency) explains.

### Who sent a message

Every message tells whether a host or a device sent it. For most of them the kind is enough. A hello and a
`Disconnect` carry the role of their sender in the payload, and [`ww_link::sender_of`] reads it from either place. Chorus
messages and `Nop` belong to no session, so they have no such role.

This matters where two nodes of a bus use each other's API. Each node is then a [[server]] in one session and a
[[client]] in the other, under the same [[node id]], and only the direction of a message says which session it is of. A
server drops what another server sent, and a client drops what another client sent. Neither counts such a message as
a sign of life, so a session whose other end stopped still ends after 10 s.

The rule is the same on every [[medium]], also where only one session is possible, such as USB. A tap can therefore tell
the direction from the bytes of a message alone.

## Sending messages

[`ww_link::Message::encode`] turns a message into its kind and payload. Data comes back as it is; a control message is
written into a scratch buffer. The [[framer]]'s `write` then appends both to the [[frame]] being filled. This function
of the example packs messages into 64 byte frames, the packet size of a full-speed USB bus:

```rust
--8<-- "examples/link_tour/src/lib.rs:send"
```

[`ww_link::FramingTx`] is the framer with the configuration of a [[medium]], here [`ww_link::UsbFraming`]. Both ends of a link must use
the same one. `write` returns `false` when the frame is full: the function sends the frame and writes the same
message again, and the framer goes on where it stopped.

Four messages, of 12, 20 and 150 bytes and a ping, become four packets:

```text
--8<-- "docs/generated/link_tour/packing.txt"
```

The 150 byte message did not fit what was left of the first packet. It starts there, fills packet 2 and ends in packet 3.
Each piece has a [[message head]] of its own; [The framer](framer.md) explains its bytes.

## Receiving messages

The receiving side copies each [[frame]] into the [[framer]] and takes messages out of it until there are none.
[`ww_link::Message::decode`] then reads a message from its kind and payload:

```rust
--8<-- "examples/link_tour/src/lib.rs:receive"
```

[`ww_link::FramingRx`] holds the pieces of a split message until its last one comes. Its buffer therefore needs room
for the largest message and one frame more. The receiver drops and counts a message that doesn't decode, and the link
goes on. A kind that is not known gives [`ww_link::Error::UnknownKind`], and a payload that doesn't read gives [`ww_link::Error::Malformed`].

## Framing per medium

Each [[medium]] has one framing: the [[framer]]'s [[message head]], checksum, tail and [[frame prefix]] for it. The
framing adds a checksum where the medium doesn't check [[frames|frame]] itself. It adds a frame prefix where frames can
be lost or come twice.

| Medium | Framing | Checksum | Frame prefix |
|---|---|---|---|
| USB | [`ww_link::UsbFraming`] | none: USB checks every packet | none |
| USB with a frame counter | [`ww_link::UsbSeqFraming`] | none | frame counter |
| UDP | [`ww_link::UdpFraming`] | CRC-32 on every message | frame counter |
| RTT | the USB framing | none | none |
| WebSocket | no framer | WebSocket delivers whole messages | none |

On WebSocket each link message is one WebSocket message: its kind byte, then its payload. WebSocket already keeps
messages whole and in order, so it needs no framer.

## Time limits

Two time limits in `ww_link` keep a quiet link alive and find a dead one.

| Name | Value | What |
|---|---|---|
| [`ww_link::PING_INTERVAL_MS`] | 3000 | A side that sent nothing for 3 s sends its ping. |
| [`ww_link::PEER_TIMEOUT_MS`] | 10000 | A side that received nothing from the other one for 10 s ends the link. |

A device that is busy for a few seconds, erasing flash for example, therefore keeps its link.

## Features

`ww_link` is `no_std` without an allocator. Its `std` feature adds [[owned]] forms of [`ww_link::DeviceInfo`] and
[`ww_link::LinkSetup`], which the host's [[client]] uses. `defmt` formats its types for firmware logs. The
[[framer]]'s [[message heads|message head]] can describe messages of up to 16 MiB. The largest message of a link is what both sides
say in link setup.

## Where to go next

- [Link sessions](link_sessions.md) opens a link: the hello, the versions it checks, and how the host and the device
  run the link.
- [The framer](framer.md) explains the [[message heads|message head]], checksums and [[frame prefix]] of the [[frames|frame]] above.
