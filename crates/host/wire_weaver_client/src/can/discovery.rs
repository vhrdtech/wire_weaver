//! Discovery on a [CanBus] (CBUS-2): the host's roster of the bus's nodes, the allocator role and the bus-wide
//! bit-rate change, run by a task on a [ChorusPort] around `ww_chorus::discovery`'s sans-IO parts.
//!
//! [BusDiscovery::start] follows every node by its heartbeats (online until it misses 3, its uptime, reboots),
//! reads each node's info when it joins, and with [DiscoveryConfig::allocator] serves the allocator: nodes without
//! a node id get one, the same one for the same board, and of two boards found on one node id one is moved, unless
//! their ids are fixed. A board whose fixed id another board uses is silent ([DiscoveryEvent::Silent],
//! [BusDiscovery::silent]): a person gives one of them another id with [BusDiscovery::set_node_id].
//!
//! [BusDiscovery::watch_liveliness] follows what the nodes publish too (CBUS-10): a node that is online, and doesn't
//! publish a role within the period the bus API declares, is flagged with [DiscoveryEvent::PublishMissed].
//!
//! A host with another role than [Role::Listener] announces itself once a second (CBUS-27). It listens to who is there
//! for 1.5 to 1.8 s first, and takes neither the role of the allocator from another host that has it nor its node id:
//! [BusDiscovery::hosts], [DiscoveryEvent::Allocates], [DiscoveryEvent::OwnNodeMoved]. All discoveries on one [CanBus]
//! are one host.
//!
//! On a bus the ww hub shares ([CanBus::open_shared]) the hub reads the infos and serves the allocator, once for all
//! programs that ask for it by their [Role]; each program's discovery follows the heartbeats itself.
//!
//! Who may re-address a node: any sender on the bus, the host's [BusDiscovery::set_node_id] included. The checks a
//! security pass looks at are listed in `docs/transport/can.md`.

use std::collections::BTreeMap;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use tokio::sync::{Notify, broadcast};
use tokio::time::Instant;
use tracing::{debug, trace};
use wire_weaver::Priority;
use wire_weaver::shrink_wrap::UNib32;
use wire_weaver::shrink_wrap::prelude::*;
use ww_chorus::ChorusMessage;
use ww_chorus::discovery::allocator::{IdAllocator, UNCONFIRMED_MAX, allocation};
use ww_chorus::discovery::bit_rate::{BitRateSwitch, HostStep, LEAD_MIN};
pub use ww_chorus::discovery::bit_rate::{CallOff, SwitchOutcome};
pub use ww_chorus::discovery::host::OtherHost;
pub use ww_chorus::discovery::roster::{LongUptime, Member, SilentBoard};
use ww_chorus::discovery::roster::{Roster, RosterEvent};
use ww_chorus::discovery::{Destination, PseudoId, Source, Transmit, request};
pub use ww_chorus::ww_chorus_api::{
    BusBitRates, HostId, IdOrigin, KEEP_WAIT, NodeId, NodeInfoOwned, UniqueId,
};
use ww_si::Millis;
use ww_si::origins::{DeviceMicros, UnixMicros};
use ww_version::GlobalTypeId;

use liveliness::Liveliness;
pub use liveliness::{PublishMiss, RoleLiveliness};

use super::presence::Membership;
use super::{ALL, ALLOCATOR, CanBus, ChorusPort, ChorusRecvError, SourceId, random_below};

#[cfg(feature = "hub")]
mod follow;
mod liveliness;

/// One past the highest node id of CAN, the size of the roster and the allocator's table.
pub(super) const NODES: usize = ww_link::can::LAST_NODE as usize + 1;

/// Room for any message discovery sends.
const MESSAGE_MAX: usize = 128;

/// Events a [BusDiscovery::events] receiver has not read yet; it misses the oldest ones past this.
const EVENTS_MAX: usize = 256;

/// How long [listen] waits for the answers of a roll call: 64 node infos of a few frames each, on a busy 125 kbit/s bus.
const ROLL_CALL_ANSWERS_WAIT: Duration = Duration::from_millis(1500);

/// The priority of discovery's messages.
pub(super) const PRIORITY: Priority = Priority::NORMAL;

/// How often [BusDiscovery::keep_bit_rate] sends its message: a lost copy costs nothing.
pub const KEEP_COPIES: u32 = 3;

/// The time before each copy of [BusDiscovery::keep_bit_rate], the first one too: a board refuses one that comes in the
/// first [KEEP_WAIT] of its trial.
pub const KEEP_EVERY: Duration = Duration::from_millis(100);

const _: () = assert!(
    KEEP_EVERY.as_millis() > KEEP_WAIT.get() as u128,
    "the first copy counts"
);

/// How [BusDiscovery] takes part in discovery.
#[derive(Copy, Clone, Debug)]
pub struct DiscoveryConfig {
    heartbeat_period: Millis<u16>,
    allocator: bool,
    listen_only: bool,
    clock: SharedClock,
}

/// What the host does on the bus for discovery, [BusDiscovery::set_role].
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub enum Role {
    /// Follows the nodes and sends nothing by itself, as with [DiscoveryConfig::listen_only].
    Listener,
    /// Reads the info of each node that joins.
    Host,
    /// The host that also serves the allocator role, once no other host on the bus does.
    Allocator,
}

/// Where the host reads the bus's shared time, which a bit-rate switch of the whole bus is staged at.
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub enum SharedClock {
    /// The host's UTC: nodes whose clocks are synced to it.
    Utc,
    /// Tokio's clock, the shared time being `at` at its instant `start`: simulated nodes.
    Since {
        /// When the shared time was `at`
        start: Instant,
        /// The shared time at `start`
        at: UnixMicros<u64>,
    },
}

impl SharedClock {
    /// How long until the shared time `t`, zero when it passed.
    fn until(self, t: UnixMicros<u64>) -> Duration {
        let now = match self {
            SharedClock::Utc => std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap_or_default(),
            SharedClock::Since { start, at } => Duration::from_micros(at.raw()) + start.elapsed(),
        };
        Duration::from_micros(t.raw()).saturating_sub(now)
    }
}

impl Default for DiscoveryConfig {
    fn default() -> Self {
        Self::new()
    }
}

impl DiscoveryConfig {
    /// Nodes send a heartbeat each second; the host is not the allocator.
    pub const fn new() -> Self {
        DiscoveryConfig {
            heartbeat_period: Millis::new(1000),
            allocator: false,
            listen_only: false,
            clock: SharedClock::Utc,
        }
    }

    /// The bus's shared time, [SharedClock::Utc] by default.
    pub const fn clock(mut self, clock: SharedClock) -> Self {
        self.clock = clock;
        self
    }

    /// The nodes' heartbeat period: a node is offline after 3 and a half without one.
    pub const fn heartbeat_period(mut self, period: Millis<u16>) -> Self {
        self.heartbeat_period = period;
        self
    }

    /// The host serves the allocator role, once it listened whether another host does ([DiscoveryEvent::Allocates]). A
    /// node with the role doesn't announce it: the node and the host would both answer.
    pub const fn allocator(mut self, allocator: bool) -> Self {
        self.allocator = allocator;
        self
    }

    /// Sends nothing by itself: follows the nodes by their heartbeats without reading each one's info, and without
    /// the allocator role. Only [BusDiscovery::roll_call] and the methods that address a node send. For a bus that
    /// isn't the host's own.
    pub const fn listen_only(mut self, listen_only: bool) -> Self {
        self.listen_only = listen_only;
        self
    }

    fn role(self) -> Role {
        match (self.listen_only, self.allocator) {
            (true, _) => Role::Listener,
            (false, true) => Role::Allocator,
            (false, false) => Role::Host,
        }
    }
}

/// What discovery noticed on the bus.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum DiscoveryEvent {
    /// A node came online: its first heartbeat, its first after it was offline, or another board on its node id.
    Joined(NodeId),
    /// An online node started again.
    Rebooted(NodeId),
    /// A node missed 3 heartbeats.
    Offline(NodeId),
    /// A node told its node info.
    Info { node: NodeId, info: NodeInfoOwned },
    /// Two boards answered as one node id. With the allocator role one is moved to another id, unless the ids are
    /// fixed.
    Conflict {
        node: NodeId,
        unique_ids: [UniqueId; 2],
    },
    /// A board stays silent, because another one uses its fixed node id. [BusDiscovery::set_node_id] gives either
    /// board another id.
    Silent(SilentBoard),
    /// The allocator gave `node` to the board `unique_id`.
    Allocated { unique_id: UniqueId, node: NodeId },
    /// An online node did not publish a role within its period ([BusDiscovery::watch_liveliness]). It comes once.
    /// [Self::PublishResumed] ends it, and so does the node's [Self::Joined], [Self::Rebooted] or [Self::Offline].
    PublishMissed(PublishMiss),
    /// A node publishes a role again that it missed.
    PublishResumed {
        node: NodeId,
        /// The role, by its trait's id in the `ww_global` ledger.
        role: GlobalTypeId,
        /// How long it did not, from [PublishMiss::since] on.
        quiet_for: Duration,
    },
    /// Another host is on the bus.
    HostHeard(OtherHost),
    /// Another host has other roles or another node id than before.
    HostChanged(OtherHost),
    /// Another host was silent for 3 and a half periods.
    HostLeft(OtherHost),
    /// This host hands out the node ids from now on, or not any more: another host does.
    Allocates(bool),
    /// Another host or a board has this host's node id, so this host took a free one. Its connections to nodes through
    /// the bus ended.
    OwnNodeMoved { from: NodeId, to: NodeId },
    /// Another host or a board has this host's node id, and no other id is free: both use it.
    OwnNodeShared(NodeId),
}

/// What [listen] heard of one node.
#[derive(Clone, Debug)]
pub struct HeardNode {
    /// Its last heartbeat, uptime and whether it is online.
    pub member: Member,
    /// Its node info, when it answered a roll call.
    pub info: Option<NodeInfoOwned>,
}

/// What [listen] heard on a bus.
#[derive(Clone, Debug, Default)]
pub struct Heard {
    /// Every node heard, by node id.
    pub nodes: Vec<HeardNode>,
    /// Node ids two boards answered as.
    pub conflicts: Vec<(NodeId, [UniqueId; 2])>,
    /// Boards that stay silent, because another board uses their fixed node id.
    pub silent: Vec<SilentBoard>,
    /// The other hosts on the bus. One that only listens, or of an earlier version, doesn't tell.
    pub hosts: Vec<OtherHost>,
    /// This host's node id before and now, when another host or a board turned out to have the first one.
    pub moved: Option<(NodeId, NodeId)>,
    /// Why the bus closed before the listening was over: what is heard may lack nodes. `None` when it stayed open.
    pub closed: Option<String>,
}

/// Listens on `bus` for `window` (a heartbeat period and a half finds every node, 2.1 s every silent board), then
/// with `roll_call` asks every node heard for its node info and waits for the answers. Sends nothing without
/// `roll_call` ([DiscoveryConfig::listen_only]). A bus that closes ends it early, with [Heard::closed].
///
/// # Panics
///
/// Outside of a tokio runtime.
pub async fn listen(bus: &CanBus, window: Duration, roll_call: bool) -> Heard {
    let own = bus.own();
    let (discovery, mut events) =
        BusDiscovery::start_with_events(bus, DiscoveryConfig::new().listen_only(true));
    let mut heard = Heard::default();
    let mut infos = BTreeMap::new();
    let mut is_open = hear(&mut events, window, &mut heard.conflicts, &mut infos).await;
    if is_open && roll_call {
        discovery.roll_call();
        let wait = ROLL_CALL_ANSWERS_WAIT;
        is_open = hear(&mut events, wait, &mut heard.conflicts, &mut infos).await;
    }
    heard.closed = (!is_open).then(|| discovery.stop_reason());
    heard.silent = discovery.silent();
    heard.hosts = discovery.hosts();
    let own = [own, bus.own()].map(|own| node_id(own.get()));
    heard.moved = (own[0] != own[1]).then_some((own[0], own[1]));
    heard.nodes = discovery
        .roster()
        .into_iter()
        .map(|member| HeardNode {
            info: infos.remove(&member.node),
            member,
        })
        .collect();
    heard
}

/// Takes the conflicts and node infos of `events` for `wait`: `false` when the bus closed before.
async fn hear(
    events: &mut broadcast::Receiver<DiscoveryEvent>,
    wait: Duration,
    conflicts: &mut Vec<(NodeId, [UniqueId; 2])>,
    infos: &mut BTreeMap<NodeId, NodeInfoOwned>,
) -> bool {
    let deadline = Instant::now() + wait;
    loop {
        let event = tokio::select! {
            event = events.recv() => event,
            () = tokio::time::sleep_until(deadline) => return true,
        };
        match event {
            Ok(DiscoveryEvent::Info { node, info }) => {
                infos.insert(node, info);
            }
            Ok(DiscoveryEvent::Conflict { node, unique_ids }) => {
                // the hub tells what this program saw in the answers too
                let [first, second] = unique_ids;
                let known = [(node, [first, second]), (node, [second, first])];
                if !conflicts.iter().any(|conflict| known.contains(conflict)) {
                    conflicts.push((node, unique_ids));
                }
            }
            Ok(_) | Err(broadcast::error::RecvError::Lagged(_)) => {}
            Err(broadcast::error::RecvError::Closed) => return false,
        }
    }
}

/// The node info of `node` on `bus`, read from it alone once its heartbeat is heard, sending nothing else; `None`
/// when it isn't heard or doesn't answer within `wait`.
///
/// # Panics
///
/// Outside of a tokio runtime.
pub async fn node_info(bus: &CanBus, node: NodeId, wait: Duration) -> Option<NodeInfoOwned> {
    let discovery = BusDiscovery::start(bus, DiscoveryConfig::new().listen_only(true));
    let mut events = discovery.events();
    let deadline = Instant::now() + wait;
    let mut asked = discovery.read_info(node);
    loop {
        let event = tokio::select! {
            event = events.recv() => event,
            () = tokio::time::sleep_until(deadline) => return None,
        };
        match event {
            Ok(DiscoveryEvent::Info { node: from, info }) if from == node => return Some(info),
            Ok(DiscoveryEvent::Joined(from)) if from == node && !asked => {
                asked = discovery.read_info(node);
            }
            Ok(_) | Err(broadcast::error::RecvError::Lagged(_)) => {}
            Err(broadcast::error::RecvError::Closed) => return None,
        }
    }
}

struct State {
    roster: Roster<NODES>,
    role: Role,
    /// Since the host first had the role: its table stays while the host has another
    allocator: Option<IdAllocator<NODES>>,
    /// The host hands out the node ids: no other host does
    allocates: bool,
    /// Requests for node ids heard before the host knew whether another one answers them, one per board
    waiting: Vec<(UniqueId, Vec<u8>)>,
    /// The other hosts, by their programs
    hosts: BTreeMap<HostId, OtherHost>,
    switch: Option<BitRateSwitch<NODES>>,
    /// The last info of each board, by its node id: one per node id at most
    infos: BTreeMap<NodeId, NodeInfoOwned>,
    liveliness: Liveliness,
}

impl State {
    fn set_role(&mut self, role: Role) {
        self.role = role;
        self.roster.set_reads_info(role != Role::Listener);
        if role == Role::Allocator && self.allocator.is_none() {
            let mut allocator = IdAllocator::new(self.roster.own());
            allocator.set_hosts(self.hosts.values().map(|other| other.node));
            self.allocator = Some(allocator);
        }
        if role != Role::Allocator {
            self.waiting.clear();
        }
    }

    /// Follows the host's node id.
    fn set_own(&mut self, own: NodeId) {
        if self.roster.own() == own {
            return;
        }
        self.roster.set_own(own);
        if let Some(allocator) = &mut self.allocator {
            allocator.set_own(own);
        }
    }

    /// Takes what is known of the other hosts and of this host among them.
    fn take_host(&mut self, event: &DiscoveryEvent) {
        match event {
            DiscoveryEvent::HostHeard(other) | DiscoveryEvent::HostChanged(other) => {
                self.hosts.insert(other.host, *other);
                if other.allocator {
                    // it answers them
                    self.waiting.clear();
                }
            }
            DiscoveryEvent::HostLeft(other) => {
                self.hosts.remove(&other.host);
            }
            DiscoveryEvent::Allocates(allocates) => self.allocates = *allocates,
            _ => return,
        }
        if let Some(allocator) = &mut self.allocator {
            allocator.set_hosts(self.hosts.values().map(|other| other.node));
        }
    }

    /// Keeps a request for a node id that the host may answer later. Without room its board asks again.
    fn keep_waiting(&mut self, chorus: &ChorusMessage<'_>, bytes: &[u8]) {
        let is_answered = self.hosts.values().any(|other| other.allocator);
        if self.role != Role::Allocator || is_answered {
            return;
        }
        let Some(unique_id) = allocation(chorus).map(|args| args.unique_id) else {
            return;
        };
        let is_known = self.waiting.iter().any(|(known, _)| *known == unique_id);
        if !is_known && self.waiting.len() < UNCONFIRMED_MAX {
            self.waiting.push((unique_id, bytes.to_vec()));
        }
    }

    /// The allocator while the host is asked to serve its role.
    fn serving(&self) -> Option<&IdAllocator<NODES>> {
        self.allocator
            .as_ref()
            .filter(|_| self.role == Role::Allocator)
    }

    fn serving_mut(&mut self) -> Option<&mut IdAllocator<NODES>> {
        self.allocator
            .as_mut()
            .filter(|_| self.role == Role::Allocator)
    }
}

pub(super) struct Shared {
    state: Mutex<State>,
    /// The sender is the task's: the receivers end with it
    events: broadcast::WeakSender<DiscoveryEvent>,
    /// The task has requests to send, or the state changed for a waiting switch
    wake: Notify,
    switch_answered: Notify,
    start: Instant,
    clock: SharedClock,
    /// The hub the bus goes through
    #[cfg(feature = "hub")]
    hub: Option<Arc<super::over_hub::HubLink>>,
}

/// Discovery on a bus, see the [module docs](self). Dropping it stops its task.
pub struct BusDiscovery {
    bus: CanBus,
    shared: Arc<Shared>,
    /// Its part in the host of the bus
    membership: Membership,
    task: tokio::task::AbortHandle,
    /// Its part in the discovery of the hub the bus goes through
    #[cfg(feature = "hub")]
    follow: Option<follow::Follow>,
}

impl Drop for BusDiscovery {
    fn drop(&mut self) {
        self.task.abort();
    }
}

impl BusDiscovery {
    /// Starts discovery on `bus`, on the current tokio runtime: from now on it hears every heartbeat.
    ///
    /// Who needs each event from the first one on takes [Self::start_with_events]: a node can join before a call of
    /// [Self::events] after this one.
    ///
    /// # Panics
    ///
    /// Outside of a tokio runtime.
    pub fn start(bus: &CanBus, config: DiscoveryConfig) -> BusDiscovery {
        Self::start_with_events(bus, config).0
    }

    /// [Self::start], with a receiver of every event since the start.
    ///
    /// # Panics
    ///
    /// Outside of a tokio runtime.
    pub fn start_with_events(
        bus: &CanBus,
        config: DiscoveryConfig,
    ) -> (BusDiscovery, broadcast::Receiver<DiscoveryEvent>) {
        let own = node_id(bus.own().get());
        let roster = Roster::new(own, config.heartbeat_period).first_seq(random_below(u32::MAX));
        let (events, from_start) = broadcast::channel(EVENTS_MAX);
        let mut state = State {
            roster,
            role: Role::Listener,
            allocator: None,
            allocates: false,
            waiting: Vec::new(),
            hosts: BTreeMap::new(),
            switch: None,
            infos: BTreeMap::new(),
            liveliness: Liveliness::default(),
        };
        // through the hub, the hub has the role
        let role = if bus.shared.has_interface() {
            config.role()
        } else {
            Role::Listener
        };
        state.set_role(role);
        #[cfg(feature = "hub")]
        let hub = bus.shared.hub.clone();
        let shared = Arc::new(Shared {
            state: Mutex::new(state),
            events: events.downgrade(),
            wake: Notify::new(),
            switch_answered: Notify::new(),
            start: Instant::now(),
            clock: config.clock,
            #[cfg(feature = "hub")]
            hub: hub.clone(),
        });
        // before the task runs: its first request takes one of the hub's ids
        #[cfg(feature = "hub")]
        let follow = hub.map(|hub| follow::Follow::start(&hub, shared.clone(), config.role()));
        let task = tokio::spawn(run(bus.chorus(), shared.clone(), events)).abort_handle();
        let membership = Membership::join(bus, role, config.heartbeat_period, &shared);
        let discovery = BusDiscovery {
            membership,
            #[cfg(feature = "hub")]
            follow,
            bus: bus.clone(),
            shared,
            task,
        };
        (discovery, from_start)
    }

    /// Changes what the host does on the bus: from [Role::Listener] on it reads the infos of the nodes online that
    /// told none yet. The allocator's table stays while the host has another role.
    ///
    /// On a bus the ww hub shares, the hub does what any of its programs asks for.
    pub fn set_role(&self, role: Role) {
        #[cfg(feature = "hub")]
        if let Some(follow) = &self.follow {
            return follow.set_role(role);
        }
        self.shared
            .state
            .lock()
            .expect("not poisoned")
            .set_role(role);
        self.membership.set_role(role);
        self.shared.wake.notify_one();
    }

    /// The other hosts on the bus, by node id. Hosts that only listen, those of earlier versions and programs that
    /// run no discovery don't tell.
    pub fn hosts(&self) -> Vec<OtherHost> {
        self.bus.shared.presence.hosts()
    }

    /// Whether this host hands out the node ids now: it was asked to ([Role::Allocator]), and no other host does.
    /// `false` on a bus the ww hub shares, whose hub does.
    pub fn allocates(&self) -> bool {
        self.shared.state.lock().expect("not poisoned").allocates
    }

    /// Every node heard since the start, online or not, by node id.
    pub fn roster(&self) -> Vec<Member> {
        let state = self.shared.state.lock().expect("not poisoned");
        state.roster.members().copied().collect()
    }

    /// What `node` told about itself last, `None` until it answered: discovery asks each node when it joins, unless it
    /// only listens ([DiscoveryConfig::listen_only]). Kept while the node is offline.
    pub fn info(&self, node: NodeId) -> Option<NodeInfoOwned> {
        let state = self.shared.state.lock().expect("not poisoned");
        state.infos.get(&node).cloned()
    }

    /// The bus it runs on.
    pub fn bus(&self) -> &CanBus {
        &self.bus
    }

    /// How long until the bus's shared time `t` ([DiscoveryConfig::clock]), zero when it passed.
    pub(super) fn until(&self, t: UnixMicros<u64>) -> Duration {
        self.shared.clock.until(t)
    }

    /// Watches that the nodes of `roles` publish within their periods, beside the roles watched already; one of the same
    /// trait takes the place of the earlier one. A generated bus client does it for the roles of its bus API.
    ///
    /// A node is watched for a role once it told that it is in one of its groups, or from its first publication of
    /// it on: a node in no group that never published is not known to serve the role. Only what is sent to All or to
    /// the host counts.
    pub fn watch_liveliness(&self, roles: impl IntoIterator<Item = RoleLiveliness>) {
        let roles = roles.into_iter().collect();
        {
            let mut state = self.shared.state.lock().expect("not poisoned");
            let State {
                infos, liveliness, ..
            } = &mut *state;
            liveliness.watch(Instant::now(), roles, infos);
        }
        self.shared.wake.notify_one();
    }

    /// The roles that online nodes should publish now and don't, by node id: each had its
    /// [DiscoveryEvent::PublishMissed].
    pub fn missed_publications(&self) -> Vec<PublishMiss> {
        let state = self.shared.state.lock().expect("not poisoned");
        state.liveliness.missed()
    }

    /// The boards that are silent now, because another one uses their fixed node id: as long as they repeat their
    /// report, and up to 6.2 s after the last.
    pub fn silent(&self) -> Vec<SilentBoard> {
        let now = self.shared.now();
        let state = self.shared.state.lock().expect("not poisoned");
        state.roster.silent(now).collect()
    }

    /// What discovery notices from now on; [Self::start_with_events] has what it noticed since the start. The receiver is closed when discovery stops, because the bus closed:
    /// [Self::stop_reason] tells why.
    pub fn events(&self) -> broadcast::Receiver<DiscoveryEvent> {
        match self.shared.events.upgrade() {
            Some(events) => events.subscribe(),
            None => broadcast::channel(1).1,
        }
    }

    /// Why discovery stopped, for an error once a receiver of [Self::events] is closed.
    pub fn stop_reason(&self) -> String {
        let routes = &self.bus.shared.routes;
        let is_closed = routes.closed.lock().expect("not poisoned").is_some();
        if is_closed {
            routes.closed()
        } else {
            format!("discovery on CAN bus {} stopped", self.bus.name())
        }
    }

    /// Asks `node` alone for its node info: the answer comes as [DiscoveryEvent::Info]. `false` when `node` isn't
    /// online.
    pub fn read_info(&self, node: NodeId) -> bool {
        let asked = self
            .shared
            .state
            .lock()
            .expect("not poisoned")
            .roster
            .read_info(node);
        self.shared.wake.notify_one();
        asked
    }

    /// Asks every node for its node info in one request; the answers come as [DiscoveryEvent::Info], and two from
    /// one node id as [DiscoveryEvent::Conflict].
    pub fn roll_call(&self) {
        self.shared
            .state
            .lock()
            .expect("not poisoned")
            .roster
            .roll_call();
        self.shared.wake.notify_one();
    }

    /// The allocator's table, by node id: empty without the allocator role.
    pub fn allocations(&self) -> Vec<(NodeId, UniqueId)> {
        #[cfg(feature = "hub")]
        if let Some(follow) = &self.follow {
            return follow.allocations();
        }
        let state = self.shared.state.lock().expect("not poisoned");
        state
            .serving()
            .map(|allocator| allocator.entries().collect())
            .unwrap_or_default()
    }

    /// Gives `node` to the board `unique_id` in the allocator's table, from a table kept over restarts. `false`
    /// without the allocator role, for a node id it never gives (0, the host's, above 63), and on a bus the ww hub
    /// shares, whose table is the hub's.
    pub fn insert_allocation(&self, unique_id: UniqueId, node: NodeId) -> bool {
        let mut state = self.shared.state.lock().expect("not poisoned");
        state
            .serving_mut()
            .is_some_and(|allocator| allocator.insert(unique_id, node))
    }

    /// Tells the board `unique_id` to take the node id `node` ([BusNode::set_node_id](ww_chorus::ww_chorus_api::BusNode)
    /// to All), and puts it into the allocator's table. The id is fixed from then on, as a person set it: the board
    /// leaves it only by another `set_node_id`. It listens for a heartbeat period and a half first, then is heard on
    /// the new id; when another board has that id, [DiscoveryEvent::Silent] comes instead.
    ///
    /// # Errors
    ///
    /// The bus is closed, or the ww hub that shares it is away or refuses.
    pub async fn set_node_id(&self, unique_id: UniqueId, node: NodeId) -> Result<(), String> {
        let mut buf = [0u8; MESSAGE_MAX];
        let bytes = {
            let mut state = self.shared.state.lock().expect("not poisoned");
            if let Some(allocator) = state.serving_mut() {
                allocator.insert(unique_id, node);
            }
            let seq = state.roster.next_seq();
            request::set_node_id(seq, unique_id, node, IdOrigin::Set, &mut buf)
                .expect("room for set_node_id")
                .to_vec()
        };
        self.bus.chorus().send(ALL, PRIORITY, &bytes).await
    }

    /// Tells the board `unique_id` to take the bit rates `rates` ([BusNode::set_bit_rate](ww_chorus::ww_chorus_api::BusNode)
    /// to All), from the end of this message on: a board alone with the host on a bench, or one left behind by a
    /// switch of the bus. It takes them on trial: switch the host's interface too
    /// ([CanBus::set_bit_rates]), and confirm them with [BusDiscovery::keep_bit_rate] within
    /// [SWITCH_TRIAL](ww_chorus::ww_chorus_api::SWITCH_TRIAL), 4 s. Else the board returns to its old bit rates.
    ///
    /// # Errors
    ///
    /// The bus is closed.
    pub async fn set_bit_rate(
        &self,
        unique_id: UniqueId,
        rates: BusBitRates,
    ) -> Result<(), String> {
        let mut buf = [0u8; MESSAGE_MAX];
        let bytes = {
            let mut state = self.shared.state.lock().expect("not poisoned");
            let seq = state.roster.next_seq();
            request::set_bit_rate(seq, unique_id, rates, &mut buf)
                .expect("room for set_bit_rate")
                .to_vec()
        };
        self.bus.chorus().send(ALL, PRIORITY, &bytes).await
    }

    /// Tells the board `unique_id` to keep the bit rates `rates` over reboots, which it tries since
    /// [BusDiscovery::set_bit_rate]. Call it once the host's interface is at them too. It is sent [KEEP_COPIES] times,
    /// each after [KEEP_EVERY]: a board that gets one copy keeps them, and one that gets none returns to its old bit
    /// rates, so the roster has it offline.
    ///
    /// # Errors
    ///
    /// The bus is closed.
    pub async fn keep_bit_rate(
        &self,
        unique_id: UniqueId,
        rates: BusBitRates,
    ) -> Result<(), String> {
        for _ in 0..KEEP_COPIES {
            tokio::time::sleep(KEEP_EVERY).await;
            let mut buf = [0u8; MESSAGE_MAX];
            let bytes = {
                let mut state = self.shared.state.lock().expect("not poisoned");
                let seq = state.roster.next_seq();
                request::keep_bit_rate(seq, unique_id, rates, &mut buf)
                    .expect("room for keep_bit_rate")
                    .to_vec()
            };
            self.bus.chorus().send(ALL, PRIORITY, &bytes).await?;
        }
        Ok(())
    }

    /// Switches the whole bus to `rates` at its shared time `t` ([DiscoveryConfig::clock]), a second ahead or more:
    /// every node of the roster and the host's interface, or none of them. The steps, and what happens when a message
    /// or a node is lost, are in [ww_chorus::discovery::bit_rate]. Returns once the bus is on one bit rate: soon after
    /// `t`, or up to 5 s after it when the switch was called off and a node may have missed that.
    ///
    /// The switch goes on when this future is dropped.
    ///
    /// # Errors
    ///
    /// The host's interface can't switch, `rates` don't keep the bus's format, `t` is too near or another switch runs
    /// (nothing is sent then); the bus is closed, or the interface failed to switch at `t` or to switch back.
    ///
    /// # Panics
    ///
    /// Outside of a tokio runtime.
    pub async fn switch_bit_rate(
        &self,
        rates: BusBitRates,
        t: UnixMicros<u64>,
    ) -> Result<SwitchOutcome, String> {
        let Some(old) = self.bus.bit_rates() else {
            return Err(format!(
                "the interface of CAN bus {} can't switch its bit rates",
                self.bus.name()
            ));
        };
        let allowed = self.bus.check_bit_rates(rates).await;
        allowed.map_err(|e| e.to_string())?;
        let now = self.shared.now();
        let ahead = self.shared.clock.until(t);
        let ahead = u64::try_from(ahead.as_micros()).expect("a difference of u64 µs");
        let at = DeviceMicros::from_raw(now.raw().saturating_add(ahead));
        let switch = BitRateSwitch::new(rates, t, now, at).ok_or_else(|| {
            let lead = LEAD_MIN.get() / 1000;
            format!("the time of a bit-rate switch is at least {lead} ms ahead")
        })?;
        let running = Running::start(self.shared.clone(), switch)?;
        let bus = self.bus.clone();
        // a task of its own: a dropped future would leave the host at the bit rates on trial
        tokio::spawn(async move { running.run(&bus, old).await })
            .await
            .map_err(|e| format!("the bit-rate switch stopped: {e}"))?
    }
}

/// The bit-rate switch in [State::switch], removed from there when dropped.
struct Running {
    shared: Arc<Shared>,
}

impl Drop for Running {
    fn drop(&mut self) {
        self.shared.state.lock().expect("not poisoned").switch = None;
    }
}

impl Running {
    fn start(shared: Arc<Shared>, switch: BitRateSwitch<NODES>) -> Result<Running, String> {
        {
            let mut state = shared.state.lock().expect("not poisoned");
            if state.switch.is_some() {
                return Err("another bit-rate switch of this bus runs".into());
            }
            state.switch = Some(switch);
        }
        Ok(Running { shared })
    }

    /// What the switch does now: the host's step, a message to send, and when to ask again.
    fn poll(&self) -> (Option<HostStep>, Option<Vec<u8>>, Instant) {
        let now = self.shared.now();
        let mut buf = [0u8; MESSAGE_MAX];
        let mut state = self.shared.state.lock().expect("not poisoned");
        let State { roster, switch, .. } = &mut *state;
        let switch = switch.as_mut().expect("set until this is dropped");
        let step = switch.poll(now, roster);
        // the step first: what follows it goes out at the bit rates it takes
        let message = match step {
            Some(_) => None,
            None => switch
                .poll_transmit(now, roster, &mut buf)
                .map(|transmit| transmit.bytes.to_vec()),
        };
        (step, message, self.shared.instant(switch.poll_at()))
    }

    /// Runs the switch to its end; `old` are the interface's bit rates before it.
    async fn run(&self, bus: &CanBus, old: BusBitRates) -> Result<SwitchOutcome, String> {
        let mut port = bus.chorus();
        let mut failed = None;
        loop {
            let answered = self.shared.switch_answered.notified();
            let (step, message, wake_at) = self.poll();
            match step {
                Some(HostStep::Take(rates)) => {
                    if let Err(e) = bus.set_bit_rates(rates).await {
                        failed = Some(e);
                        self.host_failed();
                        // it may be half switched
                        back(bus, old).await?;
                    }
                }
                Some(HostStep::Return) => back(bus, old).await?,
                Some(HostStep::Done(outcome)) => {
                    return match failed {
                        Some(e) => Err(format!(
                            "the host's interface did not switch, the nodes are back at the old bit rates: {e}"
                        )),
                        None => Ok(outcome),
                    };
                }
                None => {
                    if let Some(message) = message {
                        port.send(ALL, PRIORITY, &message).await?;
                    }
                    // an answer or the time: both are a reason to look again
                    let _ = tokio::time::timeout_at(wake_at, answered).await;
                }
            }
        }
    }

    fn host_failed(&self) {
        let mut state = self.shared.state.lock().expect("not poisoned");
        let switch = state.switch.as_mut();
        switch.expect("set until this is dropped").host_failed();
    }
}

async fn back(bus: &CanBus, old: BusBitRates) -> Result<(), String> {
    let switched = bus.set_bit_rates(old).await;
    switched.map_err(|e| format!("the host's interface did not switch back to {old:?}: {e}"))
}

pub(super) fn node_id(id: u8) -> NodeId {
    NodeId(UNib32(u32::from(id)))
}

pub(super) fn source_of(source: SourceId) -> Source {
    match source {
        SourceId::Node(node) => Source::Node(node_id(node.get())),
        SourceId::Anonymous(pseudo) => Source::Anonymous(PseudoId(u32::from(pseudo.get()))),
    }
}

fn address_of(destination: Destination) -> u8 {
    match destination {
        Destination::All => ALL,
        Destination::Allocator => ALLOCATOR,
        Destination::Node(node) => u8::try_from(node.0.0).expect("a CAN node id"),
    }
}

impl Shared {
    /// What the hub knows of the board that was on `node` last.
    #[cfg(feature = "hub")]
    fn known_info(&self, node: NodeId) -> Option<NodeInfoOwned> {
        self.hub.as_ref()?.info(node)
    }

    #[cfg(not(feature = "hub"))]
    fn known_info(&self, _node: NodeId) -> Option<NodeInfoOwned> {
        None
    }

    /// Takes what the host of the bus learned about itself and the others.
    pub(super) fn take_host(&self, event: DiscoveryEvent) {
        // discovery stopped with its bus
        let Some(events) = self.events.upgrade() else {
            return;
        };
        self.state.lock().expect("not poisoned").take_host(&event);
        // requests that waited are answered, and what was held back goes out from the new node id
        self.wake.notify_one();
        emit(&events, event);
    }

    /// Has the task look at what is due again.
    pub(super) fn wake(&self) {
        self.wake.notify_one();
    }

    /// The node ids of the allocator's table and those it gave a moment ago.
    pub(super) fn given(&self) -> Vec<NodeId> {
        let now = self.now();
        let state = self.state.lock().expect("not poisoned");
        let allocator = state.allocator.iter();
        allocator
            .flat_map(|allocator| {
                let ids = (1..NODES).map(|id| NodeId(UNib32(id as u32)));
                ids.filter(|id| allocator.is_given(now, *id))
            })
            .collect()
    }

    fn now(&self) -> DeviceMicros<u64> {
        let micros = u64::try_from(self.start.elapsed().as_micros()).expect("585 000 years");
        DeviceMicros::from_raw(micros)
    }

    fn instant(&self, at: DeviceMicros<u64>) -> Instant {
        // an hour when nothing is due: the task wakes for a message or a request anyway
        let at =
            Duration::from_micros(at.raw()).min(self.start.elapsed() + Duration::from_secs(3600));
        self.start + at
    }
}

fn emit(events: &broadcast::Sender<DiscoveryEvent>, event: DiscoveryEvent) {
    debug!("CAN discovery: {event:?}");
    // no receiver: nobody listens
    let _ = events.send(event);
}

/// Tells the liveliness what happened to a node.
fn tell_liveliness(liveliness: &mut Liveliness, roster: &Roster<NODES>, event: &DiscoveryEvent) {
    let now = Instant::now();
    match event {
        DiscoveryEvent::Joined(node) => {
            if let Some(member) = roster.get(*node) {
                liveliness.joined(now, *node, member.heartbeat.uid_hash);
            }
        }
        DiscoveryEvent::Rebooted(node) => liveliness.rebooted(now, *node),
        DiscoveryEvent::Offline(node) => liveliness.offline(*node),
        DiscoveryEvent::Info { node, info } => liveliness.told_groups(now, *node, &info.groups),
        _ => {}
    }
}

/// Takes the info of `node` that another program on this host read: its event, unless the board on the node is another
/// one or told the same before.
fn learn(
    roster: &mut Roster<NODES>,
    infos: &mut BTreeMap<NodeId, NodeInfoOwned>,
    node: NodeId,
    info: NodeInfoOwned,
) -> Option<DiscoveryEvent> {
    if !roster.told(node, info.unique_id) || infos.get(&node) == Some(&info) {
        return None;
    }
    infos.insert(node, info.clone());
    Some(DiscoveryEvent::Info { node, info })
}

/// Sends a message of discovery: `false` when the bus is closed. One that is lost otherwise (the ww hub is away) is
/// sent again when it matters.
async fn send(port: &mut ChorusPort, destination: u8, bytes: &[u8]) -> bool {
    let Err(e) = port.send(destination, PRIORITY, bytes).await else {
        return true;
    };
    let is_open = port.bus().closed().is_none();
    if is_open {
        debug!("CAN discovery: a message was not sent: {e}");
    } else {
        debug!("CAN discovery stopped: {e}");
    }
    is_open
}

/// The task: messages in, roster timeouts and reads out.
async fn run(mut port: ChorusPort, shared: Arc<Shared>, events: broadcast::Sender<DiscoveryEvent>) {
    let mut buf = [0u8; MESSAGE_MAX];
    loop {
        let now = shared.now();
        let own = node_id(port.bus().own().get());
        // another host has the node id: what is due waits for a free one
        let is_held =
            port.bus().shared.has_interface() && port.bus().shared.presence.is_contested();
        let (outgoing, wake_at) = {
            let mut state = shared.state.lock().expect("not poisoned");
            state.set_own(own);
            let mut outgoing = if state.allocates && !is_held {
                answer_waiting(&mut state, &events, now)
            } else {
                Vec::new()
            };
            let State {
                roster, liveliness, ..
            } = &mut *state;
            while let Some(event) = roster.poll(now) {
                let event = roster_event(event, &[]);
                tell_liveliness(liveliness, roster, &event);
                emit(&events, event);
            }
            while !is_held && let Some(transmit) = roster.poll_transmit(now, &mut buf) {
                outgoing.push(owned(transmit));
            }
            let roster_at = shared.instant(if is_held {
                DeviceMicros::from_raw(u64::MAX)
            } else {
                roster.poll_at()
            });
            let wake_at = liveliness
                .poll_at()
                .map_or(roster_at, |at| at.min(roster_at));
            (outgoing, wake_at)
        };
        for (destination, bytes) in outgoing {
            if !send(&mut port, destination, &bytes).await {
                return;
            }
        }
        let message = tokio::select! {
            // the timer last: a node missed its period only when no message waits that may be its publication
            biased;
            message = port.recv() => message,
            () = shared.wake.notified() => continue,
            () = tokio::time::sleep_until(wake_at) => {
                let mut state = shared.state.lock().expect("not poisoned");
                for event in state.liveliness.poll(Instant::now()) {
                    emit(&events, event);
                }
                continue;
            }
        };
        let message = match message {
            Ok(message) => message,
            Err(ChorusRecvError::Missed(missed)) => {
                debug!("CAN discovery missed {missed} messages");
                let mut state = shared.state.lock().expect("not poisoned");
                state.liveliness.host_missed_messages(Instant::now());
                continue;
            }
            Err(ChorusRecvError::Closed(reason)) => {
                debug!("CAN discovery stopped: {reason}");
                return;
            }
        };
        let Ok(chorus) = ChorusMessage::from_ww_bytes(&message.bytes) else {
            trace!(
                "CAN discovery: not a Chorus message from {:?}",
                message.source
            );
            continue;
        };
        let answers = take(&shared, &events, shared.now(), &message, &chorus);
        for bytes in answers {
            if !send(&mut port, ALL, &bytes).await {
                return;
            }
        }
    }
}

/// Feeds a received message to the roster, the allocator and a waiting switch: the allocator's answers, to All.
fn take(
    shared: &Shared,
    events: &broadcast::Sender<DiscoveryEvent>,
    now: DeviceMicros<u64>,
    message: &super::BusMessage,
    chorus: &ChorusMessage<'_>,
) -> Vec<Vec<u8>> {
    let source = source_of(message.source);
    let mut buf = [0u8; MESSAGE_MAX];
    let mut answers = Vec::new();
    let mut state = shared.state.lock().expect("not poisoned");
    let State {
        roster,
        role,
        allocator,
        allocates,
        switch,
        infos,
        liveliness,
        ..
    } = &mut *state;
    let mut allocator = allocator
        .as_mut()
        .filter(|_| *role == Role::Allocator && *allocates);
    if let (Source::Node(node), ChorusMessage::Heartbeat(heartbeat)) = (source, chorus)
        && let Some(allocator) = allocator.as_mut()
    {
        allocator.heard(now, node, heartbeat);
    }
    if let Some(switch) = switch
        && switch.handle(source, chorus)
    {
        shared.switch_answered.notify_waiters();
    }
    match roster.handle(now, source, chorus) {
        Some(RosterEvent::Conflict { node, unique_ids }) => {
            emit(events, DiscoveryEvent::Conflict { node, unique_ids });
            if let Some(allocator) = allocator.as_mut()
                && let Some(transmit) = allocator.resolve(now, node, unique_ids, roster, &mut buf)
            {
                answers.push(allocated(events, transmit));
            }
        }
        Some(event) => {
            let data = match chorus {
                ChorusMessage::Value { data, .. } => data.0,
                _ => &[],
            };
            let event = roster_event(event, data);
            match &event {
                DiscoveryEvent::Info { node, info } => {
                    infos.insert(*node, info.clone());
                }
                // maybe another board: its info is read again
                DiscoveryEvent::Joined(node) => {
                    infos.remove(node);
                }
                _ => {}
            }
            tell_liveliness(liveliness, roster, &event);
            let joined = match &event {
                DiscoveryEvent::Joined(node) => Some(*node),
                _ => None,
            };
            emit(events, event);
            if let Some(node) = joined
                && let Some(info) = shared.known_info(node)
                && let Some(event) = learn(roster, infos, node, info)
            {
                tell_liveliness(liveliness, roster, &event);
                emit(events, event);
            }
        }
        None => {}
    }
    if let Source::Node(node) = source
        && let ChorusMessage::Publish { trait_gid, .. }
        | ChorusMessage::PublishPath { trait_gid, .. } = chorus
        && let Some(event) = liveliness.published(Instant::now(), node, *trait_gid)
    {
        emit(events, event);
    }
    if message.destination == ALLOCATOR {
        if let Some(allocator) = allocator {
            if let Some(transmit) = allocator.handle(now, chorus, roster, &mut buf) {
                answers.push(allocated(events, transmit));
            }
        } else {
            state.keep_waiting(chorus, &message.bytes);
        }
    }
    answers
}

/// Answers the requests for node ids heard before the host had the role.
fn answer_waiting(
    state: &mut State,
    events: &broadcast::Sender<DiscoveryEvent>,
    now: DeviceMicros<u64>,
) -> Vec<(u8, Vec<u8>)> {
    let mut buf = [0u8; MESSAGE_MAX];
    let mut answers = Vec::new();
    for (_, bytes) in std::mem::take(&mut state.waiting) {
        if let Ok(chorus) = ChorusMessage::from_ww_bytes(&bytes)
            && let Some(allocator) = &mut state.allocator
            && let Some(transmit) = allocator.handle(now, &chorus, &mut state.roster, &mut buf)
        {
            answers.push((ALL, allocated(events, transmit)));
        }
    }
    answers
}

/// The bytes of the allocator's answer, its [DiscoveryEvent::Allocated] emitted.
fn allocated(events: &broadcast::Sender<DiscoveryEvent>, transmit: Transmit<'_>) -> Vec<u8> {
    if let Ok(ChorusMessage::Call { args, .. }) = ChorusMessage::from_ww_bytes(transmit.bytes)
        && let Ok(args) = ww_chorus::ww_chorus_api::args::SetNodeIdArgs::from_ww_bytes(args.0)
    {
        let (unique_id, node) = (args.unique_id, args.node);
        emit(events, DiscoveryEvent::Allocated { unique_id, node });
    }
    transmit.bytes.to_vec()
}

/// A roster event with what it borrows owned: `info` is the node info's bytes.
fn roster_event(event: RosterEvent<'_>, info: &[u8]) -> DiscoveryEvent {
    match event {
        RosterEvent::Joined(node) => DiscoveryEvent::Joined(node),
        RosterEvent::Rebooted(node) => DiscoveryEvent::Rebooted(node),
        RosterEvent::Offline(node) => DiscoveryEvent::Offline(node),
        RosterEvent::Info { node, .. } => DiscoveryEvent::Info {
            node,
            info: NodeInfoOwned::from_ww_bytes_owned(info).expect("the roster decoded it"),
        },
        RosterEvent::Conflict { node, unique_ids } => DiscoveryEvent::Conflict { node, unique_ids },
        RosterEvent::Silent(board) => DiscoveryEvent::Silent(board),
    }
}

fn owned(transmit: Transmit<'_>) -> (u8, Vec<u8>) {
    (address_of(transmit.destination), transmit.bytes.to_vec())
}
