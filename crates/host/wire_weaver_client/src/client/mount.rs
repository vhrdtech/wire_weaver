//! Mount slots (SRV-76): `mount!(hub)` and the elements of `mounts!(ext)`, levels whose API is known only at run
//! time. A [MountSlot] reads the slot's `presence` and names the path of the mounted API's root, which a view of the
//! mounted API prefixes its own paths with.

use crate::blocking::off_runtime;
use crate::client::keyed::{as_ref, path_mut, to_owned};
use crate::client::mount_tags::{MountBinding, MountFacts, MountTags, ViewState};
use crate::client::observe::{
    LevelUpdate, ObserveEvent, Observer, PreparedObserve, Second, on_change,
};
use crate::client::prepared_connection::{learn_mounted, publish_mounted};
use crate::config::IntrospectBundle;
use crate::device_info::DeviceApiInfo;
use crate::event_loop::commander::WeakCommander;
use crate::rt::StdInstant as Instant;
use crate::{ClientLine, Commander, DynConfig, Error, PreparedRead, WwClient};
use std::borrow::Cow;
use std::collections::BTreeMap;
use std::sync::Arc;
use std::time::Duration;
use tokio::sync::{AcquireError, Semaphore, watch};
use tracing::{debug, warn};
use wire_weaver::prelude::UNib32;
use wire_weaver::shrink_wrap::option_any_vec::OptionAnyVec;
use wire_weaver::shrink_wrap::{
    BufReader, DeserializeShrinkWrapOwned, ElementSize, Error as ShrinkWrapError,
};
use wire_weaver::ww_api::mount::MountPresenceOwned;
use ww_client_server::{PathKind, PathKindOwned, ResourceIndex};
use ww_self::mount::{API, PRESENCE};
use ww_version::ApiHashOwned;

/// How often a view asks again what is mounted when another module came while it learned the API.
const LEARN_TRIES_MAX: usize = 4;

/// A mount slot of the connected device: generated `<slot>()` and `<slots>_by(&name)` accessors hand one out.
pub struct MountSlot<'c> {
    /// Knows the API that [Self::slot] is a path in.
    cmd: Cow<'c, Commander>,
    /// Path of the slot's level as the client names it, before the Commander resolves it.
    slot: PathKindOwned,
}

impl Commander {
    /// The mount slot whose level is at `slot`.
    pub fn mount_slot(&self, slot: PathKind<'_>) -> Result<MountSlot<'_>, Error> {
        MountSlot::in_api(Cow::Borrowed(self), slot)
    }
}

impl<'c> MountSlot<'c> {
    /// The slot at `slot` in the API with the tags `found`, an error once `cmd` knows another one.
    pub(crate) fn found(
        cmd: &'c Commander,
        found: Option<&MountTags>,
        slot: PathKind<'_>,
    ) -> Result<Self, Error> {
        Self::in_api(cmd.as_found(found)?, slot)
    }

    /// The slot at `slot` in the API `cmd` knows, for generated code.
    #[doc(hidden)]
    pub fn in_api(cmd: Cow<'c, Commander>, slot: PathKind<'_>) -> Result<Self, Error> {
        Ok(MountSlot {
            cmd,
            slot: to_owned(slot)?,
        })
    }

    /// Path of the slot's level.
    pub fn path(&self) -> &PathKindOwned {
        &self.slot
    }

    /// Path of the mounted API's root: a request to this path plus the mounted API's own path reaches the backend
    /// with the slot's part taken off, an `Introspect` at it asks for the backend's introspection data.
    pub fn api_path(&self) -> PathKindOwned {
        self.sub(API)
    }

    /// Reads whether a backend is mounted, and which API it serves (its crate, version, hashes and wire version).
    pub fn presence(&self) -> PreparedRead<MountPresenceOwned> {
        self.cmd.prepare_read(as_ref(&self.sub(PRESENCE)))
    }

    fn sub(&self, id: u32) -> PathKindOwned {
        let mut path = self.slot.clone();
        path_mut(&mut path).push(ResourceIndex::new(UNib32(id)));
        path
    }
}

/// A view of the API mounted at a slot (CLT-84): requests through [Self::commander] go to the slot's `api` with their
/// path in the mounted API, checked against that API's own facts (introspection data, hash, global trait paths),
/// learned from the backend, never the device's. The view follows the slot's `presence` while one of its clones
/// lives: it learns the API when a backend comes `Up`, again when its hashes change (CLT-81 per mount), and resumes
/// its streams, sinks and observers on the first `Up` after the link came back. [Self::status] tells the program,
/// apart from the link's state.
///
/// At a slot that counts its loads each request names the API it was built for (SRV-129), and the slot refuses the ones
/// for another API: they fail with [Error::MountChanged] and are never sent again. The view learns the API anew and
/// refuses calls itself meanwhile. A commit of values staged in a module that was replaced fails with
/// [Error::StagedLost].
#[derive(Clone)]
pub struct MountView {
    /// The link's Commander: reads the slot's `presence`.
    link: Commander,
    /// The view's Commander: the slot's `api` in front of every path, the mounted API's facts.
    view: Commander,
    /// Path of the slot's level as the device names it.
    slot: Vec<ResourceIndex>,
    /// What requests to the slot's own items are built for: the API the slot is in.
    outer: MountBinding,
    status: Status,
    learning: Learning,
}

/// The slot's presence as the view last handled it: `Up` once its API is learned. The view follows its slot while one of
/// these lives: a view of a slot further in keeps it for this one.
pub(crate) type Status = Arc<watch::Receiver<MountPresenceOwned>>;

/// The turn of who learns for a view, one at a time: its follower and callers of [MountView::learn]. Each reads the
/// presence in its turn, so an older one never puts back the facts of an API that is gone.
type Learning = Arc<Semaphore>;

/// The parts of a view before it follows its slot.
struct Parts {
    link: Commander,
    view: Commander,
    slot: Vec<ResourceIndex>,
    outer: MountBinding,
    learning: Learning,
}

impl MountSlot<'_> {
    /// A view of the API mounted at this slot, its API learned when a backend is mounted now, following the slot
    /// from then on (see [MountView]). Needs a tokio runtime, which runs the follower.
    /// The view knows no client API: the dynamic client's, or a tool's that walks the mounted API's introspection data.
    pub async fn view(&self) -> Result<MountView, Error> {
        self.parts()?.start().await
    }

    /// Blocking variant of [Self::view], from outside an async task with a tokio runtime entered.
    pub fn view_blocking(&self) -> Result<MountView, Error> {
        self.parts()?.start_blocking()
    }

    /// A view of the API mounted at this slot for a generated client of `line` (its `client_line()`): calls are
    /// checked against the mounted API as a connect checks them against a device's, and the client is made with its
    /// generated `on_mount(&view)`. Otherwise as [Self::view].
    pub async fn view_for(&self, line: &ClientLine) -> Result<MountView, Error> {
        let mut parts = self.parts()?;
        let client = client_bundle(line.clone(), parts.view.resolver);
        parts.view.set_client_introspect(off_runtime(client).await?);
        parts.start().await
    }

    /// Blocking variant of [Self::view_for].
    pub fn view_for_blocking(&self, line: &ClientLine) -> Result<MountView, Error> {
        let mut parts = self.parts()?;
        let client = client_bundle(line.clone(), parts.view.resolver);
        parts.view.set_client_introspect(client()?);
        parts.start_blocking()
    }

    fn parts(&self) -> Result<Parts, Error> {
        // before the path is resolved: a slot that moved since refuses the requests, instead of taking them
        let outer = self.cmd.binding(&self.cmd.facts());
        let (slot, _) = self.cmd.to_ww_client_server_path(as_ref(&self.slot))?;
        let PathKindOwned::Absolute { path: slot } = slot else {
            return Err(Error::User(format!(
                "a mount view needs the slot's absolute path, got {slot:?}"
            )));
        };
        let mut api = slot.clone();
        api.push(ResourceIndex::new(UNib32(API)));
        let view = self.cmd.mount_view(api, outer.clone());
        Ok(Parts {
            // the view outlives this: its link follows the API the slot is in
            link: self.cmd.live(),
            view,
            slot,
            outer,
            learning: Arc::new(Semaphore::new(1)),
        })
    }
}

/// Makes the introspection data of a generated client of `line`, with what it left out put back: reads snapshots.
fn client_bundle(
    line: ClientLine,
    resolver: &'static ww_snapshots::Resolver,
) -> impl FnOnce() -> Result<IntrospectBundle, Error> + Send + 'static {
    move || {
        IntrospectBundle::from_client(line.ww_self_bytes, line.api_hash, line.detail, resolver)
            .map_err(|e| Error::Other(format!("{e:#}")))
    }
}

impl Parts {
    async fn start(self) -> Result<MountView, Error> {
        let observer = self.observe().subscribe().await?;
        let presence = self.learn().await?;
        self.follow(observer, presence)
    }

    fn start_blocking(self) -> Result<MountView, Error> {
        let observer = self.observe().subscribe_blocking()?;
        let presence = self.learn_blocking()?;
        self.follow(observer, presence)
    }

    /// Observing the slot's `presence`, on the link.
    fn observe(&self) -> PreparedObserve<PresenceUpdate, MountPresenceOwned> {
        let modes = DynConfig(BTreeMap::from([(PRESENCE, on_change(Duration::ZERO))]));
        let mut observe = self.link.prepare_observe(
            as_ref(&PathKindOwned::Absolute {
                path: self.slot_in_link().to_vec(),
            }),
            modes,
            |update: PresenceUpdate| update.0,
        );
        observe.transport.mount = self.outer.clone();
        observe
    }

    /// Path of the slot's level in the link's API: the link puts the path of its own root in front, as for any request.
    fn slot_in_link(&self) -> &[ResourceIndex] {
        self.slot
            .strip_prefix(self.link.prefix())
            .expect("the slot was found through the link")
    }

    fn presence_read(&self) -> PreparedRead<MountPresenceOwned> {
        let mut path = self.slot_in_link().to_vec();
        path.push(ResourceIndex::new(UNib32(PRESENCE)));
        let mut read = self
            .link
            .untimed()
            .prepare_read(as_ref(&PathKindOwned::Absolute { path }));
        read.transport_cmd_tx.mount = self.outer.clone();
        read
    }

    /// Reads the slot's `presence` and learns the API mounted there, see [learn_mounted].
    async fn learn(&self) -> Result<MountPresenceOwned, Error> {
        let _turn = self.learning.acquire().await.map_err(never_closed)?;
        let presence = self.presence_read().read().await;
        self.learned(presence).await
    }

    fn learn_blocking(&self) -> Result<MountPresenceOwned, Error> {
        let _turn =
            futures_lite::future::block_on(self.learning.acquire()).map_err(never_closed)?;
        let presence = self.presence_read().blocking_read();
        futures_lite::future::block_on(self.learned(presence))
    }

    /// Learns the API that `presence` names, read just now, and opens the view for requests again. After an error too,
    /// unless the API there is none for this view: then its requests are refused until the slot's presence changes.
    async fn learned(
        &self,
        presence: Result<MountPresenceOwned, Error>,
    ) -> Result<MountPresenceOwned, Error> {
        let learned = match presence {
            Ok(presence) => self.settle(presence).await,
            Err(e) => Err(e),
        };
        let is_for_good = matches!(
            learned,
            Err(Error::ReconnectedOnAnotherLine { .. } | Error::HelloWireMismatch { .. })
        );
        if !is_for_good && let Some(state) = self.view.view_state() {
            state.not_refused();
        }
        learned
    }

    /// Learns the API that `presence` names, or the one that came while it was learned: the facts and the tags of the
    /// view are of one module.
    async fn settle(&self, mut presence: MountPresenceOwned) -> Result<MountPresenceOwned, Error> {
        for _ in 0..LEARN_TRIES_MAX {
            let Some(info) = self.mounted_info(&presence) else {
                return Ok(presence);
            };
            let mount = MountFacts::of(&self.outer.tags(), &presence);
            if mount.tags.is_tagged() {
                self.link.through_hub.takes_tags()?;
            }
            let Some(facts) = learn_mounted(&self.view, info).await? else {
                self.view.remount(mount);
                return Ok(presence);
            };
            // a slot that counts its loads tells when the module went that was asked for its API
            if mount.load.is_some() {
                let now = self.presence_read().read().await?;
                if !MountFacts::of(&self.outer.tags(), &now).is_same(&mount) {
                    presence = now;
                    continue;
                }
            }
            publish_mounted(&self.view, facts, mount);
            return Ok(presence);
        }
        Err(Error::Other(format!(
            "mount slot {:?}: another module came {LEARN_TRIES_MAX} times while its API was learned",
            self.slot
        )))
    }

    /// The device facts of the mounted API `presence` names, over the link's: `None` while the slot is empty.
    fn mounted_info(&self, presence: &MountPresenceOwned) -> Option<DeviceApiInfo> {
        let MountPresenceOwned::Up {
            api, hash, wire, ..
        } = presence
        else {
            return None;
        };
        let mut info = self.link.device_api_info();
        info.user_api_version = api.clone();
        info.user_api_hash = hash.clone();
        info.user_api_wire = *wire;
        Some(info)
    }

    /// The view, with a task that follows the slot's `presence` until the view's last clone is dropped.
    fn follow(
        self,
        observer: Observer<PresenceUpdate, MountPresenceOwned>,
        presence: MountPresenceOwned,
    ) -> Result<MountView, Error> {
        crate::rt::can_spawn().map_err(|e| Error::Unsupported {
            what: "a mount view",
            reason: format!("it follows its slot on a tokio runtime: {e}"),
        })?;
        let (tx, status) = watch::channel(presence);
        let status = Arc::new(status);
        let state = self.view.view_state().cloned();
        if let Some(state) = &state {
            state.set_status(&status);
        }
        let follower = Follower {
            link: self.link.downgrade(),
            view: self.view.downgrade(),
            state: state.ok_or_else(|| Error::Other("a mount view without a slot".into()))?,
            slot: self.slot.clone(),
            outer: self.outer.clone(),
            learning: self.learning.clone(),
            _around: self.link.view_state().and_then(|around| around.status()),
        };
        crate::rt::spawn(follower.run(observer, tx));
        Ok(MountView {
            link: self.link,
            view: self.view,
            slot: self.slot,
            outer: self.outer,
            status,
            learning: self.learning,
        })
    }
}

/// What follows a view's slot: handles of the link and the view that don't keep the connection open.
struct Follower {
    link: WeakCommander,
    view: WeakCommander,
    state: Arc<ViewState>,
    slot: Vec<ResourceIndex>,
    outer: MountBinding,
    learning: Learning,
    /// Keeps the view that the slot is in following its own one: what replaces that module takes this slot with it.
    _around: Option<Status>,
}

/// The hash of the API mounted in a slot with this presence.
fn mounted_hash(presence: &MountPresenceOwned) -> Option<&ApiHashOwned> {
    match presence {
        MountPresenceOwned::Up { hash, .. } => Some(&hash.no_docs),
        _ => None,
    }
}

/// Whether the module of the presence `now` is another than that of `before`, by the slot's count of its loads.
fn is_reloaded(before: &MountPresenceOwned, now: &MountPresenceOwned) -> bool {
    match (before, now) {
        (
            MountPresenceOwned::Up {
                load: Some(before), ..
            },
            MountPresenceOwned::Up {
                load: Some(now), ..
            },
        ) => before != now,
        _ => false,
    }
}

/// The view's [Learning] is never closed; its error is passed on all the same.
fn never_closed(e: AcquireError) -> Error {
    Error::Other(format!("a mount view's turn to learn: {e}"))
}

impl Follower {
    async fn run(
        self,
        mut observer: Observer<PresenceUpdate, MountPresenceOwned>,
        tx: watch::Sender<MountPresenceOwned>,
    ) {
        // the link went down since the view last handled an `Up`, or the module around the slot was replaced: the
        // streams wait for a resume
        let mut gap = false;
        loop {
            let event = tokio::select! {
                () = tx.closed() => return,
                event = observer.recv_event() => event,
                // the slot refused a request of the view: what is there now
                () = self.state.refused() => Ok(ObserveEvent::Dropped { events: 0 }),
            };
            if matches!(event, Ok(ObserveEvent::Resumed)) {
                // the slot holds in the API it is in now, else observing it had ended
                self.outer.move_to(&observer.mount());
                // the module there is a new instance, though its API and its load may be the same
                gap = true;
            }
            let fresh = match event {
                Ok(ObserveEvent::Update(observed)) => Some(observed.value),
                Ok(ObserveEvent::Disconnected) => {
                    gap = true;
                    continue;
                }
                // subscribed again, or updates were lost: what is there now
                Ok(ObserveEvent::Resumed | ObserveEvent::Dropped { .. }) => None,
                Ok(ObserveEvent::Ended) | Err(_) => return,
            };
            let Some(parts) = self.parts() else {
                return;
            };
            if gap {
                parts.view.forget_instance();
            }
            if let Some(fresh @ MountPresenceOwned::Up { .. }) = &fresh {
                // before the API is read: a commit from now on knows what the module before took with it
                let mount = MountFacts::of(&self.outer.tags(), fresh);
                if self.state.note_load(&mount) {
                    // learning compares with the load just noted, so it finds nothing new to forget
                    parts.view.forget_instance();
                }
            }
            let presence = match &fresh {
                Some(MountPresenceOwned::Up { .. }) | None => match parts.learn().await {
                    Ok(presence) => presence,
                    Err(e) if e.is_link_gone() => {
                        // as after `Disconnected`, which the observer tells too, unless it ends
                        debug!("mount slot {:?}: not learned, {e}", self.slot);
                        gap = true;
                        continue;
                    }
                    Err(e) => {
                        warn!(
                            "mount slot {:?}: the mounted API is not usable: {e}",
                            self.slot
                        );
                        continue;
                    }
                },
                Some(gone) => {
                    // its slot answers now
                    self.state.not_refused();
                    gone.clone()
                }
            };
            // what the update told of went already: the streams at the module there now are to be opened again
            gap |= fresh.is_some_and(|fresh| mounted_hash(&fresh) != mounted_hash(&presence));
            // a reload the slot counted, without an empty slot in between: the same for its streams
            gap |= is_reloaded(&tx.borrow(), &presence);
            let was_up = !gap && matches!(*tx.borrow(), MountPresenceOwned::Up { .. });
            if matches!(presence, MountPresenceOwned::Up { .. }) {
                if !was_up {
                    parts.view.forget_instance();
                    match parts.view.resume_streams().await {
                        Ok(n) if n > 0 => debug!("mount slot {:?}: {n} resumed", self.slot),
                        Ok(_) => {}
                        Err(e) if e.is_link_gone() => {
                            debug!("mount slot {:?}: streams wait, {e}", self.slot);
                            gap = true;
                            continue;
                        }
                        Err(e) => warn!("mount slot {:?}: streams not resumed: {e}", self.slot),
                    }
                }
                gap = false;
            }
            tx.send_replace(presence);
        }
    }

    fn parts(&self) -> Option<Parts> {
        Some(Parts {
            link: self.link.upgrade()?,
            view: self.view.upgrade()?,
            slot: self.slot.clone(),
            outer: self.outer.clone(),
            learning: self.learning.clone(),
        })
    }
}

impl MountView {
    /// The view's Commander: what a generated client of the mounted API, or the dynamic client, is built on. Its
    /// paths are in the mounted API, [Commander::device_api_info] and [Commander::device_introspect] describe it.
    pub fn commander(&self) -> &Commander {
        &self.view
    }

    /// A generated client of `line` on this view, what its `on_mount(&view)` returns: refused unless the view was made
    /// for that client ([MountSlot::view_for]), so that its calls are checked against the mounted API.
    pub fn client<T: WwClient>(&self, line: &ClientLine) -> Result<T, Error> {
        match self.view.client_introspect() {
            Some(client) if client.api_hash.no_docs == line.api_hash.no_docs => {
                T::try_from_cmd(self.view.clone())
            }
            _ => Err(Error::User(format!(
                "a client of {:?} needs a view made for it: MountSlot::view_for(&Client::client_line())",
                line.version
            ))),
        }
    }

    /// Path of the slot's level, as the device names it.
    pub fn slot_path(&self) -> &[ResourceIndex] {
        &self.slot
    }

    /// Path of the mounted API's root, as the device names it: the prefix of every request of the view.
    pub fn api_path(&self) -> &[ResourceIndex] {
        self.view.prefix()
    }

    /// Whether the view learned a mounted API, now or before the backend went.
    pub fn has_learned(&self) -> bool {
        self.view.has_learned()
    }

    /// The slot's presence as the view handled it last: `Up` once the API mounted there is learned, `Absent` while
    /// the slot is empty. It doesn't change while the link is down: [Commander::connection_state] tells that.
    pub fn status(&self) -> watch::Receiver<MountPresenceOwned> {
        watch::Receiver::clone(&self.status)
    }

    /// Reads the slot's `presence` and, when a backend is mounted, learns its API (CLT-81 per mount): the first time,
    /// or when its hashes changed since, as a reconnect learns a device's. On another API the view's kept streams,
    /// sinks and observers whose resource doesn't hold end, `const` values and keys are forgotten. The view does
    /// this itself whenever the slot's presence changes; returns the presence read.
    pub async fn learn(&self) -> Result<MountPresenceOwned, Error> {
        self.parts().learn().await
    }

    /// Blocking variant of [Self::learn], never to be called from an async task.
    pub fn learn_blocking(&self) -> Result<MountPresenceOwned, Error> {
        self.parts().learn_blocking()
    }

    fn parts(&self) -> Parts {
        Parts {
            link: self.link.clone(),
            view: self.view.clone(),
            slot: self.slot.clone(),
            outer: self.outer.clone(),
            learning: self.learning.clone(),
        }
    }
}

/// The `PropertyUpdate` of a slot's level: its `presence` when the update carries it.
#[derive(Debug, Default)]
pub(crate) struct PresenceUpdate(Option<MountPresenceOwned>);

impl DeserializeShrinkWrapOwned for PresenceUpdate {
    const ELEMENT_SIZE: ElementSize = ElementSize::Unsized;

    fn des_shrink_wrap_owned(rd: &mut BufReader<'_>) -> Result<Self, ShrinkWrapError> {
        let data = rd.read_raw_slice(rd.bytes_left())?;
        let mut slots = OptionAnyVec::new(data)?.iter();
        Ok(PresenceUpdate(slots.read_slot_owned(PRESENCE)?))
    }
}

impl LevelUpdate for PresenceUpdate {
    /// No values kept: the view keeps its status itself
    type Latest = ();
    type Config = DynConfig;

    fn update_latest(
        self,
        _latest: &mut (),
        _received: Instant,
        _t: Option<Second>,
        _sample_times: Option<&[Second]>,
    ) {
    }
}
