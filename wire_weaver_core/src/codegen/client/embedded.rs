//! The client of firmware, `client = "embedded"` (CLT-14): a struct per trait level whose methods prepare a request
//! of the level's `request` module (CLT-117) on `ww_device::client::blocking::Client`. No `std`, no allocator.
//!
//! Streams, observed properties, sinks, keyed arrays and mounts have no method yet: only their requests are described.

use proc_macro2::{Ident, Span, TokenStream};
use quote::{format_ident, quote};
use ww_self::errors::method_err_ty;
use ww_self::{
    ApiItemKindOwned, ApiItemOwned, ApiLevelOwned, ArgumentOwned, Multiplicity, PropertyAccess,
};
use ww_version::WireVersion;

use crate::codegen::CodegenBundle;
use crate::codegen::api_client::{
    GenClientConfigRaw, client_struct_name, error_list_doc, reaches_staged, trait_gid_paths,
};
use crate::codegen::api_common::args_struct_ident;
use crate::codegen::client::request::{self, LevelPath, Requests, SlotLen};
use crate::codegen::index_chain::IndexChain;
use crate::codegen::ty_def::{TyPos, ty_def, ty_def_by_idx};
use crate::codegen::util;

/// Generates the client struct named by `client_struct_path`, a plain identifier.
pub(crate) fn blocking_client(
    api_bundle: &CodegenBundle,
    config: &GenClientConfigRaw,
) -> Result<TokenStream, String> {
    let ident = config
        .client_struct_path
        .as_ref()
        .and_then(|path| path.get_ident())
        .ok_or("the client struct is generated: name it with a plain identifier, `for MainMcu`")?;
    if !config.shared_sub_levels.is_empty() {
        return Err("sub_levels are clients of the std client".into());
    }
    let root = &api_bundle.root;
    let wire = api_bundle.root_wire_version().ok_or_else(|| {
        format!(
            "link setup needs the wire version of `{}` (EVO-25): mark the trait `#[ww_api_root]` and declare \
             `wire = \"w1.0\"` in `[package.metadata.wire_weaver]` of its crate (EVO-31)",
            root.trait_name
        )
    })?;
    let requests = Requests {
        api_bundle,
        runtime: quote! { ww_device::client::ww_client_server },
    };
    let root_mod = util::mod_name(root, api_bundle);
    let path = LevelPath::new(IndexChain::new(), None);
    let level = level_client(&requests, root, &path, None, Some(ident));
    let len_consts = request::len_consts(&root_mod, config.slot_len);
    let message_len = message_len(&root_mod, config.slot_len);
    let (full_gid, ..) = trait_gid_paths(api_bundle, root);
    let wire = wire_version(wire);
    let link_doc = format!(
        " The link of a [`{ident}`], with the default timeouts. `token` returns 64 random bits, other ones for each \
         connection and also after a reset."
    );
    Ok(quote! {
        #[allow(unused_imports)]
        use wire_weaver::{shrink_wrap::nib32::UNib32, ww_version};
        #[allow(unused_imports)]
        use ww_device::client::ww_client_server::ResourceIndex;

        #level
        #[allow(unused_imports)]
        pub use #root_mod::#ident;
        #len_consts
        #message_len

        #[doc = #link_doc]
        #[allow(dead_code)]
        pub const fn link_config(token: fn() -> u64) -> ww_device::client::LinkConfig {
            ww_device::client::LinkConfig::new(#full_gid, #wire, token)
        }
    })
}

/// `MESSAGE_LEN`, what the client's buffers are made for.
fn message_len(root_mod: &Ident, slot_len: Option<SlotLen>) -> TokenStream {
    let of_api = match slot_len {
        Some(SlotLen::Bytes(len)) => quote! { #len },
        _ => quote! {
            match #root_mod::request::LENGTHS.message {
                Some(len) => len,
                None => panic!(
                    "a type in this API has no longest length: bound it with MaxLen or give the number of bytes, \
                     slot_len = 256"
                ),
            }
        },
    };
    quote! {
        /// Bytes of the longest message either way, for `ww_device::client::blocking::Buffers`: a request or answer
        /// of this API (or its `slot_len`), at least a message of link setup.
        #[allow(dead_code)]
        pub const MESSAGE_LEN: usize = {
            let len: usize = #of_api;
            if len < ww_device::client::LINK_MESSAGE_LEN_MAX {
                ww_device::client::LINK_MESSAGE_LEN_MAX
            } else {
                len
            }
        };
    }
}

fn wire_version(wire: WireVersion) -> TokenStream {
    let (line, revision) = (wire.line.0, wire.revision.0);
    quote! { wire_weaver::ww_version::WireVersion::new(#line, #revision) }
}

/// The module of a level: its requests, its client struct (`root` names the one of the API root) and the levels
/// below. `since` is the wire version the level exists from.
fn level_client(
    cx: &Requests,
    level: &ApiLevelOwned,
    path: &LevelPath,
    since: Option<WireVersion>,
    root: Option<&Ident>,
) -> TokenStream {
    let api_bundle = cx.api_bundle;
    let mod_name = util::mod_name(level, api_bundle);
    let source_marker = util::source_marker(level, api_bundle);
    let requests = request::level_requests(cx, level, path);
    // the root is kept and borrowed by its calls, a level below is made for one call, whose answer outlives it
    let receiver = match root {
        Some(_) => Receiver {
            this: quote! { &mut self },
            lifetime: quote! { '_ },
        },
        None => Receiver {
            this: quote! { self },
            lifetime: quote! { 'c },
        },
    };
    let mut methods = vec![];
    let mut below = vec![];
    for item in &level.items {
        let since = since.max(declared_since(api_bundle, level, item));
        let method = Method {
            cx,
            item,
            path,
            since,
            receiver: &receiver,
        };
        methods.push(method.generate());
        if matches!(item.kind, ApiItemKindOwned::Trait { .. }) {
            let level = item.get_as_level(api_bundle).expect("api level");
            below.push(level_client(cx, level, &path.of_item(item), since, None));
        }
    }
    if reaches_staged(api_bundle, level) {
        let commit = format_ident!("commit_staged");
        let chain = path.call(&commit, "path", false);
        let docs = [
            " Commit: the device applies the `#[staged]` properties written here and in the levels below since the \
             last commit, in the order they are declared."
                .to_string(),
        ];
        methods.push(receiver.request(
            &docs,
            &commit,
            quote! {},
            chain,
            &quote! { request::commit_staged::Commit },
            since,
            quote! { () },
        ));
    }
    let client = client_struct(level, &mod_name, path, root, &methods);
    quote! {
        pub mod #mod_name {
            #source_marker
            #[allow(unused_imports)]
            use super::*;
            #[allow(unused_imports)]
            use wire_weaver::shrink_wrap::prelude::*;

            #requests
            #client
            #(#below)*
        }
    }
}

/// The client struct of a level with its methods.
fn client_struct(
    level: &ApiLevelOwned,
    mod_name: &Ident,
    path: &LevelPath,
    root: Option<&Ident>,
    methods: &[TokenStream],
) -> TokenStream {
    let blocking = quote! { ww_device::client::blocking };
    let trait_name = &level.trait_name;
    let Some(ident) = root else {
        let ident = client_struct_name(&mod_name.to_string());
        let index_chain = path.chain().struct_field_def();
        let doc = format!(" `{trait_name}` of the device, for one call: a call takes it.");
        return quote! {
            #[doc = #doc]
            #[allow(dead_code)]
            #[must_use]
            pub struct #ident<'c, 'b, L: #blocking::Line, C> {
                #index_chain
                pub(super) client: &'c mut #blocking::Client<'b, L, C>,
            }

            #[allow(dead_code, clippy::wrong_self_convention)]
            impl<'c, 'b, L: #blocking::Line, C: #blocking::Clock> #ident<'c, 'b, L, C> {
                #(#methods)*
            }
        };
    };
    let doc = format!(" Client of `{trait_name}` over the line `L`, with the time of `C`.");
    quote! {
        #[doc = #doc]
        #[allow(dead_code)]
        pub struct #ident<'b, L: #blocking::Line, C> {
            client: #blocking::Client<'b, L, C>,
        }

        #[allow(dead_code)]
        impl<'b, L: #blocking::Line, C: #blocking::Clock> #ident<'b, L, C> {
            /// A client without a link: `link().reconnect()` sets one up, and again after one was lost.
            pub fn new<const MESSAGE_LEN: usize, const FRAME_LEN: usize>(
                line: L,
                clock: C,
                config: ww_device::client::LinkConfig,
                buffers: &'b mut #blocking::Buffers<MESSAGE_LEN, FRAME_LEN>,
            ) -> Self {
                Self {
                    client: #blocking::Client::new(line, clock, config, buffers),
                }
            }

            /// Connects to the device on `line`, once. To try again keep the client: [`Self::new`], then
            /// `link().reconnect()`.
            ///
            /// # Errors
            ///
            /// See `ww_device::client::blocking::Client::reconnect`.
            pub fn connect<const MESSAGE_LEN: usize, const FRAME_LEN: usize>(
                line: L,
                clock: C,
                config: ww_device::client::LinkConfig,
                buffers: &'b mut #blocking::Buffers<MESSAGE_LEN, FRAME_LEN>,
            ) -> Result<Self, ww_device::client::CallError<'static, core::convert::Infallible>> {
                let mut client = Self::new(line, clock, config, buffers);
                client.client.reconnect()?;
                Ok(client)
            }

            /// The link to the device: to connect again, to disconnect, to keep it alive between calls.
            pub fn link(&mut self) -> &mut #blocking::Client<'b, L, C> {
                &mut self.client
            }

            #(#methods)*
        }
    }
}

/// The revision `item` appeared in, when it is one of the root's wire version: only that one is known of the device.
fn declared_since(
    api_bundle: &CodegenBundle,
    level: &ApiLevelOwned,
    item: &ApiItemOwned,
) -> Option<WireVersion> {
    let of_root = api_bundle.root.crate_name(api_bundle).ok()?;
    item.since.filter(|_| {
        level
            .crate_name(api_bundle)
            .is_ok_and(|name| name == of_root)
    })
}

/// How the methods of a level's client take it.
struct Receiver {
    this: TokenStream,
    /// How long a call borrows the connection.
    lifetime: TokenStream,
}

impl Receiver {
    /// The method `name` that prepares the request `ty` to the path `chain` makes, with `args`.
    #[expect(
        clippy::too_many_arguments,
        reason = "the parts of one signature, a struct would only rename them"
    )]
    fn request(
        &self,
        docs: &[String],
        name: &Ident,
        params: TokenStream,
        chain: TokenStream,
        ty: &TokenStream,
        since: Option<WireVersion>,
        args: TokenStream,
    ) -> TokenStream {
        let Self { this, lifetime } = self;
        let since = match since.map(wire_version) {
            Some(since) => quote! { Some(#since) },
            None => quote! { None },
        };
        quote! {
            #(#[doc = #docs])*
            pub fn #name(#this #params) -> ww_device::client::blocking::Call<#lifetime, 'b, #ty, L, C> {
                #chain
                self.client.request::<#ty>(&index_chain, #since, &#args)
            }
        }
    }
}

/// The methods of one item.
struct Method<'a, 'b> {
    cx: &'a Requests<'a, 'b>,
    item: &'a ApiItemOwned,
    path: &'a LevelPath,
    since: Option<WireVersion>,
    receiver: &'a Receiver,
}

impl Method<'_, '_> {
    fn generate(&self) -> TokenStream {
        let item = self.item;
        let ident = Ident::new(&item.ident, Span::call_site());
        let of_kind = match &item.kind {
            ApiItemKindOwned::Method {
                args,
                return_ty,
                errors,
            } => {
                let mut docs = item.docs.clone();
                if let Some(errors) = errors {
                    let err_ty = method_err_ty(return_ty.as_ref(), self.cx.api_bundle);
                    docs.extend(error_list_doc(errors, err_ty, self.cx.api_bundle));
                }
                let (params, args) = self.args(&ident, args);
                self.request(&docs, &ident, "Call", params, args)
            }
            ApiItemKindOwned::Property {
                access,
                ty,
                write_err_ty,
                errors,
                ..
            } => {
                let mut methods = quote! {};
                if !matches!(access, PropertyAccess::WriteOnly) {
                    let name = format_ident!("read_{ident}");
                    methods.extend(self.request(
                        &item.docs,
                        &name,
                        "Read",
                        quote! {},
                        quote! { () },
                    ));
                }
                if matches!(
                    access,
                    PropertyAccess::ReadWrite { .. } | PropertyAccess::WriteOnly
                ) {
                    let mut docs = item.docs.clone();
                    if let Some(errors) = errors {
                        docs.extend(error_list_doc(
                            errors,
                            write_err_ty.as_ref(),
                            self.cx.api_bundle,
                        ));
                    }
                    let name = format_ident!("write_{ident}");
                    let ty = ty_def(self.cx.api_bundle, ty, false, TyPos::Arg)
                        .expect("a type the walker resolved");
                    let params = quote! { , #ident: #ty };
                    methods.extend(self.request(&docs, &name, "Write", params, quote! { #ident }));
                }
                methods
            }
            ApiItemKindOwned::Trait { .. } => self.level(&ident),
            // not yet, see the module
            _ => return quote! {},
        };
        let valid_indices = self.is_array().then(|| {
            let name = format_ident!("{ident}_valid_indices");
            let docs = [format!(" Reads which elements `{ident}` has.")];
            self.receiver.request(
                &docs,
                &name,
                quote! {},
                self.path.call(&ident, "array_path", false),
                &quote! { request::#ident::ValidIndices },
                self.since,
                quote! { () },
            )
        });
        quote! {
            #of_kind
            #valid_indices
        }
    }

    fn is_array(&self) -> bool {
        self.item.multiplicity != Multiplicity::Flat
    }

    /// The parameter of an array's element, after `self`.
    fn index_param(&self) -> TokenStream {
        match &self.item.multiplicity {
            Multiplicity::Flat => quote! {},
            Multiplicity::Array {
                index_type_idx: None,
            } => quote! { , index: u32 },
            Multiplicity::Array {
                index_type_idx: Some(ty),
            } => {
                let ty = ty_def_by_idx(self.cx.api_bundle, ty.0, false, TyPos::Arg)
                    .expect("a type the walker resolved");
                quote! { , index: #ty }
            }
        }
    }

    /// The parameters of a call, after `self`, and the value it sends.
    fn args(&self, method: &Ident, args: &[ArgumentOwned]) -> (TokenStream, TokenStream) {
        if args.is_empty() {
            return (quote! {}, quote! { () });
        }
        let idents: Vec<_> = args
            .iter()
            .map(|arg| Ident::new(&arg.ident, Span::call_site()))
            .collect();
        let tys = args.iter().map(|arg| {
            ty_def(self.cx.api_bundle, &arg.ty, false, TyPos::Arg)
                .expect("a type the walker resolved")
        });
        let params = quote! { #(, #idents: #tys)* };
        // a `#[flatten]` argument is the args struct itself (EVO-22)
        let value = match args {
            [arg] if arg.is_flatten() => quote! { #(#idents)* },
            _ => {
                let ty = args_struct_ident(&method.to_string(), true);
                quote! { request::#method::#ty { #(#idents),* } }
            }
        };
        (params, value)
    }

    /// The method `name` with the item's request `ty`.
    fn request(
        &self,
        docs: &[String],
        name: &Ident,
        ty: &str,
        params: TokenStream,
        args: TokenStream,
    ) -> TokenStream {
        let (item, ty) = (
            Ident::new(&self.item.ident, Span::call_site()),
            Ident::new(ty, Span::call_site()),
        );
        let index = self.index_param();
        self.receiver.request(
            docs,
            name,
            quote! { #index #params },
            self.path.call(&item, "path", self.is_array()),
            &quote! { request::#item::#ty },
            self.since,
            args,
        )
    }

    /// The method that gives the client of the level below.
    fn level(&self, ident: &Ident) -> TokenStream {
        let level = self
            .item
            .get_as_level(self.cx.api_bundle)
            .expect("api level");
        let mod_name = util::mod_name(level, self.cx.api_bundle);
        let client = client_struct_name(&mod_name.to_string());
        let default_doc = [format!(
            " Sub-level `{ident}`: its own methods and properties."
        )];
        let docs = if self.item.docs.is_empty() {
            &default_doc[..]
        } else {
            &self.item.docs
        };
        let index = self.index_param();
        let chain = self.path.call(ident, "path", self.is_array());
        let Receiver { this, lifetime } = self.receiver;
        // the root owns the connection, a level below has it borrowed already
        let connection = if self.path.chain().is_empty() {
            quote! { &mut self.client }
        } else {
            quote! { self.client }
        };
        quote! {
            #(#[doc = #docs])*
            pub fn #ident(#this #index) -> #mod_name::#client<#lifetime, 'b, L, C> {
                #chain
                #mod_name::#client {
                    index_chain,
                    client: #connection,
                }
            }
        }
    }
}
