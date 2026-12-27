//! EVO-115: an enum of the crate whose last number went to an ordinary variant since the snapshot. While that is not
//! published the number can still go to a variant that grows itself. Warnings and notes only, never the verdict.

use std::collections::BTreeSet;

use wire_weaver_core::SourceNotes;
use ww_self::{
    ApiBundleOwned, FieldsOwned, FutureVersionOwned, ItemEnumOwned, Repr, TypeLocationOwned,
    TypeOwned, VariantOwned,
};

use super::{Check, Outcome};
use crate::snapshot_files::read;
use crate::{own_types, renamed_types};

const DOC: &str = "docs/evolution/rules.md#the-last-number-of-an-enum";

/// The narrowest discriminant for which an enum that is new as a whole is warned about: one or two bits are picked
/// for a closed set of two or four values, and the width alone says so.
const NEW_ENUM_BITS_MIN: u8 = 3;

/// Few numbers are left when no more than an eighth of them is free, and never more than this many: with more, a
/// wide enum still has room for many additions.
const FEW_LEFT_MAX: u32 = 8;

/// What the enums of a crate got, to print.
#[derive(Debug, Default)]
struct Taken {
    /// Enums that can't grow any more.
    warnings: Vec<String>,
    /// Enums with few numbers left.
    notes: Vec<String>,
}

impl Check {
    /// Adds the warnings and notes about last numbers to `outcome`, of a crate checked from source.
    pub(super) fn note_last_numbers(&self, outcome: &mut Outcome) -> Result<(), String> {
        // the cache keeps what the comparison loaded, nothing is walked again
        let Outcome::Roots(roots) = outcome else {
            let (_, notes) = self
                .cache
                .load_crate_with_notes(&self.path)
                .map_err(|e| format!("{e:#}"))?;
            return note_outcome(outcome, &notes);
        };
        for root in &mut roots.roots {
            let (_, notes) = self
                .cache
                .load_root_with_notes(&self.path, &root.root)
                .map_err(|e| format!("{e:#}"))?;
            note_outcome(&mut root.outcome, &notes)?;
        }
        Ok(())
    }
}

fn note_outcome(outcome: &mut Outcome, notes: &SourceNotes) -> Result<(), String> {
    match outcome {
        Outcome::Compared(c) => {
            let taken = last_numbers(Some(&c.old), notes);
            c.report.warnings.extend(taken.warnings);
            c.report.notes.extend(taken.notes);
        }
        Outcome::NoSnapshot(n) => {
            // the newest snapshot there is: of an older version, or of the wire line before
            let line_before = n.previous_line.as_ref().map(|(path, _)| path);
            let old = match n.previous.as_ref().or(line_before) {
                Some(path) => Some(read(path)?.bundle),
                None => None,
            };
            n.warnings
                .extend(last_numbers(old.as_ref(), notes).warnings);
        }
        // a root is never a crate with roots
        Outcome::Roots(_) => {}
    }
    Ok(())
}

/// The enums of the crate in `notes` compared with those of `old`, its last snapshot, if there is one.
fn last_numbers(old: Option<&ApiBundleOwned>, notes: &SourceNotes) -> Taken {
    // every definition in-line, also another crate's enum that an extension variant carries
    let source = &notes.definitions;
    let old_types = old.map(own_types).unwrap_or_default();
    let renamed = old
        .map(|old| renamed_types(old, source))
        .unwrap_or_default();
    let mut taken = Taken::default();
    for (key, ty) in own_types(source) {
        let TypeOwned::Enum(new) = ty else { continue };
        let name = new.qualified_name();
        let on_purpose = notes
            .full_enums
            .iter()
            .any(|f| f.name == name && source.ext_crates.first() == Some(&f.crate_version));
        if on_purpose {
            continue;
        }
        let old_key = renamed
            .iter()
            .find_map(|(old_key, new_key)| (*new_key == key).then_some(old_key))
            .unwrap_or(&key);
        let old = match old_types.get(old_key) {
            Some(TypeOwned::Enum(old)) => Some(old),
            _ => None,
        };
        compare(source, old, new, &name, &mut taken);
    }
    taken
}

/// One enum, `old` its definition in the snapshot, if it has one.
fn compare(
    source: &ApiBundleOwned,
    old: Option<&ItemEnumOwned>,
    new: &ItemEnumOwned,
    name: &str,
    taken: &mut Taken,
) {
    let Some(bits) = width(&new.repr) else { return };
    let last = last_number(bits);
    let used = numbers(new);
    let free = (last + 1).saturating_sub(used.len() as u32);
    let repr = repr_name(&new.repr);
    if let Some(variant) = new.variants.iter().find(|v| v.discriminant.0 == last) {
        let reported = match old {
            Some(old) => !numbers(old).contains(&last),
            // all its numbers were given out at once: a free one below the last leaves it room to grow
            None => free == 0 && bits >= NEW_ENUM_BITS_MIN,
        };
        if !reported || extends(source, variant, &mut vec![identity(new)]) {
            return;
        }
        let room = match free {
            0 => "once this is published it can never get another variant".to_string(),
            1 => "once this is published it can only grow into the one number still free below"
                .to_string(),
            _ => format!(
                "once this is published it can only grow into the {free} numbers still free below"
            ),
        };
        let carries = match carried_enum(source, variant) {
            Some(carried) => format!(
                " (`{}`, which `{}` carries, can't grow itself)",
                carried.qualified_name(),
                variant.ident
            ),
            None => String::new(),
        };
        taken.warnings.push(format!(
            "enum `{name}` gives {last}, the last number of its {repr} ({bits} bits), to `{}`{carries}: {room}. Make \
             the last number an `Extended` variant that carries its own operation, an enum with `ww_repr = unib32`, \
             or widen `{name}` before it is published; an enum that is full on purpose says \
             #[full_enum(\"reason\")] ({DOC})",
            variant.ident
        ));
        return;
    }
    let Some(old) = old else { return };
    let before = numbers(old);
    let added: Vec<String> = new
        .variants
        .iter()
        .filter(|v| !before.contains(&v.discriminant.0))
        .map(|v| format!("`{}`", v.ident))
        .collect();
    if added.is_empty() || free > few_left(bits) {
        return;
    }
    taken.notes.push(format!(
        "enum `{name}` has {free} of the {} numbers of its {repr} left after {}: keep the last one, {last}, for an \
         `Extended` variant that carries its own operation ({DOC})",
        last + 1,
        added.join(", ")
    ));
}

/// Whether `variant` leaves its enum room to grow: its one field is an enum that takes new variants, so the kinds
/// without a number of their own go in there. Its name doesn't matter. `outer` are the enums it is in, which it
/// can't extend by carrying them again.
fn extends(source: &ApiBundleOwned, variant: &VariantOwned, outer: &mut Vec<Identity>) -> bool {
    let Some(carried) = carried_enum(source, variant) else {
        return false;
    };
    // a reader without a catch-all fails on a new variant, so adding one breaks the wire
    if !matches!(
        carried.future_version,
        Some(FutureVersionOwned::Variant { .. })
    ) {
        return false;
    }
    let Some(bits) = width(&carried.repr) else {
        return true;
    };
    let carried_identity = identity(carried);
    if outer.contains(&carried_identity) {
        return false;
    }
    outer.push(carried_identity);
    match carried
        .variants
        .iter()
        .find(|v| v.discriminant.0 == last_number(bits))
    {
        Some(last) => extends(source, last, outer),
        None => true,
    }
}

/// An enum by its crate and path: two crates may each have one of the same name.
type Identity = (u32, String);

fn identity(item: &ItemEnumOwned) -> Identity {
    (item.crate_idx.0, item.qualified_name())
}

/// The enum that is the only field of `variant`, also behind a `RefBox`.
fn carried_enum<'b>(
    source: &'b ApiBundleOwned,
    variant: &'b VariantOwned,
) -> Option<&'b ItemEnumOwned> {
    let (FieldsOwned::Named(fields) | FieldsOwned::Unnamed(fields)) = &variant.fields else {
        return None;
    };
    let [field] = fields.as_slice() else {
        return None;
    };
    let mut ty = &field.ty;
    while let TypeOwned::Box(inner) = ty {
        ty = inner;
    }
    let (TypeOwned::OutOfLine { type_idx } | TypeOwned::Instance { type_idx, .. }) = ty else {
        return None;
    };
    match source.types.get(type_idx.0 as usize)? {
        TypeLocationOwned::InLine {
            ty: TypeOwned::Enum(carried),
            ..
        } => Some(carried),
        _ => None,
    }
}

/// Bits of a discriminant of fixed width, up to 16. `None` for unib32 and u32, whose numbers don't run out.
fn width(repr: &Repr) -> Option<u8> {
    match repr {
        Repr::Nibble => Some(4),
        Repr::BitAligned(bits @ 1..=16) => Some(*bits),
        Repr::ByteAlignedU8 => Some(8),
        Repr::ByteAlignedU16 => Some(16),
        Repr::BitAligned(_) | Repr::UNib32 | Repr::ByteAlignedU32 => None,
    }
}

/// `ww_repr` as written.
fn repr_name(repr: &Repr) -> String {
    match repr {
        Repr::Nibble => "`ww_repr = nib`".to_string(),
        Repr::BitAligned(bits) => format!("`ww_repr = u{bits}`"),
        Repr::UNib32 => "`ww_repr = unib32`".to_string(),
        Repr::ByteAlignedU8 => "`ww_repr = u8`".to_string(),
        Repr::ByteAlignedU16 => "`ww_repr = u16`".to_string(),
        Repr::ByteAlignedU32 => "`ww_repr = u32`".to_string(),
    }
}

/// The highest number `bits` (at most 16) hold.
fn last_number(bits: u8) -> u32 {
    (1 << u32::from(bits)) - 1
}

/// The most free numbers that count as few: 1 of u3, 2 of u4, 4 of u5, 8 from u6 on. None of u1 and u2, where every
/// variant after the first would be told.
fn few_left(bits: u8) -> u32 {
    ((last_number(bits) + 1) / 8).min(FEW_LEFT_MAX)
}

fn numbers(item: &ItemEnumOwned) -> BTreeSet<u32> {
    item.variants.iter().map(|v| v.discriminant.0).collect()
}
