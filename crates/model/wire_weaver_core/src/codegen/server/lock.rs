//! The check of a node's lock (CBUS-26, `lock = true`) in front of the handlers of items that leave a lasting change.
//! `wire_weaver::lock::NodeLock` says at run time whether it is open; which items need it is decided here.

use proc_macro2::TokenStream;
use quote::quote;
use ww_self::{ApiItemKindOwned, ApiItemOwned, ApiLevelOwned, Effects};

use crate::codegen::CodegenBundle;

/// The crate of the firmware update traits: whatever is at or below one of them changes the device's firmware.
const UPDATE_CRATE: &str = "ww_dfu";

/// What an item leaves behind.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Change {
    /// Nothing that outlasts it: reads, streams, daily control.
    Passing,
    /// A lasting change: it is stored, loses data, can't be undone, or drops the link.
    Lasting,
    /// Not known, for the item declares no effect or one this build doesn't know: a locked device refuses it.
    Unknown,
}

/// What the effects of `item` say, or its place when it is `in_update`, at or below a firmware update trait.
pub(crate) fn change_of(item: &ApiItemOwned, in_update: bool) -> Change {
    const LASTING: [Effects; 4] = [
        Effects::PERSIST,
        Effects::DESTRUCTIVE,
        Effects::PERMANENT,
        Effects::RESET,
    ];
    let effects = item.effects();
    if effects.is_read() {
        Change::Passing
    } else if in_update || LASTING.iter().any(|lasting| effects.contains(*lasting)) {
        Change::Lasting
    } else if effects.is_empty() || !effects.unknown().is_empty() {
        Change::Unknown
    } else {
        Change::Passing
    }
}

/// Whether `level` is a firmware update trait.
pub(crate) fn is_update(api_bundle: &CodegenBundle, level: &ApiLevelOwned) -> bool {
    api_bundle
        .crate_version(level.crate_idx.0)
        .is_ok_and(|version| version.crate_id == UPDATE_CRATE)
}

/// Which items of a server the lock guards; none without `lock = true`.
pub(crate) struct Lock {
    enabled: bool,
    /// The names of the items on the way to each firmware update trait.
    updates: Vec<Vec<String>>,
}

impl Lock {
    pub(crate) fn collect(api_bundle: &CodegenBundle, enabled: bool) -> Result<Self, String> {
        let mut updates = vec![];
        if enabled {
            find_updates(api_bundle, &api_bundle.root, &mut vec![], &mut updates)?;
        }
        Ok(Lock { enabled, updates })
    }

    /// The check in front of the handler of `item` in the level at `level_path`, empty when none is needed. With
    /// `own_passes` the server writes safe values itself, which the lock never stops.
    pub(crate) fn gate(
        &self,
        level_path: &[String],
        item: &ApiItemOwned,
        own_passes: bool,
    ) -> TokenStream {
        let in_update = self.updates.iter().any(|at| level_path.starts_with(at));
        if !self.enabled
            || matches!(item.kind, ApiItemKindOwned::Trait { .. })
            || change_of(item, in_update) == Change::Passing
        {
            return quote! {};
        }
        let but_own = if own_passes {
            quote! { && !self.lifecycle_gate().is_own() }
        } else {
            quote! {}
        };
        quote! {
            if !self.node_lock().permits_lasting_change() #but_own {
                return ww_client_server::dispatch::write_denied(wr, &d.before);
            }
        }
    }

    /// The check that the firmware has what the server needs.
    pub(crate) fn items(&self) -> TokenStream {
        if !self.enabled {
            return quote! {};
        }
        quote! { ww_client_server::__ww_require_lock!(); }
    }
}

fn find_updates(
    api_bundle: &CodegenBundle,
    level: &ApiLevelOwned,
    path: &mut Vec<String>,
    updates: &mut Vec<Vec<String>>,
) -> Result<(), String> {
    if is_update(api_bundle, level) {
        updates.push(path.clone());
        return Ok(());
    }
    for item in &level.items {
        if !matches!(item.kind, ApiItemKindOwned::Trait { .. }) {
            continue;
        }
        let child = item
            .get_as_level(api_bundle)
            .map_err(|e| format!("lock: `{}`: {e}", item.ident))?;
        path.push(item.ident.clone());
        find_updates(api_bundle, child, path, updates)?;
        path.pop();
    }
    Ok(())
}
