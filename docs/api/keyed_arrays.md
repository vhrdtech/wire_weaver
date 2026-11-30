---
level: advanced
---

# Keyed arrays

An index says where an element sits on one device in one run. A packet dissector gives flow 3 to whatever traffic it met third, and after a restart that number belongs to another flow. A script that wants "the web [[request]] from 10.0.0.1" needs a name for the flow that survives the restart. A *[[key]]* is such a name: a value that identifies an element whatever index the device gave it.

The example is a packet dissector. It sorts the packets of a capture into flows. A host finds each flow by its protocol, its two endpoints and the time the device first saw it. Start the [[simulated device]] in a terminal of its own:

```sh
cargo run -p dissector --example dissector_sim
```

## Declaring a keyed array

A [[keyed array]] is an [array](arrays.md) of [[resources]] followed by a `keyed!` item that names its [[key]] type:

```rust
--8<-- "examples/dissector_api/src/lib.rs:root"
--8<-- "examples/dissector_api/src/lib.rs:root_end"
```

The `keyed!` item follows the array it keys, whether the array holds traits, [[properties]], [[streams]] or [[sinks]]. It takes an item id at its position, like any other item. The key is any type that goes on the wire and has no float in it:

```rust
--8<-- "examples/dissector_api/src/lib.rs:key"
```

The [[API crate]] and the [[server]] crate depend on `ww_keyed`, whose `KeyEvent` type the generated code names.

## What the key adds

`keyed!(flow by FlowKey)` adds a fixed set of operations, the same for every [[keyed array]], under the name `flow_keys`:

| Id | Item                                    | What it is for                                            |
|----|-----------------------------------------|-----------------------------------------------------------|
| 0  | `fn index_of(key: FlowKey) -> Option<I>` | the index of the element with that key                    |
| 1  | `property!(ro key[I]: FlowKey)`          | the key of an element; all of them in one multi read      |
| 2  | `stream!(keys: KeyEvent<I, FlowKey>)`    | `Added { index, key }` when an element appears, `Removed { index }` |

`I` is the [[array]]'s own index type, `UNib32` for `flow[]`. The [[key]] array has the same valid indices as the array it keys.

## Serving the keys

The device keeps a table of [[keys]] beside its flows and answers two [[handlers]]. They are generated for every [[keyed array]], whatever the `property_model`:

```rust
--8<-- "examples/dissector/src/lib.rs:handlers"
```

`flow_index_of` searches the table. `get_flow_key` is only called for an index that `valid_indices_root_flow` lists, so it may index its table directly. The `replay` handler in the same listing shows the third part.

The `keys` [[stream]] needs no handler, because the generated code opens and closes it. The device announces each change itself, with the generated `flow_keys_send` function:

```rust
--8<-- "examples/dissector/src/lib.rs:announce"
```

An index may go to another key only after its `Removed` was sent. A blocking [[server]] calls `flow_keys_send_blocking` instead. `ww api scaffold` prints all of these handlers for your API.

One `keyed!` costs 316 bytes of flash on a Cortex-M0 in a blocking server built for size. Across the M0 and M3 builds, blocking and async, it costs 276 to 784 bytes (TEST-30, `qemu-flash-keyed` against `qemu-flash-arrayed`). The send function of the `keys` stream is linked only where a server uses it.

## Keys that borrow

A [[key]] may borrow from the [[request]], a name for instance. The dissector's detectors are keyed by their configured name:

```rust
--8<-- "examples/dissector_api/src/lib.rs:detector"
```

```rust
--8<-- "examples/dissector_api/src/lib.rs:name_key"
```

A [[server]] without an allocator takes and returns the key as written, so it can answer from a table of `&'static str`:

```rust
--8<-- "examples/dissector/src/lib.rs:borrowed"
```

Everything that keeps a key uses its [[owned]] form instead, here `DetectorNameOwned`. That covers a server with an allocator, the [[client]] and its key cache, the [local trait](../advanced/in_process_levels.md#keyed-arrays) and `serve_trait`. The key type therefore needs `owned` in its `derive_shrink_wrap`, and without it `keyed!` is refused with that hint.

Both forms write the same bytes. The name `"east"` is `65 61 73 74 04`, the string followed by its length. A tape hashes these bytes into a `Segment::Key`, so a track of that detector keeps its identity whatever index the device gave it. `tests/keyed` pins the bytes.

## Keyed arrays on the client

The generated [[client]] finds an element by its [[key]]. This program looks the web flow up, reads it, and then asks for its index and for the key of flow 0:

```rust
--8<-- "examples/dissector/examples/flows.rs:by_key"
```

```rust
--8<-- "examples/dissector/examples/flows.rs:lookups"
```

`flow_by` returns the element's client, or `None` when the device has no element with that key. For an [[array]] of [[properties]], [[streams]] or [[sinks]] it returns the index. `flow_index_of` returns the index for any array, and `flow_key` returns the key of an index. Each call has a `_blocking` twin, and the key type needs `Clone`. The API's [local trait](../advanced/in_process_levels.md#keyed-arrays) has the same lookups.

`flow_keys` opens the `keys` stream. The next part asks the device to read its capture again, newest flow first, so every flow gets a new index. The stream reports each change:

```rust
--8<-- "examples/dissector/examples/flows.rs:watch"
```

```rust
--8<-- "examples/dissector/examples/flows.rs:again"
```

The example `dissector_flows` prints this against the [[simulated device]]:

```console
--8<-- "docs/generated/dissector/flows.txt"
```

The web flow was at index 0 and is now at index 2, and the program found it by the same key both times. The detector lookup at the end of the program works the same way, with a name instead of a flow key.

### The key cache

`flow_by` asks the device's `index_of` once per [[key]] and keeps the answer in the [[connection]]'s key cache. Every clone of the [[client]] shares that cache, so later lookups send nothing. The cache also learns keys the client sees otherwise: a `flow_key` read and each `Added` on the `keys` [[stream]].

An entry goes away on a `Removed`, on a `BadIndex` answer to a [[request]] through that index, and on a reconnect. The cache holds at most 1024 keys per [[keyed array]] and forgets the oldest first. A key the device doesn't have is asked again each time.

Between the removal of a flow and the next request through its index, a cached index can already belong to another flow. A client that must never touch the wrong element keeps the `keys` stream open, so that the `Removed` drops the entry at once.

## Keys in `ww` and Python

The [[dynamic client]], `ww` and Python take a [[key]] in a path. In `ww` the brackets hold the key as a Rust expression of its type, with all fields given. A time [[point]] inside a key is written as its `coord`, and a number in brackets stays an index:

```ww
--8<-- "docs/generated/dissector/call_keys.txt"
```

The first command reads the key of flow 0, and the other two address elements by key: a flow, and a detector by its name. Python takes anything that is not an integer as a key, in the form any argument takes:

```python
key = {"proto": "Tcp", "src": {"addr": [10, 0, 0, 1], "port": 50000},
       "dst": {"addr": [10, 0, 0, 2], "port": 443}, "first_seen": {"coord": 100}}
dev.flow[key].bytes.read()  # KeyError when the device has no such flow
dev.flow.by(key)            # None instead
dev.flow.key_type           # "FlowKey"
```

## Where to go next

- [Sync and async handlers](handlers.md), the next page, picks the kind of [[handler]] functions a [[server]] gets.
- [Optional items](optional_items.md) covers items a server may leave out.
- [Multi requests](multi_requests.md) reads all [[keys]] of an [[array]] in one [[request]].
