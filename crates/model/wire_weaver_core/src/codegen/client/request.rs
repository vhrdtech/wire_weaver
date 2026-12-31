//! The requests of a generated client, described once (CLT-117): in each trait level's module a `request` module, in
//! it a module per item with the item's `path(..)` and a type per request (`Call`, `Read`, `Write`, ..) implementing
//! `ww_client_server::request::RequestInfo`.
//!
//! The description needs neither `std` nor an allocator, whichever client it is made for: its types are the borrowed
//! ones. The std client takes its paths and names from it, `client = "requests"` generates it alone.

use crate::codegen::CodegenBundle;
use crate::codegen::api_client::{GidPaths, reaches_staged};
use crate::codegen::api_common::item_args_struct;
use crate::codegen::client::observe::observable_props;
use crate::codegen::index_chain::IndexChain;
use crate::codegen::ty_def::{TyPos, ty_def};
use crate::codegen::util;
use proc_macro2::{Ident, Literal, Span, TokenStream};
use quote::quote;
use ww_self::{
    ApiItemKindOwned, ApiItemOwned, ApiLevelOwned, Delivery, FlowControl, Multiplicity,
    PropertyAccess, StreamFnRef, TypeOwned,
};

/// How the author sets a client's `SLOT_LEN`, `ww_codegen!(.., slot_len = ..)`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SlotLen {
    /// `"auto"`: the longest request or answer of the API; a type without a bound is a compile error.
    Auto,
    /// The author's number of bytes.
    Bytes(usize),
}

/// What the requests of every level of one client share.
pub(crate) struct Requests<'a, 'b> {
    pub(crate) api_bundle: &'a CodegenBundle<'b>,
    /// How the generated code names `ww_client_server`.
    pub(crate) runtime: TokenStream,
    pub(crate) level_mods: LevelMods,
}

/// What the module of a level below the root is named after.
#[derive(Copy, Clone, PartialEq)]
pub(crate) enum LevelMods {
    /// Its trait: `my_api_leds`.
    Trait,
    /// The item, in the module of the level that has it: `leds`.
    Item,
}

impl Requests<'_, '_> {
    /// The module of `level`, which is the one of `item`.
    fn level_mod(&self, item: &ApiItemOwned, level: &ApiLevelOwned) -> Ident {
        match self.level_mods {
            LevelMods::Trait => util::mod_name(level, self.api_bundle),
            LevelMods::Item => Ident::new(&item.ident.to_lowercase(), Span::call_site()),
        }
    }
}

/// The path of a level.
#[derive(Clone)]
pub(crate) struct LevelPath {
    /// Its ids, `u32::MAX` for an array index.
    ids: Vec<u32>,
    chain: IndexChain,
    /// The trait the path starts at, `None` for the API's root.
    from_trait: Option<GidPaths>,
}

impl LevelPath {
    pub(crate) fn new(chain: IndexChain, from_trait: Option<GidPaths>) -> Self {
        Self {
            ids: vec![],
            chain,
            from_trait,
        }
    }

    pub(crate) fn chain(&self) -> IndexChain {
        self.chain
    }

    /// Whether the level is an element of an array, or below one.
    pub(crate) fn is_in_array(&self) -> bool {
        self.ids.contains(&u32::MAX)
    }

    /// Its ids, `None` when an index of an array is among them.
    pub(crate) fn fixed_ids(&self) -> Option<&[u32]> {
        (!self.is_in_array()).then_some(&self.ids)
    }

    /// The path of `item`, a level itself.
    pub(crate) fn of_item(&self, item: &ApiItemOwned) -> Self {
        let path = self.with(item.id.0);
        if is_array(item) {
            path.with(u32::MAX)
        } else {
            path
        }
    }

    /// The path of an item without an index, or of an array itself.
    pub(crate) fn of_id(&self) -> Self {
        self.with(0)
    }

    fn with(&self, id: u32) -> Self {
        let mut path = self.clone();
        path.ids.push(id);
        path.chain.increment_length();
        path
    }

    /// The `RequestPath` of a request to this path.
    fn request_path(&self) -> TokenStream {
        if self.chain.is_dynamic() {
            return quote! { RequestPath::Unknown };
        }
        let ids = self.ids.iter().map(|&id| {
            if id == u32::MAX {
                quote! { u32::MAX }
            } else {
                let id = Literal::u32_unsuffixed(id);
                quote! { #id }
            }
        });
        match &self.from_trait {
            None => quote! { RequestPath::Absolute(&[#(#ids),*]) },
            Some((full, compact, trait_name)) => quote! {
                RequestPath::Global {
                    full: &#full,
                    compact: #compact,
                    trait_name: #trait_name,
                    path_from_trait: &[#(#ids),*],
                }
            },
        }
    }

    /// The call of a path function of this level's `request` module from a method of the level's client struct,
    /// `index` the element of an array.
    pub(crate) fn call(&self, item: &Ident, function: &str, index: bool) -> TokenStream {
        let function = Ident::new(function, Span::call_site());
        let mut args = vec![];
        if self.chain.is_dynamic() {
            args.push(quote! { &self.index_chain });
        } else if !self.chain.is_empty() {
            args.push(quote! { self.index_chain });
        }
        if index {
            args.push(quote! { index });
        }
        quote! { let index_chain = request::#item::#function(#(#args),*); }
    }

    /// `pub fn <name>(index_chain, index) -> <the path>`, below this level: `id`, then the index of an array.
    fn path_fn(&self, name: &str, doc: &str, id: Option<u32>, index: bool) -> TokenStream {
        let name = Ident::new(name, Span::call_site());
        let mut params = vec![];
        if self.chain.is_dynamic() {
            params.push(quote! { index_chain: &[ResourceIndex] });
        } else if !self.chain.is_empty() {
            let len = self.chain.len();
            params.push(quote! { index_chain: [ResourceIndex; #len] });
        }
        let mut pushed = vec![];
        if let Some(id) = id {
            pushed.push(quote! { ResourceIndex::new(UNib32(#id)) });
        }
        if index {
            params.push(quote! { index: impl Into<u32> });
            pushed.push(quote! { ResourceIndex::new(UNib32(index.into())) });
        }
        let (ty, path) = if self.chain.is_dynamic() {
            (
                quote! { Vec<ResourceIndex> },
                quote! { [index_chain, &[#(#pushed),*]].concat() },
            )
        } else {
            let len = self.chain.len() + pushed.len();
            let level = (0..self.chain.len()).map(|i| quote! { index_chain[#i] });
            (
                quote! { [ResourceIndex; #len] },
                quote! { [#(#level,)* #(#pushed),*] },
            )
        };
        quote! {
            #[doc = #doc]
            pub fn #name(#(#params),*) -> #ty {
                #path
            }
        }
    }
}

/// The `request` module of a level and the requests it counts.
#[derive(Default)]
struct Items {
    modules: Vec<TokenStream>,
    /// The type of each request, from the `request` module.
    requests: Vec<TokenStream>,
    /// The `Lengths` of each level below.
    below: Vec<TokenStream>,
}

/// One request of an item.
struct Request {
    name: &'static str,
    doc: &'static str,
    form: TokenStream,
    args: TokenStream,
    output: TokenStream,
    error: TokenStream,
    value_is_result: bool,
}

impl Request {
    /// A request carrying nothing, answered with `output`.
    fn read(name: &'static str, doc: &'static str, output: TokenStream) -> Self {
        Self {
            name,
            doc,
            form: quote! { RequestForm::Read },
            args: quote! { () },
            output,
            error: infallible(),
            value_is_result: false,
        }
    }
}

fn infallible() -> TokenStream {
    quote! { core::convert::Infallible }
}

fn is_array(item: &ApiItemOwned) -> bool {
    matches!(item.multiplicity, Multiplicity::Array { .. })
}

/// The module of a level holding nothing but its `request` module and the levels below: of every level with
/// `client = "requests"`, and of one the std client reaches through a shared client (CLT-68).
pub(crate) fn level_module(cx: &Requests, level: &ApiLevelOwned, path: &LevelPath) -> TokenStream {
    let mod_name = util::mod_name(level, cx.api_bundle);
    let source_marker = util::source_marker(level, cx.api_bundle);
    let requests = level_requests(cx, level, path);
    let below = level.items.iter().filter_map(|item| {
        let below = matches!(item.kind, ApiItemKindOwned::Trait { .. })
            .then(|| item.get_as_level(cx.api_bundle).expect("api level"))?;
        Some(level_module(cx, below, &path.of_item(item)))
    });
    let doc = format!(" The requests of `{}`.", level.trait_name);
    quote! {
        #[doc = #doc]
        pub mod #mod_name {
            #source_marker
            #[allow(unused_imports)]
            use super::*;
            #[allow(unused_imports)]
            use wire_weaver::shrink_wrap::prelude::*;

            #requests
            #(#below)*
        }
    }
}

/// The `request` module of a level.
pub(crate) fn level_requests(
    cx: &Requests,
    level: &ApiLevelOwned,
    path: &LevelPath,
) -> TokenStream {
    let Items {
        mut modules,
        mut requests,
        below,
    } = items(cx, level, path, 0);
    let runtime = &cx.runtime;
    let props = observable_props(level).len();
    let mut of_level = |name: &str, request: Request| {
        let module = Ident::new(name, Span::call_site());
        let ty = Ident::new(request.name, Span::call_site());
        requests.push(quote! { #module::#ty });
        let path_fn = path.path_fn("path", " Path of the level.", None, false);
        let resource = format!("{}::{name}", level.trait_name);
        modules.push(item_module(
            cx,
            &module,
            &resource,
            0,
            path_fn,
            &[(request, path.request_path())],
        ));
    };
    if props > 0 {
        of_level(
            "observe",
            Request {
                name: "Observe",
                doc: " Observes properties of the level.",
                form: quote! { RequestForm::Observe { props: #props } },
                args: quote! { #runtime::observe::ObserveRequest<'i> },
                output: quote! { #runtime::observe::ObserveGranted<'i> },
                error: infallible(),
                value_is_result: false,
            },
        );
    }
    if reaches_staged(cx.api_bundle, level) {
        of_level(
            "commit_staged",
            Request {
                name: "Commit",
                doc: " Applies the staged properties at and under the level.",
                form: quote! { RequestForm::Commit },
                ..Request::read("Commit", "", quote! { () })
            },
        );
    }
    quote! {
        /// The requests of this trait, a module per item: its path, and a type per request with the types of the
        /// arguments and the answer and the longest messages.
        #[allow(dead_code, missing_docs, unused_imports)]
        pub mod request {
            use #runtime::max_len::RequestPath;
            use #runtime::request::{Lengths, RequestForm, RequestInfo};

            #(#modules)*

            /// The longest messages of this trait's requests and of those below it.
            pub const LENGTHS: Lengths = Lengths::all(&[
                #(Lengths::of::<#requests>(),)*
                #(#below,)*
            ]);
        }
    }
}

/// The module of each item of `level`, `nested` modules below the level's `request`.
fn items(cx: &Requests, level: &ApiLevelOwned, path: &LevelPath, nested: usize) -> Items {
    let mut all = Items::default();
    for item in &level.items {
        let ident = Ident::new(&item.ident, Span::call_site());
        let of_item = path.of_item(item);
        let mut content = path.path_fn(
            "path",
            " Path of the item.",
            Some(item.id.0),
            is_array(item),
        );
        let mut requests = vec![];
        if is_array(item) {
            let array = path.with(item.id.0);
            content.extend(path.path_fn(
                "array_path",
                " Path of the array itself.",
                Some(item.id.0),
                false,
            ));
            let valid = Request {
                form: quote! { RequestForm::ReadIndices },
                ..Request::read(
                    "ValidIndices",
                    " Reads which elements the array has.",
                    quote! { wire_weaver::ValidIndices<'i> },
                )
            };
            requests.push((valid, array.request_path()));
        }
        match &item.kind {
            ApiItemKindOwned::Trait { .. } => {
                let below = item.get_as_level(cx.api_bundle).expect("api level");
                let below = cx.level_mod(item, below);
                all.below.push(quote! { super::#below::request::LENGTHS });
                content.extend(quote! {
                    // a static of a stream or a sink names its type from the root: `request::LEVEL::ITEM::Open`
                    #[allow(unused_imports)]
                    pub use super::super::#below::request::*;
                });
            }
            ApiItemKindOwned::Mount { .. } => {
                let presence = Request::read(
                    "Presence",
                    " Reads whether an API is mounted in the slot, and which.",
                    quote! { wire_weaver::ww_api::mount::MountPresence<'i> },
                );
                let path = of_item.with(ww_self::mount::PRESENCE);
                requests.push((presence, path.request_path()));
            }
            ApiItemKindOwned::Keys { .. } => match ww_self::keys::keys_level(level, item) {
                Ok(keys) => {
                    let keys = items(cx, &keys, &of_item, nested + 1);
                    content.extend(keys.modules);
                    all.requests
                        .extend(keys.requests.iter().map(|r| quote! { #ident::#r }));
                }
                Err(e) => {
                    let msg = format!("keyed! `{}`: {e:#}", item.ident);
                    content.extend(quote! { compile_error!(#msg); });
                }
            },
            _ => {
                let (args_struct, of_kind) = item_requests(cx, item);
                content.extend(args_struct);
                if matches!(
                    item.kind,
                    ApiItemKindOwned::Stream { is_up: false, .. }
                        | ApiItemKindOwned::FlowSink { .. }
                ) {
                    content.extend(quote! {
                        /// Names the sink: a client says with it what the items are.
                        pub struct Sink;
                    });
                }
                requests.extend(of_kind.into_iter().map(|r| (r, of_item.request_path())));
            }
        }
        all.requests.extend(requests.iter().map(|(request, _)| {
            let ty = Ident::new(request.name, Span::call_site());
            quote! { #ident::#ty }
        }));
        let resource = format!("{}::{}", level.trait_name, item.ident);
        all.modules.push(item_module(
            cx, &ident, &resource, nested, content, &requests,
        ));
    }
    all
}

/// The args struct of a method, property, stream or sink, and its requests.
fn item_requests(cx: &Requests, item: &ApiItemOwned) -> (TokenStream, Vec<Request>) {
    let ty = |ty: &TypeOwned| borrowed(cx, ty);
    let args_struct = item_args_struct(cx.api_bundle, item, true, &quote! { pub });
    let (args_def, args_ty) = args_struct.unwrap_or_else(|| (quote! {}, quote! { () }));
    let requests = match &item.kind {
        ApiItemKindOwned::Method { return_ty, .. } => {
            let (output, error, value_is_result) = returned(cx, return_ty.as_ref());
            vec![Request {
                name: "Call",
                doc: " Calls the method.",
                form: quote! { RequestForm::Call },
                args: args_ty,
                output,
                error,
                value_is_result,
            }]
        }
        ApiItemKindOwned::Property {
            access,
            ty: value,
            write_err_ty,
            ..
        } => {
            let mut requests = vec![];
            if !matches!(access, PropertyAccess::WriteOnly) {
                requests.push(Request::read("Read", " Reads the property.", ty(value)));
            }
            if matches!(
                access,
                PropertyAccess::ReadWrite { .. } | PropertyAccess::WriteOnly
            ) {
                requests.push(Request {
                    name: "Write",
                    doc: " Writes the property.",
                    form: quote! { RequestForm::Write },
                    args: ty(value),
                    output: quote! { () },
                    error: write_err_ty.as_ref().map_or_else(infallible, ty),
                    value_is_result: false,
                });
            }
            requests
        }
        ApiItemKindOwned::Stream { is_up: true, .. } | ApiItemKindOwned::StreamFn { .. } => {
            stream_requests(cx, item.kind.as_stream_fn().expect("a stream"), args_ty)
        }
        ApiItemKindOwned::FlowSink {
            flow: FlowControl::Credit,
            ..
        } => vec![stream_status(cx)],
        // what a sink takes is not a request: nothing answers it
        _ => vec![],
    };
    (args_def, requests)
}

/// Opening a stream; a counted or reliable one also resumes and has a state to read.
fn stream_requests(cx: &Requests, stream: StreamFnRef<'_>, args: TokenStream) -> Vec<Request> {
    let (output, error, value_is_result) = returned(cx, stream.return_ty);
    let mut requests = vec![Request {
        name: "Open",
        doc: " Opens the stream.",
        form: quote! { RequestForm::StreamOpen },
        args,
        output: output.clone(),
        error: error.clone(),
        value_is_result,
    }];
    if stream.delivery != Delivery::Plain {
        requests.push(Request {
            name: "Resume",
            doc: " Resumes the stream from a cursor, with the arguments the device keeps.",
            form: quote! { RequestForm::StreamResume },
            args: quote! { () },
            output,
            error,
            value_is_result,
        });
        requests.push(stream_status(cx));
    }
    requests
}

fn stream_status(cx: &Requests) -> Request {
    let runtime = &cx.runtime;
    Request::read(
        "Status",
        " Reads the state of the stream on the device.",
        quote! { #runtime::stream::StreamStatus },
    )
}

/// What an answer carries for a return type: the value, the error, and whether a whole `Result` is sent.
fn returned(cx: &Requests, return_ty: Option<&TypeOwned>) -> (TokenStream, TokenStream, bool) {
    let Some(return_ty) = return_ty else {
        return (quote! { () }, infallible(), false);
    };
    match return_ty.get_in_line(cx.api_bundle).expect("a known type") {
        TypeOwned::Result { ok_ty, err_ty } => (borrowed(cx, ok_ty), borrowed(cx, err_ty), true),
        _ => (borrowed(cx, return_ty), infallible(), false),
    }
}

/// A type in its borrowed form, its lifetime `'i`.
fn borrowed(cx: &Requests, ty: &TypeOwned) -> TokenStream {
    ty_def(cx.api_bundle, ty, false, TyPos::Def).expect("a type the walker resolved")
}

fn item_module(
    cx: &Requests,
    ident: &Ident,
    resource: &str,
    nested: usize,
    content: TokenStream,
    requests: &[(Request, TokenStream)],
) -> TokenStream {
    let runtime = &cx.runtime;
    let detail = cx.api_bundle.detail_or_infallible();
    let impls = requests.iter().map(|(request, path)| {
        let Request {
            name,
            doc,
            form,
            args,
            output,
            error,
            value_is_result,
        } = request;
        let name = Ident::new(name, Span::call_site());
        quote! {
            #[doc = #doc]
            pub struct #name;

            impl RequestInfo for #name {
                const RESOURCE: &'static str = RESOURCE;
                const FORM: RequestForm = #form;
                const PATH: RequestPath<'static> = #path;
                type Args<'i> = #args;
                type Output<'i> = #output;
                type Error<'i> = #error;
                type Detail = #detail;
                const VALUE_IS_RESULT: bool = #value_is_result;
            }
        }
    });
    // past the modules of this one, so that an item named as a crate or a type doesn't hide it
    let level = (0..nested + 2).map(|_| quote! { super:: });
    let doc = format!(" Requests of `{resource}`.");
    quote! {
        #[doc = #doc]
        pub mod #ident {
            use #(#level)* *;
            use #runtime::max_len::RequestPath;
            use #runtime::request::{RequestForm, RequestInfo};

            /// The item, as errors name it.
            pub const RESOURCE: &str = #resource;
            #content
            #(#impls)*
        }
    }
}

/// `MAX_LEN` and, when asked for, `SLOT_LEN` of a client, from the root level's requests.
pub(crate) fn len_consts(root_mod: &Ident, slot_len: Option<SlotLen>) -> TokenStream {
    let slot = slot_len.map(|slot_len| {
        let len = match slot_len {
            SlotLen::Bytes(len) => quote! { #len },
            SlotLen::Auto => quote! {
                match #root_mod::request::LENGTHS.slot {
                    Some(len) => len,
                    None => panic!(
                        "slot_len = \"auto\": a type in this API has no longest length: bound it with MaxLen or \
                         give the number of bytes, slot_len = 256"
                    ),
                }
            },
        };
        quote! {
            /// Bytes of a slot for one request of this API and its answer.
            ///
            /// Unlike [`MAX_LEN`], it leaves out the text of a common error (64 bytes at most): a client that keeps
            /// the typed part drops the text when it copies the answer into the slot. An error type of the API
            /// itself counts whole.
            #[allow(dead_code)]
            pub const SLOT_LEN: usize = #len;
        }
    });
    quote! {
        /// Longest request or answer of this API on the wire in bytes, the text of a common error included: what a
        /// receive or reassembly buffer holds.
        ///
        /// `None` when a type has no bound or the client's path is known only at run time. Stream items, observe
        /// updates and sink data are not counted.
        #[allow(dead_code)]
        pub const MAX_LEN: Option<usize> = #root_mod::request::LENGTHS.message;
        #slot
    }
}
