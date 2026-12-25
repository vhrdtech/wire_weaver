---
level: nomicon
---

# The framer on CAN

A classic CAN frame carries at most 8 bytes of data. A one-byte head, as on the other [framed media](framer_head.md),
would take an eighth of every frame. On CAN the head therefore travels in the frame's 29-bit identifier instead, and
the frame's length is its DLC. This page shows the identifier and the bytes of the four kinds of
piece on an 8-byte frame, then the packed frames of [CAN FD](#can-fd).

The framing is `ww_link::CanFraming`, whose head is `ww_framer::can::CanHead`. A real `FramingTx` wrote every frame
below, and the test `examples/link_tour/tests/it/framer_wire.rs` reads each one back. The receiver reassembles both
messages from the frames and their identifiers.

## One piece per frame

The framer writes the head's kind bits beside the frame instead of into it. They come back from `flush_frame` with
the frame's length, and the CAN driver puts them in the identifier. The receiver hands them to `stage_with` with the
frame. Without a length in the frame, a reader cannot tell where one piece ends and the next begins, so each frame
holds a single piece.

A message of up to 8 bytes is one `Full` frame. A longer one is split into a `Start`, as many `Continue` frames as it
needs, and an `End`.

This example sends a message of 8 bytes and then one of 20 bytes, both of user kind 0:

```rust
--8<-- "examples/link_tour/src/can_wire.rs:can_send"
```

The four frames, with their identifiers:

```text
--8<-- "docs/generated/framer_wire/can_frames.txt"
```

## The identifier

The identifier of the `Start` frame, shown as a 32-bit number:

```bits
--8<-- "docs/generated/framer_wire/can_identifier.txt"
```

- The priority comes first, so that the most urgent frame wins the [[arbitration]]. A lower identifier wins on CAN,
  so a message of priority level `l` (`wire_weaver::Priority`, 0 the lowest) gets `7 - l`.
- The channel is the user kind 0, 1 or 2. Channel 3 means that the user kind is the first byte of the data.
- Bit 23 is always 1. Cyphal, another protocol on CAN, keeps this bit at 0, so a Cyphal node on the same bus
  discards the frame.
- The kind is the piece's `MessageKind`: `00` Full, `01` Start, `10` Continue, `11` End.
- The packed bit is 0 on classic CAN. It is set on a CAN FD frame that keeps its heads in the data, so that it can
  hold several messages ([CAN FD](#can-fd)).
- The destination is a node (0x01 to 0x3F), a group (0x60 to 0x7D), the node id allocator (0x7E), or every node
  (0x7F). The source is the sending node.
- The count goes up by one with each frame of a source and priority, and wraps at 64. A receiver uses it to find a
  lost or repeated frame.

`ww_link::CanId` writes and reads these fields.

## A Full frame

A `Full` frame is the whole message and nothing else: 8 bytes of data in an 8-byte frame.

```bits
--8<-- "docs/generated/framer_wire/can_full.txt"
```

## A Start frame

A `Start` keeps the total length of the message in its first two bytes, big-endian, so that a receiver knows how much
room the message needs. A message on CAN is therefore at most 65,535 bytes long. The other six bytes are the start of
the message.

```bits
--8<-- "docs/generated/framer_wire/can_start.txt"
```

## A Continue frame

A `Continue` frame is 8 bytes of the message.

```bits
--8<-- "docs/generated/framer_wire/can_continue.txt"
```

## An End frame

An `End` frame holds the rest of the message and the CRC-16 of the whole message, little-endian. CAN checks each frame
by itself, so a `Full` frame carries no checksum. The CRC of a split message finds a frame that was lost or repeated
inside it. Here the receiver has 14 bytes from the `Start` and the `Continue`, and the `End` brings the last 6.

```bits
--8<-- "docs/generated/framer_wire/can_end.txt"
```

An `End` holds at least one byte of the message. When the rest of the message and the CRC do not fit in one frame,
the `Continue` before the `End` leaves the last byte to it. That `Continue` can then be shorter than 8 bytes. A message
of 21 bytes is a `Start` of 6, a `Continue` of 8, a `Continue` of 6, and an `End` of 1 byte with its CRC.

## CAN FD

A CAN FD frame holds 0 to 8, 12, 16, 20, 24, 32, 48 or 64 bytes, the lengths its DLC can give. The length of the
data therefore no longer tells where a piece ends. On CAN FD the heads go back into the data, as on the other
framed media, and a frame holds as many pieces as fit. The framing is `ww_link::CanFdFraming`, whose head is
`ww_framer::can::CanFdHead`, and its identifier has the packed bit set. A receiver of one form drops the frames of
the other one: a bus carries classic frames of the link or packed ones, not both.

This example sends messages of 3 and 4 bytes, of user kinds 0 and 1, then one of 80 bytes and user kind 2:

```rust
--8<-- "examples/link_tour/src/can_wire.rs:can_fd_send"
```

The two frames:

```text
--8<-- "docs/generated/framer_wire/can_fd_frames.txt"
```

The first frame holds both short messages and the `Start` of the long one, which fills it to 64 bytes:

```text
--8<-- "docs/generated/framer_wire/can_fd_0.txt"
```

The second frame holds the `End`, 27 bytes and the CRC-16, 31 bytes in all. 31 is not a DLC length, so the framer adds
a zero byte to reach 32. A zero byte where a head would start is padding, and the receiver skips the rest of the
frame. A head of 0x00 would otherwise be a `Full` of user kind 0 and length 0. So `CanFdHead` writes such an empty
message with a two-byte length instead, `0x08 0x00`.

```text
--8<-- "docs/generated/framer_wire/can_fd_1.txt"
```

Padding can also follow a `Start` or a `Continue`. Such a piece leaves at least one byte of its message for the `End`.
When the rest of a message fits the frame and only the CRC-16 behind it doesn't, the piece ends one or two bytes before
the frame, and zero bytes fill it. The head has the number of message bytes that remain. If the frame has room for
all of them, the piece carries all but the last one, and what follows is padding.

The identifier's head bits repeat those of the frame's first piece: `Full` of channel 0 for the first frame, `End`
of channel 2 for the second. As on classic CAN, the receiver uses them to tell a message's
first frame from one that continues it after a change of priority.

## Sending in order

The frames of a split message must reach the bus in the order they were written. A bxCAN controller in its priority
mode (TXFP = 0) sends its three mailboxes lowest identifier first. Where the count wraps from 63 to 0, a later frame
of the same message has the lower identifier and overtakes the frames before it. A driver for such a controller
therefore sends in request order (TXFP = 1). The `ww_can_sim` test
`priority_order_breaks_a_message_where_the_count_wraps` shows the reordering.
