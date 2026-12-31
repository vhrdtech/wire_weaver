use super::api::{compact_trait_id, convert_api_items};
use super::bus;
use super::cfg::{
    DepRequest, Features, all_features, dep_requests, enabled_features, eval, expand_cfg_attrs,
};
use super::errors::DetailError;
use super::macro_cache::{MacroLoad, load_in_macro};
use super::markers::expand_marker_macros;
use super::meta::{MetaSite, get_meta};
use super::snapshot::OwnDefinitions;
use super::stamps::{self, Reads};
use super::ty::convert_ty;
use super::util::{
    UseLeaf, collect_docs, get_own_definitions_attr, get_root_args, get_short_name_attr,
    get_wire_attr, use_tree_leaves, use_tree_path_to,
};
use anyhow::{Context, Result, anyhow};
use cargo_toml::{Dependency, DepsSet, Inheritable, Manifest};
use convert_case::{Case, Casing};
use shrink_wrap::UNib32;
use std::cell::{OnceCell, RefCell};
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet, VecDeque};
use std::fs;
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::sync::{Arc, Weak};
use syn::{File, Item};
use ww_self::{ApiBundleOwned, ApiLevelLocationOwned, ApiLevelOwned, TypeLocationOwned, TypeOwned};
use ww_snapshots::cargo::{CargoSources, DepSpec, Dependent};
use ww_snapshots::rustc::WALK_INSTEAD;
use ww_version::{FullVersionOwned, VersionOwned, WireVersion};

/// Crates whose prelude re-exports other crates, usable through it without depending on them directly: `ww_api`
/// (`shrink_wrap`, `ww_error`, `ww_version`) and `wire_weaver`, which re-exports `ww_api`, in the order they are
/// looked into.
pub(crate) const PRELUDE_CRATES: &[&str] = &["ww_api", "wire_weaver"];

/// What `PRELUDE_CRATES` re-export, by name.
pub(crate) const PRELUDE_REEXPORTS: &[&str] = &["shrink_wrap", "ww_api", "ww_error", "ww_version"];

/// Load API definition and all referenced data types from a given crate.
///
/// This method will recursively walk (and download if necessary) all the referenced crates:
/// 1. Load `crate_path/Cargo.toml` and parse into cargo_toml::[Manifest].
/// 2. Load `crate_path/src/lib.rs` and parse into syn::[File].
/// 3. Find the trait marked with `#[ww_trait]` and named `trait_name`.
///    3.1 If provided, otherwise the first and only `#[ww_api_root]` or `#[ww_trait]` is used or an error is returned.
/// 4. For each user-defined type referenced, find its definition:
///    4.1 Defined in the same file
///    4.2 Imported using `use another_crate::Ty`
///    4.2.1 Load `another_crate` starting from step #1, skipping #3.
///    4.3 Convert into [ww_self::Type]
/// 5. For each trait referenced via `ww_impl` do similar steps as for types.
/// 6. Assemble all data into [ww_self::ApiBundle]
/// 7. Cache in `~/.wire_weaver/crate_name-sha.ron` if not already.
///
/// If `offline_mode` is true, no attempts to download any crates will be made. Only the ones already
/// found in the local Cargo registry will be used, or an error is returned if they are not found.
///
/// Limitations:
/// * Only ww_trait's defined in `src/lib.rs` are supported, types can also be in modules (`mod ty;` and `use ty::Ty`).
/// * Path, git and registry dependencies are supported. Git and registry ones are found where Cargo fetched them
///   (under `CARGO_HOME`), at the exact version the `Cargo.lock` the build uses pins: the nearest one above
///   `crate_path`, or in a proc macro of a crate built as a dependency, that of the workspace being built, or outside
///   a build, that of the current directory's workspace when it pins `crate_path` as a dependency. A build script
///   can't know that lock, so there a walk reads only the script's own package and fails when it would leave it
///   ([LeavesBuildScript](ww_snapshots::rustc::LeavesBuildScript)), naming the macro to use instead.
pub fn load(
    crate_path: &Path,
    trait_name: Option<String>,
    offline_mode: bool,
) -> Result<ApiBundleOwned> {
    load_with_hints(crate_path, trait_name, offline_mode)
        .map(|(bundle, _hints, _unreasoned, _paths)| bundle)
}

/// [load] of the crate generated code is in (`ww_codegen!(crate :: Trait ..)`), with the modules of its traits
/// ([CratePaths::trait_module]) and the crate itself named `crate`.
pub fn load_own_with_paths(
    crate_path: &Path,
    root: Option<String>,
) -> Result<(ApiBundleOwned, CratePaths)> {
    let key = MacroLoad::Own {
        crate_path: MacroLoad::path(crate_path),
        root: root.clone(),
    };
    load_in_macro(key, || load_own_with_paths_walked(crate_path, root))
}

fn load_own_with_paths_walked(
    crate_path: &Path,
    root: Option<String>,
) -> Result<(ApiBundleOwned, CratePaths)> {
    let mut scratch = Scratch::default();
    let manifest = ManifestContext::load(crate_path)?;
    let features = manifest.default_features();
    let bundle = load_inner(manifest.clone(), features, root, &mut scratch)?;
    let own_name = bundle.root.crate_name(&bundle)?.to_string();
    // crates the API crate reaches only through a re-export (`exact_units` through `ww_si`) are named by it
    let mut paths =
        CratePaths::find(&manifest, &own_name, &bundle, &scratch).with_trait_modules(&scratch);
    paths.insert(own_name, vec!["crate".to_string()]);
    Ok((bundle, paths))
}

/// [load], also returning the unit-suffix hints found (TOOL-22), the `#[no_unit_hint]`s that need a reason under
/// `--strict`, the modules of the root's own trait ([CratePaths::trait_module], empty at the crate root), and how
/// code outside the API crate names the crates it reaches only through re-exports ([CratePaths::item]), for
/// `ww api scaffold` to show (TOOL-32).
pub fn load_with_hints(
    crate_path: &Path,
    trait_name: Option<String>,
    _offline_mode: bool,
) -> Result<(
    ApiBundleOwned,
    Vec<super::UnitHint>,
    Vec<super::UnreasonedSilence>,
    CratePaths,
)> {
    let key = MacroLoad::Api {
        crate_path: MacroLoad::path(crate_path),
        root: trait_name.clone(),
    };
    load_in_macro(key, || load_with_hints_walked(crate_path, trait_name))
}

pub(crate) fn load_with_hints_walked(
    crate_path: &Path,
    trait_name: Option<String>,
) -> Result<(
    ApiBundleOwned,
    Vec<super::UnitHint>,
    Vec<super::UnreasonedSilence>,
    CratePaths,
)> {
    let mut scratch = Scratch::default();
    let manifest = ManifestContext::load(crate_path)?;
    let features = manifest.default_features();
    let bundle = load_inner(manifest.clone(), features, trait_name, &mut scratch)?;
    let paths = CratePaths::for_scaffold(&manifest, &bundle, &scratch).with_trait_modules(&scratch);
    Ok((bundle, scratch.unit_hints, scratch.unreasoned, paths))
}

/// Load API definition and all referenced data types for a given dependency of 'current crate', the one
/// `CARGO_MANIFEST_DIR` names: in a proc macro (`ww_codegen!`), the crate being compiled. In a build script it fails
/// ([LeavesBuildScript](ww_snapshots::rustc::LeavesBuildScript)): a build script can't know which `Cargo.lock` pins the
/// dependency.
pub fn load_dep(
    dep_name: impl AsRef<str>,
    trait_name: Option<impl AsRef<str>>,
) -> Result<ApiBundleOwned> {
    load_dep_with_paths(dep_name, trait_name).map(|(bundle, _)| bundle)
}

/// [load_dep], and how code generated in 'current crate' names the crates of the API's types and traits: pass
/// them to codegen as `crate_paths` (API-60).
pub fn load_dep_with_paths(
    dep_name: impl AsRef<str>,
    trait_name: Option<impl AsRef<str>>,
) -> Result<(ApiBundleOwned, CratePaths)> {
    let current_crate_path = std::env::var("CARGO_MANIFEST_DIR").map_err(|_|
        anyhow!("CARGO_MANIFEST_DIR not set, cannot determine current crate path: call this method in a proc macro")
    )?;
    let current_crate_path = PathBuf::from(current_crate_path);
    let dep_name = dep_name.as_ref();
    let trait_name = trait_name.map(|t| t.as_ref().to_string());
    let key = MacroLoad::Dep {
        current: MacroLoad::path(&current_crate_path),
        dep: dep_name.to_string(),
        root: trait_name.clone(),
    };
    load_in_macro(key, || {
        load_dep_walked(current_crate_path, dep_name, trait_name)
    })
}

fn load_dep_walked(
    current_crate_path: PathBuf,
    dep_name: &str,
    trait_name: Option<String>,
) -> Result<(ApiBundleOwned, CratePaths)> {
    let mut scratch = Scratch::default();
    let current_crate_manifest = ManifestContext::load(&current_crate_path)?;
    scratch.enter(&current_crate_manifest.crate_path);
    let current_features = current_crate_manifest.default_features();
    // the package's own library, named from its tests, examples or benches (API-77): no package depends on itself
    let (dep_manifest, dep_features) = if current_crate_manifest.lib_name().as_deref()
        == Some(dep_name)
    {
        (current_crate_manifest.clone(), current_features)
    } else {
        current_crate_manifest.load_dependent_manifest(dep_name, &current_features, &mut scratch)?
    };
    scratch
        .manifests
        .insert(current_crate_path, current_crate_manifest.clone());
    let bundle = load_inner(dep_manifest, dep_features, trait_name, &mut scratch)?;
    let paths = CratePaths::find(&current_crate_manifest, dep_name, &bundle, &scratch)
        .with_trait_modules(&scratch);
    Ok((bundle, paths))
}

/// Directory of the dependency `dep_name` of the crate at `crate_path`, as Cargo builds it: a path dependency, or
/// the git or registry source the `Cargo.lock` of its build pins (`[patch]`es of that workspace included). For a crate
/// kept in another repository (exact_units), whose snapshot is saved from the source a crate here uses. Fails in a
/// build script ([LeavesBuildScript](ww_snapshots::rustc::LeavesBuildScript)).
pub fn dependency_dir(crate_path: &Path, dep_name: &str) -> Result<PathBuf> {
    let mut scratch = Scratch::default();
    let manifest = ManifestContext::load(crate_path)?;
    scratch.enter(&manifest.crate_path);
    let features = manifest.default_features();
    let (dep, _) = manifest.load_dependent_manifest(dep_name, &features, &mut scratch)?;
    Ok(dep.crate_path.clone())
}

/// How code generated in a crate names the crates an API's types and traits are defined in (API-60), for those it
/// can't name directly.
///
/// The API model names a type by the crate that defines it (`exact_units::units::Second`), and so does generated
/// code. A crate the generating crate doesn't depend on is still reachable when a crate it does depend on
/// re-exports it at its root (`pub use exact_units;` in `ww_si`): generated code then names it
/// `ww_si::exact_units::units::Second`. Crates the generating crate depends on under their own name aren't listed.
/// A type made of crates it can't reach at all is named by a type alias of a crate it can reach, where the walk
/// converted one.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct CratePaths {
    paths: BTreeMap<String, Vec<String>>,
    /// Paths naming one item at a crate's root, by crate and item name, through the crate re-exporting it
    /// (`pub use exact_units::Fixed;` in `ww_si`: `ww_si::Fixed`). Preferred over `paths`.
    items: BTreeMap<(String, String), Vec<String>>,
    /// Module of each trait of the API by crate and trait name, where it isn't the crate root (EVO-37).
    trait_modules: BTreeMap<(String, String), Vec<String>>,
    /// Name of the local trait of each trait of the API by crate and trait name, where it has one (CLT-58).
    local_traits: BTreeMap<(String, String), String>,
    /// The directory of every crate the walk read, sorted: where their `api_snapshots/` are.
    crate_dirs: Vec<PathBuf>,
    /// Whether introspection data has the root crate's own definitions (INT-31).
    own_definitions: OwnDefinitions,
    /// Every crate generated code can name in every build of the generating crate: its normal dependencies and
    /// the crates they re-export, and the API's own crate.
    nameable: BTreeSet<String>,
    /// The uses of type aliases the walk converted, in the order it converted them.
    aliases: Vec<AliasUse>,
    /// Structs and enums whose source declares no lifetime, by crate and qualified name.
    lifetime_free: HashSet<(FullVersionOwned, String)>,
}

/// A use of a public type alias the walk converted (API-45): what it expands to, and the path generated code names it
/// by. The API model has only the expansion; a crate that can't name the expansion's crates (`exact_units` behind
/// `sw_types::SessionTime = ww_si::origins::UnixMicros<u64>`) names the type by the alias.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct AliasUse {
    /// The type the alias names with `args`, as the API model has it.
    pub(crate) ty: TypeOwned,
    /// The crate defining the alias.
    pub(crate) crate_name: String,
    /// Path after the crate name by which other crates name the alias (API-46): `["limits", "Timeout"]`.
    pub(crate) path: Vec<String>,
    /// The alias' generic arguments, in the order of its parameters.
    pub(crate) args: Vec<ww_self::GenericArgOwned>,
}

impl CratePaths {
    /// Path segments naming `crate_name` (`["ww_si", "exact_units"]`), `None` when it is named by its own name.
    pub fn get(&self, crate_name: &str) -> Option<&[String]> {
        self.paths.get(crate_name).map(|path| path.as_slice())
    }

    /// Path segments naming the item `name` at the root of `crate_name`, a module or a type (`["ww_si", "Fixed"]`),
    /// when a re-export names it more directly than [get](Self::get) and the name.
    pub fn item(&self, crate_name: &str, name: &str) -> Option<&[String]> {
        self.items
            .get(&(crate_name.to_string(), name.to_string()))
            .map(Vec::as_slice)
    }

    /// Modules from its crate's root to the trait `trait_name` of `crate_name` (`["wire_v2"]`), where the trait and
    /// the consts `#[ww_api_root]`/`#[ww_trait]` emit next to it are; empty at the crate root (EVO-37).
    pub fn trait_module(&self, crate_name: &str, trait_name: &str) -> &[String] {
        self.trait_modules
            .get(&(crate_name.to_string(), trait_name.to_string()))
            .map(Vec::as_slice)
            .unwrap_or_default()
    }

    /// Name of the local trait of the trait `trait_name` of `crate_name`, from `#[ww_trait(local = "..")]` on its
    /// definition (CLT-58).
    pub fn local_trait(&self, crate_name: &str, trait_name: &str) -> Option<&str> {
        self.local_traits
            .get(&(crate_name.to_string(), trait_name.to_string()))
            .map(String::as_str)
    }

    /// The modules and local traits of the traits walked in `scratch`, the directories of the crates it read and the
    /// type aliases it converted.
    fn with_trait_modules(mut self, scratch: &Scratch) -> Self {
        self.aliases = scratch.alias_uses.clone();
        self.lifetime_free = scratch.lifetime_free.clone();
        self.local_traits = scratch.local_traits.clone();
        self.trait_modules = scratch
            .public_trait_modules
            .iter()
            .filter(|(_, modules)| !modules.is_empty())
            .map(|(k, v)| (k.clone(), v.clone()))
            .collect();
        self.crate_dirs = scratch.crate_dirs();
        self.own_definitions = scratch.own_definitions;
        self
    }

    /// What the introspection data has of the root API crate's own traits and types,
    /// `#[ww_api_root(own_definitions = "..")]` (INT-31).
    pub fn own_definitions(&self) -> OwnDefinitions {
        self.own_definitions
    }

    /// The directory of every crate the walk read (the API crate and the dependencies its types and traits come
    /// from), sorted: codegen resolves the snapshots it leaves definitions out against through their
    /// `api_snapshots/`, and nothing else.
    pub fn crate_dirs(&self) -> &[PathBuf] {
        &self.crate_dirs
    }

    /// Name `crate_name` by `path` in generated code: `["crate"]` for code generated inside that crate itself
    /// (`ww_codegen!(crate :: Trait, local_trait = ..)`, CLT-57).
    pub fn insert(&mut self, crate_name: impl Into<String>, path: Vec<String>) {
        let crate_name = crate_name.into();
        self.nameable.insert(crate_name.clone());
        self.paths.insert(crate_name, path);
    }

    /// Whether generated code can name `crate_name` in every build of the generating crate: a normal dependency
    /// of it leads there, the crate itself or through a re-export, or it is the API's own crate. A crate only its
    /// dev-dependencies lead to is not, as their tests alone link it. Always false for paths built without a
    /// generating crate (`CratePaths::default()`).
    pub fn nameable(&self, crate_name: &str) -> bool {
        self.nameable.contains(crate_name)
    }

    /// The uses of public type aliases the walk converted ([AliasUse]).
    pub(crate) fn aliases(&self) -> &[AliasUse] {
        &self.aliases
    }

    /// Whether the source of the struct or enum `def` of `bundle` declares no lifetime, so generated code names it
    /// without one whatever its fields are in the API model: owned bounded lists and strings (`ArrayVec<T, N>`,
    /// `ArrayString<N>`) are a `MaxLen<Vec<T>, N>` and a `MaxLen<String, N>` there. False for any other type and for
    /// paths built without a walk.
    pub(crate) fn is_lifetime_free(&self, bundle: &ApiBundleOwned, def: &TypeOwned) -> bool {
        let (crate_idx, name) = match def {
            TypeOwned::Struct(s) => (s.crate_idx, s.qualified_name()),
            TypeOwned::Enum(e) => (e.crate_idx, e.qualified_name()),
            _ => return false,
        };
        bundle
            .crate_version(crate_idx.0)
            .is_ok_and(|version| self.lifetime_free.contains(&(version.clone(), name)))
    }

    /// Paths for the crates of `bundle` that `current`, the generating crate, doesn't depend on: through the root
    /// re-exports of the crates it does depend on, transitively, among the crates walked for `bundle`. `api_key` is
    /// the dependency `bundle` was loaded from: when `current` depends on several versions of one crate under other
    /// names (`thermo_w1 = { package = "thermo_api", .. }`, EVO-28), the API's own crate is named by that one.
    ///
    /// A macro can't tell a library's normal build from its unit tests (`#[cfg(test)]`), and only the normal
    /// dependencies are linked into both; tests, examples and benches link them too. So the normal dependencies
    /// name every crate they lead to, and only those crates (and the API's own) are [nameable](Self::nameable): a
    /// type of any other crate is named by an alias of a nameable one where the walk converted one. A crate only
    /// the dev-dependencies lead to is named through them, which compiles in tests, examples and benches alone.
    fn find(
        current: &ManifestContext,
        api_key: &str,
        bundle: &ApiBundleOwned,
        scratch: &Scratch,
    ) -> Self {
        // the root crate is always first in `ext_crates`
        let root = bundle.ext_crates.first().map(|c| c.crate_id.as_str());
        let mut found: BTreeMap<String, Vec<String>> = root
            .map(|root| (root.to_string(), vec![api_key.to_string()]))
            .into_iter()
            .collect();
        Self::reach(
            current,
            &current.manifest.dependencies,
            root,
            &mut found,
            scratch,
        );
        let nameable = found.keys().cloned().collect();
        Self::reach(
            current,
            &current.manifest.dev_dependencies,
            root,
            &mut found,
            scratch,
        );
        let paths = bundle
            .ext_crates
            .iter()
            .filter_map(|c| {
                let path = found.get(&c.crate_id)?;
                (path.len() > 1 || path[0] != c.crate_id)
                    .then(|| (c.crate_id.clone(), path.clone()))
            })
            .collect();
        CratePaths {
            paths,
            nameable,
            ..Default::default()
        }
    }

    /// Adds to `found` the path of each crate of `deps`, dependencies of `current`, and of each crate they re-export
    /// at their root, transitively, that `found` has no path for yet. The API's own crate `root` keeps its path.
    fn reach(
        current: &ManifestContext,
        deps: &DepsSet,
        root: Option<&str>,
        found: &mut BTreeMap<String, Vec<String>>,
        scratch: &Scratch,
    ) {
        let mut queue = VecDeque::new();
        for (key, dep) in deps {
            let package = dep_package(current, key, dep, scratch);
            if root == Some(package.as_str()) {
                queue.push_back(package);
            } else if !found.contains_key(&package) {
                found.insert(package.clone(), vec![key.clone()]);
                queue.push_back(package);
            }
        }
        while let Some(name) = queue.pop_front() {
            let Some(crate_cx) = scratch.crates.values().find(|c| c.crate_name() == name) else {
                continue;
            };
            for (dep_key, exported_as) in crate_cx.reexported_crates() {
                let Some(dep) = crate_cx.manifest.manifest.dependencies.get(&dep_key) else {
                    continue;
                };
                let package = dep.package().unwrap_or(&dep_key).to_string();
                if found.contains_key(&package) {
                    continue;
                }
                let mut path = found[&name].clone();
                path.push(exported_as);
                found.insert(package.clone(), path);
                queue.push_back(package);
            }
        }
    }

    /// Paths for `ww api scaffold`, whose code goes into a server crate that doesn't exist yet: a crate `api`, the
    /// API crate, depends on keeps its own name, any other is named as the API crate's source names it, through the
    /// crate re-exporting it: item by item where the re-exporter names the item at its root (`ww_si::Fixed`,
    /// `ww_si::units::Item`), else through the re-exported crate (`ww_si::exact_units::..`). Re-exporters reached
    /// through `api`'s dependencies come first, then any other crate the walk read (`ww_si` behind a dependency's
    /// trait). A crate nothing re-exports keeps its own name.
    fn for_scaffold(api: &ManifestContext, bundle: &ApiBundleOwned, scratch: &Scratch) -> Self {
        let mut crates: Vec<&Rc<CrateContext>> = scratch.crates.values().collect();
        crates.sort_by_key(|c| &c.version.crate_id);
        // the crates named by their own name
        let mut own: BTreeSet<String> = api
            .manifest
            .dependencies
            .iter()
            .map(|(key, dep)| dep_package(api, key, dep, scratch))
            .collect();
        if let Some(root) = bundle.ext_crates.first() {
            own.insert(root.crate_id.clone());
        }
        let mut found: BTreeMap<String, Vec<String>> = own
            .iter()
            .map(|name| (name.clone(), vec![name.clone()]))
            .collect();
        let mut paths = CratePaths::default();
        let mut queue: VecDeque<String> = own.iter().cloned().collect();
        let mut others = crates.iter().map(|c| c.crate_name().to_string());
        let mut visited = BTreeSet::new();
        while let Some(name) = queue.pop_front().or_else(|| others.next()) {
            if !visited.insert(name.clone()) {
                continue;
            }
            let Some(crate_cx) = crates.iter().find(|c| c.crate_name() == name) else {
                continue;
            };
            let through = found
                .entry(name.clone())
                .or_insert_with(|| vec![name.clone()])
                .clone();
            let dep_name = |dep_key: &str| {
                let dep = crate_cx.manifest.manifest.dependencies.get(dep_key)?;
                Some(dep_package(&crate_cx.manifest, dep_key, dep, scratch))
            };
            for (dep_key, item, exported_as) in crate_cx.reexported_items() {
                let Some(package) = dep_name(&dep_key) else {
                    continue;
                };
                if own.contains(&package) {
                    continue;
                }
                let mut path = through.clone();
                path.push(exported_as);
                paths.items.entry((package, item)).or_insert(path);
            }
            for (dep_key, exported_as) in crate_cx.reexported_crates() {
                let Some(package) = dep_name(&dep_key) else {
                    continue;
                };
                if found.contains_key(&package) {
                    continue;
                }
                let mut path = through.clone();
                path.push(exported_as);
                found.insert(package.clone(), path);
                queue.push_back(package);
            }
        }
        paths.paths = bundle
            .ext_crates
            .iter()
            .filter_map(|c| {
                let path = found.get(&c.crate_id)?;
                (path.len() > 1).then(|| (c.crate_id.clone(), path.clone()))
            })
            .collect();
        paths.nameable = found.into_keys().collect();
        paths
    }
}

/// Package name of the dependency `key` of `current`: `package = ".."` of its entry, or of the workspace's entry
/// for `key.workspace = true`, else `key` itself.
fn dep_package(
    current: &ManifestContext,
    key: &str,
    dep: &Dependency,
    scratch: &Scratch,
) -> String {
    if let Some(package) = dep.package() {
        return package.to_string();
    }
    if let Dependency::Inherited(_) = dep {
        let workspace_entry = scratch
            .manifests
            .values()
            .filter(|m| current.crate_path.starts_with(&m.crate_path))
            .filter_map(|m| m.manifest.workspace.as_ref()?.dependencies.get(key))
            .next();
        if let Some(package) = workspace_entry.and_then(|d| d.package()) {
            return package.to_string();
        }
    }
    key.to_string()
}

/// The API of the crate of `manifest`, built with `features`. `root` names the API root: `Trait`, or
/// `module::Trait` in a crate with several roots (EVO-37); `None` takes the crate's only root.
fn load_inner(
    manifest: Rc<ManifestContext>,
    features: Features,
    root: Option<String>,
    scratch: &mut Scratch,
) -> Result<ApiBundleOwned> {
    let (entry, root_cx, trait_name, wire, meta, items, detail, short_name, bus) =
        scratch.walk(|scratch| {
            let entry =
                CrateContext::load_from_manifest(manifest.clone(), features.clone(), scratch)?;
            let (root_cx, trait_name) = find_root(&entry, root.as_deref(), scratch)?;
            let item_trait = get_trait(&root_cx.lib_rs_ast, &trait_name)?;
            let wire = if item_trait.attrs.iter().any(bus::is_root_attr) {
                root_wire(
                    get_wire_attr(&item_trait.attrs, &root_cx)?,
                    &root_cx,
                    &trait_name,
                    scratch,
                )?
            } else {
                // a `#[ww_trait]` loaded as the root of its own client is on its crate's line
                root_cx.wire
            };
            // `#[since]` of the root crate's items names a revision of this root's line (EVO-37)
            scratch.root = Some((entry.version.clone(), wire));
            scratch.note_trait(&root_cx, item_trait)?;
            let meta = get_meta(&item_trait.attrs, MetaSite::Trait, &root_cx)?;
            let items = convert_api_items(item_trait, meta.as_ref(), &root_cx, scratch)?;
            let detail = root_detail(&item_trait.attrs, &root_cx, scratch)?;
            let short_name = get_short_name_attr(&item_trait.attrs, &root_cx)?;
            scratch.own_definitions = get_own_definitions_attr(&item_trait.attrs, &root_cx)?;
            let bus = bus::convert_bus(item_trait, &items, &scratch.root_bundle, &root_cx)?;
            Ok((
                entry, root_cx, trait_name, wire, meta, items, detail, short_name, bus,
            ))
        })?;
    let item_trait = get_trait(&root_cx.lib_rs_ast, &trait_name)?;

    let root = ApiLevelOwned {
        docs: collect_docs(&item_trait.attrs),
        crate_idx: 0.into(),
        compact_id: compact_trait_id(&entry, &trait_name),
        meta,
        trait_name,
        items,
    };
    let bundle = ApiBundleOwned {
        magic: ww_self::MAGIC,
        ww_self_version: ww_self::VERSION,
        root,
        types: scratch.root_bundle.types.clone(),
        traits: scratch.root_bundle.traits.clone(),
        ext_crates: scratch.root_bundle.ext_crates.clone(),
        root_omitted: None,
        wire,
        ext_wire: scratch.root_bundle.ext_wire(wire),
        settings: None,
        moved_types: None,
        detail,
        short_name,
        bus,
    };
    ww_self::units::check_marker_ids(&bundle)?;
    Ok(bundle)
}

/// The API roots a crate with several lists in `[package.metadata.wire_weaver.roots]` of its `Cargo.toml` (EVO-37),
/// by module path and name (`wire_v2::Thermo`), with their wire versions. Empty without the table: a crate with one
/// root or none, whose snapshot is the whole crate ([load_crate](super::load_crate)).
pub fn api_roots(crate_path: &Path) -> Result<BTreeMap<String, WireVersion>> {
    ManifestContext::load(crate_path)?.roots()
}

/// The wire version the crate at `crate_path` declares in its `Cargo.toml`, the line `ww api check` compares with
/// the snapshots (EVO-26, EVO-91): `[package.metadata.wire_weaver] wire` for `root` None, else the root's entry in
/// `[package.metadata.wire_weaver.roots]` (or `retired_roots`). `None`: the crate declares no `wire`. Reads the
/// manifest only, no source. A line that does not read, or a `root` the tables do not list, is an error.
pub fn declared_wire(crate_path: &Path, root: Option<&str>) -> Result<Option<WireVersion>> {
    let manifest = ManifestContext::load(crate_path)?;
    let Some(root) = root else {
        return manifest.wire();
    };
    let roots = manifest.roots()?;
    match roots.get(root).or(manifest.retired_roots()?.get(root)) {
        Some(wire) => Ok(Some(*wire)),
        None => Err(anyhow!(
            "`{root}` is not an API root of the crate: `[package.metadata.wire_weaver.roots]` in {}/Cargo.toml lists \
             {}",
            manifest.crate_path.display(),
            if roots.is_empty() {
                "none".to_owned()
            } else {
                roots
                    .keys()
                    .map(|k| format!("`{k}`"))
                    .collect::<Vec<_>>()
                    .join(", ")
            }
        )),
    }
}

/// `[package.metadata.wire_weaver.removed_with]` of the crate at `crate_path` (EVO-120): for a removed enum variant,
/// `ExtendedKind::Hold`, the removed types that only it brought onto the wire though no definition says so, such as
/// the answer to a request it carried. Empty without the table. Reads the manifest only, no source.
pub fn removed_with(crate_path: &Path) -> Result<BTreeMap<String, Vec<String>>> {
    let manifest = ManifestContext::load(crate_path)?;
    let context = || {
        format!(
            "[package.metadata.wire_weaver.removed_with] in {}/Cargo.toml",
            manifest.crate_path.display()
        )
    };
    let package = manifest.manifest.package.as_ref();
    let metadata = package.and_then(|p| p.metadata.as_ref()?.get("wire_weaver"));
    let Some(table) = metadata.and_then(|m| m.get("removed_with")) else {
        return Ok(BTreeMap::new());
    };
    let names = |types: &cargo_toml::Value| -> Option<Vec<String>> {
        let types = types.as_array()?.iter();
        types.map(|t| t.as_str().map(str::to_owned)).collect()
    };
    let entries = table.as_table().into_iter().flatten();
    let entries: Option<BTreeMap<String, Vec<String>>> = entries
        .map(|(variant, types)| Some((variant.clone(), names(types)?)))
        .collect();
    match entries {
        Some(entries) if table.is_table() && entries.keys().all(|v| v.contains("::")) => Ok(entries),
        _ => Err(anyhow!(
            "expected the removed types of each removed variant: `\"Kind::Hold\" = [\"HoldGranted\"]`"
        ))
        .with_context(context),
    }
}

/// Whether the crate at `crate_path` can be published: not `publish = false` (or `publish = []`, also through
/// `publish.workspace = true`), which marks test, bench and example crates. `ww api check` warns on a w0 root in
/// one (EVO-41).
pub fn publishable(crate_path: &Path) -> Result<bool> {
    ManifestContext::load(crate_path)?.publishable(&mut Scratch::default())
}

/// The type of an API root's common-error details, `#[ww_api_root(detail = Type)]` (API-80): an evolvable
/// (`Unsized`) enum or struct, so that a device can add reasons later and old clients still read the rest. `None`
/// without the argument.
pub(crate) fn root_detail(
    attrs: &[syn::Attribute],
    root_cx: &CrateContext,
    scratch: &mut Scratch,
) -> Result<Option<TypeOwned>> {
    let Some(ty) = get_root_args(attrs, root_cx)?.detail else {
        return Ok(None);
    };
    let converted = convert_ty(&ty, root_cx, scratch)?;
    let resolved = match &converted {
        TypeOwned::OutOfLine { type_idx } => {
            match scratch.root_bundle.types.get(type_idx.0 as usize) {
                Some(TypeLocationOwned::InLine { ty, .. }) => Some(ty),
                // defined in a crate with a snapshot: `CommonError::as_raw` asserts it is Unsized where it is sent
                _ => None,
            }
        }
        ty => Some(ty),
    };
    let refuse = |what: String| -> Result<Option<TypeOwned>> {
        Err(anyhow::Error::new(DetailError(format!(
            "{what}: a detail is an evolvable enum or struct (Unsized, the default), so that it can gain \
             reasons later"
        ))))
        .context(root_cx.err_context())
    };
    match resolved {
        None => {}
        Some(TypeOwned::Enum(e)) if matches!(e.size, shrink_wrap::ElementSize::Unsized) => {}
        Some(TypeOwned::Struct(s)) if matches!(s.size, shrink_wrap::ElementSize::Unsized) => {}
        Some(TypeOwned::Enum(e)) => return refuse(format!("enum {} is {:?}", e.ident, e.size)),
        Some(TypeOwned::Struct(s)) => return refuse(format!("struct {} is {:?}", s.ident, s.size)),
        Some(other) => return refuse(format!("{other:?} is not an enum or a struct")),
    }
    Ok(Some(converted))
}

/// Wire version of an API root (EVO-31, EVO-37): its entry in `[package.metadata.wire_weaver.roots]` of its crate's
/// `Cargo.toml` (`"wire_v2::Thermo" = "w2.1"`, for a crate with several roots), else the crate's
/// `[package.metadata.wire_weaver] wire = ".."`, like every other crate. `#[ww_api_root(wire = "..")]` is the entry
/// point for tests (several roots in one crate standing for different lines): only in a crate with
/// `publish = false`, and not when it differs from the `Cargo.toml` one.
pub(crate) fn root_wire(
    attr: Option<WireVersion>,
    root_cx: &CrateContext,
    trait_name: &str,
    scratch: &mut Scratch,
) -> Result<Option<WireVersion>> {
    let key = root_key(&root_cx.module_names(), trait_name);
    let roots = root_cx.manifest.roots()?;
    let retired = root_cx.manifest.retired_roots()?;
    let manifest = match roots.get(&key).or_else(|| retired.get(&key)) {
        Some(wire) => Some((
            *wire,
            format!("[package.metadata.wire_weaver.roots] \"{key}\" = \"{wire}\""),
        )),
        None if !roots.is_empty() => {
            return Err(anyhow!(
                "the API root `{key}` has no wire version: `[package.metadata.wire_weaver.roots]` in Cargo.toml lists \
                 {}, add `\"{key}\" = \"w1.0\"` (EVO-37)",
                roots.keys().map(|k| format!("`{k}`")).collect::<Vec<_>>().join(", ")
            ))
            .context(root_cx.err_context());
        }
        None => root_cx.wire.map(|wire| {
            (
                wire,
                format!("[package.metadata.wire_weaver] wire = \"{wire}\""),
            )
        }),
    };
    let Some(attr) = attr else {
        return Ok(manifest.map(|(wire, _)| wire));
    };
    if let Some((manifest, declared)) = manifest
        && manifest != attr
    {
        return Err(anyhow!(
            "the wire version is declared twice and differs: `#[ww_api_root(wire = \"{attr}\")]` and \
             `{declared}` in Cargo.toml; keep the Cargo.toml one"
        ))
        .context(root_cx.err_context());
    }
    if root_cx.manifest.publishable(scratch)? {
        return Err(anyhow!(
            "the wire version lives in Cargo.toml: `[package.metadata.wire_weaver] wire = \"{attr}\"` and a bare \
             `#[ww_api_root]` (EVO-31), or `[package.metadata.wire_weaver.roots] \"{key}\" = \"{attr}\"` in a crate with \
             several roots (EVO-37); `#[ww_api_root(wire = ..)]` is for test crates, `publish = false`"
        ))
        .context(root_cx.err_context());
    }
    Ok(Some(attr))
}

/// How `Cargo.toml` and `ww_codegen!` name an API root: `Thermo` at the crate root, `wire_v2::Thermo` in a module.
pub(crate) fn root_key(modules: &[String], trait_name: &str) -> String {
    modules
        .iter()
        .map(String::as_str)
        .chain([trait_name])
        .collect::<Vec<_>>()
        .join("::")
}

/// Main scratch space and cache used to build ApiBundleOwned
#[derive(Default)]
pub(crate) struct Scratch {
    /// Errors of module files parsed when first needed ([LazyAst]); [Scratch::walk] reports the first.
    parse_errors: ParseErrors,
    /// Cached crates
    crates: HashMap<FullVersionOwned, Rc<CrateContext>>,
    /// Cached manifests
    manifests: HashMap<PathBuf, Rc<ManifestContext>>,
    /// Scratch space with types and traits
    pub(crate) root_bundle: ApiBundleScratch,
    /// Reuse already converted traits instead of adding them again, when referenced more than once.
    /// Off for codegen to keep API hashes of existing APIs unchanged.
    pub(crate) dedup_traits: bool,
    /// Unit, scale and origin markers converted so far, by crate (as Rust names it) and ident, with the module that
    /// declares each: a marker's identity is its crate and ident (`exact_units::MarkerId`, UNIT-7), so two markers
    /// of one crate with the same ident in two modules are refused.
    pub(crate) marker_modules: HashMap<(String, String), Vec<String>>,
    /// User-defined types being converted, to stop on self-referential types instead of recursing forever.
    pub(crate) types_in_progress: Vec<TypeInProgress>,
    /// Self-referential types already converted: their definitions refer to their own index, so they are found by
    /// name, not by comparing definitions.
    pub(crate) recursive_types: HashMap<TypeKey, UNib32>,
    /// Type and const parameters of the generic definition whose fields are being converted (API-43), empty
    /// outside of one.
    pub(crate) generic_scope: Vec<ww_self::GenericParamOwned>,
    /// Parameters of the type alias whose right-hand side is being converted (API-45), each with the argument it
    /// stands for, already converted where the alias is used; empty outside of one.
    pub(crate) alias_args: Vec<(String, ww_self::GenericArgOwned)>,
    /// Public paths already found ([CrateContext::public_path]), by crate, module and name of the definition.
    public_paths: HashMap<(FullVersionOwned, Vec<ModSegment>, String), Vec<String>>,
    /// Child modules already parsed ([CrateContext::module]), by crate, parent module and name; `None` for a name
    /// that isn't a module. Resolving every path anew re-parsed the same files hundreds of times per API.
    modules: HashMap<(FullVersionOwned, Vec<ModSegment>, String), Option<Rc<CrateContext>>>,
    /// `pub use` within the crate of each module already looked at ([CrateContext::local_reexports]), by crate and
    /// module.
    local_reexports: HashMap<(FullVersionOwned, Vec<ModSegment>), Rc<[LocalReexport]>>,
    /// Cargo.lock and Cargo's fetched sources, for git and registry dependencies.
    pub(crate) sources: CargoSources,
    /// A crate was loaded again with more features than it was read with first, so what was converted from it
    /// before may be missing what they switch on ([Scratch::walk]).
    features_grew: bool,
    /// Unit-suffix hints found so far (TOOL-22), not part of the bundle: `load`/`load_crate` drop them,
    /// `load_with_hints`/`load_crate_with_notes` return them alongside it.
    pub(crate) unit_hints: Vec<super::UnitHint>,
    /// `#[no_unit_hint]`s found so far with no reason or an empty one, not part of the bundle: what `ww api check
    /// --strict` refuses, returned alongside `unit_hints`.
    pub(crate) unreasoned: Vec<super::UnreasonedSilence>,
    /// Enums marked `#[full_enum("reason")]` converted so far (EVO-115), each once, not part of the bundle.
    pub(crate) full_enums: Vec<super::FullEnum>,
    /// `#[moved_from]` of the resources converted so far (EVO-40), not part of the bundle either.
    pub(crate) moved_from: Vec<super::MovedFrom>,
    /// `#[moved_from]` of the types and markers converted so far (EVO-97), each once: a snapshot keeps its own
    /// crate's in [ApiBundleOwned::moved_types], [SourceNotes::definitions](super::SourceNotes::definitions) all.
    pub(crate) moved_types: Vec<ww_self::MovedTypeOwned>,
    /// The crate of the API root being loaded and the root's wire version: `#[since = "w1.5, w2.2"]` on an item of
    /// that crate takes the revision of the root's line (EVO-37).
    pub(crate) root: Option<(FullVersionOwned, Option<WireVersion>)>,
    /// `#[ww_api_root(own_definitions = "..")]` of the API root being loaded (INT-31).
    pub(crate) own_definitions: OwnDefinitions,
    /// Module that defines each trait converted, by crate and trait name: tells two traits of one name apart.
    pub(crate) trait_modules: BTreeMap<(String, String), Vec<String>>,
    /// Modules by which other crates name each of them ([CratePaths::trait_module]).
    pub(crate) public_trait_modules: BTreeMap<(String, String), Vec<String>>,
    /// Name of the local trait of every trait converted with `#[ww_trait(local = "..")]`, by crate and trait name
    /// ([CratePaths::local_trait]).
    pub(crate) local_traits: BTreeMap<(String, String), String>,
    /// Trait bounds of the parameters in scope where a projection's shorthand `V::Assoc` may be written (a
    /// parameter default, an associated type of an impl): each parameter with the traits it is bound by, as written.
    pub(crate) trait_bounds: Vec<(String, Vec<syn::Path>)>,
    /// Every `impl Trait for Ty` of a crate ([CrateContext::trait_impls]), by crate: indexed when a projection first
    /// looks into the crate.
    trait_impls: HashMap<FullVersionOwned, Rc<[TraitImpl]>>,
    /// Definitions with a lifetime whose `#[derive_shrink_wrap(..)]` has no `owned`, so no `<Name>Owned` exists for
    /// code that keeps a value (a `keyed!` key, API-72).
    pub(crate) no_owned_form: HashSet<UNib32>,
    /// Structs and enums whose source declares no lifetime, by crate and qualified name
    /// ([CratePaths::is_lifetime_free]).
    pub(crate) lifetime_free: HashSet<(FullVersionOwned, String)>,
    /// Every use of a public type alias converted so far, each once ([CratePaths::aliases]).
    pub(crate) alias_uses: Vec<AliasUse>,
    /// How many `ww_api::Verbatim<T>` were converted to their `T` so far (EVO-104).
    pub(crate) verbatim_uses: usize,
}

/// Whether no `#[cfg(..)]` of `attrs` is known to be false for a crate built with `features`.
fn cfg_holds(attrs: &[syn::Attribute], features: &Features) -> bool {
    attrs.iter().filter(|a| a.path().is_ident("cfg")).all(|a| {
        a.parse_args::<syn::Meta>()
            .ok()
            .and_then(|predicate| eval(&predicate, features).ok().flatten())
            != Some(false)
    })
}

/// An `impl Trait for Ty` of a crate: the module it is in and its position there.
#[derive(Clone)]
pub(crate) struct TraitImpl {
    pub(crate) cx: Rc<CrateContext>,
    idx: usize,
}

impl TraitImpl {
    pub(crate) fn item(&self) -> &syn::ItemImpl {
        match &self.cx.lib_rs_ast.items[self.idx] {
            Item::Impl(item_impl) => item_impl,
            _ => unreachable!("internal: a trait impl index points at an impl"),
        }
    }
}

/// What a walk ([Scratch]) learns about crates that the next walk from the same crate can reuse: the crates and
/// manifests read, their modules, public paths and re-exports, and Cargo's sources. Not what a walk converts.
#[derive(Default)]
pub(crate) struct CachedCrates {
    crates: HashMap<FullVersionOwned, Rc<CrateContext>>,
    manifests: HashMap<PathBuf, Rc<ManifestContext>>,
    public_paths: HashMap<(FullVersionOwned, Vec<ModSegment>, String), Vec<String>>,
    modules: HashMap<(FullVersionOwned, Vec<ModSegment>, String), Option<Rc<CrateContext>>>,
    local_reexports: HashMap<(FullVersionOwned, Vec<ModSegment>), Rc<[LocalReexport]>>,
    sources: CargoSources,
    /// The files and directories all of it came from.
    reads: Reads,
}

/// What a load returns from a crate: its whole snapshot ([load_crate](super::load_crate)) or one API root's
/// ([load_root](super::load_root)).
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub(crate) enum Load {
    Crate,
    Root(String),
}

/// A load's result with the files and directories it came from.
struct CachedLoad {
    bundle: ApiBundleOwned,
    /// Unit hints and `#[moved_from]` (EVO-40), which a load kept from before gives back too.
    notes: super::SourceNotes,
    reads: Reads,
}

/// The part of a [CrateCache] its clones share, on any thread.
#[derive(Default)]
struct SharedLoads {
    loads: std::sync::RwLock<HashMap<(PathBuf, Load), Arc<CachedLoad>>>,
    /// Walks run, for tests to tell a load kept from a load walked.
    #[cfg(test)]
    pub(crate) walks: std::sync::atomic::AtomicUsize,
}

/// The walks of the [CrateCache]s used on one thread, by entry crate. Parsed source isn't `Send`, so a thread keeps
/// its own, for as long as the cache lives.
struct ThreadWalks {
    cache: Weak<SharedLoads>,
    by_entry: HashMap<PathBuf, CachedCrates>,
}

thread_local! {
    static THREAD_WALKS: std::cell::RefCell<Vec<ThreadWalks>> = const { std::cell::RefCell::new(Vec::new()) };
}

/// The crates a load reads and the bundles it makes, kept for the next load: [load_crate](super::load_crate) and
/// [load_root](super::load_root) of each API root of a crate walk the same dependencies (ww_si, exact_units), and
/// `ww api check` and an evolution test load a crate more than once (EVO-39). Reading a crate's source again is what
/// a walk spends most of its time on.
///
/// Everything kept is used only while every file and directory it came from has the size and modification time it
/// had when read, so a source edited while a cache lives is seen by the next load, and a cache can live as long as a
/// tool does. Clones share it, also across threads: a bundle loaded on one thread is reused on any; the parsed source
/// and what a walk learns from it (not `Send`) are reused by the loads on the same thread.
#[derive(Clone, Default)]
pub struct CrateCache {
    shared: Arc<SharedLoads>,
}

impl std::fmt::Debug for CrateCache {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let mut loads: Vec<_> = self
            .shared
            .loads
            .read()
            .map(|loads| loads.keys().cloned().collect())
            .unwrap_or_default();
        loads.sort_by(|a, b| a.0.cmp(&b.0));
        f.debug_struct("CrateCache").field("loads", &loads).finish()
    }
}

impl CrateCache {
    /// The `load` of the crate at `crate_path`: kept from before while its sources are unchanged, else `walk` on a
    /// [Scratch] that starts with what earlier walks from `crate_path` on this thread read, keeping what it read for
    /// the next one, also when it fails.
    pub(crate) fn walk(
        &self,
        crate_path: &Path,
        load: Load,
        walk: impl FnOnce(&mut Scratch) -> Result<(ApiBundleOwned, super::SourceNotes)>,
    ) -> Result<(ApiBundleOwned, super::SourceNotes)> {
        // inside a proc macro parsed source holds spans valid for one invocation only (parse_rs)
        if proc_macro::is_available() {
            return walk(&mut Scratch::default());
        }
        let key = crate_path
            .canonicalize()
            .unwrap_or_else(|_| crate_path.to_path_buf());
        let load_key = (key.clone(), load);
        let kept = self
            .shared
            .loads
            .read()
            .ok()
            .and_then(|loads| loads.get(&load_key).cloned());
        if let Some(kept) = kept
            && kept.reads.unchanged()
        {
            return Ok((kept.bundle.clone(), kept.notes.clone()));
        }
        let cached = self
            .take_thread_walk(&key)
            .filter(|cached| cached.reads.unchanged())
            .unwrap_or_default();
        let mut scratch = Scratch {
            crates: cached.crates,
            manifests: cached.manifests,
            public_paths: cached.public_paths,
            modules: cached.modules,
            local_reexports: cached.local_reexports,
            sources: cached.sources,
            ..Default::default()
        };
        #[cfg(test)]
        self.shared
            .walks
            .fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        let mut reads = cached.reads;
        let (walked, read) = stamps::record(|| walk(&mut scratch));
        reads.extend(read);
        if let Ok((bundle, notes)) = &walked
            && let Ok(mut loads) = self.shared.loads.write()
        {
            let kept = CachedLoad {
                bundle: bundle.clone(),
                notes: notes.clone(),
                reads: reads.clone(),
            };
            loads.insert(load_key, Arc::new(kept));
        }
        let cached = CachedCrates {
            crates: std::mem::take(&mut scratch.crates),
            manifests: std::mem::take(&mut scratch.manifests),
            public_paths: std::mem::take(&mut scratch.public_paths),
            modules: std::mem::take(&mut scratch.modules),
            local_reexports: std::mem::take(&mut scratch.local_reexports),
            sources: std::mem::take(&mut scratch.sources),
            reads,
        };
        self.put_thread_walk(key, cached);
        walked
    }

    /// This thread's walk from `entry` with this cache, taken out while a walk runs; drops what caches no longer
    /// alive left on this thread.
    fn take_thread_walk(&self, entry: &Path) -> Option<CachedCrates> {
        THREAD_WALKS.with(|walks| {
            let mut walks = walks.borrow_mut();
            walks.retain(|w| w.cache.strong_count() > 0);
            walks
                .iter_mut()
                .find(|w| w.cache.ptr_eq(&Arc::downgrade(&self.shared)))
                .and_then(|w| w.by_entry.remove(entry))
        })
    }

    /// Walks this cache and its clones ran.
    #[cfg(test)]
    pub(crate) fn walks(&self) -> usize {
        self.shared.walks.load(std::sync::atomic::Ordering::Relaxed)
    }

    fn put_thread_walk(&self, entry: PathBuf, cached: CachedCrates) {
        THREAD_WALKS.with(|walks| {
            let mut walks = walks.borrow_mut();
            let cache = Arc::downgrade(&self.shared);
            match walks.iter_mut().find(|w| w.cache.ptr_eq(&cache)) {
                Some(w) => {
                    w.by_entry.insert(entry, cached);
                }
                None => walks.push(ThreadWalks {
                    cache,
                    by_entry: HashMap::from([(entry, cached)]),
                }),
            }
        })
    }
}

impl Scratch {
    /// The directory of every crate loaded so far, sorted and each once.
    pub(crate) fn crate_dirs(&self) -> Vec<PathBuf> {
        let mut dirs: Vec<PathBuf> = self
            .crates
            .values()
            .map(|cx| cx.manifest.crate_path.clone())
            .collect();
        dirs.sort();
        dirs.dedup();
        dirs
    }

    /// The crates loaded so far that say they keep no snapshots: [ManifestContext::keeps_snapshots].
    pub(crate) fn crates_without_snapshots(&self) -> Result<HashSet<FullVersionOwned>> {
        let mut crates = HashSet::new();
        for (version, cx) in &self.crates {
            if !cx.manifest.keeps_snapshots()? {
                crates.insert(version.clone());
            }
        }
        Ok(crates)
    }

    /// The walk starts from the crate at `crate_path`: the `Cargo.lock` it is built with pins the git and registry
    /// dependencies, and what finding them reads counts as read by the walk ([stamps]).
    fn enter(&mut self, crate_path: &Path) {
        self.sources.entry_dir = Some(crate_path.to_path_buf());
        self.sources.reads = Some(Box::new(stamps::note));
    }

    /// The crate root of `version`, when the walk has loaded it.
    pub(crate) fn loaded_crate(&self, version: &FullVersionOwned) -> Option<Rc<CrateContext>> {
        self.crates.get(version).cloned()
    }

    /// The directory of the crate of `version`, when the walk has loaded it.
    pub(crate) fn crate_dir(&self, version: &FullVersionOwned) -> Option<PathBuf> {
        self.crates
            .get(version)
            .map(|cx| cx.manifest.crate_path.clone())
    }

    /// Note the module `trait_name` is defined in. The API model names a trait by its crate and name, so two traits
    /// of one name in two modules of a crate can't both be in one API.
    pub(crate) fn note_trait_module(&mut self, cx: &CrateContext, trait_name: &str) -> Result<()> {
        let modules = cx.module_names();
        let key = (cx.crate_name().to_string(), trait_name.to_string());
        match self.trait_modules.get(&key) {
            Some(known) if *known != modules => Err(anyhow!(
                "two traits named `{trait_name}` in one API, `{}` and `{}`: the API model names a trait by its crate \
                 and name, rename one",
                root_key(known, trait_name),
                root_key(&modules, trait_name)
            ))
            .context(cx.err_context()),
            Some(_) => Ok(()),
            None => {
                let public = cx.trait_public_modules(trait_name, self);
                self.public_trait_modules.insert(key.clone(), public);
                self.trait_modules.insert(key, modules);
                Ok(())
            }
        }
    }

    /// Note the module of `item_trait` ([Self::note_trait_module]) and the name of its local trait, if it has one
    /// (`#[ww_trait(local = "..")]`, CLT-58).
    pub(crate) fn note_trait(
        &mut self,
        cx: &CrateContext,
        item_trait: &syn::ItemTrait,
    ) -> Result<()> {
        let trait_name = item_trait.ident.to_string();
        self.note_trait_module(cx, &trait_name)?;
        if let Some(local) = super::util::get_local_attr(&item_trait.attrs, cx)? {
            self.local_traits
                .insert((cx.crate_name().to_string(), trait_name), local);
        }
        Ok(())
    }
}

/// A leaf of a `pub use` within the crate, with the module its path names ([CrateContext::local_reexports]).
struct LocalReexport {
    module: Rc<CrateContext>,
    leaf: ReexportLeaf,
}

/// [UseLeaf], owned.
enum ReexportLeaf {
    Name(String),
    Rename { name: String, rename: String },
    Glob,
}

/// Crate and module-qualified name (`units::Volt`) of a user-defined type.
pub(crate) type TypeKey = (FullVersionOwned, String);

/// A user-defined type being converted.
pub(crate) struct TypeInProgress {
    pub(crate) key: TypeKey,
    /// Whether the type has type or const parameters.
    pub(crate) generic: bool,
    /// Index reserved for the definition once the type turned out to refer to itself: the references to it while
    /// it is converted point there.
    pub(crate) slot: Option<UNib32>,
}

/// Scratch space used to hold types and traits
#[derive(Default)]
pub(crate) struct ApiBundleScratch {
    pub(crate) types: Vec<TypeLocationOwned>,
    pub(crate) traits: Vec<ApiLevelLocationOwned>,
    pub(crate) ext_crates: Vec<FullVersionOwned>,
    /// Wire version each crate of `ext_crates` declares, by the same index (EVO-26).
    pub(crate) ext_wire: Vec<Option<WireVersion>>,
}

impl ApiBundleScratch {
    /// The types and crates so far as a bundle (with an empty root), to resolve a type through the definitions in
    /// it while the walk goes on (an origin's unit, INT-13).
    pub(crate) fn to_bundle(&self) -> ApiBundleOwned {
        ApiBundleOwned {
            magic: ww_self::MAGIC,
            ww_self_version: ww_self::VERSION,
            root: ApiLevelOwned {
                docs: vec![],
                crate_idx: 0.into(),
                trait_name: String::new(),
                items: vec![],
                compact_id: None,
                meta: None,
            },
            types: self.types.clone(),
            traits: vec![],
            ext_crates: self.ext_crates.clone(),
            root_omitted: None,
            wire: None,
            ext_wire: None,
            settings: None,
            moved_types: None,
            detail: None,
            short_name: None,
            bus: None,
        }
    }

    pub(crate) fn find_crate_or_create(&mut self, current_crate: &CrateContext) -> UNib32 {
        if let Some(idx) = self
            .ext_crates
            .iter()
            .position(|c| c == &current_crate.version)
        {
            return (idx as u32).into();
        }
        let idx = self.ext_crates.len() as u32;
        self.ext_crates.push(current_crate.version.clone());
        self.ext_wire.push(current_crate.wire);
        idx.into()
    }

    /// [ApiBundleOwned::ext_wire] of the crates so far, crate 0's being `root_wire` (its manifest's, or
    /// `#[ww_api_root(wire = ..)]` in a test crate); `None` when no crate declares one.
    pub(crate) fn ext_wire(
        &self,
        root_wire: Option<WireVersion>,
    ) -> Option<Vec<Option<WireVersion>>> {
        let mut ext_wire = self.ext_wire.clone();
        if let Some(first) = ext_wire.first_mut() {
            *first = root_wire;
        }
        ext_wire.iter().any(Option::is_some).then_some(ext_wire)
    }

    pub(crate) fn find_type(&self, ty: &TypeOwned) -> Option<UNib32> {
        self.types
            .iter()
            .enumerate()
            .find(|(_idx, tl)| {
                if let TypeLocationOwned::InLine { ty: t, .. } = tl {
                    t == ty
                } else {
                    false
                }
            })
            .map(|(idx, _)| (idx as u32).into())
    }

    pub(crate) fn push_out_of_line_idx(
        &mut self,
        ty: TypeOwned,
        current_crate: &CrateContext,
    ) -> UNib32 {
        if let TypeOwned::OutOfLine { type_idx } = &ty {
            return *type_idx;
        }
        let type_idx = self.types.len() as u32;
        let crate_idx = self.find_crate_or_create(current_crate);
        self.types.push(TypeLocationOwned::InLine { ty, crate_idx });
        type_idx.into()
    }
}

#[derive(Clone)]
pub(crate) struct CrateContext {
    manifest: Rc<ManifestContext>,
    version: FullVersionOwned,
    /// Wire version the crate declares in its `Cargo.toml`, `[package.metadata.wire_weaver] wire = "w1.2"` (EVO-26).
    pub(crate) wire: Option<WireVersion>,
    /// Features the crate is built with, `#[cfg_attr(..)]` in `lib_rs_ast` are expanded with them (API-60).
    features: Rc<Features>,
    /// `src/lib.rs`, or a module of the crate when resolving paths through it. Shared: a context is cloned for
    /// every type found in it, and copying the module's tree each time made a module of hundreds of `unit!`
    /// markers quadratic.
    pub(crate) lib_rs_ast: Rc<LazyAst>,
    /// Directory where files of the child modules of `lib_rs_ast` are.
    mod_dir: PathBuf,
    /// Modules from the crate root to `lib_rs_ast`, each with whether it is `pub`; empty for the crate root.
    mod_path: Vec<ModSegment>,
    // crate_path: PathBuf,
    // lib_rs_source: String,
}

impl CrateContext {
    pub(crate) fn crate_name(&self) -> &str {
        &self.version.crate_id
    }

    /// Whether the crate's `Cargo.toml` has `[package.metadata.wire_weaver.roots]`, several API roots (EVO-37).
    pub(crate) fn has_roots_table(&self) -> Result<bool> {
        Ok(!self.manifest.roots()?.is_empty())
    }

    /// The API roots of `[package.metadata.wire_weaver.roots]` (EVO-37) with their wire versions, by module path and
    /// name (`wire_v2::Thermo`); empty without the table.
    pub(crate) fn roots_table(&self) -> Result<BTreeMap<String, WireVersion>> {
        self.manifest.roots()
    }

    /// The crate's `[package.metadata.wire_weaver.retired_roots]` table: roots whose line left the crate.
    pub(crate) fn retired_roots_table(&self) -> Result<BTreeMap<String, WireVersion>> {
        self.manifest.retired_roots()
    }

    /// The modules from the crate root to this one, by name: which module of the crate it is.
    pub(crate) fn module_names(&self) -> Vec<String> {
        self.mod_path.iter().map(|m| m.name.clone()).collect()
    }
}

/// A module on the way from the crate root to a [CrateContext].
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub(crate) struct ModSegment {
    pub(crate) name: String,
    /// `pub mod`, reachable from other crates if the modules before it are.
    pub(crate) public: bool,
}

/// Cargo.toml manifest together with its file path
pub(crate) struct ManifestContext {
    crate_path: PathBuf,
    manifest: Manifest,
    /// [Self::package_version], worked out once: every module's `crate::` and public path asks for it
    package_version: std::cell::OnceCell<(String, semver::Version)>,
}

impl CrateContext {
    /// The crate at `crate_path` with every feature enabled, as for a snapshot of everything it can serialize.
    pub(crate) fn load_all_features(crate_path: &Path, scratch: &mut Scratch) -> Result<Rc<Self>> {
        let manifest = ManifestContext::load(crate_path)?;
        let features = all_features(&manifest.manifest);
        Self::load_from_manifest(manifest, features, scratch)
    }

    /// The crate of `manifest` built with `features`. A crate already loaded with fewer features is loaded again
    /// with both sets, as Cargo unifies the features its dependents ask for.
    fn load_from_manifest(
        manifest: Rc<ManifestContext>,
        features: Features,
        scratch: &mut Scratch,
    ) -> Result<Rc<Self>> {
        if scratch.sources.entry_dir.is_none() {
            scratch.enter(&manifest.crate_path);
        }
        let version = manifest.full_version(scratch)?;
        let wire = manifest.wire()?;
        let features = match scratch.crates.get(&version) {
            Some(crate_cx) if features.is_subset(&crate_cx.features) => {
                let crate_cx = crate_cx.clone();
                // the entry crate of a walk run again ([Scratch::walk]) is cached
                if scratch.root_bundle.ext_crates.is_empty() {
                    scratch.root_bundle.find_crate_or_create(&crate_cx);
                }
                return Ok(crate_cx);
            }
            Some(crate_cx) => {
                let mut features = features;
                features.extend(crate_cx.features.iter().cloned());
                // its modules were parsed with fewer features
                scratch.modules.retain(|(v, _, _), _| v != &version);
                scratch.public_paths.retain(|(v, _, _), _| v != &version);
                scratch.local_reexports.retain(|(v, _), _| v != &version);
                scratch.trait_impls.remove(&version);
                scratch.features_grew = true;
                features
            }
            None => features,
        };
        let mut lib_rs = load_lib_rs(&manifest.crate_path)?;
        expand_cfg_attrs(&mut lib_rs, &features)
            .with_context(|| format!("{}/src/lib.rs", manifest.crate_path.display()))?;
        let crate_cx = Self {
            // crate_path: manifest.crate_path.to_path_buf(),
            mod_dir: manifest.crate_path.join("src"),
            manifest,
            version,
            wire,
            features: Rc::new(features),
            lib_rs_ast: Rc::new(LazyAst::parsed(lib_rs)),
            mod_path: vec![],
        };
        // the root crate is always first in ext_crates, even when no types are referenced from it; the others are
        // added when a type or trait of theirs is, not when a path only goes through them (`wire_weaver::prelude`)
        if scratch.root_bundle.ext_crates.is_empty() {
            scratch.root_bundle.find_crate_or_create(&crate_cx);
        }
        let crate_cx = Rc::new(crate_cx);
        scratch
            .crates
            .insert(crate_cx.version.clone(), crate_cx.clone());
        Ok(crate_cx)
    }

    pub(crate) fn load_dependent_crate(
        &self,
        crate_name: &str,
        scratch: &mut Scratch,
    ) -> Result<Rc<Self>> {
        let (dep_manifest, dep_features) =
            self.manifest
                .load_dependent_manifest(crate_name, &self.features, scratch)?;
        Self::load_from_manifest(dep_manifest, dep_features, scratch)
    }

    /// Resolve the leading segments of a path (e.g. `a::b` in `a::b::Ty`): `crate`, `self`, `super`, modules of this
    /// crate or dependent crates, followed by modules.
    pub(crate) fn resolve_path<'s>(
        &self,
        segments: impl IntoIterator<Item = &'s syn::Ident>,
        scratch: &mut Scratch,
    ) -> Result<Rc<Self>> {
        // None is self, to avoid cloning it
        let mut resolved: Option<Rc<Self>> = None;
        // only `self` and `super` so far: `super` may follow
        let mut leading = true;
        for (i, segment) in segments.into_iter().enumerate() {
            let cx = resolved.as_deref().unwrap_or(self);
            let name = segment.to_string();
            let is_leading = leading && (name == "self" || name == "super");
            leading = is_leading;
            let next = match name.as_str() {
                "self" if i == 0 => continue,
                // a line's module naming the shared types of a crate with several roots (EVO-37)
                "super" if is_leading => cx.parent_module(scratch)?,
                "crate" if i == 0 => cx.crate_root(scratch)?,
                "super" => cx.parent(scratch)?,
                _ => match cx.module(&name, scratch)? {
                    Some(module) => module,
                    None if let Some(module) = cx.imported_module(&name, scratch)? => module,
                    None if i == 0 => cx.load_dependent_crate(&name, scratch)?,
                    None => {
                        return Err(anyhow!("Module {name} not found").context(cx.err_context()));
                    }
                },
            };
            resolved = Some(next);
        }
        Ok(resolved.unwrap_or_else(|| Rc::new(self.clone())))
    }

    /// Crates re-exported at this module's root (`pub use dep;`, `pub use dep as name;`, `pub extern crate dep;`),
    /// by the dependency key and the name they are exported under.
    fn reexported_crates(&self) -> Vec<(String, String)> {
        let mut crates = vec![];
        for item in &self.lib_rs_ast.items {
            match item {
                Item::Use(item_use) if matches!(item_use.vis, syn::Visibility::Public(_)) => {
                    for (path, leaf) in use_tree_leaves(&item_use.tree) {
                        match (path.is_empty(), leaf) {
                            (true, UseLeaf::Name(name)) => {
                                crates.push((name.to_string(), name.to_string()))
                            }
                            (true, UseLeaf::Rename { name, rename }) => {
                                crates.push((name.to_string(), rename.to_string()))
                            }
                            _ => {}
                        }
                    }
                }
                Item::ExternCrate(extern_crate)
                    if matches!(extern_crate.vis, syn::Visibility::Public(_)) =>
                {
                    let name = extern_crate.ident.to_string();
                    let exported = extern_crate
                        .rename
                        .as_ref()
                        .map(|(_, rename)| rename.to_string())
                        .unwrap_or_else(|| name.clone());
                    crates.push((name, exported));
                }
                _ => {}
            }
        }
        crates
    }

    /// Items of a dependency re-exported at this module's root (`pub use dep::Item;`, `pub use dep::{a, B as C};`),
    /// by the dependency key, the item's name there and the name it is exported under. Globs list nothing.
    fn reexported_items(&self) -> Vec<(String, String, String)> {
        let mut items = vec![];
        for item in &self.lib_rs_ast.items {
            let Item::Use(item_use) = item else {
                continue;
            };
            if !matches!(item_use.vis, syn::Visibility::Public(_)) {
                continue;
            }
            for (path, leaf) in use_tree_leaves(&item_use.tree) {
                let [dep] = path.as_slice() else {
                    continue;
                };
                match leaf {
                    UseLeaf::Name(name) => {
                        items.push((dep.to_string(), name.to_string(), name.to_string()))
                    }
                    UseLeaf::Rename { name, rename } => {
                        items.push((dep.to_string(), name.to_string(), rename.to_string()))
                    }
                    UseLeaf::Glob => {}
                }
            }
        }
        items
    }

    /// Module `name` brought in by a `use` (`pub use fixed::prefix`, `use ww_si::units`, `use ww_si as si`).
    fn imported_module(&self, name: &str, scratch: &mut Scratch) -> Result<Option<Rc<Self>>> {
        for item in &self.lib_rs_ast.items {
            let Item::Use(item_use) = item else {
                continue;
            };
            let Some((path, leaf)) = use_tree_path_to(&item_use.tree, name) else {
                continue;
            };
            let module = if path.is_empty() {
                // `use ww_si as si`: a crate
                self.load_dependent_crate(&leaf.to_string(), scratch)?
            } else {
                self.resolve_path(path.into_iter().chain([leaf]), scratch)?
            };
            return Ok(Some(module));
        }
        Ok(None)
    }

    /// The module this one is in, `super`.
    fn parent_module(&self, scratch: &mut Scratch) -> Result<Rc<Self>> {
        let Some((_, parents)) = self.mod_path.split_last() else {
            return Err(anyhow!("`super` at the crate root").context(self.err_context()));
        };
        let mut cx = self.crate_root(scratch)?;
        for segment in parents {
            cx = cx
                .module(&segment.name, scratch)?
                .ok_or_else(|| anyhow!("internal: module {} not found", segment.name))?;
        }
        Ok(cx)
    }

    /// The root of the crate this module is in.
    fn crate_root(&self, scratch: &mut Scratch) -> Result<Rc<Self>> {
        Self::load_from_manifest(self.manifest.clone(), (*self.features).clone(), scratch)
    }

    /// The module this one is declared in, for `super::`: from the crate root down the modules before it.
    fn parent(&self, scratch: &mut Scratch) -> Result<Rc<Self>> {
        let Some((_, before)) = self.mod_path.split_last() else {
            return Err(anyhow!("`super` at the crate root").context(self.err_context()));
        };
        let mut cx = self.crate_root(scratch)?;
        for segment in before {
            cx = cx.module(&segment.name, scratch)?.ok_or_else(|| {
                anyhow!("Module {} not found", segment.name).context(self.err_context())
            })?;
        }
        Ok(cx)
    }

    /// Every `impl Trait for Ty` in the crate this module is in, in any module, for a projection
    /// `<Ty as Trait>::Assoc`: the orphan rule puts the impl in the trait's crate or the type's, anywhere in it
    /// (`impl RawValue for Fixed` is in exact_units' `niche`, not next to `Fixed`). Walks every module of the crate
    /// once and keeps the index; items and modules whose `#[cfg(..)]` is known false are left out, and so is a
    /// module whose file isn't there (a `#[path]` one, a platform's).
    pub(crate) fn trait_impls(&self, scratch: &mut Scratch) -> Result<Rc<[TraitImpl]>> {
        if let Some(impls) = scratch.trait_impls.get(&self.version) {
            return Ok(impls.clone());
        }
        let mut impls = vec![];
        let mut modules = vec![self.crate_root(scratch)?];
        while let Some(cx) = modules.pop() {
            for (idx, item) in cx.lib_rs_ast.items.iter().enumerate() {
                if let Item::Impl(item_impl) = item
                    && item_impl.trait_.is_some()
                    && cfg_holds(&item_impl.attrs, &cx.features)
                {
                    impls.push(TraitImpl {
                        cx: cx.clone(),
                        idx,
                    });
                }
            }
            modules.extend(cx.child_modules(scratch)?);
        }
        let impls: Rc<[TraitImpl]> = impls.into();
        scratch
            .trait_impls
            .insert(self.version.clone(), impls.clone());
        Ok(impls)
    }

    /// Whether no `#[cfg(..)]` of `attrs`, on an item of this crate or module, is known to be false.
    pub(crate) fn cfg_holds(&self, attrs: &[syn::Attribute]) -> bool {
        cfg_holds(attrs, &self.features)
    }

    /// The child modules of this crate or module whose `#[cfg]` holds and whose source exists, `pub` or not.
    pub(crate) fn child_modules(&self, scratch: &mut Scratch) -> Result<Vec<Rc<Self>>> {
        let mut modules = vec![];
        for item in &self.lib_rs_ast.items {
            if let Item::Mod(item_mod) = item
                && cfg_holds(&item_mod.attrs, &self.features)
                && self.module_source_exists(item_mod)
                && let Some(module) = self.module(&item_mod.ident.to_string(), scratch)?
            {
                modules.push(module);
            }
        }
        Ok(modules)
    }

    /// Whether the child module `item_mod` is in-line or has its file where [Self::parse_module] looks for it.
    fn module_source_exists(&self, item_mod: &syn::ItemMod) -> bool {
        if item_mod.content.is_some() {
            return true;
        }
        if item_mod.attrs.iter().any(|a| a.path().is_ident("path")) {
            return false;
        }
        let name = item_mod.ident.to_string();
        self.mod_dir.join(format!("{name}.rs")).is_file()
            || self.mod_dir.join(&name).join("mod.rs").is_file()
    }

    /// Whether `name` is a child module of this crate or module.
    pub(crate) fn has_module(&self, name: &str) -> bool {
        self.lib_rs_ast
            .items
            .iter()
            .any(|item| matches!(item, Item::Mod(item_mod) if item_mod.ident == name))
    }

    /// Child module `name`, either in-line or in its own file.
    fn module(&self, name: &str, scratch: &mut Scratch) -> Result<Option<Rc<Self>>> {
        let key = (
            self.version.clone(),
            self.mod_path.clone(),
            name.to_string(),
        );
        if let Some(module) = scratch.modules.get(&key) {
            return Ok(module.clone());
        }
        let module = self
            .parse_module(name, scratch.parse_errors.clone())?
            .map(Rc::new);
        scratch.modules.insert(key, module.clone());
        Ok(module)
    }

    fn parse_module(&self, name: &str, errors: ParseErrors) -> Result<Option<Self>> {
        let Some(item_mod) = self.lib_rs_ast.items.iter().find_map(|item| match item {
            Item::Mod(item_mod) if item_mod.ident == name => Some(item_mod),
            _ => None,
        }) else {
            return Ok(None);
        };
        let mod_dir = self.mod_dir.join(name);
        let ast = match &item_mod.content {
            Some((_, items)) => {
                let mut file: File = syn::parse_quote! {};
                file.items = items.clone();
                LazyAst::parsed(file)
            }
            None => {
                let file_rs = self.mod_dir.join(format!("{name}.rs"));
                // `name.rs` added or removed changes which file is the module
                stamps::note_parent(&file_rs);
                let path = if file_rs.exists() {
                    file_rs
                } else {
                    mod_dir.join("mod.rs")
                };
                LazyAst::file(path, self.features.clone(), errors)
            }
        };
        let mut mod_path = self.mod_path.clone();
        mod_path.push(ModSegment {
            name: name.to_string(),
            public: matches!(item_mod.vis, syn::Visibility::Public(_)),
        });
        Ok(Some(Self {
            manifest: self.manifest.clone(),
            version: self.version.clone(),
            wire: self.wire,
            features: self.features.clone(),
            lib_rs_ast: Rc::new(ast),
            mod_dir,
            mod_path,
        }))
    }

    pub(crate) fn err_context(&self) -> String {
        format!("{:?}", self.version)
    }

    /// Where and under which name other crates find `ident`, a struct or enum defined in this module (API-46): the
    /// modules of its [public path](Self::public_path), `None` at the crate root, and its name there (`Renamed` for
    /// `pub use inner::Inner as Renamed`).
    pub(crate) fn public_name(
        &self,
        ident: &str,
        scratch: &mut Scratch,
    ) -> Result<(Option<Vec<String>>, String)> {
        let mut path = self.public_path(ident, scratch)?;
        let name = path.pop().expect("a public path ends with the name");
        Ok(((!path.is_empty()).then_some(path), name))
    }

    /// `ident` qualified with the modules it is in from the crate root: `units::Volt`.
    pub(crate) fn qualified_name(&self, ident: &str) -> String {
        let mut name: String = self
            .mod_path
            .iter()
            .map(|m| format!("{}::", m.name))
            .collect();
        name.push_str(ident);
        name
    }

    /// Path after the crate name by which other crates name `ident`, a struct or enum defined in this module
    /// (API-46): the shortest one through `pub` modules and `pub use` re-exports of this crate. `["Ty"]` for a type
    /// defined or re-exported at the crate root, `["units", "Volt"]` for one in `pub mod units` that isn't.
    pub(crate) fn public_path(&self, ident: &str, scratch: &mut Scratch) -> Result<Vec<String>> {
        let key = (
            self.version.clone(),
            self.mod_path.clone(),
            ident.to_string(),
        );
        if let Some(path) = scratch.public_paths.get(&key) {
            return Ok(path.clone());
        }
        // each module from the crate root to this one, with the path other crates name it by
        let mut modules = vec![self.crate_root(scratch)?];
        for segment in &self.mod_path {
            let module = modules[modules.len() - 1]
                .module(&segment.name, scratch)?
                .ok_or_else(|| anyhow!("internal: module {} not found", segment.name))?;
            modules.push(module);
        }
        let mut module_paths: Vec<Option<Vec<String>>> = vec![Some(vec![])];
        for k in 1..modules.len() {
            let path = Self::module_public_path(&modules[..=k], &module_paths, scratch);
            module_paths.push(path);
        }
        let shortest = modules
            .iter()
            .zip(&module_paths)
            .filter_map(|(cx, module_path)| {
                let module_path = module_path.as_ref()?;
                let name = cx.exported_name(self, ident, scratch)?;
                Some(
                    module_path
                        .iter()
                        .cloned()
                        .chain([name])
                        .collect::<Vec<_>>(),
                )
            })
            .min_by_key(|path| path.len());
        if let Some(path) = shortest {
            scratch.public_paths.insert(key, path.clone());
            return Ok(path);
        }
        Err(anyhow!(
            "{} is not reachable from other crates, so generated code can't name it: make the modules on its way \
             `pub` or re-export it with `pub use`",
            self.qualified_name(ident)
        )
        .context(self.err_context()))
    }

    /// The modules by which other crates name `trait_name`, a trait of this module, and the consts next to it
    /// (API-88): its own ones while all are `pub`, else those of the shortest re-export of `<TRAIT>_FULL_GID`, which
    /// `pub use inner::*` brings along. Its own ones without such a re-export: the crate itself can name them.
    fn trait_public_modules(&self, trait_name: &str, scratch: &mut Scratch) -> Vec<String> {
        if self.mod_path.iter().all(|m| m.public) {
            return self.module_names();
        }
        let gid = format!("{trait_name}_FULL_GID").to_case(Case::Constant);
        match self.public_path(&gid, scratch) {
            Ok(mut path) if path.last() == Some(&gid) => {
                path.pop();
                path
            }
            _ => self.module_names(),
        }
    }

    /// Path by which other crates name the last of `modules` (a chain from the crate root), `None` when they can't:
    /// a `pub mod` in a module they can name, or a module re-exported by `pub use` (`pub use fixed::prefix`) in one
    /// of the modules before it. `paths` has the paths of the modules before it.
    fn module_public_path(
        modules: &[Rc<Self>],
        paths: &[Option<Vec<String>>],
        scratch: &mut Scratch,
    ) -> Option<Vec<String>> {
        let target = &modules[modules.len() - 1];
        let last = target.mod_path.last()?;
        let mut candidates = vec![];
        if last.public
            && let Some(parent) = &paths[paths.len() - 1]
        {
            candidates.push(parent.iter().cloned().chain([last.name.clone()]).collect());
        }
        for (cx, path) in modules[..modules.len() - 1].iter().zip(paths) {
            let Some(path) = path else {
                continue;
            };
            for item in &cx.lib_rs_ast.items {
                let Item::Use(item_use) = item else {
                    continue;
                };
                if !matches!(item_use.vis, syn::Visibility::Public(_)) {
                    continue;
                }
                for (use_path, leaf) in use_tree_leaves(&item_use.tree) {
                    let (name, exported) = match leaf {
                        UseLeaf::Name(name) => (name, name),
                        UseLeaf::Rename { name, rename } => (name, rename),
                        UseLeaf::Glob => continue,
                    };
                    let is_local = use_path.first().is_some_and(|first| {
                        *first == "self"
                            || *first == "crate"
                            || *first == "super"
                            || cx.has_module(&first.to_string())
                    });
                    if !is_local || *name != last.name {
                        continue;
                    }
                    let Ok(module) = cx.resolve_path(use_path.into_iter().chain([name]), scratch)
                    else {
                        continue;
                    };
                    if module.version == target.version && module.mod_path == target.mod_path {
                        candidates
                            .push(path.iter().cloned().chain([exported.to_string()]).collect());
                    }
                }
            }
        }
        candidates.into_iter().min_by_key(|p: &Vec<String>| p.len())
    }

    /// The name under which this module makes `ident`, defined in `def_cx`, public: `ident` when this is `def_cx`,
    /// the name of a `pub use` of it (by name, renamed or through a glob) otherwise. Only re-exports within the crate
    /// are followed.
    fn exported_name(&self, def_cx: &Self, ident: &str, scratch: &mut Scratch) -> Option<String> {
        self.exported_name_in(def_cx, ident, scratch, &mut HashMap::new())
    }

    /// [Self::exported_name], each module asked once: `seen` has the answer of every module already looked at
    /// (`None` while one is in progress, so a re-export cycle back to it adds nothing). Following every chain of
    /// glob re-exports anew asked the same modules hundreds of times per type of exact_units.
    fn exported_name_in(
        &self,
        def_cx: &Self,
        ident: &str,
        scratch: &mut Scratch,
        seen: &mut HashMap<(FullVersionOwned, Vec<ModSegment>), Option<String>>,
    ) -> Option<String> {
        if self.version == def_cx.version && self.mod_path == def_cx.mod_path {
            return Some(ident.to_string());
        }
        let key = (self.version.clone(), self.mod_path.clone());
        if let Some(known) = seen.get(&key) {
            return known.clone();
        }
        seen.insert(key.clone(), None);
        let mut found = None;
        for reexport in self.local_reexports(scratch).iter() {
            let exported = reexport
                .module
                .exported_name_in(def_cx, ident, scratch, seen);
            let name = match (&reexport.leaf, exported) {
                (_, None) => continue,
                (ReexportLeaf::Name(name), Some(exported)) if *name == exported => exported,
                (ReexportLeaf::Rename { name, rename }, Some(exported)) if *name == exported => {
                    rename.clone()
                }
                (ReexportLeaf::Glob, Some(exported)) => exported,
                _ => continue,
            };
            found = Some(name);
            break;
        }
        seen.insert(key, found.clone());
        found
    }

    /// This module's `pub use` of modules of its own crate, each leaf with the module it names, in source order;
    /// `pub use self::*` and paths that don't resolve left out. Resolved once per module: [Self::exported_name] asks
    /// for every type of the crate, and resolving the leaves each time made walking exact_units take a second.
    fn local_reexports(&self, scratch: &mut Scratch) -> Rc<[LocalReexport]> {
        let key = (self.version.clone(), self.mod_path.clone());
        if let Some(reexports) = scratch.local_reexports.get(&key) {
            return reexports.clone();
        }
        let mut reexports = vec![];
        // a module without a `pub use` re-exports nothing: not parsed to find that out
        let items = if self.lib_rs_ast.may_reexport() {
            &self.lib_rs_ast.items[..]
        } else {
            &[]
        };
        for item in items {
            let Item::Use(item_use) = item else {
                continue;
            };
            if !matches!(item_use.vis, syn::Visibility::Public(_)) {
                continue;
            }
            for (path, leaf) in use_tree_leaves(&item_use.tree) {
                let is_local = path.first().is_some_and(|first| {
                    *first == "self"
                        || *first == "crate"
                        || *first == "super"
                        || self.has_module(&first.to_string())
                });
                if !is_local {
                    continue;
                }
                let Ok(module) = self.resolve_path(path, scratch) else {
                    continue;
                };
                if module.mod_path == self.mod_path {
                    // `pub use self::*`
                    continue;
                }
                let leaf = match leaf {
                    UseLeaf::Name(name) => ReexportLeaf::Name(name.to_string()),
                    UseLeaf::Rename { name, rename } => ReexportLeaf::Rename {
                        name: name.to_string(),
                        rename: rename.to_string(),
                    },
                    UseLeaf::Glob => ReexportLeaf::Glob,
                };
                reexports.push(LocalReexport { module, leaf });
            }
        }
        let reexports: Rc<[LocalReexport]> = reexports.into();
        scratch.local_reexports.insert(key, reexports.clone());
        reexports
    }

    pub(crate) fn version(&self) -> &FullVersionOwned {
        &self.version
    }

    /// A lookup of `name` in this module, for a search through `use` imports to notice one that leads back to where
    /// it has been: modules whose globs import each other (`use super::*` in a child the parent globs into).
    pub(crate) fn lookup_key(&self, name: &str) -> LookupKey {
        (self.version.clone(), self.module_names(), name.to_string())
    }
}

/// [CrateContext::lookup_key]: crate, module and name.
pub(crate) type LookupKey = (FullVersionOwned, Vec<String>, String);

impl Scratch {
    /// Runs `convert` until no crate's features grow during it: a crate reached first from a dependent asking for
    /// fewer features than a later one had its types read without them. Each run after the first starts with the
    /// crates already at the union of their features (Cargo builds each crate once, with that union), and with no
    /// converted types or traits; features only grow, so this ends.
    pub(crate) fn walk<T>(&mut self, mut convert: impl FnMut(&mut Self) -> Result<T>) -> Result<T> {
        loop {
            self.features_grew = false;
            let converted = convert(self);
            // a module that didn't parse is the cause of whatever else it made missing
            if let Some(e) = self.parse_errors.take_first() {
                return Err(e);
            }
            let converted = converted?;
            if !self.features_grew {
                return Ok(converted);
            }
            self.root_bundle = ApiBundleScratch::default();
            self.types_in_progress.clear();
            self.recursive_types.clear();
            self.generic_scope.clear();
            self.alias_args.clear();
            self.trait_bounds.clear();
            // TOOL-22: a discarded run (features grew) walked the same source and found the same hints again
            self.unit_hints.clear();
            self.unreasoned.clear();
            self.full_enums.clear();
            self.moved_types.clear();
        }
    }

    fn get_or_load_manifest(&mut self, crate_path: PathBuf) -> Result<Rc<ManifestContext>> {
        if let Some(manifest_cx) = self.manifests.get(&crate_path) {
            return Ok(manifest_cx.clone());
        }
        let manifest_cx = ManifestContext::load(&crate_path)?;
        self.manifests.insert(crate_path, manifest_cx.clone());
        Ok(manifest_cx)
    }
}

impl ManifestContext {
    fn load(crate_path: &Path) -> Result<Rc<Self>> {
        let crate_path = crate_path.canonicalize()?;
        let mut cargo_toml_path = crate_path.to_path_buf();
        cargo_toml_path.push("Cargo.toml");
        stamps::note(&cargo_toml_path);
        let contents = fs::read_to_string(&cargo_toml_path).context(format!(
            "Failed to read Cargo.toml from {}",
            cargo_toml_path.display()
        ))?;
        let manifest = Manifest::from_str(&contents).context(format!(
            "Failed to parse Cargo.toml from {}",
            cargo_toml_path.display()
        ))?;
        Ok(Rc::new(ManifestContext {
            crate_path: crate_path.to_path_buf(),
            manifest,
            package_version: Default::default(),
        }))
    }

    /// The name other targets of the package use for its library (`[lib] name`, else the package name with `-` as
    /// `_`); `None` without a `src/lib.rs` or a `[lib]` path.
    fn lib_name(&self) -> Option<String> {
        let lib = self.manifest.lib.as_ref();
        let has_lib =
            lib.is_some_and(|l| l.path.is_some()) || self.crate_path.join("src/lib.rs").exists();
        if !has_lib {
            return None;
        }
        lib.and_then(|l| l.name.clone()).or_else(|| {
            self.manifest
                .package
                .as_ref()
                .map(|p| p.name.replace('-', "_"))
        })
    }

    /// Look for a parent Cargo.toml that is a workspace and load it.
    fn load_parent_manifest(&self, scratch: &mut Scratch) -> Result<Rc<ManifestContext>> {
        let mut possible_path = self.crate_path.to_path_buf();
        loop {
            let parent_is_some = possible_path.pop();
            if !parent_is_some {
                break;
            }
            let possible_cargo_toml = possible_path.join("Cargo.toml");
            stamps::note(&possible_path);
            if possible_cargo_toml.exists() {
                let manifest = scratch.get_or_load_manifest(possible_path.clone())?;
                // a package in between, as around a crate in a directory of another one, is not the workspace
                if manifest.manifest.workspace.is_some() {
                    return Ok(manifest);
                }
            }
        }
        Err(anyhow!("no parent Cargo.toml is a workspace"))
    }

    fn full_version(&self, scratch: &mut Scratch) -> Result<FullVersionOwned> {
        let (name, version) = self.package_version(scratch)?;
        Ok(FullVersionOwned::new(
            name,
            VersionOwned::new(
                version.major as u32,
                version.minor as u32,
                version.patch as u32,
            ),
        ))
    }

    /// Package name and its full version (with pre-release and build metadata).
    fn package_version(&self, scratch: &mut Scratch) -> Result<(String, semver::Version)> {
        if let Some(known) = self.package_version.get() {
            return Ok(known.clone());
        }
        let package = self
            .manifest
            .package
            .as_ref()
            .context("No package section found in Cargo.toml")?;
        let version = match &package.version {
            Inheritable::Set(version) => version.clone(),
            // `version.workspace = true`, e.g. `wire_weaver` itself, walked for its `prelude`
            Inheritable::Inherited => self
                .load_parent_manifest(scratch)?
                .manifest
                .workspace
                .as_ref()
                .and_then(|w| w.package.as_ref())
                .and_then(|p| p.version.clone())
                .ok_or_else(|| {
                    anyhow!("version.workspace = true, but the workspace has no package.version")
                        .context(self.err_context())
                })?,
        };
        let known = (package.name.clone(), version);
        Ok(self.package_version.get_or_init(|| known).clone())
    }

    /// Whether the crate can be published: `publish = false` (or `publish = []`, also through
    /// `publish.workspace = true`) marks test, bench and example crates.
    fn publishable(&self, scratch: &mut Scratch) -> Result<bool> {
        let package = self
            .manifest
            .package
            .as_ref()
            .context("No package section found in Cargo.toml")?;
        let publish = match &package.publish {
            Inheritable::Set(publish) => publish.clone(),
            Inheritable::Inherited => self
                .load_parent_manifest(scratch)?
                .manifest
                .workspace
                .as_ref()
                .and_then(|w| w.package.as_ref())
                .map(|p| p.publish.clone())
                .unwrap_or_default(),
        };
        Ok(publish != false)
    }

    /// The wire version in `[package.metadata.wire_weaver] wire = "w1.2"` (EVO-26), `None` without one. A crate
    /// version or a bare `1.2` is refused.
    fn wire(&self) -> Result<Option<WireVersion>> {
        let Some(wire) = self
            .manifest
            .package
            .as_ref()
            .and_then(|p| p.metadata.as_ref())
            .and_then(|m| m.get("wire_weaver"))
            .and_then(|m| m.get("wire"))
        else {
            return Ok(None);
        };
        let wire = wire
            .as_str()
            .ok_or_else(|| anyhow!("expected a string: `wire = \"w1.0\"`"))
            .and_then(|s| s.parse::<WireVersion>().map_err(|e| anyhow!("`{s}`: {e}")))
            .with_context(|| {
                format!(
                    "[package.metadata.wire_weaver] wire in {}/Cargo.toml",
                    self.crate_path.display()
                )
            })?;
        Ok(Some(wire))
    }

    /// Whether the crate keeps API snapshots: `false` with `[package.metadata.wire_weaver] snapshots = false`. Snapshots
    /// of other crates then have the definitions of its types and traits in-line, as nobody finds them elsewhere.
    fn keeps_snapshots(&self) -> Result<bool> {
        let package = self.manifest.package.as_ref();
        let table = package.and_then(|p| p.metadata.as_ref()?.get("wire_weaver"));
        let Some(value) = table.and_then(|t| t.get("snapshots")) else {
            return Ok(true);
        };
        value.as_bool().ok_or_else(|| {
            anyhow!(
                "[package.metadata.wire_weaver] snapshots in {}/Cargo.toml: expected `false` or `true`",
                self.crate_path.display()
            )
        })
    }

    /// The wire version of each API root in `[package.metadata.wire_weaver.roots]` (EVO-37), by its module path and
    /// name (`"wire_v2::Thermo" = "w2.1"`); empty without the table.
    fn roots(&self) -> Result<BTreeMap<String, WireVersion>> {
        self.root_table("roots")
    }

    /// `[package.metadata.wire_weaver.retired_roots]`: roots whose line left the crate (`ww api line retire`) and
    /// whose module is kept behind a `retired_*` feature. Only lets such a module compile with the feature on; the
    /// checker, snapshots and `api_roots` don't see these as roots.
    fn retired_roots(&self) -> Result<BTreeMap<String, WireVersion>> {
        self.root_table("retired_roots")
    }

    fn root_table(&self, table: &str) -> Result<BTreeMap<String, WireVersion>> {
        let Some(roots) = self
            .manifest
            .package
            .as_ref()
            .and_then(|p| p.metadata.as_ref())
            .and_then(|m| m.get("wire_weaver"))
            .and_then(|m| m.get(table))
        else {
            return Ok(BTreeMap::new());
        };
        let context = || {
            format!(
                "[package.metadata.wire_weaver.{table}] in {}/Cargo.toml",
                self.crate_path.display()
            )
        };
        let roots = roots
            .as_table()
            .ok_or_else(|| anyhow!("expected a table: `\"wire_v2::Thermo\" = \"w2.1\"`"))
            .with_context(context)?;
        roots
            .iter()
            .map(|(root, wire)| {
                let wire = wire
                    .as_str()
                    .ok_or_else(|| anyhow!("`{root}`: expected a string, `\"{root}\" = \"w1.0\"`"))
                    .and_then(|s| {
                        s.parse::<WireVersion>()
                            .map_err(|e| anyhow!("`{root}` = `{s}`: {e}"))
                    })
                    .with_context(context)?;
                Ok((
                    root.split("::")
                        .map(str::trim)
                        .collect::<Vec<_>>()
                        .join("::"),
                    wire,
                ))
            })
            .collect()
    }

    /// Features of this crate when nobody asks for any: its default ones.
    fn default_features(&self) -> Features {
        enabled_features(&self.manifest, [], true)
    }

    /// Manifest of the dependency `crate_name` of this crate (built with `features`), and the features this crate
    /// asks of it: in its dependency entry, and through `crate_name/feature` in its own `[features]`.
    fn load_dependent_manifest(
        &self,
        crate_name: &str,
        features: &Features,
        scratch: &mut Scratch,
    ) -> Result<(Rc<ManifestContext>, Features)> {
        // a build script can't know which Cargo.lock pins a dependency: it reads its own package only
        if let Some(script) = scratch.sources.in_build_script() {
            let reading = format!("the source of `{crate_name}`, a dependency");
            return Err(anyhow::Error::new(script.refuse(reading, WALK_INSTEAD)))
                .context(self.err_context());
        }
        // e.g. `use ww_api::prelude::*;` brings in `ww_version` without a direct dependency on it, and a server's
        // `use wire_weaver::prelude::*;` the same through `ww_api`
        if !self.manifest.dependencies.contains_key(crate_name)
            && PRELUDE_REEXPORTS.contains(&crate_name)
            && let Some(through) = PRELUDE_CRATES
                .iter()
                .find(|prelude_crate| self.manifest.dependencies.contains_key(**prelude_crate))
        {
            let (prelude_crate, prelude_features) =
                self.load_dependent_manifest(through, features, scratch)?;
            return prelude_crate.load_dependent_manifest(crate_name, &prelude_features, scratch);
        }
        // a `ww_codegen!` in test code (e.g. a test server) sees dev-dependencies too
        let deps = if !self.manifest.dependencies.contains_key(crate_name)
            && self.manifest.dev_dependencies.contains_key(crate_name)
        {
            &self.manifest.dev_dependencies
        } else {
            &self.manifest.dependencies
        };
        let (dep, request) = self.load_dependent_inner(deps, crate_name, self, scratch)?;
        let requested =
            request
                .features
                .into_iter()
                .chain(dep_requests(&self.manifest, features, crate_name));
        let dep_features = enabled_features(&dep.manifest, requested, request.default_features);
        Ok((dep, dep_features))
    }

    /// Manifest of `crate_name` from `deps_set`, a dependency table of this manifest, and what its entry asks for;
    /// `dependent` is the package asking for it (this one, or a member of this workspace for
    /// `[workspace.dependencies]`).
    fn load_dependent_inner(
        &self,
        deps_set: &DepsSet,
        crate_name: &str,
        dependent: &ManifestContext,
        scratch: &mut Scratch,
    ) -> Result<(Rc<ManifestContext>, DepRequest)> {
        let dep = deps_set.get(crate_name).ok_or(
            anyhow!("Dependency not found")
                .context(crate_name.to_owned())
                .context(self.err_context()),
        )?;
        let request = DepRequest::of(dep);
        let manifest = match dep {
            // a plain version requirement
            Dependency::Simple(version) => self.load_locked(
                dependent,
                crate_name,
                &DepSpec::Registry {
                    version_req: Some(version),
                },
                scratch,
            ),
            Dependency::Inherited(_) => {
                // inherited from the workspace
                let manifest = self.load_parent_manifest(scratch)?;
                let workspace = manifest
                    .manifest
                    .workspace
                    .as_ref()
                    .ok_or(anyhow!(
                        "{} load_dependent({crate_name}): parent Cargo.toml ({}) is not a workspace",
                        self.crate_path.display(),
                        manifest.crate_path.display()
                    ))
                    .context(self.err_context())?;
                let (manifest, mut workspace_request) = manifest.load_dependent_inner(
                    &workspace.dependencies,
                    crate_name,
                    dependent,
                    scratch,
                )?;
                // `{ workspace = true, features = [..] }` adds to the workspace entry's features
                workspace_request.features.extend(request.features);
                return Ok((manifest, workspace_request));
            }
            Dependency::Detailed(detailed) => {
                // a path dependency
                if let Some(path) = &detailed.path {
                    let path = Path::new(path);
                    let dep_crate_path = if path.is_relative() {
                        self.crate_path.join(path)
                    } else {
                        path.to_path_buf()
                    };
                    return Ok((scratch.get_or_load_manifest(dep_crate_path)?, request));
                }
                let package = detailed.package.as_deref().unwrap_or(crate_name);
                let spec = match &detailed.git {
                    // a git dependency
                    Some(url) => DepSpec::Git { url },
                    // a registry dependency with options
                    None => DepSpec::Registry {
                        version_req: detailed.version.as_ref(),
                    },
                };
                self.load_locked(dependent, package, &spec, scratch)
            }
        }?;
        Ok((manifest, request))
    }

    /// Manifest of `package`, a git or registry dependency of `dependent`, found where Cargo fetched it.
    fn load_locked(
        &self,
        dependent: &ManifestContext,
        package: &str,
        spec: &DepSpec,
        scratch: &mut Scratch,
    ) -> Result<Rc<ManifestContext>> {
        let (name, version) = dependent.package_version(scratch)?;
        let dependent_id = Dependent {
            name: &name,
            version: &version,
            dir: &dependent.crate_path,
        };
        let dir = scratch
            .sources
            .locate(&dependent_id, package, spec)
            .context(dependent.err_context())?;
        scratch.get_or_load_manifest(dir)
    }

    fn err_context(&self) -> String {
        format!("{}/Cargo.toml", self.crate_path.display())
    }
}

fn load_lib_rs(crate_path: &Path) -> Result<File> {
    parse_rs(&crate_path.canonicalize()?.join("src").join("lib.rs"))
}

/// A parsed file with the size and modification time it had.
type ParsedFile = (u64, Option<std::time::SystemTime>, File);

/// [parse_rs_uncached] once per file, size and modification time on this thread: every walk of an API parses its
/// dependencies' source (ww_si, exact_units) again, and a process that walks several crates or versions (`ww api
/// check`, the evolution tests) parsed the same unchanged files each time. `syn`'s trees aren't `Send`, so the cache
/// is per thread, and not used inside a proc macro.
fn parse_rs(path: &Path) -> Result<File> {
    thread_local! {
        static PARSED: std::cell::RefCell<HashMap<PathBuf, ParsedFile>> = Default::default();
    }
    // inside a proc macro (ww_trait, ww_codegen) a tree holds rustc's spans, valid for one macro invocation only:
    // handing one to the next invocation hung rustc, so each invocation parses its own
    if proc_macro::is_available() {
        return parse_rs_uncached(path);
    }
    let meta = fs::metadata(path).context(format!("Failed to read {}", path.display()))?;
    let stamp = (meta.len(), meta.modified().ok());
    stamps::note_stamp(path, || Some(stamp));
    if let Some(file) = PARSED.with(|p| {
        p.borrow()
            .get(path)
            .filter(|(len, modified, _)| (*len, *modified) == stamp)
            .map(|(_, _, file)| file.clone())
    }) {
        return Ok(file);
    }
    let file = parse_rs_uncached(path)?;
    PARSED.with(|p| {
        p.borrow_mut()
            .insert(path.to_path_buf(), (stamp.0, stamp.1, file.clone()))
    });
    Ok(file)
}

/// Whether `text` has `pub` followed by `use` or `extern`, with any whitespace and comments between: a cheap scan
/// instead of a parse. A false positive (in a string, a doc comment) only costs a parse; a false negative would lose a
/// re-export, so `pub  use`, `pub\nuse` and `pub /* c */ use` all count.
fn mentions_pub_reexport(text: &str) -> bool {
    let bytes = text.as_bytes();
    let mut from = 0;
    while let Some(at) = text[from..].find("pub") {
        let mut i = from + at + 3;
        from = i;
        loop {
            match bytes.get(i) {
                Some(b) if b.is_ascii_whitespace() => i += 1,
                Some(b'/') if bytes.get(i + 1) == Some(&b'/') => {
                    i = text[i..].find('\n').map_or(bytes.len(), |n| i + n);
                }
                Some(b'/') if bytes.get(i + 1) == Some(&b'*') => {
                    i = text[i + 2..]
                        .find("*/")
                        .map_or(bytes.len(), |n| i + 2 + n + 2);
                }
                _ => break,
            }
        }
        let rest = &text[i..];
        let word_end = |w: &str| {
            rest.strip_prefix(w)
                .is_some_and(|r| !r.starts_with(|c: char| c.is_alphanumeric() || c == '_'))
        };
        if word_end("use") || word_end("extern") {
            return true;
        }
    }
    false
}

/// Errors of [LazyAst]s, shared by those of one [Scratch].
#[derive(Clone, Default)]
pub(crate) struct ParseErrors(Rc<RefCell<Vec<anyhow::Error>>>);

impl ParseErrors {
    fn push(&self, e: anyhow::Error) {
        self.0.borrow_mut().push(e);
    }

    fn take_first(&self) -> Option<anyhow::Error> {
        let mut errors = self.0.borrow_mut();
        (!errors.is_empty()).then(|| errors.swap_remove(0))
    }
}

/// The syntax tree of a module: parsed on first use, so a module file nothing looks into (a leaf of a big
/// dependency like exact_units, only asked whether it re-exports anything) is never parsed. Dereferences to the
/// tree; a file that doesn't parse reads as an empty module and its error is reported by [Scratch::walk].
pub(crate) struct LazyAst {
    source: Option<LazySource>,
    tree: OnceCell<Result<File, String>>,
    empty: File,
}

struct LazySource {
    path: PathBuf,
    features: Rc<Features>,
    errors: ParseErrors,
    /// Whether the file may `pub use` or `pub extern crate` anything, read without parsing ([mentions_pub_reexport]).
    may_reexport: OnceCell<bool>,
}

impl LazyAst {
    /// A tree already at hand: the crate root, an inline module.
    fn parsed(file: File) -> Self {
        Self {
            source: None,
            tree: OnceCell::from(Ok(file)),
            empty: syn::parse_quote! {},
        }
    }

    /// The tree of `path`, parsed when first used, with `#[cfg_attr(..)]` expanded for `features`.
    fn file(path: PathBuf, features: Rc<Features>, errors: ParseErrors) -> Self {
        Self {
            source: Some(LazySource {
                path,
                features,
                errors,
                may_reexport: OnceCell::new(),
            }),
            tree: OnceCell::new(),
            empty: syn::parse_quote! {},
        }
    }

    /// Whether the module can `pub use` something: false for a file without one, which is then not parsed.
    fn may_reexport(&self) -> bool {
        let Some(source) = &self.source else {
            return true;
        };
        if self.tree.get().is_some() {
            return true;
        }
        *source.may_reexport.get_or_init(|| {
            stamps::note(&source.path);
            // a file that can't be read is parsed to get its error
            fs::read_to_string(&source.path).is_ok_and(|text| mentions_pub_reexport(&text))
                || fs::metadata(&source.path).is_err()
        })
    }
}

impl std::ops::Deref for LazyAst {
    type Target = File;

    fn deref(&self) -> &File {
        let tree = self.tree.get_or_init(|| {
            let source = self.source.as_ref().expect("a tree at hand is set");
            let load = || -> Result<File> {
                let mut file = parse_rs(&source.path)?;
                expand_cfg_attrs(&mut file, &source.features)
                    .with_context(|| source.path.display().to_string())?;
                Ok(file)
            };
            load().map_err(|e| format!("{e:?}"))
        });
        match tree {
            Ok(file) => file,
            // every walk using it is told, also one that finds it already failed in a cache
            Err(e) => {
                if let Some(source) = &self.source {
                    source.errors.push(anyhow!("{e}"));
                }
                &self.empty
            }
        }
    }
}

fn parse_rs_uncached(path: &Path) -> Result<File> {
    stamps::note(path);
    let contents =
        fs::read_to_string(path).context(format!("Failed to read {}", path.display()))?;
    let mut file =
        syn::parse_file(&contents).context(format!("Failed to parse {}", path.display()))?;
    expand_marker_macros(&mut file.items).with_context(|| path.display().to_string())?;
    Ok(file)
}

/// The module and name of the API root `root` names (EVO-37): `module::Trait` is looked up in that module; a bare
/// `Trait` at the crate root first, then in every module, and must be the only one of its name; `None` takes the
/// crate's only `#[ww_api_root]`, or its only `#[ww_trait]` when it has no root.
pub(crate) fn find_root(
    entry: &Rc<CrateContext>,
    root: Option<&str>,
    scratch: &mut Scratch,
) -> Result<(Rc<CrateContext>, String)> {
    if let Some(root) = root {
        let mut segments: Vec<&str> = root.split("::").map(str::trim).collect();
        let trait_name = segments.pop().unwrap_or_default().to_string();
        if !segments.is_empty() {
            let mut cx = entry.clone();
            for segment in &segments {
                cx = cx.module(segment, scratch)?.ok_or_else(|| {
                    anyhow!(
                        "API root `{root}`: no module `{segment}` in crate {}",
                        entry.crate_name()
                    )
                })?;
            }
            get_trait(&cx.lib_rs_ast, &trait_name).with_context(|| format!("API root `{root}`"))?;
            return Ok((cx, trait_name));
        }
        if get_trait(&entry.lib_rs_ast, &trait_name).is_ok() {
            return Ok((entry.clone(), trait_name));
        }
        let found: Vec<_> = marked_traits(entry, scratch)?
            .into_iter()
            .filter(|m| m.name == trait_name)
            .collect();
        return match found.as_slice() {
            [one] => Ok((one.cx.clone(), trait_name)),
            [] => Err(anyhow!("Trait with name {trait_name} not found")),
            several => Err(anyhow!(
                "{} traits named `{trait_name}` in crate {}: name one by its module, {} (EVO-37)",
                several.len(),
                entry.crate_name(),
                list_keys(several)
            )),
        };
    }
    let marked = marked_traits(entry, scratch)?;
    let roots: Vec<_> = marked.iter().filter(|m| m.api_root).collect();
    let traits: Vec<_> = marked.iter().filter(|m| !m.api_root).collect();
    match (roots.as_slice(), traits.as_slice()) {
        ([], []) => Err(anyhow!(
            "No #[ww_api_root] or #[ww_trait] marked traits found in crate {}",
            entry.crate_name()
        )),
        ([], [one]) | ([one], _) => Ok((one.cx.clone(), one.name.clone())),
        ([], several) => Err(anyhow!(
            "Multiple #[ww_trait] marked traits found in crate {}, name one: {}",
            entry.crate_name(),
            list_keys(several.iter().copied())
        )),
        (several, _) => Err(anyhow!(
            "Multiple #[ww_api_root] marked traits found in crate {}, name one by its module path \
             (`ww_codegen!(api::wire_v2::Thermo ..)`, EVO-37): {}",
            entry.crate_name(),
            list_keys(several.iter().copied())
        )),
    }
}

/// A trait marked `#[ww_api_root]` or `#[ww_trait]`, with the module it is defined in.
struct MarkedTrait {
    cx: Rc<CrateContext>,
    name: String,
    api_root: bool,
}

fn list_keys<'a>(marked: impl IntoIterator<Item = &'a MarkedTrait>) -> String {
    marked
        .into_iter()
        .map(|m| format!("`{}`", root_key(&m.cx.module_names(), &m.name)))
        .collect::<Vec<_>>()
        .join(", ")
}
/// Every `#[ww_api_root]`, `#[chorus_bus]` and `#[ww_trait]` of the crate, in `src/lib.rs` and its modules, in source order.
/// Every `#[ww_api_root]` and `#[ww_trait]` of the crate, in `src/lib.rs` and its modules, in source order.
fn marked_traits(entry: &Rc<CrateContext>, scratch: &mut Scratch) -> Result<Vec<MarkedTrait>> {
    let mut found = vec![];
    let mut queue = VecDeque::from([entry.clone()]);
    while let Some(cx) = queue.pop_front() {
        for item in &cx.lib_rs_ast.items {
            match item {
                Item::Trait(item_trait) => {
                    let marked =
                        |name: &str| item_trait.attrs.iter().any(|a| a.path().is_ident(name));
                    let api_root = item_trait.attrs.iter().any(bus::is_root_attr);
                    if api_root || marked("ww_trait") {
                        found.push(MarkedTrait {
                            cx: cx.clone(),
                            name: item_trait.ident.to_string(),
                            api_root,
                        });
                    }
                }
                Item::Mod(item_mod) => {
                    if let Some(module) = cx.module(&item_mod.ident.to_string(), scratch)? {
                        queue.push_back(module);
                    }
                }
                _ => {}
            }
        }
    }
    Ok(found)
}

pub(crate) fn get_trait<'i>(lib_rs: &'i File, trait_name: &str) -> Result<&'i syn::ItemTrait> {
    for item in &lib_rs.items {
        let Item::Trait(item_trait) = item else {
            continue;
        };
        if item_trait.ident == trait_name {
            return Ok(item_trait);
        }
    }
    Err(anyhow!("Trait with name {} not found", trait_name))
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use std::process::Command;

    pub(crate) fn write(path: &Path, contents: &str) {
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, contents).unwrap();
    }

    pub(crate) fn scratch_dir(name: &str) -> PathBuf {
        let dir = std::env::temp_dir()
            .join("ww_core_crate_walker_tests")
            .join(format!("{name}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    /// `#[ww_api_root]` of crate `api` in `dir` using `Info` from `dep_api`, asked for with `dep`.
    fn write_api_crate(dir: &Path, dep: &str) {
        write(
            &dir.join("Cargo.toml"),
            &format!(
                "[package]\nname = \"api\"\nversion = \"0.1.0\"\nedition = \"2024\"\n\n[workspace]\n\n\
                 [dependencies]\ndep_api = {dep}\n"
            ),
        );
        write(
            &dir.join("src/lib.rs"),
            "#[ww_api_root]\npub trait Api {\n    ww_impl!(info: dep_api::Info);\n}\n",
        );
    }

    fn write_dep_api(dir: &Path, version: &str) {
        write(
            &dir.join("Cargo.toml"),
            &format!("[package]\nname = \"dep_api\"\nversion = {version}\nedition = \"2024\"\n"),
        );
        write(
            &dir.join("src/lib.rs"),
            "#[ww_trait] #[effect(edit)]\npub trait Info {\n    fn name() -> u8;\n}\n",
        );
    }

    fn load_with_cargo_home(api: &Path, cargo_home: &Path) -> Result<ApiBundleOwned> {
        load_in_workspace(api, cargo_home, None)
    }

    /// The crate at `api`, walked for the workspace at `workspace` (the current directory's when `None`).
    fn load_in_workspace(
        api: &Path,
        cargo_home: &Path,
        workspace: Option<&Path>,
    ) -> Result<ApiBundleOwned> {
        let mut scratch = Scratch::default();
        scratch.sources.cargo_home = Some(cargo_home.to_path_buf());
        scratch.sources.workspace = workspace.map(Path::to_path_buf);
        let manifest = ManifestContext::load(api)?;
        let features = manifest.default_features();
        load_inner(manifest, features, None, &mut scratch)
    }

    fn crate_names(bundle: &ApiBundleOwned) -> Vec<(String, u32)> {
        bundle
            .ext_crates
            .iter()
            .map(|c| (c.crate_id.clone(), c.version.minor.0))
            .collect()
    }

    pub(crate) fn run(cmd: &mut Command) {
        let out = cmd.output().unwrap();
        assert!(
            out.status.success(),
            "{cmd:?}: {}",
            String::from_utf8_lossy(&out.stderr)
        );
    }

    /// A crate nested in the directory of another crate inherits from the workspace above both.
    #[test]
    fn workspace_above_a_parent_crate() {
        let dir = scratch_dir("nested_member");
        write(
            &dir.join("Cargo.toml"),
            "[workspace]\nmembers = [\"outer\", \"outer/api\"]\n\n[workspace.package]\nversion = \"0.3.0\"\n",
        );
        write(
            &dir.join("outer/Cargo.toml"),
            "[package]\nname = \"outer\"\nversion = \"0.1.0\"\nedition = \"2024\"\n",
        );
        let api = dir.join("outer/api");
        write_dep_api(&api, "{ workspace = true }");
        let bundle = load_with_cargo_home(&api, &dir.join("cargo_home")).unwrap();
        assert_eq!(crate_names(&bundle), [("dep_api".into(), 3)]);
        fs::remove_dir_all(&dir).unwrap();
    }

    /// `{ git = .. }`: the member crate of a git workspace, from where a real `cargo fetch` put it (a local repository
    /// and a throwaway `CARGO_HOME`, no network).
    #[test]
    fn git_dependency() {
        let dir = scratch_dir("git");
        let repo = dir.join("dep_repo");
        write(
            &repo.join("Cargo.toml"),
            "[workspace]\nmembers = [\"dep_api\"]\n\n[workspace.package]\nversion = \"0.3.0\"\n",
        );
        write_dep_api(&repo.join("dep_api"), "{ workspace = true }");
        let git = |args: &[&str]| {
            run(Command::new("git")
                .args(["-c", "user.name=t", "-c", "user.email=t@t", "-c"])
                .args(["commit.gpgsign=false", "-c", "init.defaultBranch=main"])
                .args(args)
                .current_dir(&repo)
                .env("GIT_CONFIG_GLOBAL", "/dev/null")
                .env("GIT_CONFIG_NOSYSTEM", "1"))
        };
        git(&["init", "-q"]);
        git(&["add", "."]);
        git(&["commit", "-q", "-m", "dep_api"]);

        let api = dir.join("api");
        let url = format!("file://{}", repo.display());
        write_api_crate(&api, &format!("{{ git = \"{url}\" }}"));
        let cargo_home = dir.join("cargo_home");
        let cargo = std::env::var("CARGO").unwrap_or_else(|_| "cargo".into());
        let err = load_with_cargo_home(&api, &cargo_home).unwrap_err();
        assert!(format!("{err:#}").contains("no Cargo.lock"), "{err:#}");
        for args in [["generate-lockfile", "-q"], ["fetch", "-q"]] {
            run(Command::new(&cargo)
                .args(args)
                .current_dir(&api)
                .env("CARGO_HOME", &cargo_home)
                .env("CARGO_NET_GIT_FETCH_WITH_CLI", "false"));
        }

        let bundle = load_with_cargo_home(&api, &cargo_home).unwrap();
        assert_eq!(
            crate_names(&bundle),
            [("api".into(), 1), ("dep_api".into(), 3)]
        );
        fs::remove_dir_all(&dir).unwrap();
    }

    /// A crate walked in its git checkout from a workspace that depends on it (the evolution checker over a ww_base
    /// crate) resolves its own dependencies by that workspace's `Cargo.lock`, not by the one in its checkout, which
    /// pins a commit Cargo never fetched; walked standalone, by its own. Real `cargo fetch`es of local repositories.
    #[test]
    fn git_checkout_walked_with_the_workspace_lock() {
        let dir = scratch_dir("workspace_lock");
        let git = |repo: &Path, args: &[&str]| {
            run(Command::new("git")
                .args(["-c", "user.name=t", "-c", "user.email=t@t", "-c"])
                .args(["commit.gpgsign=false", "-c", "init.defaultBranch=main"])
                .args(args)
                .current_dir(repo)
                .env("GIT_CONFIG_GLOBAL", "/dev/null")
                .env("GIT_CONFIG_NOSYSTEM", "1"))
        };
        let cargo = std::env::var("CARGO").unwrap_or_else(|_| "cargo".into());
        let cargo_in = |dir: &Path, home: &Path, args: &[&str]| {
            run(Command::new(&cargo)
                .args(args)
                .current_dir(dir)
                .env("CARGO_HOME", home)
                .env("CARGO_NET_GIT_FETCH_WITH_CLI", "false"))
        };
        let dep_repo = dir.join("dep_repo");
        let commit_dep = |version: &str| {
            write_dep_api(&dep_repo, &format!("\"{version}\"\n\n[workspace]"));
            git(&dep_repo, &["add", "."]);
            git(&dep_repo, &["commit", "-q", "-m", version]);
        };
        git(&dir, &["init", "-q", "dep_repo"]);
        commit_dep("0.1.0");
        let dep_url = format!("file://{}", dep_repo.display());

        // the API's repository locks dep_api 0.1.0, fetched only into a CARGO_HOME of its own
        let api_repo = dir.join("api_repo");
        write_api_crate(&api_repo, &format!("{{ git = \"{dep_url}\" }}"));
        cargo_in(
            &api_repo,
            &dir.join("api_home"),
            &["generate-lockfile", "-q"],
        );
        git(&api_repo, &["init", "-q"]);
        git(&api_repo, &["add", "."]);
        git(&api_repo, &["commit", "-q", "-m", "api"]);
        let own_lock = fs::read_to_string(api_repo.join("Cargo.lock")).unwrap();
        let own_rev = own_lock
            .lines()
            .find_map(|line| line.strip_prefix("source = \"git+")?.split('#').nth(1))
            .unwrap()
            .trim_end_matches('"')
            .to_owned();

        // the workspace at hand takes the API by git and locks dep_api 0.2.0
        commit_dep("0.2.0");
        let workspace = dir.join("workspace");
        write(
            &workspace.join("Cargo.toml"),
            &format!(
                "[package]\nname = \"host\"\nversion = \"0.1.0\"\nedition = \"2024\"\n\n[workspace]\n\n\
                 [dependencies]\napi = {{ git = \"file://{}\" }}\n",
                api_repo.display()
            ),
        );
        write(&workspace.join("src/lib.rs"), "");
        let cargo_home = dir.join("cargo_home");
        cargo_in(&workspace, &cargo_home, &["generate-lockfile", "-q"]);
        cargo_in(&workspace, &cargo_home, &["fetch", "-q"]);
        let api_checkouts: Vec<PathBuf> = fs::read_dir(cargo_home.join("git/checkouts"))
            .unwrap()
            .map(|e| e.unwrap().path())
            .filter(|p| {
                p.file_name()
                    .unwrap()
                    .to_string_lossy()
                    .starts_with("api_repo-")
            })
            .flat_map(|repo| fs::read_dir(repo).unwrap().map(|e| e.unwrap().path()))
            .collect();
        let [api] = &api_checkouts[..] else {
            panic!("one checkout of api_repo: {api_checkouts:?}");
        };

        let bundle = load_in_workspace(api, &cargo_home, Some(&workspace)).unwrap();
        assert_eq!(
            crate_names(&bundle),
            [("api".into(), 1), ("dep_api".into(), 2)]
        );
        // a workspace that doesn't pin the checkout leaves it to its own lock
        let err = load_in_workspace(api, &cargo_home, Some(&dir)).unwrap_err();
        let err = format!("{err:#}");
        assert!(
            err.contains("no checkout of") && err.contains(&own_rev),
            "{err}"
        );
        fs::remove_dir_all(&dir).unwrap();
    }

    /// `name = "version"`: the exact version Cargo.lock pins, from `registry/src/<index>/`; a clear error when it
    /// hasn't been fetched.
    #[test]
    fn registry_dependency() {
        let dir = scratch_dir("registry");
        let api = dir.join("api");
        write_api_crate(&api, "\"1.2\"");
        let crates_io = "registry+https://github.com/rust-lang/crates.io-index";
        // another package uses an older dep_api, so the name alone doesn't say which one
        write(
            &api.join("Cargo.lock"),
            &format!(
                "version = 4\n\n\
                 [[package]]\nname = \"api\"\nversion = \"0.1.0\"\ndependencies = [\"dep_api 1.2.3\", \"other\"]\n\n\
                 [[package]]\nname = \"dep_api\"\nversion = \"0.9.0\"\nsource = \"{crates_io}\"\n\n\
                 [[package]]\nname = \"dep_api\"\nversion = \"1.2.3\"\nsource = \"{crates_io}\"\n\n\
                 [[package]]\nname = \"other\"\nversion = \"1.0.0\"\nsource = \"{crates_io}\"\n\
                 dependencies = [\"dep_api 0.9.0\"]\n"
            ),
        );
        let cargo_home = dir.join("cargo_home");
        let index = cargo_home.join("registry/src/index.crates.io-1949cf8c6b5b557f");
        write_dep_api(&index.join("dep_api-0.9.0"), "\"0.9.0\"");

        let err = load_with_cargo_home(&api, &cargo_home).unwrap_err();
        let err = format!("{err:#}");
        assert!(
            err.contains("dep_api 1.2.3 not found") && err.contains("cargo fetch"),
            "{err}"
        );

        write_dep_api(&index.join("dep_api-1.2.3"), "\"1.2.3\"");
        let bundle = load_with_cargo_home(&api, &cargo_home).unwrap();
        assert_eq!(
            crate_names(&bundle),
            [("api".into(), 1), ("dep_api".into(), 2)]
        );
        fs::remove_dir_all(&dir).unwrap();
    }

    /// A host depending on two versions of one API crate under other names (EVO-28): code generated for each names
    /// the API's crate by the dependency it was loaded from, not by the package name both share.
    #[test]
    fn two_versions_of_one_crate_under_other_names() {
        let dir = scratch_dir("two_versions");
        for (folder, version) in [("w1", "1.2.0"), ("w2", "2.1.0")] {
            write(
                &dir.join(folder).join("Cargo.toml"),
                &format!(
                    "[package]\nname = \"api\"\nversion = \"{version}\"\nedition = \"2024\"\n"
                ),
            );
            write(
                &dir.join(folder).join("src/lib.rs"),
                "#[ww_api_root] #[effect(edit)]\npub trait Api {\n    fn get() -> u8;\n}\n",
            );
        }
        write(
            &dir.join("host/Cargo.toml"),
            "[package]\nname = \"host\"\nversion = \"0.1.0\"\nedition = \"2024\"\n\n[workspace]\n\n\
             [dependencies]\napi_w1 = { path = \"../w1\", package = \"api\" }\n\
             api_w2 = { path = \"../w2\", package = \"api\" }\n",
        );
        let current = ManifestContext::load(&dir.join("host")).unwrap();
        for key in ["api_w1", "api_w2"] {
            let mut scratch = Scratch::default();
            let (api, features) = current
                .load_dependent_manifest(key, &current.default_features(), &mut scratch)
                .unwrap();
            let bundle = load_inner(api, features, None, &mut scratch).unwrap();
            let paths = CratePaths::find(&current, key, &bundle, &scratch);
            assert_eq!(paths.get("api"), Some(&[key.to_string()][..]), "{key}");
        }
        fs::remove_dir_all(&dir).unwrap();
    }

    /// A crate that isn't a ww API crate (no `wire_weaver`, no `#[ww_trait]`), re-exported by the API crate: its
    /// types are walked like any other, and code generated in a crate depending only on the API crate names them
    /// through the re-export (API-60).
    #[test]
    fn standalone_crate_through_a_reexport() {
        let dir = scratch_dir("standalone");
        write(
            &dir.join("units/Cargo.toml"),
            "[package]\nname = \"units\"\nversion = \"0.2.0\"\nedition = \"2024\"\n",
        );
        write(
            &dir.join("units/src/lib.rs"),
            "pub mod scale {\n    #[derive_shrink_wrap(sized)]\n    pub struct Milli { pub raw: i32 }\n}\n",
        );
        write(
            &dir.join("api/Cargo.toml"),
            "[package]\nname = \"api\"\nversion = \"0.1.0\"\nedition = \"2024\"\n\n\
             [dependencies]\nunits_core = { path = \"../units\", package = \"units\" }\n",
        );
        write(
            &dir.join("api/src/lib.rs"),
            "pub use units_core as units;\n#[ww_api_root] #[effect(edit)]\npub trait Api {\n    fn get() -> units::scale::Milli;\n}\n",
        );
        write(
            &dir.join("server/Cargo.toml"),
            "[package]\nname = \"server\"\nversion = \"0.1.0\"\nedition = \"2024\"\n\n\
             [workspace]\n\n[dependencies]\napi = { path = \"../api\" }\n",
        );
        let current = ManifestContext::load(&dir.join("server")).unwrap();
        let mut scratch = Scratch::default();
        let (api, features) = current
            .load_dependent_manifest("api", &current.default_features(), &mut scratch)
            .unwrap();
        let bundle = load_inner(api, features, None, &mut scratch).unwrap();
        assert_eq!(
            crate_names(&bundle),
            [("api".into(), 1), ("units".into(), 2)]
        );
        let paths = CratePaths::find(&current, "api", &bundle, &scratch);
        assert_eq!(
            paths.get("units"),
            Some(&["api".to_string(), "units".to_string()][..])
        );
        assert_eq!(paths.get("api"), None);
        fs::remove_dir_all(&dir).unwrap();
    }

    /// Code generated in the API crate itself (`ww_codegen!(crate :: Api, local_trait = ..)`, CLT-57) names a crate
    /// it reaches only through a dependency's root re-export by that path, as `exact_units` through `ww_si`.
    #[test]
    fn own_crate_names_a_crate_through_a_reexport() {
        let dir = scratch_dir("own_reexport");
        write(
            &dir.join("units/Cargo.toml"),
            "[package]\nname = \"units\"\nversion = \"0.2.0\"\nedition = \"2024\"\n",
        );
        write(
            &dir.join("units/src/lib.rs"),
            "pub mod scale {\n    #[derive_shrink_wrap(sized)]\n    pub struct Milli { pub raw: i32 }\n}\n",
        );
        write(
            &dir.join("si/Cargo.toml"),
            "[package]\nname = \"si\"\nversion = \"0.1.0\"\nedition = \"2024\"\n\n\
             [dependencies]\nunits = { path = \"../units\" }\n",
        );
        write(&dir.join("si/src/lib.rs"), "pub use units;\n");
        write(
            &dir.join("api/Cargo.toml"),
            "[package]\nname = \"api\"\nversion = \"0.1.0\"\nedition = \"2024\"\n\n\
             [workspace]\n\n[dependencies]\nsi = { path = \"../si\" }\n",
        );
        write(
            &dir.join("api/src/lib.rs"),
            "#[ww_api_root] #[effect(edit)]\npub trait Api {\n    fn get() -> si::units::scale::Milli;\n}\n",
        );
        let (_, paths) = load_own_with_paths_walked(&dir.join("api"), None).unwrap();
        assert_eq!(
            paths.get("units"),
            Some(&["si".to_string(), "units".to_string()][..])
        );
        assert_eq!(paths.get("api"), Some(&["crate".to_string()][..]));
        fs::remove_dir_all(&dir).unwrap();
    }

    /// Code generated in a library names only crates its normal dependencies lead to, as only they are linked into
    /// its normal build: a normal dependency's re-export wins over a dev-dependency's own name, and a crate only a
    /// dev-dependency leads to is not nameable, so codegen takes an alias. It keeps a path through the
    /// dev-dependencies for tests, where nothing else names it.
    #[test]
    fn dev_dependencies_name_only_what_normal_ones_dont() {
        let dir = scratch_dir("dev_deps");
        write_crate(
            &dir,
            "units",
            "",
            "#[derive_shrink_wrap(sized)]\npub struct Milli { pub raw: i32 }\n",
        );
        write_crate(
            &dir,
            "si",
            "[dependencies]\nunits = { path = \"../units\" }\n",
            "pub use units;\n",
        );
        write_crate(
            &dir,
            "types",
            "[dependencies]\nsi = { path = \"../si\" }\n",
            "pub use si;\npub type Volts = si::units::Milli;\n",
        );
        let lib_rs =
            "#[ww_api_root] #[effect(edit)]\npub trait Api {\n    fn get() -> types::Volts;\n}\n";
        // `types` re-exports `si`: the library names `units` through it, never through the dev-dependency `si`
        write_crate(
            &dir,
            "api",
            "[workspace]\n\n[dependencies]\ntypes = { path = \"../types\" }\n\n\
             [dev-dependencies]\nsi = { path = \"../si\" }\n",
            lib_rs,
        );
        let (_, paths) = load_own_with_paths_walked(&dir.join("api"), None).unwrap();
        assert_eq!(
            paths.get("units").map(|p| p.join("::")).as_deref(),
            Some("types::si::units")
        );
        assert!(paths.nameable("si") && paths.nameable("units"));

        // `types` re-exports nothing: only the dev-dependency `si` leads to `units`
        write_crate(
            &dir,
            "types",
            "[dependencies]\nsi = { path = \"../si\" }\n",
            "pub type Volts = si::units::Milli;\n",
        );
        let (_, paths) = load_own_with_paths_walked(&dir.join("api"), None).unwrap();
        assert!(paths.nameable("types") && paths.nameable("api"));
        assert!(!paths.nameable("si") && !paths.nameable("units"));
        assert_eq!(
            paths.get("units").map(|p| p.join("::")).as_deref(),
            Some("si::units")
        );
        assert_eq!(
            paths
                .aliases()
                .iter()
                .map(|alias| format!("{}::{}", alias.crate_name, alias.path.join("::")))
                .collect::<Vec<_>>(),
            ["types::Volts"]
        );
        fs::remove_dir_all(&dir).unwrap();
    }

    /// Crate `name` in `dir/name`, with `extra` after its `[package]` table (`[features]`, `[dependencies]`, ..).
    fn write_crate(dir: &Path, name: &str, extra: &str, lib_rs: &str) {
        write(
            &dir.join(name).join("Cargo.toml"),
            &format!(
                "[package]\nname = \"{name}\"\nversion = \"0.1.0\"\nedition = \"2024\"\n\n{extra}"
            ),
        );
        write(&dir.join(name).join("src/lib.rs"), lib_rs);
    }

    /// `units`, not a ww API crate: `Milli` is a shrink_wrap type with feature `sw`, and documented as such with
    /// feature `extra`.
    fn write_gated_units(dir: &Path) {
        write_crate(
            dir,
            "units",
            "[features]\nsw = []\nextra = []\n",
            "#[cfg_attr(feature = \"sw\", derive_shrink_wrap(sized))]\n\
             #[cfg_attr(feature = \"extra\", doc = \"with extra\")]\n\
             pub struct Milli { pub raw: i32 }\n",
        );
    }

    /// Crate `api` in `dir` with `extra` after its `[package]` table, its API returning `Milli`.
    fn write_milli_api(dir: &Path, extra: &str) {
        write_crate(
            dir,
            "api",
            extra,
            "#[ww_api_root] #[effect(edit)]\npub trait Api {\n    fn get() -> units::Milli;\n}\n",
        );
    }

    fn load_api(api: &Path) -> Result<ApiBundleOwned> {
        let mut scratch = Scratch::default();
        let manifest = ManifestContext::load(api)?;
        let features = manifest.default_features();
        load_inner(manifest, features, None, &mut scratch)
    }

    /// `ww api scaffold`'s paths: a crate the API crate depends on keeps its own name, any other is named through
    /// a re-export, the item itself where one names it (`ww_si::Fixed`), also by a crate only a dependency uses.
    #[test]
    fn scaffold_paths_go_through_reexports() {
        let dir = scratch_dir("scaffold_paths");
        write_crate(
            &dir,
            "units",
            "",
            "pub mod si {\n    #[derive_shrink_wrap]\n    pub struct Metre { pub v: u8 }\n}\n\
             #[derive_shrink_wrap]\npub struct Fixed { pub v: u8 }\n\
             #[derive_shrink_wrap]\npub struct Point { pub v: u8 }\n\
             #[derive_shrink_wrap]\npub struct Other { pub v: u8 }\n",
        );
        write_crate(
            &dir,
            "facade",
            "[dependencies]\nunits = { path = \"../units\" }\n",
            "pub use units;\npub use units::{Fixed, Point as Spot, si};\n",
        );
        let lib_rs = "#[ww_api_root] #[effect(edit)]\npub trait Api {\n    \
                      fn all(m: facade::si::Metre, f: facade::Fixed, p: facade::Spot, o: facade::units::Other);\n}\n";
        write_crate(
            &dir,
            "api",
            "[workspace]\n\n[dependencies]\nfacade = { path = \"../facade\" }\n",
            lib_rs,
        );
        let (_, _, _, paths) = load_with_hints_walked(&dir.join("api"), None).unwrap();
        let item = |name| paths.item("units", name).map(|p| p.join("::"));
        assert_eq!(item("Fixed").as_deref(), Some("facade::Fixed"));
        assert_eq!(item("Point").as_deref(), Some("facade::Spot"));
        assert_eq!(item("si").as_deref(), Some("facade::si"));
        assert_eq!(item("Other"), None);
        assert_eq!(
            paths.get("units").map(|p| p.join("::")).as_deref(),
            Some("facade::units")
        );
        assert_eq!(paths.get("facade"), None);

        // the API crate names `units` itself: its own name stays
        write_crate(
            &dir,
            "api",
            "[workspace]\n\n[dependencies]\nfacade = { path = \"../facade\" }\nunits = { path = \"../units\" }\n",
            lib_rs,
        );
        let (_, _, _, paths) = load_with_hints_walked(&dir.join("api"), None).unwrap();
        assert_eq!(paths.item("units", "Fixed"), None);
        assert_eq!(paths.get("units"), None);

        // only a dependency's trait uses `facade`
        write_crate(
            &dir,
            "traits",
            "[dependencies]\nfacade = { path = \"../facade\" }\n",
            "#[ww_trait] #[effect(edit)]\npub trait Level {\n    fn get() -> facade::Fixed;\n}\n",
        );
        write_crate(
            &dir,
            "api",
            "[workspace]\n\n[dependencies]\ntraits = { path = \"../traits\" }\n",
            "#[ww_api_root] #[effect(edit)]\npub trait Api {\n    ww_impl!(level: traits::Level);\n}\n",
        );
        let (_, _, _, paths) = load_with_hints_walked(&dir.join("api"), None).unwrap();
        assert_eq!(
            paths
                .item("units", "Fixed")
                .map(|p| p.join("::"))
                .as_deref(),
            Some("facade::Fixed")
        );
        fs::remove_dir_all(&dir).unwrap();
    }

    /// A type reached through a glob import of a module that itself globs another crate's module is found
    /// (API-68): a server's `use wire_weaver::prelude::*` sees `CommonError` through `wire_weaver::prelude`'s
    /// `pub use ww_api::prelude::*`. Here `api` globs `hub::prelude`, which globs `base::prelude`, which names
    /// `Shared`; `api` doesn't depend on `base`.
    #[test]
    fn a_glob_into_a_module_that_globs_another_crate() {
        let dir = scratch_dir("glob_through_glob");
        write_crate(
            &dir,
            "base",
            "",
            "pub mod prelude {
    pub use crate::Shared;
}
             #[derive_shrink_wrap]
pub struct Shared { pub id: u8 }
",
        );
        write_crate(
            &dir,
            "hub",
            "[dependencies]
base = { path = \"../base\" }
",
            "pub mod prelude {
    pub use base::prelude::*;
}
",
        );
        write_crate(
            &dir,
            "api",
            "[workspace]

[dependencies]
hub = { path = \"../hub\" }
",
            "use hub::prelude::*;
#[ww_api_root]
#[effect(edit)]
pub trait Api {
    fn get() -> Shared;
}
",
        );
        let bundle = load_api(&dir.join("api")).unwrap();
        assert_eq!(
            crate_names(&bundle),
            [("api".into(), 1), ("base".into(), 1)]
        );
        fs::remove_dir_all(&dir).unwrap();
    }

    /// The features of a crate that isn't a ww API crate come from its dependents' entries (API-60): `Milli` is
    /// `sized` with `sw`, and without it a plain type (as unit markers are), so `Unsized`.
    #[test]
    fn features_from_the_dependency_entry() {
        let dir = scratch_dir("features_entry");
        write_gated_units(&dir);
        write_milli_api(
            &dir,
            "[workspace]\n\n[dependencies]\nunits = { path = \"../units\", features = [\"sw\"] }\n",
        );
        let bundle = load_api(&dir.join("api")).unwrap();
        assert_eq!(
            crate_names(&bundle),
            [("api".into(), 1), ("units".into(), 1)]
        );
        let debug = format!("{bundle:?}");
        assert!(debug.contains("size: Sized"), "{debug}");
        assert!(!debug.contains("with extra"));

        write_milli_api(
            &dir,
            "[workspace]\n\n[dependencies]\nunits = { path = \"../units\" }\n",
        );
        let debug = format!("{:?}", load_api(&dir.join("api")).unwrap());
        assert!(debug.contains("size: Unsized"), "{debug}");
        fs::remove_dir_all(&dir).unwrap();
    }

    /// UNIT-7: a marker is known by its crate and ident, so two `Rpm` markers in two modules of one crate are
    /// refused, naming both.
    #[test]
    fn two_markers_with_one_ident_are_refused() {
        let dir = scratch_dir("duplicate_marker");
        write_crate(
            &dir,
            "api",
            "[workspace]\n",
            "pub mod a {\n    exact_units::unit! { pub struct Rpm = \"rpm\", [rad 1, s -1], Exact(1 / 30, pi 1); }\n}\n\
             pub mod b {\n    exact_units::unit! { pub struct Rpm = \"r/min\", [rad 1, s -1], Exact(1 / 30, pi 1); }\n}\n\
             #[ww_api_root]
             #[effect(edit)]\npub trait Api {\n    fn a() -> a::Rpm;\n    fn b() -> b::Rpm;\n}\n",
        );
        let err = format!("{:#}", load_api(&dir.join("api")).unwrap_err());
        assert!(
            err.contains("api::a::Rpm and api::b::Rpm") && err.contains("named Rpm"),
            "{err}"
        );
        fs::remove_dir_all(&dir).unwrap();
    }

    /// UNIT-7: a unit marker's definition carries its identity, the crate as Rust names it and the ident; a model
    /// with two different definitions under one identity is refused.
    #[test]
    fn a_marker_id_has_one_definition() {
        let dir = scratch_dir("marker_id");
        write_crate(
            &dir,
            "my-api",
            "[workspace]\n",
            "pub mod speed {\n    exact_units::unit! { pub struct Rpm = \"rpm\", [rad 1, s -1], Exact(1 / 30, pi 1); }\n}\n\
             #[ww_api_root]
             #[effect(edit)]\npub trait Api {\n    fn rpm() -> speed::Rpm;\n}\n",
        );
        let mut bundle = load_api(&dir.join("my-api")).unwrap();
        let rpm = bundle
            .types
            .iter()
            .find_map(|t| match t {
                TypeLocationOwned::InLine {
                    ty: TypeOwned::Struct(s),
                    ..
                } if s.ident == "Rpm" => Some(s.clone()),
                _ => None,
            })
            .unwrap();
        let Some(ww_self::MarkerDefOwned::Unit(def)) = rpm.marker() else {
            panic!("{rpm:?}")
        };
        assert_eq!(def.id.as_id().to_string(), "my_api::Rpm");
        ww_self::units::check_marker_ids(&bundle).unwrap();
        // the same identity, another symbol: another crate version's `Rpm`
        let mut other = rpm.clone();
        let Some(ww_self::MarkerDefOwned::Unit(def)) =
            other.extra.as_mut().and_then(|e| e.marker.as_mut())
        else {
            panic!()
        };
        def.names.symbol = "r/min".into();
        bundle.types.push(TypeLocationOwned::InLine {
            ty: TypeOwned::Struct(other),
            crate_idx: rpm.crate_idx,
        });
        let err = ww_self::units::check_marker_ids(&bundle)
            .unwrap_err()
            .to_string();
        assert!(err.contains("my_api::Rpm has two definitions"), "{err}");
        fs::remove_dir_all(&dir).unwrap();
    }

    /// `units/sw` in the API crate's own `[features]`, on through its default features.
    #[test]
    fn features_through_dep_slash_feature() {
        let dir = scratch_dir("features_slash");
        write_gated_units(&dir);
        write_milli_api(
            &dir,
            "[workspace]\n\n[features]\ndefault = [\"wire\"]\nwire = [\"units/sw\", \"units?/extra\"]\n\n\
             [dependencies]\nunits = { path = \"../units\" }\n",
        );
        let bundle = load_api(&dir.join("api")).unwrap();
        assert!(format!("{bundle:?}").contains("with extra"));
        fs::remove_dir_all(&dir).unwrap();
    }

    /// `units = { workspace = true, features = [..] }`: the workspace entry's features and the member's own.
    #[test]
    fn features_of_a_workspace_dependency() {
        let dir = scratch_dir("features_workspace");
        write(
            &dir.join("Cargo.toml"),
            "[workspace]\nmembers = [\"api\", \"units\"]\n\n\
             [workspace.dependencies]\nunits = { path = \"units\", features = [\"sw\"] }\n",
        );
        write_gated_units(&dir);
        write_milli_api(
            &dir,
            "[dependencies]\nunits = { workspace = true, features = [\"extra\"] }\n",
        );
        let bundle = load_api(&dir.join("api")).unwrap();
        assert!(format!("{bundle:?}").contains("with extra"));
        fs::remove_dir_all(&dir).unwrap();
    }

    /// `units` is reached from the API crate with `sw` and from `mid` (not a ww API crate either) with `extra` too:
    /// built once with both, as Cargo does, `Milli` is documented in either order the walker reaches them in.
    #[test]
    fn features_unified_across_dependents() {
        for (first, second) in [("units::Milli", "mid::Wrap"), ("mid::Wrap", "units::Milli")] {
            let dir = scratch_dir("features_unified");
            write_gated_units(&dir);
            write_crate(
                &dir,
                "mid",
                "[dependencies]\nunits = { path = \"../units\", features = [\"sw\", \"extra\"] }\n",
                "#[derive_shrink_wrap]\npub struct Wrap { pub m: units::Milli }\n",
            );
            write_crate(
                &dir,
                "api",
                "[workspace]\n\n[dependencies]\nunits = { path = \"../units\", features = [\"sw\"] }\n\
                 mid = { path = \"../mid\" }\n",
                &format!(
                    "#[ww_api_root] #[effect(edit)]\npub trait Api {{\n    fn first() -> {first};\n    fn second() -> {second};\n}}\n"
                ),
            );
            let bundle = load_api(&dir.join("api")).unwrap();
            let debug = format!("{bundle:?}");
            assert_eq!(
                debug.matches("ident: \"Milli\"").count(),
                1,
                "{first} first: {debug}"
            );
            assert_eq!(
                debug.matches("with extra").count(),
                1,
                "{first} first: {debug}"
            );
            fs::remove_dir_all(&dir).unwrap();
        }
    }

    /// An API crate Cargo fetched itself (`#[ww_trait]` of a dependency): its registry dependencies are the newest
    /// matching versions Cargo has, the publisher's `Cargo.lock` next to it pins what this build may not use.
    #[test]
    fn registry_dependency_of_a_fetched_crate() {
        let dir = scratch_dir("fetched");
        let cargo_home = dir.join("cargo_home");
        let index = cargo_home.join("registry/src/index.crates.io-1949cf8c6b5b557f");
        let api = index.join("api-0.1.0");
        write_api_crate(&api, "\"1.2\"");
        write(
            &api.join("Cargo.lock"),
            "version = 4\n\n[[package]]\nname = \"api\"\nversion = \"0.1.0\"\ndependencies = [\"dep_api\"]\n\n\
             [[package]]\nname = \"dep_api\"\nversion = \"1.2.0\"\n\
             source = \"registry+https://github.com/rust-lang/crates.io-index\"\n",
        );
        for version in ["1.2.3", "1.4.0", "2.0.0"] {
            write_dep_api(
                &index.join(format!("dep_api-{version}")),
                &format!("\"{version}\""),
            );
        }
        let bundle = load_with_cargo_home(&api, &cargo_home).unwrap();
        assert_eq!(
            crate_names(&bundle),
            [("api".into(), 1), ("dep_api".into(), 4)]
        );
        fs::remove_dir_all(&dir).unwrap();
    }

    /// A module file is parsed when something looks into it: one with a syntax error that no type lives in and no
    /// `pub use` goes through is never read as a tree, while one a type is found in refuses the load.
    #[test]
    fn module_parsed_when_needed() {
        let dir = scratch_dir("lazy_module");
        write(
            &dir.join("Cargo.toml"),
            "[package]\nname = \"lazy_api\"\nversion = \"0.1.0\"\nedition = \"2024\"\npublish = false\n",
        );
        let lib_rs = |ty_module: &str| {
            write(
                &dir.join("src/lib.rs"),
                &format!(
                    "mod unused;\nmod used;\npub use used::Value;\n\
                     #[ww_trait]
                     #[effect(edit)] pub trait Api {{ fn get() -> {ty_module}; }}\n"
                ),
            );
        };
        write(&dir.join("src/unused.rs"), "pub fn broken( {");
        write(
            &dir.join("src/used.rs"),
            "#[derive_shrink_wrap] pub struct Value(u8);\n",
        );
        lib_rs("Value");
        let bundle = load(&dir, Some("Api".into()), true).unwrap();
        assert_eq!(bundle.root.items.len(), 1);

        write(
            &dir.join("src/used.rs"),
            "#[derive_shrink_wrap] pub struct Value(u8;\n",
        );
        let err = load(&dir, Some("Api".into()), true).unwrap_err();
        assert!(format!("{err:#}").contains("used.rs"), "{err:#}");
        fs::remove_dir_all(&dir).unwrap();
    }

    /// The scan that decides a module file needs no parse misses no spelling of a public re-export.
    #[test]
    fn pub_reexport_spellings() {
        for yes in [
            "pub use a::B;",
            "pub  use a::B;",
            "pub\nuse a::B;",
            "pub\t\n  use a::*;",
            "pub /* why */ use a::B;",
            "pub // why\n use a::B;",
            "pub extern crate x;",
            "pub  extern  crate x as y;",
            "struct S; pub use a::B;",
        ] {
            assert!(mentions_pub_reexport(yes), "{yes:?}");
        }
        for no in [
            "",
            "pub struct S;",
            "pub fn user() {}",
            "pub useful: u8,",
            "use a::B;",
            "pub(crate) use a::B;",
            "pub externally: u8,",
        ] {
            assert!(!mentions_pub_reexport(no), "{no:?}");
        }
    }

    /// A re-export spelled `pub\nuse` in a module file is followed like any other.
    #[test]
    fn reexport_spelled_oddly_is_followed() {
        let dir = scratch_dir("odd_reexport");
        write(
            &dir.join("Cargo.toml"),
            "[package]\nname = \"odd_api\"\nversion = \"0.1.0\"\nedition = \"2024\"\npublish = false\n",
        );
        write(
            &dir.join("src/lib.rs"),
            "mod outer;\n#[ww_trait] #[effect(edit)] pub trait Api { fn get() -> Value; }\npub use outer::Value;\n",
        );
        write(
            &dir.join("src/outer.rs"),
            "mod inner;\npub\n  /* odd */ use inner::Value;\n",
        );
        write(
            &dir.join("src/outer/inner.rs"),
            "#[derive_shrink_wrap] pub struct Value(u8);\n",
        );
        let bundle = load(&dir, Some("Api".into()), true).unwrap();
        assert_eq!(bundle.root.items.len(), 1);
        fs::remove_dir_all(&dir).unwrap();
    }
}
