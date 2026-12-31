use super::{
    crate_walker::{AliasUse, CrateContext, LookupKey, Scratch, TypeInProgress},
    full_enum::{FullEnum, full_enum_reason},
    markers::{CrateRefs, generic_codec_error, is_built_in, is_generic_codec, marker_def},
    moved_from::get_type_moved_from_attrs,
    projection::{Projection, param_bounds},
    unit_hint::{is_silenced, suggest, unreasoned_silence},
    util::{
        Args, collect_docs, derive_shrink_wrap_args, get_since_attr, use_tree_globs,
        use_tree_path_to,
    },
};
use anyhow::{Context, Result, anyhow};
use shrink_wrap::{ElementSize, UNib32};
use std::collections::HashSet;
use syn::{
    Attribute, Expr, Fields, GenericArgument, Item, ItemEnum, ItemStruct, Lit, Meta, PathArguments,
    PathSegment, Type, TypePath,
};
use ww_numeric::NumericValue;
use ww_numeric::{IBits, NumericAnyTypeOwned, UBits};
use ww_self::{
    FieldOwned, FieldsOwned, FutureVersionOwned, GenericArgOwned, GenericParamKindOwned,
    GenericParamOwned, ItemEnumOwned, ItemStructOwned, Length, MarkerDefOwned, NumericBaseType,
    Repr, TypeLocationOwned, TypeOwned, ValueOwned, VariantOwned,
};

pub(crate) fn convert_ty(
    ty: &Type,
    current_crate: &CrateContext,
    scratch: &mut Scratch,
) -> Result<TypeOwned> {
    match ty {
        Type::Array(type_array) => {
            let len = convert_length(&type_array.len, current_crate, scratch)
                .context("array length")
                .with_context(|| current_crate.err_context())?;
            let inner = convert_ty(&type_array.elem, current_crate, scratch)?;
            Ok(TypeOwned::Array {
                len,
                ty: Box::new(inner),
            })
        }
        Type::Path(type_path) => convert_ty_path(type_path, current_crate, scratch),
        Type::Reference(type_ref) => convert_ty(type_ref.elem.as_ref(), current_crate, scratch),
        Type::Slice(type_slice) => {
            let ty = convert_ty(&type_slice.elem, current_crate, scratch)?;
            Ok(TypeOwned::Vec(Box::new(ty)))
        }
        Type::Tuple(type_tuple) => {
            let mut types = vec![];
            for elem in &type_tuple.elems {
                types.push(convert_ty(elem, current_crate, scratch)?);
            }
            Ok(TypeOwned::Tuple(types))
        }
        u => Err(anyhow!("Unsupported type {u:?}")),
    }
}

fn numeric_base(ty: NumericBaseType) -> TypeOwned {
    TypeOwned::NumericAny(NumericAnyTypeOwned::Base(ty))
}

pub(crate) fn convert_ty_path(
    ty_path: &TypePath,
    current_crate: &CrateContext,
    scratch: &mut Scratch,
) -> Result<TypeOwned> {
    let segments: Vec<_> = ty_path.path.segments.iter().collect();
    let Some((last, leading)) = segments.split_last() else {
        return Err(anyhow!("Empty type path"));
    };
    // `<V as RawValue>::Raw`, `V::Raw`: the associated type of the impl the type has
    if let Some(projection) = Projection::of(ty_path, scratch) {
        return projection.resolve(current_crate, scratch);
    }
    // a parameter of the type alias being converted, stands for the argument it was given
    if leading.is_empty()
        && ty_path.qself.is_none()
        && matches!(last.arguments, PathArguments::None)
        && let Some(arg) = alias_arg(scratch, &last.ident.to_string())
    {
        return match arg {
            GenericArgOwned::Type(ty) => Ok(ty.clone()),
            GenericArgOwned::Const(_) | GenericArgOwned::ConstParam(_) => {
                Err(anyhow!("const parameter {} is used as a type", last.ident)
                    .context(current_crate.err_context()))
            }
        };
    }
    // a parameter of the generic definition being converted
    if leading.is_empty()
        && ty_path.qself.is_none()
        && matches!(last.arguments, PathArguments::None)
        && let Some((idx, param)) = scope_param(scratch, &last.ident.to_string())
    {
        return match param.kind {
            GenericParamKindOwned::Type => Ok(TypeOwned::Param(UNib32(idx))),
            GenericParamKindOwned::Const { .. } => {
                Err(anyhow!("const parameter {} is used as a type", param.ident)
                    .context(current_crate.err_context()))
            }
        };
    }
    if leading.is_empty() {
        convert_ty_path_segment(last, current_crate, scratch)
    } else {
        // `a::b::Ty<Arg>`: `Ty` is looked up in `a::b`, `Arg` is written here
        let cx = current_crate.resolve_path(leading.iter().map(|s| &s.ident), scratch)?;
        convert_segment_in(last, current_crate, &cx, scratch)
    }
}

pub(crate) fn convert_ty_path_segment(
    segment: &PathSegment,
    current_crate: &CrateContext,
    scratch: &mut Scratch,
) -> Result<TypeOwned> {
    convert_segment_in(segment, current_crate, current_crate, scratch)
}

/// `segment`, written in `current_crate`, a user type in it looked up in `lookup_cx` (a module or crate the path
/// leads to).
fn convert_segment_in(
    segment: &PathSegment,
    current_crate: &CrateContext,
    lookup_cx: &CrateContext,
    scratch: &mut Scratch,
) -> Result<TypeOwned> {
    let ty_name = segment.ident.to_string();
    match ty_name.as_str() {
        "bool" => Ok(TypeOwned::Bool),
        "char" => Ok(TypeOwned::Char),
        "Nibble" | "nib" => Ok(numeric_base(NumericBaseType::Nibble)),
        "u8" => Ok(numeric_base(NumericBaseType::U8)),
        "u16" => Ok(numeric_base(NumericBaseType::U16)),
        "u32" => Ok(numeric_base(NumericBaseType::U32)),
        "u64" => Ok(numeric_base(NumericBaseType::U64)),
        "u128" => Ok(numeric_base(NumericBaseType::U128)),
        "i8" => Ok(numeric_base(NumericBaseType::I8)),
        "i16" => Ok(numeric_base(NumericBaseType::I16)),
        "i32" => Ok(numeric_base(NumericBaseType::I32)),
        "i64" => Ok(numeric_base(NumericBaseType::I64)),
        "i128" => Ok(numeric_base(NumericBaseType::I128)),
        "UNib32" | "unib32" => Ok(numeric_base(NumericBaseType::UNib32)),
        "INib32" | "inib32" => Ok(numeric_base(NumericBaseType::INib32)),
        // a `UVlq32` on the wire, written padded to its 5 bytes and read back by `UVlq32` too
        "UVlq32" | "uvlq32" | "UVlq32Backfill" => Ok(numeric_base(NumericBaseType::UVlq32)),
        "UVlq64" | "uvlq64" => Ok(numeric_base(NumericBaseType::UVlq64)),
        "UN" | "un" => Ok(numeric_base(NumericBaseType::UN)),
        "IN" | "in" => Ok(numeric_base(NumericBaseType::IN)),
        "f16" => Ok(numeric_base(NumericBaseType::F16)),
        "f32" => Ok(numeric_base(NumericBaseType::F32)),
        "f64" => Ok(numeric_base(NumericBaseType::F64)),
        "ULeb32" | "uleb32" => Ok(numeric_base(NumericBaseType::ULeb32)),
        "ULeb64" | "uleb64" => Ok(numeric_base(NumericBaseType::ULeb64)),
        "ULeb128" | "uleb128" => Ok(numeric_base(NumericBaseType::ULeb128)),
        "ILeb32" | "ileb32" => Ok(numeric_base(NumericBaseType::ILeb32)),
        "ILeb64" | "ileb64" => Ok(numeric_base(NumericBaseType::ILeb64)),
        "ILeb128" | "ileb128" => Ok(numeric_base(NumericBaseType::ILeb128)),
        "String" | "str" => Ok(TypeOwned::String),
        "Vec" | "RefVec" => convert_ty_vec(segment, current_crate, scratch),
        "MaxLen" => convert_ty_max_len(segment, current_crate, scratch),
        // shrink_wrap's owned no-alloc string: the bytes of a `String` of at most `N` bytes
        "ArrayString" => convert_ty_array_string(segment, current_crate, scratch),
        // shrink_wrap's owned no-alloc list: the bytes of a `Vec<T>` of at most `N` items
        "ArrayVec" => convert_ty_array_vec(segment, current_crate, scratch),
        "Option" => convert_ty_option(segment, current_crate, scratch),
        "Result" => convert_ty_result(segment, current_crate, scratch),
        // `ww_si::Range` and other types of that name are user types, only `core::ops`' are ranges
        "Range" if !is_user_item(lookup_cx, &ty_name) => {
            convert_ty_range(segment, current_crate, scratch)
        }
        "RangeInclusive" if !is_user_item(lookup_cx, &ty_name) => {
            convert_ty_range_inclusive(segment, current_crate, scratch)
        }
        // SW-60: the item type in its own columns
        "Series" | "SeriesOwned" => {
            let inner_ty = get_inner_angle_bracketed_ty(segment, current_crate)?;
            Ok(TypeOwned::Series(Box::new(convert_ty(
                inner_ty,
                current_crate,
                scratch,
            )?)))
        }
        "Box" | "RefBox" => convert_ty_ref_box(segment, current_crate, scratch),
        // shrink_wrap SW-91: the bit mask of a unit-only enum's variants; the same bytes keeping unknown bits
        "EnumSet" | "EnumSetWithUnknown" if is_enum_set(lookup_cx, &ty_name) => {
            let inner_ty = get_inner_angle_bracketed_ty(segment, current_crate)?;
            Ok(TypeOwned::EnumSet(Box::new(convert_ty(
                inner_ty,
                current_crate,
                scratch,
            )?)))
        }
        // SW-89: the bytes of an `Unsized` value, undecoded
        "RawUnsized" | "RawUnsizedOwned" if !is_user_item(lookup_cx, &ty_name) => {
            Ok(TypeOwned::RawUnsized)
        }
        "Infallible" if !is_user_item(lookup_cx, &ty_name) => {
            Ok(infallible(current_crate, scratch))
        }
        user_ty => {
            if let Some(ty) = convert_ub_ib(user_ty) {
                return Ok(ty);
            }

            let (def_cx, item) = find_user_item(user_ty, lookup_cx, scratch)?;
            convert_user_ty(segment, &def_cx, &item, current_crate, scratch)
        }
    }
}

/// Definition of the user type named `user_ty` in `current_crate` (a struct, an enum or a type alias),
/// and the crate or module it is in: defined in `current_crate`, imported by name (`use a::Ty`, `use a::Ty as
/// Renamed`), or through a glob import (looked into last, as Rust does). A module the search has been in already is
/// not searched again, so imports that lead back end the search instead of going round.
pub(super) fn find_user_item(
    user_ty: &str,
    current_crate: &CrateContext,
    scratch: &mut Scratch,
) -> Result<(CrateContext, Item)> {
    find_item_in(
        user_ty,
        Namespace::Type,
        current_crate,
        scratch,
        &mut HashSet::new(),
    )
}

/// The namespace a lookup searches: types (structs, enums, aliases and traits share one) or consts.
#[derive(Clone, Copy, PartialEq, Debug)]
enum Namespace {
    Type,
    Const,
}

impl Namespace {
    /// Whether `item` defines `name` in this namespace.
    fn defines(self, item: &Item, name: &str) -> bool {
        match (self, item) {
            (Self::Type, Item::Enum(item_enum)) => item_enum.ident == name,
            (Self::Type, Item::Struct(item_struct)) => item_struct.ident == name,
            (Self::Type, Item::Type(item_type)) => item_type.ident == name,
            // a projection looks a trait up the same way
            (Self::Type, Item::Trait(item_trait)) => item_trait.ident == name,
            (Self::Const, Item::Const(item_const)) => item_const.ident == name,
            _ => false,
        }
    }

    fn what(self) -> &'static str {
        match self {
            Self::Type => "Type",
            Self::Const => "Const",
        }
    }
}

/// [find_user_item] in the namespace `ns`.
fn find_item_in(
    name: &str,
    ns: Namespace,
    current_crate: &CrateContext,
    scratch: &mut Scratch,
    visited: &mut HashSet<LookupKey>,
) -> Result<(CrateContext, Item)> {
    let what = ns.what();
    if !visited.insert(current_crate.lookup_key(name)) {
        return Err(
            anyhow!("{what} {name} not found: its imports lead back here")
                .context(current_crate.err_context()),
        );
    }
    for item in &current_crate.lib_rs_ast.items {
        if ns.defines(item, name) {
            return Ok((current_crate.clone(), item.clone()));
        }
        if let Item::Use(item_use) = item
            && let Some((path, imported)) = use_tree_path_to(&item_use.tree, name)
        {
            let dependent_crate = current_crate.resolve_path(path, scratch)?;
            return find_item_in(
                &imported.to_string(),
                ns,
                &dependent_crate,
                scratch,
                visited,
            );
        }
    }
    // `use ww_api::prelude::*` brings in `CommonError`: look into glob imports last, as Rust does. A module that
    // names the type only through an import leading back here (`use crate::B` beside the root's `pub use b::*`)
    // is passed over for the next glob; its error is kept for when no glob leads to the type.
    let mut first_err = None;
    for item in &current_crate.lib_rs_ast.items {
        let Item::Use(item_use) = item else {
            continue;
        };
        for path in use_tree_globs(&item_use.tree) {
            // a glob into a crate that can't be walked (`std`) or that doesn't have the type
            let Ok(dependent_crate) = current_crate.resolve_path(path, scratch) else {
                continue;
            };
            if !reaches(&dependent_crate, name, ns, scratch, &mut HashSet::new()) {
                continue;
            }
            match find_item_in(name, ns, &dependent_crate, scratch, visited) {
                Ok(found) => return Ok(found),
                Err(e) => {
                    first_err.get_or_insert(e);
                }
            }
        }
    }
    if ns == Namespace::Type
        && let Some(item) = macro_shaped_item(current_crate, name)
    {
        return Ok((current_crate.clone(), item));
    }
    Err(first_err
        .unwrap_or_else(|| anyhow!("{what} {name} not found").context(current_crate.err_context())))
}

/// The user type `segment` names, defined as `item` in `def_cx`: an out-of-line reference, or an instance of a
/// generic definition with the arguments of `segment` (converted in `current_crate`, in the current generic scope).
/// `core::convert::Infallible`, a type without values, the default of a type parameter a user may leave out
/// (`CommonError<'i, D = Infallible>`): an `Unsized` enum without variants, which every reader fails on (SW-89).
fn infallible(current_crate: &CrateContext, scratch: &mut Scratch) -> TypeOwned {
    TypeOwned::Enum(ItemEnumOwned {
        instance_of: None,
        future_version: Some(FutureVersionOwned::Off),
        size: ElementSize::Unsized,
        repr: Repr::UNib32,
        crate_idx: scratch.root_bundle.find_crate_or_create(current_crate),
        docs: vec![],
        ident: "Infallible".into(),
        generics: vec![],
        variants: vec![],
        path: None,
    })
}

/// `ww_error::RawDetail`: a device's typed detail of a common error as the protocol carries it (STD-138), the bytes
/// of an `Unsized` value written by hand (a `&dyn` on the device side), so the walker can't read its definition.
fn is_raw_detail(crate_name: &str, ident: &syn::Ident) -> bool {
    crate_name.replace('-', "_") == "ww_error"
        && (ident == "RawDetail" || ident == "RawDetailOwned")
}

/// `ww_api::Verbatim<T>` (EVO-104): the bytes of a `T` as written, one wire shape with `T`, so the model has `T`.
fn is_verbatim(crate_name: &str, ident: &syn::Ident) -> bool {
    crate_name == "ww_api" && (ident == "Verbatim" || ident == "VerbatimOwned")
}

/// The `T` of a `Verbatim<T>`. Only inside a struct or an enum: for an argument, a property or an item, generated
/// code names the type the model has, and would decode and encode the value again.
fn convert_verbatim(
    segment: &PathSegment,
    current_crate: &CrateContext,
    scratch: &mut Scratch,
) -> Result<TypeOwned> {
    if scratch.types_in_progress.is_empty() {
        return Err(anyhow!(
            "{} goes into a field of a struct or an enum: here generated code would encode its value again",
            segment.ident
        )
        .context(current_crate.err_context()));
    }
    scratch.verbatim_uses += 1;
    let inner_ty = get_inner_angle_bracketed_ty(segment, current_crate)?;
    convert_ty(inner_ty, current_crate, scratch)
}

fn convert_user_ty(
    segment: &PathSegment,
    def_cx: &CrateContext,
    item: &Item,
    current_crate: &CrateContext,
    scratch: &mut Scratch,
) -> Result<TypeOwned> {
    let (ident, generics) = match item {
        Item::Struct(item_struct) => (&item_struct.ident, &item_struct.generics),
        Item::Enum(item_enum) => (&item_enum.ident, &item_enum.generics),
        Item::Type(item_type) => {
            return convert_alias(segment, def_cx, item_type, current_crate, scratch);
        }
        _ => {
            return Err(
                anyhow!("{} is not a struct, an enum or a type alias", segment.ident)
                    .context(def_cx.err_context()),
            );
        }
    };
    if is_raw_detail(def_cx.crate_name(), ident) {
        return Ok(TypeOwned::RawUnsized);
    }
    if is_verbatim(def_cx.crate_name(), ident) {
        return convert_verbatim(segment, current_crate, scratch);
    }
    if let Item::Struct(item_struct) = item
        && is_generic_codec(&item_struct.attrs)
        && !is_built_in(def_cx.crate_name(), ident)
    {
        return Err(generic_codec_error(ident).context(def_cx.err_context()));
    }
    let params = convert_generic_params(ident, generics, def_cx, scratch)?;
    let args = convert_generic_args(
        segment,
        ident,
        generics,
        &params,
        def_cx,
        current_crate,
        scratch,
    )?;
    let params: Vec<_> = params.into_iter().map(|(p, _)| p).collect();
    let ty = convert_def(def_cx, item, params, scratch)?;
    if args.is_empty() {
        return Ok(ty);
    }
    let TypeOwned::OutOfLine { type_idx } = ty else {
        return Err(anyhow!(
            "internal: generic definition {ident} is not out-of-line"
        ));
    };
    Ok(TypeOwned::Instance { type_idx, args })
}

/// The type alias `item_type` (API-45), defined in `def_cx`, used as `segment`: its right-hand side converted in
/// `def_cx`, each parameter of the alias standing for the argument of `segment` (converted in `current_crate`, in the
/// current generic scope). An alias is not a definition of its own in the API model, a use of it is what it names.
fn convert_alias(
    segment: &PathSegment,
    def_cx: &CrateContext,
    item_type: &syn::ItemType,
    current_crate: &CrateContext,
    scratch: &mut Scratch,
) -> Result<TypeOwned> {
    let ident = &item_type.ident;
    let params = convert_generic_params(ident, &item_type.generics, def_cx, scratch)?;
    let args = convert_generic_args(
        segment,
        ident,
        &item_type.generics,
        &params,
        def_cx,
        current_crate,
        scratch,
    )?;
    let alias_args = params
        .into_iter()
        .zip(args.iter().cloned())
        .map(|((param, _), arg)| (param.ident, arg))
        .collect();
    // the right-hand side is written in the alias' crate: the caller's parameters are not in scope there
    let saved_alias_args = std::mem::replace(&mut scratch.alias_args, alias_args);
    let saved_scope = std::mem::take(&mut scratch.generic_scope);
    let saved_bounds =
        std::mem::replace(&mut scratch.trait_bounds, param_bounds(&item_type.generics));
    let verbatim_uses = scratch.verbatim_uses;
    let ty = convert_ty(&item_type.ty, def_cx, scratch);
    scratch.trait_bounds = saved_bounds;
    scratch.generic_scope = saved_scope;
    scratch.alias_args = saved_alias_args;
    let ty = ty.with_context(|| format!("type alias {ident}"))?;
    // an alias of a `Verbatim<T>` is a `T` in the model only, it can't name a `T` in Rust
    if scratch.verbatim_uses == verbatim_uses {
        note_alias_use(&ty, def_cx, item_type, args, scratch);
    }
    Ok(ty)
}

/// Keeps the use of the alias `item_type` with `args`, expanding to `ty`, for generated code that can't name the
/// crates of `ty` ([CratePaths::aliases](super::CratePaths::aliases)). An alias other crates can't name (not `pub`,
/// or in a private module) is not kept.
fn note_alias_use(
    ty: &TypeOwned,
    def_cx: &CrateContext,
    item_type: &syn::ItemType,
    args: Vec<GenericArgOwned>,
    scratch: &mut Scratch,
) {
    if !matches!(item_type.vis, syn::Visibility::Public(_)) {
        return;
    }
    let Ok(path) = def_cx.public_path(&item_type.ident.to_string(), scratch) else {
        return;
    };
    let alias = AliasUse {
        ty: ty.clone(),
        crate_name: def_cx.crate_name().to_string(),
        path,
        args,
    };
    if !scratch.alias_uses.contains(&alias) {
        scratch.alias_uses.push(alias);
    }
}

/// Converts the definition of a struct or enum (generic or not, without arguments) into the types array, e.g. for
/// a crate snapshot. Returns its index.
pub(crate) fn convert_named_def(
    ident: &syn::Ident,
    current_crate: &CrateContext,
    scratch: &mut Scratch,
) -> Result<UNib32> {
    let (def_cx, item) = find_user_item(&ident.to_string(), current_crate, scratch)?;
    let generics = match &item {
        Item::Struct(item_struct) => &item_struct.generics,
        Item::Enum(item_enum) => &item_enum.generics,
        _ => return Err(anyhow!("{ident} is not a struct or an enum")),
    };
    let params = convert_generic_params(ident, generics, &def_cx, scratch)?;
    let params = params.into_iter().map(|(p, _)| p).collect();
    match convert_def(&def_cx, &item, params, scratch)? {
        TypeOwned::OutOfLine { type_idx } => Ok(type_idx),
        _ => Err(anyhow!(
            "internal: definition of {ident} is not out-of-line"
        )),
    }
}

/// `item` with `params` in scope while its fields are converted.
///
/// A type that refers to itself (through `RefBox`, `Vec`, `Option`, ..., directly or through other types) gets its
/// index in the types array reserved when the reference is found, the reference points there. Generic definitions
/// can't be part of such a cycle (each round could need a new instance, API-43).
fn convert_def(
    def_cx: &CrateContext,
    item: &Item,
    params: Vec<GenericParamOwned>,
    scratch: &mut Scratch,
) -> Result<TypeOwned> {
    let ty_name = match item {
        Item::Enum(item_enum) => item_enum.ident.to_string(),
        Item::Struct(item_struct) => item_struct.ident.to_string(),
        _ => return Err(anyhow!("not a struct or an enum")),
    };
    let key = (def_cx.version().clone(), def_cx.qualified_name(&ty_name));
    if let Some(type_idx) = scratch.recursive_types.get(&key) {
        return Ok(TypeOwned::OutOfLine {
            type_idx: *type_idx,
        });
    }
    if let Some(pos) = scratch.types_in_progress.iter().position(|t| t.key == key) {
        return refer_back(def_cx, scratch, pos);
    }
    let (own_attrs, generics) = match item {
        Item::Enum(item_enum) => (&item_enum.attrs, &item_enum.generics),
        Item::Struct(item_struct) => (&item_struct.attrs, &item_struct.generics),
        _ => unreachable!("convert_def took only a struct or an enum"),
    };
    let no_owned_form =
        generics.lifetimes().next().is_some() && !derive_shrink_wrap_args(own_attrs, def_cx)?.owned;
    // where and under which name other crates find it (API-46), checked before its fields
    let (path, ident) = def_cx.public_name(&ty_name, scratch)?;
    if generics.lifetimes().next().is_none() {
        scratch.lifetime_free.insert((
            def_cx.version().clone(),
            ww_self::qualified_name(path.as_deref(), &ident),
        ));
    }
    scratch.types_in_progress.push(TypeInProgress {
        key,
        generic: !params.is_empty(),
        slot: None,
    });
    let saved_scope = std::mem::replace(&mut scratch.generic_scope, params);
    let saved_alias_args = std::mem::take(&mut scratch.alias_args);
    let saved_bounds = std::mem::take(&mut scratch.trait_bounds);
    let ty = match wire_shape(def_cx, &ty_name, scratch) {
        // the shape's fields and directives, the type's own docs
        Ok(Some((shape_cx, shape))) => convert_item_struct(&shape_cx, scratch, ident, path, &shape)
            .map(|ty| match ty {
                TypeOwned::Struct(s) => TypeOwned::Struct(ItemStructOwned {
                    docs: collect_docs(own_attrs),
                    ..s
                }),
                other => other,
            }),
        Ok(None) => match item {
            Item::Enum(item_enum) => convert_item_enum(def_cx, scratch, ident, path, item_enum),
            Item::Struct(item_struct) => {
                convert_item_struct(def_cx, scratch, ident, path, item_struct)
            }
            _ => unreachable!(),
        },
        Err(e) => Err(e),
    };
    scratch.trait_bounds = saved_bounds;
    scratch.alias_args = saved_alias_args;
    scratch.generic_scope = saved_scope;
    let in_progress = scratch
        .types_in_progress
        .pop()
        .expect("internal: types in progress out of balance");
    let ty = ty?;
    let type_idx = match in_progress.slot {
        Some(type_idx) => {
            let crate_idx = scratch.root_bundle.find_crate_or_create(def_cx);
            scratch.root_bundle.types[type_idx.0 as usize] =
                TypeLocationOwned::InLine { ty, crate_idx };
            scratch.recursive_types.insert(in_progress.key, type_idx);
            type_idx
        }
        None => {
            // the same definition used again: equal including its path, `other::Point` is not `geometry::Point`
            match scratch.root_bundle.find_type(&ty) {
                Some(type_idx) => type_idx,
                None => scratch.root_bundle.push_out_of_line_idx(ty, def_cx),
            }
        }
    };
    if no_owned_form {
        scratch.no_owned_form.insert(type_idx);
    }
    Ok(TypeOwned::OutOfLine { type_idx })
}

/// Types (structs or enums) with a hand-written `SerializeShrinkWrap` whose bytes are those of a derived struct beside them, by crate,
/// the type and that struct: the model describes the type with the struct's fields and directives, under the type's
/// own name. `exact_units::Dim` holds its bases as a tree and writes them as `DimWire`'s sorted list (UNIT-10); a test
/// there checks both write the same bytes. `exact_units::QuantityRef`, an enum of a quantity's definition or its id,
/// writes the id (UNIT-8), and so does `exact_units::SystemRef`, a system's definition or its id (UNIT-9).
const WIRE_SHAPES: [(&str, &str, &str); 3] = [
    ("exact_units", "Dim", "DimWire"),
    ("exact_units", "QuantityRef", "MarkerId"),
    ("exact_units", "SystemRef", "MarkerId"),
];

/// A type the walker can't find as written, by crate and name, with the struct the walker reads instead: declared
/// through a `macro_rules!` that expands to the struct (`exact_units::Fraction`, through its `fraction!`), so
/// nothing of that shape exists in the source text for the walker to re-parse. The fields and directives are
/// copied from the macro's body (`exact_units/src/exact/fraction.rs`, NUM-33's `exp` the fourth), kept in step by
/// hand until exact_units gives `Fraction` a literal shape struct of its own ([WIRE_SHAPES] style); the conformance
/// corpus's `stdlib.si.fraction.*` cases fail when they drift apart. `validate` is copied too, though the model doesn't
/// carry it (SW-20).
const MACRO_SHAPED: [(&str, &str, &str); 1] = [(
    "exact_units",
    "Fraction",
    "#[derive_shrink_wrap(borrowed, owned(feature = \"std\"), final_structure, validate = Self::validate)] \
     pub struct Fraction { pub neg: bool, pub num: u128, pub den: u128, pub exp: i32 }",
)];

/// [MACRO_SHAPED]'s struct for `user_ty` of `current_crate`, parsed once on demand.
fn macro_shaped_item(current_crate: &CrateContext, user_ty: &str) -> Option<Item> {
    let (_, _, src) = MACRO_SHAPED
        .iter()
        .find(|(krate, ty, _)| *krate == current_crate.crate_name() && *ty == user_ty)?;
    Some(Item::Struct(
        syn::parse_str(src).expect("MACRO_SHAPED entry is valid Rust"),
    ))
}

/// The shape struct of `ty_name` of `def_cx` in [WIRE_SHAPES], with the module that defines it.
fn wire_shape(
    def_cx: &CrateContext,
    ty_name: &str,
    scratch: &mut Scratch,
) -> Result<Option<(CrateContext, ItemStruct)>> {
    let Some((_, _, shape)) = WIRE_SHAPES
        .iter()
        .find(|(krate, ty, _)| *krate == def_cx.crate_name() && *ty == ty_name)
    else {
        return Ok(None);
    };
    match find_user_item(shape, def_cx, scratch)? {
        (shape_cx, Item::Struct(item_struct)) => Ok(Some((shape_cx, item_struct))),
        _ => Err(anyhow!(
            "{shape}, the wire shape of {ty_name}, is not a struct"
        )),
    }
}

/// A reference to `types_in_progress[pos]` while it is converted: its reserved index. Errors out when the cycle
/// goes through a generic definition.
fn refer_back(def_cx: &CrateContext, scratch: &mut Scratch, pos: usize) -> Result<TypeOwned> {
    let cycle = &scratch.types_in_progress[pos..];
    if let Some(generic) = cycle.iter().find(|t| t.generic) {
        let names: Vec<&str> = cycle.iter().map(|t| t.key.1.as_str()).collect();
        return Err(anyhow!(
            "Generic type {} refers to itself (through {}), only types without parameters can",
            generic.key.1,
            names.join(" -> ")
        )
        .context(def_cx.err_context()));
    }
    let slot = match scratch.types_in_progress[pos].slot {
        Some(slot) => slot,
        None => {
            // filled once the definition is converted
            let slot = UNib32(scratch.root_bundle.types.len() as u32);
            let crate_idx = scratch.root_bundle.find_crate_or_create(def_cx);
            scratch.root_bundle.types.push(TypeLocationOwned::InLine {
                ty: TypeOwned::Tuple(vec![]),
                crate_idx,
            });
            scratch.types_in_progress[pos].slot = Some(slot);
            slot
        }
    };
    Ok(TypeOwned::OutOfLine { type_idx: slot })
}

/// Type and const parameters of the definition `ident` (lifetimes are left out), each with its default as written.
fn convert_generic_params(
    ident: &syn::Ident,
    generics: &syn::Generics,
    def_cx: &CrateContext,
    scratch: &mut Scratch,
) -> Result<Vec<(GenericParamOwned, Option<ParamDefault>)>> {
    let mut params = vec![];
    for param in &generics.params {
        match param {
            syn::GenericParam::Lifetime(_) => {}
            syn::GenericParam::Type(type_param) => params.push((
                GenericParamOwned {
                    ident: type_param.ident.to_string(),
                    kind: GenericParamKindOwned::Type,
                },
                type_param
                    .default
                    .clone()
                    .map(|(_, ty)| ParamDefault::Type(Box::new(ty))),
            )),
            syn::GenericParam::Const(const_param) => {
                let ty = convert_const_param_ty(&const_param.ty).ok_or_else(|| {
                    anyhow!(
                        "{ident}: const parameter {} must be a bool or an integer",
                        const_param.ident
                    )
                    .context(def_cx.err_context())
                })?;
                params.push((
                    GenericParamOwned {
                        ident: const_param.ident.to_string(),
                        kind: GenericParamKindOwned::Const { ty },
                    },
                    const_param
                        .default
                        .clone()
                        .map(|(_, expr)| ParamDefault::Const(Box::new(expr))),
                ));
            }
        }
    }
    let _ = scratch;
    Ok(params)
}

/// Default of a parameter, `struct A<T = u8, const N: usize = 4>`.
enum ParamDefault {
    Type(Box<Type>),
    Const(Box<Expr>),
}

/// Type of a const parameter: `bool` or an integer, `usize` as `u64`, `isize` as `i64`.
fn convert_const_param_ty(ty: &Type) -> Option<TypeOwned> {
    let Type::Path(type_path) = ty else {
        return None;
    };
    let base = match type_path.path.get_ident()?.to_string().as_str() {
        "bool" => return Some(TypeOwned::Bool),
        "u8" => NumericBaseType::U8,
        "u16" => NumericBaseType::U16,
        "u32" => NumericBaseType::U32,
        "u64" | "usize" => NumericBaseType::U64,
        "u128" => NumericBaseType::U128,
        "i8" => NumericBaseType::I8,
        "i16" => NumericBaseType::I16,
        "i32" => NumericBaseType::I32,
        "i64" | "isize" => NumericBaseType::I64,
        "i128" => NumericBaseType::I128,
        _ => return None,
    };
    Some(numeric_base(base))
}

/// Arguments of `segment` for the parameters of `ident`: types and const values converted in `current_crate` with
/// the current generic scope, missing trailing ones from the parameters' defaults (converted in `def_cx`, each
/// parameter before it standing for its argument: `T = <V as RawValue>::Raw` of `Niched<V, N, T>`).
fn convert_generic_args(
    segment: &PathSegment,
    ident: &syn::Ident,
    generics: &syn::Generics,
    params: &[(GenericParamOwned, Option<ParamDefault>)],
    def_cx: &CrateContext,
    current_crate: &CrateContext,
    scratch: &mut Scratch,
) -> Result<Vec<GenericArgOwned>> {
    let err = |msg: String| anyhow!("{ident}: {msg}").context(current_crate.err_context());
    let written: Vec<&GenericArgument> = match &segment.arguments {
        PathArguments::None => vec![],
        PathArguments::AngleBracketed(args) => args
            .args
            .iter()
            .filter(|a| !matches!(a, GenericArgument::Lifetime(_)))
            .collect(),
        PathArguments::Parenthesized(_) => return Err(err("expected <..> arguments".into())),
    };
    if written.len() > params.len() {
        return Err(err(format!(
            "has {} type and const parameters, got {} arguments",
            params.len(),
            written.len()
        )));
    }
    let mut args: Vec<GenericArgOwned> = Vec::with_capacity(params.len());
    for (idx, (param, default)) in params.iter().enumerate() {
        let arg = match (written.get(idx), default) {
            (Some(arg), _) => convert_generic_arg(arg, param, current_crate, scratch)
                .map_err(|e| e.context(format!("argument {} of {ident}", param.ident)))?,
            (None, Some(default)) => {
                // the default is written in the definition's crate, where the caller's parameters are not in scope;
                // the definition's parameters before it are, as the arguments already found for them
                let before = params
                    .iter()
                    .zip(&args)
                    .map(|((param, _), arg)| (param.ident.clone(), arg.clone()))
                    .collect();
                let saved = std::mem::take(&mut scratch.generic_scope);
                let saved_alias_args = std::mem::replace(&mut scratch.alias_args, before);
                let saved_bounds =
                    std::mem::replace(&mut scratch.trait_bounds, param_bounds(generics));
                let arg = match default {
                    ParamDefault::Type(ty) => {
                        convert_ty(ty, def_cx, scratch).map(GenericArgOwned::Type)
                    }
                    ParamDefault::Const(expr) => {
                        convert_const_arg(expr, param, def_cx, scratch).map(GenericArgOwned::Const)
                    }
                };
                scratch.trait_bounds = saved_bounds;
                scratch.alias_args = saved_alias_args;
                scratch.generic_scope = saved;
                arg.map_err(|e| e.context(format!("default of {} of {ident}", param.ident)))?
            }
            (None, None) => {
                return Err(err(format!("missing argument for {}", param.ident)));
            }
        };
        args.push(arg);
    }
    Ok(args)
}

fn convert_generic_arg(
    arg: &GenericArgument,
    param: &GenericParamOwned,
    current_crate: &CrateContext,
    scratch: &mut Scratch,
) -> Result<GenericArgOwned> {
    match (&param.kind, arg) {
        (GenericParamKindOwned::Type, GenericArgument::Type(ty)) => Ok(GenericArgOwned::Type(
            convert_ty(ty, current_crate, scratch)?,
        )),
        (GenericParamKindOwned::Const { .. }, GenericArgument::Const(expr)) => {
            const_param_or_value(expr, param, current_crate, scratch)
        }
        // `N` and `SIZE` alone parse as types
        (GenericParamKindOwned::Const { .. }, GenericArgument::Type(Type::Path(type_path)))
            if type_path.path.get_ident().is_some() =>
        {
            let expr = Expr::Path(syn::ExprPath {
                attrs: vec![],
                qself: None,
                path: type_path.path.clone(),
            });
            const_param_or_value(&expr, param, current_crate, scratch)
        }
        _ => Err(anyhow!(
            "expected a {}",
            match param.kind {
                GenericParamKindOwned::Type => "type",
                GenericParamKindOwned::Const { .. } => "const value",
            }
        )),
    }
}

/// A const parameter of the definition being converted passed on, or a value.
fn const_param_or_value(
    expr: &Expr,
    param: &GenericParamOwned,
    current_crate: &CrateContext,
    scratch: &mut Scratch,
) -> Result<GenericArgOwned> {
    if let Expr::Path(path) = expr
        && let Some(name) = path.path.get_ident()
    {
        if let Some(arg) = alias_arg(scratch, &name.to_string()) {
            return match arg {
                GenericArgOwned::Type(_) => {
                    Err(anyhow!("type parameter {name} is used as a value"))
                }
                arg => Ok(arg.clone()),
            };
        }
        if let Some((idx, _)) = scope_param(scratch, &name.to_string()) {
            return Ok(GenericArgOwned::ConstParam(UNib32(idx)));
        }
    }
    Ok(GenericArgOwned::Const(convert_const_arg(
        expr,
        param,
        current_crate,
        scratch,
    )?))
}

/// Value of a const argument: an integer or bool literal (also `-1`, `{ 4 }`), a `const` of one ([find_const]), a
/// typed one's `MAX.get()`, or `EXPR as INT` of these ([const_expr_value]).
fn convert_const_arg(
    expr: &Expr,
    param: &GenericParamOwned,
    current_crate: &CrateContext,
    scratch: &mut Scratch,
) -> Result<ValueOwned> {
    let GenericParamKindOwned::Const { ty } = &param.kind else {
        return Err(anyhow!("{} is not a const parameter", param.ident));
    };
    let value = const_expr_value(expr, current_crate, scratch)?;
    let _ = scratch;
    match (ty, value) {
        (TypeOwned::Bool, ConstValue::Bool(b)) => Ok(ValueOwned::Bool(b)),
        (TypeOwned::NumericAny(NumericAnyTypeOwned::Base(base)), ConstValue::Int(v)) => {
            Ok(ValueOwned::Numeric(numeric_value(base, v)?))
        }
        (ty, value) => Err(anyhow!("{value:?} is not a value of {ty:?}")),
    }
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub(super) enum ConstValue {
    Bool(bool),
    Int(i128),
}

/// Value of a const expression: an integer or bool literal, `-EXPR`, `{ EXPR }`, `(EXPR)`, a `const` ([find_const]),
/// the number of a typed `const` (`MAX_NAME_LEN.get()`, [typed_const_number]), or `EXPR as INT` (`{ MAX_WATCHES as
/// i64 }` as a bound) with the value checked to fit `INT`: a cast that would wrap or cut in Rust is refused, never
/// read as the number Rust makes of it. `usize` and `isize` are taken as 32 bits wide, the narrowest of the targets
/// an API builds for.
pub(super) fn const_expr_value(
    expr: &Expr,
    current_crate: &CrateContext,
    scratch: &mut Scratch,
) -> Result<ConstValue> {
    match expr {
        Expr::Lit(lit) => match &lit.lit {
            Lit::Int(lit_int) => Ok(ConstValue::Int(lit_int.base10_parse()?)),
            Lit::Bool(lit_bool) => Ok(ConstValue::Bool(lit_bool.value)),
            _ => Err(anyhow!("expected an integer or bool literal")),
        },
        Expr::Unary(syn::ExprUnary {
            op: syn::UnOp::Neg(_),
            expr,
            ..
        }) => match const_expr_value(expr, current_crate, scratch)? {
            ConstValue::Int(v) => v
                .checked_neg()
                .map(ConstValue::Int)
                .ok_or_else(|| anyhow!("-({v}) is out of range")),
            ConstValue::Bool(_) => Err(anyhow!("a bool can't be negated")),
        },
        Expr::Block(block) => match block.block.stmts.as_slice() {
            [syn::Stmt::Expr(expr, None)] => const_expr_value(expr, current_crate, scratch),
            _ => Err(anyhow!("expected a block of one expression")),
        },
        Expr::Group(group) => const_expr_value(&group.expr, current_crate, scratch),
        Expr::Paren(paren) => const_expr_value(&paren.expr, current_crate, scratch),
        Expr::Cast(cast) => {
            let target = match &*cast.ty {
                syn::Type::Path(path) => path.path.get_ident().map(ToString::to_string),
                _ => None,
            }
            .ok_or_else(|| anyhow!("expected `as` an integer type"))?;
            let (min, max) = int_cast_range(&target)
                .ok_or_else(|| anyhow!("`as {target}`: expected `as` an integer type"))?;
            match const_expr_value(&cast.expr, current_crate, scratch)? {
                ConstValue::Int(v) if (min..=max).contains(&v) => Ok(ConstValue::Int(v)),
                ConstValue::Int(v) => Err(anyhow!(
                    "{v} doesn't fit {target} ({min}..={max}): `as` would change it"
                )),
                ConstValue::Bool(_) => Err(anyhow!("`as {target}` of a bool")),
            }
        }
        Expr::Path(path) => {
            let (def_cx, item_const) = find_const(&path.path, current_crate, scratch)?;
            const_expr_value(&item_const.expr, &def_cx, scratch)
                .with_context(|| format!("const {}", item_const.ident))
        }
        Expr::MethodCall(call) if call.method == "get" && call.args.is_empty() => {
            typed_const_number(&call.receiver, current_crate, scratch)
        }
        Expr::Call(_) => Err(anyhow!(
            "a typed number, not an integer: write `.get()` after the const's name"
        )),
        _ => Err(anyhow!(
            "expected an integer or bool literal, a const of one, `CONST.get()` of a typed one or `EXPR as INT`"
        )),
    }
}

/// The typed numbers of `exact_units` whose `get()` gives back the very number they were made from, in any unit, scale
/// and storage, and by any alias (`Bytes`, `Count`, `Millis`).
const TYPED_NUMBERS: [&str; 4] = ["Fixed", "Index", "IndexFrom1", "Seq"];

/// What makes one of [TYPED_NUMBERS] from its number, in a `const`.
const TYPED_NUMBER_CONSTRUCTORS: [&str; 3] = ["new", "of", "bounded"];

/// The number in a typed `const`, what its `get()` returns: `32` of `const MAX_NAME_LEN: Bytes<u16> = Bytes::new(32)`.
/// `expr` is the const's name, a const of another one included, or the call that makes the value. Only
/// [TYPED_NUMBERS] are read: another type's `new` and `get` may change the number, which its source alone tells.
fn typed_const_number(
    expr: &Expr,
    current_crate: &CrateContext,
    scratch: &mut Scratch,
) -> Result<ConstValue> {
    match expr {
        Expr::Path(path) => {
            let (def_cx, item_const) = find_const(&path.path, current_crate, scratch)?;
            typed_const_number(&item_const.expr, &def_cx, scratch)
                .with_context(|| format!("const {}", item_const.ident))
        }
        Expr::Block(block) => match block.block.stmts.as_slice() {
            [syn::Stmt::Expr(expr, None)] => typed_const_number(expr, current_crate, scratch),
            _ => Err(anyhow!("expected a block of one expression")),
        },
        Expr::Group(group) => typed_const_number(&group.expr, current_crate, scratch),
        Expr::Paren(paren) => typed_const_number(&paren.expr, current_crate, scratch),
        Expr::Call(call) => {
            let expected = || {
                anyhow!(
                    "`.get()` is read of a const made by `TYPE::new(N)`, `of` or `bounded`, TYPE a `Fixed`, `Index`, \
                     `IndexFrom1` or `Seq` of exact_units or an alias of one"
                )
            };
            let (Expr::Path(func), Some(number), 1) =
                (&*call.func, call.args.first(), call.args.len())
            else {
                return Err(expected());
            };
            let segments: Vec<&PathSegment> = func.path.segments.iter().collect();
            let [ty @ .., constructor] = segments.as_slice() else {
                return Err(expected());
            };
            if func.qself.is_some()
                || !TYPED_NUMBER_CONSTRUCTORS
                    .iter()
                    .any(|c| constructor.ident == c)
                || !is_typed_number(ty, current_crate, scratch)?
            {
                return Err(expected());
            }
            const_expr_value(number, current_crate, scratch)
        }
        _ => Err(anyhow!(
            "`.get()` is read of a typed const only, such as `MAX_LEN.get()`"
        )),
    }
}

/// Whether the type `path` names is one of [TYPED_NUMBERS], itself or through type aliases. Only looked up: nothing
/// enters the API's types.
fn is_typed_number(
    path: &[&PathSegment],
    current_crate: &CrateContext,
    scratch: &mut Scratch,
) -> Result<bool> {
    let Some((last, leading)) = path.split_last() else {
        return Ok(false);
    };
    let lookup_cx = if leading.is_empty() {
        current_crate.clone()
    } else {
        (*current_crate.resolve_path(leading.iter().map(|s| &s.ident), scratch)?).clone()
    };
    let (def_cx, item) = find_user_item(&last.ident.to_string(), &lookup_cx, scratch)?;
    match item {
        Item::Struct(item) => Ok(def_cx.crate_name() == "exact_units"
            && TYPED_NUMBERS.iter().any(|name| item.ident == name)),
        Item::Type(item) => match &*item.ty {
            Type::Path(TypePath {
                qself: None, path, ..
            }) => {
                let path: Vec<&PathSegment> = path.segments.iter().collect();
                is_typed_number(&path, &def_cx, scratch)
            }
            _ => Ok(false),
        },
        _ => Ok(false),
    }
}

/// The `const` `path` names and the module it is defined in: `N`, defined in `current_crate` or imported into it by
/// name or through a glob (API-75), or `module::N`, `crate::N`, `dep::N`, looked up the same way in that module.
fn find_const(
    path: &syn::Path,
    current_crate: &CrateContext,
    scratch: &mut Scratch,
) -> Result<(CrateContext, syn::ItemConst)> {
    let segments: Vec<&syn::PathSegment> = path.segments.iter().collect();
    let (last, leading) = segments
        .split_last()
        .ok_or_else(|| anyhow!("expected a const"))?;
    let lookup_cx = if leading.is_empty() {
        current_crate.clone()
    } else {
        (*current_crate.resolve_path(leading.iter().map(|s| &s.ident), scratch)?).clone()
    };
    let name = last.ident.to_string();
    let (def_cx, item) = find_item_in(
        &name,
        Namespace::Const,
        &lookup_cx,
        scratch,
        &mut HashSet::new(),
    )?;
    match item {
        Item::Const(item_const) => Ok((def_cx, item_const)),
        _ => Err(anyhow!("{name} is not a const").context(def_cx.err_context())),
    }
}

/// The values of the integer type `name` an `as` keeps unchanged; `usize` and `isize` as 32 bits.
fn int_cast_range(name: &str) -> Option<(i128, i128)> {
    Some(match name {
        "u8" => (0, u8::MAX.into()),
        "u16" => (0, u16::MAX.into()),
        "u32" | "usize" => (0, u32::MAX.into()),
        "u64" => (0, u64::MAX.into()),
        "u128" => (0, i128::MAX),
        "i8" => (i8::MIN.into(), i8::MAX.into()),
        "i16" => (i16::MIN.into(), i16::MAX.into()),
        "i32" | "isize" => (i32::MIN.into(), i32::MAX.into()),
        "i64" => (i64::MIN.into(), i64::MAX.into()),
        "i128" => (i128::MIN, i128::MAX),
        _ => return None,
    })
}

/// `v` as a value of the integer type `base`, an error when it doesn't fit.
fn numeric_value(base: &NumericBaseType, v: i128) -> Result<NumericValue> {
    use NumericBaseType::*;
    let out_of_range = || anyhow!("{v} is out of range of {base:?}");
    Ok(match base {
        U8 => NumericValue::U8(v.try_into().map_err(|_| out_of_range())?),
        U16 => NumericValue::U16(v.try_into().map_err(|_| out_of_range())?),
        U32 => NumericValue::U32(v.try_into().map_err(|_| out_of_range())?),
        U64 => NumericValue::U64(v.try_into().map_err(|_| out_of_range())?),
        U128 => NumericValue::U128(v.try_into().map_err(|_| out_of_range())?),
        I8 => NumericValue::I8(v.try_into().map_err(|_| out_of_range())?),
        I16 => NumericValue::I16(v.try_into().map_err(|_| out_of_range())?),
        I32 => NumericValue::I32(v.try_into().map_err(|_| out_of_range())?),
        I64 => NumericValue::I64(v.try_into().map_err(|_| out_of_range())?),
        I128 => NumericValue::I128(v),
        _ => return Err(anyhow!("{base:?} can't be the type of a const parameter")),
    })
}

/// Index and definition of the parameter `name` of the generic definition being converted.
pub(super) fn scope_param<'s>(
    scratch: &'s Scratch,
    name: &str,
) -> Option<(u32, &'s GenericParamOwned)> {
    scratch
        .generic_scope
        .iter()
        .enumerate()
        .find(|(_, p)| p.ident == name)
        .map(|(idx, p)| (idx as u32, p))
}

/// Argument a parameter of the type alias being converted stands for.
pub(super) fn alias_arg<'s>(scratch: &'s Scratch, name: &str) -> Option<&'s GenericArgOwned> {
    scratch
        .alias_args
        .iter()
        .find(|(ident, _)| ident == name)
        .map(|(_, arg)| arg)
}

/// Array length or `MaxLen` bound: an integer literal (also as `{ 64 }`), a `const` of one (defined, imported or
/// named by its path, as [find_const] finds it), a typed const's number (`{ MAX_NAME_LEN.get() as usize }`), or an
/// integer const parameter of the definition (or type alias) being converted.
fn convert_length(
    expr: &Expr,
    current_crate: &CrateContext,
    scratch: &mut Scratch,
) -> Result<Length> {
    if let Expr::Path(path) = expr
        && let Some(name) = path.path.get_ident()
        && let Some(arg) = alias_arg(scratch, &name.to_string())
    {
        return match arg {
            GenericArgOwned::Const(ValueOwned::Numeric(v)) => v
                .to_i128()
                .and_then(|v| u32::try_from(v).ok())
                .map(|v| Length::Fixed(UNib32(v)))
                .ok_or_else(|| anyhow!("{name} = {v:?} is not a length")),
            GenericArgOwned::ConstParam(idx) => Ok(Length::Param(*idx)),
            _ => Err(anyhow!("{name} is not an integer")),
        };
    }
    if let Expr::Path(path) = expr
        && let Some(name) = path.path.get_ident()
        && let Some((idx, param)) = scope_param(scratch, &name.to_string())
    {
        return match param.kind {
            GenericParamKindOwned::Const { .. } => Ok(Length::Param(UNib32(idx))),
            _ => Err(anyhow!("type parameter {name} is used as a length")),
        };
    }
    if let Expr::Block(block) = expr
        && let [syn::Stmt::Expr(expr, None)] = block.block.stmts.as_slice()
    {
        return convert_length(expr, current_crate, scratch);
    }
    match const_expr_value(expr, current_crate, scratch)
        .context("expected an integer literal, a const of one or a const parameter")?
    {
        ConstValue::Int(v) => u32::try_from(v)
            .map(|v| Length::Fixed(UNib32(v)))
            .map_err(|e| anyhow!(e).context(format!("{v} is not a length"))),
        ConstValue::Bool(_) => Err(anyhow!("a bool is not a length")),
    }
}

/// Whether `name` is defined in `cx` in the namespace `ns` or imported into it by name (globs are not followed, to
/// not walk in circles).
fn declares_or_imports(cx: &CrateContext, name: &str, ns: Namespace) -> bool {
    cx.lib_rs_ast.items.iter().any(|item| match item {
        Item::Use(item_use) => use_tree_path_to(&item_use.tree, name).is_some(),
        item => ns.defines(item, name),
    })
}

/// Whether `name` is declared or imported in `cx`, by name or through its glob imports, however deep: a server's
/// `use wire_weaver::prelude::*` reaches `CommonError` through that prelude's `pub use ww_api::prelude::*`. A module
/// looked into once is not looked into again (globs that lead back, `use super::*` under a parent's `use child::*`).
fn reaches(
    cx: &CrateContext,
    name: &str,
    ns: Namespace,
    scratch: &mut Scratch,
    visited: &mut HashSet<LookupKey>,
) -> bool {
    if !visited.insert(cx.lookup_key(name)) {
        return false;
    }
    if declares_or_imports(cx, name, ns) {
        return true;
    }
    cx.lib_rs_ast.items.iter().any(|item| {
        let Item::Use(item_use) = item else {
            return false;
        };
        use_tree_globs(&item_use.tree).into_iter().any(|path| {
            cx.resolve_path(path, scratch)
                .is_ok_and(|dependent| reaches(&dependent, name, ns, scratch, visited))
        })
    })
}

/// Whether `name` in `cx` is a type of a user crate: defined there, or imported by name from anywhere but
/// `core` / `std` / `alloc`.
fn is_user_item(cx: &CrateContext, name: &str) -> bool {
    cx.lib_rs_ast.items.iter().any(|item| match item {
        Item::Enum(item_enum) => item_enum.ident == name,
        Item::Struct(item_struct) => item_struct.ident == name,
        Item::Type(item_type) => item_type.ident == name,
        Item::Use(item_use) => use_tree_path_to(&item_use.tree, name).is_some_and(|(path, _)| {
            !path
                .first()
                .is_some_and(|first| matches!(first.to_string().as_str(), "core" | "std" | "alloc"))
        }),
        _ => false,
    })
}

/// Whether `name` is enumset's `EnumSet` or shrink_wrap's `EnumSetWithUnknown`: neither defined in `cx` nor
/// imported there from a path that names neither crate (`enumset::EnumSet`, `shrink_wrap::enum_set::EnumSet`).
fn is_enum_set(cx: &CrateContext, name: &str) -> bool {
    !cx.lib_rs_ast.items.iter().any(|item| match item {
        Item::Enum(item_enum) => item_enum.ident == name,
        Item::Struct(item_struct) => item_struct.ident == name,
        Item::Type(item_type) => item_type.ident == name,
        Item::Use(item_use) => use_tree_path_to(&item_use.tree, name).is_some_and(|(path, _)| {
            !path
                .iter()
                .any(|segment| *segment == "enumset" || *segment == "enum_set")
        }),
        _ => false,
    })
}

fn convert_ub_ib(user_ty: &str) -> Option<TypeOwned> {
    // u1, u2, .., u64, i2, i3, .., i64
    let user_ty = user_ty.to_lowercase();
    let xn = user_ty
        .strip_prefix("ub")
        .or_else(|| user_ty.strip_prefix("u"))
        .or_else(|| user_ty.strip_prefix("ib"))
        .or_else(|| user_ty.strip_prefix("i"))?;
    let bits: Result<u8, _> = xn.parse();
    if let Ok(bits) = bits
        && user_ty.starts_with('u')
        && (1..=64).contains(&bits)
    {
        return Some(numeric_base(NumericBaseType::UB(UBits(bits))));
    }
    if let Ok(bits) = bits
        && user_ty.starts_with('i')
        && (2..=64).contains(&bits)
    {
        return Some(numeric_base(NumericBaseType::IB(IBits(bits))));
    }
    None
}

fn convert_item_enum(
    current_crate: &CrateContext,
    scratch: &mut Scratch,
    ty_name: String,
    path: Option<Vec<String>>,
    item_enum: &ItemEnum,
) -> Result<TypeOwned> {
    let mut variants = vec![];
    let mut discriminant = 0;
    let mut written_future_version = None;
    for variant in &item_enum.variants {
        // holds a discriminant from a newer version, it is not a variant on the wire (SW-16)
        if variant.attrs.iter().any(is_future_version_attr) {
            written_future_version =
                Some((variant.ident.to_string(), future_version_bits(variant)));
            continue;
        }
        let fields = convert_fields(
            &variant.fields,
            current_crate,
            scratch,
            false,
            &format!("{ty_name}::{}", variant.ident),
        )?;
        if let Some((_, explicit_discriminant)) = &variant.discriminant {
            if let Expr::Lit(expr_lit) = explicit_discriminant
                && let Lit::Int(lit_int) = &expr_lit.lit
            {
                discriminant = lit_int
                    .base10_parse()
                    .context("parsing enum discriminant")
                    .context(current_crate.err_context())?;
            } else {
                return Err(anyhow!("enum discriminant must be an integer literal")
                    .context(current_crate.err_context()));
            }
        }
        let since = get_since_attr(&variant.attrs, current_crate, scratch)?;
        variants.push(VariantOwned {
            docs: collect_docs(&variant.attrs),
            ident: variant.ident.to_string(),
            fields,
            discriminant: UNib32(discriminant),
            since,
        });
        discriminant += 1;
    }
    // an enum only sets of it put on the wire (INT-27): the bits of its variants, no repr or size of its own
    let set_only = derives_enum_set_type(&item_enum.attrs)
        && derive_shrink_wrap_args(&item_enum.attrs, current_crate)?
            .ww_repr
            .is_none();
    let (repr, size) = if set_only {
        (Repr::UNib32, ElementSize::UnsizedFinalStructure)
    } else {
        (
            get_repr(&item_enum.attrs, current_crate, &ty_name)?,
            get_size_assumption(&item_enum.attrs, current_crate)?,
        )
    };
    let future_version = future_version(
        &derive_shrink_wrap_args(&item_enum.attrs, current_crate)?,
        written_future_version,
        &size,
        &repr,
        &variants,
    );
    note_moved_type(
        current_crate,
        scratch,
        path.as_deref(),
        &ty_name,
        &item_enum.attrs,
    )?;
    note_full_enum(
        current_crate,
        scratch,
        path.as_deref(),
        &ty_name,
        &item_enum.attrs,
    )?;
    let ty = TypeOwned::Enum(ItemEnumOwned {
        instance_of: None,
        future_version: Some(future_version),
        size,
        repr,
        crate_idx: scratch.root_bundle.find_crate_or_create(current_crate),
        docs: collect_docs(&item_enum.attrs),
        ident: ty_name,
        generics: scratch.generic_scope.clone(),
        variants,
        path,
    });
    Ok(ty)
}

fn convert_item_struct(
    current_crate: &CrateContext,
    scratch: &mut Scratch,
    ty_name: String,
    path: Option<Vec<String>>,
    item_struct: &ItemStruct,
) -> Result<TypeOwned> {
    let args = derive_shrink_wrap_args(&item_struct.attrs, current_crate)?;
    let mut fields = convert_fields(
        &item_struct.fields,
        current_crate,
        scratch,
        args.sparse,
        &ty_name,
    )?;
    if args.transparent {
        transparent_field(&ty_name, &mut fields).context(current_crate.err_context())?;
    }
    let size = match args.size_assumption {
        // DER-18: the size class is the field's, read through `transparent`; an older reader takes the struct as
        // `final_structure`, the same bytes in a parent
        _ if args.transparent => ElementSize::UnsizedFinalStructure,
        Some(size) => size,
        // as shrink_wrap_derive's `struct_size_assumption`: `fixed_layout` implies `sized`, or `self_describing`
        // with an `Option` or `Result` last
        None if args.fixed_layout => {
            let last_is_flagged = item_struct.fields.iter().next_back().is_some_and(|f| {
                matches!(&f.ty, syn::Type::Path(p) if p.path.segments.last()
                    .is_some_and(|s| s.ident == "Option" || s.ident == "Result"))
            });
            if last_is_flagged {
                ElementSize::SelfDescribing
            } else {
                ElementSize::Sized { size_bits: 0 }
            }
        }
        None => ElementSize::Unsized,
    };
    let marker = marker_def(
        item_struct,
        current_crate.crate_name(),
        &mut CrateRefs {
            current_crate,
            scratch,
        },
    )
    .context(current_crate.err_context())?;
    if marker.is_some() {
        unique_marker(current_crate, scratch, &item_struct.ident.to_string())?;
    }
    if let Some(MarkerDefOwned::Quantity(q)) = &marker {
        one_open_root(q, scratch).context(current_crate.err_context())?;
    }
    note_moved_type(
        current_crate,
        scratch,
        path.as_deref(),
        &ty_name,
        &item_struct.attrs,
    )?;
    let ty = TypeOwned::Struct(ItemStructOwned {
        instance_of: None,
        size,
        crate_idx: scratch.root_bundle.find_crate_or_create(current_crate),
        docs: collect_docs(&item_struct.attrs),
        ident: ty_name,
        generics: scratch.generic_scope.clone(),
        fields,
        sparse: args.sparse,
        path,
        extra: ItemStructOwned::extra_of(args.transparent, marker),
    });
    Ok(ty)
}

/// Records the `#[moved_from(..)]` of a type or marker line (EVO-97) in [Scratch::moved_types], once per definition.
fn note_moved_type(
    current_crate: &CrateContext,
    scratch: &mut Scratch,
    path: Option<&[String]>,
    ty_name: &str,
    attrs: &[syn::Attribute],
) -> Result<()> {
    let name = ww_self::qualified_name(path, ty_name);
    let from = get_type_moved_from_attrs(attrs, current_crate.crate_name(), &name)
        .context(current_crate.err_context())?;
    if from.is_empty() {
        return Ok(());
    }
    let moved = ww_self::MovedTypeOwned {
        crate_version: current_crate.version().clone(),
        name,
        from,
    };
    if !scratch.moved_types.contains(&moved) {
        scratch.moved_types.push(moved);
    }
    Ok(())
}

/// Keeps the enum `ty_name` in `scratch` when it is marked `#[full_enum("reason")]` (EVO-115).
fn note_full_enum(
    current_crate: &CrateContext,
    scratch: &mut Scratch,
    path: Option<&[String]>,
    ty_name: &str,
    attrs: &[Attribute],
) -> Result<()> {
    let name = ww_self::qualified_name(path, ty_name);
    let Some(reason) = full_enum_reason(attrs)
        .with_context(|| format!("#[full_enum] on {}::{name}", current_crate.crate_name()))
        .context(current_crate.err_context())?
    else {
        return Ok(());
    };
    let full = FullEnum {
        crate_version: current_crate.version().clone(),
        name,
        reason,
    };
    if !scratch.full_enums.contains(&full) {
        scratch.full_enums.push(full);
    }
    Ok(())
}

/// Refuses a second open root of one dimension (a root quantity that is not a kind of its own, UNIT-8): each would
/// be the dimension's quantity `Derived` stands for, so two of them would each convert with a plain unit of the
/// dimension but not with each other. The second one is declared `kind`, or a child of the first.
fn one_open_root(q: &exact_units::QuantityDefOwned, scratch: &Scratch) -> Result<()> {
    if q.parent.is_some() || q.is_kind {
        return Ok(());
    }
    let other = scratch.root_bundle.types.iter().find_map(|t| match t {
        TypeLocationOwned::InLine {
            ty: TypeOwned::Struct(s),
            ..
        } => s.marker()?.quantity_def().filter(|o| {
            o.parent.is_none() && !o.is_kind && o.id != q.id && o.dim.as_dim().same(q.dim.as_dim())
        }),
        _ => None,
    });
    match other {
        Some(o) => Err(anyhow!(
            "quantities {}::{} and {}::{}: two open roots of the dimension {}; declare one `kind`, or a child of the \
             other",
            o.id.crate_name,
            o.id.name,
            q.id.crate_name,
            q.id.name,
            q.dim.as_dim()
        )),
        None => Ok(()),
    }
}

/// Refuses a second marker named `ident` in another module of the crate: a marker is identified by its crate and
/// ident (`exact_units::MarkerId`, UNIT-7), so a client could not tell the two apart.
fn unique_marker(current_crate: &CrateContext, scratch: &mut Scratch, ident: &str) -> Result<()> {
    let key = (
        current_crate.crate_name().replace('-', "_"),
        ident.to_string(),
    );
    let module = current_crate.module_names();
    match scratch.marker_modules.get(&key) {
        Some(first) if *first != module => Err(anyhow!(
            "markers {0}::{1} and {0}::{2}: two unit, scale or origin markers of crate {0} named {3}; a marker is \
             known by its crate and name, rename one",
            key.0,
            first.iter().map(|m| format!("{m}::")).collect::<String>() + ident,
            module.iter().map(|m| format!("{m}::")).collect::<String>() + ident,
            ident,
        ))
        .context(current_crate.err_context()),
        Some(_) => Ok(()),
        None => {
            scratch.marker_modules.insert(key, module);
            Ok(())
        }
    }
}

/// Leaves only the one field of a `transparent` struct (DER-18) in `fields`: `PhantomData` fields are already left
/// out, `()` ones go too. Zero or more than one field left is an error, as in `shrink_wrap_derive`.
fn transparent_field(ty_name: &str, fields: &mut FieldsOwned) -> Result<()> {
    let count = match fields {
        FieldsOwned::Named(defs) | FieldsOwned::Unnamed(defs) => {
            defs.retain(|f| !matches!(&f.ty, TypeOwned::Tuple(types) if types.is_empty()));
            defs.len()
        }
        FieldsOwned::Unit => 0,
    };
    if count != 1 {
        return Err(anyhow!(
            "transparent struct {ty_name} must have exactly one field that isn't zero bits, has {count}"
        ));
    }
    Ok(())
}

/// `sparse`: the struct is `#[derive_shrink_wrap(sparse, ..)]` (DER-13), so each field's [FieldOwned::slot] is its
/// `#[slot = N]`, or the previous field's slot + 1 (0 for the first), mirroring `shrink_wrap_derive`'s
/// `ItemStruct::from_syn_sparse`.
pub(super) fn convert_fields(
    fields: &Fields,
    current_crate: &CrateContext,
    scratch: &mut Scratch,
    sparse: bool,
    item_path: &str,
) -> Result<FieldsOwned> {
    match fields {
        Fields::Named(_) | Fields::Unnamed(_) => {
            let mut owned = vec![];
            let mut next_slot = 0u32;
            for f in fields {
                // zero bits on the wire (DER-15): not a field of the model, its parameter stays in the generics
                if is_phantom_data(&f.ty) {
                    continue;
                }
                if let Some(ident) = &f.ident {
                    let name = ident.to_string();
                    let item = format!("{item_path}::{name}");
                    if !is_silenced(&f.attrs, &name)
                        && let Some(hint) = suggest(&item, &name, &f.ty, &collect_docs(&f.attrs))
                    {
                        scratch.unit_hints.push(hint);
                    }
                    if let Some(violation) = unreasoned_silence(&item, &f.attrs, &name, false) {
                        scratch.unreasoned.push(violation);
                    }
                }
                let since = get_since_attr(&f.attrs, current_crate, scratch)?;
                let default = get_default_attr(&f.attrs, current_crate)?;
                let wire = get_wire_attr(&f.attrs);
                // a user wire type is an opaque run of its bytes in a `Series` (DER-23, `series::WiredOpaque`)
                let series_opaque = has_series_opaque(&f.attrs)
                    || wire.as_ref().is_some_and(|w| !is_wire_integer(w));
                let ty = if f.attrs.iter().any(|a| a.path().is_ident("flag")) {
                    flag_ty(f, fields, current_crate)?
                } else if let Some(wire) = wire {
                    // a plain value in Rust, `W` on the wire: the model has the wire type (DER-19, DER-23)
                    convert_ty(&wire, current_crate, scratch)?
                } else {
                    convert_ty(&f.ty, current_crate, scratch)?
                };
                let slot = if sparse {
                    let slot = get_slot_attr(&f.attrs, current_crate)?.unwrap_or(next_slot);
                    next_slot = slot + 1;
                    Some(UNib32(slot))
                } else {
                    None
                };
                owned.push(FieldOwned {
                    docs: collect_docs(&f.attrs),
                    ident: f.ident.as_ref().map(|i| i.to_string()),
                    ty,
                    default,
                    since,
                    slot,
                    series_opaque,
                });
            }
            if matches!(fields, Fields::Unnamed(_)) {
                Ok(FieldsOwned::Unnamed(owned))
            } else {
                Ok(FieldsOwned::Named(owned))
            }
        }
        Fields::Unit => Ok(FieldsOwned::Unit),
    }
}

/// `PhantomData<T>`, also as `core::marker::PhantomData<T>`.
pub(crate) fn is_phantom_data(ty: &Type) -> bool {
    matches!(ty, Type::Path(p) if p.qself.is_none() && p.path.segments.last().is_some_and(|s| s.ident == "PhantomData"))
}

/// `W` of `#[wire(W)]` or `#[cfg_attr(pred, wire(W))]` (DER-19); the derive checks the form, and that `pred` holds
/// wherever the derive runs.
fn get_wire_attr(attrs: &[Attribute]) -> Option<Type> {
    attrs.iter().find_map(|a| {
        let Meta::List(list) = &a.meta else {
            return None;
        };
        if a.path().is_ident("wire") {
            return syn::parse2(list.tokens.clone()).ok();
        }
        if !a.path().is_ident("cfg_attr") {
            return None;
        }
        let metas = list
            .parse_args_with(syn::punctuated::Punctuated::<Meta, syn::Token![,]>::parse_terminated)
            .ok()?;
        metas.into_iter().skip(1).find_map(|m| match m {
            Meta::List(wire) if wire.path.is_ident("wire") => syn::parse2(wire.tokens).ok(),
            _ => None,
        })
    })
}

/// An integer wire type of `#[wire(W)]` (DER-19: `u8`..`u64`, `i8`..`i64`, `Nibble`, `U1`..`U64`, `I2`..`I64`,
/// `UNib32`, `UVlq32`, `UVlq64`), as the derive tells it from a user type (DER-23).
fn is_wire_integer(ty: &Type) -> bool {
    let Type::Path(p) = ty else {
        return false;
    };
    let Some(last) = p.path.segments.last() else {
        return false;
    };
    if !last.arguments.is_empty() {
        return false;
    }
    let name = last.ident.to_string();
    if matches!(
        name.as_str(),
        "u8" | "u16"
            | "u32"
            | "u64"
            | "i8"
            | "i16"
            | "i32"
            | "i64"
            | "Nibble"
            | "UNib32"
            | "INib32"
            | "UVlq32"
            | "UVlq64"
    ) {
        return true;
    }
    let (min, bits) = match (name.strip_prefix('U'), name.strip_prefix('I')) {
        (Some(bits), _) => (1, bits),
        (_, Some(bits)) => (2, bits),
        _ => return false,
    };
    bits.parse::<u8>().is_ok_and(|b| (min..=64).contains(&b))
}

/// `#[series(opaque)]` (SW-60): the field is an opaque run of its bytes in a `Series`; the derive checks the form.
fn has_series_opaque(attrs: &[Attribute]) -> bool {
    attrs.iter().any(|a| {
        a.path().is_ident("series")
            && matches!(&a.meta, syn::Meta::List(list) if list.tokens.to_string() == "opaque")
    })
}

/// `#[slot = N]` (DER-13, a field of a `sparse` struct).
fn get_slot_attr(attrs: &[Attribute], current_crate: &CrateContext) -> Result<Option<u32>> {
    let Some(attr) = attrs.iter().find(|a| a.path().is_ident("slot")) else {
        return Ok(None);
    };
    if let Meta::NameValue(name_value) = &attr.meta
        && let Expr::Lit(expr_lit) = &name_value.value
        && let Lit::Int(lit_int) = &expr_lit.lit
    {
        Ok(Some(
            lit_int
                .base10_parse()
                .context(current_crate.err_context())?,
        ))
    } else {
        Err(anyhow!("expected #[slot = N] with an integer literal N")
            .context(current_crate.err_context()))
    }
}

/// `#[flag] name: bool`, the relocated flag of the `Option` or `Result` field `name` that comes after it.
fn flag_ty(field: &syn::Field, fields: &Fields, current_crate: &CrateContext) -> Result<TypeOwned> {
    let err = |msg: &str| Err(anyhow!("#[flag] {msg}").context(current_crate.err_context()));
    let Some(ident) = &field.ident else {
        return err("is only supported on named fields");
    };
    if !matches!(&field.ty, Type::Path(p) if p.path.is_ident("bool")) {
        return err(&format!("{ident} must be a bool"));
    }
    let is_flagged = |f: &syn::Field| matches!(&f.ty, Type::Path(p) if p.path.segments.last().is_some_and(|s| s.ident == "Option" || s.ident == "Result"));
    let target = fields
        .iter()
        .skip_while(|f| !std::ptr::eq(*f, field))
        .skip(1)
        .find(|f| f.ident.as_ref() == Some(ident));
    match target {
        Some(target) if is_flagged(target) => Ok(TypeOwned::Flag),
        _ => err(&format!(
            "{ident} must be followed by an Option or Result field with the same name"
        )),
    }
}

fn convert_ty_vec(
    segment: &PathSegment,
    current_crate: &CrateContext,
    scratch: &mut Scratch,
) -> Result<TypeOwned> {
    let inner_ty = get_inner_angle_bracketed_ty(segment, current_crate)?;
    let inner_ty = convert_ty(inner_ty, current_crate, scratch)?;
    Ok(TypeOwned::Vec(Box::new(inner_ty)))
}

/// `MaxLen<T, N>`, `T` a list or a string, `N` a length as [convert_length] takes it.
fn convert_ty_max_len(
    segment: &PathSegment,
    current_crate: &CrateContext,
    scratch: &mut Scratch,
) -> Result<TypeOwned> {
    let err = |msg: &str| anyhow!("MaxLen<T, N>: {msg}").context(current_crate.err_context());
    let PathArguments::AngleBracketed(args) = &segment.arguments else {
        return Err(err("expected generic arguments"));
    };
    let mut args = args.args.iter();
    let (Some(GenericArgument::Type(inner_ty)), Some(len), None) =
        (args.next(), args.next(), args.next())
    else {
        return Err(err("expected a type and a length"));
    };
    let max_len =
        convert_length_arg(len, current_crate, scratch).map_err(|e| e.context(err("N")))?;
    let inner_ty = convert_ty(inner_ty, current_crate, scratch)?;
    if !matches!(inner_ty, TypeOwned::Vec(_) | TypeOwned::String) {
        return Err(err("T must be a Vec, RefVec, String or &str"));
    }
    Ok(TypeOwned::MaxLen {
        max_len,
        ty: Box::new(inner_ty),
    })
}

/// `shrink_wrap::ArrayString<N>`: a `MaxLen<String, N>`, the same bytes, `N` as in [convert_ty_max_len].
fn convert_ty_array_string(
    segment: &PathSegment,
    current_crate: &CrateContext,
    scratch: &mut Scratch,
) -> Result<TypeOwned> {
    let err = |msg: &str| anyhow!("ArrayString<N>: {msg}").context(current_crate.err_context());
    let PathArguments::AngleBracketed(args) = &segment.arguments else {
        return Err(err("expected a length"));
    };
    let [len] = Vec::from_iter(&args.args)[..] else {
        return Err(err("expected a length"));
    };
    let max_len =
        convert_length_arg(len, current_crate, scratch).map_err(|e| e.context(err("N")))?;
    Ok(TypeOwned::MaxLen {
        max_len,
        ty: Box::new(TypeOwned::String),
    })
}

/// `shrink_wrap::ArrayVec<T, N>`: a `MaxLen<Vec<T>, N>`, the same bytes, `N` as in [convert_ty_max_len].
fn convert_ty_array_vec(
    segment: &PathSegment,
    current_crate: &CrateContext,
    scratch: &mut Scratch,
) -> Result<TypeOwned> {
    let err = |msg: &str| anyhow!("ArrayVec<T, N>: {msg}").context(current_crate.err_context());
    let PathArguments::AngleBracketed(args) = &segment.arguments else {
        return Err(err("expected a type and a length"));
    };
    let [GenericArgument::Type(item_ty), len] = Vec::from_iter(&args.args)[..] else {
        return Err(err("expected a type and a length"));
    };
    let max_len =
        convert_length_arg(len, current_crate, scratch).map_err(|e| e.context(err("N")))?;
    let item_ty = convert_ty(item_ty, current_crate, scratch)?;
    Ok(TypeOwned::MaxLen {
        max_len,
        ty: Box::new(TypeOwned::Vec(Box::new(item_ty))),
    })
}

/// A length given as a generic argument, see [convert_length].
fn convert_length_arg(
    len: &GenericArgument,
    current_crate: &CrateContext,
    scratch: &mut Scratch,
) -> Result<Length> {
    match len {
        GenericArgument::Const(expr) => convert_length(expr, current_crate, scratch),
        // `N` and `consts::N` alone parse as a type
        GenericArgument::Type(Type::Path(type_path))
            if type_path.qself.is_none()
                && type_path
                    .path
                    .segments
                    .iter()
                    .all(|s| s.arguments.is_none()) =>
        {
            let expr = Expr::Path(syn::ExprPath {
                attrs: vec![],
                qself: None,
                path: type_path.path.clone(),
            });
            convert_length(&expr, current_crate, scratch)
        }
        _ => Err(anyhow!("expected a length")),
    }
}

fn convert_ty_option(
    segment: &PathSegment,
    current_crate: &CrateContext,
    scratch: &mut Scratch,
) -> Result<TypeOwned> {
    let inner_ty = get_inner_angle_bracketed_ty(segment, current_crate)?;
    let inner_ty = convert_ty(inner_ty, current_crate, scratch)?;
    Ok(TypeOwned::Option {
        some_ty: Box::new(inner_ty),
    })
}

fn convert_ty_result(
    segment: &PathSegment,
    current_crate: &CrateContext,
    scratch: &mut Scratch,
) -> Result<TypeOwned> {
    let PathArguments::AngleBracketed(arg) = &segment.arguments else {
        return Err(anyhow!("expected Result<T, E>, got Result or Result()"));
    };
    let mut args = arg.args.iter();
    let (Some(ok_arg), Some(err_arg)) = (args.next(), args.next()) else {
        return Err(anyhow!("expected Result<T, E>"));
    };
    let (GenericArgument::Type(ok_ty), GenericArgument::Type(err_ty)) = (ok_arg, err_arg) else {
        return Err(anyhow!("expected Result<T, E>, got {arg:?}"));
    };
    let ok_ty = convert_ty(ok_ty, current_crate, scratch)?;
    let err_ty = convert_ty(err_ty, current_crate, scratch)?;
    Ok(TypeOwned::Result {
        ok_ty: Box::new(ok_ty),
        err_ty: Box::new(err_ty),
    })
}

fn convert_ty_range(
    segment: &PathSegment,
    current_crate: &CrateContext,
    scratch: &mut Scratch,
) -> Result<TypeOwned> {
    let inner_ty = get_inner_angle_bracketed_ty(segment, current_crate)?;
    let inner_ty = convert_ty(inner_ty, current_crate, scratch)?;
    let TypeOwned::NumericAny(NumericAnyTypeOwned::Base(numeric_base)) = inner_ty else {
        return Err(anyhow!(
            "Range only supports numeric types, got {inner_ty:?}"
        ));
    };
    Ok(TypeOwned::Range(Box::new(numeric_base)))
}

fn convert_ty_range_inclusive(
    segment: &PathSegment,
    current_crate: &CrateContext,
    scratch: &mut Scratch,
) -> Result<TypeOwned> {
    let inner_ty = get_inner_angle_bracketed_ty(segment, current_crate)?;
    let inner_ty = convert_ty(inner_ty, current_crate, scratch)?;
    let TypeOwned::NumericAny(NumericAnyTypeOwned::Base(numeric_base)) = inner_ty else {
        return Err(anyhow!(
            "RangeInclusive only supports numeric types, got {inner_ty:?}"
        ));
    };
    Ok(TypeOwned::RangeInclusive(Box::new(numeric_base)))
}

fn convert_ty_ref_box(
    segment: &PathSegment,
    current_crate: &CrateContext,
    scratch: &mut Scratch,
) -> Result<TypeOwned> {
    let inner_ty = get_inner_angle_bracketed_ty(segment, current_crate)?;
    let inner_ty = convert_ty(inner_ty, current_crate, scratch)?;
    Ok(TypeOwned::Box(Box::new(inner_ty)))
}

fn get_inner_angle_bracketed_ty<'i>(
    segment: &'i PathSegment,
    current_crate: &CrateContext,
) -> Result<&'i Type> {
    let outer = segment.ident.to_string(); // Vec, Option, Box, etc.
    let PathArguments::AngleBracketed(arg) = &segment.arguments else {
        return Err(
            anyhow!("{segment:?}: expected {outer}<T>, got {outer} or {outer}()")
                .context(current_crate.err_context()),
        );
    };
    let mut args = arg.args.iter();
    let Some(arg) = args.next() else {
        return Err(anyhow!("expected {outer}<T>, got {outer}<T, ?>"));
    };
    let arg = if matches!(arg, GenericArgument::Lifetime(_)) {
        let Some(arg) = args.next() else {
            return Err(anyhow!("expected {outer}<'i, T>, got {outer}<'i, T, ?>"));
        };
        arg
    } else {
        arg
    };
    let GenericArgument::Type(inner_ty) = arg else {
        return Err(anyhow!("expected {outer}<T>, got {arg:?}"));
    };
    Ok(inner_ty)
}

/// The catch-all `shrink_wrap_derive` gives the enum (SW-47, see its `apply_future_version_arg`): the written
/// `#[future_version]` variant, else `Unknown(u32)` (or `future_version = <Name>`) for an `Unsized` enum with a free
/// discriminant that doesn't say `no_future_version`.
fn future_version(
    args: &Args,
    written: Option<(String, Option<u8>)>,
    size: &ElementSize,
    repr: &Repr,
    variants: &[VariantOwned],
) -> FutureVersionOwned {
    if let Some((ident, bits)) = written {
        return FutureVersionOwned::Variant { ident, bits };
    }
    let max_discriminant = match repr {
        Repr::Nibble => 15,
        Repr::BitAligned(bits) => u32::MAX >> (32 - u32::from(*bits).clamp(1, 32)),
        Repr::ByteAlignedU8 => u8::MAX.into(),
        Repr::ByteAlignedU16 => u16::MAX.into(),
        Repr::UNib32 | Repr::ByteAlignedU32 => u32::MAX,
    };
    let used: HashSet<u32> = variants.iter().map(|v| v.discriminant.0).collect();
    if args.no_future_version
        || !matches!(size, ElementSize::Unsized)
        || used.len() as u64 > u64::from(max_discriminant)
    {
        return FutureVersionOwned::Off;
    }
    FutureVersionOwned::Variant {
        ident: args
            .future_version
            .clone()
            .unwrap_or_else(|| "Unknown".into()),
        bits: None,
    }
}

/// `#[future_version]`, or `#[cfg_attr(pred, future_version)]` on a type whose derive is behind a `cfg_attr`
/// (`exact_units::Prefix`).
fn is_future_version_attr(attr: &Attribute) -> bool {
    if attr.path().is_ident("future_version") {
        return true;
    }
    if !attr.path().is_ident("cfg_attr") {
        return false;
    }
    let Meta::List(list) = &attr.meta else {
        return false;
    };
    list.parse_args_with(syn::punctuated::Punctuated::<Meta, syn::Token![,]>::parse_terminated)
        .is_ok_and(|metas| {
            metas.len() == 2 && matches!(&metas[1], Meta::Path(p) if p.is_ident("future_version"))
        })
}

/// Width of a written `#[future_version]` variant's field when narrower than `u32` (DER-25), the derive checks it
/// is `u8`, `u16` or `u32`.
fn future_version_bits(variant: &syn::Variant) -> Option<u8> {
    let Fields::Unnamed(fields) = &variant.fields else {
        return None;
    };
    let Some(Type::Path(path)) = fields.unnamed.first().map(|f| &f.ty) else {
        return None;
    };
    match path.path.get_ident().map(|i| i.to_string()).as_deref() {
        Some("u8") => Some(8),
        Some("u16") => Some(16),
        _ => None,
    }
}

/// Whether an item derives `enumset::EnumSetType`: its values go on the wire only as sets.
fn derives_enum_set_type(attrs: &[Attribute]) -> bool {
    attrs
        .iter()
        .filter(|a| a.path().is_ident("derive"))
        .any(|a| {
            a.parse_args_with(
                syn::punctuated::Punctuated::<syn::Path, syn::Token![,]>::parse_terminated,
            )
            .is_ok_and(|paths| {
                paths
                    .iter()
                    .any(|p| p.segments.last().is_some_and(|s| s.ident == "EnumSetType"))
            })
        })
}

fn get_repr(attrs: &[Attribute], current_crate: &CrateContext, enum_name: &str) -> Result<Repr> {
    let args = derive_shrink_wrap_args(attrs, current_crate)?;
    args.ww_repr.ok_or_else(|| {
        anyhow!("ww_repr directive is required for enum: {enum_name}")
            .context(current_crate.err_context())
    })
}

fn get_size_assumption(attrs: &[Attribute], current_crate: &CrateContext) -> Result<ElementSize> {
    let args = derive_shrink_wrap_args(attrs, current_crate)?;
    Ok(args.size_assumption.unwrap_or(ElementSize::Unsized))
}

fn get_default_attr(
    attrs: &[Attribute],
    current_crate: &CrateContext,
) -> Result<Option<ValueOwned>> {
    let Some(attr) = attrs.iter().find(|a| a.path().is_ident("default")) else {
        return Ok(None);
    };
    if let Meta::NameValue(_name_value) = &attr.meta {
        // only the presence of a default is used (in client compatibility checks), the expression is not evaluated
        Ok(Some(ValueOwned::Bool(false)))
    } else {
        Err(anyhow!("expected #[default = value]").context(current_crate.err_context()))
    }
}

#[cfg(test)]
pub(in crate::transform) mod recursive_tests {
    use std::path::PathBuf;
    use ww_self::{ApiBundleOwned, TypeLocationOwned, TypeOwned};

    /// Loads trait `Api` from a throwaway crate with `lib_rs` (after the trait).
    pub(in crate::transform) fn load(
        name: &str,
        methods: &str,
        types: &str,
    ) -> anyhow::Result<ApiBundleOwned> {
        let dir: PathBuf = std::env::temp_dir()
            .join("ww_core_recursive_tests")
            .join(format!("{name}-{}", std::process::id()));
        std::fs::create_dir_all(dir.join("src")).unwrap();
        std::fs::write(
            dir.join("Cargo.toml"),
            "[package]\nname = \"test_api\"\nversion = \"0.1.0\"\nedition = \"2024\"\npublish = false\n",
        )
        .unwrap();
        let lib_rs =
            format!("#[ww_api_root]\n#[effect(edit)]\npub trait Api {{\n{methods}\n}}\n{types}");
        std::fs::write(dir.join("src/lib.rs"), lib_rs).unwrap();
        let bundle = crate::load(&dir, Some("Api".into()), false);
        std::fs::remove_dir_all(&dir).unwrap();
        bundle
    }

    pub(super) fn names(bundle: &ApiBundleOwned) -> Vec<String> {
        bundle
            .types
            .iter()
            .map(|location| match location {
                TypeLocationOwned::InLine {
                    ty: TypeOwned::Struct(s),
                    ..
                } => s.ident.clone(),
                TypeLocationOwned::InLine {
                    ty: TypeOwned::Enum(e),
                    ..
                } => e.ident.clone(),
                other => format!("{other:?}"),
            })
            .collect()
    }

    #[test]
    fn self_referential_types_once() {
        let bundle = load(
            "mutual",
            "fn a(a: A<'i>);\nfn b(b: B<'i>) -> W<'i, A<'i>>;",
            "
            pub struct A<'i> { b: RefVec<'i, B<'i>>, w: W<'i, A<'i>> }
            #[derive_shrink_wrap(ww_repr = u4)]
            pub enum B<'i> { Leaf, A(RefBox<'i, A<'i>>) }
            pub struct W<'i, T> { items: RefVec<'i, T> }
            ",
        )
        .unwrap();
        // the generic definition, A, and B, each once
        let mut types = names(&bundle);
        types.sort();
        assert_eq!(types, ["A", "B", "W"]);
        let mut prepared = bundle.clone();
        ww_self::generics::prepare(&mut prepared).unwrap();
        let ty = &bundle.root.items[0].kind;
        let ww_self::ApiItemKindOwned::Method { args, .. } = ty else {
            panic!("method");
        };
        assert_eq!(
            args[0].ty.human_definition(&prepared, true).unwrap(),
            "struct test_api::A {b: Vec<enum ub4 test_api::B {Leaf, A(Box<test_api::A>)}>, \
             w: struct test_api::W<A> {items: Vec<test_api::A>}}"
        );
    }

    #[test]
    fn generic_types_referring_to_themselves_are_errors() {
        let e = load(
            "generic",
            "fn a(a: L<'i, u8>);",
            "pub struct L<'i, T> { v: T, next: Option<RefBox<'i, L<'i, T>>> }",
        )
        .unwrap_err();
        assert!(
            format!("{e:#}").contains("Generic type L refers to itself (through L)"),
            "{e:#}"
        );
        let e = load(
            "generic_through",
            "fn a(a: A<'i>);",
            "
            pub struct A<'i> { g: G<'i, u8> }
            pub struct G<'i, T> { v: T, a: RefVec<'i, A<'i>> }
            ",
        )
        .unwrap_err();
        assert!(
            format!("{e:#}").contains("Generic type G refers to itself (through A -> G)"),
            "{e:#}"
        );
    }
}

#[cfg(test)]
mod alias_tests {
    use super::recursive_tests::{load, names};
    use ww_self::{ApiBundleOwned, ApiItemKindOwned};

    /// Arguments of the first method, as written out in full.
    fn args(bundle: &ApiBundleOwned) -> Vec<String> {
        let mut prepared = bundle.clone();
        ww_self::generics::prepare(&mut prepared).unwrap();
        let ApiItemKindOwned::Method { args, .. } = &bundle.root.items[0].kind else {
            panic!("method");
        };
        args.iter()
            .map(|a| a.ty.human_definition(&prepared, true).unwrap())
            .collect()
    }

    const TYPES: &str = "
        use core::marker::PhantomData;
        use g::*;
        pub struct Quantity<U> { value: i32, _unit: PhantomData<U> }
        pub mod units {
            /// Volt
            pub struct Volt;
            pub struct Ampere;
        }
        pub struct Timed<T> { t: u32, value: T }
        pub struct Window<const N: usize> { s: [u8; N] }
        pub struct Wrap<T> { r: Reading<T> }
        pub type Volt = Quantity<units::Volt>;
        pub type Reading<T> = Timed<Quantity<T>>;
        pub type Buf<const N: usize> = Window<N>;
        pub type Bytes<const N: usize> = [u8; N];
        pub type Id = u16;
        pub mod m {
            use crate::{Id, Volt};
            pub type Nested = (Volt, Id);
        }
        mod g {
            pub type G = u8;
        }
    ";

    #[test]
    fn aliases_resolve() {
        let bundle = load(
            "aliases",
            "fn a(v: Volt, r: Reading<units::Ampere>, b: Buf<4>, y: Bytes<2>, i: Id, n: m::Nested, g: G, \
             w: Wrap<units::Volt>);",
            TYPES,
        )
        .unwrap();
        assert_eq!(
            args(&bundle),
            [
                // the `PhantomData` field is left out, `U` stays a parameter no field uses
                "struct test_api::Quantity<Volt> {value: i32}",
                "struct test_api::Timed<Quantity<Ampere>> {t: u32, value: struct test_api::Quantity<Ampere> {value: i32}}",
                "struct test_api::Window<4> {s: [u8; 4]}",
                "[u8; 2]",
                "u16",
                "(struct test_api::Quantity<Volt> {value: i32}, u16)",
                "u8",
                // the alias' argument is a parameter of `Wrap`
                "struct test_api::Wrap<Volt> {r: struct test_api::Timed<Quantity<Volt>> {t: u32, value: struct test_api::Quantity<Volt> {value: i32}}}",
            ]
        );
        // no alias is a definition of its own
        let mut types = names(&bundle);
        types.sort();
        assert_eq!(
            types,
            ["Ampere", "Quantity", "Timed", "Volt", "Window", "Wrap"]
        );
    }

    #[test]
    fn phantom_data_fields_are_left_out() {
        let bundle = load(
            "phantom",
            "fn a(t: Tag<u64>);",
            "pub struct Tag<U> { id: u8, _u: core::marker::PhantomData<U>, n: u16 }",
        )
        .unwrap();
        let tag = bundle
            .types
            .iter()
            .find_map(|location| match location {
                ww_self::TypeLocationOwned::InLine {
                    ty: ww_self::TypeOwned::Struct(s),
                    ..
                } => Some(s),
                _ => None,
            })
            .unwrap();
        assert_eq!(tag.generics.len(), 1);
        let ww_self::FieldsOwned::Named(fields) = &tag.fields else {
            panic!("named fields");
        };
        let idents: Vec<_> = fields.iter().map(|f| f.ident.clone().unwrap()).collect();
        assert_eq!(idents, ["id", "n"]);
        // `prepare` takes a parameter no field uses
        assert_eq!(
            args(&bundle),
            ["struct test_api::Tag<u64> {id: u8, n: u16}"]
        );
    }

    #[test]
    fn wire_fields_have_the_wire_type() {
        let bundle = load(
            "wire_fields",
            "fn a(p: Packed, r: Reading);",
            "pub struct Packed { #[wire(I4)] offset: i8, #[cfg_attr(feature = \"sw\", wire(UNib32))] count: u64, plain: u8 }
             #[derive_shrink_wrap(ww_repr = u4)] pub enum Reading { Offset(#[wire(U4)] u8), Count { #[cfg_attr(all(), wire(U12))] n: u16 } }",
        )
        .unwrap();
        assert_eq!(
            args(&bundle),
            [
                "struct test_api::Packed {offset: ib4, count: unib32, plain: u8}",
                "enum ub4 test_api::Reading {Offset(ub4), Count{n: ub12}}",
            ]
        );
    }

    #[test]
    fn backfill_is_uvlq32_on_the_wire() {
        let bundle = load(
            "backfill",
            "fn a(r: Req);",
            "pub struct Req { seq: UVlq32Backfill, n: UVlq32 }",
        )
        .unwrap();
        assert_eq!(
            args(&bundle),
            ["struct test_api::Req {seq: uvlq32, n: uvlq32}"]
        );
    }

    #[test]
    fn transparent_struct_is_its_one_field() {
        let bundle = load(
            "transparent",
            "fn a(t: In<u8, u64>);",
            "#[derive_shrink_wrap(transparent)]
            pub struct In<U, T> { value: T, _u: core::marker::PhantomData<U>, _z: () }",
        )
        .unwrap();
        let s = bundle
            .types
            .iter()
            .find_map(|location| match location {
                ww_self::TypeLocationOwned::InLine {
                    ty: ww_self::TypeOwned::Struct(s),
                    ..
                } => Some(s),
                _ => None,
            })
            .unwrap();
        assert!(s.is_transparent());
        // what an older reader takes it for: the same bytes inside a parent
        assert_eq!(s.size, shrink_wrap::ElementSize::UnsizedFinalStructure);
        assert_eq!(
            s.transparent_field().unwrap().ident.as_deref(),
            Some("value")
        );
        assert_eq!(args(&bundle), ["struct test_api::In<u8, u64> {value: u64}"]);
    }

    #[test]
    fn transparent_struct_needs_one_field() {
        for (name, def) in [
            ("transparent_two", "pub struct T2 { a: u8, b: u8 }"),
            (
                "transparent_none",
                "pub struct T2 { z: (), p: core::marker::PhantomData<u8> }",
            ),
        ] {
            let e = load(
                name,
                "fn a(t: T2);",
                &format!("#[derive_shrink_wrap(transparent)]\n{def}"),
            )
            .unwrap_err();
            assert!(
                format!("{e:#}").contains("transparent struct T2 must have exactly one field"),
                "{e:#}"
            );
        }
    }

    #[test]
    fn user_wire_fields_are_series_opaque() {
        let bundle = load(
            "user_wire_fields",
            "fn a(r: Reading);",
            "pub struct Scale { num: u32 }
             pub struct ScaleId(u8);
             #[derive_shrink_wrap(series)] pub struct Reading { #[wire(Scale)] scale: ScaleId, #[wire(U4)] n: u8, #[wire(UNib32)] m: u32 }",
        )
        .unwrap();
        assert_eq!(
            args(&bundle),
            [
                "struct test_api::Reading {scale: struct test_api::Scale {num: u32}, n: ub4, m: unib32}"
            ]
        );
        let opaque: Vec<bool> = bundle
            .types
            .iter()
            .find_map(|t| match t {
                ww_self::TypeLocationOwned::InLine {
                    ty: ww_self::TypeOwned::Struct(s),
                    ..
                } if s.ident == "Reading" => match &s.fields {
                    ww_self::FieldsOwned::Named(f) => {
                        Some(f.iter().map(|f| f.series_opaque).collect())
                    }
                    _ => None,
                },
                _ => None,
            })
            .unwrap();
        assert_eq!(opaque, [true, false, false]);
    }

    #[test]
    fn alias_parameter_kinds_are_checked() {
        let e = load(
            "alias_kinds",
            "fn a(v: AsType<4>);",
            "pub type AsType<const N: usize> = Option<N>;",
        )
        .unwrap_err();
        assert!(
            format!("{e:#}").contains("const parameter N is used as a type"),
            "{e:#}"
        );
    }
}

#[cfg(test)]
mod verbatim_tests {
    use crate::transform::api::tests::load_src_with;
    use crate::transform::keyed::tests::deps;
    use shrink_wrap::SerializeShrinkWrapOwned;
    use ww_self::ApiBundleOwned;

    /// An API whose log holds its change as `change`, in a crate with `methods` beside it.
    fn api(name: &str, change: &str, methods: &str) -> anyhow::Result<ApiBundleOwned> {
        let lib_rs = format!(
            "use ww_api::prelude::*;
             #[ww_api_root(wire = \"w1.0\")]
             #[effect(edit)]
             pub trait Api {{ fn page() -> Page<'i>; {methods} }}
             #[derive_shrink_wrap(owned)] pub struct Page<'i> {{ changes: RefVec<'i, Logged<'i>> }}
             #[derive_shrink_wrap(owned)] pub struct Logged<'i> {{ seq: u32, change: {change} }}
             #[derive_shrink_wrap(owned)] pub struct Change<'i> {{ what: &'i str }}
             pub type ChangeBytes<'i> = Verbatim<'i, Change<'i>>;
             pub type ChangeBytesOwned = VerbatimOwned<ChangeOwned>;"
        );
        load_src_with(name, &deps(false), &lib_rs)
    }

    #[test]
    fn verbatim_is_its_value_in_the_model() {
        let model = |name, change| api(name, change, "").unwrap().to_ww_bytes_owned().unwrap();
        let plain = model("verbatim_plain", "Change<'i>");
        for (name, change) in [
            ("verbatim_alias", "ChangeBytes<'i>"),
            ("verbatim_direct", "ww_api::Verbatim<'i, Change<'i>>"),
        ] {
            assert_eq!(model(name, change), plain, "{change}");
        }
    }

    #[test]
    fn verbatim_outside_a_field_is_an_error() {
        for (name, method) in [
            ("verbatim_argument", "fn add(change: ChangeBytes<'i>);"),
            (
                "verbatim_property",
                "property!(ro last: Verbatim<'i, Change<'i>>);",
            ),
        ] {
            let e = api(name, "Change<'i>", method).unwrap_err();
            assert!(
                format!("{e:#}").contains("Verbatim goes into a field of a struct or an enum"),
                "{e:#}"
            );
        }
    }
}

#[cfg(test)]
mod module_path_tests {
    use super::recursive_tests::load;
    use ww_self::{ApiBundleOwned, TypeLocationOwned, TypeOwned};

    const TYPES: &str = "
        use geometry::Point as Spot;
        pub struct Quantity<U> { value: i32, _u: PhantomData<U> }
        pub mod units {
            pub struct Volt;
        }
        pub type Volt = Quantity<units::Volt>;
        pub mod geometry {
            pub struct Point { x: i16, y: i16 }
            pub mod shapes {
                pub struct Label<'i> { text: &'i str }
            }
        }
        pub mod other {
            pub struct Point { x: i16, y: i16 }
        }
        mod hidden {
            pub struct Hidden { id: u8 }
            pub struct Glob { id: u16 }
        }
        pub use hidden::Hidden;
        pub use hidden::*;
        mod inner {
            pub struct Inner { id: u32 }
        }
        pub use inner::Inner as Renamed;
        mod chain {
            pub mod deep {
                pub struct Deep { id: u64 }
            }
            pub use deep::Deep;
        }
        pub use chain::Deep;
    ";

    /// Qualified name of each definition, sorted.
    fn paths(bundle: &ApiBundleOwned) -> Vec<String> {
        let mut paths: Vec<String> = bundle
            .types
            .iter()
            .filter_map(|location| match location {
                TypeLocationOwned::InLine {
                    ty: TypeOwned::Struct(s),
                    ..
                } => Some(s.qualified_name()),
                TypeLocationOwned::InLine {
                    ty: TypeOwned::Enum(e),
                    ..
                } => Some(e.qualified_name()),
                _ => None,
            })
            .collect();
        paths.sort();
        paths
    }

    #[test]
    fn definitions_are_named_by_their_public_path() {
        let bundle = load(
            "paths",
            "fn a(v: Volt, p: geometry::Point, s: Spot, o: other::Point, l: geometry::shapes::Label<'i>, \
             h: Hidden, g: Glob, r: Renamed, d: Deep);",
            TYPES,
        )
        .unwrap();
        assert_eq!(
            paths(&bundle),
            [
                // through the root's re-exports: by name, by a glob, through a module's re-export
                "Deep",
                "Glob",
                "Hidden",
                "Quantity",
                // re-exported under another name only, so named that way
                "Renamed",
                // `Spot` is `geometry::Point`, `other::Point` is a definition of its own though equal
                "geometry::Point",
                "geometry::shapes::Label",
                "other::Point",
                // the marker, not the alias at the root
                "units::Volt",
            ]
        );
    }

    /// API-76: a module importing a sibling's type through the root's glob re-export (`use crate::B`) resolves it:
    /// a glob whose module only leads back is passed over for the next one.
    #[test]
    fn glob_re_exports_that_lead_back_are_passed_over() {
        let bundle = load(
            "glob_back",
            "fn a(a: A, c: C);",
            "
            mod a {
                use crate::B;
                pub struct A { b: B }
            }
            mod b {
                pub struct B { x: u8 }
            }
            mod c {
                use super::*;
                pub struct C { a: A, b: B }
            }
            pub use a::*;
            pub use b::*;
            pub use c::*;
            ",
        )
        .unwrap();
        assert_eq!(paths(&bundle), ["A", "B", "C"]);
    }

    /// API-75: a `MaxLen` bound or an array length is a const defined anywhere the type can see: imported by name
    /// or through a glob, or named by its path.
    #[test]
    fn lengths_from_imported_consts() {
        let bundle = load(
            "imported_consts",
            "fn a(r: Row<'i>);",
            "
            mod limits {
                pub const NAME_MAX: usize = 16;
                pub const IDS_MAX: usize = 4;
            }
            pub mod more {
                pub const TAGS_MAX: usize = TAG_COUNT;
                const TAG_COUNT: usize = 6;
            }
            mod row {
                use crate::NAME_MAX;
                use super::*;
                pub struct Row<'i> {
                    name: MaxLen<&'i str, NAME_MAX>,
                    ids: MaxLen<RefVec<'i, u8>, IDS_MAX>,
                    tags: MaxLen<RefVec<'i, u8>, crate::more::TAGS_MAX>,
                    raw: [u8; super::limits::IDS_MAX],
                }
            }
            pub use limits::NAME_MAX;
            pub use limits::*;
            pub use row::*;
            ",
        )
        .unwrap();
        let mut prepared = bundle.clone();
        ww_self::generics::prepare(&mut prepared).unwrap();
        let ww_self::ApiItemKindOwned::Method { args, .. } = &bundle.root.items[0].kind else {
            panic!("method");
        };
        assert_eq!(
            args[0].ty.human_definition(&prepared, true).unwrap(),
            "struct test_api::Row {name: MaxLen<String, 16>, ids: MaxLen<Vec<u8>, 4>, \
             tags: MaxLen<Vec<u8>, 6>, raw: [u8; 4]}"
        );
    }

    /// `ArrayVec<T, N>` is a `MaxLen<Vec<T>, N>` of a struct or a primitive, `N` a literal or a const.
    #[test]
    fn array_vec_is_a_bounded_list() {
        let bundle = load(
            "array_vec",
            "fn a(k: Keymap);",
            "
            use ww_api::shrink_wrap::ArrayVec;
            pub const KEYS_MAX: usize = 4;
            pub struct Key { code: u8 }
            pub struct Keymap {
                keys: ArrayVec<Key, KEYS_MAX>,
                report: ArrayVec<u8, 6>,
                nested: ArrayVec<ArrayVec<u8, 2>, 3>,
            }
            ",
        )
        .unwrap();
        let mut prepared = bundle.clone();
        ww_self::generics::prepare(&mut prepared).unwrap();
        let ww_self::ApiItemKindOwned::Method { args, .. } = &bundle.root.items[0].kind else {
            panic!("method");
        };
        assert_eq!(
            args[0].ty.human_definition(&prepared, true).unwrap(),
            "struct test_api::Keymap {keys: MaxLen<Vec<struct test_api::Key {code: u8}>, 4>, \
             report: MaxLen<Vec<u8>, 6>, \
             nested: MaxLen<Vec<MaxLen<Vec<u8>, 2>>, 3>}"
        );
        for (source, error) in [
            ("ArrayVec<u8>", "expected a type and a length"),
            ("ArrayVec<4, u8>", "expected a type and a length"),
            ("ArrayVec<u8, 4, 5>", "expected a type and a length"),
        ] {
            let e = load("array_vec_args", &format!("fn a(v: {source});"), "").unwrap_err();
            assert!(format!("{e:#}").contains(error), "{source}: {e:#}");
        }
    }

    #[test]
    fn missing_consts_are_named() {
        let e = load("missing_const", "fn a(n: MaxLen<&'i str, NAME_MAX>);", "").unwrap_err();
        assert!(
            format!("{e:#}").contains("Const NAME_MAX not found"),
            "{e:#}"
        );
    }

    #[test]
    fn unreachable_types_are_errors() {
        let e = load(
            "unreachable",
            "fn a(p: private::P);",
            "mod private { pub struct P { x: u8 } }",
        )
        .unwrap_err();
        assert!(
            format!("{e:#}").contains("private::P is not reachable from other crates"),
            "{e:#}"
        );
    }
}
