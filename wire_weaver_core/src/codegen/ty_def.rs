use crate::codegen::CodegenBundle;
use anyhow::{Result, anyhow};
use proc_macro2::{Ident, Span, TokenStream};
use quote::quote;
use syn::{Lit, LitInt};
use ww_numeric::{NumericAnyTypeOwned, NumericBaseType};
use ww_self::{GenericArgOwned, TypeOwned, ValueOwned};

use crate::transform::AliasUse;

use crate::codegen::util::maybe_quote_cl;
use crate::transform::PRELUDE_REEXPORTS;

#[derive(Copy, Clone)]
pub(crate) enum TyPos {
    Def, // RefVec<'i, T>
    Arg, // RefVec<'_, T>
    // Return,     // RefVec<'i, T>
    Annotation, // RefVec<'_, T>
    Expr,       // Turbofish RefVec::<'_, T>
    Static,     // RefVec<'static, T>
}

pub(crate) fn ty_def(
    api_bundle: &CodegenBundle,
    ty: &TypeOwned,
    alloc: bool,
    ty_pos: TyPos,
) -> Result<TokenStream> {
    ty_def_inner(api_bundle, ty, alloc, ty_pos, None)
}

pub(crate) fn ty_def_by_idx(
    api_bundle: &CodegenBundle,
    type_idx: u32,
    alloc: bool,
    ty_pos: TyPos,
) -> Result<TokenStream> {
    let ty = api_bundle.get_ty(type_idx)?;
    ty_def_inner(api_bundle, ty.0, alloc, ty_pos, Some(ty.1))
}

fn ty_def_inner(
    api_bundle: &CodegenBundle,
    ty: &TypeOwned,
    alloc: bool,
    ty_pos: TyPos,
    crate_idx: Option<u32>,
) -> Result<TokenStream> {
    let maybe_turbofish = maybe_quote_cl(matches!(ty_pos, TyPos::Expr), || quote! { :: });
    if let Some(alias) = alias_naming(api_bundle, ty)? {
        return alias_ty(api_bundle, alias, alloc, ty_pos);
    }
    match ty {
        TypeOwned::Bool => Ok(quote! { bool }),
        TypeOwned::Char => Ok(quote! { char }),
        TypeOwned::EnumSet(item_ty) => {
            let item_ty = ty_def_inner(api_bundle, item_ty, alloc, ty_pos, None)?;
            Ok(quote! { wire_weaver::shrink_wrap::enum_set::EnumSet #maybe_turbofish <#item_ty> })
        }
        TypeOwned::NumericAny(numeric_any) => ty_def_numeric_any(numeric_any),
        TypeOwned::OutOfLine { type_idx } => {
            let (ty, crate_idx) = api_bundle.get_ty(type_idx.0)?;
            ty_def_inner(api_bundle, ty, alloc, ty_pos, Some(crate_idx))
        }
        // `Timed<Ampere>`, `TaggedOwned<String>` (API-43): the definition's own lifetime first, then the arguments
        TypeOwned::Instance { type_idx, args } => {
            let (def, crate_idx) = api_bundle.get_ty(type_idx.0)?;
            let (ident, path, own_lifetime) = match def {
                TypeOwned::Struct(item_struct) => (
                    &item_struct.ident,
                    &item_struct.path,
                    item_struct.is_lifetime(api_bundle)?,
                ),
                TypeOwned::Enum(item_enum) => (
                    &item_enum.ident,
                    &item_enum.path,
                    item_enum.is_lifetime(api_bundle)?,
                ),
                _ => {
                    return Err(anyhow!(
                        "generic type with index {} is not a struct or an enum",
                        type_idx.0
                    ));
                }
            };
            let mut generic_args = vec![];
            if own_lifetime && !alloc {
                generic_args.push(lifetime(ty_pos));
            }
            for arg in args {
                generic_args.push(match arg {
                    GenericArgOwned::Type(ty) => ty_def_inner(api_bundle, ty, alloc, ty_pos, None)?,
                    GenericArgOwned::Const(value) => const_arg(value)?,
                    GenericArgOwned::ConstParam(_) => {
                        return Err(anyhow!(
                            "const parameter of {ident} outside of a generic definition"
                        ));
                    }
                });
            }
            let path = user_ty_path(
                Some(crate_idx),
                path,
                ident,
                own_lifetime && alloc,
                api_bundle,
            )?;
            Ok(quote! { #path #maybe_turbofish < #(#generic_args),* > })
        }
        TypeOwned::Param(idx) => Err(anyhow!(
            "type parameter {} outside of a generic definition",
            idx.0
        )),
        TypeOwned::Flag => Err(anyhow!("Flag type cannot be in def position")),
        TypeOwned::String => Ok(if alloc {
            quote! { String }
        } else {
            let l = lifetime(ty_pos);
            quote! { & #l str }
        }),
        TypeOwned::RawUnsized => Ok(if alloc {
            quote! { wire_weaver::shrink_wrap::RawUnsizedOwned }
        } else {
            let l = lifetime(ty_pos);
            quote! { wire_weaver::shrink_wrap::RawUnsized #maybe_turbofish <#l> }
        }),
        TypeOwned::Vec(inner_ty) => {
            let inner_ty = ty_def_inner(api_bundle, inner_ty, alloc, ty_pos, None)?;
            if alloc {
                Ok(quote! { Vec<#inner_ty> })
            } else {
                let l = lifetime(ty_pos);
                Ok(quote! { wire_weaver::shrink_wrap::RefVec #maybe_turbofish <#l, #inner_ty> })
            }
        }
        TypeOwned::Array { len, ty } => {
            let ty = ty_def_inner(api_bundle, ty, alloc, ty_pos, None)?;
            let len = Lit::Int(LitInt::new(
                format!("{}", len.fixed()?).as_str(),
                Span::call_site(),
            ));
            Ok(quote! { [ #ty; #len ] })
        }
        TypeOwned::Tuple(types) => {
            let types: Result<Vec<TokenStream>, _> = types
                .iter()
                .map(|ty| ty_def_inner(api_bundle, ty, alloc, ty_pos, None))
                .collect();
            let types = types?;
            Ok(quote! { ( #(#types),* ) })
        }
        TypeOwned::Struct(item_struct) => user_ty_def(
            crate_idx,
            &item_struct.path,
            &item_struct.ident,
            item_struct.is_lifetime(api_bundle)?,
            alloc,
            ty_pos,
            api_bundle,
        ),
        TypeOwned::Enum(item_enum) => user_ty_def(
            crate_idx,
            &item_enum.path,
            &item_enum.ident,
            item_enum.is_lifetime(api_bundle)?,
            alloc,
            ty_pos,
            api_bundle,
        ),
        TypeOwned::Option { some_ty } => {
            let some_ty = ty_def_inner(api_bundle, some_ty, alloc, ty_pos, None)?;
            Ok(quote! { Option #maybe_turbofish <#some_ty> })
        }
        TypeOwned::Result { ok_ty, err_ty } => {
            let ok_ty = ty_def_inner(api_bundle, ok_ty, alloc, ty_pos, None)?;
            let err_ty = ty_def_inner(api_bundle, err_ty, alloc, ty_pos, None)?;
            Ok(quote! { Result #maybe_turbofish <#ok_ty, #err_ty> })
        }
        TypeOwned::Box(inner_ty) => {
            let inner_ty = ty_def_inner(api_bundle, inner_ty, alloc, ty_pos, None)?;
            Ok(if alloc {
                quote! { Box #maybe_turbofish <#inner_ty> }
            } else {
                let l = lifetime(ty_pos);
                quote! { wire_weaver::shrink_wrap::RefBox #maybe_turbofish <#l, #inner_ty> }
            })
        }
        TypeOwned::Range(numeric_base) => {
            let numeric_base = ty_def_numeric_base(numeric_base)?;
            Ok(quote! { core::ops::Range #maybe_turbofish <#numeric_base> })
        }
        TypeOwned::RangeInclusive(numeric_base) => {
            let numeric_base = ty_def_numeric_base(numeric_base)?;
            Ok(quote! { core::ops::RangeInclusive #maybe_turbofish <#numeric_base> })
        }
        TypeOwned::Series(item_ty) => {
            let item_ty = ty_def_inner(api_bundle, item_ty, alloc, ty_pos, None)?;
            Ok(if alloc {
                quote! { wire_weaver::shrink_wrap::SeriesOwned #maybe_turbofish <#item_ty> }
            } else {
                let l = lifetime(ty_pos);
                quote! { wire_weaver::shrink_wrap::Series #maybe_turbofish <#l, #item_ty> }
            })
        }
        TypeOwned::MaxLen { max_len, ty } => {
            let inner_ty = ty_def_inner(api_bundle, ty, alloc, ty_pos, None)?;
            let max_len = Lit::Int(LitInt::new(
                format!("{}", max_len.fixed()?).as_str(),
                Span::call_site(),
            ));
            Ok(quote! { wire_weaver::shrink_wrap::MaxLen #maybe_turbofish <#inner_ty, #max_len> })
        }
    }
}

/// The type alias generated code names `ty` by, where it can't name a crate `ty` is made of: one whose expansion is
/// `ty` and whose crate it can name (`sw_types::SessionTime` for `exact_units::Point<..>`). An alias is the same type
/// wherever it is used, so any such alias will do; the first one the walk converted is taken. `None` where `ty` is
/// named as the API model has it: every crate in it can be named, no alias fits, or `ty` has a lifetime, which takes
/// the owned or borrowed form of its definition an alias can't name.
fn alias_naming<'b>(api_bundle: &'b CodegenBundle, ty: &TypeOwned) -> Result<Option<&'b AliasUse>> {
    let paths = api_bundle.crate_paths();
    let Some(alias) = paths
        .aliases()
        .iter()
        .find(|alias| alias.ty == *ty && paths.nameable(&alias.crate_name))
    else {
        return Ok(None);
    };
    if names_every_crate(api_bundle, ty)? || ty.is_lifetime(api_bundle)? {
        return Ok(None);
    }
    Ok(Some(alias))
}

/// Whether generated code can name every definition `ty` names (the definitions themselves, not their fields).
fn names_every_crate(api_bundle: &CodegenBundle, ty: &TypeOwned) -> Result<bool> {
    let each = |types: &mut dyn Iterator<Item = &TypeOwned>| -> Result<bool> {
        for ty in types {
            if !names_every_crate(api_bundle, ty)? {
                return Ok(false);
            }
        }
        Ok(true)
    };
    Ok(match ty {
        TypeOwned::OutOfLine { type_idx } => {
            let (def, crate_idx) = api_bundle.get_ty(type_idx.0)?;
            names_definition(api_bundle, def, crate_idx)?
        }
        TypeOwned::Instance { type_idx, args } => {
            let (def, crate_idx) = api_bundle.get_ty(type_idx.0)?;
            names_definition(api_bundle, def, crate_idx)?
                && each(&mut args.iter().filter_map(|arg| match arg {
                    GenericArgOwned::Type(ty) => Some(ty),
                    _ => None,
                }))?
        }
        TypeOwned::Vec(ty)
        | TypeOwned::Array { ty, .. }
        | TypeOwned::Option { some_ty: ty }
        | TypeOwned::Box(ty)
        | TypeOwned::Series(ty)
        | TypeOwned::EnumSet(ty)
        | TypeOwned::MaxLen { ty, .. } => names_every_crate(api_bundle, ty)?,
        TypeOwned::Tuple(types) => each(&mut types.iter())?,
        TypeOwned::Result { ok_ty, err_ty } => each(&mut [&**ok_ty, &**err_ty].into_iter())?,
        _ => true,
    })
}

/// Whether generated code can name the struct or enum `def` of the crate `crate_idx`, as [source_path] names it.
fn names_definition(api_bundle: &CodegenBundle, def: &TypeOwned, crate_idx: u32) -> Result<bool> {
    let (ident, path) = match def {
        TypeOwned::Struct(item_struct) => (&item_struct.ident, &item_struct.path),
        TypeOwned::Enum(item_enum) => (&item_enum.ident, &item_enum.path),
        _ => return Ok(true),
    };
    let name = api_bundle.crate_name(crate_idx)?;
    let first = path.as_deref().and_then(<[String]>::first).unwrap_or(ident);
    let paths = api_bundle.crate_paths();
    Ok(name == "ww_api"
        || PRELUDE_REEXPORTS.contains(&name)
        || paths.nameable(name)
        || paths.item(name, first).is_some())
}

/// `alias` with its arguments: `sw_types::SessionTime`, `sw_types::Stamp<u32>`.
fn alias_ty(
    api_bundle: &CodegenBundle,
    alias: &AliasUse,
    alloc: bool,
    ty_pos: TyPos,
) -> Result<TokenStream> {
    let (ident, modules) = alias.path.split_last().ok_or_else(|| {
        anyhow!(
            "internal: type alias of {} without a path",
            alias.crate_name
        )
    })?;
    let path = crate_item_path(
        &alias.crate_name,
        modules,
        &Ident::new(ident, Span::call_site()),
        api_bundle,
    );
    if alias.args.is_empty() {
        return Ok(path);
    }
    let maybe_turbofish = maybe_quote_cl(matches!(ty_pos, TyPos::Expr), || quote! { :: });
    let args = alias
        .args
        .iter()
        .map(|arg| match arg {
            GenericArgOwned::Type(ty) => ty_def_inner(api_bundle, ty, alloc, ty_pos, None),
            GenericArgOwned::Const(value) => const_arg(value),
            GenericArgOwned::ConstParam(_) => Err(anyhow!(
                "const parameter of the type alias {ident} outside of a generic definition"
            )),
        })
        .collect::<Result<Vec<_>>>()?;
    Ok(quote! { #path #maybe_turbofish < #(#args),* > })
}

/// A const argument as a literal: `64`, `-1`, `true`.
fn const_arg(value: &ValueOwned) -> Result<TokenStream> {
    match value {
        ValueOwned::Bool(b) => Ok(quote! { #b }),
        ValueOwned::Numeric(n) => {
            let v = n
                .to_i128()
                .ok_or_else(|| anyhow!("const argument {n:?} is not an integer"))?;
            let lit = LitInt::new(&v.unsigned_abs().to_string(), Span::call_site());
            Ok(if v < 0 {
                quote! { { -#lit } }
            } else {
                quote! { #lit }
            })
        }
        other => Err(anyhow!(
            "const argument {other:?} is not a bool or an integer"
        )),
    }
}

/// `crate::Name`, `crate::module::Name` for a definition in a module (API-46), `crate::NameOwned` with `owned`.
fn user_ty_path(
    crate_idx: Option<u32>,
    path: &Option<Vec<String>>,
    ty_name: &str,
    owned: bool,
    api_bundle: &CodegenBundle,
) -> Result<TokenStream> {
    let ty_name = if owned {
        Ident::new(&format!("{ty_name}Owned"), Span::call_site())
    } else {
        Ident::new(ty_name, Span::call_site())
    };
    source_path(crate_idx, path, &ty_name, api_bundle)
}

/// The path of the definition `ty_name`: its crate, the modules other crates name it through, and its name. A crate
/// the generating crate doesn't depend on is named through the crate re-exporting it (API-60).
fn source_path(
    crate_idx: Option<u32>,
    path: &Option<Vec<String>>,
    ty_name: &Ident,
    api_bundle: &CodegenBundle,
) -> Result<TokenStream> {
    let modules = path.as_deref().unwrap_or_default();
    Ok(match crate_idx {
        Some(crate_idx) => crate_item_path(
            api_bundle.crate_name(crate_idx)?,
            modules,
            ty_name,
            api_bundle,
        ),
        None => quote! { :: #ty_name },
    })
}

/// The path of `ty_name` in the modules `modules` of the crate `name`.
fn crate_item_path(
    name: &str,
    modules: &[String],
    ty_name: &Ident,
    api_bundle: &CodegenBundle,
) -> TokenStream {
    let idents = modules.iter().map(|m| Ident::new(m, Span::call_site()));
    if name == "ww_api" {
        // `Totals` without a dependency on `ww_api`, through the runtime's re-export of it
        quote! { wire_weaver::ww_api #(::#idents)* :: #ty_name }
    } else if PRELUDE_REEXPORTS.contains(&name) {
        // `CommonError` without a dependency on `ww_error`, through the runtime's `ww_api` re-export
        let name = Ident::new(name, Span::call_site());
        quote! { wire_weaver::ww_api::#name #(::#idents)* :: #ty_name }
    } else {
        api_bundle.item_path(name, modules, ty_name)
    }
}

fn user_ty_def(
    crate_idx: Option<u32>,
    path: &Option<Vec<String>>,
    ty_name: &str,
    is_lifetime: bool,
    alloc: bool,
    ty_pos: TyPos,
    api_bundle: &CodegenBundle,
) -> Result<TokenStream> {
    let maybe_turbofish = maybe_quote_cl(matches!(ty_pos, TyPos::Expr), || quote! { :: });

    if alloc {
        user_ty_path(crate_idx, path, ty_name, is_lifetime, api_bundle)
    } else {
        // no_std
        let path = user_ty_path(crate_idx, path, ty_name, false, api_bundle)?;
        if is_lifetime {
            let l = lifetime(ty_pos);
            Ok(quote! { #path #maybe_turbofish <#l> })
        } else {
            Ok(path)
        }
    }
}

fn ty_def_numeric_any(numeric_any: &NumericAnyTypeOwned) -> Result<TokenStream> {
    match numeric_any {
        NumericAnyTypeOwned::Base(base) => ty_def_numeric_base(base),
        NumericAnyTypeOwned::SubType { .. } => {
            Err(anyhow!("numeric sub types have no Rust type definition"))
        }
        NumericAnyTypeOwned::ShiftScale { .. } => {
            Err(anyhow!("shift-scale numbers have no Rust type definition"))
        }
    }
}

fn ty_def_numeric_base(base: &NumericBaseType) -> Result<TokenStream> {
    match base {
        NumericBaseType::Nibble => Ok(quote! { wire_weaver::shrink_wrap::Nibble }),
        NumericBaseType::U8 => Ok(quote! { u8 }),
        NumericBaseType::U16 => Ok(quote! { u16 }),
        NumericBaseType::U32 => Ok(quote! { u32 }),
        NumericBaseType::UNib32 => Ok(quote! { wire_weaver::shrink_wrap::UNib32 }),
        NumericBaseType::U64 => Ok(quote! { u64 }),
        NumericBaseType::I32 => Ok(quote! { i32 }),
        NumericBaseType::F32 => Ok(quote! { f32 }),
        NumericBaseType::U128 => Ok(quote! { u128 }),
        NumericBaseType::I8 => Ok(quote! { i8 }),
        NumericBaseType::I16 => Ok(quote! { i16 }),
        NumericBaseType::I64 => Ok(quote! { i64 }),
        NumericBaseType::I128 => Ok(quote! { i128 }),
        NumericBaseType::F16 => Err(anyhow!("f16 has no Rust type definition")),
        NumericBaseType::F64 => Ok(quote! { f64 }),
        // bit-aligned `U1`..`U64` / `I2`..`I64`, `U8` is not `u8` (SW-48)
        NumericBaseType::UB(bits) => {
            let ty = Ident::new(&format!("U{}", bits.0), Span::call_site());
            Ok(quote! { wire_weaver::shrink_wrap::un::#ty })
        }
        NumericBaseType::IB(bits) => {
            let ty = Ident::new(&format!("I{}", bits.0), Span::call_site());
            Ok(quote! { wire_weaver::shrink_wrap::un::#ty })
        }
        NumericBaseType::UN => Err(anyhow!("UN has no Rust type definition")),
        NumericBaseType::IN => Err(anyhow!("IN has no Rust type definition")),
        NumericBaseType::ULeb32 => Err(anyhow!("ULeb32 has no Rust type definition")),
        NumericBaseType::ULeb64 => Err(anyhow!("ULeb64 has no Rust type definition")),
        NumericBaseType::ULeb128 => Err(anyhow!("ULeb128 has no Rust type definition")),
        NumericBaseType::ILeb32 => Err(anyhow!("ILeb32 has no Rust type definition")),
        NumericBaseType::ILeb64 => Err(anyhow!("ILeb64 has no Rust type definition")),
        NumericBaseType::ILeb128 => Err(anyhow!("ILeb128 has no Rust type definition")),
        NumericBaseType::UQ { .. } => Err(anyhow!("UQ has no Rust type definition")),
        NumericBaseType::IQ { .. } => Err(anyhow!("IQ has no Rust type definition")),
        NumericBaseType::UVlq32 => Ok(quote! { wire_weaver::shrink_wrap::UVlq32 }),
        NumericBaseType::UVlq64 => Ok(quote! { wire_weaver::shrink_wrap::UVlq64 }),
        NumericBaseType::INib32 => Ok(quote! { wire_weaver::shrink_wrap::INib32 }),
    }
}

fn lifetime(ty_pos: TyPos) -> TokenStream {
    match ty_pos {
        TyPos::Def /*| TyPos::Return*/ => quote! { 'i },
        TyPos::Arg | TyPos::Expr => quote! { '_ },
        TyPos::Annotation => quote! { '_ },
        TyPos::Static => quote! { 'static },
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn numeric_types_without_a_definition_are_errors() {
        assert!(ty_def_numeric_base(&NumericBaseType::F16).is_err());
        assert!(ty_def_numeric_base(&NumericBaseType::ULeb32).is_err());
        assert!(ty_def_numeric_base(&NumericBaseType::U8).is_ok());
    }
}
