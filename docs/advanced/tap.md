---
level: advanced
---

# Capturing traffic

The link tap sees everything that crosses a link. It sees each [[frame]] as it crossed the [[medium]], and each link
message on its way to the [[framer]] or back. It also sees what the bytes don't show, such as connected and
disconnected. A capture tool implements the tap and stores what it gets. WireWeaver itself stores nothing; it only
calls the tap.

## A tap of your own

A tap is the trait [`ww_tap::Tap`] of the crate `ww_tap`, `no_std`. This one writes a line per record:

```rust
--8<-- "examples/thermometer/tests/it/tap.rs:tap"
```

The host's [[client]] takes a [`wire_weaver_client::tap::TapSource`] in its config and makes a tap for each link it opens:

```rust
--8<-- "examples/thermometer/tests/it/tap.rs:config"
--8<-- "examples/thermometer/tests/it/tap.rs:config_rest"
```

One read of `gain` from the simulated thermometer records this:

```text
--8<-- "docs/generated/thermometer/tap.txt"
```

The host reaches the thermometer here over an in-process WebSocket, which has no [[framer]]. There are therefore no
[[frames|frame]]: each link message is one WebSocket message. Over USB or UDP, a `frame` record comes with every packet
or [[datagram]].
[Link sessions](link_sessions.md) explains the messages of link setup.

## What the tap costs

The tap only copies bytes. Linking [[frames|frame]] to messages, statistics and decoding happen in whoever reads the
records.

- **Host.** A [[client]] without a tap copies nothing. The client drops a tap that panics, and its link goes on;
  `TapSource::on_lost` hears of it.
- **Device.** `ww_device`'s framed transmitter and receiver take a tap with `with_tap`. The default, `NoTap`, has
  empty inline calls, so a firmware without a tap is the same size.

`wants_frames` and `wants_messages` say whether a tap wants frames and messages at all, so a [[transport]] skips the work
around them otherwise.

## Records

The records are WireWeaver types, the [[streams|stream]] of the trait `ww_tap::LinkTap`:

| Stream | Holds |
|---|---|
| `session` | The medium, the framing, the frame size, the peer, and the device's `DeviceInfo` once the link is up. |
| `events` | Connected, link ready, disconnected, errors, lost records, closed. |
| `tx_frames`, `rx_frames` | Frames each way. |
| `tx_messages`, `rx_messages` | Link messages each way. |
| `client_map` | On a server, which client sent a request. |

Every [[frame]] and message has a number, so a reader sees a missing one. A producer that couldn't keep records says
so with `LinkEvent::Lost`, so no loss is silent. A closed link records `LinkEvent::Closed`.

The session's peer names the device: a USB serial number or an address. Two devices of one API recorded into one
capture therefore stay apart, and one device is the same in every capture and after a reconnect.

The id of an [arming](arming.md) and the token of a [hold](holds.md) are zeros in the messages the host's [[client]] records. Recorded frames, and the
client's log of raw frames at `trace` level (off by default), are the bytes of the wire and contain it.

### Frames on CAN

A CAN frame needs its identifier to be read: it holds the sender, the destination, the priority and a counter. On
classic CAN it also holds the head of the [[framer]]. So a record of a CAN frame is the identifier (4 bytes, little
endian), then the data field. `ww_tap::split_can_frame` splits them, and `ww_link::can::CanId::from_raw` reads the
identifier.

A bus carries the frames of many nodes. The tap of a connection gets only these:

- **Sent.** The frames of this connection's messages, in the order they go to the interface. A message with a higher
  priority can overtake another one, so this order can differ from the order of the messages. The host's own Chorus
  messages (`ChorusPort`) are not recorded, because they belong to no connection.
- **Received.** The frames of the connected node that the host takes in. These include its Chorus messages, which have
  no message record because they belong to no connection. Repeated frames are not recorded; `CanBus::stats` counts
  them.

## Captures and decoding

A capture file is made of tape blocks, written and read by the crates of
[ww_tools](https://github.com/vhrdtech/ww_tools). The tape format has its own book at
[tape.vhrd.tech](https://tape.vhrd.tech/). The capture holds the device's API bundle, so any PC can explain it,
without the device.

The decoder of ww_tools takes the records of a live link or the blocks of a capture, and gives:

- **Linkage.** The decoder cuts every [[frame]] into its pieces with the [[framer]]'s own code. Each message then
  knows the frames it came in, and a lost frame shows as the message it broke.
- **A cross-check.** The decoder compares each message it reassembles with the message the [[transport]] recorded;
  a difference is a framer bug.
- **The API.** The decoder reads data messages as [[requests|request]] and replies of the device's API, and pairs
  each reply with its request.
- **Statistics.** Per link and direction: frames, their fill, messages per frame, split messages, missing frames,
  latency, and per [[method]] its calls and reply times.

Live records and saved blocks go through the same code, so a capture decodes exactly as the live session did. On USB,
the frame counter of [USB inside](usb_inside.md#a-frame-counter-for-diagnostics) adds lost and repeated packets to the
statistics.

## Where to go next

- [Sharing a device](hub_sharing.md) lets several programs on one PC use one device through the [[hub]]. The hub can
  also record a device's traffic.
