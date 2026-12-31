use super::{
    api::convert_trait,
    bus,
    crate_walker::{
        CrateCache, CrateContext, Load, Scratch, find_root, get_trait, root_detail, root_wire,
    },
    settings_group,
    ty::{convert_named_def, convert_ty, is_phantom_data},
    util::{
        collect_docs, get_short_name_attr, get_wire_attr, use_tree_globs, use_tree_names,
        use_tree_path_to,
    },
};
use anyhow::{Context, Result, anyhow};
use shrink_wrap::UNib32;
use std::collections::{BTreeMap, HashSet};
use std::path::{Path, PathBuf};
use std::rc::Rc;
use syn::{Attribute, Ident, Item, Visibility};
use ww_self::signature::{no_resolve, trait_signatures, type_signatures};
use ww_self::visit::{self, Visit};
use ww_self::visit_mut::{self, VisitMut};
use ww_self::{
    ApiBundleOwned, ApiItemKindOwned, ApiItemOwned, ApiLevelLocationOwned, ApiLevelOwned,
    BusApiOwned, ItemEnumOwned, ItemStructOwned, Multiplicity, SettingsGroupOwned,
    TypeLocationOwned, TypeOwned,
};
use ww_snapshots::Resolver;
use ww_version::{FullVersionOwned, WireVersion};

/// Load all `#[ww_trait]`/`#[ww_api_root]` traits and all `#[derive_shrink_wrap]` types and unit marker structs
/// (`pub struct Volt;`) defined in a crate's `src/lib.rs`, in its `pub mod`s at any depth, or re-exported with
/// `pub use` from its modules. Each is known by its path and name (`units::Volt`, API-46).
///
/// Intended to be saved and kept around as a crate snapshot, so that API bundles can refer to its traits and types
/// by crate name, version and item name only ([TypeLocationOwned::SkippedFullVersion] and
/// [ApiLevelLocationOwned::SkippedFullVersion]), instead of carrying full definitions.
///
/// Returned bundle layout:
/// * `root` is named after the crate, contains crate-level docs, and one [ApiItemKindOwned::Trait] item per trait,
///   sorted by name (empty for crates with data types only).
/// * `ext_crates[0]` is the crate itself.
/// * Traits, types and crates are in [canonical order](ww_self::order::canonical_order) (EVO-77): a snapshot
///   depends only on the crate's API, not on the file or the order its items are written in. The items of each
///   trait, the fields of a struct and the variants of an enum keep their source order, which is the API's.
/// * `wire` is the crate's wire version: the `[package.metadata.wire_weaver] wire = ..` of its `Cargo.toml` (EVO-26,
///   EVO-31), or in a test crate its `#[ww_api_root(wire = ..)]`; `None` without either.
///   `ext_wire` has it for every crate in `ext_crates` that declares one.
/// * Traits and types defined in this crate are in-line, traits and types from other crates are skipped
///   (their definitions belong to those crates' snapshots), with a signature of the left out definition
///   (see [ww_self::signature]). Those of a crate that says it keeps no snapshots
///   (`[package.metadata.wire_weaver] snapshots = false`) are in-line too. Entries only needed by skipped definitions are dropped.
pub fn load_crate(crate_path: &Path) -> Result<ApiBundleOwned> {
    load_crate_with_notes(crate_path).map(|(bundle, _notes)| bundle)
}

/// What a load found in the source besides the bundle, not part of the API model: for `ww api check` to show and
/// the evolution checker to use.
#[derive(Clone, Debug)]
pub struct SourceNotes {
    /// Unit-suffix hints (TOOL-22).
    pub hints: Vec<super::UnitHint>,
    /// `#[no_unit_hint]`s with no reason or an empty one, what `ww api check --strict` refuses.
    pub unreasoned: Vec<super::UnreasonedSilence>,
    /// Enums marked `#[full_enum("reason")]` (EVO-115), of every crate walked: the checker takes its own crate's.
    pub full_enums: Vec<super::FullEnum>,
    /// Resources marked `#[moved_from]` (EVO-40), of every crate walked: the checker takes its own crate's.
    pub moved_from: Vec<super::MovedFrom>,
    /// The module of every trait the load converted, by crate and trait name, empty at the crate root: the API model
    /// names a trait by crate and name only, so roots of one crate reaching a `Channel` each can't tell from the
    /// bundles whether it is one trait (`common::Channel`) or two (`wire_v1::Channel`, EVO-42). One load never has two
    /// traits of one name (the walker refuses them). Types carry their path in the model (API-46).
    pub trait_modules: BTreeMap<(String, String), Vec<String>>,
    /// The walked bundle before other crates' traits and types were left out of it: their definitions as the
    /// source has them, every one in-line. The bundle names a left-out definition by its crate version, name and
    /// signature, which an embedded snapshot may hold under another signature when that crate changed without a
    /// version bump (a version not published); the checker finds this side's definition here (EVO-67).
    pub definitions: ApiBundleOwned,
    /// The directory of every crate the load read, sorted: where their `api_snapshots/` are, which the checker
    /// resolves skipped definitions through first.
    pub crate_dirs: Vec<PathBuf>,
}

/// [load_crate], also returning what else the source says ([SourceNotes]).
pub fn load_crate_with_notes(crate_path: &Path) -> Result<(ApiBundleOwned, SourceNotes)> {
    CrateCache::default().load_crate_with_notes(crate_path)
}

impl CrateCache {
    /// [load_crate] with this cache.
    pub fn load_crate(&self, crate_path: &Path) -> Result<ApiBundleOwned> {
        self.load_crate_with_notes(crate_path)
            .map(|(bundle, _notes)| bundle)
    }

    /// [load_crate_with_notes] with this cache.
    pub fn load_crate_with_notes(
        &self,
        crate_path: &Path,
    ) -> Result<(ApiBundleOwned, SourceNotes)> {
        self.walk(crate_path, Load::Crate, |scratch| {
            load_crate_in(crate_path, scratch)
        })
    }

    /// [load_root] with this cache.
    pub fn load_root(&self, crate_path: &Path, root: &str) -> Result<ApiBundleOwned> {
        self.load_root_with_notes(crate_path, root)
            .map(|(bundle, _notes)| bundle)
    }

    /// [load_root_with_notes] with this cache.
    pub fn load_root_with_notes(
        &self,
        crate_path: &Path,
        root: &str,
    ) -> Result<(ApiBundleOwned, SourceNotes)> {
        self.walk(crate_path, Load::Root(root.to_string()), |scratch| {
            load_root_in(crate_path, root, scratch)
        })
    }
}

pub(crate) fn load_crate_in(
    crate_path: &Path,
    scratch: &mut Scratch,
) -> Result<(ApiBundleOwned, SourceNotes)> {
    scratch.dedup_traits = true;
    // loaded first, so gets crate_idx 0; with every feature, so types whose serdes is behind one are in (API-60)
    let (entry, items, wire, settings) = scratch.walk(|scratch| {
        let entry = CrateContext::load_all_features(crate_path, scratch)?;
        if entry.has_roots_table()? {
            return Err(anyhow!(
                "a crate with several API roots (`[package.metadata.wire_weaver.roots]`, EVO-37) has a snapshot per \
                 root (load_root, EVO-38), not one of the whole crate"
            ))
            .context(entry.err_context());
        }
        let mut items = vec![];
        let mut globs = vec![];
        let mut root = SnapshotRoot::default();
        for item in &entry.lib_rs_ast.items {
            convert_snapshot_item(item, &entry, scratch, &mut items, &mut root, &mut globs)?;
        }
        // after everything else, so a glob re-export only appends what isn't in yet; each module once
        let mut globbed = std::collections::HashSet::new();
        while !globs.is_empty() {
            for module in std::mem::take(&mut globs) {
                if !globbed.insert(module.module_names()) {
                    continue;
                }
                for item in &module.lib_rs_ast.items {
                    convert_snapshot_item(item, &module, scratch, &mut items, &mut root, &mut globs)?;
                }
            }
        }
        let wire = match root.wire {
            Some((wire, trait_name)) => root_wire(Some(wire), &entry, &trait_name, scratch)?,
            None => entry.wire,
        };
        let settings = settings_group::collect(&entry, scratch)?;
        Ok((entry, items, (wire, root.detail, root.short_name, root.bus), settings))
    })?;

    let docs = collect_docs(&entry.lib_rs_ast.attrs);
    snapshot_bundle(scratch, docs, items, wire, settings, true)
}

/// The snapshot of one API root of a crate with several (`[package.metadata.wire_weaver.roots]`, EVO-37, EVO-38):
/// `root` names it by module path and name (`wire_v2::Thermo`, a key of [api_roots](super::crate_walker::api_roots)).
///
/// Laid out as [load_crate]'s bundle, so the checker compares it the same way, with these differences:
/// * `root` has one [ApiItemKindOwned::Trait] item, the API root.
/// * Only the traits and types the root reaches are in: another line's root and types, or a shared type no root
///   uses, are not part of this root's wire.
/// * `#[since = "w1.5, w2.2"]` on a shared item takes the revision on this root's line.
/// * `wire` is the root's wire version from the `roots` table.
///
/// A root of `[package.metadata.wire_weaver.retired_roots]` (`ww api line retire`) loads too, at its last wire
/// version, when its module is still in the source.
pub fn load_root(crate_path: &Path, root: &str) -> Result<ApiBundleOwned> {
    load_root_with_notes(crate_path, root).map(|(bundle, _notes)| bundle)
}

/// [load_root], also returning what else the source says ([SourceNotes]).
pub fn load_root_with_notes(
    crate_path: &Path,
    root: &str,
) -> Result<(ApiBundleOwned, SourceNotes)> {
    CrateCache::default().load_root_with_notes(crate_path, root)
}

pub(crate) fn load_root_in(
    crate_path: &Path,
    root: &str,
    scratch: &mut Scratch,
) -> Result<(ApiBundleOwned, SourceNotes)> {
    scratch.dedup_traits = true;
    let (entry, item, wire, settings) = scratch.walk(|scratch| {
        let entry = CrateContext::load_all_features(crate_path, scratch)?;
        let roots = entry.roots_table()?;
        if roots.is_empty() {
            return Err(anyhow!(
                "the crate has no `[package.metadata.wire_weaver.roots]` table: its snapshot is the whole crate \
                 (load_crate), not one per root"
            ))
            .context(entry.err_context());
        }
        // a retired root (`ww api line retire`) still loads by name, to compare its kept module with its last snapshot
        if !roots.contains_key(root) && !entry.retired_roots_table()?.contains_key(root) {
            return Err(anyhow!(
                "`{root}` is not an API root of the crate: `[package.metadata.wire_weaver.roots]` lists {}",
                roots
                    .keys()
                    .map(|k| format!("`{k}`"))
                    .collect::<Vec<_>>()
                    .join(", ")
            ))
            .context(entry.err_context());
        }
        let (root_cx, trait_name) = find_root(&entry, Some(root), scratch)?;
        let item_trait = get_trait(&root_cx.lib_rs_ast, &trait_name)?;
        if !item_trait.attrs.iter().any(bus::is_root_attr) {
            return Err(anyhow!(
                "`{root}` is listed in `[package.metadata.wire_weaver.roots]`, but is not a #[ww_api_root] or \
                 #[chorus_bus]"
            ))
            .context(root_cx.err_context());
        }
        let wire = root_wire(
            get_wire_attr(&item_trait.attrs, &root_cx)?,
            &root_cx,
            &trait_name,
            scratch,
        )?;
        // `#[since]` of the crate's shared items names a revision of this root's line
        scratch.root = Some((entry.version().clone(), wire));
        let trait_idx = convert_trait(item_trait, &root_cx, scratch)?;
        let detail = root_detail(&item_trait.attrs, &root_cx, scratch)?;
        let short_name = get_short_name_attr(&item_trait.attrs, &root_cx)?;
        let bus = match &scratch.root_bundle.traits[trait_idx.0 as usize] {
            ApiLevelLocationOwned::InLine { level, .. } => bus::convert_bus(
                item_trait,
                &level.items,
                &scratch.root_bundle,
                &root_cx,
            )?,
            _ => None,
        };
        let item = ApiItemOwned {
            id: UNib32(0),
            kind: ApiItemKindOwned::Trait {
                trait_idx,
                omitted: None,
            },
            multiplicity: Multiplicity::Flat,
            since: None,
            ident: trait_name,
            docs: vec![],
            optional: None,
            meta: None,
            identity: None,
        };
        // every root's file has the crate's settings groups: they are stored by firmware of any line
        let settings = settings_group::collect(&entry, scratch)?;
        Ok((entry, item, (wire, detail, short_name, bus), settings))
    })?;
    let docs = collect_docs(&entry.lib_rs_ast.attrs);
    snapshot_bundle(scratch, docs, vec![item], wire, settings, false)
}

/// What one struct or enum of the crate reaches, `path` from the crate root (`settings::Text`), other crates'
/// definitions left out as in a snapshot (EVO-114). The type itself is in `detail`, which keeps it and its index through
/// what is done to the bundle, until [name_described_type] moves it to the root's name.
pub(crate) fn load_type_in(
    crate_path: &Path,
    path: &str,
    scratch: &mut Scratch,
) -> Result<(ApiBundleOwned, SourceNotes)> {
    let (ty, wire) = scratch.walk(|scratch| {
        let entry = CrateContext::load_all_features(crate_path, scratch)?;
        let named: syn::Type = syn::parse_str(&format!("crate::{path}"))
            .map_err(|e| anyhow!("`crate::{path}` is not the path of a type: {e}"))?;
        let ty = convert_ty(&named, &entry, scratch).with_context(|| format!("`crate::{path}`"))?;
        let TypeOwned::OutOfLine { type_idx } = &ty else {
            return Err(anyhow!(
                "`crate::{path}` is not a struct or an enum without type and const parameters"
            ));
        };
        let of_this_crate = matches!(
            scratch.root_bundle.types.get(type_idx.0 as usize),
            Some(TypeLocationOwned::InLine {
                crate_idx: UNib32(0),
                ..
            })
        );
        if !of_this_crate {
            return Err(anyhow!(
                "`crate::{path}` is a type of another crate: make its bundle there"
            ));
        }
        Ok((ty, entry.wire))
    })?;
    let root = (wire, Some(ty), None, None);
    snapshot_bundle(scratch, vec![], vec![], root, vec![], false)
}

/// Names the root of a bundle of [load_type_in] after its type, the one `detail` refers to, and takes out what is not
/// about it: `detail` itself and the crate's moved types.
pub(crate) fn name_described_type(bundle: &mut ApiBundleOwned) -> Result<()> {
    let Some(TypeOwned::OutOfLine { type_idx }) = bundle.detail.take() else {
        return Err(anyhow!("internal: a bundle of one type without the type"));
    };
    bundle.root.trait_name = match bundle.get_ty(type_idx.0)? {
        (TypeOwned::Struct(s), _) => s.qualified_name(),
        (TypeOwned::Enum(e), _) => e.qualified_name(),
        _ => return Err(anyhow!("internal: the described type is no definition")),
    };
    bundle.moved_types = None;
    Ok(())
}

/// The part of a whole-crate snapshot ([load_crate]) that is the API root `trait_name`, laid out as [load_root]'s:
/// its one `Trait` item and what it reaches. For a crate that had one root and now has several (EVO-38), so its
/// older snapshots are compared with each root's. `None` if the snapshot has no such root item.
pub fn root_of_crate_snapshot(bundle: &ApiBundleOwned, trait_name: &str) -> Option<ApiBundleOwned> {
    let item = bundle.root.items.iter().find(|item| {
        item.ident == trait_name && matches!(item.kind, ApiItemKindOwned::Trait { .. })
    })?;
    let mut root = bundle.clone();
    root.root.items = vec![ApiItemOwned {
        id: UNib32(0),
        ..item.clone()
    }];
    drop_unused(&mut root, false);
    Some(root)
}

/// `items` (unit-suffix hints or unreasoned `#[no_unit_hint]`s), kept in their first order, each only once: a type
/// reached from more than one API item is converted once per reference, so the same one would otherwise be pushed
/// once per reference too.
fn dedup<T: PartialEq>(items: Vec<T>) -> Vec<T> {
    let mut deduped = Vec::with_capacity(items.len());
    for item in items {
        if !deduped.contains(&item) {
            deduped.push(item);
        }
    }
    deduped
}

/// The bundle of a snapshot from what [load_crate] or [load_root] walked: other crates' traits and types skipped,
/// what nothing uses dropped (except this crate's own types with `keep_own_types`), the rest in canonical order.
fn snapshot_bundle(
    scratch: &mut Scratch,
    docs: Vec<String>,
    items: Vec<ApiItemOwned>,
    (wire, detail, short_name, bus): (
        Option<WireVersion>,
        Option<TypeOwned>,
        Option<String>,
        Option<BusApiOwned>,
    ),
    settings: Vec<SettingsGroupOwned>,
    keep_own_types: bool,
) -> Result<(ApiBundleOwned, SourceNotes)> {
    let hints = dedup(std::mem::take(&mut scratch.unit_hints));
    let unreasoned = dedup(std::mem::take(&mut scratch.unreasoned));
    let full_enums = std::mem::take(&mut scratch.full_enums);
    let moved_from = std::mem::take(&mut scratch.moved_from);
    let mut moved_types = std::mem::take(&mut scratch.moved_types);
    moved_types.sort_by(|a, b| {
        (&a.crate_version.crate_id, &a.name).cmp(&(&b.crate_version.crate_id, &b.name))
    });
    let trait_modules = scratch.trait_modules.clone();
    let crate_dirs = scratch.crate_dirs();
    let without_snapshots = scratch.crates_without_snapshots()?;
    let scratch = std::mem::take(&mut scratch.root_bundle);
    let ext_wire = scratch.ext_wire(wire);
    let mut bundle = ApiBundleOwned {
        magic: ww_self::MAGIC,
        ww_self_version: ww_self::VERSION,
        root: ApiLevelOwned {
            docs,
            crate_idx: UNib32(0),
            trait_name: scratch.ext_crates[0].crate_id.clone(),
            compact_id: None,
            meta: None,
            items,
        },
        types: scratch.types,
        traits: scratch.traits,
        ext_crates: scratch.ext_crates,
        root_omitted: None,
        wire,
        ext_wire,
        settings: (!settings.is_empty()).then_some(settings),
        moved_types: (!moved_types.is_empty()).then_some(moved_types),
        detail,
        short_name,
        bus,
    };
    let notes = SourceNotes {
        hints,
        unreasoned,
        full_enums,
        moved_from,
        trait_modules,
        definitions: bundle.clone(),
        crate_dirs,
    };
    // a snapshot has its own crate's moves: another crate's are in that crate's snapshot (EVO-97)
    let own = bundle.ext_crates[0].clone();
    if let Some(moved) = &mut bundle.moved_types {
        moved.retain(|m| m.crate_version == own);
        if moved.is_empty() {
            bundle.moved_types = None;
        }
    }
    skip_foreign(&mut bundle, &without_snapshots)?;
    drop_unused(&mut bundle, keep_own_types);
    ww_self::order::canonical_order(&mut bundle);
    Ok((bundle, notes))
}

/// What the `#[ww_api_root(..)]` of a whole-crate snapshot's root says: its wire version with the trait's name, its
/// common-error detail type (API-80) and its short name (API-81); of a `#[chorus_bus]` root also its bus API (CBUS-1).
#[derive(Default)]
struct SnapshotRoot {
    wire: Option<(WireVersion, String)>,
    detail: Option<TypeOwned>,
    short_name: Option<String>,
    bus: Option<BusApiOwned>,
}

/// The trait, or types, `item` of `cx` (the crate root or a module) puts into a snapshot: a `#[ww_trait]`/
/// `#[ww_api_root]` trait itself, a type itself, what it re-exports, or the items of a `pub mod` (at any depth, so a
/// sub-trait moved into its own module is still found, API-46-style). A module re-exported by a glob
/// (`pub use thermal::*`) goes into `globs`, converted last.
fn convert_snapshot_item(
    item: &Item,
    cx: &CrateContext,
    scratch: &mut Scratch,
    items: &mut Vec<ApiItemOwned>,
    root: &mut SnapshotRoot,
    globs: &mut Vec<Rc<CrateContext>>,
) -> Result<()> {
    match item {
        Item::Trait(item_trait)
            if has_attr(
                &item_trait.attrs,
                &["ww_trait", "ww_api_root", bus::BUS_ROOT_ATTR],
            ) =>
        {
            if let Some(root_wire) = get_wire_attr(&item_trait.attrs, cx)? {
                if root.wire.is_some() {
                    return Err(anyhow!(
                        "more than one #[ww_api_root(wire = ..)] in the crate"
                    ))
                    .context(cx.err_context());
                }
                root.wire = Some((root_wire, item_trait.ident.to_string()));
            }
            let trait_idx = convert_trait(item_trait, cx, scratch)?;
            if let ApiLevelLocationOwned::InLine { level, .. } =
                &scratch.root_bundle.traits[trait_idx.0 as usize]
                && let Some(bus) =
                    bus::convert_bus(item_trait, &level.items, &scratch.root_bundle, cx)?
            {
                if root.bus.is_some() {
                    return Err(anyhow!(
                        "more than one #[chorus_bus] in the crate: a crate with several roots has a snapshot per \
                         root (`[package.metadata.wire_weaver.roots]`, EVO-37)"
                    ))
                    .context(cx.err_context());
                }
                root.bus = Some(bus);
            }
            if let Some(detail) = root_detail(&item_trait.attrs, cx, scratch)? {
                if root.detail.is_some() {
                    return Err(anyhow!(
                        "more than one #[ww_api_root(detail = ..)] in the crate: a crate with several roots has a \
                         snapshot per root (`[package.metadata.wire_weaver.roots]`, EVO-37)"
                    ))
                    .context(cx.err_context());
                }
                root.detail = Some(detail);
            }
            if let Some(short_name) = get_short_name_attr(&item_trait.attrs, cx)? {
                if root.short_name.is_some() {
                    return Err(anyhow!(
                        "more than one #[ww_api_root(short_name = ..)] in the crate: a crate with several roots has \
                         a snapshot per root (`[package.metadata.wire_weaver.roots]`, EVO-37)"
                    ))
                    .context(cx.err_context());
                }
                root.short_name = Some(short_name);
            }
            items.push(ApiItemOwned {
                id: UNib32(items.len() as u32),
                kind: ApiItemKindOwned::Trait {
                    trait_idx,
                    omitted: None,
                },
                multiplicity: Multiplicity::Flat,
                since: None,
                ident: item_trait.ident.to_string(),
                docs: vec![],
                optional: None,
                meta: None,
                identity: None,
            });
        }
        Item::Struct(item_struct) if is_snapshot_struct(item_struct) => {
            convert_named_ty(&item_struct.ident, cx, scratch)?;
        }
        Item::Enum(item_enum) if has_attr(&item_enum.attrs, &["derive_shrink_wrap"]) => {
            convert_named_ty(&item_enum.ident, cx, scratch)?;
        }
        // e.g. `mod ty; pub use ty::Ty;`
        Item::Use(item_use) if matches!(item_use.vis, Visibility::Public(_)) => {
            for (path, name) in use_tree_names(&item_use.tree) {
                let is_local = path.first().is_some_and(|first| {
                    *first == "self" || *first == "crate" || cx.has_module(&first.to_string())
                });
                if is_local {
                    convert_reexport(
                        &*cx.resolve_path(path, scratch)?,
                        name,
                        cx,
                        scratch,
                        items,
                        root,
                        globs,
                    )?;
                }
            }
            // `mod thermal { .. } pub use thermal::*;`: everything the module has
            for path in use_tree_globs(&item_use.tree) {
                let is_local = path.first().is_some_and(|first| {
                    *first == "self" || *first == "crate" || cx.has_module(&first.to_string())
                });
                if is_local && !path.is_empty() {
                    globs.push(cx.resolve_path(path, scratch)?);
                }
            }
        }
        Item::Mod(item_mod) if matches!(item_mod.vis, Visibility::Public(_)) => {
            let module = cx.resolve_path([&item_mod.ident], scratch)?;
            for item in &module.lib_rs_ast.items {
                convert_snapshot_item(item, &module, scratch, items, root, globs)?;
            }
        }
        _ => {}
    }
    Ok(())
}

/// What `pub use path::name` in `cx` re-exports from `module`: a type, a module (`pub use fixed::prefix`), or a name
/// `module` re-exports in turn (`pub use fixed::Range` with `pub use bounds::Range` in `fixed`).
fn convert_reexport(
    module: &CrateContext,
    name: &Ident,
    cx: &CrateContext,
    scratch: &mut Scratch,
    items: &mut Vec<ApiItemOwned>,
    root: &mut SnapshotRoot,
    globs: &mut Vec<Rc<CrateContext>>,
) -> Result<()> {
    if is_snapshot_ty(module, name) {
        return convert_named_ty(name, cx, scratch);
    }
    if module.has_module(&name.to_string()) {
        let reexported = module.resolve_path([name], scratch)?;
        for item in &reexported.lib_rs_ast.items {
            convert_snapshot_item(item, &reexported, scratch, items, root, globs)?;
        }
        return Ok(());
    }
    for item in &module.lib_rs_ast.items {
        let Item::Use(item_use) = item else {
            continue;
        };
        if let Some((path, leaf)) = use_tree_path_to(&item_use.tree, &name.to_string())
            && leaf == name
            && path
                .first()
                .is_some_and(|first| *first == "self" || module.has_module(&first.to_string()))
        {
            convert_reexport(
                &*module.resolve_path(path, scratch)?,
                name,
                cx,
                scratch,
                items,
                root,
                globs,
            )?;
        }
    }
    Ok(())
}

/// A `#[derive_shrink_wrap]` struct, or a public marker named only in types, which needs no serdes of its own: a unit
/// struct (`ww_si::units::Volt`, API-46) or a struct whose fields are all `PhantomData`, generic or not
/// (`ww_si::units::Per<A, B>`, STD-38); the walker leaves `PhantomData` fields out, so both are field-less.
fn is_snapshot_struct(item_struct: &syn::ItemStruct) -> bool {
    has_attr(&item_struct.attrs, &["derive_shrink_wrap"])
        || (matches!(item_struct.vis, Visibility::Public(_))
            && item_struct
                .fields
                .iter()
                .all(|field| is_phantom_data(&field.ty)))
}

fn is_snapshot_ty(cx: &CrateContext, name: &Ident) -> bool {
    cx.lib_rs_ast.items.iter().any(|item| match item {
        Item::Struct(item_struct) => &item_struct.ident == name && is_snapshot_struct(item_struct),
        Item::Enum(item_enum) => {
            &item_enum.ident == name && has_attr(&item_enum.attrs, &["derive_shrink_wrap"])
        }
        _ => false,
    })
}

fn has_attr(attrs: &[Attribute], names: &[&str]) -> bool {
    attrs.iter().any(|attr| {
        attr.path()
            .segments
            .last()
            .is_some_and(|s| names.iter().any(|name| s.ident == name))
    })
}

fn convert_named_ty(
    ident: &Ident,
    current_crate: &CrateContext,
    scratch: &mut Scratch,
) -> Result<()> {
    // generic definitions too (API-43), each once, without arguments
    convert_named_def(ident, current_crate, scratch)
        .with_context(|| format!("converting type {ident}"))?;
    Ok(())
}

/// Replace definitions of traits and types from other crates with references to them. Those of a crate in
/// `without_snapshots` stay in-line, as a device sends them ([skip_known]): no reader could put them back.
fn skip_foreign(
    bundle: &mut ApiBundleOwned,
    without_snapshots: &HashSet<FullVersionOwned>,
) -> Result<()> {
    skip(bundle, |bundle, entry| {
        let (crate_idx, signature) = match entry {
            Entry::Type(idx) => (
                type_crate_idx(&bundle.types[idx as usize]),
                type_signatures(bundle, idx, &no_resolve),
            ),
            Entry::Trait(idx) => (
                trait_crate_idx(&bundle.traits[idx as usize]),
                trait_signatures(bundle, idx, &no_resolve),
            ),
        };
        if crate_idx == 0 {
            return Ok(None);
        }
        if without_snapshots.contains(bundle.crate_version(crate_idx)?) {
            return Ok(None);
        }
        // shape and docs: the snapshot keeps the docs it was saved with (EVO-69)
        Ok(Some(signature?.reference(true)))
    })
}

/// A dependency's snapshot exists but could not be read (an old or damaged model format, EVO-82): [skip_known]
/// refuses to decide whether it is known, rather than silently inlining its whole API, and this is how a caller
/// tells that refusal apart from any other error [skip_known] may return.
#[derive(Debug)]
pub struct UnreadableDependencySnapshot(pub String);

impl std::fmt::Display for UnreadableDependencySnapshot {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::error::Error for UnreadableDependencySnapshot {}

/// Whether [skip_known] leaves out the root API crate's own traits and types (INT-31),
/// `#[ww_api_root(own_definitions = "..")]`.
#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
pub enum OwnDefinitions {
    /// In-line, whether the crate has a snapshot or not: a host needs only the snapshots of shared crates.
    #[default]
    Sent,
    /// Left out like any other crate's when the crate's snapshot has them: smaller, and a host without that snapshot
    /// can't put them back.
    LeftOut,
}

/// Bundle as sent by a device: traits and types known from the snapshots `resolver` finds (codegen: the walked
/// crates' own `api_snapshots/`, [CratePaths::crate_dirs](super::CratePaths::crate_dirs)) are replaced with
/// references to them, if they have the same definition (shape signature) as in the snapshot, docs aside: the
/// reference carries the device's own docs signature, so a host still sees when they differ (EVO-69). Everything
/// only used by them is dropped. The API root itself is kept in-line, and with [OwnDefinitions::Sent] so is every other
/// definition of its crate.
///
/// A dependency whose snapshot file exists but cannot be read is never treated as having none: that would silently
/// inline its whole API instead of leaving it out (EVO-82, the bug that bloated usb_io_fw's introspection data
/// 50x and overflowed its flash with no error). Such a file fails with [UnreadableDependencySnapshot] instead.
pub fn skip_known(
    bundle: &ApiBundleOwned,
    resolver: &Resolver,
    own: OwnDefinitions,
) -> Result<ApiBundleOwned> {
    let mut bundle = bundle.clone();
    skip(&mut bundle, |bundle, entry| {
        let (crate_idx, name) = match entry {
            Entry::Type(idx) => match &bundle.types[idx as usize] {
                TypeLocationOwned::InLine {
                    ty: TypeOwned::Struct(s),
                    crate_idx,
                } => (crate_idx.0, s.qualified_name()),
                TypeLocationOwned::InLine {
                    ty: TypeOwned::Enum(e),
                    crate_idx,
                } => (crate_idx.0, e.qualified_name()),
                _ => return Ok(None),
            },
            Entry::Trait(idx) => match &bundle.traits[idx as usize] {
                ApiLevelLocationOwned::InLine { level, crate_idx } => {
                    (crate_idx.0, level.trait_name.clone())
                }
                _ => return Ok(None),
            },
        };
        if own == OwnDefinitions::Sent && crate_idx == bundle.root.crate_idx.0 {
            return Ok(None);
        }
        let version = bundle.crate_version(crate_idx)?;
        let Some(snapshot) = resolver.snapshot(version) else {
            if let Some(error) = resolver.read_error(version) {
                return Err(anyhow::Error::new(UnreadableDependencySnapshot(format!(
                    "{} {}: its snapshot cannot be read, refusing to inline it instead: {error}",
                    version.crate_id,
                    ww_snapshots::file::triplet(&version.version),
                ))));
            }
            return Ok(None);
        };
        let (signature, known_signature) = match entry {
            Entry::Type(idx) => {
                let Some(known_idx) = find_type(snapshot, &name) else {
                    return Ok(None);
                };
                (
                    type_signatures(bundle, idx, &|v| resolver.snapshot(v))?,
                    type_signatures(snapshot, known_idx, &|v| resolver.snapshot(v))?,
                )
            }
            Entry::Trait(idx) => {
                let Some(known_idx) = find_trait(snapshot, &name) else {
                    return Ok(None);
                };
                (
                    trait_signatures(bundle, idx, &|v| resolver.snapshot(v))?,
                    trait_signatures(snapshot, known_idx, &|v| resolver.snapshot(v))?,
                )
            }
        };
        // different definition: crate changed without a version bump, or a snapshot of an unpublished version
        Ok((signature.shape == known_signature.shape).then(|| signature.reference(true)))
    })?;
    drop_unused(&mut bundle, false);
    Ok(bundle)
}

/// In-line definition of the type named `name` (`units::Volt`, API-46) in a snapshot of its crate.
fn find_type(snapshot: &ApiBundleOwned, name: &str) -> Option<u32> {
    snapshot
        .types
        .iter()
        .position(|location| match location {
            TypeLocationOwned::InLine {
                ty: TypeOwned::Struct(s),
                crate_idx: UNib32(0),
            } => s.qualified_name() == name,
            TypeLocationOwned::InLine {
                ty: TypeOwned::Enum(e),
                crate_idx: UNib32(0),
            } => e.qualified_name() == name,
            _ => false,
        })
        .map(|idx| idx as u32)
}

fn find_trait(snapshot: &ApiBundleOwned, name: &str) -> Option<u32> {
    snapshot
        .traits
        .iter()
        .position(|location| {
            matches!(location, ApiLevelLocationOwned::InLine { level, crate_idx: UNib32(0) } if level.trait_name == name)
        })
        .map(|idx| idx as u32)
}

fn type_crate_idx(location: &TypeLocationOwned) -> u32 {
    match location {
        TypeLocationOwned::InLine { crate_idx, .. }
        | TypeLocationOwned::SkippedFullVersion { crate_idx, .. } => crate_idx.0,
    }
}

fn trait_crate_idx(location: &ApiLevelLocationOwned) -> u32 {
    match location {
        ApiLevelLocationOwned::InLine { crate_idx, .. }
        | ApiLevelLocationOwned::SkippedFullVersion { crate_idx, .. } => crate_idx.0,
        ApiLevelLocationOwned::SkippedCompactVersion { .. } => u32::MAX,
    }
}

#[derive(Clone, Copy)]
enum Entry {
    Type(u32),
    Trait(u32),
}

/// Replace in-line user-defined types and traits with references to them, where `signature_if_skipped` returns a
/// signature.
///
/// Signatures are calculated before anything is skipped, while all the definitions are still in-line.
fn skip(
    bundle: &mut ApiBundleOwned,
    mut signature_if_skipped: impl FnMut(&ApiBundleOwned, Entry) -> Result<Option<Vec<u8>>>,
) -> Result<()> {
    let mut type_signatures = vec![];
    for (idx, location) in bundle.types.iter().enumerate() {
        if matches!(location, TypeLocationOwned::InLine { .. }) {
            type_signatures.push(signature_if_skipped(bundle, Entry::Type(idx as u32))?);
        } else {
            type_signatures.push(None);
        }
    }
    let mut trait_signatures = vec![];
    for (idx, location) in bundle.traits.iter().enumerate() {
        if matches!(location, ApiLevelLocationOwned::InLine { .. }) {
            trait_signatures.push(signature_if_skipped(bundle, Entry::Trait(idx as u32))?);
        } else {
            trait_signatures.push(None);
        }
    }
    for (location, signature) in bundle.types.iter_mut().zip(type_signatures) {
        let TypeLocationOwned::InLine { ty, crate_idx } = location else {
            continue;
        };
        let type_name = match ty {
            TypeOwned::Struct(s) => s.qualified_name(),
            TypeOwned::Enum(e) => e.qualified_name(),
            // array index types that are not user-defined
            _ => continue,
        };
        if let Some(signature) = signature {
            *location = TypeLocationOwned::SkippedFullVersion {
                crate_idx: *crate_idx,
                type_name,
                signature,
            };
        }
    }
    for (location, signature) in bundle.traits.iter_mut().zip(trait_signatures) {
        if let ApiLevelLocationOwned::InLine { level, crate_idx } = location
            && let Some(signature) = signature
        {
            *location = ApiLevelLocationOwned::SkippedFullVersion {
                crate_idx: *crate_idx,
                trait_name: level.trait_name.clone(),
                signature,
            };
        }
    }
    Ok(())
}

/// Drop types, traits and crates that are no longer referenced after [skip] and fix up all the indices.
/// Roots are the API root, the settings groups, the common-error detail type and, if `keep_own_types`, all the types defined in crate 0 (the crate
/// itself).
fn drop_unused(bundle: &mut ApiBundleOwned, keep_own_types: bool) {
    let mut refs = Refs::default();
    refs.visit_api_level(&bundle.root);
    for group in bundle.settings.iter().flatten() {
        refs.visit_settings_group(group);
    }
    if let Some(detail) = &bundle.detail {
        refs.visit_type(detail);
    }
    for (idx, location) in bundle.types.iter().enumerate() {
        if !keep_own_types {
            break;
        }
        if let TypeLocationOwned::InLine {
            ty: TypeOwned::Struct(_) | TypeOwned::Enum(_),
            crate_idx: UNib32(0),
        } = location
        {
            refs.types.push(idx as u32);
        }
    }
    let mut used_types = vec![false; bundle.types.len()];
    let mut used_traits = vec![false; bundle.traits.len()];
    loop {
        if let Some(idx) = refs.types.pop() {
            if !std::mem::replace(&mut used_types[idx as usize], true) {
                let location = &bundle.types[idx as usize];
                refs.visit_type_location(location);
                // a quantity named by id (UNIT-8) and a system other than SI (UNIT-9) stay as a referenced type
                // does
                if let TypeLocationOwned::InLine {
                    ty: TypeOwned::Struct(s),
                    ..
                } = location
                    && let Some(marker) = s.marker()
                {
                    let quantity = marker
                        .quantity_ref()
                        .and_then(|id| ww_self::units::quantity_type_idx(bundle, id));
                    let system = marker
                        .system_ref()
                        .and_then(|id| ww_self::units::system_type_idx(bundle, id));
                    refs.types.extend(quantity.into_iter().chain(system));
                }
            }
        } else if let Some(idx) = refs.traits.pop() {
            if !std::mem::replace(&mut used_traits[idx as usize], true) {
                refs.visit_api_level_location(&bundle.traits[idx as usize]);
            }
        } else {
            break;
        }
    }
    let mut used_crates = vec![false; bundle.ext_crates.len()];
    for idx in refs.crates {
        used_crates[idx as usize] = true;
    }

    let mut remap = Remap {
        types: new_indices(&used_types),
        traits: new_indices(&used_traits),
        crates: new_indices(&used_crates),
    };
    retain_used(&mut bundle.types, &used_types);
    retain_used(&mut bundle.traits, &used_traits);
    retain_used(&mut bundle.ext_crates, &used_crates);
    if let Some(ext_wire) = &mut bundle.ext_wire {
        ext_wire.resize(used_crates.len(), None);
        retain_used(ext_wire, &used_crates);
    }
    remap.visit_api_bundle(bundle);
}

fn new_indices(used: &[bool]) -> Vec<u32> {
    let mut next = 0;
    used.iter()
        .map(|used| {
            let idx = next;
            if *used {
                next += 1;
            }
            idx
        })
        .collect()
}

fn retain_used<T>(items: &mut Vec<T>, used: &[bool]) {
    let mut used = used.iter();
    items.retain(|_| *used.next().unwrap());
}

/// Collects type, trait and crate indices referenced from visited nodes.
#[derive(Default)]
struct Refs {
    types: Vec<u32>,
    traits: Vec<u32>,
    crates: Vec<u32>,
}

impl Visit<'_> for Refs {
    fn visit_type_location(&mut self, node: &TypeLocationOwned) {
        match node {
            TypeLocationOwned::InLine { crate_idx, .. }
            | TypeLocationOwned::SkippedFullVersion { crate_idx, .. } => {
                self.crates.push(crate_idx.0)
            }
        }
        visit::visit_type_location(self, node)
    }

    fn visit_api_level_location(&mut self, node: &ApiLevelLocationOwned) {
        match node {
            ApiLevelLocationOwned::InLine { crate_idx, .. }
            | ApiLevelLocationOwned::SkippedFullVersion { crate_idx, .. } => {
                self.crates.push(crate_idx.0)
            }
            ApiLevelLocationOwned::SkippedCompactVersion { .. } => {}
        }
        visit::visit_api_level_location(self, node)
    }

    fn visit_api_level(&mut self, node: &ApiLevelOwned) {
        self.crates.push(node.crate_idx.0);
        visit::visit_api_level(self, node)
    }

    fn visit_api_item(&mut self, node: &ApiItemOwned) {
        if let Multiplicity::Array {
            index_type_idx: Some(type_idx),
        } = &node.multiplicity
        {
            self.types.push(type_idx.0);
        }
        visit::visit_api_item(self, node)
    }

    fn visit_api_item_kind(&mut self, node: &ApiItemKindOwned) {
        if let ApiItemKindOwned::Trait { trait_idx, .. } = node {
            self.traits.push(trait_idx.0);
        }
        visit::visit_api_item_kind(self, node)
    }

    fn visit_type(&mut self, node: &TypeOwned) {
        if let TypeOwned::OutOfLine { type_idx } | TypeOwned::Instance { type_idx, .. } = node {
            self.types.push(type_idx.0);
        }
        visit::visit_type(self, node)
    }

    fn visit_item_struct(&mut self, node: &ItemStructOwned) {
        self.crates.push(node.crate_idx.0);
        visit::visit_item_struct(self, node)
    }

    fn visit_item_enum(&mut self, node: &ItemEnumOwned) {
        self.crates.push(node.crate_idx.0);
        visit::visit_item_enum(self, node)
    }
}

/// Rewrites type, trait and crate indices, old index -> new index.
struct Remap {
    types: Vec<u32>,
    traits: Vec<u32>,
    crates: Vec<u32>,
}

impl Remap {
    fn crate_idx(&self, idx: &mut UNib32) {
        idx.0 = self.crates[idx.0 as usize];
    }
}

impl VisitMut for Remap {
    fn visit_type_location(&mut self, node: &mut TypeLocationOwned) {
        match node {
            TypeLocationOwned::InLine { crate_idx, .. }
            | TypeLocationOwned::SkippedFullVersion { crate_idx, .. } => self.crate_idx(crate_idx),
        }
        visit_mut::visit_type_location(self, node)
    }

    fn visit_api_level_location(&mut self, node: &mut ApiLevelLocationOwned) {
        match node {
            ApiLevelLocationOwned::InLine { crate_idx, .. }
            | ApiLevelLocationOwned::SkippedFullVersion { crate_idx, .. } => {
                self.crate_idx(crate_idx)
            }
            ApiLevelLocationOwned::SkippedCompactVersion { .. } => {}
        }
        visit_mut::visit_api_level_location(self, node)
    }

    fn visit_api_level(&mut self, node: &mut ApiLevelOwned) {
        self.crate_idx(&mut node.crate_idx);
        visit_mut::visit_api_level(self, node)
    }

    fn visit_api_item(&mut self, node: &mut ApiItemOwned) {
        if let Multiplicity::Array {
            index_type_idx: Some(type_idx),
        } = &mut node.multiplicity
        {
            type_idx.0 = self.types[type_idx.0 as usize];
        }
        visit_mut::visit_api_item(self, node)
    }

    fn visit_api_item_kind(&mut self, node: &mut ApiItemKindOwned) {
        if let ApiItemKindOwned::Trait { trait_idx, .. } = node {
            trait_idx.0 = self.traits[trait_idx.0 as usize];
        }
        visit_mut::visit_api_item_kind(self, node)
    }

    fn visit_type(&mut self, node: &mut TypeOwned) {
        if let TypeOwned::OutOfLine { type_idx } | TypeOwned::Instance { type_idx, .. } = node {
            type_idx.0 = self.types[type_idx.0 as usize];
        }
        visit_mut::visit_type(self, node)
    }

    fn visit_item_struct(&mut self, node: &mut ItemStructOwned) {
        self.crate_idx(&mut node.crate_idx);
        visit_mut::visit_item_struct(self, node)
    }

    fn visit_item_enum(&mut self, node: &mut ItemEnumOwned) {
        self.crate_idx(&mut node.crate_idx);
        visit_mut::visit_item_enum(self, node)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use ww_self::{FieldsOwned, Length};
    use ww_version::{FullVersionOwned, WireVersion};

    #[test]
    fn dependency_crate_snapshot() {
        let crate_path =
            Path::new(env!("CARGO_MANIFEST_DIR")).join("../../../tests/skipped_dep_api");
        let bundle = load_crate(&crate_path).unwrap();
        assert_eq!(bundle.root.trait_name, "skipped_dep_api");
        let crates: Vec<_> = bundle
            .ext_crates
            .iter()
            .map(|c| c.crate_id.as_str())
            .collect();
        // in the order of first use from the root (EVO-77)
        assert_eq!(crates, ["skipped_dep_api", "ww_si", "exact_units"]);

        // own types in-line, exact_units and ww_si ones only referenced, nothing they refer to is left over
        for location in &bundle.types {
            match location {
                TypeLocationOwned::InLine { crate_idx, .. } => assert_eq!(crate_idx.0, 0),
                TypeLocationOwned::SkippedFullVersion { crate_idx, .. } => {
                    assert!([1, 2].contains(&crate_idx.0))
                }
            }
        }
        let skipped = |name: &str| {
            bundle.types.iter().any(|l| {
                matches!(l, TypeLocationOwned::SkippedFullVersion { type_name, .. } if type_name == name)
            })
        };
        // `Volt` and `Second` are aliases: the generic `Quantity` and the markers are what is skipped
        assert!(skipped("Quantity"));
        assert!(skipped("units::Volt"));
        assert!(skipped("units::Second"));

        // every index points to an existing entry
        let mut refs = Refs::default();
        visit::visit_api_bundle(&mut refs, &bundle);
        assert!(
            refs.types
                .iter()
                .all(|&idx| (idx as usize) < bundle.types.len())
        );
        assert!(
            refs.traits
                .iter()
                .all(|&idx| (idx as usize) < bundle.traits.len())
        );
        assert!(
            refs.crates
                .iter()
                .all(|&idx| (idx as usize) < bundle.ext_crates.len())
        );
    }

    /// A crate with several roots (EVO-38): one snapshot per root, each with its root, what it reaches, its wire
    /// version and the `#[since]` of its line; the whole crate has none.
    #[test]
    fn snapshot_per_root() {
        let crate_path =
            Path::new(env!("CARGO_MANIFEST_DIR")).join("../../../tests/multi_root_api");
        let roots = crate::transform::api_roots(&crate_path).unwrap();
        let keys: Vec<_> = roots.keys().map(String::as_str).collect();
        assert_eq!(keys, ["wire_v1::Thermo", "wire_v2::Thermo"]);
        for (key, wire, args) in [
            ("wire_v1::Thermo", "w1.2", 0),
            ("wire_v2::Thermo", "w2.1", 1),
        ] {
            let wire: WireVersion = wire.parse().unwrap();
            assert_eq!(roots[key], wire);
            let bundle = load_root(&crate_path, key).unwrap();
            assert_eq!(bundle.wire, Some(wire), "{key}");
            assert_eq!(bundle.root.trait_name, "multi_root_api");
            let [item] = bundle.root.items.as_slice() else {
                panic!("{key}: {:?}", bundle.root.items);
            };
            assert_eq!(item.ident, "Thermo");
            let level = |name: &str| {
                bundle
                    .traits
                    .iter()
                    .find_map(|l| match l {
                        ApiLevelLocationOwned::InLine { level, .. } if level.trait_name == name => {
                            Some(level)
                        }
                        _ => None,
                    })
                    .unwrap_or_else(|| panic!("{key}: no trait {name}"))
            };
            let read_once = level("Thermo")
                .items
                .iter()
                .find(|i| i.ident == "read_once")
                .unwrap();
            let ApiItemKindOwned::Method { args: a, .. } = &read_once.kind else {
                panic!("{key}: read_once is {:?}", read_once.kind);
            };
            assert_eq!(a.len(), args, "{key}");
            let reset = level("Channel")
                .items
                .iter()
                .find(|i| i.ident == "reset")
                .unwrap();
            assert_eq!(reset.since, Some(wire), "{key}: #[since] on its line");
            type_idx(&bundle, "Code");
        }
        let err = load_root(&crate_path, "wire_v3::Thermo").unwrap_err();
        assert!(
            format!("{err:#}").contains("lists `wire_v1::Thermo`, `wire_v2::Thermo`"),
            "{err:#}"
        );
        let err = load_crate(&crate_path).unwrap_err();
        assert!(format!("{err:#}").contains("snapshot per root"), "{err:#}");
        let one_root =
            Path::new(env!("CARGO_MANIFEST_DIR")).join("../../../tests/skipped_root_api");
        assert!(crate::transform::api_roots(&one_root).unwrap().is_empty());
        assert!(load_root(&one_root, "Port").is_err());
    }

    /// A w0 root next to a released one in one crate (EVO-41): a shared item's revision of the released line doesn't
    /// apply to the w0 root, a revision on line 0 is refused.
    #[test]
    fn design_line_root_shares_with_a_released_one() {
        let dir = std::env::temp_dir()
            .join("ww_core_snapshot_tests")
            .join(format!("design_line-{}", std::process::id()));
        std::fs::create_dir_all(dir.join("src")).unwrap();
        std::fs::write(
            dir.join("Cargo.toml"),
            "[package]\nname = \"design_api\"\nversion = \"0.1.0\"\nedition = \"2024\"\npublish = false\n\n\
             [package.metadata.wire_weaver.roots]\n\"wire_v0::Api\" = \"w0.4\"\n\"wire_v1::Api\" = \"w1.2\"\n",
        )
        .unwrap();
        std::fs::write(
            dir.join("src/lib.rs"),
            "pub mod common;\npub mod wire_v0;\npub mod wire_v1;\n",
        )
        .unwrap();
        for line in ["v0", "v1"] {
            std::fs::write(
                dir.join(format!("src/wire_{line}.rs")),
                "#[ww_api_root] pub trait Api { ww_impl!(channel: super::common::Channel); }",
            )
            .unwrap();
        }
        let common = |since: &str| {
            std::fs::write(
                dir.join("src/common.rs"),
                format!("#[ww_trait] #[effect(edit)] pub trait Channel {{ fn read(); #[since = \"{since}\"] fn reset(); }}"),
            )
            .unwrap();
        };
        let reset_since = |root: &str| {
            let bundle = load_root(&dir, root).unwrap();
            bundle
                .traits
                .iter()
                .find_map(|l| match l {
                    ApiLevelLocationOwned::InLine { level, .. }
                        if level.trait_name == "Channel" =>
                    {
                        level
                            .items
                            .iter()
                            .find(|i| i.ident == "reset")
                            .map(|i| i.since)
                    }
                    _ => None,
                })
                .unwrap()
        };
        common("w1.2");
        assert_eq!(reset_since("wire_v0::Api"), None);
        assert_eq!(reset_since("wire_v1::Api"), Some(WireVersion::new(1, 2)));
        common("w0.1, w1.2");
        let err = load_root(&dir, "wire_v0::Api").unwrap_err();
        assert!(
            format!("{err:#}").contains("on w0, the design line"),
            "{err:#}"
        );
        assert_eq!(reset_since("wire_v1::Api"), Some(WireVersion::new(1, 2)));
        std::fs::remove_dir_all(&dir).unwrap();
    }

    /// A [CrateCache] shared by the loads of a crate's roots and of a whole crate gives the bundles a fresh walk
    /// gives, in any order, and keeps what a failed load read (EVO-39).
    #[test]
    fn crate_cache_gives_the_same_bundles() {
        let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../..");
        let cache = CrateCache::default();
        let multi = dir.join("tests/multi_root_api");
        for root in ["wire_v2::Thermo", "wire_v1::Thermo", "wire_v2::Thermo"] {
            let fresh = load_root(&multi, root).unwrap();
            let cached = cache.load_root(&multi, root).unwrap();
            assert_eq!(format!("{cached:?}"), format!("{fresh:?}"), "{root}");
        }
        assert!(cache.load_crate(&multi).is_err());
        assert!(cache.load_root(&multi, "wire_v1::Thermo").is_ok());
        let units = dir.join("tests/thermo_api");
        let fresh = load_root_with_notes(&units, "wire_v3::Thermo").unwrap();
        for _ in 0..2 {
            let cached = cache
                .load_root_with_notes(&units, "wire_v3::Thermo")
                .unwrap();
            assert_eq!(format!("{cached:?}"), format!("{fresh:?}"));
        }
    }

    /// A root's common-error detail type (API-80) is part of its snapshot: kept with what it uses in a per-root
    /// snapshot, where nothing else reaches it, and in the whole crate's.
    #[test]
    fn the_detail_type_is_in_the_snapshot() {
        let lib = "pub mod wire_v1;\n\n\
            #[derive_shrink_wrap]\npub struct PortId(pub u8);\n\n\
            #[derive_shrink_wrap(ww_repr = u4)]\npub enum Holder {\n    Leds,\n    Port(PortId),\n}\n\n\
            #[derive_shrink_wrap]\npub struct Unused(pub u8);\n";
        let root = "#[ww_api_root(detail = super::Holder)]\n#[effect(edit)]\npub trait Api {\n    fn a();\n}\n";
        let dir = write_crate(
            "detail_snapshot_api",
            &[("lib.rs", lib), ("wire_v1.rs", root)],
        );
        let manifest = std::fs::read_to_string(dir.join("Cargo.toml")).unwrap();
        std::fs::write(
            dir.join("Cargo.toml"),
            format!(
                "{manifest}\n[package.metadata.wire_weaver.roots]\n\"wire_v1::Api\" = \"w1.0\"\n"
            ),
        )
        .unwrap();
        let names = |bundle: &ApiBundleOwned| -> Vec<String> {
            bundle
                .types
                .iter()
                .filter_map(|location| match location {
                    TypeLocationOwned::InLine {
                        ty: TypeOwned::Struct(s),
                        ..
                    } => Some(s.ident.clone()),
                    TypeLocationOwned::InLine {
                        ty: TypeOwned::Enum(e),
                        ..
                    } => Some(e.ident.clone()),
                    _ => None,
                })
                .collect()
        };
        let bundle = load_root(&dir, "wire_v1::Api").unwrap();
        assert_eq!(
            bundle.detail,
            Some(TypeOwned::OutOfLine {
                type_idx: UNib32(0)
            })
        );
        assert_eq!(names(&bundle), ["Holder", "PortId"]);
    }

    /// A crate of `src/lib.rs` and further modules written into a fresh directory, for a walk to read.
    fn write_crate(name: &str, files: &[(&str, &str)]) -> std::path::PathBuf {
        let dir = std::env::temp_dir()
            .join("ww_core_snapshot_tests")
            .join(format!("{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join("src")).unwrap();
        std::fs::write(
            dir.join("Cargo.toml"),
            format!("[package]\nname = \"{name}\"\nversion = \"0.1.0\"\nedition = \"2024\"\npublish = false\n"),
        )
        .unwrap();
        for (file, source) in files {
            std::fs::write(dir.join("src").join(file), source).unwrap();
        }
        dir
    }

    /// A generic `impl<Q, C> Codec` of a crate other than exact_units gives a definition per instance, put together
    /// by code the walker doesn't run: the crate declaring it walks, an API that uses an instance is refused with an
    /// error naming the codec and the item, never a struct with no codec behind it. exact_units' own `Transfer<Q, C>`
    /// is a built-in marker (STD-112).
    #[test]
    fn a_generic_codec_is_refused_where_an_api_uses_it() {
        let codec = "#[derive_shrink_wrap]\npub struct Code(pub u16);\n\n\
            #[derive_shrink_wrap]\npub struct Transfer<Q, C> {\n    pub q: Q,\n    pub c: C,\n}\n\n\
            impl<Q: Codec, C: Curve> Codec for Transfer<Q, C> {\n    \
            const DEF: CodecDef<'static> = CodecDef {\n        curve: Some(C::DEF),\n        ..Q::DEF\n    };\n}\n";
        let unused = format!(
            "{codec}\n#[ww_api_root(wire = \"w1.0\")] #[effect(edit)]\npub trait Api {{\n    fn code() -> Code;\n}}\n"
        );
        let dir = write_crate("generic_codec_unused_api", &[("lib.rs", &unused)]);
        load_crate(&dir).unwrap();

        let used = format!(
            "{codec}\n#[ww_api_root(wire = \"w1.0\")] #[effect(edit)]\npub trait Api {{\n    fn code() -> Transfer<Code, Code>;\n}}\n"
        );
        let dir = write_crate("generic_codec_used_api", &[("lib.rs", &used)]);
        let err = format!("{:#}", load_crate(&dir).unwrap_err());
        assert!(
            err.contains("Transfer<..> is a generic codec")
                && err.contains("codec::Transfer<Q, C>"),
            "{err}"
        );
    }

    /// A bound written `{ MAX_X as i64 }` reads the const through the cast (P2401#13nov-0531), and a cast that
    /// would change the value in Rust (wrap or cut) is refused, naming the value and the type.
    #[test]
    fn a_const_cast_reads_as_its_value_if_it_fits() {
        let api = |consts: &str, arg: &str| {
            format!(
                "{consts}\n#[derive_shrink_wrap]\npub struct Limit<const MAX: i64>(pub u16);\n\n\
                #[derive_shrink_wrap]\npub struct Caps {{\n    pub max: Limit<{arg}>,\n}}\n\n\
                #[ww_api_root(wire = \"w1.0\")]
                #[effect(edit)]\npub trait Api {{\n    fn caps() -> Caps;\n}}\n"
            )
        };
        let lib = api("pub const MAX_X: u16 = 300;", "{ MAX_X as i64 }");
        let dir = write_crate("const_cast_fits_api", &[("lib.rs", &lib)]);
        let bundle = format!("{:?}", load_crate(&dir).unwrap());
        assert!(bundle.contains("Const(Numeric(I64(300)))"), "{bundle}");

        for (name, consts, arg, refusal) in [
            (
                "const_cast_wraps_api",
                "pub const MAX_X: u16 = 300;",
                "{ MAX_X as i8 as i64 }",
                "300 doesn't fit i8",
            ),
            (
                "const_cast_negative_api",
                "pub const NEG: i32 = -1;",
                "{ NEG as u64 as i64 }",
                "-1 doesn't fit u64",
            ),
            (
                "const_cast_too_big_api",
                "pub const BIG: u64 = 18446744073709551615;",
                "{ BIG as i64 }",
                "18446744073709551615 doesn't fit i64",
            ),
            (
                "const_cast_not_int_api",
                "",
                "{ 5 as f32 as i64 }",
                "`as f32`",
            ),
        ] {
            let dir = write_crate(name, &[("lib.rs", &api(consts, arg))]);
            let err = format!("{:#}", load_crate(&dir).unwrap_err());
            assert!(err.contains(refusal), "{name}: {err}");
        }
    }

    /// A typed limit is the bound and the length it names (API-75): `MAX.get()` of a const of any `exact_units`
    /// number, through aliases, imports and other consts. Only those types are read: what another type's `new` and
    /// `get` do to the number isn't known here.
    #[test]
    fn a_typed_const_reads_as_its_number() {
        let api = |consts: &str, bound: &str| {
            format!(
                "{consts}\n#[derive_shrink_wrap]\npub struct Limit<const MAX: i64>(pub u16);\n\n\
                #[derive_shrink_wrap]\npub struct Caps<'i> {{\n    pub max: Limit<{{ {bound} as i64 }}>,\n    \
                pub name: MaxLen<&'i str, {{ {bound} as usize }}>,\n    pub raw: [u8; {bound} as usize],\n}}\n\n\
                #[ww_api_root(wire = \"w1.0\")]\n#[effect(edit)]\npub trait Api {{\n    fn caps() -> Caps<'i>;\n}}\n"
            )
        };
        let load = |name: &str, lib: &str| {
            let limits = "use exact_units::{Bytes, IndexFrom1, units::Item};\n\
                pub type Len = Bytes<u16>;\n\
                pub const LEN: Len = Len::new(BASE as u16);\nconst BASE: u32 = 300;\n\
                pub const LAST: IndexFrom1<Item, u16> = IndexFrom1::bounded(300);\n";
            let dir = write_crate(name, &[("lib.rs", lib), ("limits.rs", limits)]);
            let manifest = dir.join("Cargo.toml");
            let mut toml = std::fs::read_to_string(&manifest).unwrap();
            let units = exact_units_dir();
            toml += &format!("[dependencies]\nexact_units = {{ path = {units:?} }}\n");
            std::fs::write(&manifest, toml).unwrap();
            load_crate(&dir)
        };
        for (name, consts, bound) in [
            (
                "typed_const_alias_api",
                "use exact_units::Bytes;\npub const MAX: Bytes<u16> = Bytes::new(300);",
                "MAX.get()",
            ),
            (
                "typed_const_turbofish_api",
                "pub const MAX: exact_units::Bytes<u16> = { exact_units::Bytes::<u16>::bounded(300) };",
                "(MAX).get()",
            ),
            (
                "typed_const_of_const_api",
                "mod limits;\nuse limits::LEN;\npub const MAX: limits::Len = LEN;",
                "MAX.get()",
            ),
            (
                "typed_const_index_api",
                "pub mod limits;",
                "crate::limits::LAST.get()",
            ),
        ] {
            let bundle =
                load(name, &api(consts, bound)).unwrap_or_else(|e| panic!("{name}: {e:#}"));
            let model = format!("{bundle:?}");
            assert!(
                model.contains("Const(Numeric(I64(300)))"),
                "{name}: {model}"
            );
            let caps = &bundle.types[type_idx(&bundle, "Caps") as usize];
            let TypeLocationOwned::InLine {
                ty: TypeOwned::Struct(caps),
                ..
            } = caps
            else {
                panic!("{name}: {caps:?}");
            };
            let FieldsOwned::Named(fields) = &caps.fields else {
                panic!("{name}: {caps:?}");
            };
            assert!(
                matches!(&fields[1].ty, TypeOwned::MaxLen { max_len, .. } if *max_len == Length::Fixed(UNib32(300))),
                "{name}: {:?}",
                fields[1].ty
            );
            assert!(
                matches!(&fields[2].ty, TypeOwned::Array { len, .. } if *len == Length::Fixed(UNib32(300))),
                "{name}: {:?}",
                fields[2].ty
            );
        }

        let typed = "use exact_units::Bytes;\npub const MAX: Bytes<u16> = Bytes::new(300);";
        let own = "pub struct Half(u16);\nimpl Half {\n    pub const fn new(v: u16) -> Self { Self(v / 2) }\n    \
            pub const fn get(self) -> u16 { self.0 }\n}\npub const MAX: Half = Half::new(300);";
        for (name, consts, bound, refusal) in [
            (
                "typed_const_cut_api",
                typed,
                "MAX.get() as u8",
                "300 doesn't fit u8",
            ),
            ("typed_const_no_get_api", typed, "MAX", "write `.get()`"),
            (
                "typed_const_own_type_api",
                own,
                "MAX.get()",
                "`Fixed`, `Index`",
            ),
            (
                "typed_const_plain_api",
                "pub const MAX: u16 = 300;",
                "MAX.get()",
                "of a typed const only",
            ),
        ] {
            let err = format!("{:#}", load(name, &api(consts, bound)).unwrap_err());
            assert!(err.contains(refusal), "{name}: {err}");
        }
    }

    const IMPORTED_COMMON: &str =
        "#[ww_trait] #[effect(edit)]\npub trait Channel {\n    fn get() -> Code;\n}\n\n\
        #[ww_trait]
        #[effect(edit)]\npub trait Sensor {\n    fn read() -> Code;\n}\n\n\
        #[derive_shrink_wrap]\npub struct Code(pub u16);\n";

    /// A root names a sub-trait and a type through imports (EVO-42): a trait renamed by `use a::T as R`, a trait and
    /// a type through a glob. Both lookups end, with "not found", when globs import each other and the name is in
    /// neither module, and when named imports point at each other, instead of going round.
    #[test]
    fn traits_and_types_through_imports() {
        let lib = "pub mod common;\nuse common::Channel as Chan;\nuse common::*;\n\n\
            #[ww_api_root(wire = \"w1.0\")]
            #[effect(edit)]\npub trait Api {\n    fn code() -> Code;\n    \
            ww_impl!(renamed: Chan);\n    ww_impl!(globbed: Sensor);\n}\n";
        let dir = write_crate(
            "imports_api",
            &[("lib.rs", lib), ("common.rs", IMPORTED_COMMON)],
        );
        let bundle = load_crate(&dir).unwrap();
        let debug = format!("{bundle:?}");
        for name in ["\"Channel\"", "\"Sensor\"", "\"Code\""] {
            assert!(debug.contains(name), "{name} not in the bundle");
        }

        // `common` globs the root, the root globs `common`: a name in neither is not found, for a trait and a type
        let looped = format!("use super::*;\n{IMPORTED_COMMON}");
        for (missing, what) in [
            (
                "    ww_impl!(missing: Nowhere);\n",
                "Trait Nowhere not found",
            ),
            ("    fn nothing() -> Nothing;\n", "Type Nothing not found"),
        ] {
            let lib = format!(
                "pub mod common;\nuse common::*;\n\n#[ww_api_root(wire = \"w1.0\")]\npub trait Api {{\n{missing}}}\n"
            );
            let dir = write_crate("looped_api", &[("lib.rs", &lib), ("common.rs", &looped)]);
            let err = format!("{:#}", load_crate(&dir).unwrap_err());
            assert!(err.contains(what), "{what} not in: {err}");
        }
        // named imports that point at each other (not Rust, but the walk runs before rustc says so)
        for (import, missing, what) in [
            (
                "Nowhere",
                "    ww_impl!(missing: Nowhere);\n",
                "Trait Nowhere not found",
            ),
            (
                "Nothing",
                "    fn nothing() -> Nothing;\n",
                "Type Nothing not found",
            ),
        ] {
            let lib = format!(
                "pub mod common;\nuse common::{import};\n\n#[ww_api_root(wire = \"w1.0\")]\npub trait Api {{\n{missing}}}\n"
            );
            let common = format!("pub use super::{import};\n");
            let dir = write_crate(
                "named_loop_api",
                &[("lib.rs", &lib), ("common.rs", &common)],
            );
            let err = format!("{:#}", load_crate(&dir).unwrap_err());
            assert!(err.contains(what), "{what} not in: {err}");
        }
    }

    /// A `#[ww_trait]` moved into its own `pub mod` (STD-115-style module split) still gets its own root item, not
    /// only a sub-level reachable through the trait that uses it with `ww_impl!`: other crates resolve it by a
    /// root-qualified path (`a_crate::Sub`), which only a root item gives it.
    #[test]
    fn a_subtrait_moved_into_its_own_module_is_still_a_root_item() {
        let lib = "pub mod group;\npub use group::Sub;\n\n\
            #[ww_api_root(wire = \"w1.0\")]\npub trait Api {\n    ww_impl!(sub: Sub);\n}\n";
        let group = "#[ww_trait] #[effect(edit)]\npub trait Sub {\n    fn get() -> u8;\n}\n";
        let dir = write_crate(
            "subtrait_module_api",
            &[("lib.rs", lib), ("group.rs", group)],
        );
        let bundle = load_crate(&dir).unwrap();
        assert!(
            bundle.root.items.iter().any(|item| item.ident == "Sub"),
            "Sub has no root item: {:?}",
            bundle.root.items
        );
    }

    /// A [CrateCache] keeps a load only while the files it came from are unchanged: an edit to a module, a module
    /// added and the manifest's version changed are each seen by the next load.
    #[test]
    fn crate_cache_sees_an_edit() {
        let dir = std::env::temp_dir()
            .join("ww_core_snapshot_tests")
            .join(format!("cache_edit-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join("src")).unwrap();
        let manifest = |version: &str| {
            std::fs::write(
                dir.join("Cargo.toml"),
                format!(
                    "[package]\nname = \"edit_api\"\nversion = \"{version}\"\nedition = \"2024\"\npublish = false\n"
                ),
            )
            .unwrap();
        };
        manifest("0.1.0");
        std::fs::write(dir.join("src/lib.rs"), "pub mod a;\n").unwrap();
        std::fs::write(
            dir.join("src/a.rs"),
            "#[derive_shrink_wrap] pub struct A { pub one: u8 }",
        )
        .unwrap();
        let cache = CrateCache::default();
        // the fields of the bundle's types, and the crate's minor version
        let items = |cache: &CrateCache| {
            let bundle = cache.load_crate(&dir).unwrap();
            let debug = format!("{bundle:?}");
            let names: Vec<&str> = ["one", "two", "three", "four"]
                .into_iter()
                .filter(|name| debug.contains(&format!("ident: Some(\"{name}\")")))
                .collect();
            (bundle.crate_version(0).unwrap().version.minor.0, names)
        };
        assert_eq!(items(&cache), (1, vec!["one"]));
        assert_eq!(items(&cache), (1, vec!["one"]));
        assert_eq!(cache.walks(), 1, "the second load is kept");

        std::fs::write(
            dir.join("src/a.rs"),
            "#[derive_shrink_wrap] pub struct A { pub one: u8, pub two: u8 }",
        )
        .unwrap();
        assert_eq!(items(&cache).1, ["one", "two"]);
        std::fs::write(dir.join("src/lib.rs"), "pub mod a;\npub mod b;\n").unwrap();
        std::fs::create_dir_all(dir.join("src/b")).unwrap();
        std::fs::write(
            dir.join("src/b/mod.rs"),
            "#[derive_shrink_wrap] pub struct B { pub three: u8 }",
        )
        .unwrap();
        assert_eq!(items(&cache).1, ["one", "two", "three"]);
        // `b.rs` next to `b/mod.rs` is the module now (rustc refuses both; the walker takes `b.rs`)
        std::fs::write(
            dir.join("src/b.rs"),
            "#[derive_shrink_wrap] pub struct B { pub four: u8 }",
        )
        .unwrap();
        assert_eq!(items(&cache).1, ["one", "two", "four"]);
        manifest("0.2.0");
        assert_eq!(items(&cache).0, 2);
        assert_eq!(cache.walks(), 5);
        std::fs::remove_dir_all(&dir).unwrap();
    }

    /// Clones of a [CrateCache] share it, also on other threads: a load kept on one thread is reused on another.
    #[test]
    fn crate_cache_is_shared_across_threads() {
        fn send_sync_clone<T: Send + Sync + Clone>() {}
        send_sync_clone::<CrateCache>();
        let crate_path =
            Path::new(env!("CARGO_MANIFEST_DIR")).join("../../../tests/multi_root_api");
        let cache = CrateCache::default();
        let here = cache.load_root(&crate_path, "wire_v1::Thermo").unwrap();
        let clone = cache.clone();
        let path = crate_path.clone();
        let there = std::thread::spawn(move || {
            let v1 = clone.load_root(&path, "wire_v1::Thermo").unwrap();
            let v2 = clone.load_root(&path, "wire_v2::Thermo").unwrap();
            (v1, v2)
        })
        .join()
        .unwrap();
        assert_eq!(format!("{:?}", there.0), format!("{here:?}"));
        assert_eq!(
            format!("{:?}", there.1),
            format!("{:?}", load_root(&crate_path, "wire_v2::Thermo").unwrap())
        );
        // wire_v1 was kept, wire_v2 walked on the other thread
        assert_eq!(cache.walks(), 2);
    }

    /// A crate that isn't a ww API crate (API-60): no traits, its types and unit markers are the snapshot.
    #[test]
    fn standalone_crate_snapshot() {
        let bundle = load("../../../tests/standalone_units");
        assert_eq!(bundle.root.trait_name, "standalone_units");
        assert!(bundle.root.items.is_empty());
        let crates: Vec<_> = bundle
            .ext_crates
            .iter()
            .map(|c| c.crate_id.as_str())
            .collect();
        assert_eq!(crates, ["standalone_units"]);
        for name in ["Milli", "Source", "Reading", "Volt", "Ampere"] {
            type_idx(&bundle, name);
        }
    }

    #[test]
    fn traits_are_not_duplicated() {
        // Bank refers to Pin, both are saved once
        let crate_path =
            Path::new(env!("CARGO_MANIFEST_DIR")).join("../../../tests/skipped_dep_api");
        let bundle = load_crate(&crate_path).unwrap();
        let names: Vec<_> = bundle.root.items.iter().map(|i| i.ident.as_str()).collect();
        assert_eq!(names, ["Bank", "Pin", "Port"]);
        assert_eq!(bundle.traits.len(), 3);
    }

    fn load(relative_path: &str) -> ApiBundleOwned {
        load_crate(&Path::new(env!("CARGO_MANIFEST_DIR")).join(relative_path)).unwrap()
    }

    /// exact_units, from the source ww_si uses: it lives in its own repository.
    fn load_exact_units() -> ApiBundleOwned {
        load_crate(&exact_units_dir()).unwrap()
    }

    fn exact_units_dir() -> std::path::PathBuf {
        crate::dependency_dir(&base_dir("ww_si"), "exact_units").unwrap()
    }

    /// A crate of another repository (ww_base, ww_tape), from the checkout `Cargo.lock` pins.
    fn base_dir(name: &str) -> std::path::PathBuf {
        let mut sources = ww_snapshots::cargo::CargoSources::default();
        sources.entry_dir = Some(Path::new(env!("CARGO_MANIFEST_DIR")).to_path_buf());
        sources.locked_package_dir(name).unwrap()
    }

    fn load_base(name: &str) -> ApiBundleOwned {
        load_crate(&base_dir(name)).unwrap()
    }

    /// The API of the crate at `relative_path` as `ww_codegen!` loads it, with the resolver codegen leaves known
    /// definitions out with: the walked crates' own `api_snapshots/`.
    fn walked(relative_path: &str) -> (ApiBundleOwned, Resolver) {
        let crate_path = Path::new(env!("CARGO_MANIFEST_DIR")).join(relative_path);
        let (bundle, _, _, paths) = crate::load_with_hints(&crate_path, None, false).unwrap();
        (bundle, Resolver::new().with_crate_dirs(paths.crate_dirs()))
    }

    fn type_idx(bundle: &ApiBundleOwned, name: &str) -> u32 {
        bundle
            .types
            .iter()
            .position(|l| match l {
                TypeLocationOwned::InLine {
                    ty: TypeOwned::Struct(ItemStructOwned { ident, .. }),
                    ..
                }
                | TypeLocationOwned::InLine {
                    ty: TypeOwned::Enum(ItemEnumOwned { ident, .. }),
                    ..
                }
                | TypeLocationOwned::SkippedFullVersion {
                    type_name: ident, ..
                } => ident == name,
                _ => false,
            })
            .unwrap() as u32
    }

    fn trait_idx(bundle: &ApiBundleOwned, name: &str) -> u32 {
        bundle
            .traits
            .iter()
            .position(|l| match l {
                ApiLevelLocationOwned::InLine { level, .. } => level.trait_name == name,
                ApiLevelLocationOwned::SkippedFullVersion { trait_name, .. } => trait_name == name,
                ApiLevelLocationOwned::SkippedCompactVersion { .. } => false,
            })
            .unwrap() as u32
    }

    /// Resolves skipped definitions from snapshots of exactly the same crate version.
    fn from_snapshots<'a>(
        snapshots: &'a [ApiBundleOwned],
    ) -> impl Fn(&FullVersionOwned) -> Option<&'a ApiBundleOwned> {
        |version| snapshots.iter().find(|s| &s.ext_crates[0] == version)
    }

    #[test]
    fn skipped_type_signature_matches_its_crate_snapshot() {
        let dep = load("../../../tests/skipped_dep_api");
        let quantity = type_idx(&dep, "Quantity");
        let TypeLocationOwned::SkippedFullVersion { signature, .. } = &dep.types[quantity as usize]
        else {
            panic!("Quantity is not skipped");
        };
        // shape and docs (EVO-69)
        assert_eq!(signature.len(), 2 * ww_self::signature::SIGNATURE_LEN);

        // Quantity refers to ww_numeric types, which are skipped in the ww_si snapshot as well
        let snapshots = [
            load_base("ww_si"),
            load_base("ww_numeric"),
            load_exact_units(),
        ];
        let resolve = from_snapshots(&snapshots);
        assert!(type_signatures(&dep, quantity, &no_resolve).is_err());
        assert_eq!(
            signature,
            &type_signatures(&dep, quantity, &resolve)
                .unwrap()
                .reference(true)
        );

        let volt = type_idx(&dep, "units::Volt");
        assert_ne!(
            signature,
            &type_signatures(&dep, volt, &resolve)
                .unwrap()
                .reference(true)
        );
    }

    /// `ww_api` says that it keeps no snapshots, so a snapshot that uses its types has them in-line; `ww_si`'s stay references.
    #[test]
    fn types_of_a_crate_without_snapshots_are_in_line() {
        let bundle = load("../../protocol/ww_client_server");
        for name in ["mount::ApiTag", "mount::LoadCount"] {
            let location = &bundle.types[type_idx_by_path(&bundle, name)];
            let TypeLocationOwned::InLine { crate_idx, .. } = location else {
                panic!("{name} is left out");
            };
            assert_eq!(
                bundle.crate_version(crate_idx.0).unwrap().crate_id,
                "ww_api"
            );
        }
        for name in ["Quantity", "tail_bytes::TailBytes"] {
            let location = &bundle.types[type_idx_by_path(&bundle, name)];
            assert!(
                matches!(location, TypeLocationOwned::SkippedFullVersion { .. }),
                "{name} is in-line"
            );
        }
    }

    /// The place of the type with this path in its crate.
    fn type_idx_by_path(bundle: &ApiBundleOwned, name: &str) -> usize {
        let has_name = |l: &TypeLocationOwned| match l {
            TypeLocationOwned::InLine { ty, .. } => match ty {
                TypeOwned::Struct(s) => s.qualified_name() == name,
                TypeOwned::Enum(e) => e.qualified_name() == name,
                _ => false,
            },
            TypeLocationOwned::SkippedFullVersion { type_name, .. } => type_name == name,
        };
        let idx = bundle.types.iter().position(has_name);
        idx.unwrap_or_else(|| panic!("no type {name}"))
    }

    #[test]
    fn skipped_trait_signature_matches_its_crate_snapshot() {
        let root = load("../../../tests/skipped_root_api");
        let bank = trait_idx(&root, "Bank");
        let ApiLevelLocationOwned::SkippedFullVersion { signature, .. } =
            &root.traits[bank as usize]
        else {
            panic!("Bank is not skipped");
        };
        let snapshots = [
            load("../../../tests/skipped_dep_api"),
            load_base("ww_si"),
            load_base("ww_numeric"),
            load_base("ww_error"),
            load_exact_units(),
        ];
        let resolve = from_snapshots(&snapshots);
        assert_eq!(
            signature,
            &trait_signatures(&root, bank, &resolve)
                .unwrap()
                .reference(true)
        );
        // same when starting from the dependency's snapshot itself
        let dep = &snapshots[0];
        let dep_bank = trait_idx(dep, "Bank");
        assert_eq!(
            signature,
            &trait_signatures(dep, dep_bank, &resolve)
                .unwrap()
                .reference(true)
        );
    }

    #[test]
    fn trait_signature_resolves_through_several_snapshots() {
        // skipped_root_api uses skipped_dep_api traits, which refer to ww_si types, which refer to ww_numeric
        // types, and to ww_error's CommonError
        let root = load("../../../tests/skipped_root_api");
        let (idx, signature) = root
            .traits
            .iter()
            .enumerate()
            .find_map(|(idx, l)| match l {
                ApiLevelLocationOwned::SkippedFullVersion { signature, .. } => {
                    Some((idx as u32, signature))
                }
                _ => None,
            })
            .expect("a skipped skipped_dep_api trait");
        let snapshots = [
            load("../../../tests/skipped_dep_api"),
            load_base("ww_si"),
            load_base("ww_numeric"),
            load_base("ww_error"),
            load_exact_units(),
        ];
        let resolve = from_snapshots(&snapshots);
        assert_eq!(
            signature,
            &trait_signatures(&root, idx, &resolve)
                .unwrap()
                .reference(true)
        );
        assert!(trait_signatures(&root, idx, &from_snapshots(&snapshots[..2])).is_err());
    }

    /// Codegen leaves out skipped_dep_api and ww_si definitions, putting them back from snapshots gives the same API.
    #[test]
    fn known_definitions_are_left_out_and_put_back() {
        use shrink_wrap::SerializeShrinkWrapOwned;
        let (full, resolver) = walked("../../../tests/skipped_root_api");
        let sent = skip_known(&full, &resolver, OwnDefinitions::Sent).unwrap();
        assert!(
            sent.traits
                .iter()
                .all(|l| matches!(l, ApiLevelLocationOwned::SkippedFullVersion { .. }))
        );
        assert!(
            sent.types
                .iter()
                .all(|l| matches!(l, TypeLocationOwned::SkippedFullVersion { .. }))
        );
        assert!(sent.to_ww_bytes_owned().unwrap().len() < full.to_ww_bytes_owned().unwrap().len());

        let mut inlined = sent.clone();
        let not_inlined = resolver.inline_skipped(&mut inlined).not_inlined;
        assert!(not_inlined.is_empty(), "{not_inlined:?}");
        assert_eq!(root_signature(&inlined), root_signature(&full));
    }

    /// A device sends the root crate's own definitions although its snapshot has them (INT-31), so a host without that
    /// snapshot has the whole API; left out on request, the host lacks them.
    #[test]
    fn own_definitions_are_sent_unless_left_out() {
        let crate_path =
            Path::new(env!("CARGO_MANIFEST_DIR")).join("../../../tests/skipped_dep_api");
        let (full, _hints, _unreasoned, paths) =
            crate::load_with_hints(&crate_path, Some("Port".into()), false).unwrap();
        assert_eq!(paths.own_definitions(), OwnDefinitions::Sent);
        let device = Resolver::new().with_crate_dirs(paths.crate_dirs());
        let own = full.crate_version(0).unwrap();
        assert!(device.snapshot(own).is_some(), "the crate has a snapshot");
        let shared: Vec<_> = paths
            .crate_dirs()
            .iter()
            .filter(|dir| !dir.ends_with("skipped_dep_api"))
            .cloned()
            .collect();
        assert_eq!(shared.len() + 1, paths.crate_dirs().len());

        let own_left_out = |b: &ApiBundleOwned| {
            b.types
                .iter()
                .filter(|l| {
                    matches!(l, TypeLocationOwned::SkippedFullVersion { crate_idx, .. } if crate_idx.0 == 0)
                })
                .count()
        };
        let not_put_back = |sent: &ApiBundleOwned| {
            let host = Resolver::new().with_crate_dirs(&shared);
            let mut whole = sent.clone();
            let missing = host.inline_skipped(&mut whole).not_inlined.len();
            (missing, whole)
        };

        let sent = skip_known(&full, &device, OwnDefinitions::Sent).unwrap();
        assert_eq!(own_left_out(&sent), 0);
        assert!(
            sent.types
                .iter()
                .any(|l| matches!(l, TypeLocationOwned::SkippedFullVersion { .. })),
            "ww_si's are left out"
        );
        let (missing, whole) = not_put_back(&sent);
        assert_eq!(missing, 0);
        assert_eq!(root_signature(&whole), root_signature(&full));

        let sent = skip_known(&full, &device, OwnDefinitions::LeftOut).unwrap();
        assert!(own_left_out(&sent) > 0);
        assert!(not_put_back(&sent).0 > 0);
    }

    /// The root's `own_definitions = "left_out"` reaches codegen through the walk's [CratePaths].
    #[test]
    fn own_definitions_of_the_root_attribute() {
        let dir = std::env::temp_dir()
            .join("ww_core_snapshot_tests")
            .join(format!("own_definitions-{}", std::process::id()));
        std::fs::create_dir_all(dir.join("src")).unwrap();
        std::fs::write(
            dir.join("Cargo.toml"),
            "[package]\nname = \"api\"\nversion = \"0.1.0\"\nedition = \"2024\"\n\
             [package.metadata.wire_weaver]\nwire = \"w1.0\"\n",
        )
        .unwrap();
        std::fs::write(
            dir.join("src/lib.rs"),
            "#[ww_api_root(own_definitions = \"left_out\")]\npub trait Api {\n    property!(ro speed: u8);\n}\n",
        )
        .unwrap();
        let (_, _, _, paths) = crate::load_with_hints(&dir, None, false).unwrap();
        assert_eq!(paths.own_definitions(), OwnDefinitions::LeftOut);
        std::fs::remove_dir_all(&dir).unwrap();
    }

    /// A definition that differs from its snapshot (e.g., changed without a version bump) is kept in-line.
    #[test]
    fn changed_definition_is_kept_in_line() {
        let (mut full, resolver) = walked("../../../tests/skipped_root_api");
        let ApiLevelLocationOwned::InLine { level, .. } = &mut full.traits[0] else {
            panic!("expected an in-line trait");
        };
        level.items[0].ident.push_str("_renamed");
        let sent = skip_known(&full, &resolver, OwnDefinitions::Sent).unwrap();
        assert!(matches!(
            sent.traits[0],
            ApiLevelLocationOwned::InLine { .. }
        ));
    }

    /// A definition whose docs alone differ from its snapshot is left out all the same, and the reference says so:
    /// its shape signature is the snapshot's, its docs signature is not (EVO-69).
    #[test]
    fn definition_with_other_docs_is_left_out() {
        use ww_self::signature::Match;
        let (mut full, resolver) = walked("../../../tests/skipped_root_api");
        let ApiLevelLocationOwned::InLine { level, .. } = &mut full.traits[0] else {
            panic!("expected an in-line trait");
        };
        let name = level.trait_name.clone();
        level.docs.push("changed".into());
        let sent = skip_known(&full, &resolver, OwnDefinitions::Sent).unwrap();
        let ApiLevelLocationOwned::SkippedFullVersion {
            signature,
            crate_idx,
            ..
        } = &sent.traits[0]
        else {
            panic!("{name} is kept in-line");
        };
        let version = sent.crate_version(crate_idx.0).unwrap().clone();
        let snapshot = resolver.snapshot(&version);
        let snapshot = snapshot.unwrap_or_else(|| panic!("no snapshot of {version:?}"));
        let idx = trait_idx(snapshot, &name);
        let known = trait_signatures(snapshot, idx, &|v| resolver.snapshot(v)).unwrap();
        assert_eq!(known.matches(signature), Match::DocsDiffer);
    }

    /// Two crates in a throwaway directory: `units_lib` with a marker `units::Volt` next to a root `Volt` of another
    /// shape, and `api` using both (API-46).
    fn same_name_crates(name: &str) -> std::path::PathBuf {
        let dir = std::env::temp_dir()
            .join("ww_core_snapshot_tests")
            .join(format!("{name}-{}", std::process::id()));
        let write = |path: &str, contents: &str| {
            let path = dir.join(path);
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(path, contents).unwrap();
        };
        write(
            "units_lib/Cargo.toml",
            "[package]\nname = \"units_lib\"\nversion = \"0.1.0\"\nedition = \"2024\"\npublish = false\n",
        );
        write(
            "units_lib/src/lib.rs",
            "
            /// A value of unit `U`
            #[derive_shrink_wrap(borrowed)]
            pub struct Quantity<U> { pub value: i32, _u: PhantomData<U> }
            /// Volts on their own
            #[derive_shrink_wrap(borrowed)]
            pub struct Volt { pub mv: u16 }
            pub mod units {
                /// The unit marker
                pub struct Volt;
                /// A generic marker
                pub struct Per<A, B> { _a: core::marker::PhantomData<A>, _b: core::marker::PhantomData<B> }
            }
            ",
        );
        write(
            "api/Cargo.toml",
            "[package]\nname = \"api\"\nversion = \"0.1.0\"\nedition = \"2024\"\npublish = false\n\n\
             [dependencies]\nunits_lib = { path = \"../units_lib\" }\n",
        );
        write(
            "api/src/lib.rs",
            "
            #[ww_api_root(wire = \"w1.0\")]
            #[effect(edit)]
            pub trait Api {
                fn a(v: units_lib::Volt, q: units_lib::Quantity<units_lib::units::Volt>);
                fn b(q: units_lib::Quantity<units_lib::units::Per<units_lib::units::Volt, units_lib::units::Volt>>);
            }
            ",
        );
        dir
    }

    /// A marker `units::Volt` and a root `Volt` are two definitions: both in the crate's snapshot, both skipped by
    /// name in an API that uses them, each put back from the snapshot (saved and restored through RON) as itself.
    #[test]
    fn same_name_in_a_module_is_another_definition() {
        let dir = same_name_crates("same_name");
        let units = load_crate(&dir.join("units_lib"));
        let api = load_crate(&dir.join("api"));
        std::fs::remove_dir_all(&dir).unwrap();
        let (units, mut api) = (units.unwrap(), api.unwrap());

        let mut names: Vec<String> = units
            .types
            .iter()
            .filter_map(|l| match l {
                TypeLocationOwned::InLine {
                    ty: TypeOwned::Struct(s),
                    ..
                } => Some(s.qualified_name()),
                _ => None,
            })
            .collect();
        names.sort();
        assert_eq!(names, ["Quantity", "Volt", "units::Per", "units::Volt"]);

        let skipped: Vec<&str> = api
            .types
            .iter()
            .filter_map(|l| match l {
                TypeLocationOwned::SkippedFullVersion { type_name, .. } => Some(type_name.as_str()),
                _ => None,
            })
            .collect();
        assert_eq!(skipped, ["Volt", "Quantity", "units::Volt", "units::Per"]);

        // saved and restored as `ww api save` writes and a host reads
        let saved = ron::to_string(&units).unwrap();
        let restored: ApiBundleOwned = ron::from_str(&saved).unwrap();
        assert_eq!(ron::to_string(&restored).unwrap(), saved);

        let snapshots = [restored];
        let resolve = from_snapshots(&snapshots);
        let not_inlined = ww_self::inline::inline_skipped(&mut api, &resolve);
        assert!(not_inlined.is_empty(), "{not_inlined:?}");
        let defs: Vec<String> = api
            .types
            .iter()
            .map(|l| match l {
                TypeLocationOwned::InLine {
                    ty: TypeOwned::Struct(s),
                    ..
                } => {
                    let fields = match &s.fields {
                        ww_self::FieldsOwned::Named(fields) => fields.len(),
                        _ => 0,
                    };
                    format!("{} {fields}", s.qualified_name())
                }
                other => format!("{other:?}"),
            })
            .collect();
        assert_eq!(
            defs,
            ["Volt 1", "Quantity 1", "units::Volt 0", "units::Per 0"]
        );
    }

    /// Signature of the API root, as if it was a trait.
    fn root_signature(bundle: &ApiBundleOwned) -> Vec<u8> {
        let mut bundle = bundle.clone();
        bundle.traits.push(ApiLevelLocationOwned::InLine {
            level: bundle.root.clone(),
            crate_idx: bundle.root.crate_idx,
        });
        let idx = bundle.traits.len() as u32 - 1;
        trait_signatures(&bundle, idx, &no_resolve)
            .unwrap()
            .reference(true)
    }

    /// Snapshots are saved for the current source of each crate whose snapshots APIs are skipped against: the link
    /// tap's records, ww_timebase, exact_units and the ww_base crates (in their own repositories: from the
    /// checkouts `Cargo.lock` pins) and the tests' stand-in `skipped_dep_api`.
    #[test]
    fn snapshots_are_up_to_date() {
        let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../..");
        let mut crate_paths = vec![
            root.join("crates/protocol/ww_tap"),
            root.join("crates/protocol/ww_timebase"),
            exact_units_dir(),
        ];
        crate_paths.extend(
            [
                "ww_date_time",
                "ww_error",
                "ww_global",
                "ww_keyed",
                "ww_numeric",
                "ww_si",
                "ww_version",
            ]
            .map(base_dir),
        );
        crate_paths.push(root.join("tests/skipped_dep_api"));
        let hint =
            "run `just save-snapshots` (with --force for versions that were never published)";
        for crate_path in crate_paths {
            let bundle = load_crate(&crate_path).unwrap();
            let version = bundle.ext_crates[0].clone();
            let dir = ww_snapshots::Dir::of_crate(&crate_path);
            let saved = dir
                .snapshot(&version)
                .unwrap_or_else(|e| panic!("{e:#}, {hint}"))
                .unwrap_or_else(|| {
                    panic!(
                        "{} has no snapshot, {hint}",
                        dir.file_path(&version).display()
                    )
                });
            let mut saved = saved.bundle;
            // records which ww_self saved it, doesn't make a snapshot out of date
            saved.ww_self_version = bundle.ww_self_version;
            // nor does the order the walker numbered the same definitions in (EVO-75)
            let mut bundle = bundle;
            ww_self::order::canonical_order(&mut saved);
            ww_self::order::canonical_order(&mut bundle);
            assert_eq!(
                ron::to_string(&saved).unwrap(),
                ron::to_string(&bundle).unwrap(),
                "{} is out of date, {hint}",
                dir.file_path(&version).display()
            );
        }
    }

    /// Settings groups (EVO-87) are in a crate snapshot with their slots, retired slots and defaults as text, from any
    /// module, `pub` or not, by the path other crates name them by; the types they use stay in, and the groups are not
    /// types of the bundle. `ArrayString<N>` is a `MaxLen<String, N>`. A crate with only a group and no API root is snapshotted too.
    #[test]
    fn settings_groups_are_in_a_crate_snapshot() {
        let lib = "pub mod store;\nmod hidden;\npub use hidden::Factory;\n\n\
            #[derive_shrink_wrap]\npub struct Window(pub u16);\n";
        let store = "use super::Window;\n\n\
            /// What the user set.\n\
            #[derive(ww_settings::Settings, Clone)]\n#[settings(retired(4, 2))]\npub struct User {\n    \
            #[setting(slot = 3, default = Window(100))]\n    pub window: Window,\n    \
            #[setting(slot = 0, default = false)]\n    pub led: bool,\n}\n";
        let hidden = "#[derive(Clone, Settings)]\npub struct Factory {\n    \
            #[setting(slot = 0, default = 7)]\n    pub sensor: u8,\n    \
            #[setting(slot = 1, default = ArrayString::new())]\n    pub serial: ArrayString<16>,\n}\n";
        let dir = write_crate(
            "settings_groups_api",
            &[("lib.rs", lib), ("store.rs", store), ("hidden.rs", hidden)],
        );
        let bundle = load_crate(&dir).unwrap();
        let groups = bundle.settings.as_deref().unwrap();
        let names: Vec<_> = groups.iter().map(|g| g.def.qualified_name()).collect();
        assert_eq!(names, ["Factory", "store::User"]);
        let user = &groups[1];
        assert_eq!(user.def.docs, ["What the user set."]);
        assert_eq!(user.retired, [UNib32(2), UNib32(4)]);
        assert_eq!(user.defaults, ["Window(100)", "false"]);
        let FieldsOwned::Named(fields) = &user.def.fields else {
            panic!("{:?}", user.def.fields);
        };
        let slots: Vec<_> = fields
            .iter()
            .map(|f| (f.ident.as_deref(), f.slot))
            .collect();
        assert_eq!(
            slots,
            [
                (Some("window"), Some(UNib32(3))),
                (Some("led"), Some(UNib32(0)))
            ]
        );
        let TypeOwned::OutOfLine { type_idx } = &fields[0].ty else {
            panic!("{:?}", fields[0].ty);
        };
        assert!(matches!(
            &bundle.types[type_idx.0 as usize],
            TypeLocationOwned::InLine { ty: TypeOwned::Struct(s), .. } if s.ident == "Window"
        ));
        let FieldsOwned::Named(factory) = &groups[0].def.fields else {
            panic!("{:?}", groups[0].def.fields);
        };
        assert!(
            matches!(&factory[1].ty, TypeOwned::MaxLen { max_len: Length::Fixed(UNib32(16)), ty } if **ty == TypeOwned::String),
            "ArrayString<16> is a string of at most 16 bytes: {:?}",
            factory[1].ty
        );
        // groups are not types
        assert!(!format!("{:?}", bundle.types).contains("\"User\""));

        let only = "#[derive(ww_settings::Settings)]\npub struct Only {\n    \
            #[setting(slot = 1, default = 0)]\n    pub a: u8,\n}\n";
        let dir = write_crate("settings_only_api", &[("lib.rs", only)]);
        let bundle = load_crate(&dir).unwrap();
        assert_eq!(bundle.settings.as_ref().map(Vec::len), Some(1));
        assert!(bundle.types.is_empty());
    }
}
