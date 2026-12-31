//! Observing properties on the host (CLT-28): the client side of `RequestKind::Observe` and
//! `EventKind::PropertyUpdate` (API-38, device side SRV-18).
//!
//! A trait level's `+observe` properties are observed as one unit: the generated `observe(cfg)` of a level client
//! returns an [Observer] of the level's `<Trait>Update` (one `Option` per property, the ones sent present), and
//! `observe_<name>(mode)` an [Observer] of one property's values, fanned out from the same level. Every observer
//! of a level asks for its own settings, the host sends the device one subscription per level that covers them all
//! ([ObserveConfig::merge]), and sends it again when an observer comes, changes its settings ([Observer::configure])
//! or goes; when the last one goes the level is turned `Off`.
//!
//! The level keeps the latest value of each property with its receive time ([Observer::with_latest]).
//! Observers live on through `disconnect().keep_streams()`: [Commander::resume_streams](crate::Commander::resume_streams)
//! subscribes again on the next connection. A device whose API model predates observing (`ww_client_server`
//! before 0.2) gives [Error::Unsupported].

use crate::Error;
use crate::StreamError;
use crate::client::device_time::DeviceTime;
use crate::client::mount_tags::{MountBinding, MountTags};
use crate::event_loop::command::Command;
use crate::event_loop::commander::{Places, TransportCommander};
use crate::event_loop::event_queue::events_max;
use crate::event_loop::rx_dispatcher::ResponseReceiver;
use crate::global_paths::GlobalPaths;
/// When the client received an update: std's `Instant`, in a browser page `web_time`'s, over the page's clock (CLT-56).
pub use crate::rt::StdInstant as Instant;
use std::any::{Any, TypeId};
use std::collections::{BTreeMap, HashMap, VecDeque};
use std::fmt::Debug;
use std::marker::PhantomData;
use std::pin::pin;
use std::sync::{Arc, Condvar, Mutex, MutexGuard, Weak};
use std::time::Duration;
use tokio::sync::oneshot;
use tracing::{debug, warn};
use wire_weaver::shrink_wrap::option_any_vec::OptionAnyVec;
use wire_weaver::shrink_wrap::{
    DeserializeShrinkWrapOwned, SerializeShrinkWrapOwned, UNib32, UVlq32Backfill,
};
pub use ww_client_server::observe::{BatchedOwned, ObserveMode, ObserveRefusal, ObserveRefused};
use ww_client_server::observe::{Budget, ObserveEntry, ObserveGrantedOwned, ObserveRequestOwned};
use ww_client_server::{
    ErrorKindOwned, ErrorOwned, PathKindOwned, RequestKindOwned, RequestOwned, ResourceIndex,
    err_seq,
};
use ww_si::Micros;
pub use ww_si::Second;
use ww_version::ImageFacts;

/// `ObserveMode::OnChange`: sent when the value changes, at most once every `min`.
pub fn on_change(min: Duration) -> ObserveMode {
    ObserveMode::OnChange { min: micros(min) }
}

/// `ObserveMode::Periodic`: sent every `every`, changed or not.
pub fn periodic(every: Duration) -> ObserveMode {
    ObserveMode::Periodic {
        every: micros(every),
    }
}

/// `ObserveMode::OnChangeOrBeat`: sent when the value changes, at most once every `min`, and at least once every
/// `max`.
pub fn on_change_or_beat(min: Duration, max: Duration) -> ObserveMode {
    ObserveMode::OnChangeOrBeat {
        min: micros(min),
        max: micros(max),
    }
}

/// `ObserveMode::Samples` (API-39, `+observe+batched` properties): every sample the device takes, in batches at
/// most `max_age` old.
pub fn samples(max_age: Duration) -> ObserveMode {
    ObserveMode::Samples {
        every: Micros::new(UNib32(0)),
        max_age: micros(max_age),
    }
}

/// `ObserveMode::Samples` decimated on the device: the first sample in each `every`, in batches at most `max_age`
/// old.
pub fn samples_every(every: Duration, max_age: Duration) -> ObserveMode {
    ObserveMode::Samples {
        every: micros(every),
        max_age: micros(max_age),
    }
}

fn micros(d: Duration) -> Micros<UNib32> {
    Micros::new(UNib32(d.as_micros().min(u32::MAX as u128) as u32))
}

/// Data of a level's `PropertyUpdate`: the generated `<Trait>Update`, with its latest-value cache and its
/// settings type.
pub trait LevelUpdate: DeserializeShrinkWrapOwned + Debug + Send + 'static {
    /// `<Trait>Latest`: the last value of each property, with when it arrived.
    type Latest: Default + Debug + Send + 'static;
    /// `<Trait>Observe`: how each property is observed.
    type Config: LevelConfig;

    /// Move the properties present in this update into `latest`: `t` is the update's time, `sample_times` the
    /// times of its samples (API-39), both unwrapped.
    fn update_latest(
        self,
        latest: &mut Self::Latest,
        received: Instant,
        t: Option<Second>,
        sample_times: Option<&[Second]>,
    );
}

/// Settings of a level: the generated `<Trait>Observe`, one `Option<ObserveMode>` per property.
pub trait LevelConfig: Default + Clone + Debug + PartialEq + Send + Sync + 'static {
    /// Modes by resource index
    fn to_entries(&self) -> BTreeMap<u32, ObserveMode>;
    fn from_entries(entries: &BTreeMap<u32, ObserveMode>) -> Self;
    /// Names of the level's observable properties by resource index, for messages; empty when unknown.
    fn names() -> &'static [(u32, &'static str)] {
        &[]
    }
}

/// Names of a level's observable properties, by resource index.
pub(crate) type PropertyNames = Arc<BTreeMap<u32, String>>;

/// The names `C` has.
pub(crate) fn names_of<C: LevelConfig>() -> PropertyNames {
    let names = C::names().iter();
    Arc::new(names.map(|(i, name)| (*i, name.to_string())).collect())
}

/// The name of the property at `index`, `#index` without one.
fn name_of(names: &BTreeMap<u32, String>, index: u32) -> String {
    names
        .get(&index)
        .cloned()
        .unwrap_or_else(|| format!("#{index}"))
}

/// Whether the device never sends the property, whatever the mode: an older one than its `+observe` (EVO-118), or one
/// built without it.
fn is_unobservable(reason: ObserveRefusal) -> bool {
    matches!(
        reason,
        ObserveRefusal::NotObservable | ObserveRefusal::NoSuchIndex
    )
}

/// Settings of a level by resource index, what [LevelConfig] converts to and from.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ObserveConfig {
    /// Mode per property, by resource index; absent and `Off` entries are not observed.
    pub entries: BTreeMap<u32, ObserveMode>,
    /// Bytes per second the level's updates may take, `None` leaves it to the device.
    pub budget: Option<u32>,
}

impl ObserveConfig {
    /// One setting that gives every observer at least what it asked for: per property, the shortest on-change
    /// interval and the shortest period of all, so `OnChange` and `Periodic` give `OnChangeOrBeat`; the biggest
    /// budget.
    pub fn merge<'a>(configs: impl IntoIterator<Item = &'a ObserveConfig>) -> ObserveConfig {
        let mut merged = ObserveConfig::default();
        for cfg in configs {
            for (&index, &mode) in &cfg.entries {
                let m = merged.entries.entry(index).or_insert(ObserveMode::Off);
                *m = merge_modes(*m, mode);
            }
            merged.budget = match (merged.budget, cfg.budget) {
                (Some(a), Some(b)) => Some(a.max(b)),
                (a, b) => a.or(b),
            };
        }
        merged.entries.retain(|_, m| !matches!(m, ObserveMode::Off));
        merged
    }

    /// The properties observed when `refused` says that the device observes none of them; `None` when at least one
    /// may come, or none was asked for.
    fn all_unobservable(&self, refused: &[ObserveRefused]) -> Option<Vec<u32>> {
        let is_refused = |index: u32| {
            let mut refused = refused.iter().filter(|r| r.index.get().0 == index);
            refused.any(|r| is_unobservable(r.reason))
        };
        let asked = self.entries.iter();
        let asked: Vec<u32> = asked
            .filter(|(_, mode)| !matches!(mode, ObserveMode::Off))
            .map(|(index, _)| *index)
            .collect();
        let is_none = !asked.is_empty() && asked.iter().all(|index| is_refused(*index));
        is_none.then_some(asked)
    }
}

/// On-change interval and period of a mode
fn mode_parts(mode: ObserveMode) -> (Option<u32>, Option<u32>) {
    match mode {
        ObserveMode::OnChange { min } => (Some(min.get().0), None),
        ObserveMode::Periodic { every } => (None, Some(every.get().0)),
        ObserveMode::OnChangeOrBeat { min, max } => (Some(min.get().0), Some(max.get().0)),
        ObserveMode::Samples { .. } | ObserveMode::Off | ObserveMode::Unknown(_) => (None, None),
    }
}

/// How long a value may wait on the device in a mode: what a `Samples` batch's age has to stay under for this
/// observer to get its values in time.
fn mode_latency(mode: ObserveMode) -> Option<u32> {
    match mode {
        ObserveMode::OnChange { min } => Some(min.get().0),
        ObserveMode::Periodic { every } => Some(every.get().0),
        ObserveMode::OnChangeOrBeat { min, .. } => Some(min.get().0),
        ObserveMode::Samples { max_age, .. } => Some(max_age.get().0),
        ObserveMode::Off | ObserveMode::Unknown(_) => None,
    }
}

fn merge_modes(a: ObserveMode, b: ObserveMode) -> ObserveMode {
    if matches!(a, ObserveMode::Off) {
        return b;
    }
    if matches!(b, ObserveMode::Off | ObserveMode::Unknown(_)) {
        return a;
    }
    if matches!(a, ObserveMode::Unknown(_)) {
        return b;
    }
    let min = |x: Option<u32>, y: Option<u32>| match (x, y) {
        (Some(x), Some(y)) => Some(x.min(y)),
        (x, y) => x.or(y),
    };
    // every sample for one observer is every sample for all (API-39): the others get theirs from the batches, as
    // soon as they asked for values
    match (a, b) {
        (
            ObserveMode::Samples {
                every: ea,
                max_age: aa,
            },
            ObserveMode::Samples {
                every: eb,
                max_age: ab,
            },
        ) => {
            return ObserveMode::Samples {
                every: ea.min(eb),
                max_age: aa.min(ab),
            };
        }
        (
            ObserveMode::Samples {
                every: every_us, ..
            },
            other,
        )
        | (
            other,
            ObserveMode::Samples {
                every: every_us, ..
            },
        ) => {
            let max_age = min(mode_latency(a), mode_latency(b)).unwrap_or(u32::MAX);
            let every = match other {
                ObserveMode::Periodic { every: p } => every_us.get().0.min(p.get().0),
                _ => every_us.get().0,
            };
            return ObserveMode::Samples {
                every: Micros::new(UNib32(every)),
                max_age: Micros::new(UNib32(max_age)),
            };
        }
        _ => {}
    }
    let (ca, pa) = mode_parts(a);
    let (cb, pb) = mode_parts(b);
    match (min(ca, cb), min(pa, pb)) {
        (Some(c), None) => ObserveMode::OnChange {
            min: Micros::new(UNib32(c)),
        },
        (None, Some(p)) => ObserveMode::Periodic {
            every: Micros::new(UNib32(p)),
        },
        // sent at least every p anyway
        (Some(c), Some(p)) if c >= p => ObserveMode::Periodic {
            every: Micros::new(UNib32(p)),
        },
        (Some(c), Some(p)) => ObserveMode::OnChangeOrBeat {
            min: Micros::new(UNib32(c)),
            max: Micros::new(UNib32(p)),
        },
        (None, None) => ObserveMode::Off,
    }
}

/// What the device applies to a level now: the settings of all its observers together, clamped by the device.
#[derive(Clone, Debug, PartialEq)]
pub struct Granted<C> {
    /// Every property observed now with its mode.
    pub modes: C,
    /// Bytes per second the level's updates may take.
    pub budget: u32,
    /// Entries of the last request the device did not apply, and why.
    pub refused: Vec<ObserveRefused>,
}

impl Granted<BTreeMap<u32, ObserveMode>> {
    /// With the modes as a level's settings type has them.
    fn typed<C: LevelConfig>(self) -> Granted<C> {
        Granted {
            modes: C::from_entries(&self.modes),
            budget: self.budget,
            refused: self.refused,
        }
    }
}

/// One update as an observer gets it.
#[derive(Clone, Debug, PartialEq)]
pub struct Observed<T> {
    /// The level's `<Trait>Update`, or one property's value.
    pub value: T,
    /// When the device took the values, on its clock, if it sends timestamps. Times in wrapping storage (`U32` µs,
    /// `U16` ms, ..) come unwrapped, as a `U64` in the same prefix that counts on across wraps, one count per level
    /// that starts over after a disconnect (as stream items, see [StreamEvent::Item](crate::StreamEvent::Item)).
    pub t: Option<Second>,
    /// The update's `sample_times`, unwrapped as `t` (API-39): with a level's `<Trait>Update`, the times of the
    /// samples in its `Batched::Samples` slots, one per sample of each (`BatchedOwned::into_samples` pairs them).
    /// None when the update has no samples, and for samples given out one by one (each has its `t`).
    pub sample_times: Option<Vec<Second>>,
    /// Sends of this level that were due but did not fit the budget since the previous update.
    pub missed: u32,
    /// When the update arrived.
    pub received: Instant,
}

/// The latest value of one property, in a level's `<Trait>Latest`.
#[derive(Clone, Debug, PartialEq)]
pub struct Sample<T> {
    pub value: T,
    /// When the value arrived.
    pub received: Instant,
    /// When the device took it, on its clock, if it sends timestamps.
    pub t: Option<Second>,
}

/// Anything an [Observer] can receive.
#[derive(Clone, Debug, PartialEq)]
pub enum ObserveEvent<T> {
    Update(Observed<T>),
    /// The link went down; after `disconnect().keep_streams()` and a reconnect the observer goes on with
    /// [ObserveEvent::Resumed].
    Disconnected,
    /// Subscribed again on a new connection.
    Resumed,
    /// `events` updates were dropped before this one, the observer's queue on the host was full (the program
    /// didn't read for a while).
    Dropped {
        events: u64,
    },
    /// The element of a resource array the level belongs to was removed on the device (API-63), or the device
    /// after a reconnect observes none of this observer's properties (EVO-118): nothing more comes, the next `recv`
    /// returns [StreamError::Closed]. Observing again later starts anew.
    Ended,
}

/// A `PropertyUpdate` as received, decoded by each observer
#[derive(Debug)]
pub(crate) struct RawUpdate {
    pub(crate) data: Vec<u8>,
    pub(crate) t: Option<Second>,
    /// The samples' times, unwrapped
    pub(crate) sample_times: Option<Vec<Second>>,
    missed: u32,
    received: Instant,
}

enum QueueItem {
    Update(Arc<RawUpdate>),
    Disconnected,
    Resumed,
    Dropped { events: u64 },
    Ended,
}

impl QueueItem {
    /// The device's data in it. A sample's time counts as the [Second] it is here, on the link it takes less.
    fn bytes(&self) -> usize {
        match self {
            QueueItem::Update(u) => {
                u.data.len() + u.sample_times.as_ref().map_or(0, |t| size_of_val(&t[..]))
            }
            _ => 0,
        }
    }
}

/// How many items the queue of an observer with this byte limit holds: each costs memory without data in it too.
fn updates_max(limit: usize) -> usize {
    events_max(limit, size_of::<QueueItem>() + size_of::<RawUpdate>())
}

/// Queue of one observer, bounded in bytes of update data like a stream's (CLT-23) and in items (CLT-126): an update
/// that doesn't fit is dropped and reported once.
struct Queue {
    inner: Mutex<QueueInner>,
    notify: tokio::sync::Notify,
    cond: Condvar,
}

struct QueueInner {
    items: VecDeque<QueueItem>,
    bytes: usize,
    limit: usize,
    /// Dropped since the last item that got in
    unreported: u64,
    dropped_total: u64,
    /// Nothing more will come
    closed: bool,
    /// Because the device ended it, see [ObserveEvent::Ended]
    ended: bool,
}

impl Queue {
    fn new(limit: usize) -> Arc<Queue> {
        Arc::new(Queue {
            inner: Mutex::new(QueueInner {
                items: VecDeque::new(),
                bytes: 0,
                limit,
                unreported: 0,
                dropped_total: 0,
                closed: false,
                ended: false,
            }),
            notify: tokio::sync::Notify::new(),
            cond: Condvar::new(),
        })
    }

    fn lock(&self) -> MutexGuard<'_, QueueInner> {
        self.inner.lock().unwrap_or_else(|e| e.into_inner())
    }

    fn push(&self, item: QueueItem) {
        let mut inner = self.lock();
        let len = item.bytes();
        let is_full =
            inner.bytes + len > inner.limit || inner.items.len() >= updates_max(inner.limit);
        if is_full && matches!(item, QueueItem::Update(_)) {
            inner.unreported += 1;
            inner.dropped_total += 1;
            return;
        }
        if inner.unreported > 0 {
            let events = std::mem::take(&mut inner.unreported);
            warn!("observer queue full, dropped {events} updates");
            inner.items.push_back(QueueItem::Dropped { events });
        }
        inner.bytes += len;
        inner.items.push_back(item);
        drop(inner);
        self.wake();
    }

    fn close(&self) {
        self.lock().closed = true;
        self.wake();
    }

    /// Nothing more comes from the device, the connection stays.
    fn end(&self) {
        self.push(QueueItem::Ended);
        self.lock().ended = true;
        self.close();
    }

    fn wake(&self) {
        self.notify.notify_waiters();
        self.cond.notify_all();
    }

    fn pop(inner: &mut QueueInner) -> Option<QueueItem> {
        let item = inner.items.pop_front()?;
        inner.bytes -= item.bytes();
        Some(item)
    }

    fn try_pop(&self) -> Result<Option<QueueItem>, StreamError> {
        let mut inner = self.lock();
        match Self::pop(&mut inner) {
            Some(item) => Ok(Some(item)),
            None if inner.closed => Err(StreamError::Closed),
            None => Ok(None),
        }
    }

    async fn pop_async(&self) -> Result<QueueItem, StreamError> {
        loop {
            let mut notified = pin!(self.notify.notified());
            notified.as_mut().enable();
            if let Some(item) = self.try_pop()? {
                return Ok(item);
            }
            notified.await;
        }
    }

    fn pop_blocking(&self) -> Result<QueueItem, StreamError> {
        let mut inner = self.lock();
        loop {
            if let Some(item) = Self::pop(&mut inner) {
                return Ok(item);
            }
            if inner.closed {
                return Err(StreamError::Closed);
            }
            inner = self.cond.wait(inner).unwrap_or_else(|e| e.into_inner());
        }
    }
}

/// A level as the event loop sees it: where its updates go, type-erased.
pub(crate) trait LevelRoute: Send + Sync + 'static {
    /// A `PropertyUpdate` of the level: `t` and `sample_times` as the device sent them (wrapping).
    fn on_update(
        &self,
        received: Instant,
        t: Option<Second>,
        sample_times: Option<Vec<Second>>,
        missed: u32,
        data: &[u8],
    );
    /// The link went down: `keep` after `disconnect().keep_streams()`, the observers wait for a resume.
    fn on_disconnected(&self, keep: bool);
    /// The event loop is gone.
    fn on_detached(&self);
    /// The device ended the level (API-63, its element of a resource array was removed): the observers end, the
    /// route is gone.
    fn on_ended(&self);
    /// Whether [Self::on_ended] came: a new subscription to the path starts a new level.
    fn is_ended(&self) -> bool;
    /// The level itself.
    fn level(self: Arc<Self>) -> Arc<Level>;
    /// Commands that subscribe again on a new connection, None without observers. The level holds in the API `now` is
    /// for.
    fn resume(
        self: Arc<Self>,
        now: &MountBinding,
        timeout: Duration,
    ) -> Result<Option<Pending>, Error>;
    /// The answer to a request [Self::resume] built.
    fn resumed(&self, generation: u64, answer: Result<Vec<u8>, Error>) -> Result<(), Error>;
    /// The `Observe` request (seq 0) with the settings last sent to the device, None if nothing was (CLT-44).
    fn sent_request(&self) -> Option<Vec<u8>>;
}

/// Where a level's `PropertyUpdate` events go, see [Command::ObserveRoute].
#[doc(hidden)]
pub struct ObserveRouteHook {
    pub(crate) path: Vec<ResourceIndex>,
    pub(crate) route: Arc<dyn LevelRoute>,
}

impl Debug for ObserveRouteHook {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ObserveRouteHook")
            .field("path", &self.path)
            .finish()
    }
}

/// Levels observed through a [Commander](crate::Commander) and its clones, by path.
pub(crate) type ObserveRegistry = Arc<Mutex<HashMap<Vec<ResourceIndex>, Arc<dyn LevelRoute>>>>;

/// Levels observed through the mount views of a connection, by the views' prefix (CLT-111): the views of one slot
/// share a registry for as long as any of them lives, or each would replace the others' subscriptions.
#[derive(Clone, Default)]
pub(crate) struct MountedObserves(Arc<Mutex<HashMap<Vec<ResourceIndex>, WeakRegistry>>>);

type WeakRegistry = Weak<Mutex<HashMap<Vec<ResourceIndex>, Arc<dyn LevelRoute>>>>;

impl MountedObserves {
    /// The registry of the views at `prefix`.
    pub(crate) fn of(&self, prefix: &[ResourceIndex]) -> ObserveRegistry {
        let mut mounted = self.0.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(registry) = mounted.get(prefix).and_then(Weak::upgrade) {
            return registry;
        }
        mounted.retain(|_, registry| registry.strong_count() > 0);
        let registry = ObserveRegistry::default();
        mounted.insert(prefix.to_vec(), Arc::downgrade(&registry));
        registry
    }
}

/// An observed level, whatever types its observers decode its updates with: they share its one subscription.
pub(crate) struct Level {
    path: Vec<ResourceIndex>,
    state: Mutex<LevelState>,
}

/// The latest value of each property as one update type keeps them, type-erased.
trait LatestCache: Send {
    fn update(&mut self, raw: &RawUpdate) -> Result<(), wire_weaver::shrink_wrap::Error>;
    fn as_any(&self) -> &dyn Any;
}

struct Latest<U: LevelUpdate>(U::Latest);

impl<U: LevelUpdate> LatestCache for Latest<U> {
    fn update(&mut self, raw: &RawUpdate) -> Result<(), wire_weaver::shrink_wrap::Error> {
        U::from_ww_bytes_owned(&raw.data)?.update_latest(
            &mut self.0,
            raw.received,
            raw.t,
            raw.sample_times.as_deref(),
        );
        Ok(())
    }

    fn as_any(&self) -> &dyn Any {
        &self.0
    }
}

/// One observer as its level keeps it.
struct LevelObserver {
    /// What it asks for
    cfg: ObserveConfig,
    queue: Arc<Queue>,
    /// The request whose answer is the first one for it, see [LevelState::sent_gen]
    first_gen: u64,
}

struct LevelState {
    /// The tags of its requests: every observer's are built for the same API, though the views they are of may differ
    /// (SRV-129)
    tags: MountTags,
    observers: BTreeMap<u64, LevelObserver>,
    next_id: u64,
    /// By update type of the observers so far
    latest: HashMap<TypeId, Box<dyn LatestCache>>,
    /// The last update that carried each property observed now, with its place in the order they came: what a new
    /// observer starts from
    last: BTreeMap<u32, (u64, Arc<RawUpdate>)>,
    /// Updates received
    received: u64,
    granted: Option<Granted<BTreeMap<u32, ObserveMode>>>,
    /// Settings last sent to the device on this connection, None: nothing sent yet (or the last request failed)
    sent: Option<ObserveConfig>,
    /// Requests sent, and the newest one whose answer was applied
    sent_gen: u64,
    granted_gen: u64,
    /// The route is registered with the current event loop
    routed: bool,
    /// The next answer is to a resume
    resuming: bool,
    /// Device time of the updates, unwrapped
    time: DeviceTime,
    /// The device ended the level (API-63): its observers ended with it
    ended: bool,
}

impl LevelState {
    /// Keeps `raw` as the last update of the properties it carries that are observed.
    fn keep_last(&mut self, raw: &Arc<RawUpdate>) -> Result<(), wire_weaver::shrink_wrap::Error> {
        self.received += 1;
        let Some(sent) = &self.sent else {
            return Ok(());
        };
        for index in OptionAnyVec::new(&raw.data)?.present() {
            // one turned off meanwhile gets no value that a later observer would take for its value now
            if sent.entries.contains_key(&index) {
                self.last.insert(index, (self.received, raw.clone()));
            }
        }
        Ok(())
    }

    /// Starts keeping the latest values as `U` has them, from the updates kept.
    fn add_latest<U: LevelUpdate>(&mut self) {
        let last = &self.last;
        self.latest.entry(TypeId::of::<U>()).or_insert_with(|| {
            let mut latest = Latest::<U>(Default::default());
            let updates: BTreeMap<u64, &Arc<RawUpdate>> =
                last.values().map(|(at, raw)| (*at, raw)).collect();
            for raw in updates.into_values() {
                if let Err(e) = latest.update(raw) {
                    warn!("property update not decoded: {e:?}");
                }
            }
            Box::new(latest)
        });
    }

    /// The answer of a device that observes nothing: every property asked for refused.
    fn all_refused(&self) -> Granted<BTreeMap<u32, ObserveMode>> {
        let asked = ObserveConfig::merge(self.observers.values().map(|o| &o.cfg));
        let refused = asked.entries.keys().map(|&index| ObserveRefused {
            index: ResourceIndex::new(UNib32(index)),
            reason: ObserveRefusal::NotObservable,
        });
        Granted {
            modes: BTreeMap::new(),
            budget: 0,
            refused: refused.collect(),
        }
    }

    /// The device answered the newest request: [Self::granted] is what it applies now.
    fn is_granted_current(&self) -> bool {
        self.sent.is_some() && self.granted_gen == self.sent_gen
    }
}

impl Level {
    fn lock(&self) -> MutexGuard<'_, LevelState> {
        self.state.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// What the device applies now, `None` while its answer is on the way.
    fn current(&self) -> Option<Granted<BTreeMap<u32, ObserveMode>>> {
        let state = self.lock();
        let granted = state.granted.clone();
        granted.filter(|_| state.is_granted_current())
    }
}

impl LevelRoute for Level {
    fn on_update(
        &self,
        received: Instant,
        t: Option<Second>,
        sample_times: Option<Vec<Second>>,
        missed: u32,
        data: &[u8],
    ) {
        let mut guard = self.lock();
        let state = &mut *guard;
        // samples first: they were taken before the values the head `t` is the time of
        let sample_times = sample_times.map(|times| {
            times
                .into_iter()
                .map(|t| state.time.unwrap(t))
                .collect::<Vec<_>>()
        });
        let t = t.map(|t| state.time.unwrap(t));
        let raw = Arc::new(RawUpdate {
            data: data.to_vec(),
            t,
            sample_times,
            missed,
            received,
        });
        if let Err(e) = state.keep_last(&raw) {
            warn!("property update of {:?} not decoded: {e:?}", self.path);
        }
        for latest in state.latest.values_mut() {
            if let Err(e) = latest.update(&raw) {
                warn!("property update of {:?} not decoded: {e:?}", self.path);
            }
        }
        for LevelObserver { queue, .. } in state.observers.values() {
            queue.push(QueueItem::Update(raw.clone()));
        }
    }

    fn on_disconnected(&self, keep: bool) {
        let mut state = self.lock();
        state.routed = false;
        state.sent = None;
        // every value comes again with the resume
        state.last.clear();
        // the device may have restarted its clock
        state.time.restart();
        for LevelObserver { queue, .. } in state.observers.values() {
            queue.push(QueueItem::Disconnected);
            if !keep {
                queue.close();
            }
        }
    }

    fn on_detached(&self) {
        let state = self.lock();
        if state.routed {
            for LevelObserver { queue, .. } in state.observers.values() {
                queue.close();
            }
        }
    }

    fn on_ended(&self) {
        let mut state = self.lock();
        state.ended = true;
        state.routed = false;
        state.sent = None;
        for observer in state.observers.values() {
            observer.queue.end();
        }
    }

    fn is_ended(&self) -> bool {
        self.lock().ended
    }

    fn level(self: Arc<Self>) -> Arc<Level> {
        self
    }

    fn resume(
        self: Arc<Self>,
        now: &MountBinding,
        timeout: Duration,
    ) -> Result<Option<Pending>, Error> {
        let tags = now.tags();
        let mut state = self.lock();
        if state.observers.is_empty() {
            return Ok(None);
        }
        state.tags = tags;
        state.resuming = true;
        self.pending(&mut state, now, timeout, true).map(Some)
    }

    fn resumed(&self, generation: u64, answer: Result<Vec<u8>, Error>) -> Result<(), Error> {
        self.answered(generation, answer).map(|_| ())
    }

    fn sent_request(&self) -> Option<Vec<u8>> {
        let state = self.lock();
        request_bytes(&state.tags, &self.path, state.sent.as_ref()?).ok()
    }
}

/// The answer to a request sent for a level, and the request's generation
pub(crate) type Wait = Option<(ResponseReceiver, u64)>;

/// A request to send for a level, built under its lock
pub(crate) struct Pending {
    route: Option<Command>,
    request: Option<(Command, ResponseReceiver, u64)>,
}

impl Level {
    /// Commands that bring the device in line with the observers: the route if not registered on this connection,
    /// and the merged settings if they changed (or `force`). `mount` is of the view that asks: it is told of a refusal.
    fn pending(
        self: &Arc<Self>,
        state: &mut LevelState,
        mount: &MountBinding,
        timeout: Duration,
        force: bool,
    ) -> Result<Pending, Error> {
        let route = if state.routed {
            None
        } else {
            state.routed = true;
            Some(Command::ObserveRoute {
                hook: Box::new(ObserveRouteHook {
                    path: self.path.clone(),
                    route: self.clone(),
                }),
            })
        };
        let merged = ObserveConfig::merge(state.observers.values().map(|o| &o.cfg));
        if !force && state.sent.as_ref() == Some(&merged) {
            return Ok(Pending {
                route,
                request: None,
            });
        }
        let bytes = request_bytes(&state.tags, &self.path, &merged)?;
        let mount = mount.with_tags(state.tags.clone());
        let (done_tx, done_rx) = oneshot::channel();
        state
            .last
            .retain(|index, _| merged.entries.contains_key(index));
        state.sent = Some(merged);
        state.sent_gen += 1;
        Ok(Pending {
            route,
            request: Some((
                Command::SendMessage {
                    done_tx: Some((mount.watch(done_tx, &bytes), timeout)),
                    bytes,
                    trace: None,
                },
                done_rx,
                state.sent_gen,
            )),
        })
    }

    /// The answer to request `generation`: applied unless a newer one was already.
    fn answered(
        &self,
        generation: u64,
        answer: Result<Vec<u8>, Error>,
    ) -> Result<Granted<BTreeMap<u32, ObserveMode>>, Error> {
        let mut state = self.lock();
        let granted = match answer {
            // no observable property anywhere, so nothing in the device to refuse them one by one (SRV-54)
            Err(Error::RemoteError(e)) if observes_nothing(&e) => Ok(state.all_refused()),
            answer => answer.and_then(|bytes| parse_granted(&bytes)),
        };
        let granted = match granted {
            Ok(granted) => granted,
            Err(e) => {
                if generation == state.sent_gen {
                    // sent again on the next change
                    state.sent = None;
                }
                return Err(e);
            }
        };
        if generation >= state.granted_gen {
            state.granted_gen = generation;
            state.granted = Some(granted.clone());
            let is_resumed = std::mem::take(&mut state.resuming);
            for observer in state.observers.values() {
                let is_first = observer.first_gen == generation;
                let gets_none = || observer.cfg.all_unobservable(&granted.refused).is_some();
                if (is_resumed || is_first) && gets_none() {
                    observer.queue.end();
                } else if is_resumed {
                    observer.queue.push(QueueItem::Resumed);
                }
            }
        }
        Ok(granted)
    }
}

fn request_bytes(
    tags: &MountTags,
    path: &[ResourceIndex],
    cfg: &ObserveConfig,
) -> Result<Vec<u8>, Error> {
    let entries = cfg
        .entries
        .iter()
        .map(|(&index, &mode)| ObserveEntry {
            index: ResourceIndex::new(UNib32(index)),
            mode,
        })
        .collect();
    let req = RequestOwned {
        seq: UVlq32Backfill(0),
        priority: ww_client_server::Priority::NORMAL.to_wire(),
        context: None,
        path_kind: PathKindOwned::Absolute {
            path: path.to_vec(),
        },
        kind: tags.wrap(RequestKindOwned::Observe {
            cfg: Box::new(ObserveRequestOwned {
                entries,
                patch: false,
                budget: cfg.budget.map(|b| Budget::new(UNib32(b))),
            }),
        }),
    };
    Ok(req.to_ww_bytes_owned()?)
}

/// The answer of a device to any `Observe` when it has no observable property at the path, or none at all.
fn observes_nothing(e: &ErrorOwned) -> bool {
    e.err_seq.0 == err_seq::OBSERVE_PATH && matches!(e.kind, ErrorKindOwned::BadPath)
}

fn parse_granted(bytes: &[u8]) -> Result<Granted<BTreeMap<u32, ObserveMode>>, Error> {
    let granted = ObserveGrantedOwned::from_ww_bytes_owned(bytes)?;
    let entries = granted
        .entries
        .iter()
        .map(|e| (e.index.get().0, e.mode))
        .collect();
    Ok(Granted {
        modes: entries,
        budget: granted.budget.get().0,
        refused: granted.refused,
    })
}

/// Send what [Level::pending] built, in order: the caller reserved the places in the command queue before it took
/// the lock, so that requests of different observers reach the device in the order they were built.
pub(crate) fn send_pending(permits: Places<'_>, pending: Pending) -> Wait {
    let mut permits = permits;
    if let Some(route) = pending.route {
        // no request: it is never refused
        _ = permits.next().expect("2 reserved").send(route);
    }
    let (cmd, done_rx, generation) = pending.request?;
    // a refusal comes as its answer
    _ = permits.next().expect("2 reserved").send(cmd);
    Some((done_rx, generation))
}

/// `Samples` asked of an image that says it takes none (SRV-56) stops here: nothing is sent, and the level keeps what
/// its other observers asked for. A device that doesn't say so answers for itself, entry by entry
/// ([ObserveRefusal::ModeNotSupported]).
pub(crate) fn check_samples_taken(
    facts: ImageFacts,
    entries: &BTreeMap<u32, ObserveMode>,
) -> Result<(), Error> {
    let asked = |mode: &ObserveMode| matches!(mode, ObserveMode::Samples { .. });
    if facts.no_observe_samples && entries.values().any(asked) {
        return Err(Error::Unsupported {
            what: "observing samples",
            reason: "this firmware image takes no samples (built with `observe_samples = false`), \
                     observe the property with a period or on change instead"
                .into(),
        });
    }
    Ok(())
}

/// The level at `path`, a new one with requests for the API of `mount` if it isn't observed yet. An error where it is
/// observed for another API than that.
fn level_of(
    levels: &mut HashMap<Vec<ResourceIndex>, Arc<dyn LevelRoute>>,
    path: &[ResourceIndex],
    mount: &MountBinding,
) -> Result<Arc<Level>, Error> {
    let tags = mount.tags();
    if let Some(level) = levels.get(path).filter(|l| !l.is_ended()) {
        let level = level.clone().level();
        // lock order: the observe registry, then a level; no path takes a level first
        let is_same = level.lock().tags.is_same(&tags);
        return match is_same {
            true => Ok(level),
            false => Err(mount.changed()),
        };
    }
    let level = Arc::new(Level {
        path: path.to_vec(),
        state: Mutex::new(LevelState {
            tags,
            observers: BTreeMap::new(),
            next_id: 0,
            latest: HashMap::new(),
            last: BTreeMap::new(),
            received: 0,
            granted: None,
            sent: None,
            sent_gen: 0,
            granted_gen: 0,
            routed: false,
            resuming: false,
            time: DeviceTime::default(),
            ended: false,
        }),
    });
    levels.insert(path.to_vec(), level.clone());
    Ok(level)
}

/// Observes a trait level's properties: every update of the level (`T` = `<Trait>Update`), or the values of one
/// property (`T` its type, updates without it skipped). Dropping it stops observing what only it asked for.
pub struct Observer<U: LevelUpdate, T = U> {
    level: Arc<Level>,
    id: u64,
    queue: Arc<Queue>,
    transport: TransportCommander,
    image_facts: ImageFacts,
    names: PropertyNames,
    extract: Extract<U, T>,
    /// The updates its properties' values were last in when it came, see [PreparedObserve::with_last].
    seed: Vec<(u32, Arc<RawUpdate>)>,
    /// Samples of an update not given out yet
    pending: VecDeque<ObserveEvent<T>>,
    /// `missed` of updates without this observer's property (one that carries only the count, API-39): given
    /// with its next value
    missed: u32,
    _phantom: PhantomData<fn() -> T>,
}

/// What an [Observer] takes from each update.
#[doc(hidden)]
pub enum Extract<U, T> {
    /// The update itself, or one property's value.
    One(fn(U) -> Option<T>),
    /// The samples of a `+batched` property (API-39): one value, or every item of a batch with its time.
    Samples(fn(U) -> Option<BatchedOwned<T>>),
}

impl<U, T> Clone for Extract<U, T> {
    fn clone(&self) -> Self {
        *self
    }
}

impl<U, T> Copy for Extract<U, T> {}

/// A subscription being set up, see [crate::Commander::prepare_observe].
#[doc(hidden)]
pub struct PreparedObserve<U: LevelUpdate, T> {
    pub(crate) postpone_err: Result<(), Error>,
    pub(crate) transport: TransportCommander,
    pub(crate) image_facts: ImageFacts,
    pub(crate) names: PropertyNames,
    pub(crate) path: PathKindOwned,
    /// A global path becomes absolute with it before the request goes out
    pub(crate) global_paths: Arc<GlobalPaths>,
    pub(crate) cfg: ObserveConfig,
    pub(crate) queue_bytes: usize,
    pub(crate) extract: Extract<U, T>,
    /// See [Self::with_last].
    pub(crate) with_last: bool,
    /// How long the device may take to answer, `None`: the Commander's default.
    pub(crate) timeout: Option<Duration>,
}

impl<U: LevelUpdate, T> PreparedObserve<U, T> {
    /// Bytes per second the level's updates may take on the link, by default the device decides. Observers of a
    /// level asking for different budgets get the biggest one.
    pub fn budget(mut self, bytes_per_s: u32) -> Self {
        self.cfg.budget = Some(bytes_per_s);
        self
    }

    /// Bytes of updates queued for this observer on the host, see
    /// [ClientConfig::stream_queue_bytes](crate::ClientConfig::stream_queue_bytes).
    pub fn queue_bytes(mut self, bytes: usize) -> Self {
        self.queue_bytes = bytes;
        self
    }

    /// How long the device may take to answer the request.
    pub(crate) fn timeout(mut self, timeout: Duration) -> Self {
        self.timeout = Some(timeout);
        self
    }

    /// The observer gets the last update of each property it asks for that others observe already
    /// ([Observer::take_seed]), and knows what the device applies once subscribed ([Observer::granted]): when that
    /// isn't known the settings are sent again.
    pub(crate) fn with_last(mut self) -> Self {
        self.with_last = true;
        self
    }

    /// Register the observer and build the commands, the permits reserved.
    fn start(
        &self,
        path: &[ResourceIndex],
        permits: Places<'_>,
    ) -> Result<(Observer<U, T>, Wait), Error> {
        self.transport.mount.check()?;
        // held until the observer is in, so that the last observer going doesn't remove the level meanwhile
        let mut levels = self
            .transport
            .observes
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        let level = level_of(&mut levels, path, &self.transport.mount)?;
        // spirit-level: allow(nested-locks) lock order: the observe registry, then a level; no path takes a level first
        let mut state = level.lock();
        let id = state.next_id;
        state.next_id += 1;
        let queue = Queue::new(self.queue_bytes);
        let observer = LevelObserver {
            cfg: self.cfg.clone(),
            queue: queue.clone(),
            first_gen: 0,
        };
        state.observers.insert(id, observer);
        state.add_latest::<U>();
        let seed = match self.with_last {
            true => (self.cfg.entries.keys())
                .filter_map(|index| Some((*index, state.last.get(index)?.1.clone())))
                .collect(),
            false => vec![],
        };
        let force = self.with_last && !state.is_granted_current();
        let timeout = self
            .timeout
            .unwrap_or_else(|| self.transport.default_timeout());
        let pending = level.pending(&mut state, &self.transport.mount, timeout, force);
        let generation = state.sent_gen;
        if let Some(observer) = state.observers.get_mut(&id) {
            observer.first_gen = generation;
        }
        drop(state);
        let observer = Observer {
            level: level.clone(),
            id,
            queue,
            transport: self.transport.clone(),
            image_facts: self.image_facts,
            names: self.names.clone(),
            extract: self.extract,
            seed,
            pending: VecDeque::new(),
            missed: 0,
            _phantom: PhantomData,
        };
        let pending = match pending {
            Ok(pending) => pending,
            Err(e) => {
                // the observer takes the lock when it goes
                drop(levels);
                return Err(e);
            }
        };
        Ok((observer, send_pending(permits, pending)))
    }

    /// The observer once what the device applies is known: an error when the device observes none of the properties
    /// asked for (EVO-118), as nothing would ever come.
    fn subscribed(
        self,
        observer: Observer<U, T>,
        answer: Option<(u64, Result<Vec<u8>, Error>)>,
    ) -> Result<Observer<U, T>, Error> {
        let granted = match answer {
            Some((generation, answer)) => Some(observer.level.answered(generation, answer)?),
            None => observer.level.current(),
        };
        let refused = granted.map_or(vec![], |granted| granted.refused);
        // one by path gives each refusal with its reason
        if !self.with_last
            && let Some(refused) = self.cfg.all_unobservable(&refused)
        {
            let names: Vec<_> = refused.iter().map(|i| name_of(&self.names, *i)).collect();
            return Err(Error::Unsupported {
                what: "observing properties",
                reason: format!(
                    "it doesn't observe {} (an older device, or one built without it), read instead",
                    names.join(", ")
                ),
            });
        }
        Ok(observer)
    }

    /// The level's absolute path, which its updates name.
    async fn absolute(&self) -> Result<Vec<ResourceIndex>, Error> {
        match self.global_paths.absolute(self.path.clone()).await? {
            PathKindOwned::Absolute { path } => Ok(path),
            other => Err(Error::User(format!("{other:?} is no absolute path"))),
        }
    }

    /// Subscribe: returns once the device answered with what it applies. [Error::Unsupported] when it observes none of
    /// the properties asked for; [Observer::refusals] has the ones it refused when it observes others.
    pub async fn subscribe(mut self) -> Result<Observer<U, T>, Error> {
        std::mem::replace(&mut self.postpone_err, Ok(()))?;
        let path = self.absolute().await?;
        let permits = self.transport.reserve(2).await?;
        let (observer, wait) = self.start(&path, permits)?;
        let answer = match wait {
            Some((done_rx, generation)) => {
                let answer = done_rx.await.unwrap_or(Err(Error::EventLoopNotRunning));
                Some((generation, answer))
            }
            None => None,
        };
        self.subscribed(observer, answer)
    }

    /// Blocking variant of [Self::subscribe].
    pub fn subscribe_blocking(mut self) -> Result<Observer<U, T>, Error> {
        std::mem::replace(&mut self.postpone_err, Ok(()))?;
        let path = futures_lite::future::block_on(self.absolute())?;
        let permits = futures_lite::future::block_on(self.transport.reserve(2))?;
        let (observer, wait) = self.start(&path, permits)?;
        let answer = wait.map(|(done_rx, generation)| {
            let answer = done_rx
                .blocking_recv()
                .unwrap_or(Err(Error::EventLoopNotRunning));
            (generation, answer)
        });
        self.subscribed(observer, answer)
    }
}

impl<U: LevelUpdate, T> Observer<U, T> {
    /// What this observer's requests are built for at this moment: the level's API, asked for by its own view.
    pub(crate) fn mount(&self) -> MountBinding {
        let tags = self.level.lock().tags.clone();
        self.transport.mount.with_tags(tags)
    }

    /// The update each of its properties' values was last in when it came, by resource index: older than everything
    /// it receives. Empty unless prepared with [PreparedObserve::with_last].
    pub(crate) fn take_seed(&mut self) -> Vec<(u32, Arc<RawUpdate>)> {
        std::mem::take(&mut self.seed)
    }

    /// The events of a queue item into `pending`.
    fn decode(&mut self, item: QueueItem) -> Result<(), StreamError> {
        let ev = match item {
            QueueItem::Update(raw) => {
                let update = U::from_ww_bytes_owned(&raw.data)?;
                let observed = |value, t, sample_times, missed| {
                    ObserveEvent::Update(Observed {
                        value,
                        t,
                        sample_times,
                        missed,
                        received: raw.received,
                    })
                };
                let carried = std::mem::take(&mut self.missed);
                let raw_missed = raw.missed.saturating_add(carried);
                match self.extract {
                    Extract::One(extract) => match extract(update) {
                        Some(value) => observed(value, raw.t, raw.sample_times.clone(), raw_missed),
                        None => {
                            self.missed = raw_missed;
                            return Ok(());
                        }
                    },
                    Extract::Samples(extract) => {
                        let Some(batched) = extract(update) else {
                            self.missed = raw_missed;
                            return Ok(());
                        };
                        // the samples' times are the update's `sample_times`
                        let samples = match batched.into_samples(raw.t, raw.sample_times.as_deref())
                        {
                            Ok(samples) => samples,
                            Err(e) => {
                                warn!("malformed PropertyUpdate, samples left out: {e:?}");
                                self.missed = raw_missed;
                                return Ok(());
                            }
                        };
                        // what was missed goes with the first sample
                        let mut missed = raw_missed;
                        for (value, t) in samples {
                            self.pending.push_back(observed(
                                value,
                                t,
                                None,
                                std::mem::take(&mut missed),
                            ));
                        }
                        return Ok(());
                    }
                }
            }
            QueueItem::Disconnected => ObserveEvent::Disconnected,
            QueueItem::Resumed => ObserveEvent::Resumed,
            QueueItem::Dropped { events } => ObserveEvent::Dropped { events },
            QueueItem::Ended => ObserveEvent::Ended,
        };
        self.pending.push_back(ev);
        Ok(())
    }

    /// Next update, [ObserveEvent::Disconnected], [ObserveEvent::Resumed], [ObserveEvent::Dropped] or
    /// [ObserveEvent::Ended]. [StreamError::Closed] once nothing more can come (the link went down without
    /// `keep_streams`, the level ended).
    pub async fn recv_event(&mut self) -> Result<ObserveEvent<T>, StreamError> {
        loop {
            if let Some(ev) = self.pending.pop_front() {
                return Ok(ev);
            }
            let item = self.queue.pop_async().await?;
            self.decode(item)?;
        }
    }

    /// Blocking variant of [Self::recv_event].
    pub fn recv_event_blocking(&mut self) -> Result<ObserveEvent<T>, StreamError> {
        loop {
            if let Some(ev) = self.pending.pop_front() {
                return Ok(ev);
            }
            let item = self.queue.pop_blocking()?;
            self.decode(item)?;
        }
    }

    /// Next update, skipping the other events.
    pub async fn recv(&mut self) -> Result<Observed<T>, StreamError> {
        loop {
            if let ObserveEvent::Update(u) = self.recv_event().await? {
                return Ok(u);
            }
        }
    }

    /// Blocking variant of [Self::recv].
    pub fn recv_blocking(&mut self) -> Result<Observed<T>, StreamError> {
        loop {
            if let ObserveEvent::Update(u) = self.recv_event_blocking()? {
                return Ok(u);
            }
        }
    }

    /// An update if one is queued, skipping the other events.
    pub fn try_recv(&mut self) -> Result<Option<Observed<T>>, StreamError> {
        loop {
            while let Some(ev) = self.pending.pop_front() {
                if let ObserveEvent::Update(u) = ev {
                    return Ok(Some(u));
                }
            }
            let Some(item) = self.queue.try_pop()? else {
                return Ok(None);
            };
            self.decode(item)?;
        }
    }

    /// Updates dropped because this observer's queue was full.
    pub fn dropped(&self) -> u64 {
        self.queue.lock().dropped_total
    }

    /// Whether the device ended it (its element of a resource array was removed, API-63, or the device after a
    /// reconnect observes none of its properties, EVO-118): no update comes after the queued ones, and the connection
    /// stays.
    pub fn is_ended(&self) -> bool {
        self.level.is_ended() || self.queue.lock().ended
    }

    /// The entries of the level's last request that the device did not apply ([Granted::refused]), by property name.
    pub fn refusals(&self) -> Vec<(String, ObserveRefusal)> {
        let state = self.level.lock();
        let refused = state.granted.iter().flat_map(|g| &g.refused);
        refused
            .map(|r| (name_of(&self.names, r.index.get().0), r.reason))
            .collect()
    }

    /// What the device applies to the level (for all its observers), None before it answered: as of the last
    /// answer the host waited for (a subscribe, `configure` or resume); the request sent when an observer is dropped
    /// isn't waited for.
    pub fn granted(&self) -> Option<Granted<U::Config>> {
        self.level.lock().granted.clone().map(Granted::typed)
    }

    /// Look at the latest value of each of the level's properties, with when it arrived.
    pub fn with_latest<R>(&self, f: impl FnOnce(&U::Latest) -> R) -> R {
        let state = self.level.lock();
        let latest = state
            .latest
            .get(&TypeId::of::<U>())
            .and_then(|latest| latest.as_any().downcast_ref())
            .expect("added with the observer, never removed");
        f(latest)
    }

    /// The latest value of each of the level's properties, with when it arrived.
    pub fn latest(&self) -> U::Latest
    where
        U::Latest: Clone,
    {
        self.with_latest(|l| l.clone())
    }

    fn reconfigure(
        &self,
        permits: Places<'_>,
        cfg: &U::Config,
        budget: Option<Option<u32>>,
    ) -> Result<Wait, Error> {
        let entries = cfg.to_entries();
        check_samples_taken(self.image_facts, &entries)?;
        self.mount().check()?;
        if self.queue.lock().ended {
            return Err(Error::User(format!(
                "observing level {:?} ended, the device observes none of its properties; observe it again",
                self.level.path
            )));
        }
        let mut state = self.level.lock();
        if state.ended {
            return Err(Error::User(format!(
                "level {:?} ended on the device (its element was removed), observe it again",
                self.level.path
            )));
        }
        if let Some(own) = state.observers.get_mut(&self.id) {
            own.cfg.entries = entries;
            if let Some(budget) = budget {
                own.cfg.budget = budget;
            }
        }
        let pending = self.level.pending(
            &mut state,
            &self.transport.mount,
            self.transport.default_timeout(),
            false,
        )?;
        Ok(send_pending(permits, pending))
    }

    fn current(&self) -> Result<Granted<U::Config>, Error> {
        self.granted()
            .ok_or_else(|| Error::User("the device didn't answer an observe request yet".into()))
    }

    /// Change what this observer asks for, its budget stays; returns what the device applies to the level now.
    pub async fn configure(&self, cfg: U::Config) -> Result<Granted<U::Config>, Error> {
        self.configure_inner(cfg, None).await
    }

    /// Change what this observer asks for and its budget (`None` leaves it to the device).
    pub async fn configure_with_budget(
        &self,
        cfg: U::Config,
        budget: Option<u32>,
    ) -> Result<Granted<U::Config>, Error> {
        self.configure_inner(cfg, Some(budget)).await
    }

    async fn configure_inner(
        &self,
        cfg: U::Config,
        budget: Option<Option<u32>>,
    ) -> Result<Granted<U::Config>, Error> {
        let permits = self.transport.reserve(2).await?;
        match self.reconfigure(permits, &cfg, budget)? {
            Some((done_rx, generation)) => {
                let answer = done_rx.await.unwrap_or(Err(Error::EventLoopNotRunning));
                self.level.answered(generation, answer).map(Granted::typed)
            }
            None => self.current(),
        }
    }

    /// Blocking variant of [Self::configure].
    pub fn configure_blocking(&self, cfg: U::Config) -> Result<Granted<U::Config>, Error> {
        let permits = futures_lite::future::block_on(self.transport.reserve(2))?;
        match self.reconfigure(permits, &cfg, None)? {
            Some((done_rx, generation)) => {
                let answer = done_rx
                    .blocking_recv()
                    .unwrap_or(Err(Error::EventLoopNotRunning));
                self.level.answered(generation, answer).map(Granted::typed)
            }
            None => self.current(),
        }
    }
}

impl<U: LevelUpdate, T> Drop for Observer<U, T> {
    fn drop(&mut self) {
        let registry = &self.transport.observes;
        let mut levels = registry.lock().unwrap_or_else(|e| e.into_inner());
        // spirit-level: allow(nested-locks) lock order: the observe registry, then a level; no path takes a level first
        let mut state = self.level.lock();
        state.observers.remove(&self.id);
        // an ended level may have been replaced by a new subscription to its path meanwhile
        let ours = levels
            .get(&self.level.path)
            .is_some_and(|l| std::ptr::addr_eq(Arc::as_ptr(l), Arc::as_ptr(&self.level)));
        if state.observers.is_empty() && ours {
            levels.remove(&self.level.path);
        }
        if !state.routed {
            // not connected: nothing to tell the device
            return;
        }
        let permits = match self.transport.try_reserve_many(2) {
            Ok(Some(permits)) => permits,
            Ok(None) => {
                warn!(
                    "command queue full, observe settings of {:?} not updated",
                    self.level.path
                );
                return;
            }
            // the link is gone: nobody to tell
            Err(_) => return,
        };
        match self.level.pending(
            &mut state,
            &self.transport.mount,
            self.transport.default_timeout(),
            false,
        ) {
            // nobody waits for the answer
            Ok(pending) => _ = send_pending(permits, pending),
            Err(e) => debug!("observe request not built: {e:?}"),
        }
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    /// A level at `path` that nobody observes yet.
    pub(crate) fn level(path: &[ResourceIndex]) -> Arc<dyn LevelRoute> {
        let mount = MountBinding::default();
        level_of(&mut HashMap::new(), path, &mount).expect("no other level is there")
    }

    fn cfg(entries: &[(u32, ObserveMode)], budget: Option<u32>) -> ObserveConfig {
        ObserveConfig {
            entries: entries.iter().copied().collect(),
            budget,
        }
    }

    const MS: Duration = Duration::from_millis(1);

    #[test]
    fn merge_gives_everyone_at_least_what_it_asked_for() {
        let a = cfg(&[(0, on_change(10 * MS)), (1, periodic(5 * MS))], Some(100));
        let b = cfg(
            &[
                (0, periodic(50 * MS)),
                (1, periodic(2 * MS)),
                (2, ObserveMode::Off),
            ],
            None,
        );
        let c = cfg(&[(0, on_change(4 * MS)), (3, on_change(MS))], Some(300));
        assert_eq!(
            ObserveConfig::merge([&a, &b, &c]),
            cfg(
                &[
                    (0, on_change_or_beat(4 * MS, 50 * MS)),
                    (1, periodic(2 * MS)),
                    (3, on_change(MS)),
                ],
                Some(300)
            )
        );
        // a beat shorter than the on-change interval is just periodic
        let d = cfg(&[(0, on_change(10 * MS))], None);
        let e = cfg(&[(0, periodic(MS))], None);
        assert_eq!(
            ObserveConfig::merge([&d, &e]),
            cfg(&[(0, periodic(MS))], None)
        );
        assert_eq!(ObserveConfig::merge([]), ObserveConfig::default());
    }

    /// Every sample for one observer is every sample for all, as fresh as the most impatient one wants.
    #[test]
    fn merge_samples() {
        let a = cfg(
            &[(0, samples(20 * MS)), (1, samples_every(MS, 50 * MS))],
            None,
        );
        let b = cfg(
            &[(0, periodic(5 * MS)), (1, samples_every(2 * MS, 10 * MS))],
            None,
        );
        assert_eq!(
            ObserveConfig::merge([&a, &b]),
            cfg(
                &[(0, samples(5 * MS)), (1, samples_every(MS, 10 * MS))],
                None
            )
        );
        let c = cfg(&[(0, on_change(30 * MS))], None);
        assert_eq!(ObserveConfig::merge([&c, &a]).entries[&0], samples(20 * MS));
    }

    /// Updates without data, and their samples' times, cost memory too (CLT-126): dropped and counted.
    #[test]
    fn queue_is_bounded_in_updates_and_sample_times() {
        let update = |times: Option<usize>| {
            QueueItem::Update(Arc::new(RawUpdate {
                data: vec![],
                t: None,
                sample_times: times.map(|n| vec![Second::new(ww_si::Prefix::Micro, 0u32); n]),
                missed: 0,
                received: Instant::now(),
            }))
        };
        let limit = 1024;
        let max = updates_max(limit);
        let queue = Queue::new(limit);
        for _ in 0..max + 10 {
            queue.push(update(None));
        }
        assert_eq!(queue.lock().items.len(), max);
        assert_eq!(queue.lock().dropped_total, 10);

        let queue = Queue::new(limit);
        let times = limit / size_of::<Second>();
        queue.push(update(Some(times)));
        queue.push(update(Some(1)));
        assert_eq!(queue.lock().items.len(), 1);
        assert_eq!(queue.lock().dropped_total, 1);
    }
}
