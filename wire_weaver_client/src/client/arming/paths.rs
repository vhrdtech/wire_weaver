//! Where the trait `Arming` is mounted in a device's API (SRV-122). A call that arms a level, pings or disarms looks like
//! any other call on the wire: only its path tells that it has the program's secret id in front.

use crate::client::hold::state::holds_index;
use crate::locked::Locked;
use std::sync::{Arc, Mutex};
use wire_weaver::shrink_wrap::UNib32;
use ww_arming::calls;
use ww_client_server::{PathKindOwned, RequestKindOwned, ResourceIndex};

/// The mounts a connection knows of, shared by its commanders, its event loop and its recordings. One entry a mount of the
/// device's API at most.
#[derive(Clone, Default)]
pub(crate) struct ArmingPaths(Arc<Mutex<Vec<Vec<ResourceIndex>>>>);

/// Which calls of the trait are meant.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Calls {
    /// `arm`, `ping` and `disarm`
    Known,
    /// Also those a newer version of the trait may have
    Any,
}

impl Calls {
    fn has(self, id: u32) -> bool {
        self == Calls::Any || (calls::ARM..=calls::DISARM).contains(&id)
    }
}

impl ArmingPaths {
    /// The trait is mounted at `mount`.
    pub(crate) fn note(&self, mount: Vec<ResourceIndex>) {
        let mut mounts = self.0.locked();
        if !mounts.contains(&mount) {
            mounts.push(mount);
        }
    }

    pub(crate) fn has(&self, mount: &[ResourceIndex]) -> bool {
        self.0.locked().iter().any(|known| known == mount)
    }

    pub(crate) fn is_empty(&self) -> bool {
        self.0.locked().is_empty()
    }

    /// Whether a request of `kind` to `path_kind` makes one of `which`, now or later, alone or among others.
    pub(crate) fn are_called(
        &self,
        path_kind: &PathKindOwned,
        kind: &RequestKindOwned,
        which: Calls,
    ) -> bool {
        match path_kind {
            PathKindOwned::Absolute { path } => {
                let mounts = self.0.locked();
                mounts
                    .iter()
                    .any(|mount| calls_at(mount, path, kind, which))
            }
            PathKindOwned::GlobalFull {
                gid,
                trait_name,
                path_from_trait,
            } => {
                gid.crate_id == "ww_arming"
                    && trait_name == "Arming"
                    && calls_at(&[], path_from_trait, kind, which)
            }
            // the trait has no compact id
            PathKindOwned::GlobalCompact { .. } => false,
        }
    }
}

/// [ArmingPaths::are_called] for the trait at `mount`.
fn calls_at(
    mount: &[ResourceIndex],
    path: &[ResourceIndex],
    kind: &RequestKindOwned,
    which: Calls,
) -> bool {
    match kind {
        RequestKindOwned::Call { .. } => {
            matches!(path.strip_prefix(mount), Some([id]) if which.has(id.get().0))
        }
        // several calls of the trait
        RequestKindOwned::MultiCall {
            multi_idx,
            in_each_array_id: None,
            ..
        } => {
            let known = |id| holds_index(multi_idx, &ResourceIndex::new(UNib32(id)));
            path == mount && (which == Calls::Any || (calls::ARM..=calls::DISARM).any(known))
        }
        // one call of several traits
        RequestKindOwned::MultiCall {
            multi_idx,
            in_each_array_id: Some(id),
            ..
        } => {
            which.has(id.get().0)
                && matches!(mount.strip_prefix(path), Some([index]) if holds_index(multi_idx, index))
        }
        RequestKindOwned::At { kind, .. } => calls_at(mount, path, kind, which),
        _ => false,
    }
}
