//! A path into a mount slot, asked of the parent by path (SRV-129): the caller names the API it read the path from, and
//! the slot refuses the request once it has another. Nothing here runs on a wire: the slots are filled with fakes.

use mounts_api::{LocalTv, TvByPath};
use std::sync::{Arc, Mutex};
use wire_weaver::by_path::{ByPath, PathAnswer, PathOp};
use wire_weaver::call::{self, BoxFuture, ErrorKind, ItemStream};
use wire_weaver::slot::{MountBackend, MountCell, MountChanged, SlotView};
use wire_weaver::ww_api::mount::{MountNameOwned, MountPresenceOwned};
use wire_weaver::ww_version::{ApiHashOwned, ApiHashPairOwned, FullVersionOwned, VersionOwned};
use wire_weaver::{CallContext, ValidIndicesOwned};
use ww_keyed::KeyEvent;
use ww_self::ApiBundleOwned;

use super::{HUB_API, MUTE};

/// The id of the TV's `ext`.
const EXT: u32 = 1;

fn hash(api: u8) -> ApiHashPairOwned {
    let hash = ApiHashOwned { hash: vec![api; 8] };
    ApiHashPairOwned {
        no_docs: hash.clone(),
        with_docs: hash,
    }
}

/// The path of `rest` in the API of the extension at `index`.
fn ext(index: u32, rest: &[u32]) -> Vec<u32> {
    [&[EXT, index, ww_self::mount::API], rest].concat()
}

/// A TV with an array of slots that a program fills. It names no API in their views, as it can't know what a caller
/// read; its hub's is always the API 1.
#[derive(Default)]
struct Rack {
    slots: [Arc<MountCell>; 2],
    hub: Arc<MountCell>,
    muted: Arc<Mutex<u32>>,
}

impl LocalTv for Rack {
    async fn hub(&self, _: &CallContext) -> Result<SlotView<'_>, call::Error> {
        Ok(SlotView::new(self.hub.clone()).for_api(&hash(1)))
    }

    async fn ext(&self, _: &CallContext, index: u32) -> Result<SlotView<'_>, call::Error> {
        let slot = self.slots.get(index as usize);
        let slot = slot.ok_or_else(|| call::Error::unavailable("no such slot"))?;
        Ok(SlotView::new(slot.clone()))
    }

    async fn ext_valid_indices(&self, _: &CallContext) -> Result<ValidIndicesOwned, call::Error> {
        Err(call::Error::unimplemented("not asked here"))
    }

    async fn ext_index_of(
        &self,
        _: &CallContext,
        _: MountNameOwned,
    ) -> Result<Option<u32>, call::Error> {
        Ok(None)
    }

    async fn ext_key(&self, _: &CallContext, _: u32) -> Result<MountNameOwned, call::Error> {
        Err(call::Error::unimplemented("not asked here"))
    }

    async fn ext_keys(
        &self,
        _: &CallContext,
    ) -> Result<ItemStream<KeyEvent<u32, MountNameOwned>>, call::Error> {
        Err(call::Error::unimplemented("not asked here"))
    }

    async fn mute(&self, _: &CallContext) -> Result<(), call::Error> {
        *self.muted.lock().unwrap() += 1;
        Ok(())
    }
}

/// What fills a slot: `inner`, whose API is named by a number.
struct Mounted<B> {
    api: u8,
    inner: B,
}

impl<B: ByPath> ByPath for Mounted<B> {
    fn api(&self) -> Option<Arc<ApiBundleOwned>> {
        self.inner.api()
    }

    fn request<'a>(
        &'a self,
        cx: &'a CallContext,
        path: &'a [u32],
        op: PathOp,
    ) -> BoxFuture<'a, Result<PathAnswer, call::Error>> {
        self.inner.request(cx, path, op)
    }
}

impl<B: ByPath> MountBackend for Mounted<B> {
    fn presence(&self) -> MountPresenceOwned {
        MountPresenceOwned::Up {
            api: FullVersionOwned::new("mounted".into(), VersionOwned::new(0, 1, 0)),
            hash: hash(self.api),
            wire: None,
            load: None,
        }
    }

    fn presence_changes(&self) -> ItemStream<MountPresenceOwned> {
        Box::pin(futures_lite::stream::once(Ok(self.presence())))
    }
}

/// An API that keeps the paths of the requests that reach it.
#[derive(Clone, Default)]
struct Keeps(Arc<Mutex<Vec<Vec<u32>>>>);

impl Keeps {
    fn paths(&self) -> Vec<Vec<u32>> {
        self.0.lock().unwrap().clone()
    }
}

impl ByPath for Keeps {
    fn api(&self) -> Option<Arc<ApiBundleOwned>> {
        None
    }

    fn request<'a>(
        &'a self,
        _: &'a CallContext,
        path: &'a [u32],
        op: PathOp,
    ) -> BoxFuture<'a, Result<PathAnswer, call::Error>> {
        assert!(matches!(op, PathOp::Call(_)), "the layer is off: {op:?}");
        self.0.lock().unwrap().push(path.to_vec());
        Box::pin(std::future::ready(Ok(PathAnswer::Bytes(vec![]))))
    }
}

/// Fills `cell` with the API `api`; the requests that reach it.
fn fill(cell: &MountCell, api: u8) -> Keeps {
    let inner = Keeps::default();
    let kept = inner.clone();
    cell.mount(Arc::new(Mounted { api, inner }));
    kept
}

fn call() -> PathOp {
    PathOp::Call(vec![])
}

fn refused(answer: Result<PathAnswer, call::Error>) -> MountChanged {
    let error = answer.expect_err("the slot has another API");
    assert_eq!(error.kind(), ErrorKind::Unavailable);
    MountChanged::of(&error).expect("its cause").clone()
}

/// The paths of an extension's API reach it, and never the one that replaces it; the other extensions are apart.
#[tokio::test]
async fn an_array_of_slots_serves_the_named_api_only() {
    let rack = Rack::default();
    let slots = rack.slots.clone();
    let (first, second) = (fill(&slots[0], 1), fill(&slots[1], 2));
    let tv = TvByPath::new(rack);
    let cx = &CallContext::default();
    let (one, two) = (hash(1).no_docs, hash(2).no_docs);
    let to = |index, op| {
        let tv = &tv;
        async move { tv.request(cx, &ext(index, &[5]), op).await }
    };

    to(0, call().in_mount(&one)).await.unwrap();
    to(1, call().in_mount(&two)).await.unwrap();
    assert_eq!(first.paths(), [[5]]);
    assert_eq!(second.paths(), [[5]]);

    // the first API's paths with the second one in the slot
    let next = fill(&slots[0], 2);
    let changed = refused(to(0, call().in_mount(&one)).await);
    assert_eq!(
        changed,
        MountChanged::new(Some(one.clone()), Some(two.clone()))
    );
    // and with nobody saying whose they are
    let unnamed = refused(to(0, call()).await);
    assert_eq!(unnamed, MountChanged::new(None, Some(two.clone())));
    assert!(next.paths().is_empty());
    to(0, call().in_mount(&two)).await.unwrap();
    assert_eq!(next.paths(), [[5]]);
}

/// A view tells the hash to keep beside the paths.
#[tokio::test]
async fn a_view_tells_which_api_it_is_for() {
    let rack = Rack::default();
    fill(&rack.slots[0], 1);
    let cx = &CallContext::default();
    let view = rack.ext(cx, 0).await.unwrap();
    assert_eq!(view.api_hash_named(), None);
    let named = view.for_api(&hash(1)).api_hash_named();
    assert_eq!(named, Some(hash(1).no_docs));
    let empty = ApiHashOwned { hash: vec![] };
    let view = rack.ext(cx, 0).await.unwrap().for_api_hash(empty);
    assert_eq!(view.api_hash_named(), None);
}

/// A parent whose slot always takes one API names it itself, and its callers' paths need no layer.
#[tokio::test]
async fn a_parent_with_fixed_paths_names_the_api_itself() {
    let rack = Rack::default();
    let hub = rack.hub.clone();
    let served = fill(&hub, 1);
    let tv = TvByPath::new(rack);
    let cx = &CallContext::default();
    let path = [HUB_API.as_slice(), &[5]].concat();
    tv.request(cx, &path, call()).await.unwrap();
    assert_eq!(served.paths(), [[5]]);

    let other = fill(&hub, 2);
    let changed = refused(tv.request(cx, &path, call()).await);
    let (one, two) = (hash(1).no_docs, hash(2).no_docs);
    assert_eq!(changed, MountChanged::new(Some(one), Some(two.clone())));
    // what the caller names goes before what the parent does
    let named = call().in_mount(&two);
    tv.request(cx, &path, named).await.unwrap();
    assert_eq!(other.paths(), [[5]]);
}

/// Two slots, one in the other: each takes its own layer off and compares its own API.
#[tokio::test]
async fn nested_slots_take_a_layer_each() {
    let inner = Rack::default();
    let inside = inner.slots.clone();
    let served = fill(&inside[1], 2);
    let muted = inner.muted.clone();
    let outer = Rack::default();
    let slot = outer.slots[0].clone();
    let rack = Arc::new(Mounted {
        api: 1,
        inner: TvByPath::new(inner),
    });
    slot.mount(rack);
    let tv = TvByPath::new(outer);
    let cx = &CallContext::default();
    let path = &ext(0, &ext(1, &[5]));
    let (one, two) = (hash(1).no_docs, hash(2).no_docs);

    let both = || call().in_mount(&two).in_mount(&one);
    tv.request(cx, path, both()).await.unwrap();
    assert_eq!(served.paths(), [[5]]);
    // an item of the API between them takes the outer layer alone
    let mute = &ext(0, &[MUTE]);
    let named = call().in_mount(&one);
    tv.request(cx, mute, named).await.unwrap();
    assert_eq!(*muted.lock().unwrap(), 1);

    // without the inner slot's layer that slot refuses
    let outer_only = tv.request(cx, path, call().in_mount(&one)).await;
    assert_eq!(
        refused(outer_only),
        MountChanged::new(None, Some(two.clone()))
    );
    // in the wrong order the outer one does
    let swapped = tv
        .request(cx, path, call().in_mount(&one).in_mount(&two))
        .await;
    assert_eq!(
        refused(swapped),
        MountChanged::new(Some(two.clone()), Some(one.clone()))
    );
    let next = fill(&inside[1], 3);
    let changed = refused(tv.request(cx, path, both()).await);
    assert_eq!(changed, MountChanged::new(Some(two), Some(hash(3).no_docs)));
    assert_eq!(served.paths().len(), 1);
    assert!(next.paths().is_empty());
}

/// A layer for a slot at a path that goes into none: nothing runs.
#[tokio::test]
async fn a_layer_without_a_slot_runs_nothing() {
    let rack = Rack::default();
    let muted = rack.muted.clone();
    let tv = TvByPath::new(rack);
    let cx = &CallContext::default();
    let named = call().in_mount(&hash(1).no_docs);
    let answer = tv.request(cx, &[MUTE], named).await;
    assert_eq!(answer.unwrap_err().kind(), ErrorKind::Unimplemented);
    // nor is it a read of the array's indices, or of a slot's presence
    for path in [vec![EXT], vec![EXT, 0, ww_self::mount::PRESENCE]] {
        let named = PathOp::Read.in_mount(&hash(1).no_docs);
        assert!(tv.request(cx, &path, named).await.is_err());
    }
    assert_eq!(*muted.lock().unwrap(), 0);
}
