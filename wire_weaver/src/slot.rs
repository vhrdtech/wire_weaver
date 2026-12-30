//! Mount slots in process (CLT-87): what a local trait's `<slot>(cx)` hands out for a `mount!` or `mounts!` slot
//! (SRV-76), a [SlotView] of the slot's [MountBackend].
//!
//! The backend is whatever fills the slot: a client of a device, a local implementation, nothing. Its API is known
//! only at run time, so a view reaches it by path ([crate::by_path]), reads its presence and its model. Behind
//! [Authorized](crate::authorize::Authorized) the view asks the hook before each of them, with the path and items a
//! server's hook sees for the same request (SRV-79): below the slot's `api`, the mounted API's items with the
//! effects its backend declares, and [Resource::mount](crate::authorize::Resource::mount) set.
//!
//! A path means something only in the API it was read from. A view therefore remembers the API it handed out last
//! ([SlotView::api]), and the backend refuses its requests with [MountChanged] once another API is mounted
//! (SRV-129). A view that names no API is refused too, unless the mounted API has no hash.

use core::pin::Pin;
use core::task::{Context, Poll};
use std::fmt;
use std::sync::{Arc, Mutex, MutexGuard};
use std::vec::Vec;

use futures_channel::mpsc::{UnboundedReceiver, UnboundedSender};

use ww_api::mount::MountPresenceOwned;
use ww_self::{ApiBundleOwned, Effects, mount};
use ww_version::{ApiHashOwned, ApiHashPairOwned};

use crate::CallContext;
use crate::authorize::{
    Access, Authorize, Denied, Mounted, Payload, PayloadKind, Place, Resource, Step, Verdict,
    check_items, walk,
};
use crate::by_path::{ByPath, PathAnswer, PathOp, Written, sink_payload_kind};
use crate::call::{BoxFuture, Error, ItemSource, ItemStream};
use crate::observe::{Observation, ObserveProperty};
use crate::stream::{Cursor, Positioned};

/// A request into a slot was built for another API than the one mounted there now: nothing ran (SRV-129).
///
/// It is the cause of an [Error] of [ErrorKind::Unavailable](crate::call::ErrorKind::Unavailable), which [Self::of]
/// finds. Sending the same request again is refused again: ask [SlotView::api] and take the path from its answer.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct MountChanged {
    /// Hash, without docs, of the API the request was built for; `None` when the caller named none.
    pub built_for: Option<ApiHashOwned>,
    /// Hash, without docs, of the API mounted now; `None` when it isn't known.
    pub now: Option<ApiHashOwned>,
}

impl MountChanged {
    /// The refusal of a request built for `built_for` by a slot that has `now`.
    pub fn new(built_for: Option<ApiHashOwned>, now: Option<ApiHashOwned>) -> Self {
        MountChanged { built_for, now }
    }

    /// The refusal `error` was made from, `None` for any other error.
    pub fn of(error: &Error) -> Option<&Self> {
        error.cause()?.downcast_ref()
    }
}

impl fmt::Display for MountChanged {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        if let (None, Some(now)) = (&self.built_for, &self.now) {
            return write!(
                f,
                "the request names no API, and the slot has one ({now}): nothing ran; call `SlotView::api` or \
                 `SlotView::for_api` before `request`, or name the API of a path into a slot with `PathOp::in_mount`"
            );
        }
        f.write_str("the request was built for another API than the one mounted in the slot now")?;
        match (&self.built_for, &self.now) {
            (Some(built_for), Some(now)) => write!(f, " ({built_for}, now {now})")?,
            (Some(built_for), None) => write!(f, " ({built_for})")?,
            (None, _) => {}
        }
        f.write_str(": nothing ran")
    }
}

impl std::error::Error for MountChanged {}

impl From<MountChanged> for Error {
    fn from(changed: MountChanged) -> Self {
        Error::unavailable(changed)
    }
}

/// What fills a mount slot: an API reached by path ([ByPath]) that says whether it is there.
pub trait MountBackend: ByPath {
    /// Whether a backend is mounted, and which API it serves.
    fn presence(&self) -> MountPresenceOwned;

    /// The presence now, then each change, until the backend is dropped.
    fn presence_changes(&self) -> ItemStream<MountPresenceOwned>;

    /// Hash, without docs, of the API that [ByPath::api] describes and requests reach now; `None` when nothing is
    /// mounted or the hash isn't known. By default the one of [Self::presence], unless that is empty.
    fn api_hash(&self) -> Option<ApiHashOwned> {
        match self.presence() {
            MountPresenceOwned::Up { hash, .. } => known_hash(hash),
            _ => None,
        }
    }

    /// What serves the requests now: a view asks its hook about that and lets nothing else serve the request
    /// (SRV-129). By default the backend itself. One that passes requests on to another that can be replaced, as a
    /// [MountCell] does, overrides this.
    fn serving(&self) -> Serving {
        Serving::Itself
    }

    /// Does `op` at `path` when the API with the hash `built_for` is the one that serves it, else answers
    /// [MountChanged] and does nothing (SRV-129). `None` is an API whose hash isn't known: one with a hash refuses it.
    ///
    /// By default it compares with [Self::api_hash], then calls [ByPath::request]. That is right for a backend that
    /// serves one API for as long as it lives. One whose API can change between the two steps overrides this, so
    /// that the API it compared is the API that serves.
    fn request_for<'a>(
        &'a self,
        cx: &'a CallContext,
        built_for: Option<&'a ApiHashOwned>,
        path: &'a [u32],
        op: PathOp,
    ) -> BoxFuture<'a, Result<PathAnswer, Error>> {
        Box::pin(async move {
            let now = self.api_hash();
            if now.as_ref() != built_for {
                return Err(MountChanged::new(built_for.cloned(), now).into());
            }
            self.request(cx, path, op).await
        })
    }
}

/// What serves the requests of a [MountBackend] at one moment ([MountBackend::serving]).
#[derive(Clone)]
pub enum Serving {
    /// The backend asked.
    Itself,
    /// Nothing: the slot is empty.
    Nothing,
    /// The backend that is in the slot.
    Other(Arc<dyn MountBackend>),
}

impl Serving {
    /// Whether both are the same backend, or both nothing.
    fn is_same(&self, other: &Serving) -> bool {
        match (self, other) {
            (Serving::Itself, Serving::Itself) | (Serving::Nothing, Serving::Nothing) => true,
            (Serving::Other(a), Serving::Other(b)) => Arc::ptr_eq(a, b),
            _ => false,
        }
    }
}

impl fmt::Debug for Serving {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Serving::Itself => f.write_str("Itself"),
            Serving::Nothing => f.write_str("Nothing"),
            Serving::Other(backend) => f.debug_tuple("Other").field(&backend.presence()).finish(),
        }
    }
}

/// The hash without docs of `hash`, `None` for an empty one: a backend whose API isn't known has it, and it tells no
/// API from another.
pub fn known_hash(hash: ApiHashPairOwned) -> Option<ApiHashOwned> {
    Some(hash.no_docs).filter(|hash| !hash.hash.is_empty())
}

impl<B: MountBackend + ?Sized> MountBackend for Arc<B> {
    fn presence(&self) -> MountPresenceOwned {
        (**self).presence()
    }

    fn presence_changes(&self) -> ItemStream<MountPresenceOwned> {
        (**self).presence_changes()
    }

    fn api_hash(&self) -> Option<ApiHashOwned> {
        (**self).api_hash()
    }

    fn serving(&self) -> Serving {
        (**self).serving()
    }

    fn request_for<'a>(
        &'a self,
        cx: &'a CallContext,
        built_for: Option<&'a ApiHashOwned>,
        path: &'a [u32],
        op: PathOp,
    ) -> BoxFuture<'a, Result<PathAnswer, Error>> {
        (**self).request_for(cx, built_for, path, op)
    }
}

/// What the hook was asked about, the only thing that may serve the request.
enum Judged {
    /// The API with this hash.
    Api(ApiHashOwned),
    /// An API whose hash isn't known, or nothing: told from another by what served then, and whether it was up.
    Unnamed { serving: Serving, was_up: bool },
}

fn is_up(presence: &MountPresenceOwned) -> bool {
    matches!(presence, MountPresenceOwned::Up { .. })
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
///
/// # Which API its paths are of
///
/// From its first [Self::api] on, the view's requests are for the API that call found mounted. Once another API is
/// mounted, they answer [MountChanged] and nothing runs, until [Self::api] is called again. The same API mounted
/// again serves them. [Self::for_api] names the API of a program that has its model already, or kept
/// [Self::api_hash_named] beside its paths. Requests of a view that did neither answer [MountChanged] as well.
///
/// Only an API without a hash serves a view that names none, and nothing protects the caller there: the next API
/// without a hash gets the paths of the one before. It is that of a device that tells no hash of its API, and of a
/// [MountBackend] whose presence is `Absent` or has an empty hash while it serves. A generated API always has a hash.
///
/// A clone starts with the API of its original and then goes its own way: give each task that keeps paths a clone,
/// or one task's [Self::api] vouches for the old paths of another.
pub struct SlotView<'a> {
    backend: Arc<dyn MountBackend>,
    gates: Vec<Gate<'a>>,
    /// Hash of the API the caller's paths are of, `None` while it didn't say.
    built_for: Mutex<Option<ApiHashOwned>>,
}

impl Clone for SlotView<'_> {
    fn clone(&self) -> Self {
        SlotView {
            backend: self.backend.clone(),
            gates: self.gates.clone(),
            built_for: Mutex::new(self.built_for().clone()),
        }
    }
}

impl fmt::Debug for SlotView<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("SlotView")
            .field("presence", &self.backend.presence())
            .field("gates", &self.gates.len())
            .field("built_for", &*self.built_for())
            .finish_non_exhaustive()
    }
}

impl SlotView<'static> {
    /// The view of a slot filled by `backend`.
    pub fn new(backend: Arc<dyn MountBackend>) -> Self {
        SlotView {
            backend,
            gates: Vec::new(),
            built_for: Mutex::new(None),
        }
    }
}

impl<'a> SlotView<'a> {
    /// The backend, unchecked: no hook is asked, and its [ByPath::request] serves whatever is mounted.
    pub fn backend(&self) -> &Arc<dyn MountBackend> {
        &self.backend
    }

    /// The same view for requests built for the API with this hash, as a slot's presence or saved introspection data
    /// names it: they answer [MountChanged] while another API is mounted (SRV-129). An empty hash names none.
    #[must_use]
    pub fn for_api(self, hash: &ApiHashPairOwned) -> Self {
        self.for_api_hash(hash.no_docs.clone())
    }

    /// [Self::for_api] with the hash without docs alone, as [Self::api_hash_named] gives it.
    #[must_use]
    pub fn for_api_hash(self, hash: ApiHashOwned) -> Self {
        let named = Some(hash).filter(|hash| !hash.hash.is_empty());
        SlotView {
            built_for: Mutex::new(named),
            ..self
        }
    }

    /// Hash, without docs, of the API the view's requests are for: the one [Self::api] handed out last, or that
    /// [Self::for_api] named. `None` before either, and for an API without a hash.
    ///
    /// Keep it beside the model and the paths read from it: [Self::for_api_hash] of a later view, and
    /// [PathOp::in_mount] of a request by path through the slot's parent, take it.
    pub fn api_hash_named(&self) -> Option<ApiHashOwned> {
        self.built_for().clone()
    }

    fn built_for(&self) -> MutexGuard<'_, Option<ApiHashOwned>> {
        // one value, replaced whole: a panic can't leave it half written
        self.built_for.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// Sends `op` to the backend, which refuses it when anything else than what the hook `judged` serves it now.
    fn serve<'r>(
        &'r self,
        cx: &'r CallContext,
        judged: &'r Judged,
        path: &'r [u32],
        op: PathOp,
    ) -> BoxFuture<'r, Result<PathAnswer, Error>> {
        let (serving, was_up) = match judged {
            Judged::Api(hash) => return self.backend.request_for(cx, Some(hash), path, op),
            Judged::Unnamed { serving, was_up } => (serving, *was_up),
        };
        // the backend compared is the one that serves, whatever the slot gets meanwhile
        let backend = match serving {
            Serving::Other(backend) => backend,
            Serving::Itself | Serving::Nothing => &self.backend,
        };
        let came_up = !was_up && is_up(&backend.presence());
        if came_up || !self.backend.serving().is_same(serving) {
            let changed = MountChanged::new(None, self.backend.api_hash());
            return Box::pin(core::future::ready(Err(changed.into())));
        }
        match serving {
            Serving::Nothing => Box::pin(core::future::ready(Err(empty()))),
            Serving::Itself | Serving::Other(_) => backend.request_for(cx, None, path, op),
        }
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
            built_for: self.built_for,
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
    /// isn't known: introspection of the slot's `api`. The view's later requests are for the API of the model it
    /// answers (SRV-129). `None` leaves them for the API they were for before; an API without a hash takes requests
    /// from any view that got its model.
    ///
    /// # Errors
    ///
    /// `Denied` by a hook.
    pub async fn api(&self, cx: &CallContext) -> Result<Option<Arc<ApiBundleOwned>>, Error> {
        self.ask(cx, Access::Introspect, Below::Api).await?;
        // the hash first: a change between the two then refuses the new API's paths, and never lets old ones through
        let presence = self.backend.presence();
        let mounted = self.backend.api_hash();
        let Some(api) = self.backend.api() else {
            // the caller got no new paths: the ones it has are of the API before
            return Ok(None);
        };
        match mounted {
            Some(mounted) => *self.built_for() = Some(mounted),
            // the model is of a module that came after the question
            None if self.backend.api_hash().is_some() => return Ok(None),
            // mounted without a hash: nothing tells this API from another
            None if matches!(&presence, MountPresenceOwned::Up { hash, .. } if hash.no_docs.hash.is_empty()) =>
            {
                *self.built_for() = None;
            }
            None => {}
        }
        Ok(Some(api))
    }

    /// Does `op` at `path` in the mounted API. A hook sees the mounted API's items with their effects when its
    /// model is known, and no items otherwise. A sink's items are asked one by one, each as the write a server
    /// sees, after its open: a denied one is dropped, and the first denial is the answer once the sink closed.
    /// An observe is asked as observing the level, then as the read of each of its properties: one denial denies it.
    /// A hook's answer holds for what was mounted when it was asked, also for an API without a hash and for an empty
    /// slot: with another module mounted meanwhile, nothing runs. A device that tells no hash of its API can't be told
    /// from the next one on the same connection.
    ///
    /// # Errors
    ///
    /// `Denied` by a hook, `Unavailable` while nothing is mounted, `Unavailable` with the cause [MountChanged] when
    /// the request is for another API than the mounted one or names none ([Self::api], [Self::for_api]), and whatever
    /// the backend answers.
    pub async fn request(
        &self,
        cx: &CallContext,
        path: &[u32],
        op: PathOp,
    ) -> Result<PathAnswer, Error> {
        let built_for = self.built_for().clone();
        if self.gates.is_empty() {
            // a view that names no API is refused by an API with a hash
            return self
                .backend
                .request_for(cx, built_for.as_ref(), path, op)
                .await;
        }
        // what serves, then its hash, then its model: the hook is asked about what serves, or nothing is served
        let serving = self.backend.serving();
        let backend = match &serving {
            Serving::Other(backend) => backend,
            Serving::Itself | Serving::Nothing => &self.backend,
        };
        let was_up = is_up(&backend.presence());
        let mounted = backend.api_hash();
        if mounted.is_some() && mounted != built_for {
            return Err(MountChanged::new(built_for, mounted).into());
        }
        let api = backend.api();
        let judged = match built_for {
            Some(hash) => Judged::Api(hash),
            None => Judged::Unnamed { serving, was_up },
        };
        let judged = &judged;
        // the hook is asked about what is done, also in a slot of the mounted API
        let (op, layers) = op.without_mounts();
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
            let op = op.with_mounts(&layers);
            return self.serve(&cx, judged, path, op).await;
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
            let op = PathOp::Sink(Box::pin(checked)).with_mounts(&layers);
            self.serve(cx, judged, path, op)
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
/// backend in it, `Absent` while there is none. A request for one API ([MountBackend::request_for]) goes to the
/// backend that was in the slot when it was compared, never to the next one.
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

    fn lock(&self) -> MutexGuard<'_, CellState> {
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
            None => Box::pin(core::future::ready(Err(empty()))),
        }
    }
}

/// The answer of an empty [MountCell].
fn empty() -> Error {
    Error::unavailable("nothing is mounted in the slot")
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

    fn api_hash(&self) -> Option<ApiHashOwned> {
        self.backend()?.api_hash()
    }

    fn serving(&self) -> Serving {
        match self.backend() {
            // a cell in the cell passes on in turn
            Some(backend) => match backend.serving() {
                Serving::Itself => Serving::Other(backend),
                inner => inner,
            },
            None => Serving::Nothing,
        }
    }

    fn request_for<'a>(
        &'a self,
        cx: &'a CallContext,
        built_for: Option<&'a ApiHashOwned>,
        path: &'a [u32],
        op: PathOp,
    ) -> BoxFuture<'a, Result<PathAnswer, Error>> {
        // one backend compares and serves, whatever the cell gets meanwhile
        match self.backend() {
            Some(backend) => {
                Box::pin(async move { backend.request_for(cx, built_for, path, op).await })
            }
            None => Box::pin(core::future::ready(Err(empty()))),
        }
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

    mod pinned;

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
