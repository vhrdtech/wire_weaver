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
//!   that runs keeps it from one that starts, and of two alike the lower [HostId] keeps it. A host that starts takes
//!   another id before it does anything else ([HostPresence::move_due]). One that runs gives its id up only to a second
//!   such message within 3.5 periods, so a single stray or false one changes nothing.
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
use super::{Destination, Source, Transmit};
use crate::ChorusMessage;

/// The other hosts a host follows at most. One more still gets its due in a dispute, it is only not listed.
pub const HOSTS_MAX: usize = 8;

/// The least time between two announcements that answer other hosts.
const ANSWER_GAP: Micros<u64> = Micros::new(100_000);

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
    /// It was silent for 3.5 periods.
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
    /// The node id is another's: the owner takes another one
    contested: bool,
    /// Who takes the node id with a second message until then
    id_doubt: Option<(Rival, u64)>,
    /// Who takes the role of the allocator with a second announcement until then
    role_doubt: Option<(HostId, u64)>,
    role_lost: bool,
    others: [Option<OtherHost>; HOSTS_MAX],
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
            contested: false,
            id_doubt: None,
            role_doubt: None,
            role_lost: false,
            others: [None; HOSTS_MAX],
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
            self.speak_up(now.raw());
        }
    }

    /// Whether the host leads the bus's time now, for its announcement.
    pub fn set_time_leader(&mut self, now: DeviceMicros<u64>, leads: bool) {
        if self.time_leader != leads {
            self.time_leader = leads;
            self.speak_up(now.raw());
        }
    }

    /// The host is on node `own` from now on, a free id: what was said about the last one is settled.
    pub fn set_own(&mut self, now: DeviceMicros<u64>, own: NodeId) {
        self.own = own;
        self.stay();
        self.next_at = now.raw();
    }

    /// The host stays on its node id although another has it, because no other id is free.
    pub fn stay(&mut self) {
        self.contested = false;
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
        self.contested
    }

    /// The other hosts on the bus.
    pub fn hosts(&self) -> impl Iterator<Item = &OtherHost> {
        self.others.iter().flatten()
    }

    /// Whether the host has to take another node id now ([HostPresence::free_id], [HostPresence::set_own]), or
    /// [HostPresence::stay] without a free one.
    pub fn move_due(&self, now: DeviceMicros<u64>) -> bool {
        self.contested && (self.settled || now.raw() >= self.settles_at())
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
            ChorusMessage::Heartbeat(Heartbeat { uid_hash, .. }) if from == self.own => {
                self.contest(now.raw(), Rival::Board(*uid_hash), false);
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
            self.contest(now.raw(), Rival::Host(heard.host), keeps);
        }
        if heard.allocator && self.allocates {
            self.dispute_role(now.raw(), heard.host);
        }
        if heard.starting && self.settled {
            // it takes the roles nobody tells it about
            self.speak_up(now.raw());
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
        let free = self.others.iter_mut().find(|slot| slot.is_none())?;
        *free = Some(other);
        Some(HostEvent::Heard(other))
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

    /// `rival` sends from the host's node id, which the host `keeps` or not.
    fn contest(&mut self, now: u64, rival: Rival, keeps: bool) {
        if keeps {
            self.speak_up(now);
            return;
        }
        // one that starts has nothing to lose with its id
        if !self.settled || is_repeated(self.id_doubt, rival, now) {
            self.contested = true;
            return;
        }
        self.id_doubt = Some((rival, now + self.timeout()));
        self.speak_up(now);
    }

    /// `rival` hands out node ids as this host does.
    fn dispute_role(&mut self, now: u64, rival: HostId) {
        if self.host > rival {
            if is_repeated(self.role_doubt, rival, now) {
                self.role_lost = true;
                return;
            }
            self.role_doubt = Some((rival, now + self.timeout()));
        }
        self.speak_up(now);
    }

    /// The next announcement goes out as soon as the last one is not too recent.
    fn speak_up(&mut self, now: u64) {
        let soonest = self.sent_at.map_or(now, |sent| sent + ANSWER_GAP.get());
        self.next_at = self.next_at.min(soonest.max(now));
    }

    /// What changed by `now`, one event each call: `None` when nothing else did.
    pub fn poll(&mut self, now: DeviceMicros<u64>) -> Option<HostEvent> {
        let (now, timeout) = (now.raw(), self.timeout());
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
            self.speak_up(now);
            return Some(HostEvent::Allocates(false));
        }
        if !self.settled && !self.contested && now >= self.settles_at() {
            self.settled = true;
            self.next_at = now;
        }
        let takes_role = self.settled
            && self.announces
            && self.wants_allocator
            && !self.allocates
            && !self.contested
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
        self.next_at = now + self.half_periods(2);
        self.sent_at = Some(now);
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
        if self.role_lost || (self.contested && self.settled) {
            return DeviceMicros::from_raw(0);
        }
        let timeout = self.timeout();
        let mut next = self
            .hosts()
            .map(|other| other.heard_at.raw() + timeout + 1)
            .fold(u64::MAX, u64::min);
        if !self.settled {
            next = next.min(self.settles_at());
        }
        if self.speaks() {
            next = next.min(self.next_at);
        }
        DeviceMicros::from_raw(next)
    }

    fn speaks(&self) -> bool {
        self.announces && !self.contested
    }

    fn settles_at(&self) -> u64 {
        self.started_at + self.half_periods(3) + u64::from(self.host.0 >> 14)
    }

    /// Silence after which a host has left, as a node is offline: 3 periods and a half.
    fn timeout(&self) -> u64 {
        self.half_periods(2 * OFFLINE_AFTER + 1)
    }

    fn half_periods(&self, count: u64) -> u64 {
        count * u64::from(self.period.get()) * 500
    }
}

/// Whether `doubt` is about `rival` and still counts.
fn is_repeated<R: PartialEq + Copy>(doubt: Option<(R, u64)>, rival: R, now: u64) -> bool {
    doubt.is_some_and(|(doubted, until)| doubted == rival && now <= until)
}
