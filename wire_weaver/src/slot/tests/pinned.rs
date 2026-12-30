//! Requests of a view are for the API it handed out (SRV-129): with another one mounted, nothing of them runs.

use std::borrow::ToOwned;

use super::*;
use ww_version::{FullVersionOwned, VersionOwned};

/// A module whose API is named by a number; keeps the requests that reached it.
struct Module {
    hash: ApiHashPairOwned,
    served: Mutex<Vec<Vec<u32>>>,
}

impl Module {
    fn new(api: u8) -> Arc<Self> {
        Self::with_hash(vec![api; 8])
    }

    fn with_hash(hash: Vec<u8>) -> Arc<Self> {
        Arc::new(Module {
            hash: ApiHashPairOwned {
                no_docs: ApiHashOwned { hash },
                with_docs: ApiHashOwned { hash: vec![] },
            },
            served: Mutex::default(),
        })
    }

    fn served(&self) -> usize {
        self.served.lock().expect("not poisoned").len()
    }
}

impl ByPath for Module {
    fn api(&self) -> Option<Arc<ApiBundleOwned>> {
        None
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
    run(view.api(&CallContext::local())).expect("nobody denies it");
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
