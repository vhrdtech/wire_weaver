## Unreleased

### Breaking

- A type without a lifetime in an API with a std client needs `borrowed` beside `owned` (CLT-117).
- `ww_codegen!(.., client = "raw")` is removed: the code it made never compiled (CLT-14).
- A promise client's `new` takes the caller's `CallContext` as its third argument (CLT-102).

### Changed

- `convert_case` dependency raised 0.11 to 0.12, matching `egui_tabular`'s `tabular_derive`.

### Features

- `ww_codegen!(.., lock = true)`: a server whose device can be locked against lasting changes (CBUS-26).
- `ww_codegen!(.., not_observed = ["status", "bus"])`: a server that doesn't observe these properties (SRV-132).
- `schedule!` in a `#[chorus_bus]` trait: slots for the values of group members, checked at compile time (CBUS-23).
- `ww_codegen!(.., holds = false)`: no checks of optional holds; required levels stay closed; `write_start_values` writes start values (SRV-118).
- `#[full_enum("reason")]` on an enum whose numbers are all given out on purpose; no reason is a compile error (EVO-115).
- `ww_codegen!(.., hold_elements = K)`: elements of each array of levels that can be held, 4 by default (SRV-118).
- Each `#[safe(..)]` value is a const beside its trait: a wrong type or value does not compile (API-85).
- `#[lifecycle(..)]` on levels and `#[safe(..)]` on properties; a hold without `time` is a compile error (API-85).
- `ww_codegen!(bus_api :: Bus for BusName, client = "embedded_bus")`: a node of a bus calls other nodes (CLT-130).
- `#[ww_api_root(own_definitions = "left_out")]` leaves the API crate's own definitions out of introspection data (INT-31).
- `type_bundle!(crate::path::Type)`: an expression with the bundle of one struct or enum (EVO-114).
- `client = "embedded"` with `use_async = true`: each call of firmware is a future, several at once (CLT-14).
- `client = "embedded"` with `use_async = false`: a blocking client for firmware, on `ww_device::client` (CLT-14).
- `client = "requests"`: an API's requests described without a client, `std` or an allocator (CLT-117).
- Every client but `bus_client` has `MAX_LEN`; `slot_len = "auto"` or a number adds `SLOT_LEN` (CLT-117).
- `#[chorus_bus]` takes `liveliness!(role, within = 20 ms)`: the role's nodes publish within the period (CBUS-10).
- `ww_codegen!(bus_api :: Bus for BusName, client = "bus_client")`: requests to roles, groups and nodes, an answer from each (CBUS-4).
- `ww_codegen!(.., chorus = ..)` no longer needs `no_alloc = true` (CBUS-14).
- `ww_codegen!(.., chorus = bus_api::Bus)`: `CHORUS`, the table a bus node is served from, and a const per `group!` (CBUS-3).
- `#[chorus_bus]`: a bus API root with roles, `group!` and `sync!` items (CBUS-1).
- `#[staged]` on a `property!`: its writes wait for a commit (API-66).
- `ww_codegen!`: `staged_elements = K` elements of a staged property under an array wait at once, default 4 (API-66).
- `ww_codegen!(.., local_trait = "Name", promise_client = "NamePromises")`: each call an im_promise promise (CLT-102).
- Promise clients take the caller's `CallContext`, give sub-clients for nested levels, follow answered streams, `run` several calls (CLT-102).
- `#[ww_api_root(detail = Type)]` names the device's common-error detail type; refused with a lifetime or when sized (API-80).
- `snapshot_set!()` also includes each crate's `api_snapshots/index.toml`, so a newly saved snapshot rebuilds it (EVO-98).
- `#[moved_from(old_crate::path::Name)]` attribute for structs and enums, read by the walker, a no-op in Rust (EVO-97).
- `snapshot_set!()` also embeds every crate's `api_snapshots/bundles/`, so a host resolves those devices offline (INT-22).
- `serve_trait` servers observe `+observe` properties through the local trait's `observe_<name>` (CLT-58).
- `wire_version!()`: the `WireVersion` the crate's `Cargo.toml` declares, a compile error without one (EVO-91).
- `source_bundle!()` also emits `SOURCE_WIRE: Option<WireVersion>`, the wire line the crate's `Cargo.toml` declares (EVO-91).
- `snapshot_set!()` gives the `ww_snapshots::Set` of every crate with snapshots in the build's lock; `siblings_of = ".."` adds a repository's crates (EVO-90).
- `source_bundle!()` embeds the crate's bundle made from its source as `SOURCE_BUNDLE` and `SOURCE_API_HASH`, other crates' definitions in-line; `root = ".."` picks one API root (EVO-89).
- `own_snapshot!()` embeds the crate's saved snapshot as `SNAPSHOT_BUNDLE` and `SNAPSHOT_API_HASH`; `root = ".."` picks one API root (EVO-86).
- `ww_codegen!(.., bundle = "no_docs" | "with_docs")` emits `<ROOT>_BUNDLE`, the API model as bytes, also in the API crate (API-73).
- The doc trait notes `#[track(..)]` (API-71) beside the other metadata attributes.

### Fixes

- Generated code names `ww_version`, `ww_api` and `ww_keyed` through normal dependencies first: a dev-dependency broke the library's build (EVO-91).

### Documentation

- Crate-level docs.

### Breaking

- `ww_codegen!` without `global_paths` and introspection serves compact ids only; traits without one need the host's bundle (SRV-97).
- Declares `rust-version = "1.99"`: cargo of an older Rust refuses the crate.
- `#[ww_trait]`, `#[ww_api_root]`, `full_version!` and `compact_version!` emit `ww_api` paths (API-68): the doc trait's markers are `ww_api::api_doc::*`, the consts `ww_version::*` through `ww_api`. The crates are found as the user's `Cargo.toml` names them (`ww_api`, `ww_version`), else through `wire_weaver::ww_api`; a crate with `#[ww_trait]` and neither dependency no longer compiles: add `ww_api`.
- The deprecated `ww_api!` macro is gone (API-68): it had no users; `ww_codegen!` is the name since 0.5. `wire_weaver` and its prelude no longer re-export it.
* A bare `#[ww_api_root]` takes the API's wire version from the crate's `Cargo.toml`, `[package.metadata.wire_weaver] wire = "w1.0"` (EVO-31), and refuses a root without one with that hint; `<TRAIT>_WIRE_VERSION` comes from there. `#[ww_api_root(wire = "w1.0")]` only works in a test crate (`publish = false`) and must agree with `Cargo.toml`: move `wire = ..` from the attribute into `Cargo.toml`.
* `#[ww_api_root]` requires the API's wire version, `#[ww_api_root(wire = "w1.0")]` (EVO-24); a bare one is refused with that hint, a crate version or `w2.3.0` with why. Existing roots add `wire = "w1.0"`, and `#[since]` markers become wire revisions (`#[since = "w1.1"]`). The trait gets a `<TRAIT>_WIRE_VERSION: ww_version::WireVersion` const next to `<TRAIT>_FULL_GID`. `#[ww_trait]` still takes no arguments.
- `#[ww_trait(N)]` / `#[ww_api_root(N)]` with a global id are a compile error (API-20): ids are not written in code, they live in `ww_global/wire_weaver_gid.json` keyed `crate::Trait`. `<TRAIT>_COMPACT_GID` is looked up there by crate and trait name, so every `ww_stdlib` trait has one now. `compact_version!(Trait)` takes the trait name (`compact_version!()` the crate) instead of an id expression.
- `#[ww_trait]` / `#[ww_api_root]` emit a Rust trait of the same name and visibility that describes the API for
  rustdoc (DOC-6), instead of private `SrcMarker*` aliases. It is checked by the compiler in the API crate, so
  definitions that slipped through before fail now: types must be valid Rust (`RefVec<'i, &'i str>` instead of
  `RefVec<'i, str>`, `I2cReadEnvelope<'i>` instead of a hidden lifetime), and a trait used from another crate in
  `ww_impl!` must be `pub` (it was enough for its `*_FULL_GID` const to be public). Such a crate must be built with
  this version too, since `ww_impl!` now names the trait itself. Wire format and codegen output are unchanged.
- `ww_api!` is renamed to `ww_codegen!` (the old name is deprecated). `client = ".."` flavors are now
  `"std_client"` (from the API root, transport picked at connect time) and `"trait_client"`; `"raw"` (no_std) is
  not working yet.

### Features

- `#[ww_trait]` accepts `mount!` and `mounts!`; the doc trait shows slots as `api_doc::Mount` (SRV-76).
- `#[ww_trait(local = "Name")]` names a level's local trait; `local_trait`, `impl_local_trait` and `serve_trait` cover nested levels and arrays (CLT-58).
- Rustdoc of a `#[ww_trait]` notes `#[effect(..)]` (API-58).
- `ww_codegen!(.., local_trait_send = false)`: the local trait without `Send`, with `LocalItemStream`s and `Rc<dyn NameDyn>` (SRV-73).
- `ww_codegen!(.., server = true, serve_trait = "api::Name")` generates every handler of the local trait's items, forwarding to one shared service (SRV-49).
- `ww_codegen!(.., receiver_model = "..")` (SRV-65): which items are shared, their handlers taking `&self`.
- The doc trait of `#[ww_trait]` shows `keyed!(flow by FlowKey)` as `fn flow_keys() -> Keys<ww_keyed::KeyEvent<I, FlowKey>>` (API-67); the API crate's `ww_keyed` dependency is no longer reported unused.
- `ww_codegen!(.., observe_elements = K)` (API-63): how many elements of each trait level under resource arrays hosts observe at the same time, 4 when left out.
- `#[moved_from(w2.1, Thermo::self_test)]` on a resource (EVO-40) is noted in the rustdoc trait next to `#[since]`, as "Moved from `w2.1, Thermo::self_test`.", every link of a chain
- `ww_codegen!(dep::Trait for Name, client = "sub_level")` generates one client of a sub-trait reached by path, and `sub_levels = [dep::Trait => path::Name, ..]` on a `std_client` makes its accessors return that client wherever its tree has the trait (CLT-68): one client type for a trait the lines of a crate share, a `ww_stdlib` one or the crate's own (`thermo_api::common::Channel`), checked at compile time to be the same trait. `sub_levels` without a client is an error.
- `ww_codegen!(api :: wire_v2 :: Thermo for Client, ..)` names an API root in a module of a crate with several roots (EVO-37). `#[ww_api_root]` and `#[ww_trait]` in a module find their own trait from the source file they are in (`proc_macro::Span::local_file`), so two roots both named `Thermo` in `wire_v1` and `wire_v2` each get their own `<TRAIT>_WIRE_VERSION` from the `roots` table.
- `#[ww_trait]` / `#[ww_api_root]` accept `#[default = ..]` and `#[flatten]` on arguments (EVO-22), strip them from the rustdoc trait and note them in its documentation.
- `ww_codegen!(.., observe_samples = false)` (SRV-56): a firmware that takes no samples of its `+batched` properties links no batcher, outbox or `Series` encoder, with the same API and wire, see `docs/api/observing.md#a-firmware-that-takes-no-samples`.
- `ww_codegen!(.., introspect_compression = "lz4")` (INT-16): the device keeps its introspection data compressed, `"none"` or absent as before. `introspect = ..` is documented in the macro's argument list too.
- `ww_codegen!(.., global_paths = "full" | "compact" | "none")` (SRV-53): which global trait paths a server resolves itself. Not given: `"full"` without introspection, `"none"` with it (the client resolves them from the introspection data).
- `ww_codegen!(crate :: Api, local_trait = "Name")` emits the API as an async Rust trait `Name` (and `NameDyn` for trait objects) in the API crate itself, `impl_local_trait = "api::Name"` implements it on the `std_client` (CLT-57, `docs/api/local_trait.md`). `for <struct>` is optional when only `local_trait` is generated.
- `ww_codegen!` / `ww_impl!` name types of a crate the calling crate doesn't depend on through a crate it does depend on that re-exports it (API-60, `wire_weaver_core::load_dep_with_paths`): a server depending on `ww_si` alone compiles when `ww_si`'s types come from `exact_units`.
- The rustdoc trait of `#[ww_trait]` notes `#[claim]`, `#[shares]` and `#[label]` of an item or trait (SRV-34).
- `ww_codegen!(.., handler_model = "device.settings.*=async, _=sync")` (SRV-21): which handlers of an async server are plain `fn`s, see `docs/api/handlers.md`.
- `ww_codegen!(.., observe_cells = "root_foc, ..")` (API-50, observe cells): levels with `+batched` properties
  sampled in place through a ring of atomics, see wire_weaver_core.

- The rustdoc trait of `#[ww_trait]` notes batched streams (`batched`, `#[batched]`, API-41).

- `ww_codegen!(.., const_model = "SERIAL|BOARD=fn")` (API-36): which `const` items the server provides as a `fn` of
  the generated `<RootTrait>Consts` trait instead of a Rust const (`_=const` by default), see
  `docs/api/properties.md`.
- `#[ww_trait]` accepts `#[stream(T, kind)]` on trait fns and `#[counted]` / `#[reliable]` on `stream!` (API-31), and
  notes them in the rustdoc trait.
- `#[errors(..)]` on methods of a `#[ww_trait]` (API-32): a wrong list is a compile error pointing at the name in it
  (`CommonError has no variant Bogus, it has: ..`), and the rustdoc trait gets a `# Errors` section with each listed
  variant's doc line.
- `#[errors(..)]` on stream functions and on `property!` items (API-32), with the same compile errors and `# Errors`
  section in the rustdoc trait.
- API traits show up in `cargo doc` and on docs.rs (DOC-6): methods with their signatures, properties, streams,
  sinks, consts and `ww_impl!` sub-traits as functions returning `wire_weaver::api_doc` markers, all with their doc
  comments plus a note with access mode, array index, `#[credit]` and `#[since]`. The trait doc comment moved from
  `*_FULL_GID` to the trait, the `*_FULL_GID` / `*_COMPACT_GID` consts got docs of their own.
- `omit = ["i2c.pullups", ..]` and `omit_if(<cfg>) = [..]` arguments of `ww_codegen!` (API-16): `#[optional]`
  items (or groups) a server leaves out, always or when the cfg predicate holds (`omit_if(not(feature = "pullups"))`).
- `medium = "path::to::Medium"` argument of `ww_codegen!`, the type handlers get from `cx.medium()`, see
  `wire_weaver_core` changelog for the handler context.
- `#[ww_api_root]` to mark the API entry point, `#[ww_trait(gid)]` to give a trait a global id.
- `compact_version!()` creates a `CompactVersion` at compile time.
- `#[ww_trait]` is fully parsed at the call site, so errors show up earlier.
- Generated code carries source markers with correct spans, to navigate from generated code back to the definition.
- `introspect = "no_docs" | "with_docs"` argument generates `INTROSPECT_BYTES` with the `ww_self` serialized API.

### Fixes

- The doc trait declares the lifetime of a `keyed!` key that borrows (`keyed!(detector by DetectorName<'i>)`), which failed to compile (API-72).
- A global id error names the ledger where it now lives, ww_base's `ww_global/wire_weaver_gid.json`.
- `ww_codegen!` called from a `macro_rules!` no longer warns `unused import` on its `_SOURCE_MARKER` re-export.
- Drop the unused `relative-path` dependency (cargo-machete).
- `ww_codegen!` names types the API uses by their module path (API-46): a type in a `pub mod` of the API crate works
  without a root re-export, a type re-exported under another name works, a marker `units::Volt` next to an alias
  `Volt` is no longer taken for the alias, and `use .. as ..` imports in API crates are followed.

- `ww_codegen!` docs and the error for an unknown `client` value list the real flavors (`std_client`,
  `trait_client`, `raw`) instead of `full_client` / `full_client+usb` / `async_worked`.
- `#[ww_trait]` methods with a `MaxLen<&'i str, N>` (any const generic) argument compile: the helper aliases only
  take lifetimes.
- Correct span for `ww_impl!` of a trait in the same crate.

### Documentation

- Docs: product names written WireWeaver and ShrinkWrap in prose.

## 0.4.0 - 07 Jan 2026

### Features

- Property_model support with get_set and value_on_changed options.
- Method_model deferred passes seq number to method and uses Option<return ty> to determine whether to answer
  immediately or not.
- #[derive(ShrinkWrap)]
- Implement repr un enums.
- External types support in shrink_wrap attr.
- U1..=U63 support, #[fixed_size] and #[dynamic_size] attributes for derive_shrink_wrap attribute macro.
- #[owned = "feature"] attribute to generate TyOwned from Ty<'i> and serdes code for it.
- full_version!() proc macro that generates const FullVersion.
- ww_impl! proc macro that generates ww_trait server or client implementation in place.
- ww_trait support in separate files, multiple API levels.
- Convert ww_trait to const for ident collision checks and docs bypass.
- ww_trait: emit proper compiler error if lifetime on a referenced type is incorrect.
- Global trait addressing support
- Derive ShrinkWrap macro.

### Bug Fixes

- Collect methods and streams doc comments.
- Always add ww_repr in wire_weaver_api macro
- Do not handle repr in derive_shrink_wrap macro
- Warnings of unused attributes, when they are in fact used.
- full_version path.
- Generate no_alloc code only when lifetimes are present and not based on types used
- Make whole API level owned when no_alloc = false
- Referenced type lifetime check name collision
- Generate connect client methods only if async_worker+usb is used
