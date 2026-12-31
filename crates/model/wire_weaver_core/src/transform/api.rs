use super::{
    bus,
    crate_walker::{CrateContext, LookupKey, Scratch},
    effects,
    errors::{ListedOn, get_errors_attr, refuse_common_error_type, reject_errors_attr},
    keyed::{convert_api_item_keyed, reject_keys_ident_collisions},
    lifecycle,
    meta::{MetaSite, get_meta},
    mount::{convert_api_item_mount, reject_mount_ident_collisions},
    moved_from::get_moved_from_attrs,
    staged, track,
    ty::{convert_ty, convert_ty_path, convert_ty_path_segment},
    unit_hint::{is_silenced, suggest, unreasoned_silence},
    util::{
        Batched, collect_docs, get_batched_attr, get_delivery_attr, get_flow_attr,
        get_optional_attr, get_since_attr, get_stream_fn_attr, use_tree_globs, use_tree_path_to,
    },
};
use anyhow::{Context, Result, anyhow};
use proc_macro2::Ident;
use shrink_wrap::UNib32;
use std::collections::HashSet;
use std::ops::Deref;
use syn::parse::discouraged::AnyDelimiter;
use syn::parse::{Parse, ParseStream};
use syn::{
    FnArg, Item, LitInt, Pat, PathSegment, ReturnType, Token, TraitItem, TraitItemFn,
    TraitItemMacro, Type, TypePath, parse2,
};
use ww_self::{
    ApiItemKindOwned, ApiItemOwned, ApiLevelLocationOwned, ApiLevelOwned, ArgumentOwned, Batching,
    Delivery, Effects, ErrorVariantOwned, MetaOwned, Multiplicity, PropertyAccess, TypeOwned,
};

/// The items of `item_trait`, whose own attributes are `level_meta` (`#[effect]` there is the default of its items).
pub(crate) fn convert_api_items(
    item_trait: &syn::ItemTrait,
    level_meta: Option<&MetaOwned>,
    current_crate: &CrateContext,
    scratch: &mut Scratch,
) -> Result<Vec<ApiItemOwned>> {
    let mut items = vec![];
    let mut idx = 0;
    for item in &item_trait.items {
        let before = items.len();
        match item {
            TraitItem::Fn(item_fn) => {
                let api_item_fn = convert_api_item_fn(current_crate, scratch, item_fn, idx as u32)?;
                items.push(api_item_fn);
            }
            TraitItem::Macro(item_macro) => {
                let kind = item_macro
                    .mac
                    .path
                    .get_ident()
                    .ok_or(
                        anyhow!("ww_trait macro item without name")
                            .context(current_crate.err_context()),
                    )?
                    .to_string();
                match kind.as_str() {
                    "stream" | "sink" => {
                        let api_item_stream = convert_api_item_stream(
                            current_crate,
                            scratch,
                            item_macro,
                            idx as u32,
                            kind == "stream",
                        )?;
                        items.push(api_item_stream);
                    }
                    "property" => {
                        let api_item_property = convert_api_item_property(
                            current_crate,
                            scratch,
                            item_macro,
                            idx as u32,
                        )?;
                        items.push(api_item_property);
                    }
                    "ww_impl" => {
                        let api_item_impl =
                            convert_api_item_impl(current_crate, scratch, item_macro, idx as u32)?;
                        items.push(api_item_impl);
                    }
                    "keyed" => {
                        let api_item_keyed = convert_api_item_keyed(
                            current_crate,
                            scratch,
                            item_trait,
                            item_macro,
                            &items,
                            idx as u32,
                        )?;
                        items.push(api_item_keyed);
                    }
                    "mount" | "mounts" => {
                        let keyed = kind == "mounts";
                        items.extend(convert_api_item_mount(
                            current_crate,
                            scratch,
                            item_macro,
                            idx as u32,
                            keyed,
                        )?);
                        // the key companion of `mounts!` takes the next id
                        if keyed {
                            idx += 1;
                        }
                    }
                    kind if bus::is_bus_item(kind) => {
                        // not a resource: the bus API's groups, sync points, liveliness and schedule, read by bus::convert_bus
                        if !bus::is_bus_root(item_trait) {
                            return Err(anyhow!(
                                "{kind}! is an item of a bus API, a #[chorus_bus] root (CBUS-1)"
                            )
                            .context(current_crate.err_context()));
                        }
                    }
                    "reserved" => {
                        let args: ReservedMacroArgs = parse2(item_macro.mac.tokens.clone())
                            .context("parsing reserved! arguments")
                            .context(current_crate.err_context())?;
                        let start: usize = args.start.base10_parse()?;
                        let end: usize = args.end.base10_parse()?;
                        if idx != start {
                            return Err(anyhow!("Reserved resource index is not monotonic, expected: {idx} got: {start}")
                            .context(current_crate.err_context()));
                        }
                        if end < start {
                            return Err(anyhow!(
                                "Reserved resource index is not monotonic, end must be >= start"
                            )
                            .context(current_crate.err_context()));
                        }
                        idx += end - start;
                    }
                    u => {
                        return Err(anyhow!("Unsupported resource kind: {u:?}")
                            .context(current_crate.err_context()));
                    }
                }
            }
            TraitItem::Const(trait_item_const) => {
                let ty = convert_ty(&trait_item_const.ty, current_crate, scratch)?;
                let since = get_since_attr(&trait_item_const.attrs, current_crate, scratch)?;
                let docs = collect_docs(&trait_item_const.attrs);
                reject_errors_attr(
                    &trait_item_const.attrs,
                    &trait_item_const.ident.to_string(),
                    "a const can't fail, only methods, stream functions and properties have error lists",
                )
                .context(current_crate.err_context())?;

                items.push(ApiItemOwned {
                    id: UNib32(idx as u32),
                    kind: ApiItemKindOwned::Property {
                        ty,
                        access: PropertyAccess::Const,
                        write_err_ty: None,
                        errors: None,
                        batched: None,
                    },
                    multiplicity: Multiplicity::Flat,
                    since,
                    ident: trait_item_const.ident.to_string(),
                    docs,
                    optional: get_optional_attr(&trait_item_const.attrs, current_crate)?,
                    meta: get_meta(
                        &trait_item_const.attrs,
                        MetaSite::Item {
                            name: &trait_item_const.ident.to_string(),
                            array: false,
                        },
                        current_crate,
                    )?,
                    identity: None,
                });
            }
            i => {
                return Err(anyhow!("Unsupported resource kind: {i:?}")
                    .context(current_crate.err_context()));
            }
        }
        note_moved_from(
            item,
            items.get_mut(before..).unwrap_or_default(),
            item_trait,
            current_crate,
            scratch,
        )?;
        idx += 1;
    }
    effects::settle(
        &item_trait.ident.to_string(),
        level_meta.map_or(Effects::NONE, |m| m.effects),
        &mut items,
    )
    .context(current_crate.err_context())?;
    track::settle(
        &item_trait.ident.to_string(),
        level_meta.and_then(|m| m.track.as_ref()),
        &mut items,
        || scratch.root_bundle.to_bundle(),
    )
    .context(current_crate.err_context())?;
    staged::check(&item_trait.ident.to_string(), &items).context(current_crate.err_context())?;
    lifecycle::check(&item_trait.ident.to_string(), level_meta, &items)
        .context(current_crate.err_context())?;
    reject_group_item_collisions(&items).context(current_crate.err_context())?;
    reject_keys_ident_collisions(&items).context(current_crate.err_context())?;
    reject_mount_ident_collisions(&items).context(current_crate.err_context())?;
    Ok(items)
}

/// `#[moved_from(..)]` of the trait item `item`, converted into `added` (empty for `reserved!`), kept in `scratch`
/// for the evolution checker (EVO-40). A rename gives `added` its identity name, the name on the oldest line of the
/// chain (INT-17).
fn note_moved_from(
    item: &TraitItem,
    added: &mut [ApiItemOwned],
    item_trait: &syn::ItemTrait,
    current_crate: &CrateContext,
    scratch: &mut Scratch,
) -> Result<()> {
    let attrs = match item {
        TraitItem::Fn(item_fn) => &item_fn.attrs,
        TraitItem::Macro(item_macro) => &item_macro.attrs,
        TraitItem::Const(item_const) => &item_const.attrs,
        _ => return Ok(()),
    };
    let trait_name = item_trait.ident.to_string();
    let crate_id = &current_crate.version().crate_id;
    let Some(added) = added.first_mut() else {
        if attrs.iter().any(|a| a.path().is_ident("moved_from")) {
            return Err(anyhow!(
                "#[moved_from] on reserved! in {trait_name}: only a resource can have moved"
            )
            .context(current_crate.err_context()));
        }
        return Ok(());
    };
    let moves = get_moved_from_attrs(attrs, crate_id, &trait_name, &added.ident)
        .context(current_crate.err_context())?;
    added.identity = moves
        .iter()
        .min_by_key(|m| m.wire.line.0)
        .filter(|oldest| oldest.from_ident != added.ident)
        .map(|oldest| oldest.from_ident.clone());
    for moved in moves {
        if !scratch.moved_from.contains(&moved) {
            scratch.moved_from.push(moved);
        }
    }
    Ok(())
}

/// An `#[optional(group)]` named like an item of the same trait could not be omitted as a whole (`omit` resolves the
/// item first), so the name is refused.
fn reject_group_item_collisions(items: &[ApiItemOwned]) -> Result<()> {
    for item in items {
        let Some(group) = item.optional.as_ref().and_then(|o| o.group.as_deref()) else {
            continue;
        };
        if let Some(other) = items.iter().find(|i| i.ident == group) {
            return Err(anyhow!(
                "optional group `{group}` has the same name as the {} `{}` in the same trait, so `omit = [\"{group}\"]` \
                 could only leave out the item, never the whole group: give the group a different name, e.g. \
                 #[optional({group}_group)]",
                item_kind_name(&other.kind),
                other.ident
            ));
        }
    }
    Ok(())
}

fn item_kind_name(kind: &ApiItemKindOwned) -> &'static str {
    match kind {
        ApiItemKindOwned::Method { .. } => "method",
        ApiItemKindOwned::Property { .. } => "property",
        ApiItemKindOwned::Trait { .. } => "ww_impl!",
        _ => "item",
    }
}

/// `#[default = ..]` (the expression as written) and `#[flatten]` on a method or stream function argument (EVO-22).
fn get_arg_attrs(attrs: &[syn::Attribute], arg: &str) -> Result<(Option<String>, bool)> {
    let mut default = None;
    let mut flatten = false;
    for attr in attrs {
        if attr.path().is_ident("default") {
            let syn::Meta::NameValue(name_value) = &attr.meta else {
                return Err(anyhow!("argument `{arg}`: expected #[default = value]"));
            };
            let value = &name_value.value;
            default = Some(quote::quote!(#value).to_string());
        } else if attr.path().is_ident("flatten") {
            if !matches!(attr.meta, syn::Meta::Path(_)) {
                return Err(anyhow!(
                    "argument `{arg}`: expected #[flatten], without arguments"
                ));
            }
            flatten = true;
        }
    }
    Ok((default, flatten))
}

/// An argument as written, before [finish_args].
struct RawArg {
    ident: String,
    ty: TypeOwned,
    default: Option<String>,
    flatten: bool,
}

/// Checks `#[flatten]` and the defaults of a method's or stream function's arguments (EVO-22), and gives trailing
/// `Option`, `Vec` and `String` arguments their natural default (`None`, empty), as the args struct's fields.
fn finish_args(args: &mut [RawArg], scratch: &Scratch) -> Result<()> {
    if let Some(flat) = args.iter().find(|a| a.flatten) {
        if args.len() != 1 {
            return Err(anyhow!(
                "#[flatten] argument `{}` must be the only argument: its struct's fields are the arguments",
                flat.ident
            ));
        }
        if flat.default.is_some() {
            return Err(anyhow!(
                "#[flatten] argument `{}` can't have a #[default]: give its struct's fields defaults instead",
                flat.ident
            ));
        }
        check_flatten_ty(&flat.ident, &flat.ty, scratch)?;
        return Ok(());
    }
    // defaults only in the trailing run, as for struct fields: an argument without one ends it
    let trailing_start = args
        .iter()
        .rposition(|a| a.default.is_none() && implicit_default(&a.ty).is_none())
        .map(|i| i + 1)
        .unwrap_or(0);
    if let Some(early) = args[..trailing_start].iter().find(|a| a.default.is_some()) {
        let after = &args[trailing_start - 1];
        return Err(anyhow!(
            "argument `{}` has a #[default], but `{}` after it has none: arguments with a default go after all the \
             others",
            early.ident,
            after.ident
        ));
    }
    for arg in &mut args[trailing_start..] {
        if arg.default.is_none() {
            arg.default = implicit_default(&arg.ty).map(String::from);
        }
    }
    Ok(())
}

/// The default an argument of type `ty` has without `#[default]`: `None` for an `Option`, empty for a `Vec` or a
/// `String` (also inside `MaxLen`).
fn implicit_default(ty: &TypeOwned) -> Option<&'static str> {
    match ty {
        TypeOwned::Option { .. } => Some("None"),
        TypeOwned::Vec(_) | TypeOwned::String => Some("Default::default()"),
        TypeOwned::MaxLen { ty, .. } => implicit_default(ty).map(|_| "Default::default()"),
        _ => None,
    }
}

/// A `#[flatten]` argument's type is an `Unsized` struct: it is used as the args struct, which grows by trailing
/// fields with defaults.
fn check_flatten_ty(arg: &str, ty: &TypeOwned, scratch: &Scratch) -> Result<()> {
    let resolved = match ty {
        TypeOwned::OutOfLine { type_idx } => {
            match scratch.root_bundle.types.get(type_idx.0 as usize) {
                Some(ww_self::TypeLocationOwned::InLine { ty, .. }) => Some(ty),
                // defined in a crate with a snapshot, its definition isn't here: the derive checks it
                _ => None,
            }
        }
        ty => Some(ty),
    };
    match resolved {
        None => Ok(()),
        Some(TypeOwned::Struct(s)) if matches!(s.size, shrink_wrap::ElementSize::Unsized) => Ok(()),
        Some(TypeOwned::Struct(s)) => Err(anyhow!(
            "#[flatten] argument `{arg}`: struct {} is {:?}, a flattened struct is the args struct and must be \
             Unsized (the default), so that it can gain fields later",
            s.ident,
            s.size
        )),
        Some(_) => Err(anyhow!(
            "#[flatten] argument `{arg}` is not a struct: only a struct's fields can be the arguments"
        )),
    }
}

fn convert_api_item_fn(
    current_crate: &CrateContext,
    scratch: &mut Scratch,
    item_fn: &TraitItemFn,
    idx: u32,
) -> Result<ApiItemOwned> {
    let mut args = vec![];
    for input in &item_fn.sig.inputs {
        let FnArg::Typed(pat_type) = input else {
            return Err(
                anyhow!("Unsupported fn input type {input:?}").context(current_crate.err_context())
            );
        };
        let Pat::Ident(arg_ident) = pat_type.pat.deref() else {
            return Err(anyhow!("Unsupported fn arg ident {:?}", pat_type.pat)
                .context(current_crate.err_context()));
        };
        let arg_name = arg_ident.ident.to_string();
        let item = format!("{}::{arg_name}", item_fn.sig.ident);
        if !is_silenced(&item_fn.attrs, &arg_name)
            && let Some(hint) = suggest(
                &item,
                &arg_name,
                &pat_type.ty,
                &collect_docs(&pat_type.attrs),
            )
        {
            scratch.unit_hints.push(hint);
        }
        if let Some(violation) = unreasoned_silence(&item, &item_fn.attrs, &arg_name, true) {
            scratch.unreasoned.push(violation);
        }
        let ty = convert_ty(&pat_type.ty, current_crate, scratch)?;
        let (default, flatten) = get_arg_attrs(&pat_type.attrs, &arg_name)
            .with_context(|| format!("fn {}", item_fn.sig.ident))
            .context(current_crate.err_context())?;
        args.push(RawArg {
            ident: arg_name,
            ty,
            default,
            flatten,
        });
    }
    finish_args(&mut args, scratch)
        .with_context(|| format!("fn {}", item_fn.sig.ident))
        .context(current_crate.err_context())?;
    let args: Vec<ArgumentOwned> = args
        .into_iter()
        .map(|a| ArgumentOwned::new(a.ident, a.ty, a.default, a.flatten))
        .collect();
    let return_ty = match &item_fn.sig.output {
        ReturnType::Default => None,
        ReturnType::Type(_, ty) => Some(convert_ty(ty, current_crate, scratch)?),
    };
    let stream_fn = get_stream_fn_attr(&item_fn.attrs, current_crate)?;
    let listed_on = ListedOn::Fn {
        stream: stream_fn.is_some(),
        return_ty: return_ty.as_ref(),
    };
    refuse_common_error_type(&item_fn.sig.ident.to_string(), listed_on, scratch)
        .context(current_crate.err_context())?;
    let errors = get_errors_attr(
        &item_fn.attrs,
        &item_fn.sig.ident.to_string(),
        listed_on,
        scratch,
    )
    .context(current_crate.err_context())?;
    let since = get_since_attr(&item_fn.attrs, current_crate, scratch)?;
    let kind = match stream_fn {
        Some(stream) => {
            let ty = convert_ty(&stream.ty, current_crate, scratch)?;
            let batch_item_ty =
                batch_item_ty(&stream.ty, stream.batched.as_ref(), current_crate, scratch)?;
            stream_kind(
                ty,
                stream.delivery,
                stream.batched.map(|b| b.batching),
                args,
                return_ty,
                errors,
                batch_item_ty,
            )
        }
        None => ApiItemKindOwned::Method {
            args,
            return_ty,
            errors,
        },
    };
    Ok(ApiItemOwned {
        id: UNib32(idx),
        kind,
        multiplicity: Multiplicity::Flat,
        since,
        ident: item_fn.sig.ident.to_string(),
        docs: collect_docs(&item_fn.attrs),
        optional: get_optional_attr(&item_fn.attrs, current_crate)?,
        meta: get_meta(
            &item_fn.attrs,
            MetaSite::Item {
                name: &item_fn.sig.ident.to_string(),
                array: false,
            },
            current_crate,
        )?,
        identity: None,
    })
}

fn convert_api_item_stream(
    current_crate: &CrateContext,
    scratch: &mut Scratch,
    item_macro: &TraitItemMacro,
    idx: u32,
    is_up: bool,
) -> Result<ApiItemOwned> {
    let macro_name = if is_up { "ww_stream" } else { "ww_sink" };
    let args: StreamAndImplMacroArgs = parse2(item_macro.mac.tokens.clone())
        .context(format!(
            "parsing {macro_name}! arguments: '{}'",
            item_macro.mac.tokens
        ))
        .context(current_crate.err_context())?;
    let ty = convert_ty(&args.type_or_trait, current_crate, scratch)?;
    let multiplicity = convert_multiplicity(&args.multiplicity, current_crate, scratch)?;
    let since = get_since_attr(&item_macro.attrs, current_crate, scratch)?;
    let docs = collect_docs(&item_macro.attrs);
    let flow = get_flow_attr(&item_macro.attrs, is_up, current_crate)?;
    let delivery = get_delivery_attr(&item_macro.attrs, is_up, current_crate)?;
    let batched = get_batched_attr(&item_macro.attrs, is_up, current_crate)?;
    reject_errors_attr(
        &item_macro.attrs,
        &args.resource_name.to_string(),
        &format!(
            "{macro_name}! has no result to list errors of, a stream function can have one: \
             #[errors(..)] #[stream(T)] fn name() -> Result<(), E>"
        ),
    )
    .context(current_crate.err_context())?;
    let kind = match flow {
        Some(flow) => ApiItemKindOwned::FlowSink { ty, flow },
        None if is_up => {
            let batch_item_ty = batch_item_ty(
                &args.type_or_trait,
                batched.as_ref(),
                current_crate,
                scratch,
            )?;
            stream_kind(
                ty,
                delivery,
                batched.map(|b| b.batching),
                vec![],
                None,
                None,
                batch_item_ty,
            )
        }
        None => ApiItemKindOwned::Stream { ty, is_up },
    };

    let array = matches!(multiplicity, Multiplicity::Array { .. });
    Ok(ApiItemOwned {
        id: UNib32(idx),
        kind,
        multiplicity,
        since,
        ident: args.resource_name.to_string(),
        docs,
        optional: get_optional_attr(&item_macro.attrs, current_crate)?,
        meta: get_meta(
            &item_macro.attrs,
            MetaSite::Item {
                name: &args.resource_name.to_string(),
                array,
            },
            current_crate,
        )?,
        identity: None,
    })
}

/// A stream function, or `Stream` for a plain one without arguments, result and batching (`stream!`, same bytes as
/// before stream functions existed).
fn stream_kind(
    ty: TypeOwned,
    delivery: Delivery,
    batched: Option<Batching>,
    args: Vec<ArgumentOwned>,
    return_ty: Option<TypeOwned>,
    errors: Option<Vec<ErrorVariantOwned>>,
    batch_item_ty: Option<TypeOwned>,
) -> ApiItemKindOwned {
    if delivery == Delivery::Plain && batched.is_none() && args.is_empty() && return_ty.is_none() {
        return ApiItemKindOwned::Stream { ty, is_up: true };
    }
    ApiItemKindOwned::StreamFn {
        ty,
        delivery,
        args,
        return_ty,
        errors,
        batched,
        batch_item_ty,
    }
}

/// [stream_kind]'s `batch_item_ty`: `Timed<ty>` (or `Timed<ty, Tm>` of `batched(time = Tm)`) for a batched timed
/// stream, `None` otherwise (API-41, API-61).
fn batch_item_ty(
    ty: &syn::Type,
    batched: Option<&Batched>,
    current_crate: &CrateContext,
    scratch: &mut Scratch,
) -> Result<Option<TypeOwned>> {
    match batched.map(|b| &b.batching) {
        Some(Batching::Timed) => Ok(Some(timed_instance(
            ty,
            batched.and_then(|b| b.time.as_ref()),
            current_crate,
            scratch,
        )?)),
        // parsed from this same `ww_self` version's attributes, never the `Unknown` catch-all of an older one
        Some(Batching::Untimed)
        | Some(Batching::SharedClock)
        | Some(Batching::Unknown(_))
        | None => Ok(None),
    }
}

/// `ww_si::Timed<item_ty>`, or `ww_si::Timed<item_ty, time>`, converted in the API crate (API-41): the wire item of a
/// batched timed stream is `Series` of this. `Timed` isn't named anywhere in the trait's own source (only `item_ty`
/// is, as the stream's plain item type), so it's written here as the API crate would write it; its time parameter
/// comes from `Timed`'s default (`DeviceMicros<u32>`) unless the stream names one.
pub(crate) fn timed_instance(
    item_ty: &syn::Type,
    time: Option<&syn::Type>,
    current_crate: &CrateContext,
    scratch: &mut Scratch,
) -> Result<TypeOwned> {
    let ww_si = Ident::new("ww_si", proc_macro2::Span::call_site());
    current_crate
        .resolve_path(std::iter::once(&ww_si), scratch)
        .context(
            "a batched timed stream needs ww_si as a dependency (Timed<T>'s wire form comes from there); depend on \
             it, or use batched(untimed) if T already carries its own time",
        )?;
    let timed: syn::Type = match time {
        Some(time) => syn::parse_quote!(ww_si::Timed<#item_ty, #time>),
        None => syn::parse_quote!(ww_si::Timed<#item_ty>),
    };
    convert_ty(&timed, current_crate, scratch)
}

fn convert_api_item_property(
    current_crate: &CrateContext,
    scratch: &mut Scratch,
    item_macro: &TraitItemMacro,
    idx: u32,
) -> Result<ApiItemOwned> {
    let args: PropertyMacroArgs = parse2(item_macro.mac.tokens.clone())
        .context(format!("wrong code snippet: '{}'", item_macro.mac.tokens))
        .context("parsing ww_property! arguments")
        .context(current_crate.err_context())?;
    let property_name = args.resource_name.to_string();
    if !is_silenced(&item_macro.attrs, &property_name)
        && let Some(hint) = suggest(
            &property_name,
            &property_name,
            &args.ty,
            &collect_docs(&item_macro.attrs),
        )
    {
        scratch.unit_hints.push(hint);
    }
    if let Some(violation) =
        unreasoned_silence(&property_name, &item_macro.attrs, &property_name, false)
    {
        scratch.unreasoned.push(violation);
    }
    let ty = convert_ty(&args.ty, current_crate, scratch)?;
    let write_err_ty = if let Some(write_err_ty) = &args.write_err_ty {
        Some(convert_ty_path(write_err_ty, current_crate, scratch)?)
    } else {
        None
    };
    let multiplicity = convert_multiplicity(&args.multiplicity, current_crate, scratch)?;
    let since = get_since_attr(&item_macro.attrs, current_crate, scratch)?;
    let docs = collect_docs(&item_macro.attrs);
    let listed_on = ListedOn::Property {
        write_err_ty: write_err_ty.as_ref(),
    };
    refuse_common_error_type(&args.resource_name.to_string(), listed_on, scratch)
        .context(current_crate.err_context())?;
    let errors = get_errors_attr(
        &item_macro.attrs,
        &args.resource_name.to_string(),
        listed_on,
        scratch,
    )
    .context(current_crate.err_context())?;
    // the samples of a level share one clock (API-39): the `sample_times` of its updates
    let batched = args.batched.then_some(Batching::SharedClock);

    let array = matches!(multiplicity, Multiplicity::Array { .. });
    Ok(ApiItemOwned {
        id: UNib32(idx),
        kind: ApiItemKindOwned::Property {
            ty,
            access: args.access,
            write_err_ty,
            errors,
            batched,
        },
        multiplicity,
        since,
        ident: args.resource_name.to_string(),
        docs,
        optional: get_optional_attr(&item_macro.attrs, current_crate)?,
        meta: get_meta(
            &item_macro.attrs,
            MetaSite::Item {
                name: &args.resource_name.to_string(),
                array,
            },
            current_crate,
        )?,
        identity: None,
    })
}

fn convert_api_item_impl(
    current_crate: &CrateContext,
    scratch: &mut Scratch,
    item_macro: &TraitItemMacro,
    idx: u32,
) -> Result<ApiItemOwned> {
    let args: StreamAndImplMacroArgs = parse2(item_macro.mac.tokens.clone())
        .context(format!(
            "parsing ww_impl! arguments: '{}'",
            item_macro.mac.tokens
        ))
        .context(current_crate.err_context())?;

    let Type::Path(type_path) = &args.type_or_trait else {
        return Err(anyhow!(
            "Expected trait path, got: {:?}",
            args.type_or_trait
        ));
    };
    let segments: Vec<_> = type_path.path.segments.iter().collect();
    let Some((trait_name, leading)) = segments.split_last() else {
        return Err(anyhow!("Empty trait path").context(current_crate.err_context()));
    };
    let kind = if leading.is_empty() {
        find_and_convert_trait(trait_name, current_crate, scratch)?
    } else {
        let cx = current_crate.resolve_path(leading.iter().map(|s| &s.ident), scratch)?;
        find_and_convert_trait(trait_name, &cx, scratch)?
    };
    let multiplicity = convert_multiplicity(&args.multiplicity, current_crate, scratch)?;
    let since = get_since_attr(&item_macro.attrs, current_crate, scratch)?;
    reject_errors_attr(
        &item_macro.attrs,
        &args.resource_name.to_string(),
        "ww_impl! is a trait, list the errors on its items",
    )
    .context(current_crate.err_context())?;
    let optional = get_optional_attr(&item_macro.attrs, current_crate)?;
    let meta = get_meta(
        &item_macro.attrs,
        MetaSite::Impl {
            array: matches!(multiplicity, Multiplicity::Array { .. }),
        },
        current_crate,
    )?;
    Ok(ApiItemOwned {
        id: UNib32(idx),
        kind,
        multiplicity,
        since,
        ident: args.resource_name.to_string(),
        docs: collect_docs(&item_macro.attrs),
        optional,
        meta,
        identity: None,
    })
}

fn find_and_convert_trait(
    trait_name: &PathSegment,
    current_crate: &CrateContext,
    scratch: &mut Scratch,
) -> Result<ApiItemKindOwned> {
    let (def_cx, item_trait) = find_trait(&trait_name.ident.to_string(), current_crate, scratch)?;
    let trait_idx = convert_trait(&item_trait, &def_cx, scratch)?;
    Ok(ApiItemKindOwned::Trait {
        trait_idx,
        omitted: None,
    })
}

/// The trait named `name` in `current_crate` and the crate or module it is defined in: defined there, imported by
/// name (`use super::common::Channel`, `use a::Trait as Renamed`) or through a glob import (looked into last, as Rust
/// does), as [find_user_item](super::ty) finds a type. A module the search has been in already is not searched again,
/// so globs that import each other end the search instead of going round.
fn find_trait(
    name: &str,
    current_crate: &CrateContext,
    scratch: &mut Scratch,
) -> Result<(CrateContext, syn::ItemTrait)> {
    find_trait_in(name, current_crate, scratch, &mut HashSet::new())
}

fn find_trait_in(
    name: &str,
    current_crate: &CrateContext,
    scratch: &mut Scratch,
    visited: &mut HashSet<LookupKey>,
) -> Result<(CrateContext, syn::ItemTrait)> {
    if !visited.insert(current_crate.lookup_key(name)) {
        return Err(
            anyhow!("Trait {name} not found: its imports lead back here")
                .context(current_crate.err_context()),
        );
    }
    for item in &current_crate.lib_rs_ast.items {
        match item {
            Item::Trait(item_trait) if item_trait.ident == name => {
                return Ok((current_crate.clone(), item_trait.clone()));
            }
            Item::Use(item_use) => {
                let Some((path, imported)) = use_tree_path_to(&item_use.tree, name) else {
                    continue;
                };
                let def_cx = current_crate.resolve_path(path, scratch)?;
                return find_trait_in(&imported.to_string(), &def_cx, scratch, visited);
            }
            _ => {}
        }
    }
    for item in &current_crate.lib_rs_ast.items {
        let Item::Use(item_use) = item else {
            continue;
        };
        for path in use_tree_globs(&item_use.tree) {
            // a glob into a crate that can't be walked (`std`), that doesn't have the trait or was searched already
            let Ok(def_cx) = current_crate.resolve_path(path, scratch) else {
                continue;
            };
            if let Ok(found) = find_trait_in(name, &def_cx, scratch, visited) {
                return Ok(found);
            }
        }
    }
    Err(anyhow!("Trait {name} not found").context(current_crate.err_context()))
}

/// Convert a trait and put it into [Scratch] traits array, returns its index.
/// If [Scratch::dedup_traits] is set, an already converted trait with the same name and from the same crate is reused.
pub(crate) fn convert_trait(
    item_trait: &syn::ItemTrait,
    current_crate: &CrateContext,
    scratch: &mut Scratch,
) -> Result<UNib32> {
    let crate_idx = scratch.root_bundle.find_crate_or_create(current_crate);
    let trait_name = item_trait.ident.to_string();
    scratch.note_trait(current_crate, item_trait)?;
    if scratch.dedup_traits
        && let Some(idx) = scratch.root_bundle.traits.iter().position(|l| {
            matches!(l, ApiLevelLocationOwned::InLine { level, .. } if level.crate_idx == crate_idx && level.trait_name == trait_name)
        })
    {
        return Ok(UNib32(idx as u32));
    }
    let meta = get_meta(&item_trait.attrs, MetaSite::Trait, current_crate)?;
    let items = convert_api_items(item_trait, meta.as_ref(), current_crate, scratch)?;
    let compact_id = compact_trait_id(current_crate, &trait_name);
    let trait_idx = scratch.root_bundle.traits.len() as u32;
    scratch
        .root_bundle
        .traits
        .push(ApiLevelLocationOwned::InLine {
            level: ApiLevelOwned {
                docs: collect_docs(&item_trait.attrs),
                crate_idx,
                trait_name,
                items,
                compact_id,
                meta,
            },
            crate_idx,
        });
    Ok(UNib32(trait_idx))
}

/// Id of the trait in the `ww_global` registry, looked up by crate and trait name (API-20).
pub(crate) fn compact_trait_id(current_crate: &CrateContext, trait_name: &str) -> Option<UNib32> {
    ww_global::trait_id(current_crate.crate_name(), trait_name).map(|gid| gid.id)
}

/// ww_impl!(gpio: Gpio) or stream!(data: Packet)
pub struct StreamAndImplMacroArgs {
    pub resource_name: Ident,
    pub multiplicity: Option<Option<PathSegment>>,
    pub type_or_trait: Type,
}

impl Parse for StreamAndImplMacroArgs {
    fn parse(input: ParseStream) -> syn::Result<Self> {
        let resource_name = input.parse()?;
        let multiplicity = parse_multiplicity(&input)?;
        let _colon: Token![:] = input.parse()?;
        let type_or_trait = input.parse()?;
        Ok(StreamAndImplMacroArgs {
            resource_name,
            multiplicity,
            type_or_trait,
        })
    }
}

fn parse_multiplicity(input: &ParseStream) -> syn::Result<Option<Option<PathSegment>>> {
    let lookahead = input.lookahead1();
    if lookahead.peek(syn::token::Bracket) {
        let (_, _, inside_brackets) = input.parse_any_delimiter()?;
        if inside_brackets.is_empty() {
            Ok(Some(None))
        } else {
            let index_type: PathSegment = inside_brackets.parse()?;
            Ok(Some(Some(index_type)))
        }
    } else {
        Ok(None)
    }
}

fn convert_multiplicity(
    multiplicity: &Option<Option<PathSegment>>,
    current_crate: &CrateContext,
    scratch: &mut Scratch,
) -> Result<Multiplicity> {
    match multiplicity {
        Some(Some(index_ty)) => {
            let ty = convert_ty_path_segment(index_ty, current_crate, scratch)?;
            let index_type_idx = scratch.root_bundle.push_out_of_line_idx(ty, current_crate);
            Ok(Multiplicity::Array {
                index_type_idx: Some(index_type_idx),
            })
        }
        Some(None) => Ok(Multiplicity::Array {
            index_type_idx: None,
        }),
        None => Ok(Multiplicity::Flat),
    }
}

/// ww_property!(rw value: u8)
/// valid access: const, ro, rw, wo
/// ww_property!(rw+observe value: u8)
/// observe valid with: ro, rw
/// ww_property!(ro+observe+batched value: u8): every sample observable, in batches (API-39)
/// ww_property!(rw value: u8, MyError)
pub struct PropertyMacroArgs {
    pub access: PropertyAccess,
    /// `+batched` (API-39), after `+observe`.
    pub batched: bool,
    pub resource_name: Ident,
    pub multiplicity: Option<Option<PathSegment>>,
    pub ty: Type,
    pub write_err_ty: Option<TypePath>,
}

impl Parse for PropertyMacroArgs {
    fn parse(input: ParseStream) -> syn::Result<Self> {
        let access: Ident = input.parse()?;
        let access = match access.to_string().as_str() {
            "const" => PropertyAccess::Const,
            "ro" => PropertyAccess::ReadOnly { observe: false },
            "rw" => PropertyAccess::ReadWrite { observe: false },
            "wo" => PropertyAccess::WriteOnly,
            u => {
                return Err(syn::Error::new(
                    access.span(),
                    format!("invalid access: {}, expected: const/ro/rw/wo", u),
                ));
            }
        };
        let mut batched = false;
        let access = match access {
            PropertyAccess::ReadOnly { .. } | PropertyAccess::ReadWrite { .. } => {
                // `+observe`, then `+batched` (API-39), which needs it
                let mut observe = false;
                while input.peek(Token![+]) {
                    let _: Token![+] = input.parse()?;
                    let flag: Ident = input.parse()?;
                    match flag.to_string().as_str() {
                        "observe" if !observe => observe = true,
                        "batched" if observe && !batched => batched = true,
                        "batched" if !observe => {
                            return Err(syn::Error::new(
                                flag.span(),
                                "+batched needs +observe first: `ro+observe+batched`",
                            ));
                        }
                        _ => {
                            return Err(syn::Error::new(
                                flag.span(),
                                "expected +observe, +observe+batched or nothing",
                            ));
                        }
                    }
                }
                if matches!(access, PropertyAccess::ReadOnly { .. }) {
                    PropertyAccess::ReadOnly { observe }
                } else {
                    PropertyAccess::ReadWrite { observe }
                }
            }
            a => a,
        };
        let resource_name = input.parse()?;
        let multiplicity = parse_multiplicity(&input)?;
        let _colon: Token![:] = input.parse()?;
        let ty = input.parse()?;
        let write_err_ty = if input.peek(Token![,]) {
            let _: Token![,] = input.parse()?;
            Some(input.parse()?)
        } else {
            None
        };
        Ok(Self {
            access,
            batched,
            resource_name,
            multiplicity,
            ty,
            write_err_ty,
        })
    }
}

struct ReservedMacroArgs {
    start: LitInt,
    end: LitInt,
}

impl Parse for ReservedMacroArgs {
    fn parse(input: ParseStream) -> syn::Result<Self> {
        let start = input.parse()?;
        let _: Token![..=] = input.parse()?;
        let end = input.parse()?;
        Ok(ReservedMacroArgs { start, end })
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use std::path::Path;
    use ww_self::OptionalOwned;

    fn method(ident: &str, group: Option<&str>) -> ApiItemOwned {
        ApiItemOwned {
            id: UNib32(0),
            kind: ApiItemKindOwned::Method {
                args: vec![],
                return_ty: None,
                errors: None,
            },
            multiplicity: Multiplicity::Flat,
            since: None,
            ident: ident.into(),
            docs: vec![],
            optional: group.map(|g| OptionalOwned {
                group: Some(g.into()),
            }),
            meta: None,
            identity: None,
        }
    }

    #[test]
    fn group_named_like_item_is_refused() {
        let items = [method("format", None), method("fmt_x", Some("format"))];
        let err = reject_group_item_collisions(&items)
            .unwrap_err()
            .to_string();
        assert!(
            err.contains("group `format`") && err.contains("method `format`"),
            "{err}"
        );
    }

    /// Loads trait `Api` from a throwaway test crate (`publish = false`) with `lib_rs` as its `lib.rs`.
    pub(crate) fn load_src(name: &str, lib_rs: &str) -> Result<ww_self::ApiBundleOwned> {
        load_src_with(name, "publish = false\n", lib_rs)
    }

    /// [load_src] with `package` added to the `[package]` section of its `Cargo.toml`.
    pub(crate) fn load_src_with(
        name: &str,
        package: &str,
        lib_rs: &str,
    ) -> Result<ww_self::ApiBundleOwned> {
        // inside the repository, so the crate walker finds the workspace's Cargo.lock above it for git and registry
        // dependencies (ww_api's own, which `mount!` walks)
        let dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../../target/ww_core_api_tests")
            .join(format!("{name}-{}", std::process::id()));
        std::fs::create_dir_all(dir.join("src")).unwrap();
        std::fs::write(
            dir.join("Cargo.toml"),
            format!(
                "[package]\nname = \"test_api\"\nversion = \"0.1.0\"\nedition = \"2024\"\n{package}"
            ),
        )
        .unwrap();
        std::fs::write(dir.join("src/lib.rs"), lib_rs).unwrap();
        let bundle = crate::load(&dir, Some("Api".into()), false);
        std::fs::remove_dir_all(&dir).unwrap();
        bundle
    }

    /// `#[claim]`, `#[shares]` and `#[label]` (SRV-34) land in the items' and traits' `meta`, `claim_mode` takes
    /// the `ww_impl!`'s own claim before its trait's.
    #[test]
    fn meta_in_the_model() {
        use ww_self::{ClaimMode, SharesOwned};
        let bundle = load_src(
            "meta",
            r#"
            #[ww_api_root(wire = "w1.0")]
            #[effect(edit)]
            pub trait Api {
                #[claim(shared)]
                #[shares(index = 0, pins = "PA11, PA12", peripherals = "FDCAN1")]
                #[shares(index = 1, pins = "PB12-PB13")]
                #[label("CAN1, DB-9 on the front", "CAN2")]
                ww_impl!(bus[]: Bus);
                #[label("Debug UART")]
                ww_impl!(port: Port);
                #[claim(observe)]
                ww_impl!(capture: Port);
                ww_impl!(plain: Plain);
                #[label("Main power")]
                property!(rw power: bool);
            }
            #[ww_trait]
            #[effect(edit)]
            pub trait Bus { fn send(); }
            #[ww_trait]
            #[effect(edit)]
            #[claim]
            pub trait Port { fn write(); }
            #[ww_trait]
            #[effect(edit)]
            pub trait Plain { fn ping(); }
            "#,
        )
        .unwrap();
        let item = |name: &str| bundle.root.items.iter().find(|i| i.ident == name).unwrap();
        let modes: Vec<_> = ["bus", "port", "capture", "plain", "power"]
            .into_iter()
            .map(|name| item(name).claim_mode(&bundle))
            .collect();
        assert_eq!(
            modes,
            [
                Some(ClaimMode::Shared),
                Some(ClaimMode::Exclusive),
                Some(ClaimMode::Observe),
                None,
                None
            ]
        );
        let bus = item("bus").meta.as_ref().unwrap();
        let strings = |s: &[&str]| s.iter().map(|s| s.to_string()).collect::<Vec<_>>();
        assert_eq!(
            bus.shares,
            [
                SharesOwned {
                    index: Some(UNib32(0)),
                    pins: strings(&["PA11", "PA12"]),
                    peripherals: strings(&["FDCAN1"]),
                },
                SharesOwned {
                    index: Some(UNib32(1)),
                    pins: strings(&["PB12", "PB13"]),
                    peripherals: vec![],
                },
            ]
        );
        assert_eq!(item("bus").label(Some(1)), Some("CAN2"));
        assert_eq!(item("bus").label(Some(2)), None);
        assert_eq!(item("port").label(None), Some("Debug UART"));
        assert_eq!(item("power").label(None), Some("Main power"));
        assert!(item("plain").meta.is_none());
    }

    #[test]
    fn meta_misplaced_or_malformed() {
        let impls = "#[ww_trait] #[effect(edit)] pub trait P { fn f(); }";
        for (src, expected) in [
            ("#[claim] fn send();", "#[claim] on `send`"),
            ("#[claim] property!(rw speed: u32);", "#[claim] on `speed`"),
            (
                "#[shares(pins = \"PA1\")] stream!(rx: u8);",
                "#[shares] on `rx`",
            ),
            ("#[claim] const SPEED: u32;", "#[claim] on `SPEED`"),
            (
                "#[claim(mine)] ww_impl!(p: P);",
                "unknown claim mode `mine`",
            ),
            (
                "#[claim] #[claim(shared)] ww_impl!(p: P);",
                "more than one #[claim]",
            ),
            (
                "#[shares(index = 0, pins = \"PA1\")] ww_impl!(p: P);",
                "isn't a resource array",
            ),
            (
                "#[shares(pin = \"PA1\")] ww_impl!(p: P);",
                "unexpected or repeated `pin`",
            ),
            (
                "#[shares(index = 1)] ww_impl!(p[]: P);",
                "names no pins and no peripherals",
            ),
            (
                "#[label(\"a\", \"b\")] fn f();",
                "2 labels on an item that isn't a resource array",
            ),
            (
                "#[label(\"a\")] #[label(\"b\")] fn f();",
                "more than one #[label]",
            ),
            ("#[label(\" \")] fn f();", "an empty label"),
        ] {
            let src = format!("#[ww_api_root] pub trait Api {{ {src} }}\n{impls}");
            let e = format!("{:?}", load_src("misplaced", &src).unwrap_err());
            assert!(e.contains(expected), "{src}: {e}");
        }
        for (attr, expected) in [
            (
                "#[shares(pins = \"PA1\")]",
                "#[shares] on a trait definition",
            ),
            ("#[label(\"x\")]", "#[label] on a trait definition"),
        ] {
            let src = format!("#[ww_api_root] {attr} pub trait Api {{ fn f(); }}");
            let e = format!("{:?}", load_src("on_trait", &src).unwrap_err());
            assert!(e.contains(expected), "{src}: {e}");
        }
    }

    /// `#[effect]` (API-58): an item's own wins, the trait's is the default of methods, writable properties and
    /// sinks, reads by kind stay without, and the trait keeps its default in its `meta`.
    #[test]
    fn effects_settled_per_item() {
        use ww_self::Effects;
        let bundle = load_src(
            "effects",
            r#"
            #[ww_api_root]
            #[effect(edit)]
            pub trait Api {
                fn set();
                #[effect(read)]
                fn get() -> u8;
                #[effect(persist, destructive)]
                fn erase();
                property!(rw speed: u32);
                property!(ro temp: u8);
                const MAX: u8;
                sink!(tx: u8);
                stream!(rx: u8);
                #[effect(actuate)]
                stream!(motion: u8);
            }
            "#,
        )
        .unwrap();
        let effects = |name: &str| {
            bundle
                .root
                .items
                .iter()
                .find(|i| i.ident == name)
                .unwrap()
                .effects()
        };
        assert_eq!(effects("set"), Effects::EDIT);
        assert_eq!(effects("get"), Effects::READ);
        assert_eq!(effects("erase"), Effects::PERSIST | Effects::DESTRUCTIVE);
        assert_eq!(effects("speed"), Effects::EDIT);
        assert_eq!(effects("tx"), Effects::EDIT);
        assert_eq!(effects("motion"), Effects::ACTUATE);
        for read in ["temp", "MAX", "rx"] {
            assert_eq!(effects(read), Effects::READ, "{read}");
            let item = bundle.root.items.iter().find(|i| i.ident == read).unwrap();
            assert!(
                item.meta.is_none(),
                "{read}: nothing stored for a read by kind"
            );
        }
        assert_eq!(bundle.root.meta.as_ref().unwrap().effects, Effects::EDIT);
    }

    #[test]
    fn effects_required_and_checked() {
        let impls = "#[ww_trait] #[effect(edit)] pub trait P { fn f(); }";
        for (src, expected) in [
            ("fn send();", "`Api::send` has no effect"),
            ("property!(rw speed: u32);", "`Api::speed` has no effect"),
            ("property!(wo beep: u8);", "`Api::beep` has no effect"),
            ("sink!(tx: u8);", "`Api::tx` has no effect"),
            ("#[effect(read, edit)] fn f();", "combines with no other"),
            (
                "#[effect(edit)] #[effect(persist)] fn f();",
                "more than one #[effect]",
            ),
            ("#[effect(wobble)] fn f();", "unknown effect `wobble`"),
            (
                "#[effect(edit)] property!(ro t: u8);",
                "it is only ever read",
            ),
            ("#[effect(edit)] const C: u8;", "it is only ever read"),
            ("#[effect(edit)] ww_impl!(p: P);", "#[effect] on a ww_impl!"),
        ] {
            let src = format!("#[ww_api_root] pub trait Api {{ {src} }}\n{impls}");
            let e = format!("{:?}", load_src("effects_bad", &src).unwrap_err());
            assert!(e.contains(expected), "{src}: {e}");
        }
        // reads by kind need none
        let src =
            "#[ww_api_root] pub trait Api { property!(ro t: u8); stream!(rx: u8); const C: u8; }";
        load_src("effects_reads", src).unwrap();
    }

    /// `#[ww_api_root(wire = "w2.3")]` and `#[since = "w2.1"]` (EVO-24): the root's wire version in the bundle, every
    /// `#[since]` a wire revision; a crate version in either place is refused with a hint.
    #[test]
    fn wire_version_and_since() {
        use ww_version::WireVersion;

        let src = r#"
            #[derive_shrink_wrap]
            pub struct S { pub a: u8, #[since = "w2.2"] #[default = 0] pub b: u8 }
            #[ww_api_root(wire = "w2.3")]
            #[effect(edit)]
            pub trait Api {
                fn a(s: S);
                #[since = "w2.1"]
                fn b();
            }
        "#;
        let bundle = load_src("wire", src).unwrap();
        assert_eq!(bundle.wire, Some(WireVersion::new(2, 3)));
        assert_eq!(bundle.root.items[0].since, None);
        assert_eq!(bundle.root.items[1].since, Some(WireVersion::new(2, 1)));
        let ww_self::TypeLocationOwned::InLine {
            ty: ww_self::TypeOwned::Struct(s),
            ..
        } = &bundle.types[0]
        else {
            panic!("{:?}", bundle.types[0]);
        };
        let ww_self::FieldsOwned::Named(fields) = &s.fields else {
            panic!("{:?}", s.fields);
        };
        assert_eq!(fields[1].since, Some(WireVersion::new(2, 2)));

        let plain = load_src(
            "wire_none",
            "#[ww_api_root] #[effect(edit)] pub trait Api { fn a(); }",
        )
        .unwrap();
        assert_eq!(plain.wire, None, "inline sources of tests may leave it out");

        for (src, expected) in [
            (
                r#"#[ww_api_root(wire = "w1.0")] #[effect(edit)] pub trait Api { #[since = "0.2.0"] fn a(); }"#,
                "#[since = \"0.2.0\"] names a crate version",
            ),
            (
                r#"#[ww_api_root(wire = "w1.0")] #[effect(edit)] pub trait Api { #[since = "w0.2.0"] fn a(); }"#,
                "three numbers are a crate version",
            ),
            (
                r#"#[ww_api_root(wire = "1.0")] #[effect(edit)] pub trait Api { fn a(); }"#,
                "no `w` in front",
            ),
            (
                r#"#[ww_api_root(wire = "w1.0.0")] #[effect(edit)] pub trait Api { fn a(); }"#,
                "three numbers are a crate version",
            ),
            (
                r#"#[ww_api_root(version = "w1.0")] #[effect(edit)] pub trait Api { fn a(); }"#,
                "#[ww_api_root] takes `wire = ",
            ),
        ] {
            let e = format!("{:?}", load_src("wire_refused", src).unwrap_err());
            assert!(e.contains(expected), "{src}: {e}");
        }

        let tokens: proc_macro2::TokenStream = r#"wire = "w2.3""#.parse().unwrap();
        let args = crate::transform::parse_root_args(tokens).unwrap();
        assert_eq!(args.wire, Some(WireVersion::new(2, 3)));
        assert!(args.detail.is_none());
    }

    /// `#[ww_api_root(detail = ..)]` (API-80): a type path, next to `wire`; refused with a lifetime or twice.
    #[test]
    fn root_args_detail() {
        use crate::transform::parse_root_args;
        use ww_version::WireVersion;
        let parse = |s: &str| parse_root_args(s.parse().unwrap());
        let args = parse(r#"wire = "w1.0", detail = holders::Holder"#).unwrap();
        assert_eq!(args.wire, Some(WireVersion::new(1, 0)));
        let detail = args.detail.unwrap();
        assert_eq!(quote::quote!(#detail).to_string(), "holders :: Holder");
        let args = parse("detail = Holder,").unwrap();
        assert!(args.wire.is_none() && args.detail.is_some());
        for (src, expected) in [
            ("detail = Holder<'static>", "takes no lifetime"),
            ("detail = Holder<Vec<'_, u8>>", "takes no lifetime"),
            ("detail = A, detail = B", "`detail` given twice"),
            ("details = A", "#[ww_api_root] takes `wire = "),
            ("detail = A wire = \"w1.0\"", "expected `,`"),
        ] {
            let e = parse(src).err().unwrap().to_string();
            assert!(e.contains(expected), "{src}: {e}");
        }
    }

    /// `#[ww_api_root(own_definitions = "..")]` (INT-31): `"sent"` or `"left_out"`, once.
    #[test]
    fn root_args_own_definitions() {
        use crate::transform::{OwnDefinitions, parse_root_args};
        let parse = |s: &str| parse_root_args(s.parse().unwrap());
        for (args, expected) in [
            (r#"wire = "w1.0""#, None),
            (r#"own_definitions = "sent""#, Some(OwnDefinitions::Sent)),
            (
                r#"own_definitions = "left_out", short_name = "pw""#,
                Some(OwnDefinitions::LeftOut),
            ),
        ] {
            assert_eq!(parse(args).unwrap().own_definitions, expected, "{args}");
        }
        for (args, error) in [
            (r#"own_definitions = "skipped""#, r#"expected "sent""#),
            ("own_definitions = true", "expected a string"),
            (
                r#"own_definitions = "sent", own_definitions = "sent""#,
                "given twice",
            ),
        ] {
            let e = parse(args).err().expect(args).to_string();
            assert!(e.contains(error), "{args}: {e}");
        }
    }

    /// `#[ww_api_root(short_name = "pw")]` (API-81): a string of `a-z` and `0-9`, a letter first, into the bundle's
    /// `short_name`; refused when it is no short name or given twice.
    #[test]
    fn root_args_short_name() {
        use crate::transform::parse_root_args;
        let parse = |s: &str| parse_root_args(s.parse().unwrap());
        let args = parse(r#"wire = "w1.0", short_name = "pw""#).unwrap();
        assert_eq!(args.short_name.as_deref(), Some("pw"));
        for (src, expected) in [
            (
                r#"short_name = "p-w""#,
                "lower-case letters and digits only",
            ),
            (
                r#"short_name = "p_w""#,
                "lower-case letters and digits only",
            ),
            (r#"short_name = "PW""#, "lower-case letters and digits only"),
            (r#"short_name = "0pw""#, "starts with a letter"),
            (r#"short_name = """#, "is not empty"),
            (r#"short_name = "abcdefghijklmnopq""#, "at most 16"),
            ("short_name = pw", "expected a string"),
            (
                r#"short_name = "a", short_name = "b""#,
                "`short_name` given twice",
            ),
        ] {
            let e = parse(src).err().unwrap().to_string();
            assert!(e.contains(expected), "{src}: {e}");
        }

        let src = |attr: &str| {
            format!(
                "#[ww_api_root(wire = \"w1.0\"{attr})] #[effect(edit)] pub trait Api {{ fn a(); }}"
            )
        };
        let bundle = load_src("short_name", &src(r#", short_name = "pw""#)).unwrap();
        assert_eq!(bundle.short_name.as_deref(), Some("pw"));
        assert_eq!(
            load_src("short_name_none", &src("")).unwrap().short_name,
            None
        );
        let e = format!(
            "{:?}",
            load_src("short_name_bad", &src(r#", short_name = "p_w""#)).unwrap_err()
        );
        assert!(e.contains("lower-case letters and digits only"), "{e}");
    }

    /// `#[ww_api_root(detail = ..)]` in the walker (API-80): an evolvable enum or struct lands in the bundle's
    /// `detail`; a sized type or one that is not an enum or a struct is refused.
    #[test]
    fn root_detail_in_the_bundle() {
        let src = |attr: &str, ty: &str| {
            format!(
                "#[ww_api_root(wire = \"w1.0\", {attr})] #[effect(edit)] pub trait Api {{ fn a(); }}\n{ty}"
            )
        };
        let holder = "#[derive_shrink_wrap(ww_repr = u4)]\npub enum Holder { Leds, Port }";
        let bundle = load_src("detail_enum", &src("detail = Holder", holder)).unwrap();
        let Some(ww_self::TypeOwned::OutOfLine { type_idx }) = &bundle.detail else {
            panic!("detail: {:?}", bundle.detail);
        };
        let ww_self::TypeLocationOwned::InLine {
            ty: ww_self::TypeOwned::Enum(e),
            ..
        } = &bundle.types[type_idx.0 as usize]
        else {
            panic!("{:?}", bundle.types[type_idx.0 as usize]);
        };
        assert_eq!(e.ident, "Holder");
        assert_eq!(load_src("detail_none", &src("", "")).unwrap().detail, None);

        for (name, attr, ty, expected) in [
            (
                "detail_final",
                "detail = Holder",
                "#[derive_shrink_wrap(final_structure, ww_repr = u4)]\npub enum Holder { Leds, Port }",
                "enum Holder is UnsizedFinalStructure",
            ),
            (
                "detail_sized",
                "detail = Holder",
                "#[derive_shrink_wrap(sized)]\npub struct Holder { a: u8 }",
                "struct Holder is Sized",
            ),
            (
                "detail_int",
                "detail = u8",
                "",
                "is not an enum or a struct",
            ),
        ] {
            let e = load_src(name, &src(attr, ty)).unwrap_err();
            let detail_e = e
                .chain()
                .find_map(|e| e.downcast_ref::<super::super::DetailError>())
                .unwrap_or_else(|| panic!("{name}: {e:?}"));
            assert!(
                detail_e.to_string().contains(expected),
                "{name}: {detail_e}"
            );
        }
    }

    /// `#[since]` on w0, the design line (EVO-41): refused on an item or a field, since revisions mean nothing
    /// there; the same API on w1.0 takes it.
    #[test]
    fn since_refused_on_the_design_line() {
        use ww_version::WireVersion;

        let metadata =
            |wire: &str| format!("\n[package.metadata.wire_weaver]\nwire = \"{wire}\"\n");
        for src in [
            "#[ww_api_root] #[effect(edit)] pub trait Api { #[since = \"w0.1\"] fn a(); }",
            "#[ww_api_root] #[effect(edit)] pub trait Api { #[since = \"w1.0\"] fn a(); }",
            r#"#[derive_shrink_wrap]
            pub struct S { pub a: u8, #[since = "w0.2"] #[default = 0] pub b: u8 }
            #[ww_api_root]
            #[effect(edit)] pub trait Api { fn a(s: S); }"#,
        ] {
            let e = format!(
                "{:#}",
                load_src_with("since_w0", &metadata("w0.3"), src).unwrap_err()
            );
            assert!(e.contains("on w0, the design line"), "{src}: {e}");
        }
        let src = "#[ww_api_root] #[effect(edit)] pub trait Api { #[since = \"w1.1\"] fn a(); }";
        let bundle = load_src_with("since_w1", &metadata("w1.1"), src).unwrap();
        assert_eq!(bundle.root.items[0].since, Some(WireVersion::new(1, 1)));
        let bundle = load_src_with(
            "no_since_w0",
            &metadata("w0.3"),
            "#[ww_api_root] #[effect(edit)] pub trait Api { fn a(); }",
        )
        .unwrap();
        assert_eq!(bundle.wire, Some(WireVersion::new(0, 3)));
    }

    /// An API root's wire version lives in `Cargo.toml` (EVO-31), `#[ww_api_root(wire = ..)]` only in a test crate
    /// (`publish = false`) and only when it agrees with the `Cargo.toml` one.
    #[test]
    fn wire_version_in_cargo_toml() {
        use ww_version::WireVersion;

        let metadata =
            |wire: &str| format!("\n[package.metadata.wire_weaver]\nwire = \"{wire}\"\n");
        let bare = "#[ww_api_root] #[effect(edit)] pub trait Api { #[since = \"w2.1\"] fn a(); }";
        let bundle = load_src_with("cargo_wire", &metadata("w2.3"), bare).unwrap();
        assert_eq!(bundle.wire, Some(WireVersion::new(2, 3)));
        assert_eq!(bundle.ext_wire, Some(vec![Some(WireVersion::new(2, 3))]));

        // the test entry point: a test crate, with or without the same one in Cargo.toml
        let attr = r#"#[ww_api_root(wire = "w2.3")] #[effect(edit)] pub trait Api { fn a(); }"#;
        let test_crate = format!("publish = false\n{}", metadata("w2.3"));
        let bundle = load_src_with("attr_same", &test_crate, attr).unwrap();
        assert_eq!(bundle.wire, Some(WireVersion::new(2, 3)));

        for (package, expected) in [
            (
                String::new(),
                "the wire version lives in Cargo.toml: `[package.metadata.wire_weaver] wire = \"w2.3\"`",
            ),
            (
                "publish = true\n".to_string(),
                "`#[ww_api_root(wire = ..)]` is for test crates, `publish = false`",
            ),
            (
                format!("publish = false\n{}", metadata("w2.4")),
                "declared twice and differs: `#[ww_api_root(wire = \"w2.3\")]` and \
                 `[package.metadata.wire_weaver] wire = \"w2.4\"`",
            ),
        ] {
            let e = format!(
                "{:?}",
                load_src_with("attr_refused", &package, attr).unwrap_err()
            );
            assert!(e.contains(expected), "{package}: {e}");
        }
        let e = format!(
            "{:?}",
            load_src_with("cargo_wire_bad", &metadata("2.3"), bare).unwrap_err()
        );
        assert!(e.contains("no `w` in front"), "{e}");
    }

    #[test]
    fn distinct_names_pass() {
        let items = [method("format", None), method("fmt_x", Some("formatting"))];
        reject_group_item_collisions(&items).unwrap();
    }

    /// A batched timed stream's wire item (API-41): `Timed<T>` isn't named in the trait's own source, only resolved
    /// from `ww_si` when building the model, found again on the host after a device left it out as a known type
    /// and `ww_self::generics::prepare` instantiated it with this API's own item type.
    #[test]
    fn batched_timed_stream_wire_item_round_trips() {
        wire_item_round_trips(
            "streams_batched_api",
            Some("StreamsBatched"),
            "reliable",
            "frames",
            "Timed<Sample, Point<DeviceBoot, Fixed<Second, Micro, u32, Unbounded>>>",
        );
    }

    /// A `+batched` property (API-39) is `Batching::SharedClock`: its samples are a `Series<T>` of its own type,
    /// their times the `sample_times` of the level's update; it needs nothing else in the model.
    #[test]
    fn batched_property_shared_clock() {
        use ww_self::Batching;

        let crate_path =
            Path::new(env!("CARGO_MANIFEST_DIR")).join("../../../tests/observe_batched_api");
        let full = crate::load(&crate_path, Some("ObserveBatched".into()), false).unwrap();
        let batched = |name: &str| match &full
            .root
            .items
            .iter()
            .find(|i| i.ident == name)
            .unwrap()
            .kind
        {
            ApiItemKindOwned::Property { batched, .. } => *batched,
            other => panic!("{other:?}"),
        };
        assert_eq!(batched("mode"), None);
        assert_eq!(batched("reading"), Some(Batching::SharedClock));
    }

    /// `timed` has a `Timed<T>` batch item that survives a device leaving `Timed` out, `plain` has none.
    fn wire_item_round_trips(
        api_crate: &str,
        trait_name: Option<&str>,
        timed: &str,
        plain: &str,
        instance_name: &str,
    ) {
        use shrink_wrap::SerializeShrinkWrapOwned;
        use ww_self::{FieldsOwned, TypeLocationOwned};

        let crate_path = Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../../tests")
            .join(api_crate);
        let (full, _, _, paths) =
            crate::load_with_hints(&crate_path, trait_name.map(String::from), false).unwrap();
        let resolver = ww_snapshots::Resolver::new().with_crate_dirs(paths.crate_dirs());

        // untimed stream or a property that isn't batched: no extra wire data
        assert_eq!(batch_item_ty_of(&full, plain), None);

        // a Timed<T, Tm> instance, pointing at the Timed generic definition in ww_si, Tm filled in from its
        // default (API-61)
        let ty = batch_item_ty_of(&full, timed).expect("a batch_item_ty");
        let TypeOwned::Instance { type_idx, args } = &ty else {
            panic!("expected an Instance, got {ty:?}");
        };
        assert_eq!(args.len(), 2);
        let ww_self::GenericArgOwned::Type(tm) = &args[1] else {
            panic!("expected a type argument, got {:?}", args[1]);
        };
        assert_eq!(
            tm.human_name(false, &full).unwrap(),
            "Point<DeviceBoot, Fixed<Second, Micro, u32, Unbounded>>"
        );
        let TypeLocationOwned::InLine {
            ty: TypeOwned::Struct(timed_def),
            crate_idx,
        } = &full.types[type_idx.0 as usize]
        else {
            panic!("expected Timed's generic definition in-line");
        };
        assert_eq!(timed_def.ident, "Timed");
        assert_eq!(full.ext_crates[crate_idx.0 as usize].crate_id, "ww_si");

        // sent by a device: Timed is known from ww_si's snapshot, left out and replaced by a signature
        let sent =
            crate::transform::snapshot::skip_known(&full, &resolver, Default::default()).unwrap();
        assert!(
            sent.types
                .iter()
                .any(|l| matches!(l, TypeLocationOwned::SkippedFullVersion { type_name, .. } if type_name == "Timed"))
        );
        assert!(sent.to_ww_bytes_owned().unwrap().len() < full.to_ww_bytes_owned().unwrap().len());

        // on the host: put back from the snapshot and instantiate with this API's own item type
        let mut received = sent;
        let not_inlined = resolver.inline_skipped(&mut received).not_inlined;
        assert!(not_inlined.is_empty(), "{not_inlined:?}");
        ww_self::generics::prepare(&mut received).unwrap();

        let ty = batch_item_ty_of(&received, timed).expect("a batch_item_ty");
        let TypeOwned::OutOfLine { type_idx } = ty else {
            panic!("expected the instance resolved to a concrete definition, got {ty:?}");
        };
        let TypeLocationOwned::InLine {
            ty: TypeOwned::Struct(timed_def),
            ..
        } = &received.types[type_idx.0 as usize]
        else {
            panic!("expected a concrete {instance_name} definition");
        };
        assert_eq!(timed_def.ident, instance_name);
        let FieldsOwned::Named(fields) = &timed_def.fields else {
            panic!("expected named fields")
        };
        let names: Vec<_> = fields.iter().map(|f| f.ident.as_deref()).collect();
        assert_eq!(names, [Some("t"), Some("value")]);
    }

    fn batch_item_ty_of(bundle: &ww_self::ApiBundleOwned, name: &str) -> Option<TypeOwned> {
        match &bundle
            .root
            .items
            .iter()
            .find(|i| i.ident == name)
            .unwrap_or_else(|| panic!("no item named {name}"))
            .kind
        {
            ApiItemKindOwned::StreamFn { batch_item_ty, .. } => batch_item_ty.clone(),
            other => panic!("'{name}' is not a stream function: {other:?}"),
        }
    }

    fn access_of(tokens: &str) -> Result<(PropertyAccess, bool), String> {
        syn::parse_str::<PropertyMacroArgs>(tokens)
            .map(|args| (args.access, args.batched))
            .map_err(|e| e.to_string())
    }

    /// `+batched` after `+observe` (API-39), never alone or twice
    #[test]
    fn batched_property_access() {
        assert!(matches!(
            access_of("ro+observe+batched i_a: Ampere"),
            Ok((PropertyAccess::ReadOnly { observe: true }, true))
        ));
        assert!(matches!(
            access_of("rw+observe value: u8"),
            Ok((PropertyAccess::ReadWrite { observe: true }, false))
        ));
        let err = access_of("ro+batched i_a: Ampere").unwrap_err();
        assert!(err.contains("needs +observe first"), "{err}");
        for twice in [
            "ro+observe+batched+batched x: u8",
            "ro+observe+observe x: u8",
        ] {
            let err = access_of(twice).unwrap_err();
            assert!(err.contains("expected +observe"), "{err}");
        }
    }

    /// `#[default = ..]` and `#[flatten]` on arguments (EVO-22).
    mod arg_attrs {
        use crate::transform::ty::recursive_tests::load;
        use ww_self::{ApiItemKindOwned, ArgumentOwned};

        fn args(name: &str, methods: &str, types: &str) -> Vec<ArgumentOwned> {
            let bundle = load(name, methods, types).unwrap();
            match &bundle.root.items[0].kind {
                ApiItemKindOwned::Method { args, .. } | ApiItemKindOwned::StreamFn { args, .. } => {
                    args.clone()
                }
                other => panic!("{other:?}"),
            }
        }

        fn err(name: &str, methods: &str, types: &str) -> String {
            format!("{:#}", load(name, methods, types).unwrap_err())
        }

        #[test]
        fn defaults_written_and_natural() {
            let args = args(
                "arg_defaults",
                "fn f(a: Option<u8>, b: u8, #[default = 7] c: u8, d: Option<u8>, e: Vec<u8>, s: String);",
                "",
            );
            let defaults: Vec<_> = args.iter().map(|a| a.default()).collect();
            // `a` is before an argument without a default: none for it
            assert_eq!(
                defaults,
                [
                    None,
                    None,
                    Some("7"),
                    Some("None"),
                    Some("Default::default()"),
                    Some("Default::default()")
                ]
            );
            assert!(args.iter().all(|a| !a.is_flatten()));
        }

        #[test]
        fn default_before_an_argument_without_one() {
            let e = err(
                "arg_default_early",
                "fn f(#[default = 1] a: u8, b: u8);",
                "",
            );
            assert!(
                e.contains("argument `a` has a #[default], but `b` after it has none"),
                "{e}"
            );
        }

        #[test]
        fn flatten() {
            let args = args(
                "arg_flatten",
                "fn f(#[flatten] cfg: Config);",
                "pub struct Config { a: u8, b: u16 }",
            );
            assert!(args[0].is_flatten());
            assert_eq!(args[0].default(), None);
        }

        #[test]
        fn flatten_errors() {
            let e = err(
                "arg_flatten_more",
                "fn f(x: u8, #[flatten] cfg: Config);",
                "pub struct Config { a: u8 }",
            );
            assert!(
                e.contains("#[flatten] argument `cfg` must be the only argument"),
                "{e}"
            );
            let e = err("arg_flatten_u8", "fn f(#[flatten] x: u8);", "");
            assert!(e.contains("#[flatten] argument `x` is not a struct"), "{e}");
            let e = err(
                "arg_flatten_sized",
                "fn f(#[flatten] cfg: Config);",
                "#[derive_shrink_wrap(self_describing)]\npub struct Config { a: u8 }",
            );
            assert!(e.contains("struct Config is SelfDescribing"), "{e}");
            let e = err(
                "arg_flatten_default",
                "fn f(#[flatten] #[default = Config { a: 0 }] cfg: Config);",
                "pub struct Config { a: u8 }",
            );
            assert!(e.contains("can't have a #[default]"), "{e}");
        }
    }
}
