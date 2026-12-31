//! Every public `#[ww_trait]` / `#[ww_api_root]` of the framework crates that define traits for every device
//! (`ww_client_server`, `ww_timebase`) has an id in ww_base's `ww_global/wire_weaver_gid.json` (or is listed in its
//! `no_id`), and every trait entry naming a crate of this repository (framework crates and test fixtures alike)
//! names a public trait that exists (or is retired). The standard library's traits are checked in the ww_stdlib
//! repository.

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};
use ww_global::{ENTRIES, EntryKind, NO_ID};

fn rs_files(dir: &Path, out: &mut Vec<PathBuf>) {
    for entry in std::fs::read_dir(dir).unwrap() {
        let path = entry.unwrap().path();
        if path.is_dir() {
            rs_files(&path, out);
        } else if path.extension().is_some_and(|e| e == "rs") {
            out.push(path);
        }
    }
}

fn is_ww_trait(attr: &syn::Attribute) -> bool {
    attr.path()
        .segments
        .last()
        .is_some_and(|s| s.ident == "ww_trait" || s.ident == "ww_api_root")
}

fn traits_in(items: &[syn::Item], crate_name: &str, out: &mut BTreeSet<String>) {
    for item in items {
        match item {
            syn::Item::Trait(t)
                if matches!(t.vis, syn::Visibility::Public(_))
                    && t.attrs.iter().any(is_ww_trait) =>
            {
                out.insert(format!("{crate_name}::{}", t.ident));
            }
            syn::Item::Mod(m) => {
                if let Some((_, items)) = &m.content {
                    traits_in(items, crate_name, out);
                }
            }
            _ => {}
        }
    }
}

/// `crate::Trait` of every public API trait of the crate in `dir`, and the crate's name.
fn crate_traits(dir: &Path) -> (String, BTreeSet<String>) {
    let crate_name = package_name(dir).unwrap_or_else(|| panic!("{}: no package", dir.display()));
    let mut traits = BTreeSet::new();
    let mut files = vec![];
    rs_files(&dir.join("src"), &mut files);
    for file in files {
        let src = std::fs::read_to_string(&file).unwrap();
        let file = syn::parse_file(&src).unwrap_or_else(|e| panic!("{}: {e}", file.display()));
        traits_in(&file.items, &crate_name, &mut traits);
    }
    (crate_name, traits)
}

/// The package name of `dir/Cargo.toml` as Rust spells it (`-` as `_`), None for a virtual manifest or none.
fn package_name(dir: &Path) -> Option<String> {
    let manifest = std::fs::read_to_string(dir.join("Cargo.toml")).ok()?;
    let manifest: toml::Table = manifest.parse().unwrap();
    let name = manifest.get("package")?.get("name")?.as_str()?;
    Some(name.replace('-', "_"))
}

fn repository_root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../..")
}

/// Every package of this repository by name, the separate workspaces (`mcu/`, `examples_mcu/*`, ...) included. Not a
/// `*_stand_in`: an empty crate under the name of another repository's (`ww_indication`).
fn repository_crates(dir: &Path, out: &mut BTreeMap<String, PathBuf>) {
    if let Some(name) = package_name(dir) {
        out.insert(name, dir.to_path_buf());
    }
    for entry in std::fs::read_dir(dir).unwrap() {
        let path = entry.unwrap().path();
        let skip = path.file_name().is_some_and(|n| {
            let n = n.to_string_lossy();
            n.starts_with('.')
                || n == "target"
                || n == "site"
                || n == "node_modules"
                || n.ends_with("_stand_in")
        });
        if path.is_dir() && !skip {
            repository_crates(&path, out);
        }
    }
}

#[test]
fn every_framework_trait_has_an_id() {
    let root = repository_root();
    let (mut traits, mut crates) = (BTreeSet::new(), BTreeSet::new());
    for dir in [
        root.join("crates/protocol/ww_client_server"),
        root.join("crates/protocol/ww_timebase"),
    ] {
        let (crate_name, crate_traits) = crate_traits(&dir);
        traits.extend(crate_traits);
        crates.insert(crate_name);
    }
    assert!(
        traits.contains("ww_timebase::Clock"),
        "ww_timebase::Clock not found, is the walk broken? {traits:?}"
    );
    let mut errors = vec![];
    for name in &traits {
        let (crate_name, trait_name) = name.split_once("::").unwrap();
        if ww_global::trait_id(crate_name, trait_name).is_none() && !NO_ID.contains(&name.as_str())
        {
            errors.push(format!(
                "`{name}` has no id: add it to ww_base's ww_global/wire_weaver_gid.json (see the ranges in its README) or to `no_id`"
            ));
        }
    }
    // the ledger also lists traits of other repositories (the standard library's): only these crates' here
    for name in NO_ID.iter().filter(|name| {
        name.split_once("::")
            .is_some_and(|(c, _)| crates.contains(c))
    }) {
        assert!(
            traits.contains(*name),
            "no_id lists `{name}`, which is not a public ww_trait of its crate"
        );
    }
    assert!(errors.is_empty(), "{}", errors.join("\n"));
}

/// A trait id of a crate in this repository names a public trait of it: a rename keeps the id only with the old
/// name in `aliases`, a removal marks the id `retired` (SRV-61).
#[test]
fn every_registered_trait_of_this_repository_exists() {
    let mut crates = BTreeMap::new();
    repository_crates(&repository_root(), &mut crates);
    assert!(
        crates.contains_key("global_fixture_api"),
        "tests/global_fixture_api not found, is the walk broken?"
    );
    let mut checked = BTreeMap::new();
    let mut errors = vec![];
    for e in ENTRIES
        .iter()
        .filter(|e| e.kind == EntryKind::Trait && e.retired.is_none())
    {
        let (crate_name, _) = e.split();
        let Some(dir) = crates.get(crate_name) else {
            continue;
        };
        let traits = checked
            .entry(crate_name)
            .or_insert_with(|| crate_traits(dir).1);
        if !traits.contains(e.name) {
            errors.push(format!(
                "id {} names `{}`, which is not a public ww_trait of its crate: rename (old name into `aliases`) or mark it `retired`",
                e.id, e.name
            ));
        }
    }
    assert!(
        checked.contains_key("global_boot_api"),
        "no registry entry of this repository checked: {checked:?}"
    );
    assert!(errors.is_empty(), "{}", errors.join("\n"));
}
