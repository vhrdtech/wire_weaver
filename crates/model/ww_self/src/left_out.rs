//! What the [canonical bytes](crate::signature::canonical_type) of a definition leave out although comparing two
//! definitions needs it (EVO-111): an enum's catch-all and what a unit, scale or origin marker means.
//!
//! Signatures leave both out, so that recording them moved no signature. A definition kept as its canonical bytes (a
//! superseded one next to a crate's snapshots, an entry of the [definition cache](crate::definition_cache)) would lose
//! them, and the evolution checker would no longer know whether an old reader takes a new variant. They are kept beside
//! it, in a file of the same name ending in `.leftout`, and put back when the definition is loaded.
//!
//! Only what the model recorded is in the file. A definition without one, or a type without an item in it, stays not
//! recorded: nothing is guessed.

use crate::{
    ApiBundleOwned, FutureVersion, FutureVersionOwned, MarkerDef, MarkerDefOwned,
    TypeLocationOwned, TypeOwned,
};
use anyhow::{Result, anyhow};
use shrink_wrap::prelude::*;
use shrink_wrap::{DeserializeShrinkWrapOwned, SerializeShrinkWrapOwned, UNib32};

/// The extension of a record, in place of the definition's `ww`.
pub const EXTENSION: &str = "leftout";

/// The fields left out of the canonical bytes of one definition, see the [module docs](self). Evolvable.
#[derive_shrink_wrap(owned(feature = "std"), derive(Clone, Debug, PartialEq))]
pub struct LeftOut<'i> {
    /// The shape signature of the definition: the type indices below are those of every bundle with this shape.
    pub shape: RefVec<'i, u8>,
    /// In the order of the type indices, one per type.
    pub items: RefVec<'i, LeftOutItem<'i>>,
}

/// One field left out, of the type `type_idx` of the canonical bundle.
#[derive_shrink_wrap(
    owned(feature = "std"),
    derive(Clone, Debug, PartialEq),
    ww_repr = unib32
)]
pub enum LeftOutItem<'i> {
    /// [ItemEnum::future_version](crate::ItemEnum::future_version) of an enum.
    CatchAll {
        /// Index in the canonical bundle's `types`.
        type_idx: UNib32,
        /// Whether the enum has a catch-all, and which.
        future_version: FutureVersion<'i>,
    },
    /// [ItemStructExtra::marker](crate::ItemStructExtra::marker) of a struct.
    Marker {
        /// Index in the canonical bundle's `types`.
        type_idx: UNib32,
        /// What the marker means.
        def: MarkerDef<'i>,
    },
}

impl LeftOutItemOwned {
    /// The type it is of, `None` for an item of a newer version.
    fn type_idx(&self) -> Option<u32> {
        match self {
            LeftOutItemOwned::CatchAll { type_idx, .. }
            | LeftOutItemOwned::Marker { type_idx, .. } => Some(type_idx.0),
            LeftOutItemOwned::Unknown(_) => None,
        }
    }

    /// What `ty`, the type `type_idx`, has of the fields left out, `None` when it records none.
    pub(crate) fn of(type_idx: u32, ty: &TypeOwned) -> Option<Self> {
        let type_idx = UNib32(type_idx);
        match ty {
            TypeOwned::Enum(e) => {
                e.future_version
                    .clone()
                    .map(|future_version| LeftOutItemOwned::CatchAll {
                        type_idx,
                        future_version,
                    })
            }
            TypeOwned::Struct(s) => s
                .marker()
                .cloned()
                .map(|def| LeftOutItemOwned::Marker { type_idx, def }),
            _ => None,
        }
    }
}

impl LeftOutOwned {
    /// Whether nothing was recorded: such a record is not written.
    pub fn is_empty(&self) -> bool {
        self.items.is_empty()
    }

    /// The bytes of the record's file.
    pub fn to_bytes(&self) -> Result<Vec<u8>> {
        self.to_ww_bytes_owned()
            .map_err(|e| anyhow!("writing a record of what a definition leaves out: {e:?}"))
    }

    /// Reads the record's file.
    pub fn from_bytes(bytes: &[u8]) -> Result<Self> {
        Self::from_ww_bytes_owned(bytes)
            .map_err(|e| anyhow!("reading a record of what a definition leaves out: {e:?}"))
    }

    /// Puts the fields back into `bundle`, a canonical bundle whose shape signature is `shape`. Fails, with `bundle` as
    /// it was, when the record is of another definition. An item of a newer version is left out.
    pub fn restore(&self, bundle: &mut ApiBundleOwned, shape: &[u8]) -> Result<()> {
        if self.shape != shape {
            return Err(anyhow!("the record is of a definition of another shape"));
        }
        let mut types = bundle.types.clone();
        for item in &self.items {
            let Some(type_idx) = item.type_idx() else {
                continue;
            };
            let ty = match types.get_mut(type_idx as usize) {
                Some(TypeLocationOwned::InLine { ty, .. }) => ty,
                _ => return Err(anyhow!("the record names type {type_idx}, there is none")),
            };
            match (item, ty) {
                (LeftOutItemOwned::CatchAll { future_version, .. }, TypeOwned::Enum(e)) => {
                    e.future_version = Some(future_version.clone());
                }
                (LeftOutItemOwned::Marker { def, .. }, TypeOwned::Struct(s)) => {
                    s.extra =
                        crate::ItemStructOwned::extra_of(s.is_transparent(), Some(def.clone()));
                }
                _ => {
                    return Err(anyhow!(
                        "the record's item of type {type_idx} is of another kind"
                    ));
                }
            }
        }
        bundle.types = types;
        Ok(())
    }

    /// This record with what only `older`, a record of the same definition, has. Sources that differ in nothing but the
    /// fields left out share one signature, so where the two disagree the weaker catch-all is taken (none, or the
    /// narrower one), which holds for both, and this record's marker. A record of another definition adds nothing.
    pub fn merge(mut self, older: &LeftOutOwned) -> Self {
        if self.shape != older.shape {
            return self;
        }
        for old in &older.items {
            let Some(type_idx) = old.type_idx() else {
                continue;
            };
            match self
                .items
                .iter_mut()
                .find(|i| i.type_idx() == Some(type_idx))
            {
                Some(LeftOutItemOwned::CatchAll { future_version, .. }) => {
                    if let LeftOutItemOwned::CatchAll {
                        future_version: old,
                        ..
                    } = old
                        && catch_all_bits(old) < catch_all_bits(future_version)
                    {
                        *future_version = old.clone();
                    }
                }
                Some(_) => {}
                None => self.items.push(old.clone()),
            }
        }
        self.items.sort_by_key(LeftOutItemOwned::type_idx);
        self
    }
}

/// How many bits of a discriminant the catch-all takes, 0 without one.
fn catch_all_bits(future_version: &FutureVersionOwned) -> u8 {
    match future_version {
        FutureVersionOwned::Off => 0,
        FutureVersionOwned::Variant { bits, .. } => bits.unwrap_or(32),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn catch_all(type_idx: u32, bits: Option<u8>) -> LeftOutItemOwned {
        LeftOutItemOwned::CatchAll {
            type_idx: UNib32(type_idx),
            future_version: FutureVersionOwned::Variant {
                ident: "Unknown".into(),
                bits,
            },
        }
    }

    fn off(type_idx: u32) -> LeftOutItemOwned {
        LeftOutItemOwned::CatchAll {
            type_idx: UNib32(type_idx),
            future_version: FutureVersionOwned::Off,
        }
    }

    fn record(shape: u8, items: Vec<LeftOutItemOwned>) -> LeftOutOwned {
        LeftOutOwned {
            shape: vec![shape; 8],
            items,
        }
    }

    #[test]
    fn a_record_reads_back() {
        let written = record(1, vec![catch_all(0, Some(16)), off(3)]);
        let bytes = written.to_bytes().unwrap();
        assert_eq!(LeftOutOwned::from_bytes(&bytes).unwrap(), written);
        assert!(LeftOutOwned::from_bytes(&[]).is_err());
    }

    /// Two sources of one signature: what holds for both, and what only one recorded.
    #[test]
    fn a_merge_takes_the_weaker_catch_all_and_fills_gaps() {
        let new = record(1, vec![catch_all(0, None), off(1), catch_all(4, None)]);
        let old = record(
            1,
            vec![
                catch_all(0, Some(8)),
                catch_all(1, None),
                catch_all(2, None),
            ],
        );
        let expected = record(
            1,
            vec![
                catch_all(0, Some(8)),
                off(1),
                catch_all(2, None),
                catch_all(4, None),
            ],
        );
        assert_eq!(new.clone().merge(&old), expected);
        assert_eq!(old.merge(&new), expected);
        let other = record(2, vec![off(0)]);
        assert_eq!(new.clone().merge(&other), new, "another definition's");
    }
}
