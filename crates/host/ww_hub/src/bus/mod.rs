//! CAN buses several programs share (CBUS-22): the hub owns a bus's interface, follows its nodes, hands out node ids
//! and gives the time; programs exchange Chorus messages with the nodes through it (`ww_hub_api::Buses`).
//!
//! A bus opens with its first program and closes [crate::HubConfig::linger] after its last one left. Its task reads
//! every message once: an answer goes to the program whose request ids it carries ([ids]), everything else to all.
//! What a program sends is checked by [access] and [outgoing], then waits for the bus with the others' messages. A
//! program is its connection: when that ends, its [Attachment] drops and nothing of it is left.

pub(crate) mod access;
mod ids;
mod nodes;
mod outgoing;
#[cfg(test)]
mod tests;

use std::collections::BTreeMap;
use std::sync::{Arc, Mutex, OnceLock, Weak};
use std::time::Duration;

use futures_util::Stream;
use tokio::sync::{broadcast, mpsc};
use tokio::time::Instant;
use tracing::{debug, info, warn};
use wire_weaver::Priority;
use wire_weaver::shrink_wrap::prelude::*;
use wire_weaver_client::can::discovery::{
    BusDiscovery, DiscoveryConfig, DiscoveryEvent, NodeId, Role,
};
use wire_weaver_client::can::time::BusTime;
use wire_weaver_client::can::{BusMessage, CanBus, CanFormat, ChorusPort, ChorusRecvError};
use ww_chorus::ChorusMessage;
use ww_hub_api::{
    BusAddress, BusAttached, BusEntryOwned, BusErrorOwned, BusFormat, BusItemOwned, BusPart,
    BusPriority, EventOwned,
};
use ww_si::Fixed;

use self::access::{Act, Asker};
use self::ids::{Block, Free};
use self::outgoing::SyncNumbers;
use crate::Hub;
use crate::locked::Locked;

pub(crate) use nodes::{Board, CanKey, add_to_registry, device_key, is_board, opened_as};

/// Items waiting for a program; one that reads slower misses the ones past it, counted. What it is told when it
/// attaches (3 items per node at most) fits.
const ITEMS_MAX: usize = 1024;

/// The addresses of a bus: 7 bits.
const ADDRESSES: u8 = 128;

/// What a program that joins a bus gets: the bus, its request ids and its items.
type Joined = (Arc<Bus>, Block, mpsc::Receiver<BusItemOwned>);

/// The buses the hub holds for programs.
#[derive(Default)]
pub(crate) struct Buses {
    /// By name. Programs join and an idle bus is taken out under this lock, so none joins a bus that closes
    open: Mutex<BTreeMap<String, Arc<Bus>>>,
    /// Held while a bus opens or closes: two programs that ask for it open it once, and only after its last close
    opening: tokio::sync::Mutex<()>,
}

impl Buses {
    /// The buses open now.
    fn all(&self) -> Vec<Arc<Bus>> {
        let open = self.open.locked();
        let alive = open.values().filter(|bus| bus.can.closed().is_none());
        alive.cloned().collect()
    }

    /// The bus `name`, if it is open.
    fn find(&self, name: &str) -> Option<Arc<Bus>> {
        let open = self.open.locked();
        open.get(name)
            .filter(|bus| bus.can.closed().is_none())
            .cloned()
    }

    /// `asker` joins the bus `name`: `None` when it isn't open.
    fn join(&self, name: &str, asker: Asker) -> Result<Option<Joined>, BusErrorOwned> {
        let mut open = self.open.locked();
        let Some(bus) = open.get(name) else {
            return Ok(None);
        };
        if bus.can.closed().is_some() {
            open.remove(name);
            return Ok(None);
        }
        let (block, items) = bus.join(asker)?;
        Ok(Some((bus.clone(), block, items)))
    }

    /// Waits for a bus that is opening or closing; none does either until the guard is dropped.
    pub(crate) async fn settled(&self) -> tokio::sync::MutexGuard<'_, ()> {
        self.opening.lock().await
    }

    /// Takes `bus` out if it had no program for `linger` and the hub has none of its nodes open.
    fn take_idle(&self, bus: &Arc<Bus>, linger: Duration) -> bool {
        let mut open = self.open.locked();
        let is_it = open
            .get(&bus.name)
            .is_some_and(|open| Arc::ptr_eq(open, bus));
        // a program that came and left meanwhile started a wait of its own
        let programs = bus.programs.locked();
        let idle_since = programs.idle_since.filter(|_| programs.nodes_open == 0);
        drop(programs);
        let is_idle = is_it && idle_since.is_some_and(|since| since.elapsed() >= linger);
        if is_idle {
            open.remove(&bus.name);
        }
        is_idle
    }
}

/// A bus the hub holds.
struct Bus {
    name: String,
    can: CanBus,
    /// The hub opened the interface: it was not attached in this process before
    is_ours: bool,
    discovery: BusDiscovery,
    programs: Mutex<Programs>,
    /// The numbers of the syncs all programs send. Held while one is sent, so numbers leave in order
    syncs: tokio::sync::Mutex<SyncNumbers>,
    /// Reads the bus ([run])
    task: OnceLock<tokio::task::AbortHandle>,
}

impl Drop for Bus {
    fn drop(&mut self) {
        if let Some(task) = self.task.get() {
            task.abort();
        }
    }
}

struct Programs {
    by_id: BTreeMap<Asker, Program>,
    free: Free,
    /// The last heartbeat of each node, by its address: who attaches later is told of the nodes online
    heartbeats: BTreeMap<u8, BusItemOwned>,
    /// The hub gives the bus its time, while a program wants a host
    time: Option<BusTime>,
    /// When the last program left, `None` while there is one
    idle_since: Option<Instant>,
    /// Devices of the hub on its nodes ([NodeHold])
    nodes_open: usize,
    /// The bus closed: its task ended, no program can join
    is_over: bool,
}

struct Program {
    block: Block,
    /// The hub's node id on the bus, as the program was told
    own: NodeId,
    part: BusPart,
    items: mpsc::Sender<BusItemOwned>,
    /// Items it had no room for since the last one it got
    missed: u64,
}

impl Program {
    fn give(&mut self, item: BusItemOwned) {
        if self.missed > 0 {
            let missed = BusItemOwned::Missed {
                count: Fixed::new(self.missed),
            };
            if self.items.try_send(missed).is_err() {
                self.missed += 1;
                return;
            }
            self.missed = 0;
        }
        if self.items.try_send(item).is_err() {
            self.missed += 1;
        }
    }
}

/// A program's part in a bus, held by its connection to the hub's API.
pub(crate) struct Attachment {
    hub: Arc<Hub>,
    bus: Arc<Bus>,
    asker: Asker,
    block: Block,
    /// The hub's node id on the bus, as the program was told
    own: NodeId,
    /// Until the feed opens
    items: Option<mpsc::Receiver<BusItemOwned>>,
    port: ChorusPort,
}

impl Drop for Attachment {
    fn drop(&mut self) {
        self.bus.leave(self.asker);
        close_later(&self.hub, &self.bus);
    }
}

/// Attaches the client `asker` to the bus `name`, opening it when no program has it.
pub(crate) async fn attach(
    hub: &Arc<Hub>,
    asker: Asker,
    name: &str,
) -> Result<(Attachment, BusAttached), BusErrorOwned> {
    access::check(asker, name, Act::Attach)?;
    let (bus, block, items) = match hub.buses.join(name, asker)? {
        Some(joined) => joined,
        None => open_and_join(hub, asker, name).await?,
    };
    let own = bus.own_told(asker);
    let attachment = Attachment {
        hub: hub.clone(),
        own,
        port: bus.can.chorus(),
        bus: bus.clone(),
        asker,
        block,
        items: Some(items),
    };
    bus.tell_known(asker);
    let attached = BusAttached {
        own,
        format: match bus.can.format() {
            CanFormat::Classic => BusFormat::Classic,
            CanFormat::Fd { rate_switch } => BusFormat::Fd { rate_switch },
        },
        bit_rates: bus.can.bit_rates(),
        request_ids: block.ids(),
    };
    Ok((attachment, attached))
}

async fn open_and_join(hub: &Arc<Hub>, asker: Asker, name: &str) -> Result<Joined, BusErrorOwned> {
    let _opening = hub.buses.opening.lock().await;
    if let Some(joined) = hub.buses.join(name, asker)? {
        return Ok(joined);
    }
    // spirit-level: allow(lock-held-across) held until the bus is among the open ones, so one program opens it; opening an interface ends
    let bus = Bus::open(name)
        .await
        .map_err(|why| BusErrorOwned::Open { why })?;
    info!("ww hub: opened CAN bus {name}");
    let key = bus.key();
    hub.buses.open.locked().insert(name.to_owned(), bus);
    hub.events.send(EventOwned::Opened { key });
    let joined = hub.buses.join(name, asker)?;
    joined.ok_or_else(|| BusErrorOwned::Closed {
        why: "it closed right after it opened".to_owned(),
    })
}

/// The buses of [Buses] the client `asker` may see, with their nodes.
pub(crate) fn list(hub: &Hub, asker: Asker) -> Vec<BusEntryOwned> {
    let open = hub.buses.all().into_iter();
    open.filter(|bus| access::check(asker, &bus.name, Act::List).is_ok())
        .map(|bus| bus.entry())
        .collect()
}

/// Closes `bus` once the hub's linger passed without a program.
fn close_later(hub: &Arc<Hub>, bus: &Arc<Bus>) {
    if !bus.programs.locked().by_id.is_empty() {
        return;
    }
    let Ok(runtime) = tokio::runtime::Handle::try_current() else {
        // the runtime is gone and the hub with it
        return;
    };
    let (hub, bus) = (Arc::downgrade(hub), Arc::downgrade(bus));
    runtime.spawn(async move {
        let Some(linger) = hub.upgrade().map(|hub| hub.linger) else {
            return;
        };
        tokio::time::sleep(linger).await;
        if let (Some(hub), Some(bus)) = (hub.upgrade(), bus.upgrade()) {
            close_idle(&hub, &bus).await;
        }
    });
}

/// Closes `bus` if nothing used it for the hub's linger. The registry tells it once the interface is let go.
async fn close_idle(hub: &Hub, bus: &Arc<Bus>) {
    let _closing = hub.buses.settled().await;
    if !hub.buses.take_idle(bus, hub.linger) {
        return;
    }
    // a bus the process attached itself stays its own
    if bus.is_ours
        // spirit-level: allow(lock-held-across) held until the interface is let go, so the next open finds it free; closing an interface ends
        && let Err(e) = bus.can.close().await
    {
        warn!("ww hub: closing CAN bus {}: {e}", bus.name);
    }
    info!("ww hub: closed CAN bus {}: no program left", bus.name);
    hub.events.send(EventOwned::Closed { key: bus.key() });
}

/// Keeps the bus of a node the hub has open: it closes with its last node, or a linger after its last program.
pub(crate) struct NodeHold {
    hub: Weak<Hub>,
    bus: Arc<Bus>,
}

impl NodeHold {
    /// Holds the bus of the device `key`; `None` for a device that is no node of a bus programs share. Waits for a
    /// bus that is opening or closing, so the device doesn't open the interface beside it.
    pub(crate) async fn take(hub: &Arc<Hub>, key: &str) -> Option<NodeHold> {
        let key = CanKey::parse(key)?;
        let _settled = hub.buses.settled().await;
        let bus = hub.buses.find(&key.bus)?;
        bus.programs.locked().nodes_open += 1;
        let hub = Arc::downgrade(hub);
        Some(NodeHold { hub, bus })
    }
}

impl Drop for NodeHold {
    fn drop(&mut self) {
        // also while the device's task unwinds: a poisoned lock must not abort the process
        let mut programs = self
            .bus
            .programs
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        programs.nodes_open -= 1;
        drop(programs);
        let Ok(runtime) = tokio::runtime::Handle::try_current() else {
            return;
        };
        // the wait since the last program may have passed already
        if let Some(hub) = self.hub.upgrade() {
            let bus = self.bus.clone();
            runtime.spawn(async move { close_idle(&hub, &bus).await });
        }
    }
}

impl Attachment {
    /// The items for `Buses::feed`, once. Its end is told as a closed bus, unless the hub exits or has another node
    /// id on the bus: the program then attaches again, through the next hub or as part of the new node.
    pub(crate) fn feed(&mut self) -> Option<impl Stream<Item = BusItemOwned> + Send + 'static> {
        let items = self.items.take()?;
        let (can, exit) = (self.bus.can.clone(), self.hub.shutdown.subscribe());
        let own = self.own;
        let state = Some((items, can, exit));
        Some(futures_util::stream::unfold(
            state,
            move |state| async move {
                let (mut items, can, exit) = state?;
                Some(match items.recv().await {
                    Some(item) => (item, Some((items, can, exit))),
                    None if exit.borrow().is_some() || own_of(&can) != own => return None,
                    None => {
                        let why = can.closed().unwrap_or_else(|| "the bus closed".to_owned());
                        (BusItemOwned::Closed { why }, None)
                    }
                })
            },
        ))
    }

    /// `Buses::take_part`.
    pub(crate) fn take_part(&self, part: BusPart) -> Result<(), BusErrorOwned> {
        access::check(self.asker, &self.bus.name, Act::TakePart(part))?;
        self.bus.closed()?;
        let mut programs = self.bus.programs.locked();
        if let Some(program) = programs.by_id.get_mut(&self.asker) {
            program.part = part;
        }
        self.bus.act(&mut programs);
        Ok(())
    }

    /// `Buses::send`.
    pub(crate) async fn send(
        &mut self,
        destination: BusAddress,
        priority: BusPriority,
        message: &[u8],
    ) -> Result<(), BusErrorOwned> {
        let bad = |why: String| BusErrorOwned::BadMessage { why };
        if destination.0 >= ADDRESSES {
            return Err(bad(format!("address {} is not 7 bits", destination.0)));
        }
        let priority = Priority::new(priority.0)
            .ok_or_else(|| bad(format!("priority {} is not 0 to 7", priority.0)))?;
        let chorus = ChorusMessage::from_ww_bytes(message)
            .map_err(|e| bad(format!("not a Chorus message: {e:?}")))?;
        outgoing::check(&chorus, self.block).map_err(bad)?;
        let act = Act::Send {
            destination: destination.0,
            message: &chorus,
        };
        access::check(self.asker, &self.bus.name, act)?;
        let sent = match outgoing::sync_point(&chorus) {
            None => self.port.send(destination.0, priority, message).await,
            Some(point) => {
                let mut syncs = self.bus.syncs.lock().await;
                let numbered =
                    outgoing::numbered(&chorus, point, &syncs, message.len()).map_err(bad)?;
                // counted before: a request dropped while it waits may be sent still
                syncs.sent(point);
                // spirit-level: allow(lock-held-across) held until the sync has its place on the bus, so the numbers of a sync point leave in order; the bus takes a message or closes
                let sent = self.port.send(destination.0, priority, &numbered).await;
                if sent.is_err() {
                    syncs.not_sent(point);
                }
                sent
            }
        };
        sent.map_err(|why| match self.bus.can.closed() {
            Some(why) => BusErrorOwned::Closed { why },
            None => bad(why),
        })?;
        // the hub's allocator, when it serves, must not give the id to another board
        if let Some((unique_id, node)) = outgoing::given_id(&chorus)
            && self.bus.discovery.insert_allocation(unique_id, node)
        {
            self.bus
                .give_all(&BusItemOwned::Allocated { unique_id, node });
        }
        Ok(())
    }
}

impl Bus {
    async fn open(name: &str) -> Result<Arc<Bus>, String> {
        let is_ours = CanBus::find(name).is_none();
        let can = CanBus::open_named(name)
            .await
            .map_err(|e| format!("{e:#}"))?;
        // a program that wants more says so
        let (discovery, events) =
            BusDiscovery::start_with_events(&can, DiscoveryConfig::new().listen_only(true));
        let port = can.chorus();
        let bus = Arc::new(Bus {
            name: name.to_owned(),
            can,
            is_ours,
            discovery,
            programs: Mutex::new(Programs {
                by_id: BTreeMap::new(),
                free: Free::new(),
                heartbeats: BTreeMap::new(),
                time: None,
                idle_since: Some(Instant::now()),
                nodes_open: 0,
                is_over: false,
            }),
            syncs: tokio::sync::Mutex::default(),
            task: OnceLock::new(),
        });
        let task = tokio::spawn(run(Arc::downgrade(&bus), port, events));
        bus.task.get_or_init(|| task.abort_handle());
        Ok(bus)
    }

    /// Its key in the registry.
    fn key(&self) -> String {
        format!("can:{}", self.name)
    }

    /// The hub's node id on it.
    fn own(&self) -> NodeId {
        own_of(&self.can)
    }

    /// The hub's node id as the program `asker` was told when it joined.
    fn own_told(&self, asker: Asker) -> NodeId {
        let programs = self.programs.locked();
        let program = programs.by_id.get(&asker);
        program.map_or_else(|| self.own(), |program| program.own)
    }

    /// The hub has another node id: the feeds of the programs that know the last one end, so they attach again.
    fn let_go_moved(&self) {
        let own = self.own();
        let mut programs = self.programs.locked();
        for program in programs.by_id.values_mut() {
            if program.own != own {
                // dropping the queue's only sender ends the feed after what is in it
                program.items = mpsc::channel(1).0;
            }
        }
    }

    fn closed(&self) -> Result<(), BusErrorOwned> {
        match self.can.closed() {
            Some(why) => Err(BusErrorOwned::Closed { why }),
            None => Ok(()),
        }
    }

    fn join(&self, asker: Asker) -> Result<(Block, mpsc::Receiver<BusItemOwned>), BusErrorOwned> {
        let mut programs = self.programs.locked();
        if programs.is_over {
            let why = self.can.closed().unwrap_or_default();
            return Err(BusErrorOwned::Closed { why });
        }
        let block = programs.free.take().ok_or(BusErrorOwned::TooManyPrograms)?;
        let (items, receiver) = mpsc::channel(ITEMS_MAX);
        let program = Program {
            block,
            own: self.own(),
            part: BusPart::default(),
            items,
            missed: 0,
        };
        programs.by_id.insert(asker, program);
        programs.idle_since = None;
        Ok((block, receiver))
    }

    fn leave(&self, asker: Asker) {
        // also while its connection's task unwinds: a poisoned lock must not abort the process
        let mut programs = self
            .programs
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if let Some(program) = programs.by_id.remove(&asker) {
            programs.free.put(program.block);
        }
        if programs.by_id.is_empty() {
            programs.idle_since = Some(Instant::now());
        }
        self.act(&mut programs);
    }

    /// Tells the program what is known of the bus, for a program that was attached a moment ago.
    fn tell_known(&self, asker: Asker) {
        let (members, facts) = (self.discovery.roster(), self.facts());
        let mut programs = self.programs.locked();
        let Programs {
            by_id, heartbeats, ..
        } = &mut *programs;
        let Some(program) = by_id.get_mut(&asker) else {
            return;
        };
        let online = members.iter().filter(|member| member.online);
        let heartbeats = online.filter_map(|member| {
            let address = u8::try_from(member.node.0.0).ok()?;
            heartbeats.get(&address).cloned()
        });
        for item in heartbeats.chain(facts).chain([BusItemOwned::Ready]) {
            program.give(item);
        }
    }

    /// What discovery learned beyond the heartbeats: infos and allocations.
    fn facts(&self) -> Vec<BusItemOwned> {
        let members = self.discovery.roster();
        let infos = members.iter().filter_map(|member| {
            let node = member.node;
            let info = self.discovery.info(node)?;
            Some(BusItemOwned::Info { node, info })
        });
        let allocations = self.discovery.allocations().into_iter();
        let allocations =
            allocations.map(|(node, unique_id)| BusItemOwned::Allocated { unique_id, node });
        infos.chain(allocations).collect()
    }

    /// Has the hub do on the bus what its programs want of it together.
    fn act(&self, programs: &mut Programs) {
        let wants = |want: fn(&BusPart) -> bool| programs.by_id.values().any(|p| want(&p.part));
        let allocator = wants(|part| part.allocator);
        let host = allocator || wants(|part| part.host);
        self.discovery.set_role(match (allocator, host) {
            (true, _) => Role::Allocator,
            (false, true) => Role::Host,
            (false, false) => Role::Listener,
        });
        if !host {
            programs.time = None;
        } else if programs.time.is_none() && self.can.closed().is_none() {
            programs.time = BusTime::start(&self.can)
                .map_err(|e| debug!("CAN bus {}: the hub gives it no time: {e}", self.name))
                .ok();
        }
    }

    /// A message from the bus: an answer to the program that asked, anything else to all.
    fn route(&self, message: &BusMessage) {
        let source = message.source.get();
        let item = BusItemOwned::Message {
            source: BusAddress(source),
            destination: BusAddress(message.destination),
            priority: BusPriority(message.priority.level()),
            bytes: message.bytes.to_vec(),
        };
        let chorus = ChorusMessage::from_ww_bytes(&message.bytes).ok();
        let mut programs = self.programs.locked();
        if let Some(ChorusMessage::Heartbeat(_)) = chorus
            && message.source.node().is_some()
        {
            programs.heartbeats.insert(source, item.clone());
        }
        let answer = chorus
            .filter(|chorus| chorus.is_reply())
            .and_then(|chorus| chorus.seq());
        let Some(seq) = answer else {
            programs.give_all(&item);
            return;
        };
        let asked = Block::of(seq.0);
        let mut by_id = programs.by_id.values_mut();
        // none: the hub's own request, or its program left
        if let Some(program) = by_id.find(|program| Some(program.block) == asked) {
            program.give(item);
        }
    }

    fn give_all(&self, item: &BusItemOwned) {
        self.programs.locked().give_all(item);
    }

    /// The bus closed or its task ends: what waits is still told, then why.
    fn end(&self) {
        let mut programs = self.programs.locked();
        programs.time = None;
        programs.is_over = true;
        for program in programs.by_id.values_mut() {
            // dropping the queue's only sender ends the feed after what is in it
            program.items = mpsc::channel(1).0;
        }
    }
}

fn own_of(can: &CanBus) -> NodeId {
    NodeId(UNib32(u32::from(can.own().get())))
}

impl Programs {
    fn give_all(&mut self, item: &BusItemOwned) {
        for program in self.by_id.values_mut() {
            program.give(item.clone());
        }
    }
}

/// The bus's task: its messages and what discovery learns, to the programs. Ends when the bus closes.
async fn run(
    bus: Weak<Bus>,
    mut port: ChorusPort,
    mut events: broadcast::Receiver<DiscoveryEvent>,
) {
    let mut discovers = true;
    loop {
        // a heartbeat goes before what discovery learned from it
        let event = tokio::select! {
            biased;
            message = port.recv() => {
                let Some(bus) = bus.upgrade() else {
                    return;
                };
                match message {
                    Ok(message) => bus.route(&message),
                    Err(ChorusRecvError::Missed(count)) => {
                        warn!("ww hub: missed {count} messages of CAN bus {}", bus.name);
                        bus.give_all(&BusItemOwned::Missed { count: Fixed::new(count) });
                    }
                    Err(ChorusRecvError::Closed(why)) => {
                        info!("ww hub: CAN bus {} closed: {why}", bus.name);
                        return bus.end();
                    }
                }
                continue;
            }
            event = events.recv(), if discovers => event,
        };
        let Some(bus) = bus.upgrade() else {
            return;
        };
        let item = match event {
            Ok(DiscoveryEvent::Info { node, info }) => BusItemOwned::Info { node, info },
            Ok(DiscoveryEvent::Conflict {
                node,
                unique_ids: [first, second],
            }) => BusItemOwned::Conflict {
                node,
                first,
                second,
            },
            Ok(DiscoveryEvent::Allocated { unique_id, node }) => {
                BusItemOwned::Allocated { unique_id, node }
            }
            Ok(DiscoveryEvent::OwnNodeMoved { from, to }) => {
                warn!(
                    "ww hub: another host or board is node {} of CAN bus {}, the hub is node {} now",
                    from.0.0, bus.name, to.0.0
                );
                bus.let_go_moved();
                continue;
            }
            // programs hear the heartbeats, reports and other hosts themselves
            Ok(_) => continue,
            Err(broadcast::error::RecvError::Lagged(_)) => {
                bus.let_go_moved();
                for fact in bus.facts() {
                    bus.give_all(&fact);
                }
                continue;
            }
            // discovery stops with the bus only: the port says why
            Err(broadcast::error::RecvError::Closed) => {
                discovers = false;
                continue;
            }
        };
        bus.give_all(&item);
    }
}
