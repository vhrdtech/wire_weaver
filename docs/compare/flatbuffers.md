---
level: basic
---

# WireWeaver and FlatBuffers

FlatBuffers is a serialization library from Google built for reading data without parsing it. A program can read any
field of a buffer directly, without decoding the rest and without allocating. It is a data format, not a framework for
device APIs, so this page compares it with [[ShrinkWrap]], WireWeaver's [[wire format]]. Both read data in place and let
schemas grow, and they trade size against random access in opposite directions.

## What each one is

A FlatBuffers schema declares tables, structs, enums and unions. A table stores an offset to a vtable, a small array of
16-bit offsets with one entry per field. A field equal to its default is not written at all, and a reader finds any
field in two steps. Structs are fixed blocks of scalars stored inline, and they can never change. The builder writes
from the end of the buffer towards its start, children before their parents.

[[ShrinkWrap]] encodes Rust types derived with `#[derive_shrink_wrap]`. It packs bits and writes each number at its
declared width. The lengths of strings, lists and nested structs go as 4-bit nibbles to the back of the buffer. A reader
walks the message from the front.

## Side by side

| | FlatBuffers | ShrinkWrap |
|---|---|---|
| Definition | A `.fbs` schema | Rust types with `#[derive_shrink_wrap]` |
| Reading | Any field directly, through a vtable | In order, walking from the front |
| Alignment | Every scalar aligned to its size | Bits packed; byte-sized values on a byte boundary |
| Integers | Fixed width | Fixed width by default; any width or variable-length by directive |
| Offsets and lengths | 32-bit offsets, 16-bit vtable entries, 32-bit lengths | Lengths as nibbles: one nibble for up to 7 bytes |
| Adding fields | At the end of a table, or anywhere with explicit `id`s | At the end of a struct, with a default |
| Types that never change | Structs | Types marked `final_structure` |
| Writing | Back to front, children first | One pass: values from the front, lengths from the back |
| Rust without an allocator | The builder and the verifier need `alloc` | Reading and writing need no allocator |
| Checking a buffer | A verifier, run before safe access | Bounds checked as the reader walks |
| Schema changes checked by | `flatc --conform` | `ww api check`, the [[evolution checker]] |
| RPC | `rpc_service` in the schema, generated for gRPC in some languages | Part of WireWeaver: methods, properties and streams |

## Size and random access

The offsets that give FlatBuffers its direct access travel with the data. Each table carries a vtable, each nested table
and string an offset, and each scalar its alignment padding. Integers have no variable-length form.

On the eight messages that `examples/compare_wire_formats` encodes, FlatBuffers is on average 3.7 times the size of the
smallest encoding. [[ShrinkWrap]] without layout directives is 1.3 times, and 1.0 with them.
[Why a wire format of its own](../intro/wire_format.md) has the chart.

Direct access pays off when a reader needs a few fields of a large buffer. A game's level file and a memory-mapped data
set are examples. A device API rarely reads that way. A [[request]], a reply or a [[stream]] item is small, and the
receiver uses all of it. Each byte, on the other hand, costs time on a slow link and room in a USB packet or a CAN
[[frame]].

## Rust without an allocator

The Rust `flatbuffers` crate builds without `std`, but its builder and its verifier keep `Vec`s, so it needs an
allocator. Reading a buffer that has passed the verifier needs none. [[ShrinkWrap]] reads and writes without an
allocator. A writer fills a buffer the caller gives it, and a reader borrows strings and lists from the received buffer.

## Types and the shape of an API

| | FlatBuffers | ShrinkWrap |
|---|---|---|
| Types | 8- to 64-bit integers, floats, an 8-bit `bool`, strings, vectors, fixed arrays inside structs, enums and unions of tables; no maps, generics, bounds or units | Integers of any width up to 64 bits and 128-bit ones, `f32`, `f64`, strings, lists, fixed arrays, `Option`, `Result`, tuples, structs, enums with data, generics and recursive types; [[bounds]] and units in the type; no map type |
| Maps | A vector sorted by a `key` field, searched with a binary search | None: a list of pairs; in an API, a [[keyed array]] |
| Identity of an API | An optional 4-byte file identifier, checked by the verifier; `flatc --conform` checks a schema change at build time | Nothing in a value's bytes; the [[evolution checker]] checks a change at build time |
| Shared interfaces | `include` and namespaces; no inheritance | Types of any crate, such as `ww_si`'s units and `ww_version`'s versions |

A FlatBuffers vector sorted by its `key` field is searched in place, without decoding it. [[ShrinkWrap]] has no map
type, and a reader walks a list of pairs one by one.

A `bool` takes a byte in FlatBuffers and a bit in ShrinkWrap. FlatBuffers has no integers between its fixed sizes, while
ShrinkWrap writes a `U12` in exactly 12 bits.

## Metadata, languages and tools

| | FlatBuffers | ShrinkWrap |
|---|---|---|
| Metadata of an item | Attributes such as `deprecated`, `required` and `key`, and declared attributes of one's own, readable through reflection; doc comments reach C++ and reflection; no units or bounds | Units and [[bounds]] in the type; doc comments reach rustdoc and the API's description |
| Languages | 14 languages, among them C++, C#, Go, Java, Python, Rust and Swift; reflection is complete only in C++ | Rust; C99 for reading and writing; Python and other dynamic readers from the type's description |
| Tools | `flatc` compiles schemas and turns a buffer into JSON | `ww api check` and `diff` for type changes; a conformance corpus shared by the Rust, C and Python readers |
| Maturity | Released by Google in 2014; used by LiteRT, formerly TensorFlow Lite, for its model files | Started with WireWeaver in 2020; pre-1.0, 0.1 on crates.io; golden bytes in a conformance corpus guard the format |

FlatBuffers keeps doc comments and attributes in its binary schemas, so a program can read them at run time.
ShrinkWrap keeps them in the type's description, which a WireWeaver device sends as its [[introspection]] data.
FlatBuffers' languages differ in features, and its verifier exists only in C++, C and Swift.

## Which one fits

FlatBuffers fits large data that is read in parts, such as files, caches and shared memory. It also fits messages
between programs on computers, where size matters less than read speed.

[[ShrinkWrap]] fits small messages on slow links and in small memories, and data that a microcontroller writes and reads
without an allocator. In WireWeaver it carries every call, reply and [[stream]] item.

## Sources

- FlatBuffers internals, the binary layout: <https://flatbuffers.dev/internals/>
- Schema evolution: <https://flatbuffers.dev/evolution/>
- Schema language, structs and `rpc_service`: <https://flatbuffers.dev/schema/>
- Rust: <https://flatbuffers.dev/languages/rust/>
- White paper: <https://flatbuffers.dev/white_paper/>
- The reflection schema: <https://github.com/google/flatbuffers/blob/master/reflection/reflection.fbs>
- Languages and their features: <https://flatbuffers.dev/support/>
- `flatc`: <https://flatbuffers.dev/flatc/>
- The announcement, 2014: <https://opensource.googleblog.com/2014/06/flatbuffers-memory-efficient.html>
