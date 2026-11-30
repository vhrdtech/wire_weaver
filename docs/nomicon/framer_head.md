---
level: nomicon
---

# The framer's head

Every message in a [[frame]] starts with a head of one to five bytes. This chapter shows the exact bytes the
[framer](../advanced/framer.md) puts into a frame. It covers the head, small messages sharing a frame and a split
message. It also covers what the receiver does when frames go missing, the checksum and tail, and the [[frame prefix]].

A real [`ww_framer::Tx`] wrote every layout below, and the test [`examples/link_tour/tests/it/framer_wire.rs`] reads
each one back field by field. The bytes therefore cannot drift from the code. Read it to debug bytes on
the wire, to write a [[framer]] in another language, or to change this one.

The examples use `U2Head`, the head shipped for framed media, with no checksum, tail or prefix unless a page says
otherwise.

## The common form: one byte

A head holds three fields: the kind of the piece, a user kind chosen by the layer above, and a length. The most common
head is one byte:

```bits
--8<-- "docs/generated/framer_wire/head_short.txt"
```

- The first two bits are the `MessageKind`: `00` Full, `01` Start, `10` Continue, `11` End.
- The next two bits are the user kind `0` to `2`, stored as it is. `11` means that an extended user kind follows.
- A `0` after them says that a short length follows.
- The last three bits are the length, `0` to `7`.

The payload comes right after the head, so this message takes five bytes: `04 01 02 03 04`.

## Longer lengths

A length that does not fit three bits uses the next form. Every form starts with a unary marker that tells the reader
how many length bits follow. It is `0` for 3 bits, `10` for 10 bits, `110` for 17 bits and `1110` for 24 bits. A length of 8
bytes takes the 10-bit form and a head of two bytes:

```bits
--8<-- "docs/generated/framer_wire/head_long.txt"
```

| Length | Length bits | Head size |
|---|---|---|
| 0 to 7 bytes | 3 | 1 byte |
| below 1 KiB | 10 | 2 bytes |
| below 128 KiB | 17 | 3 bytes, feature `large` |
| below 16 MiB | 24 | 4 bytes, feature `very_large` |

## An extended user kind

A user kind of 3 or more cannot be stored in two bits. The two bits are set to `11` and the full 8-bit user kind
follows, before the length. This is meant for rare messages such as link setup, where a byte more does not matter. A
`Full` message of user kind 7 and four bytes:

```bits
--8<-- "docs/generated/framer_wire/head_extended.txt"
```

The head is `30 74`: the user kind is split over the second nibble of the first byte and the first nibble of the
second. An extended user kind adds one byte to every length form of the table above.
