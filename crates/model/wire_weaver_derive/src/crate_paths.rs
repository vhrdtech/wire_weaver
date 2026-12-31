//! How the code these macros emit names the crates it needs, by the names the user's `Cargo.toml` gives them.
//!
//! Only normal dependencies are linked into every build of a crate; a dev-dependency is linked into its tests,
//! examples and benches alone. A path is therefore taken from the normal dependencies first, and from the
//! dev-dependencies only when no normal one leads to the crate: a macro called from a test of a crate that has the
//! needed crate as a dev-dependency only.

use cargo_toml::{DepsSet, Manifest};
use proc_macro2::{Ident, Span, TokenStream};
use quote::quote;
use std::env::{var, var_os};
use std::path::{Path, PathBuf};

/// The `ww_api` crate: as the user's `Cargo.toml` names it, else through `wire_weaver`'s re-export (a server
/// crate declaring an API of its own). Neither found: `::ww_api`, so the compiler names the missing dependency.
pub(crate) fn ww_api() -> TokenStream {
    Dependencies::of_caller().ww_api()
}

/// [ww_api] as an intra-doc link path: no leading `::`.
pub(crate) fn ww_api_doc_path() -> String {
    ww_api()
        .to_string()
        .replace(' ', "")
        .trim_start_matches("::")
        .to_owned()
}

/// The `ww_version` crate: through the `ww_api` or `wire_weaver` re-export where the crate has one of them, else
/// a dependency under its own name. None found: `::ww_api::ww_version`, so the compiler names `ww_api` as missing.
pub(crate) fn ww_version() -> TokenStream {
    Dependencies::of_caller().ww_version()
}

/// The `ww_keyed` crate, a dependency of every API crate with a `keyed!` item: as the user's `Cargo.toml` names it,
/// else `::ww_keyed`, so the compiler names the missing dependency.
pub(crate) fn ww_keyed() -> TokenStream {
    Dependencies::of_caller().ww_keyed()
}

/// Which tables of the manifest a dependency is searched in.
#[derive(Clone, Copy)]
enum Kind {
    /// `[dependencies]` and `[target.*.dependencies]`: linked into every build.
    Normal,
    /// `[dev-dependencies]` and `[target.*.dev-dependencies]`: linked into tests, examples and benches only.
    Dev,
}

/// The dependencies of the crate being compiled, each as its package name and the key the manifest gives it.
#[derive(Default)]
struct Dependencies {
    /// The crate's own package name.
    own: Option<String>,
    /// The crate is compiled as an integration test or bench, which names its own package as a dependency.
    integration_test: bool,
    normal: Vec<(String, String)>,
    dev: Vec<(String, String)>,
}

impl Dependencies {
    /// The dependencies of the crate the macro is called from: rustc runs the macro with the caller's environment.
    /// Without a readable manifest there are none, and every path is its fallback.
    fn of_caller() -> Self {
        let Ok(dir) = var("CARGO_MANIFEST_DIR") else {
            return Self::default();
        };
        // cargo sets it for integration tests and benches only
        Self::read(&PathBuf::from(dir), var_os("CARGO_TARGET_TMPDIR").is_some())
    }

    /// The dependencies the `Cargo.toml` in `manifest_dir` declares, with the packages `{ workspace = true }`
    /// entries take from `[workspace.dependencies]`.
    fn read(manifest_dir: &Path, integration_test: bool) -> Self {
        let path = manifest_dir.join("Cargo.toml");
        // from_path fills in inherited dependencies; without a workspace to read them from, a key names its package
        let manifest = Manifest::from_path(&path).or_else(|_| {
            std::fs::read_to_string(&path)
                .map_err(cargo_toml::Error::from)
                .and_then(|text| Manifest::from_str(&text))
        });
        let Ok(manifest) = manifest else {
            return Self::default();
        };
        let mut normal = packages(&manifest.dependencies);
        let mut dev = packages(&manifest.dev_dependencies);
        for target in manifest.target.values() {
            normal.extend(packages(&target.dependencies));
            dev.extend(packages(&target.dev_dependencies));
        }
        Self {
            own: manifest.package.map(|package| package.name),
            integration_test,
            normal,
            dev,
        }
    }

    fn ww_api(&self) -> TokenStream {
        self.path(
            &[("ww_api", quote! {}), ("wire_weaver", quote! { ::ww_api })],
            quote! { ::ww_api },
        )
    }

    fn ww_version(&self) -> TokenStream {
        self.path(
            &[
                ("ww_api", quote! { ::ww_version }),
                ("wire_weaver", quote! { ::ww_version }),
                ("ww_version", quote! {}),
            ],
            quote! { ::ww_api::ww_version },
        )
    }

    fn ww_keyed(&self) -> TokenStream {
        self.path(&[("ww_keyed", quote! {})], quote! { ::ww_keyed })
    }

    /// The path through the first of `candidates` (a package and the path inside it) the crate has as a normal
    /// dependency, else the first it has as a dev-dependency, else `fallback`.
    fn path(&self, candidates: &[(&str, TokenStream)], fallback: TokenStream) -> TokenStream {
        for kind in [Kind::Normal, Kind::Dev] {
            for (package, inner) in candidates {
                if let Some(root) = self.root(package, kind) {
                    return quote! { #root #inner };
                }
            }
        }
        fallback
    }

    /// How the crate names `package` among its dependencies of `kind`: `crate` for itself, else `::` and the
    /// dependency's key.
    fn root(&self, package: &str, kind: Kind) -> Option<TokenStream> {
        if self.own.as_deref() == Some(package) {
            if self.integration_test {
                let name = ident(package);
                return Some(quote! { ::#name });
            }
            return Some(quote! { crate });
        }
        let deps = match kind {
            Kind::Normal => &self.normal,
            Kind::Dev => &self.dev,
        };
        let (_, key) = deps.iter().find(|(name, _)| name == package)?;
        let key = ident(key);
        Some(quote! { ::#key })
    }
}

/// The package and key of each dependency of `deps`: the key is the package unless `package = ".."` renames it.
fn packages(deps: &DepsSet) -> Vec<(String, String)> {
    deps.iter()
        .map(|(key, dep)| (dep.package().unwrap_or(key).to_owned(), key.clone()))
        .collect()
}

/// A crate's name as Rust code writes it: `-` becomes `_`.
fn ident(name: &str) -> Ident {
    Ident::new(&name.replace('-', "_"), Span::call_site())
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A scratch directory of this test run.
    fn scratch(test: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("crate_paths_{test}_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).expect("creates");
        dir
    }

    /// A package `name` in `dir` whose `Cargo.toml` ends with `rest`.
    fn package(dir: &Path, name: &str, rest: &str) {
        std::fs::create_dir_all(dir.join("src")).expect("creates");
        std::fs::write(dir.join("src/lib.rs"), "").expect("writes");
        let manifest = format!(
            "[package]\nname = \"{name}\"\nversion = \"0.1.0\"\nedition = \"2024\"\n\n{rest}"
        );
        std::fs::write(dir.join("Cargo.toml"), manifest).expect("writes");
    }

    /// The dependencies of a package of its own workspace whose manifest ends with `deps`.
    fn read(test: &str, deps: &str) -> Dependencies {
        let dir = scratch(test);
        package(&dir, "user", &format!("[workspace]\n\n{deps}"));
        let deps = Dependencies::read(&dir, false);
        std::fs::remove_dir_all(&dir).expect("removes the scratch package");
        deps
    }

    fn same(path: TokenStream, expected: TokenStream) {
        assert_eq!(path.to_string(), expected.to_string());
    }

    /// `ww_version` a dev-dependency only, which the library's normal build doesn't link: through `ww_api`.
    #[test]
    fn ww_version_through_ww_api_over_a_dev_dependency() {
        let deps = read(
            "dev_version",
            "[dependencies]\nww_api = \"0.6\"\n\n[dev-dependencies]\nww_version = \"0.2\"\n",
        );
        same(deps.ww_version(), quote! { ::ww_api::ww_version });
    }

    /// `ww_api` leads to `ww_version` also where both are normal dependencies.
    #[test]
    fn ww_version_through_ww_api_first() {
        let deps = read(
            "both_normal",
            "[dependencies]\nww_api = \"0.6\"\nww_version = \"0.2\"\n",
        );
        same(deps.ww_version(), quote! { ::ww_api::ww_version });
    }

    /// A server crate with `ww_api` a dev-dependency reaches it through `wire_weaver`.
    #[test]
    fn ww_api_through_wire_weaver_over_a_dev_dependency() {
        let deps = read(
            "dev_api",
            "[dependencies]\nwire_weaver = \"0.6\"\n\n[dev-dependencies]\nww_api = \"0.6\"\n",
        );
        same(deps.ww_api(), quote! { ::wire_weaver::ww_api });
        same(deps.ww_version(), quote! { ::wire_weaver::ww_version });
    }

    /// A crate that has a crate as a dev-dependency alone takes it from there: a macro called from its tests.
    #[test]
    fn dev_dependency_when_no_normal_one_leads_there() {
        let deps = read(
            "dev_only",
            "[dev-dependencies]\napi = { package = \"ww_api\", version = \"0.6\" }\nww_keyed = \"0.1\"\n",
        );
        same(deps.ww_api(), quote! { ::api });
        same(deps.ww_version(), quote! { ::api::ww_version });
        same(deps.ww_keyed(), quote! { ::ww_keyed });
    }

    /// A package that is a normal and a dev-dependency under two keys: the normal key.
    #[test]
    fn normal_key_over_dev_key() {
        let deps = read(
            "two_keys",
            "[dependencies]\nkeyed = { package = \"ww_keyed\", version = \"0.1\" }\n\n\
             [dev-dependencies]\nww_keyed = \"0.1\"\n",
        );
        same(deps.ww_keyed(), quote! { ::keyed });
    }

    /// A target-specific dependency is a normal one; a build dependency is never linked into the crate.
    #[test]
    fn target_and_build_dependencies() {
        let deps = read(
            "target",
            "[build-dependencies]\nww_api = \"0.6\"\n\n\
             [target.'cfg(unix)'.dependencies]\nwire-weaver = { package = \"wire_weaver\", version = \"0.6\" }\n",
        );
        same(deps.ww_api(), quote! { ::wire_weaver::ww_api });
    }

    /// Nothing found: the paths the compiler reports as missing.
    #[test]
    fn fallbacks() {
        let deps = read("none", "");
        same(deps.ww_api(), quote! { ::ww_api });
        same(deps.ww_version(), quote! { ::ww_api::ww_version });
        same(deps.ww_keyed(), quote! { ::ww_keyed });
    }

    /// The crate itself is `crate`, and its own package in its integration tests.
    #[test]
    fn itself() {
        let dir = scratch("itself");
        package(
            &dir,
            "ww_api",
            "[workspace]\n\n[dependencies]\nww_version = \"0.2\"\n",
        );
        same(
            Dependencies::read(&dir, false).ww_version(),
            quote! { crate::ww_version },
        );
        same(
            Dependencies::read(&dir, true).ww_version(),
            quote! { ::ww_api::ww_version },
        );
        std::fs::remove_dir_all(&dir).expect("removes the scratch package");
    }

    /// `{ workspace = true }` takes the package a `[workspace.dependencies]` entry renames.
    #[test]
    fn workspace_rename() {
        let root = scratch("workspace");
        std::fs::write(
            root.join("Cargo.toml"),
            "[workspace]\nmembers = [\"member\"]\n\n\
             [workspace.dependencies]\napi = { package = \"ww_api\", version = \"0.6\" }\n",
        )
        .expect("writes");
        let member = root.join("member");
        package(
            &member,
            "member",
            "[dependencies]\napi.workspace = true\n\n[dev-dependencies]\nww_api = \"0.6\"\n",
        );
        same(
            Dependencies::read(&member, false).ww_api(),
            quote! { ::api },
        );
        std::fs::remove_dir_all(&root).expect("removes the scratch workspace");
    }
}
