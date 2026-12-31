//! Definitions the device left out of its introspection data and this host has no snapshot of (CLT-116): a newer
//! device names traits and types of crate versions the client never saw. What is in them is unknown, not missing.
//!
//! The client has its own definition by the same crate and name, and the device says three things about the one it
//! left out: the crate version, the crate's wire version and the signature. [guard] decides from them alone whether
//! the client's definition can stand for the device's, so nothing is asked of the device and the wire doesn't change.

use std::borrow::Cow;
use std::collections::{BTreeMap, HashMap, HashSet};

use tracing::debug;
use ww_self::definition_cache::{Kind, decode_with_signatures};
use ww_self::inline::inline_skipped_by_signature;
use ww_self::signature::{self, canonical_type, no_resolve, shape_part};
use ww_self::visit::{self, Visit};
use ww_self::visit_mut::{self, VisitMut};
use ww_self::{
    ApiBundleOwned, ApiItemOwned, ApiLevelLocationOwned, InstanceOfOwned, TypeLocationOwned,
    TypeOwned,
};
use ww_version::{FullVersionOwned, WireVersion};

/// Whether the client's definition can stand for the device's, which this host doesn't have.
#[derive(Clone, Debug, PartialEq)]
pub(super) enum Guard {
    /// The signatures are equal: the two are one definition. They name the crate version, so this is one version.
    Same,
    /// Another revision on the same wire line: what the client knows of it works, `#[since]` says what the device
    /// may lack.
    Line,
    /// Nothing says that the two agree on the bytes; the reason.
    Refused(String),
}

/// The crate a definition is from, as one side has it.
#[derive(Copy, Clone)]
pub(super) struct Origin<'a> {
    pub(super) version: &'a FullVersionOwned,
    pub(super) wire: Option<WireVersion>,
}

impl<'a> Origin<'a> {
    fn of(bundle: &'a ApiBundleOwned, crate_idx: u32) -> Option<Self> {
        Some(Origin {
            version: bundle.crate_version(crate_idx).ok()?,
            wire: bundle.crate_wire(crate_idx),
        })
    }
}

impl std::fmt::Display for Origin<'_> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let v = &self.version.version;
        write!(f, "{}.{}.{}", v.major.0, v.minor.0, v.patch.0)?;
        match self.wire {
            Some(wire) => write!(f, " ({wire})"),
            None => Ok(()),
        }
    }
}

/// Decides about the definition `name` (`trait Ports`) of one crate on both sides. `same`: whether the signatures are
/// equal, `None` when the client's can't be calculated.
pub(super) fn guard(
    name: &str,
    client: Origin<'_>,
    device: Origin<'_>,
    same: Option<bool>,
) -> Guard {
    let refused = |why: &str| {
        Guard::Refused(format!(
            "the device's {name} of {} {device} is not known here, the client has it from {client}: {why}",
            device.version.crate_id
        ))
    };
    if let (Some(client_wire), Some(device_wire)) = (client.wire, device.wire)
        && client.version != device.version
        && !client_wire.same_line(&device_wire)
    {
        return refused("different wire lines");
    }
    if same == Some(true) {
        return Guard::Same;
    }
    if client.version == device.version && same == Some(false) {
        return refused(
            "one crate version with two definitions, changed without a version bump; build both sides from one \
             revision",
        );
    }
    match (client.wire, device.wire) {
        (Some(_), Some(wire)) if wire.is_design_line() => {
            refused("the wire can change with any revision of the design line")
        }
        (Some(_), Some(_)) => Guard::Line,
        _ if client.version.is_protocol_compatible(device.version) => Guard::Line,
        _ => refused("incompatible crate versions, and no wire version on both sides"),
    }
}

/// The client's API as its crate declares it: instances of generic types refer to the generic definition again, as in
/// the bundle that was signed. [ww_self::generics::instantiate] wrote them out, which changes every signature over
/// them. Without anything left out of `device` no signature is looked at, and the API is given back as it is.
pub(super) fn as_declared<'a>(
    client: &'a ApiBundleOwned,
    device: &ApiBundleOwned,
) -> Cow<'a, ApiBundleOwned> {
    struct Declared(HashMap<u32, InstanceOfOwned>);
    impl VisitMut for Declared {
        fn visit_type(&mut self, node: &mut TypeOwned) {
            if let TypeOwned::OutOfLine { type_idx } = node
                && let Some(instance) = self.0.get(&type_idx.0)
            {
                *node = TypeOwned::Instance {
                    type_idx: instance.type_idx,
                    args: instance.args.clone(),
                };
            }
            visit_mut::visit_type(self, node);
        }
    }
    let instances = client.types.iter().enumerate().filter_map(|(idx, l)| {
        let instance = instance_of(l)?;
        Some((u32::try_from(idx).ok()?, instance.clone()))
    });
    let left_out = |l: &TypeLocationOwned| !matches!(l, TypeLocationOwned::InLine { .. });
    let trait_left_out =
        |l: &ApiLevelLocationOwned| !matches!(l, ApiLevelLocationOwned::InLine { .. });
    if !device.types.iter().any(left_out) && !device.traits.iter().any(trait_left_out) {
        return Cow::Borrowed(client);
    }
    let mut declared = Declared(instances.collect());
    if declared.0.is_empty() {
        return Cow::Borrowed(client);
    }
    let mut bundle = client.clone();
    declared.visit_api_bundle(&mut bundle);
    Cow::Owned(bundle)
}

fn instance_of(location: &TypeLocationOwned) -> Option<&InstanceOfOwned> {
    match location {
        TypeLocationOwned::InLine {
            ty: TypeOwned::Struct(s),
            ..
        } => s.instance_of.as_ref(),
        TypeLocationOwned::InLine {
            ty: TypeOwned::Enum(e),
            ..
        } => e.instance_of.as_ref(),
        _ => None,
    }
}

/// The [Guard] of the trait `device_idx`, which the device left out, against the client's trait `client_idx` at the
/// same path; `client` is [as_declared]. `None` when the two are not one trait of one crate, or the device has it
/// in-line.
pub(super) fn trait_guard(
    (client, client_idx): (&ApiBundleOwned, u32),
    (device, device_idx): (&ApiBundleOwned, u32),
) -> Option<Guard> {
    let (client_crate, client_name) = match client.traits.get(client_idx as usize)? {
        ApiLevelLocationOwned::InLine { level, .. } => (level.crate_idx, &level.trait_name),
        ApiLevelLocationOwned::SkippedFullVersion {
            crate_idx,
            trait_name,
            ..
        } => (*crate_idx, trait_name),
        ApiLevelLocationOwned::SkippedCompactVersion { .. } => return None,
    };
    let same = |reference: &[u8]| match client.traits.get(client_idx as usize)? {
        ApiLevelLocationOwned::InLine { .. } => {
            signature::trait_signatures(client, client_idx, &no_resolve)
                .ok()
                .map(|s| s.matches(reference).is_same_shape())
        }
        ApiLevelLocationOwned::SkippedFullVersion { signature, .. }
        | ApiLevelLocationOwned::SkippedCompactVersion { signature, .. } => {
            Some(shape_part(signature) == shape_part(reference))
        }
    };
    match device.traits.get(device_idx as usize)? {
        ApiLevelLocationOwned::InLine { .. } => None,
        ApiLevelLocationOwned::SkippedFullVersion {
            crate_idx,
            trait_name,
            signature,
        } => {
            let client = Origin::of(client, client_crate.0)?;
            let device = Origin::of(device, crate_idx.0)?;
            (client.version.crate_id == device.version.crate_id && client_name == trait_name).then(
                || {
                    guard(
                        &format!("trait {trait_name}"),
                        client,
                        device,
                        same(signature),
                    )
                },
            )
        }
        // names neither its crate nor its wire version: only the signature is left
        ApiLevelLocationOwned::SkippedCompactVersion { signature, .. } => {
            Some(match same(signature) {
                Some(true) => Guard::Same,
                _ => Guard::Refused(format!(
                    "the device's trait here is not known, and its signature is not the one of the client's \
                     {client_name}"
                )),
            })
        }
    }
}

/// The types a device left out, after the client's definitions took the place of those they can stand for.
pub(super) struct Types {
    /// The device's API with those definitions put in, `None` when nothing was.
    pub(super) filled: Option<ApiBundleOwned>,
    /// The types left out that the client has another, incompatible definition of: type index and reason.
    refused: BTreeMap<u32, String>,
}

/// Looks at every type `device` left out by [guard]; `client` is [as_declared]. A type the client has no definition
/// of stays left out: nothing of the client's refers to it by name.
pub(super) fn types(client: &ApiBundleOwned, device: &ApiBundleOwned) -> Types {
    let mut refused = BTreeMap::new();
    let mut stand_ins: HashMap<(FullVersionOwned, String), ApiBundleOwned> = HashMap::new();
    for (idx, location) in (0u32..).zip(&device.types) {
        let TypeLocationOwned::SkippedFullVersion {
            crate_idx,
            type_name,
            signature,
        } = location
        else {
            continue;
        };
        let Some(device_origin) = Origin::of(device, crate_idx.0) else {
            continue;
        };
        match type_guard(client, device_origin, type_name, signature) {
            Some((_, Guard::Refused(reason))) => {
                refused.insert(idx, reason);
            }
            Some((client_idx, Guard::Same | Guard::Line)) => {
                match definition(client, client_idx, type_name) {
                    Ok(definition) => {
                        let key = (device_origin.version.clone(), type_name.clone());
                        stand_ins.insert(key, definition);
                    }
                    Err(e) => debug!("no definition of type {type_name} to compare with: {e:#}"),
                }
            }
            None => {}
        }
    }
    let filled = (!stand_ins.is_empty())
        .then(|| fill(device, &stand_ins))
        .and_then(|filled| {
            filled
                .inspect_err(|e| debug!("types the device left out stay unknown: {e:#}"))
                .ok()
        });
    Types { filled, refused }
}

/// The client's definition of the type `name` of the device's crate and what [guard] says of it. A client can have
/// the type from two versions of the crate: the one closest to the device's is taken.
fn type_guard(
    client: &ApiBundleOwned,
    device: Origin<'_>,
    name: &str,
    reference: &[u8],
) -> Option<(u32, Guard)> {
    let candidates = (0u32..).zip(&client.types).filter_map(|(idx, location)| {
        let TypeLocationOwned::InLine { ty, crate_idx } = location else {
            return None;
        };
        let named = match ty {
            TypeOwned::Struct(s) => s.is_named(name),
            TypeOwned::Enum(e) => e.is_named(name),
            _ => false,
        };
        let origin = Origin::of(client, crate_idx.0)?;
        if !named
            || origin.version.crate_id != device.version.crate_id
            || instance_of(location).is_some()
        {
            return None;
        }
        let same = signature::type_signatures(client, idx, &no_resolve)
            .ok()
            .map(|s| s.matches(reference).is_same_shape());
        Some((idx, guard(&format!("type {name}"), origin, device, same)))
    });
    candidates.min_by_key(|(_, guard)| match guard {
        Guard::Same => 0,
        Guard::Line => 1,
        Guard::Refused(_) => 2,
    })
}

/// The definition of the client's type `idx` with everything it refers to, as a bundle of its own.
fn definition(client: &ApiBundleOwned, idx: u32, name: &str) -> anyhow::Result<ApiBundleOwned> {
    let definition = canonical_type(client, idx, &no_resolve)?;
    let (mut bundle, signatures) = decode_with_signatures(Kind::Type, name, &definition.bytes)?;
    if !definition.left_out.is_empty() {
        definition
            .left_out
            .restore(&mut bundle, &signatures.shape)?;
    }
    Ok(bundle)
}

/// `device` with the types in `stand_ins` put in, by crate version and name. Type indices stay as they are.
fn fill(
    device: &ApiBundleOwned,
    stand_ins: &HashMap<(FullVersionOwned, String), ApiBundleOwned>,
) -> anyhow::Result<ApiBundleOwned> {
    let mut filled = device.clone();
    inline_skipped_by_signature(
        &mut filled,
        &no_resolve,
        Some(&|kind, version, name, _| {
            Ok(match kind {
                // a trait's own items would hide what the device's revision has (`#[since]`)
                Kind::Trait => None,
                Kind::Type => stand_ins.get(&(version.clone(), name.to_owned())).cloned(),
            })
        }),
    );
    ww_self::generics::instantiate(&mut filled)?;
    Ok(filled)
}

impl Types {
    /// The reason of the first refused type that a value of `item` of `device` can hold.
    pub(super) fn refused_in(
        &self,
        device: &ApiBundleOwned,
        item: &ApiItemOwned,
    ) -> Option<&String> {
        if self.refused.is_empty() {
            return None;
        }
        let mut reached = Reached {
            bundle: device,
            types: HashSet::new(),
        };
        reached.visit_api_item(item);
        self.refused
            .iter()
            .find(|(idx, _)| reached.types.contains(idx))
            .map(|(_, reason)| reason)
    }
}

/// Every type definition an item refers to, directly or through others.
struct Reached<'a> {
    bundle: &'a ApiBundleOwned,
    types: HashSet<u32>,
}

impl<'a> Visit<'a> for Reached<'a> {
    fn visit_type(&mut self, node: &'a TypeOwned) {
        if let TypeOwned::OutOfLine { type_idx } | TypeOwned::Instance { type_idx, .. } = node
            && self.types.insert(type_idx.0)
            && let Some(location) = self.bundle.types.get(type_idx.0 as usize)
        {
            self.visit_type_location(location);
        }
        visit::visit_type(self, node);
    }
}
