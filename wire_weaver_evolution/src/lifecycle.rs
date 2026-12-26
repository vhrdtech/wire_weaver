//! Changes of `#[lifecycle(..)]` and `#[safe(..)]` (API-85). No message changes with them, but a protection that
//! goes away, or a hold that becomes required, breaks the programs that relied on the old behaviour.

use super::*;
use ww_self::{LifecycleDeclOwned, SafeEvent};

impl Checker<'_> {
    /// The declarations of one item or trait: breaking when a hold became required or a declaration was removed, any
    /// other change is compatible.
    pub(crate) fn compare_lifecycle(&mut self, path: &str, old: &MetaOwned, new: &MetaOwned) {
        if old.lifecycle == new.lifecycle && old.safe == new.safe {
            return;
        }
        let (old_bundle, new_bundle) = (self.old, self.new);
        // on a `ww_impl!` the trait's declaration counts when the place has none of its own
        let was = effective(old_bundle, path, old);
        let is = effective(new_bundle, path, new);
        let held =
            |d: Option<&LifecycleDeclOwned>| d.and_then(|d| d.hold.as_ref().map(|h| h.required));
        let declares = |d: Option<&LifecycleDeclOwned>| {
            d.is_some_and(|d| d.hold.is_some() || d.steps.is_some())
        };
        let written = |d: Option<&LifecycleDeclOwned>| match d {
            Some(d) => format!("#[lifecycle({d})]"),
            None => "no #[lifecycle(..)]".to_string(),
        };
        if old.lifecycle != new.lifecycle {
            if held(is) == Some(true) && held(was) != Some(true) {
                self.breaks(
                    Rule::Resource,
                    format!(
                        "{path}: hold became required, {} instead of {}: programs without one are refused",
                        written(is),
                        written(was)
                    ),
                );
            } else if (declares(was) && !declares(is))
                || (held(was).is_some() && held(is).is_none())
            {
                self.breaks(
                    Rule::Resource,
                    format!(
                        "{path}: {} removed, now {}: programs relying on it are no longer protected",
                        written(was),
                        written(is)
                    ),
                );
            } else {
                match (&old.lifecycle, &new.lifecycle) {
                    (Some(o), Some(n)) if o != n => self.compatible.push(format!(
                        "{path}: #[lifecycle({o})] became #[lifecycle({n})]"
                    )),
                    (Some(o), None) => self
                        .compatible
                        .push(format!("{path}: #[lifecycle({o})] removed")),
                    (None, Some(n)) => self
                        .compatible
                        .push(format!("{path}: #[lifecycle({n})] added")),
                    _ => {}
                }
            }
        }
        if old.safe == new.safe {
            return;
        }
        let lost: Vec<&str> = SafeEvent::NAMED
            .iter()
            .filter(|(event, _)| {
                old.safe.as_ref().is_some_and(|s| s.at(*event).is_some())
                    && new.safe.as_ref().is_none_or(|s| s.at(*event).is_none())
            })
            .map(|(_, name)| *name)
            .collect();
        match (&old.safe, &new.safe) {
            _ if !lost.is_empty() => self.breaks(
                Rule::Resource,
                format!(
                    "{path}: #[safe(..)] value removed for {}: the device no longer writes it",
                    lost.join(", ")
                ),
            ),
            (Some(o), Some(n)) => self
                .compatible
                .push(format!("{path}: #[safe({o})] became #[safe({n})]")),
            (None, Some(n)) => self.compatible.push(format!("{path}: #[safe({n})] added")),
            _ => {}
        }
    }
}

/// The declaration in force at `path` (`trait Name` or `Trait::item`).
fn effective<'a>(
    bundle: &'a ApiBundleOwned,
    path: &str,
    meta: &'a MetaOwned,
) -> Option<&'a LifecycleDeclOwned> {
    let item = path.split_once("::").and_then(|(level, item)| {
        let items = match level == bundle.root.trait_name {
            true => &bundle.root.items,
            false => &own_traits(bundle).get(level)?.items,
        };
        items.iter().find(|i| i.ident == item)
    });
    match item {
        Some(item) => item.lifecycle(bundle).or(meta.lifecycle.as_ref()),
        None => meta.lifecycle.as_ref(),
    }
}
