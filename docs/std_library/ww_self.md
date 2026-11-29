---
level: nomicon
---

# ww_self

`ww_self` is WireWeaver's own AST: a self-describing model of an API (its traits, methods, properties, streams)
and of the data types it uses, serializable with `shrink_wrap` like any other wire type. The codegen builds one
from a `#[ww_trait]`/`#[ww_api_root]` definition at compile time, a device can send its own as introspection data,
and tools (the dynamic client, the `ww` CLI, the Python bindings) walk it to call methods, decode values and show
an API without any generated code for it. It lives in the `wire_weaver` repository, not in ww_stdlib, but is
versioned and published the same way; add it with:

```toml
[dependencies]
ww_self = "0.2"
```

## The API model

* `ApiBundle<'i>` - one API as serialized/introspected: `magic` (`ww_self::MAGIC`), `ww_self_version`
  (the `ww_self` version the bundle was built with, so a reader knows which format it's in), `root: ApiLevel<'i>`
  (the entry point), a deduplicated `types: RefVec<TypeLocation<'i>>` and `traits: RefVec<ApiLevelLocation<'i>>`
  (referred to by index from elsewhere in the model), `ext_crates: RefVec<FullVersion<'i>>` (every external crate a
  type or trait in the bundle comes from), and `root_omitted` (ids of the root's
  [optional items](../api/optional_items.md) this device leaves out).
* `ApiLevel<'i>` - one trait's worth of API: `docs`, `crate_idx` (into `ext_crates`), `trait_name`, and
  `items: RefVec<ApiItem<'i>>`.
* `ApiItem<'i>` - one item of a level: `id`, `kind: ApiItemKind<'i>`, `multiplicity` (`Flat` or `Array {
  index_type_idx }` for a `ww_impl!(x[]: ..)` array), `since` (the version it was added in), `ident`, `docs`, and
  `optional` (`#[optional]`/`#[optional(group)]`, see [optional items](../api/optional_items.md)).
* `ApiItemKind<'i>` - what kind of item: `Method { args, return_ty, errors }`, `Property { ty, access, write_err_ty
  }`, `Stream { ty, is_up }`, `Trait { trait_idx, omitted }` (a nested level), `FlowSink { ty, flow }` (a credit
  sink), or `StreamFn { ty, delivery, args, return_ty }` (a stream opened by calling it, with its own arguments and
  `Delivery`: `Plain`, `Counted` or `Reliable`).
* `TypeLocation<'i>` / `ApiLevelLocation<'i>` - either `InLine` (the actual `Type`/`ApiLevel`, plus which
  `ext_crates` entry it's from) or `Skipped{FullVersion,CompactVersion}` (name/id and version only, plus a
  [`signature`](#signatures-and-putting-skipped-definitions-back) hash) - how a device leaves out a definition the
  host is expected to already know (from a published crate), to save flash, while still letting the host check it's
  the exact same definition.

## The type and value model

* `Type<'i>` - every shape a value on the wire can have: `Bool`, `NumericAny` (any `ww_numeric` number type),
  `String`, `Vec`, `Array { len, ty }`, `Tuple`, `Struct(ItemStruct)`, `Enum(ItemEnum)`, `Option { some_ty }`,
  `Result { ok_ty, err_ty }`, `Box` (self-referential types), `Range`/`RangeInclusive`, `MaxLen { max_len, ty }`,
  `Series` (a list written column by column, SW-60), `OutOfLine {
  type_idx }` (a reference into `ApiBundle::types`, how recursive and shared types stay out of the inline tree),
  and `Flag` (a relocated `Option`/`Result` presence bit, [`#[flag]`](../serdes/showcase_flags.md#moving-a-flag-next-to-other-small-fields) -
  marks a named field, never appears in a value).
* `Value<'i>` - a value matching some `Type`: `Bool`, `Numeric(NumericValue)`, `String`, `Vec`/`Array`/`Tuple` (of
  `Value`s), `Struct { fields: FieldsValue }`, `Enum { variant, fields }`, `Option`, `Result`, `Range`/
  `RangeInclusive` (of `NumericValue`). This is what a dynamic client builds from wire bytes plus a `Type`, without
  generated Rust types for the API at hand.
* `ItemStruct<'i>` / `ItemEnum<'i>` - a struct's/enum's own `size: ElementSize` (the same
  [size assumption](../serdes/size_assumptions.md) `#[derive_shrink_wrap]`
  picks), `crate_idx`, `docs`, `ident`, and `fields`/(`repr: Repr`, `variants: RefVec<Variant>`). An `ItemEnum` also
  records its catch-all for newer variants in `future_version: Option<FutureVersion>` (EVO-10): `Variant { ident }`
  (`Unknown` by default), `Off` (`no_future_version`, or none possible), `None` in a model saved before EVO-10. The
  evolution checker lets a variant be appended only to an enum with the catch-all, and the dynamic decoder reads a
  newer variant as `<unknown N>` with one and fails with `Off`.
* `Field<'i>` / `Variant<'i>` - `ident`, `ty`, `docs`, `since`; a `Field` also carries its `default: Option<Value>`
  (for a `#[default = ..]` field) and relocates its own presence flags with `#[flag]` the same way `ww_version::Version`
  does.

Every enum in this model is `no_future_version` (SW-47): rather than tolerating an unknown future variant the usual
ShrinkWrap way, a bundle names its own `ww_self_version` (the model format, `ww_self::VERSION`, EVO-82) and a reader is expected to walk the whole model, so a
newer kind of item or type can't silently be skipped - that tolerance is handled one layer up instead
(introspection version negotiation, INT-8).

## Dynamic access helpers

With the `std` feature, owned types (`TypeOwned`, `ValueOwned`, `ApiBundleOwned`, ...) get methods for walking the
model without generated code:

* `ApiBundleOwned::get_item(id_chain)` / `get_trait` / `get_ty` / `crate_name` / `crate_version` - resolve an item
  path, a nested trait, an out-of-line type, or an `ext_crates` entry by index.
* `TypeOwned::get_in_line(bundle)` - follows an `OutOfLine` reference to the actual `Type`.
* `TypeOwned::human_name` / `human_definition` - a Rust-like name (`"Option<Vec<u8>>"`) or full definition, with or
  without the owning crate's name, for display in a tool.
* `TypeOwned::is_lifetime` / `is_unsized` / `is_byte_slice` / `max_len` - what the type needs structurally (does it
  borrow, is its size written to the FIFO, is it `Vec<u8>`/`MaxLen<Vec<u8>, N>`, what bound a `MaxLen` carries).
* `ValueOwned::doc_message` - turn an error variant's first doc line into a message with its fields filled in
  (used for `Display` on generated error types; `fill` in `ww_self::common` does the `{field}` substitution). A
  common error (STD-16) is no type of the model: tools read it from the protocol's error event.
* `ww_self::errors` - per-method `#[errors(..)]` lists (API-32): `ApiItemKindOwned::error_list`,
  `error_list_docs` (one doc line per entry, a common error's from `CommonError::DOCS`, `"any common error"` for a
  bare `CommonError`), `error_list_contains` (whether a returned error value matches the list),
  `error_list_allows_common` (whether a common error does), `error_value_name`.
* `ApiItemKindOwned::as_stream_fn` / `as_stream` - see any device-to-host stream (a plain `stream!`, a `#[stream]`
  method, or a `StreamFn`) uniformly as a `StreamFnRef` (item type, `Delivery`, arguments, return type), or as a
  stream/sink with its direction and flow control.

## Signatures, and putting skipped definitions back

`ww_self::signature` computes two signatures for a trait or type (EVO-69), each a truncated SHA-256
(`SIGNATURE_LEN`, 8 bytes) of a *canonical* bundle holding just that definition and everything it refers to, in-line,
with indices renumbered in the order of first use, so neither depends on where the definition sat in the original
bundle or what else was alongside it:

- the **shape signature**, with every doc comment left out: the definition's identity (its names, fields and wire
  shape). Devices, hosts, snapshots and the evolution checker match definitions by it, so a doc fix changes no
  identity;
- the **signature with docs**, over the same bundle with its docs: under the same shape it differs exactly when some
  doc comment differs. Before EVO-69 it was the only signature, so a reference saved then holds it.

`trait_signatures`/`type_signatures` return both (`Signatures { shape, with_docs }`) and take a `Resolve` callback
to look up `Skipped*` definitions (e.g. from a crate's published [snapshot](../evolution/checker_tool.md)) along the
way. A `Skipped*` location stores a *reference*, `Signatures::reference`: the shape signature followed by the
signature with docs (16 bytes) in snapshots and in introspection data with docs, the shape signature alone (8 bytes)
in introspection data without docs (`drop_docs` cuts them). `Signatures::matches` tells how a reference relates to a
definition: `Exact`, `DocsDiffer` (same shape, other docs), `Shape` (an 8-byte shape signature, no docs to compare)
or `No`. An 8-byte reference equal to the signature with docs is `Exact`: that is one saved before EVO-69. The
conformance corpus seals the signatures of a few definitions ([signature cases](../serdes/conformance.md#a-signature-case)).

`ww_self::inline::inline_skipped` uses them to put `Skipped*` locations back: it resolves each one, checks that the
definition found has the shape the reference names, and replaces it in place (appending whatever the restored
definition itself refers to). Anything not found, or found with another shape, comes back as a `NotInlined` (kind,
crate/version if known, name, reason) instead of being substituted silently. One found with the same shape and
other docs is put back and listed in `Inlined::docs_differ`: a client shows that the device's documentation differs
from the host's, never an error.

A shape signature is an honest description of the definition a device was built with: a crate version that is not
published yet changes under the same version, and so does a signature when the `ww_self` model gets a field. A
device built from another revision than the host then sends a signature the host's snapshot doesn't have.

### The definition cache

For that case, codegen keeps every definition it leaves out of a device's introspection data in
`~/.wire_weaver/definitions/` on the machine it builds on: the canonical bundle's bytes with docs, in a file named
after crate, version, kind, name and shape signature (`ww_si-0_1_0-type-Volt-049a2a94f6d68bb5.ww`); a build with
other docs of the same shape overwrites it, the newest docs win. An entry written before EVO-69 is named by its
signature with docs and is still found: the lookup computes both signatures of the entries of that crate, version,
kind and name. A host
(`wire_weaver_client`, the `ww` CLI, Python's `connect()`) that doesn't find a skipped definition in its snapshots
under its signature looks it up there with `ww_self::inline::inline_skipped_or_cached`, which checks the bytes against
the reference before using them, so an entry written by an older `ww_self` still reads. The definition is put back
in-line and the API check then compares it with the host's by the [evolution rules](../evolution/rules.md), with a
warning that the device has another revision of it:

```text
Device API has type ww_si::Volt 0.1.0 with signature 049a2a94f6d68bb5 (this host's is 0af8195a2e0069fe): likely a
build from another revision of an unpublished crate, its definition is from the definition cache and is compared by
the evolution rules
```

Only when no definition with that signature is found anywhere does a resource that uses it fail the check, with
both signatures, the likely cause and the fix: rebuild (reflash) both sides from one revision, or build the
device's firmware once on the host's machine so that its definitions get into the cache. Entries are a few hundred
bytes each and are never changed; deleting the directory only loses the ability to talk to such devices.

The saved snapshots keep such definitions too (EVO-68): when `ww api save` refreshes the snapshot of a version not
published in place, each definition of the crate's own whose signature with docs changes is kept in the same format,
in the crate's `api_snapshots/superseded/`, and `ww_snapshots::Resolver::superseded` finds it by either signature,
wherever the snapshot came from. A refresh that happened before is made up for with `ww api keep-superseded`, from
the earlier snapshot in git history. A host looks there before the cache (`Resolver::inline_skipped`), so a device
built before the refresh is understood on any machine;
`ww_self::inline::inline_skipped_by_signature` takes any such lookup. See
[superseded definitions](../evolution/inside_the_checker.md#superseded-definitions-evo-68).

## Visiting the model

`ww_self::visit::Visit` (read-only) and `ww_self::visit_mut::VisitMut` (mutable) are exhaustive visitor traits
over every node kind above, generated from one `define_visitor!` macro definition: each has a default per-node
method (`visit_type`, `visit_api_item_kind`, ...) that recurses into its children, plus leaf methods
(`visit_ident`, `visit_docs`) that do nothing by default - override just the node kinds you care about and call
the matching free function (`visit::visit_api_bundle`, ...) to keep recursing into the rest. `Canonical` (behind
`signature`) and the remapping pass in `inline` are both built this way, overriding only `visit_type`/
`visit_api_item_kind`/etc. to rewrite the handful of index fields (`type_idx`, `trait_idx`, `crate_idx`) that need
remapping.

## How it relates to the rest

`wire_weaver_core`'s codegen (`transform`/`codegen`) builds an `ApiBundle` from the trait source it parses and
hands it to both the server (introspection data a device can send) and client codegen; `wire_weaver_client` uses
it for the dynamic client, compatibility/evolution checks against a cached bundle, and the generated client's own
layout; `wire_weaver_cli` and `wire_weaver_py` walk it to print an API tree, introspect a live device, and expose
it to Python. `ww_snapshots` finds a crate version's saved bundle (embedded, cached, in Cargo's sources or fetched,
[finding snapshots](../evolution/snapshots.md)) so devices can skip its definitions and hosts still resolve and
verify them via the signatures above.
