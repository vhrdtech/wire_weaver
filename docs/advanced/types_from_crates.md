---
level: advanced
---

# Types from other modules and crates

An API can use types from any module of its crate and from any other crate, including crates that aren't built on
WireWeaver. This page shows how generated code names them and how a crate can offer its types optionally.

## Types in modules

A type that the API uses can live in any module of its crate. Each definition records the path that other crates name
it by. That is the shortest path through `pub mod` and `pub use`:

```rust
--8<-- "tests/module_paths_api/src/lib.rs:modules"
```

Here, `geometry::Point` is `my_api::geometry::Point`. A `Hidden` in a private module that the root re-exports with
`pub use` is `my_api::Hidden`, and `Renamed`, which re-exports `Inner` under another name, is `my_api::Renamed`. This
holds for generated code, for `ww` and for the [[dynamic client]]. A type that other crates can't reach at all is an error
that names the type.

The `<Name>Owned` variant of a type with a lifetime is named next to it. Re-export it with the type, as
`pub use ty::{Label, LabelOwned};` or with a glob.

The path and the name are the identity of the definition. `units::Volt` and a `Volt` at the root are two different
types, in generated code, in API snapshots and in [[introspection]] data. `ww api save` takes the types of `pub mod`s too,
[[unit marker]] structs included.

## Types from crates that aren't API crates

An API can use types of any crate, also one that has no `wire_weaver` dependency and no `#[ww_trait]`. Such a crate has
data types with `#[derive_shrink_wrap]` and `shrink_wrap` as a dependency. The crate walker reads its source like the
source of an [[API crate]], and `ww api save` snapshots its types and [[unit markers]].

Such a crate usually keeps `shrink_wrap` optional, so that users who don't need the [[wire format]] don't build it. The
derive and its field attributes then sit behind a feature:

```rust
--8<-- "tests/standalone_units/src/lib.rs:cfg_attr_type"
```

The API crate turns the feature on, either in its dependency entry or through a feature of its own, such as
`wire = ["exact_units/shrink_wrap"]`.

The walker reads the `#[cfg_attr(..)]` attributes as rustc does, with the features that Cargo builds the crate with:

- the features that its dependents ask for, in `[dependencies]` and `[workspace.dependencies]` and through `dep/feature`;
- its default features, unless `default-features = false`;
- what those enable in its `[features]` table.

A crate that several dependents reach is read once, with the union of what they ask for. `ww api save` reads a crate
with all its features, so its snapshot has every gated type.

On a field or an enum variant, a `cfg_attr` that holds attributes that the derive reads is read as if its predicate
holds. This applies to `default`, `wire`, `flag` and the like, for the derive and the walker alike, and the type fails
to compile where it doesn't hold. The bytes never depend on a feature. Use the same feature as the derive of the type,
see [the derive reference](../serdes/derive_reference.md#behind-cfg_attr-and-attributes-the-derive-doesnt-read).
A `#[cfg(..)]` on an item isn't evaluated by the walker, so a type is found as if its `cfg` held.

## Naming the crate in generated code

The API model names a type by the crate that defines it, so generated code does too. Suppose the crate with the
`ww_codegen!` call doesn't depend on that crate itself. Generated code then names the type through a crate that it
does depend on and that re-exports the defining crate at its root:

```rust
--8<-- "tests/standalone_api/src/lib.rs:reexport"
```

A [[server]] that depends on this [[API crate]] alone gets `standalone_units::units::Volt` named through it, while the
[[introspection]] data keeps the original path. `pub use dep as name;` and `pub extern crate dep;` work the same way,
through any number of crates. Without such a re-export, generated code names the crate directly, and the crate with
the `ww_codegen!` call needs a dependency on it.
