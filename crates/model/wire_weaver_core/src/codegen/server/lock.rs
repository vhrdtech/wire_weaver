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

    /// Names the server's `node_lock` in its `impl`: without an item that leaves a lasting change nothing else does, and
    /// the compiler would warn of a method that `lock = true` asks for.
    pub(crate) fn methods(&self) -> TokenStream {
        if !self.enabled {
            return quote! {};
        }
        quote! {
            #[allow(dead_code)]
            fn __ww_names_node_lock(&self) {
                let _ = self.node_lock();
            }
        }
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

#[cfg(test)]
mod tests {
    use super::{Change, UPDATE_CRATE, change_of};
    use crate::codegen::api_server::tests::server_code_locked;
    use ww_self::{ApiBundleOwned, ApiItemKindOwned, ApiItemOwned, ApiLevelLocationOwned, Effects};

    const CHECK: &str = "self . node_lock () . permits_lasting_change ()";

    fn load(api_crate: &str, root: &str) -> ApiBundleOwned {
        let tests = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../../tests");
        crate::load(&tests.join(api_crate), Some(root.into()), false).expect("a test API loads")
    }

    fn board() -> ApiBundleOwned {
        load("chorus_node_api", "locked_board::LockedBoard")
    }

    /// The items of the board's valve.
    fn valve(board: &mut ApiBundleOwned) -> &mut Vec<ApiItemOwned> {
        let levels = board.traits.iter_mut();
        let mut levels = levels.filter_map(|location| match location {
            ApiLevelLocationOwned::InLine { level, .. } => Some(level),
            _ => None,
        });
        let valve = levels.find(|level| level.trait_name == "Valve");
        &mut valve.expect("the valve").items
    }

    fn item<'a>(board: &'a mut ApiBundleOwned, name: &str) -> &'a mut ApiItemOwned {
        let mut items = valve(board).iter_mut();
        items.find(|item| item.ident == name).expect("an item")
    }

    fn checks(board: &ApiBundleOwned) -> usize {
        let code = server_code_locked(board, true);
        assert!(!code.starts_with("compile_error !"), "{code}");
        code.matches(CHECK).count()
    }

    #[test]
    fn the_effects_of_an_item_decide() {
        let mut board = board();
        for (name, change) in [
            ("setpoint", Change::Passing),
            ("stop", Change::Passing),
            ("save", Change::Lasting),
            ("erase", Change::Lasting),
            ("burn", Change::Lasting),
            ("restart", Change::Lasting),
            ("reversed", Change::Lasting),
            ("publish", Change::Passing),
            ("measure", Change::Passing),
            ("lift", Change::Passing),
        ] {
            let item = item(&mut board, name);
            assert_eq!(change_of(item, false), change, "{name}");
            assert_eq!(
                change_of(item, true),
                Change::Lasting,
                "{name} of an update"
            );
            if let ApiItemKindOwned::Method { .. } = item.kind {
                item.meta.as_mut().expect("effects").effects = Effects::NONE;
                assert_eq!(change_of(item, false), Change::Unknown, "{name}");
                item.meta.as_mut().expect("effects").effects = Effects::READ;
                assert_eq!(change_of(item, true), Change::Passing, "{name}");
            }
        }
    }

    /// Without the argument the server is what it was before the lock, so it costs nothing.
    #[test]
    fn only_a_server_with_a_lock_asks_it() {
        let board = board();
        let without = server_code_locked(&board, false);
        for absent in ["node_lock", "write_denied", "__ww_require_lock"] {
            assert!(!without.contains(absent), "{absent}: {without}");
        }
        let with = server_code_locked(&board, true);
        assert!(with.contains("__ww_require_lock"), "{with}");
        assert!(checks(&board) >= 5, "{with}");
    }

    #[test]
    fn an_item_without_an_effect_is_checked() {
        let mut board = board();
        let before = checks(&board);
        item(&mut board, "stop").meta = None;
        assert!(checks(&board) > before);
    }

    /// The host never hears that a write to a credit sink was refused, so it would send it again and again: the lock is
    /// asked at the open, and not for what belongs to an open session.
    #[test]
    fn a_credit_sink_asks_the_lock_when_a_session_starts() {
        let check = CHECK.replace(' ', "");
        let code = server_code_locked(&board(), true).replace([' ', '\n'], "");
        let between = |from: &str, to: &str| {
            let (_, arm) = code.split_once(from).expect(from);
            arm.split_once(to).expect(to).0.to_owned()
        };
        let open = between(
            "RequestKind::StreamOpen{resume:Some(cursor)",
            "letnew_session=",
        );
        let own_session = "letcontinues=self.credit_image().is_open()&&\
                           self.credit_image().session()==Some(cursor.session.0);if!continues{";
        assert!(open.contains(&format!("{own_session}if!{check}")), "{open}");
        let write = between("kind@(RequestKind::SinkWrite{", ".on_write(");
        assert!(!write.contains(&check), "{write}");
        let sideband = between(
            "RequestKind::StreamSideband{sideband}=>{",
            "self.sideband_image(",
        );
        let in_session =
            format!("letcontinues=self.credit_image().is_open();if!continues{{if!{check}");
        assert!(sideband.contains(&in_session), "{sideband}");
    }

    /// Everything of a firmware update trait is a lasting change, whatever its effects say.
    #[test]
    fn a_firmware_update_trait_is_checked_whole() {
        let mut board = load("chorus_node_api", "joint_board::JointBoard");
        assert_eq!(checks(&board), 0, "daily control only");
        let code = server_code_locked(&board, true);
        assert!(code.contains("self . node_lock ()"), "no unused method");
        let mut crates = board.ext_crates.iter_mut();
        let joint = crates.find(|version| version.crate_id == "chorus_bus_api");
        joint.expect("the crate of the joint").crate_id = UPDATE_CRATE.into();
        assert!(checks(&board) > 0);
    }

    /// A device writes its safe values itself, also when they are kept: the lock never stops a stop.
    #[test]
    fn a_safe_value_passes_the_lock() {
        let mut machine = load("lifecycle_api", "Machine");
        for location in &mut machine.traits {
            let ApiLevelLocationOwned::InLine { level, .. } = location else {
                continue;
            };
            let power = level.items.iter_mut().find(|item| item.ident == "power");
            if let Some(power) = power {
                let meta = power.meta.as_mut().expect("effects");
                meta.effects = Effects::ACTUATE | Effects::PERSIST;
            }
        }
        let code = server_code_locked(&machine, true);
        let own = format!("! {CHECK} && ! self . lifecycle_gate () . is_own ()");
        let checks = code.matches(CHECK).count();
        assert!(checks > 0, "{code}");
        assert_eq!(code.matches(&own).count(), checks, "{code}");
    }
}
