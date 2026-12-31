## Unreleased

### Features

- `mount::ApiTag`: which API a request into a mount slot was built for, the start of its hash (SRV-129).
- `full_enum`, also in the prelude: marks an enum that never needs another variant, with the reason (EVO-115).
- `type_bundle!(crate::path::Type)`, also in the prelude: the bundle of one struct or enum, all in-line (EVO-114).

### Documentation

- A comment on every cargo feature (`std`, `defmt`, `serde`).

### Fixes

- `api_error!`'s doc example compiles: the error enum borrowing a field names its lifetime (`SensorError<'i>`), with its owned type and a second, lifetime-free error enum showing the macro's other form.

### Breaking

- `MountPresence::Up` has a field `load`, a `LoadCount`: `None` where you build one, `..` where you match it (EVO-117).
- `Error<'i, E, D = Infallible>`: `D` is the device's detail type of common errors (SRV-98).
- Declares `rust-version = "1.99"`: cargo of an older Rust refuses the crate.
- The prelude has no `HasCommon` (STD-16); every API error enum declares `api_error!(XError)` so handlers can `?` it into `Error<'_, XError>`.

### Features

- Re-exports `chorus_bus`, also in `prelude` (CBUS-1).
- `Verbatim<T>` and `VerbatimOwned<T>`: a value kept as the bytes it was written with, read on demand (EVO-104).
- Feature `enumset`: `EnumSet<E>` in API types, through shrink_wrap's `enum_set` (INT-27).
- The prelude exports `moved_from`, the attribute naming where a struct or enum was before it moved (EVO-97).
- `snapshot_set!` (not in the prelude): the snapshots of the build's lock as a `ww_snapshots::Set` (EVO-90).
- The prelude has `wire_version!`: the crate's declared wire version, in place of a hand-written `VERSION` (EVO-91).
- The prelude's `source_bundle!` also gives `SOURCE_WIRE`, the crate's declared wire version, for a tape's `TypeRef::wire` (EVO-91).
- The prelude has `source_bundle!`: a crate's bundle made from its source, every definition in-line, with its API hash (EVO-89).
- The prelude has `own_snapshot!`: a crate's own saved snapshot as bundle bytes and API hash consts (EVO-86).
- `mount!(hub)` and `mounts!(ext)` in API traits, with `mount::MountPresence` and `mount::MountName` (SRV-76).
- `Totals<T>`, `TotalsSession` and `Accumulate` in the prelude (API-70): running totals a plain sink carries; a lost write loses nothing.
- `api_doc::Keys<E>`: the rustdoc marker of a keyed array's key companion (API-67).
- `Error<'i, E>` (STD-16): what a handler answers instead of a value, `Common(CommonError)` or `Api(E)`, with `From<CommonError>`; `api_error!(XError<'i>)` adds `From<XError>` for it in the error enum's crate (a blanket `From<E>` would overlap at `E = CommonError`). Both in the prelude. Generated servers take it from the next codegen on.
- New crate (API-68): the API crate prelude, free of the runtime. `ww_api::prelude` has the `#[ww_trait]`, `#[ww_api_root]`, `ww_impl!`, `ww_codegen!`, `full_version!` and `compact_version!` macros, `shrink_wrap` and its prelude, `ww_error` (`CommonError`, `HasCommon`, `CommonErrorOwned` with `std`) and `ww_version` (`FullVersion`); the crate root re-exports the same. An API crate depends on `ww_api` instead of `wire_weaver`: `use ww_api::prelude::*;`. Features `std`, `defmt` and `serde` forward to the re-exported crates.
