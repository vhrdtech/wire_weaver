//! Changes of `#[lifecycle(..)]` and `#[safe(..)]` (API-85). No message changes with them.

use super::*;

impl Checker<'_> {
    /// The declarations of one item or trait, compared as the API writes them.
    pub(crate) fn compare_lifecycle(&mut self, path: &str, old: &MetaOwned, new: &MetaOwned) {
        let written = |m: &MetaOwned| {
            [
                m.lifecycle.as_ref().map(|l| format!("#[lifecycle({l})]")),
                m.safe.as_ref().map(|s| format!("#[safe({s})]")),
            ]
        };
        for change in written(old).into_iter().zip(written(new)) {
            self.compatible.push(match change {
                (old, new) if old == new => continue,
                (Some(old), Some(new)) => format!("{path}: {old} became {new}"),
                (Some(old), None) => format!("{path}: {old} removed"),
                (None, Some(new)) => format!("{path}: {new} added"),
                (None, None) => continue,
            });
        }
    }
}
