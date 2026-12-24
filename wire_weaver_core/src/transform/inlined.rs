//! A bundle with every definition in-line: a crate's, which `ww_api::source_bundle!()` embeds, and one type's, which
//! `ww_api::type_bundle!(..)` embeds.

use super::crate_walker::Scratch;
use super::macro_cache::{MacroLoad, load_in_macro};
use super::snapshot::{load_crate_in, load_root_in, load_type_in, name_described_type};
use anyhow::{Result, anyhow};
use std::path::{Path, PathBuf};
use ww_self::ApiBundleOwned;
use ww_self::inline::inline_skipped;
use ww_snapshots::cargo::CargoSources;
use ww_snapshots::file;
use ww_version::FullVersionOwned;

/// What a bundle with every definition in-line is made of.
#[derive(Clone, Copy, Debug)]
pub(crate) enum Of<'a> {
    /// The whole crate.
    Crate,
    /// One API root of a crate with several: `wire_v2::Thermo`.
    Root(&'a str),
    /// One struct or enum of the crate: `settings::Text`.
    Type(&'a str),
}

/// [load_crate](super::load_crate) of the crate at `crate_path`, or [load_root](super::load_root) of its API root
/// `root`, with the definitions of other crates put back in-line ([ww_self::inline::inline_skipped]) from those
/// crates' source: a bundle a reader decodes with no snapshot at hand.
///
/// Every crate is read where the build pins it. In a proc macro that is the `Cargo.lock` the walk of the crate being
/// compiled finds and checks against what Cargo compiled ([ww_snapshots::rustc]); the crates whose definitions are
/// put back are walked by the same lock, and so are the crates they name when a signature of theirs needs one
/// (`ww_api::mount::MountPresence` holds a `ww_version::FullVersion`). Each of them is walked as for its own
/// snapshot, so the bytes are those of the snapshots that crate would save from the same source.
///
/// An error when a definition can't be put back: its crate isn't one the walk read, or its source has no
/// definition with the signature the bundle names.
pub fn load_crate_inlined(crate_path: &Path, root: Option<&str>) -> Result<ApiBundleOwned> {
    let key = MacroLoad::Inlined {
        crate_path: MacroLoad::path(crate_path),
        root: root.map(str::to_owned),
    };
    load_in_macro(key, || {
        let of = root.map_or(Of::Crate, Of::Root);
        load_inlined_with(crate_path, of, &CargoSources::default)
    })
}

/// The bundle of one struct or enum of the crate at `crate_path`, named by its path from the crate root
/// (`settings::Text`): what [ApiBundleOwned::described_type] reads (EVO-114).
///
/// Only the definitions the type reaches are in, all in-line and with their docs, as [load_crate_inlined] puts them
/// back. The root has no items and no docs, its name is the type's qualified name. `wire` is the crate's wire version.
///
/// An error for a path that names no struct or enum, one with type or const parameters, or a type of another crate.
pub fn load_type_inlined(crate_path: &Path, ty: &str) -> Result<ApiBundleOwned> {
    let key = MacroLoad::InlinedType {
        crate_path: MacroLoad::path(crate_path),
        ty: ty.to_owned(),
    };
    load_in_macro(key, || {
        load_inlined_with(crate_path, Of::Type(ty), &CargoSources::default)
    })
}

/// [load_crate_inlined] with the [CargoSources] `sources` makes for each walk (tests: another `CARGO_HOME`, a
/// rustc build laid out on disk).
pub(crate) fn load_inlined_with(
    crate_path: &Path,
    of: Of<'_>,
    sources: &dyn Fn() -> CargoSources,
) -> Result<ApiBundleOwned> {
    let mut scratch = Scratch::default();
    scratch.sources = sources();
    let (mut bundle, _notes) = match of {
        Of::Crate => load_crate_in(crate_path, &mut scratch)?,
        Of::Root(root) => load_root_in(crate_path, root, &mut scratch)?,
        Of::Type(ty) => load_type_in(crate_path, ty, &mut scratch)?,
    };
    let mut lock = None;
    let mut walked: Vec<ApiBundleOwned> = vec![];
    // directories of the crates the walked crates name, as their walks found them
    let mut dep_dirs: Vec<(FullVersionOwned, PathBuf)> = vec![];
    // the crates the bundle names first, in their order, then those that definitions put back name in turn
    let mut wanted: Vec<FullVersionOwned> = bundle.ext_crates.iter().skip(1).cloned().collect();
    loop {
        for version in wanted {
            if walked
                .iter()
                .any(|b| b.ext_crates.first() == Some(&version))
            {
                continue;
            }
            let dir = scratch.crate_dir(&version).or_else(|| {
                dep_dirs
                    .iter()
                    .find(|(v, _)| *v == version)
                    .map(|(_, dir)| dir.clone())
            });
            let dir = dir.ok_or_else(|| {
                anyhow!(
                    "{} {}: a crate the walk of {} did not read",
                    version.crate_id,
                    file::triplet(&version.version),
                    crate_path.display()
                )
            })?;
            let lock = match &lock {
                Some(lock) => lock,
                None => lock.insert(scratch.sources.lock_path()?),
            };
            let mut dep = Scratch::default();
            dep.sources = sources();
            dep.sources.lock_file = Some(lock.clone());
            let dep_bundle = load_crate_in(&dir, &mut dep)?.0;
            // the crates this one names, found by its own walk: a signature of its definitions may need theirs
            for named in dep_bundle.ext_crates.iter().skip(1) {
                if let Some(dir) = dep.crate_dir(named) {
                    dep_dirs.push((named.clone(), dir));
                }
            }
            walked.push(dep_bundle);
        }
        let resolve =
            |v: &FullVersionOwned| walked.iter().find(|b| b.ext_crates.first() == Some(v));
        let left = inline_skipped(&mut bundle, &resolve);
        if left.is_empty() {
            if let Of::Type(_) = of {
                name_described_type(&mut bundle)?;
            }
            return Ok(bundle);
        }
        // a crate not walked yet, or, for one walked, the crates it names: a definition of a walked crate is left
        // out when its signature needs a definition of a crate it names (`MountPresence` of ww_api, `FullVersion` of
        // ww_version)
        let is_walked =
            |v: &FullVersionOwned| walked.iter().any(|b| b.ext_crates.first() == Some(v));
        wanted = vec![];
        for version in left.iter().filter_map(|n| n.crate_version.as_ref()) {
            let named = match walked
                .iter()
                .find(|b| b.ext_crates.first() == Some(version))
            {
                Some(b) => b.ext_crates.iter().skip(1).collect(),
                None => vec![version],
            };
            for v in named {
                if !is_walked(v) && !wanted.contains(v) {
                    wanted.push(v.clone());
                }
            }
        }
        if wanted.is_empty() {
            let left: Vec<String> = left.iter().map(ToString::to_string).collect();
            return Err(anyhow!(
                "definitions of other crates left out of the bundle of {}:\n  {}",
                crate_path.display(),
                left.join("\n  ")
            ));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::transform::crate_walker::tests::{run, scratch_dir, write};
    use std::fs;
    use std::process::Command;
    use ww_self::{FieldsOwned, TypeLocationOwned, TypeOwned};
    use ww_snapshots::rustc::{BuildScript, LeavesBuildScript, RustcBuild, WALK_INSTEAD};

    fn git(repo: &Path, args: &[&str]) {
        run(Command::new("git")
            .args(["-c", "user.name=t", "-c", "user.email=t@t", "-c"])
            .args(["commit.gpgsign=false", "-c", "init.defaultBranch=main"])
            .args(args)
            .current_dir(repo)
            .env("GIT_CONFIG_GLOBAL", "/dev/null")
            .env("GIT_CONFIG_NOSYSTEM", "1"));
    }

    fn cargo(dir: &Path, home: &Path, args: &[&str]) {
        let cargo = std::env::var("CARGO").unwrap_or_else(|_| "cargo".into());
        run(Command::new(cargo)
            .args(args)
            .current_dir(dir)
            .env("CARGO_HOME", home)
            .env("CARGO_NET_GIT_FETCH_WITH_CLI", "false"));
    }

    /// The one checkout of the repository `repo` in `home`.
    fn checkout(home: &Path, repo: &str) -> PathBuf {
        let found: Vec<PathBuf> = fs::read_dir(home.join("git/checkouts"))
            .unwrap()
            .map(|e| e.unwrap().path())
            .filter(|p| {
                p.file_name()
                    .unwrap()
                    .to_string_lossy()
                    .starts_with(&format!("{repo}-"))
            })
            .flat_map(|repo| fs::read_dir(repo).unwrap().map(|e| e.unwrap().path()))
            .collect();
        let [one] = &found[..] else {
            panic!("one checkout of {repo}: {found:?}");
        };
        one.canonicalize().unwrap()
    }

    /// Field names of the in-line struct `name` of `bundle`.
    fn fields(bundle: &ApiBundleOwned, name: &str) -> Vec<String> {
        bundle
            .types
            .iter()
            .find_map(|t| match t {
                TypeLocationOwned::InLine {
                    ty: TypeOwned::Struct(s),
                    ..
                } if s.ident == name => match &s.fields {
                    FieldsOwned::Named(fields) => {
                        Some(fields.iter().filter_map(|f| f.ident.clone()).collect())
                    }
                    _ => None,
                },
                _ => None,
            })
            .unwrap_or_else(|| panic!("no in-line struct {name}: {:#?}", bundle.types))
    }

    /// `lib_host`, a git dependency of a consumer workspace, embeds a bundle with `dep_api::Info` in-line. Its own
    /// lock pins `dep_api` at a commit Cargo never fetched, the consumer's at a later one with a field more: walked
    /// as rustc compiling `lib_host` for the consumer sees the build (dep-info of the `dep_api` Cargo compiled),
    /// both crates are read at the consumer's commits. Walked by the lock next to it, it fails. Real `cargo fetch`es
    /// of local repositories.
    #[test]
    fn a_dependency_is_put_back_at_the_commit_the_consumer_lock_pins() {
        let dir = scratch_dir("inlined_consumer_lock");
        let dep_repo = dir.join("dep_repo");
        let commit_dep = |version: &str, fields: &str| {
            write(
                &dep_repo.join("Cargo.toml"),
                &format!(
                    "[package]\nname = \"dep_api\"\nversion = \"{version}\"\nedition = \"2024\"\n\n[workspace]\n"
                ),
            );
            write(
                &dep_repo.join("src/lib.rs"),
                &format!("#[derive_shrink_wrap]\npub struct Info {{\n{fields}}}\n"),
            );
            git(&dep_repo, &["add", "."]);
            git(&dep_repo, &["commit", "-q", "-m", version]);
        };
        git(&dir, &["init", "-q", "dep_repo"]);
        commit_dep("0.1.0", "    pub a: u8,\n");

        // lib_host's own lock pins dep_api 0.1.0, fetched only into a CARGO_HOME of its own
        let lib_repo = dir.join("lib_repo");
        write(
            &lib_repo.join("Cargo.toml"),
            &format!(
                "[package]\nname = \"lib_host\"\nversion = \"0.1.0\"\nedition = \"2024\"\n\n[workspace]\n\n\
                 [dependencies]\ndep_api = {{ git = \"file://{}\" }}\n",
                dep_repo.display()
            ),
        );
        write(
            &lib_repo.join("src/lib.rs"),
            "#[derive_shrink_wrap]\npub struct Holder {\n    pub info: dep_api::Info,\n}\n",
        );
        cargo(
            &lib_repo,
            &dir.join("lib_home"),
            &["generate-lockfile", "-q"],
        );
        git(&lib_repo, &["init", "-q"]);
        git(&lib_repo, &["add", "."]);
        git(&lib_repo, &["commit", "-q", "-m", "lib"]);

        // the consumer takes lib_host by git and locks dep_api 0.2.0
        commit_dep("0.2.0", "    pub a: u8,\n    pub b: u16,\n");
        let consumer = dir.join("consumer");
        write(
            &consumer.join("Cargo.toml"),
            &format!(
                "[package]\nname = \"consumer\"\nversion = \"0.1.0\"\nedition = \"2024\"\n\n[workspace]\n\n\
                 [dependencies]\nlib_host = {{ git = \"file://{}\" }}\n",
                lib_repo.display()
            ),
        );
        write(&consumer.join("src/lib.rs"), "");
        let home = dir.join("cargo_home");
        cargo(&consumer, &home, &["generate-lockfile", "-q"]);
        cargo(&consumer, &home, &["fetch", "-q"]);
        let lib_host = checkout(&home, "lib_repo");
        let dep_api = checkout(&home, "dep_repo");

        // what Cargo leaves in the build directory once it compiled dep_api for the consumer
        let deps = dir.join("build/debug/deps");
        let d = deps.join("dep_api-0123456789abcdef.d");
        let src = dep_api.join("src/lib.rs");
        write(
            &d,
            &format!("{d}: {s}\n\n{d}: {s}\n", d = d.display(), s = src.display()),
        );
        write(&deps.join("libdep_api-0123456789abcdef.rmeta"), "");
        let build = RustcBuild {
            manifest_dir: lib_host.clone(),
            // Cargo runs rustc in a fetched package's own directory
            cwd: Some(lib_host.clone()),
            pwd: Some(consumer.clone()),
            dep_dirs: vec![deps.clone()],
            externs: vec![deps.join("libdep_api-0123456789abcdef.rmeta")],
            ..RustcBuild::default()
        };
        let in_rustc = || {
            let mut sources = CargoSources::default();
            sources.cargo_home = Some(home.clone());
            sources.rustc = Some(build.clone());
            sources
        };
        let bundle = load_inlined_with(&lib_host, Of::Crate, &in_rustc);
        // outside a build, a crate no workspace at hand places goes by its own lock
        let by_own_lock = || {
            let mut sources = CargoSources::default();
            sources.cargo_home = Some(home.clone());
            sources.workspace = Some(dir.clone());
            sources
        };
        let own = load_inlined_with(&lib_host, Of::Crate, &by_own_lock);
        fs::remove_dir_all(&dir).unwrap();

        let bundle = bundle.unwrap();
        assert_eq!(fields(&bundle, "Info"), ["a", "b"]);
        assert_eq!(bundle.ext_crates[1].crate_id, "dep_api");
        assert_eq!(bundle.ext_crates[1].version.minor.0, 2);
        let own = format!("{:#}", own.unwrap_err());
        assert!(own.contains("no checkout of"), "{own}");
    }

    /// In a build script a walk reads the script's own package only: a crate whose types stay in it is walked, one
    /// that uses a dependency's type is refused with the macro to use instead, also when the dependency is a path
    /// one: which lock pins its own dependencies, the script can't know.
    #[test]
    fn a_build_script_walks_its_own_package_only() {
        let dir = scratch_dir("build_script_own_package");
        let manifest = |name: &str, deps: &str| {
            format!(
                "[package]\nname = \"{name}\"\nversion = \"0.1.0\"\nedition = \"2024\"\n\n[workspace]\n\n\
                 [dependencies]\n{deps}"
            )
        };
        let own = dir.join("own");
        write(&own.join("Cargo.toml"), &manifest("own", ""));
        write(
            &own.join("src/lib.rs"),
            "#[derive_shrink_wrap]\npub struct A {\n    pub x: u8,\n}\n",
        );
        let user = dir.join("user");
        write(
            &user.join("Cargo.toml"),
            &manifest("user", "own = { path = \"../own\" }\n"),
        );
        write(
            &user.join("src/lib.rs"),
            "#[derive_shrink_wrap]\npub struct B {\n    pub a: own::A,\n}\n",
        );
        let walk = |package: &Path, name: &str| {
            let mut scratch = Scratch::default();
            scratch.sources.build_script = Some(BuildScript {
                package: name.to_owned(),
                package_dir: package.to_path_buf(),
            });
            load_crate_in(package, &mut scratch).map(|(bundle, _)| bundle)
        };
        let alone = walk(&own, "own");
        let leaving = walk(&user, "user");
        fs::remove_dir_all(&dir).unwrap();

        assert_eq!(alone.unwrap().ext_crates[0].crate_id, "own");
        let err = leaving.unwrap_err();
        let refused = err.downcast_ref::<LeavesBuildScript>().expect("refused");
        assert_eq!(refused.package, "user");
        assert_eq!(refused.instead, WALK_INSTEAD);
        let err = format!("{err:#}");
        assert!(
            err.contains("`own`") && err.contains("source_bundle!"),
            "{err}"
        );
    }

    /// The bundle of one type of a crate on disk, or why there is none (EVO-114).
    #[test]
    fn a_type_that_can_not_be_described_is_refused() {
        let dir = scratch_dir("inlined_type");
        write(
            &dir.join("Cargo.toml"),
            "[package]\nname = \"types\"\nversion = \"0.1.0\"\nedition = \"2024\"\n\n[workspace]\n",
        );
        write(
            &dir.join("src/lib.rs"),
            "#[derive_shrink_wrap]\npub struct Plain { pub inner: inner::Deep }\n\
             #[derive_shrink_wrap]\npub struct Other { pub a: u8 }\n\
             #[derive_shrink_wrap]\npub struct List<T> { pub a: T }\n\
             pub type Short = u8;\n\
             pub mod inner {\n#[derive_shrink_wrap]\npub struct Deep { pub b: u16 }\n}\n",
        );
        let load = |ty: &str| load_type_inlined(&dir, ty);
        let plain = load("Plain").unwrap();
        assert_eq!(
            (plain.types.len(), plain.root.trait_name.as_str()),
            (2, "Plain")
        );
        assert_eq!(fields(&plain, "Deep"), ["b"]);
        let deep = load("inner::Deep").unwrap();
        assert_eq!(deep.root.trait_name, "inner::Deep");
        assert!(deep.described_type().is_some());
        for wrong in [
            "Missing",
            "List",
            "List<u8>",
            "Short",
            "inner",
            "not a path",
        ] {
            let e = format!("{:#}", load(wrong).expect_err(wrong));
            assert!(e.contains(&format!("crate::{wrong}")), "{wrong}: {e}");
        }
        fs::remove_dir_all(&dir).unwrap();
    }
}
