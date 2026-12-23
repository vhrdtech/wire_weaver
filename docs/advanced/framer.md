---
level: advanced
---

# The framer

A [[medium]] moves [[frames|frame]] up to a largest size: a 64 byte USB packet, an 8 byte CAN frame, a UDP
[[datagram]]. Messages rarely have that size. The [[framer]], the crate `ww_framer`, packs small
messages into one frame and splits a large one over several. It is `no_std` and needs no allocator.

This chapter shows its frames and how to configure it for a medium of your own. It builds on
[The link layer](link_layer.md) and its example `link_tour`.

## Packing and splitting

The [[link layer]] chapter sent four messages over USB with 64 byte packets. The figure draws the four packets,
each one [[frame]].

<figure class="vz-figure" markdown="0">
--8<-- "docs/generated/link_tour/frames.svg"
<figcaption>The request and the event share packet 1. The 150 byte answer starts in the rest of it and ends in
packet 3, next to the ping's head.</figcaption>
</figure>

Each message, and each piece of a split one, starts with a [[message head]]. The head holds three things:

| Field | Meaning |
|---|---|
| kind | `Full` for a whole message; `Start`, `Continue` or `End` for a piece of a split one. |
| user kind | A number the layer above chooses: the [link message kind](link_layer.md#message-kinds). |
| length | The whole length for `Full` and `Start`, the length still to come for `Continue` and `End`. |

For data, a head is one byte for lengths up to 7 bytes, and two bytes for lengths up to 1023 bytes. The
[packing transcript](link_layer.md#sending-messages) shows both. The `large` and `very_large` features add longer
forms, for messages of up to 16 MiB in size. A user kind of 3 or more, such as a link control message, takes one byte
more.

`Start` and `Continue` pieces fill their frame to its end. The receiver therefore needs every frame exactly as it was
sent; USB, CAN and UDP keep frame lengths. [The framer on the wire](../nomicon/framer_head.md) has the bytes of each
head form.

## Writing and reading

[`ww_framer::Tx::write`] appends a message to the [[frame]] being filled. It returns `true` when the whole message is in,
and `false` when the frame is full: send the frame, then call `write` again with the same message. A message too
large for any head is an error. [`ww_framer::Tx::flush`] returns the frame's length and starts the next frame.

`Tx` never sends anything by itself, so the caller decides when a frame goes out. A frame doesn't have to be full: a
message sent alone in a 64 byte packet costs a short packet, and arrives sooner.

[`ww_framer::FramedRx::stage`] copies a received frame in, and `reassemble` with `message` takes the messages out of
it, one at a time, as the [receive function](link_layer.md#receiving-messages) showed. Whole messages come out of the
frame without a copy. A split message comes out once its last piece arrived, and a piece that doesn't follow the one
before drops the message.

A [[byte stream]], such as RTT, doesn't keep frame lengths. It uses [`ww_framer::Tx::write_full`], which never
splits a message: every message is `Full`, and the receiver cuts them out by length, wherever a read ends.

A UART loses bytes as well, so `ww_framer::uart` first makes
[checked packets](../transport/uart.md#packets-on-the-line) of its bytes. A frame goes into each, as over USB.

## Latency

The [[framer]] only fills [[frames|frame]]. The host's [[client]] and the device's [[server]] decide when a frame
goes out, by the same rules on both sides:

- **Default traffic** goes out when the frame is full or the accumulation window is over, whichever comes first. The
  device sets the window, 1 ms for full-speed USB with `UsbTimings::fs_higher_speed()`, and sends it to the host in
  link setup. [[Requests|request]] made close together therefore share a packet.
- **Never later than the window.** The host's timer is accurate to tens of microseconds, so a window of 1 ms costs at
  most 1 ms.
- **Urgent requests** go out at once, with what was already waiting. Every request has a priority from 0 to 7, 2 by
  default; 4 and up is urgent. The device sends its reply to an urgent request at once too.
- **The priority goes with each message** down to the [[medium]]. USB and UDP send in the order written. On CAN, the
  priority is part of each frame's identifier, so the most urgent frame on the bus goes first.

`.urgent()` or `.priority(Priority::HIGHEST)` on a call makes its request urgent, and `default_priority` in a
client's config does so for every request. A [[handler]] reads the priority as `cx.priority()`. Firmware sends what waits at
once with `server.sink().sink.flush()`.

The priority also orders what waits. The host sends its waiting requests by priority, and those of one priority in the
order they were made. A device serves requests in the order they arrive, unless its firmware gives the server a queue
with `with_waiting` ([What goes first](../transport/can.md#what-goes-first)). The [[hub]] doesn't order the requests of
different programs yet: SRV-45 hub-priority-queue in
[FEATURES.md](https://github.com/vhrdtech/wire_weaver/blob/master/FEATURES.md).

## Checksum and tail

A checksum and a tail can follow the payload of a `Full` or an `End` piece. `Start` and `Continue` carry neither:
the checksum covers the whole message, and the receiver checks it once the end arrived. It covers the
[[frame prefix]] and the piece's [[message head]] too, so a flipped bit in a length fails it. The checksum and the
tail each have a length set by their type, and both default to nothing (`NopChecksum`, `NopTail`).

A framing sets the length of the checksum apart for whole and for split messages. It follows from what the
[[medium]] checks itself:

| Medium | Checks itself | Checksum |
|---|---|---|
| USB | every packet, in order | none |
| CAN | every frame, but a frame can be lost | a small one on split messages |
| UDP | weakly, if at all | a CRC-32 on every message |
| UART | nothing | a CRC-32 on every packet, in `ww_framer::uart` below the framer |

A [[medium]] of your own sets them in its framer types. This example has a small checksum for CAN, and for a UART
without packets a CRC-32 and an end marker on every message:

```rust
--8<-- "examples/link_tour/src/lib.rs:framings"
```

`CrcChecksum<A, FULL>` takes the algorithm and, with `FULL`, checks whole messages too. The transcript below shows
three cases. A 20 byte message goes over 8 byte CAN [[frames|frame]], received whole and then with frame 2 lost. Then
a message goes over the UART framing, and a split message with its own CRC-8:

```text
--8<-- "docs/generated/link_tour/can_split.txt"
```

The `End` piece of frame 4 carries the CRC-16 after its two bytes. The UART message ends with its CRC-32 and the end
marker `7e`.

These CAN frames keep their heads in the data, so each takes one or two bytes of the 8. The CAN link,
`ww_link::CanFraming`, carries the head in the frame's identifier instead and gives all 8 bytes to the message.
[The framer on CAN](../nomicon/framer_can.md) shows its frames.

| Algorithm | Width | Also known as |
|---|---|---|
| `Crc8Smbus` | 1 byte | CRC-8, poly `0x07` |
| `Crc16Usb` | 2 bytes | CRC-16/USB |
| `Crc16IbmSdlc` | 2 bytes | CRC-16/X-25, used by HDLC and PPP |
| `Crc32IsoHdlc` | 4 bytes | CRC-32 of zlib and Ethernet |

These are tables of `ww_crc`. The rest of the framework uses them too, so a firmware links each table once.

The features of `ww_crc` choose the size. `table-256` takes 1 KiB for a CRC-32, and `table-slice16` takes 16 KiB and is fastest.
Without either, `ww_crc` computes bit by bit in the least flash. `ww_framer`'s `std` feature turns on `table-slice16` for hosts.

Another algorithm from the `crc` catalog is a few lines. It could as well come from a hardware CRC unit:

```rust
--8<-- "examples/link_tour/src/lib.rs:own_crc"
```

For a check that is not a CRC, the [[framer]]'s traits `Checksum` and `Tail` (`ww_framer::traits`) are small enough to implement
directly. A CRC-8 on split messages and an end marker after every message:

```rust
--8<-- "examples/link_tour/src/lib.rs:hand_rolled"
```

The `message` passed to `write` and `read` is always the whole message, also for an `End` piece, so the checksum
needn't be computed piece by piece. The `header` is the frame prefix followed by the piece's head.

## Frame prefix

A [[frame prefix]] is a byte or more at the start of every [[frame]], before the first [[message head]]. `SeqPrefix`
is one byte. It holds a frame counter modulo 16 and the session's epoch modulo 4. UDP uses it, since [[datagrams|datagram]] can be
lost, repeated and reordered.
`Tx` counts the frames and moves the epoch on with `new_session`.

Four datagrams of the example, the second lost on the way and the fourth received twice:

```text
--8<-- "docs/generated/link_tour/udp_prefix.txt"
```

Each datagram starts with its counter, `00` to `03`, and ends with the CRC-32 of its message.
[`ww_framer::FramedRx::stage`] says what it found in a `FrameReport`:

| Report | Meaning | The frame |
|---|---|---|
| `Synced` | The first frame: taken as the reference. | read |
| `InOrder` | The frame expected next. | read |
| `Gap { lost }` | Up to 7 frames missing before it. | read; a split message in progress is dropped |
| `NewEpoch` | The sender started a new session. | read; a split message in progress is dropped |
| `Duplicate` | Received before. | dropped |
| `Late` | Older than the one expected, not received before. | dropped |
| `StaleEpoch` | From the sender's previous session. | dropped |
| `Resynced` | 8 or more frames were lost: the counter starts anew. | dropped |
| `TooShort` | Shorter than the prefix. | dropped |

With a frame prefix, messages never come out twice or out of order, and a split message never mixes pieces of two sessions.
`prefix_stats` counts each case. Losing 8 or more frames in a row costs two frames more, which the receiver needs to
find its place again.

USB doesn't lose or reorder packets, but [`ww_link::UsbSeqFraming`] adds the same frame prefix to find a broken driver, as
[USB inside](usb_inside.md#a-frame-counter-for-diagnostics) explains.

## Several senders

On USB and UDP, a receiver hears one sender. On a bus such as CAN, several senders share the [[medium]], and their
[[frames|frame]] arrive interleaved. If one receive state took them all, a `Start` from a second sender would drop
the first sender's half-assembled message. A receiver of a bus therefore assembles each sender's messages apart.

The medium tells senders apart with a [[sender key]]: on CAN, the source id and priority class in the frame's id. Pass
it with each frame, through `stage_keyed(key, frame)` or `commit_staged_keyed(key, len)`, and `keyed_message()`
returns it with the message. `FramedRx<H, C, T, P, K, N>` takes the key type `K` and the number of assembly slots
`N`. Each slot holds one sender's split message and its own [frame prefix](#frame-prefix) state, so frame counters
are checked per sender.

`with_slots(buf, slot_len)` gives each slot `slot_len` bytes, the largest message a sender may send. The buffer holds
`N` slots plus one frame. `N` is a constant chosen with the firmware, usually the number of senders the device talks
to. With one slot, the default, `FramedRx` works as without a key and costs the same.

A frame from a sender without a slot takes the least recently heard slot that holds no partial message. When every
slot holds one, it depends on the frame prefix:

- Without a prefix, as on CAN, the frame passes the slots. The framer reads its whole messages in place, and the
  partial messages stay. Only a `Start` takes the least recently heard slot.
- With a prefix, the frame takes the least recently heard slot, because the sender's frame counter needs one.

The framer drops the partial message of a slot taken from another sender and counts it in `slot_stats().evicted`.
Whole messages never wait in a slot, so an eviction never loses one.

A medium adapter that sees a sender's partial message broken, for example by a gap in a counter of its own or a
second `Start`, calls `abort(key)`. That drops this sender's partial message only, counted in `slot_stats().aborted`.

On the device, a packet source names the sender of each packet through `PacketSource::Key`, and
`ww_device::FramedRx::with_slots` gives each sender a slot. USB and UDP sources have one sender: their key is `()`.

## API summary

`Tx<H, C, T, P>` and `FramedRx<H, C, T, P>` take the [[message head]], the checksum, the tail and the
[[frame prefix]] as type parameters. The frame prefix defaults to none. The [[framer]] as USB uses it, which [The framer on the wire](../nomicon/framer_head.md)
calls `LinkTx` and `LinkRx`:

```rust
--8<-- "examples/link_tour/src/lib.rs:plain"
```

| `Tx` | Does |
|---|---|
| `new(buf)` | Wraps a buffer; its length is the largest frame. |
| `write(user_kind, msg)` | Appends a message, see [Writing and reading](#writing-and-reading). |
| `write_full(user_kind, msg)` | The same, but never splits: `false` when the message doesn't fit what is left. |
| `flush()` | The length of the frame, 0 when empty; starts the next frame. |
| `buf()` | The buffer: the frame is `&buf()[..len]` right after `flush`. |
| `new_session()` | Drops a half-written message; the epoch goes up, frames count from 0. |
| `reset()` | Drops a half-written message. |

| `FramedRx` | Does |
|---|---|
| `new(buf)` | Wraps a buffer: it must hold the largest message plus one frame. |
| `stage(frame)` | Copies a frame in and checks its prefix; a dropped frame is not staged. |
| `staging_buf()`, `commit_staged(len)` | Receives a frame straight into the buffer, then stages it. |
| `reassemble()`, `message()` | Takes the next message out; it stays valid until the next `reassemble`. |
| `resync()`, `prefix_stats()` | Takes the next prefix as it is; counts what the prefixes showed. |
| `reset()` | Drops a half-assembled message, on a reconnect for example. |
| `with_slots(buf, slot_len)` | Wraps a buffer with `N` slots of `slot_len` bytes for keyed senders, see [Several senders](#several-senders). |
| `stage_keyed(key, frame)`, `commit_staged_keyed(key, len)` | Stages a frame from the sender `key`. |
| `keyed_message()` | The next message with the key of its sender. |
| `abort(key)`, `slot_stats()` | Drops one sender's partial message; counts the dropped partial messages. |

With the `std` feature, `TxOwned` and `FramedRxOwned` own a `Vec` and have the same methods; the host's
[[transports|transport]] use them. The `Vec` starts small, grows with the bytes the framer takes, up to the size given
to `new`, and shrinks after a run of small messages. The `defmt` feature formats the frame prefix types for firmware logs.

## Testing

Unit tests cover the head forms, splitting, the [[frame prefix]] cases, keyed slots and the receiver's failure modes.

Four fuzz targets run in `fuzz/`. `just fuzz-framer` sends random messages over random [[frame]] sizes and back. `just
fuzz-framer-lossy` runs the UDP framing over a channel that loses, repeats, delays and corrupts frames. The receiver must deliver only messages
that were sent, in order unless a frame was corrupted.

`just fuzz-framer-keyed` interleaves up to five senders on three slots, with lost and corrupted frames and aborted
messages. `just fuzz-uart-line` damages the bytes of a serial line. `just test` replays the seeds of both.

## Where to go next

- [The framer on the wire](../nomicon/framer_head.md) has the bytes of every [[message head]] form and of the
  [[frame prefix]].
- [Following a reboot](follow_reboot.md) keeps a host connected while the device starts again.
- [Packing messages into packets](../compare/framing.md) compares the framer with how other frameworks pack, split
  and prioritize messages.
