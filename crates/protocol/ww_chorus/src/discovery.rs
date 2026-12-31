//! A node's side of discovery (CBUS-2), sans-IO: its heartbeat, its node id by plug-and-play, its configuration by
//! unique id, its answer to a roll call, and its half of conflict detection.
//!
//! [NodeDiscovery] is fed the Chorus messages the node receives ([NodeDiscovery::receive]), asked for the steps of a
//! bit-rate switch that are due ([NodeDiscovery::due]), and polled for what to send ([NodeDiscovery::poll_transmit]) and
//! when to poll again ([NodeDiscovery::poll_at]). It reads messages with the node's own reader, so it never decodes
//! a whole [ChorusMessage](crate::ChorusMessage). It knows no medium:
//! the caller maps [Source] and [Destination] onto addresses (on CAN: the node id, an anonymous pseudo-id from the
//! random bits of [PseudoId], All and the allocator address) and acts on each [Event] (the link's own id, the bit
//! rates, what to keep over reboots).
//!
//! - **Heartbeat:** with a node id, one every [NodeConfig::heartbeat_period] to All; none without.
//! - **Allocation:** without a node id, [Allocator::allocate](ww_chorus_api::Allocator) from an anonymous source to
//!   the allocator, again after a random 1 to 2.05 s until the allocator's [BusNode::set_node_id](ww_chorus_api::BusNode)
//!   to All names this node's unique id.
//! - **Fixed or movable id:** an id a person set is fixed, one the allocator gave may move ([IdOrigin]), and
//!   [IdPolicy] overrides either.
//! - **Listening first:** a node takes a fixed id only after it heard nobody use it for a heartbeat period and a half,
//!   and sends nothing until then. The lower its unique-id hash, the sooner it is done, so of two boards that start
//!   together the lower hash gets the id. A node with a movable id uses it at once.
//! - **Conflict:** a heartbeat from this node's own id, of another board. A fixed id beats a movable one. Of two alike,
//!   the one that listens gives way to the one there; when both use the id, the lower unique-id hash keeps it and
//!   sends a heartbeat at once. A node gives way only to the second heartbeat of the other board within 3.5 periods:
//!   after the first it sends one of its own at once, or listens on, and a single stray or false one changes nothing,
//!   however many buses bring a copy of it.
//!   The node counts what it hears from its own id ([NodeDiscovery::own_id_heard]) and reports it
//!   ([Event::OwnIdHeard]). A node with a movable id drops it and asks the allocator for a new one. A node with a
//!   fixed id falls silent: it sends only [Allocator::id_conflict](ww_chorus_api::Allocator) from an anonymous source
//!   until a person gives it an id, and [NodeDiscovery::conflict] says so for a fault lamp. Two boards with one hash
//!   that use the id already look to each other like their own frames; the host catches them in a roll call. Two boards
//!   with one id on different buses, neither on both, never hear each other, and a node on both buses (TR-49) reports
//!   nothing: give ids for all buses together.
//! - **Roll call:** a node with a node id answers [BusNode::info](ww_chorus_api::BusNode) after a random wait of up to
//!   65 ms, so that two boards on one node id don't answer at once.
//! - **Configuration by unique id:** `set_node_id` and `set_bit_rate` to All are taken by the node they name, with
//!   or without a node id. New bit rates are on trial: after [SWITCH_TRIAL] without a `keep_bit_rate`, and after a
//!   restart, the node is back at the old ones, so a wrong bit rate cuts no node off for good.
//! - **Bit-rate switch of the whole bus:** `switch_bit_rate` in a timed request stages it and changes nothing. A node
//!   that got a commit too (`switch_step`) switches at that time, on trial: it returns to its old bit rates after
//!   [SWITCH_TRIAL] unless it is told to keep the new ones, so a node that switched alone comes back by itself.
//!
//! The host's side, also sans-IO: [roster::Roster] follows the nodes, [allocator::IdAllocator] serves the allocator
//! role, [host::HostPresence] announces the host and leaves its node id and roles to another host that has them,
//! [bit_rate::BitRateSwitch] changes the bit rate of the whole bus, [request] writes the other requests.
//!
//! Who may re-address a node, or give it alone another bit rate: any sender with a node id that waits for the reply,
//! and nobody while the node is locked (`NodeDiscovery::with_lock`, feature `lock`). The allocator's answer to a node
//! that asked for an id is taken either way. What stays open is listed in `docs/transport/can.md`.

use core::marker::PhantomData;

use wire_weaver::prelude::*;
use wire_weaver::shrink_wrap::un::U23;
use wire_weaver::shrink_wrap::{BufReader, Error as WireError};
use ww_chorus_api::args::{
    AllocateArgs, IdConflictArgs, SetBitRateArgs, SetNodeIdArgs, SwitchBitRateArgs, SwitchStepArgs,
    allocator as allocator_items, bus_node,
};
use ww_chorus_api::{
    ApiHashBits, BusBitRates, Health, Heartbeat, IdOrigin, KEEP_WAIT, Membership, Mode, NodeId,
    NodeInfo, SWITCH_TRIAL, SwitchStep, UidHash, UniqueId, Uptime,
};
use ww_client_server::held::SharedTime;
use ww_client_server::util::ErrorBytes;
use ww_client_server::{ErrorKindDiscriminants, err_seq};
use ww_si::origins::{DeviceMicros, UnixMicros};
use ww_si::prefix::One;
use ww_si::units::Frame;
use ww_si::{Fixed, Micros, Millis};
use ww_version::{ApiHash, GlobalTypeId, Version, WireVersion};

use crate::wire::{self, Claim, Refusal, kind};

pub mod allocator;
pub mod bit_rate;
pub mod host;
pub mod request;
pub mod roster;

/// [ww_chorus_api::BusNode]'s id in the `ww_global` ledger.
pub const BUS_NODE_GID: GlobalTypeId = match ww_chorus_api::BUS_NODE_COMPACT_GID {
    Some(version) => version.gid,
    None => panic!("BusNode has an id in the ww_global ledger"),
};

/// [ww_chorus_api::Allocator]'s id in the `ww_global` ledger.
pub const ALLOCATOR_GID: GlobalTypeId = match ww_chorus_api::ALLOCATOR_COMPACT_GID {
    Some(version) => version.gid,
    None => panic!("Allocator has an id in the ww_global ledger"),
};

/// The first wait before asking the allocator again, the random part of it added.
const ALLOCATE_RETRY: Micros<u64> = Micros::new(1_000_000);

/// The random part of that wait, in µs: up to 1.05 s, a mask rather than a division.
const RETRY_JITTER_MASK: u32 = 0xf_ffff;

/// The random wait before a node answers a roll call, in µs: up to 65 ms, a mask rather than a division. Two boards on
/// one node id answer at other times, so the requester gets both answers whole rather than their frames interleaved
/// from one source (on CAN the link takes them for repeats and gaps).
const INFO_JITTER_MASK: u32 = 0xffff;

/// A node gives up its id only to a second heartbeat of the same other board within this many half heartbeat periods of
/// the first: 3.5 periods, after which a silent node counts as offline.
const DOUBT_HALF_PERIODS: u64 = 2 * roster::OFFLINE_AFTER + 1;

/// The replies a node holds before it sends them; one more is dropped and its requester asks again.
const REPLIES_MAX: usize = 4;

/// Random bits a node without a node id sends from. A medium keeps those it has room for: CAN the low 5, the
/// anonymous pseudo-ids 0x60..=0x7F (`ww_link::can::AnonymousId::from_bits`).
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub struct PseudoId(pub u32);

/// Who sent a message, or who sends one.
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub enum Source {
    /// A node with a node id.
    Node(NodeId),
    /// A node without one, from a pseudo-id.
    Anonymous(PseudoId),
}

/// Where a message goes.
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub enum Destination {
    /// Every node.
    All,
    /// The allocator role.
    Allocator,
    /// One node.
    Node(NodeId),
}

/// One message to send: from where, to where, its bytes.
#[derive(Debug, PartialEq, Eq)]
pub struct Transmit<'b> {
    pub source: Source,
    pub destination: Destination,
    pub bytes: &'b [u8],
}

/// A node id with who gave it, as a node keeps it over reboots.
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub struct KeptId {
    pub node: NodeId,
    pub origin: IdOrigin,
}

impl KeptId {
    /// An id a person set, or one built into the firmware.
    pub const fn set(node: NodeId) -> Self {
        KeptId {
            node,
            origin: IdOrigin::Set,
        }
    }

    /// An id the allocator gave.
    pub const fn allocated(node: NodeId) -> Self {
        KeptId {
            node,
            origin: IdOrigin::Allocated,
        }
    }
}

/// Whether a node's id is fixed, a setting of the node.
#[derive(Copy, Clone, Debug, Default, PartialEq, Eq)]
pub enum IdPolicy {
    /// By who gave it: fixed when a person set it, movable when the allocator gave it.
    #[default]
    ByOrigin,
    /// Fixed, also when the allocator gave it.
    Fixed,
    /// Movable, also when a person set it.
    Movable,
}

/// What a node is told to do by discovery.
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub enum Event {
    /// The node's id changed: keep it over reboots. `None`: the node lost its movable id in a conflict and sends
    /// anonymously until the allocator gives it another. The link's own id follows [NodeDiscovery::source] and
    /// [NodeDiscovery::node]: a fixed id is used only after listening.
    NodeId(Option<KeptId>),
    /// Another board uses the node's fixed id: the node is silent until a person gives it one. Show it on the fault
    /// lamp ([NodeDiscovery::conflict]), and leave the id kept over reboots.
    IdConflict(NodeId),
    /// Another board sent a heartbeat from the node's own id, which the node keeps, at least until a second one: for a
    /// counter or a log. [NodeDiscovery::own_id_heard] counts them.
    OwnIdHeard(NodeId),
    /// Take these bit rates, unless the node is at them already, and keep them over reboots: at the end of a trial,
    /// alone ([ww_chorus_api::BusNode::keep_bit_rate]) or with the whole bus.
    SetBitRate(BusBitRates),
    /// Take these bit rates on trial, alone ([ww_chorus_api::BusNode::set_bit_rate]) or with the whole bus: don't keep
    /// them over reboots.
    TryBitRate(BusBitRates),
    /// The trial failed: take back the bit rates kept over reboots.
    ReturnBitRate,
}

/// What a node tells about itself, fixed for a firmware image.
#[derive(Copy, Clone, Debug)]
pub struct NodeConfig<'a> {
    /// The node's own id.
    pub unique_id: UniqueId,
    /// The node's full API hash without doc strings.
    pub api_hash: &'a [u8],
    /// The wire version of the bus API the node was built for.
    pub bus_wire: WireVersion,
    /// The node's firmware version.
    pub firmware: Version<'a>,
    /// The groups the node is a member of.
    pub groups: &'a [Membership],
    /// The board's serial number, the same text as in its USB descriptor. `None` when it has none.
    pub serial: Option<&'a str>,
    /// The highest node id of the medium (63 on CAN): `set_node_id` with a higher one is refused.
    pub max_node_id: NodeId,
    /// Whether the node's id is fixed, by who gave it if no setting says otherwise.
    pub id_policy: IdPolicy,
    /// Time between heartbeats, 1 s by default.
    pub heartbeat_period: Millis<u16>,
    /// Whether the node's controller can run at these bit rates: a request for others is refused, so the node stays
    /// on the bus and a host sees it before the whole bus switches. A node on several redundant buses (TR-49) says yes
    /// only when each of its controllers can: all buses run at one bit rate, and each [Event] with one is for all of them.
    pub can_run_at: fn(BusBitRates) -> bool,
}

/// The kind of [ww_client_server::ErrorKind::UserStr] with this text, as the derived codec writes it.
const NODE_ID_OUT_OF_RANGE: &[u8] = b"\x0dnode id out of range\x4a";
/// As [NODE_ID_OUT_OF_RANGE].
const NODE_ID_FIXED: &[u8] = b"\x0dnode id is fixed\x0a";
/// As [NODE_ID_OUT_OF_RANGE].
const BIT_RATE_NOT_SUPPORTED: &[u8] = b"\x0dbit rate not supported\x6a";
/// As [NODE_ID_OUT_OF_RANGE].
const NO_SUCH_SWITCH: &[u8] = b"\x0dno such bit-rate switch\x7a";
/// As [NODE_ID_OUT_OF_RANGE].
const SWITCH_RUNS: &[u8] = b"\x0danother bit-rate switch runs\x4b";

/// The longest a board listens before it takes a fixed node id, on a bus whose boards send a heartbeat each `period`: a
/// period and a half, and up to 262 ms by the hash of its unique id.
pub fn listen_max(period: Millis<u16>) -> Micros<u64> {
    listening(period, UidHash(u16::MAX))
}

fn listening(period: Millis<u16>, uid_hash: UidHash) -> Micros<u64> {
    Micros::new(u64::from(period.get()) * 1500 + u64::from(uid_hash.0) * 4)
}

/// [SWITCH_TRIAL] in µs.
const TRIAL: u64 = SWITCH_TRIAL.get() as u64 * 1000;

/// [KEEP_WAIT] in µs.
const KEEP_FROM: u64 = KEEP_WAIT.get() as u64 * 1000;

#[derive(Copy, Clone, Debug)]
enum ReplyKind {
    Info,
    Done,
    NodeIdOutOfRange,
    NodeIdFixed,
    BitRateNotSupported,
    NoSuchSwitch,
    SwitchRuns,
    #[cfg(feature = "lock")]
    Locked,
    ArgsDesFailed,
    Refused(Refusal),
}

#[derive(Copy, Clone, Debug)]
struct Reply {
    /// Raw µs since boot when it goes out
    at: u64,
    to: NodeId,
    seq: u32,
    kind: ReplyKind,
}

/// Who claims what its owner has, by a message sent at `uptime` of the sender.
#[derive(Copy, Clone, Debug)]
struct Doubt<R, U> {
    rival: R,
    uptime: U,
    /// Raw µs since boot
    until: u64,
}

/// What a message that claims an id or a role is next to the [Doubt] of its owner.
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
enum Hearing {
    /// The first of its sender, or the one before is too long ago
    First,
    /// The same message again, from another bus of the owner (TR-49)
    Copy,
    /// A later one of the same sender: the owner gives way
    Again,
}

impl Hearing {
    /// Of a message of `rival`, heard at `now`. Its `uptime` in seconds tells a later one from a copy: a second message
    /// within the same second is taken for a copy, and the one after it decides.
    fn of<R: PartialEq, U: PartialEq>(
        doubt: &Option<Doubt<R, U>>,
        rival: &R,
        uptime: &U,
        now: u64,
    ) -> Self {
        match doubt {
            Some(doubt) if doubt.rival == *rival && now <= doubt.until => {
                if doubt.uptime == *uptime {
                    Hearing::Copy
                } else {
                    Hearing::Again
                }
            }
            _ => Hearing::First,
        }
    }
}

/// Where a node stands with its id.
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
enum Id {
    /// None: the allocator is asked
    Wanted,
    /// Fixed, and not used yet: the node listens whether another board has it
    Listening(NodeId),
    Used(NodeId),
    /// Fixed, and another board uses it
    Conflict(NodeId),
}

/// Where a node stands in a bit-rate switch: of the whole bus, which its shared time `t` names, or alone.
#[derive(Copy, Clone, Debug)]
enum Switch {
    Idle,
    /// Forgotten at `t` unless committed
    Staged {
        t: UnixMicros<u64>,
        rates: BusBitRates,
        committed: bool,
    },
    /// At the new bit rates until `until`, raw µs since boot
    Trial {
        t: UnixMicros<u64>,
        rates: BusBitRates,
        until: u64,
    },
    /// Kept: a repeated keep, whose first answer was lost, gets the same answer
    Kept {
        t: UnixMicros<u64>,
    },
    /// Alone at these bit rates until `until`, raw µs since boot
    TrialAlone {
        rates: BusBitRates,
        until: u64,
    },
    /// As [Switch::Kept]
    KeptAlone {
        rates: BusBitRates,
    },
}

/// What [NodeDiscovery::receive] made of a message.
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub enum Taken {
    /// Not one of discovery's: the node's own roles get it.
    NotMine,
    /// Discovery's, with what the node is told to do.
    Mine(Option<Event>),
}

/// What a node can be told, chosen at build time: a node without a part of it has no code for that part.
pub trait NodeKind {
    /// Its node id can be fixed: then it listens before it takes the id, and falls silent in a conflict.
    const CAN_BE_FIXED: bool;
    /// It takes other bit rates than the one it runs at.
    const TAKES_BIT_RATES: bool;
}

/// A node that can be told everything, see [NodeDiscovery::new].
pub enum AnyNode {}

impl NodeKind for AnyNode {
    const CAN_BE_FIXED: bool = true;
    const TAKES_BIT_RATES: bool = true;
}

/// A node that keeps nothing over a restart, such as a bootloader, see [NodeDiscovery::movable].
pub enum MovableNode {}

impl NodeKind for MovableNode {
    const CAN_BE_FIXED: bool = false;
    const TAKES_BIT_RATES: bool = false;
}

/// A node's side of discovery, in a `static` (`const fn new`).
pub struct NodeDiscovery<'a, K = AnyNode> {
    kind: PhantomData<K>,
    config: NodeConfig<'a>,
    uid_hash: UidHash,
    id: Id,
    origin: IdOrigin,
    preferred: Option<NodeId>,
    pseudo: PseudoId,
    rng: u32,
    health: Health,
    mode: Mode,
    /// Raw µs since boot of the next heartbeat, allocation request or conflict report, or of the end of listening;
    /// `None` until the first poll.
    next_at: Option<u64>,
    /// Whole seconds since boot, counted up to `second_at` µs: M0+ has no 64-bit division.
    uptime: u32,
    second_at: u64,
    replies: [Option<Reply>; REPLIES_MAX],
    switch: Switch,
    #[cfg(feature = "lock")]
    lock: Option<&'a wire_weaver::lock::NodeLock>,
    /// The board that would take the node's id with a second heartbeat until then, raw µs since boot
    doubt: Option<Doubt<Claim, u8>>,
    own_id_heard: u16,
}

impl<'a> NodeDiscovery<'a, MovableNode> {
    /// [new](NodeDiscovery::new) for a node whose id is always movable ([IdPolicy::Movable], whatever `config` says) and
    /// that stays at the bit rate it runs at. It answers a request for this bit rate, which
    /// [can_run_at](NodeConfig::can_run_at) tells, and refuses all others.
    pub const fn movable(
        config: NodeConfig<'a>,
        kept: Option<KeptId>,
        preferred: Option<NodeId>,
        seed: u32,
    ) -> Self {
        Self::build(config, kept, preferred, seed)
    }
}

impl<'a> NodeDiscovery<'a> {
    /// A node with the node id it kept (set by a person, built in or from an earlier allocation), or `None` to ask
    /// the allocator, which gets `preferred` as a hint. `seed` adds randomness to the unique id's (a free-running timer, an ADC's
    /// noise), so two boards that power up together pick other pseudo-ids and retry times.
    pub const fn new(
        config: NodeConfig<'a>,
        kept: Option<KeptId>,
        preferred: Option<NodeId>,
        seed: u32,
    ) -> Self {
        Self::build(config, kept, preferred, seed)
    }
}

impl<'a, K: NodeKind> NodeDiscovery<'a, K> {
    const fn build(
        config: NodeConfig<'a>,
        kept: Option<KeptId>,
        preferred: Option<NodeId>,
        seed: u32,
    ) -> Self {
        let (id, origin) = match kept {
            Some(KeptId { node, origin })
                if K::CAN_BE_FIXED && is_fixed(config.id_policy, origin) =>
            {
                (Id::Listening(node), origin)
            }
            Some(KeptId { node, origin }) => (Id::Used(node), origin),
            None => (Id::Wanted, IdOrigin::Allocated),
        };
        let uid_hash = config.unique_id.hash();
        let mut rng = seed ^ ((uid_hash.0 as u32) << 16 | uid_hash.0 as u32);
        if rng == 0 {
            rng = 0x9e37_79b9;
        }
        let mut discovery = NodeDiscovery {
            kind: PhantomData,
            config,
            uid_hash,
            id,
            origin,
            preferred,
            pseudo: PseudoId(0),
            rng,
            health: Health::Nominal,
            mode: if kept.is_some() {
                Mode::Operational
            } else {
                Mode::Initialization
            },
            next_at: None,
            uptime: 0,
            second_at: 0,
            replies: [None; REPLIES_MAX],
            switch: Switch::Idle,
            #[cfg(feature = "lock")]
            lock: None,
            doubt: None,
            own_id_heard: 0,
        };
        discovery.pseudo = PseudoId(discovery.random());
        discovery
    }

    /// The node with the lock of its device (CBUS-26): while that is locked and closed, the node refuses another node
    /// id, another bit rate and a bit-rate switch of the bus. It still takes the id it asked the allocator for, gives
    /// way in an id conflict, returns from a switch that failed and keeps the bit rates of a trial that began while the
    /// lock was open.
    #[cfg(feature = "lock")]
    #[must_use]
    pub const fn with_lock(mut self, lock: &'a wire_weaver::lock::NodeLock) -> Self {
        self.lock = Some(lock);
        self
    }

    /// Why the node takes no lasting change now, if so.
    #[cfg(feature = "lock")]
    fn locked(&self) -> Option<ReplyKind> {
        let closed = !self.lock?.permits_lasting_change();
        closed.then_some(ReplyKind::Locked)
    }

    #[cfg(not(feature = "lock"))]
    const fn locked(&self) -> Option<ReplyKind> {
        None
    }

    /// Whether the sender of a request learns what became of it: it has a node id and waits for the reply.
    const fn can_be_told(source: Source, seq: u32) -> bool {
        matches!(source, Source::Node(_)) && seq != 0
    }

    /// Whether the node has `rates` on trial alone, or was told to keep them after that.
    fn took_alone(&self, rates: BusBitRates) -> bool {
        match self.switch {
            Switch::TrialAlone { rates: taken, .. } | Switch::KeptAlone { rates: taken } => {
                taken == rates
            }
            _ => false,
        }
    }

    /// Whether the node alone may be changed by this request: its sender has a node id and waits for the reply, and the
    /// node is not locked, which the sender is told.
    fn may_change(&mut self, now: DeviceMicros<u64>, source: Source, seq: u32) -> bool {
        if !Self::can_be_told(source, seq) {
            return false;
        }
        match self.locked() {
            Some(refusal) => {
                self.reply(now, source, seq, refusal);
                false
            }
            None => true,
        }
    }

    /// The id the node uses: `None` while it waits for the allocator, listens before it takes a fixed id, or is
    /// silent because another board uses that.
    pub const fn node(&self) -> Option<NodeId> {
        match self.id {
            Id::Used(node) => Some(node),
            Id::Wanted | Id::Listening(_) | Id::Conflict(_) => None,
        }
    }

    /// The node's fixed id, when another board uses it and the node is silent: for a fault lamp.
    pub const fn conflict(&self) -> Option<NodeId> {
        match self.id {
            Id::Conflict(node) => Some(node),
            Id::Wanted | Id::Listening(_) | Id::Used(_) => None,
        }
    }

    /// Whether the node never leaves its id by itself.
    const fn fixed(&self) -> bool {
        K::CAN_BE_FIXED && is_fixed(self.config.id_policy, self.origin)
    }

    /// Where the node sends from: its node id, or its pseudo-id.
    pub const fn source(&self) -> Source {
        match self.node() {
            Some(node) => Source::Node(node),
            None => Source::Anonymous(self.pseudo),
        }
    }

    /// The hash of the node's unique id its heartbeat carries.
    pub const fn uid_hash(&self) -> UidHash {
        self.uid_hash
    }

    /// How many messages to every node came from the node's own id while it used it: another sender has it too. It stays
    /// at `u16::MAX`. Frames of all kinds are counted by the medium (on CAN `ww_link::can::CanStats::own_source`).
    pub const fn own_id_heard(&self) -> Fixed<Frame, One, u16> {
        Fixed::new(self.own_id_heard)
    }

    /// The health the next heartbeat tells.
    pub fn set_health(&mut self, health: Health) {
        self.health = health;
    }

    /// The mode the next heartbeat tells.
    pub fn set_mode(&mut self, mode: Mode) {
        self.mode = mode;
    }

    /// When to call [NodeDiscovery::poll_transmit] next, at the latest: time 0 (at once) before the first poll, the
    /// time of the next reply while one waits (a roll call's after a random wait of up to 65 ms, the others at
    /// once).
    pub fn poll_at(&self) -> DeviceMicros<u64> {
        match self.next_at {
            Some(next_at) => DeviceMicros::from_raw(
                self.replies
                    .iter()
                    .flatten()
                    .map(|reply| reply.at)
                    .fold(next_at, u64::min),
            ),
            _ => DeviceMicros::from_raw(0),
        }
    }

    /// Takes a Chorus message the node received from `source`, read by hand as [Node](crate::Node) reads its own: a
    /// node has no code for the whole [ChorusMessage](crate::ChorusMessage). [Taken::NotMine] for a message
    /// discovery doesn't serve, also one it can't read. A request with a `seq` leaves a reply for
    /// [NodeDiscovery::poll_transmit]. `shared` is only asked for a timed `switch_bit_rate`, whose time comes
    /// with [NodeDiscovery::due].
    pub fn receive(
        &mut self,
        now: DeviceMicros<u64>,
        source: Source,
        message: &[u8],
        shared: impl FnOnce() -> SharedTime,
    ) -> Taken {
        if let (Id::Used(own), Source::Node(from)) = (self.id, source)
            && own == from
        {
            self.own_id_heard = self.own_id_heard.saturating_add(1);
        }
        if let Some((claim, uptime)) = wire::heartbeat_claim(message) {
            return Taken::Mine(self.heard(now, source, claim, uptime));
        }
        self.take(now, source, &mut BufReader::new(message), shared)
            .unwrap_or(Taken::NotMine)
    }

    fn take(
        &mut self,
        now: DeviceMicros<u64>,
        source: Source,
        rd: &mut BufReader<'_>,
        shared: impl FnOnce() -> SharedTime,
    ) -> Result<Taken, WireError> {
        let Some((kind, seq)) = wire::request_head(rd)? else {
            return Ok(Taken::NotMine);
        };
        if kind == kind::AT {
            let t = UnixMicros::from_raw(rd.read_u64()?);
            let RefBox::Buf { buf: mut inner } =
                rd.read::<RefBox<'_, crate::ChorusMessage<'_>>>()?
            else {
                return Ok(Taken::NotMine);
            };
            if wire::request_head(&mut inner)?.map(|(kind, _)| kind) != Some(kind::CALL)
                || wire::item_target(&mut inner)? != Some((BUS_NODE_GID, bus_node::SWITCH_BIT_RATE))
            {
                return Ok(Taken::NotMine);
            }
            let args = inner.read_raw_slice(inner.bytes_left())?;
            self.stage(now, source, seq, t, args, shared);
            return Ok(Taken::Mine(None));
        }
        let Some((gid, item)) = wire::item_target(rd)? else {
            return Ok(Taken::NotMine);
        };
        match kind {
            _ if gid != BUS_NODE_GID => Ok(Taken::NotMine),
            kind::READ if item == bus_node::INFO => {
                self.reply(now, source, seq, ReplyKind::Info);
                Ok(Taken::Mine(None))
            }
            kind::CALL => {
                let args = rd.read_raw_slice(rd.bytes_left())?;
                Ok(Taken::Mine(self.call(now, source, seq, item, args)))
            }
            _ => Ok(Taken::NotMine),
        }
    }

    /// Stages a switch of the whole bus for the shared time `t`: a node whose shared clock is not locked refuses it,
    /// as it refuses any timed request. A later one takes its place until it is committed.
    fn stage(
        &mut self,
        now: DeviceMicros<u64>,
        source: Source,
        seq: u32,
        t: UnixMicros<u64>,
        args: &[u8],
        shared: impl FnOnce() -> SharedTime,
    ) {
        if !K::TAKES_BIT_RATES {
            self.reply(now, source, seq, ReplyKind::BitRateNotSupported);
            return;
        }
        let Ok(args) = SwitchBitRateArgs::from_ww_bytes(args) else {
            self.reply(now, source, seq, ReplyKind::ArgsDesFailed);
            return;
        };
        let answer = if matches!(
            self.switch,
            Switch::Trial { .. }
                | Switch::TrialAlone { .. }
                | Switch::Staged {
                    committed: true,
                    ..
                }
        ) {
            ReplyKind::SwitchRuns
        } else if let Some(refusal) = self.node().and_then(|_| self.locked()) {
            // The host then calls the switch off for the whole bus. A node without an id can't tell it so: it goes
            // along, or it would stay alone at the old rate and disturb the bus.
            refusal
        } else if !matches!(shared(), SharedTime::Locked(_)) {
            ReplyKind::Refused(Refusal::ClockNotLocked)
        } else if !(self.config.can_run_at)(args.rates) {
            ReplyKind::BitRateNotSupported
        } else {
            self.switch = Switch::Staged {
                t,
                rates: args.rates,
                committed: false,
            };
            ReplyKind::Done
        };
        self.reply(now, source, seq, answer);
    }

    /// Tries `rates` alone, from `now` on: what to answer, and what the node is told to do. A switch of the whole bus
    /// that it only staged is forgotten: its commit is refused then, which calls it off for all.
    fn try_alone(
        &mut self,
        now: DeviceMicros<u64>,
        rates: BusBitRates,
    ) -> (ReplyKind, Option<Event>) {
        match self.switch {
            _ if !(self.config.can_run_at)(rates) => (ReplyKind::BitRateNotSupported, None),
            // it runs at them
            _ if !K::TAKES_BIT_RATES => (ReplyKind::Done, None),
            Switch::Trial { .. }
            | Switch::Staged {
                committed: true, ..
            } => (ReplyKind::SwitchRuns, None),
            // the request came again: its trial goes on
            Switch::TrialAlone { rates: tried, .. } if tried == rates => (ReplyKind::Done, None),
            _ => {
                let until = now.raw() + TRIAL;
                self.switch = Switch::TrialAlone { rates, until };
                (ReplyKind::Done, Some(Event::TryBitRate(rates)))
            }
        }
    }

    /// Keeps `rates`, which it tries alone: what to answer, and what the node is told to do. Not in the first
    /// [KEEP_WAIT] of the trial: a request that waited in the queue since the old bit rates proves nothing.
    fn keep_alone(
        &mut self,
        now: DeviceMicros<u64>,
        rates: BusBitRates,
    ) -> (ReplyKind, Option<Event>) {
        match self.switch {
            Switch::TrialAlone {
                rates: tried,
                until,
            } if tried == rates && now.raw() + TRIAL >= until + KEEP_FROM => {
                self.switch = Switch::KeptAlone { rates };
                (ReplyKind::Done, Some(Event::SetBitRate(rates)))
            }
            Switch::KeptAlone { rates: kept } if kept == rates => (ReplyKind::Done, None),
            _ => (ReplyKind::NoSuchSwitch, None),
        }
    }

    /// Takes a step of the switch at `at`: what to answer, and what the node is told to do.
    fn step(&mut self, at: UnixMicros<u64>, step: SwitchStep) -> (ReplyKind, Option<Event>) {
        if !K::TAKES_BIT_RATES {
            // none is ever staged; a host waits for the yes to its call-off
            return match step {
                SwitchStep::CallOff => (ReplyKind::Done, None),
                SwitchStep::Commit | SwitchStep::Keep => (ReplyKind::NoSuchSwitch, None),
            };
        }
        let same = |t: UnixMicros<u64>| t.raw() == at.raw();
        match (step, &mut self.switch) {
            (SwitchStep::Commit, Switch::Staged { t, committed, .. }) if same(*t) => {
                *committed = true;
                (ReplyKind::Done, None)
            }
            (SwitchStep::Commit, Switch::Trial { t, .. }) if same(*t) => (ReplyKind::Done, None),
            (SwitchStep::Keep, Switch::Trial { t, rates, .. }) if same(*t) => {
                let rates = *rates;
                self.switch = Switch::Kept { t: at };
                (ReplyKind::Done, Some(Event::SetBitRate(rates)))
            }
            (SwitchStep::Keep, Switch::Kept { t }) if same(*t) => (ReplyKind::Done, None),
            (SwitchStep::Commit | SwitchStep::Keep, _) => (ReplyKind::NoSuchSwitch, None),
            (SwitchStep::CallOff, Switch::Trial { t, .. }) if same(*t) => {
                self.switch = Switch::Idle;
                (ReplyKind::Done, Some(Event::ReturnBitRate))
            }
            (SwitchStep::CallOff, Switch::Staged { t, .. }) if same(*t) => {
                self.switch = Switch::Idle;
                (ReplyKind::Done, None)
            }
            // too late: the node was told to keep it
            (SwitchStep::CallOff, Switch::Kept { t }) if same(*t) => {
                (ReplyKind::NoSuchSwitch, None)
            }
            (SwitchStep::CallOff, _) => (ReplyKind::Done, None),
        }
    }

    /// What a bit-rate switch tells the node to do now: to try the new bit rates once the shared time reached that of a
    /// committed switch of the whole bus, and to return from them, or from those it tries alone, after [SWITCH_TRIAL]
    /// without a keep. A switch that is not committed by its time, or whose time comes with the shared clock lost, is
    /// forgotten.
    pub fn due(&mut self, now: DeviceMicros<u64>, shared: SharedTime) -> Option<Event> {
        if !K::TAKES_BIT_RATES {
            return None;
        }
        match self.switch {
            Switch::Staged {
                t,
                rates,
                committed,
            } => {
                let reached = shared.now().map(|now| now.raw() >= t.raw());
                match reached {
                    Some(false) => None,
                    Some(true) if committed => {
                        let until = now.raw() + TRIAL;
                        self.switch = Switch::Trial { t, rates, until };
                        Some(Event::TryBitRate(rates))
                    }
                    Some(true) | None => {
                        self.switch = Switch::Idle;
                        None
                    }
                }
            }
            Switch::Trial { until, .. } | Switch::TrialAlone { until, .. }
                if now.raw() >= until =>
            {
                self.switch = Switch::Idle;
                Some(Event::ReturnBitRate)
            }
            Switch::Trial { .. }
            | Switch::TrialAlone { .. }
            | Switch::Idle
            | Switch::Kept { .. }
            | Switch::KeptAlone { .. } => None,
        }
    }

    /// How long the owner may sleep before it asks [NodeDiscovery::due] again, as `ww_client_server`'s `Held`
    /// says it: `None` while no switch waits, zero when a step is due or the shared time is gone.
    pub fn sleep(&self, now: DeviceMicros<u64>, shared: SharedTime) -> Option<Micros<u64>> {
        if !K::TAKES_BIT_RATES {
            return None;
        }
        match self.switch {
            Switch::Staged { t, .. } => {
                let left = shared
                    .now()
                    .map_or(0, |now| t.raw().saturating_sub(now.raw()));
                Some(Micros::new(left - left / 512))
            }
            Switch::Trial { until, .. } | Switch::TrialAlone { until, .. } => {
                Some(Micros::new(until.saturating_sub(now.raw())))
            }
            Switch::Idle | Switch::Kept { .. } | Switch::KeptAlone { .. } => None,
        }
    }

    fn heard(
        &mut self,
        now: DeviceMicros<u64>,
        source: Source,
        other: Claim,
        uptime: u8,
    ) -> Option<Event> {
        let Source::Node(from) = source else {
            return None;
        };
        let fixed = self.fixed();
        let keeps = match self.id {
            Id::Listening(node) if K::CAN_BE_FIXED && node == from => !other.fixed,
            Id::Used(node) if node == from => match (fixed, other.fixed) {
                (true, false) => true,
                (false, true) => false,
                // the same as its own frames
                _ if self.uid_hash == other.uid_hash => return None,
                _ => self.uid_hash < other.uid_hash,
            },
            _ => return None,
        };
        let used = matches!(self.id, Id::Used(_));
        if keeps {
            // the other board hears this one at once and gives way
            self.next_at = Some(now.raw());
            return used.then_some(Event::OwnIdHeard(from));
        }
        let hearing = Hearing::of(&self.doubt, &other, &uptime, now.raw());
        if hearing == Hearing::Copy {
            return None;
        }
        if hearing == Hearing::First {
            let half_period = u64::from(self.config.heartbeat_period.get()) * 500;
            self.doubt = Some(Doubt {
                rival: other,
                uptime,
                until: now.raw() + DOUBT_HALF_PERIODS * half_period,
            });
            // a board that is there answers this heartbeat, or sends its next one while this node still listens
            self.next_at = Some(if used {
                now.raw()
            } else {
                now.raw() + self.listen().get()
            });
            return used.then_some(Event::OwnIdHeard(from));
        }
        self.doubt = None;
        self.pseudo = PseudoId(self.random());
        self.replies = [None; REPLIES_MAX];
        if fixed {
            self.id = Id::Conflict(from);
            self.next_at = Some(now.raw() + u64::from(self.random() & INFO_JITTER_MASK));
            return Some(Event::IdConflict(from));
        }
        self.id = Id::Wanted;
        self.preferred = None;
        self.mode = Mode::Initialization;
        self.next_at = Some(now.raw() + self.retry().get());
        Some(Event::NodeId(None))
    }

    /// Takes the node id of a `set_node_id` for this node: a movable one at once, a fixed one after listening.
    fn set_node_id(
        &mut self,
        now: DeviceMicros<u64>,
        source: Source,
        seq: u32,
        kept: KeptId,
    ) -> Option<Event> {
        let KeptId { node, origin } = kept;
        if node.0.0 == 0 || node.0.0 > self.config.max_node_id.0.0 {
            self.reply(now, source, seq, ReplyKind::NodeIdOutOfRange);
            return None;
        }
        let had = match self.id {
            Id::Wanted => None,
            Id::Listening(node) | Id::Used(node) | Id::Conflict(node) => Some(node),
        };
        if had.is_some() && self.fixed() && origin == IdOrigin::Allocated {
            // a late answer of the allocator, or one that would move what a person set
            self.reply(now, source, seq, ReplyKind::NodeIdFixed);
            return None;
        }
        let changed = had != Some(node) || self.origin != origin;
        if had.is_none() {
            self.mode = Mode::Operational;
        }
        self.origin = origin;
        self.preferred = Some(node);
        let mut from = now.raw();
        if self.id != Id::Used(node) {
            self.doubt = None;
            if self.fixed() {
                self.id = Id::Listening(node);
                from += self.listen().get();
            } else {
                self.id = Id::Used(node);
            }
        }
        self.next_at = Some(from);
        self.reply(DeviceMicros::from_raw(from), source, seq, ReplyKind::Done);
        changed.then_some(Event::NodeId(Some(kept)))
    }

    fn call(
        &mut self,
        now: DeviceMicros<u64>,
        source: Source,
        seq: u32,
        item: u32,
        args: &[u8],
    ) -> Option<Event> {
        match item {
            bus_node::SET_NODE_ID => {
                let Ok(args) = SetNodeIdArgs::from_ww_bytes(args) else {
                    self.reply(now, source, seq, ReplyKind::ArgsDesFailed);
                    return None;
                };
                if args.unique_id != self.config.unique_id {
                    return None;
                }
                // what the node asked the allocator for
                let asked = self.id == Id::Wanted && args.origin == IdOrigin::Allocated;
                if !asked && !self.may_change(now, source, seq) {
                    return None;
                }
                let kept = KeptId {
                    node: args.node,
                    origin: args.origin,
                };
                self.set_node_id(now, source, seq, kept)
            }
            // the same arguments
            bus_node::SET_BIT_RATE | bus_node::KEEP_BIT_RATE => {
                let Ok(args) = SetBitRateArgs::from_ww_bytes(args) else {
                    self.reply(now, source, seq, ReplyKind::ArgsDesFailed);
                    return None;
                };
                if args.unique_id != self.config.unique_id {
                    return None;
                }
                // a lock that closed since the trial began doesn't end it: its start was permitted
                let is_permitted = K::TAKES_BIT_RATES
                    && item == bus_node::KEEP_BIT_RATE
                    && self.took_alone(args.rates)
                    && Self::can_be_told(source, seq);
                if !is_permitted && !self.may_change(now, source, seq) {
                    return None;
                }
                let (answer, event) = match item {
                    _ if !K::TAKES_BIT_RATES => self.try_alone(now, args.rates),
                    bus_node::SET_BIT_RATE => self.try_alone(now, args.rates),
                    _ => self.keep_alone(now, args.rates),
                };
                self.reply(now, source, seq, answer);
                event
            }
            bus_node::SWITCH_BIT_RATE => {
                // the whole bus switches at one time, or a node is cut off
                let refusal = ReplyKind::Refused(Refusal::NotTimed);
                self.reply(now, source, seq, refusal);
                None
            }
            bus_node::SWITCH_STEP => {
                let Ok(args) = SwitchStepArgs::from_ww_bytes(args) else {
                    self.reply(now, source, seq, ReplyKind::ArgsDesFailed);
                    return None;
                };
                let (answer, event) = self.step(args.t, args.step);
                self.reply(now, source, seq, answer);
                event
            }
            _ => None,
        }
    }

    /// Leaves a reply to a request from a node with an id; requests from anonymous sources and with `seq` 0 get
    /// none, and neither does a node without an id.
    fn reply(&mut self, now: DeviceMicros<u64>, source: Source, seq: u32, kind: ReplyKind) {
        let Source::Node(to) = source else {
            return;
        };
        if seq == 0 {
            return;
        }
        let wait = match kind {
            ReplyKind::Info => u64::from(self.random() & INFO_JITTER_MASK),
            _ => 0,
        };
        if let Some(slot) = self.replies.iter_mut().find(|slot| slot.is_none()) {
            *slot = Some(Reply {
                at: now.raw() + wait,
                to,
                seq,
                kind,
            });
        }
    }

    /// The next message to send, written into `buf`, or `None` until [NodeDiscovery::poll_at]. A reply to a roll
    /// call takes the most room: 128 bytes hold one with a 32-byte API hash, a short firmware version, a few groups
    /// and a 24-character serial number. A message that doesn't fit is dropped.
    pub fn poll_transmit<'b>(
        &mut self,
        now: DeviceMicros<u64>,
        buf: &'b mut [u8],
    ) -> Option<Transmit<'b>> {
        if K::CAN_BE_FIXED
            && let Id::Listening(node) = self.id
            && self.next_at.is_some_and(|until| until <= now.raw())
        {
            self.id = Id::Used(node);
        }
        while let Some(reply) = self.take_reply(now.raw()) {
            if let Some((destination, len)) = self.write_reply(reply, buf) {
                return Some(Transmit {
                    source: self.source(),
                    destination,
                    bytes: &buf[..len],
                });
            }
        }
        let now_raw = now.raw();
        let Some(next_at) = self.next_at else {
            // the first poll: a heartbeat at once, a request to the allocator after a random wait
            self.next_at = Some(match self.id {
                Id::Used(_) => now_raw,
                Id::Listening(_) => now_raw + self.listen().get(),
                Id::Wanted | Id::Conflict(_) => now_raw + u64::from(self.random() % 256) * 1000,
            });
            return self.poll_transmit(now, buf);
        };
        if now_raw < next_at {
            return None;
        }
        match self.id {
            Id::Used(node) => {
                self.next_at = Some(
                    now_raw.max(next_at) + u64::from(self.config.heartbeat_period.get()) * 1000,
                );
                let heartbeat = Heartbeat {
                    fixed: self.fixed(),
                    uptime: Uptime::new(
                        U23::new(self.uptime(now_raw) & 0x7f_ffff).expect("masked to 23 bits"),
                    ),
                    health: self.health,
                    mode: self.mode,
                    uid_hash: self.uid_hash,
                    api_hash: ApiHashBits::of(self.config.api_hash),
                };
                let bytes = buf.get_mut(..wire::HEARTBEAT_LEN)?;
                bytes.copy_from_slice(&wire::heartbeat(&heartbeat));
                Some(Transmit {
                    source: Source::Node(node),
                    destination: Destination::All,
                    bytes,
                })
            }
            Id::Wanted => {
                let args = AllocateArgs {
                    unique_id: self.config.unique_id,
                    preferred: self.preferred,
                };
                self.ask_allocator(now_raw, allocator_items::ALLOCATE, &args, buf)
            }
            Id::Conflict(node) if K::CAN_BE_FIXED => {
                let args = IdConflictArgs {
                    unique_id: self.config.unique_id,
                    node,
                };
                self.ask_allocator(now_raw, allocator_items::ID_CONFLICT, &args, buf)
            }
            Id::Conflict(_) | Id::Listening(_) => None,
        }
    }

    /// Calls `item` of the allocator from the pseudo-id, and again after [Self::retry].
    fn ask_allocator<'b>(
        &mut self,
        now: u64,
        item: u32,
        args: &impl SerializeShrinkWrap,
        buf: &'b mut [u8],
    ) -> Option<Transmit<'b>> {
        self.next_at = Some(now + self.retry().get());
        let mut args_buf = [0u8; 24];
        let args = args.to_ww_bytes(&mut args_buf).ok()?;
        let len = wire::call_item(buf, 0, (ALLOCATOR_GID, item), args).ok()?;
        Some(Transmit {
            source: Source::Anonymous(self.pseudo),
            destination: Destination::Allocator,
            bytes: &buf[..len],
        })
    }

    fn take_reply(&mut self, now: u64) -> Option<Reply> {
        self.replies
            .iter_mut()
            .find(|slot| slot.is_some_and(|reply| reply.at <= now))?
            .take()
    }

    /// Writes `reply` at the start of `buf`: where it goes and its length.
    fn write_reply(&self, reply: Reply, buf: &mut [u8]) -> Option<(Destination, usize)> {
        self.node()?;
        let seq = reply.seq;
        let failed = |buf: &mut [u8], err_seq, kind| {
            wire::request_failed(buf, seq, ErrorBytes { err_seq, kind })
        };
        let len = match reply.kind {
            ReplyKind::Done => wire::value(buf, seq, &[]),
            ReplyKind::ArgsDesFailed => {
                let kind = &[ErrorKindDiscriminants::ArgsDesFailed.discriminant()];
                failed(buf, err_seq::method::ARGS, kind)
            }
            ReplyKind::NodeIdOutOfRange => failed(buf, err_seq::USER_ERROR, NODE_ID_OUT_OF_RANGE),
            // never left by such a node: its flash has no text for them
            ReplyKind::NodeIdFixed if !K::CAN_BE_FIXED => return None,
            ReplyKind::SwitchRuns if !K::TAKES_BIT_RATES => return None,
            ReplyKind::NodeIdFixed => failed(buf, err_seq::USER_ERROR, NODE_ID_FIXED),
            ReplyKind::BitRateNotSupported => {
                failed(buf, err_seq::USER_ERROR, BIT_RATE_NOT_SUPPORTED)
            }
            ReplyKind::NoSuchSwitch => failed(buf, err_seq::USER_ERROR, NO_SUCH_SWITCH),
            ReplyKind::SwitchRuns => failed(buf, err_seq::USER_ERROR, SWITCH_RUNS),
            #[cfg(feature = "lock")]
            ReplyKind::Locked => {
                let error = ww_client_server::locked();
                let mut kind = [0; 64];
                let kind = error.kind().to_ww_bytes(&mut kind).ok()?;
                failed(buf, error.err_seq(), kind)
            }
            ReplyKind::Refused(why) => wire::refused(buf, seq, why),
            ReplyKind::Info => {
                // the message's head ends on a byte: the info goes right behind it
                let head = wire::value(buf, seq, &[]).ok()?;
                let info = NodeInfo {
                    unique_id: self.config.unique_id,
                    api_hash: ApiHash {
                        hash: RefVec::new_bytes(self.config.api_hash),
                    },
                    bus_wire: self.config.bus_wire,
                    firmware: self.config.firmware,
                    groups: RefVec::Slice {
                        slice: self.config.groups,
                    },
                    serial: self.config.serial,
                }
                .to_ww_bytes(buf.get_mut(head..)?)
                .ok()?;
                Ok(head + info.len())
            }
        };
        Some((Destination::Node(reply.to), len.ok()?))
    }

    /// Whole seconds since boot at `now` µs, counted on from the last call without a division: a heartbeat a
    /// period comes a second or so after the last.
    fn uptime(&mut self, now: u64) -> u32 {
        while now.saturating_sub(self.second_at) >= 1_000_000 {
            self.second_at += 1_000_000;
            self.uptime = self.uptime.wrapping_add(1);
        }
        self.uptime
    }

    /// The wait before asking the allocator again: 1 s and a random part up to 1.05 s.
    fn retry(&mut self) -> Micros<u64> {
        Micros::new(ALLOCATE_RETRY.get() + u64::from(self.random() & RETRY_JITTER_MASK))
    }

    /// How long the node listens before it takes a fixed id: a heartbeat period and a half, and 4 µs per step of its
    /// unique-id hash, up to 262 ms. Of two boards that start together the one with the lower hash is done first and
    /// keeps the id.
    fn listen(&self) -> Micros<u64> {
        listening(self.config.heartbeat_period, self.uid_hash)
    }

    /// xorshift32: random enough to spread pseudo-ids and retries.
    const fn random(&mut self) -> u32 {
        let mut x = self.rng;
        x ^= x << 13;
        x ^= x >> 17;
        x ^= x << 5;
        self.rng = x;
        x
    }
}

const fn is_fixed(policy: IdPolicy, origin: IdOrigin) -> bool {
    match policy {
        IdPolicy::ByOrigin => matches!(origin, IdOrigin::Set),
        IdPolicy::Fixed => true,
        IdPolicy::Movable => false,
    }
}
