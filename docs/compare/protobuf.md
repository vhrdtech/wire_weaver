---
level: basic
---

# WireWeaver and Protocol Buffers

Protocol Buffers, or protobuf, is Google's format for structured data. You describe messages in a `.proto` file, and the
compiler `protoc` generates code to encode and decode them in many languages. It is the most widely used schema-based
format, and gRPC carries it by default. This page compares protobuf with [[ShrinkWrap]], WireWeaver's [[wire format]].
[WireWeaver and gRPC](grpc.md) compares the RPC side.

## What each one is

A protobuf message is a list of records. Each record starts with a tag that holds the field's number and its wire type.
The value follows: a variable-length integer, a fixed 4 or 8 bytes, or a length and that many bytes. A reader skips any
record whose field number it does not know. That makes adding fields safe, as long as a field number is never used
twice.

[[ShrinkWrap]] encodes Rust types derived with `#[derive_shrink_wrap]`. It stores no field numbers: fields follow each
other in order, with bits packed and numbers at their declared width. A struct that can grow stores its size, so a
reader skips the fields it does not know at the end.

## Side by side

| | Protocol Buffers | ShrinkWrap |
|---|---|---|
| Definition | A `.proto` file | Rust types with `#[derive_shrink_wrap]` |
| Field identity on the wire | A tag per field: field number and wire type | Position in the struct |
| Integers | Variable-length by default, or fixed 4 and 8 bytes | Declared width by default, any bit width or variable-length by directive |
| `bool` | One byte plus its tag | One bit |
| Fields at their default | Not written, for fields without presence | Written; `Option<T>` costs one bit when absent |
| Adding fields | Anywhere, with a new number | At the end of a struct, with a default |
| Removing fields | Reserve the number | Not done; the [[evolution checker]] reports a removal as a break |
| Unknown fields | Kept and written back by most implementations | Skipped |
| Enums | Open in proto3: an unknown value is kept as a number | An unknown variant reads as the enum's catch-all variant |
| Reading in Rust | prost allocates `String` and `Vec` | In place, without an allocator |
| On a microcontroller in C | nanopb, with static sizes declared per field | The C runtime `shrink_wrap_c` |
| Units | Duration and Timestamp only | Unit types such as `Fixed<Volt, Milli, i16>` |
| Breaking changes checked by | `buf breaking` | `ww api check` |
| Languages | C++, Java, Python, Go, C#, Rust and many more | Rust and C; Python through the dynamic client |

## Field numbers and positions

Protobuf pays for its flexibility with a tag in front of every field. The tag of a field numbered 1 to 15 takes one
byte, and the tag of a larger number takes two or more. In exchange, fields can arrive in any order, and a new field can
go anywhere in the definition. An old field can be dropped by reserving its number.

[[ShrinkWrap]] stores no tags. A field's position is its identity, so new fields go at the end and old ones stay in
place. Small values pack into the same byte. Four flags and a 4-bit enum fit into one byte, where protobuf needs two
bytes for each one that is set.

On the eight messages that `examples/compare_wire_formats` encodes, protobuf is on average 1.43 times the size of the
smallest encoding. Plain ShrinkWrap is 1.29 times, and ShrinkWrap with layout directives is the smallest or tied for the
smallest on every message. [Why a wire format of its own](../intro/wire_format.md) has the chart.

## Protobuf without an allocator

prost, the most used Rust implementation, decodes a `string` into a `String` and a `repeated` field into a `Vec`, so it
needs an allocator. nanopb, a C implementation for microcontrollers, needs none. Each string and list gets a maximum
size in an options file, and nanopb generates C structs with fixed arrays. Newer Rust crates, such as femtopb, borrow
strings and bytes from the buffer without an allocator.

[[ShrinkWrap]] reads strings and lists where they lie in the received buffer and writes into a buffer the caller gives
it. The size limits that nanopb keeps in its options file are part of the Rust types. A `MaxLen<String, 64>`, for
example, holds a string of at most 64 bytes.

## Types and the shape of an API

| | Protocol Buffers | ShrinkWrap |
|---|---|---|
| Types | 32- and 64-bit integers in several encodings, `float`, `double`, `bool`, `string`, `bytes`, lists, maps, `oneof`, nested and recursive messages; no 8- or 16-bit integers, fixed arrays, generics, bounds or units | Integers of any width up to 64 bits and 128-bit ones, `f32`, `f64`, strings, lists, fixed arrays, `Option`, `Result`, tuples, structs, enums with data, generics and recursive types; [[bounds]] and units in the type; no map type |
| Maps | `map<K, V>` with integer or string keys | None: a list of pairs; in an API, a [[keyed array]] |
| Identity of an API | Field numbers only; `Any` names a type with a URL | Nothing in a value's bytes; the [[API hash]] names an API's revision |
| Shared interfaces | Well-known types such as `Timestamp`, `Duration` and `Any`; Google's common protos | Types of any crate, such as `ww_si`'s units and `ww_version`'s versions |

Protobuf's integers start at 32 bits, and a value's range or unit lives in a comment, as in `google.type.LatLng`.
[[ShrinkWrap]] has integers of every width, and a `Fixed` carries its unit and its bounds in the type.

Protobuf has a map type and ShrinkWrap does not: a list of pairs takes its place. In an API, a [[keyed array]] gives
items that a host finds by a key.

## Metadata, languages and tools

| | Protocol Buffers | ShrinkWrap |
|---|---|---|
| Metadata of an item | Custom options on any element, kept or stripped at build time; `deprecated`; no units or bounds; doc comments reach generated Java, Kotlin and C#, not C++ or Python | Units and [[bounds]] in the type; doc comments reach rustdoc and the API's description |
| Languages | Eight languages built into `protoc` and Go and Dart as plugins; many more from others, such as nanopb in C and prost in Rust | Rust; C99 for reading and writing; Python and other dynamic readers from the type's description |
| Tools | `protoc --decode` and `--decode_raw`; a Wireshark dissector that reads `.proto` files | `ww api check` and `diff` for type changes; a conformance corpus shared by the Rust, C and Python readers |
| Maturity | Open-sourced by Google in 2008, release 36 in 2026; the most used data format at Google | Started with WireWeaver in 2020; pre-1.0, 0.1 on crates.io; golden bytes in a conformance corpus guard the format |

A protobuf custom option can carry a unit or a range, but nothing checks it unless a tool is written for it.
ShrinkWrap puts both in the type, so the decoder checks the range and every tool shows the unit. Protobuf runs in
far more languages, and `--decode_raw` reads a message without its schema.

## Which one fits

Protobuf fits data that many languages and teams share, where its generators, its tools and its JSON mapping matter. Its
field numbers also fit schemas whose fields come and go often.

[[ShrinkWrap]] fits small messages on slow links and microcontrollers without an allocator. It also fits APIs that use
WireWeaver's units and bounds, which protobuf has no way to state.

## Sources

- Encoding: <https://protobuf.dev/programming-guides/encoding/>
- proto3 language guide, including updating messages and unknown fields: <https://protobuf.dev/programming-guides/proto3/>
- Field presence: <https://protobuf.dev/programming-guides/field_presence/>
- Enum behaviour: <https://protobuf.dev/programming-guides/enum/>
- Well-known types: <https://protobuf.dev/reference/protobuf/google.protobuf/>
- prost: <https://github.com/tokio-rs/prost>
- nanopb: <https://jpa.kapsi.fi/nanopb/docs/>
- femtopb: <https://docs.rs/femtopb/latest/femtopb/>
- buf breaking: <https://buf.build/docs/breaking/>
- Descriptors, options and `idempotency_level`: <https://github.com/protocolbuffers/protobuf/blob/main/src/google/protobuf/descriptor.proto>
- Languages and history: <https://protobuf.dev/overview/>
- Third-party implementations: <https://github.com/protocolbuffers/protobuf/blob/main/docs/third_party.md>
- Releases and editions: <https://protobuf.dev/support/version-support/>
