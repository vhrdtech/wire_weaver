//! The views that a [Commander] keeps of the mount slots inside its API, for requests by path that name the API of one
//! (`PathOp::in_mount`, SRV-129): making a view takes several round trips, a request through a kept one takes its own.
//!
//! A kept view follows its slot, so its [Commander]s must not keep the connection open for ever. They are clones for the
//! slots of an API ([Commander::live]), which start with no kept views: no view holds what holds it. The connection's
//! last Commander drops its views after itself, and the last of those disconnects.

use crate::client::keyed::as_ref;
use crate::client::slot_backend::absolute;
use crate::event_loop::commander::DeviceFacts;
use crate::locked::Locked;
use crate::{Commander, Error, MountView};
use std::sync::{Arc, Mutex, MutexGuard};
use tokio::sync::OnceCell;
use wire_weaver::slot::MountBackend;
use wire_weaver::ww_api::mount::ApiTag;

/// How many slots a Commander keeps a view of: the one that wasn't used for the longest time goes first.
const INNER_VIEWS_MAX: usize = 16;

/// The kept views, shared by a Commander's clones; the last used one is the last.
#[derive(Clone, Default)]
pub(crate) struct InnerViews(Arc<Mutex<Vec<Kept>>>);

/// A view that requests wait for while the first of them makes it.
type Making = Arc<OnceCell<MountView>>;

struct Kept {
    /// Path of the slot's level.
    slot: Vec<u32>,
    /// What was known of the API that the path is in: with anything else known, the slot may be another one.
    found_in: Arc<DeviceFacts>,
    view: Making,
}

impl Kept {
    fn is_of(&self, slot: &[u32], facts: &Arc<DeviceFacts>) -> bool {
        self.slot == slot && Arc::ptr_eq(&self.found_in, facts)
    }

    /// Whether the view still follows its slot, or is being made.
    fn follows(&self) -> bool {
        self.view
            .get()
            .is_none_or(|view| view.status().has_changed().is_ok())
    }
}

impl InnerViews {
    /// The view of the slot at `slot` in the API that `cmd` knows, a new one when none is kept that follows its slot.
    pub(crate) async fn view(cmd: &Commander, slot: &[u32]) -> Result<MountView, Error> {
        let making = cmd.inner_views().keep(slot, cmd.facts());
        let view = making.get_or_try_init(|| open(cmd, slot)).await?;
        Ok(view.clone())
    }

    /// The view of the slot for a request built for the API `api`. When the kept one has another API, it may not have
    /// learned yet what the slot has now, so a new one is made. That one is kept in its place only if it has `api`: a
    /// request for an API that isn't there takes no view from the others.
    pub(crate) async fn view_for(
        cmd: &Commander,
        slot: &[u32],
        api: ApiTag,
    ) -> Result<MountView, Error> {
        let kept = Self::view(cmd, slot).await?;
        if kept.api_tag() == Some(api) {
            return Ok(kept);
        }
        let facts = cmd.facts();
        let new = open(cmd, slot).await?;
        if new.api_tag() == Some(api) {
            let view = Arc::new(OnceCell::from(new.clone()));
            put(cmd.inner_views().0.locked(), slot, facts, view);
        }
        Ok(new)
    }

    fn keep(&self, slot: &[u32], facts: Arc<DeviceFacts>) -> Making {
        let mut kept = self.0.locked();
        let found = kept.iter().position(|k| k.is_of(slot, &facts));
        if let Some(found) = found
            && kept[found].follows()
        {
            let used = kept.remove(found);
            let view = used.view.clone();
            kept.push(used);
            return view;
        }
        let view = Making::default();
        put(kept, slot, facts, view.clone());
        view
    }
}

/// Keeps `view` of the slot in place of the one there: that one is of an API that isn't the one known now, or it doesn't
/// follow the slot any more, or it hasn't learned what the slot has now.
fn put(
    mut kept: MutexGuard<'_, Vec<Kept>>,
    slot: &[u32],
    found_in: Arc<DeviceFacts>,
    view: Making,
) {
    let gone = kept.iter().position(|k| k.slot == slot);
    let gone = gone.or((kept.len() >= INNER_VIEWS_MAX).then_some(0));
    let gone = gone.map(|gone| kept.remove(gone));
    kept.push(Kept {
        slot: slot.to_vec(),
        found_in,
        view,
    });
    drop(kept);
    // a view takes locks of its own when it goes
    drop(gone);
}

async fn open(cmd: &Commander, slot: &[u32]) -> Result<MountView, Error> {
    let slot = absolute(slot);
    cmd.mount_slot(as_ref(&slot))?.view().await
}

#[cfg(test)]
mod tests {
    use super::*;

    fn commander() -> Commander {
        let (tx, _rx) = tokio::sync::mpsc::channel(1);
        Commander::new(tx)
    }

    #[test]
    fn a_slot_has_one_view_for_all_clones() {
        let cmd = commander();
        let first = cmd.inner_views().keep(&[0], cmd.facts());
        let again = cmd.clone().inner_views().keep(&[0], cmd.facts());
        assert!(Arc::ptr_eq(&first, &again));
        let other = cmd.inner_views().keep(&[1], cmd.facts());
        assert!(!Arc::ptr_eq(&first, &other));
    }

    /// Other firmware, or another module around the slot: the path may be of another slot there.
    #[test]
    fn a_view_is_kept_for_the_api_it_was_found_in() {
        let (cmd, other) = (commander(), commander());
        let views = cmd.inner_views();
        let first = views.keep(&[0], cmd.facts());
        let second = views.keep(&[0], other.facts());
        assert!(!Arc::ptr_eq(&first, &second));
        assert_eq!(views.0.locked().len(), 1, "the first one is gone");
    }

    #[test]
    fn the_view_unused_for_the_longest_time_goes_first() {
        let cmd = commander();
        let views = cmd.inner_views();
        let keep = |slot: usize| views.keep(&[slot as u32], cmd.facts());
        let all: Vec<_> = (0..INNER_VIEWS_MAX).map(keep).collect();
        assert!(Arc::ptr_eq(&keep(0), &all[0]), "used again");
        keep(INNER_VIEWS_MAX);
        assert_eq!(views.0.locked().len(), INNER_VIEWS_MAX);
        assert!(Arc::ptr_eq(&keep(0), &all[0]), "kept");
        assert!(!Arc::ptr_eq(&keep(1), &all[1]), "made anew");
    }

    #[test]
    fn a_view_of_a_slot_starts_without_kept_views() {
        let cmd = commander();
        let first = cmd.inner_views().keep(&[0], cmd.facts());
        let in_view = cmd.live().inner_views().keep(&[0], cmd.facts());
        assert!(!Arc::ptr_eq(&first, &in_view));
    }
}
