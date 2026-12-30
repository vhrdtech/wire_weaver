//! Requests of a view are for the API it handed out (SRV-129): with another one mounted, nothing of them runs.

use std::borrow::ToOwned;

use super::*;
use crate::prelude::UNib32;
use ww_self::ApiLevelOwned;
use ww_version::{FullVersionOwned, VersionOwned};

/// A module whose API is named by a number; keeps the requests that reached it.
struct Module {
    hash: ApiHashPairOwned,
    model: Option<Arc<ApiBundleOwned>>,
    served: Mutex<Vec<Vec<u32>>>,
}

impl Module {
    fn new(api: u8) -> Arc<Self> {
        Self::with_hash(vec![api; 8])
    }

    fn with_hash(hash: Vec<u8>) -> Arc<Self> {
        Arc::new(Self::build(hash, Some(Arc::new(model()))))
    }

    /// A module that doesn't tell its model.
    fn without_model(api: u8) -> Arc<Self> {
        Arc::new(Self::build(vec![api; 8], None))
    }

    fn build(hash: Vec<u8>, model: Option<Arc<ApiBundleOwned>>) -> Self {
        Module {
            hash: ApiHashPairOwned {
                no_docs: ApiHashOwned { hash },
                with_docs: ApiHashOwned { hash: vec![] },
            },
            model,
            served: Mutex::default(),
        }
    }

    fn served(&self) -> usize {
        self.served.lock().expect("not poisoned").len()
    }
}

/// The model of an API without items.
fn model() -> ApiBundleOwned {
    ApiBundleOwned {
        magic: ww_self::MAGIC,
        ww_self_version: ww_self::VERSION,
        root: ApiLevelOwned {
            docs: vec![],
            crate_idx: UNib32(0),
            trait_name: "Module".to_owned(),
            items: vec![],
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

impl ByPath for Module {
    fn api(&self) -> Option<Arc<ApiBundleOwned>> {
        self.model.clone()
    }

    fn request<'a>(
        &'a self,
        _cx: &'a CallContext,
        path: &'a [u32],
        _op: PathOp,
    ) -> BoxFuture<'a, Result<PathAnswer, Error>> {
        Box::pin(async move {
            let mut served = self.served.lock().expect("not poisoned");
            served.push(path.to_vec());
            Ok(PathAnswer::Bytes(Vec::new()))
        })
    }
}

impl MountBackend for Module {
    fn presence(&self) -> MountPresenceOwned {
        MountPresenceOwned::Up {
            api: FullVersionOwned::new("module".to_owned(), VersionOwned::new(0, 1, 0)),
            hash: self.hash.clone(),
            wire: None,
            load: None,
        }
    }

    fn presence_changes(&self) -> ItemStream<MountPresenceOwned> {
        Box::pin(Items(vec![Ok(self.presence())].into_iter()))
    }
}

/// One of each request.
fn every_op() -> Vec<PathOp> {
    vec![
        PathOp::Call(vec![1]),
        PathOp::Read,
        PathOp::Write(vec![1]),
        PathOp::Open(Vec::new()),
        PathOp::Resume(Cursor { session: 1, pos: 0 }),
        PathOp::Sink(Box::pin(NoItems)),
        PathOp::Observe(Vec::new()),
    ]
}

/// A sink's items: none.
struct NoItems;

impl futures_core::Stream for NoItems {
    type Item = Vec<u8>;

    fn poll_next(self: Pin<&mut Self>, _cx: &mut Context<'_>) -> Poll<Option<Vec<u8>>> {
        Poll::Ready(None)
    }
}

/// A cell with `module`, and a view of it that read the module's API.
fn learned(module: &Arc<Module>) -> (Arc<MountCell>, SlotView<'static>) {
    let cell = Arc::new(MountCell::new());
    cell.mount(module.clone());
    let view = SlotView::new(cell.clone());
    run(view.api(&CallContext::local())).expect("nobody denies it");
    (cell, view)
}

fn write(view: &SlotView<'_>) -> Result<(), Error> {
    let written = run(view.write(&CallContext::local(), &[0], vec![1]))?;
    assert_eq!(written, Written::Done);
    Ok(())
}

fn refused<T: fmt::Debug>(answer: Result<T, Error>) -> MountChanged {
    let error = answer.expect_err("the request is for another API");
    assert_eq!(error.kind(), ErrorKind::Unavailable);
    MountChanged::of(&error).expect("its cause").clone()
}

#[test]
fn a_request_for_the_api_before_never_reaches_the_new_one() {
    let (old, new) = (Module::new(1), Module::new(2));
    let (cell, view) = learned(&old);
    write(&view).expect("the API it read");
    cell.mount(new.clone());
    for op in every_op() {
        let answer = run(view.request(&CallContext::local(), &[0], op));
        let changed = MountChanged::new(
            Some(old.hash.no_docs.clone()),
            Some(new.hash.no_docs.clone()),
        );
        assert_eq!(refused(answer), changed);
    }
    assert_eq!((old.served(), new.served()), (1, 0));

    run(view.api(&CallContext::local())).expect("nobody denies it");
    write(&view).expect("the API it read again");
    assert_eq!((old.served(), new.served()), (1, 1));
}

#[test]
fn the_same_api_mounted_again_serves_the_view() {
    let again = Module::new(1);
    let (cell, view) = learned(&Module::new(1));
    cell.mount(again.clone());
    write(&view).expect("the same API");
    assert_eq!(again.served(), 1);
}

#[test]
fn an_empty_slot_keeps_what_the_view_is_for() {
    let new = Module::new(2);
    let (cell, view) = learned(&Module::new(1));
    cell.unmount();
    let empty = write(&view).expect_err("nothing is mounted");
    assert_eq!(empty.kind(), ErrorKind::Unavailable);
    assert_eq!(MountChanged::of(&empty), None);
    let api = run(view.api(&CallContext::local())).expect("nobody denies it");
    assert!(api.is_none());
    cell.mount(new.clone());
    refused(write(&view));
    assert_eq!(new.served(), 0);
}

#[test]
fn an_api_without_a_hash_serves_a_view_that_asked_for_it() {
    let unnamed = Module::with_hash(Vec::new());
    let (cell, view) = learned(&Module::new(1));
    cell.mount(unnamed.clone());
    let changed = refused(write(&view));
    assert_eq!(changed.now, None);
    run(view.api(&CallContext::local())).expect("nobody denies it");
    write(&view).expect("it asked what is mounted");
    assert_eq!(unnamed.served(), 1);
}

#[test]
fn a_view_that_named_no_api_follows_the_slot() {
    let (old, new) = (Module::new(1), Module::new(2));
    let cell = Arc::new(MountCell::new());
    let view = SlotView::new(cell.clone());
    cell.mount(old.clone());
    write(&view).expect("whatever is mounted");
    cell.mount(new.clone());
    write(&view).expect("whatever is mounted");
    assert_eq!((old.served(), new.served()), (1, 1));

    // the same view for the first module's API
    refused(write(&view.for_api(&old.hash)));
    assert_eq!(new.served(), 1);
}

#[test]
fn a_clone_vouches_for_its_own_paths_only() {
    let new = Module::new(2);
    let (cell, view) = learned(&Module::new(1));
    let other = view.clone();
    cell.mount(new.clone());
    run(other.api(&CallContext::local())).expect("nobody denies it");
    write(&other).expect("it read the new API");
    refused(write(&view));
    assert_eq!(new.served(), 1);
}

#[test]
fn a_changed_api_is_refused_before_the_hook() {
    let asked = Mutex::new(0);
    let hook = from_fn(|_: &CallContext, _: &Resource<'_>| {
        *asked.lock().expect("not poisoned") += 1;
        Ok::<(), Denied>(())
    });
    let new = Module::new(2);
    let (cell, view) = learned(&Module::new(1));
    let view = view.__gated(&hook, Vec::new());
    cell.mount(new.clone());
    for op in every_op() {
        refused(run(view.request(&CallContext::local(), &[0], op)));
    }
    assert_eq!(*asked.lock().expect("not poisoned"), 0);
    assert_eq!(new.served(), 0);
}

/// The hook allows what it was asked about: a module mounted while it decides serves nothing of it, also for a view
/// that named no API.
#[test]
fn an_api_mounted_while_the_hook_decides_serves_nothing() {
    for op in every_op() {
        let (old, new) = (Module::new(1), Module::new(2));
        let cell = Arc::new(MountCell::new());
        cell.mount(old.clone());
        let hook = from_fn(|_: &CallContext, _: &Resource<'_>| {
            cell.mount(new.clone());
            Ok::<(), Denied>(())
        });
        let view = SlotView::new(cell.clone()).__gated(&hook, Vec::new());
        refused(run(view.request(&CallContext::local(), &[0], op)));
        assert_eq!((old.served(), new.served()), (0, 0));
    }
}

/// `api` that hands out no model gives the caller no paths: the ones it keeps are still of the API before.
#[test]
fn a_module_without_a_model_leaves_the_view_as_it_was() {
    let new = Module::without_model(2);
    let (cell, view) = learned(&Module::new(1));
    cell.mount(new.clone());
    let api = run(view.api(&CallContext::local())).expect("nobody denies it");
    assert!(api.is_none());
    let changed = refused(write(&view));
    assert_eq!(changed.now, Some(new.hash.no_docs.clone()));
    assert_eq!(new.served(), 0);
}

/// A slot whose module comes while it is asked for its model: no hash before, a model and a hash after.
struct Arrives {
    module: Arc<Module>,
    is_there: Mutex<bool>,
}

impl ByPath for Arrives {
    fn api(&self) -> Option<Arc<ApiBundleOwned>> {
        *self.is_there.lock().expect("not poisoned") = true;
        self.module.api()
    }

    fn request<'a>(
        &'a self,
        cx: &'a CallContext,
        path: &'a [u32],
        op: PathOp,
    ) -> BoxFuture<'a, Result<PathAnswer, Error>> {
        self.module.request(cx, path, op)
    }
}

impl MountBackend for Arrives {
    fn presence(&self) -> MountPresenceOwned {
        match *self.is_there.lock().expect("not poisoned") {
            true => self.module.presence(),
            false => MountPresenceOwned::Absent,
        }
    }

    fn presence_changes(&self) -> ItemStream<MountPresenceOwned> {
        self.module.presence_changes()
    }
}

/// The view never hands out a model without knowing which API it is of.
#[test]
fn a_model_that_came_after_the_question_is_not_handed_out() {
    let slot = Arc::new(Arrives {
        module: Module::new(1),
        is_there: Mutex::new(false),
    });
    let view = SlotView::new(slot);
    let ask = || run(view.api(&CallContext::local())).expect("nobody denies it");
    assert!(ask().is_none(), "nothing was mounted when it was asked");
    assert!(ask().is_some());
    assert_eq!(*view.built_for(), Some(ApiHashOwned { hash: vec![1; 8] }));
}

/// What the hook allowed was for an empty slot, or for an API that no hash tells from another: a module mounted while
/// it decides serves nothing of it, with a hash or without.
#[test]
fn a_module_mounted_while_the_hook_decides_serves_nothing_of_an_unnamed_api() {
    let unnamed = || Module::with_hash(Vec::new());
    for op in 0..every_op().len() {
        for old in [None, Some(unnamed())] {
            for new in [Module::new(2), unnamed()] {
                let cell = Arc::new(MountCell::new());
                if let Some(old) = &old {
                    cell.mount(old.clone());
                }
                let hook = from_fn(|_: &CallContext, _: &Resource<'_>| {
                    cell.mount(new.clone());
                    Ok::<(), Denied>(())
                });
                let view = SlotView::new(cell.clone()).__gated(&hook, Vec::new());
                let op = every_op().swap_remove(op);
                let changed = refused(run(view.request(&CallContext::local(), &[0], op)));
                assert_eq!(changed, MountChanged::new(None, new.api_hash()));
                let served_before = old.as_ref().map_or(0, |old| old.served());
                assert_eq!((served_before, new.served()), (0, 0));
            }
        }
    }
}

/// Behind a hook a slot that nothing changes answers as before: an API without a hash serves, an empty slot is empty.
#[test]
fn an_unnamed_api_serves_behind_a_hook() {
    let hook = from_fn(|_: &CallContext, _: &Resource<'_>| Ok::<(), Denied>(()));
    let unnamed = Module::with_hash(Vec::new());
    let inner = Arc::new(MountCell::new());
    let cell = Arc::new(MountCell::new());
    // a cell in the cell passes requests on in turn
    cell.mount(inner.clone());
    let view = SlotView::new(cell).__gated(&hook, Vec::new());
    let empty = write(&view).expect_err("nothing is mounted");
    assert_eq!(empty.kind(), ErrorKind::Unavailable);
    assert_eq!(MountChanged::of(&empty), None);
    inner.mount(unnamed.clone());
    write(&view).expect("the module it asked the hook about");
    assert_eq!(unnamed.served(), 1);
}
