//! A local trait reached by path with bytes (CLT-90): `<Root>ByPath<T>` implements `wire_weaver::by_path::ByPath`
//! for any implementor `T` of the root's local trait, `Authorized` included. A request walks the path through the
//! levels' accessors, decodes the arguments or the written value from their bytes, calls the trait's function and
//! encodes what it answers, as the wire carries it: a caller with argument bytes (JSON turned into them by
//! `ww_json`, a mount forwarder) needs no server and no client in between.
//!
//! Every level reached gets a function `__<root>_by_path_<n>`, generic over its trait's implementor, and a module
//! with the structs of its methods' arguments, the same ones a server decodes. A sink takes its items as their
//! bytes, decoded one by one as the implementation reads them. A path below a mount slot goes to the slot's view.
//! A counted or reliable stream opens with its items' positions and resumes from a cursor (CLT-88). A batched stream
//! gives its items one by one, a timed one each as its `Timed` value (CLT-89). A level's properties are
//! observed at its path through their `observe_<name>` functions (CLT-111). The presence changes of a slot have no path
//! operation and answer `Unimplemented`.
use crate::codegen::CodegenBundle;
use crate::codegen::api_common::{args_struct_ident, args_structs};
use crate::codegen::local_trait::{
    KeyedTypes, LocalFn, LocalFnKind, LocalLevel, TraitPaths, index_ty, local_level,
};
use crate::codegen::ty_def::{TyPos, ty_def};
use convert_case::{Case, Casing};
use proc_macro2::{Ident, Literal, Span, TokenStream};
use quote::quote;
use ww_self::{ApiItemKindOwned, ApiItemOwned, ApiLevelOwned, Batching, Delivery, TypeOwned};

/// One level to dispatch: its local trait and what it has.
struct Reached<'b> {
    local: LocalLevel<'b>,
    trait_path: TokenStream,
}

/// The levels reached from the root, each once, the root first.
fn reached<'b>(
    api_bundle: &'b CodegenBundle<'b>,
    paths: &TraitPaths<'_>,
) -> Result<Vec<Reached<'b>>, String> {
    let mut out: Vec<Reached<'b>> = vec![];
    let mut queue = vec![&api_bundle.root];
    while let Some(level) = queue.pop() {
        if out.iter().any(|r| same(r.local.level, level)) {
            continue;
        }
        let local = local_level(api_bundle, level, true)?;
        for a in &local.accessors {
            queue.push(a.level);
        }
        let trait_path = paths.path(api_bundle, level, false)?;
        out.push(Reached { local, trait_path });
    }
    Ok(out)
}

fn same(a: &ApiLevelOwned, b: &ApiLevelOwned) -> bool {
    a.crate_idx == b.crate_idx && a.trait_name == b.trait_name
}

/// `<root>ByPath` and the dispatch functions of every level reached from the root, where the root's local trait
/// `root` is generated (its `Send` form only: `ByPath` is `Send + Sync`).
pub(crate) fn gen_by_path(
    api_bundle: &CodegenBundle<'_>,
    paths: &TraitPaths<'_>,
    root: &Ident,
) -> Result<TokenStream, String> {
    let levels = reached(api_bundle, paths)?;
    let snake = root.to_string().to_case(Case::Snake);
    let fn_name = |n: usize| Ident::new(&format!("__{snake}_by_path_{n}"), Span::call_site());
    let mod_name = |n: usize| Ident::new(&format!("__{snake}_by_path_args_{n}"), Span::call_site());
    let index_of = |level: &ApiLevelOwned| {
        levels
            .iter()
            .position(|r| same(r.local.level, level))
            .expect("every level reached is in the list")
    };
    let mut ts = TokenStream::new();
    for (n, r) in levels.iter().enumerate() {
        let level_gen = Gen {
            api_bundle,
            r,
            args_mod: mod_name(n),
            child_fn: &|level| fn_name(index_of(level)),
        };
        ts.extend(level_gen.level(&fn_name(n))?);
    }
    let wrapper = Ident::new(&format!("{root}ByPath"), Span::call_site());
    let root_fn = fn_name(0);
    let doc = format!(
        " Any implementor of [{root}] reached by path with the bytes of arguments and values (CLT-90): methods, \
         property reads, writes and observing, streams, sinks, valid indices, `keyed!` companions and requests into mount slots, \
         as `wire_weaver::by_path::ByPath`. Wrap an `Authorized` implementor to have the hook asked."
    );
    ts.extend(quote! {
        #[doc = #doc]
        pub struct #wrapper<T> {
            inner: T,
            api: ::core::option::Option<::std::sync::Arc<wire_weaver::ww_self::ApiBundleOwned>>,
        }

        impl<T> #wrapper<T> {
            /// `inner` by path, without the API's model.
            pub fn new(inner: T) -> Self {
                #wrapper { inner, api: None }
            }

            /// With the API's model, which [wire_weaver::by_path::ByPath::api] answers.
            pub fn with_api(mut self, api: ::std::sync::Arc<wire_weaver::ww_self::ApiBundleOwned>) -> Self {
                self.api = Some(api);
                self
            }

            /// The implementor requests go to.
            pub fn inner(&self) -> &T {
                &self.inner
            }
        }

        impl<T: #root> wire_weaver::by_path::ByPath for #wrapper<T> {
            fn api(&self) -> ::core::option::Option<::std::sync::Arc<wire_weaver::ww_self::ApiBundleOwned>> {
                self.api.clone()
            }

            fn request<'a>(
                &'a self,
                cx: &'a wire_weaver::CallContext,
                path: &'a [u32],
                op: wire_weaver::by_path::PathOp,
            ) -> wire_weaver::call::BoxFuture<'a, Result<wire_weaver::by_path::PathAnswer, wire_weaver::call::Error>> {
                #root_fn(&self.inner, cx, path, op)
            }
        }
    });
    Ok(ts)
}

struct Gen<'g> {
    api_bundle: &'g CodegenBundle<'g>,
    r: &'g Reached<'g>,
    /// The module of the level's argument structs.
    args_mod: Ident,
    child_fn: &'g dyn Fn(&ApiLevelOwned) -> Ident,
}

impl Gen<'_> {
    fn level(&self, ident: &Ident) -> Result<TokenStream, String> {
        let trait_path = &self.r.trait_path;
        let level = self.r.local.level;
        let args_mod = &self.args_mod;
        let mut structs = args_structs(self.api_bundle, level, false, &quote! { pub(crate) });
        let mut arms = vec![];
        for item in &level.items {
            if let ApiItemKindOwned::Keys { .. } = item.kind {
                let keys = ww_self::keys::keys_level(level, item)
                    .map_err(|e| format!("`{}`: {e:?}", item.ident))?;
                let keys_mod = Ident::new(&format!("keys_{}", item.ident), Span::call_site());
                let keys_structs =
                    args_structs(self.api_bundle, &keys, false, &quote! { pub(crate) });
                structs.extend(quote! {
                    pub(super) mod #keys_mod {
                        use wire_weaver::shrink_wrap::prelude::*;
                        #keys_structs
                    }
                });
            }
            if let Some(arm) = self.item(item)? {
                let id = Literal::u32_unsuffixed(item.id.0);
                arms.push(quote! { #id => { #arm } });
            }
        }
        let observe = self.observe();
        Ok(quote! {
            #[doc(hidden)]
            mod #args_mod {
                use wire_weaver::shrink_wrap::prelude::*;
                #structs
            }

            #[doc(hidden)]
            fn #ident<'a, L: #trait_path>(
                ww_level: &'a L,
                cx: &'a wire_weaver::CallContext,
                path: &'a [u32],
                op: wire_weaver::by_path::PathOp,
            ) -> wire_weaver::call::BoxFuture<'a, Result<wire_weaver::by_path::PathAnswer, wire_weaver::call::Error>> {
                ::std::boxed::Box::pin(async move {
                    use wire_weaver::by_path::{self as bp, PathAnswer, PathOp};
                    let ::core::option::Option::Some((&id, rest)) = path.split_first() else {
                        #observe
                    };
                    let _ = (ww_level, cx, rest, &op);
                    match id {
                        #(#arms)*
                        _ => Err(bp::no_item(path)),
                    }
                })
            }
        })
    }

    /// The answer at the level's own path: its properties observed, or no item.
    fn observe(&self) -> TokenStream {
        let trait_path = &self.r.trait_path;
        let mut arms = vec![];
        let mut others = vec![];
        for item in &self.r.local.level.items {
            let id = Literal::u32_unsuffixed(item.id.0);
            match self.fn_of(item, LocalFnKind::Observe) {
                Some(f) => {
                    let ident = &f.ident;
                    arms.push(quote! {
                        #id => if observation.takes(property) {
                            observation.add(#id, #trait_path::#ident(ww_level, cx).await?);
                        },
                    });
                }
                None => others.push(id),
            }
        }
        let others = (!others.is_empty()).then(|| {
            quote! { #(#others)|* => observation.refuse(property.index, ObserveRefusal::NotObservable), }
        });
        quote! {
            use wire_weaver::observe::{LocalObservation, ObserveRefusal};
            let PathOp::Observe(properties) = op else {
                return Err(bp::no_item(path));
            };
            let mut observation = LocalObservation::new();
            for property in properties {
                if !observation.is_first(property.index) {
                    continue;
                }
                match property.index {
                    #(#arms)*
                    #others
                    _ => observation.refuse(property.index, ObserveRefusal::NoSuchIndex),
                }
            }
            return Ok(PathAnswer::Observed(observation.finish()));
        }
    }

    /// The functions of the item at `item` of the level.
    fn fns(&self, item: &ApiItemOwned) -> Vec<&LocalFn> {
        let local = &self.r.local;
        let index = local
            .level
            .items
            .iter()
            .position(|i| std::ptr::eq(i, item))
            .expect("an item of the level");
        local.fns.iter().filter(|f| f.item == index).collect()
    }

    fn fn_of(&self, item: &ApiItemOwned, kind: LocalFnKind) -> Option<&LocalFn> {
        self.fns(item).into_iter().find(|f| f.kind == kind)
    }

    /// The statements taking an element's index from `rest` into `index`, as the trait takes it (`ty`).
    fn split_index(ty: Option<&TokenStream>) -> TokenStream {
        match ty {
            Some(ty) => quote! {
                let (index, rest) = bp::split_index(path, rest)?;
                let index: #ty = bp::own_index(index)?;
            },
            None => quote! {},
        }
    }

    /// Valid indices of an array: a read at the array's own path.
    fn valid_indices(&self, item: &ApiItemOwned) -> TokenStream {
        let Some(f) = self.fn_of(item, LocalFnKind::ValidIndices) else {
            return quote! {};
        };
        let trait_path = &self.r.trait_path;
        let ident = &f.ident;
        quote! {
            if rest.is_empty() && op.is_read() {
                return Ok(PathAnswer::Bytes(bp::encode(&#trait_path::#ident(ww_level, cx).await?)?));
            }
        }
    }

    /// The decoding of the arguments of `f` from `bytes`, and the arguments as passed.
    fn args(
        &self,
        item: &ApiItemOwned,
        f: &LocalFn,
        args: &[ww_self::ArgumentOwned],
    ) -> (TokenStream, Vec<TokenStream>) {
        if args.is_empty() {
            return (quote! { let _ = bytes; }, vec![]);
        }
        let args_mod = &self.args_mod;
        let ty = args_struct_ident(&item.ident, false);
        if let [arg] = args
            && arg.is_flatten()
        {
            return (
                quote! { let args: #args_mod::#ty = bp::decode_args(&bytes)?; },
                vec![quote! { args }],
            );
        }
        let names = f.args.iter().map(|(n, _)| quote! { args.#n }).collect();
        (
            quote! { let args: #args_mod::#ty = bp::decode_args(&bytes)?; },
            names,
        )
    }

    fn item(&self, item: &ApiItemOwned) -> Result<Option<TokenStream>, String> {
        let api_bundle = self.api_bundle;
        let trait_path = &self.r.trait_path;
        let index_ty = index_ty(api_bundle, &item.multiplicity);
        let array = index_ty.is_some();
        let split = Self::split_index(index_ty.as_ref());
        let valid = if array {
            self.valid_indices(item)
        } else {
            quote! {}
        };
        let index = if array {
            vec![quote! { index }]
        } else {
            vec![]
        };
        Ok(Some(match &item.kind {
            ApiItemKindOwned::Method {
                args, return_ty, ..
            } => {
                let Some(f) = self.fn_of(item, LocalFnKind::Method) else {
                    return Ok(None);
                };
                let ident = &f.ident;
                let (decode, names) = self.args(item, f, args);
                let call =
                    quote! { #trait_path::#ident(ww_level, cx, #(#index,)* #(#names),*).await };
                let answer = match return_ty.as_ref().map(|t| t.get_in_line(api_bundle)) {
                    None => quote! { { #call?; ::std::vec::Vec::new() } },
                    Some(Ok(TypeOwned::Result { .. })) => {
                        quote! { bp::encode(&bp::api_result(#call)?)? }
                    }
                    Some(_) => quote! { bp::encode(&#call?)? },
                };
                quote! {
                    #valid
                    #split
                    match op {
                        PathOp::Call(bytes) => {
                            bp::ends(path, rest)?;
                            #decode
                            Ok(PathAnswer::Bytes(#answer))
                        }
                        op => Err(bp::not_done(&op, path)),
                    }
                }
            }
            ApiItemKindOwned::Property {
                ty, write_err_ty, ..
            } => {
                let read = self.fn_of(item, LocalFnKind::Read).map(|f| {
                    let ident = &f.ident;
                    quote! {
                        PathOp::Read => {
                            bp::ends(path, rest)?;
                            Ok(PathAnswer::Bytes(bp::encode(&#trait_path::#ident(ww_level, cx, #(#index),*).await?)?))
                        }
                    }
                });
                let write = self.fn_of(item, LocalFnKind::Write).map(|f| {
                    let ident = &f.ident;
                    let ty = ty_def(api_bundle, ty, true, TyPos::Arg).expect("the trait has it");
                    let call =
                        quote! { #trait_path::#ident(ww_level, cx, #(#index,)* value).await };
                    // a property with an error type answers its `Result<(), E>`, as a method does
                    let answer = match write_err_ty {
                        Some(_) => quote! { bp::encode(&bp::api_result(#call)?)? },
                        None => quote! { { #call?; ::std::vec::Vec::new() } },
                    };
                    quote! {
                        PathOp::Write(bytes) => {
                            bp::ends(path, rest)?;
                            let value: #ty = bp::decode(&bytes)?;
                            Ok(PathAnswer::Bytes(#answer))
                        }
                    }
                });
                if read.is_none() && write.is_none() {
                    return Ok(None);
                }
                quote! {
                    #valid
                    #split
                    match op {
                        #read
                        #write
                        op => Err(bp::not_done(&op, path)),
                    }
                }
            }
            ApiItemKindOwned::Stream { is_up: true, .. } | ApiItemKindOwned::StreamFn { .. } => {
                let stream = item.kind.as_stream_fn().expect("a stream");
                let Some(f) = self.fn_of(item, LocalFnKind::Stream) else {
                    return Ok(None);
                };
                let ident = &f.ident;
                let (decode, names) = self.args(item, f, stream.args);
                let call =
                    quote! { #trait_path::#ident(ww_level, cx, #(#index,)* #(#names),*).await? };
                // a counted or reliable stream's items come with positions; a timed batched stream's item is its
                // `Timed` value, time and value, one by one as the batches carry them (CLT-89)
                let timed = stream.batched == Some(Batching::Timed);
                let variant = match stream.delivery {
                    Delivery::Plain => quote! { PathAnswer::Stream },
                    Delivery::Counted | Delivery::Reliable => quote! { PathAnswer::Positioned },
                };
                let encode = |items: TokenStream| match (stream.delivery, timed) {
                    (Delivery::Plain, _) => {
                        quote! { bp::encode_items(#items, ::core::convert::identity) }
                    }
                    (_, false) => quote! { bp::encode_positioned(#items) },
                    (_, true) => quote! { bp::encode_positioned_timed(#items) },
                };
                let items = encode(quote! { items });
                let answer = match stream.return_ty.map(|t| t.get_in_line(api_bundle)) {
                    Some(Ok(TypeOwned::Result { ok_ty, err_ty })) => {
                        let ok_ty =
                            ty_def(api_bundle, ok_ty, true, TyPos::Arg).expect("the trait has it");
                        let err_ty =
                            ty_def(api_bundle, err_ty, true, TyPos::Arg).expect("the trait has it");
                        quote! {
                            match #call {
                                Ok((opened, items)) => #variant {
                                    opened: bp::encode(&Result::<#ok_ty, #err_ty>::Ok(opened))?,
                                    items: #items,
                                },
                                Err(e) => PathAnswer::Bytes(bp::encode(&Result::<#ok_ty, #err_ty>::Err(e))?),
                            }
                        }
                    }
                    Some(_) => quote! {{
                        let (opened, items) = #call;
                        #variant { opened: bp::encode(&opened)?, items: #items }
                    }},
                    None => {
                        let items = encode(call);
                        quote! { #variant { opened: ::std::vec::Vec::new(), items: #items } }
                    }
                };
                let resume = self.fn_of(item, LocalFnKind::StreamResume).map(|f| {
                    let ident = &f.ident;
                    let items = encode(
                        quote! { #trait_path::#ident(ww_level, cx, #(#index,)* cursor).await? },
                    );
                    quote! {
                        PathOp::Resume(cursor) => {
                            bp::ends(path, rest)?;
                            Ok(#variant { opened: ::std::vec::Vec::new(), items: #items })
                        }
                    }
                });
                quote! {
                    #valid
                    #split
                    match op {
                        PathOp::Open(bytes) => {
                            bp::ends(path, rest)?;
                            #decode
                            Ok(#answer)
                        }
                        #resume
                        op => Err(bp::not_done(&op, path)),
                    }
                }
            }
            ApiItemKindOwned::Trait { .. } => {
                let local = &self.r.local;
                let Some(a) = local
                    .accessors
                    .iter()
                    .find(|a| std::ptr::eq(&local.level.items[a.item], item))
                else {
                    return Ok(None);
                };
                let accessor = &a.ident;
                let child = (self.child_fn)(a.level);
                if array {
                    quote! {
                        #valid
                        #split
                        let ww_child = #trait_path::#accessor(ww_level, index)?;
                        #child(&ww_child, cx, rest, op).await
                    }
                } else {
                    quote! { #child(&#trait_path::#accessor(ww_level), cx, rest, op).await }
                }
            }
            ApiItemKindOwned::Mount { .. } => {
                let Some(f) = self.fn_of(item, LocalFnKind::Mount) else {
                    return Ok(None);
                };
                let ident = &f.ident;
                quote! {
                    #valid
                    #split
                    let view = #trait_path::#ident(ww_level, cx, #(#index),*).await?;
                    match rest.split_first() {
                        Some((&wire_weaver::ww_self::mount::PRESENCE, [])) => match op {
                            PathOp::Read => Ok(PathAnswer::Bytes(bp::encode(&view.presence(cx).await?)?)),
                            op => Err(bp::not_done(&op, path)),
                        },
                        Some((&wire_weaver::ww_self::mount::API, rest)) => match op {
                            // the caller names the API its path below the slot is of
                            PathOp::InMount { api, op } => view.for_api_hash(api).request(cx, rest, *op).await,
                            op => view.request(cx, rest, op).await,
                        },
                        _ => Err(bp::no_item(path)),
                    }
                }
            }
            ApiItemKindOwned::Keys { of, .. } => {
                let level = self.r.local.level;
                let array = level.items.iter().find(|i| i.id == *of).ok_or_else(|| {
                    format!("keyed! `{}`: no item {} in the level", item.ident, of.0)
                })?;
                let types = KeyedTypes::new(api_bundle, array, item)?;
                let fns = self.fns(item);
                let find = |kind| fns.iter().find(|f| f.kind == kind).map(|f| &f.ident);
                let (Some(index_of), Some(key), Some(keys)) = (
                    find(LocalFnKind::IndexOf),
                    find(LocalFnKind::Key),
                    find(LocalFnKind::Keys),
                ) else {
                    return Ok(None);
                };
                let keys_mod = Ident::new(&format!("keys_{}", item.ident), Span::call_site());
                let args_mod = &self.args_mod;
                let args_ty = args_struct_ident("index_of", false);
                let split = Self::split_index(Some(&types.index));
                let event_path = &types.event_path;
                // the wire's index of an array declared `name[]` is a `UNib32`, the trait's a `u32`
                let (to_wire, event_to_wire) = if types.unib_index {
                    (
                        quote! { .map(wire_weaver::shrink_wrap::UNib32) },
                        quote! {
                            |event| match event {
                                #event_path::Added { index, key } => #event_path::Added { index: wire_weaver::shrink_wrap::UNib32(index), key },
                                #event_path::Removed { index } => #event_path::Removed { index: wire_weaver::shrink_wrap::UNib32(index) },
                                #event_path::Unknown(other) => #event_path::Unknown(other),
                            }
                        },
                    )
                } else {
                    (quote! {}, quote! { ::core::convert::identity })
                };
                quote! {
                    let ::core::option::Option::Some((&companion, rest)) = rest.split_first() else {
                        return Err(bp::no_item(path));
                    };
                    match (companion, op) {
                        (wire_weaver::ww_self::keys::INDEX_OF, PathOp::Call(bytes)) => {
                            bp::ends(path, rest)?;
                            let args: #args_mod::#keys_mod::#args_ty = bp::decode_args(&bytes)?;
                            let index = #trait_path::#index_of(ww_level, cx, args.key).await?;
                            Ok(PathAnswer::Bytes(bp::encode(&index #to_wire)?))
                        }
                        (wire_weaver::ww_self::keys::KEY, PathOp::Read) => {
                            #split
                            bp::ends(path, rest)?;
                            Ok(PathAnswer::Bytes(bp::encode(&#trait_path::#key(ww_level, cx, index).await?)?))
                        }
                        (wire_weaver::ww_self::keys::KEYS, PathOp::Open(_)) => {
                            bp::ends(path, rest)?;
                            let items = #trait_path::#keys(ww_level, cx).await?;
                            Ok(PathAnswer::Stream { opened: ::std::vec::Vec::new(), items: bp::encode_items(items, #event_to_wire) })
                        }
                        (wire_weaver::ww_self::keys::INDEX_OF | wire_weaver::ww_self::keys::KEY | wire_weaver::ww_self::keys::KEYS, op) => {
                            Err(bp::not_done(&op, path))
                        }
                        _ => Err(bp::no_item(path)),
                    }
                }
            }
            ApiItemKindOwned::Stream { is_up: false, ty }
            | ApiItemKindOwned::FlowSink { ty, .. } => {
                let Some(f) = self.fn_of(item, LocalFnKind::Sink) else {
                    return Ok(None);
                };
                let ident = &f.ident;
                // a byte slice's item is the bytes themselves, as the client sends them
                let decode = if ty.is_byte_slice(api_bundle).map_err(|e| format!("{e:?}"))? {
                    quote! { |bytes| Ok(wire_weaver::shrink_wrap::tail_bytes::TailBytesOwned(bytes)) }
                } else {
                    let ty = ty_def(api_bundle, ty, true, TyPos::Arg).expect("the trait has it");
                    quote! { |bytes| bp::decode::<#ty>(&bytes) }
                };
                quote! {
                    #valid
                    #split
                    match op {
                        PathOp::Sink(items) => {
                            bp::ends(path, rest)?;
                            bp::sink(items, #decode, |items| #trait_path::#ident(ww_level, cx, #(#index,)* items)).await?;
                            Ok(PathAnswer::Bytes(::std::vec::Vec::new()))
                        }
                        op => Err(bp::not_done(&op, path)),
                    }
                }
            }
        }))
    }
}
