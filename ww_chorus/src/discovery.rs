//! A node's side of discovery (CBUS-2), sans-IO: its heartbeat, its node id by plug-and-play, its configuration by
//! unique id, its answer to a roll call, and its half of conflict detection.
//!
//! [NodeDiscovery] is fed the Chorus messages the node receives ([NodeDiscovery::receive]), told when a staged
//! bit-rate switch is due ([NodeDiscovery::due]), and polled for what to send ([NodeDiscovery::poll_transmit]) and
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
//! - **Conflict:** a heartbeat from this node's own id with another unique-id hash: the node with the lower hash
//!   keeps the id and sends a heartbeat at once, the other drops it and asks the allocator for a new one. Equal
//!   hashes look the same as the node's own frame; the host catches them in a roll call.
//! - **Roll call:** a node with a node id answers [BusNode::info](ww_chorus_api::BusNode) after a random wait of up to
//!   65 ms, so that two boards on one node id don't answer at once.
//! - **Configuration by unique id:** `set_node_id` and `set_bit_rate` to All are taken by the node they name, with
//!   or without a node id; `switch_bit_rate` by every node (the caller passes it on only from a timed request).
//!
//! The host's side, also sans-IO: [roster::Roster] follows the nodes, [allocator::IdAllocator] serves the allocator
//! role, [bit_rate::BitRateSwitch] changes the bit rate of the whole bus, [request] writes the other requests.
//!
//! Who may re-address a node: any sender on the bus. The checks a security pass looks at are listed in
//! `docs/transport/can.md`.

use wire_weaver::prelude::*;
use wire_weaver::shrink_wrap::un::U24;
use wire_weaver::shrink_wrap::{BufReader, Error as WireError};
use ww_chorus_api::args::{
    AllocateArgs, SetBitRateArgs, SetNodeIdArgs, SwitchBitRateArgs, allocator as allocator_items,
    bus_node,
};
use ww_chorus_api::{
    ApiHashBits, BusBitRates, Health, Heartbeat, Membership, Mode, NodeId, NodeInfo, UidHash,
    UniqueId, Uptime,
};
use ww_client_server::held::SharedTime;
use ww_client_server::util::ErrorBytes;
use ww_client_server::{ErrorKindDiscriminants, err_seq};
use ww_si::origins::{DeviceMicros, UnixMicros};
use ww_si::{Micros, Millis};
use ww_version::{ApiHash, GlobalTypeId, Version, WireVersion};

use crate::wire::{self, Refusal, kind};

pub mod allocator;
pub mod bit_rate;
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

/// What a node is told to do by discovery.
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub enum Event {
    /// The node's id changed: set it as the link's own id and keep it over reboots. `None`: the node lost its id in
    /// a conflict and sends anonymously until the allocator gives it another.
    NodeId(Option<NodeId>),
    /// Take these bit rates and keep them over reboots ([ww_chorus_api::BusNode::set_bit_rate]).
    SetBitRate(BusBitRates),
    /// Take these bit rates and keep them over reboots, with the whole bus
    /// ([ww_chorus_api::BusNode::switch_bit_rate]).
    SwitchBitRate(BusBitRates),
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
    /// The highest node id of the medium (63 on CAN): `set_node_id` with a higher one is refused.
    pub max_node_id: NodeId,
    /// Time between heartbeats, 1 s by default.
    pub heartbeat_period: Millis<u16>,
    /// Whether the node's controller can run at these bit rates: a request for others is refused, so the node stays
    /// on the bus and a host sees it before the whole bus switches.
    pub can_run_at: fn(BusBitRates) -> bool,
}

/// The kind of [ww_client_server::ErrorKind::UserStr] with this text, as the derived codec writes it.
const NODE_ID_OUT_OF_RANGE: &[u8] = b"\x0dnode id out of range\x4a";
/// As [NODE_ID_OUT_OF_RANGE].
const BIT_RATE_NOT_SUPPORTED: &[u8] = b"\x0dbit rate not supported\x6a";

#[derive(Copy, Clone, Debug)]
enum ReplyKind {
    Info,
    Done,
    NodeIdOutOfRange,
    BitRateNotSupported,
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

/// What [NodeDiscovery::receive] made of a message.
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub enum Taken {
    /// Not one of discovery's: the node's own roles get it.
    NotMine,
    /// Discovery's, with what the node is told to do.
    Mine(Option<Event>),
}

/// A node's side of discovery, in a `static` (`const fn new`).
pub struct NodeDiscovery<'a> {
    config: NodeConfig<'a>,
    uid_hash: UidHash,
    node: Option<NodeId>,
    preferred: Option<NodeId>,
    pseudo: PseudoId,
    rng: u32,
    health: Health,
    mode: Mode,
    /// Raw µs since boot of the next heartbeat or allocation request; `None` until the first poll.
    next_at: Option<u64>,
    /// Whole seconds since boot, counted up to `second_at` µs: M0+ has no 64-bit division.
    uptime: u32,
    second_at: u64,
    replies: [Option<Reply>; REPLIES_MAX],
    /// The bus-wide switch of bit rates staged for a shared time.
    switch: Option<(UnixMicros<u64>, BusBitRates)>,
}

impl<'a> NodeDiscovery<'a> {
    /// A node with the node id it kept (static or from an earlier allocation), or `None` to ask the allocator,
    /// which gets `preferred` as a hint. `seed` adds randomness to the unique id's (a free-running timer, an ADC's
    /// noise), so two boards that power up together pick other pseudo-ids and retry times.
    pub const fn new(
        config: NodeConfig<'a>,
        node: Option<NodeId>,
        preferred: Option<NodeId>,
        seed: u32,
    ) -> Self {
        let uid_hash = config.unique_id.hash();
        let mut rng = seed ^ ((uid_hash.0 as u32) << 16 | uid_hash.0 as u32);
        if rng == 0 {
            rng = 0x9e37_79b9;
        }
        let mut discovery = NodeDiscovery {
            config,
            uid_hash,
            node,
            preferred,
            pseudo: PseudoId(0),
            rng,
            health: Health::Nominal,
            mode: if node.is_some() {
                Mode::Operational
            } else {
                Mode::Initialization
            },
            next_at: None,
            uptime: 0,
            second_at: 0,
            replies: [None; REPLIES_MAX],
            switch: None,
        };
        discovery.pseudo = PseudoId(discovery.random());
        discovery
    }

    /// The node's id, `None` while it waits for the allocator.
    pub const fn node(&self) -> Option<NodeId> {
        self.node
    }

    /// Where the node sends from: its node id, or its pseudo-id.
    pub const fn source(&self) -> Source {
        match self.node {
            Some(node) => Source::Node(node),
            None => Source::Anonymous(self.pseudo),
        }
    }

    /// The hash of the node's unique id its heartbeat carries.
    pub const fn uid_hash(&self) -> UidHash {
        self.uid_hash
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
    /// [NodeDiscovery::poll_transmit]. `shared` is only asked for a timed `switch_bit_rate`, which is held until
    /// [NodeDiscovery::due].
    pub fn receive(
        &mut self,
        now: DeviceMicros<u64>,
        source: Source,
        message: &[u8],
        shared: impl FnOnce() -> SharedTime,
    ) -> Taken {
        if let Some(uid_hash) = wire::heartbeat_uid_hash(message) {
            return Taken::Mine(self.heard(now, source, uid_hash));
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

    /// Holds a bus-wide switch of bit rates until the shared time `t`: a node whose shared clock is not locked
    /// refuses it, as it refuses any timed request. A later one takes its place.
    fn stage(
        &mut self,
        now: DeviceMicros<u64>,
        source: Source,
        seq: u32,
        t: UnixMicros<u64>,
        args: &[u8],
        shared: impl FnOnce() -> SharedTime,
    ) {
        let Ok(args) = SwitchBitRateArgs::from_ww_bytes(args) else {
            self.reply(now, source, seq, ReplyKind::ArgsDesFailed);
            return;
        };
        if !matches!(shared(), SharedTime::Locked(_)) {
            let refusal = ReplyKind::Refused(Refusal::ClockNotLocked);
            self.reply(now, source, seq, refusal);
            return;
        }
        if !(self.config.can_run_at)(args.rates) {
            self.reply(now, source, seq, ReplyKind::BitRateNotSupported);
            return;
        }
        self.switch = Some((t, args.rates));
        self.reply(now, source, seq, ReplyKind::Done);
    }

    /// The staged switch of bit rates, once the shared time reached its time. One staged while the shared clock
    /// is lost is dropped: the node stays on the old bit rates, and a host reaches it with `set_bit_rate`.
    pub fn due(&mut self, shared: SharedTime) -> Option<Event> {
        let (t, rates) = self.switch?;
        match shared.now() {
            None => {
                self.switch = None;
                None
            }
            Some(now) if now.raw() >= t.raw() => {
                self.switch = None;
                Some(Event::SwitchBitRate(rates))
            }
            Some(_) => None,
        }
    }

    /// How long the owner may sleep before it asks [NodeDiscovery::due] again, as `ww_client_server`'s `Held`
    /// says it: `None` while no switch is staged, zero when it is due or the shared time is gone.
    pub fn sleep(&self, shared: SharedTime) -> Option<Micros<u64>> {
        let (t, _) = self.switch?;
        let left = shared
            .now()
            .map_or(0, |now| t.raw().saturating_sub(now.raw()));
        Some(Micros::new(left - left / 512))
    }

    fn heard(
        &mut self,
        now: DeviceMicros<u64>,
        source: Source,
        uid_hash: UidHash,
    ) -> Option<Event> {
        let Source::Node(from) = source else {
            return None;
        };
        if Some(from) != self.node || uid_hash == self.uid_hash {
            return None;
        }
        if self.uid_hash < uid_hash {
            // keeps the id: the other node hears this one at once and backs off
            self.next_at = Some(now.raw());
            return None;
        }
        self.node = None;
        self.preferred = None;
        self.mode = Mode::Initialization;
        self.pseudo = PseudoId(self.random());
        self.next_at = Some(now.raw() + self.retry().get());
        Some(Event::NodeId(None))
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
                if args.node.0.0 == 0 || args.node.0.0 > self.config.max_node_id.0.0 {
                    self.reply(now, source, seq, ReplyKind::NodeIdOutOfRange);
                    return None;
                }
                let changed = self.node != Some(args.node);
                if self.node.is_none() {
                    self.mode = Mode::Operational;
                }
                self.node = Some(args.node);
                self.preferred = Some(args.node);
                self.next_at = Some(now.raw());
                self.reply(now, source, seq, ReplyKind::Done);
                changed.then_some(Event::NodeId(Some(args.node)))
            }
            bus_node::SET_BIT_RATE => {
                let Ok(args) = SetBitRateArgs::from_ww_bytes(args) else {
                    self.reply(now, source, seq, ReplyKind::ArgsDesFailed);
                    return None;
                };
                if args.unique_id != self.config.unique_id {
                    return None;
                }
                if !(self.config.can_run_at)(args.rates) {
                    self.reply(now, source, seq, ReplyKind::BitRateNotSupported);
                    return None;
                }
                self.reply(now, source, seq, ReplyKind::Done);
                Some(Event::SetBitRate(args.rates))
            }
            bus_node::SWITCH_BIT_RATE => {
                // the whole bus switches at one time, or a node is cut off
                let refusal = ReplyKind::Refused(Refusal::NotTimed);
                self.reply(now, source, seq, refusal);
                None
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
    /// call takes the most room: 128 bytes hold one with a 32-byte API hash, a short firmware version and a few
    /// groups. A message that doesn't fit is dropped.
    pub fn poll_transmit<'b>(
        &mut self,
        now: DeviceMicros<u64>,
        buf: &'b mut [u8],
    ) -> Option<Transmit<'b>> {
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
            self.next_at = Some(match self.node {
                Some(_) => now_raw,
                None => now_raw + u64::from(self.random() % 256) * 1000,
            });
            return self.poll_transmit(now, buf);
        };
        if now_raw < next_at {
            return None;
        }
        match self.node {
            Some(node) => {
                self.next_at = Some(
                    now_raw.max(next_at) + u64::from(self.config.heartbeat_period.get()) * 1000,
                );
                let heartbeat = Heartbeat {
                    uptime: Uptime::new(
                        U24::new(self.uptime(now_raw) & 0xff_ffff).expect("masked to 24 bits"),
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
            None => {
                self.next_at = Some(now_raw + self.retry().get());
                let mut args_buf = [0u8; 24];
                let args = AllocateArgs {
                    unique_id: self.config.unique_id,
                    preferred: self.preferred,
                }
                .to_ww_bytes(&mut args_buf)
                .ok()?;
                let item = (ALLOCATOR_GID, allocator_items::ALLOCATE);
                let len = wire::call_item(buf, 0, item, args).ok()?;
                Some(Transmit {
                    source: Source::Anonymous(self.pseudo),
                    destination: Destination::Allocator,
                    bytes: &buf[..len],
                })
            }
        }
    }

    fn take_reply(&mut self, now: u64) -> Option<Reply> {
        self.replies
            .iter_mut()
            .find(|slot| slot.is_some_and(|reply| reply.at <= now))?
            .take()
    }

    /// Writes `reply` at the start of `buf`: where it goes and its length.
    fn write_reply(&self, reply: Reply, buf: &mut [u8]) -> Option<(Destination, usize)> {
        self.node?;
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
            ReplyKind::BitRateNotSupported => {
                failed(buf, err_seq::USER_ERROR, BIT_RATE_NOT_SUPPORTED)
            }
            ReplyKind::Refused(why) => wire::refused(buf, seq, why),
            ReplyKind::Info => {
                let (head, tail) = buf.split_at_mut(buf.len() / 2);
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
                }
                .to_ww_bytes(tail)
                .ok()?;
                wire::value(head, seq, info)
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
