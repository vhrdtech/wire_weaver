---
level: advanced
---

# Introspection data

A device built with `introspect = "no_docs"` or `"with_docs"` keeps its whole API in flash, as a serialized
`ww_self` bundle (`WW_SELF_BYTES`, see [ww_self](../nomicon/model_bundle.md)). A [[client]] asks for it with
`RequestKind::Introspect`. It gets every [[method]], [[property]], [[stream]] and type the device serves, with doc
comments when the device kept them. The [[dynamic client]], `ww`, Python and the [[hub]] work from it, so they talk to a device
without its [[API crate]].

```rust
wire_weaver::ww_codegen!(
    my_api :: MyApi for super::Server,
    server = true, no_alloc = true, use_async = true,
    introspect = "with_docs",
    introspect_compression = "lz4", // optional, see below
);
```

## What a device sends

The answer is a [[stream]] at the root path (`[]`), under the [[request]]'s seq:

1. The bytes of `WW_SELF_BYTES` as stream data, 128 bytes per [[event]].
2. `StreamSideband::Close`.

A device with [[introspection]] off answers with `Close` alone, and the [[client]] reports no introspection data. The
client joins the data events in order, so the size of each piece is not part of the format.

A device built with introspection off still has `WW_SELF_BYTES` in its `api_impl`. Its code doesn't use them, so they
take no flash. The device reports only its API hashes, and the host finds the bytes by hash (below). The build that
compiles the device keeps them in the host's cache on that machine. On another machine, the bytes come from the
`api_snapshots/bundles/` directory of a crate, or from a program that knows the device's build and calls
`wire_weaver_client::cache_introspection`, as the test harness (`tests_common::api!`) does.

A device leaves out the traits and types of other crates that those crates' API [[snapshots]] have, such as the ones of
`ww_stdlib` and the framework. The client puts them back (`ww_snapshots`, [finding
snapshots](../evolution/snapshots.md)). The definitions of the root [[API crate]] itself are always sent, so a host
needs no snapshot of a private API. On a real board, the doc comments are the larger part of them.

### Leaving out the device's own definitions

A board short of flash can leave out its own definitions too, with `#[ww_api_root(own_definitions = "left_out")]`.
Codegen then leaves out each trait and type of the root crate that the crate's own snapshot has. Only a host with that
snapshot, or with the bundle in its cache, can put them back. Any other host shows an API with holes. The default is
`own_definitions = "sent"`. The argument is on the root, because the device and its generated clients must build the
same bundle to have the same API hash.

Most of the size is doc comments, and `introspect = "no_docs"` drops them while every host still gets the whole tree and
its types. So try that first. The bundles of two real APIs, plain and with [LZ4](#compressed-introspection-data):

| API | `introspect` | `"left_out"` | `"sent"` | `"left_out"`, LZ4 | `"sent"`, LZ4 |
|---|---|---|---|---|---|
| Portwright (30 traits, 289 types) | `"no_docs"` | 683 B | 13,877 B | 671 B | 9,235 B |
| Portwright | `"with_docs"` | 2,914 B | 48,936 B | 2,344 B | 29,884 B |
| A CAN adapter (20 traits, 199 types) | `"no_docs"` | 233 B | 1,700 B | 247 B | 1,516 B |
| The CAN adapter | `"with_docs"` | 1,032 B | 8,807 B | 924 B | 6,049 B |

## API hashes and the cache

`API_HASH_NO_DOCS` and `API_HASH_WITH_DOCS` (`api_hash()`, `API_ID`) are the hashes of the bundle without and with
docs, as a device would send it uncompressed. A device reports them at link setup. Before it downloads anything, a
[[client]] looks the bundle up by these hashes, the one with docs first. `Introspect::get` looks in every source below
and may take tens of seconds, while `download` and `download_promise` always ask the device and store what they got.

To find the bundle, a connection does not wait for the slow sources. Its first look asks the quick ones
(`Resolver::device_bundle_nearby`): sources 1-3 below and the crates the `Cargo.lock` places. Then it asks the device,
and searches everywhere only when the device sends nothing or the download fails. When the data it got has no doc
strings, a background thread looks for the documented bundle and copies it into the cache, so the next connect has the
docs. A program that exits first ends the thread, and a later connect searches again.

Putting back the definitions a bundle skipped is another lookup, and here a connection can wait. A device may leave
out a definition whose snapshot is not embedded in the host, not in the cache and not placed by `Cargo.lock`. The
connection then waits for the search of `CARGO_HOME` or for the fetch, which a log line at info level names. What it
finds is copied into the cache, so it waits once.

A bundle is kept as a file of its bytes, named after its root crate, its version and its hash, for example
`blinky_api_0_1_2.44f8762679cf4380.swb`. The resolver of `ww_snapshots` (`Resolver::device_bundle`) looks for the
file in the `bundles/` directory of every source of its [chain](../evolution/snapshots.md#the-chain), in the same
order as for [[snapshots]]:

1. The sets embedded in `ww` and the Python wheel, which carry the `api_snapshots/bundles/` of every crate in their
   build.
2. The directories the caller names.
3. The cache, `~/.wire_weaver/snapshots/bundles/`. Codegen writes every bundle it builds there, and a client writes
   every bundle it downloads.
4. The `api_snapshots/bundles/` of the crate the device names, in Cargo's sources on this machine or in a fetched
   archive. The resolver copies such a hit into the cache.

The resolver opens the file named after the version the device reports first. When that crate is not the bundle's
root crate, it lists the directory for the hash. Every read checks that the bytes hash to the name, so a file changed
in place or under another name is refused, and the next source answers.

### Learned APIs

Learning an API takes more than reading its bundle: a client puts back the definitions the bundle skipped, checks
them against their signatures, and compares a device's API with its own. A [[client]] keeps the result in
`~/.wire_weaver/learned/`, one file per pair of its own API and the device's, keyed by both API hashes and the
client's version. The next connect with the same hashes reads that file and skips the work: on a host with an Apple
M1, learning a keyboard's API took 1.1-1.3 ms instead of 16 ms, and a generated client's own 1.5 ms instead of 14 ms.

Only a complete result is kept: a bundle with a definition no source had is learned again on the next connect, when
a snapshot may have arrived. The files are untrusted input, like the rest of the cache. Each has a header with a
format number, the payload's length and its SHA-256. A file over 40 MiB, of another format, with a wrong length or
checksum, or holding another pair's result is ignored: the client learns the API in full and writes the file again.
The bundle read from the file is checked against the API hash and its structure checked again, but its definitions
are not checked against their signatures a second time, so a learned file is as trusted as the cache directory.

## Compressed introspection data

`introspect_compression = "lz4"` keeps `WW_SELF_BYTES` compressed. The build compresses the bundle with `ww_lz4`'s
encoder. The device only stores the bytes and sends them, and carries no decoder.

The [[client]] decompresses them before anything else, so the [[dynamic client]], `ww`, Python, the [[hub]] and
`ww tap` work the same with both. The default is `"none"`. `ww api scaffold --introspect with_docs --introspect-compression lz4` prints the same arguments.

The table shows what it saves, in release builds with and without the option from the same checkout:

| Device | Firmware | Bundle | Flash (text + data) |
|---|---|---|---|
| rePort (RP2350, async server, `opt-level = "s"`) | 408,632 B | 14,016 -> 9,697 B | -4,312 B |
| Portwright (STM32G0, async server, `opt-level = "z"`) | 148,188 B | 3,974 -> 3,056 B | -920 B |

The device sends the answer as for a plain bundle, so the option costs no code. The flash saved is what the bundle
shrinks; Portwright's 2 B more are alignment. LZ4 shrinks this data, mostly doc text, by about 1.3-1.45x. It pays
off for a device with a large API or many doc comments.

The API's identity doesn't change: the hashes stay those of the uncompressed bundle. A compressed and a plain build
of the same API have the same `API_ID` and share their cache entries. The evolution rules treat them as the same
API.

### The format

`ww_self::compressed` has the encoder for build time and the decoder for hosts. All integers are little-endian:

| Bytes | What |
|---|---|
| 4 | `WWz4`, never the first bytes of a bundle (it starts with `ww_self::MAGIC`) |
| 4 | the length of the bundle once decompressed |
| 4 + n | per block: its length `n`, then a standard LZ4 block of `n` bytes |

A block may refer back into the blocks before it, up to 64 KiB, as in a `ww_lz4` [[stream]]. A bundle up to 32 KiB is
one block. Any LZ4 block decoder with a dictionary reads it (`ww_lz4::Decoder`, lz4_flex's
`decompress_into_with_dict`). A host refuses a declared length over 16 MiB and blocks that decompress to another
length than the header says.

### How a client tells them apart

The first four bytes are the only signal. A plain bundle starts with `ww_self::MAGIC` (`F0 14 1B A9`), a compressed
one with `WWz4`. The answer, the API hashes and `DeviceInfo` are the same either way, so a host learns the format
only when it has the data.

A host refuses data that starts with neither, with `compressed::Error::UnknownFormat` ("likely a newer format than
this host reads"). A format added later then fails cleanly in today's [[clients]] instead of being read as a bundle.
Clients built before INT-16 don't check the magic: they fail to decode compressed data with a deserialization error.

## Where to go next

[The dynamic client](dynamic_client.md), the next page, calls a device through this data, without its [[API crate]].
