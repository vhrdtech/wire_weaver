//! Compatibility of one resource or type with another version of it: what one side writes, can the other read?
//!
//! Shared by the evolution checker (an old and a new version of a crate) and `wire_weaver_client` (the client's API and
//! the connected device's). Types are compared structurally, following
//! [evolution rules](https://github.com/vhrdtech/wire_weaver/blob/master/docs/evolution/rules.md): names don't matter,
//! positions do (but a variant found under another discriminant on the other side moved). Direction matters as well:
//! an `Unsized` struct written by one side can have more trailing fields than the reader knows about (they are
//! skipped), but a reader's extra fields must have `#[default]`, and a variant unknown to the reader needs the
//! reader's `#[future_version]` catch-all.

use std::borrow::Cow;
use std::cell::OnceCell;
use std::cmp::Ordering;
use std::collections::HashSet;
use std::fmt;

use exact_units::{DimOwned, Magnitude, ProvenanceOwned as Provenance, UnitDefOwned};
use shrink_wrap::{ElementSize, UNib32};
use ww_numeric::{NumericAnyTypeOwned, NumericBaseType};
use ww_self::definition_cache::Kind;
use ww_self::signature;
use ww_self::units::{self, CanonicalUnit, QuantityExprOwned};
use ww_self::{
    ApiBundleOwned, ApiItemKindOwned, ApiItemOwned, ApiLevelLocationOwned, ApiLevelOwned,
    ArgumentOwned, Delivery, FieldOwned, FieldsOwned, FutureVersionOwned, GenericArgOwned,
    GenericParamKindOwned, GenericParamOwned, InstanceOfOwned, ItemEnumOwned, ItemStructOwned,
    Length, MarkerDefOwned, OriginDefOwned, PropertyAccess, TypeLocationOwned, TypeOwned,
    ValueOwned, VariantOwned,
};
use ww_snapshots::Resolver;
use ww_version::{FullVersionOwned, WireVersion};

use crate::Rule;
use crate::layout;
use crate::moved::Moves;
pub type Side<'a> = (&'a ApiBundleOwned, &'a ApiItemOwned, &'static str);

/// Checks that the resource on the client side can be used with the one on the device side.
/// How [TypeCheck] treats a reader whose [MaxLen](TypeOwned::MaxLen) is smaller than the writer's: values the
/// writer can produce are then rejected by the reader (with an error, the bytes are the same).
pub struct Bounds<'a> {
    /// A smaller max length on the reader is an error when this bundle is the writer (the old version of a crate:
    /// lowering a bound breaks data the old version writes).
    pub strict_writer: Option<&'a ApiBundleOwned>,
    /// The smaller max lengths that were not an error.
    pub narrower: Vec<String>,
    /// A smaller max length was an error (see `strict_writer`).
    pub lowered: bool,
    /// The rule an error broke when it is a marker or a bound, see [TypeCheck::rule].
    pub rule: Option<Rule>,
    /// Transparent wrappers on one side only, see [TypeCheck::unwrapped].
    pub unwrapped: Vec<Unwrapped>,
    /// Properties observable on the client only, which is not the old side, see [TypeCheck::observe_gained].
    pub observe_gained: Vec<String>,
    /// The deepest named cause found, see [TypeCheck::root].
    pub root: Option<RootCause>,
    /// Signatures of skipped definitions are not compared, see [TypeCheck::compare_signatures].
    pub skip_signatures: bool,
    /// The crate's own structs and enums are the same type only by name, see [TypeCheck::own_types_by_name].
    pub own_types_by_name: bool,
    /// Generic definitions one side has and the other doesn't, see [TypeCheck::missing].
    pub missing: Vec<String>,
    /// Where definitions left out by a signature no snapshot holds are looked up, see [TypeCheck::definitions].
    pub definitions: &'a [&'a ApiBundleOwned],
    /// Where the snapshots of the crates both sides refer to come from, see [TypeCheck::resolver].
    pub resolver: &'a Resolver,
}

impl Default for Bounds<'_> {
    /// No strict writer, nothing found yet, no definitions, the process's [Resolver::global].
    fn default() -> Self {
        Bounds {
            strict_writer: None,
            narrower: vec![],
            lowered: false,
            rule: None,
            unwrapped: vec![],
            observe_gained: vec![],
            root: None,
            skip_signatures: false,
            own_types_by_name: false,
            missing: vec![],
            definitions: &[],
            resolver: Resolver::global(),
        }
    }
}

/// A transparent wrapper (DER-18, `ww_si::Fixed`) on one side and the type it wraps on the other: the same bytes,
/// compatible.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Unwrapped {
    /// Arguments, fields and variants leading to it (`` argument `shared` ``), empty for the type itself.
    pub path: Vec<String>,
    pub writer_name: &'static str,
    /// The type as the writer has it, and as the reader has it.
    pub written: String,
    pub read: String,
    /// What makes them compatible: `same bytes` for a wrapper and its field, `same value` for two markers that mean
    /// the same (`prefix::Milli` -> `prefix::Pow10<-3>`, EVO-17).
    pub same: &'static str,
}

/// The deepest trait, type or marker whose own identity (crate and name) the checker found to differ, nearest the
/// source of a breaking change: several broken resources often share the one dependency that changed underneath
/// them (EVO-21), e.g. `BoardInfo`, `Indication`, `Clock`, `Can`, `LastReset` and `Counters` all breaking because
/// `ww_board_info`'s `Rework` changed. Set once, on the way out of the deepest check that actually failed; an outer
/// wrap (the trait or struct containing it) must not override it.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub struct RootCause {
    pub what: &'static str,
    pub crate_id: String,
    pub name: String,
}

impl fmt::Display for RootCause {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{} {}::{}", self.what, self.crate_id, self.name)
    }
}

impl Unwrapped {
    /// `` field `shared`: u64 -> Fixed<Second, Micro, u64, Unbounded>, same bytes ``, from the `from` side's type to
    /// the other's.
    pub fn describe(&self, from: &str) -> String {
        let (from, to) = if self.writer_name == from {
            (&self.written, &self.read)
        } else {
            (&self.read, &self.written)
        };
        let mut out = String::new();
        for segment in &self.path {
            out.push_str(segment);
            out.push_str(": ");
        }
        out.push_str(&format!("{from} -> {to}, {}", self.same));
        out
    }
}

pub fn compare_items<'a>(
    (client, client_item, client_name): Side<'a>,
    (device, device_item, device_name): Side<'a>,
    bounds: &mut Bounds<'a>,
) -> Result<(), String> {
    let array = |item: &ApiItemOwned| {
        if item.is_array() {
            "an array"
        } else {
            "not an array"
        }
    };
    if client_item.is_array() != device_item.is_array() {
        return Err(format!(
            "{} on the {client_name}, {} on the {device_name}",
            array(client_item),
            array(device_item)
        ));
    }
    if client_item.is_staged() != device_item.is_staged() {
        let write = |item: &ApiItemOwned| {
            if item.is_staged() {
                "waits for a commit"
            } else {
                "applies at once"
            }
        };
        return Err(format!(
            "a write {} on the {client_name}, {} on the {device_name} (#[staged])",
            write(client_item),
            write(device_item)
        ));
    }
    // types flowing from client to device, and from device to client
    let strict = |writer| {
        bounds
            .strict_writer
            .is_some_and(|strict| std::ptr::eq(strict, writer))
    };
    let mut to_device = TypeCheck::new(client, device, client_name, device_name)
        .strict_bounds(strict(client))
        .compare_signatures(!bounds.skip_signatures)
        .own_types_by_name(bounds.own_types_by_name)
        .definitions(bounds.definitions)
        .resolver(bounds.resolver);
    let mut to_client = TypeCheck::new(device, client, device_name, client_name)
        .strict_bounds(strict(device))
        .compare_signatures(!bounds.skip_signatures)
        .own_types_by_name(bounds.own_types_by_name)
        .definitions(bounds.definitions)
        .resolver(bounds.resolver);
    let result = compare_kinds(
        (client, client_item, client_name),
        (device, device_item, device_name),
        (&mut to_device, &mut to_client),
    );
    bounds.narrower.append(&mut to_device.narrower);
    bounds.narrower.append(&mut to_client.narrower);
    bounds.lowered |= to_device.lowered || to_client.lowered;
    bounds.rule = bounds.rule.or(to_device.rule).or(to_client.rule);
    bounds.unwrapped.append(&mut to_device.unwrapped);
    bounds.unwrapped.append(&mut to_client.unwrapped);
    bounds.observe_gained.append(&mut to_device.observe_gained);
    bounds.missing.append(&mut to_device.missing);
    bounds.missing.append(&mut to_client.missing);
    bounds.root = bounds
        .root
        .take()
        .or(to_device.root.take())
        .or(to_client.root.take());
    result
}

fn compare_kinds<'a>(
    (client, client_item, client_name): Side<'a>,
    (device, device_item, device_name): Side<'a>,
    (to_device, to_client): (&mut TypeCheck<'a>, &mut TypeCheck<'a>),
) -> Result<(), String> {
    use ApiItemKindOwned::*;
    let resolver = to_device.resolver;
    match (&client_item.kind, &device_item.kind) {
        (
            // error lists don't matter here: nothing on the wire, only the client checks them (API-32)
            Method {
                args, return_ty, ..
            },
            Method {
                args: device_args,
                return_ty: device_return_ty,
                ..
            },
        ) => check_signature(
            (args, return_ty.as_ref()),
            (device_args, device_return_ty.as_ref()),
            (client_name, device_name),
            (to_device, to_client),
        )?,
        (
            // error lists don't matter, as for methods
            Property {
                ty,
                access,
                write_err_ty,
                batched,
                ..
            },
            Property {
                ty: device_ty,
                access: device_access,
                write_err_ty: device_write_err_ty,
                batched: device_batched,
                ..
            },
        ) => {
            let (readable, writable, observable) = capabilities(access);
            let (device_readable, device_writable, device_observable) = capabilities(device_access);
            if (readable && !device_readable)
                || (writable && !device_writable)
                // an old client's `+observe` is gone
                || (observable && !device_observable && to_device.strict_bounds)
                // a `+batched` property's observe slot is a `Batched<T>` (API-39): both sides must agree, on
                // the form too
                || (observable && device_observable && batched != device_batched)
            {
                return Err(format!(
                    "{access:?} {batched:?} on the {client_name}, {device_access:?} {device_batched:?} on the \
                     {device_name}"
                ));
            }
            if observable && !device_observable {
                // the slots of an update are resource indices: no other one moves, and the device refuses to
                // observe this property alone (EVO-118)
                to_device.observe_gained.push(client_item.ident.clone());
            }
            if readable {
                to_client.check(device_ty, ty)?;
            }
            if writable {
                to_device.check(ty, device_ty)?;
                match (write_err_ty, device_write_err_ty) {
                    (None, None) => {}
                    (Some(ty), Some(device_ty)) => to_client
                        .check(device_ty, ty)
                        .map_err(|e| format!("write error type: {e}"))?,
                    _ => return Err("write error type is only defined on one side".into()),
                }
            }
        }
        (
            Stream { ty, is_up },
            Stream {
                ty: device_ty,
                is_up: device_is_up,
            },
        ) => {
            if is_up != device_is_up {
                return Err("stream on one side, sink on the other".into());
            }
            if *is_up {
                to_client.check(device_ty, ty)?;
            } else {
                to_device.check(ty, device_ty)?;
            }
        }
        (
            FlowSink { ty, flow },
            FlowSink {
                ty: device_ty,
                flow: device_flow,
            },
        ) => {
            if flow != device_flow {
                return Err(format!(
                    "{flow:?} flow control on the {client_name}, {device_flow:?} on the {device_name}"
                ));
            }
            to_device.check(ty, device_ty)?;
        }
        (
            // error lists don't matter, as for methods
            StreamFn {
                ty,
                delivery,
                args,
                return_ty,
                ..
            },
            StreamFn {
                ty: device_ty,
                delivery: device_delivery,
                args: device_args,
                return_ty: device_return_ty,
                ..
            },
        ) => {
            if delivery != device_delivery {
                return Err(format!(
                    "{delivery:?} stream on the {client_name}, {device_delivery:?} on the {device_name}"
                ));
            }
            to_client.check(device_ty, ty)?;
            check_signature(
                (args, return_ty.as_ref()),
                (device_args, device_return_ty.as_ref()),
                (client_name, device_name),
                (to_device, to_client),
            )?;
        }
        (
            // which array each one keys is a matter of the level, compared by the caller (EVO-78)
            Keys { key, .. },
            Keys {
                key: device_key, ..
            },
        ) => {
            // a key goes to the device in `index_of`, and back in `key[]` and the `keys` stream
            to_device
                .check(key, device_key)
                .and_then(|_| to_client.check(device_key, key))
                .map_err(|e| format!("key type: {e}"))?;
        }
        (
            // the expected backend crate is a hint for clients, the slot carries whatever is mounted (SRV-76)
            Mount { presence_ty, .. },
            Mount {
                presence_ty: device_presence_ty,
                ..
            },
        ) => {
            to_client
                .check(device_presence_ty, presence_ty)
                .map_err(|e| format!("presence type: {e}"))?;
        }
        (
            Trait { trait_idx, .. },
            Trait {
                trait_idx: device_trait_idx,
                ..
            },
        ) => {
            let (Some(identity), Some(device_identity)) = (
                trait_identity(client, trait_idx.0),
                trait_identity(device, device_trait_idx.0),
            ) else {
                // not enough information (e.g., compact version only), items are still compared one by one
                return Ok(());
            };
            let origin =
                check_same_origin("trait", (&identity, client), (&device_identity, device))
                    .inspect_err(|_| to_device.note_root("trait", &identity))?;
            // when both are in-line, their items are compared one by one instead
            let skipped = |bundle: &ApiBundleOwned, idx: u32| {
                !matches!(
                    bundle.traits.get(idx as usize),
                    Some(ApiLevelLocationOwned::InLine { .. })
                )
            };
            if skipped(client, trait_idx.0) || skipped(device, device_trait_idx.0) {
                let (signature, device_signature) = (
                    trait_signature(resolver, client, trait_idx.0),
                    trait_signature(resolver, device, device_trait_idx.0),
                );
                // one crate version defined differently on each side (changed without a version bump, a version
                // not published), or two versions of a crate on no wire line (EVO-88): compared by the two
                // definitions when both are known (EVO-67, EVO-68)
                let by_definition = matches!(origin, Origin::ByDefinition(_));
                if let (Some(signature), Some(device_signature)) = (&signature, &device_signature)
                    && (by_definition
                        || identity.0 == device_identity.0 && signature != device_signature)
                    && let Some((client, level)) = trait_definition(
                        resolver,
                        client,
                        trait_idx.0,
                        &identity,
                        signature,
                        to_device.definitions,
                    )
                    && let Some((device, device_level)) = trait_definition(
                        resolver,
                        device,
                        device_trait_idx.0,
                        &device_identity,
                        device_signature,
                        to_device.definitions,
                    )
                {
                    return compare_trait_definitions(
                        (client, level, client_name),
                        (device, device_level, device_name),
                        (to_device, to_client),
                    )
                    .map_err(|e| format!("trait {}: {e}", identity.1))
                    .inspect_err(|_| to_device.note_root("trait", &identity));
                }
                if let Origin::ByDefinition(refused) = origin {
                    to_device.note_root("trait", &identity);
                    return Err(refused);
                }
                // a signature made over other bytes (an older snapshot format) names no definition known here
                if !to_device.compare_signatures {
                    return Ok(());
                }
                check_same_definition(
                    "trait",
                    (&identity, client_name),
                    (&device_identity, device_name),
                    signature,
                    device_signature,
                )
                .inspect_err(|_| to_device.note_root("trait", &identity))?;
            }
        }
        (kind, device_kind) => {
            return Err(format!(
                "{} on the {client_name}, {} on the {device_name}",
                kind_name(kind),
                kind_name(device_kind)
            ));
        }
    }
    Ok(())
}

/// The definition of the trait `trait_idx` (`identity` with `signature`) of `bundle` and the bundle it is in: in-line
/// in `bundle`, or for one left out, the definition with that signature in the snapshot of its crate version,
/// in `definitions` (the source's, EVO-67) or among the superseded ones (EVO-68).
fn trait_definition<'a>(
    resolver: &'a Resolver,
    bundle: &'a ApiBundleOwned,
    trait_idx: u32,
    identity: &Identity,
    signature: &[u8],
    definitions: &'a [&'a ApiBundleOwned],
) -> Option<(&'a ApiBundleOwned, &'a ApiLevelOwned)> {
    let in_line = |bundle: &'a ApiBundleOwned, idx: usize| match bundle.traits.get(idx)? {
        ApiLevelLocationOwned::InLine { level, .. } => Some((bundle, level)),
        _ => None,
    };
    if let found @ Some(_) = in_line(bundle, trait_idx as usize) {
        return found;
    }
    let defined_in = |candidate: &'a ApiBundleOwned| {
        (0..candidate.traits.len()).find_map(|idx| {
            let found = in_line(candidate, idx)?;
            (trait_identity(candidate, idx as u32)
                .is_some_and(|(v, name)| v == identity.0 && name == identity.1)
                && trait_named(resolver, candidate, idx as u32, signature))
            .then_some(found)
        })
    };
    known(resolver, identity.0)
        .into_iter()
        .chain(definitions.iter().copied())
        .find_map(defined_in)
        .or_else(|| {
            in_line(
                superseded(resolver, Kind::Trait, identity.0, &identity.1, signature)?,
                0,
            )
        })
}

/// Two definitions of one trait of one crate version (changed in place, EVO-67): each resource of one compared with
/// the one at its position in the other. A resource only on the old side (the strict writer, see [Bounds]) is
/// removed, one only on the new side added, which is compatible; without an old side only the resources on both are
/// compared.
fn compare_trait_definitions<'a>(
    (client, level, client_name): (&'a ApiBundleOwned, &'a ApiLevelOwned, &'static str),
    (device, device_level, device_name): (&'a ApiBundleOwned, &'a ApiLevelOwned, &'static str),
    (to_device, to_client): (&mut TypeCheck<'a>, &mut TypeCheck<'a>),
) -> Result<(), String> {
    let (client_old, device_old) = (to_device.strict_bounds, to_client.strict_bounds);
    for item in &level.items {
        let Some(device_item) = device_level.items.iter().find(|i| i.id == item.id) else {
            if client_old {
                return Err(format!("{} removed", item.ident));
            }
            continue;
        };
        if item.ident != device_item.ident {
            return Err(format!(
                "resource {} is {} on the {client_name}, {} on the {device_name}",
                item.id.0, item.ident, device_item.ident
            ));
        }
        if item.is_array() != device_item.is_array() {
            return Err(format!("{}: an array on one side only", item.ident));
        }
        if let (Some(array), Some(device_array)) = (
            keyed_array(level, item),
            keyed_array(device_level, device_item),
        ) && array.ident != device_array.ident
        {
            return Err(format!(
                "{}: keys {} on the {client_name}, {} on the {device_name}",
                item.ident, array.ident, device_array.ident
            ));
        }
        to_device
            .with_bundle(0, client, |to_device| {
                to_device.with_bundle(1, device, |to_device| {
                    to_client.with_bundle(0, device, |to_client| {
                        to_client.with_bundle(1, client, |to_client| {
                            compare_kinds(
                                (client, item, client_name),
                                (device, device_item, device_name),
                                (to_device, to_client),
                            )
                        })
                    })
                })
            })
            .map_err(|e| format!("{}: {e}", item.ident))?;
    }
    if device_old
        && let Some(removed) = device_level
            .items
            .iter()
            .find(|d| level.items.iter().all(|i| i.id != d.id))
    {
        return Err(format!("{} removed", removed.ident));
    }
    Ok(())
}

/// The array item of `level` whose elements the `keyed!` companion `item` keys (EVO-78), `None` for any other item
/// or a dangling id.
pub(crate) fn keyed_array<'a>(
    level: &'a ApiLevelOwned,
    item: &ApiItemOwned,
) -> Option<&'a ApiItemOwned> {
    let ApiItemKindOwned::Keys { of, .. } = &item.kind else {
        return None;
    };
    level.items.iter().find(|i| i.id == *of)
}

/// (readable, writable, observable)
fn capabilities(access: &PropertyAccess) -> (bool, bool, bool) {
    match access {
        PropertyAccess::Const => (true, false, false),
        PropertyAccess::ReadOnly { observe, .. } => (true, false, *observe),
        PropertyAccess::ReadWrite { observe, .. } => (true, true, *observe),
        PropertyAccess::WriteOnly => (false, true, false),
    }
}

fn kind_name(kind: &ApiItemKindOwned) -> &'static str {
    match kind {
        ApiItemKindOwned::Method { .. } => "a method",
        ApiItemKindOwned::Property { .. } => "a property",
        ApiItemKindOwned::Stream { is_up: true, .. } => "a stream",
        ApiItemKindOwned::Stream { is_up: false, .. } => "a sink",
        ApiItemKindOwned::FlowSink { .. } => "a sink with flow control",
        ApiItemKindOwned::StreamFn {
            delivery: Delivery::Plain,
            ..
        } => "a stream function",
        ApiItemKindOwned::StreamFn {
            delivery: Delivery::Counted,
            ..
        } => "a counted stream",
        ApiItemKindOwned::StreamFn {
            delivery: Delivery::Reliable,
            ..
        } => "a reliable stream",
        ApiItemKindOwned::Trait { .. } => "a trait",
        ApiItemKindOwned::Keys { .. } => "a keyed! companion",
        ApiItemKindOwned::Mount { .. } => "a mount slot",
    }
}

/// Arguments go to the device, the result comes back: of a method or a stream function. The arguments are the
/// fields of an `Unsized` args struct (EVO-22, a `#[flatten]` argument's struct fields in its place), compared as
/// fields are: the client's extra trailing arguments are skipped by the device, the device's extra ones need a
/// default. Whether the Rust signatures changed is not a question of the wire, see [signature_change].
fn check_signature<'a>(
    (args, return_ty): (&'a [ArgumentOwned], Option<&'a TypeOwned>),
    (device_args, device_return_ty): (&'a [ArgumentOwned], Option<&'a TypeOwned>),
    (client_name, device_name): (&str, &str),
    (to_device, to_client): (&mut TypeCheck<'a>, &mut TypeCheck<'a>),
) -> Result<(), String> {
    if !args.is_empty() || !device_args.is_empty() {
        let as_fields = |args: &[ArgumentOwned], bundle: &ApiBundleOwned, name: &str| {
            ArgumentOwned::as_fields(args, bundle)
                .map(FieldsOwned::Named)
                .map_err(|e| format!("arguments on the {name}: {e:#}"))
        };
        let fields = as_fields(args, to_device.defs(0), client_name)?;
        let device_fields = as_fields(device_args, to_device.defs(1), device_name)?;
        to_device.noun = "argument";
        to_device.check_fields(
            &ElementSize::Unsized,
            &fields,
            &ElementSize::Unsized,
            &device_fields,
        )?;
    }
    match (return_ty, device_return_ty) {
        (None, None) => {}
        (Some(ty), Some(device_ty)) => to_client
            .within("return type", |c| c.check(device_ty, ty))
            .map_err(|e| format!("return type: {e}"))?,
        (Some(_), None) => return Err(format!("{device_name} returns nothing")),
        (None, Some(_)) => {
            return Err(format!(
                "{device_name} returns a value, {client_name} expects none"
            ));
        }
    }
    Ok(())
}

/// How the Rust signatures of a method or stream function differ between an `old` and a `new` version whose wire is
/// compatible (EVO-22): arguments added or removed at the end (with defaults), or promoted to a `#[flatten]` struct
/// or back. Handlers and client calls take other parameters, a break of the API crate's Rust API. `None` when they
/// take the same ones, or when the items aren't both methods or stream functions.
pub fn signature_change(old: &ApiItemKindOwned, new: &ApiItemKindOwned) -> Option<SignatureChange> {
    let args = |kind: &'_ ApiItemKindOwned| match kind {
        ApiItemKindOwned::Method { args, .. } | ApiItemKindOwned::StreamFn { args, .. } => {
            Some(args.clone())
        }
        _ => None,
    };
    let (old, new) = (args(old)?, args(new)?);
    let flattened = |args: &[ArgumentOwned]| match args {
        [arg] if arg.is_flatten() => Some(arg.ident.clone()),
        _ => None,
    };
    let (change, arguments_changed) = match (flattened(&old), flattened(&new)) {
        (None, Some(new)) => (
            format!(
                "{} argument(s) on the old version became the #[flatten] struct `{new}`",
                old.len()
            ),
            false,
        ),
        (Some(old), None) => (
            format!(
                "the #[flatten] struct `{old}` of the old version became {} argument(s)",
                new.len()
            ),
            false,
        ),
        _ if old.len() != new.len() => (
            format!(
                "takes {} argument(s) on the old version, {} on the new version",
                old.len(),
                new.len()
            ),
            true,
        ),
        _ => return None,
    };
    Some(SignatureChange {
        message: format!(
            "{change}: the same bytes on the wire, but other parameters for handlers and client calls"
        ),
        arguments_changed,
    })
}

/// What [signature_change] found.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SignatureChange {
    /// What changed, e.g. `takes 1 argument(s) on the old version, 2 on the new version: ...`.
    pub message: String,
    /// Arguments were added or removed at the end: wire-compatible, but what the new version writes and understands
    /// differs, a new wire revision (EVO-27). `false` for a promotion to a `#[flatten]` struct or back, the same
    /// bytes.
    pub arguments_changed: bool,
}

/// Crate and name of a trait or type, and its version. A type's name has its module path (`units::Volt`, API-46), as
/// a skipped one is named.
type Identity<'a> = (&'a FullVersionOwned, Cow<'a, str>);

fn trait_identity(bundle: &ApiBundleOwned, trait_idx: u32) -> Option<Identity<'_>> {
    let (crate_idx, name) = match bundle.traits.get(trait_idx as usize)? {
        ApiLevelLocationOwned::InLine { level, .. } => (level.crate_idx, level.trait_name.as_str()),
        ApiLevelLocationOwned::SkippedFullVersion {
            crate_idx,
            trait_name,
            ..
        } => (*crate_idx, trait_name.as_str()),
        ApiLevelLocationOwned::SkippedCompactVersion { .. } => return None,
    };
    Some((bundle.crate_version(crate_idx.0).ok()?, Cow::Borrowed(name)))
}

/// How [check_same_origin] found a trait or type of the same crate on both sides.
#[derive(Clone, Debug, PartialEq, Eq)]
enum Origin {
    /// One wire line, or protocol compatible crate versions: the same origin.
    Same,
    /// Crate versions that are not protocol compatible, of a crate that declares no wire line on either side: the two
    /// definitions decide (EVO-88), compared as one type or trait. The message is the refusal when a definition is not
    /// known on one side.
    ByDefinition(String),
}

/// The same trait or type of the same crate on both sides, from crates that talk: on one wire line when both declare
/// a wire version (EVO-26), so a Rust-only break of the crate (a new crate major) is not a wire break. A crate that
/// declares none (one saved before wire versions) at versions that are not protocol compatible is compared by its two
/// definitions instead ([Origin::ByDefinition], EVO-88): a version bump alone changes no shape.
fn check_same_origin(
    what: &str,
    (a, a_bundle): (&Identity, &ApiBundleOwned),
    (b, b_bundle): (&Identity, &ApiBundleOwned),
) -> Result<Origin, String> {
    if a.0.crate_id != b.0.crate_id || a.1 != b.1 {
        return Err(format!(
            "{what} {}::{} vs {}::{}",
            a.0.crate_id, a.1, b.0.crate_id, b.1
        ));
    }
    match (crate_wire_of(a_bundle, a.0), crate_wire_of(b_bundle, b.0)) {
        // the same crate version on both sides is one source, so one line; the root crate's own items look like
        // this after `compare` gave both bundles the old version, and their wire lines differ across a line break
        // by design (the items themselves are compared one by one)
        (Some(a_wire), Some(b_wire)) if a.0 != b.0 && !a_wire.same_line(&b_wire) => Err(format!(
            "{what} {} from {} on different wire lines: {a_wire} ({:?}) vs {b_wire} ({:?})",
            a.1, a.0.crate_id, a.0, b.0
        )),
        (Some(_), Some(_)) => Ok(Origin::Same),
        _ if !a.0.is_protocol_compatible(b.0) => Ok(Origin::ByDefinition(format!(
            "{what} {} from incompatible crate versions: {:?} vs {:?}, and its definition is not known on both \
             sides to compare them",
            a.1, a.0, b.0
        ))),
        _ => Ok(Origin::Same),
    }
}

/// Wire version `bundle` gives the crate `version` (EVO-26), `None` when it declares none.
fn crate_wire_of(bundle: &ApiBundleOwned, version: &FullVersionOwned) -> Option<WireVersion> {
    let idx = bundle.ext_crates.iter().position(|c| c == version)?;
    bundle.crate_wire(idx as u32)
}

/// Catches a definition that is different on each side under the same crate version, when one side has left it out
/// (with both in-line, they are compared by the evolution rules instead). Such a definition was not found by its
/// signature in the snapshots or in the definition cache. Only possible to check when both signatures are known.
fn check_same_definition(
    what: &str,
    (a, a_name): (&Identity, &str),
    (b, b_name): (&Identity, &str),
    a_signature: Option<Vec<u8>>,
    b_signature: Option<Vec<u8>>,
) -> Result<(), String> {
    let (Some(a_signature), Some(b_signature)) = (a_signature, b_signature) else {
        return Ok(());
    };
    if a.0 == b.0 && a_signature != b_signature {
        let v = &a.0.version;
        let cache = match ww_self::definition_cache::default_dir() {
            Some(dir) => dir.display().to_string(),
            None => "~/.wire_weaver/definitions".into(),
        };
        return Err(format!(
            "{what} {crate_id}::{name} {major}.{minor}.{patch} has signature {} on the {a_name} and {} on the \
             {b_name}, and the other definition is not known here (not in a snapshot, not in the definition cache \
             {cache}). Likely the two were built from different revisions of {crate_id}, a crate version that is not \
             published and changed without a version bump. Rebuild (reflash) both from one revision, or build the \
             other side once on this machine, so that codegen puts its definitions into {cache}",
            hex(&a_signature),
            hex(&b_signature),
            crate_id = a.0.crate_id,
            name = a.1,
            major = v.major.0,
            minor = v.minor.0,
            patch = v.patch.0,
        ));
    }
    Ok(())
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

/// Signature of a trait as two sides compare it (EVO-69): the shape signature, calculated for an in-line one
/// (definitions it refers to that are skipped are looked up in their crates' snapshots), the shape part of the reference
/// for a skipped one. An 8-byte reference saved before EVO-69 is a signature with docs; [normalize_references] turns
/// it into the shape signature where the definition it names is known.
fn trait_signature(
    resolver: &Resolver,
    bundle: &ApiBundleOwned,
    trait_idx: u32,
) -> Option<Vec<u8>> {
    match bundle.traits.get(trait_idx as usize)? {
        ApiLevelLocationOwned::InLine { .. } => {
            trait_signatures(resolver, bundle, trait_idx).map(|s| s.shape)
        }
        ApiLevelLocationOwned::SkippedFullVersion { signature, .. }
        | ApiLevelLocationOwned::SkippedCompactVersion { signature, .. } => {
            (!signature.is_empty()).then(|| signature::shape_part(signature).to_vec())
        }
    }
}

/// The generic definition `ty` is an instance of and its arguments: written as one, or a definition of `bundle` that
/// was instantiated from it.
fn instance<'t>(
    bundle: &'t ApiBundleOwned,
    ty: &'t TypeOwned,
) -> Option<(u32, &'t [GenericArgOwned])> {
    let made_from = match ty {
        TypeOwned::Instance { type_idx, args } => return Some((type_idx.0, args)),
        TypeOwned::OutOfLine { type_idx } => match bundle.types.get(type_idx.0 as usize)? {
            TypeLocationOwned::InLine { ty, .. } => match ty {
                TypeOwned::Struct(s) => s.instance_of.as_ref(),
                TypeOwned::Enum(e) => e.instance_of.as_ref(),
                _ => None,
            },
            TypeLocationOwned::SkippedFullVersion { .. } => None,
        },
        _ => None,
    }?;
    Some((made_from.type_idx.0, &made_from.args))
}

/// Signature of a type as two sides compare it, see [trait_signature].
fn type_signature(resolver: &Resolver, bundle: &ApiBundleOwned, type_idx: u32) -> Option<Vec<u8>> {
    match bundle.types.get(type_idx as usize)? {
        TypeLocationOwned::InLine { .. } => {
            type_signatures(resolver, bundle, type_idx).map(|s| s.shape)
        }
        TypeLocationOwned::SkippedFullVersion { signature, .. } => {
            (!signature.is_empty()).then(|| signature::shape_part(signature).to_vec())
        }
    }
}

/// Signatures of the in-line trait `trait_idx` of `bundle`, over the definitions its references name: a skipped one
/// is the superseded definition with that signature (EVO-68), else the one in the snapshot of its crate version. A
/// snapshot's definition keeps the signature it was saved with after a snapshot it refers to was refreshed in place.
fn trait_signatures(
    resolver: &Resolver,
    bundle: &ApiBundleOwned,
    trait_idx: u32,
) -> Option<signature::Signatures> {
    signature::trait_signatures_by_reference(
        bundle,
        trait_idx,
        &|v| known(resolver, v),
        &|kind, v, name, reference| superseded(resolver, kind, v, name, reference),
    )
    .ok()
}

/// Signatures of the in-line type `type_idx` of `bundle`, see [trait_signatures].
fn type_signatures(
    resolver: &Resolver,
    bundle: &ApiBundleOwned,
    type_idx: u32,
) -> Option<signature::Signatures> {
    signature::type_signatures_by_reference(
        bundle,
        type_idx,
        &|v| known(resolver, v),
        &|kind, v, name, reference| superseded(resolver, kind, v, name, reference),
    )
    .ok()
}

/// Whether the in-line trait `trait_idx` of `bundle` is the definition `reference` names, docs aside.
fn trait_named(
    resolver: &Resolver,
    bundle: &ApiBundleOwned,
    trait_idx: u32,
    reference: &[u8],
) -> bool {
    trait_signatures(resolver, bundle, trait_idx)
        .is_some_and(|s| s.matches(reference).is_same_shape())
}

/// Whether the in-line type `type_idx` of `bundle` is the definition `reference` names, docs aside.
fn type_named(
    resolver: &Resolver,
    bundle: &ApiBundleOwned,
    type_idx: u32,
    reference: &[u8],
) -> bool {
    type_signatures(resolver, bundle, type_idx)
        .is_some_and(|s| s.matches(reference).is_same_shape())
}

/// A trait or type of another crate a bundle leaves out: its crate version and (qualified) name.
pub type Referenced = (Kind, FullVersionOwned, String);

/// Turns every reference of `bundle` (the signature bytes of a `Skipped*` location) into the shape signature of the
/// definition it names, so that two sides compare definitions, never doc comments or the form of a reference (EVO-69):
/// 16 bytes are cut to their shape part, and an 8-byte one saved before EVO-69 (a signature with docs) is looked up
/// among the definitions known here: the snapshot of its crate version, `definitions` (the source's,
/// EVO-67) and the superseded ones (EVO-68). One found nowhere is left as it is. Returns both signatures of the
/// definition each reference names, where known: two sides whose shapes agree and whose signatures with docs differ
/// have other docs of a dependency.
pub fn normalize_references(
    bundle: &mut ApiBundleOwned,
    definitions: &[&ApiBundleOwned],
    resolver: &Resolver,
) -> std::collections::HashMap<Referenced, signature::Signatures> {
    let mut docs = std::collections::HashMap::new();
    let mut resolved = vec![];
    for (idx, location) in bundle.types.iter().enumerate() {
        if let TypeLocationOwned::SkippedFullVersion {
            crate_idx,
            type_name,
            signature,
        } = location
            && let Ok(version) = bundle.crate_version(crate_idx.0)
        {
            let key = (Kind::Type, version.clone(), type_name.clone());
            resolved.push((
                Kind::Type,
                idx,
                resolve_reference(&key, signature, definitions, resolver),
            ));
            if let Some((shape, Some(with_docs))) = &resolved.last().unwrap().2 {
                docs.insert(
                    key,
                    signature::Signatures {
                        shape: shape.clone(),
                        with_docs: with_docs.clone(),
                    },
                );
            }
        }
    }
    for (idx, location) in bundle.traits.iter().enumerate() {
        if let ApiLevelLocationOwned::SkippedFullVersion {
            crate_idx,
            trait_name,
            signature,
        } = location
            && let Ok(version) = bundle.crate_version(crate_idx.0)
        {
            let key = (Kind::Trait, version.clone(), trait_name.clone());
            resolved.push((
                Kind::Trait,
                idx,
                resolve_reference(&key, signature, definitions, resolver),
            ));
            if let Some((shape, Some(with_docs))) = &resolved.last().unwrap().2 {
                docs.insert(
                    key,
                    signature::Signatures {
                        shape: shape.clone(),
                        with_docs: with_docs.clone(),
                    },
                );
            }
        }
    }
    for (kind, idx, found) in resolved {
        let Some((shape, _)) = found else {
            continue;
        };
        match kind {
            Kind::Type => {
                if let TypeLocationOwned::SkippedFullVersion { signature, .. } =
                    &mut bundle.types[idx]
                {
                    *signature = shape;
                }
            }
            Kind::Trait => {
                if let ApiLevelLocationOwned::SkippedFullVersion { signature, .. } =
                    &mut bundle.traits[idx]
                {
                    *signature = shape;
                }
            }
        }
    }
    docs
}

/// The shape signature `reference` names and its signature with docs where known, see [normalize_references].
fn resolve_reference(
    (kind, version, name): &Referenced,
    reference: &[u8],
    definitions: &[&ApiBundleOwned],
    resolver: &Resolver,
) -> Option<(Vec<u8>, Option<Vec<u8>>)> {
    if let Some(docs) = signature::docs_part(reference) {
        return Some((
            signature::shape_part(reference).to_vec(),
            Some(docs.to_vec()),
        ));
    }
    if reference.len() != signature::SIGNATURE_LEN {
        return None;
    }
    let in_line = |bundle: &ApiBundleOwned| -> Option<signature::Signatures> {
        let idx = match kind {
            Kind::Type => bundle
                .types
                .iter()
                .enumerate()
                .find_map(|(idx, l)| match l {
                    TypeLocationOwned::InLine { ty, .. } => user_type_identity(bundle, ty)
                        .is_some_and(|(v, n)| v == version && n == name.as_str())
                        .then_some(idx),
                    _ => None,
                })?,
            Kind::Trait => (0..bundle.traits.len()).find(|idx| {
                matches!(bundle.traits[*idx], ApiLevelLocationOwned::InLine { .. })
                    && trait_identity(bundle, *idx as u32)
                        .is_some_and(|(v, n)| v == version && n == name.as_str())
            })?,
        };
        match kind {
            Kind::Type => type_signatures(resolver, bundle, idx as u32),
            Kind::Trait => trait_signatures(resolver, bundle, idx as u32),
        }
    };
    let candidates = known(resolver, version)
        .into_iter()
        .chain(definitions.iter().copied())
        .chain(superseded(resolver, *kind, version, name, reference))
        .filter_map(in_line);
    for candidate in candidates {
        match candidate.matches(reference) {
            signature::Match::Exact => return Some((candidate.shape, Some(candidate.with_docs))),
            signature::Match::Shape | signature::Match::DocsDiffer => {
                return Some((candidate.shape, None));
            }
            signature::Match::No => {}
        }
    }
    None
}

/// Deepest nesting of [TypeCheck::check]: types nested [MAX_DEPTH](ww_self::generics::MAX_DEPTH) levels on both
/// sides, a self-referential one written out a few levels further on one side.
const MAX_CHECK_DEPTH: usize = 4 * ww_self::generics::MAX_DEPTH;

/// Checks that a value written as one type can be read as the other.
pub struct TypeCheck<'a> {
    /// Generic definitions that one side uses and has no definition of, while the other side has one: the two can't
    /// be compared, which is an error of the whole comparison, never a verdict (a placeholder compared with the real
    /// type would read its bounds as `Unbounded` and its fields as unknown). Each names the type.
    pub missing: Vec<String>,
    writer: &'a ApiBundleOwned,
    reader: &'a ApiBundleOwned,
    writer_name: &'static str,
    reader_name: &'static str,
    /// Struct and enum definitions (by address, in-line ones too) already compared or being compared, to stop on
    /// self-referential types: also when one side writes them out a level further than the other, as a bundle from
    /// a device can.
    seen: HashSet<(*const TypeOwned, *const TypeOwned)>,
    /// Nesting depth of [Self::check] calls, bounded by [MAX_CHECK_DEPTH].
    depth: usize,
    /// A smaller max length on the reader is an error, see [Bounds].
    strict_bounds: bool,
    /// The writer is the older version: a variant of a set the reader lacks was removed, not added (INT-27).
    writer_older: bool,
    /// Smaller max lengths on the reader found when they are not an error.
    pub narrower: Vec<String>,
    /// A smaller max length on the reader was an error.
    pub lowered: bool,
    /// The rule a failed check broke, when it is not the general one of a resource or a type: a marker argument
    /// ([Rule::Meaning]) or a bound ([Rule::Bound]) changed.
    pub rule: Option<Rule>,
    /// Transparent wrappers on one side only, with their plain field on the other: compatible.
    pub unwrapped: Vec<Unwrapped>,
    /// Properties that the writer, a client, observes and the reader, its device, doesn't: compatible unless the
    /// client is the old side, the device refuses to observe them and answers reads (EVO-118).
    pub observe_gained: Vec<String>,
    /// The deepest trait, type or marker whose own identity a failed check found to differ (EVO-21), set once, on
    /// the way out of the check that found it; an outer wrap (a struct or trait containing it) leaves it alone.
    pub root: Option<RootCause>,
    /// Arguments, fields and variants leading to the type being checked, for [Self::unwrapped].
    path: Vec<String>,
    /// The writer's and the reader's bundle with skipped definitions put back from their crates' snapshots, made the
    /// first time a marker is compared by its definition (EVO-17). Indices of the bundle stay valid in it.
    defs: [OnceCell<ApiBundleOwned>; 2],
    /// What the next [Self::check_fields] calls its fields in messages: `argument` for the arguments of a method
    /// (EVO-22), `field` otherwise (reset by it for nested types).
    noun: &'static str,
    /// Whether a definition one side left out is checked by its signature, see [Self::compare_signatures].
    compare_signatures: bool,
    /// See [Self::own_types_by_name].
    own_types_by_name: bool,
    /// See [Self::definitions].
    definitions: &'a [&'a ApiBundleOwned],
    /// See [Self::resolver].
    resolver: &'a Resolver,
    /// The writer's and the reader's bundle as given, which [Self::with_bundle] doesn't swap: where [Self::moves]
    /// starts.
    tops: [&'a ApiBundleOwned; 2],
    /// Types and markers that moved (`#[moved_from]`, EVO-97), collected the first time two places differ.
    moves: OnceCell<Moves>,
}

/// Type with out-of-line references resolved.
enum ResolvedTy<'a> {
    Ty(&'a TypeOwned),
    /// Type definition is not in the bundle, only where it comes from.
    Skipped(Identity<'a>),
}

impl<'a> TypeCheck<'a> {
    pub fn new(
        writer: &'a ApiBundleOwned,
        reader: &'a ApiBundleOwned,
        writer_name: &'static str,
        reader_name: &'static str,
    ) -> Self {
        TypeCheck {
            writer,
            reader,
            writer_name,
            reader_name,
            seen: HashSet::new(),
            depth: 0,
            strict_bounds: false,
            writer_older: false,
            narrower: vec![],
            lowered: false,
            rule: None,
            unwrapped: vec![],
            observe_gained: vec![],
            root: None,
            path: vec![],
            defs: Default::default(),
            noun: "field",
            compare_signatures: true,
            own_types_by_name: false,
            missing: vec![],
            resolver: Resolver::global(),
            definitions: &[],
            tops: [writer, reader],
            moves: OnceCell::new(),
        }
    }

    /// The types and markers that moved (EVO-97), as both sides, [Self::definitions] and the snapshots of every crate
    /// the two sides refer to list them.
    fn moves(&self) -> &Moves {
        self.moves.get_or_init(|| {
            let resolver = self.resolver;
            // a top lists its own crate's moves itself: only the crates it depends on are looked up, and a lookup
            // of a crate no source has costs a scan of Cargo's sources in every process
            let own: Vec<&FullVersionOwned> = self
                .tops
                .iter()
                .filter_map(|b| b.ext_crates.first())
                .collect();
            let snapshots = self
                .tops
                .iter()
                .flat_map(|b| b.ext_crates.iter().skip(1))
                .filter(|version| !own.contains(version))
                .filter_map(|version| known(resolver, version));
            Moves::collect(
                self.tops
                    .into_iter()
                    .chain(self.definitions.iter().copied())
                    .chain(snapshots),
            )
        })
    }

    /// Whether two types of other places, `a` and `b`, are one type that moved (`#[moved_from]`, EVO-97).
    fn moved(&self, a: &Identity, b: &Identity) -> bool {
        (a.0.crate_id != b.0.crate_id || a.1 != b.1)
            && self
                .moves()
                .same((&a.0.crate_id, &a.1), (&b.0.crate_id, &b.1))
    }

    /// Notes a type of the writer at `w` read as the one at `r` it moved to (or from): the same type, compared by its
    /// shape (EVO-97).
    fn note_moved(&mut self, w: &Identity, r: &Identity) {
        self.note_compatible(Unwrapped {
            path: self.path.clone(),
            writer_name: self.writer_name,
            written: format!("{}::{}", w.0.crate_id, w.1),
            read: format!("{}::{}", r.0.crate_id, r.1),
            same: "moved (#[moved_from])",
        });
    }

    /// A struct or enum of the crate itself (the first crate of both bundles) is only the same type as one of the
    /// same name, never compared field by field with another one: across a wire break (EVO-40), where the bytes
    /// are incompatible anyway and a type replaced by another (`Sample` by `Batch`) reads better as a replacement.
    pub fn own_types_by_name(mut self, by_name: bool) -> Self {
        self.own_types_by_name = by_name;
        self
    }

    /// [Self::own_types_by_name]: the writer's and the reader's own types `w` and `r` have other names.
    fn replaced(&self, w: &TypeOwned, r: &TypeOwned) -> Option<String> {
        fn own(ty: &TypeOwned) -> Option<&str> {
            match ty {
                TypeOwned::Struct(s) if s.crate_idx.0 == 0 => Some(s.ident.as_str()),
                TypeOwned::Enum(e) if e.crate_idx.0 == 0 => Some(e.ident.as_str()),
                _ => None,
            }
        }
        if !self.own_types_by_name {
            return None;
        }
        let (w_name, r_name) = (own(w)?, own(r)?);
        if let (Some(w_id), Some(r_id)) = (
            user_type_identity(self.writer, w),
            user_type_identity(self.reader, r),
        ) && self.moved(&w_id, &r_id)
        {
            return None;
        }
        (w_name != r_name).then(|| {
            format!(
                "{w_name} on the {}, {r_name} on the {}: another type, not compared field by field",
                self.writer_name, self.reader_name
            )
        })
    }

    /// Whether a trait or type one side left out (by crate version and signature) is checked to have the same
    /// signature on the other side. Off when the two sides' signatures come from different shapes of the API model:
    /// a snapshot saved by an older wire_weaver, before a field of the model that signatures include (EVO-22's
    /// argument defaults), computed them over other bytes. Off, two signatures that differ still have their two
    /// definitions compared when both are known (EVO-67, EVO-68), as a signature that names a known definition was
    /// made over the same bytes; only one that names nothing known is let through unchecked (EVO-70).
    pub fn compare_signatures(mut self, compare: bool) -> Self {
        self.compare_signatures = compare;
        self
    }

    /// Runs `f` with `segment` (a field, an argument) added to [Self::path].
    fn within<R>(&mut self, segment: &str, f: impl FnOnce(&mut Self) -> R) -> R {
        self.path.push(segment.to_string());
        let result = f(self);
        self.path.pop();
        result
    }

    pub fn strict_bounds(mut self, strict: bool) -> Self {
        self.strict_bounds = strict;
        self
    }

    /// The writer is the older version of the two, the reader the newer one.
    pub fn writer_older(mut self, older: bool) -> Self {
        self.writer_older = older;
        self
    }

    /// Max lengths of a list or string on both sides, `None` for none.
    fn check_bound(&mut self, w: Option<u32>, r: Option<u32>) -> Result<(), String> {
        let narrower = match (w, r) {
            (_, None) => false,
            (None, Some(_)) => true,
            (Some(w), Some(r)) => r < w,
        };
        if !narrower {
            return Ok(());
        }
        let show = |len: Option<u32>| match len {
            Some(len) => format!("max length {len}"),
            None => "no max length".to_string(),
        };
        let msg = format!(
            "{} on the {}, {} on the {}",
            show(w),
            self.writer_name,
            show(r),
            self.reader_name
        );
        if self.strict_bounds {
            self.lowered = true;
            return Err(format!(
                "{msg}: longer values the {} writes are rejected by the {}",
                self.writer_name, self.reader_name
            ));
        }
        self.narrower.push(msg);
        Ok(())
    }

    pub fn check(&mut self, w: &TypeOwned, r: &TypeOwned) -> Result<(), String> {
        if self.depth >= MAX_CHECK_DEPTH {
            return Err(format!(
                "types are nested deeper than {MAX_CHECK_DEPTH} levels, can't compare them"
            ));
        }
        self.depth += 1;
        let result = self.check_inner(w, r);
        self.depth -= 1;
        result
    }

    fn check_inner(&mut self, w: &TypeOwned, r: &TypeOwned) -> Result<(), String> {
        // before the wrappers: a placeholder on one side is no plain number to compare with the other's wrapper
        if let Some(missing) = self.missing_definition(w, r) {
            self.missing.push(missing.clone());
            return Err(missing);
        }
        // one definition from a snapshot, which leaves its generics open, the other from a source that has them
        // instantiated: the same generic is compared as two instances of it, before a wrapper is taken off one side
        if matches!(w, TypeOwned::Instance { .. }) != matches!(r, TypeOwned::Instance { .. })
            && let (Some(wi), Some(ri)) = (instance(self.writer, w), instance(self.reader, r))
            && let (Some((wc, wn)), Some((rc, rn))) =
                (def_name(self.writer, wi.0), def_name(self.reader, ri.0))
            && wc == rc
            && wn == rn
        {
            return self.check_instances(wi, ri);
        }
        if let Some(result) = self.check_wrappers(w, r) {
            return result;
        }
        // instances are left after ww_self::generics::prepare only when their definition is not known
        match (w, r) {
            (
                TypeOwned::Instance {
                    type_idx: wi,
                    args: wa,
                },
                TypeOwned::Instance {
                    type_idx: ri,
                    args: ra,
                },
            ) => return self.check_instances((wi.0, wa), (ri.0, ra)),
            (TypeOwned::Instance { .. }, _) | (_, TypeOwned::Instance { .. }) => {
                return Err(format!(
                    "{} on the {}, {} on the {}: a generic type definition is not available on one side",
                    describe(w),
                    self.writer_name,
                    describe(r),
                    self.reader_name
                ));
            }
            _ => {}
        }
        let (w_ty, r_ty) = (w, r);
        let (w, r) = match (resolve(self.writer, w)?, resolve(self.reader, r)?) {
            (ResolvedTy::Ty(w), ResolvedTy::Ty(r)) => (w, r),
            (w, r) => {
                let (w_in_line, r_in_line) = (
                    match &w {
                        ResolvedTy::Ty(ty) => Some(*ty),
                        ResolvedTy::Skipped(_) => None,
                    },
                    match &r {
                        ResolvedTy::Ty(ty) => Some(*ty),
                        ResolvedTy::Skipped(_) => None,
                    },
                );
                let identity = |bundle, resolved| match resolved {
                    ResolvedTy::Skipped(identity) => Some(identity),
                    ResolvedTy::Ty(ty) => user_type_identity(bundle, ty),
                };
                let (Some(w), Some(r)) = (identity(self.writer, w), identity(self.reader, r))
                else {
                    if let Some(missing) = self.missing_skipped_definition(w_ty, r_ty) {
                        self.missing.push(missing.clone());
                        return Err(missing);
                    }
                    return Err("type definition is not available on one side".into());
                };
                if self.moved(&w, &r) {
                    return self
                        .check_moved((w_ty, w_in_line, &w), (r_ty, r_in_line, &r))
                        .inspect_err(|_| self.note_root("type", &w));
                }
                let origin = check_same_origin("type", (&w, self.writer), (&r, self.reader))
                    .inspect_err(|_| self.note_root("type", &w))?;
                let signature = |bundle, ty: &TypeOwned| match ty {
                    TypeOwned::OutOfLine { type_idx } => {
                        type_signature(self.resolver, bundle, type_idx.0)
                    }
                    _ => None,
                };
                let (w_signature, r_signature) =
                    (signature(self.writer, w_ty), signature(self.reader, r_ty));
                // one crate version defined differently on each side (changed without a version bump, a version
                // not published), or two versions of a crate on no wire line (EVO-88): compared by the two
                // definitions when both are known (EVO-67)
                let by_definition = matches!(origin, Origin::ByDefinition(_));
                if let (Some(w_signature), Some(r_signature)) = (&w_signature, &r_signature)
                    && (by_definition || w.0 == r.0 && w_signature != r_signature)
                    && let Some((wb, wd)) = self.definition(self.writer, w_ty, &w, w_signature)
                    && let Some((rb, rd)) = self.definition(self.reader, r_ty, &r, r_signature)
                {
                    return self
                        .with_bundle(0, wb, |c| c.with_bundle(1, rb, |c| c.check(wd, rd)))
                        .inspect_err(|_| self.note_root("type", &w));
                }
                if let Origin::ByDefinition(refused) = origin {
                    self.note_root("type", &w);
                    return Err(refused);
                }
                // a signature made over other bytes (an older snapshot format) names no definition known here
                if !self.compare_signatures {
                    return Ok(());
                }
                return check_same_definition(
                    "type",
                    (&w, self.writer_name),
                    (&r, self.reader_name),
                    w_signature,
                    r_signature,
                )
                .inspect_err(|_| self.note_root("type", &w));
            }
        };
        if matches!(w, TypeOwned::Struct(_) | TypeOwned::Enum(_))
            && matches!(r, TypeOwned::Struct(_) | TypeOwned::Enum(_))
            && !self.seen.insert((w as *const _, r as *const _))
        {
            return Ok(());
        }
        if let Some(replaced) = self.replaced(w, r) {
            return Err(replaced);
        }
        // kept whole (not yet destructured), for `note_root` on the Struct/Enum arms below
        let resolved_r = r;
        use TypeOwned::*;
        match (w, r) {
            // parameters of generic definitions, compared by position (the names don't matter)
            (Param(w_idx), Param(r_idx)) if w_idx == r_idx => Ok(()),
            (
                MaxLen {
                    max_len: Length::Param(w_idx),
                    ty: w,
                },
                MaxLen {
                    max_len: Length::Param(r_idx),
                    ty: r,
                },
            ) if w_idx == r_idx => self.check(w, r),
            (
                MaxLen { max_len, ty: w },
                MaxLen {
                    max_len: r_max_len,
                    ty: r,
                },
            ) => {
                self.check_bound(Some(fixed(max_len)?), Some(fixed(r_max_len)?))?;
                self.check(w, r)
            }
            (MaxLen { max_len, ty: w }, r) => {
                self.check_bound(Some(fixed(max_len)?), None)?;
                self.check(w, r)
            }
            (w, MaxLen { max_len, ty: r }) => {
                self.check_bound(None, Some(fixed(max_len)?))?;
                self.check(w, r)
            }
            // a Series of T evolves as T does (SW-60)
            // TODO(CLT-29): a field's #[series(opaque)] changed is other bytes inside a Series only
            (Vec(w), Vec(r)) | (Box(w), Box(r)) | (Series(w), Series(r)) => self.check(w, r),
            (Option { some_ty: w }, Option { some_ty: r }) => self.check(w, r),
            (Array { len, ty: w }, Array { len: r_len, ty: r }) => {
                if len != r_len {
                    return Err(format!(
                        "[_; {}] vs [_; {}]",
                        len.human_name(&[]),
                        r_len.human_name(&[])
                    ));
                }
                self.check(w, r)
            }
            (
                Result { ok_ty, err_ty },
                Result {
                    ok_ty: r_ok_ty,
                    err_ty: r_err_ty,
                },
            ) => {
                self.check(ok_ty, r_ok_ty)?;
                self.check(err_ty, r_err_ty)
            }
            (Tuple(w), Tuple(r)) => {
                if w.len() != r.len() {
                    return Err(format!("tuple of {} vs tuple of {}", w.len(), r.len()));
                }
                for (i, (w, r)) in w.iter().zip(r).enumerate() {
                    self.within(&format!(".{i}"), |c| c.check(w, r))
                        .map_err(|e| format!(".{i}: {e}"))?;
                }
                Ok(())
            }
            (Struct(w), Struct(r)) => self.check_struct(w, r).map_err(|e| {
                self.note_root_ty("type", resolved_r);
                format!("struct {}: {e}", r.ident)
            }),
            (Enum(w), Enum(r)) => self.check_enum(w, r).map_err(|e| {
                self.note_root_ty("type", resolved_r);
                format!("enum {}: {e}", r.ident)
            }),
            (EnumSet(w), EnumSet(r)) => self.check_enum_set(w, r),
            // a char is incompatible with every other type, the UNib32 of the same bytes included
            (Bool, Bool)
            | (Char, Char)
            | (Flag, Flag)
            | (String, String)
            | (RawUnsized, RawUnsized) => Ok(()),
            (NumericAny(_), NumericAny(_))
            | (Range(_), Range(_))
            | (RangeInclusive(_), RangeInclusive(_))
                if w == r =>
            {
                Ok(())
            }
            _ => Err(format!(
                "{} on the {}, {} on the {}",
                describe(w),
                self.writer_name,
                describe(r),
                self.reader_name
            )),
        }
    }

    /// A type of the writer at `w` read as the one at `r` it moved to or from (`#[moved_from]`, EVO-97): compared by
    /// its two definitions, which both sides must know. Each side gives the type as written, its definition when
    /// in-line, and its place.
    fn check_moved<'t>(
        &mut self,
        (w_ty, w_in_line, w): (&TypeOwned, Option<&'t TypeOwned>, &Identity),
        (r_ty, r_in_line, r): (&TypeOwned, Option<&'t TypeOwned>, &Identity),
    ) -> Result<(), String>
    where
        'a: 't,
    {
        let find = |c: &Self, bundle: &'a ApiBundleOwned, ty: &TypeOwned, identity: &Identity| {
            let TypeOwned::OutOfLine { type_idx } = ty else {
                return None;
            };
            let signature = type_signature(c.resolver, bundle, type_idx.0)?;
            c.definition(bundle, ty, identity, &signature)
        };
        let w_def = match w_in_line {
            Some(ty) => Some((self.writer, ty)),
            None => find(self, self.writer, w_ty, w),
        };
        let r_def = match r_in_line {
            Some(ty) => Some((self.reader, ty)),
            None => find(self, self.reader, r_ty, r),
        };
        let (Some((wb, wd)), Some((rb, rd))) = (w_def, r_def) else {
            return Err(format!(
                "type {}::{} on the {}, {}::{} on the {}: one type that moved (#[moved_from]), but its definition \
                 is not known on both sides to compare them",
                w.0.crate_id, w.1, self.writer_name, r.0.crate_id, r.1, self.reader_name
            ));
        };
        self.with_bundle(0, wb, |c| c.with_bundle(1, rb, |c| c.check(wd, rd)))?;
        self.note_moved(w, r);
        Ok(())
    }

    /// Whether `type_idx`'s definition (an `Instance`'s generic template) is found, in-line or skipped: the
    /// embedded snapshot of its crate version, or [Self::definitions] (EVO-67 — a dependency changed in place,
    /// without a version bump, so the two sides disagree on its signature; the side that doesn't match the
    /// embedded snapshot can still be resolved from the source it was walked from), or among the superseded
    /// definitions of that crate version (EVO-68 — its snapshot was refreshed in place since).
    fn generic_def_known(&self, bundle: &'a ApiBundleOwned, type_idx: u32) -> bool {
        let resolver = self.resolver;
        match bundle.types.get(type_idx as usize) {
            Some(TypeLocationOwned::InLine { .. }) => true,
            Some(TypeLocationOwned::SkippedFullVersion {
                crate_idx,
                type_name,
                signature,
            }) => {
                let Ok(version) = bundle.crate_version(crate_idx.0) else {
                    return false;
                };
                let identity: Identity<'a> = (version, Cow::Borrowed(type_name.as_str()));
                known(resolver, version)
                    .into_iter()
                    .chain(self.definitions.iter().copied())
                    .any(|candidate| {
                        defined_in(resolver, candidate, &identity, signature).is_some()
                    })
                    // replaced by an in-place refresh of its snapshot (EVO-68)
                    || superseded(resolver, Kind::Type, version, type_name, signature).is_some()
            }
            None => false,
        }
    }

    /// An instance of a generic definition one side doesn't have (left out of a snapshot by a signature that no
    /// known snapshot holds a definition of), compared with the other side's type, whose definition is known: what
    /// can't be compared, naming the definition. Without it, the instance is no wrapper [wrapper] knows, so its
    /// bounds would read as `Unbounded` and its field as unknown, a wrong verdict. Two instances neither side has a
    /// definition of are compared by identity and signature instead ([Self::check_instances]).
    fn missing_definition(&self, w: &TypeOwned, r: &TypeOwned) -> Option<String> {
        // in-line, or left out of a snapshot by a signature a known snapshot or self.definitions has, is
        // compared by what it is
        let unknown = |bundle: &'a ApiBundleOwned, ty: &TypeOwned| match ty {
            TypeOwned::Instance { type_idx, .. } if !self.generic_def_known(bundle, type_idx.0) => {
                Some(type_idx.0)
            }
            _ => None,
        };
        let (side, bundle, type_idx) = match (unknown(self.writer, w), unknown(self.reader, r)) {
            (None, None) | (Some(_), Some(_)) => return None,
            (Some(idx), None) => (self.writer_name, self.writer, idx),
            (None, Some(idx)) => (self.reader_name, self.reader, idx),
        };
        let other = if side == self.writer_name {
            self.reader_name
        } else {
            self.writer_name
        };
        let name = skipped_name(bundle, type_idx)
            .or_else(|| def_name(bundle, type_idx).map(|(krate, name)| format!("{krate}::{name}")))
            .unwrap_or_else(|| format!("generic type #{type_idx}"));
        let (other_bundle, other_ty) = if side == self.writer_name {
            (self.reader, r)
        } else {
            (self.writer, w)
        };
        Some(format!(
            "no definition of the generic type {name} that the {side} uses: it was left out by its signature, and \
             neither version nor the known snapshots hold that definition, so it can't be compared with the {other}'s \
             {}. Likely the {side} was saved against another revision of that crate version (one not published, \
             changed without a version bump): save the {side}'s snapshot again if its version is not released",
            type_name(other_bundle, other_ty)
        ))
    }

    /// A type one side left out by its signature, that no embedded snapshot has a definition of, compared with a
    /// type of the other side that is no named struct or enum (`ww_block::Lease` from a snapshot saved before it was
    /// added, against the `u32` it replaced): what can't be compared, naming the definition. `None` when `w` and `r`
    /// are not such a pair.
    fn missing_skipped_definition(&self, w: &TypeOwned, r: &TypeOwned) -> Option<String> {
        let unknown = |bundle: &ApiBundleOwned, ty: &TypeOwned| match ty {
            TypeOwned::OutOfLine { type_idx }
                if matches!(
                    bundle.types.get(type_idx.0 as usize),
                    Some(TypeLocationOwned::SkippedFullVersion { .. })
                ) && skipped_def(self.resolver, bundle, type_idx.0).is_none() =>
            {
                skipped_name(bundle, type_idx.0)
            }
            _ => None,
        };
        let (side, other, name, other_bundle, other_ty) =
            match (unknown(self.writer, w), unknown(self.reader, r)) {
                (Some(name), None) => (self.writer_name, self.reader_name, name, self.reader, r),
                (None, Some(name)) => (self.reader_name, self.writer_name, name, self.writer, w),
                _ => return None,
            };
        Some(format!(
            "no definition of the type {name} that the {side} uses: it was left out by its signature, and no known \
             snapshot holds that definition, so it can't be compared with the {other}'s {}. Likely that crate \
             version's snapshot and the {side} come from different revisions of it (a version not published, changed \
             without a version bump): save the snapshot that is out of date again if its version is not released \
             (`ww api save`, `just save-snapshots` for ww_stdlib)",
            type_name(other_bundle, other_ty)
        ))
    }

    /// Instances of generic definitions that are not known: the same definition, the same arguments.
    fn check_instances(
        &mut self,
        (wi, wa): (u32, &[GenericArgOwned]),
        (ri, ra): (u32, &[GenericArgOwned]),
    ) -> Result<(), String> {
        let identity = |bundle: &'a ApiBundleOwned, idx: u32| match bundle.types.get(idx as usize) {
            Some(TypeLocationOwned::InLine { ty, .. }) => user_type_identity(bundle, ty),
            Some(TypeLocationOwned::SkippedFullVersion {
                crate_idx,
                type_name,
                ..
            }) => Some((
                bundle.crate_version(crate_idx.0).ok()?,
                Cow::Borrowed(type_name.as_str()),
            )),
            None => None,
        };
        let (Some(w), Some(r)) = (identity(self.writer, wi), identity(self.reader, ri)) else {
            return Err("bad API bundle: no generic type definition".into());
        };
        let origin = check_same_origin("type", (&w, self.writer), (&r, self.reader))
            .inspect_err(|_| self.note_root("type", &w))?;
        let (w_signature, r_signature) = (
            type_signature(self.resolver, self.writer, wi),
            type_signature(self.resolver, self.reader, ri),
        );
        // same crate version, signatures differ (changed without a version bump, a version not published,
        // EVO-67): compared by the two definitions when both are known, instead of requiring equal
        // signatures, the same fallback `Checker::check`'s plain `resolve()` path has for a non-generic
        // skipped type. `wd`/`rd` are the generic definitions themselves (`IndexFrom1<Of, T, B>`); the
        // instantiated arguments (`wa`/`ra`) are still checked below either way.
        let by_definition = matches!(origin, Origin::ByDefinition(_));
        let evo_67 = match (&w_signature, &r_signature) {
            (Some(w_sig), Some(r_sig)) if by_definition || w.0 == r.0 && w_sig != r_sig => Some((
                self.definition(
                    self.writer,
                    &TypeOwned::OutOfLine {
                        type_idx: UNib32(wi),
                    },
                    &w,
                    w_sig,
                ),
                self.definition(
                    self.reader,
                    &TypeOwned::OutOfLine {
                        type_idx: UNib32(ri),
                    },
                    &r,
                    r_sig,
                ),
            )),
            _ => None,
        };
        match (evo_67, origin) {
            (Some((Some((wb, wd)), Some((rb, rd)))), _) => self
                .with_bundle(0, wb, |c| c.with_bundle(1, rb, |c| c.check(wd, rd)))
                .inspect_err(|_| self.note_root("type", &w))?,
            // two versions of a crate on no wire line, a definition not known on one side (EVO-88)
            (_, Origin::ByDefinition(refused)) => {
                self.note_root("type", &w);
                return Err(refused);
            }
            // a signature made over other bytes (an older snapshot format) names no definition known here
            _ if !self.compare_signatures => {}
            _ => check_same_definition(
                "type",
                (&w, self.writer_name),
                (&r, self.reader_name),
                w_signature,
                r_signature,
            )
            .inspect_err(|_| self.note_root("type", &w))?,
        }
        if wa.len() != ra.len() {
            return Err(format!(
                "{} with {} arguments vs {}",
                w.1,
                wa.len(),
                ra.len()
            ));
        }
        let markers = type_def(self.resolver, self.writer, wi)
            .map(marker_params)
            .unwrap_or_default();
        // the markers and every other argument are all checked, so a scale and a storage type that changed together
        // are both reported
        let mut differences = vec![];
        if let Err(e) = self.check_markers(&w.1, &markers, wa, ra) {
            differences.push(e);
        }
        for (i, (w_arg, r_arg)) in wa.iter().zip(ra).enumerate() {
            if markers.iter().any(|(m, _)| *m == i) {
                continue;
            }
            match (w_arg, r_arg) {
                (GenericArgOwned::Type(w_ty), GenericArgOwned::Type(r_ty)) => {
                    if let Err(e) = self.check(w_ty, r_ty) {
                        differences.push(format!("argument {i} of {}: {e}", w.1));
                    }
                }
                (GenericArgOwned::Const(w_value), GenericArgOwned::Const(r_value))
                    if w_value == r_value => {}
                _ => differences.push(format!("argument {i} of {}: {w_arg:?} vs {r_arg:?}", w.1)),
            }
        }
        if differences.is_empty() {
            Ok(())
        } else {
            Err(differences.join("; "))
        }
    }

    fn check_struct(&mut self, w: &ItemStructOwned, r: &ItemStructOwned) -> Result<(), String> {
        check_generics(&w.generics, &r.generics)?;
        self.check_marker_defs(w, r)?;
        if let (Some(wi), Some(ri)) = (&w.instance_of, &r.instance_of) {
            self.check_instance_markers(wi, ri)?;
        }
        self.check_fields(&w.size, &w.fields, &r.size, &r.fields)
    }

    /// Two versions of a marker struct (INT-13): a unit, scale or origin redefined under the same name means
    /// something else (EVO-17); its symbol may change.
    fn check_marker_defs(
        &mut self,
        w: &ItemStructOwned,
        r: &ItemStructOwned,
    ) -> Result<(), String> {
        use MarkerDefOwned::*;
        let (Some(w_def), Some(r_def)) = (w.marker(), r.marker()) else {
            return Ok(());
        };
        let step = |dim: &DimOwned, magnitude| Step {
            dim: dim.clone(),
            magnitude,
            kind: QuantityExprOwned::Derived(Box::new(dim.clone())),
        };
        // the quantity a unit line names, by id: a unit that names its dimension's open root is listed as one that
        // gained a quantity, the same values
        let kind_of = |def: &UnitDefOwned| match &def.quantity {
            Some(q) => QuantityExprOwned::Spec(q.clone()),
            None => QuantityExprOwned::Derived(Box::new(def.dim.clone())),
        };
        let one = || exact_units::DimOwned::from(exact_units::Dim::ONE);
        let what = |kind: &str| format!("{kind} {} redefined", r.ident);
        if let (Some(w_unit), Some(r_unit)) = (w_def.unit_def(), r_def.unit_def()) {
            let changed = what("unit");
            let (mut w_step, mut r_step) = (
                step(&w_unit.dim, w_unit.scale),
                step(&r_unit.dim, r_unit.scale),
            );
            (w_step.kind, r_step.kind) = (kind_of(w_unit), kind_of(r_unit));
            (w_step, r_step) = (self.moved_step(&w_step), self.moved_step(&r_step));
            // a quantity of its own given to (or taken from) the unit under its name: the same values (STD-68, UNIT-8)
            if w_step.same_but_kind_added(&r_step) {
                self.note_kind_added(&w_step.kind, &r_step.kind);
                r_step.kind = w_step.kind.clone();
            }
            let (w_prov, r_prov) = (&w_unit.provenance, &r_unit.provenance);
            return match (w_prov, r_prov) {
                (Provenance::Defined, Provenance::Defined) => {
                    self.check_steps(&changed, &w_step, &r_step)
                }
                // a value by convention updated (newer CODATA digits): the same unit, reported apart (STD-72)
                (Provenance::Conventional { .. }, Provenance::Conventional { .. }) => {
                    if !w_step.dim.as_dim().same(r_step.dim.as_dim()) {
                        return self.check_steps(&changed, &w_step, &r_step);
                    }
                    if w_unit.scale != r_unit.scale || w_prov != r_prov {
                        let shown = |u: &UnitDefOwned, p: &Provenance| {
                            format!(
                                "1 {} = {} in SI, {}",
                                u.names.symbol,
                                round6(u.scale.to_f64()),
                                provenance(p)
                            )
                        };
                        self.note_compatible(Unwrapped {
                            path: self.path.clone(),
                            writer_name: self.writer_name,
                            written: shown(w_unit, w_prov),
                            read: shown(r_unit, r_prov),
                            same: "conventional value updated",
                        });
                    }
                    Ok(())
                }
                // a provenance of a newer exact_units, the same on both sides
                (w_p, r_p) if w_p == r_p => self.check_steps(&changed, &w_step, &r_step),
                (w_p, r_p) => {
                    self.rule = Some(Rule::Meaning);
                    Err(format!(
                        "{changed}: {} on the {}, {} on the {}: a value by convention is not the unit's \
                         definition, the {} would take one for the other",
                        provenance(w_p),
                        self.writer_name,
                        provenance(r_p),
                        self.reader_name,
                        self.reader_name
                    ))
                }
            };
        }
        match (w_def, r_def) {
            (Scale(w_scale), Scale(r_scale)) => self.check_steps(
                &what("scale"),
                &step(&one(), w_scale.magnitude),
                &step(&one(), r_scale.magnitude),
            ),
            (Origin(w_origin), Origin(r_origin)) => {
                self.check_origin(&w.ident, w_origin, &r.ident, r_origin)
            }
            // the markers without arguments of their own (`Per`, `Pow10`, `Range`, `Angle`, ...) are the same when
            // of one kind; a kind this checker doesn't know yet (a level, a kind, a niche) only when the same
            (w_def, r_def) if w_def == r_def => Ok(()),
            (w_def, r_def) if std::mem::discriminant(w_def) == std::mem::discriminant(r_def) => {
                self.rule = Some(Rule::Meaning);
                Err(format!(
                    "marker {} redefined, the {} doesn't know this kind of marker and takes any change as another meaning",
                    r.ident, self.reader_name
                ))
            }
            _ => {
                self.rule = Some(Rule::Meaning);
                Err(format!(
                    "{} is another kind of marker on the {} than on the {}",
                    r.ident, self.writer_name, self.reader_name
                ))
            }
        }
    }

    /// Marker arguments of two instances of the same generic definition (after [ww_self::generics::prepare]), whose
    /// fields are compared as those of any struct.
    fn check_instance_markers(
        &mut self,
        wi: &InstanceOfOwned,
        ri: &InstanceOfOwned,
    ) -> Result<(), String> {
        let (Some(w_def), Some(r_def)) = (
            def_name(self.writer, wi.type_idx.0),
            def_name(self.reader, ri.type_idx.0),
        ) else {
            return Ok(());
        };
        if w_def != r_def || wi.args.len() != ri.args.len() {
            return Ok(());
        }
        let Some(def) = type_def(self.resolver, self.writer, wi.type_idx.0) else {
            return Ok(());
        };
        self.check_markers(&w_def.1, &marker_params(def), &wi.args, &ri.args)
    }

    /// The marker arguments `markers` (positions and parameter names) of two instances of the generic definition
    /// `of`. Markers with a definition (INT-13: units, scales, origins) are compared by what they mean (EVO-17), the
    /// units and scales of one instance together, as the value of one step of its number: `Fixed<Volt, Milli, ..>`
    /// and `Fixed<Volt, Pow10<-3>, ..>` are the same. Any other marker is compared by name, a bound by value.
    fn check_markers(
        &mut self,
        of: &str,
        markers: &[(usize, &str)],
        wa: &[GenericArgOwned],
        ra: &[GenericArgOwned],
    ) -> Result<(), String> {
        let mut by_meaning = vec![];
        for &(i, param) in markers {
            let (Some(w_arg), Some(r_arg)) = (wa.get(i), ra.get(i)) else {
                continue;
            };
            if let (GenericArgOwned::Type(w), GenericArgOwned::Type(r)) = (w_arg, r_arg)
                && let (Some(w_meaning), Some(r_meaning)) = (self.meaning(0, w), self.meaning(1, r))
            {
                let names = (
                    marker_name(self.writer, w, false),
                    marker_name(self.reader, r, false),
                );
                let renamed =
                    marker_name(self.writer, w, true) != marker_name(self.reader, r, true);
                by_meaning.push((param, names, renamed, (w, w_meaning), (r, r_meaning)));
                continue;
            }
            self.check_marker(w_arg, r_arg)
                .map_err(|e| format!("{param} of {of}: {e}"))?;
        }
        if by_meaning.is_empty() {
            return Ok(());
        }
        let (mut w_step, mut r_step) = (Step::one(), Step::one());
        // the markers that changed by name, or else those whose definition changed under the same name
        let (mut steps, mut redefined) = (vec![], vec![]);
        for (param, (w_name, r_name), renamed, (w_ty, w_meaning), (r_ty, r_meaning)) in &by_meaning
        {
            let at = |e: String| format!("{param} of {of}: {e}");
            match (w_meaning, r_meaning) {
                (Meaning::Origin(w), Meaning::Origin(r)) => {
                    self.check_origin(w_name, w, r_name, r).map_err(at)?
                }
                (Meaning::Origin(_), _) | (_, Meaning::Origin(_)) => {
                    self.rule = Some(Rule::Meaning);
                    return Err(at(format!(
                        "marker {w_name} on the {}, {r_name} on the {}: an origin on one side only",
                        self.writer_name, self.reader_name
                    )));
                }
                (w, r) => {
                    let (mut w_alone, mut r_alone) = (Step::one(), Step::one());
                    w_alone.mul(w).map_err(at)?;
                    r_alone.mul(r).map_err(at)?;
                    w_step.mul(w).map_err(at)?;
                    if w_alone.same(&r_alone) {
                        r_step.mul(r).map_err(at)?;
                    } else if !*renamed && w_alone.same_but_kind_added(&r_alone) {
                        // the unit gained a quantity of its own under its name (STD-68, UNIT-8): the same step
                        self.note_kind_added(&w_alone.kind, &r_alone.kind);
                        r_step.mul(w).map_err(at)?;
                    } else if !*renamed
                        && w_alone.dim.as_dim().same(r_alone.dim.as_dim())
                        && self.conventional_updated(w_ty, r_ty)
                    {
                        // a conventional value updated, reported at the unit's definition: the same step
                        r_step.mul(w).map_err(at)?;
                    } else {
                        r_step.mul(r).map_err(at)?;
                        redefined.push(format!("{param} of {of}: {r_name} redefined"));
                    }
                    if *renamed {
                        steps.push(format!(
                            "{param} of {of}: marker {w_name} on the {}, {r_name} on the {}",
                            self.writer_name, self.reader_name
                        ));
                    }
                }
            }
        }
        if steps.is_empty() {
            steps = redefined;
        }
        if !steps.is_empty() {
            self.check_steps(&steps.join(", "), &w_step, &r_step)?;
        }
        for (param, (w_name, r_name), renamed, ..) in by_meaning {
            if renamed {
                let mut path = self.path.clone();
                path.push(format!("{param} of {of}"));
                self.note_compatible(Unwrapped {
                    path,
                    writer_name: self.writer_name,
                    written: w_name,
                    read: r_name,
                    same: "same value",
                });
            }
        }
        Ok(())
    }

    /// `step` with its distinguished bases and quantity named by their newest places: a counted unit that moved to
    /// another crate (`#[moved_from]` on its `unit!` line, EVO-97) is the same dimension.
    fn moved_step(&self, step: &Step) -> Step {
        let moves = self.moves();
        Step {
            dim: moves.dim(&step.dim),
            magnitude: step.magnitude,
            kind: moves.kind(&step.kind),
        }
    }

    /// A step of the number as the writer and as the reader have it: the same dimension and the same exact factor,
    /// or breaking. A different factor is the Mars Climate Orbiter's mistake: lbf·s read as N·s.
    fn check_steps(&mut self, changed: &str, w: &Step, r: &Step) -> Result<(), String> {
        let (w, r) = (&self.moved_step(w), &self.moved_step(r));
        let (wd, rd) = (w.dim.as_dim(), r.dim.as_dim());
        // exact_units UNIT-9: a value crosses between systems only by a named step, never by reading its bytes
        if wd.has_true_exps() && rd.has_true_exps() && wd.system() != rd.system() {
            self.rule = Some(Rule::Meaning);
            return Err(format!(
                "{changed}: {wd} vs {rd}, another system of units ({} vs {}): the {} would read them as a \
                 quantity of its own system, where crossing takes a named step with a factor",
                w.dim.system().name,
                r.dim.system().name,
                self.reader_name
            ));
        }
        if !wd.same(rd) {
            self.rule = Some(Rule::Meaning);
            return Err(format!(
                "{changed}: {} vs {}, another dimension: the {} would read them as another quantity",
                w.dim.as_dim(),
                r.dim.as_dim(),
                self.reader_name
            ));
        }
        if w.kind != r.kind {
            self.rule = Some(Rule::Meaning);
            return Err(format!(
                "{changed}: {} vs {}, another kind of quantity of one dimension: the {} would take one for the \
                 other (a voltage gain for a ratio, a transimpedance for a resistance)",
                w.kind, r.kind, self.reader_name
            ));
        }
        if w.magnitude == r.magnitude {
            return Ok(());
        }
        self.rule = Some(Rule::Meaning);
        let (w_name, r_name) = (self.writer_name, self.reader_name);
        let shown = match w.magnitude.checked_div(r.magnitude) {
            Ok(f) => format!("{} (exactly 1{f})", round6(f.to_f64())),
            Err(_) => "out of range".into(),
        };
        Err(format!(
            "{changed}: the same bytes in another scale, 1 on the {w_name} is {shown} on the {r_name}, which \
             would read it as 1"
        ))
    }

    /// Two origins of points: the same zero (from the same reference), the same dimension and the same period, in
    /// coherent SI; how a point is shown (symbol, step, the shown zero) may differ.
    fn check_origin(
        &mut self,
        w_name: &str,
        w: &OriginDefOwned,
        r_name: &str,
        r: &OriginDefOwned,
    ) -> Result<(), String> {
        let differs = |what: &str| {
            format!(
                "origin {w_name} on the {}, {r_name} on the {}: {what}, the {} would read the points as other \
                 positions",
                self.writer_name, self.reader_name, self.reader_name
            )
        };
        let si = |m: Option<Magnitude>, unit: &Magnitude| m.map(|m| m.checked_mul(*unit).ok());
        let (w_dim, r_dim) = (self.moves().dim(&w.unit.dim), self.moves().dim(&r.unit.dim));
        let reason = if !w_dim.as_dim().same(r_dim.as_dim()) {
            Some(format!(
                "another dimension ({} vs {})",
                w_dim.as_dim(),
                r_dim.as_dim()
            ))
        } else if w.reference != r.reference {
            let name = |o: &OriginDefOwned| match o.reference == units::unit_zero() {
                true => "the unit's zero".into(),
                false => o.reference.to_string(),
            };
            // the same marker, its HOW changed: the names alone say nothing
            let why = match units::reference_conversion(&w.reference, &r.reference) {
                Err(why) if w.reference.id != r.reference.id => format!(": {why}"),
                _ => format!(
                    ": how its zero is known differs ({} vs {})",
                    w.reference.how, r.reference.how
                ),
            };
            Some(format!(
                "another reference ({} vs {}{why})",
                name(w),
                name(r)
            ))
        } else if w.offset.is_negative() != r.offset.is_negative()
            || si(w.offset.magnitude(), &w.unit.scale) != si(r.offset.magnitude(), &r.unit.scale)
        {
            Some(format!(
                "another zero ({} {} vs {} {})",
                w.offset, w.unit.names.symbol, r.offset, r.unit.names.symbol
            ))
        } else if si(w.modulus, &w.unit.scale) != si(r.modulus, &r.unit.scale) {
            let show = |o: &OriginDefOwned| match o.modulus {
                Some(m) => format!("wraps every 1{m} {}", o.unit.names.symbol),
                None => "doesn't wrap".into(),
            };
            Some(format!("another period ({} vs {})", show(w), show(r)))
        } else {
            None
        };
        match reason {
            Some(reason) => {
                self.rule = Some(Rule::Meaning);
                Err(differs(&reason))
            }
            None => Ok(()),
        }
    }

    /// What marker `ty` of the writer (`side` 0) or the reader (1) means, from its definition (INT-13); `None` for a
    /// marker without one (a bound, a hand-written marker, a model from before INT-13).
    fn meaning(&self, side: usize, ty: &TypeOwned) -> Option<Meaning> {
        meaning(self.defs(side), ty)
    }

    /// Whether the unit marker `w` of the writer and `r` of the reader, of the same names, use a unit of a value by
    /// convention (STD-72) that differs between them: a newer value of the same unit, not another meaning. A defined
    /// unit that changed too is reported at its own definition.
    fn conventional_updated(&self, w: &TypeOwned, r: &TypeOwned) -> bool {
        let (w_units, r_units) = (
            conventional_units(self.defs(0), w),
            conventional_units(self.defs(1), r),
        );
        w_units.iter().any(|(name, w_unit)| {
            r_units
                .iter()
                .any(|(r_name, r_unit)| r_name == name && r_unit != w_unit)
        })
    }

    /// The definition of `ty` (`identity` with `signature`) of `bundle` and the bundle it is in: in-line in `bundle`,
    /// or for one left out, the definition with that signature in the snapshot of its crate version or in
    /// [Self::definitions].
    fn definition(
        &self,
        bundle: &'a ApiBundleOwned,
        ty: &TypeOwned,
        identity: &Identity,
        signature: &[u8],
    ) -> Option<(&'a ApiBundleOwned, &'a TypeOwned)> {
        let TypeOwned::OutOfLine { type_idx } = ty else {
            return None;
        };
        let resolver = self.resolver;
        match bundle.types.get(type_idx.0 as usize)? {
            TypeLocationOwned::InLine { ty, .. } => Some((bundle, ty)),
            TypeLocationOwned::SkippedFullVersion { .. } => known(resolver, identity.0)
                .into_iter()
                .chain(self.definitions.iter().copied())
                .find_map(|candidate| defined_in(resolver, candidate, identity, signature))
                .or_else(|| {
                    // replaced by an in-place refresh of its snapshot (EVO-68)
                    let found =
                        superseded(resolver, Kind::Type, identity.0, &identity.1, signature)?;
                    match found.types.first()? {
                        TypeLocationOwned::InLine { ty, .. } => Some((found, ty)),
                        TypeLocationOwned::SkippedFullVersion { .. } => None,
                    }
                }),
        }
    }

    /// Bundles with other crates' definitions in-line, where one left out by a signature no snapshot holds
    /// is looked up: a crate version changed without a version bump, the definitions of the source it was walked from
    /// (`wire_weaver_core::SourceNotes::definitions`, EVO-67).
    pub fn definitions(mut self, definitions: &'a [&'a ApiBundleOwned]) -> Self {
        self.definitions = definitions;
        self
    }

    /// Where the snapshots of the crates both sides refer to come from: the walked crates' own `api_snapshots/` in
    /// the checker, a host's sources in a client ([Resolver::global], the default).
    pub fn resolver(mut self, resolver: &'a Resolver) -> Self {
        self.resolver = resolver;
        self
    }

    /// `f` with the writer's (`side` 0) or the reader's (1) bundle replaced by `bundle`: for a type that refers to
    /// another bundle's types, the field of a wrapper whose definition is in another crate's snapshot.
    fn with_bundle<T>(
        &mut self,
        side: usize,
        bundle: &'a ApiBundleOwned,
        f: impl FnOnce(&mut Self) -> T,
    ) -> T {
        let own = [self.writer, self.reader][side];
        if std::ptr::eq(own, bundle) {
            return f(self);
        }
        let swap = |c: &mut Self, bundle: &'a ApiBundleOwned, defs: OnceCell<ApiBundleOwned>| {
            match side {
                0 => c.writer = bundle,
                _ => c.reader = bundle,
            }
            std::mem::replace(&mut c.defs[side], defs)
        };
        let own_defs = swap(self, bundle, OnceCell::new());
        let result = f(self);
        swap(self, own, own_defs);
        result
    }

    /// The writer's (`side` 0) or the reader's (1) bundle with every skipped definition in-line, made once.
    fn defs(&self, side: usize) -> &ApiBundleOwned {
        let bundle = [self.writer, self.reader][side];
        match bundle
            .types
            .iter()
            .any(|t| matches!(t, TypeLocationOwned::SkippedFullVersion { .. }))
        {
            true => self.defs[side].get_or_init(|| {
                let mut inlined = bundle.clone();
                inline_known(self.resolver, &mut inlined);
                inlined
            }),
            false => bundle,
        }
    }

    /// A unit that gained or lost a quantity of its own under its name (STD-68, UNIT-8): the same values, listed apart.
    fn note_kind_added(&mut self, w: &QuantityExprOwned, r: &QuantityExprOwned) {
        self.note_compatible(Unwrapped {
            path: self.path.clone(),
            writer_name: self.writer_name,
            written: format!("quantity {w}"),
            read: format!("quantity {r}"),
            same: "quantity of its own added",
        });
    }

    /// Remembers `identity` as the root cause (EVO-21), unless a deeper one was already found: called on the way
    /// out of [check_same_origin] / [check_same_definition], which already name the trait or type that differs.
    fn note_root(&mut self, what: &'static str, identity: &Identity<'_>) {
        if self.root.is_none() {
            self.root = Some(RootCause {
                what,
                crate_id: identity.0.crate_id.clone(),
                name: identity.1.to_string(),
            });
        }
    }

    /// [Self::note_root] from a resolved struct or enum definition, for the plain structural mismatch inside it
    /// (no incompatible crate version involved, just a field or variant that changed).
    fn note_root_ty(&mut self, what: &'static str, ty: &TypeOwned) {
        if self.root.is_none()
            && let Some((version, name)) = user_type_identity(self.reader, ty)
        {
            self.root = Some(RootCause {
                what,
                crate_id: version.crate_id.clone(),
                name: name.into_owned(),
            });
        }
    }

    fn note_compatible(&mut self, unwrapped: Unwrapped) {
        if !self.unwrapped.contains(&unwrapped) {
            self.unwrapped.push(unwrapped);
        }
    }

    /// A marker argument (of a type parameter no field uses, `U` and `P` of `ww_si::Fixed<U, P, T, B>`): the same by
    /// name, or a bound that lets the reader read everything the writer writes.
    fn check_marker(&mut self, w: &GenericArgOwned, r: &GenericArgOwned) -> Result<(), String> {
        let (GenericArgOwned::Type(w), GenericArgOwned::Type(r)) = (w, r) else {
            if w == r {
                return Ok(());
            }
            return Err(format!("{w:?} vs {r:?}"));
        };
        if let (Some(w_bound), Some(r_bound)) = (bound(self.writer, w), bound(self.reader, r)) {
            return self.check_bound_marker(&w_bound, &r_bound);
        }
        // the same marker by crate and name (one side may have it in-line, the other skipped): then its
        // definition and crate version are checked as for any type
        let identity = |bundle, ty| match resolve(bundle, ty).ok()? {
            ResolvedTy::Skipped(identity) => Some(identity),
            ResolvedTy::Ty(ty) => user_type_identity(bundle, ty),
        };
        let same = match (identity(self.writer, w), identity(self.reader, r)) {
            (Some(w_id), Some(r_id)) => {
                w_id.0.crate_id == r_id.0.crate_id && w_id.1 == r_id.1 || self.moved(&w_id, &r_id)
            }
            _ => marker_name(self.writer, w, true) == marker_name(self.reader, r, true),
        };
        // two instances of one generic definition (`V` of `Niched<Fixed<..>, ..>`): compared by their arguments, as
        // anywhere else, whatever path or name those have
        let same_def = matches!(
            (instance_def_name(self.writer, w), instance_def_name(self.reader, r)),
            (Some(w_def), Some(r_def)) if w_def == r_def
        );
        if same || same_def {
            return self.check(w, r);
        }
        self.rule = Some(Rule::Meaning);
        Err(format!(
            "marker {} on the {}, {} on the {}: the same bytes, but the {} would \
                     read them as another quantity",
            marker_name(self.writer, w, false),
            self.writer_name,
            marker_name(self.reader, r, false),
            self.reader_name,
            self.reader_name
        ))
    }

    fn check_bound_marker(&mut self, w: &Bound, r: &Bound) -> Result<(), String> {
        // a wrapping number on one side only: the same values, but a wrap read as a jump (or the other way around)
        if (*w == Bound::Wrapping) != (*r == Bound::Wrapping) {
            self.rule = Some(Rule::Meaning);
            return Err(format!(
                "{w} on the {}, {r} on the {}: a wrapping number is a position modulo its storage, the {} would \
                 take a wrap for a jump or the other way around",
                self.writer_name, self.reader_name, self.reader_name
            ));
        }
        if r.contains(w) {
            return Ok(());
        }
        self.rule = Some(Rule::Bound);
        if *w == Bound::MaybeNan {
            return Err(format!(
                "bound MaybeNan on the {}, {r} on the {}: a NaN the {} writes is refused by the {}",
                self.writer_name, self.reader_name, self.writer_name, self.reader_name
            ));
        }
        Err(format!(
            "bound {w} on the {}, {r} on the {}: values the {} writes outside {r} are refused by the {}",
            self.writer_name, self.reader_name, self.writer_name, self.reader_name
        ))
    }

    /// A transparent wrapper (DER-18) is the bytes of its field: compared with a plain type, its field is (and a
    /// reader's bound against all the values a plain writer can write); two wrappers must be of the same definition,
    /// compared as any two instances then. `None` when neither side is a transparent wrapper.
    fn check_wrappers(&mut self, w: &TypeOwned, r: &TypeOwned) -> Option<Result<(), String>> {
        let (writer, reader) = (self.writer, self.reader);
        let w_wrapper = match wrapper(self.resolver, writer, w) {
            Ok(wrapper) => wrapper,
            Err(e) => return Some(Err(e)),
        };
        let r_wrapper = match wrapper(self.resolver, reader, r) {
            Ok(wrapper) => wrapper,
            Err(e) => return Some(Err(e)),
        };
        let (written, read) = match (w_wrapper, r_wrapper) {
            (None, None) => return None,
            (Some(w_wrapper), Some(r_wrapper)) => {
                // one wrapper that moved (EVO-97) is compared as any type that moved
                let moved = match (&w_wrapper.def, &r_wrapper.def) {
                    (Some((wc, wn)), Some((rc, rn))) => self.moves().same((wc, wn), (rc, rn)),
                    _ => false,
                };
                if w_wrapper.def == r_wrapper.def || moved {
                    return None;
                }
                self.rule = Some(Rule::Meaning);
                return Some(Err(format!(
                    "{} on the {}, {} on the {}: wrappers of the same bytes with another meaning, the {} would \
                     read them as another quantity",
                    w_wrapper.name,
                    self.writer_name,
                    r_wrapper.name,
                    self.reader_name,
                    self.reader_name
                )));
            }
            (Some(w_wrapper), None) => {
                // a plain reader takes any value
                if is_quantity(reader, r) && w_wrapper.is_fixed() {
                    return Some(Err(
                        self.quantity_to_fixed(w_wrapper.name, type_name(reader, r))
                    ));
                }
                if let Err(e) =
                    self.with_bundle(0, w_wrapper.bundle, |c| c.check(&w_wrapper.field, r))
                {
                    return Some(Err(format!("{}: {e}", w_wrapper.name)));
                }
                (w_wrapper.name, type_name(reader, r))
            }
            (None, Some(r_wrapper)) => {
                // a plain number states no arithmetic: it can become a wrapping or saturating one
                for bound in r_wrapper
                    .bounds
                    .iter()
                    .filter(|b| matches!(b, Bound::Range { .. }))
                {
                    if let Err(e) = self.check_bound_marker(&Bound::Unbounded, bound) {
                        return Some(Err(format!("{}: {e}", r_wrapper.name)));
                    }
                }
                // a plain float may be NaN, which every bound but MaybeNan refuses (NUM-19)
                if is_float(w) {
                    for bound in &r_wrapper.bounds {
                        if let Err(e) = self.check_bound_marker(&Bound::MaybeNan, bound) {
                            return Some(Err(format!("{}: {e}", r_wrapper.name)));
                        }
                    }
                }
                if is_quantity(writer, w) && r_wrapper.is_fixed() {
                    return Some(Err(
                        self.quantity_to_fixed(type_name(writer, w), r_wrapper.name)
                    ));
                }
                if let Err(e) =
                    self.with_bundle(1, r_wrapper.bundle, |c| c.check(w, &r_wrapper.field))
                {
                    return Some(Err(format!("{}: {e}", r_wrapper.name)));
                }
                (type_name(writer, w), r_wrapper.name)
            }
        };
        let unwrapped = Unwrapped {
            path: self.path.clone(),
            writer_name: self.writer_name,
            written,
            read,
            same: "same bytes",
        };
        self.note_compatible(unwrapped);
        Some(Ok(()))
    }

    /// A `ww_si::Quantity` on one side, a `ww_si::Fixed` on the other: the intended move from one to the other, and
    /// breaking.
    fn quantity_to_fixed(&self, written: String, read: String) -> String {
        format!(
            "{written} on the {}, {read} on the {}: a Quantity sends its prefix and number type with every value, \
             a Fixed only the number: moving to Fixed is intended, but needs a major version",
            self.writer_name, self.reader_name
        )
    }

    fn check_enum(&mut self, w: &ItemEnumOwned, r: &ItemEnumOwned) -> Result<(), String> {
        check_generics(&w.generics, &r.generics)?;
        if w.repr != r.repr {
            return Err(format!("repr {:?} vs {:?}", w.repr, r.repr));
        }
        // renaming keeps the discriminant, a variant whose name is at another one on the other side moved
        // (inserted before it or reordered), its values would be read as another variant
        for variant in &w.variants {
            if let Some(moved) = r
                .variants
                .iter()
                .find(|v| v.ident == variant.ident && v.discriminant != variant.discriminant)
            {
                return Err(format!(
                    "variant {} moved: discriminant {} on the {}, {} on the {}",
                    variant.ident,
                    variant.discriminant.0,
                    self.writer_name,
                    moved.discriminant.0,
                    self.reader_name
                ));
            }
        }
        for variant in &w.variants {
            let Some(r_variant) = r
                .variants
                .iter()
                .find(|v| v.discriminant == variant.discriminant)
            else {
                self.check_unknown_variant(variant, r)?;
                continue;
            };
            let segment = format!("variant {}", r_variant.ident);
            self.within(&segment, |c| {
                c.check_fields(&w.size, &variant.fields, &r.size, &r_variant.fields)
            })
            .map_err(|e| format!("{segment}: {e}"))?;
        }
        Ok(())
    }

    /// A set of enum variants (INT-27): every bit names the same variant on both sides. A variant of the writer that
    /// the reader lacks is dropped on read: compatible when the newer writer added it after every variant the reader
    /// has, a break when the newer reader removed it or the writer put it between them.
    fn check_enum_set(&mut self, w: &TypeOwned, r: &TypeOwned) -> Result<(), String> {
        let variants = |bundle, ty| {
            ww_self::enum_set::enum_set_variants(ty, bundle).map_err(|e| format!("{e:#}"))
        };
        let w_variants = variants(self.writer, w)?;
        let r_variants = variants(self.reader, r)?;
        let set = format!(
            "EnumSet<{}>",
            r.human_name(false, self.reader)
                .unwrap_or_else(|_| describe(r))
        );
        let r_last = r_variants.iter().map(|v| v.discriminant).max();
        for variant in &w_variants {
            match r_variants
                .iter()
                .find(|v| v.discriminant == variant.discriminant)
            {
                Some(r_variant) if r_variant.ident != variant.ident => {
                    return Err(format!(
                        "{set}: bit {} is {} on the {}, {} on the {}: variants reordered or renamed",
                        variant.discriminant,
                        variant.ident,
                        self.writer_name,
                        r_variant.ident,
                        self.reader_name
                    ));
                }
                Some(_) => {}
                None if self.writer_older => {
                    return Err(format!(
                        "{set}: variant {} removed on the {}",
                        variant.ident, self.reader_name
                    ));
                }
                None if r_last.is_some_and(|last| variant.discriminant < last) => {
                    return Err(format!(
                        "{set}: variant {} (bit {}) is not after the variants of the {}",
                        variant.ident, variant.discriminant, self.reader_name
                    ));
                }
                None => {}
            }
        }
        Ok(())
    }

    /// A variant the reader doesn't know is read as its `#[future_version]` catch-all (SW-47, EVO-10), if it has one
    /// and can skip the variant's fields: an `Unsized` enum skips them with its size slot, any other only reads past
    /// a unit variant. A catch-all narrower than `u32` (DER-25) doesn't hold a discriminant beyond its field.
    fn check_unknown_variant(
        &self,
        variant: &VariantOwned,
        r: &ItemEnumOwned,
    ) -> Result<(), String> {
        let unknown = format!(
            "variant {} is unknown to the {}",
            variant.ident, self.reader_name
        );
        match &r.future_version {
            Some(FutureVersionOwned::Variant { ident, bits })
                if bits.is_some_and(|bits| variant.discriminant.0 >= 1u32 << bits) =>
            {
                Err(format!(
                    "{unknown}, its discriminant {} doesn't fit the catch-all {ident}(u{})",
                    variant.discriminant.0,
                    bits.unwrap_or(32)
                ))
            }
            Some(FutureVersionOwned::Variant { ident, bits }) => {
                if matches!(r.size, ElementSize::Unsized)
                    || matches!(variant.fields, FieldsOwned::Unit)
                {
                    Ok(())
                } else {
                    Err(format!(
                        "{unknown}, its catch-all {ident}(u{}) can't skip the variant's fields: only Unsized \
                         enums can gain variants with fields",
                        bits.unwrap_or(32)
                    ))
                }
            }
            Some(FutureVersionOwned::Off) => {
                Err(format!("{unknown}, which has no catch-all for it"))
            }
            None => Err(format!(
                "{unknown}: whether the {} has a catch-all for it is not recorded (the API model is from before \
                 EVO-10, save its snapshot again)",
                self.reader_name
            )),
        }
    }

    fn check_fields(
        &mut self,
        w_size: &ElementSize,
        w: &FieldsOwned,
        r_size: &ElementSize,
        r: &FieldsOwned,
    ) -> Result<(), String> {
        // Sized and SelfDescribing are laid out the same way: a parent stores a size only for Unsized, and
        // FinalStructure shares the parent's size slots
        let layout = |size: &ElementSize| match size {
            ElementSize::Sized { .. } => std::mem::discriminant(&ElementSize::SelfDescribing),
            other => std::mem::discriminant(other),
        };
        if layout(w_size) != layout(r_size) {
            return Err(format!("{w_size:?} vs {r_size:?}"));
        }
        let (w, r) = (fields(w), fields(r));
        let noun = std::mem::replace(&mut self.noun, "field");
        let is_unsized = matches!(r_size, ElementSize::Unsized);
        if w.len() != r.len() {
            let (fewer, more) = if w.len() < r.len() { (w, r) } else { (r, w) };
            // Unsized types can gain fields at the end as well, compared by position below
            let in_between =
                layout::last_old_field(fewer, more).is_some_and(|last| last + 1 != fewer.len());
            if !is_unsized || in_between {
                return self.check_padding_reuse(w, r, is_unsized, noun);
            }
        }
        // every field that differs is reported, not only the first
        let mut differences = vec![];
        for (i, (w_field, r_field)) in w.iter().zip(r).enumerate() {
            let segment = format!("{noun} {}", field_name(i, r_field));
            if let Err(e) = self.within(&segment, |c| c.check(&w_field.ty, &r_field.ty)) {
                differences.push(format!("{segment}: {e}"));
            }
        }
        if !differences.is_empty() {
            return Err(differences.join("; "));
        }
        if is_unsized {
            self.check_trailing(w.len(), r, noun)?;
        }
        Ok(())
    }

    /// Writer's extra trailing fields are skipped, reader's extra fields must have a default.
    fn check_trailing(&self, written: usize, r: &[FieldOwned], noun: &str) -> Result<(), String> {
        for (i, r_field) in r.iter().enumerate().skip(written) {
            if r_field.default.is_none() {
                return Err(format!(
                    "{noun} {} is not sent by the {} and has no #[default]",
                    field_name(i, r_field),
                    self.writer_name
                ));
            }
        }
        Ok(())
    }

    /// New fields in between the old ones, in their unused padding bits, see [layout]. `Unsized` types can also
    /// gain fields at the end.
    fn check_padding_reuse(
        &mut self,
        w: &[FieldOwned],
        r: &[FieldOwned],
        is_unsized: bool,
        noun: &str,
    ) -> Result<(), String> {
        let ((fewer_bundle, fewer), (more_bundle, more)) = if w.len() < r.len() {
            ((self.writer, w), (self.reader, r))
        } else {
            ((self.reader, r), (self.writer, w))
        };
        let in_padding = match (is_unsized, layout::last_old_field(fewer, more)) {
            (true, Some(last)) => &more[..=last],
            _ => more,
        };
        layout::check_padding_reuse(fewer_bundle, fewer, more_bundle, in_padding, is_unsized)
            .map_err(|e| {
                let can_grow = if is_unsized {
                    "Unsized types can gain new fields at the end, and in between old ones only in unused padding bits"
                } else {
                    "only Unsized types can gain new fields at the end, other types only in unused padding bits"
                };
                format!(
                    "{} {noun}s on the {}, {} on the {}, {can_grow}: {e}",
                    w.len(),
                    self.writer_name,
                    r.len(),
                    self.reader_name
                )
            })?;
        if is_unsized && r.len() > w.len() {
            self.check_trailing(in_padding.len(), r, noun)?;
        }
        // old fields are matched by name, new ones are in between
        for (i, w_field) in w.iter().enumerate() {
            let r_field = match &w_field.ident {
                Some(_) => r.iter().find(|f| f.ident == w_field.ident),
                None => r.get(i),
            };
            if let Some(r_field) = r_field {
                let segment = format!("{noun} {}", field_name(i, r_field));
                self.within(&segment, |c| c.check(&w_field.ty, &r_field.ty))
                    .map_err(|e| format!("{segment}: {e}"))?;
            }
        }
        Ok(())
    }
}

fn resolve<'a>(bundle: &'a ApiBundleOwned, ty: &'a TypeOwned) -> Result<ResolvedTy<'a>, String> {
    let TypeOwned::OutOfLine { type_idx } = ty else {
        return Ok(ResolvedTy::Ty(ty));
    };
    match bundle.types.get(type_idx.0 as usize) {
        Some(TypeLocationOwned::InLine { ty, .. }) => Ok(ResolvedTy::Ty(ty)),
        Some(TypeLocationOwned::SkippedFullVersion {
            crate_idx,
            type_name,
            ..
        }) => {
            let version = bundle
                .crate_version(crate_idx.0)
                .map_err(|e| e.to_string())?;
            Ok(ResolvedTy::Skipped((
                version,
                Cow::Borrowed(type_name.as_str()),
            )))
        }
        None => Err(format!("bad API bundle: no type with index {}", type_idx.0)),
    }
}

/// A `transparent` struct (DER-18) as one side of a check.
struct Wrapper<'b, 'c> {
    /// Its name with the arguments, `Fixed<Second, Micro, u64, Unbounded>`.
    name: String,
    /// Crate and qualified name of its definition, the generic one for an instance.
    def: Option<(String, String)>,
    /// The type of its one field, the arguments filled in.
    field: Cow<'b, TypeOwned>,
    /// The bundle [Self::field] refers to: the side's own, or for a definition another crate's snapshot holds (a
    /// wrapper left out of the side's bundle, `ww_block::Lease` in `ww_sd`), that snapshot.
    bundle: &'c ApiBundleOwned,
    /// Bounds among its marker arguments (`B` of `ww_si::Fixed`).
    bounds: Vec<Bound>,
}

impl Wrapper<'_, '_> {
    fn is_fixed(&self) -> bool {
        self.def
            .as_ref()
            .is_some_and(|(krate, name)| is_fixed(krate, name))
    }
}

/// `ty` as a transparent wrapper, `None` when it is not one (or its definition is not known here).
fn wrapper<'b, 'c: 'b>(
    resolver: &'c Resolver,
    bundle: &'c ApiBundleOwned,
    ty: &'b TypeOwned,
) -> Result<Option<Wrapper<'b, 'c>>, String> {
    let field_of = |s: &ItemStructOwned| -> Result<TypeOwned, String> {
        Ok(s.transparent_field().map_err(|e| e.to_string())?.ty.clone())
    };
    if let TypeOwned::Instance { type_idx, args } = ty {
        let Some(def @ TypeOwned::Struct(def_struct)) = type_def(resolver, bundle, type_idx.0)
        else {
            return Ok(None);
        };
        if !def_struct.is_transparent() {
            return Ok(None);
        }
        let (field, name) = match bundle.types.get(type_idx.0 as usize) {
            Some(TypeLocationOwned::InLine { .. }) => {
                let TypeOwned::Struct(s) = ww_self::generics::substitute(bundle, type_idx.0, args)
                    .map_err(|e| e.to_string())?
                else {
                    return Ok(None);
                };
                (field_of(&s)?, s.ident)
            }
            // from a snapshot: a field that is one of the parameters, or a type of that snapshot's own
            _ => match field_of(def_struct)? {
                TypeOwned::Param(p) => match args.get(p.0 as usize) {
                    Some(GenericArgOwned::Type(field)) => (field.clone(), type_name(bundle, ty)),
                    _ => return Ok(None),
                },
                field @ TypeOwned::OutOfLine { .. } => {
                    let Some((snapshot, _)) = skipped_def(resolver, bundle, type_idx.0) else {
                        return Ok(None);
                    };
                    return Ok(Some(Wrapper {
                        name: type_name(bundle, ty),
                        def: def_name(bundle, type_idx.0).map(|(c, n)| (c, n.into_owned())),
                        field: Cow::Owned(field),
                        bounds: bounds_of(bundle, def, args),
                        bundle: snapshot,
                    }));
                }
                _ => return Ok(None),
            },
        };
        return Ok(Some(Wrapper {
            field: Cow::Owned(field),
            def: def_name(bundle, type_idx.0).map(|(c, n)| (c, n.into_owned())),
            bounds: bounds_of(bundle, def, args),
            name,
            bundle,
        }));
    }
    let (bundle, s) = match (ty, resolve(bundle, ty)?) {
        (_, ResolvedTy::Ty(TypeOwned::Struct(s))) => (bundle, s),
        // left out by the snapshot of another crate that defines it (EVO-15): its definition is in that snapshot,
        // its field refers to that snapshot's types
        (TypeOwned::OutOfLine { type_idx }, ResolvedTy::Skipped(_)) => {
            match skipped_def(resolver, bundle, type_idx.0) {
                Some((snapshot, TypeOwned::Struct(s))) if s.is_transparent() => {
                    return Ok(Some(Wrapper {
                        name: s.ident.clone(),
                        def: def_name(bundle, type_idx.0).map(|(c, n)| (c, n.into_owned())),
                        field: Cow::Borrowed(&s.transparent_field().map_err(|e| e.to_string())?.ty),
                        bounds: vec![],
                        bundle: snapshot,
                    }));
                }
                _ => return Ok(None),
            }
        }
        _ => return Ok(None),
    };
    if !s.is_transparent() {
        return Ok(None);
    }
    let field = Cow::Borrowed(&s.transparent_field().map_err(|e| e.to_string())?.ty);
    let (def, bounds) = match &s.instance_of {
        Some(instance_of) => {
            let idx = instance_of.type_idx.0;
            let bounds = type_def(resolver, bundle, idx)
                .map(|def| bounds_of(bundle, def, &instance_of.args))
                .unwrap_or_default();
            (
                def_name(bundle, idx).map(|(c, n)| (c, n.into_owned())),
                bounds,
            )
        }
        None => (
            user_type_identity(bundle, ty_of_struct(bundle, ty))
                .map(|(v, n)| (v.crate_id.clone(), n.into_owned())),
            vec![],
        ),
    };
    Ok(Some(Wrapper {
        name: s.ident.clone(),
        def,
        field,
        bounds,
        bundle,
    }))
}

/// The struct or enum definition `ty` refers to (or `ty` itself).
fn ty_of_struct<'b>(bundle: &'b ApiBundleOwned, ty: &'b TypeOwned) -> &'b TypeOwned {
    match resolve(bundle, ty) {
        Ok(ResolvedTy::Ty(ty)) => ty,
        _ => ty,
    }
}

/// A skipped type as a message names it: `ww_block::Lease 0.1.0 (signature 0a1b..)`. `None` for an in-line type.
fn skipped_name(bundle: &ApiBundleOwned, type_idx: u32) -> Option<String> {
    let TypeLocationOwned::SkippedFullVersion {
        crate_idx,
        type_name,
        signature,
    } = bundle.types.get(type_idx as usize)?
    else {
        return None;
    };
    Some(match bundle.crate_version(crate_idx.0) {
        Ok(v) => format!(
            "{}::{type_name} {}.{}.{} (signature {})",
            v.crate_id,
            v.version.major.0,
            v.version.minor.0,
            v.version.patch.0,
            hex(signature)
        ),
        Err(_) => type_name.clone(),
    })
}

/// Crate and qualified name of the type at `type_idx`, in-line or skipped.
fn def_name(bundle: &ApiBundleOwned, type_idx: u32) -> Option<(String, Cow<'_, str>)> {
    match bundle.types.get(type_idx as usize)? {
        TypeLocationOwned::InLine { ty, .. } => {
            user_type_identity(bundle, ty).map(|(version, name)| (version.crate_id.clone(), name))
        }
        TypeLocationOwned::SkippedFullVersion {
            crate_idx,
            type_name,
            ..
        } => Some((
            bundle.crate_version(crate_idx.0).ok()?.crate_id.clone(),
            Cow::Borrowed(type_name.as_str()),
        )),
    }
}

/// Crate and name of the generic definition `ty` is an instance of, prepared or not.
fn instance_def_name<'b>(
    bundle: &'b ApiBundleOwned,
    ty: &'b TypeOwned,
) -> Option<(String, Cow<'b, str>)> {
    match ty {
        TypeOwned::Instance { type_idx, .. } => def_name(bundle, type_idx.0),
        _ => match resolve(bundle, ty).ok()? {
            ResolvedTy::Ty(TypeOwned::Struct(s)) => {
                def_name(bundle, s.instance_of.as_ref()?.type_idx.0)
            }
            _ => None,
        },
    }
}

/// Whether `ty` is a `ww_si::Quantity`.
fn is_quantity(bundle: &ApiBundleOwned, ty: &TypeOwned) -> bool {
    instance_def_name(bundle, ty).is_some_and(|(krate, name)| is_ww_si(&krate, &name, "Quantity"))
}

fn is_ww_si(krate: &str, qualified_name: &str, name: &str) -> bool {
    krate == "ww_si" && qualified_name.rsplit("::").next() == Some(name)
}

/// Whether a definition is `Fixed`: defined in `exact_units` (STD-61), re-exported by `ww_si`.
fn is_fixed(krate: &str, qualified_name: &str) -> bool {
    (krate == "exact_units" || krate == "ww_si")
        && qualified_name.rsplit("::").next() == Some("Fixed")
}

/// The in-line definition of the type `identity` with `signature` in `bundle`, and `bundle`.
fn defined_in<'b>(
    resolver: &Resolver,
    bundle: &'b ApiBundleOwned,
    identity: &Identity,
    signature: &[u8],
) -> Option<(&'b ApiBundleOwned, &'b TypeOwned)> {
    bundle
        .types
        .iter()
        .enumerate()
        .find_map(|(idx, location)| match location {
            TypeLocationOwned::InLine { ty, .. }
                if user_type_identity(bundle, ty)
                    .is_some_and(|(v, name)| v == identity.0 && name == identity.1)
                    && type_named(resolver, bundle, idx as u32, signature) =>
            {
                Some((bundle, ty))
            }
            _ => None,
        })
}

/// The snapshot of a crate version `resolver` finds ([Resolver::snapshot]); in tests, also one a test added with
/// `tests::add_known` (a crate of the test's own, which no snapshot file can be).
fn known<'a>(resolver: &'a Resolver, version: &FullVersionOwned) -> Option<&'a ApiBundleOwned> {
    #[cfg(test)]
    tests::note_lookup(version);
    #[cfg(test)]
    if let Some(snapshot) = tests::known(version) {
        return Some(snapshot);
    }
    resolver.snapshot(version)
}

/// The canonical bundle of a definition a snapshot refreshed in place replaced, found by its signature (EVO-68), see
/// [Resolver::superseded]; in tests, also one a test added with `tests::add_superseded`.
fn superseded<'a>(
    resolver: &'a Resolver,
    kind: Kind,
    version: &FullVersionOwned,
    name: &str,
    signature: &[u8],
) -> Option<&'a ApiBundleOwned> {
    #[cfg(test)]
    if let Some(found) = tests::superseded(kind, version, name, signature) {
        return Some(found);
    }
    resolver.superseded(kind, version, name, signature)
}

/// `bundle` with its skipped definitions put back from the snapshots `resolver` finds, or the superseded ones by
/// signature.
pub(crate) fn inline_known(resolver: &Resolver, bundle: &mut ApiBundleOwned) {
    let by_signature = |kind, version: &FullVersionOwned, name: &str, signature: &[u8]| {
        Ok(superseded(resolver, kind, version, name, signature).cloned())
    };
    ww_self::inline::inline_skipped_by_signature(
        bundle,
        &|v| known(resolver, v),
        Some(&by_signature),
    );
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use std::cell::RefCell;

    /// The snapshots of this workspace's crates through its `Cargo.lock` (the stdlib's, exact_units'), without the
    /// machine's cache: what a test that puts `ww_si` definitions back resolves with.
    pub(crate) fn workspace_resolver() -> Resolver {
        Resolver::new().with_cargo_scan(ww_snapshots::CargoScan {
            workspace: Some(std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR"))),
            cargo_home: ww_snapshots::cargo::default_cargo_home().ok(),
            unlocked: false,
        })
    }

    thread_local! {
        static KNOWN: RefCell<Vec<&'static ApiBundleOwned>> = const { RefCell::new(vec![]) };
        static LOOKED_UP: RefCell<Vec<FullVersionOwned>> = const { RefCell::new(vec![]) };
    }

    pub(super) fn note_lookup(version: &FullVersionOwned) {
        LOOKED_UP.with(|l| l.borrow_mut().push(version.clone()));
    }

    /// The crate versions whose snapshots the checker looked up on this thread since the last call.
    pub(crate) fn take_lookups() -> Vec<FullVersionOwned> {
        LOOKED_UP.with(|l| std::mem::take(&mut *l.borrow_mut()))
    }

    /// Makes `snapshot` known to the checker on this thread as an embedded one of its crate version.
    pub(crate) fn add_known(snapshot: ApiBundleOwned) {
        let snapshot: &'static ApiBundleOwned = Box::leak(Box::new(snapshot));
        KNOWN.with(|known| known.borrow_mut().push(snapshot));
    }

    pub(super) fn known(version: &FullVersionOwned) -> Option<&'static ApiBundleOwned> {
        KNOWN.with(|known| {
            known
                .borrow()
                .iter()
                .find(|snapshot| snapshot.ext_crates.first() == Some(version))
                .copied()
        })
    }

    thread_local! {
        static SUPERSEDED: RefCell<Vec<(Referenced, signature::Signatures, &'static ApiBundleOwned)>> =
            const { RefCell::new(vec![]) };
    }

    /// Makes a kept `definition` known to the checker on this thread as a superseded one of an
    /// embedded snapshot (EVO-68).
    pub(crate) fn add_superseded(kind: Kind, name: &str, definition: &signature::Definition) {
        let (mut bundle, signatures) =
            ww_self::definition_cache::decode_with_signatures(kind, name, &definition.bytes)
                .unwrap();
        let left_out = &definition.left_out;
        left_out.restore(&mut bundle, &signatures.shape).unwrap();
        let key = (
            kind,
            bundle.crate_version(0).unwrap().clone(),
            name.to_string(),
        );
        let bundle: &'static ApiBundleOwned = Box::leak(Box::new(bundle));
        SUPERSEDED.with(|s| s.borrow_mut().push((key, signatures, bundle)));
    }

    pub(super) fn superseded(
        kind: Kind,
        version: &FullVersionOwned,
        name: &str,
        reference: &[u8],
    ) -> Option<&'static ApiBundleOwned> {
        SUPERSEDED.with(|s| {
            s.borrow()
                .iter()
                .find(|((k, v, n), signatures, _)| {
                    *k == kind
                        && v == version
                        && n == name
                        && signatures.matches(reference).is_same_shape()
                })
                .map(|(_, _, b)| *b)
        })
    }
}

/// The definition of type `type_idx`: in-line, or for a skipped one (a `ww_si` type in an API) the definition with the
/// same name and signature in the snapshot of its crate. Field types of a definition from a snapshot refer
/// to that snapshot, only its own parameters can be read here.
fn type_def<'b>(
    resolver: &'b Resolver,
    bundle: &'b ApiBundleOwned,
    type_idx: u32,
) -> Option<&'b TypeOwned> {
    match bundle.types.get(type_idx as usize)? {
        TypeLocationOwned::InLine { ty, .. } => Some(ty),
        TypeLocationOwned::SkippedFullVersion { .. } => {
            skipped_def(resolver, bundle, type_idx).map(|(_, ty)| ty)
        }
    }
}

/// The definition of the skipped type `type_idx` from the embedded snapshot of its crate (see [type_def]), with that
/// snapshot: the bundle the definition's own field types refer to. `None` for an in-line type, or a definition no
/// snapshot has.
fn skipped_def<'b>(
    resolver: &'b Resolver,
    bundle: &ApiBundleOwned,
    type_idx: u32,
) -> Option<(&'b ApiBundleOwned, &'b TypeOwned)> {
    match bundle.types.get(type_idx as usize)? {
        TypeLocationOwned::InLine { .. } => None,
        TypeLocationOwned::SkippedFullVersion {
            crate_idx,
            type_name,
            signature: expected,
        } => {
            let version = bundle.crate_version(crate_idx.0).ok()?;
            let in_snapshot = known(resolver, version).and_then(|snapshot| {
                snapshot
                    .types
                    .iter()
                    .enumerate()
                    .find_map(|(idx, location)| match location {
                        TypeLocationOwned::InLine { ty, .. }
                            if user_type_identity(snapshot, ty)
                                .is_some_and(|(_, name)| name == type_name.as_str())
                                && (expected.is_empty()
                                    || type_named(resolver, snapshot, idx as u32, expected)) =>
                        {
                            Some((snapshot, ty))
                        }
                        _ => None,
                    })
            });
            // replaced by an in-place refresh of the snapshot (EVO-68)
            in_snapshot.or_else(|| {
                let found = superseded(resolver, Kind::Type, version, type_name, expected)?;
                match found.types.first()? {
                    TypeLocationOwned::InLine { ty, .. } => Some((found, ty)),
                    TypeLocationOwned::SkippedFullVersion { .. } => None,
                }
            })
        }
    }
}

/// Type parameters of a generic struct or enum that no field uses: markers, which only give the bytes a meaning (`U`
/// and `P` of `ww_si::Fixed<U, P, T, B>`, `PhantomData` in Rust, not in the model): their positions and names.
fn marker_params(def: &TypeOwned) -> Vec<(usize, &str)> {
    let (generics, all_fields): (&[GenericParamOwned], Vec<&FieldsOwned>) = match def {
        TypeOwned::Struct(s) => (&s.generics, vec![&s.fields]),
        TypeOwned::Enum(e) => (&e.generics, e.variants.iter().map(|v| &v.fields).collect()),
        _ => return vec![],
    };
    (0..generics.len())
        .filter(|&i| matches!(generics[i].kind, GenericParamKindOwned::Type))
        .filter(|&i| {
            !all_fields
                .iter()
                .any(|f| fields(f).iter().any(|f| uses_param(&f.ty, i)))
        })
        .map(|i| (i, generics[i].ident.as_str()))
        .collect()
}

fn uses_param(ty: &TypeOwned, idx: usize) -> bool {
    use TypeOwned::*;
    match ty {
        Param(p) => p.0 as usize == idx,
        Vec(ty) | Box(ty) | Series(ty) | EnumSet(ty) | Array { ty, .. } | MaxLen { ty, .. } => {
            uses_param(ty, idx)
        }
        Option { some_ty } => uses_param(some_ty, idx),
        Result { ok_ty, err_ty } => uses_param(ok_ty, idx) || uses_param(err_ty, idx),
        Tuple(types) => types.iter().any(|ty| uses_param(ty, idx)),
        Instance { args, .. } => args
            .iter()
            .any(|arg| matches!(arg, GenericArgOwned::Type(ty) if uses_param(ty, idx))),
        Struct(s) => fields(&s.fields).iter().any(|f| uses_param(&f.ty, idx)),
        Enum(e) => e
            .variants
            .iter()
            .any(|v| fields(&v.fields).iter().any(|f| uses_param(&f.ty, idx))),
        Bool
        | Char
        | NumericAny(_)
        | OutOfLine { .. }
        | Flag
        | String
        | RawUnsized
        | Range(_)
        | RangeInclusive(_) => false,
    }
}

/// The bounds among the marker arguments of an instance of `def`.
fn bounds_of(bundle: &ApiBundleOwned, def: &TypeOwned, args: &[GenericArgOwned]) -> Vec<Bound> {
    marker_params(def)
        .into_iter()
        .filter_map(|(i, _)| match args.get(i)? {
            GenericArgOwned::Type(ty) => bound(bundle, ty),
            _ => None,
        })
        .collect()
}

/// Name of a marker argument, with its crate for comparing.
fn marker_name(bundle: &ApiBundleOwned, ty: &TypeOwned, with_crate: bool) -> String {
    ty.human_name_bounded(with_crate, bundle, &[], MAX_NAME_LEN)
        .unwrap_or_else(|_| describe(ty))
}

/// A type's name as messages show it.
pub(crate) fn type_name(bundle: &ApiBundleOwned, ty: &TypeOwned) -> String {
    marker_name(bundle, ty, false)
}

/// Longest name of a type shown in a message.
const MAX_NAME_LEN: usize = 256;

/// A bound marker of `ww_si` (`B` of `Fixed<U, P, T, B>`), recognised by its name and arguments in any crate, as
/// dynamic clients do: `Unbounded`, `Range<MIN, MAX>`, `RangeU64<MIN, MAX>` and `RangeDec<MIN, MAX, EXP>`.
#[derive(Clone, Copy, Debug, PartialEq)]
enum Bound {
    Unbounded,
    /// `Saturating`: no bounds, arithmetic stops at the ends of the storage (STD-63). The same values as
    /// [Self::Unbounded].
    Saturating,
    /// `Wrapping`: no bounds, but the number is a position modulo 2^bits of its storage (binary angles, free-running
    /// counters, STD-63): differences and order mean something else than for a plain number.
    Wrapping,
    /// `MaybeNan`: a float without bounds that may be NaN (NUM-19). Every other bound refuses NaN, so it holds
    /// one value more than [Self::Unbounded].
    MaybeNan,
    /// `Finite`: a float without bounds that is never ±∞ nor NaN (NUM-20). Two values fewer than
    /// [Self::Unbounded].
    Finite,
    /// Inclusive.
    Range {
        min: Dec,
        max: Dec,
    },
}

/// `mantissa · 10^exp`.
#[derive(Clone, Copy, Debug, PartialEq)]
struct Dec(i128, i8);

impl Dec {
    fn cmp(&self, other: &Dec) -> Ordering {
        let exp = self.1.min(other.1);
        let scaled = |d: &Dec| {
            10i128
                .checked_pow((d.1 - exp) as u32)
                .and_then(|scale| d.0.checked_mul(scale))
        };
        match (scaled(self), scaled(other)) {
            (Some(a), Some(b)) => a.cmp(&b),
            // far apart: compare as floats
            _ => (self.0 as f64 * 10f64.powi(self.1 as i32))
                .total_cmp(&(other.0 as f64 * 10f64.powi(other.1 as i32))),
        }
    }
}

impl fmt::Display for Dec {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let Dec(m, exp) = *self;
        if exp >= 0 {
            return write!(f, "{m}{}", "0".repeat(exp as usize));
        }
        let digits = format!("{:0>width$}", m.unsigned_abs(), width = -exp as usize + 1);
        let (int, frac) = digits.split_at(digits.len() - (-exp) as usize);
        let sign = if m < 0 { "-" } else { "" };
        write!(f, "{sign}{int}.{frac}")
    }
}

impl Bound {
    /// Whether every value within `other` is within `self`.
    fn contains(&self, other: &Bound) -> bool {
        match (self, other) {
            (Bound::MaybeNan, _) => true,
            (_, Bound::MaybeNan) => false,
            (Bound::Unbounded | Bound::Saturating | Bound::Wrapping, _) => true,
            // a float range's ends are finite
            (Bound::Finite, Bound::Finite | Bound::Range { .. }) => true,
            (Bound::Finite, _) => false,
            (Bound::Range { .. }, Bound::Finite) => false,
            (Bound::Range { .. }, Bound::Unbounded | Bound::Saturating | Bound::Wrapping) => false,
            (
                Bound::Range { min, max },
                Bound::Range {
                    min: o_min,
                    max: o_max,
                },
            ) => min.cmp(o_min) != Ordering::Greater && o_max.cmp(max) != Ordering::Greater,
        }
    }
}

impl fmt::Display for Bound {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Bound::Unbounded => f.write_str("Unbounded"),
            Bound::Saturating => f.write_str("Saturating"),
            Bound::Wrapping => f.write_str("Wrapping"),
            Bound::MaybeNan => f.write_str("MaybeNan"),
            Bound::Finite => f.write_str("Finite"),
            Bound::Range { min, max } => write!(f, "{min}..={max}"),
        }
    }
}

fn bound(bundle: &ApiBundleOwned, ty: &TypeOwned) -> Option<Bound> {
    let (name, args): (Cow<str>, &[GenericArgOwned]) = match ty {
        TypeOwned::Instance { type_idx, args } => (def_name(bundle, type_idx.0)?.1, args),
        _ => match resolve(bundle, ty).ok()? {
            ResolvedTy::Ty(TypeOwned::Struct(s)) => match &s.instance_of {
                Some(instance_of) => (
                    def_name(bundle, instance_of.type_idx.0)?.1,
                    &instance_of.args,
                ),
                None if s.generics.is_empty() => (Cow::Borrowed(s.ident.as_str()), &[]),
                None => return None,
            },
            ResolvedTy::Skipped((_, name)) => (name, &[]),
            ResolvedTy::Ty(_) => return None,
        },
    };
    let num = |arg: &GenericArgOwned| match arg {
        GenericArgOwned::Const(ValueOwned::Numeric(n)) => n.to_i128(),
        _ => None,
    };
    match (name.rsplit("::").next()?, args) {
        ("Unbounded", []) => Some(Bound::Unbounded),
        ("Saturating", []) => Some(Bound::Saturating),
        ("Wrapping", []) => Some(Bound::Wrapping),
        ("MaybeNan", []) => Some(Bound::MaybeNan),
        ("Finite", []) => Some(Bound::Finite),
        ("Range" | "RangeU64", [min, max]) => Some(Bound::Range {
            min: Dec(num(min)?, 0),
            max: Dec(num(max)?, 0),
        }),
        ("RangeDec", [min, max, exp]) => {
            let exp = i8::try_from(num(exp)?).ok()?;
            Some(Bound::Range {
                min: Dec(num(min)?, exp),
                max: Dec(num(max)?, exp),
            })
        }
        _ => None,
    }
}

/// Type and const parameters of two versions of a generic definition: the same number, of the same kinds, in the
/// same order. Renaming one is not a change on the wire.
fn check_generics(w: &[GenericParamOwned], r: &[GenericParamOwned]) -> Result<(), String> {
    let kinds = |params: &[GenericParamOwned]| {
        params
            .iter()
            .map(|p| match &p.kind {
                GenericParamKindOwned::Type => p.ident.clone(),
                GenericParamKindOwned::Const { ty } => format!("const {}: {ty:?}", p.ident),
            })
            .collect::<Vec<_>>()
            .join(", ")
    };
    let same = w.len() == r.len()
        && w.iter().zip(r).all(|(w, r)| match (&w.kind, &r.kind) {
            (GenericParamKindOwned::Type, GenericParamKindOwned::Type) => true,
            (GenericParamKindOwned::Const { ty: w }, GenericParamKindOwned::Const { ty: r }) => {
                w == r
            }
            _ => false,
        });
    if same {
        Ok(())
    } else {
        Err(format!("parameters <{}> vs <{}>", kinds(w), kinds(r)))
    }
}

/// A length or bound that is a number: a const parameter only on one side, or two different ones, can't be
/// compared.
fn fixed(len: &Length) -> Result<u32, String> {
    len.fixed().map_err(|e| e.to_string())
}

fn user_type_identity<'a>(bundle: &'a ApiBundleOwned, ty: &'a TypeOwned) -> Option<Identity<'a>> {
    let (crate_idx, name) = match ty {
        TypeOwned::Struct(s) => (s.crate_idx, s.qualified_name()),
        TypeOwned::Enum(e) => (e.crate_idx, e.qualified_name()),
        _ => return None,
    };
    Some((bundle.crate_version(crate_idx.0).ok()?, Cow::Owned(name)))
}

pub fn fields(fields: &FieldsOwned) -> &[FieldOwned] {
    match fields {
        FieldsOwned::Named(fields) | FieldsOwned::Unnamed(fields) => fields,
        FieldsOwned::Unit => &[],
    }
}

pub fn field_name(idx: usize, field: &FieldOwned) -> String {
    match &field.ident {
        Some(ident) => format!("`{ident}`"),
        None => format!("{idx}"),
    }
}

/// A plain `f32` or `f64`.
fn is_float(ty: &TypeOwned) -> bool {
    matches!(
        ty,
        TypeOwned::NumericAny(NumericAnyTypeOwned::Base(
            NumericBaseType::F32 | NumericBaseType::F64
        ))
    )
}

fn describe(ty: &TypeOwned) -> String {
    match ty {
        TypeOwned::Bool => "bool".into(),
        TypeOwned::Char => "char".into(),
        TypeOwned::EnumSet(ty) => format!("EnumSet<{}>", describe(ty)),
        TypeOwned::NumericAny(n) => {
            // Base(U8) -> u8
            let n = format!("{n:?}");
            match n.strip_prefix("Base(").and_then(|n| n.strip_suffix(')')) {
                Some(base) => base.to_lowercase(),
                None => n,
            }
        }
        TypeOwned::OutOfLine { type_idx } => format!("type #{}", type_idx.0),
        TypeOwned::Flag => "flag".into(),
        TypeOwned::String => "String".into(),
        TypeOwned::RawUnsized => "RawUnsized".into(),
        TypeOwned::Vec(_) => "Vec".into(),
        TypeOwned::Series(_) => "Series".into(),
        TypeOwned::Array { len, .. } => format!("array of {}", len.human_name(&[])),
        TypeOwned::Instance { type_idx, .. } => format!("instance of generic type #{}", type_idx.0),
        TypeOwned::Param(idx) => format!("type parameter {}", idx.0),
        TypeOwned::Tuple(t) => format!("tuple of {}", t.len()),
        TypeOwned::Struct(s) => format!("struct {}", s.ident),
        TypeOwned::Enum(e) => format!("enum {}", e.ident),
        TypeOwned::Option { .. } => "Option".into(),
        TypeOwned::Result { .. } => "Result".into(),
        TypeOwned::Box(_) => "Box".into(),
        TypeOwned::Range(_) => "Range".into(),
        TypeOwned::RangeInclusive(_) => "RangeInclusive".into(),
        TypeOwned::MaxLen { max_len, ty } => {
            format!("{} of at most {}", describe(ty), max_len.human_name(&[]))
        }
    }
}

/// What a marker with a definition (INT-13) means, see [TypeCheck::check_markers].
enum Meaning {
    Unit(Box<CanonicalUnit>),
    Scale(Magnitude),
    Origin(Box<OriginDefOwned>),
}

fn meaning(bundle: &ApiBundleOwned, ty: &TypeOwned) -> Option<Meaning> {
    if let Ok(unit) = units::unit_of(ty, bundle) {
        return Some(Meaning::Unit(Box::new(unit)));
    }
    if let Ok(scale) = units::scale_of(ty, bundle) {
        return Some(Meaning::Scale(scale));
    }
    units::origin_of(ty, bundle)
        .ok()
        .map(|o| Meaning::Origin(Box::new(o)))
}

/// The units of a value by convention (STD-72) the unit marker `ty` is made of, by name, with their definitions.
fn conventional_units<'a>(
    bundle: &'a ApiBundleOwned,
    ty: &TypeOwned,
) -> Vec<(String, &'a UnitDefOwned)> {
    fn walk<'a>(
        bundle: &'a ApiBundleOwned,
        ty: &TypeOwned,
        depth: usize,
        out: &mut Vec<(String, &'a UnitDefOwned)>,
    ) {
        let (TypeOwned::Instance { type_idx, .. } | TypeOwned::OutOfLine { type_idx }) = ty else {
            return;
        };
        let Ok((TypeOwned::Struct(s), _)) = bundle.get_ty(type_idx.0) else {
            return;
        };
        if let Some(MarkerDefOwned::Unit(u) | MarkerDefOwned::Base(u)) = s.marker()
            && matches!(u.provenance, Provenance::Conventional { .. })
        {
            out.push((s.qualified_name(), u));
        }
        let args = match (ty, &s.instance_of) {
            (TypeOwned::Instance { args, .. }, _) => args,
            (_, Some(inst)) => &inst.args,
            _ => return,
        };
        if depth < 16 {
            for arg in args {
                if let GenericArgOwned::Type(arg) = arg {
                    walk(bundle, arg, depth + 1, out);
                }
            }
        }
    }
    let mut out = vec![];
    walk(bundle, ty, 0, &mut out);
    out
}

/// `defined` or `conventional (NIST SP 811, 2008)`.
fn provenance(p: &Provenance) -> String {
    match p {
        Provenance::Defined => "defined".into(),
        Provenance::Conventional { source, year } => format!("conventional ({source}, {year})"),
        Provenance::Unknown(_) => "a provenance of a newer version".into(),
    }
}

/// One step of a number: the units and scales of an instance multiplied, in coherent SI, and the kind of quantity
/// it is of (STD-68).
struct Step {
    dim: DimOwned,
    magnitude: Magnitude,
    kind: QuantityExprOwned,
}

impl Step {
    fn one() -> Self {
        Step {
            dim: exact_units::Dim::ONE.into(),
            magnitude: Magnitude::ONE,
            kind: QuantityExprOwned::Derived(Box::new(exact_units::Dim::ONE.into())),
        }
    }

    fn same(&self, other: &Step) -> bool {
        self.dim.as_dim().same(other.dim.as_dim())
            && self.magnitude == other.magnitude
            && self.kind == other.kind
    }

    /// The same but for a quantity on one side only: a unit that gained (or lost) one of its own under its name.
    fn same_but_kind_added(&self, other: &Step) -> bool {
        self.dim.as_dim().same(other.dim.as_dim())
            && self.magnitude == other.magnitude
            && self.kind.is_derived() != other.kind.is_derived()
    }

    fn mul(&mut self, meaning: &Meaning) -> Result<(), String> {
        let (dim, magnitude) = match meaning {
            Meaning::Unit(unit) => (Some(&unit.dim), unit.magnitude),
            Meaning::Scale(scale) => (None, *scale),
            Meaning::Origin(_) => return Ok(()),
        };
        if let Some(dim) = dim {
            let product = self.dim.checked_mul(dim).ok_or("dimension out of range")?;
            if let Meaning::Unit(unit) = meaning {
                // the rules give a spec of a factor or a derived/ratio quantity, never a new spec
                self.kind = match self.kind.as_expr().mul(
                    self.dim.as_dim(),
                    unit.quantity.as_expr(),
                    dim.as_dim(),
                    product.as_dim(),
                ) {
                    exact_units::QuantityExpr::Spec(r) => QuantityExprOwned::Spec(r.id().into()),
                    exact_units::QuantityExpr::RatioOf(d) => {
                        QuantityExprOwned::RatioOf(Box::new(d.into()))
                    }
                    exact_units::QuantityExpr::Derived(d) => {
                        QuantityExprOwned::Derived(Box::new(d.into()))
                    }
                };
            }
            self.dim = product;
        }
        self.magnitude = self
            .magnitude
            .checked_mul(magnitude)
            .map_err(|e| format!("factor out of range: {e:?}"))?;
        Ok(())
    }
}

/// `x` with at most 6 decimals, without trailing zeros: `4.448222`, `1000`.
fn round6(x: f64) -> String {
    let s = format!("{x:.6}");
    let s = s.trim_end_matches('0');
    s.trim_end_matches('.').to_string()
}
