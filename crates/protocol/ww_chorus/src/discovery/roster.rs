//! The nodes a host (or a node with the allocator role) hears on its bus, sans-IO: who is online, since when, which
//! board each is, and two boards on one node id.
//!
//! [Roster] is fed every Chorus message received ([Roster::handle]), polled for nodes gone silent ([Roster::poll])
//! and for the node info reads it sends ([Roster::poll_transmit]), at [Roster::poll_at] at the latest.
//!
//! - **Online:** from a node's first heartbeat until it misses 3 ([OFFLINE_AFTER] periods).
//! - **Uptime:** the heartbeat's 23-bit uptime, unwrapped. A drop of less than half its range is a reboot.
//! - **Node info:** read from the node when it joins, reboots or tells another API hash, again with each heartbeat
//!   until it answers. [Roster::roll_call] asks every node at once.
//! - **Conflict:** two answers from one node id with other unique ids, the case heartbeats can't tell (equal
//!   hashes). [super::allocator::IdAllocator::resolve] moves one of the two boards, unless their ids are fixed.
//! - **Silent boards:** a board whose fixed id another board uses reports itself ([Roster::silent]). A person gives
//!   one of the two another id by its unique id ([request::set_node_id]).
//!
//! Requests number from [Roster::next_seq]: whoever shares the host's node id on the bus takes other numbers, and
//! two hosts with one node id start at random ([Roster::first_seq]).

use core::ops::Range;

use wire_weaver::prelude::*;
use ww_chorus_api::args::{IdConflictArgs, allocator};
use ww_chorus_api::{Heartbeat, NodeId, NodeInfo, UniqueId};
use ww_si::origins::DeviceMicros;
use ww_si::prefix::One;
use ww_si::units::Second;
use ww_si::{Micros, Millis};

use super::{ALLOCATOR_GID, Destination, Source, Transmit, request};
use crate::{ChorusMessage, ChorusTarget};

/// A node is offline after this many heartbeat periods without one, the half a period of slack added.
pub const OFFLINE_AFTER: u64 = 3;

/// The highest request id discovery takes before it starts again from 1: it stays two bytes on the wire.
const SEQ_MAX: u32 = 0x3fff;

/// The span of a heartbeat's uptime: it wraps after 2^23 s.
const UPTIME_SPAN: u64 = 1 << 23;

/// The silent boards a roster remembers. The report of one more is an event each time.
const SILENT_MAX: usize = 8;

/// A silent board is forgotten after this long without a report: 3 of the longest waits between two.
const SILENT_FOR: Micros<u64> = Micros::new(6_200_000);

/// Time since a node started, unwrapped.
pub type LongUptime = ww_si::Fixed<Second, One, u64>;

/// One node of a [Roster].
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub struct Member {
    /// Its node id.
    pub node: NodeId,
    /// Its last heartbeat.
    pub heartbeat: Heartbeat,
    /// When it was heard last.
    pub heard_at: DeviceMicros<u64>,
    /// Its uptime, unwrapped from the heartbeats.
    pub uptime: LongUptime,
    /// Whether it sent a heartbeat in the last 3 periods.
    pub online: bool,
    /// Its unique id, once it answered a node info read.
    pub unique_id: Option<UniqueId>,
}

/// A board that sends nothing under its fixed node id, because another board uses it.
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub struct SilentBoard {
    /// The board that is silent.
    pub unique_id: UniqueId,
    /// The node id both have.
    pub node: NodeId,
    /// The board that uses the id, once it answered a node info read.
    pub holder: Option<UniqueId>,
}

#[derive(Copy, Clone, Debug)]
struct Report {
    unique_id: UniqueId,
    node: NodeId,
    /// Raw µs of the last one
    heard_at: u64,
}

#[derive(Copy, Clone, Debug)]
struct Slot {
    member: Member,
    /// The request id of the last node info read to it, and when it was sent
    info_seq: Option<(UNib32, u64)>,
    info_due: bool,
    /// Whether it answered since it joined, rebooted or told another API hash
    answered: bool,
}

/// What a [Roster] noticed.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum RosterEvent<'m> {
    /// A node came online: its first heartbeat, its first after it was offline, or one with another unique-id hash
    /// (another board on that node id).
    Joined(NodeId),
    /// An online node's uptime started again.
    Rebooted(NodeId),
    /// A node missed 3 heartbeats.
    Offline(NodeId),
    /// A node answered a node info read.
    Info { node: NodeId, info: NodeInfo<'m> },
    /// Two boards answered as one node id: the one the roster knew first, then the other.
    Conflict {
        node: NodeId,
        unique_ids: [UniqueId; 2],
    },
    /// A board stays silent, because another one uses its fixed node id. Told once, as long as it repeats its report.
    Silent(SilentBoard),
}

/// The nodes of a bus by node id, `N - 1` the highest (64 on CAN). In a `static` on a node (`const fn new`).
pub struct Roster<const N: usize> {
    own: NodeId,
    period: Millis<u16>,
    slots: [Option<Slot>; N],
    reports: [Option<Report>; SILENT_MAX],
    seqs: Range<u32>,
    next_seq: u32,
    roll_call: Option<UNib32>,
    roll_call_due: bool,
    reads_info: bool,
}

impl Report {
    fn is_current(&self, now: u64) -> bool {
        now.saturating_sub(self.heard_at) <= SILENT_FOR.get()
    }
}

impl<const N: usize> Roster<N> {
    /// An empty roster of the node `own` (the host's node id), for nodes that send a heartbeat each `period`.
    pub const fn new(own: NodeId, period: Millis<u16>) -> Self {
        Roster {
            own,
            period,
            slots: [None; N],
            reports: [None; SILENT_MAX],
            seqs: 1..SEQ_MAX + 1,
            next_seq: 1,
            roll_call: None,
            roll_call_due: false,
            reads_info: true,
        }
    }

    /// A roster that sends nothing by itself: it follows heartbeats and takes the answers of a [Roster::roll_call],
    /// without reading the info of each node that joins. For a host only listening on a bus that isn't its own.
    pub const fn listen_only(mut self) -> Self {
        self.reads_info = false;
        self
    }

    /// A roster whose request ids ([Roster::next_seq]) start at a place given by `first`, any number, instead of at 1.
    /// A host passes a random one: another host with its node id, or its own program started again, would otherwise
    /// take the answers to the same ids for its own, those of an allocator and of a bit-rate switch too.
    pub const fn first_seq(mut self, first: u32) -> Self {
        self.next_seq = 1 + first % SEQ_MAX;
        self
    }

    /// The time between two heartbeats of a node, as [Roster::new] took it.
    pub const fn heartbeat_period(&self) -> Millis<u16> {
        self.period
    }

    /// The node it runs on.
    pub const fn own(&self) -> NodeId {
        self.own
    }

    /// The roster's node is `own` from now on: a board heard on that id before is forgotten.
    pub fn set_own(&mut self, own: NodeId) {
        self.own = own;
        if let Some(slot) = self.slots.get_mut(own.0.0 as usize) {
            *slot = None;
        }
    }

    /// The node `node`, online or not, if it was ever heard.
    pub fn get(&self, node: NodeId) -> Option<&Member> {
        self.slots
            .get(node.0.0 as usize)?
            .as_ref()
            .map(|slot| &slot.member)
    }

    /// Every node ever heard, by node id.
    pub fn members(&self) -> impl Iterator<Item = &Member> {
        self.slots.iter().flatten().map(|slot| &slot.member)
    }

    /// The nodes online now, by node id.
    pub fn online(&self) -> impl Iterator<Item = &Member> {
        self.members().filter(|member| member.online)
    }

    /// The boards that are silent now, because another one uses their fixed node id.
    pub fn silent(&self, now: DeviceMicros<u64>) -> impl Iterator<Item = SilentBoard> + '_ {
        let current = self.reports.iter().flatten();
        current
            .filter(move |report| report.is_current(now.raw()))
            .map(|report| self.silent_board(report.unique_id, report.node))
    }

    fn silent_board(&self, unique_id: UniqueId, node: NodeId) -> SilentBoard {
        let holder = self.get(node).and_then(|member| member.unique_id);
        SilentBoard {
            unique_id,
            node,
            holder,
        }
    }

    /// The next request id of discovery's own requests: the roster's node info reads, the allocator's answers and
    /// a bit-rate switch.
    pub fn next_seq(&mut self) -> UNib32 {
        let seq = self.next_seq;
        self.next_seq = seq + 1;
        if self.next_seq >= self.seqs.end {
            self.next_seq = self.seqs.start;
        }
        UNib32(seq)
    }

    /// Takes the request ids ([Roster::next_seq]) of `seqs` from now on, which has at least one, from a place given by
    /// `first`, any number: for a host that shares its node id with other programs, each with ids of its own.
    pub const fn set_seqs(&mut self, seqs: Range<u32>, first: u32) {
        assert!(seqs.start < seqs.end, "a roster needs request ids");
        self.next_seq = seqs.start + first % (seqs.end - seqs.start);
        self.seqs = seqs;
    }

    /// Whether the roster reads the node info of each node that joins ([Roster::listen_only]). Turned on, it also
    /// reads those of the nodes online that told none yet.
    pub fn set_reads_info(&mut self, reads_info: bool) {
        if reads_info && !self.reads_info {
            for slot in self.slots.iter_mut().flatten() {
                slot.info_due |= slot.member.online && slot.member.unique_id.is_none();
            }
        }
        self.reads_info = reads_info;
    }

    /// The board that has the node id `node` told another program on this host its unique id. Taken when its hash is
    /// the one in the node's heartbeats: `false` otherwise, or when the node isn't online.
    pub fn told(&mut self, node: NodeId, unique_id: UniqueId) -> bool {
        let slot = self.slots.get_mut(node.0.0 as usize);
        let Some(slot) = slot.and_then(Option::as_mut) else {
            return false;
        };
        let member = &mut slot.member;
        if !member.online || member.heartbeat.uid_hash != unique_id.hash() {
            return false;
        }
        member.unique_id = Some(unique_id);
        slot.info_due = false;
        true
    }

    /// Asks every node for its node info in one request, with the next [Roster::poll_transmit].
    pub fn roll_call(&mut self) {
        self.roll_call_due = true;
    }

    /// Reads the node info of `node` alone with the next [Roster::poll_transmit], also on a [Roster::listen_only]
    /// roster: `false` when `node` isn't online.
    pub fn read_info(&mut self, node: NodeId) -> bool {
        let Some(slot) = self
            .slots
            .get_mut(node.0.0 as usize)
            .and_then(Option::as_mut)
            .filter(|slot| slot.member.online)
        else {
            return false;
        };
        slot.info_due = true;
        true
    }

    /// Takes a Chorus message received from `source`; `None` from one the roster doesn't follow.
    pub fn handle<'m>(
        &mut self,
        now: DeviceMicros<u64>,
        source: Source,
        message: &ChorusMessage<'m>,
    ) -> Option<RosterEvent<'m>> {
        let Source::Node(node) = source else {
            return self.reported(now.raw(), message);
        };
        match message {
            ChorusMessage::Heartbeat(heartbeat) => self.heard(now.raw(), node, heartbeat),
            ChorusMessage::Value { seq, data } => self.answered(node, *seq, data.0),
            _ => None,
        }
    }

    /// Takes the report of a silent board.
    fn reported(&mut self, now: u64, message: &ChorusMessage<'_>) -> Option<RosterEvent<'static>> {
        let ChorusMessage::Call {
            target: ChorusTarget::Item { trait_gid, item },
            args,
            ..
        } = message
        else {
            return None;
        };
        if *trait_gid != ALLOCATOR_GID || item.get().0 != allocator::ID_CONFLICT {
            return None;
        }
        let IdConflictArgs { unique_id, node } = IdConflictArgs::from_ww_bytes(args.0).ok()?;
        let report = Report {
            unique_id,
            node,
            heard_at: now,
        };
        let known = self
            .reports
            .iter_mut()
            .flatten()
            .find(|known| known.unique_id == unique_id && known.node == node);
        if let Some(known) = known {
            let current = known.is_current(now);
            *known = report;
            if current {
                return None;
            }
        } else if let Some(free) = self
            .reports
            .iter_mut()
            .find(|slot| slot.is_none_or(|known| !known.is_current(now)))
        {
            *free = Some(report);
        }
        Some(RosterEvent::Silent(self.silent_board(unique_id, node)))
    }

    fn heard(
        &mut self,
        now: u64,
        node: NodeId,
        heartbeat: &Heartbeat,
    ) -> Option<RosterEvent<'static>> {
        let index = node.0.0 as usize;
        if index == 0 || index >= N || node == self.own {
            return None;
        }
        let period = self.period().get();
        let raw = u64::from(heartbeat.uptime.get().value());
        let fresh = Member {
            node,
            heartbeat: *heartbeat,
            heard_at: DeviceMicros::from_raw(now),
            uptime: LongUptime::new(raw),
            online: true,
            unique_id: None,
        };
        let slot = &mut self.slots[index];
        let Some(slot) = slot else {
            *slot = Some(Slot {
                member: fresh,
                info_seq: None,
                info_due: self.reads_info,
                answered: false,
            });
            return Some(RosterEvent::Joined(node));
        };
        let member = &mut slot.member;
        if !member.online || member.heartbeat.uid_hash != heartbeat.uid_hash {
            *slot = Slot {
                member: fresh,
                info_seq: None,
                info_due: self.reads_info,
                answered: false,
            };
            return Some(RosterEvent::Joined(node));
        }
        let last = u64::from(member.heartbeat.uptime.get().value());
        let api_changed = member.heartbeat.api_hash != heartbeat.api_hash;
        member.heartbeat = *heartbeat;
        member.heard_at = DeviceMicros::from_raw(now);
        let rebooted = if raw >= last {
            member.uptime = LongUptime::new(member.uptime.get() + (raw - last));
            false
        } else if last - raw > UPTIME_SPAN / 2 {
            member.uptime = LongUptime::new(member.uptime.get() + raw + UPTIME_SPAN - last);
            false
        } else {
            member.uptime = LongUptime::new(raw);
            true
        };
        if rebooted || api_changed {
            slot.answered = false;
        }
        let unanswered = !slot.answered
            && slot
                .info_seq
                .is_none_or(|(_, sent_at)| now.saturating_sub(sent_at) >= period);
        if self.reads_info && (rebooted || api_changed || unanswered) {
            slot.info_due = true;
        }
        rebooted.then_some(RosterEvent::Rebooted(node))
    }

    fn answered<'m>(
        &mut self,
        node: NodeId,
        seq: UNib32,
        data: &'m [u8],
    ) -> Option<RosterEvent<'m>> {
        let roll_call = self.roll_call;
        let slot = self.slots.get_mut(node.0.0 as usize)?.as_mut()?;
        let asked = slot.info_seq.is_some_and(|(info_seq, _)| info_seq == seq);
        if !asked && roll_call != Some(seq) {
            return None;
        }
        let info = NodeInfo::from_ww_bytes(data).ok()?;
        slot.answered = true;
        match slot.member.unique_id {
            Some(known) if known != info.unique_id => Some(RosterEvent::Conflict {
                node,
                unique_ids: [known, info.unique_id],
            }),
            _ => {
                slot.member.unique_id = Some(info.unique_id);
                // it answers under a node id, so it is silent no more
                for report in &mut self.reports {
                    if report.is_some_and(|report| report.unique_id == info.unique_id) {
                        *report = None;
                    }
                }
                Some(RosterEvent::Info { node, info })
            }
        }
    }

    /// Marks the nodes silent for 3 periods offline, one each call: `None` when no other is.
    pub fn poll(&mut self, now: DeviceMicros<u64>) -> Option<RosterEvent<'static>> {
        let timeout = self.timeout().get();
        let slot = self.slots.iter_mut().flatten().find(|slot| {
            slot.member.online && now.raw().saturating_sub(slot.member.heard_at.raw()) > timeout
        })?;
        slot.member.online = false;
        slot.info_due = false;
        Some(RosterEvent::Offline(slot.member.node))
    }

    /// The next node info read to send, written into `buf`, or `None` until [Roster::poll_at].
    pub fn poll_transmit<'b>(
        &mut self,
        now: DeviceMicros<u64>,
        buf: &'b mut [u8],
    ) -> Option<Transmit<'b>> {
        let source = Source::Node(self.own);
        if self.roll_call_due {
            self.roll_call_due = false;
            let seq = self.next_seq();
            self.roll_call = Some(seq);
            return Some(Transmit {
                source,
                destination: Destination::All,
                bytes: request::read_info(seq, buf)?,
            });
        }
        let index = self.slots.iter().position(|slot| {
            slot.as_ref()
                .is_some_and(|slot| slot.info_due && slot.member.online)
        })?;
        let seq = self.next_seq();
        let slot = self.slots[index].as_mut().expect("found above");
        slot.info_due = false;
        slot.info_seq = Some((seq, now.raw()));
        Some(Transmit {
            source,
            destination: Destination::Node(slot.member.node),
            bytes: request::read_info(seq, buf)?,
        })
    }

    /// When to call [Roster::poll] and [Roster::poll_transmit] next, at the latest: time 0 (at once) while a
    /// read waits to be sent.
    pub fn poll_at(&self) -> DeviceMicros<u64> {
        let due = self.roll_call_due
            || self
                .slots
                .iter()
                .flatten()
                .any(|slot| slot.info_due && slot.member.online);
        if due {
            return DeviceMicros::from_raw(0);
        }
        let timeout = self.timeout().get();
        let next = self
            .online()
            .map(|member| member.heard_at.raw() + timeout + 1)
            .min()
            .unwrap_or(u64::MAX);
        DeviceMicros::from_raw(next)
    }

    fn period(&self) -> Micros<u64> {
        Micros::new(u64::from(self.period.get()) * 1000)
    }

    /// Silence after which a node is offline: 3 periods and a half.
    fn timeout(&self) -> Micros<u64> {
        let period = self.period().get();
        Micros::new(period * OFFLINE_AFTER + period / 2)
    }
}
