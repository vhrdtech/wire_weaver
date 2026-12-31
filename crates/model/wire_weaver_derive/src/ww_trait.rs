use convert_case::{Case, Casing};
use proc_macro2::{Group, Ident, Span, TokenStream, TokenTree};
use quote::{ToTokens, quote};
use std::path::{Path, PathBuf};
use syn::punctuated::Punctuated;
use syn::spanned::Spanned;
use syn::{
    Attribute, Error, Expr, FnArg, GenericArgument, ItemTrait, Lifetime, Lit, Meta, PathArguments,
    PathSegment, ReturnType, Token, TraitItem, Type, Visibility, parse2,
};
use wire_weaver_core::internal::ww_self::errors::error_list_docs;
use wire_weaver_core::internal::ww_self::{ApiBundleOwned, SafeEvent};
use wire_weaver_core::internal::{
    DetailError, ErrorListError, KeyedMacroArgs, MountMacroArgs, PropertyAccess, PropertyMacroArgs,
    StreamAndImplMacroArgs, WireVersion, array_index_ty, keys_ident, parse_local_arg,
    parse_root_args, safe_const_name,
};
use wire_weaver_core::load;

pub fn ww_trait(attr: TokenStream, item: TokenStream) -> TokenStream {
    // `local = "Name"` is read by the walker (CLT-58), checked here
    if !attr.is_empty()
        && let Err(e) = parse_local_arg(attr)
    {
        return e.to_compile_error();
    }
    ww_trait_inner(item, None)
        .map(|(tokens, _wire)| tokens)
        .unwrap_or_else(|e| e.to_compile_error())
}

/// [ww_trait] with the API root's wire version (EVO-31): from `[package.metadata.wire_weaver] wire = "w2.3"` in the
/// crate's `Cargo.toml` for a bare `#[ww_api_root]`, or `#[ww_api_root(wire = "w2.3")]` in a test crate (the walker
/// checks where each is allowed).
pub fn ww_api_root(attr: TokenStream, item: TokenStream) -> TokenStream {
    let detail_span = if attr.is_empty() {
        None
    } else {
        match parse_root_args(attr) {
            Ok(args) => args.detail.map(|ty| ty.span()),
            Err(e) => return e.to_compile_error(),
        }
    };
    let item_trait = match syn::parse2::<ItemTrait>(item.clone()) {
        Ok(item_trait) => item_trait,
        Err(e) => return e.to_compile_error(),
    };
    let (tokens, wire) = match ww_trait_inner(item, detail_span) {
        Ok(tokens_and_wire) => tokens_and_wire,
        Err(e) => return e.to_compile_error(),
    };
    let Some(wire) = wire else {
        return Error::new(
            Span::call_site(),
            "an API root declares its wire version in its crate's Cargo.toml: \
             `[package.metadata.wire_weaver]` with `wire = \"w1.0\"` for a new API (EVO-31)",
        )
        .to_compile_error();
    };
    let ident = Ident::new(
        format!("{}_WIRE_VERSION", item_trait.ident)
            .to_case(Case::Constant)
            .as_str(),
        item_trait.ident.span(),
    );
    let doc = format!(
        "Wire version of the [{}] API, `{wire}`: peers on line {} talk, `#[since]` names its revisions.",
        item_trait.ident, wire.line.0
    );
    let (line, revision) = (wire.line.0, wire.revision.0);
    quote! {
        #tokens
        #[doc = #doc]
        pub const #ident: ww_version::WireVersion = ww_version::WireVersion::new(#line, #revision);
    }
}

/// The trait's generated items, and the wire version the walker found for it. `detail_span` is the type of an API
/// root's `detail = ..`, where a refused detail type is pointed at.
fn ww_trait_inner(
    item: TokenStream,
    detail_span: Option<Span>,
) -> Result<(TokenStream, Option<WireVersion>), Error> {
    let item_trait: ItemTrait = syn::parse2(item)?;
    let trait_name = item_trait.ident.to_string();
    let crate_path = PathBuf::from(
        std::env::var("CARGO_MANIFEST_DIR").expect("env variable CARGO_MANIFEST_DIR should be set"),
    );
    // Parse fully to catch errors early - in API crates, not in user ones that depend on them.
    let api_bundle = load_own(&crate_path, &item_trait.ident).map_err(|e| {
        // a wrong #[errors(..)] list points at the name in it, a refused detail type at itself
        if let Some(list_e) = e.chain().find_map(|e| e.downcast_ref::<ErrorListError>()) {
            return Error::new(
                error_list_span(&item_trait, list_e).unwrap_or_else(Span::call_site),
                list_e.to_string(),
            );
        }
        if let Some(detail_e) = e.chain().find_map(|e| e.downcast_ref::<DetailError>()) {
            return Error::new(
                detail_span.unwrap_or_else(Span::call_site),
                detail_e.to_string(),
            );
        }
        Error::new(Span::call_site(), format!("{e:?}"))
    })?;

    let doc_trait =
        doc_trait(&item_trait, Some(&api_bundle)).map_err(|e| Error::new(Span::call_site(), e))?;
    let safe_consts = safe_consts(&item_trait)?;
    let full_gid = Ident::new(
        format!("{}_FULL_GID", item_trait.ident)
            .to_case(Case::Constant)
            .as_str(),
        item_trait.ident.span(),
    );
    let compact_gid = Ident::new(
        format!("{}_COMPACT_GID", item_trait.ident)
            .to_case(Case::Constant)
            .as_str(),
        item_trait.ident.span(),
    );
    let full_gid_doc = format!("Crate name and full version of the [{trait_name}] API.");
    let trait_ident = &item_trait.ident;
    let compact_gid_doc = format!(
        "Global ID and version of the [{trait_name}] API, if it has one in the registry, shorter on the wire than [{full_gid}]."
    );
    let ww_api = crate::crate_paths::ww_api();
    let ww_version = crate::crate_paths::ww_version();
    let tokens = quote! {
        #doc_trait
        #safe_consts
        #[doc = #full_gid_doc]
        pub const #full_gid: #ww_version::FullVersion = #ww_api::full_version!();
        #[doc = #compact_gid_doc]
        pub const #compact_gid: Option<#ww_version::CompactVersion> = #ww_api::compact_version!(#trait_ident);
    };
    Ok((tokens, api_bundle.wire))
}

/// A const for each value of the trait's `#[safe(..)]` (API-85), `MOTOR_SAFE_ENABLED_LOST: bool = false`, typed as the
/// property: a value of another type or outside its bounds is an error here, at the value, and the server reads the
/// consts. The walker checked the attributes' form already.
fn safe_consts(item_trait: &ItemTrait) -> Result<TokenStream, Error> {
    let trait_name = item_trait.ident.to_string();
    let mut consts = TokenStream::new();
    for item in &item_trait.items {
        let TraitItem::Macro(item_macro) = item else {
            continue;
        };
        let Some(safe) = item_macro.attrs.iter().find(|a| a.path().is_ident("safe")) else {
            continue;
        };
        if !item_macro.mac.path.is_ident("property") {
            continue;
        }
        let property: PropertyMacroArgs = parse2(item_macro.mac.tokens.clone())?;
        let name = property.resource_name.to_string();
        let ty = static_lifetimes(property.ty.to_token_stream());
        for value in safe.parse_args_with(Punctuated::<Expr, Token![,]>::parse_terminated)? {
            let (event, value) = match &value {
                Expr::Assign(assign) => (
                    assign.left.to_token_stream().to_string(),
                    assign.right.as_ref(),
                ),
                value => ("lost".to_string(), value),
            };
            let Some((event, _)) = SafeEvent::NAMED.iter().find(|(_, named)| *named == event)
            else {
                continue;
            };
            let ident = Ident::new(&safe_const_name(&trait_name, &name, *event), value.span());
            let doc = format!(
                "Safe value of `{name}` of [{trait_name}], from its `#[safe(..)]` (API-85)."
            );
            consts.extend(quote! {
                #[doc = #doc]
                pub const #ident: #ty = #value;
            });
        }
    }
    Ok(consts)
}

/// `ty` with every named lifetime `'static`, as the type of a const.
fn static_lifetimes(ty: TokenStream) -> TokenStream {
    let mut after_quote = false;
    ty.into_iter()
        .map(|token| match token {
            TokenTree::Ident(ident) if std::mem::take(&mut after_quote) => {
                TokenTree::Ident(Ident::new("static", ident.span()))
            }
            TokenTree::Group(group) => {
                let mut inner = Group::new(group.delimiter(), static_lifetimes(group.stream()));
                inner.set_span(group.span());
                TokenTree::Group(inner)
            }
            token => {
                after_quote = matches!(&token, TokenTree::Punct(p) if p.as_char() == '\'');
                token
            }
        })
        .collect()
}

/// The API of the trait `ident` the macro is on. In a crate with several roots (EVO-37) two of them may share a name
/// (`wire_v1::Thermo`, `wire_v2::Thermo`), so the trait is looked up in the module of the file the macro is called
/// in, and by its name alone where that doesn't find it (a trait in an in-line module, or no file known, as in some
/// IDEs).
fn load_own(crate_path: &Path, ident: &Ident) -> anyhow::Result<ApiBundleOwned> {
    let name = ident.to_string();
    let Some(modules) = file_modules(crate_path).filter(|m| !m.is_empty()) else {
        return load(crate_path, Some(name), false);
    };
    let root = format!("{}::{name}", modules.join("::"));
    load(crate_path, Some(root), false)
        .or_else(|e| load(crate_path, Some(name), false).map_err(|_| e))
}

/// The modules of the crate at `crate_path` that the file the macro is called in is: `["wire_v2"]` for
/// `src/wire_v2.rs` or `src/wire_v2/mod.rs`, empty for `src/lib.rs`; `None` when the file isn't known or not under
/// `src/`. Asked of `proc_macro` itself: `proc-macro2`'s `span-locations` feature would make every span of every
/// proc macro in the build bigger.
fn file_modules(crate_path: &Path) -> Option<Vec<String>> {
    if !proc_macro::is_available() {
        return None;
    }
    let file = proc_macro::Span::call_site().local_file()?;
    let file = if file.is_absolute() {
        file
    } else {
        std::env::current_dir().ok()?.join(file)
    };
    let file = file.canonicalize().ok()?;
    let src = crate_path.join("src").canonicalize().ok()?;
    let relative = file.strip_prefix(src).ok()?.with_extension("");
    let mut modules: Vec<String> = relative
        .components()
        .map(|c| c.as_os_str().to_string_lossy().into_owned())
        .collect();
    if modules.last().is_some_and(|m| m == "mod") || modules == ["lib"] {
        modules.pop();
    }
    Some(modules)
}

/// Rust trait of the same name as the API trait, so that rustdoc shows the API, see `ww_api::api_doc`.
///
/// Resources keep their original spans, so the compiler checks their types in the defining crate (missing
/// lifetimes, unknown types or traits), and IDEs can go to their definitions and show them on hover.
fn doc_trait(
    item_trait: &ItemTrait,
    api_bundle: Option<&ApiBundleOwned>,
) -> Result<TokenStream, String> {
    let ww_api = crate::crate_paths::ww_api();
    let mut items = TokenStream::new();
    for item in &item_trait.items {
        match item {
            TraitItem::Fn(item_fn) => {
                let docs = doc_attrs(&item_fn.attrs);
                let errors = api_bundle
                    .map(|bundle| errors_section(bundle, &item_fn.sig.ident.to_string()))
                    .unwrap_or_default();
                let since = since_note(&item_fn.attrs);
                let ident = &item_fn.sig.ident;
                let (inputs, args_note) = strip_arg_attrs(&item_fn.sig.inputs);
                let output = &item_fn.sig.output;
                let mut lifetimes = vec![];
                for arg in &inputs {
                    if let FnArg::Typed(pat_type) = arg {
                        collect_lifetimes(&pat_type.ty, &mut lifetimes);
                    }
                }
                if let ReturnType::Type(_, ty) = output {
                    collect_lifetimes(ty, &mut lifetimes);
                }
                let lifetimes = generic_lifetimes(lifetimes);
                let stream = stream_fn_note(&item_fn.attrs)?;
                let notes = notes([stream, since, args_note, meta_note(&item_fn.attrs)]);
                items.extend(quote! {
                    #(#docs)*
                    #(#[doc = #errors])*
                    #notes
                    fn #ident #lifetimes (#(#inputs),*) #output;
                });
            }
            TraitItem::Macro(item_macro) => {
                let Some(kind) = item_macro.mac.path.get_ident().map(|i| i.to_string()) else {
                    continue;
                };
                let docs = doc_attrs(&item_macro.attrs);
                let since = since_note(&item_macro.attrs);
                let tokens = item_macro.mac.tokens.clone();
                let errors_of = |name: &Ident| {
                    api_bundle
                        .map(|bundle| errors_section(bundle, &name.to_string()))
                        .unwrap_or_default()
                };
                match kind.as_str() {
                    "stream" | "sink" => {
                        let args: StreamAndImplMacroArgs =
                            parse2(tokens).map_err(|e| format!("{kind}!: {e}"))?;
                        let ident = &args.resource_name;
                        let ty = &args.type_or_trait;
                        let mut lifetimes = vec![];
                        collect_lifetimes(ty, &mut lifetimes);
                        let lifetimes = generic_lifetimes(lifetimes);
                        let (index, array) = index_arg(&args.multiplicity, &ww_api);
                        let (marker, note) = if kind == "stream" {
                            (quote! { Stream }, "Stream from the device to a client.")
                        } else {
                            (quote! { Sink }, "Sink from a client to the device.")
                        };
                        let credit = item_macro
                            .attrs
                            .iter()
                            .any(|a| a.path().is_ident("credit"))
                            .then(|| "Credit based flow control (`#[credit]`).".to_string());
                        let delivery = item_macro.attrs.iter().find_map(|a| {
                            if a.path().is_ident("counted") {
                                Some("Counted: every event has a position, losses are seen exactly (`#[counted]`).".to_string())
                            } else if a.path().is_ident("reliable") {
                                Some("Reliable: acknowledged, resent and kept on the device until received (`#[reliable]`).".to_string())
                            } else {
                                None
                            }
                        });
                        let batched = item_macro
                            .attrs
                            .iter()
                            .any(|a| a.path().is_ident("batched"))
                            .then(|| "Batched: items are sent in batches, one `Series` per event (`#[batched]`).".to_string());
                        let notes = notes([
                            Some(note.to_string()),
                            array,
                            credit,
                            delivery,
                            batched,
                            since,
                            meta_note(&item_macro.attrs),
                        ]);
                        items.extend(quote! {
                            #(#docs)*
                            #notes
                            fn #ident #lifetimes (#index) -> #ww_api::api_doc::#marker<#ty>;
                        });
                    }
                    "property" => {
                        let args: PropertyMacroArgs =
                            parse2(tokens).map_err(|e| format!("property!: {e}"))?;
                        let ident = &args.resource_name;
                        let ty = &args.ty;
                        let mut lifetimes = vec![];
                        collect_lifetimes(ty, &mut lifetimes);
                        let err_ty = args.write_err_ty.as_ref().map(|err_ty| {
                            collect_lifetimes(&Type::Path(err_ty.clone()), &mut lifetimes);
                            quote! { , #err_ty }
                        });
                        let lifetimes = generic_lifetimes(lifetimes);
                        let (index, array) = index_arg(&args.multiplicity, &ww_api);
                        let access = match (args.access, args.batched) {
                            (PropertyAccess::Const, _) => "Constant property, never changes.",
                            (PropertyAccess::ReadOnly { observe: false }, _) => {
                                "Read-only property."
                            }
                            (PropertyAccess::ReadOnly { observe: true }, true) => {
                                "Read-only property, changes and every sample can be observed."
                            }
                            (PropertyAccess::ReadOnly { observe: true }, false) => {
                                "Read-only property, changes can be observed."
                            }
                            (PropertyAccess::ReadWrite { observe: false }, _) => {
                                "Read-write property."
                            }
                            (PropertyAccess::ReadWrite { observe: true }, true) => {
                                "Read-write property, changes and every sample can be observed."
                            }
                            (PropertyAccess::ReadWrite { observe: true }, false) => {
                                "Read-write property, changes can be observed."
                            }
                            (PropertyAccess::WriteOnly, _) => "Write-only property.",
                        };
                        let notes = notes([
                            Some(access.to_string()),
                            array,
                            since,
                            meta_note(&item_macro.attrs),
                        ]);
                        let errors = errors_of(ident);
                        items.extend(quote! {
                            #(#docs)*
                            #(#[doc = #errors])*
                            #notes
                            fn #ident #lifetimes (#index) -> #ww_api::api_doc::Property<#ty #err_ty>;
                        });
                    }
                    "ww_impl" => {
                        let args: StreamAndImplMacroArgs =
                            parse2(tokens).map_err(|e| format!("ww_impl!: {e}"))?;
                        let ident = &args.resource_name;
                        let ext_trait = &args.type_or_trait;
                        let (index, array) = index_arg(&args.multiplicity, &ww_api);
                        let notes = notes([array, since, meta_note(&item_macro.attrs)]);
                        items.extend(quote! {
                            #(#docs)*
                            #notes
                            fn #ident (#index) -> impl #ext_trait;
                        });
                    }
                    "keyed" => {
                        let args: KeyedMacroArgs =
                            parse2(tokens).map_err(|e| format!("keyed!: {e}"))?;
                        let of = args.of.to_string();
                        let ident = Ident::new(&keys_ident(&of), args.of.span());
                        let index = array_index_ty(item_trait, &of)
                            .map_err(|e| format!("keyed!({of} by ..): {e}"))?
                            .map(|ty| ty.to_token_stream())
                            .unwrap_or_else(|| quote! { #ww_api::shrink_wrap::UNib32 });
                        let key = &args.key;
                        let mut lifetimes = vec![];
                        collect_lifetimes(key, &mut lifetimes);
                        let lifetimes = generic_lifetimes(lifetimes);
                        let ww_keyed = crate::crate_paths::ww_keyed();
                        let notes = notes([
                            Some(format!(
                                "Key companion of `{of}[]`: `index_of(key)`, `key[index]` and the `keys` stream."
                            )),
                            since,
                            meta_note(&item_macro.attrs),
                        ]);
                        items.extend(quote! {
                            #(#docs)*
                            #notes
                            fn #ident #lifetimes () -> #ww_api::api_doc::Keys<#ww_keyed::KeyEvent<#index, #key>>;
                        });
                    }
                    "mount" | "mounts" => {
                        let keyed = kind == "mounts";
                        let args: MountMacroArgs =
                            parse2(tokens).map_err(|e| format!("{kind}!: {e}"))?;
                        let ident = &args.name;
                        let expects = args
                            .expects
                            .as_ref()
                            .map(|expects| format!("Expected to serve the API of `{expects}`."));
                        let what = if keyed {
                            "Mount slots keyed by name: each one a level whose API is known only at run time, \
                             with a `presence` and the mounted API's root `api`."
                        } else {
                            "Mount slot: a level whose API is known only at run time, with a `presence` and the \
                             mounted API's root `api`."
                        };
                        let index = keyed.then(|| quote! { index: #ww_api::shrink_wrap::UNib32 });
                        let slot_notes = notes([
                            Some(what.to_string()),
                            expects,
                            since.clone(),
                            meta_note(&item_macro.attrs),
                        ]);
                        items.extend(quote! {
                            #(#docs)*
                            #slot_notes
                            fn #ident (#index) -> #ww_api::api_doc::Mount;
                        });
                        if keyed {
                            let keys = Ident::new(&keys_ident(&ident.to_string()), ident.span());
                            let ww_keyed = crate::crate_paths::ww_keyed();
                            let keys_notes = notes([
                                Some(format!(
                                    "Key companion of `{ident}[]`: `index_of(name)`, `key[index]` and the `keys` stream."
                                )),
                                since,
                            ]);
                            items.extend(quote! {
                                #keys_notes
                                fn #keys () -> #ww_api::api_doc::Keys<#ww_keyed::KeyEvent<#ww_api::shrink_wrap::UNib32, #ww_api::mount::MountName<'static>>>;
                            });
                        }
                    }
                    // reserved!(..) only takes up resource ids, nothing to show
                    _ => {}
                }
            }
            TraitItem::Const(item_const) => {
                let docs = doc_attrs(&item_const.attrs);
                let since = since_note(&item_const.attrs);
                let ident = &item_const.ident;
                let ty = &item_const.ty;
                let mut lifetimes = vec![];
                collect_lifetimes(ty, &mut lifetimes);
                let lifetimes = generic_lifetimes(lifetimes);
                let notes = notes([
                    Some("Constant property, never changes.".to_string()),
                    since,
                    meta_note(&item_const.attrs),
                ]);
                items.extend(quote! {
                    #(#docs)*
                    #notes
                    #[allow(non_snake_case)]
                    fn #ident #lifetimes () -> #ww_api::api_doc::Property<#ty>;
                });
            }
            _ => {}
        }
    }

    let docs = doc_attrs(&item_trait.attrs);
    let meta = meta_note(&item_trait.attrs).map(|note| quote! { #[doc = ""] #[doc = #note] });
    let vis = &item_trait.vis;
    let ident = &item_trait.ident;
    let note = format!(
        "WireWeaver API: describes the resources, it is not implemented directly, server and client code come from \
         `ww_codegen!`, see [{}::api_doc].",
        crate::crate_paths::ww_api_doc_path()
    );
    // a private trait is only used by codegen, which reads the source
    let allow_dead_code =
        (!matches!(vis, Visibility::Public(_))).then(|| quote! { #[allow(dead_code)] });
    Ok(quote! {
        #(#docs)*
        #meta
        #[doc = ""]
        #[doc = #note]
        #allow_dead_code
        #vis trait #ident {
            #items
        }
    })
}

/// `# Errors` of a method, stream function or property with `#[errors(..)]` (API-32), each entry with its variant's
/// doc line, as in the generated client's docs.
fn errors_section(api_bundle: &ApiBundleOwned, item: &str) -> Vec<String> {
    let Some(kind) = api_bundle
        .root
        .items
        .iter()
        .find(|i| i.ident == item)
        .map(|i| &i.kind)
    else {
        return vec![];
    };
    let Some(errors) = kind.error_list() else {
        return vec![];
    };
    let mut lines = vec![String::new(), " # Errors".to_string(), String::new()];
    for (name, doc) in error_list_docs(errors, kind.err_ty(api_bundle), api_bundle) {
        lines.push(match doc {
            Some(doc) => format!(" - `{name}`: {doc}"),
            None => format!(" - `{name}`"),
        });
    }
    lines
}

/// Span of the name an [ErrorListError] is about, in the method's `#[errors(..)]`, or of the attribute itself.
fn error_list_span(item_trait: &ItemTrait, e: &ErrorListError) -> Option<Span> {
    let attrs = item_trait.items.iter().find_map(|item| match item {
        TraitItem::Fn(f) if f.sig.ident == e.method => Some(&f.attrs),
        TraitItem::Macro(m) => {
            let tokens = m.mac.tokens.to_string();
            tokens
                .contains(&e.method)
                .then_some(&m.attrs)
                .filter(|attrs| attrs.iter().any(|a| a.path().is_ident("errors")))
        }
        TraitItem::Const(c) if c.ident == e.method => Some(&c.attrs),
        _ => None,
    })?;
    let attr = attrs.iter().find(|a| a.path().is_ident("errors"))?;
    let name_span = e.name.as_ref().and_then(|name| {
        let Meta::List(list) = &attr.meta else {
            return None;
        };
        find_ident(list.tokens.clone(), name)
    });
    Some(name_span.unwrap_or_else(|| attr.path().span()))
}

fn find_ident(tokens: TokenStream, name: &str) -> Option<Span> {
    for tt in tokens {
        match tt {
            TokenTree::Ident(ident) if ident == name => return Some(ident.span()),
            TokenTree::Group(group) => {
                if let Some(span) = find_ident(group.stream(), name) {
                    return Some(span);
                }
            }
            _ => {}
        }
    }
    None
}

fn doc_attrs(attrs: &[Attribute]) -> Vec<&Attribute> {
    attrs.iter().filter(|a| a.path().is_ident("doc")).collect()
}

/// The arguments without `#[default = ..]` and `#[flatten]` (EVO-22), which rustc doesn't take on a parameter, and a
/// note naming them.
fn strip_arg_attrs(
    inputs: &syn::punctuated::Punctuated<FnArg, syn::Token![,]>,
) -> (Vec<FnArg>, Option<String>) {
    let mut notes = vec![];
    let inputs = inputs
        .iter()
        .cloned()
        .map(|mut arg| {
            if let FnArg::Typed(pat_type) = &mut arg {
                let name = pat_type.pat.to_token_stream().to_string();
                pat_type.attrs.retain(|attr| {
                    if attr.path().is_ident("flatten") {
                        notes.push(format!(
                            "`{name}`'s fields are the arguments on the wire (`#[flatten]`)."
                        ));
                        false
                    } else if attr.path().is_ident("default") {
                        if let Meta::NameValue(name_value) = &attr.meta {
                            let value = name_value.value.to_token_stream().to_string();
                            notes.push(format!("`{name}` defaults to `{value}`."));
                        }
                        false
                    } else {
                        true
                    }
                });
            }
            arg
        })
        .collect();
    let note = (!notes.is_empty()).then(|| notes.join(" "));
    (inputs, note)
}

/// `#[since]` and `#[moved_from]` (EVO-40), as written: they are checked when the API is loaded.
fn since_note(attrs: &[Attribute]) -> Option<String> {
    let since = attrs
        .iter()
        .find(|a| a.path().is_ident("since"))
        .and_then(|attr| {
            if let Meta::NameValue(name_value) = &attr.meta
                && let Expr::Lit(expr_lit) = &name_value.value
                && let Lit::Str(lit_str) = &expr_lit.lit
            {
                Some(format!("Since `{}`.", lit_str.value()))
            } else {
                None
            }
        });
    let moved: Vec<String> = attrs
        .iter()
        .filter(|a| a.path().is_ident("moved_from"))
        .filter_map(|attr| match &attr.meta {
            Meta::List(list) => Some(format!(
                "`{}`",
                list.tokens
                    .to_string()
                    .replace(" . ", ".")
                    .replace(" :: ", "::")
            )),
            _ => None,
        })
        .collect();
    let moved = (!moved.is_empty()).then(|| format!("Moved from {}.", moved.join(", ")));
    match (since, moved) {
        (Some(since), Some(moved)) => Some(format!("{since} {moved}")),
        (since, moved) => since.or(moved),
    }
}

/// Note of `#[claim]`, `#[shares]`, `#[label]` (SRV-34), `#[effect]` (API-58), `#[track]` (API-71),
/// `#[staged]` (API-66), `#[lifecycle]` and `#[safe]` (API-85), as written: they are checked when the API is loaded.
fn meta_note(attrs: &[Attribute]) -> Option<String> {
    let written: Vec<_> = attrs
        .iter()
        .filter(|a| {
            [
                "claim",
                "shares",
                "label",
                "effect",
                "track",
                "staged",
                "lifecycle",
                "safe",
            ]
            .iter()
            .any(|n| a.path().is_ident(n))
        })
        .map(|a| format!("`#[{}]`", a.meta.to_token_stream()))
        .collect();
    (!written.is_empty()).then(|| {
        format!(
            "{}: metadata for the hub, `ww` and GUIs, see `docs/api/metadata.md`.",
            written.join(" ")
        )
    })
}

/// Note of a stream function (`#[stream(T, kind)] fn ..`): opening it starts a stream of `T`.
fn stream_fn_note(attrs: &[Attribute]) -> Result<Option<String>, String> {
    let Some(attr) = attrs.iter().find(|a| a.path().is_ident("stream")) else {
        return Ok(None);
    };
    let tokens = attr
        .meta
        .require_list()
        .map_err(|e| format!("#[stream(..)]: {e}"))?
        .tokens
        .to_string();
    // the item type, then the delivery and batching keywords (the type may have commas of its own)
    let mut ty = tokens.trim();
    let mut kind = "plain".to_string();
    let mut batched = None;
    while let Some((rest, last)) = ty.rsplit_once(',') {
        let last: String = last.split_whitespace().collect();
        match last.as_str() {
            "counted" | "reliable" | "plain" => kind = last,
            "batched" => batched = Some("batched"),
            "batched(untimed)" => batched = Some("batched, untimed"),
            "" => {}
            _ => break,
        }
        ty = rest.trim();
    }
    let batched = batched.map(|b| format!(" ({b})")).unwrap_or_default();
    Ok(Some(format!(
        "Stream function: calling it opens a {kind} stream of `{ty}`{batched} from the device, with this result."
    )))
}

/// Notes about a resource, added as the last paragraph of its documentation.
fn notes<const N: usize>(notes: [Option<String>; N]) -> TokenStream {
    let notes: Vec<_> = notes.into_iter().flatten().collect();
    if notes.is_empty() {
        return quote! {};
    }
    let notes = notes.join(" ");
    quote! {
        #[doc = ""]
        #[doc = #notes]
    }
}

/// `index: UNib32` (or the custom index type) for resource arrays, and a note about it.
fn index_arg(
    multiplicity: &Option<Option<PathSegment>>,
    ww_api: &TokenStream,
) -> (TokenStream, Option<String>) {
    match multiplicity {
        None => (quote! {}, None),
        Some(index_ty) => {
            let index_ty = index_ty
                .as_ref()
                .map(|ty| ty.to_token_stream())
                .unwrap_or_else(|| quote! { #ww_api::shrink_wrap::UNib32 });
            (
                quote! { index: #index_ty },
                Some("Array of resources, addressed by `index`.".to_string()),
            )
        }
    }
}

/// `<'a, 'i>` to declare on a doc trait fn, `'static` and `'_` don't need declaring.
fn generic_lifetimes(mut lifetimes: Vec<Lifetime>) -> TokenStream {
    lifetimes.retain(|l| l.ident != "static" && l.ident != "_");
    lifetimes.sort_by(|a, b| a.ident.cmp(&b.ident));
    lifetimes.dedup_by(|a, b| a.ident == b.ident);
    if lifetimes.is_empty() {
        quote! {}
    } else {
        quote! { < #(#lifetimes),* > }
    }
}

fn collect_lifetimes(ty: &Type, lifetimes: &mut Vec<Lifetime>) {
    match ty {
        Type::Path(type_path) => {
            if let Some(last) = type_path.path.segments.last()
                && let PathArguments::AngleBracketed(angle) = &last.arguments
            {
                for arg in &angle.args {
                    match arg {
                        GenericArgument::Lifetime(lifetime) => {
                            lifetimes.push(lifetime.clone());
                        }
                        GenericArgument::Type(ty) => collect_lifetimes(ty, lifetimes),
                        _ => {}
                    }
                }
            }
        }
        Type::Reference(type_reference) => {
            if let Some(lifetime) = &type_reference.lifetime {
                lifetimes.push(lifetime.clone());
            }
            collect_lifetimes(&type_reference.elem, lifetimes);
        }
        Type::Slice(type_slice) => {
            collect_lifetimes(&type_slice.elem, lifetimes);
        }
        Type::Array(type_array) => {
            collect_lifetimes(&type_array.elem, lifetimes);
        }
        Type::Tuple(type_tuple) => {
            for ty in &type_tuple.elems {
                collect_lifetimes(ty, lifetimes);
            }
        }
        _ => {}
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn doc_trait_of(src: &str) -> String {
        doc_trait(&syn::parse_str(src).unwrap(), None)
            .unwrap()
            .to_string()
    }

    /// Each `#[safe(..)]` value becomes a const of the property's type, so that rustc checks type and bounds there.
    #[test]
    fn safe_values_are_typed_consts() {
        let item = syn::parse_str(
            r#"
            trait Motor {
                #[safe(false)]
                property!(rw enabled: bool);
                #[safe(lost = Voltage::bounded(0), closed = Voltage::bounded(500))]
                property!(rw voltage: Voltage);
                #[safe("")]
                property!(wo label: &'i str);
                property!(rw speed: u8);
            }
            "#,
        )
        .unwrap();
        let expected = quote! {
            #[doc = "Safe value of `enabled` of [Motor], from its `#[safe(..)]` (API-85)."]
            pub const MOTOR_SAFE_ENABLED_LOST: bool = false;
            #[doc = "Safe value of `voltage` of [Motor], from its `#[safe(..)]` (API-85)."]
            pub const MOTOR_SAFE_VOLTAGE_LOST: Voltage = Voltage::bounded(0);
            #[doc = "Safe value of `voltage` of [Motor], from its `#[safe(..)]` (API-85)."]
            pub const MOTOR_SAFE_VOLTAGE_CLOSED: Voltage = Voltage::bounded(500);
            #[doc = "Safe value of `label` of [Motor], from its `#[safe(..)]` (API-85)."]
            pub const MOTOR_SAFE_LABEL_LOST: &'static str = "";
        };
        assert_eq!(
            safe_consts(&item).unwrap().to_string(),
            expected.to_string()
        );
    }

    #[test]
    fn docs_and_notes() {
        let out = doc_trait_of(
            r#"
            /// Motor
            pub trait Motor {
                /// Speed setpoint
                #[since = "w1.2"]
                property!(rw+observe speed: u32, SpeedError);
                reserved!(1..=3);
                /// Encoder
                #[credit]
                sink!(phases[]: Phase<'i>);
                ww_impl!(brake: ww_brake::Brake);
                const LIMIT: u32;
            }
            "#,
        );
        let expected = quote! {
            #[doc = " Motor"]
            #[doc = ""]
            #[doc = "WireWeaver API: describes the resources, it is not implemented directly, server and client code come from `ww_codegen!`, see [ww_api::api_doc]."]
            pub trait Motor {
                #[doc = " Speed setpoint"]
                #[doc = ""]
                #[doc = "Read-write property, changes can be observed. Since `w1.2`."]
                fn speed() -> ::ww_api::api_doc::Property<u32, SpeedError>;
                #[doc = " Encoder"]
                #[doc = ""]
                #[doc = "Sink from a client to the device. Array of resources, addressed by `index`. Credit based flow control (`#[credit]`)."]
                fn phases<'i>(index: ::ww_api::shrink_wrap::UNib32) -> ::ww_api::api_doc::Sink<Phase<'i> >;
                fn brake() -> impl ww_brake::Brake;
                #[doc = ""]
                #[doc = "Constant property, never changes."]
                #[allow(non_snake_case)]
                fn LIMIT() -> ::ww_api::api_doc::Property<u32>;
            }
        };
        assert_eq!(out, expected.to_string());
    }

    #[test]
    fn errors_section_from_the_list() {
        let path =
            std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../../tests/methods_api");
        let bundle = load(&path, Some("Methods".into()), false).unwrap();
        assert_eq!(
            errors_section(&bundle, "listed_errors"),
            [
                "",
                " # Errors",
                "",
                " - `CommonError(Busy)`: Busy with another operation, try again later",
                " - `CommonError(InUse)`: In use by {by}",
                " - `Nack`: The sensor did not answer",
            ]
        );
        assert!(errors_section(&bundle, "fallible_absent").is_empty());
    }

    #[test]
    fn errors_section_of_stream_fn_and_property() {
        let tests = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../../tests");
        let bundle = load(&tests.join("streams_reliable_api"), None, false).unwrap();
        assert_eq!(
            errors_section(&bundle, "samples"),
            ["", " # Errors", "", " - `BadRate`: Rate 0"]
        );
        let bundle = load(
            &tests.join("properties_api"),
            Some("Properties".into()),
            false,
        )
        .unwrap();
        assert_eq!(
            errors_section(&bundle, "mode"),
            [
                "",
                " # Errors",
                "",
                " - `TooBig`: Above 10",
                " - `NotSet`: Not set yet"
            ]
        );
    }

    #[test]
    fn private_trait_allows_dead_code() {
        let out = doc_trait_of("trait Private { fn m(); }");
        assert!(out.contains("allow (dead_code)"), "{out}");
    }
}
