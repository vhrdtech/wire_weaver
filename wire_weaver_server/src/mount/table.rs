//! The mount table of a server (SRV-78): what is mounted where, whether each backend is up, and the traits of the
//! mounted APIs. Shared by every front connection's [Forwarder](super::Forwarder) and driven by [Mounts::run].

use std::collections::BTreeMap;
use std::fmt;
use std::future::{pending, poll_fn};
use std::sync::{Arc, Mutex};
use std::task::{Poll, Waker};
use std::time::Duration;

use futures_util::future::{select, select_all};
use futures_util::pin_mut;
use wire_weaver::shrink_wrap::{
    DeserializeShrinkWrap, DeserializeShrinkWrapOwned, SerializeShrinkWrap, UNib32, UVlq32Backfill,
};
use wire_weaver::ww_api::mount::{LoadCount, MountPresenceOwned};
use wire_weaver::ww_version::{ApiHashOwned, ApiHashPairOwned};
use ww_byte_stream::Target;
use ww_client_server::mount::ApiTag;
use ww_client_server::{
    Event, EventKind, PathKind, Priority, Request, RequestKind, ResourceIndex, StreamSideband,
};
use ww_device::{Clock, Instant};
use ww_link::DeviceInfoOwned;
use ww_self::ApiBundleOwned;

use super::connect::Connect;
use super::inner::{InnerApis, Learner};
use super::link::{BackendLink, LinkDown, LinkEvent, LinkParams, ServedApi, random_nonzero};
use super::routes::{InnerPath, Placed, Routes};
use crate::fanout::{Fanout, Subscription};
use crate::sync::locked;

/// The longest message a control link takes: introspection comes in small chunks.
const CONTROL_MESSAGE_LEN_MAX: usize = 64 * 1024;
/// The longest introspection data learned from a backend; a longer one is not learned.
pub(super) const INTROSPECTION_LEN_MAX: usize = 4 * 1024 * 1024;
/// Events a front connection may fall behind on before it is told it lagged.
const EVENTS_QUEUED_MAX: usize = 64;
/// The seq of a control link's introspection request, its first one. Those of the [Learner] come after it.
pub(super) const INTROSPECT_SEQ: u32 = 1;

/// How a slot reaches its backend, beside its [Connect]. Every effect of the mounted API passes the slot: the
/// server's `Authorize` hook limits its calls, seeing their effects (SRV-79).
#[derive(Clone, Debug)]
pub struct MountOptions {
    /// What the preamble asks for: `Target::Device("")`, the default, is the only API of a server's listener;
    /// `Target::Service(name)` one of several on one listener.
    pub target: Target,
    /// The slot's control link tries again this long after its backend went away or could not be reached: how soon
    /// a restarted backend is up again. 1 s by default.
    pub retry_after: Duration,
}

impl Default for MountOptions {
    fn default() -> Self {
        MountOptions {
            target: Target::Device(String::new()),
            retry_after: Duration::from_secs(1),
        }
    }
}

/// What changed in the mount table, as [Mounts::subscribe] tells it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum MountEvent {
    /// A backend was mounted at the slot whose `api` is at `api_path`; its presence is `Absent` until it is up.
    Mounted { api_path: Vec<ResourceIndex> },
    /// The slot's presence changed: its backend came up, or went away. A front connection's own link to the
    /// backend went with it.
    Presence { api_path: Vec<ResourceIndex> },
    /// Nothing is mounted at the slot any more.
    Unmounted { api_path: Vec<ResourceIndex> },
}

/// Turns a backend's introspection data (the bytes of its introspection stream, compressed or not) into its API,
/// with what it left out put back: `wire_weaver_client::decode_introspection` with a resolver does that. `None`:
/// nothing is learned, global paths don't reach into the slot.
pub type Learn = dyn Fn(&[u8]) -> Option<ApiBundleOwned> + Send + Sync;

/// The global trait paths into the mounted APIs, for [Server::mounts](crate::Server::mounts): every request whose
/// global path reaches into a slot goes on with the front's absolute path into it.
#[derive(Clone, Debug)]
pub struct MountRoutes(Arc<Mutex<Routes>>);

impl MountRoutes {
    /// The routes of a server whose own API is `own`, with nothing mounted.
    pub(crate) fn new(own: Arc<ApiBundleOwned>) -> Self {
        MountRoutes(Arc::new(Mutex::new(Routes::new(own))))
    }

    /// A backend at the slot whose `api` is at `api_path` came up serving `api`, whose tag is a made up one.
    #[cfg(test)]
    pub(crate) fn learned(&self, api_path: &[u32], api: Arc<ApiBundleOwned>) {
        let (_, tag) = announced(&ApiHashPairOwned {
            no_docs: ApiHashOwned {
                hash: vec![1, 2, 3, 4],
            },
            with_docs: ApiHashOwned { hash: Vec::new() },
        });
        locked(&self.0).traits.mount(&paths(api_path), api, tag);
    }

    /// The tag of what [learned](Self::learned) mounts.
    #[cfg(test)]
    pub(crate) fn learned_tag() -> ApiTag {
        let hash = ApiHashOwned {
            hash: vec![1, 2, 3, 4],
        };
        ApiTag::of_owned(&ApiHashPairOwned {
            no_docs: hash.clone(),
            with_docs: hash,
        })
        .expect("4 bytes")
    }

    /// Which slots `request` goes through, and which API each has ([Routes::place]).
    pub(crate) fn place(&self, request: &[u8], asked: &[InnerPath]) -> Placed {
        locked(&self.0).place(request, asked)
    }

    /// Asks the backend what its slot at `slot` has now, and waits until that is known, or known not to be told: never
    /// longer than the backend may take. At once when [Mounts::run] doesn't run.
    pub(crate) async fn learn(&self, slot: &InnerPath) {
        let question = locked(&self.0).ask(slot);
        let Some(question) = question else {
            return;
        };
        poll_fn(|cx| self.with_inner(|inner| inner.poll_answered(&slot.path, question, cx))).await;
    }

    /// Does `f` with what is known of the slots inside the backends' APIs.
    pub(super) fn with_inner<T>(&self, f: impl FnOnce(&mut InnerApis) -> T) -> T {
        f(&mut locked(&self.0).inner)
    }

    /// [MountedTraits::request_into_mount](super::MountedTraits::request_into_mount) of the current table; `None` when the request stays as it is, also when
    /// it doesn't decode (the dispatcher answers it).
    pub fn request_into_mount<'b>(&self, request: &[u8], buf: &'b mut [u8]) -> Option<&'b [u8]> {
        locked(&self.0)
            .traits
            .request_into_mount(request, buf)
            .ok()
            .flatten()
    }
}

/// The mount table: slots by the path of their `api`, each with how to reach its backend and whether it is up.
/// Clones share it.
pub struct Mounts<C: Connect> {
    table: Arc<Mutex<Table<C>>>,
    events: Fanout<MountEvent>,
    routes: MountRoutes,
    learn: Arc<Learn>,
}

impl<C: Connect> Clone for Mounts<C> {
    fn clone(&self) -> Self {
        Mounts {
            table: self.table.clone(),
            events: self.events.clone(),
            routes: self.routes.clone(),
            learn: self.learn.clone(),
        }
    }
}

impl<C: Connect> fmt::Debug for Mounts<C> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let table = locked(&self.table);
        f.debug_struct("Mounts")
            .field("slots", &table.slots.keys().collect::<Vec<_>>())
            .finish_non_exhaustive()
    }
}

struct Table<C> {
    slots: BTreeMap<Vec<u32>, Slot<C>>,
    /// Bumped on every mount and unmount, so that [Mounts::run] sees the change.
    version: u64,
    /// How often a backend came up, in any slot: [Up::id] of the last one.
    ups: u64,
    /// The load each slot announced last. Kept when nothing is mounted there any more: the next backend counts on. One
    /// entry for each path the program ever mounted at and that had a backend up.
    loads: BTreeMap<Vec<u32>, LoadCount>,
    /// [Mounts::run] waits on this for a change.
    waker: Option<Waker>,
}

/// One mounted slot.
pub(crate) struct Slot<C> {
    pub connector: Arc<C>,
    pub options: MountOptions,
    /// Tells this mount from an earlier one at the same slot.
    pub epoch: u64,
    pub presence: MountPresenceOwned,
    /// The backend, while it is up.
    pub up: Option<Up>,
    /// Why its control link last went down or failed to come up.
    pub last_down: Option<String>,
}

impl<C: Connect> Mounts<C> {
    /// An empty table of a server whose own API is `own`: its traits come first for global paths.
    pub fn new(own: Arc<ApiBundleOwned>) -> Self {
        Mounts {
            table: Arc::new(Mutex::new(Table {
                slots: BTreeMap::new(),
                version: 0,
                ups: 0,
                loads: BTreeMap::new(),
                waker: None,
            })),
            events: Fanout::new(EVENTS_QUEUED_MAX),
            routes: MountRoutes::new(own),
            learn: Arc::new(decode_as_sent),
        }
    }

    /// Learn each backend's API with `learn` instead of decoding its introspection data as sent. It runs inside
    /// [run](Self::run): one that reads files or fetches holds up the table's other slots meanwhile.
    #[must_use]
    pub fn learn_with(
        mut self,
        learn: impl Fn(&[u8]) -> Option<ApiBundleOwned> + Send + Sync + 'static,
    ) -> Self {
        self.learn = Arc::new(learn);
        self
    }

    /// Mount the backend `connector` reaches at the slot whose `api` is at `api_path` (`[hub, 1]` for `mount!(hub)`,
    /// `[ext, index, 1]` for an element of `mounts!(ext)`), replacing what was mounted there. Its presence is `Absent`
    /// until [run](Self::run) has set its link up.
    pub fn mount(&self, api_path: &[ResourceIndex], connector: C, options: MountOptions) {
        let key = ids(api_path);
        {
            let mut table = locked(&self.table);
            table.version += 1;
            let epoch = table.version;
            table.slots.insert(
                key,
                Slot {
                    connector: Arc::new(connector),
                    options,
                    epoch,
                    presence: MountPresenceOwned::Absent,
                    up: None,
                    last_down: None,
                },
            );
            if let Some(waker) = table.waker.take() {
                waker.wake();
            }
        }
        locked(&self.routes.0).unmount(api_path);
        self.events.send(MountEvent::Mounted {
            api_path: api_path.to_vec(),
        });
    }

    /// Nothing is mounted at the slot whose `api` is at `api_path` any more; false when nothing was.
    pub fn unmount(&self, api_path: &[ResourceIndex]) -> bool {
        {
            let mut table = locked(&self.table);
            if table.slots.remove(&ids(api_path)).is_none() {
                return false;
            }
            table.version += 1;
            if let Some(waker) = table.waker.take() {
                waker.wake();
            }
        }
        locked(&self.routes.0).unmount(api_path);
        self.events.send(MountEvent::Unmounted {
            api_path: api_path.to_vec(),
        });
        true
    }

    /// Presence of the slot whose `api` is at `api_path`: `Absent` when nothing is mounted or its backend is not up.
    pub fn presence(&self, api_path: &[ResourceIndex]) -> MountPresenceOwned {
        locked(&self.table)
            .slots
            .get(&ids(api_path))
            .map_or(MountPresenceOwned::Absent, |slot| slot.presence.clone())
    }

    /// Why the slot's backend last went away or could not be reached: for logs and status lines.
    pub fn last_down(&self, api_path: &[ResourceIndex]) -> Option<String> {
        locked(&self.table)
            .slots
            .get(&ids(api_path))?
            .last_down
            .clone()
    }

    /// The `api` paths of the mounted slots, in path order.
    pub fn slots(&self) -> Vec<Vec<ResourceIndex>> {
        locked(&self.table)
            .slots
            .keys()
            .map(|key| {
                key.iter()
                    .map(|id| ResourceIndex::new(UNib32(*id)))
                    .collect()
            })
            .collect()
    }

    /// The global trait paths into the mounted APIs, for [Server::mounts](crate::Server::mounts).
    pub fn routes(&self) -> MountRoutes {
        self.routes.clone()
    }

    /// What changes from now on. A front connection's [Forwarder](super::Forwarder) subscribes itself.
    pub fn subscribe(&self) -> Subscription<MountEvent> {
        self.events.subscribe()
    }

    /// The slot's backend, how to reach it and its options, while it is up.
    pub(crate) fn backend(&self, api_path: &[ResourceIndex]) -> Option<(Arc<C>, MountOptions, Up)> {
        let table = locked(&self.table);
        let slot = table.slots.get(&ids(api_path))?;
        let up = slot.up.clone()?;
        Some((slot.connector.clone(), slot.options.clone(), up))
    }

    /// The slot's backend while it is up: a front link of another id is stale.
    pub(crate) fn now_up(&self, api_path: &[ResourceIndex]) -> Option<UpNow> {
        let table = locked(&self.table);
        let up = table.slots.get(&ids(api_path))?.up.as_ref()?;
        Some(up.now())
    }

    /// Values staged in the load `lost` went with a front link, and a client still counts on them: the slot counts
    /// another load, unless it did since. The backend stays up, with every link to it.
    pub(crate) fn count_again(&self, api_path: &[ResourceIndex], lost: UpNow) {
        let key = ids(api_path);
        {
            let mut guard = locked(&self.table);
            let table = &mut *guard;
            let Some(slot) = table.slots.get_mut(&key) else {
                return;
            };
            let Some(up) = slot.up.as_mut().filter(|up| up.now() == lost) else {
                return;
            };
            up.load = up.load.next();
            if let MountPresenceOwned::Up { load, .. } = &mut slot.presence {
                *load = Some(up.load);
            }
            table.loads.insert(key, up.load);
        }
        self.events.send(MountEvent::Presence {
            api_path: api_path.to_vec(),
        });
    }

    /// Keeps a control link to each mounted backend: its presence follows the link, its API is learned for global
    /// paths when it comes up. Never ends; drop it to stop. Run it beside the server, on the same executor.
    pub async fn run(&self, clock: impl Clock) {
        let _learning = Learning::start(&self.routes);
        let mut controls: BTreeMap<Vec<u32>, Control<C>> = BTreeMap::new();
        let mut seen_version = None;
        loop {
            let now = clock.now();
            let version = locked(&self.table).version;
            if seen_version != Some(version) {
                seen_version = Some(version);
                self.sync(&mut controls, now);
            }
            self.routes.with_inner(InnerApis::take_news);
            for (key, control) in &mut controls {
                self.step(key, control, now);
            }
            for control in controls.values_mut() {
                if let Some(link) = &mut control.link {
                    link.flush().await;
                }
            }
            let wake = controls.values().filter_map(Control::next_wake).min();
            self.wait(&mut controls, &clock, wake, version).await;
        }
    }

    /// Controls for exactly the mounted slots, a new one for a slot mounted again.
    fn sync(&self, controls: &mut BTreeMap<Vec<u32>, Control<C>>, now: Instant) {
        let table = locked(&self.table);
        controls.retain(|key, control| {
            table
                .slots
                .get(key)
                .is_some_and(|slot| slot.epoch == control.epoch)
        });
        for (key, slot) in &table.slots {
            controls.entry(key.clone()).or_insert_with(|| Control {
                epoch: slot.epoch,
                connector: slot.connector.clone(),
                target: slot.options.target.clone(),
                retry_after: slot.options.retry_after,
                link: None,
                retry_at: Some(now),
                introspection: Vec::new(),
                too_big: false,
                learner: Learner::new(key),
            });
        }
    }

    /// Handle what a slot's control link has to say at `now`.
    fn step(&self, key: &[u32], control: &mut Control<C>, now: Instant) {
        if control.link.is_none() && control.retry_at.is_some_and(|at| at <= now) {
            control.retry_at = None;
            control.introspection.clear();
            control.too_big = false;
            control.learner = Learner::new(key);
            let params = LinkParams {
                target: control.target.clone(),
                message_len_max: CONTROL_MESSAGE_LEN_MAX,
                model_wire: Some(ww_client_server::WIRE_VERSION),
                api: None,
            };
            control.link = Some(BackendLink::open(&*control.connector, params, now));
        }
        let Some(link) = &mut control.link else {
            return;
        };
        let mut learned = None;
        let mut down = None;
        let mut others = Vec::new();
        while let Some(event) = link.next_event(now) {
            match event {
                LinkEvent::Up => {
                    let mut buf = [0u8; 32];
                    let bytes = introspect_request(&mut buf);
                    link.send(bytes, now);
                }
                LinkEvent::Data(bytes) => match introspection_part(bytes, INTROSPECT_SEQ) {
                    Part::Chunk(chunk) => {
                        if control.introspection.len() + chunk.len() <= INTROSPECTION_LEN_MAX {
                            control.introspection.extend_from_slice(chunk);
                        } else {
                            control.too_big = true;
                        }
                    }
                    Part::End => {
                        let bytes = std::mem::take(&mut control.introspection);
                        learned = Some((!std::mem::take(&mut control.too_big)).then_some(bytes));
                    }
                    Part::Other => others.push(bytes.to_vec()),
                },
                LinkEvent::Down(why) => {
                    down = Some(why);
                    break;
                }
            }
        }
        let api_path = paths(key);
        if let Some(bytes) = learned {
            let info = link
                .info()
                .cloned()
                .expect("introspection comes after link setup");
            // empty: a backend with introspection off; `None`: too long to learn
            let api = bytes
                .filter(|b| !b.is_empty())
                .and_then(|b| (self.learn)(&b));
            self.up(key, &api_path, control.epoch, info, api);
        }
        for bytes in others {
            let (routes, learn) = (&self.routes, &*self.learn);
            control.learner.on_message(&bytes, routes, learn, link, now);
        }
        if down.is_none() {
            control.learner.step(&self.routes, link, now);
        }
        if let Some(why) = down {
            control.link = None;
            control.retry_at = Some(now + control.retry_after);
            self.absent(key, &api_path, control.epoch, &why);
        }
    }

    /// The slot's backend came up with `info` and serves `api`.
    fn up(
        &self,
        key: &[u32],
        api_path: &[ResourceIndex],
        epoch: u64,
        info: DeviceInfoOwned,
        api: Option<ApiBundleOwned>,
    ) {
        let current =
            |table: &Table<C>| table.slots.get(key).is_some_and(|slot| slot.epoch == epoch);
        if !current(&locked(&self.table)) {
            return;
        }
        let (hash, tag) = announced(&info.hash);
        // learned before the slot is up: no request reaches the backend before the hook can see its effects
        locked(&self.routes.0).mount(api_path, api, tag);
        {
            let mut guard = locked(&self.table);
            let table = &mut *guard;
            table.ups += 1;
            let id = table.ups;
            let Some(slot) = table.slots.get_mut(key).filter(|slot| slot.epoch == epoch) else {
                drop(guard);
                // mounted again or unmounted meanwhile; only `run` learns, so nothing newer is undone
                locked(&self.routes.0).unmount(api_path);
                return;
            };
            let load = *table
                .loads
                .entry(key.to_vec())
                .and_modify(|load| *load = load.next())
                .or_insert(LoadCount(1));
            locked(&self.routes.0).traits.set_load(api_path, load);
            slot.presence = MountPresenceOwned::Up {
                api: info.user_api_version.clone(),
                hash,
                wire: info.user_api_wire,
                load: Some(load),
            };
            slot.up = Some(Up {
                id,
                tag,
                load,
                api: ServedApi::of(&info),
                request_context: info.request_context,
                dev_max_message_len: info.dev_max_message_len,
            });
        }
        self.events.send(MountEvent::Presence {
            api_path: api_path.to_vec(),
        });
    }

    /// The backend mounted at `api_path` came up with `info` and introspection off, as [run](Self::run) finds it.
    #[cfg(test)]
    pub(crate) fn came_up(&self, api_path: &[ResourceIndex], info: DeviceInfoOwned) {
        let key = ids(api_path);
        let epoch = locked(&self.table).slots[&key].epoch;
        self.up(&key, api_path, epoch, info, None);
    }

    /// The slot's backend went away, or never came up.
    fn absent(&self, key: &[u32], api_path: &[ResourceIndex], epoch: u64, why: &LinkDown) {
        {
            let mut table = locked(&self.table);
            let Some(slot) = table.slots.get_mut(key).filter(|slot| slot.epoch == epoch) else {
                return;
            };
            slot.last_down = Some(why.to_string());
            if slot.up.take().is_none() {
                // was not up: nothing changes for the clients
                return;
            }
            slot.presence = MountPresenceOwned::Absent;
        }
        locked(&self.routes.0).unmount(api_path);
        self.events.send(MountEvent::Presence {
            api_path: api_path.to_vec(),
        });
    }

    /// Wait for a control link's progress, its next timer or a change of the table at `version`.
    async fn wait(
        &self,
        controls: &mut BTreeMap<Vec<u32>, Control<C>>,
        clock: &impl Clock,
        wake: Option<Instant>,
        version: u64,
    ) {
        let ready: Vec<_> = controls
            .values_mut()
            .filter_map(|control| control.link.as_mut())
            .map(|link| Box::pin(link.ready()))
            .collect();
        let links = async move {
            if ready.is_empty() {
                pending::<()>().await;
            } else {
                select_all(ready).await;
            }
        };
        let timer = async move {
            match wake {
                Some(at) => clock.wait_until(at).await,
                None => pending().await,
            }
        };
        let (table, routes) = (&self.table, &self.routes);
        let changed = poll_fn(move |cx| {
            if routes.with_inner(|inner| inner.poll_news(cx)).is_ready() {
                return Poll::Ready(());
            }
            let mut table = locked(table);
            if table.version == version {
                table.waker = Some(cx.waker().clone());
                Poll::Pending
            } else {
                Poll::Ready(())
            }
        });
        pin_mut!(links, timer, changed);
        select(select(links, timer), changed).await;
    }
}

/// While it lives, [Mounts::run] answers what the connections ask about the slots inside the backends' APIs.
struct Learning<'r>(&'r MountRoutes);

impl<'r> Learning<'r> {
    fn start(routes: &'r MountRoutes) -> Self {
        routes.with_inner(|inner| inner.set_learning(true));
        Learning(routes)
    }
}

impl Drop for Learning<'_> {
    fn drop(&mut self) {
        self.0.with_inner(|inner| inner.set_learning(false));
    }
}

/// What tells a backend that is up, and its load, from the ones before.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct UpNow {
    /// [Up::id].
    pub id: u64,
    /// [Up::tag].
    pub tag: ApiTag,
    /// [Up::load].
    pub load: LoadCount,
}

/// A backend that is up, as its slot's control link found it: what a front link needs of it.
#[derive(Clone, Debug)]
pub(crate) struct Up {
    /// Tells this time a backend came up from every other, in this slot and the others.
    pub id: u64,
    /// The tag a request into the slot must carry: of the hash the slot's presence announces (SRV-129).
    pub tag: ApiTag,
    /// The load the slot's presence announces: a commit that names another one is refused (SRV-129).
    pub load: LoadCount,
    /// The API a front link must find at the backend.
    pub api: ServedApi,
    /// The backend reads request contexts and cancels.
    pub request_context: bool,
    /// The longest request it takes.
    pub dev_max_message_len: u32,
}

impl Up {
    pub fn now(&self) -> UpNow {
        UpNow {
            id: self.id,
            tag: self.tag,
            load: self.load,
        }
    }
}

/// The hash a slot announces for a backend that tells `hash`, and the tag of it. A backend without one gets a random
/// hash each time it comes up: requests built before are refused, also when its API is the same.
fn announced(hash: &ApiHashPairOwned) -> (ApiHashPairOwned, ApiTag) {
    if let Some(tag) = ApiTag::of_owned(hash) {
        return (hash.clone(), tag);
    }
    let random = ApiHashPairOwned {
        no_docs: ApiHashOwned {
            hash: random_nonzero().to_be_bytes().to_vec(),
        },
        with_docs: hash.with_docs.clone(),
    };
    let tag = ApiTag::of_owned(&random).expect("a tag is shorter than 8 bytes");
    (random, tag)
}

/// A slot's control link and what it learns.
struct Control<C: Connect> {
    epoch: u64,
    connector: Arc<C>,
    target: Target,
    retry_after: Duration,
    link: Option<BackendLink<C>>,
    /// When to open the link again, while there is none.
    retry_at: Option<Instant>,
    /// Introspection data received so far.
    introspection: Vec<u8>,
    /// The introspection data is longer than [INTROSPECTION_LEN_MAX]: not learned.
    too_big: bool,
    /// What the slots inside the backend's API have.
    learner: Learner,
}

impl<C: Connect> Control<C> {
    fn next_wake(&self) -> Option<Instant> {
        match &self.link {
            Some(link) => link
                .next_wake()
                .into_iter()
                .chain(self.learner.next_wake())
                .min(),
            None => self.retry_at,
        }
    }
}

/// What an event of a control link is to the introspection it asked for.
pub(super) enum Part<'a> {
    Chunk(&'a [u8]),
    End,
    Other,
}

/// `bytes` as an event of the introspection asked for under `asked`.
pub(super) fn introspection_part(bytes: &[u8], asked: u32) -> Part<'_> {
    let Ok(Event { seq, result }) = Event::from_ww_bytes(bytes) else {
        return Part::Other;
    };
    if seq.0 != asked {
        return Part::Other;
    }
    match result {
        Ok(EventKind::StreamData { data, .. }) => Part::Chunk(data.0),
        Ok(EventKind::StreamSideband {
            sideband: StreamSideband::Close,
            ..
        })
        // a backend without introspection answers with an error: nothing to learn
        | Err(_) => Part::End,
        Ok(_) => Part::Other,
    }
}

/// The control link's first request: the backend's introspection data, at its root.
fn introspect_request(buf: &mut [u8]) -> &[u8] {
    let request = Request {
        seq: UVlq32Backfill(INTROSPECT_SEQ),
        priority: Priority::NORMAL.to_wire(),
        context: None,
        path_kind: PathKind::absolute(&[]),
        kind: RequestKind::Introspect,
    };
    let len = request
        .to_ww_bytes(buf)
        .expect("an introspection request fits 32 bytes")
        .len();
    Request::set_seq(&mut buf[..len], INTROSPECT_SEQ).expect("the request was just written")
}

/// Introspection data as sent, decoded; what it left out stays out.
fn decode_as_sent(bytes: &[u8]) -> Option<ApiBundleOwned> {
    let bytes = ww_self::compressed::bundle_bytes(bytes).ok()?;
    ApiBundleOwned::from_ww_bytes_owned(&bytes).ok()
}

pub(crate) fn ids(path: &[ResourceIndex]) -> Vec<u32> {
    path.iter().map(|id| id.get().0).collect()
}

pub(super) fn paths(key: &[u32]) -> Vec<ResourceIndex> {
    key.iter()
        .map(|id| ResourceIndex::new(UNib32(*id)))
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::mount::global_paths::tests::tv;
    use crate::mount::link::tests::{Silent, device_info};

    /// A backend that tells no hash can't be told from another one: each time it comes up it has another tag.
    #[test]
    fn a_backend_without_a_hash_gets_a_new_one_each_time() {
        let pair = |no_docs: &[u8]| ApiHashPairOwned {
            no_docs: ApiHashOwned {
                hash: no_docs.to_vec(),
            },
            with_docs: ApiHashOwned { hash: vec![9; 8] },
        };
        let own = pair(&[1, 2, 3, 4, 5, 6, 7, 8]);
        let (hash, tag) = announced(&own);
        assert_eq!(hash.no_docs, own.no_docs);
        assert_eq!(Some(tag), ApiTag::of_owned(&own));
        for none in [pair(&[]), pair(&[1, 2, 3])] {
            let (first, first_tag) = announced(&none);
            let (second, second_tag) = announced(&none);
            assert_eq!(Some(first_tag), ApiTag::of_owned(&first));
            assert_ne!(first.no_docs, second.no_docs);
            assert_ne!(first_tag, second_tag);
        }
    }

    /// Each slot counts its own loads: another slot's leave its count alone, and mounting anew goes on from it.
    #[test]
    fn a_slot_counts_its_own_loads() {
        let mounts = Mounts::new(tv());
        let [hub, ext] = [paths(&[0, 1]), paths(&[1, 2, 1])];
        let up = |slot: &[ResourceIndex]| {
            mounts.mount(slot, Silent, MountOptions::default());
            mounts.came_up(slot, device_info(&[1; 8], 1));
        };
        let load = |slot: &[ResourceIndex]| match mounts.presence(slot) {
            MountPresenceOwned::Up { load, .. } => load,
            MountPresenceOwned::Absent | MountPresenceOwned::Unknown(_) => None,
        };
        up(&hub);
        assert_eq!(load(&hub), Some(LoadCount(1)));
        // as often as the count takes to wrap
        for _ in 0..256 {
            up(&ext);
        }
        assert_eq!(load(&ext), Some(LoadCount(0)));
        assert_eq!(load(&hub), Some(LoadCount(1)));
        assert!(mounts.unmount(&hub));
        up(&hub);
        assert_eq!(load(&hub), Some(LoadCount(2)));
    }
}
