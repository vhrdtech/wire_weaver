//! The variants of a [Type::EnumSet](crate::Type::EnumSet): which bit of the mask names which variant.

use anyhow::{Result, bail};

use std::collections::HashSet;

use crate::visit::{self, Visit};
use crate::{ApiBundleOwned, FieldsOwned, TypeLocationOwned, TypeOwned};

/// The largest discriminant of an enum in a set: the mask has 32 bits.
pub const ENUM_SET_DISCRIMINANT_MAX: u32 = 31;

/// One variant of the enum of a set: its bit is `1 << discriminant`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SetVariant<'a> {
    /// The variant's discriminant, the number of its bit.
    pub discriminant: u32,
    /// The variant's name.
    pub ident: &'a str,
}

impl SetVariant<'_> {
    /// The variant's bit in the mask.
    pub fn bit(&self) -> u32 {
        1 << self.discriminant
    }
}

/// The variants of the enum `ty` names (the type inside a [TypeOwned::EnumSet]), in declaration order. Fails for a
/// type that is no enum, a variant with fields, or a discriminant above [ENUM_SET_DISCRIMINANT_MAX].
pub fn enum_set_variants<'a>(
    ty: &'a TypeOwned,
    api_bundle: &'a ApiBundleOwned,
) -> Result<Vec<SetVariant<'a>>> {
    let ty = match ty {
        TypeOwned::OutOfLine { type_idx } => api_bundle.get_ty(type_idx.0)?.0,
        ty => ty,
    };
    let TypeOwned::Enum(item_enum) = ty else {
        bail!("a set of enum variants needs an enum, not {ty:?}");
    };
    item_enum
        .variants
        .iter()
        .map(|variant| {
            if !matches!(variant.fields, FieldsOwned::Unit) {
                bail!(
                    "variant {}::{} has fields: a set takes the variants of a unit-only enum",
                    item_enum.ident,
                    variant.ident
                );
            }
            let discriminant = variant.discriminant.0;
            if discriminant > ENUM_SET_DISCRIMINANT_MAX {
                bail!(
                    "variant {}::{} has discriminant {discriminant}, a set's mask has bits 0 to {}",
                    item_enum.ident,
                    variant.ident,
                    ENUM_SET_DISCRIMINANT_MAX
                );
            }
            Ok(SetVariant {
                discriminant,
                ident: &variant.ident,
            })
        })
        .collect()
}

/// The names of the variants in `mask`, by discriminant, and the bits no variant has.
pub fn enum_set_names<'a>(variants: &[SetVariant<'a>], mask: u32) -> (Vec<&'a str>, u32) {
    let mut unknown = mask;
    let mut names = Vec::new();
    let mut sorted = variants.to_vec();
    sorted.sort_by_key(|v| v.discriminant);
    for variant in sorted {
        if mask & variant.bit() != 0 {
            names.push(variant.ident);
            unknown &= !variant.bit();
        }
    }
    (names, unknown)
}

/// The name of a bit no variant has, as a newer enum variant is named when decoded: `<unknown N>`.
pub fn unknown_bit_name(bit: u32) -> String {
    format!("<unknown {bit}>")
}

/// The bit of an [unknown_bit_name], `None` for another text or a bit above [ENUM_SET_DISCRIMINANT_MAX].
pub fn parse_unknown_bit(name: &str) -> Option<u32> {
    let bit: u32 = name
        .strip_prefix("<unknown ")?
        .strip_suffix('>')?
        .parse()
        .ok()?;
    (bit <= ENUM_SET_DISCRIMINANT_MAX).then_some(bit)
}

/// The bits of `mask` no variant has, lowest first.
pub fn unknown_bits(unknown: u32) -> impl Iterator<Item = u32> {
    (0..u32::BITS).filter(move |bit| unknown & (1 << bit) != 0)
}

/// The definitions of `api_bundle` (by index into its types) used only as the enum of a [TypeOwned::EnumSet]: their
/// values are on the wire only as bits of a set, so they evolve by the rules of a set, not of an enum.
pub fn set_only_types(api_bundle: &ApiBundleOwned) -> HashSet<u32> {
    #[derive(Default)]
    struct Uses {
        in_set: HashSet<u32>,
        direct: HashSet<u32>,
    }
    impl<'ast> Visit<'ast> for Uses {
        fn visit_type(&mut self, node: &'ast TypeOwned) {
            match node {
                TypeOwned::EnumSet(item) => match item.as_ref() {
                    TypeOwned::OutOfLine { type_idx } => {
                        self.in_set.insert(type_idx.0);
                    }
                    item => self.visit_type(item),
                },
                TypeOwned::OutOfLine { type_idx } | TypeOwned::Instance { type_idx, .. } => {
                    self.direct.insert(type_idx.0);
                    visit::visit_type(self, node);
                }
                node => visit::visit_type(self, node),
            }
        }
    }
    let mut uses = Uses::default();
    uses.visit_api_bundle(api_bundle);
    uses.in_set.difference(&uses.direct).copied().collect()
}

/// Whether `def` is the definition of one of `api_bundle`'s [set_only_types].
pub fn is_set_only(api_bundle: &ApiBundleOwned, def: &TypeOwned) -> bool {
    set_only_types(api_bundle).into_iter().any(|idx| {
        matches!(
            api_bundle.types.get(idx as usize),
            Some(TypeLocationOwned::InLine { ty, .. }) if std::ptr::eq(ty, def)
        )
    })
}
