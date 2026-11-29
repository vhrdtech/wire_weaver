---
level: nomicon
---

# The frame prefix

A [[frame prefix]] is one byte or more at the start of every frame, before the first head. `SeqPrefix`, the prefix of
UDP, is one byte:

```bits
--8<-- "docs/generated/framer_wire/prefixed_small.txt"
```

- The two spare bits are sent as 0 and ignored when read.
- The epoch, 2 bits, goes up by one per session (`Tx::new_session`, called on link setup).
- The frame counter, 4 bits, starts at 0 and goes up by one per frame sent. It starts at 0 again with each epoch.

The first frame of a session therefore starts with `00`, and the head of the first message follows right after it.

## A split message with a prefix

The prefix takes a byte of every frame, so each piece of the 20 byte message carries one byte less than
[without it](framer_split.md), and the message still takes four frames. The second frame:

```bits
--8<-- "docs/generated/framer_wire/prefixed_split_1.txt"
```

Its remaining length is 15, not 14: the first frame carried 5 bytes of payload, not 6. Losing this frame is seen in
the third, from the counter, as `Gap { lost: 1 }`, before any head is read.

## A CRC-32 on every message

`ww_link` uses the prefix with a CRC-32 (CRC-32/ISO-HDLC) on every message for UDP: `SeqPrefix` and
`CrcChecksum<Crc32IsoHdlc, true>`. The example sends a 3 byte and a 12 byte message over 12 byte frames. The first
frame holds the whole small message and the start of the other:

```bits
--8<-- "docs/generated/framer_wire/udp_0.txt"
```

The checksum of a `Full` covers the frame's prefix `00`, its head `03` and its payload. It is written in little endian.
The second frame is a `Continue`:

```bits
--8<-- "docs/generated/framer_wire/udp_1.txt"
```

The third frame ends the message. Its checksum covers the prefix of its own frame, `02`, the `End` head `c2` and the
whole message of 12 bytes:

```bits
--8<-- "docs/generated/framer_wire/udp_2.txt"
```

A flipped bit in a prefix, a user kind or a length fails the checksum, as one in the payload does.
How a receiver reads the prefix of each frame is in [the framer chapter](../advanced/framer.md#frame-prefix).
