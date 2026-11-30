---
level: nomicon
---

# A split message

A message that does not fit what is left of the frame is split. The [[framer]] writes as much as fits, turns the head from
`Full` into `Start` and returns `false` from `write`. The caller sends the frame and calls `write` again with the same
message. The next frames carry a `Continue` head, and the last one an `End` head.

This chapter splits a 20 byte message over 8 byte frames. The loop is the one from
[writing and reading](../advanced/framer.md#writing-and-reading):

```rust
--8<-- "examples/link_tour/src/wire.rs:split_loop"
```

It makes four frames, and `write` returns `false` three times and then `true`:

```text
--8<-- "docs/generated/framer_wire/split_timeline.txt"
```

## The lengths in the heads

The `Start` head carries the total length, 20. The `Continue` and `End` heads carry the remaining length: how many
bytes of the message are still to come, counting from this head. A `Start` or `Continue` payload extends to the end
of its frame, so the receiver needs no length for it. The remaining length exists to detect lost frames and to skip an
`End` whose `Start` never arrived, as [the next page](framer_lost.md) shows.

The first frame is a `Start` with a 2-byte head, since 20 does not fit three bits:

```bits
--8<-- "docs/generated/framer_wire/split_0.txt"
```

The second frame is a `Continue`. Its remaining length is 14, and 14 does not fit three bits either, so its head is
two bytes and its payload six:

```bits
--8<-- "docs/generated/framer_wire/split_1.txt"
```

The third frame is the same with a remaining length of 8. The last frame is an `End` with a remaining length of 2:
that fits three bits, so its head is one byte:

```bits
--8<-- "docs/generated/framer_wire/split_3.txt"
```

!!! note "An `End` always fits in one frame"

    `Start` and `Continue` extend to the end of their frame. The [[framer]] writes an `End`, with its checksum and
    tail, only when it fits completely into the current frame. Otherwise the framer writes a `Continue` and the rest
    goes into the next frame. A `Start` or `Continue` therefore always leaves at least one byte for the `End`, and
    the receiver never has to hold half an `End` across frames. [Checksum and tail](framer_checksum.md) shows a case.

With 64 byte frames the extra head bytes are negligible.

## Receiving

The receiver calls `stage` and `reassemble` for each frame, because frame boundaries carry meaning: a `Start` or
`Continue` extends to the end of its frame.

```rust
--8<-- "examples/link_tour/src/wire.rs:split_stage"
```

The pieces are copied into the front of the receive buffer as they arrive, and the message is delivered when the
`End` is processed:

```text
--8<-- "docs/generated/framer_wire/split_receive.txt"
```

## A split message with small ones behind it

An `End` does not have to be alone in its frame. What is left after it is used for the next messages, as in
[small messages in one frame](framer_small.md). A 10 byte message over 8 byte frames, then a 1 byte message of user
kind 1. The first frame is a `Start`, the second an `End` with a `Full` behind it:

```bits
--8<-- "docs/generated/framer_wire/split_small_1.txt"
```

The second frame is 7 bytes, shorter than the largest. The [[framer]] sends a partial frame as soon as the caller flushes
it, see [writing and reading](../advanced/framer.md#writing-and-reading).
