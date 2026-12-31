//! Who may do what (SRV-46, SRV-72): one hook, [Authorize], asked before a request of a remote client runs
//! (`wire_weaver_server::Server::authorize`) and before a call in the same process reaches a local trait's
//! implementation ([Authorized]).
//!
//! The hook answers a [Verdict]: allowed, denied, or [Pending], an answer that comes later (a person approving an
//! agent's outbound or destructive call). Both paths await a pending verdict inside the call itself: a server within
//! the request's deadline and cancel, a local caller as part of the call's future, so dropping the call withdraws
//! the question. Nothing changes on the wire: a remote client sees a slower answer, then the result or `Denied`.

use std::borrow::Cow;
use std::fmt;
use std::future::Future;
use std::pin::Pin;
use std::string::String;
use std::sync::Arc;
use std::task::{Context, Poll};
use std::vec::Vec;

use ww_api::mount::{ApiTag, LoadCount};
use ww_self::{ApiBundleOwned, ApiItemKindOwned, ApiItemOwned, Effects, MetaOwned, keys, mount};

use crate::{CallContext, Principal};

mod payload;
mod sink;
#[cfg(feature = "json")]
mod text;

pub use payload::{Payload, PayloadKind};
#[doc(hidden)]
pub use sink::Checked;
pub(crate) use sink::check_items;
#[cfg(feature = "json")]
pub use text::{PayloadText, PayloadTextError};

/// What a request or a call does to the resource at its path.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Access {
    /// A method call, one or several (`MultiCall`); `index_of` of a keyed array.
    Call,
    /// A property or sink write, one or several (`MultiWrite`), and `SinkWrite`.
    Write,
    /// A property read, one or several (`MultiRead`); an array's valid indices, a key of a keyed array.
    Read,
    /// Opening, closing or a sideband of a stream.
    Stream,
    /// Observing properties of a trait level. The [Access::Read] of each property observed is asked after it, so a
    /// policy that refuses a read refuses observing it too.
    Observe,
    /// The API's model, at the root or below.
    Introspect,
}

/// A trait as a global path names it (API-20).
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub enum TraitRef {
    /// A crate's name and a trait's name in it.
    Full {
        crate_id: String,
        trait_name: String,
    },
    /// A compact id assigned to a common trait.
    Compact(u32),
}

impl TraitRef {
    /// Whether a trait level of crate `crate_id`, named `trait_name` with compact id `compact_id`, is this one.
    pub fn matches(
        &self,
        crate_id: Option<&str>,
        trait_name: &str,
        compact_id: Option<u32>,
    ) -> bool {
        match self {
            TraitRef::Full {
                crate_id: c,
                trait_name: t,
            } => t == trait_name && crate_id == Some(c.as_str()),
            TraitRef::Compact(n) => compact_id == Some(*n),
        }
    }
}

/// Where a request goes, as it names it.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub enum Place {
    /// The resource indices from the API's root. A call through [Authorized] is always one.
    Absolute(Vec<u32>),
    /// A global path: the trait, wherever it sits in the API's tree, then the path from it.
    Trait(TraitRef, Vec<u32>),
}

/// One item on the way to a resource: a `ww_impl!` level, a keyed array's companion, or the item itself.
#[derive(Clone, Copy, Debug, PartialEq)]
#[non_exhaustive]
pub struct Step<'a> {
    /// The item's name in its trait (`index_of`, `key` and `keys` in a keyed array's companion).
    pub ident: &'a str,
    /// The item's id, as in a path.
    pub id: u32,
    /// The element's index in a resource array; `None` for an item that is not one, and for a whole array (its
    /// valid indices).
    pub index: Option<u32>,
    /// What using it does (API-58): its own `#[effect]` or its trait's, `read` by kind for property reads, consts and
    /// stream opens, `read` for a keyed array's companion; empty for a level, which does nothing by itself.
    pub effects: Effects,
    /// Its `ww_self` metadata (SRV-34's claims, shares, labels, API-58's effects as declared); `None`: none.
    pub meta: Option<&'a MetaOwned>,
}

impl<'a> Step<'a> {
    /// The step to item `ident` with id `id`.
    pub fn new(
        ident: &'a str,
        id: u32,
        index: Option<u32>,
        effects: Effects,
        meta: Option<&'a MetaOwned>,
    ) -> Self {
        Step {
            ident,
            id,
            index,
            effects,
            meta,
        }
    }
}

/// What a request or a call does where, as [Authorize::check] sees it.
#[derive(Clone, Copy, Debug)]
#[non_exhaustive]
pub struct Resource<'a> {
    /// What it does.
    pub access: Access,
    /// Where it goes, as the request names it: absolute, or a trait wherever it sits.
    pub place: &'a Place,
    /// The path from the API's root, array indices included: the request's own when absolute, a global one placed
    /// through the API's model; `None` for a global path without the model, or to a trait the model doesn't have.
    pub path: Option<&'a [u32]>,
    /// A multi request: it reaches the resources under [path](Self::path), not that one alone.
    pub multi: bool,
    /// The items [path](Self::path) goes through, from the root's down to the one it names, each with its array
    /// index, its effects and its metadata. Empty for the root (introspection of the whole API); `None` without the
    /// model or for a path that names nothing in it (the dispatcher answers that one with `BadPath` if it gets
    /// through). [Authorized] always has them, from constants its code generation wrote.
    pub items: Option<&'a [Step<'a>]>,
    /// The API's model a server was given, for what [items](Self::items) leaves out (`api.item_chain(path)`: the
    /// items' kinds and types); for a call through [Authorized], the model given to
    /// [with_api](Authorized::with_api). `None` without one.
    pub api: Option<&'a ApiBundleOwned>,
    /// The mount slot (SRV-76) the request goes into, when [path](Self::path) goes below a slot's `api`: the request
    /// is sent on to the slot's backend. The innermost one that is known, the last of [mounts](Self::mounts), for a
    /// request into a slot of a mounted API. `None` for every other request.
    pub mount: Option<Mounted<'a>>,
    /// Every mount slot the request passes, the outermost first (SRV-130). A slot whose API isn't known is the last
    /// one, with [Mounted::api] `None`: whether the request passes others behind it isn't known either.
    pub mounts: &'a [Mounted<'a>],
    /// What the request carries to its item (SRV-93): a call's arguments, a property write's value, a sink's item.
    /// Borrowed from the request a server received; for a call through [Authorized], encoded only when the hook
    /// asks for its [bytes](Payload::bytes). [item_model](Self::item_model) has the types to read it with, and
    /// [payload_text](Self::payload_text) (feature `json`) renders it. `None` for a request that carries nothing
    /// (a read, an observe, a sideband) and for a multi request, whose payload goes to several items.
    pub payload: Option<Payload<'a>>,
}

/// Where a request goes into a mount slot, see [Resource::mount] and [Resource::mounts].
#[derive(Clone, Copy, Debug)]
#[non_exhaustive]
pub struct Mounted<'a> {
    /// The path of the slot's `api` from the API's root: [Resource::path] goes on from there in the mounted API.
    pub api_path: &'a [u32],
    /// The path of the slot's `api` in the API around the slot: the end of [api_path](Self::api_path), all of it for
    /// the outermost slot.
    pub path_around: &'a [u32],
    /// The mounted API's model, learned from its backend when it came up (SRV-79): the [Resource::items] below the
    /// slot's `api` are its items, with the effects the backend declares. `None` while none is learned; the items
    /// are `None` then, since nothing is known of what the request does.
    pub api: Option<&'a ApiBundleOwned>,
    /// What names the mounted API (SRV-129). The slot refuses the request once it has an API with another tag, also
    /// while a [Pending] verdict is waited for. `None` when it isn't known.
    pub tag: Option<ApiTag>,
    /// Which load of the slot the module is. The same API loaded again has the same tag and another count: an approval
    /// to be kept for one module remembers both. A slot's presence may tell a client a higher count, after a link to
    /// the same module failed. `None` when it isn't known, and for a slot that counts none.
    pub load: Option<LoadCount>,
}

impl<'a> Mounted<'a> {
    /// The slot whose `api` is at `api_path`, serving the API `api` describes, in the API of the hook's root.
    pub fn new(api_path: &'a [u32], api: Option<&'a ApiBundleOwned>) -> Self {
        Mounted {
            api_path,
            path_around: api_path,
            api,
            tag: None,
            load: None,
        }
    }

    /// The same slot, its module named by `tag` and `load`.
    #[must_use]
    pub fn with_module(mut self, tag: Option<ApiTag>, load: Option<LoadCount>) -> Self {
        self.tag = tag;
        self.load = load;
        self
    }
}

/// The API known behind one mount slot of a request's path, for [mounts_on].
#[derive(Clone, Debug)]
pub struct Passed {
    /// The length of the path to the slot's `api`.
    pub at: usize,
    /// The model of the API there, `None` when it isn't known.
    pub api: Option<Arc<ApiBundleOwned>>,
    /// [Mounted::tag].
    pub tag: Option<ApiTag>,
    /// [Mounted::load].
    pub load: Option<LoadCount>,
}

/// The mount slots that `path` goes into as the hook sees them ([Resource::mounts]): `slots` as [walk] found them,
/// with what is known of the modules `passed`.
pub fn mounts_on<'a>(path: &'a [u32], slots: &[Slot<'a>], passed: &[Passed]) -> Vec<Mounted<'a>> {
    let mut around = 0;
    slots
        .iter()
        .map(|slot| {
            let module = passed.iter().find(|passed| passed.at == slot.at);
            let mut mounted = Mounted::new(&path[..slot.at], slot.api).with_module(
                module.and_then(|module| module.tag),
                module.and_then(|module| module.load),
            );
            mounted.path_around = &path[around..slot.at];
            around = slot.at;
            mounted
        })
        .collect()
}

impl<'a> Resource<'a> {
    /// A resource as a server or [Authorized] builds it.
    pub fn new(
        access: Access,
        place: &'a Place,
        path: Option<&'a [u32]>,
        multi: bool,
        items: Option<&'a [Step<'a>]>,
        api: Option<&'a ApiBundleOwned>,
    ) -> Self {
        Resource {
            access,
            place,
            path,
            multi,
            items,
            api,
            mount: None,
            mounts: &[],
            payload: None,
        }
    }

    /// The same resource, going through the mount slots `mounts`, the outermost first.
    #[must_use]
    pub fn with_mounts(mut self, mounts: &'a [Mounted<'a>]) -> Self {
        self.mounts = mounts;
        self.mount = mounts.last().copied();
        self
    }

    /// The same resource, carrying `payload` to its item.
    #[must_use]
    pub fn with_payload(mut self, payload: Option<Payload<'a>>) -> Self {
        self.payload = payload;
        self
    }

    /// The item the request names in the API's model, with the model it is in: below a mount slot's `api` the
    /// mounted API's ([Mounted::api]), else [api](Self::api). `None` without that model, for a path that names no
    /// item in it, and for a keyed array's companion or a mount slot's `presence`, which the model has no item of.
    pub fn item_model(&self) -> Option<(&'a ApiBundleOwned, &'a ApiItemOwned)> {
        let path = self.path?;
        let (bundle, path) = match self.mount {
            Some(mount) => (mount.api?, path.get(mount.api_path.len()..)?),
            None => (self.api?, path),
        };
        let (item, _) = *bundle.item_chain(path)?.last()?;
        Some((bundle, item))
    }

    /// The [payload](Self::payload) as compact ww_json text (INT-14) of at most `text_bytes_max` bytes, read with
    /// the [item_model](Self::item_model): an object of the arguments by name, or the value written. `None` for a
    /// request without a payload. Nothing is decoded or encoded unless this is called. The model is read as given: a
    /// type of another crate decodes only when that crate's definition is in-line and generic types are instantiated
    /// (`ww_self::inline`, `ww_self::generics::prepare`), as a client prepares the model a device sends.
    ///
    /// # Errors
    ///
    /// [PayloadTextError] without a model of the item, or when the payload doesn't decode as its type.
    #[cfg(feature = "json")]
    pub fn payload_text(
        &self,
        text_bytes_max: usize,
    ) -> Result<Option<PayloadText>, PayloadTextError> {
        let Some(payload) = &self.payload else {
            return Ok(None);
        };
        let (bundle, item) = self.item_model().ok_or(PayloadTextError::NoModel)?;
        text::render(payload, bundle, item, text_bytes_max).map(Some)
    }

    /// The last item on the way: the one the request names.
    pub fn item(&self) -> Option<&Step<'a>> {
        self.items.and_then(<[Step<'a>]>::last)
    }

    /// Effects of the item the request names, [Effects::NONE] for a level or without the items.
    pub fn effects(&self) -> Effects {
        self.item().map_or(Effects::NONE, |step| step.effects)
    }
}

/// Longest [Denied::reason], in bytes: a longer one is cut at a character boundary. The reason goes back to the caller
/// in the error answer, so it stays a short line.
pub const DENY_REASON_BYTES_MAX: usize = 256;

/// The answer of [Authorize::check] that refuses a request: it is answered `ErrorKind::Denied` and doesn't run. A
/// [reason](Self::reason) reaches the caller, in the same process and over a link (SRV-94): it is for the person or
/// agent that asked, so it says what to do, never what only the server may know.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Denied {
    reason: Option<Cow<'static, str>>,
}

impl Denied {
    /// Denied without a reason.
    pub const fn new() -> Self {
        Denied { reason: None }
    }

    /// Denied for `reason`, cut to [DENY_REASON_BYTES_MAX] bytes at a character boundary.
    pub fn because(reason: impl Into<Cow<'static, str>>) -> Self {
        let mut reason = reason.into();
        if reason.len() > DENY_REASON_BYTES_MAX {
            let end = reason.floor_char_boundary(DENY_REASON_BYTES_MAX);
            match &mut reason {
                Cow::Borrowed(text) => *text = &text[..end],
                Cow::Owned(text) => text.truncate(end),
            }
        }
        Denied {
            reason: Some(reason),
        }
    }

    /// Why the request was denied, as the hook said it: text of a peer when a client read it, to escape before a
    /// terminal shows it (as [Display](fmt::Display) does).
    pub fn reason(&self) -> Option<&str> {
        self.reason.as_deref()
    }

    /// The reason, taken out.
    pub fn into_reason(self) -> Option<Cow<'static, str>> {
        self.reason
    }
}

/// `denied: only reads`; control characters of the reason are escaped (`\u{1b}`): a reason a client read may come
/// from a peer, and must not drive the terminal it is printed to.
impl fmt::Display for Denied {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("denied")?;
        let Some(reason) = &self.reason else {
            return Ok(());
        };
        f.write_str(": ")?;
        for c in reason.chars() {
            if c.is_control() {
                write!(f, "{}", c.escape_unicode())?;
            } else {
                fmt::Write::write_char(f, c)?;
            }
        }
        Ok(())
    }
}

impl std::error::Error for Denied {}

impl From<Denied> for crate::call::Error {
    /// `call::ErrorKind::Denied` with the [Denied] as its cause, read back by [call::Error::deny_reason](
    /// crate::call::Error::deny_reason).
    fn from(denied: Denied) -> Self {
        crate::call::Error::denied(denied)
    }
}

/// An answer that comes later: a future of a [Verdict], usually `Ok(())` (allowed) or `Err(Denied)`. It owns what it
/// needs, since the [Resource] it was asked about lives only as long as the check: a pending approval copies the
/// description a person reads. Dropping it (the call's deadline ran out, the caller cancelled or went away) withdraws
/// the question.
pub struct Pending(Pin<Box<dyn Future<Output = Verdict> + Send + 'static>>);

impl Pending {
    /// The verdict `answer` gives when it completes: a `Result<(), Denied>` or a [Verdict] ([Verdict::AllowFor] for
    /// an approval that names who approved).
    pub fn new<V: Into<Verdict>>(answer: impl Future<Output = V> + Send + 'static) -> Self {
        Pending(Box::pin(async move { answer.await.into() }))
    }
}

impl Future for Pending {
    type Output = Verdict;

    fn poll(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Self::Output> {
        self.0.as_mut().poll(cx)
    }
}

impl fmt::Debug for Pending {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("Pending")
    }
}

/// What [Authorize::check] answers.
#[derive(Debug)]
#[must_use]
pub enum Verdict {
    /// The request runs.
    Allow,
    /// The request runs on behalf of an application's [Principal] (SRV-95): the person who approved an agent's call.
    /// The handler reads it in its [CallContext::principal], and a mount forwards it to the backend.
    AllowFor(Principal),
    /// The request is answered `Denied`, with the [Denied::reason] if any, and doesn't run.
    Deny(Denied),
    /// The answer comes later: the request waits for it, within its deadline, then runs or is denied.
    Pending(Pending),
}

impl Verdict {
    /// The answer, waited for when it is pending: the [Principal] the request runs for, if the hook named one.
    ///
    /// # Errors
    ///
    /// [Denied] when the hook denied, at once or later.
    pub async fn resolve(self) -> Result<Option<Principal>, Denied> {
        let mut verdict = self;
        loop {
            match verdict {
                Verdict::Allow => return Ok(None),
                Verdict::AllowFor(principal) => return Ok(Some(principal)),
                Verdict::Deny(denied) => return Err(denied),
                Verdict::Pending(pending) => verdict = pending.await,
            }
        }
    }

    /// This verdict and `then`'s, for a request that takes both: a denial by either denies it, and the last
    /// [Principal] named is the one it runs for. `then` isn't asked after a denial.
    pub fn and_then(self, then: impl FnOnce() -> Verdict) -> Verdict {
        match self {
            Verdict::Deny(denied) => Verdict::Deny(denied),
            Verdict::Allow => then(),
            first @ (Verdict::AllowFor(_) | Verdict::Pending(_)) => match then() {
                Verdict::Allow => first,
                Verdict::Deny(denied) => Verdict::Deny(denied),
                second @ Verdict::AllowFor(_) if !matches!(first, Verdict::Pending(_)) => second,
                second => Verdict::Pending(Pending::new(async move {
                    let first = match first.resolve().await {
                        Ok(principal) => principal,
                        Err(denied) => return Verdict::Deny(denied),
                    };
                    match second.resolve().await {
                        Ok(second) => second.or(first).map_or(Verdict::Allow, Verdict::AllowFor),
                        Err(denied) => Verdict::Deny(denied),
                    }
                })),
            },
        }
    }
}

impl From<Result<(), Denied>> for Verdict {
    fn from(answer: Result<(), Denied>) -> Self {
        match answer {
            Ok(()) => Verdict::Allow,
            Err(denied) => Verdict::Deny(denied),
        }
    }
}

impl From<Denied> for Verdict {
    fn from(denied: Denied) -> Self {
        Verdict::Deny(denied)
    }
}

impl From<Pending> for Verdict {
    fn from(pending: Pending) -> Self {
        Verdict::Pending(pending)
    }
}

/// Decides whether a request may run: asked for every request of every connection of a host server, before its
/// handler, and for every call through [Authorized], before the implementation.
///
/// `call` is who asked as the transport saw it ([Peer](crate::Peer): a unix user, a key, an address; `Local` in the
/// same process), with the request's seq, priority, trace and deadline. A denied request is answered with
/// `ErrorKind::Denied` (`err_seq::REQUEST_DENIED` on the wire, `call::ErrorKind::Denied` in the same process) and
/// nothing runs; the caller learns nothing else. A request a server can't place (malformed, or of a kind from a newer
/// version) is denied without asking.
///
/// A check is quick and doesn't block: a policy answers at once, a question to a person answers
/// [Verdict::Pending]. [from_fn] makes a hook of a closure; `&A`, `Box<A>` and `Arc<A>` of a hook are hooks, so one
/// `Arc` serves a server and local wrappers together.
///
/// ```
/// use wire_weaver::authorize::{Access, Denied, Resource, from_fn};
/// use wire_weaver::{CallContext, Peer};
///
/// let only_reads_for_others = from_fn(|call: &CallContext, resource: &Resource<'_>| match call.peer {
///     Peer::Local => Ok(()),
///     _ if resource.access == Access::Read => Ok(()),
///     _ => Err(Denied::because("only reads, for other users")),
/// });
/// ```
pub trait Authorize {
    /// Whether `call` may do what `resource` says.
    fn check(&self, call: &CallContext, resource: &Resource<'_>) -> Verdict;
}

impl<A: Authorize + ?Sized> Authorize for &A {
    fn check(&self, call: &CallContext, resource: &Resource<'_>) -> Verdict {
        (**self).check(call, resource)
    }
}

impl<A: Authorize + ?Sized> Authorize for Box<A> {
    fn check(&self, call: &CallContext, resource: &Resource<'_>) -> Verdict {
        (**self).check(call, resource)
    }
}

impl<A: Authorize + ?Sized> Authorize for Arc<A> {
    fn check(&self, call: &CallContext, resource: &Resource<'_>) -> Verdict {
        (**self).check(call, resource)
    }
}

/// A hook of a closure, see [from_fn].
#[derive(Clone, Copy)]
pub struct FromFn<F>(F);

impl<F> fmt::Debug for FromFn<F> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("FromFn")
    }
}

/// A hook that calls `f`, which answers a `Result<(), Denied>`, a [Denied], a [Pending] or a [Verdict].
pub fn from_fn<F, R>(f: F) -> FromFn<F>
where
    F: Fn(&CallContext, &Resource<'_>) -> R,
    R: Into<Verdict>,
{
    FromFn(f)
}

impl<F, R> Authorize for FromFn<F>
where
    F: Fn(&CallContext, &Resource<'_>) -> R,
    R: Into<Verdict>,
{
    fn check(&self, call: &CallContext, resource: &Resource<'_>) -> Verdict {
        (self.0)(call, resource).into()
    }
}

/// An implementation of an API's local trait (CLT-57) behind an [Authorize] hook (SRV-72): every function asks the
/// hook with the call's `CallContext`, the item's path (array indices included) and the items on the way, then
/// forwards to `T`, or answers `ErrorKind::Denied`. A call in the same process passes the check a remote one does
/// (the same hook given to `wire_weaver_server::Server::authorize` sees the same path and items, and the same
/// payload bytes, encoded only when the hook asks for them).
///
/// `ww_codegen!(.., local_trait = "..")` implements every level's trait for it: a nested level's accessor gives the
/// level's implementation wrapped with the same hook (`Authorized<T::Sub<'_>, &A>`), so a level and its arrays are
/// checked too. Reaching a level asks nothing; its functions do.
pub struct Authorized<T, A> {
    inner: T,
    hook: A,
    /// The levels on the way from the root to this one.
    at: Vec<Step<'static>>,
    /// The API's model the hook reads payloads with ([Resource::api]).
    api: Option<Arc<ApiBundleOwned>>,
}

impl<T: fmt::Debug, A> fmt::Debug for Authorized<T, A> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Authorized")
            .field("inner", &self.inner)
            .field("at", &self.at)
            .finish_non_exhaustive()
    }
}

impl<T, A: Authorize> Authorized<T, A> {
    /// The API's root implementation `inner`, its calls asked of `hook`.
    pub fn new(inner: T, hook: A) -> Self {
        Authorized {
            inner,
            hook,
            at: Vec::new(),
            api: None,
        }
    }

    /// The same wrapper, giving the hook the API's model `api` ([Resource::api]), so that it can read a call's
    /// [payload](Resource::payload) by its types ([Resource::payload_text]). The model of the root the wrapper
    /// stands for: `ww_codegen!(.., bundle = "no_docs")` writes it as a byte const (API-73), to be prepared as
    /// [Resource::payload_text] says when its types come from other crates.
    #[must_use]
    pub fn with_api(mut self, api: Arc<ApiBundleOwned>) -> Self {
        self.api = Some(api);
        self
    }

    /// The implementation calls are forwarded to, unchecked.
    pub fn inner(&self) -> &T {
        &self.inner
    }

    /// The implementation, unwrapped.
    pub fn into_inner(self) -> T {
        self.inner
    }

    /// The hook.
    pub fn hook(&self) -> &A {
        &self.hook
    }

    /// The level `inner` reached from this one through `step`, behind the same hook. Generated code calls it.
    #[doc(hidden)]
    pub fn __level<C>(&self, inner: C, step: Step<'static>) -> Authorized<C, &A> {
        let mut at = self.at.clone();
        at.push(step);
        Authorized {
            inner,
            hook: &self.hook,
            at,
            api: self.api.clone(),
        }
    }

    /// The mount slot `view` reached from this level through `step` (the slot's item, its element index included),
    /// asking the same hook before each of its requests. Generated code calls it.
    #[doc(hidden)]
    pub fn __slot<'s>(
        &'s self,
        view: crate::slot::SlotView<'s>,
        step: Step<'static>,
    ) -> crate::slot::SlotView<'s>
    where
        A: Sync,
    {
        let mut at = self.at.clone();
        at.push(step);
        view.__gated(&self.hook, at)
    }

    /// The hook's verdict on `access` to the item `steps` lead to from this level, carrying `payload`. Generated
    /// code calls it.
    #[doc(hidden)]
    pub fn __check(
        &self,
        cx: &CallContext,
        access: Access,
        steps: &[Step<'static>],
        payload: Option<Payload<'_>>,
    ) -> Verdict {
        let items = self.at.iter().chain(steps).copied().collect::<Vec<_>>();
        let path = items
            .iter()
            .flat_map(|step| core::iter::once(step.id).chain(step.index))
            .collect::<Vec<_>>();
        let place = Place::Absolute(path);
        let Place::Absolute(path) = &place else {
            unreachable!("built absolute above")
        };
        self.hook.check(
            cx,
            &Resource::new(
                access,
                &place,
                Some(path),
                false,
                Some(&items),
                self.api.as_deref(),
            )
            .with_payload(payload),
        )
    }
}

/// What a walk of a request's path through an API's model finds ([walk]).
#[derive(Clone, Debug)]
#[non_exhaustive]
pub struct Walk<'a> {
    /// The items on the way ([Resource::items]); `None` when the path names nothing in the model, or goes below a
    /// mount slot whose API isn't known.
    pub items: Option<Vec<Step<'a>>>,
    /// The mount slots it goes below, the outermost first. One whose API isn't known ends the walk.
    pub slots: Vec<Slot<'a>>,
}

/// A mount slot that a [walk] went below.
#[derive(Clone, Copy, Debug)]
#[non_exhaustive]
pub struct Slot<'a> {
    /// The length of the path to the slot's `api`.
    pub at: usize,
    /// The mounted API the items below the slot are from.
    pub api: Option<&'a ApiBundleOwned>,
}

impl<'a> Slot<'a> {
    /// The slot whose `api` is at a path of the length `at`, with the API `api` when it is known.
    pub fn new(at: usize, api: Option<&'a ApiBundleOwned>) -> Self {
        Slot { at, api }
    }
}

/// The items `path` goes through in `api`, as the hook sees them ([Resource::items]): a keyed array's companion
/// (`index_of`, `key[]`, `keys`) is a step of its own, `read` like every one of its items, and so is a mount slot's
/// `presence` or `api`. Below a slot's `api` the walk goes on in the API that `mounted` answers for the path to it,
/// with the effects its backend declares (SRV-79), and so on in the slots of that one (SRV-130). For `None` the items
/// are `None`.
pub fn walk<'a>(
    api: &'a ApiBundleOwned,
    path: &[u32],
    mounted: impl Fn(&[u32]) -> Option<&'a ApiBundleOwned>,
) -> Walk<'a> {
    let mut walk = Walk {
        items: None,
        slots: Vec::new(),
    };
    let mut steps = Vec::new();
    let mut bundle = api;
    let mut level = &api.root;
    let mut rest = path;
    while let Some((id, after)) = rest.split_first() {
        let Some(item) = level.items.iter().find(|i| i.id.0 == *id) else {
            return walk;
        };
        let (index, after) = match (item.is_array(), after.split_first()) {
            (true, Some((index, after))) => (Some(*index), after),
            _ => (None, after),
        };
        steps.push(Step::new(
            &item.ident,
            item.id.0,
            index,
            item.effects(),
            item.meta.as_ref(),
        ));
        rest = after;
        if rest.is_empty() {
            break;
        }
        if let ApiItemKindOwned::Keys { .. } = item.kind {
            walk.items = keys_step(rest).map(|step| {
                steps.push(step);
                steps
            });
            return walk;
        }
        if let ApiItemKindOwned::Mount { .. } = item.kind {
            let Some((&op, after)) = rest.split_first() else {
                return walk;
            };
            let Some(ident) = mount::item_name(op) else {
                return walk;
            };
            if op == mount::PRESENCE {
                if after.is_empty() {
                    steps.push(Step::new(ident, op, None, Effects::READ, None));
                    walk.items = Some(steps);
                }
                return walk;
            }
            // the slot's `api`: the root of the mounted API, a level that does nothing by itself
            steps.push(Step::new(ident, op, None, Effects::NONE, None));
            rest = after;
            if rest.is_empty() {
                break;
            }
            let at = path.len() - rest.len();
            let api = mounted(&path[..at]);
            walk.slots.push(Slot { at, api });
            let Some(api) = api else {
                return walk;
            };
            bundle = api;
            level = &api.root;
            continue;
        }
        let Ok(next) = item.get_as_level(bundle) else {
            return walk;
        };
        level = next;
    }
    walk.items = Some(steps);
    walk
}

/// The step of a keyed array's companion at `rest`, the path below the array.
fn keys_step<'a>(rest: &[u32]) -> Option<Step<'a>> {
    let (&op, after) = rest.split_first()?;
    let ident = keys::item_name(op)?;
    let (index, after) = match (op == keys::KEY, after.split_first()) {
        (true, Some((index, after))) => (Some(*index), after),
        _ => (None, after),
    };
    after
        .is_empty()
        .then(|| Step::new(ident, op, index, Effects::READ, None))
}

#[cfg(test)]
mod tests {
    use std::sync::Mutex;

    use super::*;

    fn resolved(verdict: Verdict) -> Result<Option<Principal>, Denied> {
        futures_lite::future::block_on(verdict.resolve())
    }

    fn later(verdict: Verdict) -> Verdict {
        Verdict::Pending(Pending::new(async move { verdict }))
    }

    #[test]
    fn both_verdicts_must_allow() {
        let (one, two) = (Principal(1), Principal(2));
        let deny = || Verdict::Deny(Denied::because("no"));
        type Make = fn(Verdict) -> Verdict;
        let ways: [Make; 2] = [|v| v, later];
        for first in ways {
            for second in ways {
                let both = |a, b| resolved(first(a).and_then(|| second(b)));
                assert_eq!(both(Verdict::Allow, Verdict::Allow).unwrap(), None);
                let named = both(Verdict::AllowFor(one), Verdict::Allow);
                assert_eq!(named.unwrap(), Some(one));
                let named = both(Verdict::Allow, Verdict::AllowFor(two));
                assert_eq!(named.unwrap(), Some(two));
                let named = both(Verdict::AllowFor(one), Verdict::AllowFor(two));
                assert_eq!(named.unwrap(), Some(two));
                assert!(both(deny(), Verdict::Allow).is_err());
                assert!(both(Verdict::Allow, deny()).is_err());
                assert!(both(Verdict::AllowFor(one), deny()).is_err());
            }
        }
        let denied = deny().and_then(|| panic!("asked after a denial"));
        assert!(matches!(denied, Verdict::Deny(_)));
    }

    #[test]
    fn levels_add_their_steps_to_the_path() {
        let seen = Arc::new(Mutex::new(Vec::new()));
        let record = seen.clone();
        let hook = from_fn(move |_: &CallContext, resource: &Resource<'_>| {
            record.lock().expect("not poisoned").push((
                resource.path.map(<[u32]>::to_vec),
                resource.item().map(|s| s.ident.to_owned()),
                resource.effects(),
            ));
            if resource.effects().is_read() {
                Ok(())
            } else {
                Err(Denied::new())
            }
        });
        let root = Authorized::new((), hook);
        let unit = root.__level((), Step::new("unit", 2, Some(7), Effects::NONE, None));
        let cx = CallContext::local();
        let read = Step::new("id", 0, None, Effects::READ, None);
        assert!(matches!(
            unit.__check(&cx, Access::Call, &[read], None),
            Verdict::Allow
        ));
        let edit = Step::new("level", 1, None, Effects::EDIT, None);
        assert!(matches!(
            unit.__check(&cx, Access::Write, &[edit], None),
            Verdict::Deny(_)
        ));
        assert_eq!(
            *seen.lock().expect("not poisoned"),
            [
                (Some(vec![2, 7, 0]), Some("id".to_owned()), Effects::READ),
                (Some(vec![2, 7, 1]), Some("level".to_owned()), Effects::EDIT),
            ]
        );
    }

    #[test]
    fn a_reason_is_cut_at_a_character_boundary() {
        let long = format!("a{}", "\u{e9}".repeat(DENY_REASON_BYTES_MAX));
        let denied = Denied::because(long);
        let reason = denied.reason().expect("a reason");
        assert_eq!(
            reason.len(),
            DENY_REASON_BYTES_MAX - 1,
            "the last whole character"
        );
        assert_eq!(
            Denied::because("ask the owner").to_string(),
            "denied: ask the owner"
        );
        assert_eq!(Denied::new().reason(), None);
    }

    #[test]
    fn a_reason_cannot_drive_the_terminal() {
        let denied = Denied::because("no\u{1b}[2J\nmore");
        assert_eq!(denied.reason(), Some("no\u{1b}[2J\nmore"));
        assert_eq!(denied.to_string(), "denied: no\\u{1b}[2J\\u{a}more");
    }

    #[test]
    fn a_pending_verdict_resolves_to_its_answer() {
        let block = |f: Pending| {
            // a ready future: one poll answers
            let waker = std::task::Waker::noop();
            let mut cx = Context::from_waker(waker);
            let mut f = Box::pin(Verdict::Pending(f).resolve());
            match f.as_mut().poll(&mut cx) {
                Poll::Ready(r) => r,
                Poll::Pending => panic!("a ready answer"),
            }
        };
        assert_eq!(block(Pending::new(async { Ok(()) })), Ok(None));
        assert_eq!(
            block(Pending::new(async { Err(Denied::new()) })),
            Err(Denied::new())
        );
        let approver = Principal(7);
        assert_eq!(
            block(Pending::new(async move { Verdict::AllowFor(approver) })),
            Ok(Some(approver))
        );
        // a pending answer that is pending again resolves through both
        let twice =
            Pending::new(async { Verdict::Pending(Pending::new(async { Err(Denied::new()) })) });
        assert_eq!(block(twice), Err(Denied::new()));
    }
}
