---
level: basic
---

# Why a wire format of its own

Every [[request]], reply and [[stream]] item in WireWeaver is encoded in [[ShrinkWrap]], a [[wire format]] written for it. This
chapter says what a device API needs from a wire format and how ShrinkWrap provides it. It then compares the sizes
of ShrinkWrap with eight other formats on the same messages.

## What a device API needs

A firmware on a small microcontroller reads and writes every message, often in a few kilobytes of RAM and without
an allocator. The link to the host is often slow or has small packets. A full-speed USB packet holds 64 bytes, and a
CAN [[frame]] holds 8 or 64 bytes. The firmware and the host are also updated at different times. Each side therefore
meets messages written by an older or a newer version of the other.

So the format must do four things at once:

- **Work without an allocator,** also for strings, lists and nested types, for both reading and writing.
- **Read in place.** A string or a list in a received message is used where it lies in the buffer, without a copy.
- **Be small,** because every byte costs time on the link and room in a packet.
- **Let types change.** A new field must not break a reader that doesn't know it, and an old message must still
  read in new code.

Each kind of existing format gives up one of the four:

| Kind of format | Examples | What it gives up |
|---|---|---|
| Field names in the data | JSON, CBOR, MessagePack with names | Size: every message carries its names. |
| Positional | postcard, wincode | Change: a new field breaks every old reader. |
| Schema with field numbers | protobuf | No allocator: its usual Rust implementations allocate when they read. |
| Built for random access | FlatBuffers | Size: offsets and field tables travel with the data. |

## How ShrinkWrap stays small

[[ShrinkWrap]] is small for three reasons:

- **Bits are packed.** A `bool` takes one bit, a 3-bit number three bits, and an enum with four variants can take
  two bits. Byte-sized values, such as a `u8`, an `f32` or a string, start on a fresh byte, and the unused bits before
  them stay zero. A later version of a type can put a new `bool` or an `Option` flag into those bits, and old data then
  reads as `false` or `None`.
- **Lengths go to the back.** A string, a list or a nested type needs its length stored somewhere. Most formats write
  it in front of the value, so the writer must know the size before it writes the value. ShrinkWrap writes the value
  first and keeps its length in a slot at the back of the buffer.

    When writing ends, the lengths follow the values as variable-length numbers made of 4-bit nibbles. Each nibble
    holds three bits of the length and one bit that says whether another nibble follows. Writing stays a single pass
    without copying. The reader takes the lengths from the end while it walks the data from the front.

- **Nothing extra by default, less if you ask.** No field names and no type tags are stored: the reader knows the
  type. A struct is [[evolvable]] by default, so a nested struct stores its size in bytes as one such length. A
  struct of up to 7 bytes costs one nibble, and one of up to 63 bytes costs two. Each further nibble covers eight
  times as much.

    A struct at the top of a message costs nothing, because the end of the buffer marks its end. A type that will
    never change can say so, and then it costs exactly its fields. Layout directives go further, field by field. They
    can write a number in 12 bits, write a variable-length integer, or store only the fields of a struct that are set.

The figure shows the second reason. Values grow from the front of the buffer and lengths from its back, so
neither waits for the other:

<figure class="vz-figure" markdown="0">
--8<-- "docs/figures/lengths_at_back.svg"
<figcaption>Values grow from the front and lengths from the back, so the writer never waits for a length. At the end the
lengths follow the values as nibbles, and the free space between them is not sent.</figcaption>
</figure>

## Sizes compared

The `compare_wire_formats` example encodes eight messages in [[ShrinkWrap]] and in eight other pure-Rust formats:

- postcard and wincode, positional formats;
- MessagePack, JSON and CBOR, which can carry field names;
- protobuf and FlatBuffers, which have schemas;
- ASN.1 UPER, which packs bits as ShrinkWrap does.

The messages range from a call header made of small enums and flags to a firmware [[chunk|image chunk]] that is mostly a 256-byte
blob. Each format uses the settings that a project which cares about size would pick.

The chart sums each format up in one number: its size divided by the smallest encoding of the same message,
averaged over the eight messages. A format that is always the smallest scores 1.00. The colour says how the format
lets a later revision add a field, because a format that gives that up is not smaller for free.

<figure class="vz-figure" markdown="0">
--8<-- "docs/generated/compare_wire_formats/wire_sizes.svg"
<figcaption>Each format's size over the smallest encoding of the same message, averaged over eight messages and grouped
by how the format adds a field later.</figcaption>
</figure>

ShrinkWrap (tuned) is ShrinkWrap with layout directives, and it is the smallest or tied for the smallest on every
message. ShrinkWrap (plain) is the same types without directives. It is close to postcard, while it keeps the
ability to add fields that postcard lacks. The formats with field names are four to seven times larger. FlatBuffers
is built for access to any field without decoding the rest, and its offsets and field tables cost size.

The chart comes from the example's output and is checked against it, so it can't drift from the code. Sizes depend
on the messages and their values, so measure your own: the messages are plain Rust types in
`examples/compare_wire_formats/src/msgs/`.

## ShrinkWrap and ASN.1 UPER

ASN.1 UPER (extensible) scores 1.09, [[ShrinkWrap]] (plain) 1.29, and both let a later revision add fields. That
comparison is not like with like. The ASN.1 types declare each number's value range and each list's size, as the
tuned ShrinkWrap types do with layout directives. ShrinkWrap (tuned) scores 1.00, and it
is smaller than or as small as ASN.1 UPER on every message. The plain types declare no ranges at all.

An extension marker, `...` in an ASN.1 type, reserves room for fields that a later revision appends. An old decoder
skips the added fields, and a new decoder reads old data with the added fields absent. An [[evolvable]] ShrinkWrap
struct gives the same two guarantees. An old reader skips appended fields, and a new reader takes their default
values from old data.

The two formats differ in which types can grow, when the cost is paid and how the data is
read:

| | ASN.1 UPER | ShrinkWrap |
|---|---|---|
| Which types can grow | Only those marked `...` from their first version. Each enumeration, choice and nested type needs a marker of its own. | Every struct and enum, unless it is marked as one that never changes. |
| Cost before anything is added | One bit per marker. | One length per nested struct or enum, a nibble for up to 7 bytes. Nothing for the top-level struct. |
| Cost of an added field | The field, wrapped with a length of its own, and a bitmap of the added fields. One added `bool` grows a 2-byte message to 5 bytes, one added `u16` to 7 bytes. | The field alone. One added `bool` fits into spare bits and leaves the same 2-byte message at 2 bytes, one added `u16` makes it 4 bytes. |
| New enum variants | In an enumeration or choice with a marker. | In every evolvable enum. An old reader takes a new variant as the enum's catch-all variant. |
| Reading in place | Not possible: a value can start at any bit, so the `rasn` decoder copies every value into an owned one. | Byte-sized values start on a byte, so strings and lists are read where they lie, without an allocator. |

So ASN.1 UPER pays for evolution later and ShrinkWrap pays up front. A UPER message is cheapest while its type has
never changed, and it grows by more than its new fields once they appear. A ShrinkWrap message pays a nibble per
nested type from the start, and added fields cost only their own bits.

The benchmark flatters ASN.1 UPER a little. Its extensible row puts the marker on the message only, so the
enumerations, choices and nested types inside it can never grow. ShrinkWrap (plain) lets every nested type and enum
grow. A marker on each of those types would add a bit each to the ASN.1 sizes.

## Where to go next

- [How to read this book](reading.md), the next chapter, explains the parts and [[reading levels]] of the book.
- [Your types on the wire](../basic/types_on_the_wire.md) starts the Basic part: it puts your first struct into
  [[ShrinkWrap]] bytes and reads them bit by bit.
- [Wire sizes compared](../examples/wire_sizes.md) in the Reference lists every message, every format's setting and
  the bytes of each encoding.
- [Comparisons](../compare/index.md) sets WireWeaver beside other formats and frameworks one at a time, such as
  protobuf, gRPC, postcard-rpc and Bluetooth GATT.
