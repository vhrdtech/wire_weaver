//! The wire and the controllers on it, as a state machine without IO: the driver in [crate::bus] calls
//! [Medium::process] at the time [Medium::next_due] names.

use std::collections::{BTreeMap, VecDeque};
use std::task::Waker;
use std::time::Duration;

use crate::bus::{BusConfig, FaultHook};
use crate::controller::Controller;
use crate::fault::{Attempt, Fault, Field};
use crate::frame::Frame;
use crate::layout::Layout;
use crate::log::{Event, LogEntry};
use crate::node::{ErrorState, NodeConfig, NodeKey, Received};

/// An error flag all nodes start in the same bit
const ERROR_FLAG: u32 = 6;
/// An error flag one node starts, and those of the others, who see its sixth bit as a stuff error
const ERROR_FLAG_ECHOED: u32 = 2 * ERROR_FLAG;
/// The transmitter's error flag after the end of frame, and the overload flags that start one bit later
const ERROR_FLAG_OVERLOAD: u32 = ERROR_FLAG + 1;
const ERROR_DELIMITER: u32 = 8;
const INTERMISSION: u32 = 3;
/// Extra bits an error passive node waits after its own transmission
const SUSPEND: u32 = 8;
/// Recessive bits a bus-off node counts as one sequence. Every frame and every error frame ends with one: a
/// delimiter, the end of frame or the rest of the error delimiter, and the intermission
const RECOVERY_SEQUENCE: u32 = 11;

pub(crate) struct Medium {
    pub(crate) config: BusConfig,
    nodes: BTreeMap<NodeKey, Controller>,
    attached: u32,
    phase: Phase,
    attempts: u64,
    injected: VecDeque<Fault>,
    hook: Option<FaultHook>,
    log: VecDeque<LogEntry>,
    /// The callers of [Bus::sleep](crate::Bus::sleep), by the time each waits for
    alarms: BTreeMap<AlarmKey, Waker>,
    /// Alarms set so far
    alarms_set: u64,
}

/// When an alarm goes off, and which one of those at that time: they go off in the order they were set.
#[derive(Copy, Clone, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) struct AlarmKey {
    at: Duration,
    number: u64,
}

enum Phase {
    /// Recessive since then, the next frame can start
    Idle(Duration),
    Frame(Box<InFlight>),
    /// An error frame, if there was an error, and the intermission, until then
    Recess(Duration),
}

/// The frame on the wire
struct InFlight {
    frame: Frame,
    layout: Layout,
    sender_passive: bool,
    started: Duration,
    /// More than one only when they send the same bits
    senders: Vec<NodeKey>,
    /// The sender the log names
    first_sender: NodeKey,
    /// Error passive nodes that started with the same identifier and gave up when their bits differed
    gave_up: Vec<NodeKey>,
    receivers: Vec<NodeKey>,
    fault: Option<Fault>,
    step: Step,
    due: Duration,
}

/// What happens next to a frame on the wire
#[derive(Copy, Clone)]
enum Step {
    /// An error in this field destroys it
    Fails(Field),
    /// The ACK slot ends
    Ack,
    /// This receiver reports a wrong CRC
    Reported(NodeKey),
    /// The end of frame ends
    End,
}

/// A node that won the arbitration
struct Sender {
    key: NodeKey,
    frame: Frame,
    layout: Layout,
    passive: bool,
    retries: u32,
}

impl Medium {
    pub(crate) fn new(config: BusConfig) -> Self {
        Self {
            config,
            nodes: BTreeMap::new(),
            attached: 0,
            phase: Phase::Idle(Duration::ZERO),
            attempts: 0,
            injected: VecDeque::new(),
            hook: None,
            log: VecDeque::new(),
            alarms: BTreeMap::new(),
            alarms_set: 0,
        }
    }

    pub(crate) fn attach(&mut self, config: NodeConfig) -> (NodeKey, &Controller) {
        let key = NodeKey(self.attached);
        self.attached += 1;
        let controller = self.nodes.entry(key).or_insert(Controller::new(config));
        (key, controller)
    }

    pub(crate) fn detach(&mut self, key: NodeKey, now: Duration) {
        self.nodes.remove(&key);
        self.sender_gone(key, now);
    }

    /// The controller of an attached node.
    pub(crate) fn node(&mut self, key: NodeKey) -> &mut Controller {
        let controller = self.nodes.get_mut(&key);
        controller.expect("a node detaches when its last handle is dropped")
    }

    pub(crate) fn force_bus_off(&mut self, key: NodeKey, now: Duration) {
        if self.node(key).error_state() == ErrorState::BusOff {
            return;
        }
        self.node(key).go_bus_off(now);
        self.record(now, Event::BusOff(key));
        self.sender_gone(key, now);
    }

    pub(crate) fn set_connected(&mut self, key: NodeKey, connected: bool, now: Duration) {
        if connected {
            self.node(key).reconnect(now);
        } else if !self.node(key).cut {
            self.node(key).disconnect();
            self.sender_gone(key, now);
        }
    }

    pub(crate) fn reset(&mut self, key: NodeKey, now: Duration) {
        self.node(key).reset();
        self.sender_gone(key, now);
    }

    /// `key` stops driving the bus. A frame only it was sending ends there: the receivers see a stuff error after
    /// the sixth recessive bit. After the CRC the sender only sends recessive bits, so they get the frame all the
    /// same.
    fn sender_gone(&mut self, key: NodeKey, now: Duration) {
        let Phase::Frame(flight) = &mut self.phase else {
            return;
        };
        let before = flight.senders.len();
        flight.senders.retain(|sender| *sender != key);
        let field = flight.field_at(now, &self.config);
        let breaks_off = !matches!(field, Field::Ack | Field::Eof);
        if flight.senders.is_empty() && before > 0 && breaks_off {
            let seen = now + self.config.bit_rate.bits(ERROR_FLAG);
            flight.due = flight.due.min(seen);
            flight.step = Step::Fails(field);
        }
    }

    /// Wakes everyone who waits for a change of a controller.
    pub(crate) fn wake_all(&mut self) {
        for node in self.nodes.values_mut() {
            node.notify();
        }
    }

    pub(crate) fn inject(&mut self, fault: Fault) {
        self.injected.push_back(fault);
    }

    pub(crate) fn set_hook(&mut self, hook: Option<FaultHook>) {
        self.hook = hook;
    }

    pub(crate) fn log(&self) -> impl Iterator<Item = &LogEntry> {
        self.log.iter()
    }

    /// Nothing is on the wire and nothing waits for it. Frames of a node that stays off the bus don't count.
    pub(crate) fn is_quiet(&self) -> bool {
        let waiting = |node: &Controller| {
            node.pending() > 0
                && !node.cut
                && (node.error_state() != ErrorState::BusOff || node.returning.is_some())
        };
        matches!(self.phase, Phase::Idle(_)) && !self.nodes.values().any(waiting)
    }

    /// Wakes `waker` once, at `at`.
    pub(crate) fn set_alarm(&mut self, at: Duration, waker: &Waker) -> AlarmKey {
        let number = self.alarms_set;
        self.alarms_set += 1;
        let key = AlarmKey { at, number };
        self.alarms.insert(key, waker.clone());
        key
    }

    /// Changes whom an alarm wakes, if it didn't go off yet.
    pub(crate) fn set_waker(&mut self, key: AlarmKey, waker: &Waker) {
        if let Some(kept) = self.alarms.get_mut(&key) {
            kept.clone_from(waker);
        }
    }

    /// Takes an alarm back, if it didn't go off yet.
    pub(crate) fn clear_alarm(&mut self, key: AlarmKey) {
        self.alarms.remove(&key);
    }

    /// When [Self::process] has something to do next, `None` while nothing is going on.
    pub(crate) fn next_due(&self) -> Option<Duration> {
        let alarm = self.alarms.first_key_value().map(|(key, _)| key.at);
        self.wire_due().into_iter().chain(alarm).min()
    }

    fn wire_due(&self) -> Option<Duration> {
        match &self.phase {
            Phase::Frame(flight) => Some(flight.due),
            Phase::Recess(until) => Some(*until),
            Phase::Idle(since) => {
                let start = self.next_start(*since);
                let back = self.next_return().map(|(at, _)| at);
                start.into_iter().chain(back).min()
            }
        }
    }

    fn next_start(&self, idle: Duration) -> Option<Duration> {
        self.nodes.values().filter_map(|n| n.ready_at(idle)).min()
    }

    /// The bus-off node that is back first if the bus stays idle.
    fn next_return(&self) -> Option<(Duration, NodeKey)> {
        self.nodes
            .iter()
            .filter_map(|(key, node)| {
                let returning = node.returning?;
                let bits = returning.sequences * RECOVERY_SEQUENCE;
                Some((returning.since + self.config.bit_rate.bits(bits), *key))
            })
            .min()
    }

    /// Does what is due at `at`, the time [Self::next_due] named. Returns whether another task may wait for it: a
    /// change of a controller, an alarm, or a bus that is quiet now.
    pub(crate) fn process(&mut self, at: Duration) -> bool {
        let mut is_seen = false;
        while let Some(alarm) = self.alarms.first_entry()
            && alarm.key().at <= at
        {
            alarm.remove().wake();
            is_seen = true;
        }
        if is_seen {
            // the tasks they wake go before what is due on the wire at the same time
            return true;
        }
        let changes = self.changes();
        // a hook is code of the test, it may wake a task
        let has_hook = self.hook.is_some();
        match std::mem::replace(&mut self.phase, Phase::Idle(at)) {
            Phase::Frame(flight) => self.advance_frame(*flight),
            Phase::Recess(_) => self.end_recess(at),
            Phase::Idle(since) => {
                self.phase = Phase::Idle(since);
                match self.next_return() {
                    Some((back, key)) if back <= at => self.recover(key, at),
                    _ => self.start_frame(since, at),
                }
            }
        }
        has_hook || self.is_quiet() || self.changes() != changes
    }

    /// Changes of all controllers so far, wrapping.
    fn changes(&self) -> u64 {
        let changes = self.nodes.values().map(|node| node.changes);
        changes.fold(0, u64::wrapping_add)
    }

    fn recover(&mut self, key: NodeKey, at: Duration) {
        self.node(key).recovered(at);
        self.record(at, Event::Recovered(key));
    }

    /// The bus is idle from `at` on. What ended there counts as one sequence for nodes on their way back.
    fn end_recess(&mut self, at: Duration) {
        let mut back = Vec::new();
        for (key, node) in &mut self.nodes {
            if let Some(returning) = &mut node.returning {
                returning.sequences -= 1;
                returning.since = at;
                if returning.sequences == 0 {
                    back.push(*key);
                }
            }
        }
        for key in back {
            self.recover(key, at);
        }
    }

    /// Nodes with a frame to send all start at `at`; the lowest identifier stays.
    fn start_frame(&mut self, idle: Duration, at: Duration) {
        let sequence = self.config.bit_rate.bits(RECOVERY_SEQUENCE);
        for returning in self.nodes.values_mut().filter_map(|n| n.returning.as_mut()) {
            let passed = at.saturating_sub(returning.since).as_nanos() / sequence.as_nanos();
            // the node would be back already otherwise
            returning.sequences -= (passed as u32).min(returning.sequences - 1);
        }
        let mut senders = self.arbitrate(idle, at);
        let (gave_up, clash) = self.resolve_clash(&mut senders, at);
        let sending = |key: &NodeKey| senders.iter().any(|s| s.key == *key);
        let receivers = self
            .nodes
            .iter()
            .filter(|(key, _)| self.is_on_bus(**key) && !sending(key) && !gave_up.contains(key))
            .map(|(key, _)| *key)
            .collect();
        let Some(first) = senders.first() else {
            return;
        };
        let attempt = Attempt {
            number: self.attempts,
            frame: &first.frame,
            sender: first.key,
            retries: first.retries,
            at,
        };
        self.attempts += 1;
        let fault = match clash {
            Some(_) => None,
            None => self
                .injected
                .pop_front()
                .or_else(|| self.hook.as_mut()?(&attempt)),
        };
        let layout = first.layout.clone();
        let (step, bits) = match (clash, &fault) {
            (Some(bit), _) => (Step::Fails(layout.field_at(bit)), bit + 1),
            // in the first bit of the end of frame: the last one is Fault::LastEofBit
            (None, Some(Fault::Error(Field::Eof))) => {
                (Step::Fails(Field::Eof), layout.ack_delimiter_end() + 1)
            }
            (None, Some(Fault::Error(field))) => (Step::Fails(*field), layout.end_of(*field)),
            (None, _) => (Step::Ack, layout.end_of(Field::Ack)),
        };
        self.phase = Phase::Frame(Box::new(InFlight {
            due: at + layout.duration(bits, &self.config),
            frame: first.frame,
            layout,
            sender_passive: first.passive,
            started: at,
            first_sender: first.key,
            senders: senders.iter().map(|s| s.key).collect(),
            gave_up,
            receivers,
            fault,
            step,
        }));
    }

    /// The nodes that send from `at` on: those with the lowest identifier, more than one when they share it.
    fn arbitrate(&mut self, idle: Duration, at: Duration) -> Vec<Sender> {
        let mut offers = Vec::new();
        for (key, node) in &mut self.nodes {
            if node.ready_at(idle).is_none_or(|ready| ready > at) {
                continue;
            }
            let passive = node.error_state() == ErrorState::Passive;
            if let Some(mailbox) = node.offer(at) {
                offers.push((*key, mailbox.frame, passive, mailbox.retries));
            }
        }
        let arbitration = |frame: &Frame| frame.id().arbitration();
        let lowest = offers.iter().map(|(_, frame, ..)| arbitration(frame)).min();
        let mut senders = Vec::new();
        for (key, frame, passive, retries) in offers {
            if Some(arbitration(&frame)) == lowest {
                senders.push(Sender {
                    key,
                    frame,
                    layout: Layout::new(&frame, passive),
                    passive,
                    retries,
                });
            } else {
                self.node(key).lost_arbitration();
            }
        }
        senders
    }

    /// Nodes that share an identifier and send different bits after it: who sends the first recessive bit against a
    /// dominant one sees an error. An error active node destroys the frame with its error flag, at the bit returned.
    /// An error passive one can't, so it gives up and the others go on.
    fn resolve_clash(
        &mut self,
        senders: &mut Vec<Sender>,
        at: Duration,
    ) -> (Vec<NodeKey>, Option<u32>) {
        let mut gave_up = Vec::new();
        while let Some(clash) = Clash::first(senders) {
            let sees_error = |sender: &Sender| clash.recessive.contains(&sender.key);
            if senders.iter().any(|s| sees_error(s) && !s.passive) {
                return (gave_up, Some(clash.bit));
            }
            senders.retain(|sender| !sees_error(sender));
            for key in clash.recessive {
                self.send_failed(key, true, at);
                gave_up.push(key);
            }
        }
        (gave_up, None)
    }

    fn advance_frame(&mut self, mut flight: InFlight) {
        let at = flight.due;
        match flight.step {
            Step::Fails(field) => {
                self.fail_frame(&flight, field, None, ERROR_FLAG_ECHOED);
            }
            Step::Reported(node) => {
                self.fail_frame(&flight, Field::Crc, Some(node), ERROR_FLAG_ECHOED);
            }
            Step::Ack => {
                let faulty = match flight.fault {
                    Some(Fault::ReceiverError(node)) => Some(node),
                    _ => None,
                };
                let acknowledged = flight
                    .receivers
                    .iter()
                    .any(|key| Some(*key) != faulty && self.is_on_bus(*key));
                if !acknowledged {
                    self.fail_frame(&flight, Field::Ack, None, ERROR_FLAG);
                    return;
                }
                let reports = faulty.filter(|key| {
                    let node = self.nodes.get(key);
                    flight.receivers.contains(key)
                        && node.is_some_and(|n| n.error_state() == ErrorState::Active)
                });
                let (step, bits) = match reports {
                    Some(node) => (Step::Reported(node), flight.layout.ack_delimiter_end()),
                    None => (Step::End, flight.layout.end_of(Field::Eof)),
                };
                flight.step = step;
                flight.due = flight.started + flight.layout.duration(bits, &self.config);
                self.phase = Phase::Frame(Box::new(flight));
            }
            Step::End => {
                self.deliver(&flight);
                let repeated = matches!(flight.fault, Some(Fault::LastEofBit { .. }));
                if repeated {
                    self.record(at, Event::Error { field: Field::Eof });
                }
                for key in &flight.senders {
                    if repeated {
                        self.send_failed(*key, true, at);
                    } else {
                        self.node(*key).sent(flight.started);
                    }
                }
                let error = if repeated {
                    ERROR_FLAG_OVERLOAD + ERROR_DELIMITER
                } else {
                    0
                };
                self.recess(&flight, error);
            }
        }
    }

    fn is_on_bus(&self, key: NodeKey) -> bool {
        let node = self.nodes.get(&key);
        node.is_some_and(|node| !node.cut && node.error_state() != ErrorState::BusOff)
    }

    /// Hands a frame that got through to its receivers, the ones its fault names left out.
    fn deliver(&mut self, flight: &InFlight) {
        let sender = self.nodes.get(&flight.first_sender);
        let sender = sender.map_or(Duration::ZERO, |node| node.config.cable);
        let mut reached = false;
        for key in &flight.receivers {
            if !self.is_on_bus(*key) {
                continue;
            }
            let node = self.node(*key);
            let received = Received {
                frame: flight.frame,
                sender_passive: flight.sender_passive,
                at: flight.due,
                started: flight.started + sender.abs_diff(node.config.cable),
            };
            match &flight.fault {
                Some(Fault::ReceiverError(faulty)) if faulty == key => node.receive_failed(false),
                Some(Fault::LastEofBit { missed_by }) if missed_by.contains(key) => {
                    node.receive_failed(false);
                }
                Some(Fault::Overrun(full)) if full == key => {
                    node.overrun();
                    reached = true;
                }
                _ => {
                    node.receive(received);
                    reached = true;
                }
            }
        }
        if reached {
            let event = Event::Frame {
                frame: flight.frame,
                sender: flight.first_sender,
                sender_passive: flight.sender_passive,
            };
            self.record(flight.due, event);
        }
    }

    /// An error frame, `flag` bits of error flags and the delimiter, ends the frame for everyone.
    fn fail_frame(
        &mut self,
        flight: &InFlight,
        field: Field,
        reported_by: Option<NodeKey>,
        flag: u32,
    ) {
        self.record(flight.due, Event::Error { field });
        for key in &flight.senders {
            // a missing ACK doesn't take a lone node off the bus (ISO 11898-1, exception 1 of rule c)
            let passive = self.node(*key).error_state() == ErrorState::Passive;
            let counted = !(field == Field::Ack && passive);
            self.send_failed(*key, counted, flight.due);
        }
        for key in &flight.receivers {
            if self.is_on_bus(*key) {
                self.node(*key).receive_failed(reported_by == Some(*key));
            }
        }
        self.recess(flight, flag + ERROR_DELIMITER);
    }

    fn send_failed(&mut self, key: NodeKey, counted: bool, at: Duration) {
        if self.node(key).send_failed(counted, at) {
            self.record(at, Event::BusOff(key));
        }
    }

    /// `error` bits of error frame and the intermission follow the frame.
    fn recess(&mut self, flight: &InFlight, error: u32) {
        let rate = self.config.bit_rate;
        let until = flight.due + rate.bits(error + INTERMISSION);
        for key in flight.senders.iter().chain(&flight.gave_up) {
            if let Some(node) = self.nodes.get_mut(key)
                && node.error_state() == ErrorState::Passive
            {
                node.suspended_until = until + rate.bits(SUSPEND);
            }
        }
        self.phase = Phase::Recess(until);
    }

    fn record(&mut self, at: Duration, event: Event) {
        if self.log.len() >= self.config.log_len_max {
            self.log.pop_front();
        }
        self.log.push_back(LogEntry { at, event });
    }
}

impl InFlight {
    /// The field on the wire at `now`.
    fn field_at(&self, now: Duration, config: &BusConfig) -> Field {
        let passed = now.saturating_sub(self.started);
        [Field::Control, Field::Data, Field::Crc, Field::Ack]
            .into_iter()
            .find(|field| passed < self.layout.duration(self.layout.end_of(*field), config))
            .unwrap_or(Field::Eof)
    }
}

/// The first bit at which nodes that share an identifier differ
struct Clash {
    bit: u32,
    /// The nodes whose recessive bit is overwritten there
    recessive: Vec<NodeKey>,
}

impl Clash {
    fn first(senders: &[Sender]) -> Option<Self> {
        let (lead, others) = senders.split_first()?;
        let differences: Vec<_> = others
            .iter()
            .filter_map(|other| {
                let (bit, recessive) = other.layout.first_difference(&lead.layout)?;
                Some((bit, recessive, other.key))
            })
            .collect();
        let (bit, others_recessive, _) = *differences.iter().min_by_key(|(bit, ..)| *bit)?;
        let differing = || differences.iter().filter(|(at, ..)| *at == bit);
        let recessive = if others_recessive {
            differing().map(|(.., key)| *key).collect()
        } else {
            let dominant: Vec<NodeKey> = differing().map(|(.., key)| *key).collect();
            let keys = senders.iter().map(|s| s.key);
            keys.filter(|key| !dominant.contains(key)).collect()
        };
        Some(Self { bit, recessive })
    }
}
