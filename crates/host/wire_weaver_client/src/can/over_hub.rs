//! A [CanBus] through the ww hub (CBUS-22): the hub owns the bus's interface and shares it, this program's messages
//! go through a connection to the hub's API (`ww_hub_api::Buses`).
//!
//! A task ([run]) reads the hub's feed into the bus's ports. When the hub goes away (a restart, a newer hub), it
//! attaches again for [GIVE_UP] before the bus closes; a message sent meanwhile fails at once, since a late request is
//! worse than an error. Request ids come from the block the hub gave: the hub finds this program's answers by them.

use std::collections::BTreeMap;
use std::ops::Range;
use std::pin::Pin;
use std::sync::atomic::AtomicBool;
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::Duration;

use tokio::sync::{Notify, broadcast};
use tokio::time::{Instant, sleep, timeout_at};
use tracing::{debug, trace, warn};
use wire_weaver::Priority;
use wire_weaver::shrink_wrap::{MaxLen, UNib32};
use ww_byte_stream::Target;
use ww_chorus::ww_chorus_api::{BusBitRates, NodeId, NodeInfoOwned, UniqueId};
use ww_hub_api::{
    BusAddress, BusAttached, BusErrorOwned, BusFormat, BusItemOwned, BusPart, BusPriority,
};

use super::{
    BusMessage, CanBus, CanFormat, CanNodeId, Control, Routes, Shared, SourceId, TxQueue, TxStamp,
    random_below,
};
use crate::hub::{HubClient, HubMode, ensure_running, hub_running, served_here};
use crate::local_socket::{OpenError, Tunnel, open, refusal};
use crate::{CallError, ClientConfig, Error, Stream, StreamError};

/// How long a bus whose hub went away waits for the next one before it closes.
const GIVE_UP: Duration = Duration::from_secs(10);

/// How long a program waits for the hub to open a bus. The hub may first ask another program for the board of its
/// adapter, which has 8 s to let it go. A hub that dies ends the wait at once.
const ATTACH_TIMEOUT: Duration = Duration::from_secs(15);

/// The wait before the hub is asked again, doubled each time.
const RETRY_FIRST: Duration = Duration::from_millis(100);
const RETRY_MAX: Duration = Duration::from_secs(1);

/// Bytes of the feed waiting for [run], which only hands them on: a second of a full CAN FD bus.
const FEED_QUEUE_MAX: usize = 1 << 20;

/// Facts a discovery has not taken yet; past this it reads everything known again.
const FACTS_MAX: usize = 256;

/// The fewest request ids that can be shared between discovery and the requests of a bus client.
const IDS_MIN: u32 = 4;

type Feed = Stream<BusItemOwned>;

/// Which hub a bus goes through.
enum At {
    /// The user's
    User,
    /// The one this connects to
    Config(Box<ClientConfig>),
}

/// Why a program isn't attached to a bus of the hub.
#[derive(Debug, thiserror::Error)]
enum AttachError {
    #[error("the ww hub can't be reached: {0:#}")]
    Unreachable(anyhow::Error),
    #[error("CAN bus {bus}: the ww hub opens it, but not within {ATTACH_TIMEOUT:?}")]
    NoAnswer { bus: String },
    #[error("the running ww hub is too old to share a CAN bus")]
    TooOld,
    #[error("CAN bus {bus} through the ww hub: {why}")]
    Refused {
        bus: String,
        #[source]
        why: BusErrorOwned,
    },
    #[error("CAN bus {bus}: the ww hub answered with {what}")]
    BadAnswer { bus: String, what: &'static str },
}

impl AttachError {
    /// The hub doesn't have the bus, so this program may open the interface itself.
    fn leaves_the_interface(&self) -> bool {
        match self {
            AttachError::Unreachable(_) | AttachError::TooOld => true,
            AttachError::Refused { why, .. } => matches!(why, BusErrorOwned::Open { .. }),
            // the hub may still open it, and has the interface then
            AttachError::NoAnswer { .. } | AttachError::BadAnswer { .. } => false,
        }
    }
}

/// What the hub knows of the bus beyond its messages, as it learns it.
#[derive(Clone, Debug)]
pub(super) enum Fact {
    /// What the board on `node` tells about itself
    Info { node: NodeId, info: NodeInfoOwned },
    /// Two boards answered as `node`
    Conflict {
        node: NodeId,
        unique_ids: [UniqueId; 2],
    },
    /// The hub's allocator gave `node` to a board
    Allocated { unique_id: UniqueId, node: NodeId },
    /// Another hub gave other request ids: those of discovery. The messages of the time without a hub are lost
    Ids(Range<u32>),
    /// Messages were lost on the way from the hub
    Missed,
    /// The hub went away: nothing is heard until the next [Self::Ids]
    Away,
}

/// The request ids of this program on the bus.
#[derive(Clone, Debug, Default)]
struct Ids {
    discovery: Range<u32>,
    requests: Range<u32>,
    /// The next of `requests`
    next: u32,
}

impl Ids {
    /// The ids `first..first + count` shared out, `None` when they are too few.
    fn new(first: u32, count: u32) -> Option<Ids> {
        let end = first.checked_add(count)?;
        if first == 0 || count < IDS_MIN {
            return None;
        }
        let requests = first + count / 4..end;
        Some(Ids {
            discovery: first..requests.start,
            // at random: the block was another program's a while ago
            next: requests.start + random_below(requests.end - requests.start),
            requests,
        })
    }

    fn next(&mut self) -> UNib32 {
        let id = self.next;
        self.next = id + 1;
        if self.next >= self.requests.end {
            self.next = self.requests.start;
        }
        UNib32(id)
    }
}

/// The bus as the hub has it. The format must not change while it is open, the hub's node id may.
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
struct Terms {
    own: CanNodeId,
    format: CanFormat,
}

/// A connection to the hub that is attached to the bus.
struct Attached {
    client: HubClient,
    feed: Feed,
    terms: Terms,
    bit_rates: Option<BusBitRates>,
    ids: Ids,
}

#[derive(Default)]
struct State {
    /// `None` while the hub is away
    client: Option<Arc<HubClient>>,
    ids: Ids,
    /// The hub told all it knew when this program attached
    is_ready: bool,
    /// The last info of each node, of the board that told it: one per node id at most
    infos: BTreeMap<NodeId, NodeInfoOwned>,
    allocations: BTreeMap<NodeId, UniqueId>,
    /// What each discovery of this program wants the hub to do
    wishes: BTreeMap<u64, BusPart>,
    next_wish: u64,
}

/// The connection of a [CanBus] to the hub.
pub(super) struct HubLink {
    name: String,
    at: At,
    state: Mutex<State>,
    facts: broadcast::Sender<Fact>,
    wishes_changed: Notify,
}

/// What a discovery wants the hub to do on the bus, until it is dropped.
pub(super) struct Wish {
    link: Arc<HubLink>,
    id: u64,
}

impl Drop for Wish {
    fn drop(&mut self) {
        self.link.state().wishes.remove(&self.id);
        self.link.wishes_changed.notify_one();
    }
}

impl Wish {
    pub(super) fn new(link: Arc<HubLink>, part: BusPart) -> Wish {
        let id = {
            let mut state = link.state();
            let id = state.next_wish;
            state.next_wish += 1;
            state.wishes.insert(id, part);
            id
        };
        link.wishes_changed.notify_one();
        Wish { link, id }
    }

    pub(super) fn set(&self, part: BusPart) {
        self.link.state().wishes.insert(self.id, part);
        self.link.wishes_changed.notify_one();
    }

    /// The hub's allocator table, by node id: empty unless this asks for the allocator.
    pub(super) fn allocations(&self) -> Vec<(NodeId, UniqueId)> {
        let state = self.link.state();
        if !state.wishes.get(&self.id).is_some_and(|w| w.allocator) {
            return Vec::new();
        }
        let table = state.allocations.iter();
        table.map(|(node, board)| (*node, *board)).collect()
    }
}

/// Why [HubLink::follow] ended.
enum Ended {
    /// The hub closed the bus
    Closed(String),
    /// The connection to the hub is gone
    Lost(String),
}

impl HubLink {
    fn state(&self) -> MutexGuard<'_, State> {
        self.state.lock().expect("not poisoned")
    }

    /// The facts from now on.
    pub(super) fn facts(&self) -> broadcast::Receiver<Fact> {
        self.facts.subscribe()
    }

    /// The facts that hold now: the request ids, whether the hub is away, and every node's info.
    pub(super) fn known(&self) -> Vec<Fact> {
        let state = self.state();
        let infos = state.infos.iter().map(|(node, info)| Fact::Info {
            node: *node,
            info: info.clone(),
        });
        let ids = Fact::Ids(state.ids.discovery.clone());
        let away = state.client.is_none().then_some(Fact::Away);
        [ids].into_iter().chain(away).chain(infos).collect()
    }

    /// The info of the board that was on `node` last.
    pub(super) fn info(&self, node: NodeId) -> Option<NodeInfoOwned> {
        self.state().infos.get(&node).cloned()
    }

    /// The next request id of a bus client.
    pub(super) fn next_request_id(&self) -> UNib32 {
        self.state().ids.next()
    }

    /// Has the hub send a Chorus message; returns once it waits for the bus with the others' messages.
    pub(super) async fn send(
        &self,
        destination: u8,
        priority: Priority,
        message: &[u8],
    ) -> Result<(), String> {
        let client = self.state().client.clone();
        let client = client.ok_or_else(|| format!("CAN bus {}: the ww hub is away", self.name))?;
        let bytes = MaxLen::new(message.to_vec())
            .map_err(|e| format!("a message of {} bytes: {e:?}", message.len()))?;
        client
            .buses()
            .send(
                BusAddress(destination),
                BusPriority(priority.level()),
                bytes,
            )
            .priority(priority)
            .call()
            .await
            .map_err(|e| format!("CAN bus {} through the ww hub: {e}", self.name))
    }

    /// What the discoveries of this program want of the hub together.
    fn part(&self) -> BusPart {
        let state = self.state();
        let mut part = BusPart::default();
        for wish in state.wishes.values() {
            part.host |= wish.host;
            part.allocator |= wish.allocator;
        }
        part
    }

    async fn take_part(&self, part: BusPart) {
        let Some(client) = self.state().client.clone() else {
            return;
        };
        if let Err(e) = client.buses().take_part(part).call().await {
            warn!("CAN bus {}: the ww hub doesn't do {part:?}: {e}", self.name);
        }
    }

    /// Takes a new connection into use: its feed.
    fn take_up(&self, attached: Attached) -> Feed {
        let discovery = attached.ids.discovery.clone();
        {
            let mut state = self.state();
            state.client = Some(Arc::new(attached.client));
            state.ids = attached.ids;
            state.is_ready = false;
            // another hub's allocator starts with a table of its own
            state.allocations.clear();
        }
        self.tell(Fact::Ids(discovery));
        attached.feed
    }

    fn tell(&self, fact: Fact) {
        // no receiver: no discovery runs
        let _ = self.facts.send(fact);
    }

    /// Hands the feed to the bus's ports and tells the hub what to do, until the bus closes or the hub is gone.
    async fn follow(&self, routes: &Routes, feed: &mut Feed) -> Ended {
        let mut told = BusPart::default();
        let mut dropped = feed.dropped();
        loop {
            let part = self.part();
            if part != told {
                self.take_part(part).await;
                told = part;
            }
            let item = tokio::select! {
                item = feed.recv() => item,
                () = self.wishes_changed.notified() => continue,
            };
            let now_dropped = feed.dropped();
            if now_dropped > dropped {
                self.missed(routes, now_dropped - dropped);
                dropped = now_dropped;
            }
            match item {
                Ok(BusItemOwned::Closed { why }) => return Ended::Closed(why),
                Ok(item) => self.take(routes, item),
                Err(StreamError::DeserializeError(e)) => {
                    warn!(
                        "CAN bus {}: an unknown item of the ww hub: {e:?}",
                        self.name
                    );
                }
                Err(e) => return Ended::Lost(e.to_string()),
            }
        }
    }

    fn missed(&self, routes: &Routes, count: u64) {
        warn!(
            "CAN bus {}: {count} messages lost on the way from the ww hub",
            self.name
        );
        let mut stats = routes.stats.lock().expect("not poisoned");
        let count = u32::try_from(count).unwrap_or(u32::MAX);
        stats.rx_lost = stats.rx_lost.saturating_add(count);
        drop(stats);
        self.tell(Fact::Missed);
    }

    /// Takes in an item of the feed, but [BusItemOwned::Closed].
    fn take(&self, routes: &Routes, item: BusItemOwned) {
        match item {
            BusItemOwned::Message {
                source,
                destination,
                priority,
                bytes,
            } => {
                let (Some(source), Some(priority)) =
                    (SourceId::new(source.0), Priority::new(priority.0))
                else {
                    debug!("CAN bus {}: a message from nowhere", self.name);
                    return;
                };
                routes.publish(BusMessage {
                    source,
                    destination: destination.0,
                    priority,
                    bytes: bytes.into(),
                });
            }
            BusItemOwned::Missed { count } => self.missed(routes, count.get()),
            BusItemOwned::Info { node, info } => {
                if can_node(node).is_none() {
                    return;
                }
                // stored first: a discovery that hears the node only now looks here
                self.state().infos.insert(node, info.clone());
                self.tell(Fact::Info { node, info });
            }
            BusItemOwned::Conflict {
                node,
                first,
                second,
            } => self.tell(Fact::Conflict {
                node,
                unique_ids: [first, second],
            }),
            BusItemOwned::Allocated { unique_id, node } => self.allocated(unique_id, node),
            BusItemOwned::Ready => self.state().is_ready = true,
            BusItemOwned::Closed { .. } => {}
            BusItemOwned::Unknown(item) => trace!("CAN bus {}: item {item} skipped", self.name),
        }
    }

    fn allocated(&self, unique_id: UniqueId, node: NodeId) {
        if can_node(node).is_none() {
            return;
        }
        let is_news = {
            let mut state = self.state();
            let is_new = state.allocations.get(&node) != Some(&unique_id);
            // a board has one node id
            state.allocations.retain(|_, board| *board != unique_id);
            state.allocations.insert(node, unique_id);
            is_new && state.is_ready
        };
        if is_news {
            self.tell(Fact::Allocated { unique_id, node });
        }
    }

    /// Attaches to the bus again, for [GIVE_UP]: the new feed, or why the bus is over. It starts no hub: whoever
    /// stopped the last one meant it.
    async fn attach_again(&self, routes: &Routes, format: CanFormat) -> Result<Feed, String> {
        let deadline = Instant::now() + GIVE_UP;
        let mut wait = RETRY_FIRST;
        loop {
            let why = match timeout_at(deadline, attach(&self.at, false, &self.name)).await {
                Ok(Ok(attached)) if attached.terms.format == format => {
                    // the hub may be another node now: it leaves its id to a host or board that has it
                    routes.move_to(attached.terms.own);
                    return Ok(self.take_up(attached));
                }
                Ok(Ok(attached)) => {
                    return Err(format!(
                        "the ww hub came back with {:?} frames, they were {format:?}",
                        attached.terms.format
                    ));
                }
                Ok(Err(
                    e @ AttachError::Refused {
                        why: BusErrorOwned::NotAllowed { .. },
                        ..
                    },
                )) => return Err(e.to_string()),
                Ok(Err(e)) => e.to_string(),
                Err(_) => "it doesn't answer".to_owned(),
            };
            if Instant::now() + wait >= deadline {
                return Err(format!("the ww hub is gone: {why}"));
            }
            debug!("CAN bus {}: no ww hub yet: {why}", self.name);
            sleep(wait).await;
            wait = (wait * 2).min(RETRY_MAX);
        }
    }
}

/// The interface is the hub's: this program neither times frames nor switches bit rates.
impl Control for HubLink {
    fn stamps_tx(&self) -> bool {
        false
    }

    fn take_tx_stamp(&self) -> Option<TxStamp> {
        None
    }

    fn set(
        &self,
        rates: BusBitRates,
    ) -> Pin<Box<dyn Future<Output = std::io::Result<()>> + Send + '_>> {
        self.check(rates)
    }

    fn check(
        &self,
        _rates: BusBitRates,
    ) -> Pin<Box<dyn Future<Output = std::io::Result<()>> + Send + '_>> {
        let e = std::io::Error::new(
            std::io::ErrorKind::Unsupported,
            format!(
                "CAN bus {} is shared through the ww hub, which keeps its bit rates: stop the hub to switch them",
                self.name
            ),
        );
        Box::pin(std::future::ready(Err(e)))
    }

    /// Leaves the bus; the hub keeps it for the other programs.
    fn close(&self) -> Pin<Box<dyn Future<Output = std::io::Result<()>> + Send + '_>> {
        Box::pin(async move {
            let client = self.state().client.take();
            if let Some(client) = client
                && let Err(e) = client.cmd().disconnect().asynch().await
            {
                debug!("CAN bus {}: leaving the ww hub: {e}", self.name);
            }
            Ok(())
        })
    }
}

/// The task of a bus through the hub: its feed, and the next hub's when one goes away.
async fn run(link: Arc<HubLink>, routes: Arc<Routes>, mut feed: Feed, format: CanFormat) {
    loop {
        let ended = link.follow(&routes, &mut feed).await;
        // taken out first: it drops, maybe slowly, without the lock
        let client = link.state().client.take();
        drop(client);
        match ended {
            Ended::Closed(why) => return routes.close(why),
            Ended::Lost(why) => {
                warn!("CAN bus {}: the ww hub went away ({why})", link.name);
                link.tell(Fact::Away);
            }
        }
        feed = match link.attach_again(&routes, format).await {
            Ok(feed) => feed,
            Err(why) => return routes.close(why),
        };
        debug!("CAN bus {}: attached through the ww hub again", link.name);
    }
}

fn can_node(node: NodeId) -> Option<CanNodeId> {
    CanNodeId::new(u8::try_from(node.0.0).ok()?)
}

/// Connects to the hub; `starts` the user's when none runs.
async fn connect(at: &At, starts: bool) -> anyhow::Result<HubClient> {
    let config = match at {
        At::User => {
            let socket = ensure_running(starts).await?;
            ClientConfig::new().hub_api_at(socket.display().to_string())
        }
        At::Config(config) => ClientConfig::clone(config),
    };
    // boxed: a connect is a big future
    Box::pin(HubClient::config(|_| config.clone()).connect()).await
}

/// Connects to the hub and attaches to its bus `bus`.
async fn attach(at: &At, starts: bool, bus: &str) -> Result<Attached, AttachError> {
    let client = connect(at, starts)
        .await
        .map_err(AttachError::Unreachable)?;
    let refused = |why| AttachError::Refused {
        bus: bus.to_owned(),
        why,
    };
    let name = MaxLen::new(bus.to_owned()).map_err(|e| {
        refused(BusErrorOwned::Open {
            why: format!("a name of {} bytes: {e:?}", bus.len()),
        })
    })?;
    let attach = client.buses().attach(name).with_timeout(ATTACH_TIMEOUT);
    let attached = attach.call().await.map_err(|e| match e {
        CallError::Client(Error::Timeout) => AttachError::NoAnswer {
            bus: bus.to_owned(),
        },
        CallError::Device(why) => refused(why),
        CallError::Unimplemented { .. } => AttachError::TooOld,
        CallError::Common(e) => AttachError::Unreachable(anyhow::anyhow!("{e}")),
        CallError::Client(e) => AttachError::Unreachable(e.into()),
    })?;
    let (terms, ids) = terms_of(&attached).map_err(|what| AttachError::BadAnswer {
        bus: bus.to_owned(),
        what,
    })?;
    let feed = client.buses().feed().queue_bytes(FEED_QUEUE_MAX);
    let feed = feed.call().await;
    let feed = feed.map_err(|e| AttachError::Unreachable(e.into()))?;
    Ok(Attached {
        client,
        feed,
        terms,
        bit_rates: attached.bit_rates,
        ids,
    })
}

fn terms_of(attached: &BusAttached) -> Result<(Terms, Ids), &'static str> {
    let own = can_node(attached.own).ok_or("a node id that is none of CAN")?;
    let format = match attached.format {
        BusFormat::Classic => CanFormat::Classic,
        BusFormat::Fd { rate_switch } => CanFormat::Fd { rate_switch },
        BusFormat::Unknown(_) => return Err("frames of a newer version"),
    };
    let ids = attached.request_ids;
    let ids = Ids::new(ids.first.0, u32::from(ids.count.get())).ok_or("too few request ids")?;
    Ok((Terms { own, format }, ids))
}

fn start(name: &str, at: At, attached: Attached) -> CanBus {
    let (terms, bit_rates) = (attached.terms, attached.bit_rates);
    let link = Arc::new(HubLink {
        name: name.to_owned(),
        at,
        state: Mutex::default(),
        facts: broadcast::channel(FACTS_MAX).0,
        wishes_changed: Notify::new(),
    });
    let feed = link.take_up(attached);
    let routes = Arc::new(Routes::new(terms.own));
    let task = tokio::spawn(run(link.clone(), routes.clone(), feed, terms.format));
    let shared = Shared {
        name: name.to_owned(),
        format: terms.format,
        routes,
        presence: super::presence::Presence::new(None),
        // has no reader: what this program sends goes to `hub`
        to_bus: TxQueue::new().0,
        control: link.clone(),
        rates: Arc::new(Mutex::new(bit_rates)),
        switching: Arc::default(),
        tasks: vec![task.abort_handle()],
        closed: AtomicBool::new(false),
        hub: Some(link),
    };
    CanBus {
        shared: Arc::new(shared),
    }
}

/// [CanBus::over_hub].
pub(super) async fn over_hub(name: &str, hub: ClientConfig) -> Result<CanBus, anyhow::Error> {
    let at = At::Config(Box::new(hub));
    let attached = attach(&at, false, name).await?;
    Ok(start(name, at, attached))
}

/// Whether a bus is reached through the user's hub in `mode`, `None` when not: `Some(true)` starts one.
fn uses_hub(mode: HubMode) -> Option<bool> {
    match mode {
        HubMode::Direct => None,
        HubMode::Auto => hub_running().then_some(false),
        HubMode::Prefer | HubMode::Required => Some(true),
    }
}

/// Refuses the bus `name` to the adapter of a bus that the hub in this process opens: the hub opens one bus at a time,
/// so it would wait for itself.
fn check_not_nested(name: &str) -> anyhow::Result<()> {
    match super::opening() {
        Some(outer) if served_here().is_some() => anyhow::bail!(
            "the ww hub can't open CAN bus {outer}: its adapter is a node of CAN bus {name}"
        ),
        _ => Ok(()),
    }
}

/// A connection to the node `node` of the bus `name` through the user's hub, which has or opens the interface, by the
/// same rules as [open_shared]. `None` when this process has the bus or opens the interface itself.
///
/// # Errors
///
/// The hub has the bus and the node can't be reached: opening the interface directly would only find it in use.
pub(super) async fn open_node(
    mode: HubMode,
    name: &str,
    node: CanNodeId,
) -> Result<Option<Box<Tunnel>>, anyhow::Error> {
    if CanBus::find(name).is_some() {
        return Ok(None);
    }
    let Some(starts) = uses_hub(mode) else {
        return Ok(None);
    };
    check_not_nested(name)?;
    // attached until the node's tunnel holds the bus: the hub opens the interface, or says why it can't
    let attached = match attach(&At::User, starts, name).await {
        Ok(attached) => attached,
        Err(e) if mode != HubMode::Required && e.leaves_the_interface() => {
            debug!("CAN bus {name}: opened directly, {e}");
            return Ok(None);
        }
        Err(e) => return Err(e.into()),
    };
    let key = format!("can:{name}:{}", node.get());
    let socket = ensure_running(false).await?;
    let answer_timeout = crate::byte_stream::LOCAL_ANSWER_TIMEOUT;
    let tunnel = match open(&socket, Target::Device(key.clone()), answer_timeout).await {
        Ok(tunnel) => tunnel,
        Err(OpenError::Refused { answer, .. }) => {
            return Err(refusal(format!("{key} through the ww hub"), answer).into());
        }
        Err(e @ OpenError::Io(_)) => anyhow::bail!("{key} through the ww hub: {e}"),
    };
    drop(attached);
    Ok(Some(Box::new(tunnel)))
}

/// [CanBus::open_shared].
pub(super) async fn open_shared(name: &str) -> Result<CanBus, anyhow::Error> {
    if let Some(bus) = CanBus::find(name) {
        return Ok(bus);
    }
    let mode = HubMode::from_env();
    let Some(starts) = uses_hub(mode) else {
        return CanBus::open_named(name).await;
    };
    check_not_nested(name)?;
    match attach(&At::User, starts, name).await {
        Ok(attached) => Ok(start(name, At::User, attached)),
        Err(e) if mode != HubMode::Required && e.leaves_the_interface() => {
            debug!("CAN bus {name}: opened directly, {e}");
            CanBus::open_named(name).await
        }
        Err(e) => Err(e.into()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_ids_are_shared_out_and_wrap() {
        let mut ids = Ids::new(0x4200, 512).unwrap();
        assert_eq!(ids.discovery, 0x4200..0x4280);
        assert_eq!(ids.requests, 0x4280..0x4400);
        ids.next = 0x43ff;
        assert_eq!(ids.next(), UNib32(0x43ff));
        assert_eq!(ids.next(), UNib32(0x4280));
    }

    #[test]
    fn too_few_ids_are_refused() {
        assert!(Ids::new(1, 3).is_none());
        assert!(Ids::new(0, 512).is_none(), "0 asks for no answer");
        assert!(Ids::new(u32::MAX, 512).is_none());
        let ids = Ids::new(1, 4).unwrap();
        assert_eq!((ids.discovery, ids.requests), (1..2, 2..5));
    }

    #[test]
    fn only_a_bus_the_hub_does_not_have_is_opened_directly() {
        let refused = |why| AttachError::Refused {
            bus: "can0".to_owned(),
            why,
        };
        let why = || "no".to_owned();
        assert!(refused(BusErrorOwned::Open { why: why() }).leaves_the_interface());
        assert!(!refused(BusErrorOwned::NotAllowed { why: why() }).leaves_the_interface());
        assert!(!refused(BusErrorOwned::TooManyPrograms).leaves_the_interface());
        assert!(AttachError::TooOld.leaves_the_interface());
        let bus = "can0".to_owned();
        assert!(!AttachError::NoAnswer { bus }.leaves_the_interface());
    }
}
