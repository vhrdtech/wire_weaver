//! The WireWeaver API model AST: traits, types and their introspection data, serializable with `shrink_wrap` for
//! devices to send and hosts (the dynamic client, Python) to walk without a generated type for every API. Shares
//! `ww_global`'s type ID registry with the rest of the framework and is versioned like an API crate
//! (`docs/evolution/crate_layers.md`).
#![cfg_attr(not(feature = "std"), no_std)]
// The model's enums are `no_future_version` (SW-47): a bundle carries `ww_self_version`, and every reader walks the
// whole model, so a newer kind of type or item can't be skipped as `Unknown(_)`. Tolerating newer model variants is
// INT-8.

mod effects;
pub use effects::Effects;
mod lifecycle;
/// For generated code.
#[doc(hidden)]
pub use exact_units;
pub use lifecycle::{HoldDecl, LifecycleDecl, SafeDecl, SafeEvent, StepsDecl};
#[cfg(feature = "std")]
pub use lifecycle::{LifecycleDeclOwned, SafeDeclOwned, StepsDeclOwned};
mod track;
#[cfg(feature = "std")]
pub use track::TrackOwned;
#[cfg(feature = "std")]
pub use track::{SERIES_DEPTH_MAX, SeriesShape};
pub use track::{Track, TrackLayout};
pub mod bus;
pub use bus::{
    BusApi, BusGroup, BusLiveliness, BusSchedule, BusScheduledItem, BusStagedItem, BusSyncPoint,
};
#[cfg(feature = "std")]
pub use bus::{
    BusApiOwned, BusGroupOwned, BusLivelinessOwned, BusScheduleOwned, BusScheduledItemOwned,
    BusStagedItemOwned, BusSyncPointOwned,
};
#[cfg(feature = "std")]
mod alloc;
#[cfg(feature = "std")]
pub mod bus_schedule;
#[cfg(feature = "std")]
pub use alloc::{HUMAN_DEFINITION_MAX_NODES, StreamFnRef, TRAIT_DEPTH_MAX, qualified_name};
#[cfg(feature = "std")]
mod common;
#[cfg(feature = "std")]
pub mod compressed;
#[cfg(feature = "std")]
pub mod definition_cache;
#[cfg(feature = "std")]
pub mod enum_set;
#[cfg(feature = "std")]
pub mod errors;
#[cfg(feature = "std")]
pub mod explain;
#[cfg(feature = "expr")]
pub mod expr;
#[cfg(all(feature = "std", any(test, fuzzing, feature = "fuzz")))]
#[doc(hidden)]
pub mod fuzz_bundle;
/// The dynamic `Series` decoder against the generated one, for the `series-dynamic` fuzz target.
#[cfg(all(feature = "std", any(test, fuzzing)))]
#[doc(hidden)]
pub mod fuzz_series;
#[cfg(feature = "std")]
pub mod generics;
#[cfg(feature = "hash")]
pub mod hash;
#[cfg(feature = "std")]
pub mod host;
#[cfg(feature = "std")]
pub mod inline;
#[cfg(feature = "std")]
pub mod keys;
#[cfg(feature = "std")]
pub mod left_out;
#[cfg(feature = "std")]
pub mod mount;
#[cfg(feature = "std")]
pub mod order;
#[cfg(feature = "std")]
mod series;
#[cfg(feature = "std")]
pub use series::{DecodedSeries, FieldsKind, SeriesColumn, VariantColumns};
#[cfg(feature = "std")]
mod series_write;
#[cfg(feature = "std")]
pub use series_write::ENCODE_MAX_VALUES;
pub mod short_name;
#[cfg(feature = "std")]
pub mod signature;
#[cfg(feature = "std")]
pub mod snapshot;
mod trait_walk;
pub use trait_walk::{TRAIT_WALK_DEPTH_MAX, TRAIT_WALK_ITEMS_MAX, TraitAt, TraitWalk};
#[cfg(feature = "std")]
pub mod units;
#[cfg(feature = "std")]
mod value;
#[cfg(feature = "std")]
pub mod value_size;
#[cfg(feature = "std")]
pub use value::{DEFAULT_MAX_VALUES, MAX_DECODE_DEPTH, check_args_count};
#[cfg(feature = "std")]
mod visitor;
#[cfg(feature = "std")]
pub use visitor::{visit, visit_mut};
#[cfg(feature = "writer")]
pub mod writer;

use shrink_wrap::prelude::*;
pub use ww_numeric::{NumericAnyType, NumericBaseType};
use ww_version::{CompactVersion, FullVersion, VersionTriplet, WireVersion};

#[cfg(feature = "std")]
use ww_numeric::NumericAnyTypeOwned;
use ww_numeric::NumericValue;
#[cfg(feature = "std")]
use ww_version::FullVersionOwned;

pub const MAGIC: u32 = 0xA91B_14F0;
/// Format of the model, stored in [ApiBundle::ww_self_version], so that a reader knows which format a bundle (saved
/// file or introspection data) was written in. Not the crate's version: it moves with every change of the model's
/// shape (a field, a variant, a type of a dependency the model uses), which `ww_snapshots`' `model_format` test
/// checks, and a snapshot file of another format is refused with the step that re-saves it.
pub const VERSION: VersionTriplet = VersionTriplet::new(0, 19, 0);

#[derive_shrink_wrap(
    owned(feature = "std"),
    cfg_attr_owned(feature = "serde", derive(serde::Deserialize, serde::Serialize)),
    derive(Clone, Debug),
    elide_defaults
)]
// --8<-- [start:api_bundle]
pub struct ApiBundle<'i> {
    /// [MAGIC] value
    pub magic: u32,
    /// Format of the model this bundle was written in, [VERSION] of the writer.
    pub ww_self_version: VersionTriplet,
    /// API entry point.
    pub root: ApiLevel<'i>,
    /// Deduplicated array of types collected from all API levels, referred to by [Type::OutOfLine].
    pub types: RefVec<'i, TypeLocation<'i>>,
    /// Deduplicated array of traits collected from all API levels, referred to by [ApiItemKind::Trait].
    pub traits: RefVec<'i, ApiLevelLocation<'i>>,
    /// Deduplicated array of all external dependencies, referred to by [TypeDefinitionSource::GlobalFull].
    pub ext_crates: RefVec<'i, FullVersion<'i>>,
    /// Ids of [optional](ApiItem::optional) items of `root` that this device leaves out (API-16), same as
    /// [ApiItemKind::Trait] `omitted` for the other levels. `None` and an empty list both mean none.
    #[default = None]
    pub root_omitted: Option<RefVec<'i, UNib32>>,
    /// Wire version of the bundle's own crate (crate 0), from its `Cargo.toml` (`[package.metadata.wire_weaver] wire
    /// = "w2.3"`, EVO-26 and EVO-31; `#[ww_api_root(wire = ..)]` in a test crate): for an API root the revision every
    /// `#[since]` of the API's own items names. `None` when it declares none and in a bundle made before wire
    /// versions existed.
    #[default = None]
    pub wire: Option<WireVersion>,
    /// Wire version of each crate in `ext_crates`, by the same index (EVO-26): the revision every `#[since]` of that
    /// crate's own traits, fields and variants names. Every crate declares it in its `Cargo.toml`
    /// (`[package.metadata.wire_weaver] wire = "w1.2"`); the API root crate's is also in `wire` above. `None` inside: that crate declares none. `None`, or shorter than `ext_crates`: the crates
    /// past its end declare none (a bundle made before EVO-26).
    #[default = None]
    pub ext_wire: Option<RefVec<'i, Option<WireVersion>>>,
    /// The settings groups of the bundle's own crate (`#[derive(ww_settings::Settings)]`, EVO-87), for the evolution
    /// checker. Only a [snapshot](crate::snapshot) has them: a group is no part of a device's API, and codegen leaves
    /// them out of introspection data. `None` and an empty list both mean none; `None` in a bundle made before.
    #[default = None]
    pub settings: Option<RefVec<'i, SettingsGroup<'i>>>,
    /// Types and markers declared somewhere else before (`#[moved_from(old_crate::path::Name)]`, EVO-97), for the
    /// evolution checker. Only a [snapshot](crate::snapshot) has them, like `settings`. Kept beside the definitions,
    /// not in them, so that neither the bytes nor the [signature](crate::signature) of a definition change: a moved
    /// type keeps the signature of an unmoved one of its shape. `None` and an empty list both mean none.
    #[default = None]
    pub moved_types: Option<RefVec<'i, MovedType<'i>>>,
    /// The detail type of the device's common errors (`#[ww_api_root(detail = D)]`, STD-138): what the bytes of a
    /// typed `ww_error::Detail` are, decoded by the dynamic client, `ww` and Python. `None` when the device
    /// declares none (only text details) and in a bundle made before.
    #[default = None]
    pub detail: Option<Type<'i>>,
    /// The device's short product name (`#[ww_api_root(short_name = "pw")]`, API-81), lower-case letters and digits
    /// ([short_name::check]): apps name devices from it with a number, `pw0`. `None` when the API declares none and
    /// in a bundle made before.
    #[default = None]
    pub short_name: Option<&'i str>,
    /// The groups, sync points and liveliness of a Chorus bus API (`#[chorus_bus]`, CBUS-1), whose roles are the
    /// root's trait items. `None` for any other root and in a bundle made before.
    #[default = None]
    pub bus: Option<BusApi<'i>>,
    // Hash of ApiBundle with docs present (for a bundle with no docs) and vice versa.
    // pub toggle_doc_hash: ApiHash<'i>,
}
// --8<-- [end:api_bundle]

/// A type or marker of [ApiBundle::moved_types]: the definition named `name` of the crate `crate_version`, declared
/// at each of `from` before (EVO-97). The evolution checker takes a definition with one of these identities for this
/// one, and still compares their shapes. Evolvable.
#[derive_shrink_wrap(
    owned(feature = "std"),
    cfg_attr_owned(feature = "serde", derive(serde::Deserialize, serde::Serialize)),
    derive(Clone, Debug, PartialEq)
)]
pub struct MovedType<'i> {
    /// The crate that declares it now.
    pub crate_version: FullVersion<'i>,
    /// Its qualified name in that crate, `units::Line` ([ItemStructOwned::qualified_name]).
    pub name: &'i str,
    /// Its earlier places, one per `#[moved_from]`, in the order written.
    pub from: RefVec<'i, MovedFrom<'i>>,
}

/// An earlier place of a type or marker (`#[moved_from(old_crate::path::Name)]`, EVO-97): the crate that declared it
/// there and its qualified name in it.
#[derive_shrink_wrap(
    owned(feature = "std"),
    cfg_attr_owned(feature = "serde", derive(serde::Deserialize, serde::Serialize)),
    derive(Clone, Debug, PartialEq)
)]
pub struct MovedFrom<'i> {
    /// As [FullVersion::crate_id] names it, `cs_trace_api`; any version of it.
    pub crate_id: &'i str,
    /// `units::Line` for `cs_trace_api::units::Line`.
    pub name: &'i str,
}

/// A settings group of `ww_settings` (`#[derive(Settings)]`, EVO-87): a struct whose fields are stored in flash as
/// a record, one byte blob per field tagged with the field's slot (docs/evolution/rules_settings.md). Such a record
/// outlives the firmware that wrote it, so the evolution checker compares the groups of two versions slot by slot.
/// Evolvable: append new properties with a default.
#[derive_shrink_wrap(
    owned(feature = "std"),
    cfg_attr_owned(feature = "serde", derive(serde::Deserialize, serde::Serialize)),
    derive(Clone, Debug, PartialEq)
)]
pub struct SettingsGroup<'i> {
    /// The struct: its path, name, docs and fields. A field's [Field::slot] is its `#[setting(slot = N)]`, and
    /// [ItemStruct::sparse] is `false`: the group is never a value on the wire, only its fields are, each by itself.
    pub def: ItemStruct<'i>,
    /// Slots of removed fields (`#[settings(retired(..))]`), in increasing order: never given to a field again.
    pub retired: RefVec<'i, UNib32>,
    /// Each field's `default = <expr>`, as Rust tokens written out by `quote` (`MeterWindow :: bounded (100)`), in the
    /// order of the struct's fields. The text, not the value's bytes: a default is usually a `const fn` call through a
    /// type alias, which only the compiler evaluates, and a changed default is only a note of the checker.
    pub defaults: RefVec<'i, &'i str>,
}

#[derive_shrink_wrap(
    owned(feature = "std"),
    cfg_attr_owned(feature = "serde", derive(serde::Deserialize, serde::Serialize)),
    derive(Clone, Debug),
    ww_repr = u2,
    no_future_version
)]
pub enum ApiLevelLocation<'i> {
    InLine {
        level: ApiLevel<'i>,
        crate_idx: UNib32,
    },
    SkippedFullVersion {
        crate_idx: UNib32,
        trait_name: &'i str,
        signature: RefVec<'i, u8>,
    },
    SkippedCompactVersion {
        version: CompactVersion,
        trait_id: UNib32,
        signature: RefVec<'i, u8>,
    },
}

#[derive_shrink_wrap(
    owned(feature = "std"),
    cfg_attr_owned(feature = "serde", derive(serde::Deserialize, serde::Serialize)),
    derive(Clone, Debug),
    ww_repr = u2,
    no_future_version
)]
// --8<-- [start:type_location]
pub enum TypeLocation<'i> {
    InLine {
        ty: Type<'i>,
        crate_idx: UNib32,
    },
    SkippedFullVersion {
        crate_idx: UNib32,
        type_name: &'i str,
        signature: RefVec<'i, u8>,
    },
    // SkippedCompactVersion {
    //     version: CompactVersion,
    //     type_id: UNib32,
    //     signature: RefVec<'i, u8>,
    // },
}
// --8<-- [end:type_location]

#[derive_shrink_wrap(
    owned(feature = "std"),
    cfg_attr_owned(feature = "serde", derive(serde::Deserialize, serde::Serialize)),
    derive(Clone, Debug)
)]
// --8<-- [start:api_level]
pub struct ApiLevel<'i> {
    pub docs: RefVec<'i, &'i str>,
    pub crate_idx: UNib32,
    pub trait_name: &'i str,
    pub items: RefVec<'i, ApiItem<'i>>,
    /// The trait's id in the `ww_global` registry (`crate::Trait`), when it has one: servers answer
    /// `PathKind::GlobalCompact` requests with it (API-20). `None` in bundles made before ids existed.
    #[default = None]
    pub compact_id: Option<UNib32>,
    /// Attributes of the trait definition beyond the wire contract (`#[claim(..)]`, SRV-34), applying to every
    /// `ww_impl!` of the trait. `None`: none.
    #[default = None]
    pub meta: Option<Meta<'i>>,
}
// --8<-- [end:api_level]

#[derive_shrink_wrap(
    owned(feature = "std"),
    cfg_attr_owned(feature = "serde", derive(serde::Deserialize, serde::Serialize)),
    derive(Clone, Debug)
)]
// --8<-- [start:api_item]
pub struct ApiItem<'i> {
    pub id: UNib32,
    pub kind: ApiItemKind<'i>,
    pub multiplicity: Multiplicity,
    pub since: Option<WireVersion>,
    pub ident: &'i str,
    pub docs: RefVec<'i, &'i str>,
    /// `Some` for an item marked `#[optional]` or `#[optional(group)]` in its trait (API-16): a device may leave it
    /// out (`ww_codegen!(.., omit = [..])`), then a call answers `Unimplemented`.
    #[default = None]
    pub optional: Option<Optional<'i>>,
    /// Attributes beyond the wire contract (`#[claim(..)]`, `#[shares(..)]`, `#[label(..)]`, SRV-34): what a person
    /// or the hub needs to know about the item. `None`: none.
    #[default = None]
    pub meta: Option<Meta<'i>>,
    /// The resource's identity name when it was renamed (INT-17): its name on the oldest line of its
    /// `#[moved_from]` chain, which recorders hash instead of [ApiItem::ident] so its tracks keep their ids. `None`:
    /// never renamed, `ident` is the identity name.
    #[default = None]
    pub identity: Option<&'i str>,
}
// --8<-- [end:api_item]

/// One entry of a method's error list (`#[errors(CommonError(InUse, Refused), Nack)]`, API-32): a variant of the
/// method's error enum, and for a variant holding one enum (`Common(CommonError)`), the variants of that one.
#[derive_shrink_wrap(
    owned(feature = "std"),
    cfg_attr_owned(feature = "serde", derive(serde::Deserialize, serde::Serialize)),
    derive(Clone, Debug, PartialEq)
)]
pub struct ErrorVariant<'i> {
    /// Name of the variant of the error enum.
    pub ident: &'i str,
    /// Variants of the enum in the variant's only field (`Common(InUse, Refused)`), `None` for all of them
    /// (`Common`).
    pub nested: Option<RefVec<'i, &'i str>>,
}

/// Typed attributes of an [ApiItem] or an [ApiLevel] that don't change the wire format (SRV-34): checked by the
/// codegen like `#[optional]` and `#[errors]`, carried in introspection, read by the hub, `ww` and GUIs. See
/// `docs/api/metadata.md`. New attributes are new fields here, appended with a `#[default]`. `elide_defaults` leaves
/// the trailing ones at their defaults off the wire, so a new attribute changes no bytes or signatures where unused.
#[derive_shrink_wrap(
    owned(feature = "std"),
    cfg_attr_owned(feature = "serde", derive(serde::Deserialize, serde::Serialize)),
    derive(Clone, Debug, PartialEq, Default),
    elide_defaults
)]
pub struct Meta<'i> {
    /// `#[claim(mode)]` on a `ww_impl!` or a trait definition: a client can claim the resource through the hub, and
    /// what the claim takes from other clients. On a trait definition it applies to every `ww_impl!` of the trait,
    /// one on the `ww_impl!` wins. A device's root is always claimable ([ClaimMode::Exclusive]).
    pub claim: Option<ClaimMode>,
    /// `#[shares(..)]` on a `ww_impl!`: pins and peripherals the resource uses that others may use too, so the hub
    /// refuses a claim that overlaps one held on another resource (a UART and the GPIO bank of its pins).
    pub shares: RefVec<'i, Shares<'i>>,
    /// `#[label(..)]`: what a person calls the item ("CAN1, DB-9 on the front"), shown by `ww`, in `InUse` errors
    /// and GUIs. One label, or one per element of a resource array, by index.
    pub labels: RefVec<'i, &'i str>,
    /// `#[effect(..)]` (API-58): what a call, a property write or a sink's data does. On an item the codegen
    /// stores its own or its trait's, on a trait definition the trait's default. Empty: none declared, read
    /// [ApiItemOwned::effects] for an item's.
    #[default = Effects::NONE]
    pub effects: Effects,
    /// `#[track(..)]` (API-71): how a recorder lays a stream out on a tape. On a stream the codegen stores its own or
    /// its trait's, on a trait definition the trait's default. `None`: points without dimensions.
    #[default = None]
    pub track: Option<Track<'i>>,
    /// `#[staged]` (API-66) on a writable property: a write is checked and kept, and takes effect with every other
    /// staged write at a commit, see `docs/advanced/staged.md`. The one attribute here that a client must know: the
    /// bytes of a write are the same, what it does is not, so two sides that differ in it are incompatible.
    #[default = false]
    pub staged: bool,
    /// `#[lifecycle(..)]` (API-85) on a `ww_impl!` or a trait definition: how the level goes to its safe values, and
    /// whether a program can hold it. One on the `ww_impl!` replaces its trait's, see [ApiItemOwned::lifecycle].
    #[default = None]
    pub lifecycle: Option<LifecycleDecl<'i>>,
    /// `#[safe(..)]` (API-85) on a writable property: the values the device writes when its level goes there.
    #[default = None]
    pub safe: Option<SafeDecl<'i>>,
}

/// What a claim on a resource takes from other clients (SRV-34), `#[claim(exclusive | shared | observe)]`.
#[derive_shrink_wrap(
    borrowed,
    owned(feature = "std"),
    cfg_attr_borrowed(feature = "serde", derive(serde::Deserialize, serde::Serialize)),
    derive(Clone, Copy, Debug, PartialEq, Eq),
    ww_repr = nib,
    no_future_version
)]
pub enum ClaimMode {
    /// One client at a time: other clients' calls and property writes at or under the resource are refused, their
    /// reads, gets, streams and observing stay open. `#[claim]` alone.
    Exclusive,
    /// Several clients may hold a claim together (tools that cooperate on a bus); calls and writes of clients
    /// without one are refused, and an exclusive claim waits until the last shared one is released.
    Shared,
    /// Exclusive, and reads, gets, streams and observing are taken too: for a resource where reading has an effect
    /// (a FIFO that a read empties, a capture another client would restart).
    Observe,
}

/// Pins and peripherals a resource uses (SRV-34), `#[shares(pins = "PA9, PA10", peripherals = "USART1")]`: two
/// resources naming the same pin or peripheral conflict, so the hub doesn't let two clients claim them at once.
#[derive_shrink_wrap(
    owned(feature = "std"),
    cfg_attr_owned(feature = "serde", derive(serde::Deserialize, serde::Serialize)),
    derive(Clone, Debug, PartialEq)
)]
pub struct Shares<'i> {
    /// Element of a resource array this applies to (`index = 2`), `None`: the resource, every element of an array.
    pub index: Option<UNib32>,
    /// Pin names as the board knows them (`PA9`), ranges like `PA0-PA15` already expanded.
    pub pins: RefVec<'i, &'i str>,
    /// Peripherals or any other named thing the resource needs (`USART1`, `DMA1`, `5V rail`).
    pub peripherals: RefVec<'i, &'i str>,
}

/// Marks an [ApiItem] as optional (`#[optional]`, `#[optional(group)]`), see `docs/api/optional_items.md`.
#[derive_shrink_wrap(
    owned(feature = "std"),
    cfg_attr_owned(feature = "serde", derive(serde::Deserialize, serde::Serialize)),
    derive(Clone, Debug, PartialEq)
)]
pub struct Optional<'i> {
    /// Items of one group are left out together, `omit = ["<trait>.<group>"]`.
    pub group: Option<&'i str>,
}

#[derive_shrink_wrap(
    borrowed,
    owned(feature = "std"),
    cfg_attr_borrowed(feature = "serde", derive(serde::Deserialize, serde::Serialize)),
    derive(Clone, Debug, PartialEq),
    self_describing,
    ww_repr = u2,
    no_future_version
)]
// --8<-- [start:multiplicity]
pub enum Multiplicity {
    Flat,
    Array { index_type_idx: Option<UNib32> },
}
// --8<-- [end:multiplicity]

#[derive_shrink_wrap(
    owned(feature = "std"),
    cfg_attr_owned(feature = "serde", derive(serde::Deserialize, serde::Serialize)),
    derive(Clone, Debug),
    ww_repr = nib,
    no_future_version
)]
pub enum ApiItemKind<'i> {
    Method {
        args: RefVec<'i, Argument<'i>>,
        return_ty: Option<Type<'i>>,
        /// Variants of the `Err` type of `return_ty` this method returns, `#[errors(..)]` in its trait (API-32), in
        /// the order written. `None` without `#[errors]`: any variant. A device may still return others (only the
        /// client checks), see `docs/api/errors.md#which-errors-a-method-returns`.
        #[default = None]
        errors: Option<RefVec<'i, ErrorVariant<'i>>>,
    },
    Property {
        ty: Type<'i>,
        access: PropertyAccess,
        write_err_ty: Option<Type<'i>>,
        /// Variants of `write_err_ty` a write (set) returns, `#[errors(..)]` above `property!` in its trait (API-32),
        /// as for [Method](ApiItemKind::Method).
        #[default = None]
        errors: Option<RefVec<'i, ErrorVariant<'i>>>,
        /// `+batched` (API-39, implies `observe`): a host may observe every sample the device takes, sent in batches
        /// (`ObserveMode::Samples`), the property's observe slot is a `Batched<T>`. [Batching::SharedClock], the
        /// only form of properties: the samples of a level share one time column per update, the `sample_times` of
        /// its `PropertyUpdate` event. `None` for a property that isn't batched.
        #[default = None]
        batched: Option<Batching>,
    },
    Stream {
        ty: Type<'i>,
        is_up: bool,
    },
    Trait {
        trait_idx: UNib32,
        /// Ids of [optional](ApiItem::optional) items of this trait that the device leaves out (API-16): a call to
        /// one answers `Unimplemented`. `None` and an empty list both mean none; a trait referenced in a crate's own
        /// model (not a device's) always has `None`.
        #[default = None]
        omitted: Option<RefVec<'i, UNib32>>,
    },
    /// Sink (host to device) with flow control, e.g. `#[credit] sink!(..)`. A plain sink is
    /// `Stream { is_up: false }`.
    FlowSink {
        ty: Type<'i>,
        flow: FlowControl,
    },
    /// Stream function (device to host, API-31): `#[stream(T, delivery)] fn name(args) -> R`, or `#[counted]` /
    /// `#[reliable] stream!(name: T)`; opened by calling it, see `docs/api/stream_reliability.md`. A plain
    /// `stream!(name: T)` without arguments and result is `Stream { is_up: true }`.
    StreamFn {
        ty: Type<'i>,
        delivery: Delivery,
        args: RefVec<'i, Argument<'i>>,
        return_ty: Option<Type<'i>>,
        /// Variants of the `Err` type of `return_ty` opening the stream returns, `#[errors(..)]` in its trait
        /// (API-32), as for [Method](ApiItemKind::Method).
        #[default = None]
        errors: Option<RefVec<'i, ErrorVariant<'i>>>,
        /// Items are sent in batches (API-41): `batched` in `#[stream(T, delivery, batched)]`, `#[batched]` next to
        /// `stream!`. Each event carries one `Series<Timed<T>>` (`Series<T>` when [Batching::Untimed]), its `units`
        /// are the batch's items. None: one `T` per event.
        #[default = None]
        batched: Option<Batching>,
        /// [Batching::Timed] only (API-41): the `Timed<T>` instance of the wire item (`Series` of it is the wire
        /// form), computed once when the model is built. `Timed` isn't otherwise referred to from `ty` alone, so a
        /// dynamic decoder (the `ww` CLI, Python) couldn't find its definition without this. `None` for
        /// [Batching::Untimed] (its wire item is `Series<T>`, already `ty`) and for a stream that isn't batched.
        #[default = None]
        batch_item_ty: Option<Type<'i>>,
    },
    /// Key companion of a resource array (API-67), `keyed!(flow by FlowKey)`: a client addresses the elements of the
    /// array item `of` by a key. Its operations are a fixed level of three items that [keys::keys_level] builds
    /// from this one: `index_of(key)`, a read-only `key[]` property and a `keys` stream of `ww_keyed::KeyEvent`s.
    /// See `docs/api/arrays.md`.
    Keys {
        /// Id of the array item in the same level whose elements are keyed.
        of: UNib32,
        /// The key type.
        key: Type<'i>,
        /// `ww_keyed::KeyEvent<I, K>` of the array's index type and the key, the item of the `keys` stream:
        /// computed once when the model is built, so a dynamic decoder finds its definition.
        event_ty: Type<'i>,
    },
    /// Mount slot (SRV-76): a level whose API is known only at run time, `mount!(hub)` as a flat item, `mounts!(ext)`
    /// as an array keyed by name (its [Keys](ApiItemKind::Keys) companion `ext_keys` follows it). Its operations are
    /// a fixed level that [mount::slot_level] builds: a read-only observed `presence` (id [mount::PRESENCE]) and the
    /// mounted API's root (id [mount::API]), which a request under the slot reaches with the slot's path taken off.
    /// The bundle holds only this declaration: the mounted API has its own introspection data and hash.
    Mount {
        /// Crate of the API a backend of this slot is expected to serve (`mount!(hub: pult_hub_api)`), `None`: any.
        expects: Option<&'i str>,
        /// `ww_api::mount::MountPresence`, the type of `presence`: computed once when the model is built, so a
        /// dynamic decoder finds its definition.
        presence_ty: Type<'i>,
    },
    // Reserved, no useful info keeping reserved items after IDs are calculated
}

/// Delivery kind of a [ApiItemKind::StreamFn].
#[derive_shrink_wrap(
    borrowed,
    owned(feature = "std"),
    cfg_attr_borrowed(feature = "serde", derive(serde::Deserialize, serde::Serialize)),
    derive(Clone, Copy, Debug, PartialEq, Eq),
    ww_repr = nib,
    no_future_version
)]
pub enum Delivery {
    /// Latest value wins: no positions, nothing counted (events are `StreamData`).
    Plain,
    /// Every event has a position and the units the device dropped before it: losses are seen exactly, nothing is
    /// resent.
    Counted,
    /// Counted, acknowledged and resent; kept in the device's store while the host is slow or gone.
    Reliable,
}

/// How the items of a batched [ApiItemKind::StreamFn] (API-41) or the samples of a `+batched` property (API-39)
/// are sent.
#[derive_shrink_wrap(
    borrowed,
    owned(feature = "std"),
    cfg_attr_borrowed(feature = "serde", derive(serde::Deserialize, serde::Serialize)),
    derive(Clone, Copy, Debug, PartialEq, Eq),
    ww_repr = nib
)]
pub enum Batching {
    /// `Series<Timed<T>>`: every item with the device time it was taken at.
    Timed,
    /// `Series<T>`, `batched(untimed)`: `T` has its own time, or needs none.
    Untimed,
    /// Properties only (`+batched`, API-39): `Series<T>` in the property's `Batched::Samples` slot, one item per
    /// sample of its level, their times once per update for the whole level, a `Series<Second>` in the level's
    /// `sample_times` slot.
    SharedClock,
}

/// Flow control of a [ApiItemKind::FlowSink].
#[derive_shrink_wrap(
    borrowed,
    owned(feature = "std"),
    cfg_attr_borrowed(feature = "serde", derive(serde::Deserialize, serde::Serialize)),
    derive(Clone, Copy, Debug, PartialEq, Eq),
    ww_repr = nib,
    no_future_version
)]
pub enum FlowControl {
    /// The device grants credit in bytes, each write carries its byte position, lost writes are sent again from the
    /// last accepted position (`docs/api/streams.md`).
    Credit,
}

#[derive_shrink_wrap(
    owned(feature = "std"),
    cfg_attr_owned(feature = "serde", derive(serde::Deserialize, serde::Serialize)),
    derive(Clone, Debug)
)]
pub struct Argument<'i> {
    pub ident: &'i str,
    pub ty: Type<'i>,
    /// The argument's default (EVO-22), the Rust expression a device reads when a client leaves the argument out:
    /// its `#[default = ..]`, or `None` / `Default::default()` given to a trailing `Option`, `Vec` or `String`
    /// argument without one. Arguments with a default come after all the others, so a client of a version
    /// without them sends fewer bytes, and the device reads the defaults, as for trailing struct fields.
    #[default = None]
    pub default: Option<&'i str>,
    /// `#[flatten]` (EVO-22): the argument's struct is the arguments struct itself, its fields are the arguments on
    /// the wire. Only on the only argument of a method or stream function; the struct is `Unsized`. `fn f(a: u8, b:
    /// u16)` and `fn f(#[flatten] c: C)` with `struct C { a: u8, b: u16 }` write the same bytes.
    #[default = false]
    pub flatten: bool,
}

#[derive_shrink_wrap(
    borrowed,
    owned(feature = "std"),
    cfg_attr_borrowed(feature = "serde", derive(serde::Deserialize, serde::Serialize)),
    derive(Clone, Copy, Debug),
    self_describing,
    ww_repr = u3,
    no_future_version
)]
pub enum PropertyAccess {
    /// Property is not going to change, observe not available
    Const,
    /// Property can only be read but can change on the server and be observed for changes (`+observe`; with
    /// `+batched` also every sample, see [ApiItemKind::Property::batched])
    ReadOnly { observe: bool },
    /// Property can be read, written and observed for changes
    ReadWrite { observe: bool },
    /// Property can only be written
    WriteOnly,
}

#[derive_shrink_wrap(
    owned(feature = "std"),
    cfg_attr_owned(feature = "serde", derive(serde::Deserialize, serde::Serialize)),
    derive(Clone, Debug, PartialEq),
    ww_repr = unib32,
    no_future_version
)]
pub enum Type<'i> {
    /// 1-bit, alignment of one-bit, same as `UB(UBits(1))` but serialized with only 1 nibble because bool is used very often.
    Bool,
    /// Any numeric type (u8, i16, i2, f32, shift-scale, etc.)
    NumericAny(NumericAnyType<'i>),
    /// Type definition from ApiBundle types array.
    OutOfLine { type_idx: UNib32 },
    /// Relocated presence flag (`#[flag] name: bool`) of the `Option` or `Result` field with the same name that
    /// comes later in the same named fields. A bool on the wire, that field is then written without its own flag.
    /// Only a named field can have this type, it's not a part of the value (and is not in [FieldsValue]).
    Flag,
    /// Variable length Unicode string
    String,
    /// Variable length `Vec<T>`
    Vec(RefBox<'i, Type<'i>>),
    /// Fixed size array `[T; len]`
    Array {
        len: Length,
        ty: RefBox<'i, Type<'i>>,
    },
    /// Variable length tuple `(T1, T2, ...)`
    Tuple(RefVec<'i, Type<'i>>),
    /// User defined struct
    Struct(ItemStruct<'i>),
    /// User defined enum
    Enum(ItemEnum<'i>),
    /// Flag followed by Optional `T` if true and nothing otherwise.
    /// The flag is elsewhere if there is a [Type::Flag] field with the same name before this one.
    Option { some_ty: RefBox<'i, Type<'i>> },
    /// Flag followed by `T` if the flag is true and `E` otherwise.
    /// The flag is elsewhere if there is a [Type::Flag] field with the same name before this one.
    Result {
        ok_ty: RefBox<'i, Type<'i>>,
        err_ty: RefBox<'i, Type<'i>>,
    },
    /// Self-referential types using `Box<T>` and `RefBox<'i, T>`
    Box(RefBox<'i, Type<'i>>),
    /// Open range `start..end`
    Range(RefBox<'i, NumericBaseType>),
    /// Closed range `start..=end`
    RangeInclusive(RefBox<'i, NumericBaseType>),
    /// [String](Type::String) or [Vec](Type::Vec) `ty` with at most `max_len` elements (bytes for a string),
    /// `MaxLen<T, N>`. Same bytes on the wire as `ty`, a longer value is an error.
    MaxLen {
        max_len: Length,
        ty: RefBox<'i, Type<'i>>,
    },
    /// A use of a generic struct or enum from the ApiBundle types array with its arguments, `Timed<Ampere>`
    /// (API-43): like [OutOfLine](Type::OutOfLine), the definition's [generics](ItemStruct::generics) replaced
    /// with `args`, one per parameter, in the same order and of the same kind.
    Instance {
        type_idx: UNib32,
        args: RefVec<'i, GenericArg<'i>>,
    },
    /// Type parameter of the generic struct or enum this type is in: index into its
    /// [generics](ItemStruct::generics), which must be a [type parameter](GenericParamKind::Type).
    Param(UNib32),
    /// List of `T` written column by column, one column per leaf field, `Series<'i, T>` / `SeriesOwned<T>` (SW-60).
    /// Same place in its parent as [Vec](Type::Vec) (`Unsized`), its own layout inside (`docs/serdes/series.md`).
    /// `T` is a struct, enum, tuple, array, `Option` or primitive of Series v1, fields marked `#[series(opaque)]`
    /// carry [Field::series_opaque].
    Series(RefBox<'i, Type<'i>>),
    /// The bytes of one `Unsized` value whose type the model doesn't name, `shrink_wrap::RawUnsized` (SW-89):
    /// same place in its parent as any `Unsized` type, read as the bytes its parent's size gives, written back
    /// unchanged. The typed detail of a common error as the protocol carries it, `ww_error::RawDetail`
    /// (STD-138), is one; [ApiBundle::detail] names the type a device's are.
    RawUnsized,
    /// A Unicode scalar value, `char`: the `UNib32` of its code point, 1 to 7 nibbles, nibble-aligned. A
    /// surrogate or a value above `0x10FFFF` is refused on read (`shrink_wrap::Error::InvalidChar`).
    Char,
    /// A set of the variants of a unit-only enum, `enumset::EnumSet<E>` (shrink_wrap SW-91): the `UNib32` of its
    /// bit mask, bit `n` the variant with discriminant `n`, nibble-aligned. The type is the enum, every discriminant
    /// of which is at most 31. A reader drops the bits of variants its enum doesn't have.
    EnumSet(RefBox<'i, Type<'i>>),
}

/// Length of an [array](Type::Array) or the bound of a [MaxLen](Type::MaxLen): a number, or a const parameter of the
/// generic struct or enum it is in (`[u8; N]`, API-43).
#[derive_shrink_wrap(
    borrowed,
    owned(feature = "std"),
    cfg_attr_borrowed(feature = "serde", derive(serde::Deserialize, serde::Serialize)),
    derive(Clone, Copy, Debug, PartialEq, Eq),
    self_describing,
    ww_repr = u1,
    no_future_version
)]
pub enum Length {
    Fixed(UNib32),
    /// Index into the [generics](ItemStruct::generics) of the enclosing definition, a
    /// [const parameter](GenericParamKind::Const) of an integer type.
    Param(UNib32),
}

/// Type or const parameter of a generic struct or enum (API-43), see [ItemStruct::generics].
#[derive_shrink_wrap(
    owned(feature = "std"),
    cfg_attr_owned(feature = "serde", derive(serde::Deserialize, serde::Serialize)),
    derive(Clone, Debug, PartialEq)
)]
pub struct GenericParam<'i> {
    /// Name as written, `T`, `N`.
    pub ident: &'i str,
    pub kind: GenericParamKind<'i>,
}

#[derive_shrink_wrap(
    owned(feature = "std"),
    cfg_attr_owned(feature = "serde", derive(serde::Deserialize, serde::Serialize)),
    derive(Clone, Debug, PartialEq),
    ww_repr = u1,
    no_future_version
)]
pub enum GenericParamKind<'i> {
    /// `T`, used as [Type::Param].
    Type,
    /// `const N: usize`, used as [Length::Param] or passed on as [GenericArg::ConstParam]. `ty` is
    /// [Bool](Type::Bool) or an integer [NumericAny](Type::NumericAny) (`usize` is `u64`, `isize` is `i64`).
    Const { ty: Type<'i> },
}

/// Where a concrete definition comes from: generic definition `type_idx` with `args`, as in a [Type::Instance]
/// (see [ItemStruct::instance_of]).
#[derive_shrink_wrap(
    owned(feature = "std"),
    cfg_attr_owned(feature = "serde", derive(serde::Deserialize, serde::Serialize)),
    derive(Clone, Debug, PartialEq)
)]
pub struct InstanceOf<'i> {
    pub type_idx: UNib32,
    pub args: RefVec<'i, GenericArg<'i>>,
}

/// Argument of a [Type::Instance], for the parameter at the same position.
#[derive_shrink_wrap(
    owned(feature = "std"),
    cfg_attr_owned(feature = "serde", derive(serde::Deserialize, serde::Serialize)),
    derive(Clone, Debug, PartialEq),
    ww_repr = u2,
    no_future_version
)]
pub enum GenericArg<'i> {
    /// For a type parameter.
    Type(Type<'i>),
    /// For a const parameter: a [Value::Bool] or [Value::Numeric] of its type.
    Const(Value<'i>),
    /// For a const parameter: const parameter `idx` of the enclosing generic definition, passed on
    /// (`struct Outer<const N: usize> { inner: Buf<N> }`).
    ConstParam(UNib32),
}

#[derive_shrink_wrap(
    owned(feature = "std"),
    cfg_attr_owned(feature = "serde", derive(serde::Deserialize, serde::Serialize)),
    derive(Clone, Debug, PartialEq),
    ww_repr = unib32,
    no_future_version
)]
pub enum Value<'i> {
    Bool(bool),
    Numeric(NumericValue),
    String(&'i str),
    Vec(RefVec<'i, Value<'i>>),
    Array(RefVec<'i, Value<'i>>),
    Tuple(RefVec<'i, Value<'i>>),
    Struct {
        fields: FieldsValue<'i>,
    },
    Enum {
        variant: &str,
        fields: FieldsValue<'i>,
    },
    Option(Option<RefBox<'i, Value<'i>>>),
    Result(Result<RefBox<'i, Value<'i>>, RefBox<'i, Value<'i>>>),
    Range(Range<NumericValue>),
    RangeInclusive(RangeInclusive<NumericValue>),
    /// A value whose type reaches a definition this host doesn't have (a [TypeLocation::SkippedFullVersion] that
    /// snapshot resolution left skipped): the payload as received, undecoded, with what names the definition. The
    /// dynamic decoder makes one ([ValueOwned::des_shrink_wrap_dyn]); a device never sends one and the dynamic
    /// serializer refuses to send one.
    Opaque(RefBox<'i, Opaque<'i>>),
    /// A value of [Type::RawUnsized]: its bytes, undecoded.
    Raw(RefVec<'i, u8>),
    /// A value of [Type::Char].
    Char(char),
    /// A value of [Type::EnumSet]: its bit mask, bits of variants the enum doesn't have included.
    EnumSet(u32),
}

/// What a [Value::Opaque] carries: the type the host has no definition of, and the payload.
#[derive_shrink_wrap(
    owned(feature = "std"),
    cfg_attr_owned(feature = "serde", derive(serde::Deserialize, serde::Serialize)),
    derive(Clone, Debug, PartialEq)
)]
pub struct Opaque<'i> {
    pub crate_version: FullVersion<'i>,
    pub type_name: &'i str,
    /// The signature the device named the definition by.
    pub signature: RefVec<'i, u8>,
    /// The payload as received, undecoded.
    pub bytes: RefVec<'i, u8>,
}

#[derive_shrink_wrap(
    owned(feature = "std"),
    cfg_attr_owned(feature = "serde", derive(serde::Deserialize, serde::Serialize)),
    derive(Clone, Debug, PartialEq),
    ww_repr = u2,
    no_future_version
)]
pub enum FieldsValue<'i> {
    Named(RefVec<'i, (&'i str, Value<'i>)>),
    Unnamed(RefVec<'i, Value<'i>>),
    Unit,
}

#[derive_shrink_wrap(
    owned(feature = "std"),
    cfg_attr_owned(feature = "serde", derive(serde::Deserialize, serde::Serialize)),
    derive(Clone, Debug, PartialEq)
)]
pub struct ItemStruct<'i> {
    pub size: ElementSize,
    pub crate_idx: UNib32,
    pub docs: RefVec<'i, &'i str>,
    pub ident: &'i str,
    /// Type and const parameters (API-43), empty for a non-generic struct. A generic definition is only used
    /// through a [Type::Instance], its fields refer to the parameters with [Type::Param], [Length::Param] and
    /// [GenericArg::ConstParam].
    pub generics: RefVec<'i, GenericParam<'i>>,
    pub fields: Fields<'i>,
    /// `#[derive_shrink_wrap(sparse, ..)]` (DER-13): every field is an `Option<T>`, written as one slot of an
    /// `OptionAnyVec` (its [Field::slot]) instead of the plain, sequential field encoding. A dynamic decoder
    /// (TOOL-11) must know this to read the struct's bytes correctly.
    #[default = false]
    pub sparse: bool,
    /// Modules from the crate root to where other crates name this definition (API-46), `None` at the crate root:
    /// `["units"]` for `ww_si::units::Volt`. The shortest path through `pub mod`s and `pub use` re-exports, so a type
    /// in a private module re-exported at the root has `None`. Its identity in its crate is the path and [Self::ident]
    /// (`units::Volt` and a root `Volt` are different definitions), see [ItemStructOwned::qualified_name].
    #[default = None]
    pub path: Option<RefVec<'i, &'i str>>,
    /// The generic definition and arguments this concrete definition was made from by
    /// [instantiate](crate::generics::instantiate) (`Quantity<units::Volt>` for the concrete `Quantity<Volt>`), so
    /// that a dynamic client can tell which generic type a value is of. Set only by `instantiate`, on the host: never
    /// in a bundle from a device or a file ([prepare](crate::generics::prepare) rejects one), and left out of
    /// [signatures](crate::signature).
    #[default = None]
    pub instance_of: Option<InstanceOf<'i>>,
    /// What only few structs have: `transparent` (DER-18) and a unit or scale marker's definition (INT-13), `None` for
    /// a plain struct. Boxed behind this one flag, so a plain struct writes the single bit it wrote before these
    /// existed: its bytes, and so the [signature](crate::signature) a deployed device and an older snapshot computed,
    /// stay as they were. Properties a struct may get later are appended to [ItemStructExtra], not here, for the same
    /// reason. Read through [ItemStructOwned::is_transparent] and [ItemStructOwned::marker].
    #[default = None]
    pub extra: Option<RefBox<'i, ItemStructExtra<'i>>>,
}

/// The rarely set properties of an [ItemStruct], see [ItemStruct::extra]. Evolvable: append new ones with a default.
#[derive_shrink_wrap(
    owned(feature = "std"),
    cfg_attr_owned(feature = "serde", derive(serde::Deserialize, serde::Serialize)),
    derive(Clone, Debug, PartialEq)
)]
pub struct ItemStructExtra<'i> {
    /// `#[derive_shrink_wrap(transparent, ..)]` (DER-18): on the wire the struct is its one field (`fields` has
    /// exactly one, zero-bit fields like `PhantomData` and `()` are left out), with that field's size class:
    /// [ItemStruct::size] is recorded as [UnsizedFinalStructure](ElementSize::UnsizedFinalStructure), so a reader that
    /// doesn't know this flag reads the same bytes inside a parent, and a decoder that knows it takes the size class
    /// and Series columns of the field ([ItemStructOwned::transparent_field]). Only a top-level value of a transparent
    /// struct around an `Unsized` type differs for such an older reader (it expects the field's size).
    #[default = false]
    pub transparent: bool,
    /// What the struct means as a unit or scale marker (INT-13): its dimension and exact factor, so that a client
    /// knows the units of any crate without a built-in table. `None` for any other struct. Read from source by the
    /// walker, from the `exact_units::unit!` / `scale!` line that declared the marker, or from the variant for
    /// `exact_units`' own generic markers (`Per<A, B>`, `Pow10<E>`, ...).
    #[default = None]
    pub marker: Option<MarkerDef<'i>>,
}

/// The definition of a unit, scale, bounds or origin marker, see [ItemStructExtra::marker]. Evolvable: a reader that
/// doesn't know a newer kind of marker (levels, kinds) gets `Unknown` and treats the struct as a marker it can't
/// convert.
#[derive_shrink_wrap(
    owned(feature = "std"),
    cfg_attr_owned(feature = "serde", derive(serde::Deserialize, serde::Serialize)),
    derive(Clone, Debug, PartialEq),
    ww_repr = unib32
)]
pub enum MarkerDef<'i> {
    /// A unit (`exact_units::unit!`): `Volt`, a user's `Rpm`, a counted `Bucket`, `exact_units`' definition whole:
    /// its identity (the declaring crate and the marker's name), symbol, dimension, kind of quantity (`resistance`
    /// for `Ohm`, STD-68), exact scale and provenance (`conventional("NIST SP 811", 2008)` for inHg, STD-72).
    Unit(exact_units::UnitDef<'i>),
    /// A scale of a `Fixed` (`exact_units::scale!`): `prefix::Milli`, a user's `Lsb70`.
    Scale(ScaleDef<'i>),
    /// `exact_units::units::Per<A, B>`: `A / B`.
    Per,
    /// `exact_units::units::Times<A, B>`: `A · B`.
    Times,
    /// `exact_units::units::Sqrt<A>`: `√A`.
    Sqrt,
    /// `exact_units::prefix::Pow10<E>`: `10^E`.
    Pow10,
    /// `exact_units::prefix::Pow2<E>`: `2^E`.
    Pow2,
    /// `exact_units::prefix::Rational<NUM, DEN>`: `NUM / DEN`.
    Rational,
    /// `exact_units::prefix::FullScale<V, BITS>`: `V / 2^BITS`, `V` a scale.
    FullScale,
    /// `exact_units::prefix::FullScaleMax<V, BITS>`: `V / (2^BITS - 1)`, `V` a scale.
    FullScaleMax,
    /// `exact_units::Unbounded`: a `Fixed` without bounds.
    Unbounded,
    /// `exact_units::Range<MIN, MAX>`: a `Fixed` whose number is in `MIN..=MAX`.
    Range,
    /// `exact_units::RangeU64<MIN, MAX>`: as [Self::Range], for `u64` numbers.
    RangeU64,
    /// `exact_units::RangeDec<MIN, MAX, EXP>`: a `Fixed` whose float number is in `MIN·10^EXP..=MAX·10^EXP`.
    RangeDec,
    /// An origin of points (`exact_units::origin!`, STD-64): `Celsius`, a user's register formula. A `Point<O, F>`
    /// is a position against it.
    Origin(OriginDef<'i>),
    /// `exact_units::origins::Angle<U>`: an angle from the zero of the unit `U` that wraps every turn.
    Angle,
    /// `exact_units::Wrapping`: a `Fixed` without bounds whose arithmetic wraps modulo 2^bits of its storage (binary
    /// angles, free-running counters).
    Wrapping,
    /// `exact_units::Saturating`: a `Fixed` without bounds whose arithmetic stops at the ends of its storage (Q
    /// formats).
    Saturating,
    /// `exact_units::prefix::Product<A, B>`: `A · B`, the scale of a product of two `Fixed` values (STD-83):
    /// `Product<Milli, Milli>` is 10⁻⁶. A reader from before it gets `Unknown` and treats the struct as a marker it
    /// can't convert.
    Product,
    /// `exact_units::prefix::Quotient<A, B>`: `A / B`, the scale of a quotient of two `Fixed` values (STD-83):
    /// `Quotient<Milli, Milli>` is 1. A reader from before it gets `Unknown`.
    Quotient,
    /// `exact_units::units::Of<Q, U>` (UNIT-8): the unit `U` measuring the quantity `Q`, a
    /// [quantity](Self::Quantity) marker of `U`'s dimension: `Of<Height, Meter>` is a height in metres, which
    /// converts to a length but not to a width. `Phase<A>` is `Of<PhaseAngle, A>`. A reader from before it gets
    /// `Unknown`.
    Of,
    /// `exact_units::MaybeNan` (NUM-19): a float `Fixed` without bounds that may hold NaN. Every other bounds marker,
    /// [Self::Unbounded] included, refuses NaN on decode and encode. A reader from before it gets `Unknown`.
    MaybeNan,
    /// A unit that is a distinguished base of its own (a `unit!` line with `base`, exact_units UNIT-10): `Radian`,
    /// `Neper`, `Bit`, a user's `Pixel`. The unit whole, as [Self::Unit]; the base it declares is
    /// `BaseDef { id: def.id }`, and its dimension that base to the 1st power. A reader from before it gets `Unknown`.
    Base(exact_units::UnitDef<'i>),
    /// A quantity of ISO 80000's tree (`exact_units::quantity!`, UNIT-8): `Height`, `Resistance`, a user's
    /// `BeltTension`; the `Q` of an [Of](Self::Of) and what a [unit](Self::Unit)'s `quantity` names by id. Its parent
    /// is named by id too: a bundle lists every quantity it names. A reader from before it gets `Unknown`.
    Quantity(exact_units::QuantityDef<'i>),
    /// A system of units other than SI (exact_units UNIT-9): `systems::Natural`, `systems::Gaussian`, `exact_units`'
    /// definition whole: its base symbols, what it sets to 1, the rule by dimension and the rows by quantity that
    /// bridge it to SI. A [unit](Self::Unit) or [quantity](Self::Quantity) whose dimension counts in it names it by
    /// id ([exact_units::DimOwned::system]), and a bundle lists it as it lists a named quantity; SI is never listed,
    /// every reader knows it. A reader from before it gets `Unknown`.
    System(exact_units::SystemDef<'i>),
    /// A reference of origins (an `impl exact_units::Reference`, PT-4): `TaiScale`, `PosixScale`,
    /// `DeviceMonotonic`, a user's encoder index. An [origin](Self::Origin) carries its reference whole. A reader
    /// from before it gets `Unknown`.
    Reference(ReferenceDef<'i>),
    /// A non-linear code (an `impl exact_units::codec::Codec`, LVL-6): `MuLaw`, `exact_units`' definition whole, its
    /// id and [shape](exact_units::codec::CodecShape), from which a client runs the codec's decode and encode
    /// without the trait (`CodecDef::decode` / `encode`). The `C` of a `Coded<C, V, T>`, whose bytes are those of
    /// `T`, the code. A reader from before it gets `Unknown`.
    Codec(exact_units::codec::CodecDef<'i>),
    /// `exact_units::Finite` (NUM-20): a float `Fixed` that is neither ±∞ nor NaN, every finite float. A reader from
    /// before it gets `Unknown`.
    Finite,
    /// A transfer curve (an `impl exact_units::codec::Curve`, LVL-6): `video::Pq`, `video::Hlg`, `exact_units`'
    /// definition whole, its light's unit and scale, domain and exact segments. The `C` of a
    /// [Transfer](Self::Transfer); a client computes the light a code means from it (`CurveDef::decode_exact` /
    /// `decode_f64`). A reader from before it gets `Unknown`.
    Curve(exact_units::codec::CurveDef<'i>),
    /// `exact_units::codec::Transfer<Q, C>` (STD-112): the codec `Q` with the transfer curve `C` above it. Its
    /// definition is one per instance, `Q`'s [codec](Self::Codec) with `curve` set to `C`'s [curve](Self::Curve),
    /// which a client puts together from the two arguments. A reader from before it gets `Unknown`.
    Transfer,
}

/// A named scale: `"m"`, 10⁻³. A number with this scale is the number times [Self::magnitude] of its unit.
#[derive_shrink_wrap(
    owned(feature = "std"),
    cfg_attr_owned(feature = "serde", derive(serde::Deserialize, serde::Serialize)),
    derive(Clone, Debug, PartialEq)
)]
pub struct ScaleDef<'i> {
    /// The crate and marker that declare it: `exact_units::FixedScale::ID`.
    pub id: exact_units::MarkerId<'i>,
    /// Written before the unit's symbol (`"m"` in `ms`), empty for a factor without a prefix.
    pub symbol: &'i str,
    pub magnitude: exact_units::Magnitude,
}

/// An origin of points: where it lies and how its points are shown, all of `exact_units::OriginDef` as data. An
/// origin declared `above` another one is written out whole, with the offsets added.
#[derive_shrink_wrap(
    owned(feature = "std"),
    cfg_attr_owned(feature = "serde", derive(serde::Deserialize, serde::Serialize)),
    derive(Clone, Debug, PartialEq)
)]
pub struct OriginDef<'i> {
    /// The crate and marker that declare it: `exact_units::Origin::ID`.
    pub id: exact_units::MarkerId<'i>,
    /// The unit of the points' numbers and of the offsets, a named unit: Kelvin for every temperature scale.
    pub unit: exact_units::UnitDef<'i>,
    /// Written after a point's number: `"°C"`.
    pub symbol: &'i str,
    /// What [Self::offset] is measured from, all of `exact_units::ReferenceDef`: `exact_units::UnitZero` for the
    /// unit's own zero (0 K, vacuum), a zero only known at run time (`exact_units::AmbientPressure` for gauge
    /// pressure) or a time scale's (`PosixScale`, `TaiScale`, `DeviceMonotonic`, STD-108). Points of origins with
    /// different references don't convert into each other at compile time; [ReferenceDef::how] says how they can.
    pub reference: ReferenceDef<'i>,
    /// Where the origin lies from the reference's zero, in [Self::unit]: 273.15 for °C.
    pub offset: exact_units::Offset,
    /// The period in [Self::unit] for points that wrap (an angle: 360 for degrees), `None` for points that don't.
    pub modulus: Option<exact_units::Magnitude>,
    /// The step the shown number counts, in [Self::unit]: 1 for °C, 5/9 for °F.
    pub step: exact_units::Magnitude,
    /// Where the shown number's zero lies, from the reference's zero: [Self::offset], or that of the origin it is
    /// declared above (a register `raw / 256 + 25 °C` is shown in °C, from 273.15 K).
    pub shown: exact_units::Offset,
}

/// What an origin's offset is measured from (STD-108): an `impl exact_units::Reference`, all of
/// `exact_units::ReferenceDef` as data. Also the definition of the reference's marker struct
/// ([MarkerDef::Reference]).
#[derive_shrink_wrap(
    owned(feature = "std"),
    cfg_attr_owned(feature = "serde", derive(serde::Deserialize, serde::Serialize)),
    derive(Clone, Debug, PartialEq)
)]
pub struct ReferenceDef<'i> {
    /// The crate and marker that declare it: `exact_units::Reference::ID`, `exact_units::UnitZero`.
    pub id: exact_units::MarkerId<'i>,
    /// What the zero is, empty for the unit's own zero: `"ambient pressure"`, `"TAI"`.
    pub name: &'i str,
    /// How its zero is known.
    pub how: ReferenceHow,
}

/// How a reference's zero is known, `exact_units::ReferenceHow`. Evolvable: a reader that doesn't know a newer kind
/// treats the points as convertible to no other reference.
#[derive_shrink_wrap(
    borrowed,
    owned(feature = "std"),
    cfg_attr(feature = "serde", derive(serde::Deserialize, serde::Serialize)),
    derive(Copy, Clone, Debug, PartialEq, Eq),
    ww_repr = unib32
)]
pub enum ReferenceHow {
    /// A fixed zero of the unit (`UnitZero`): points against it convert at compile time.
    Exact,
    /// A zero only known at run time (`AmbientPressure`, an encoder's index pulse): points reach another reference
    /// only with its value at run time (`Point::against`).
    RunTime,
    /// A time scale's zero: points convert exactly within the scale, between scales only as its definition allows.
    TimeScale(TimeScaleDef),
}

/// A time scale, `exact_units::TimeScaleDef`: how it counts seconds and how its zero is known.
#[derive_shrink_wrap(
    borrowed,
    owned(feature = "std"),
    cfg_attr(feature = "serde", derive(serde::Deserialize, serde::Serialize)),
    derive(Copy, Clone, Debug, PartialEq, Eq)
)]
pub struct TimeScaleDef {
    pub counting: TimeCounting,
    pub zero: TimeZero,
}

/// How a time scale counts its seconds, `exact_units::TimeCounting`.
#[derive_shrink_wrap(
    borrowed,
    owned(feature = "std"),
    cfg_attr(feature = "serde", derive(serde::Deserialize, serde::Serialize)),
    derive(Copy, Clone, Debug, PartialEq, Eq),
    ww_repr = unib32
)]
pub enum TimeCounting {
    /// Every SI second: TAI, GPS time, a device's monotonic clock (nominally).
    EverySecond,
    /// Every day 86400 s, leap seconds not counted: POSIX time, NTP. To and from TAI only through a leap-second
    /// table at run time.
    PosixDays,
}

/// How a time scale's zero is known, `exact_units::TimeZero`.
#[derive_shrink_wrap(
    borrowed,
    owned(feature = "std"),
    cfg_attr(feature = "serde", derive(serde::Deserialize, serde::Serialize)),
    derive(Copy, Clone, Debug, PartialEq, Eq),
    ww_repr = unib32
)]
pub enum TimeZero {
    /// An agreed moment, the same for everyone: 1958-01-01 TAI, 1970-01-01 UTC.
    Agreed,
    /// A moment of one clock (a device's boot), known only at run time: points reach another scale only through a
    /// clock sync.
    RunTime,
}

#[derive_shrink_wrap(
    owned(feature = "std"),
    cfg_attr_owned(feature = "serde", derive(serde::Deserialize, serde::Serialize)),
    derive(Clone, Debug, PartialEq)
)]
// --8<-- [start:field]
pub struct Field<'i> {
    #[flag]
    since: bool,
    #[flag]
    default: bool,

    pub ident: Option<&'i str>,
    pub default: Option<Value<'i>>,
    pub since: Option<WireVersion>,
    pub ty: Type<'i>,
    pub docs: RefVec<'i, &'i str>,
    /// The field's slot in its owning [ItemStruct], when it is [sparse](ItemStruct::sparse): its `#[slot = N]`, or
    /// the previous field's slot + 1 (0 for the first), as `shrink_wrap_derive` assigns it. In a [SettingsGroup], its
    /// `#[setting(slot = N)]`. `None` for a field of any other struct.
    #[default = None]
    pub slot: Option<UNib32>,
    /// `#[series(opaque)]` (SW-60): inside a [Series](Type::Series), the field is an opaque run of its value's own
    /// bytes instead of its columns.
    #[default = false]
    pub series_opaque: bool,
}
// --8<-- [end:field]

#[derive_shrink_wrap(
    owned(feature = "std"),
    cfg_attr_owned(feature = "serde", derive(serde::Deserialize, serde::Serialize)),
    derive(Clone, Debug, PartialEq)
)]
pub struct ItemEnum<'i> {
    pub size: ElementSize,
    pub repr: Repr,
    pub crate_idx: UNib32,
    pub docs: RefVec<'i, &'i str>,
    pub ident: &'i str,
    /// Type and const parameters, as for [ItemStruct::generics].
    pub generics: RefVec<'i, GenericParam<'i>>,
    pub variants: RefVec<'i, Variant<'i>>,
    /// Modules from the crate root to where other crates name this definition (API-46), `None` at the crate root:
    /// `["units"]` for `ww_si::units::Volt`. The shortest path through `pub mod`s and `pub use` re-exports, so a type
    /// in a private module re-exported at the root has `None`. Its identity in its crate is the path and [Self::ident]
    /// (`units::Volt` and a root `Volt` are different definitions), see [ItemEnumOwned::qualified_name].
    #[default = None]
    pub path: Option<RefVec<'i, &'i str>>,
    /// The generic definition and arguments this concrete definition was made from by
    /// [instantiate](crate::generics::instantiate) (`Quantity<units::Volt>` for the concrete `Quantity<Volt>`), so
    /// that a dynamic client can tell which generic type a value is of. Set only by `instantiate`, on the host: never
    /// in a bundle from a device or a file ([prepare](crate::generics::prepare) rejects one), and left out of
    /// [signatures](crate::signature).
    #[default = None]
    pub instance_of: Option<InstanceOf<'i>>,
    /// Whether a reader gets a variant from a newer version as the enum's `#[future_version]` catch-all (SW-47,
    /// EVO-10), which decides whether appending a variant is compatible. `None` in a model written before EVO-10:
    /// unknown, the evolution checker then treats the enum as one without the catch-all. Left out of
    /// [signatures](crate::signature): it changes no byte on the wire, and definitions saved before keep their
    /// signature.
    #[default = None]
    pub future_version: Option<FutureVersion<'i>>,
}

/// An enum's catch-all for discriminants from a newer version (SW-47), see [ItemEnum::future_version].
#[derive_shrink_wrap(
    owned(feature = "std"),
    cfg_attr_owned(feature = "serde", derive(serde::Deserialize, serde::Serialize)),
    derive(Clone, Debug, PartialEq),
    ww_repr = u1,
    no_future_version
)]
pub enum FutureVersion<'i> {
    /// No catch-all, a reader fails on a newer variant: `no_future_version`, every discriminant of the repr taken,
    /// or a `final_structure` / `self_describing` / `sized` enum without a written `#[future_version]` variant.
    Off,
    /// The catch-all variant, `Unknown(u32)` by default (`future_version = <Name>` or a written
    /// `#[future_version] <Name>(u32)`). It is not one of [ItemEnum::variants].
    Variant {
        ident: &'i str,
        /// Width of its field when narrower than `u32`, 8 or 16 (DER-25: `#[future_version] Unknown(u16)`): a
        /// reader fails on a discriminant beyond it, as without the catch-all. `None` for `u32`, and in a model
        /// written before DER-25 (the bytes of such a model are unchanged).
        #[default = None]
        bits: Option<u8>,
    },
}

#[derive_shrink_wrap(
    borrowed,
    owned(feature = "std"),
    cfg_attr(feature = "serde", derive(serde::Deserialize, serde::Serialize)),
    derive(Clone, Debug, PartialEq),
    self_describing,
    ww_repr = u3,
    no_future_version
)]
pub enum Repr {
    /// One nibble with one nibble alignment
    Nibble,
    /// Ux bits with 1-bit alignment
    BitAligned(u8),
    /// Variable length encoding
    UNib32,
    /// u8 with 1-byte alignment
    ByteAlignedU8,
    /// u16 with 1-byte alignment
    ByteAlignedU16,
    /// u32 with 1-byte alignment
    ByteAlignedU32,
}

#[derive_shrink_wrap(
    owned(feature = "std"),
    cfg_attr_owned(feature = "serde", derive(serde::Deserialize, serde::Serialize)),
    derive(Clone, Debug, PartialEq)
)]

pub struct Variant<'i> {
    pub docs: RefVec<'i, &'i str>,
    pub ident: &'i str,
    pub fields: Fields<'i>,
    pub discriminant: UNib32,
    pub since: Option<WireVersion>,
}

#[derive_shrink_wrap(
    owned(feature = "std"),
    cfg_attr_owned(feature = "serde", derive(serde::Deserialize, serde::Serialize)),
    derive(Clone, Debug, PartialEq),
    ww_repr = u2,
    no_future_version
)]
pub enum Fields<'i> {
    Named(RefVec<'i, Field<'i>>),
    Unnamed(RefVec<'i, Field<'i>>),
    Unit,
}
