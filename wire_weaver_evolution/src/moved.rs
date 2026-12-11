//! Types and markers that moved to another crate or were renamed (`#[moved_from]` on a struct, an enum or a marker
//! line, EVO-97): the same type at a new place, compared by its shape like any other.

use std::collections::HashMap;

use exact_units::{DimOwned, DimWireOwned, MarkerIdOwned};
use ww_self::ApiBundleOwned;
use ww_self::units::QuantityExprOwned;

/// A place of a type: its crate by its Rust name (`-` read as `_`) and its qualified name in the crate
/// (`units::Line`).
type Place = (String, String);

/// Every former place of a type the bundles list, with the place it moved to.
#[derive(Debug, Default)]
pub(crate) struct Moves {
    to: HashMap<Place, Place>,
}

impl Moves {
    /// The moves `bundles` list (each one its own crate's, [ApiBundleOwned::moved_types]).
    pub(crate) fn collect<'b>(bundles: impl IntoIterator<Item = &'b ApiBundleOwned>) -> Self {
        let mut to = HashMap::new();
        for moved in bundles
            .into_iter()
            .flat_map(|b| b.moved_types.iter().flatten())
        {
            let new = (
                rust_crate(&moved.crate_version.crate_id),
                moved.name.clone(),
            );
            for from in &moved.from {
                let old = (rust_crate(&from.crate_id), from.name.clone());
                if old != new {
                    to.insert(old, new.clone());
                }
            }
        }
        Moves { to }
    }

    pub(crate) fn is_empty(&self) -> bool {
        self.to.is_empty()
    }

    /// The newest place of `krate::name`, following a chain of moves (`a::X` to `b::X` to `c::Y`).
    fn last(&self, krate: &str, name: &str) -> Place {
        let mut at = (rust_crate(krate), name.to_string());
        // a chain visits each place once; a cycle (two crates naming each other) stops where it started
        for _ in 0..self.to.len() {
            match self.to.get(&at) {
                Some(next) => at = next.clone(),
                None => break,
            }
        }
        at
    }

    /// Whether `a` and `b`, of other places, are one type that moved: one names the other in its `#[moved_from]`,
    /// or both end up at the same place.
    pub(crate) fn same(&self, a: (&str, &str), b: (&str, &str)) -> bool {
        !self.is_empty() && self.last(a.0, a.1) == self.last(b.0, b.1)
    }

    /// The newest place of an exact_units marker, which names it by its crate and bare name (`Line`, not
    /// `units::Line`).
    fn marker(&self, id: &MarkerIdOwned) -> Option<MarkerIdOwned> {
        let krate = rust_crate(&id.crate_name);
        let (old_crate, old_name) = self
            .to
            .keys()
            .find(|(c, n)| *c == krate && last_segment(n) == id.name)?;
        let (new_crate, new_name) = self.last(old_crate, old_name);
        Some(MarkerIdOwned {
            crate_name: new_crate,
            name: last_segment(&new_name).to_string(),
        })
    }

    /// `dim` with every distinguished base that moved named by its newest place: a counted unit (`unit!{Line base}`)
    /// moved to another crate is the same dimension.
    pub(crate) fn dim(&self, dim: &DimOwned) -> DimOwned {
        if self.is_empty() || dim.bases().is_empty() {
            return dim.clone();
        }
        let mut wire = DimWireOwned::from(dim.clone());
        let mut changed = false;
        for base in &mut wire.bases {
            if let Some(moved) = self.marker(&base.base) {
                base.base = moved;
                changed = true;
            }
        }
        if !changed {
            return dim.clone();
        }
        wire.bases.sort_by(|a, b| a.base.cmp(&b.base));
        // two old places of one base, both in a dimension, add up
        let mut merged: Vec<exact_units::BaseExpOwned> = vec![];
        for base in wire.bases {
            match merged.last_mut() {
                Some(last) if last.base == base.base => {
                    let sum = i16::from(last.exp.halves()) + i16::from(base.exp.halves());
                    match i8::try_from(sum) {
                        Ok(halves) => last.exp = exact_units::Exp::from_halves(halves),
                        Err(_) => return dim.clone(),
                    }
                }
                _ => merged.push(base),
            }
        }
        merged.retain(|b| !b.exp.is_zero());
        wire.bases = merged;
        DimOwned::try_from(wire).unwrap_or_else(|_| dim.clone())
    }

    /// `kind` with its quantity and dimensions named by their newest places, see [Self::dim].
    pub(crate) fn kind(&self, kind: &QuantityExprOwned) -> QuantityExprOwned {
        match kind {
            QuantityExprOwned::Spec(id) => {
                QuantityExprOwned::Spec(self.marker(id).unwrap_or_else(|| id.clone()))
            }
            QuantityExprOwned::RatioOf(dim) => QuantityExprOwned::RatioOf(Box::new(self.dim(dim))),
            QuantityExprOwned::Derived(dim) => QuantityExprOwned::Derived(Box::new(self.dim(dim))),
        }
    }
}

/// A crate's name as Rust code writes it: `zyablik_records` for `zyablik-records`.
pub(crate) fn rust_crate(name: &str) -> String {
    name.replace('-', "_")
}

fn last_segment(name: &str) -> &str {
    name.rsplit("::").next().unwrap_or(name)
}
