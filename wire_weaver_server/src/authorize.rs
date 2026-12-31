//! Who may do what (SRV-46): the server's side of `wire_weaver::authorize`, asked before any handler runs.

use std::future::Future;
use std::pin::Pin;
use std::sync::Arc;

use wire_weaver::CallContext;
use wire_weaver::authorize::{
    Access, Authorize, Denied, Passed, Payload, PayloadKind, Place, Resource, Verdict, mounts_on,
    walk,
};
use ww_client_server::target::Target;
use ww_self::{ApiBundleOwned, ApiLevelOwned};

use crate::mount::{MountRoutes, Placed};

/// The hook and the API's model, as a server keeps them.
pub(crate) struct Authorization {
    hook: Box<dyn Authorize + Send + Sync>,
    api: Option<Arc<ApiBundleOwned>>,
}

/// What becomes of a request, as far as it is known when it comes.
pub(crate) enum Admitted<'a> {
    /// The hook was asked.
    Asked(Verdict),
    /// It goes into a mount slot and was built for another API than the one there (SRV-129): the hook isn't asked.
    OtherApi,
    /// The hook is asked once it is known what a slot inside a mounted API has. Dropping it asks nothing.
    Later(Pin<Box<dyn Future<Output = Result<Verdict, OtherApi>> + Send + 'a>>),
}

/// [Admitted::OtherApi], found later.
#[derive(Debug)]
pub(crate) struct OtherApi;

impl Authorization {
    pub(crate) fn new(
        hook: impl Authorize + Send + Sync + 'static,
        api: Option<Arc<ApiBundleOwned>>,
    ) -> Self {
        Authorization {
            hook: Box::new(hook),
            api,
        }
    }

    /// Whether the request in `request` may run for `call`: a request that can't be placed is denied without
    /// asking. `routes` has the APIs learned from the backends of the server's mount slots, and learns those of the slots
    /// inside them when a request goes there (SRV-130). An `Observe` is asked at its level, then as the read of each
    /// property it observes (SRV-108): one denial denies it.
    pub(crate) fn admits(
        &self,
        call: &CallContext,
        request: &[u8],
        routes: Option<&MountRoutes>,
    ) -> Admitted<'_> {
        let Some(routes) = routes else {
            return Admitted::Asked(self.verdict(call, request, &[]));
        };
        let mut slot = match routes.place(request, &[]) {
            Placed::Fits(passed) => return Admitted::Asked(self.verdict(call, request, &passed)),
            Placed::OtherApi => return Admitted::OtherApi,
            Placed::Unlearned(slot) => slot,
        };
        if ww_client_server::target::target(request).is_err() {
            return Admitted::Asked(Verdict::Deny(Denied::new()));
        }
        let (call, request, routes) = (*call, request.to_vec(), routes.clone());
        Admitted::Later(Box::pin(async move {
            // each slot on the way is asked for once
            let mut asked = Vec::new();
            loop {
                routes.learn(&slot).await;
                asked.push(slot);
                slot = match routes.place(&request, &asked) {
                    Placed::Fits(passed) => return Ok(self.verdict(&call, &request, &passed)),
                    Placed::OtherApi => return Err(OtherApi),
                    Placed::Unlearned(next) => next,
                };
            }
        }))
    }

    /// The hook's verdict on `request`, which goes through the slots `passed`.
    fn verdict(&self, call: &CallContext, request: &[u8], passed: &[Passed]) -> Verdict {
        let Ok(Target {
            access,
            place,
            multi,
            payload,
        }) = ww_client_server::target::target(request)
        else {
            return Verdict::Deny(Denied::new());
        };
        let verdict = self.ask(call, access, &place, multi, payload, passed);
        if access != Access::Observe {
            return verdict;
        }
        let Ok(observed) = ww_client_server::target::observed(request) else {
            return Verdict::Deny(Denied::new());
        };
        observed.into_iter().fold(verdict, |verdict, index| {
            verdict.and_then(|| {
                let mut place = place.clone();
                match &mut place {
                    Place::Absolute(path) | Place::Trait(_, path) => path.push(index),
                }
                self.ask(call, Access::Read, &place, false, None, passed)
            })
        })
    }

    /// The hook's verdict on `access` at `place`, through the slots `passed`.
    fn ask(
        &self,
        call: &CallContext,
        access: Access,
        place: &Place,
        multi: bool,
        payload: Option<(PayloadKind, &[u8])>,
        passed: &[Passed],
    ) -> Verdict {
        let api = self.api.as_deref();
        let path = match (place, api) {
            (Place::Absolute(path), _) => Some(path.clone()),
            (Place::Trait(trait_ref, from_trait), Some(api)) => api
                .trait_path(|level: &ApiLevelOwned, bundle| {
                    trait_ref.matches(
                        level.crate_name(bundle).ok(),
                        &level.trait_name,
                        level.compact_id.map(|c| c.0),
                    )
                })
                .map(|mut path| {
                    path.extend_from_slice(from_trait);
                    path
                }),
            (Place::Trait(..), None) => None,
        };
        let known = |to: &[u32]| {
            let slot = passed.iter().find(|slot| slot.at == to.len())?;
            slot.api.as_deref()
        };
        let walked = path
            .as_deref()
            .zip(api)
            .map(|(path, api)| walk(api, path, known));
        let mounts = match (&path, &walked) {
            (Some(path), Some(walked)) => mounts_on(path, &walked.slots, passed),
            _ => Vec::new(),
        };
        let items = walked.as_ref().and_then(|walked| walked.items.as_deref());
        self.hook.check(
            call,
            &Resource::new(access, place, path.as_deref(), multi, items, api)
                .with_mounts(&mounts)
                .with_payload(payload.map(|(kind, bytes)| Payload::wire(kind, bytes))),
        )
    }
}

#[cfg(test)]
mod tests {
    use std::sync::{Arc, Mutex};

    use wire_weaver::shrink_wrap::{SerializeShrinkWrapOwned, UNib32, UVlq32, UVlq32Backfill};
    use ww_client_server::target::TraitRef;
    use ww_client_server::{PathKindOwned, RequestKindOwned, RequestOwned, ResourceIndex};

    use wire_weaver::authorize::{Step, Walk, from_fn};
    use ww_self::{ApiItemKindOwned, Effects, mount};

    use super::*;

    /// Whether a verdict that isn't pending allows.
    fn allows(admitted: Admitted<'_>) -> bool {
        let Admitted::Asked(verdict) = admitted else {
            panic!("the hook is asked at once");
        };
        match verdict {
            Verdict::Allow | Verdict::AllowFor(_) => true,
            Verdict::Deny(_) => false,
            Verdict::Pending(_) => panic!("a policy answers at once"),
        }
    }

    fn request(path_kind: PathKindOwned, kind: RequestKindOwned) -> Vec<u8> {
        RequestOwned {
            seq: UVlq32Backfill(1),
            priority: wire_weaver::Priority::NORMAL.to_wire(),
            context: None,
            path_kind,
            kind,
        }
        .to_ww_bytes_owned()
        .expect("a request serializes")
    }

    fn absolute(path: &[u32]) -> PathKindOwned {
        PathKindOwned::Absolute {
            path: path
                .iter()
                .map(|n| ResourceIndex::new(UNib32(*n)))
                .collect(),
        }
    }

    #[test]
    fn requests_that_cant_be_placed_are_denied_without_asking() {
        let asked = Arc::new(Mutex::new(0));
        let counter = asked.clone();
        let allow_all = Authorization::new(
            from_fn(move |_: &CallContext, _: &Resource<'_>| {
                *counter.lock().expect("not poisoned") += 1;
                Ok(())
            }),
            None,
        );
        let call = CallContext::local();
        assert!(!allows(allow_all.admits(&call, &[0xff, 0xff, 0xff], None)));
        assert!(!allows(allow_all.admits(&call, &[], None)));
        let cancel = request(absolute(&[]), RequestKindOwned::Cancel { seq: UVlq32(3) });
        assert!(!allows(allow_all.admits(&call, &cancel, None)));
        assert_eq!(*asked.lock().expect("not poisoned"), 0);
        assert!(allows(allow_all.admits(
            &call,
            &request(absolute(&[1]), RequestKindOwned::Read),
            None
        )));
        assert_eq!(*asked.lock().expect("not poisoned"), 1);
    }

    /// An `Observe` is asked at its level, then as the read of each property: one refused read denies all of it.
    #[test]
    fn a_refused_read_denies_observing_it() {
        use ww_client_server::observe::{ObserveEntry, ObserveMode, ObserveRequestOwned};
        let asked = Arc::new(Mutex::new(Vec::new()));
        let record = asked.clone();
        let auth = Authorization::new(
            from_fn(move |_: &CallContext, resource: &Resource<'_>| {
                let path = resource.path.unwrap_or_default().to_vec();
                let secret = path == [4, 7];
                let mut asked = record.lock().expect("not poisoned");
                asked.push((resource.access, path));
                match secret {
                    true => Err(Denied::new()),
                    false => Ok(()),
                }
            }),
            None,
        );
        let observe = |indices: &[u32]| {
            let entries = indices.iter().map(|&index| ObserveEntry {
                index: ResourceIndex::new(UNib32(index)),
                mode: ObserveMode::OnChange {
                    min: ww_client_server::ww_si::Micros::new(UNib32(0)),
                },
            });
            let cfg = Box::new(ObserveRequestOwned {
                entries: entries.collect(),
                patch: false,
                budget: None,
            });
            let request = request(absolute(&[4]), RequestKindOwned::Observe { cfg });
            allows(auth.admits(&CallContext::local(), &request, None))
        };
        assert!(observe(&[1, 2]));
        let asked = || std::mem::take(&mut *asked.lock().expect("not poisoned"));
        assert_eq!(
            asked(),
            [
                (Access::Observe, vec![4]),
                (Access::Read, vec![4, 1]),
                (Access::Read, vec![4, 2])
            ]
        );
        assert!(!observe(&[1, 7]));
        assert_eq!(asked().last(), Some(&(Access::Read, vec![4, 7])));
    }

    #[test]
    fn without_the_model_a_global_path_has_no_path_and_no_items() {
        let seen = Arc::new(Mutex::new(Vec::new()));
        let record = seen.clone();
        let auth = Authorization::new(
            from_fn(move |_: &CallContext, resource: &Resource<'_>| {
                record.lock().expect("not poisoned").push((
                    resource.access,
                    resource.place.clone(),
                    resource.path.map(<[u32]>::to_vec),
                    resource.items.is_some(),
                ));
                Err(Denied::new())
            }),
            None,
        );
        let global = PathKindOwned::GlobalCompact {
            gid: ww_client_server::COMPACT_VERSION,
            path_from_trait: vec![ResourceIndex::new(UNib32(2))],
        };
        let compact = ww_client_server::COMPACT_VERSION.gid.id.0;
        let call = CallContext::local();
        assert!(!allows(auth.admits(
            &call,
            &request(global, RequestKindOwned::Introspect),
            None
        )));
        assert!(!allows(auth.admits(
            &call,
            &request(absolute(&[4, 0]), RequestKindOwned::Read),
            None
        )));
        assert_eq!(
            *seen.lock().expect("not poisoned"),
            [
                (
                    Access::Introspect,
                    Place::Trait(TraitRef::Compact(compact), vec![2]),
                    None,
                    false
                ),
                (
                    Access::Read,
                    Place::Absolute(vec![4, 0]),
                    Some(vec![4, 0]),
                    false
                ),
            ]
        );
    }

    fn item(
        id: u32,
        ident: &str,
        kind: ApiItemKindOwned,
        meta: Option<ww_self::MetaOwned>,
    ) -> ww_self::ApiItemOwned {
        ww_self::ApiItemOwned {
            id: UNib32(id),
            kind,
            multiplicity: ww_self::Multiplicity::Flat,
            since: None,
            ident: ident.to_owned(),
            docs: vec![],
            optional: None,
            meta,
            identity: None,
        }
    }

    fn slot() -> ApiItemKindOwned {
        ApiItemKindOwned::Mount {
            expects: None,
            presence_ty: ww_self::TypeOwned::OutOfLine {
                type_idx: UNib32(0),
            },
        }
    }

    fn bundle(trait_name: &str, items: Vec<ww_self::ApiItemOwned>) -> ApiBundleOwned {
        ApiBundleOwned {
            magic: ww_self::MAGIC,
            ww_self_version: ww_self::VERSION,
            root: ApiLevelOwned {
                docs: vec![],
                crate_idx: UNib32(0),
                trait_name: trait_name.to_owned(),
                items,
                compact_id: None,
                meta: None,
            },
            types: vec![],
            traits: vec![],
            ext_crates: vec![],
            root_omitted: None,
            wire: None,
            ext_wire: None,
            settings: None,
            moved_types: None,
            detail: None,
            short_name: None,
            bus: None,
        }
    }

    /// A bundle whose root has the slot `hub` (id 0).
    fn tv() -> ApiBundleOwned {
        bundle("Tv", vec![item(0, "hub", slot(), None)])
    }

    /// The API a hub backend serves: `add` (id 0) edits, `inner` (id 1) is a slot of its own.
    fn hub() -> ApiBundleOwned {
        let add = ApiItemKindOwned::Method {
            args: vec![],
            return_ty: None,
            errors: None,
        };
        let edits = ww_self::MetaOwned {
            effects: Effects::EDIT,
            ..Default::default()
        };
        bundle(
            "Hub",
            vec![
                item(0, "add", add, Some(edits)),
                item(1, "inner", slot(), None),
            ],
        )
    }

    fn steps<'a>(api: &'a ApiBundleOwned, path: &[u32]) -> Option<Vec<Step<'a>>> {
        walk(api, path, |_| None).items
    }

    fn idents_and_effects(steps: &[Step<'_>]) -> Vec<(String, Effects)> {
        steps
            .iter()
            .map(|s| (s.ident.to_owned(), s.effects))
            .collect()
    }

    /// A slot's `presence` is a read, its `api` a step with no effects; a path below `presence` or to an id the slot
    /// has not names nothing.
    #[test]
    fn mount_slot_steps() {
        let api = tv();
        let presence = steps(&api, &[0, mount::PRESENCE]).expect("presence is in the model");
        assert_eq!(
            idents_and_effects(&presence)[1..],
            [("presence".to_owned(), Effects::READ)]
        );
        let below = steps(&api, &[0, mount::API]).expect("api is a step");
        assert_eq!(
            idents_and_effects(&below)[1..],
            [("api".to_owned(), Effects::NONE)]
        );
        assert!(steps(&api, &[0, mount::PRESENCE, 1]).is_none());
        assert!(steps(&api, &[0, 2]).is_none());
    }

    /// Below a slot's `api` the steps are the mounted API's, with the effects its backend declares (SRV-79); without
    /// a learned API nothing is known of them, and the request still says it goes into the slot.
    #[test]
    fn steps_go_on_in_the_mounted_api() {
        let (tv, hub) = (tv(), hub());
        let slot = [0, mount::API];
        let below = [0, mount::API, 1, mount::API];
        let in_slot = |to: &[u32]| (to == slot).then_some(&hub);
        let found = |walked: &Walk<'_>| {
            let slots = walked.slots.iter();
            slots
                .map(|slot| (slot.at, slot.api.is_some()))
                .collect::<Vec<_>>()
        };
        let walked = walk(&tv, &[0, mount::API, 0], in_slot);
        assert_eq!(found(&walked), [(2, true)]);
        assert_eq!(
            idents_and_effects(&walked.items.expect("in the hub's model")),
            [
                ("hub".to_owned(), Effects::NONE),
                ("api".to_owned(), Effects::NONE),
                ("add".to_owned(), Effects::EDIT),
            ]
        );
        let unknown = walk(&tv, &[0, mount::API, 0], |_| None);
        assert_eq!(found(&unknown), [(2, false)]);
        assert!(unknown.items.is_none());
        // the API learned at another slot is not this one's
        let other = [3, mount::API];
        assert!(
            walk(&tv, &[0, mount::API, 0], |to| (to == other).then_some(&hub))
                .items
                .is_none()
        );
        // an id the hub hasn't names nothing
        assert!(walk(&tv, &[0, mount::API, 7], in_slot).items.is_none());
        // a slot of the mounted API: its own `api` is a step, below it is its own backend's
        let inner = walk(&tv, &below, in_slot);
        assert_eq!(inner.items.expect("the inner slot's api").len(), 4);
        let into_inner = [&below[..], &[0]].concat();
        let below_inner = walk(&tv, &into_inner, in_slot);
        assert!(below_inner.items.is_none());
        assert_eq!(found(&below_inner), [(2, true), (4, false)]);
        // and the walk goes on in that one's API when it is known (SRV-130)
        let both = walk(&tv, &into_inner, |to| {
            (to == slot || to == below).then_some(&hub)
        });
        assert_eq!(found(&both), [(2, true), (4, true)]);
        let items = idents_and_effects(&both.items.expect("in the inner API"));
        assert_eq!(items.last(), Some(&("add".to_owned(), Effects::EDIT)));
    }

    /// The hook sees a mounted call's effects and the slot it goes into, from the API the routes learned.
    #[test]
    fn the_hook_sees_into_a_mount() {
        let seen = Arc::new(Mutex::new(Vec::new()));
        let record = seen.clone();
        let auth = Authorization::new(
            from_fn(move |_: &CallContext, resource: &Resource<'_>| {
                let mount = resource
                    .mount
                    .map(|m| (m.api_path.to_vec(), m.api.is_some()));
                record.lock().expect("not poisoned").push((
                    resource.effects(),
                    resource.items.is_some(),
                    mount,
                ));
                if resource.effects().contains(Effects::EDIT) {
                    Err(Denied::new())
                } else {
                    Ok(())
                }
            }),
            Some(Arc::new(tv())),
        );
        let routes = MountRoutes::new(Arc::new(tv()));
        let call = CallContext::local();
        let read = RequestKindOwned::Read.in_mount(MountRoutes::learned_tag());
        let add = request(absolute(&[0, mount::API, 0]), read);
        // nothing learned yet: the hook sees the slot, and no items
        assert!(allows(auth.admits(&call, &add, Some(&routes))));
        routes.learned(&[0, mount::API], Arc::new(hub()));
        assert!(!allows(auth.admits(&call, &add, Some(&routes))));
        assert_eq!(
            *seen.lock().expect("not poisoned"),
            [
                (Effects::NONE, false, Some((vec![0, mount::API], false))),
                (Effects::EDIT, true, Some((vec![0, mount::API], true))),
            ]
        );
    }
}
