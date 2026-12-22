//! The host's client of a bus API over Chorus (CBUS-4): one request to every node with a role, to a group or to one
//! node, and an answer from each.
//!
//! A [BusClient] sends on a [CanBus](super::CanBus) whose nodes a [BusDiscovery] follows. Its requests are made by the
//! client that `ww_codegen!(.., client = "bus_client")` generates for a `#[chorus_bus]` root, or by hand with a
//! [BusScope]. [BusRequest::collect] sends one and returns [Collected]: a [NodeResult] for each node.
//!
//! - **Who is asked.** A group: the nodes whose node info lists it. Every node with a role: the nodes known to serve
//!   the trait. Whether boards with an API hash do is asked once, one board of each kind, together with the first
//!   request that needs it.
//! - **When it returns.** As soon as every online node asked has answered, at the deadline otherwise. A node that is
//!   offline is [NodeResult::Missing] without a wait, unless the request is to it alone. When discovery knows no node
//!   to wait for, whoever answers until the deadline is collected.
//! - **The deadline** is computed from the medium: the frames of the request and of a reply per node, each at its
//!   longest, and time for the nodes to handle it. [BusRequest::budget] prints it, [BusRequest::deadline] replaces it.
//! - **Versions.** A node built for another line of the bus API, or for a revision from before the item, is
//!   [NodeResult::Incompatible], decided from its node info. A request to several nodes still reaches it, since the
//!   others get the same frame; what it answers is dropped.
//! - **Nodes without Chorus** take part through their own connection ([SessionNode]), with the same results.
//!
//! One `BusClient` per bus and host node id, cloned where it is needed: nodes count the syncs they missed per sender.

use std::collections::hash_map::RandomState;
use std::collections::{BTreeMap, HashMap};
use std::hash::BuildHasher;
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::{Arc, LazyLock, Mutex};
use std::time::Duration;

use tokio::sync::broadcast::error::RecvError;
use tokio::time::Instant;
use wire_weaver::shrink_wrap::UNib32;
use ww_chorus::SyncSeq;
use ww_chorus::ww_chorus_api::BusBitRates;
use ww_client_server::ResourceIndex;
use ww_link::can::{FIRST_GROUP, LAST_GROUP};
use ww_version::{CompactVersion, GlobalTypeId, WireVersion};

pub use budget::BusBudget;
pub use collected::{Collected, NodeAnswer, NodeResult};
pub use property::{BusProperty, ReadOnly, ReadWrite, Readable, Writable, WriteOnly};
pub use request::{BusRequest, BusScope};
pub use role::{BusGroup, BusRole};
pub use session::SessionNode;
pub use ww_chorus::ChorusErrorOwned;
pub use ww_chorus::ww_chorus_api::{GroupId, Membership, NodeId, Rank};

use super::discovery::BusDiscovery;
use super::{ALL, BitRate, FIRST_NODE, LAST_NODE};
use crate::Error;
use members::RoleFacts;

mod budget;
mod collected;
mod members;
mod property;
mod request;
mod role;
mod session;

/// Request ids of bus clients: discovery numbers its requests from 1 to 0x3fff with the same node id. As many as these
/// are answered before one is used again, and they take three bytes at most.
const FIRST_SEQ: u32 = 0x4000;

/// Bit rate a deadline is computed for when neither the interface nor [BusClientConfig::bit_rates] tells one: the
/// slowest in common use, so the deadline is too long rather than too short.
const ASSUMED_BIT_RATE: BitRate = BitRate::new(125_000);

/// Who gets a request.
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub enum BusTarget {
    /// Every node that serves the role.
    All,
    /// The members of a group of the bus API.
    Group(GroupId),
    /// One node.
    Node(NodeId),
}

impl BusTarget {
    /// The destination address on CAN.
    fn address(self) -> Result<u8, Error> {
        let address = match self {
            BusTarget::All => Some(ALL),
            BusTarget::Group(group) => FIRST_GROUP
                .checked_add(group.0)
                .filter(|address| *address <= LAST_GROUP),
            BusTarget::Node(node) => u8::try_from(node.0.0)
                .ok()
                .filter(|id| (FIRST_NODE..=LAST_NODE).contains(id)),
        };
        address.ok_or_else(|| Error::Other(format!("{self:?} has no address on a CAN bus")))
    }
}

/// How a [BusClient] works.
#[derive(Clone)]
pub struct BusClientConfig {
    wire: WireVersion,
    bit_rates: Option<BusBitRates>,
    handler_time: Duration,
    margin: Duration,
    sessions: BTreeMap<NodeId, SessionNode>,
}

impl BusClientConfig {
    /// A client of the bus API at wire version `wire`, all of whose nodes speak Chorus.
    pub fn new(wire: WireVersion) -> Self {
        BusClientConfig {
            wire,
            bit_rates: None,
            handler_time: Duration::from_millis(2),
            margin: Duration::from_millis(20),
            sessions: BTreeMap::new(),
        }
    }

    /// The bit rates deadlines are computed for when the interface doesn't tell its own, 125 kbit/s by default.
    pub fn bit_rates(mut self, rates: BusBitRates) -> Self {
        self.bit_rates = Some(rates);
        self
    }

    /// How long a node takes from a request to its reply, in a deadline: 2 ms by default. Calls that take longer get
    /// their own [BusRequest::deadline].
    pub fn handler_time(mut self, time: Duration) -> Self {
        self.handler_time = time;
        self
    }

    /// What a deadline adds for other traffic and the host's own delays: 20 ms by default.
    pub fn margin(mut self, margin: Duration) -> Self {
        self.margin = margin;
        self
    }

    /// Adds a node that is reached through its own connection. It takes the place of another one with its node id.
    pub fn session(mut self, node: SessionNode) -> Self {
        self.sessions.insert(node.node(), node);
        self
    }
}

/// The host's client of a bus API, see the [module docs](self). Clones share one state.
#[derive(Clone)]
pub struct BusClient {
    inner: Arc<Inner>,
}

struct Inner {
    discovery: Arc<BusDiscovery>,
    config: BusClientConfig,
    roles: Mutex<RoleFacts>,
    /// The number of the next sync, by sync point: one entry per sync point of the bus API
    syncs: Mutex<HashMap<u32, u8>>,
}

impl BusClient {
    /// A client on the bus `discovery` follows. A discovery that only listens doesn't read the nodes' infos: requests
    /// to a group then wait for every node on the bus.
    pub fn new(discovery: Arc<BusDiscovery>, config: BusClientConfig) -> Self {
        let inner = Inner {
            discovery,
            config,
            roles: Mutex::default(),
            syncs: Mutex::default(),
        };
        BusClient {
            inner: Arc::new(inner),
        }
    }

    /// The nodes of the bus.
    pub fn discovery(&self) -> &BusDiscovery {
        &self.inner.discovery
    }

    /// Waits until `count` nodes are online and told their node info, for `wait` at most. `false` when they were not
    /// there in time. A program that starts waits for its nodes with it: before that, a request can't tell who is
    /// missing.
    ///
    /// # Errors
    ///
    /// The bus closed before they were there.
    pub async fn wait_nodes(&self, count: usize, wait: Duration) -> Result<bool, Error> {
        let deadline = Instant::now() + wait;
        let discovery = self.discovery();
        let mut events = discovery.events();
        loop {
            let roster = discovery.roster();
            let known = roster
                .iter()
                .filter(|member| member.online && discovery.info(member.node).is_some());
            if known.count() >= count {
                return Ok(true);
            }
            tokio::select! {
                event = events.recv() => {
                    // whatever it was, the count is taken again
                    if let Err(RecvError::Closed) = event {
                        return Err(Error::Transport(discovery.stop_reason()));
                    }
                }
                () = tokio::time::sleep_until(deadline) => return Ok(false),
            }
        }
    }

    /// The sync of the sync point at `point` in the bus API: every node applies what was staged for it. `staged` are the
    /// items it applies, each with its role, as the bus API lists them; `name` is for errors.
    ///
    /// It goes to every node. A node without any of the items doesn't answer and isn't waited for.
    pub fn sync(
        &self,
        point: u32,
        name: &'static str,
        staged: &'static [(CompactVersion, &'static [u32])],
    ) -> BusRequest<(), Error> {
        BusRequest::sync(self.clone(), point, name, staged)
    }
}

impl Inner {
    fn bit_rates(&self) -> BusBitRates {
        let told = self.discovery.bus().bit_rates().or(self.config.bit_rates);
        told.filter(|rates| rates.nominal.get() > 0)
            .unwrap_or(BusBitRates {
                nominal: ASSUMED_BIT_RATE,
                data: None,
            })
    }

    /// The number of a new sync of `point`.
    fn next_sync(&self, point: u32) -> SyncSeq {
        let mut syncs = self.syncs.lock().expect("not poisoned");
        let next = syncs.entry(point).or_default();
        let n = *next;
        *next = n.wrapping_add(1);
        SyncSeq::new(n)
    }

    /// The nodes with their own connection that a request to `target` for one of `roles` is for.
    fn sessions(&self, target: BusTarget, roles: &[GlobalTypeId]) -> Vec<&SessionNode> {
        let nodes = self.config.sessions.values();
        nodes.filter(|node| node.is_in(target, roles)).collect()
    }
}

/// Numbers requests from [FIRST_SEQ] to twice that, over and over.
struct RequestIds(AtomicU32);

impl RequestIds {
    /// Starts at random: another program with this PC's node id, or this one started again, would otherwise take the
    /// answers to the same ids for its own.
    fn new() -> Self {
        let first = RandomState::new().hash_one(FIRST_SEQ) % u64::from(FIRST_SEQ);
        RequestIds(AtomicU32::new(
            u32::try_from(first).expect("below FIRST_SEQ"),
        ))
    }

    fn next(&self) -> UNib32 {
        UNib32(FIRST_SEQ + self.0.fetch_add(1, Ordering::Relaxed) % FIRST_SEQ)
    }
}

/// A request id no other request of this process waits for.
fn next_seq() -> UNib32 {
    static IDS: LazyLock<RequestIds> = LazyLock::new(RequestIds::new);
    IDS.next()
}

/// The resource path `path`.
fn resource_path(path: &[u32]) -> Vec<ResourceIndex> {
    let ids = path.iter().map(|id| ResourceIndex::new(UNib32(*id)));
    ids.collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn request_ids_wrap_without_those_of_discovery() {
        let ids = RequestIds(AtomicU32::new(FIRST_SEQ - 1));
        assert_eq!(ids.next(), UNib32(0x7fff));
        assert_eq!(ids.next(), UNib32(0x4000));
        let ids = RequestIds(AtomicU32::new(u32::MAX));
        assert_eq!(ids.next(), UNib32(0x7fff));
        assert_eq!(ids.next(), UNib32(0x4000));
    }

    #[test]
    fn two_programs_do_not_start_at_the_same_request_id() {
        let first = RequestIds::new().next();
        // all eight alike by chance: once in 2^112
        assert!((0..8).any(|_| RequestIds::new().next() != first));
    }
}
