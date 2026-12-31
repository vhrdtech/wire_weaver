//! Mount slots in process (CLT-87): what a local trait's `<slot>(cx)` hands out for a `mount!` or `mounts!` slot
//! (SRV-76), a [SlotView] of the slot's [MountBackend].
//!
//! The backend is whatever fills the slot: a client of a device, a local implementation, nothing. Its API is known
//! only at run time, so a view reaches it by path ([crate::by_path]), reads its presence and its model. Behind
//! [Authorized](crate::authorize::Authorized) the view asks the hook before each of them, with the path and items a
//! server's hook sees for the same request (SRV-79): below the slot's `api`, the mounted API's items with the
//! effects its backend declares, and [Resource::mounts](crate::authorize::Resource::mounts) set. For a request that goes
//! on into a slot of the mounted API, the view asks the backend which API is there ([PathOp::Introspect], SRV-130).
//!
//! A path means something only in the API it was read from. A view therefore remembers the API it handed out last
//! ([SlotView::api]), and the backend refuses its requests with [MountChanged] once another API is mounted
//! (SRV-129). A slot that counts its loads, as a [MountCell] does, refuses a view that names no API too.

use core::pin::Pin;
use core::sync::atomic::{AtomicU8, Ordering};
use core::task::{Context, Poll, Waker};
use std::fmt;
use std::sync::{Arc, Mutex, MutexGuard};
use std::vec::Vec;

use ww_api::mount::{ApiTag, LoadCount, MountPresenceOwned};
use ww_self::{ApiBundleOwned, Effects, mount};
use ww_version::ApiHashPairOwned;

use crate::CallContext;
use crate::authorize::{
    Access, Authorize, Denied, Passed, Payload, PayloadKind, Place, Resource, Slot, Step, Verdict,
    check_items, mounts_on, walk,
};
use crate::by_path::{ByPath, PathAnswer, PathOp, Written, sink_payload_kind};
use crate::call::{BoxFuture, Error, ItemSource, ItemStream};
use crate::observe::{Observation, ObserveEnd, ObserveProperty, Observed};
use crate::stream::{Cursor, Positioned};

/// How often a view asks a backend for its model when another API came while it asked.
const MODEL_TRIES_MAX: usize = 4;

/// A request into a slot was built for another API than the one mounted there now: nothing ran (SRV-129).
///
/// It is the cause of an [Error] of [ErrorKind::Unavailable](crate::call::ErrorKind::Unavailable), which [Self::of]
/// finds. Sending the same request again is refused again: ask [SlotView::api] and take the path from its answer.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct MountChanged {
    /// The API the request was built for; `None` when the caller named none.
    pub built_for: Option<ApiTag>,
    /// The API mounted now; `None` when it isn't known.
    pub now: Option<ApiTag>,
}

impl MountChanged {
    /// The refusal of a request built for `built_for` by a slot that has `now`.
    pub fn new(built_for: Option<ApiTag>, now: Option<ApiTag>) -> Self {
        MountChanged { built_for, now }
    }

    /// The refusal `error` was made from, `None` for any other error: also for one of a method that ran and passes on
    /// what another slot answered it.
    pub fn of(error: &Error) -> Option<&Self> {
        let cause = error.cause()?;
        let routed = || Some(&cause.downcast_ref::<Routed>()?.0);
        cause.downcast_ref().or_else(routed)
    }
}

impl fmt::Display for MountChanged {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        if let (None, Some(now)) = (&self.built_for, &self.now) {
            return write!(
                f,
                "the request names no API, and the slot has one ({now:?}): nothing ran; call `SlotView::api` or \
                 `SlotView::for_api` before `request`, or name the API of a path into a slot with `PathOp::in_mount`"
            );
        }
        f.write_str("the request was built for another API than the one mounted in the slot now")?;
        match (&self.built_for, &self.now) {
            (Some(built_for), Some(now)) => write!(f, " ({built_for:?}, now {now:?})")?,
            (Some(built_for), None) => write!(f, " ({built_for:?})")?,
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

/// The refusal of a slot that the request itself went into ([SlotView::route]), on its way through the API that the slot
/// is in.
#[derive(Debug)]
struct Routed(MountChanged);

impl fmt::Display for Routed {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        fmt::Display::fmt(&self.0, f)
    }
}

impl std::error::Error for Routed {}

/// The error of a method that ran, from a slot that the method uses itself: its caller's API is still the right one.
#[derive(Debug)]
struct PassedOn(Error);

impl fmt::Display for PassedOn {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "a slot used on the way refused: {}", self.0)
    }
}

impl std::error::Error for PassedOn {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        let cause = self.0.cause()?;
        Some(cause)
    }
}

/// `error` of an API that its slot let the request into, for the slot's caller: a [MountChanged] only when nothing ran,
/// as a slot further in refused the request.
fn from_inside(error: Error) -> Error {
    if let Some(Routed(changed)) = error.cause().and_then(|cause| cause.downcast_ref()) {
        return changed.clone().into();
    }
    if MountChanged::of(&error).is_some() {
        return Error::new(error.kind(), PassedOn(error));
    }
    error
}

/// Which API a request into a slot was built for, as far as its caller said (SRV-129).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BuiltFor {
    /// The API with this tag: any other refuses it.
    Api(ApiTag),
    /// An API without a tag, as its hash isn't known: one with a tag refuses it.
    Untagged,
    /// The caller didn't say. A slot that counts its loads refuses it, for its presence promises callers that it
    /// checks. Any other serves it, as its presence tells callers to name nothing.
    Unsaid,
}

impl BuiltFor {
    /// The API with this hash, [BuiltFor::Untagged] for a hash too short to tell it from another.
    pub fn of(hash: &ApiHashPairOwned) -> Self {
        Self::tagged(ApiTag::of_owned(hash))
    }

    fn tagged(tag: Option<ApiTag>) -> Self {
        tag.map_or(BuiltFor::Untagged, BuiltFor::Api)
    }

    /// The tag of the API named, `None` when there is none.
    pub fn tag(self) -> Option<ApiTag> {
        match self {
            BuiltFor::Api(tag) => Some(tag),
            BuiltFor::Untagged | BuiltFor::Unsaid => None,
        }
    }

    /// Lets the API with the tag `now` serve the request, in a slot whose presence has the count `load`.
    ///
    /// # Errors
    ///
    /// [MountChanged] when the request is for another API, or names none and has to.
    pub fn check(self, now: Option<ApiTag>, load: Option<LoadCount>) -> Result<(), MountChanged> {
        let is_served = match self {
            BuiltFor::Api(tag) => now == Some(tag),
            BuiltFor::Untagged => now.is_none(),
            BuiltFor::Unsaid => now.is_none() || load.is_none(),
        };
        if is_served {
            Ok(())
        } else {
            Err(MountChanged::new(self.tag(), now))
        }
    }
}

/// What fills a mount slot: an API reached by path ([ByPath]) that says whether it is there.
pub trait MountBackend: ByPath {
    /// Whether a backend is mounted, and which API it serves. With a count of loads the slot refuses requests that name
    /// no API ([BuiltFor::Unsaid]), and clients on the wire name one. Without it they name none, and it serves them.
    fn presence(&self) -> MountPresenceOwned;

    /// The presence now, then each change, until the backend is dropped. Of changes that nobody read in time the last
    /// one is enough.
    fn presence_changes(&self) -> ItemStream<MountPresenceOwned>;

    /// Tag of the API that [ByPath::api] describes and requests reach now; `None` when nothing is mounted or the hash
    /// isn't known. By default the one of [Self::presence].
    fn api_tag(&self) -> Option<ApiTag> {
        match self.presence() {
            MountPresenceOwned::Up { hash, .. } => ApiTag::of_owned(&hash),
            _ => None,
        }
    }

    /// What serves the requests now: a view asks its hook about that and lets nothing else serve the request
    /// (SRV-129). By default the backend itself. One that passes requests on to another that can be replaced, as a
    /// [MountCell] does, overrides this.
    fn serving(&self) -> Serving {
        Serving::Itself
    }

    /// Does `op` at `path` when the API that serves it is the one it was built for, else answers [MountChanged] and does
    /// nothing (SRV-129). The slot's own name is `built_for`: a [PathOp::InMount] in `op` is of a slot further in.
    ///
    /// By default it asks [BuiltFor::check] with [Self::api_tag] and the count of [Self::presence], then calls
    /// [ByPath::request]. That is right for a backend that serves one API for as long as it lives. One whose API can
    /// change between the two steps overrides this, so that the API it compared is the API that serves.
    ///
    /// A [MountChanged] answer says that nothing ran. The default keeps that promise for a method that ran and passes on
    /// the [MountChanged] of a slot it uses itself: the caller gets another error, with that one as its source.
    fn request_for<'a>(
        &'a self,
        cx: &'a CallContext,
        built_for: BuiltFor,
        path: &'a [u32],
        op: PathOp,
    ) -> BoxFuture<'a, Result<PathAnswer, Error>> {
        Box::pin(async move {
            built_for.check(self.api_tag(), load_of(&self.presence()))?;
            self.request(cx, path, op).await.map_err(from_inside)
        })
    }

    /// Does `op` at `path` in an API without a tag, when `serving` still serves: what a view does after its hook
    /// decided about `serving`, which no tag names. By default it compares with [Self::serving] and asks that backend.
    /// One that passes requests on to another that can be replaced overrides this together with [Self::serving].
    fn request_served_by<'a>(
        &'a self,
        cx: &'a CallContext,
        serving: &'a Serving,
        path: &'a [u32],
        op: PathOp,
    ) -> BoxFuture<'a, Result<PathAnswer, Error>> {
        Box::pin(async move {
            if !self.serving().is_same(serving) {
                return Err(MountChanged::new(None, self.api_tag()).into());
            }
            match serving {
                Serving::Itself => self.request_for(cx, BuiltFor::Untagged, path, op).await,
                Serving::Other(backend) => {
                    backend.request_for(cx, BuiltFor::Untagged, path, op).await
                }
                Serving::Nothing => Err(empty()),
            }
        })
    }
}

/// The count of loads a slot with this presence announces.
fn load_of(presence: &MountPresenceOwned) -> Option<LoadCount> {
    match presence {
        MountPresenceOwned::Up { load, .. } => *load,
        _ => None,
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
    /// The backend that serves, for what `asked` answered: that one unless it named another.
    fn backend<'s>(&'s self, asked: &'s Arc<dyn MountBackend>) -> &'s Arc<dyn MountBackend> {
        match self {
            Serving::Other(backend) => backend,
            Serving::Itself | Serving::Nothing => asked,
        }
    }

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

impl<B: MountBackend + ?Sized> MountBackend for Arc<B> {
    fn presence(&self) -> MountPresenceOwned {
        (**self).presence()
    }

    fn presence_changes(&self) -> ItemStream<MountPresenceOwned> {
        (**self).presence_changes()
    }

    fn api_tag(&self) -> Option<ApiTag> {
        (**self).api_tag()
    }

    fn serving(&self) -> Serving {
        (**self).serving()
    }

    fn request_for<'a>(
        &'a self,
        cx: &'a CallContext,
        built_for: BuiltFor,
        path: &'a [u32],
        op: PathOp,
    ) -> BoxFuture<'a, Result<PathAnswer, Error>> {
        (**self).request_for(cx, built_for, path, op)
    }

    fn request_served_by<'a>(
        &'a self,
        cx: &'a CallContext,
        serving: &'a Serving,
        path: &'a [u32],
        op: PathOp,
    ) -> BoxFuture<'a, Result<PathAnswer, Error>> {
        (**self).request_served_by(cx, serving, path, op)
    }
}

/// What the hook was asked about, the only thing that may serve the request.
enum Judged {
    /// The API with this tag.
    Api(ApiTag),
    /// An API without a tag, or nothing: told from another by what served then, and whether it was up.
    Unnamed { serving: Serving, was_up: bool },
}

fn is_up(presence: &MountPresenceOwned) -> bool {
    matches!(presence, MountPresenceOwned::Up { .. })
}

/// The tag of the API that `backend` serves and its model, both of one API; no model when it isn't known.
///
/// # Errors
///
/// [MountChanged] when one API after another came while it was asked.
fn tag_and_model(
    backend: &Arc<dyn MountBackend>,
) -> Result<(Option<ApiTag>, Option<Arc<ApiBundleOwned>>), MountChanged> {
    let mut tag = backend.api_tag();
    for _ in 0..MODEL_TRIES_MAX {
        let model = backend.api();
        let now = backend.api_tag();
        if now == tag {
            return Ok((tag, model));
        }
        // the backend's own API changed between the two: the model may be of either
        tag = now;
    }
    Err(MountChanged::new(None, tag))
}

/// The API of the slot whose `api` is at a path of the length `at`, when it is known.
fn known_at(passed: &[Passed], at: usize) -> Option<&ApiBundleOwned> {
    // the view's own slot is before every path in its API, not at the empty one
    let mut inner = passed.iter().skip(1);
    inner.find(|slot| slot.at == at)?.api.as_deref()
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
    /// A request at `path` in the mounted API, with its payload. The slots it passes, the view's own first: their
    /// places are lengths of `path`.
    Request(&'p [u32], &'p [Passed], Option<(PayloadKind, &'p [u8])>),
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
        let mut slots = Vec::new();
        let mut modules = Vec::new();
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
            Below::Request(below, passed, _) => {
                path.push(mount::API);
                let at = path.len();
                path.extend_from_slice(below);
                modules.extend(passed.iter().cloned().map(|mut module| {
                    module.at += at;
                    module
                }));
                let own = passed.first().and_then(|own| own.api.as_deref());
                slots.push(Slot::new(at, own));
                let mut inner = None;
                if let Some(api) = own {
                    let walked = walk(api, below, |to| known_at(passed, to.len()));
                    slots.extend(
                        walked
                            .slots
                            .iter()
                            .map(|slot| Slot::new(at + slot.at, slot.api)),
                    );
                    inner = walked.items;
                }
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
        let mounts = mounts_on(path, &slots, &modules);
        let payload = match below {
            Below::Request(_, _, payload) => {
                payload.map(|(kind, bytes)| Payload::wire(kind, bytes))
            }
            _ => None,
        };
        self.hook.check(
            cx,
            &Resource::new(access, &place, Some(path), false, items.as_deref(), None)
                .with_mounts(&mounts)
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
/// again serves them. [Self::for_api] and [Self::for_tag] name the API of a program that has its model already.
///
/// A view that did neither says nothing of its paths. A slot that counts its loads, as a [MountCell] does, answers it
/// [MountChanged] as well. One without a count serves it, and nothing protects the caller there. Nor does it with an API
/// whose hash isn't known: the next API without one gets the paths of the one before. A generated API always has a hash.
///
/// The view remembers one API, so tasks must not share one that [Self::api] is called on: one task's call would vouch
/// for the old paths of another. Give each task a clone, which starts with the API of its original and then goes its own
/// way, or keep the tag of [Self::api_with_tag] beside each model and name it with [Self::for_tag].
pub struct SlotView<'a> {
    backend: Arc<dyn MountBackend>,
    gates: Vec<Gate<'a>>,
    /// The API the caller's paths are of.
    built_for: Mutex<BuiltFor>,
}

impl Clone for SlotView<'_> {
    fn clone(&self) -> Self {
        SlotView {
            backend: self.backend.clone(),
            gates: self.gates.clone(),
            built_for: Mutex::new(*self.built_for()),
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

/// The model of a mounted API and its tag, of one module ([SlotView::api_with_tag]).
#[derive(Debug, Clone)]
pub struct TaggedApi {
    /// The API's model, which the caller takes its paths from.
    pub model: Arc<ApiBundleOwned>,
    /// What names the API in requests with those paths, `None` for one whose hash isn't known.
    pub tag: Option<ApiTag>,
    /// Which load of the slot it is, `None` for a slot that counts none.
    pub load: Option<LoadCount>,
}

impl SlotView<'static> {
    /// The view of a slot filled by `backend`.
    pub fn new(backend: Arc<dyn MountBackend>) -> Self {
        SlotView {
            backend,
            gates: Vec::new(),
            built_for: Mutex::new(BuiltFor::Unsaid),
        }
    }
}

impl<'a> SlotView<'a> {
    /// The backend, unchecked: no hook is asked, and its [ByPath::request] serves whatever is mounted.
    pub fn backend(&self) -> &Arc<dyn MountBackend> {
        &self.backend
    }

    /// The same view for requests built for the API with this hash, as a slot's presence or saved introspection data
    /// names it: they answer [MountChanged] while another API is mounted (SRV-129).
    #[must_use]
    pub fn for_api(self, hash: &ApiHashPairOwned) -> Self {
        self.built(BuiltFor::of(hash))
    }

    /// [Self::for_api] with the API's tag: of [Self::api_with_tag], or of a request that came over the wire.
    #[must_use]
    pub fn for_tag(self, tag: ApiTag) -> Self {
        self.built(BuiltFor::Api(tag))
    }

    fn built(self, built_for: BuiltFor) -> Self {
        SlotView {
            built_for: Mutex::new(built_for),
            ..self
        }
    }

    fn built_for(&self) -> MutexGuard<'_, BuiltFor> {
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
            Judged::Api(tag) => {
                return self.backend.request_for(cx, BuiltFor::Api(*tag), path, op);
            }
            Judged::Unnamed { serving, was_up } => (serving, *was_up),
        };
        if !was_up && is_up(&serving.backend(&self.backend).presence()) {
            let changed = MountChanged::new(None, self.backend.api_tag());
            return Box::pin(core::future::ready(Err(changed.into())));
        }
        self.backend.request_served_by(cx, serving, path, op)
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
    /// answers (SRV-129). `None` leaves them for the API they were for before.
    ///
    /// # Errors
    ///
    /// `Denied` by a hook, `Unavailable` with the cause [MountChanged] when one API after another came meanwhile.
    pub async fn api(&self, cx: &CallContext) -> Result<Option<Arc<ApiBundleOwned>>, Error> {
        let Some(TaggedApi { model, tag, .. }) = self.api_with_tag(cx).await? else {
            // the caller got no new paths: the ones it has are of the API before
            return Ok(None);
        };
        *self.built_for() = BuiltFor::tagged(tag);
        Ok(Some(model))
    }

    /// [Self::api] with the tag of the same API, for a program that keeps both together, or that shares the view
    /// between tasks. The view stays for the API it was for: name this one with [Self::for_tag] of a clone, or with
    /// [PathOp::in_mount] in a request by path through the slot's parent.
    ///
    /// # Errors
    ///
    /// As [Self::api].
    pub async fn api_with_tag(&self, cx: &CallContext) -> Result<Option<TaggedApi>, Error> {
        self.ask(cx, Access::Introspect, Below::Api).await?;
        Ok(self.mounted_now()?)
    }

    /// The API that is mounted, unasked; `None` when there is none or its model isn't known.
    fn mounted_now(&self) -> Result<Option<TaggedApi>, MountChanged> {
        // before the model: a load that comes meanwhile has another count
        let load = load_of(&self.backend.presence());
        // one backend is asked for both, whatever the slot gets meanwhile
        let serving = self.backend.serving();
        let (tag, model) = tag_and_model(serving.backend(&self.backend))?;
        Ok(model.map(|model| TaggedApi { model, tag, load }))
    }

    /// The answer to [PathOp::Introspect] of the slot itself.
    async fn introspected(
        &self,
        cx: &CallContext,
        built_for: BuiltFor,
    ) -> Result<PathAnswer, Error> {
        self.ask(cx, Access::Introspect, Below::Api).await?;
        // an API that isn't known is no other one: who asks for a hook has it decide on an unknown one
        let Some(api) = self.mounted_now()? else {
            return Err(Error::unavailable("no API is known in the slot"));
        };
        match built_for.tag() {
            Some(tag) if api.tag != Some(tag) => Err(MountChanged::new(Some(tag), api.tag).into()),
            _ => Ok(PathAnswer::Api(api)),
        }
    }

    /// The slots that a request passes at `path`, the view's own `module` first, each with the API its slot has. `layers`
    /// are the APIs that the request names for the slots further in; one that names none gets the API found, as the hook
    /// decides on that one, unless its slot counts its loads and so refuses it.
    ///
    /// The last slot has no API when the backend doesn't tell it, or when nothing names it: then nothing is known of
    /// what the request does.
    ///
    /// # Errors
    ///
    /// With the cause [MountChanged] when a slot has another API than the request names, or the request has to name one.
    async fn passed(
        &self,
        cx: &CallContext,
        judged: &Judged,
        module: Passed,
        (path, asks_which): (&[u32], bool),
        layers: &mut Vec<ApiTag>,
    ) -> Result<Vec<Passed>, Error> {
        // the root of a mounted API is in the slot too, but for the question which API it is
        let mut path = path.to_vec();
        if !asks_which {
            path.push(0);
        }
        let mut passed = std::vec![module];
        loop {
            let depth = passed.len() - 1;
            let Some(own) = passed[0].api.as_deref() else {
                return Ok(passed);
            };
            let walked = walk(own, &path, |to| known_at(&passed, to.len()));
            let at = match walked.slots.get(depth) {
                Some(slot) if slot.api.is_none() => slot.at,
                _ => return Ok(passed),
            };
            let named = layers.get(depth).copied();
            let around = &layers[..depth.min(layers.len())];
            let op = match named {
                Some(tag) => PathOp::Introspect.in_mount(tag),
                None => PathOp::Introspect,
            };
            let asked = self
                .serve(cx, judged, &path[..at], op.with_mounts(around))
                .await;
            let api = match asked.and_then(PathAnswer::into_api) {
                Ok(api) => Some(api),
                Err(error) if MountChanged::of(&error).is_some() => return Err(error),
                // an empty slot, or a backend that doesn't tell: the hook sees a slot it knows nothing of
                Err(_) => None,
            };
            let Some((TaggedApi { model, load, .. }, tag)) =
                api.and_then(|api| api.tag.map(|tag| (api, tag)))
            else {
                passed.push(Passed {
                    at,
                    api: None,
                    tag: None,
                    load: None,
                });
                return Ok(passed);
            };
            match named {
                Some(_) => {}
                None if load.is_some() => return Err(MountChanged::new(None, Some(tag)).into()),
                None => layers.push(tag),
            }
            passed.push(Passed {
                at,
                api: Some(model),
                tag: Some(tag),
                load,
            });
        }
    }

    /// [Self::request] with an `op` that may name this slot's API itself: its outermost [PathOp::InMount] is taken off
    /// and compared like [Self::for_tag]'s. It is how a request comes in from the slot's parent: by path, or from a
    /// client over the wire. Without one the request is for the API that the view is for.
    ///
    /// # Errors
    ///
    /// As [Self::request].
    pub async fn enter(
        &self,
        cx: &CallContext,
        path: &[u32],
        op: PathOp,
    ) -> Result<PathAnswer, Error> {
        match op {
            PathOp::InMount { api, op } => self.clone().for_tag(api).request(cx, path, *op).await,
            op => self.request(cx, path, op).await,
        }
    }

    /// [Self::enter] for the API that the slot is in, when a request to that API goes on into the slot: what an
    /// implementor of [ByPath] calls with the rest of the path. A refusal then reaches the request's caller as this
    /// slot's [MountChanged]. One that a method gets from any other function of a view, and passes on, doesn't.
    ///
    /// # Errors
    ///
    /// As [Self::request].
    pub async fn route(
        &self,
        cx: &CallContext,
        path: &[u32],
        op: PathOp,
    ) -> Result<PathAnswer, Error> {
        let answer = self.enter(cx, path, op).await;
        answer.map_err(|error| match MountChanged::of(&error) {
            Some(changed) => Error::unavailable(Routed(changed.clone())),
            None => error,
        })
    }

    /// Does `op` at `path` in the mounted API. A hook sees the mounted API's items with their effects when its
    /// model is known, and no items otherwise. A sink's items are asked one by one, each as the write a server
    /// sees, after its open: a denied one is dropped, and the first denial is the answer once the sink closed.
    /// An observe is asked as observing the level, then as the read of each of its properties: one denial denies it.
    /// A hook's answer holds for what was mounted when it was asked, also for an API without a hash and for an empty
    /// slot: with another module mounted meanwhile, nothing runs. A request that names an API is refused without asking
    /// a hook while that API isn't mounted. A device that tells no hash of its API can't be told
    /// from the next one on the same connection.
    ///
    /// # Errors
    ///
    /// `Denied` by a hook, `Unavailable` while nothing is mounted, `Unavailable` with the cause [MountChanged] when
    /// the request is for another API than the mounted one, or names none in a slot that counts its loads
    /// ([Self::api], [Self::for_api]), and whatever the backend answers.
    ///
    /// A [PathOp::InMount] in `op` names the API of a slot further in; [Self::enter] takes one of this slot.
    pub async fn request(
        &self,
        cx: &CallContext,
        path: &[u32],
        op: PathOp,
    ) -> Result<PathAnswer, Error> {
        let built_for = *self.built_for();
        if path.is_empty() && matches!(op, PathOp::Introspect) {
            return self.introspected(cx, built_for).await;
        }
        if self.gates.is_empty() {
            return self.backend.request_for(cx, built_for, path, op).await;
        }
        // the hook is asked about what serves, or nothing is served
        let serving = self.backend.serving();
        let backend = serving.backend(&self.backend);
        let was_up = is_up(&backend.presence());
        // before the API: a load that comes meanwhile has another count
        let load = load_of(&self.backend.presence());
        let (mounted, api) = tag_and_model(backend)?;
        if mounted.is_none() && !was_up && built_for.tag().is_some() {
            return Err(empty());
        }
        // a named API that isn't there is refused before the hook too: it could come while the hook decides
        built_for.check(mounted, load_of(&self.backend.presence()))?;
        let judged = match mounted {
            // also when the caller didn't say: the hook decides on this API, so no other one serves
            Some(tag) => Judged::Api(tag),
            None => Judged::Unnamed { serving, was_up },
        };
        let judged = &judged;
        // the hook is asked about what is done, also in a slot of the mounted API
        let (op, mut layers) = op.without_mounts();
        let module = Passed {
            at: 0,
            api,
            tag: mounted,
            load,
        };
        let asks_which = matches!(op, PathOp::Introspect);
        let passed = self
            .passed(cx, judged, module, (path, asks_which), &mut layers)
            .await?;
        let passed = passed.as_slice();
        let below = Below::Request(path, passed, op.payload());
        let mut cx = self.ask(cx, op.access(), below).await?;
        if let PathOp::Observe(properties) = &op {
            let mut path = path.to_vec();
            for property in properties {
                path.push(property.index);
                let below = Below::Request(&path, passed, None);
                cx = self.ask(&cx, Access::Read, below).await?;
                path.pop();
            }
        }
        let PathOp::Sink(items) = op else {
            let op = op.with_mounts(&layers);
            return self.serve(&cx, judged, path, op).await;
        };
        let innermost = passed.last().expect("the view's own slot is the first");
        let kind = sink_payload_kind(innermost.api.as_deref(), &path[innermost.at..]);
        let cx = &cx;
        let ask = |item: Vec<u8>| async move {
            let below = Below::Request(path, passed, Some((kind, &item)));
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
/// backend in it, `Absent` while there is none.
///
/// Its presence counts the loads, those of a slot further in too, so that clients on the wire name the API of their
/// requests, and those that name none are refused ([BuiltFor]). A request for one API ([MountBackend::request_for])
/// goes to the backend that was in the slot when it was compared, never to the next one. A stream or an observation
/// ends when its backend leaves the slot, also when another one with the same API replaces it: a stream with an error,
/// [MountChanged] when another API came.
#[derive(Default)]
pub struct MountCell {
    state: Mutex<CellState>,
}

/// A backend in a [MountCell], and which of the cell's loads it is.
#[derive(Clone)]
struct Loaded {
    backend: Arc<dyn MountBackend>,
    told: Arc<Mutex<Told>>,
    counts: Arc<Counts>,
}

/// What a cell tells of the backend in it.
#[derive(Clone, Copy, PartialEq, Eq)]
struct Told {
    load: LoadCount,
    /// What the backend had when it was last seen `Up`: anything else is another load. `None`: it wasn't seen yet.
    of: Option<Inside>,
}

/// What a backend has inside it: the tag of its API, and its own count, as of a slot in a device.
type Inside = (Option<ApiTag>, Option<LoadCount>);

/// The last count that a cell gave to a load. Each load gets the next one, so none is told for two of them until the
/// count wraps.
#[derive(Default)]
struct Counts(AtomicU8);

impl Counts {
    fn next(&self) -> LoadCount {
        LoadCount(self.0.fetch_add(1, Ordering::Relaxed)).next()
    }
}

impl Loaded {
    fn new(backend: Arc<dyn MountBackend>, counts: Arc<Counts>) -> Self {
        let told = Told {
            load: counts.next(),
            of: None,
        };
        Loaded {
            backend,
            told: Arc::new(Mutex::new(told)),
            counts,
        }
    }

    fn told(&self) -> MutexGuard<'_, Told> {
        // two values, replaced together: a panic can't leave them half written
        self.told.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// The backend's presence with the cell's count, which goes up when the backend has something else in it.
    fn presence(&self) -> MountPresenceOwned {
        let mut before = *self.told();
        loop {
            let presence = self.backend.presence();
            let Some(inside) = inside(&presence) else {
                return presence;
            };
            let mut told = self.told();
            if *told == before {
                self.count(&mut told, inside);
                return with_load(presence, told.load);
            }
            // somebody saw a change meanwhile: the presence read here may be older than that
            before = *told;
        }
    }

    /// `change`, which the backend told, with the cell's count.
    fn counted(&self, change: MountPresenceOwned) -> MountPresenceOwned {
        let Some(inside) = inside(&change) else {
            return change;
        };
        // the change may be old: the count is of what is there now
        let load = match load_of(&self.presence()) {
            Some(load) => load,
            None => {
                let mut told = self.told();
                self.count(&mut told, inside);
                told.load
            }
        };
        with_load(change, load)
    }

    fn count(&self, told: &mut Told, inside: Inside) {
        if told.of.is_some_and(|of| of != inside) {
            told.load = self.counts.next();
        }
        told.of = Some(inside);
    }
}

/// What a backend with this presence has inside it, `None` for one that isn't `Up`.
fn inside(presence: &MountPresenceOwned) -> Option<Inside> {
    match presence {
        MountPresenceOwned::Up { hash, load, .. } => Some((ApiTag::of_owned(hash), *load)),
        _ => None,
    }
}

/// `presence` with the count `told` in place of the backend's own.
fn with_load(presence: MountPresenceOwned, told: LoadCount) -> MountPresenceOwned {
    match presence {
        MountPresenceOwned::Up {
            api, hash, wire, ..
        } => MountPresenceOwned::Up {
            api,
            hash,
            wire,
            load: Some(told),
        },
        other => other,
    }
}

#[derive(Default)]
struct CellState {
    loaded: Option<Loaded>,
    counts: Arc<Counts>,
    /// Told each new load, `None` for an empty cell; those of dropped streams go when one is added and on each change.
    watchers: Vec<Watcher>,
}

impl CellState {
    /// Tells the changes of the cell from now on, after `newest` if there is one to begin with.
    fn watch(&mut self, newest: Option<Option<Loaded>>) -> Changed {
        let place = Arc::new(Mutex::new(Newest {
            newest,
            ..Newest::default()
        }));
        self.watchers.retain(Watcher::has_reader);
        self.watchers.push(Watcher(place.clone()));
        Changed(place)
    }
}

/// Where a cell leaves its newest change for one stream. A stream that nobody reads keeps no load but that one, which is
/// in the cell itself.
#[derive(Default)]
struct Newest {
    /// `None` once it was read.
    newest: Option<Option<Loaded>>,
    /// Who waits for the next change.
    reader: Option<Waker>,
    /// The cell is gone.
    is_over: bool,
}

fn locked(place: &Mutex<Newest>) -> MutexGuard<'_, Newest> {
    // each value stands alone: a panic can't leave them half written
    place.lock().unwrap_or_else(|e| e.into_inner())
}

/// The cell's end of a [Newest].
struct Watcher(Arc<Mutex<Newest>>);

impl Watcher {
    fn has_reader(&self) -> bool {
        Arc::strong_count(&self.0) > 1
    }

    /// Leaves `change` in place of one that wasn't read. Answers who to wake, once the cell isn't locked any more.
    fn tell(&self, change: Option<Loaded>) -> Option<Waker> {
        let mut place = locked(&self.0);
        let unread = place.newest.replace(change);
        let reader = place.reader.take();
        drop(place);
        drop(unread);
        reader
    }
}

impl Drop for Watcher {
    fn drop(&mut self) {
        let mut place = locked(&self.0);
        place.is_over = true;
        let reader = place.reader.take();
        drop(place);
        if let Some(reader) = reader {
            reader.wake();
        }
    }
}

/// The changes of a cell that one stream reads, of those it missed the last one.
struct Changed(Arc<Mutex<Newest>>);

impl Changed {
    /// The cell's load after the next change, `None` once the cell is gone.
    fn poll_next(&mut self, cx: &mut Context<'_>) -> Poll<Option<Option<Loaded>>> {
        let mut place = locked(&self.0);
        if let Some(newest) = place.newest.take() {
            return Poll::Ready(Some(newest));
        }
        if place.is_over {
            return Poll::Ready(None);
        }
        place.reader = Some(cx.waker().clone());
        Poll::Pending
    }
}

impl Drop for Changed {
    fn drop(&mut self) {
        // the waker keeps the task that read the stream (SRV-114), and the change its backend: neither waits for the cell
        let left = core::mem::take(&mut *locked(&self.0));
        drop(left);
    }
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
        Some(self.loaded()?.backend)
    }

    fn loaded(&self) -> Option<Loaded> {
        self.lock().loaded.clone()
    }

    fn set(&self, backend: Option<Arc<dyn MountBackend>>) {
        let mut state = self.lock();
        let loaded = backend.map(|backend| Loaded::new(backend, state.counts.clone()));
        state.watchers.retain(Watcher::has_reader);
        let tell = |watcher: &Watcher| watcher.tell(loaded.clone());
        let readers = state.watchers.iter().filter_map(tell).collect::<Vec<_>>();
        let before = core::mem::replace(&mut state.loaded, loaded);
        drop(state);
        // a backend and a waker run code of their own
        drop(before);
        for reader in readers {
            reader.wake();
        }
    }

    /// The backend for `op`, and what tells when it left the slot if `op` opens something that has to end then.
    fn take(&self, op: &PathOp) -> Option<(Arc<dyn MountBackend>, Option<Changed>)> {
        let mut state = self.lock();
        let backend = state.loaded.as_ref()?.backend.clone();
        let stays_open = matches!(
            op.innermost(),
            PathOp::Open(_) | PathOp::Resume(_) | PathOp::Observe(_)
        );
        // under one lock: no change between the two is missed
        let left = stays_open.then(|| state.watch(None));
        Some((backend, left))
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
        Box::pin(async move {
            let (backend, left) = self.take(&op).ok_or_else(empty)?;
            let answer = backend.request(cx, path, op).await?;
            Ok(until_left(answer, backend.api_tag(), left))
        })
    }
}

/// The answer of an empty [MountCell].
fn empty() -> Error {
    Error::unavailable("nothing is mounted in the slot")
}

impl MountBackend for MountCell {
    fn presence(&self) -> MountPresenceOwned {
        match self.loaded() {
            Some(loaded) => loaded.presence(),
            None => MountPresenceOwned::Absent,
        }
    }

    fn presence_changes(&self) -> ItemStream<MountPresenceOwned> {
        let mut state = self.lock();
        let now = state.loaded.clone();
        Box::pin(CellChanges {
            changed: state.watch(Some(now)),
            inner: None,
        })
    }

    fn api_tag(&self) -> Option<ApiTag> {
        self.backend()?.api_tag()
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
        built_for: BuiltFor,
        path: &'a [u32],
        op: PathOp,
    ) -> BoxFuture<'a, Result<PathAnswer, Error>> {
        Box::pin(async move {
            // one backend compares and serves, whatever the cell gets meanwhile
            let (backend, left) = self.take(&op).ok_or_else(empty)?;
            let built_for = match built_for {
                // the cell counts its loads: only an API without a tag serves it, which the backend compares
                BuiltFor::Unsaid => match backend.api_tag() {
                    None => BuiltFor::Untagged,
                    now => return Err(MountChanged::new(None, now).into()),
                },
                said => said,
            };
            let answer = backend.request_for(cx, built_for, path, op).await?;
            Ok(until_left(answer, built_for.tag(), left))
        })
    }

    fn request_served_by<'a>(
        &'a self,
        cx: &'a CallContext,
        serving: &'a Serving,
        path: &'a [u32],
        op: PathOp,
    ) -> BoxFuture<'a, Result<PathAnswer, Error>> {
        Box::pin(async move {
            // one backend is compared and serves, whatever the cell gets meanwhile
            let Some((backend, left)) = self.take(&op) else {
                return Err(match serving {
                    Serving::Nothing => empty(),
                    Serving::Itself | Serving::Other(_) => MountChanged::new(None, None).into(),
                });
            };
            let answer = match (backend.serving(), serving) {
                (Serving::Itself, Serving::Other(judged)) if Arc::ptr_eq(&backend, judged) => {
                    backend
                        .request_for(cx, BuiltFor::Untagged, path, op)
                        .await?
                }
                (Serving::Itself, _) => {
                    return Err(MountChanged::new(None, backend.api_tag()).into());
                }
                // a cell in the cell compares in turn
                (Serving::Other(_) | Serving::Nothing, _) => {
                    backend.request_served_by(cx, serving, path, op).await?
                }
            };
            Ok(until_left(answer, None, left))
        })
    }
}

/// `answer`, its items for as long as the backend with the API `api` that gives them is in the cell.
fn until_left(answer: PathAnswer, api: Option<ApiTag>, left: Option<Changed>) -> PathAnswer {
    let Some(left) = left else {
        return answer;
    };
    match answer {
        // nothing of them stays open
        answer @ (PathAnswer::Bytes(_) | PathAnswer::Api(_)) => answer,
        PathAnswer::Stream { opened, items } => PathAnswer::Stream {
            opened,
            items: UntilLeft::of(items, api, left, stream_left),
        },
        PathAnswer::Positioned { opened, items } => PathAnswer::Positioned {
            opened,
            items: UntilLeft::of(items, api, left, stream_left),
        },
        PathAnswer::Observed(observation) => PathAnswer::Observed(Observation {
            updates: UntilLeft::of(observation.updates, api, left, |_, _| {
                Ok(Observed::Ended(ObserveEnd::LevelGone))
            }),
            granted: observation.granted,
            refused: observation.refused,
        }),
    }
}

/// The last item of a stream of the API `api`, whose backend left the cell for one with the API `now`.
fn stream_left<T>(api: Option<ApiTag>, now: Option<ApiTag>) -> Result<T, Error> {
    Err(match now {
        Some(_) if api.is_some() && now != api => MountChanged::new(api, now).into(),
        _ => Error::unavailable("the backend the stream was opened in left the slot"),
    })
}

/// Items of a backend in a [MountCell], until it leaves the cell.
struct UntilLeft<T> {
    /// `None` once they ended.
    items: Option<ItemStream<T>>,
    api: Option<ApiTag>,
    /// The changes of the cell since the items were asked for: the first one ends them. `None` once the cell is gone: its
    /// backend stays then.
    left: Option<Changed>,
    /// The last item, from the API of the backend and that of the one after it.
    last: fn(Option<ApiTag>, Option<ApiTag>) -> Result<T, Error>,
}

impl<T: 'static> UntilLeft<T> {
    fn of(
        items: ItemStream<T>,
        api: Option<ApiTag>,
        left: Changed,
        last: fn(Option<ApiTag>, Option<ApiTag>) -> Result<T, Error>,
    ) -> ItemStream<T> {
        Box::pin(UntilLeft {
            items: Some(items),
            api,
            left: Some(left),
            last,
        })
    }
}

impl<T> futures_core::Stream for UntilLeft<T> {
    type Item = Result<T, Error>;

    fn poll_next(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Option<Self::Item>> {
        let this = &mut *self;
        let Some(items) = this.items.as_mut() else {
            return Poll::Ready(None);
        };
        if let Some(left) = this.left.as_mut() {
            match left.poll_next(cx) {
                Poll::Ready(Some(next)) => {
                    let now = next.and_then(|loaded| loaded.backend.api_tag());
                    this.items = None;
                    this.left = None;
                    return Poll::Ready(Some((this.last)(this.api, now)));
                }
                Poll::Ready(None) => this.left = None,
                Poll::Pending => {}
            }
        }
        let next = items.as_mut().poll_next(cx);
        if matches!(next, Poll::Ready(None)) {
            this.items = None;
        }
        next
    }
}

/// [MountBackend::presence_changes] of a [MountCell].
struct CellChanges {
    /// The cell's load now and after each change; ends when the cell is dropped.
    changed: Changed,
    /// `None` before the first load was read, and after the backend's changes ended until the cell changes.
    inner: Option<Inner>,
}

enum Inner {
    /// The load to follow from now on: `None` gives `Absent`.
    Now(Option<Loaded>),
    /// The presence changes of the load in the cell.
    Following(ItemStream<MountPresenceOwned>, Loaded),
}

impl futures_core::Stream for CellChanges {
    type Item = Result<MountPresenceOwned, Error>;

    fn poll_next(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Option<Self::Item>> {
        let this = &mut *self;
        loop {
            match this.changed.poll_next(cx) {
                Poll::Ready(Some(loaded)) => {
                    this.inner = Some(Inner::Now(loaded));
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
                Some(Inner::Now(Some(loaded))) => {
                    let changes = loaded.backend.presence_changes();
                    this.inner = Some(Inner::Following(changes, loaded));
                }
                Some(Inner::Following(mut changes, loaded)) => {
                    let next = match changes.as_mut().poll_next(cx) {
                        Poll::Ready(Some(item)) => {
                            Poll::Ready(Some(item.map(|change| loaded.counted(change))))
                        }
                        // the backend's changes ended: wait for the cell to change
                        Poll::Ready(None) => return Poll::Pending,
                        Poll::Pending => Poll::Pending,
                    };
                    this.inner = Some(Inner::Following(changes, loaded));
                    return next;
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
        cell.unmount();
        assert_eq!(cell.lock().watchers.len(), 1);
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
