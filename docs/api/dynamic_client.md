---
level: advanced
---

# A tool that knows no API

A device sends a description of its own API when you ask for it, as [introspection data](introspection.md). A program that reads this description needs no [[API crate]] of the device. It can explore a device it has never seen, read each of its [[properties]] and print them. `ww`, the Python module and the [[hub]] work this way, and so can a script of yours.

This page builds such a program in a few lines. The [[client]] that does the work is the *[[dynamic client]]*, `DynClient`. It speaks the same protocol as a generated client. It takes the types of every [[request]] and reply from the [[introspection]] data at run time, instead of from generated code.

The example reads the [bench supply](../basic/errors.md#the-bench-supply), but nothing in the program names it. Start the [[simulated device]] in a terminal of its own:

```sh
cargo run -p bench_supply --example bench_supply_sim
```

## Getting the API model

Once a [[connection]] is set up, the [[client]] has the device's [[introspection]] data. It asked the device for it, or found it in its cache by the device's API hash. The program turns it into a root [[resource]], where every path starts, and into a JSON codec that knows every type of the model:

```rust
--8<-- "examples/bench_supply/examples/dump.rs:root"
```

`DynClient::from_config` connects like any other client, with the same address options. The `bundle` is the whole API: every trait, [[method]], [[property]], [[stream]] and type, with doc comments when the device kept them.

## Walking the resources

A `DynResource` is one place in the API: the root, a trait, an [[array]], or an item. `kind()` says which, and the program walks on from each kind in its own way:

```rust
--8<-- "examples/bench_supply/examples/dump.rs:levels"
```

A level lists its children, and each child is found by its name. An array has no fixed length. The device says which indices are valid, and the program asks for them with `valid_indices`. Each valid index is a [[resource]] of its own, so the walk continues into it.

## Reading what it finds

A [[property]] that can be read gives its type and its access. The program reads it and turns the value into JSON with the type from the model:

```rust
--8<-- "examples/bench_supply/examples/dump.rs:property"
```

[[Methods]] and [[streams]] are skipped here, because calling a method changes something and the program doesn't know what. The [[effect]] of a method tells a tool whether it may call it freely ([Effects and the API model](metadata.md)). The program prints this against the [[simulated device]]:

```console
--8<-- "docs/generated/bench_supply/dump.txt"
```

The values carry their units, such as `"30000 mV"`, because the codec writes a quantity in the unit and scale its type has. [JSON and TOML for any API](json.md) describes every form.

## What else the dynamic client does

The same [[resources]] do more than read:

- `write` sets a writable [[property]] and `call` calls a [[method]], both with a `ValueOwned` built from JSON by the codec.
- `stream` opens a [[stream]] and `observe` follows a property.
- `multi_read`, `multi_write` and `multi_call` address many indices of an [[array]] in [one request](multi_requests.md).
- `walk_on` finds elements of [keyed arrays](keyed_arrays.md) by their [[key]] in a path.

`ww` is a program of this kind, and so is the Python module. They add the text syntax for paths and values, and the output you see in the transcripts of this book.

[JSON and TOML for any API](json.md), the next page, describes the codec that turns the model's values into JSON and TOML and back.
