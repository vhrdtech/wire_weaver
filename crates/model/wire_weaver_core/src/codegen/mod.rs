pub mod api_client;
mod api_common;
pub mod api_server;
pub mod bundle;
mod by_path;
mod client;
mod index_chain;
pub mod local_trait;
pub mod omit;
pub mod promise_client;
pub(crate) mod server;
pub use server::serve_trait;
mod ty_def;
mod util;

use crate::transform::CratePaths;
use std::ops::Deref;
use ww_self::{ApiBundleOwned, TypeOwned};

/// The API bundle code is generated from, with how the generated code names the crates of its types and traits
/// (API-60).
pub(crate) struct CodegenBundle<'a> {
    bundle: &'a ApiBundleOwned,
    crate_paths: &'a CratePaths,
}

impl<'a> CodegenBundle<'a> {
    pub(crate) fn new(bundle: &'a ApiBundleOwned, crate_paths: &'a CratePaths) -> Self {
        Self {
            bundle,
            crate_paths,
        }
    }

    /// How the generated code names the crates of the API's types and traits.
    pub(crate) fn crate_paths(&self) -> &CratePaths {
        self.crate_paths
    }

    /// Whether generated code names `ty` with a lifetime: [TypeOwned::is_lifetime], except that a struct or enum
    /// whose source declares no lifetime has none ([CratePaths::is_lifetime_free]).
    pub(crate) fn is_lifetime(&self, ty: &TypeOwned) -> anyhow::Result<bool> {
        ty.is_lifetime_where(self.bundle, &|def| {
            self.crate_paths.is_lifetime_free(self.bundle, def)
        })
    }

    /// The directory of every crate the walk read, where their `api_snapshots/` are ([CratePaths::crate_dirs]).
    pub(crate) fn crate_dirs(&self) -> &[std::path::PathBuf] {
        self.crate_paths.crate_dirs()
    }

    /// Whether introspection data has the root crate's own traits and types (INT-31), of the root's attribute.
    pub(crate) fn own_definitions(&self) -> crate::transform::OwnDefinitions {
        self.crate_paths.own_definitions()
    }

    /// Wire version of the API root, what link setup decides on (EVO-25). Codegen reads it only here, so where it is
    /// declared (the root's attribute today, the crate's `Cargo.toml` later) is the bundle's business alone.
    pub(crate) fn root_wire_version(&self) -> Option<ww_version::WireVersion> {
        self.bundle.wire
    }

    /// The device's common-error detail type, `#[ww_api_root(detail = D)]` (API-80), as the last generic argument of
    /// `wire_weaver::Error<'_, E, D>` and `CommonError<'_, D>`: `, D`, or nothing without one (`D = Infallible`).
    pub(crate) fn detail_arg(&self) -> proc_macro2::TokenStream {
        match self.detail_ty(false) {
            Some(ty) => quote::quote! { , #ty },
            None => proc_macro2::TokenStream::new(),
        }
    }

    /// The device's common-error detail type (API-80) as a generic argument without a default: `Infallible` without
    /// one.
    pub(crate) fn detail_or_infallible(&self) -> proc_macro2::TokenStream {
        self.detail_ty(false)
            .unwrap_or_else(|| quote::quote! { core::convert::Infallible })
    }

    /// The device's common-error detail type (API-80), `None` without one; `alloc` names its owned form.
    pub(crate) fn detail_ty(&self, alloc: bool) -> Option<proc_macro2::TokenStream> {
        let detail = self.bundle.detail.as_ref()?;
        let ty = ty_def::ty_def(self, detail, alloc, ty_def::TyPos::Arg)
            .expect("the walker resolved the root's detail type");
        Some(ty)
    }

    /// How generated code names the crate `crate_name`: through the crate that re-exports it, or by its own name.
    pub(crate) fn crate_path(&self, crate_name: &str) -> proc_macro2::TokenStream {
        let segments: Vec<proc_macro2::Ident> = match self.crate_paths.get(crate_name) {
            Some(path) => path.iter().map(|s| quote::format_ident!("{s}")).collect(),
            None => vec![quote::format_ident!("{crate_name}")],
        };
        quote::quote! { #(#segments)::* }
    }

    /// How generated code names `ident` in the modules `modules` of the crate `crate_name`: through a re-export of
    /// the item at the crate's root where there is one, else under [crate_path](Self::crate_path).
    pub(crate) fn item_path(
        &self,
        crate_name: &str,
        modules: &[String],
        ident: &proc_macro2::Ident,
    ) -> proc_macro2::TokenStream {
        let mut rest: Vec<proc_macro2::Ident> = modules
            .iter()
            .map(|m| quote::format_ident!("{m}"))
            .collect();
        rest.push(ident.clone());
        match self.crate_paths.item(crate_name, &rest[0].to_string()) {
            Some(path) => {
                let path = path.iter().map(|s| quote::format_ident!("{s}"));
                let rest = &rest[1..];
                quote::quote! { #(#path)::* #(::#rest)* }
            }
            None => {
                let crate_path = self.crate_path(crate_name);
                quote::quote! { #crate_path #(::#rest)* }
            }
        }
    }
}

impl CodegenBundle<'_> {
    /// Name of the local trait of the trait `trait_name` of `crate_name`, from `#[ww_trait(local = "..")]` (CLT-58).
    pub(crate) fn local_trait(&self, crate_name: &str, trait_name: &str) -> Option<&str> {
        self.crate_paths.local_trait(crate_name, trait_name)
    }

    /// Modules from its crate's root to the trait `trait_name` of `crate_name`, empty at the crate root (EVO-37).
    pub(crate) fn trait_module(&self, crate_name: &str, trait_name: &str) -> &[String] {
        self.crate_paths.trait_module(crate_name, trait_name)
    }

    /// How generated code names the module of `level`'s trait, where the consts `#[ww_api_root]`/`#[ww_trait]` emit
    /// next to the trait are (`<TRAIT>_FULL_GID`): its crate's path, and the trait's module in a crate with several
    /// roots (`thermo_api::wire_v2`, EVO-37).
    pub(crate) fn trait_module_path(
        &self,
        level: &ww_self::ApiLevelOwned,
    ) -> proc_macro2::TokenStream {
        let crate_name = level.crate_name(self.bundle).unwrap();
        let crate_path = self.crate_path(crate_name);
        let modules = self
            .crate_paths
            .trait_module(crate_name, &level.trait_name)
            .iter()
            .map(|s| quote::format_ident!("{s}"));
        quote::quote! { #crate_path #(:: #modules)* }
    }
}

impl Deref for CodegenBundle<'_> {
    type Target = ApiBundleOwned;

    fn deref(&self) -> &ApiBundleOwned {
        self.bundle
    }
}
