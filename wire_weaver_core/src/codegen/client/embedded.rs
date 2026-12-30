//! The client of firmware, `client = "embedded"` (CLT-14): a struct per trait level whose methods prepare a request
//! of the level's `request` module (CLT-117): on `ww_device::client::blocking::Client`, or, for async firmware, on the
//! slots of a `ww_device::client::Peer`. No `std`, no allocator.
//!
//! The async client's streams, observed properties and sinks have a file each: `embedded_stream.rs`,
//! `embedded_observe.rs`, `embedded_sink.rs`. The blocking client has none of them yet (CLT-131). Keyed arrays and
//! mounts have no method: only their requests are described.

use proc_macro2::{Ident, Span, TokenStream};
use quote::{format_ident, quote};
use ww_self::errors::method_err_ty;
use ww_self::{
    ApiItemKindOwned, ApiItemOwned, ApiLevelOwned, ArgumentOwned, FlowControl, Multiplicity,
    PropertyAccess, TypeOwned,
};
use ww_version::WireVersion;

use crate::codegen::CodegenBundle;
use crate::codegen::api_client::{
    GenClientConfigRaw, arming_mount, client_struct_name, error_list_doc, reaches_staged,
    trait_gid_paths,
};
use crate::codegen::api_common::args_struct_ident;
use crate::codegen::client::embedded_sink::SinkItem;
use crate::codegen::client::request::{self, LevelMods, LevelPath, Requests, SlotLen};
use crate::codegen::client::{embedded_observe, embedded_sink, embedded_stream};
use crate::codegen::index_chain::IndexChain;
use crate::codegen::ty_def::{TyPos, ty_def, ty_def_by_idx};
use crate::codegen::util;

/// What the methods of a client return.
#[derive(Copy, Clone, PartialEq)]
pub(crate) enum Front {
    /// A call of `ww_device::client::blocking`, which runs the link itself.
    Blocking,
    /// A future (`ww_device::client::Call`), which waits for the loop.
    Async,
}

/// Generates the client struct named by `client_struct_path`, a plain identifier.
pub(crate) fn embedded_client(
    api_bundle: &CodegenBundle,
    config: &GenClientConfigRaw,
    front: Front,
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
        level_mods: LevelMods::Trait,
    };
    let root_mod = util::mod_name(root, api_bundle);
    let path = LevelPath::new(IndexChain::new(), None);
    let is_holdable = root
        .meta
        .as_ref()
        .and_then(|meta| meta.lifecycle.as_ref())
        .is_some_and(|lifecycle| lifecycle.hold.is_some());
    let level = level_client(
        &requests,
        front,
        root,
        &path,
        None,
        Some(ident),
        is_holdable,
    );
    let (slot_len, message_len) = match front {
        Front::Blocking => (config.slot_len, message_len(&root_mod, config.slot_len)),
        // the author of a `Peer` needs it
        Front::Async => (config.slot_len.or(Some(SlotLen::Auto)), quote! {}),
    };
    let len_consts = request::len_consts(&root_mod, slot_len);
    // the statics of streams, observed properties and sinks name their types
    let requests_use = match front {
        Front::Blocking => quote! {},
        Front::Async => quote! {
            #[allow(unused_imports)]
            pub use #root_mod::request;
        },
    };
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
        #requests_use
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

pub(super) fn wire_version(wire: WireVersion) -> TokenStream {
    let (line, revision) = (wire.line.0, wire.revision.0);
    quote! { wire_weaver::ww_version::WireVersion::new(#line, #revision) }
}

pub(super) fn optional_version(wire: Option<WireVersion>) -> TokenStream {
    match wire.map(wire_version) {
        Some(wire) => quote! { Some(#wire) },
        None => quote! { None },
    }
}

/// The module of a level: its requests, its client struct (`root` names the one of the API root) and the levels
/// below. `since` is the wire version the level exists from, `is_holdable`: it declares a hold (SRV-118).
fn level_client(
    cx: &Requests,
    front: Front,
    level: &ApiLevelOwned,
    path: &LevelPath,
    since: Option<WireVersion>,
    root: Option<&Ident>,
    is_holdable: bool,
) -> TokenStream {
    let api_bundle = cx.api_bundle;
    let mod_name = util::mod_name(level, api_bundle);
    let source_marker = util::source_marker(level, api_bundle);
    let requests = request::level_requests(cx, level, path);
    // the root is kept and borrowed by its calls, a level below is made for one call, whose answer outlives it
    // an async one is copied: the connection is in a static
    let (this, lifetime) = match (front, root) {
        (Front::Blocking, Some(_)) => (quote! { &mut self }, quote! { '_ }),
        (Front::Blocking, None) => (quote! { self }, quote! { 'c }),
        (Front::Async, Some(_)) => (quote! { &self }, quote! { 'p }),
        (Front::Async, None) => (quote! { self }, quote! { 'p }),
    };
    let receiver = Receiver {
        front,
        this,
        lifetime,
    };
    let mut methods = vec![];
    // what the methods need next to the client struct
    let mut beside = vec![];
    let mut below = vec![];
    if front == Front::Async {
        beside.push(embedded_observe::slot_reader(api_bundle, level, path));
    }
    for item in &level.items {
        let since = since.max(declared_since(api_bundle, level, item));
        let method = Method {
            cx,
            level,
            item,
            path,
            since,
            receiver: &receiver,
        };
        methods.push(method.generate());
        if front == Front::Async {
            beside.push(method.beside());
        }
        if matches!(item.kind, ApiItemKindOwned::Trait { .. }) {
            let level = item.get_as_level(api_bundle).expect("api level");
            below.push(level_client(
                cx,
                front,
                level,
                &path.of_item(item),
                since,
                None,
                item.lifecycle(api_bundle)
                    .is_some_and(|lifecycle| lifecycle.hold.is_some()),
            ));
        }
    }
    if reaches_staged(api_bundle, level) {
        let commit = format_ident!("commit_staged");
        let request = RequestFn {
            name: &commit,
            params: quote! {},
            chain: path.call(&commit, "path", false),
            // of the level itself
            path_len: path.chain().len(),
            ty: quote! { request::commit_staged::Commit },
            since,
            args: quote! { () },
            borrows_args: false,
            borrows_answer: false,
        };
        let docs = [
            " Commit: the device applies the `#[staged]` properties written here and in the levels below since the \
             last commit, in the order they are declared."
                .to_string(),
        ];
        methods.push(receiver.request(&docs, request));
    }
    if is_holdable {
        methods.push(hold_path(path));
        if level.items.iter().all(|item| item.ident != "arm_path")
            && let Some(mount) = arming_mount(api_bundle, level)
        {
            methods.push(arm_path(path, mount));
        }
    }
    let client = match front {
        Front::Blocking => client_struct(level, &mod_name, path, root, &methods),
        Front::Async => async_client_struct(level, &mod_name, path, root, &methods),
    };
    quote! {
        pub mod #mod_name {
            #source_marker
            #[allow(unused_imports)]
            use super::*;
            #[allow(unused_imports)]
            use wire_weaver::shrink_wrap::prelude::*;

            #requests
            #client
            #(#beside)*
            #(#below)*
        }
    }
}

/// The method that gives a level's path for a hold on it (SRV-118). It needs nothing of `ww_device`'s feature
/// `lifecycle`, so the client compiles without it.
fn hold_path(path: &LevelPath) -> TokenStream {
    let len = path.chain().len();
    let chain = if path.chain().is_empty() {
        quote! { [] }
    } else {
        quote! { self.index_chain }
    };
    quote! {
        /// The path of this level, which `take_hold` of `ww_device`'s client takes a hold on it with (SRV-118).
        pub fn hold_path(&self) -> [ResourceIndex; #len] {
            #chain
        }
    }
}

/// The method that gives the path of the trait `ww_arming::Arming`, mounted as item `mount` of a level (SRV-122).
fn arm_path(path: &LevelPath, mount: u32) -> TokenStream {
    let of_level = path.chain().len();
    let len = of_level + 1;
    let level = (0..of_level).map(|i| quote! { self.index_chain[#i], });
    quote! {
        /// The path of the trait `Arming` in this level, which `arm` of `ww_device`'s client arms it with (SRV-122).
        pub fn arm_path(&self) -> [ResourceIndex; #len] {
            [#(#level)* ResourceIndex::new(UNib32(#mount))]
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

/// [client_struct] of an async client: a copyable handle.
fn async_client_struct(
    level: &ApiLevelOwned,
    mod_name: &Ident,
    path: &LevelPath,
    root: Option<&Ident>,
    methods: &[TokenStream],
) -> TokenStream {
    let client = quote! { ww_device::client };
    let trait_name = &level.trait_name;
    let Some(ident) = root else {
        let ident = client_struct_name(&mod_name.to_string());
        let index_chain = path.chain().struct_field_def();
        let doc = format!(" `{trait_name}` of the device.");
        return quote! {
            #[doc = #doc]
            #[allow(dead_code)]
            #[must_use]
            pub struct #ident<'p, C> {
                #index_chain
                pub(super) client: #client::Caller<'p, C>,
            }

            impl<C> Copy for #ident<'_, C> {}

            impl<C> Clone for #ident<'_, C> {
                fn clone(&self) -> Self {
                    *self
                }
            }

            #[allow(dead_code, clippy::wrong_self_convention)]
            impl<'p, C: ww_device::Clock> #ident<'p, C> {
                #(#methods)*
            }
        };
    };
    let doc = format!(
        " Client of `{trait_name}` on a `ww_device::client::Peer`, whose loop runs elsewhere. A copy of it works in \
         any task, several calls at a time."
    );
    quote! {
        #[doc = #doc]
        #[allow(dead_code)]
        pub struct #ident<'p, C = ww_device::EmbassyClock> {
            client: #client::Caller<'p, C>,
        }

        impl<C> Copy for #ident<'_, C> {}

        impl<C> Clone for #ident<'_, C> {
            fn clone(&self) -> Self {
                *self
            }
        }

        #[allow(dead_code)]
        impl<'p, C: ww_device::Clock + Sync> #ident<'p, C> {
            /// A client of the board `peer`, whose slots hold [`SLOT_LEN`] bytes at least.
            pub fn new<const SLOTS: usize, const BYTES: usize>(
                peer: &'p #client::Peer<SLOTS, BYTES, C>,
            ) -> Self {
                const {
                    assert!(
                        BYTES >= SLOT_LEN,
                        "the slots of the peer are too short for this API, give it SLOT_LEN"
                    );
                }
                Self {
                    client: peer.caller(),
                }
            }

            /// Waits until the link is up. The loop connects by itself, and again after the link was lost.
            pub async fn connected(&self) {
                self.client.connected().await
            }

            /// The link to the board: whether it is up, and why not.
            pub fn link(&self) -> #client::Caller<'p, C> {
                self.client
            }

            #(#methods)*
        }
    }
}

/// The revision `item` appeared in, when it is one of the root's wire version: only that one is known of the device.
pub(super) fn declared_since(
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
pub(super) struct Receiver {
    pub(super) front: Front,
    pub(super) this: TokenStream,
    /// How long a call borrows the connection.
    lifetime: TokenStream,
}

/// A method that prepares a request.
struct RequestFn<'a> {
    name: &'a Ident,
    /// After `self`.
    params: TokenStream,
    /// Makes `index_chain`, `path_len` long.
    chain: TokenStream,
    path_len: usize,
    /// The request's type in the level's `request` module.
    ty: TokenStream,
    since: Option<WireVersion>,
    args: TokenStream,
    /// Whether the arguments or the answer have a lifetime.
    borrows_args: bool,
    borrows_answer: bool,
}

impl Receiver {
    fn request(&self, docs: &[String], request: RequestFn) -> TokenStream {
        let Self { this, lifetime, .. } = self;
        let RequestFn {
            name,
            params,
            chain,
            path_len,
            ty,
            since,
            args,
            borrows_args,
            borrows_answer,
        } = request;
        let since = optional_version(since);
        if self.front == Front::Blocking {
            return quote! {
                #(#[doc = #docs])*
                pub fn #name(#this #params) -> ww_device::client::blocking::Call<#lifetime, 'b, #ty, L, C> {
                    #chain
                    self.client.request::<#ty>(&index_chain, #since, &#args)
                }
            };
        }
        let (generics, of_args) = if borrows_args {
            (quote! { <'i> }, quote! { 'i })
        } else {
            (quote! {}, quote! { 'static })
        };
        let answer = if borrows_answer {
            quote! { ww_device::client::InSlot }
        } else {
            quote! { ww_device::client::Owned }
        };
        quote! {
            #(#[doc = #docs])*
            pub fn #name #generics(
                #this #params
            ) -> ww_device::client::Call<#lifetime, #of_args, #ty, C, #answer, #path_len> {
                #chain
                self.client.request(index_chain, #since, #args)
            }
        }
    }
}

/// What of a request has a lifetime.
pub(super) struct Borrows {
    pub(super) args: bool,
    pub(super) answer: bool,
}

/// The methods of one item.
pub(super) struct Method<'a, 'b> {
    pub(super) cx: &'a Requests<'a, 'b>,
    pub(super) level: &'a ApiLevelOwned,
    pub(super) item: &'a ApiItemOwned,
    pub(super) path: &'a LevelPath,
    since: Option<WireVersion>,
    pub(super) receiver: &'a Receiver,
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
                let borrows = Borrows {
                    args: args.iter().any(|arg| self.is_lifetime(&arg.ty)),
                    answer: return_ty.as_ref().is_some_and(|ty| self.is_lifetime(ty)),
                };
                let (params, args) = self.args(&ident, args);
                self.request(&docs, &ident, "Call", params, args, borrows)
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
                        Borrows {
                            args: false,
                            answer: self.is_lifetime(ty),
                        },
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
                    let borrows = Borrows {
                        args: self.is_lifetime(ty),
                        answer: write_err_ty.as_ref().is_some_and(|ty| self.is_lifetime(ty)),
                    };
                    let ty = ty_def(self.cx.api_bundle, ty, false, self.arg_pos())
                        .expect("a type the walker resolved");
                    let params = quote! { , #ident: #ty };
                    let args = quote! { #ident };
                    methods.extend(self.request(&docs, &name, "Write", params, args, borrows));
                }
                methods.extend(embedded_observe::methods(self, &ident, ty));
                methods
            }
            ApiItemKindOwned::Trait { .. } => self.level(&ident),
            ApiItemKindOwned::Stream { is_up: true, .. } | ApiItemKindOwned::StreamFn { .. } => {
                let stream = item.kind.as_stream_fn().expect("a stream");
                embedded_stream::methods(self, &ident, &stream)
            }
            ApiItemKindOwned::Stream { .. } | ApiItemKindOwned::FlowSink { .. } => {
                let sink = self.sink().expect("a sink");
                embedded_sink::methods(self, &ident, sink)
            }
            // this client has none, see the module
            _ => return quote! {},
        };
        let valid_indices = self.is_array().then(|| {
            let name = format_ident!("{ident}_valid_indices");
            let docs = [format!(" Reads which elements `{ident}` has.")];
            let request = RequestFn {
                name: &name,
                params: quote! {},
                chain: self.path.call(&ident, "array_path", false),
                path_len: self.path.of_id().chain().len(),
                ty: quote! { request::#ident::ValidIndices },
                since: self.since,
                args: quote! { () },
                borrows_args: false,
                borrows_answer: true,
            };
            self.receiver.request(&docs, request)
        });
        quote! {
            #of_kind
            #valid_indices
        }
    }

    /// What the item needs beside the client struct of its level.
    fn beside(&self) -> TokenStream {
        let ident = Ident::new(&self.item.ident, Span::call_site());
        if let Some(sink) = self.sink() {
            return embedded_sink::sink_of(self.cx.api_bundle, &ident, sink);
        }
        match self.item.kind.as_stream_fn() {
            Some(stream) => embedded_stream::stream_of(self.cx.api_bundle, &ident, &stream),
            None => quote! {},
        }
    }

    fn sink(&self) -> Option<SinkItem<'_>> {
        match &self.item.kind {
            ApiItemKindOwned::Stream { ty, is_up: false } => Some(SinkItem {
                ty,
                is_credit: false,
            }),
            ApiItemKindOwned::FlowSink { ty, flow } => Some(SinkItem {
                ty,
                is_credit: *flow == FlowControl::Credit,
            }),
            _ => None,
        }
    }

    /// The revision the item appeared in, as the client's functions take it.
    pub(super) fn since(&self) -> TokenStream {
        optional_version(self.since)
    }

    pub(super) fn is_lifetime(&self, ty: &TypeOwned) -> bool {
        self.cx
            .api_bundle
            .is_lifetime(ty)
            .expect("a type the walker resolved")
    }

    /// How arguments are named: a blocking call writes them at once, an async one keeps them, for `'i`.
    fn arg_pos(&self) -> TyPos {
        match self.receiver.front {
            Front::Blocking => TyPos::Arg,
            Front::Async => TyPos::Def,
        }
    }

    pub(super) fn is_array(&self) -> bool {
        self.item.multiplicity != Multiplicity::Flat
    }

    /// The parameter of an array's element, after `self`.
    pub(super) fn index_param(&self) -> TokenStream {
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
        self.args_at(method, args, self.arg_pos())
    }

    pub(super) fn args_at(
        &self,
        method: &Ident,
        args: &[ArgumentOwned],
        pos: TyPos,
    ) -> (TokenStream, TokenStream) {
        if args.is_empty() {
            return (quote! {}, quote! { () });
        }
        let idents: Vec<_> = args
            .iter()
            .map(|arg| Ident::new(&arg.ident, Span::call_site()))
            .collect();
        let tys = args.iter().map(|arg| {
            ty_def(self.cx.api_bundle, &arg.ty, false, pos).expect("a type the walker resolved")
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
    pub(super) fn request(
        &self,
        docs: &[String],
        name: &Ident,
        ty: &str,
        params: TokenStream,
        args: TokenStream,
        borrows: Borrows,
    ) -> TokenStream {
        let (item, ty) = (
            Ident::new(&self.item.ident, Span::call_site()),
            Ident::new(ty, Span::call_site()),
        );
        let index = self.index_param();
        let request = RequestFn {
            name,
            params: quote! { #index #params },
            chain: self.path.call(&item, "path", self.is_array()),
            path_len: self.path.of_item(self.item).chain().len(),
            ty: quote! { request::#item::#ty },
            since: self.since,
            args,
            borrows_args: borrows.args,
            borrows_answer: borrows.answer,
        };
        self.receiver.request(docs, request)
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
        let Receiver {
            front,
            this,
            lifetime,
        } = self.receiver;
        // the root owns the connection, a level below has it borrowed already
        let is_borrowed = *front == Front::Blocking && self.path.chain().is_empty();
        let connection = if is_borrowed {
            quote! { &mut self.client }
        } else {
            quote! { self.client }
        };
        let of_client = match front {
            Front::Blocking => quote! { <#lifetime, 'b, L, C> },
            Front::Async => quote! { <#lifetime, C> },
        };
        quote! {
            #(#[doc = #docs])*
            pub fn #ident(#this #index) -> #mod_name::#client #of_client {
                #chain
                #mod_name::#client {
                    index_chain,
                    client: #connection,
                }
            }
        }
    }
}
