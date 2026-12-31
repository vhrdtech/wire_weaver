---
level: nomicon
---

# The API model

`ww_self` is WireWeaver's own description of an API: its traits, [[methods]], [[properties]] and [[streams]], and the data
types they use. It is a set of ordinary wire types, serialized with `shrink_wrap` like any other. This page covers the
bundle and its levels. The chapter goes on to the [types and values](model_types.md), the
[helpers that walk it](model_walking.md), the [signatures](model_signatures.md) that match definitions, and the
[definition cache](model_cache.md).

The model has four uses:

- The codegen builds one from a `#[ww_trait]` or `#[ww_api_root]` definition at compile time.
- A device can send its own as [[introspection]] data.
- The [[dynamic client]], the `ww` command line and the Python bindings walk it to call methods, decode values and
  show an API. They need no generated code for that API.
- A [[snapshot]] is a model saved to disk, and the [[evolution checker]] compares snapshots.

`ww_self` lives in this repository, not in ww_stdlib, and is versioned and published like an [[API crate]]. Its own
format version, `ww_self::VERSION`, is in every bundle.

## What a device sends

A device sends one `ApiBundle`:

```rust
--8<-- "crates/model/ww_self/src/lib.rs:api_bundle"
```

- `magic` and `ww_self_version` tell a reader what it holds and which format version it was written in.
- `root` is the entry point, an `ApiLevel`.
- `types`, `traits` and `ext_crates` are arrays of everything the levels refer to. A level names a type or a trait
  by its index in one of them. A type used a hundred times is then stored once, and a recursive type is possible.
- `root_omitted` lists the root's [optional items](../api/optional_items.md) this device leaves out.
- `wire` and `ext_wire` hold the [[wire version]] of the bundle's own crate and of each external crate, which every
  `#[since]` of that crate names.

The thermometer's bundle, as the device sends it:

```text
--8<-- "docs/generated/thermometer/model_gain.txt"
```

The test that writes this file is [`examples/thermometer/tests/it/book.rs:model_gain`].

## Levels and items

One trait's worth of API is an `ApiLevel`. A [[trait level]] lists its items:

```rust
--8<-- "crates/model/ww_self/src/lib.rs:api_level"
```

`compact_id` is the trait's number in the `ww_global` registry, which the [[server]] answers
[global paths](addressing_paths.md) with. `meta` holds attributes that do not change the wire contract, such as
`#[claim(..)]`.

Each item of a level is an `ApiItem`:

```rust
--8<-- "crates/model/ww_self/src/lib.rs:api_item"
```

`id` is the item's [[resource]] index, assigned in declaration order, and the index a [[request]]'s path carries. `since` is
the [[wire version]] it was added in. `optional` marks an item a device may leave out, and `identity` keeps the name an
item had before a rename, so recordings of it keep their ids.

An item is flat, or one of an array of resources:

```rust
--8<-- "crates/model/ww_self/src/lib.rs:multiplicity"
```

For an array, `index_type_idx` points at the type of its index.

## What an item can be

`ApiItemKind` has one variant for each kind of [[resource]]:

```rust title="sketch: ApiItemKind, fields shortened"
pub enum ApiItemKind<'i> {
    Method { args, return_ty, errors },
    Property { ty, access, write_err_ty, errors, batched },
    Stream { ty, is_up },
    Trait { trait_idx, omitted },
    FlowSink { ty, flow },
    StreamFn { ty, delivery, args, return_ty, errors, batched, batch_item_ty },
    Keys { of, key, event_ty },
    Mount { expects, presence_ty },
}
```

| Kind | Is |
|---|---|
| `Method` | A method, with its arguments, return type and the errors it returns. |
| `Property` | A property with its type and access: `Const`, `ReadOnly`, `ReadWrite` or `WriteOnly`, and whether it can be observed. |
| `Stream` | A plain stream of a type: `is_up` for device to host, otherwise a sink. |
| `Trait` | A nested trait, by its index in `traits`, and the items of it that this device omits. |
| `FlowSink` | A [[credit sink]]. |
| `StreamFn` | A stream opened by calling it, with arguments and a `Delivery`: `Plain`, `Counted` or `Reliable`. |
| `Keys` | The key companion of a keyed array: a client addresses its elements by a key. |
| `Mount` | A [[mount slot]], whose API is known only at run time. |

The kinds are numbered in a nibble, and a reader can't leave any of them out: every enum of the model is
`no_future_version`. A reader of a newer model fails instead of silently skipping what it doesn't know. That is the
right thing for a tool that must show the whole API. Newer models are tolerated one level up, by the version a
bundle names and the negotiation at connect.

## Types are shared, definitions may be left out

Types and traits are in a bundle as a `TypeLocation` and an `ApiLevelLocation`:

```rust
--8<-- "crates/model/ww_self/src/lib.rs:type_location"
```

`InLine` holds the definition. `SkippedFullVersion` holds only the name, the crate and a signature, for a definition
the host is expected to have already, from a published crate. The device saves flash and the host still checks that
it is the same definition, by [signature](model_signatures.md).
