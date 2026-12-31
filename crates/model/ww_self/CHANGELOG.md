## Unreleased

### Fixes

- The default of a quantity's number is 0 as a `u8`, which every firmware reads, not an `i32` (INT-30).

### Features

- `ApiLevelOwned::item_named` finds an item by its name, or a renamed one by its oldest name (CLT-137).
- Exports `NumericValue`, the number `ValueOwned::Numeric` holds.
- `writer::ItemList::batched_stream` writes a batched stream into a model (SRV-124).
- `writer::write_bundle`: writes introspection data into a fixed buffer without a heap, with the feature `writer` (SRV-123).
- Model format 0.19.0: `BusApi::schedule` with `BusSchedule`; `bus_schedule::BusPlan` computes its slots (CBUS-23).
- `value_size`: the bytes a value of a type takes, fixed or at most, from the model alone (CBUS-23).
- Model format 0.18.0: `Meta::lifecycle`, `Meta::safe`, and the effect `unprotect` (API-85).
- `ApiBundleOwned::described_type`: the type a bundle of `ww_api::type_bundle!` describes (EVO-114).
- `left_out`: what a canonical bundle leaves out (catch-alls, markers), kept beside it in a `.leftout` file (EVO-111).
- Model format 0.17.0: `BusApi::liveliness` with `BusLiveliness`, the periods roles publish within (CBUS-10).
- `expr::to_expr_with` and `PrintHook`: a tool writes some values its own way (CLT-103).
- Model format 0.16.0: `Meta::staged`, `ApiItemOwned::is_staged`: a property whose writes wait for a commit (API-66).
- Putting back a device's skipped definitions looks names up without allocating; new `is_qualified_name`, `is_named` (EVO-80).
- `StreamFnRef::path_item_ty`: the type of a stream's item as a request by path gives it, a batch's entry (CLT-89).
- `short_name::check`, `ShortNameError`: the rules of a short name, `a-z0-9`, a letter first, 16 at most (API-81).
- `TypeOwned::is_lifetime_where` takes the structs and enums known to have no lifetime, whatever their fields (EVO-103).
- `ValueOwned::doc_message` renders a nested enum field by its own doc line (CLT-93).
- `type_signatures_by_reference`, `trait_signatures_by_reference`, `ByReference`: skipped definitions found by their signature (EVO-68).

### Fixes

- `ValueOwned::default` of a `Result` is `Ok` with its ok type's default, not an `Err` holding it (INT-20).
- `ValueOwned::default` of an `AnyQuantity` is 0 in `Ratio`, not an unnamed unit no reader takes (INT-21).
- `ValueOwned::default` of a quantity is an `i32` 0, `Ratio` by reference: its JSON reads back to the same bytes (INT-21).
- A skipped definition is found in its snapshot when only a dependency's snapshot there is of another revision (EVO-9).

### Documentation

- Crate-level docs and a comment on the `std` and `serde` features.

### Features

- Visitors and `canonical_order` walk `ApiBundle::detail`, right after the root (API-80).
- `series_shape` counts a bool as a number of one bit, so a series of bits has a channel per bool (API-71).
- `snapshot::encode_in_format` encodes a bundle as an older model format wrote it, to check a saved hash (EVO-87).
- `expr::parse_call` keeps a bracket that holds a key, not a number, as a key step of the path (CLT-72).
- `ApiBundle::visit_traits`, `TraitAt`, `TraitWalk`: find the traits of a borrowed model without `std` (SRV-82).
- Feature `hash`: `hash::api_hash` without `std`, so a firmware hashes a module's model (SRV-81).
- `mount::slot_level`, `PRESENCE`, `API` and `item_name`: the fixed level of a mount slot (SRV-76).
- `ApiBundleOwned::item_chain` and `trait_path`: the items a request path names, where a global path leads (SRV-46).

- `host::root()` and `host::HOME_ENV` (EVO-80): the host's root, `WIRE_WEAVER_HOME` or `~/.wire_weaver`; `definition_cache::default_dir` is under it.
- `Value::Opaque` (EVO-80): the dynamic decoder gives the payload of a value whose type has no definition on this host (`inline::skipped_reached`); the serializer refuses one.
- `definition_cache` refuses an entry over `ENTRY_BYTES_MAX` unread and a definition name that is not one (`is_plain_definition_name`) before it forms a path (EVO-80).
- `inline::find_type` and `find_trait`, the index of a named definition in a bundle, are public (EVO-80).
- `units::codec_light(def, raw, step)` (STD-112): the light a code of a codec with a transfer curve means, a `units::Light` with the curve's unit, scene or display, the exact value where it is a rational (`CurveDef::decode_exact`) and the float edge (`decode_f64`). The `std` feature turns on exact_units' `libm` (pure Rust) for it.

### Breaking

- `canonical_type_bytes` and `canonical_trait_bytes` are `canonical_type` and `canonical_trait`, returning a `Definition`; `definition_cache::store` takes it (EVO-111).
- `ApiBundle::bus` (`BusApi`, `BusGroup`, `BusSyncPoint`, `BusStagedItem`): a Chorus bus API; initializers set it `None`; model format 0.15.0 (CBUS-1).
- Model format 0.14.0: `ApiBundle` gains `short_name`, the device's short product name (API-81).
- Model 0.13.0: `Type::EnumSet` and `Value::EnumSet`, a set's mask; `enum_set` names its variants (INT-27).
- Model 0.12.0: `Type::Char` and `Value::Char`, `char` in the model; exhaustive matches need the arms (INT-26).
- Model 0.11.0: `Type::RawUnsized`, `Value::Raw`, `ApiBundle::detail`; exhaustive matches need the arms (SRV-98).
- Model format 0.10.0: `ApiBundle::moved_types` keeps the moves of types and markers (`MovedType`, `MovedFrom`); literals add `moved_types: None` (EVO-97).
- `TrackLayout::State` (API-74): a stream's state from each item on; model format 0.9.0. Tools matching layouts exhaustively, such as a recorder's mapping to tape tracks, add an arm.
- Model format 0.8.0: `ApiBundle::settings` holds a crate's settings groups (`SettingsGroup`), and trailing defaults are elided (EVO-87).
- `ApiItemKind::Mount` (SRV-76): a mount slot's declaration; model format 0.7.0, tools matching item kinds exhaustively add an arm.
- `Meta::track: Option<Track>` (`#[default = None]`, API-71): how a recorder lays a stream out; model format `VERSION` is 0.6.0. New `Track`, `TrackLayout`, `ApiBundleOwned::series_shape`.
- `Meta` is `elide_defaults` (SW-85): `effects` and `track` at their defaults take no bits. Signatures of items without effects change once.
- Snapshots of model format 0.5.0 with a meta without effects no longer match their hash: re-save them.
- `Meta::effects: Effects` (`#[default]`, API-58): what an item does; model format `VERSION` is 0.5.0. New `Effects` bitset and `ApiItemOwned::effects()`.
- Declares `rust-version = "1.99"`: cargo of an older Rust refuses the crate.
- `VERSION`, written as `ApiBundle::ww_self_version`, is the format of the API model, 0.4.0, no longer the crate version: it moves with every change of the model's shape (EVO-82). Bundles and snapshot files of format 0.3.0 are not read; re-save them.
- `COMMON_ERROR`, `TypeOwned::is_common_error` and `ValueOwned::common_error` are gone (STD-16): a common error is no type of the model. `errors::error_list_docs` takes the item's error type as an `Option`; new `errors::{COMMON_ENTRY, common_error_doc, common_error_names, error_list_allows_common}` from `ww_error::CommonError::DOCS`.
- `ApiItemKind::Keys { of, key, event_ty }` (API-67), the key companion of a resource array (`keyed!`): a match on `ApiItemKind` needs its arm. Bundles of APIs without `keyed!` don't change.
- `ApiItem::identity: Option<&str>` (`#[default = None]`, INT-17): the oldest name of a renamed resource's `#[moved_from]` chain; `ApiItemOwned::identity_name()` answers it or `ident`. Bundles without a renamed resource keep their bytes (every stdlib snapshot's hash is unchanged); struct literals add `identity: None`.
- Two signatures per definition (EVO-69): `signature::Signatures { shape, with_docs }`, the shape signature without docs (the definition's identity) and the signature with docs (the only one before). `trait_signature`/`type_signature`/`signature_of` are replaced by `trait_signatures`/`type_signatures`/`signatures_of`, which return both; use `.shape` where a definition is identified and `.with_docs` where the old value is meant. A `Skipped*` reference is `Signatures::reference`: shape then with-docs, 16 bytes, or the shape alone, 8 bytes, without docs (`drop_docs` cuts them); `Signatures::matches` reads either and an 8-byte reference saved before as a signature with docs (`Match::{Exact, DocsDiffer, Shape, No}`). New `shape_part`, `docs_part`. Wire: the references in introspection data and the API hashes change once.
- `inline` matches references by shape: a definition with other docs is put back and listed in `Inlined::docs_differ` (`DocsDiffer`), and `FromCache::snapshot_signature` is the host's shape signature. `definition_cache` names entries by the shape signature (the newest docs win), still finds an entry named by a signature with docs, and has `decode_with_signatures`; `decode` takes a reference.
- `CodecDef` has `codes` (every code its `Raw` holds) and `nominal` (exact_units NUM-8, LVL-10), and `CodecShape`'s parameterless `Power`/`PiecewisePower`/`Exp` are gone, replaced by `Offset { zero }` and `MantissaExponent { .. }` (wire change EVO-55): a `MarkerDef::Codec`'s bytes change again. `units::codec_def` leaves `curve` out even though the walker now reads it (STD-111): `decode`/`encode`/`is_spare` don't need a curve, so this is not a wire change by itself; a struct literal of `CodecDefOwned` adds `codes`, `nominal: None` and `curve: None` (or the real values the walker parsed).
- `MarkerDef::Curve(exact_units::codec::CurveDef)` and `MarkerDef::Transfer` are appended after `Finite` (STD-112, EVO-63): a transfer curve marker (`video::Pq`) and exact_units' generic `codec::Transfer<Q, C>`. `units::codec_of` puts a `Transfer` instance together (`Q`'s `CodecDef` with `curve` set to `C`'s, refusing a `Q` that isn't an `Offset` codec or has a curve of its own), and the new `units::curve_of` reads a curve marker. An exhaustive `match` over `MarkerDef` adds both.
- A codec's spare codes (exact_units codec-niche, EVO-49): `CodecDef` has `spare`, the codes that mean no value (`CodeSpan { low, high }`), so a `MarkerDef::Codec`'s bytes change. `units::codec_decode` answers `Result<Option<i128>>`, `None` for a spare code as `CodecDef::decode` does; callers that took the number add a `?` or match the `None`. New `units::codec_is_spare`. `units::check_wrapper` refuses a spare code in a `Coded` on decode and encode: `127 is a spare code of MuLawSingleZero, no value (..)`.
- `MarkerDef::Finite` is appended (exact_units NUM-20, STD-104), and `units::NumBounds` has a `finite` field: refuses ±∞ on decode and encode, with its own message. Struct literals of `NumBounds` add `finite: false` (or `..Default::default()`).
- `MarkerDef::Codec(exact_units::codec::CodecDef)` is appended (LVL-6, STD-109), and `units::Wrapper` has a `Coded { codec, value, storage }` variant: a `match` over `Wrapper` adds it.
- References of origins in the model (exact_units PT-4, STD-108, wire change EVO-48): `OriginDef::reference` is a `ReferenceDef { id, name, how }` instead of a `MarkerId`, with `ReferenceHow` (`Exact`, `RunTime`, `TimeScale(TimeScaleDef { counting: TimeCounting, zero: TimeZero })`); `MarkerDef::Reference(ReferenceDef)` is appended. `units::unit_zero()` returns a `ReferenceDefOwned`. Code reading `origin.reference` as a `MarkerId` reads `origin.reference.id`.
- `units::Wrapper` gets a new variant, `Point { origin, coord }` (CLT-65): `Point<O, F>`'s two arguments, `O`'s
  marker and `F` (a `Fixed`). An exhaustive `match` on `Wrapper` gains an arm; `Wrapper::name()` answers `"Point"`
  for it and `bounds_ty()` `None` (as for `Seq` and `Coded`, a `Point`'s bounds are its `coord`'s own).
  `Wrapper::storage_ty()` (LVL-6, STD-109) becomes `Option<&TypeOwned>` for the same reason (`None` for a
  `Point`, whose storage is a level deeper, in `coord`); it has no caller yet, so this is not a wire change.
- Systems of units in the model (exact_units UNIT-9, EVO-47): `MarkerDef::System(exact_units::SystemDef)` is appended (base symbols, what the system sets to 1, the rule per SI base, the rows by quantity); a `Dim` starts with its system's `MarkerId`. `MarkerDefOwned::system_ref` names the system other than SI a unit or quantity counts in and `system_def` the definition; `units::system_of` and `units::system_type_idx` find it, and a bundle keeps it (on the device and when a client puts skipped definitions back) as it keeps a named quantity. `std` turns on `exact_units/systems`, so a host knows Natural and Gaussian by id.
- Quantity specs in the model (exact_units UNIT-8, EVO-45): `MarkerDef::Quantity(exact_units::QuantityDef)` is appended (a quantity of ISO 80000's tree: id, parent by id, dimension, `is_kind`, character) and `MarkerDef::Of` (`units::Of<Q, U>`) takes `Phase`'s place, `Phase<A>` being `Of<PhaseAngle, A>`. `units::UnitKind` is replaced by `units::QuantityExprOwned` (`Spec(MarkerIdOwned)`, `RatioOf`, `Derived`; an open root is always `Derived`), `CanonicalUnit::kind` by `CanonicalUnit::quantity`, and `CanonicalUnit::factor_to(other, table)` takes the `UnitTable` the quantities resolve through (usually the bundle) and follows exact_units' conversion rule: a height converts to a length, not to a width. New: `units::quantity_of`, `units::quantity_type_idx`, `MarkerDefOwned::quantity_def` and `quantity_ref`; `ApiBundleOwned`'s `UnitTable::quantity` finds a bundle's quantities; putting skipped definitions back (`inline`) brings the quantities a marker names by id along.
- `MarkerDef::Base(exact_units::UnitDef)`, appended (exact_units UNIT-10): a unit that is a distinguished base of its own (a `unit!` line with `base`: `Radian`, `Neper`, `Bit`, `Sample`, a crate's `Pixel`); its `BaseDef` is `{ id: def.id }`. `MarkerDefOwned::unit_def` and `units::def_id` answer for it as for `Unit`; a `match` on `MarkerDef` adds the arm.
- `units` works on `exact_units`' new `Dim` (UNIT-10, EVO-44): `CanonicalUnit`'s dimension combines with `DimOwned::checked_mul` / `checked_div` / `checked_sqrt`, a root of an odd count of halves is refused, and `Angle<U>` and `Phase<U>` check a plane angle by dividing by `Radian`'s dimension.
- A unit's definition is `exact_units`' own `UnitDef` with its identity (STD-106, exact_units UNIT-7): `MarkerDef::Unit(exact_units::UnitDef)` replaces `Unit(UnitDef)`, `ConventionalUnit(ConventionalUnitDef)` and `KindUnit(KindUnitDef)`, which were one record split three ways; the kind is `UnitDef::quantity`, the source of a conventional value `UnitDef::provenance`, the factor `UnitDef::scale` (was `magnitude`), the symbol `UnitDef::names.symbol`, and `UnitDef::id` is an `exact_units::MarkerId { crate_name, name }`: the declaring crate as Rust names it and the marker's ident. `ww_self::UnitDef`, `ConventionalUnitDef`, `KindUnitDef` and `MarkerRef` are gone. `ScaleDef` and `OriginDef` gain `id: MarkerId`; `OriginDef::unit` is a named unit's `exact_units::UnitDef` and `OriginDef::reference` a `MarkerId` (`exact_units::UnitZero` for the unit's own zero, was `None`). The variants after `Saturating` moved down two places: bundle bytes, snapshot hashes and the corpus cases `model.marker_def.*` change (EVO-35). `MarkerDefOwned::kind()` and `provenance()` are gone, read them from `unit_def()`. `units::UnitPower` holds the unit's `def` instead of its `symbol`; new `CanonicalUnit::named()`, `units::marker_id_of`, `unit_zero`, `def_id` and `check_marker_ids` (refuses two different definitions under one identity).
* `since` of `ApiItem`, `Field` and `Variant` is `Option<WireVersion>` instead of `Option<VersionTriplet>` (EVO-24): `#[since]` names the wire revision that added an item, `w2.1`. Two nibbles instead of three on the wire, so the bytes and signatures of definitions with a marker change (`ww_board_info`'s `BoardInfo` and `RevisionSource`); snapshots of older versions were rewritten (`0.N.0` became `w1.(N-1)`) and re-hashed. Code reading `since.major` / `.minor` / `.patch` reads `.line` / `.revision`.
* `ApiBundle::wire: Option<WireVersion>` (`#[default = None]`, EVO-24): the API root's `#[ww_api_root(wire = ..)]`. `None` for a bundle of a `#[ww_trait]` crate and in one saved before; an older reader skips it, bundle bytes of bundles without it are unchanged. Struct literals of `ApiBundleOwned` add `wire`.
* `units::NumBounds` has a field `nan: bool` (STD-105, exact_units NUM-19): `contains` and `check_wrapper` refuse NaN for every bound but `MaybeNan`, `Unbounded` included, so decoding or encoding a NaN in a NaN-free float `Fixed` is an error (`NaN is no value of ..: only a MaybeNan float holds NaN`). Code building a `NumBounds` with a struct literal adds `nan: false`.
* `Argument` gets `default: Option<&str>` (`#[default = None]`) and `flatten: bool` (`#[default = false]`), EVO-22: the Rust expression a device reads for an argument a client leaves out, and whether the argument's struct is the arguments struct itself. The bytes of every `Argument` change (an appended field always adds a byte after `ty`, measured), so introspection data, bundle bytes, snapshot hashes and the signature of every trait with a method or stream function change; devices and hosts are rebuilt together (wire_weaver is listed in no deployment). Struct literals of `ArgumentOwned` add both fields, or use `ArgumentOwned::new(ident, ty, default, flatten)`.
* `units::CanonicalUnit` has a `kind: units::UnitKind` (`Plain`, `Named`, `RatioOf(DimOwned)`, STD-68), worked out by `exact_units`' rules (`Kind::mul` / `div`): `Per<Volt, Volt>` is a ratio of voltage, `Per<Volt, Ampere>` plain, `Ohm` a resistance. `==` and `factor_to` need the same kind, so a voltage gain no longer converts to a ratio, nor V/A to Ω. Struct literals of `CanonicalUnit` add `kind`.
* `ItemStruct::transparent` (DER-18) and the new marker definition (INT-13) are one appended field, `extra: Option<RefBox<ItemStructExtra>>` (`Option<Box<ItemStructExtraOwned>>` owned, `#[default = None]`), with `struct ItemStructExtra { transparent: bool, marker: Option<MarkerDef> }`: a plain struct writes the single 0 bit it wrote before either existed, so its bytes and its signature stay as they were (a fifth flag after `sparse`, `path`, `instance_of` and `transparent` spilled into a new nibble and moved every struct's signature, breaking deployed devices that refer to stdlib definitions by signature). Read through `ItemStructOwned::is_transparent()` and `ItemStructOwned::marker()`, build with `ItemStructOwned::extra_of(transparent, marker)`; users of `.transparent` switch to `is_transparent()`, struct literals of `ItemStructOwned` set `extra: None` instead of `transparent: false`. Properties a struct gets later go into `ItemStructExtra`. Signatures leave the marker definition out (like `ItemEnum::future_version`): `ww_si::Second` and every trait using it keep their signature. A test pins a plain struct's signature.
* `ItemStructExtra::marker` (INT-13): what a unit, scale or bounds marker means, so a client knows the units of any crate without a built-in table. New `enum MarkerDef { Unit(UnitDef), Scale(ScaleDef), Per, Times, Sqrt, Pow10, Pow2, Rational, FullScale, FullScaleMax, Unbounded, Range, RangeU64, RangeDec }` (evolvable, `ww_repr = unib32`), `struct UnitDef { symbol, dim: exact_units::Dim, magnitude: exact_units::Magnitude }` and `struct ScaleDef { symbol, magnitude }`: the exact definition, the same bytes for equal ones. An older reader skips the appended field; bundle bytes and snapshot hashes change (snapshots saved again). `ww_self` depends on `exact_units` (feature `shrink_wrap`).
* `MarkerDef::Origin(OriginDef)` and `MarkerDef::Angle`, appended (INT-13, STD-64): the origin of `Point`s, `struct OriginDef { unit: UnitDef, symbol, reference: Option<MarkerRef>, offset: exact_units::Offset, modulus: Option<Magnitude>, step: Magnitude, shown: Offset }` (all of `exact_units::OriginDef`, an origin declared `above` another written out whole) and `struct MarkerRef { crate_id, name }`. `units::origin_of(ty, bundle)` resolves the `O` of a `Point<O, F>`, `Angle<U>` with its turn in `U`; `units::marker_name_of`.
* `MarkerDef::Wrapping` and `MarkerDef::Saturating`, appended after `Angle` (STD-63, INT-13): the bounds markers whose arithmetic wraps modulo 2^bits of the storage (`Bam16`, `Bam32`) or stops at its ends (`Q15`, `Q31`, `UQ16_16`).
* `ItemEnum` gets `future_version: Option<FutureVersion>` (`#[default = None]`, EVO-10), new `enum FutureVersion { Off, Variant { ident } }`: whether a reader gets a variant from a newer version as the enum's `#[future_version]` catch-all (SW-47), so the evolution checker and the client's compat check know whether an appended variant is compatible. `None` in a model saved before EVO-10 (treated as no catch-all by the checker). Left out of signatures, so definitions saved before keep theirs. The dynamic decoder (`Value`) reads a newer variant of an enum with `Variant` as `<unknown N>` (also for `sized` / `self_describing` enums with a written catch-all, as the derive does), fails with `Off`, and keeps reading an `Unsized` enum leniently with `None`. Struct literals of `ItemEnumOwned` need the new field.
* `Type::Delta`, `Type::DeltaOfDelta` and `Type::XorFloat` are removed (shrink_wrap dropped the types, SW-31/SW-32
  are `Series` codecs now): an API with such a field describes it as `Type::Series` of the number. The variants after
  them (`Instance`, `Param`, `Series`) move down by three discriminants, so introspection data written before can't be
  read by this version and the other way round (devices and hosts are rebuilt together); snapshots of
  `ww_logic_analyzer` and `ww_signal_generator` saved again.
* `ApiItemKind::Property` gets `batched: Option<Batching>` (`#[default = None]`, API-39, `ro+observe+batched`): a
  host may observe every sample of the property, in batches, and its observe slot is a `Batched<T>`. `Batching`
  gets `SharedClock` (API-49), the form of properties: the samples of a level share the `sample_times` of its
  update; a stream with it is malformed (`StreamFnRef::wire_item_ty` errors). Struct literals of
  `ApiItemKindOwned::Property` need the new field.
* `ApiItemKind::StreamFn` gets `batched: Option<Batching>` (`#[default = None]`, API-41), `enum Batching { Timed,
  Untimed }`: a batched stream's events carry one `Series<Timed<T>>` (`Series<T>` untimed) each. A plain batched
  `stream!` is a `StreamFn`. `StreamFnRef::batched`. API hashes of APIs with streams change; struct literals of
  `ApiItemKindOwned::StreamFn` need the new field.

* `ApiItemKind::StreamFn` gets `batch_item_ty: Option<Type>` (`#[default = None]`, API-41): `Timed<T>` isn't named
  anywhere `ty` alone would reach, so a dynamic decoder (the `ww` CLI, Python) couldn't otherwise find its
  definition to decode a batched timed stream's `Series<Timed<T>>` events. `None` for `Batching::Untimed` (its wire
  item is `Series<T>`, already `ty`, no extra bytes) and for a stream that isn't batched. `StreamFnRef::batch_item_ty`
  / `StreamFnRef::wire_item_ty()` (what one event actually carries). `Timed`'s own definition is a known type from
  the `ww_si` snapshot, so a device only adds one `Instance` reference per batched timed stream (a handful of
  bytes), not `Timed`'s fields.

* `ItemStruct::instance_of` / `ItemEnum::instance_of` (`#[default = None]`, `InstanceOf { type_idx, args }`, CLT-31):
  the generic definition and arguments a concrete definition was made from, set by `generics::instantiate` (and
  `substitute`), so a dynamic client can tell a value of `Quantity<units::Volt>` from its concrete `Quantity<Volt>`.
  Host-derived: always `None` in a bundle from a device or a file, `generics::prepare` rejects one that carries it;
  `validate` checks it as a use of the generic definition, signatures clear it, the visitors walk its arguments. Its
  `None` flag is still written (under a bit per definition), so every signature and API hash changes once and the
  snapshots are saved again. Struct literals of `ItemStructOwned` / `ItemEnumOwned` need the new field
  (`instance_of: None`).
* `ItemStruct::path` / `ItemEnum::path` (`#[default = None]`, API-46): the modules from the crate root to where
  other crates name the definition (`Some(["units"])` for `ww_si::units::Volt`, `None` at the root). A definition's
  identity in its crate is its path and name, `qualified_name()` (`units::Volt`, also the free `qualified_name`):
  `SkippedFullVersion::type_name` holds it, and signature resolution, `inline_skipped*` and the definition cache look
  definitions up by it (cache file names write `::` as `.`). The path is part of signatures, so every signature and
  the introspection bytes change (snapshots are saved again); struct literals of `ItemStructOwned` /
  `ItemEnumOwned` need the new field.
* `Type::Series(RefBox<Type>)` appended (SW-60, CLT-29): `Series<'i, T>` / `SeriesOwned<T>` in APIs, and
  `Field::series_opaque` (`#[default = false]`) for a field marked `#[series(opaque)]`. Exhaustive matches on
  `Type`/`TypeOwned` need a new arm, struct literals of `FieldOwned` the new field (`false`); the introspection
  format changes with them (snapshots are saved again). `ValueOwned::des_shrink_wrap_dyn` reads a `Series` as a
  `Vec` of its items, by the rules of the generated decoder (column by column, restarts, evolution, opaque fields);
  `ValueOwned::des_series_columns_dyn` gives the columns themselves (`DecodedSeries`, `SeriesColumn`), without items:
  an enum's column lists the variants with items only (`VariantColumns::variant_idx` is the position in the
  definition), so a wide enum from a device costs the items, not fields x variants, and the restarts of a struct's
  fields are kept as it goes, not re-walked per field.
  Writing a `Series` from a dynamic value is not supported yet (an error).
* The dynamic decoder bounds memory, not only values: a decode takes at most 64 MiB
  (`DECODE_MAX_BYTES`), each value its `size_of`, strings and names their bytes; a larger value is an error. Before,
  64 KB of data could become 4 M values (about 400 MB).
* Self-referential types (API-44): `generics::validate` (and `prepare`) accepts definitions that refer to themselves,
  directly or through others, when none of them has parameters and every cycle goes through a `Box`, a `Vec` or a
  `Series`; a cycle through a generic definition, or one with none of these on it (`struct S { s: Option<S> }`), is
  an error. Walks over types stop at a definition they are already in: `is_lifetime`, `human_definition` (names it
  inside itself), `ValueOwned::default` (the first enum variant that doesn't contain the enum; a type each value of which
  contains another one is an error). Values of such types decode as deep as their bytes say, bounded by the new
  public `MAX_DECODE_DEPTH` (288 nested calls, about 70 levels of a recursive value, at most about 1.25 MiB of
  stack in a debug build), up from 200. The decoder's stack frames are smaller.

* Generic types (API-43), 0.3.0: `ItemStruct` and `ItemEnum` have `generics` (type and const parameters,
  `GenericParam` / `GenericParamKind`); a generic definition's fields use `Type::Param(idx)` and `Length::Param(idx)`,
  a use is `Type::Instance { type_idx, args }` with `GenericArg::{Type, Const, ConstParam}`. `Type::Array::len` and
  `Type::MaxLen::max_len` are a `Length` (`Fixed(n)` or `Param(idx)`; `Length::fixed()` for the number). The
  introspection format changes with it: a host and a device must be built with the same ww_self (an older host can't
  read a newer device's data and the reverse), and every type and trait signature changes, so snapshots and the
  definition cache from an older ww_self don't match (snapshots are saved again).
* Dynamic code works on concrete types: `generics::prepare(&mut bundle)` (validate, instantiate, validate again)
  replaces every instance with a concrete definition (`Timed<Ampere>`); decoding, encoding and defaults of an
  instance or parameter are an error otherwise.

* `ApiItemKind::PositionedStream` is replaced by `StreamFn { ty, delivery, args, return_ty }` (API-31): a stream
  function, `#[stream(T, kind)] fn name(args) -> R` or `#[counted]` / `#[reliable] stream!`. `Delivery` gets
  `Plain` as its first variant. A plain `stream!` stays `Stream { is_up: true }` with its bytes.
  `ApiItemKindOwned::as_stream_fn()` sees every stream (device to host) as a stream function (`StreamFnRef`),
  `delivery()` returns `Plain` for plain streams.
* `Type::Delta`, `Type::DeltaOfDelta` and `Type::XorFloat` appended (SW-50), each with the `NumericBaseType` of
  its elements: the compressed sequences of shrink_wrap (SW-31, SW-32) in APIs. Exhaustive matches on
  `Type`/`TypeOwned` need new arms; introspection data of an API that uses them can't be read by an older ww_self.
  `ValueOwned` reads and writes them as a `Vec` of numbers, with the codecs of shrink_wrap (any integer variant in
  range of the element type is accepted).
* `ApiItemKind::PositionedStream { ty, delivery: Delivery }` appended (API-30): a counted or reliable stream,
  `Delivery::{Counted, Reliable}`. Exhaustive matches on `ApiItemKind` need a new arm; plain streams stay `Stream` and
  keep their bytes. `ApiItemKindOwned::as_stream()` treats it as a stream, `delivery()` tells which kind.
* Per-method error lists (API-32): `ApiItemKind::Method` gets `errors: Option<RefVec<ErrorVariant>>`
  (`#[default = None]`, older bundles and snapshots read as before), the `#[errors(..)]` list of the method's trait,
  each entry a variant of its error enum with, for `Common(InUse, Refused)`, the variants of the enum it holds. Rust
  code matching `Method { args, return_ty }` needs `..`, struct literals the new field (`None`). The `errors` module
  has what tools share: `fmt_error_list()` (as written), `error_list_docs()` (each entry with its variant's doc line),
  `error_list_contains()` (whether a dynamic error value is in a list), `error_value_name()`, `method_err_ty()` and
  `ApiItemKindOwned::error_list()`.
* Error lists of stream functions and properties (API-32): `ApiItemKind::StreamFn` and `ApiItemKind::Property` get
  `errors: Option<RefVec<ErrorVariant>>` too (`#[default = None]`, older bundles read as before); a stream function's
  list is about the `Err` of `return_ty`, a property's about `write_err_ty`. Rust code matching these variants without
  `..` needs it, struct literals the new field (`None`); `StreamFnRef` gets `errors`. `ApiItemKindOwned::error_list()`
  returns the lists of all three, new `ApiItemKindOwned::err_ty()` the error type a list is about.
* Optional items (API-16): `ApiItemKind::Trait` gets `omitted: Option<RefVec<UNib32>>`, `ApiItem` gets
  `optional: Option<Optional>` and `ApiBundle` gets `root_omitted`, all `#[default = None]`, so older bundles and
  snapshots read as before. Rust code matching `Trait { trait_idx }` needs `..`, struct literals of `ApiItemOwned`,
  `ApiBundleOwned` and `ApiItemKindOwned::Trait` the new fields (`None`).
* `Type::MaxLen { max_len, ty }` appended (SW-19): a list or string with a maximum length, same bytes as `ty`.
  Exhaustive matches on `Type`/`TypeOwned` need a new arm; introspection data of an API that uses `MaxLen` can't be
  read by an older ww_self. `TypeOwned::max_len()` returns the bound, `is_byte_slice()` looks through it, and
  `ValueOwned` serialization and deserialization fail on a value longer than the bound.
* `PropertyAccess` and `Repr` are `self_describing` instead of `sized`: their variants differ in size, which a `sized`
  enum can no longer have (SW-35). Same bytes, only `ELEMENT_SIZE` and the type signatures change.
* `TypeOwned::is_unsized()` now means `ElementSize::Unsized` (its size is recorded in the FIFO of sizes at the back of
  the buffer when written as a field): true only for Unsized structs and enums and `Box`. It was also true for
  strings, and for arrays, tuples, `Option` and `Result` containing Unsized types, whose size is never written.
* `ww_self::visitor` replaced by `ww_self::visit` (read-only `Visit<'ast>`) and `ww_self::visit_mut` (`VisitMut`),
  in the style of `syn::visit`. Each hook's default implementation calls the free function of the same name, so an
  override chooses whether to descend. Migration: `visitor::visit_api_bundle_mut(&mut b, &mut v)` →
  `v.visit_api_bundle(&mut b)`; `visit_doc` → `visit_docs`; `visit_method`/`visit_property`/`visit_stream` →
  match on the node in `visit_api_item_kind`; `visit_level`/`visit_item` → `visit_api_level`/`visit_api_item`.
* `VERSION` (stored in `ApiBundle::ww_self_version`) follows the crate version, it was a fixed `0.1.1`, so saved
  bundles and introspection data record the format they were written in. It is part of the API hash, which changes
  for every API.
* Trait and type signatures no longer depend on `VERSION` (the canonical bundle carries `0.0.0`), so a device and a
  host built with different ww_self versions agree on them. All signatures change once, saved snapshots have to be
  re-saved (`just save-snapshots --force`).
* `ItemStruct` gets `sparse: bool` (`#[default = false]`) and `Field` gets `slot: Option<UNib32>`
  (`#[default = None]`) (TOOL-11): a `#[derive_shrink_wrap(sparse, ..)]` struct (DER-13) is no longer described as a
  plain struct of `Option`s, so a dynamic decoder knows to read it as an `OptionAnyVec` instead of sequential
  fields. `slot` is the field's `#[slot = N]`, or the previous field's slot + 1 (0 for the first), mirroring
  `shrink_wrap_derive`. Struct literals of `ItemStructOwned`/`FieldOwned` need the new fields, every signature
  changes once (saved snapshots re-saved with `just save-snapshots`).
* `ApiBundle::ext_wire: Option<RefVec<Option<WireVersion>>>` (`#[default = None]`, EVO-26), appended: the wire version of each crate in `ext_crates`, by the same index, what `#[since]` in that crate names. `ApiBundleOwned::crate_wire(idx)` reads it (crate 0 falls back to `wire`), `set_crate_wire` writes it; `inline` carries it along with the crates it copies. `wire` is now the wire version of crate 0 in any bundle (a crate snapshot of a `#[ww_trait]` crate too). An older reader skips the field; bundle bytes and snapshot hashes change (snapshots saved again). Definition signatures don't: `signature` now hashes a frozen copy of the bundle as it was before (`CanonicalBundle`, up to `wire`), so a field appended to `ApiBundle` never moves a signature again. Struct literals of `ApiBundleOwned` add `ext_wire`.

### Features

- `keys::item_name`: the names of a key companion's fixed items (STD-125).
- `keys::keys_level` (API-67) builds a `Keys` item's level, `index_of`, `ro key[]` and the `keys` stream of `ww_keyed::KeyEvent`, for every consumer; `keys::index_ty`, `keys::is_keyable`, `NumericAnyTypeOwned` re-exported.
- `order::canonical_order` (EVO-75): renumbers a bundle's types, traits and crates in an order that depends only on its definitions (first use from the root, then by crate and path), so two bundles of the same definitions compare equal wherever the source declared them. A crate snapshot's root items (its trait list) are sorted by name; an API root keeps its items and ids.
- `inline::inline_skipped_by_signature` puts skipped definitions back with any lookup by signature (`inline::BySignature`), not only the definition cache in a directory, for the superseded definitions of embedded snapshots (EVO-68). `definition_cache::file_name` and `definition_cache::decode` give an entry's file name and read its bytes, checked against the signature, without a directory.
- `StreamFnRef::batch_time_ty()` (API-61): the time point of a timed batched stream, the second argument of its `Timed<T, Tm>` `batch_item_ty`.
- `units::codec_of`, `codec_decode` and `codec_encode` run a codec's definition from the model without the `Codec` trait (`CodecDef::decode` / `encode`); `Wrapper::storage_ty` (STD-109).
- `units::reference_of` (a reference marker's definition), `units::reference_conversion` (why points of two references don't convert: a zero known only at run time, a clock sync, a leap-second table), `ReferenceDefOwned::short_name`, `Display` for `ReferenceDefOwned` and `ReferenceHow`, `From<&exact_units::ReferenceDef>` (STD-108).
- `ApiBundleOwned` is an `exact_units::UnitTable` (STD-107, CLT-66): the definition of every unit marker the bundle carries, by its `MarkerId`, so an `SIExpr::Ref` a device sends resolves through the bundle alone.
* `MarkerDef::MaybeNan` (STD-105): exact_units' bound of a float `Fixed` that may hold NaN, appended; a reader from before it gets `Unknown`. `expr` writes NaN and ±∞ as `f32::NAN`, `f32::INFINITY`, `-f64::INFINITY` (they had no literal and failed) and reads them back; `expr::float_value` reads a float expression.
* Arguments as args struct fields (EVO-22): `ArgumentOwned::default()`, `is_flatten()` and `as_fields(args, bundle)` (a `#[flatten]` argument gives its struct's fields, defaults parsed as values); `ValueOwned::ser_args_dyn` / `des_args_dyn` write and read arguments as the generated code does (trailing defaults left out, a missing trailing argument read as its default), `value::check_args_count` says "takes N to M arguments" naming the first argument without a default; `explain::explain_args` explains a method's argument bytes. `signature::includes(owner, field)` tells whether a model field is part of signatures.
* `compressed` module (INT-16, feature `std`): compressed introspection data, `compress` (build time, with `ww_lz4`'s encoder), `decompress`, `is_compressed` and `bundle_bytes` (decompressed when compressed, as is when it starts with `MAGIC`, `Error::UnknownFormat` otherwise) with `compressed::Error`. Layout: `WWz4` magic, the decompressed length, then length-prefixed LZ4 blocks that may refer back into the ones before (`MAGIC`, `CHUNK`, `MAX_LEN`). `ww_self` depends on `ww_lz4` with `std`; nothing changes without it.
* `units::scale_symbol_of` (a scale marker's symbol, `Ki`, empty for `Pow2<E>` and other unnamed scales), `units::storage_of` (a wrapper's number type), `expr::int_value` (an integer as a number of a given type, range checked) and `expr::base_name` (`u32`, `ub4`) are public, for clients converting into `exact_units` wrappers (CLT-54).
* `FutureVersion::Variant::bits: Option<u8>` (`#[default = None]`, DER-25): the width of a written `#[future_version]` variant's field when narrower than `u32` (`Unknown(u16)`), `None` for `u32` and in models written before, whose bytes don't change. The dynamic reader fails on a discriminant beyond it, as the derive does.
* The dynamic encoder writes a value `<unknown N>` (as the dynamic decoder reads an enum's `#[future_version]` catch-all) back as the bare tag `N`, the bytes the derive writes for `Unknown(N)` (DER-25): a client passes a scale of a newer version (`exact_units::Prefix::Unknown`) on unchanged instead of failing.
* `MarkerDef::ConventionalUnit(ConventionalUnitDef { unit: UnitDef, source, year })`, appended after `Saturating` (STD-72): a unit fixed by a physical property, whose `magnitude` is the value a source prints (`source: "NIST SP 811", year: 2008` for inHg at 32 °F), not its definition. A variant of its own, so a defined unit's `UnitDef` keeps its bytes; a reader from before it reads `Unknown(17)`, a marker it can't convert. `MarkerDefOwned::unit_def()` (the `UnitDef` of either unit variant) and `MarkerDefOwned::provenance()` (`Conventional` or `Defined`).
* `MarkerDef::KindUnit(KindUnitDef { unit: UnitDef, kind })`, appended after `ConventionalUnit` (STD-68): a unit of a kind of quantity of its own (`kind "resistance"` on a `unit!` line: `exact_units`' `Ohm`, `Siemens`), which doesn't convert to or from another unit of its dimension (`Per<Volt, Ampere>`). A variant of its own, so a plain unit's bytes don't change; a reader from before it gets `Unknown` and treats the marker as one it can't convert. `MarkerDefOwned::kind()`, `unit_def()` also for it. Conformance case `model.marker_def.unit_kind`.
* `MarkerDef::Product` and `MarkerDef::Quotient`, appended after `KindUnit` (STD-83): `exact_units`' `prefix::Product<A, B>` and `prefix::Quotient<A, B>`, the scale of `Fixed * Fixed` and `Fixed / Fixed`. `units::scale_of` works out their factor as `A · B` and `A / B` of the two scales, exactly (`Product<Milli, Milli>` is 10⁻⁶, `Quotient<Milli, Micro>` 10³), an error where it doesn't fit a `Magnitude`. Existing bytes don't change; a reader from before gets `Unknown` and treats such a scale as a marker it can't convert. A wire-compatible addition (the patch position by `docs/evolution/crate_layers.md`), but a Rust `match` over `MarkerDef` without `_` adds the two arms; `ww_self` is already at 0.3.0 for this release, so no further bump. Conformance cases `model.marker_def.product` and `model.marker_def.quotient`.
* `MarkerDef::Phase`, appended after `Quotient` (STD-100, found moving `exact_units` to its level-rates main): `exact_units`' `units::Phase<A>`, a phase angle, the unit `A` (rad¹, plain) under the kind `phase angle` so it doesn't convert to `A` itself. `units::unit_in` resolves it from its one generic argument like `Per`/`Times`/`Sqrt`. Existing bytes don't change; a reader from before gets `Unknown`.

* `units::wrapper_of` / `wrapper_of_struct` (CLT-54): the `exact_units` number wrapper a type is (`enum Wrapper { Fixed, Index, IndexFrom1, Seq }` with its type arguments); `units::bounds_of` resolves a bounds marker (`Unbounded`, `Wrapping`, `Saturating`, `Range`, `RangeU64`, `RangeDec`) to `NumBounds { min, max: Option<Bound> }`. The dynamic decoder and encoder (`Value`, so also `explain` and Python) check a wrapper's rules as the derive does: a `Fixed`, `Index` or `IndexFrom1` outside its bounds, or an `IndexFrom1` of 0, doesn't decode or encode (`units::check_wrapper`).
- New `units` module (std, INT-13): `unit_of(ty, bundle)` resolves a unit type through the bundle's marker definitions (named units, `Per`, `Times`, `Sqrt`) to a `CanonicalUnit`: the sorted product of the named units in it (`MarkerName` crate + qualified name, powers doubled for roots), its `dim` and exact `magnitude`; equal when the same units to the same powers (F#-style), `factor_to` converts between units of one dimension, `Display` writes `m·s⁻¹`, `(rad/s)⁻¹·N·m`. `scale_of(ty, bundle)` gives the exact factor of a scale marker (named, `Pow10`, `Pow2`, `Rational`, `FullScale`, `FullScaleMax`).
- `ItemStruct::transparent` (`#[default = false]`, appended, DER-18; now `ItemStructExtra::transparent`, see above): the struct is its one field on the wire (`#[derive_shrink_wrap(transparent)]`), with that field's size class and Series columns; `size` is `UnsizedFinalStructure`, which a reader without the flag decodes to the same bytes inside a parent (only a top-level value of a transparent wrapper around an `Unsized` type differs for it). `ItemStructOwned::transparent_field()`; `TypeOwned::is_unsized`, the dynamic value decoder and encoder (`ValueOwned`) and the dynamic Series reader and writer go through the field. Struct literals of `ItemStructOwned` need the new field.
- `snapshot` module: `encode` / `decode` a saved `ApiBundleOwned` as shrink_wrap bytes, `sha256_hex`, and the `// shrink_wrap sha256: ` header line (`hash_line`, `saved_hash`) that RON snapshots carry so a build can prove the RON round trip lossless.
- `ww_self::Meta` (SRV-34): typed attributes beyond the wire contract, on `ApiItem::meta` and `ApiLevel::meta` (both `#[default = None]`): `claim: Option<ClaimMode>` (`Exclusive`, `Shared`, `Observe`), `shares: Vec<Shares { index, pins, peripherals }>`, `labels: Vec<String>`; `ApiItemOwned::claim_mode(&bundle)` (the `ww_impl!`'s own claim, else its trait's), `ApiItemOwned::label(index)`, `ClaimMode::name`. Their `None` flags are written, so every signature and API hash changes once and the snapshots are saved again; struct literals of `ApiItemOwned` and `ApiLevelOwned` need `meta: None`.
- `ApiLevel::compact_id` (`#[default = None]`, API-20): the trait's id in the `ww_global` registry. Trailing and `None` for user traits, so introspection bytes don't change; signatures leave it out, assigning an id changes no signature. Snapshots record it.
* Dynamic `Series` writer (CLT-29): `ValueOwned::ser_shrink_wrap_dyn` writes a `Series` (top level or inside
  another value) from a `ValueOwned::Vec` of its items with `CodecPolicy::SMALLEST`, and `ValueOwned::ser_series_dyn`
  with a given policy: the bytes of `Series::with_policy(items, policy)` (codec choice, restarts, evolvable struct
  heads, opaque fields compared as the typed writer compares them, generics). Limits as for decoding: at most
  `SERIES_MAX_ITEMS` items, `MAX_DECODE_DEPTH` levels, `ENCODE_MAX_VALUES` column values. Writing a `Series` was an
  error before.
* `SeriesColumn::from_items` (API-41): the same tree `ValueOwned::des_series_columns_dyn` reads from `Series`
  bytes, built instead from already-decoded items (no `Budget`: nothing untrusted to bound, every item already
  decoded under its type). For code with items, not bytes to read, e.g. a batched stream's items
  (`DynBatching::decode`'s `Vec<BatchItem<ValueOwned>>`), which `wire_weaver_py`'s `recv_batch()` pivots into numpy
  columns this way instead of a per-item Python conversion. `fuzz_series::check_items` now also checks it against
  the byte decoder's own tree, for every existing and fuzzed case.
* `generics` module (API-43): `validate` bounds what walks over a bundle's types rely on (indices, argument count
  and kinds, parameters only where they are defined, no definition referring to itself, nesting at most `MAX_DEPTH`),
  `instantiate` adds at most `MAX_INSTANCES` concrete definitions of at most `MAX_NODES` type nodes, `substitute`
  fills in one instance, `params_human_name` writes `<T, const N: u64>`. `TypeOwned::human_name_in` names
  parameters. Introspection data is untrusted: malformed is an error, never a panic.

- `definition_cache` (EVO-9): definitions of skipped traits and types by signature in `~/.wire_weaver/definitions/`
  (`store`, `load`, `default_dir`, `Kind`). An entry is the canonical bundle's bytes as hashed, checked against the
  signature when loaded, so entries written by an older `ww_self` still read.
- `inline::inline_skipped_or_cached` (EVO-9): like `inline_skipped`, a definition the snapshots don't have under its
  signature is taken from the definition cache; returns `Inlined` (`not_inlined`, `from_cache: Vec<FromCache>`).
- `signature::canonical_type_bytes` / `canonical_trait_bytes` (the bytes a signature hashes) and `signature_of`.
* `TypeOwned::is_common_error()`, `ValueOwned::common_error()` (STD-16): recognise `ww_error::CommonError` by its
  type (also when its definition was left out), and find it in an API's error value. `ValueOwned::doc_message()`: the
  first doc line of an enum value's variant with `{field}` / `{field:#x}` filled in, the message tools show.
* `ValueOwned` reads and writes `NumericBaseType::UVlq32` / `UVlq64` numbers (STD-23).
* `ApiItemKind::FlowSink { ty, flow: FlowControl }` for sinks with flow control (`#[credit] sink!(..)`, API-28),
  appended, so existing bundles and signatures are unchanged; `ApiItemKindOwned::as_stream()` for code treating
  streams and sinks of both kinds alike.
* `ValueOwned::des_shrink_wrap_vec_dyn()`: read the fields of an evolvable struct (e.g., method arguments), the
  counterpart of `ser_shrink_wrap_vec_dyn()`.
* `inline::inline_skipped()`: put definitions of skipped traits and types back into a bundle, found with a
  `signature::Resolve` callback (e.g. in crate snapshots), together with everything they refer to. Only definitions
  with a matching signature are put back, the rest are returned as `inline::NotInlined`.
* `signature::trait_signature()` and `signature::type_signature()`: hash of a trait or type definition with docs
  and everything it refers to, independent of where it is in the bundle, for the `signature` of `Skipped*`
  locations. Skipped definitions are looked up with a `signature::Resolve` callback (e.g., in crate snapshots), so the
  signature is the same as if nothing was skipped. `std` feature now depends on `sha2`.
* Read-only `visit::Visit<'ast>`, which can keep `&'ast` references into the tree.
* `signature::api_hash()`: API hash of a serialized bundle, the same function is used by codegen and by
  `wire_weaver_client` for downloaded bundles.
* New hooks: `visit_type_location`, `visit_api_level_location`, `visit_argument`, `visit_variant`, `visit_fields`,
  `visit_field`.
* `FieldOwned::is_flag()`: the field is a relocated `#[flag]` of the `Option` or `Result` field with the same name.
* `ValueOwned::des_shrink_wrap_field_dyn()` (CLT-15): read one value of a dynamic type from a shared `BufReader`,
  bounded to its own size first when unsized (as a field of an evolvable struct is read), for item types not known
  ahead of a sequence of several values packed together (e.g. one `EitherAnyVec` slot, through
  `EitherAnyVecIter::next_with`) - `des_shrink_wrap_dyn()` only works for a whole top-level response.
* `ValueOwned` (de)serialization of a `sparse` struct (TOOL-11): `TypeOwned::Struct` whose `ItemStruct::sparse` is
  set reads and writes its fields as an `OptionAnyVec`, one slot per field (`Field::slot`) read with
  `OptionAnyVecIter::read_slot_with()`, instead of the sequential field encoding. The field's value is still a plain
  `ValueOwned::Option`; only the wire layout differs. Dynamic tools (the `ww` CLI, `wire_weaver_py`, the observe host
  client) now decode a sparse struct correctly, e.g. a trait level's generated `<Trait>Update` (SRV-18).
* `NumericBaseType::INib32` / `NumericValue::INib32` (SW-24) read, written, explained and evaluated as a Rust
  expression the same way `UNib32` is: `des_numeric` / `ser_numeric` in `value.rs` (through the new
  `BufReader::read_inib32` / `BufWriter::write_inib32`), the dynamic `Series` reader and writer (`series.rs`,
  `series_write.rs`, treated as a plain signed 32-bit column like `I32`, not re-zigzagged at this layer),
  `expr.rs`'s integer-literal evaluator, and `explain.rs`'s nibble alignment. So the `ww` CLI, `wire_weaver_py`
  and any other dynamic-client code understand a field of this type without the static derive.

### Fixes

- `ApiBundleOwned::trait_path` is bounded: a model holding a trait twice no longer makes it take exponential time.
* Builds without its `std` feature again: the error-message module is std-only, `ww_error` an optional dependency.
* `expr::Call::Write.value` is boxed (clippy `large_enum_variant`): `Call` held a bare `syn::Expr` next to a plain
  `String` variant, four times its size. Tool-side only (`parse_call`, the `ww` CLI, the dynamic client), never on
  the wire.
* `ApiBundleOwned::get_ty` is an error for a type entry that isn't a struct or an enum: an entry referring
  to itself (`types[i] = OutOfLine(i)`) sent `is_unsized`, value encoding and defaults into endless recursion on an
  untrusted bundle, before `prepare` checked it.
* `TypeOwned::human_definition` is bounded in bytes too (16 MB, counting nested text), not only in types: 2000 uses of
  a type with a 100 KB name wrote 200 MB.
* Dynamic decoding counts field and variant names into its value budget (a value per 32 bytes) and the variants
  looked through to find the one read (a value per 16): each value has its own copy of its name, so a 100 KB field
  name in a device's types made a 2-byte message decode into 3 GB of names (a `Vec` of zero-bit structs). Relocated
  flags are found in a map, not by a scan per field.
* Names of instances of generic types are bounded (`generics::MAX_NAME_LEN`, 1024 bytes): a name repeats the names of
  its arguments, so a few hundred bytes of introspection data with nested instances named types with gigabytes and
  `generics::prepare` exhausted the host's memory; now an error. New `TypeOwned::human_name_bounded`;
  `human_name` of an out-of-line reference to something that is not a struct or an enum is an error instead of
  following it (it looped forever on a reference to itself in a bundle that wasn't validated).
* Dynamic decoding (`ValueOwned::des_shrink_wrap_dyn` and friends) and `ValueOwned::default` are bounded: a value
  budget per input byte and a nesting limit, so an array of empty tuples or deeply nested options in a device's types
  is an error instead of exhausting memory or the stack. `human_definition` writes at most
  `HUMAN_DEFINITION_MAX_NODES` types, and no longer doubles the `{` of a struct.

- `ValueOwned` deserialization of a field with `#[default]` falls back to the default only when the field starts at
  the end of the data and runs out of it (SW-15), any other error is reported. An unknown discriminant of an
  `Unsized` enum (a variant from a newer version, SW-16) reads as variant `<unknown N>` without fields instead of
  failing.
* Dynamic serialization (`ValueOwned::ser_shrink_wrap_dyn()`, `ser_shrink_wrap_vec_dyn()`, `des_shrink_wrap_dyn()`)
  produces and reads the same bytes as `#[derive_shrink_wrap]`: numbers, strings, `Vec`, arrays, tuples, `Result` and
  ranges were silently not written, `Box`, ranges and `u1`..`u64` / `i2`..`i64` were not read, sizes were
  written and expected for the wrong types, enum variants were looked up by position instead of discriminant.
  A named field missing from a value is written as `None` if it is an `Option`, or as its `#[default]`; fields with a
  default are read as such when data ends. Numbers are range-checked and can be given as any integer variant.
  Type mismatches, unknown fields and variants are reported with the field path, instead of being ignored.
* `ValueOwned::default()` no longer panics for `u1`..`u64` / `i2`..`i64`, and returns an error for numeric types that
  are not supported yet.
* Dynamic serialization reads and writes relocated `#[flag]`s (`TypeOwned::Flag` fields): the flag is written where
  it is declared, taken from the `Option` or `Result` field with the same name, which is then written without its
  own flag. Flags are not a part of `ValueOwned` fields. `ValueOwned::default()` no longer fails for types with them.
  `TypeOwned::Flag`, `Option` and `Result` docs describe this, instead of a flag stack.
* Visiting a bundle that contains `Skipped*` type or trait locations no longer panics (it hit `todo!()`).
* `TypeOwned::human_name()` names a type whose definition is left out (`TypeLocationOwned::SkippedFullVersion`),
  instead of failing.

### Miscellaneous Tasks

* Moved from `ww_stdlib` into the `wire_weaver` repo root, `repository` now points to `vhrdtech/wire_weaver`.

### Documentation

- Docs: product names written WireWeaver and ShrinkWrap in prose.

## [0.1.1] - 2026-01-07

### Miscellaneous Tasks

* Bump shrink_wrap version to 0.1.2

## [0.1.0] - 2026-01-07

### Features

* Almost fully-featured AST