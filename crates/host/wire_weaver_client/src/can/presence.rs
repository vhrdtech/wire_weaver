//! The host on its bus as the other hosts see it (CBUS-27): one per [CanBus], whatever number of discoveries runs on
//! it, so that a program is one host. A task of the first [BusDiscovery](super::discovery::BusDiscovery) runs it until
//! the last one is dropped, around `ww_chorus::discovery::host`'s sans-IO part.
//!
//! While the host starts, nothing else goes out until its node id is its own ([Presence::may_send]): to a node, a
//! connection of another host on that id is the same connection.
//!
//! On a bus the ww hub shares, the hub is the host for all its programs: a program only follows the other hosts there.

use std::collections::BTreeMap;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, Weak};
use std::time::Duration;

use tokio::sync::{Notify, watch};
use tokio::task::AbortHandle;
use tokio::time::Instant;
use tracing::{debug, warn};
use wire_weaver::shrink_wrap::prelude::*;
use ww_chorus::ChorusMessage;
use ww_chorus::discovery::host::{HostEvent, HostPresence, OtherHost};
use ww_chorus::discovery::roster::Roster;
use ww_chorus::ww_chorus_api::{HostId, NodeId};
use ww_si::Millis;
use ww_si::origins::DeviceMicros;

use super::discovery::{self, DiscoveryEvent, NODES, PRIORITY, Role, node_id, source_of};
use super::{ALL, CanBus, CanNodeId, ChorusPort, ChorusRecvError, SourceId, random_below};

/// Room for an announcement.
const ANNOUNCEMENT_MAX: usize = 8;

/// Room for a roll call.
const ROLL_CALL_MAX: usize = 32;

/// The longest the task sleeps: it wakes for a message anyway.
const SLEEP_MAX: Duration = Duration::from_secs(3600);

/// The host's presence on a bus, in the bus itself.
pub(super) struct Presence {
    host: HostId,
    state: Mutex<State>,
    /// The roles the discoveries want changed
    wake: Notify,
    /// The host sends the bus's time, as [BusTime](super::time::BusTime) says
    leads_time: AtomicBool,
    /// Nothing but the host's announcement goes out: its node id may be another's
    held: watch::Sender<bool>,
    /// Where its times count from
    start: Instant,
}

#[derive(Default)]
struct State {
    /// While the task runs
    running: Option<Running>,
    members: BTreeMap<u64, Member>,
    next_member: u64,
}

/// The host while the task runs.
struct Running {
    host: HostPresence,
    task: AbortHandle,
    /// What the discoveries were told last
    told_allocates: bool,
    /// They were told that no other node id is free
    told_shared: bool,
    /// The node ids something came from, by id: a board's before its first heartbeat too
    heard: [bool; NODES],
}

struct Member {
    role: Role,
    /// It was told what was known when it joined, so it is told what changes
    is_introduced: bool,
    discovery: Weak<discovery::Shared>,
}

/// Tells the announcement whether the host sends the bus's time; dropped, it does not.
pub(super) struct LeadsTime(CanBus);

impl LeadsTime {
    pub(super) fn new(bus: CanBus) -> LeadsTime {
        LeadsTime(bus)
    }

    pub(super) fn tell(&self, leads: bool) {
        let presence = &self.0.shared.presence;
        if presence.leads_time.swap(leads, Ordering::Relaxed) != leads {
            presence.wake.notify_one();
        }
    }
}

impl Drop for LeadsTime {
    fn drop(&mut self) {
        self.tell(false);
    }
}

/// A discovery's part in the host of its bus. Dropped, the discovery leaves; the last one takes the host with it.
pub(super) struct Membership {
    bus: CanBus,
    id: u64,
}

impl Drop for Membership {
    fn drop(&mut self) {
        let presence = &self.bus.shared.presence;
        {
            // also while a task unwinds: a poisoned lock must not abort the process
            let mut state = presence
                .state
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            state.members.remove(&self.id);
            if state.members.is_empty()
                && let Some(running) = state.running.take()
            {
                running.task.abort();
                presence.held.send_replace(false);
            }
        }
        presence.wake.notify_one();
    }
}

impl Membership {
    /// `discovery` takes part in the host of `bus` in `role`. The host's task tells it what is known of the other hosts,
    /// as everything else: one after the other.
    pub(super) fn join(
        bus: &CanBus,
        role: Role,
        period: Millis<u16>,
        discovery: &Arc<discovery::Shared>,
    ) -> Membership {
        let presence = &bus.shared.presence;
        let member = Member {
            role,
            is_introduced: false,
            discovery: Arc::downgrade(discovery),
        };
        let id = {
            let mut state = presence.locked();
            let id = state.next_member;
            state.next_member += 1;
            state.members.insert(id, member);
            state
                .running
                .get_or_insert_with(|| Running::start(bus, period));
            // before the caller sends anything
            presence.apply_roles(&mut state, presence.now(), bus);
            id
        };
        presence.wake.notify_one();
        Membership {
            bus: bus.clone(),
            id,
        }
    }

    pub(super) fn set_role(&self, role: Role) {
        let presence = &self.bus.shared.presence;
        if let Some(member) = presence.locked().members.get_mut(&self.id) {
            member.role = role;
        }
        presence.wake.notify_one();
    }
}

impl Running {
    fn start(bus: &CanBus, period: Millis<u16>) -> Running {
        let presence = &bus.shared.presence;
        let own = node_id(bus.own().get());
        let task = tokio::spawn(run(bus.chorus(), own, period));
        Running {
            host: HostPresence::new(presence.now(), presence.host, own, period),
            task: task.abort_handle(),
            told_allocates: false,
            told_shared: false,
            heard: [false; NODES],
        }
    }
}

impl Presence {
    /// The host `host`, or one with a random id.
    pub(super) fn new(host: Option<HostId>) -> Presence {
        Presence {
            host: host.unwrap_or_else(|| HostId(random_below(u32::MAX))),
            state: Mutex::default(),
            wake: Notify::new(),
            leads_time: AtomicBool::new(false),
            held: watch::Sender::new(false),
            start: Instant::now(),
        }
    }

    fn now(&self) -> DeviceMicros<u64> {
        let micros = u64::try_from(self.start.elapsed().as_micros()).expect("585 000 years");
        DeviceMicros::from_raw(micros)
    }

    /// Whether the host's node id may be another's, so that nothing goes out until that is settled.
    pub(super) fn is_held(&self) -> bool {
        *self.held.borrow()
    }

    /// Waits until the host's node id is its own: about 100 ms after the host started, twice that when it has to take
    /// another one. Without a discovery, or with one that only listens and heard nobody on the id, it returns at once.
    pub(super) async fn may_send(&self) {
        if !self.is_held() {
            return;
        }
        let mut held = self.held.subscribe();
        // it fails without its sender only, which `self` has
        _ = held.wait_for(|held| !held).await;
    }

    /// The other hosts heard, by their node ids.
    pub(super) fn hosts(&self) -> Vec<OtherHost> {
        let state = self.locked();
        let hosts = state
            .running
            .iter()
            .flat_map(|running| running.host.hosts());
        let mut hosts: Vec<_> = hosts.copied().collect();
        hosts.sort_by_key(|other| (other.node, other.host));
        hosts
    }

    fn locked(&self) -> MutexGuard<'_, State> {
        self.state.lock().expect("not poisoned")
    }

    fn discoveries(&self) -> Vec<Arc<discovery::Shared>> {
        self.discoveries_that(|_| true)
    }

    fn discoveries_that(&self, is_asked: fn(&Member) -> bool) -> Vec<Arc<discovery::Shared>> {
        let state = self.locked();
        let discoveries = state.members.values().filter(|member| is_asked(member));
        discoveries
            .filter_map(|member| member.discovery.upgrade())
            .collect()
    }

    /// Tells the discoveries that joined what is known so far. Only the task tells, and only here a discovery's first
    /// events: what happened before is in them, and what comes later is told later.
    fn introduce(&self) {
        let (joined, known) = {
            let mut state = self.locked();
            let State {
                running, members, ..
            } = &mut *state;
            let Some(running) = running else {
                return;
            };
            let mut joined = Vec::new();
            for member in members.values_mut().filter(|member| !member.is_introduced) {
                member.is_introduced = true;
                joined.extend(member.discovery.upgrade());
            }
            let hosts = running.host.hosts().copied().map(DiscoveryEvent::HostHeard);
            let role = running
                .told_allocates
                .then_some(DiscoveryEvent::Allocates(true));
            (joined, hosts.chain(role).collect::<Vec<_>>())
        };
        for discovery in joined {
            for event in &known {
                discovery.take_host(event.clone());
            }
        }
    }

    /// Has the host do what its discoveries ask for, and holds back what others send while its node id may be another's.
    /// `true` when that is over.
    fn apply_roles(&self, state: &mut State, now: DeviceMicros<u64>, bus: &CanBus) -> bool {
        let State {
            running, members, ..
        } = state;
        let Some(running) = running else {
            return false;
        };
        // through the hub, the hub is the host
        let speaks = bus.shared.has_interface();
        let wants = |role: fn(Role) -> bool| speaks && members.values().any(|m| role(m.role));
        let host = &mut running.host;
        host.set_announces(wants(|role| role != Role::Listener));
        host.set_wants_allocator(now, wants(|role| role == Role::Allocator));
        let holds = speaks && !host.may_send();
        self.held.send_replace(holds) && !holds
    }

    fn tell(&self, events: Vec<DiscoveryEvent>) {
        if events.is_empty() {
            return;
        }
        for discovery in self.discoveries_that(|member| member.is_introduced) {
            for event in &events {
                discovery.take_host(event.clone());
            }
        }
    }

    /// What changed by `now`, the announcement to send, and when to ask again.
    fn poll(&self, now: DeviceMicros<u64>, bus: &CanBus) -> Step {
        let mut state = self.locked();
        let Some(running) = &mut state.running else {
            return Step::default();
        };
        let mut events = Vec::new();
        // the bus came back through the hub, which has another node id
        let (from, to) = (running.host.own(), node_id(bus.own().get()));
        if from != to {
            running.host.set_own(now, to);
            events.push(DiscoveryEvent::OwnNodeMoved { from, to });
        }
        let leads_time = self.leads_time.load(Ordering::Relaxed);
        running.host.set_time_leader(now, leads_time);
        let mut is_released = self.apply_roles(&mut state, now, bus);
        let Some(running) = &mut state.running else {
            return Step::default();
        };
        while let Some(event) = running.host.poll(now) {
            events.extend(host_event(event));
        }
        // its node id may be settled by now
        is_released |= self.apply_roles(&mut state, now, bus);
        let Some(running) = &mut state.running else {
            return Step::default();
        };
        let host = &mut running.host;
        let allocates = host.allocates();
        if running.told_allocates != allocates {
            running.told_allocates = allocates;
            events.push(DiscoveryEvent::Allocates(allocates));
        }
        let mut buf = [0u8; ANNOUNCEMENT_MAX];
        let announcement = host
            .poll_transmit(now, &mut buf)
            .map(|transmit| transmit.bytes.to_vec());
        Step {
            events,
            is_released,
            roll_call: host.roll_call_due(),
            announcement,
            poll_at: Some(host.poll_at()),
        }
    }

    /// Takes another node id when the host has to: the highest one nobody was heard on.
    fn move_away(&self, now: DeviceMicros<u64>, bus: &CanBus, roster: &Roster<NODES>) {
        let is_due = {
            let state = self.locked();
            let running = state.running.as_ref();
            running.is_some_and(|running| running.host.move_due(now))
        };
        if !is_due {
            return;
        }
        let has_interface = bus.shared.has_interface();
        // the discoveries' locks are taken without this one
        let given: Vec<NodeId> = self
            .discoveries()
            .iter()
            .flat_map(|discovery| discovery.given())
            .collect();
        let free = {
            let state = self.locked();
            let Some(running) = &state.running else {
                return;
            };
            let is_heard = |node: NodeId| running.heard.get(node.0.0 as usize) == Some(&true);
            let is_taken = |node| given.contains(&node) || is_heard(node);
            let free = running.host.free_id(roster, is_taken);
            free.and_then(can_node).filter(|_| has_interface)
        };
        if let Some(to) = free {
            // first: what is told below goes on from the new id
            bus.shared.routes.move_to(to);
        }
        let event = {
            let mut state = self.locked();
            let Some(running) = &mut state.running else {
                return;
            };
            let from = running.host.own();
            if let Some(to) = free {
                let to = node_id(to.get());
                running.host.set_own(now, to);
                running.told_shared = false;
                Some(DiscoveryEvent::OwnNodeMoved { from, to })
            } else {
                running.host.stay();
                // through the hub, the hub moves; without a free id it is told once
                let is_told = !has_interface || std::mem::replace(&mut running.told_shared, true);
                (!is_told).then_some(DiscoveryEvent::OwnNodeShared(from))
            }
        };
        if let Some(event) = event {
            warn!(
                "CAN bus {}: another host or board has this host's node id: {event:?}",
                bus.name()
            );
            self.tell(vec![event]);
        } else {
            // what was held back goes out
            for discovery in self.discoveries() {
                discovery.wake();
            }
        }
    }

    fn take(
        &self,
        now: DeviceMicros<u64>,
        message: &super::BusMessage,
        chorus: &ChorusMessage<'_>,
    ) {
        let event = {
            let mut state = self.locked();
            let Some(running) = &mut state.running else {
                return;
            };
            if let SourceId::Node(node) = message.source
                && let Some(heard) = running.heard.get_mut(usize::from(node.get()))
            {
                *heard = true;
            }
            running.host.handle(now, source_of(message.source), chorus)
        };
        self.tell(event.and_then(host_event).into_iter().collect());
    }
}

#[derive(Default)]
struct Step {
    events: Vec<DiscoveryEvent>,
    /// What others send isn't held back any more
    is_released: bool,
    /// Every node is asked who it is
    roll_call: bool,
    announcement: Option<Vec<u8>>,
    poll_at: Option<DeviceMicros<u64>>,
}

fn can_node(node: NodeId) -> Option<CanNodeId> {
    CanNodeId::new(u8::try_from(node.0.0).ok()?)
}

/// The role of the allocator is told by [Presence::poll], which sees each reason it changes for.
fn host_event(event: HostEvent) -> Option<DiscoveryEvent> {
    match event {
        HostEvent::Heard(other) => Some(DiscoveryEvent::HostHeard(other)),
        HostEvent::Changed(other) => Some(DiscoveryEvent::HostChanged(other)),
        HostEvent::Left(other) => Some(DiscoveryEvent::HostLeft(other)),
        HostEvent::Allocates(_) => None,
    }
}

/// The task: the other hosts' announcements in, the host's out.
async fn run(mut port: ChorusPort, own: NodeId, period: Millis<u16>) {
    let bus = port.bus().clone();
    let presence = &bus.shared.presence;
    // who was heard on which id: it sends nothing
    let mut roster = Roster::<NODES>::new(own, period)
        .listen_only()
        .first_seq(random_below(u32::MAX));
    loop {
        let now = presence.now();
        presence.move_away(now, &bus, &roster);
        let own = node_id(bus.own().get());
        if roster.own() != own {
            roster.set_own(own);
        }
        let step = presence.poll(now, &bus);
        presence.tell(step.events);
        presence.introduce();
        if step.is_released {
            for discovery in presence.discoveries() {
                discovery.wake();
            }
        }
        if step.roll_call {
            roster.roll_call();
        }
        let mut buf = [0; ROLL_CALL_MAX];
        let roll_call = roster.poll_transmit(now, &mut buf);
        let roll_call = roll_call.map(|transmit| transmit.bytes.to_vec());
        for bytes in step.announcement.into_iter().chain(roll_call) {
            if let Err(e) = port.send_at_once(ALL, PRIORITY, &bytes).await
                && bus.closed().is_some()
            {
                debug!("CAN bus {}: no host any more: {e}", bus.name());
                presence.held.send_replace(false);
                return;
            }
        }
        let sleep_max = presence.start.elapsed() + SLEEP_MAX;
        let wake_at = step.poll_at.map_or(sleep_max, |at| {
            Duration::from_micros(at.raw()).min(sleep_max)
        });
        let message = tokio::select! {
            biased;
            message = port.recv() => message,
            () = presence.wake.notified() => continue,
            () = tokio::time::sleep_until(presence.start + wake_at) => continue,
        };
        match message {
            Ok(message) => {
                if let Ok(chorus) = ChorusMessage::from_ww_bytes(&message.bytes) {
                    let now = presence.now();
                    roster.handle(now, source_of(message.source), &chorus);
                    presence.take(now, &message, &chorus);
                }
            }
            Err(ChorusRecvError::Missed(missed)) => {
                debug!("CAN bus {}: the host missed {missed} messages", bus.name());
            }
            Err(ChorusRecvError::Closed(reason)) => {
                debug!("CAN bus {}: no host any more: {reason}", bus.name());
                // what waits learns that the bus is closed
                presence.held.send_replace(false);
                return;
            }
        }
    }
}
