//! Where a request goes through the mount slots, and which API is behind each (SRV-129, SRV-130): what the server's hook
//! judges it by.

use std::sync::Arc;

use wire_weaver::authorize::{Passed, walk};
use ww_client_server::ResourceIndex;
use ww_client_server::mount::ApiTag;
use ww_self::ApiBundleOwned;

use super::MountedTraits;
use super::inner::InnerApis;

/// The APIs of a server's own slots and of the slots inside them.
#[derive(Debug)]
pub(super) struct Routes {
    pub traits: MountedTraits,
    pub inner: InnerApis,
}

/// What is known of the slots a request goes through.
#[derive(Debug)]
pub(crate) enum Placed {
    /// Each slot has the API that the request names. The last one has no API when it isn't known.
    Fits(Vec<Passed>),
    /// A slot has another API than the request was built for, or the request doesn't say for which.
    OtherApi,
    /// Its backend is to be asked first what the inner slot at this path has now.
    Unlearned(InnerPath),
}

/// The front's path of the `api` of a slot inside a backend's API.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct InnerPath {
    pub path: Vec<u32>,
    /// The length of the path of the backend's own slot.
    pub direct: usize,
}

impl Routes {
    pub fn new(own: Arc<ApiBundleOwned>) -> Self {
        Routes {
            traits: MountedTraits::new(own),
            inner: InnerApis::default(),
        }
    }

    /// A backend came up at `api_path`: `api` is `None` when it couldn't be learned.
    pub fn mount(&mut self, api_path: &[ResourceIndex], api: Option<ApiBundleOwned>, tag: ApiTag) {
        self.remove_inner(api_path);
        match api {
            Some(api) => self.traits.mount(api_path, Arc::new(api), tag),
            None => self.traits.mount_unlearned(api_path, tag),
        }
    }

    pub fn unmount(&mut self, api_path: &[ResourceIndex]) {
        self.remove_inner(api_path);
        self.traits.unmount(api_path);
    }

    fn remove_inner(&mut self, api_path: &[ResourceIndex]) {
        let path: Vec<u32> = api_path.iter().map(|id| id.get().0).collect();
        self.inner.remove_below(&path);
    }

    /// Asks what the inner slot at `slot` has now: the number of the question. `None` when nobody would answer, also
    /// when the backend went since the request was placed.
    pub fn ask(&mut self, slot: &InnerPath) -> Option<u64> {
        let direct = &slot.path[..slot.direct];
        if !self.traits.has_slot(direct) {
            return None;
        }
        self.inner.ask(direct, &slot.path)
    }

    /// Where `request` goes. The backends were `asked` about these inner slots for it already.
    pub fn place(&mut self, request: &[u8], asked: &[InnerPath]) -> Placed {
        let Some(entered) = self.traits.entered(request) else {
            return Placed::Fits(Vec::new());
        };
        if entered.is_for_other_api() {
            return Placed::OtherApi;
        }
        let direct = entered.module.at;
        let mut path = entered.path;
        if !entered.asks_which {
            // the root of a mounted API is in the slot too
            path.push(0);
        }
        let mut passed = vec![entered.module];
        loop {
            let around = passed.last().expect("the server's own slot is the first");
            let Some(api) = around.api.as_deref() else {
                return Placed::Fits(passed);
            };
            let walked = walk(api, &path[around.at..], |_| None);
            let Some(slot) = walked.slots.first() else {
                return Placed::Fits(passed);
            };
            let at = around.at + slot.at;
            let inner = InnerPath {
                path: path[..at].to_vec(),
                direct,
            };
            let named = entered.tags.get(passed.len()).copied();
            match self.inner.used(&inner.path) {
                Some(module) if named == Some(module.tag) => passed.push(Passed {
                    at,
                    api: Some(module.api),
                    tag: Some(module.tag),
                    load: Some(module.load),
                }),
                // the module that the request names may have come just now
                Some(_) if named.is_some() && !asked.contains(&inner) => {
                    return Placed::Unlearned(inner);
                }
                Some(_) => return Placed::OtherApi,
                None if !asked.contains(&inner) => return Placed::Unlearned(inner),
                None => {
                    passed.push(Passed {
                        at,
                        api: None,
                        tag: None,
                        load: None,
                    });
                    return Placed::Fits(passed);
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::mount::MountRoutes;
    use crate::mount::global_paths::tests::tv;
    use std::task::{Context, Waker};
    use wire_weaver::shrink_wrap::UNib32;

    fn api_path() -> [ResourceIndex; 2] {
        [0, 1].map(|id| ResourceIndex::new(UNib32(id)))
    }

    fn inner() -> InnerPath {
        InnerPath {
            path: vec![0, 1, 0, 1],
            direct: 2,
        }
    }

    /// Nobody would answer for a backend that is gone, so nobody waits for it.
    #[test]
    fn a_slot_of_a_backend_that_went_is_not_asked_for() {
        let mut routes = Routes::new(tv());
        routes.inner.set_learning(true);
        assert_eq!(routes.ask(&inner()), None, "nothing is mounted");
        routes.mount(&api_path(), None, MountRoutes::learned_tag());
        let question = routes.ask(&inner()).expect("the backend is there");
        let mut cx = Context::from_waker(Waker::noop());
        let path = inner().path;
        assert!(
            routes
                .inner
                .poll_answered(&path, question, &mut cx)
                .is_pending()
        );
        routes.unmount(&api_path());
        assert!(
            routes
                .inner
                .poll_answered(&path, question, &mut cx)
                .is_ready()
        );
        assert_eq!(routes.ask(&inner()), None, "it went");
    }
}
