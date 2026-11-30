---
level: nomicon
---

# Checksum and tail

After the payload of a `Full` or an `End` piece come the checksum, then the tail. A `Start` or `Continue` carries
neither. The checksum covers the [[frame prefix]], the head of its `Full` or `End` piece and the whole message, so a
flipped bit in a length fails it.

The examples use the hand-rolled framing of the [[framer]] chapter, [`examples/link_tour/src/lib.rs:hand_rolled`]. It
puts a CRC-8 (CRC-8/SMBUS) on split messages only, and the end marker `7e` as the tail after every message.

## Small messages

Whole messages have no checksum here (`LEN_BYTES_FULL = 0`), only the tail. Two `Full` messages in one frame:

```bits
--8<-- "docs/generated/framer_wire/marked_small.txt"
```

The frame is `04 01 02 03 04 7e 12 11 12 7e`: head, payload and tail, twice.

## A split message

The 20 byte message over 8 byte frames. The first three frames are the same as without a checksum, because a `Start`
and a `Continue` carry no trailer. Only the `End` frame grows, by the checksum and the tail:

```bits
--8<-- "docs/generated/framer_wire/marked_split_3.txt"
```

The CRC-8 `a8` covers the `End` head `c2` and all 20 bytes of the message, not only the bytes in this frame.

## An `End` that doesn't fit stays a `Continue`

A 12 byte message over 8 byte frames. After the first frame, 6 bytes are left. They would fit a frame with a 1-byte
head alone. With the checksum and the tail, they need 1 + 6 + 1 + 1 = 9 bytes, more than 8. The second frame is therefore a
`Continue` with 5 bytes, short of the frame's size, which leaves room for the `End`:

```bits
--8<-- "docs/generated/framer_wire/marked_twelve_1.txt"
```

The `End` carries the last byte of the message, the checksum and the tail:

```bits
--8<-- "docs/generated/framer_wire/marked_twelve_2.txt"
```

The second frame is sent short instead of being filled with a byte that would force the `End` to span two frames.
