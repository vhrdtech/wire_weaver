//! Which removed types only a removed enum variant used (EVO-120): the wire keeps without them, as it keeps without
//! the variant.
//!
//! A reader of the new version takes the variant of an older writer as the enum's catch-all and never reads what is in
//! it, so a type found only there leaves with it. A type with another way onto the wire is still a wire break: one that
//! a trait, a settings group or a type that stays uses, and one that nothing in the crate uses, for then other crates
//! do.

use std::collections::{BTreeMap, BTreeSet};

#[cfg(feature = "source")]
use ww_self::FutureVersionOwned;
use ww_self::visit::{self, Visit};
use ww_self::{ApiBundleOwned, ItemEnumOwned, TypeLocationOwned, TypeOwned, VariantOwned};

use crate::own_types;

/// A type, by its index in [ApiBundleOwned::types].
pub(crate) type TypeIdx = usize;

/// `[package.metadata.wire_weaver.removed_with]` of the new version: by removed variant (`Kind::Hold`), the types that
/// left with it though no definition names them there, such as the answer to a request.
pub(crate) type RemovedWith = BTreeMap<String, Vec<String>>;

/// The definitions a part of a bundle names.
#[derive(Default)]
struct Uses(BTreeSet<TypeIdx>);

impl<'ast> Visit<'ast> for Uses {
    fn visit_type(&mut self, node: &'ast TypeOwned) {
        if let TypeOwned::OutOfLine { type_idx } | TypeOwned::Instance { type_idx, .. } = node {
            self.0.insert(type_idx.0 as TypeIdx);
        }
        visit::visit_type(self, node);
    }
}

/// The definitions of `old` in `removed` that only `gone` used, directly or through other removed types. `gone` are
/// the removed variants a new reader takes as the catch-all, each with the index of its enum, which stays; `with` are
/// the removed types that the crate says came with one of them.
pub(crate) fn only_in_variants(
    old: &ApiBundleOwned,
    removed: &BTreeSet<TypeIdx>,
    gone: &[(TypeIdx, &VariantOwned)],
    with: &BTreeSet<TypeIdx>,
) -> BTreeSet<TypeIdx> {
    let uses_of = |idx: TypeIdx| {
        let mut uses = Uses::default();
        if let Some(location) = old.types.get(idx) {
            uses.visit_type_location(location);
        }
        uses.0
    };
    // a type that nothing else in the crate names is there for other crates, unless the crate says otherwise
    let mut used_by_others = BTreeSet::new();
    let mut outside = Uses::default();
    let without_types = ApiBundleOwned {
        types: vec![],
        ..old.clone()
    };
    outside.visit_api_bundle(&without_types);
    for (idx, location) in old.types.iter().enumerate() {
        used_by_others.extend(uses_of(idx).into_iter().filter(|used| *used != idx));
        if removed.contains(&idx) {
            continue;
        }
        match location {
            TypeLocationOwned::InLine {
                ty: TypeOwned::Enum(def),
                ..
            } => {
                let is_gone = |variant: &VariantOwned| {
                    gone.iter().any(|(enum_idx, gone)| {
                        *enum_idx == idx && gone.discriminant == variant.discriminant
                    })
                };
                for variant in def.variants.iter().filter(|v| !is_gone(v)) {
                    outside.visit_variant(variant);
                }
            }
            location => outside.visit_type_location(location),
        }
    }
    used_by_others.extend(&outside.0);
    used_by_others.extend(with);
    outside.0.extend(removed.difference(&used_by_others));

    let reached = |from: BTreeSet<TypeIdx>| {
        let mut found = BTreeSet::new();
        let mut next: Vec<TypeIdx> = from.into_iter().collect();
        while let Some(idx) = next.pop() {
            if removed.contains(&idx) && found.insert(idx) {
                next.extend(uses_of(idx));
            }
        }
        found
    };
    let mut in_variants = Uses(with.clone());
    for (_, variant) in gone {
        in_variants.visit_variant(variant);
    }
    let still_used = reached(outside.0);
    reached(in_variants.0)
        .difference(&still_used)
        .copied()
        .collect()
}

/// The enum that `name` (`Kind::Hold`) is a variant of in `bundle`'s own crate, with the variant when it has it.
pub(crate) fn enum_of<'a>(
    bundle: &'a ApiBundleOwned,
    name: &str,
) -> Option<(&'a ItemEnumOwned, Option<&'a VariantOwned>)> {
    let (enum_name, variant) = name.rsplit_once("::")?;
    match own_types(bundle).get(enum_name)? {
        TypeOwned::Enum(def) => Some((def, def.variants.iter().find(|v| v.ident == variant))),
        _ => None,
    }
}

/// Checks `removed_with` of a crate against its `source` and its saved snapshots, `saved`: every name is one a snapshot
/// knows, the variants and types are gone, and the enums have a catch-all.
#[cfg(feature = "source")]
pub(crate) fn verify(
    removed_with: &RemovedWith,
    source: &ApiBundleOwned,
    saved: &[ApiBundleOwned],
) -> Result<(), String> {
    let refuse = |what: String| {
        Err(format!(
            "[package.metadata.wire_weaver.removed_with]: {what}"
        ))
    };
    let own = own_types(source);
    for (variant, types) in removed_with {
        let known = |bundle| enum_of(bundle, variant).is_some_and(|(_, variant)| variant.is_some());
        if !saved.iter().any(known) {
            return refuse(format!("no saved snapshot has the variant `{variant}`"));
        }
        match enum_of(source, variant) {
            Some((_, Some(_))) => return refuse(format!("the variant `{variant}` is still there")),
            Some((def, None))
                if !matches!(def.future_version, Some(FutureVersionOwned::Variant { .. })) =>
            {
                return refuse(format!(
                    "`{}` has no catch-all, so removing `{variant}` breaks the wire",
                    def.ident
                ));
            }
            _ => {}
        }
        for name in types {
            if !saved.iter().any(|b| own_types(b).contains_key(name)) {
                return refuse(format!("no saved snapshot has the type `{name}`"));
            }
            if own.contains_key(name) {
                return refuse(format!("the type `{name}` is still there"));
            }
        }
    }
    Ok(())
}
