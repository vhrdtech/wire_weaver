//! Mount slots in process (CLT-87): what a local trait's `<slot>(cx)` hands out for a `mount!` or `mounts!` slot
//! (SRV-76), a [SlotView] of the slot's [MountBackend].
//!
//! The backend is whatever fills the slot: a client of a device, a local implementation, nothing. Its API is known
//! only at run time, so a view reaches it by path ([crate::by_path]), reads its presence and its model. Behind
//! [Authorized](crate::authorize::Authorized) the view asks the hook before each of them, with the path and items a
//! server's hook sees for the same request (SRV-79): below the slot's `api`, the mounted API's items with the
//! effects its backend declares, and [Resource::mount](crate::authorize::Resource::mount) set.

use core::pin::Pin;
use core::task::{Context, Poll};
use std::fmt;
use std::sync::{Arc, Mutex};
use std::vec::Vec;

use futures_channel::mpsc::{UnboundedReceiver, UnboundedSender};

use ww_api::mount::MountPresenceOwned;
use ww_self::{ApiBundleOwned, Effects, mount};

use crate::CallContext;
use crate::authorize::{
    Access, Authorize, Denied, Mounted, Payload, PayloadKind, Place, Resource, Step, Verdict,
    check_items, walk,
};
use crate::by_path::{ByPath, PathAnswer, PathOp, Written, sink_payload_kind};
use crate::call::{BoxFuture, Error, ItemSource, ItemStream};
use crate::observe::{Observation, ObserveProperty};
use crate::stream::{Cursor, Positioned};

/// What fills a mount slot: an API reached by path ([ByPath]) that says whether it is there.
pub trait MountBackend: ByPath {
    /// Whether a backend is mounted, and which API it serves.
    fn presence(&self) -> MountPresenceOwned;

    /// The presence now, then each change, until the backend is dropped.
    fn presence_changes(&self) -> ItemStream<MountPresenceOwned>;
}

impl<B: MountBackend + ?Sized> MountBackend for Arc<B> {
    fn presence(&self) -> MountPresenceOwned {
        (**self).presence()
    }

    fn presence_changes(&self) -> ItemStream<MountPresenceOwned> {
        (**self).presence_changes()
    }
}

/// One hook a view asks: the [Authorized](crate::authorize::Authorized) wrapper that handed it out.
#[derive(Clone)]
struct Gate<'a> {
    hook: &'a (dyn Authorize + Sync + 'a),
    /// The items from the hook's root to the slot, the slot's element index included.
    at: Vec<Step<'static>>,
}

/// What a view's request does below the slot, for the hook.
enum Below<'p> {
    /// Reads the slot's `presence`.
    Presence,
    /// Observes the slot's level.
    Slot,
    /// Introspects the slot's `api`.
    Api,
    /// A request at `path` in the mounted API, described by `api`, with its payload.
    Request(
        &'p [u32],
        Option<&'p ApiBundleOwned>,
        Option<(PayloadKind, &'p [u8])>,
    ),
}

impl Gate<'_> {
    /// The hook's verdict on `access` below the slot, with the path, items and mount a server builds for the same
    /// request (`wire_weaver_server`'s check through `walk`).
    fn check(&self, cx: &CallContext, access: Access, below: &Below<'_>) -> Verdict {
        let mut path = self
            .at
            .iter()
            .flat_map(|step| core::iter::once(step.id).chain(step.index))
            .collect::<Vec<_>>();
        let mut items: Option<Vec<Step<'_>>> = Some(self.at.clone());
        let fixed = |op: u32, effects: Effects| {
            Step::new(
                mount::item_name(op).unwrap_or_default(),
                op,
                None,
                effects,
                None,
            )
        };
        let mut api_at = None;
        match below {
            Below::Slot => {}
            Below::Presence => {
                path.push(mount::PRESENCE);
                if let Some(items) = items.as_mut() {
                    items.push(fixed(mount::PRESENCE, Effects::READ));
                }
            }
            Below::Api => {
                path.push(mount::API);
                if let Some(items) = items.as_mut() {
                    items.push(fixed(mount::API, Effects::NONE));
                }
            }
            Below::Request(below, api, _) => {
                path.push(mount::API);
                api_at = Some(path.len());
                path.extend_from_slice(below);
                let inner = api.and_then(|api| walk(api, below, None).items);
                items = match (items, inner) {
                    (Some(mut items), Some(inner)) => {
                        items.push(fixed(mount::API, Effects::NONE));
                        items.extend(inner);
                        Some(items)
                    }
                    _ => None,
                };
            }
        }
        let place = Place::Absolute(path);
        let Place::Absolute(path) = &place else {
            unreachable!("built absolute above")
        };
        let mounted = match (api_at, below) {
            (Some(at), Below::Request(_, api, _)) => Some(Mounted::new(&path[..at], *api)),
            _ => None,
        };
        let payload = match below {
            Below::Request(_, _, payload) => {
                payload.map(|(kind, bytes)| Payload::wire(kind, bytes))
            }
            _ => None,
        };
        self.hook.check(
            cx,
            &Resource::new(access, &place, Some(path), false, items.as_deref(), None)
                .with_mount(mounted)
                .with_payload(payload),
        )
    }
}

/// A mount slot as a local trait hands it out (CLT-87), the in-process counterpart of the client's `MountView`
/// (CLT-84): its presence, the mounted API's model and requests by path in that API.
///
/// Handed out by [Authorized](crate::authorize::Authorized), every function asks its hook first, as a server's hook
/// is asked for the same request; denied, it answers [ErrorKind::Denied](crate::call::ErrorKind::Denied). Getting
/// the view asks nothing.
#[derive(Clone)]
pub struct SlotView<'a> {
    backend: Arc<dyn MountBackend>,
    gates: Vec<Gate<'a>>,
}

impl fmt::Debug for SlotView<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("SlotView")
            .field("presence", &self.backend.presence())
            .field("gates", &self.gates.len())
            .finish_non_exhaustive()
    }
}

impl SlotView<'static> {
    /// The view of a slot filled by `backend`.
    pub fn new(backend: Arc<dyn MountBackend>) -> Self {
        SlotView {
            backend,
            gates: Vec::new(),
        }
    }
}

impl<'a> SlotView<'a> {
    /// The backend, unchecked.
    pub fn backend(&self) -> &Arc<dyn MountBackend> {
        &self.backend
    }

    /// The same view, asking `hook` first, which sees the slot at the end of `at`. Generated code calls it.
    #[doc(hidden)]
    #[must_use]
    pub fn __gated<'h>(
        self,
        hook: &'h (dyn Authorize + Sync + 'h),
        at: Vec<Step<'static>>,
    ) -> SlotView<'h>
    where
        'a: 'h,
    {
        let mut gates = self.gates;
        gates.push(Gate { hook, at });
        SlotView {
            backend: self.backend,
            gates,
        }
    }

    /// Asks every hook, the outermost first as a call passes it first; the context the request runs with, for the
    /// principal a hook named (SRV-95), which the hooks after it see too.
    async fn ask(
        &self,
        cx: &CallContext,
        access: Access,
        below: Below<'_>,
    ) -> Result<CallContext, Error> {
        Ok(self.ask_hooks(cx, access, &below).await?)
    }

    /// [Self::ask], refused with the hook's [Denied].
    async fn ask_hooks(
        &self,
        cx: &CallContext,
        access: Access,
        below: &Below<'_>,
    ) -> Result<CallContext, Denied> {
        let mut cx = *cx;
        for gate in self.gates.iter().rev() {
            if let Some(principal) = gate.check(&cx, access, below).resolve().await? {
                cx = cx.with_principal(principal);
            }
        }
        Ok(cx)
    }

    /// Whether a backend is mounted, and which API it serves: a read of the slot's `presence`.
    ///
    /// # Errors
    ///
    /// `Denied` by a hook.
    pub async fn presence(&self, cx: &CallContext) -> Result<MountPresenceOwned, Error> {
        self.ask(cx, Access::Read, Below::Presence).await?;
        Ok(self.backend.presence())
    }

    /// The presence now, then each change: observing the slot's level.
    ///
    /// # Errors
    ///
    /// `Denied` by a hook.
    pub async fn presence_changes(
        &self,
        cx: &CallContext,
    ) -> Result<ItemStream<MountPresenceOwned>, Error> {
        self.ask(cx, Access::Observe, Below::Slot).await?;
        Ok(self.backend.presence_changes())
    }

    /// The mounted API's model, with the effects its backend declares; `None` while nothing is mounted or its model
    /// isn't known: introspection of the slot's `api`.
    ///
    /// # Errors
    ///
    /// `Denied` by a hook.
    pub async fn api(&self, cx: &CallContext) -> Result<Option<Arc<ApiBundleOwned>>, Error> {
        self.ask(cx, Access::Introspect, Below::Api).await?;
        Ok(self.backend.api())
    }

    /// Does `op` at `path` in the mounted API. A hook sees the mounted API's items with their effects when its
    /// model is known, and no items otherwise. A sink's items are asked one by one, each as the write a server
    /// sees, after its open: a denied one is dropped, and the first denial is the answer once the sink closed.
    /// An observe is asked as observing the level, then as the read of each of its properties: one denial denies it.
    ///
    /// # Errors
    ///
    /// `Denied` by a hook, `Unavailable` while nothing is mounted, and whatever the backend answers.
    pub async fn request(
        &self,
        cx: &CallContext,
        path: &[u32],
        op: PathOp,
    ) -> Result<PathAnswer, Error> {
        if self.gates.is_empty() {
            return self.backend.request(cx, path, op).await;
        }
        let api = self.backend.api();
        let below = Below::Request(path, api.as_deref(), op.payload());
        let mut cx = self.ask(cx, op.access(), below).await?;
        if let PathOp::Observe(properties) = &op {
            let mut path = path.to_vec();
            for property in properties {
                path.push(property.index);
                let below = Below::Request(&path, api.as_deref(), None);
                cx = self.ask(&cx, Access::Read, below).await?;
                path.pop();
            }
        }
        let PathOp::Sink(items) = op else {
            return self.backend.request(&cx, path, op).await;
        };
        let api = api.as_deref();
        let kind = sink_payload_kind(api, path);
        let cx = &cx;
        let ask = |item: Vec<u8>| async move {
            let below = Below::Request(path, api, Some((kind, &item)));
            let allowed = self.ask_hooks(cx, Access::Write, &below).await.map(drop);
            (item, allowed)
        };
        check_items(ask, items, |checked| {
            self.backend
                .request(cx, path, PathOp::Sink(Box::pin(checked)))
        })
        .await
    }

    /// Calls the method at `path` with the bytes of its arguments, answers the bytes of its return value.
    ///
    /// # Errors
    ///
    /// As [Self::request].
    pub async fn call(
        &self,
        cx: &CallContext,
        path: &[u32],
        args: Vec<u8>,
    ) -> Result<Vec<u8>, Error> {
        self.request(cx, path, PathOp::Call(args))
            .await?
            .into_bytes()
    }

    /// Reads the property at `path`, answers the bytes of its value.
    ///
    /// # Errors
    ///
    /// As [Self::request].
    pub async fn read(&self, cx: &CallContext, path: &[u32]) -> Result<Vec<u8>, Error> {
        self.request(cx, path, PathOp::Read).await?.into_bytes()
    }

    /// Writes the bytes of a value to the property at `path`: done, or refused with the property's own error.
    ///
    /// # Errors
    ///
    /// As [Self::request].
    pub async fn write(
        &self,
        cx: &CallContext,
        path: &[u32],
        value: Vec<u8>,
    ) -> Result<Written, Error> {
        self.request(cx, path, PathOp::Write(value))
            .await?
            .into_written()
    }

    /// Opens the stream at `path` with the bytes of its arguments: the bytes of its stream function's result with its
    /// items' when it opened (with their positions for a counted or reliable stream), the result's alone when it
    /// didn't.
    ///
    /// # Errors
    ///
    /// As [Self::request].
    pub async fn open(
        &self,
        cx: &CallContext,
        path: &[u32],
        args: Vec<u8>,
    ) -> Result<PathAnswer, Error> {
        self.request(cx, path, PathOp::Open(args)).await
    }

    /// Continues the counted or reliable stream at `path` from `cursor` (CLT-88): its items with their positions, the
    /// session first.
    ///
    /// # Errors
    ///
    /// As [Self::request].
    pub async fn resume(
        &self,
        cx: &CallContext,
        path: &[u32],
        cursor: Cursor,
    ) -> Result<ItemStream<Positioned<Vec<u8>>>, Error> {
        self.request(cx, path, PathOp::Resume(cursor))
            .await?
            .into_positioned()
    }

    /// Observes `properties` of the trait level at `level` (the root: an empty path) in the mounted API, which
    /// [observable](crate::by_path::observable) lists.
    ///
    /// # Errors
    ///
    /// As [Self::request]; `Denied` when a hook denies observing the level or the read of one of the properties.
    pub async fn observe(
        &self,
        cx: &CallContext,
        level: &[u32],
        properties: Vec<ObserveProperty>,
    ) -> Result<Observation, Error> {
        self.request(cx, level, PathOp::Observe(properties))
            .await?
            .into_observation()
    }

    /// Writes `items`, each as its bytes, to the sink at `path`, and returns once the sink closed.
    ///
    /// # Errors
    ///
    /// As [Self::request]; `Denied` when a hook denied one of the items, which was dropped.
    pub async fn sink(
        &self,
        cx: &CallContext,
        path: &[u32],
        items: ItemSource<Vec<u8>>,
    ) -> Result<(), Error> {
        self.request(cx, path, PathOp::Sink(items))
            .await?
            .into_bytes()?;
        Ok(())
    }
}

/// A mount slot's backend a program fills and empties at run time: [Self::mount] puts a backend in, [Self::unmount]
/// takes it out. Empty, its presence is `Absent` and requests fail with
/// [ErrorKind::Unavailable](crate::call::ErrorKind::Unavailable); [MountBackend::presence_changes] follows the
/// backend in it, `Absent` while there is none.
#[derive(Default)]
pub struct MountCell {
    state: Mutex<CellState>,
}

#[derive(Default)]
struct CellState {
    backend: Option<Arc<dyn MountBackend>>,
    /// Streams of [MountBackend::presence_changes], sent each new backend; dropped streams' senders go when
    /// one opens and on each new backend.
    watchers: Vec<UnboundedSender<Option<Arc<dyn MountBackend>>>>,
}

impl MountCell {
    /// An empty slot.
    pub fn new() -> Self {
        Self::default()
    }

    /// Puts `backend` in the slot, in place of what was there.
    pub fn mount(&self, backend: Arc<dyn MountBackend>) {
        self.set(Some(backend));
    }

    /// Takes the backend out of the slot.
    pub fn unmount(&self) {
        self.set(None);
    }

    /// The backend in the slot, `None` while it is empty.
    pub fn backend(&self) -> Option<Arc<dyn MountBackend>> {
        self.lock().backend.clone()
    }

    fn set(&self, backend: Option<Arc<dyn MountBackend>>) {
        let mut state = self.lock();
        state
            .watchers
            .retain(|watcher| watcher.unbounded_send(backend.clone()).is_ok());
        state.backend = backend;
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, CellState> {
        // the state holds no invariant a panic could break
        self.state.lock().unwrap_or_else(|e| e.into_inner())
    }
}

impl fmt::Debug for MountCell {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("MountCell")
            .field("presence", &self.presence())
            .finish_non_exhaustive()
    }
}

impl ByPath for MountCell {
    fn api(&self) -> Option<Arc<ApiBundleOwned>> {
        self.backend()?.api()
    }

    fn request<'a>(
        &'a self,
        cx: &'a CallContext,
        path: &'a [u32],
        op: PathOp,
    ) -> BoxFuture<'a, Result<PathAnswer, Error>> {
        match self.backend() {
            Some(backend) => Box::pin(async move { backend.request(cx, path, op).await }),
            None => Box::pin(core::future::ready(Err(Error::unavailable(
                "nothing is mounted in the slot",
            )))),
        }
    }
}

impl MountBackend for MountCell {
    fn presence(&self) -> MountPresenceOwned {
        match self.backend() {
            Some(backend) => backend.presence(),
            None => MountPresenceOwned::Absent,
        }
    }

    fn presence_changes(&self) -> ItemStream<MountPresenceOwned> {
        let (tx, changed) = futures_channel::mpsc::unbounded();
        let mut state = self.lock();
        // a sender keeps the last waker of its stream, and with it the task that read it (SRV-114)
        state.watchers.retain(|watcher| !watcher.is_closed());
        state.watchers.push(tx);
        Box::pin(CellChanges {
            changed,
            inner: Some(Inner::Now(state.backend.clone())),
        })
    }
}

/// [MountBackend::presence_changes] of a [MountCell].
struct CellChanges {
    /// The cell's backend after each change; ends when the cell is dropped.
    changed: UnboundedReceiver<Option<Arc<dyn MountBackend>>>,
    /// `None` after the backend's changes ended, until the cell changes.
    inner: Option<Inner>,
}

enum Inner {
    /// The backend to follow from now on: `None` gives `Absent`.
    Now(Option<Arc<dyn MountBackend>>),
    /// The presence changes of the backend in the cell.
    Following(ItemStream<MountPresenceOwned>),
}

impl futures_core::Stream for CellChanges {
    type Item = Result<MountPresenceOwned, Error>;

    fn poll_next(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Option<Self::Item>> {
        let this = &mut *self;
        loop {
            match Pin::new(&mut this.changed).poll_next(cx) {
                Poll::Ready(Some(backend)) => {
                    this.inner = Some(Inner::Now(backend));
                    continue;
                }
                Poll::Ready(None) => return Poll::Ready(None),
                Poll::Pending => {}
            }
            match this.inner.take() {
                // `changed` wakes this task on the cell's next change
                None => return Poll::Pending,
                Some(Inner::Now(None)) => {
                    return Poll::Ready(Some(Ok(MountPresenceOwned::Absent)));
                }
                Some(Inner::Now(Some(backend))) => {
                    this.inner = Some(Inner::Following(backend.presence_changes()));
                }
                Some(Inner::Following(mut changes)) => {
                    let next = changes.as_mut().poll_next(cx);
                    this.inner = Some(Inner::Following(changes));
                    match next {
                        Poll::Ready(Some(item)) => return Poll::Ready(Some(item)),
                        // the backend's changes ended: wait for the cell to change
                        Poll::Ready(None) => this.inner = None,
                        Poll::Pending => {}
                    }
                    return Poll::Pending;
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use std::boxed::Box;
    use std::vec;

    use super::*;
    use crate::authorize::from_fn;
    use crate::call::{ErrorKind, next_item};

    /// A backend whose sinks keep the items they read.
    #[derive(Default)]
    struct Keeps(Mutex<Vec<Vec<u8>>>);

    impl ByPath for Keeps {
        fn api(&self) -> Option<Arc<ApiBundleOwned>> {
            None
        }

        fn request<'a>(
            &'a self,
            _cx: &'a CallContext,
            _path: &'a [u32],
            op: PathOp,
        ) -> BoxFuture<'a, Result<PathAnswer, Error>> {
            Box::pin(async move {
                let PathOp::Sink(mut items) = op else {
                    return Err(Error::unimplemented("only sinks"));
                };
                while let Some(item) = next_item(&mut items).await {
                    self.0.lock().expect("not poisoned").push(item);
                }
                Ok(PathAnswer::Bytes(Vec::new()))
            })
        }
    }

    impl MountBackend for Keeps {
        fn presence(&self) -> MountPresenceOwned {
            MountPresenceOwned::Absent
        }

        fn presence_changes(&self) -> ItemStream<MountPresenceOwned> {
            Box::pin(Items(vec![Ok(MountPresenceOwned::Absent)].into_iter()))
        }
    }

    /// The items of an iterator as a stream.
    struct Items<I>(I);

    impl<I: Iterator + Unpin> futures_core::Stream for Items<I> {
        type Item = I::Item;

        fn poll_next(mut self: Pin<&mut Self>, _cx: &mut Context<'_>) -> Poll<Option<I::Item>> {
            Poll::Ready(self.0.next())
        }
    }

    /// `future`'s output: nothing here waits on anything outside it.
    fn run<F: Future>(future: F) -> F::Output {
        let mut future = core::pin::pin!(future);
        let mut cx = Context::from_waker(core::task::Waker::noop());
        for _ in 0..1000 {
            if let Poll::Ready(output) = future.as_mut().poll(&mut cx) {
                return output;
            }
        }
        panic!("the request never finished");
    }

    #[test]
    fn dropped_presence_streams_leave_the_cell() {
        let cell = MountCell::new();
        let kept = cell.presence_changes();
        for _ in 0..100 {
            drop(cell.presence_changes());
        }
        // the kept stream's and at most the last dropped one's
        assert!(cell.lock().watchers.len() <= 2);
        drop(kept);
    }

    #[test]
    fn a_gated_sink_asks_its_open_then_each_item() {
        let asked = Mutex::new(Vec::new());
        let hook = from_fn(|_: &CallContext, resource: &Resource<'_>| {
            let payload = resource
                .payload
                .map(|p| (p.kind(), p.bytes().expect("wire bytes").into_owned()));
            asked
                .lock()
                .expect("not poisoned")
                .push((resource.access, payload.clone()));
            match payload {
                Some((_, item)) if item == [2] => Err(Denied::because("not 2")),
                _ => Ok(()),
            }
        });
        let backend = Arc::new(Keeps::default());
        let view = SlotView::new(backend.clone()).__gated(&hook, Vec::new());
        let items = Box::pin(Items(vec![vec![1], vec![2], vec![3]].into_iter()));
        let cx = CallContext::local();
        let denied = run(view.sink(&cx, &[7], items)).expect_err("an item was denied");
        assert_eq!(denied.kind(), ErrorKind::Denied);
        assert_eq!(denied.deny_reason(), Some("not 2"));
        assert_eq!(*backend.0.lock().expect("not poisoned"), [vec![1], vec![3]]);
        let item = |b: u8| (Access::Write, Some((PayloadKind::Value, vec![b])));
        assert_eq!(
            *asked.lock().expect("not poisoned"),
            [(Access::Stream, None), item(1), item(2), item(3)]
        );
    }
}
