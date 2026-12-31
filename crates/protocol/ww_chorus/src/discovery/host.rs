//! A host on the bus (CBUS-27), sans-IO: it announces itself once a second as a node does, follows the other hosts, and
//! leaves its node id and the role of the allocator to a host that has them already.
//!
//! [HostPresence] is fed every Chorus message received ([HostPresence::handle]), polled for what changed
//! ([HostPresence::poll]) and for its announcement ([HostPresence::poll_transmit]), at [HostPresence::poll_at] at the
//! latest. Nodes don't use it.
//!
//! - **Starting:** a host listens for a heartbeat period and a half, and up to 262 ms more by its [HostId], before it
//!   takes a role. It says so in its announcement, and a host that is there answers. Of two hosts that start together
//!   the one with the lower [HostId] is done first and gets the roles.
//! - **Node id:** another host's announcement or a board's heartbeat from the host's own id. A board keeps it, a host
//!   that runs keeps it from one that starts, and of two alike the lower [HostId] keeps it. A host that starts sends
//!   nothing but its announcement until the id is its own ([HostPresence::may_send]): a host that has the id answers at
//!   once, so that takes about 100 ms. When it is another's, the new host asks who is there
//!   ([HostPresence::roll_call_due]) and takes a free id 100 ms later ([HostPresence::move_due]). One that runs gives its
//!   id up only to a second such message within 3.5 periods, so a single stray or false one changes nothing.
//! - **Allocator:** one host has the role. Another takes it when that host is silent for 3.5 periods. Two that have it
//!   both, after their halves of a bus were joined, settle it as the node id: the lower [HostId] keeps it.
//! - **Time leader:** told in the announcement alone. Who leads the time is the election's
//!   ([crate::time::TimeLeader]).

use wire_weaver::prelude::*;
use wire_weaver::shrink_wrap::un::{U2, U23};
use ww_chorus_api::{Heartbeat, HostHeartbeat, HostId, NodeId, UidHash, Uptime};
use ww_si::origins::DeviceMicros;
use ww_si::{Micros, Millis};

use super::roster::{OFFLINE_AFTER, Roster};
use super::{Destination, Doubt, Hearing, Source, Transmit};
use crate::ChorusMessage;

/// The node id a host starts on unless it is told another one: the highest of CAN. An allocator never gives it to a
/// board.
pub const DEFAULT_HOST_NODE: NodeId = NodeId(UNib32(63));

/// The other hosts a host follows at most. One more still gets its due in a dispute, it is only not listed. The one that
/// hands out the node ids is always listed.
pub const HOSTS_MAX: usize = 8;

/// The least time between two announcements that answer other hosts.
const ANSWER_GAP: Micros<u64> = Micros::new(100_000);

/// The least time between two announcements that tell another host that its node id is taken: that host waits for it.
const ID_ANSWER_GAP: Micros<u64> = Micros::new(10_000);

/// How long a starting host waits for such an answer to its first announcement from a node id.
const ID_ANSWER_WAIT: Micros<u64> = Micros::new(50_000);

/// How long a starting host collects who is there before it takes another node id: a node spreads its answer to a roll
/// call over 65 ms.
const ROLL_CALL_WAIT: Micros<u64> = Micros::new(100_000);

/// Another host on the bus, by its last announcement.
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub struct OtherHost {
    /// Its program.
    pub host: HostId,
    /// The node id it sends from.
    pub node: NodeId,
    /// It hands out the node ids.
    pub allocator: bool,
    /// It sends the bus's shared time.
    pub time_leader: bool,
    /// It has no role yet.
    pub starting: bool,
    /// When it was heard last.
    pub heard_at: DeviceMicros<u64>,
}

impl OtherHost {
    fn is_like(&self, other: &OtherHost) -> bool {
        OtherHost {
            heard_at: other.heard_at,
            ..*self
        } == *other
    }
}

/// What a [HostPresence] noticed.
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub enum HostEvent {
    /// Another host is on the bus.
    Heard(OtherHost),
    /// It has other roles or another node id than before.
    Changed(OtherHost),
    /// It was silent for 3.5 periods, or its place went to the host that hands out the node ids ([HOSTS_MAX]).
    Left(OtherHost),
    /// This host has the role of the allocator from now on, or not any more.
    Allocates(bool),
}

/// Who else sends from the host's node id.
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
enum Rival {
    Host(HostId),
    Board(UidHash),
}

/// A host's own announcement and the other hosts of its bus.
#[derive(Debug)]
pub struct HostPresence {
    host: HostId,
    own: NodeId,
    period: Millis<u16>,
    announces: bool,
    wants_allocator: bool,
    allocates: bool,
    time_leader: bool,
    /// Raw µs, as all times here
    started_at: u64,
    settled: bool,
    next_at: u64,
    sent_at: Option<u64>,
    /// The node id is another's since then: the owner takes another one
    contested: Option<u64>,
    /// While it starts: asked who is there, for a free id
    roll_called: bool,
    /// While it starts: its first announcement from the node id went out then
    announced_at: Option<u64>,
    /// While it starts: nobody answered that announcement
    id_checked: bool,
    /// Who takes the node id with a second message until then
    id_doubt: Option<Doubt<Rival, Uptime>>,
    /// Who takes the role of the allocator with a second announcement until then
    role_doubt: Option<Doubt<HostId, Uptime>>,
    role_lost: bool,
    others: [Option<OtherHost>; HOSTS_MAX],
    /// It lost its place among them
    displaced: Option<OtherHost>,
}

impl HostPresence {
    /// The presence of the program `host` (a random number) on node `own`, which starts at `now` and only listens until
    /// [HostPresence::set_announces]. `period` is the time between two announcements, the heartbeats' of the bus.
    pub fn new(now: DeviceMicros<u64>, host: HostId, own: NodeId, period: Millis<u16>) -> Self {
        // not at once: what the host has to ask first goes first, and hosts started together don't collide
        let spread = 1000 * (1 + u64::from(host.0 & 63));
        HostPresence {
            host,
            own,
            period,
            announces: false,
            wants_allocator: false,
            allocates: false,
            time_leader: false,
            started_at: now.raw(),
            settled: false,
            next_at: now.raw() + spread,
            sent_at: None,
            contested: None,
            roll_called: false,
            announced_at: None,
            id_checked: false,
            id_doubt: None,
            role_doubt: None,
            role_lost: false,
            others: [None; HOSTS_MAX],
            displaced: None,
        }
    }

    /// Whether the host announces itself. One that doesn't sends nothing, has no role, and leaves its node id to
    /// whoever else has it.
    pub fn set_announces(&mut self, announces: bool) {
        self.announces = announces;
        if !announces {
            self.allocates = false;
            self.role_lost = false;
        }
    }

    /// Whether the host is to hand out the node ids. It does once no other host does ([HostEvent::Allocates]); it
    /// stops at once.
    pub fn set_wants_allocator(&mut self, now: DeviceMicros<u64>, wants: bool) {
        self.wants_allocator = wants;
        if !wants && self.allocates {
            self.allocates = false;
            self.role_lost = false;
            self.speak_up(now.raw(), ANSWER_GAP);
        }
    }

    /// Whether the host leads the bus's time now, for its announcement.
    pub fn set_time_leader(&mut self, now: DeviceMicros<u64>, leads: bool) {
        if self.time_leader != leads {
            self.time_leader = leads;
            self.speak_up(now.raw(), ANSWER_GAP);
        }
    }

    /// The host is on node `own` from now on, a free id: what was said about the last one is settled.
    pub fn set_own(&mut self, now: DeviceMicros<u64>, own: NodeId) {
        self.own = own;
        self.stay();
        self.announced_at = None;
        self.id_checked = false;
        self.next_at = now.raw();
    }

    /// The host stays on its node id although another has it, because no other id is free.
    pub fn stay(&mut self) {
        self.contested = None;
        self.roll_called = false;
        self.id_doubt = None;
    }

    /// The node the host is on.
    pub const fn own(&self) -> NodeId {
        self.own
    }

    /// Whether the host hands out the node ids.
    pub const fn allocates(&self) -> bool {
        self.allocates
    }

    /// Whether the host still listens for others before it takes a role.
    pub const fn is_starting(&self) -> bool {
        !self.settled
    }

    /// Whether the host's node id is another's, so that it sends nothing until it has another one.
    pub const fn is_contested(&self) -> bool {
        self.contested.is_some()
    }

    /// Whether the host's node id is its own as far as it knows, so that it may send more than its announcement and its
    /// roll call. A host that doesn't announce itself gets no answer about its id: it may, until it hears another host on
    /// it.
    pub const fn may_send(&self) -> bool {
        self.contested.is_none() && (self.settled || !self.announces || self.id_checked)
    }

    /// Whether the host has to ask every node who it is now, once, because it needs a free node id before it listened
    /// long enough to know which one is.
    pub fn roll_call_due(&mut self) -> bool {
        let is_due = self.asks_for_ids();
        self.roll_called |= is_due;
        is_due
    }

    const fn asks_for_ids(&self) -> bool {
        self.contested.is_some() && self.announces && !self.settled && !self.roll_called
    }

    /// The other hosts on the bus.
    pub fn hosts(&self) -> impl Iterator<Item = &OtherHost> {
        self.others.iter().flatten()
    }

    /// Whether the host has to take another node id now ([HostPresence::free_id], [HostPresence::set_own]), or
    /// [HostPresence::stay] without a free one.
    pub fn move_due(&self, now: DeviceMicros<u64>) -> bool {
        self.moves_at().is_some_and(|at| now.raw() >= at)
    }

    /// When the host takes another node id: a starting one first has to know which are free.
    fn moves_at(&self) -> Option<u64> {
        let since = self.contested?;
        Some(if self.settled {
            since
        } else if self.announces {
            since + ROLL_CALL_WAIT.get()
        } else {
            self.settles_at().max(since)
        })
    }

    /// The highest node id that nobody was heard on, no board `is_given`
    /// ([IdAllocator::is_given](super::allocator::IdAllocator::is_given)) and no other host has.
    pub fn free_id<const N: usize>(
        &self,
        roster: &Roster<N>,
        is_given: impl Fn(NodeId) -> bool,
    ) -> Option<NodeId> {
        (1..N as u32).rev().map(|id| NodeId(UNib32(id))).find(|id| {
            *id != self.own
                && roster.get(*id).is_none()
                && !is_given(*id)
                && self.hosts().all(|other| other.node != *id)
        })
    }

    /// Takes a Chorus message received from `source`.
    pub fn handle(
        &mut self,
        now: DeviceMicros<u64>,
        source: Source,
        message: &ChorusMessage<'_>,
    ) -> Option<HostEvent> {
        let Source::Node(from) = source else {
            return None;
        };
        match message {
            ChorusMessage::Host(heard) => self.host_heard(now, from, heard),
            ChorusMessage::Heartbeat(Heartbeat {
                uid_hash, uptime, ..
            }) if from == self.own => {
                self.contest(now.raw(), Rival::Board(*uid_hash), *uptime, false);
                None
            }
            _ => None,
        }
    }

    fn host_heard(
        &mut self,
        now: DeviceMicros<u64>,
        from: NodeId,
        heard: &HostHeartbeat,
    ) -> Option<HostEvent> {
        if heard.host == self.host {
            return None;
        }
        if from == self.own {
            let keeps = self.keeps_from(heard);
            self.contest(now.raw(), Rival::Host(heard.host), heard.uptime, keeps);
        }
        if heard.allocator && self.allocates {
            self.dispute_role(now.raw(), heard.host, heard.uptime);
        }
        if heard.starting && self.settled {
            // it takes the roles nobody tells it about
            self.speak_up(now.raw(), ANSWER_GAP);
        }
        let other = OtherHost {
            host: heard.host,
            node: from,
            allocator: heard.allocator,
            time_leader: heard.time_leader,
            starting: heard.starting,
            heard_at: now,
        };
        let mut known = self.others.iter_mut().flatten();
        if let Some(known) = known.find(|known| known.host == other.host) {
            let same = known.is_like(&other);
            *known = other;
            return (!same).then_some(HostEvent::Changed(other));
        }
        let index = self.place_for(&other)?;
        self.displaced = self.others[index].replace(other);
        Some(HostEvent::Heard(other))
    }

    /// The place `other` gets: a free one, or for the host that hands out the node ids that of one that doesn't.
    fn place_for(&self, other: &OtherHost) -> Option<usize> {
        let mut places = self.others.iter();
        let free = places.position(Option::is_none);
        // the one displaced last is told first
        if free.is_some() || !other.allocator || self.displaced.is_some() {
            return free;
        }
        let has_no_role = |place: &Option<OtherHost>| place.is_some_and(|known| !known.allocator);
        self.others.iter().position(has_no_role)
    }

    /// Whether the node id stays with this host and not with the one that sent `heard` from it.
    fn keeps_from(&self, heard: &HostHeartbeat) -> bool {
        if !self.announces {
            return false;
        }
        match (self.settled, heard.starting) {
            (true, true) => true,
            (false, false) => false,
            _ => self.host < heard.host,
        }
    }

    /// `rival` sent from the host's node id, at `uptime` of its own; the host `keeps` the id or not.
    fn contest(&mut self, now: u64, rival: Rival, uptime: Uptime, keeps: bool) {
        if keeps {
            self.speak_up(now, ID_ANSWER_GAP);
            return;
        }
        // one that starts has nothing to lose with its id
        if !self.settled {
            self.contested.get_or_insert(now);
            return;
        }
        match Hearing::of(&self.id_doubt, &rival, &uptime, now) {
            Hearing::Copy => {}
            Hearing::Again => {
                self.contested.get_or_insert(now);
            }
            Hearing::First => {
                let until = now + self.timeout().get();
                self.id_doubt = Some(Doubt {
                    rival,
                    uptime,
                    until,
                });
                self.speak_up(now, ANSWER_GAP);
            }
        }
    }

    /// `rival` hands out node ids as this host does, by its announcement at `uptime` of its own.
    fn dispute_role(&mut self, now: u64, rival: HostId, uptime: Uptime) {
        if self.host > rival {
            match Hearing::of(&self.role_doubt, &rival, &uptime, now) {
                Hearing::Copy => return,
                Hearing::Again => {
                    self.role_lost = true;
                    return;
                }
                Hearing::First => {
                    let until = now + self.timeout().get();
                    self.role_doubt = Some(Doubt {
                        rival,
                        uptime,
                        until,
                    });
                }
            }
        }
        self.speak_up(now, ANSWER_GAP);
    }

    /// The next announcement goes out as soon as the last one is `gap` ago.
    fn speak_up(&mut self, now: u64, gap: Micros<u64>) {
        let soonest = self.sent_at.map_or(now, |sent| sent + gap.get());
        self.next_at = self.next_at.min(soonest.max(now));
    }

    /// What changed by `now`, one event each call: `None` when nothing else did.
    pub fn poll(&mut self, now: DeviceMicros<u64>) -> Option<HostEvent> {
        let (now, timeout) = (now.raw(), self.timeout().get());
        if let Some(displaced) = self.displaced.take() {
            return Some(HostEvent::Left(displaced));
        }
        let silent = |other: &OtherHost| now.saturating_sub(other.heard_at.raw()) > timeout;
        let gone = self
            .others
            .iter_mut()
            .find(|slot| slot.as_ref().is_some_and(silent))
            .and_then(Option::take);
        if let Some(gone) = gone {
            return Some(HostEvent::Left(gone));
        }
        if self.role_lost {
            self.role_lost = false;
            self.role_doubt = None;
            self.allocates = false;
            self.speak_up(now, ANSWER_GAP);
            return Some(HostEvent::Allocates(false));
        }
        if self.id_checked_at().is_some_and(|at| now >= at) {
            self.id_checked = true;
        }
        if !self.settled && self.contested.is_none() && now >= self.settles_at() {
            self.settled = true;
            self.next_at = now;
        }
        let takes_role = self.settled
            && self.announces
            && self.wants_allocator
            && !self.allocates
            && self.contested.is_none()
            && self.hosts().all(|other| !other.allocator);
        if takes_role {
            self.allocates = true;
            self.next_at = now;
            return Some(HostEvent::Allocates(true));
        }
        None
    }

    /// The announcement, written into `buf` (8 bytes hold it), or `None` until [HostPresence::poll_at].
    pub fn poll_transmit<'b>(
        &mut self,
        now: DeviceMicros<u64>,
        buf: &'b mut [u8],
    ) -> Option<Transmit<'b>> {
        let now = now.raw();
        if !self.speaks() || now < self.next_at {
            return None;
        }
        self.next_at = now + self.half_periods(2).get();
        self.sent_at = Some(now);
        self.announced_at.get_or_insert(now);
        let seconds = now.saturating_sub(self.started_at) / 1_000_000;
        let uptime = U23::new((seconds & 0x7f_ffff) as u32).expect("masked to 23 bits");
        let message = ChorusMessage::Host(HostHeartbeat {
            allocator: self.allocates,
            time_leader: self.time_leader,
            starting: !self.settled,
            reserved: U2::new(0).expect("0 has 2 bits"),
            uptime: Uptime::new(uptime),
            host: self.host,
        });
        Some(Transmit {
            source: Source::Node(self.own),
            destination: Destination::All,
            bytes: message.to_ww_bytes(buf).ok()?,
        })
    }

    /// When to call [HostPresence::move_due], [HostPresence::poll] and [HostPresence::poll_transmit] next, at the
    /// latest: time 0 (at once) while something is due.
    pub fn poll_at(&self) -> DeviceMicros<u64> {
        if self.role_lost || self.displaced.is_some() || self.asks_for_ids() {
            return DeviceMicros::from_raw(0);
        }
        let timeout = self.timeout().get();
        let mut next = self
            .hosts()
            .map(|other| other.heard_at.raw() + timeout + 1)
            .fold(u64::MAX, u64::min);
        if let Some(moves_at) = self.moves_at() {
            next = next.min(moves_at);
        } else if !self.settled {
            next = next.min(self.settles_at());
        }
        if let Some(checked_at) = self.id_checked_at() {
            next = next.min(checked_at);
        }
        if self.speaks() {
            next = next.min(self.next_at);
        }
        DeviceMicros::from_raw(next)
    }

    fn speaks(&self) -> bool {
        self.announces && self.contested.is_none()
    }

    /// When a starting host knows that nobody answers for its node id, `None` once it does or before it announced itself.
    fn id_checked_at(&self) -> Option<u64> {
        let waits = !self.settled && !self.id_checked && self.contested.is_none();
        self.announced_at
            .filter(|_| waits)
            .map(|announced| announced + ID_ANSWER_WAIT.get())
    }

    fn settles_at(&self) -> u64 {
        self.started_at + self.half_periods(3).get() + u64::from(self.host.0 >> 14)
    }

    /// Silence after which a host has left, as a node is offline: 3 periods and a half.
    fn timeout(&self) -> Micros<u64> {
        self.half_periods(2 * OFFLINE_AFTER + 1)
    }

    fn half_periods(&self, count: u64) -> Micros<u64> {
        Micros::new(count * u64::from(self.period.get()) * 500)
    }
}
