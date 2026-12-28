//! Chorus's own bus roles (CBUS-2): how the nodes of a bus find each other and get their node ids.
//!
//! - [Heartbeat]: what every node sends once a second, in one classic CAN frame.
//! - [BusNode]: the role every node serves. Its [NodeInfo] answers a roll call; [BusNode::set_node_id] and
//!   [BusNode::set_bit_rate] configure one node by its [UniqueId], also a node that has no node id yet.
//! - [Allocator]: the role that hands out node ids to nodes without one (plug-and-play), served by the host or by one
//!   node.
//!
//! The roles have ids in the `ww_global` ledger, as every Chorus role does: a request names them by id.
//!
//! [TxWaits] and [SlotSchedule] are no roles. A node may mount them in its own API: one shows how long its frames wait
//! for the bus, the other which schedule it sends by and what became of its slots.
#![cfg_attr(not(feature = "std"), no_std)]
#![doc = include_str!("../README.md")]

use ww_api::prelude::*;
use ww_api::shrink_wrap::un::{U4, U23, U52};
use ww_si::origins::UnixMicros;
use ww_si::prefix::One;
use ww_si::units::{BitPerSecond, Frame, Second};
use ww_si::{Fixed, Index, Micros, Millis, Seq};
use ww_version::{ApiHash, Version, WireVersion};
#[cfg(feature = "std")]
use ww_version::{ApiHashOwned, VersionOwned};

/// Units of this crate.
pub mod units {
    ww_si::unit! {
        /// A member of a group of nodes: `Index<Member, u8>` is its rank.
        pub struct Member = "member" (long "member"), base;
    }
    ww_si::unit! {
        /// A slot of a bus's schedule: `Index<ScheduleSlot, u16>` is its place in the table.
        pub struct ScheduleSlot = "schedule slot" (long "schedule slot"), base;
    }
    ww_si::unit! {
        /// A [TimeSync](super::TimeSync) of a time leader: `Seq<TimeSyncs, U4>` numbers them.
        pub struct TimeSyncs = "time sync" (long "time sync"), base;
    }
}

/// A node's own 128-bit id, the same on every boot: the MCU's unique id, filled up with zero bytes. Nodes are
/// configured by it before they have a node id ([BusNode::set_node_id]). The text on the board's label is
/// [NodeInfo::serial].
#[derive_shrink_wrap(
    borrowed,
    owned(feature = "std"),
    transparent,
    derive(Copy, Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Hash),
    cfg_attr_borrowed(feature = "defmt", derive(defmt::Format))
)]
pub struct UniqueId(pub [u8; 16]);

impl UniqueId {
    /// Its 16-bit hash, the one [Heartbeat] carries: FNV-1a over the 16 bytes, folded to 16 bits.
    pub const fn hash(&self) -> UidHash {
        let mut hash: u32 = 0x811c_9dc5;
        let mut i = 0;
        while i < self.0.len() {
            hash ^= self.0[i] as u32;
            hash = hash.wrapping_mul(0x0100_0193);
            i += 1;
        }
        UidHash(((hash >> 16) ^ (hash & 0xffff)) as u16)
    }
}

/// A [UniqueId]'s hash ([UniqueId::hash]). Two nodes that claim one node id tell each other apart by it.
#[derive_shrink_wrap(
    borrowed,
    owned(feature = "std"),
    transparent,
    derive(Copy, Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Hash),
    cfg_attr_borrowed(feature = "defmt", derive(defmt::Format))
)]
pub struct UidHash(pub u16);

/// The first 16 bits of a node's API hash (its no-docs hash, `ApiHashPair::no_docs`): a host whose cache knows the
/// node's API by these bits needs no introspection; a change of them tells it to read [NodeInfo] again.
#[derive_shrink_wrap(
    borrowed,
    owned(feature = "std"),
    transparent,
    derive(Copy, Clone, Debug, PartialEq, Eq, Hash),
    cfg_attr_borrowed(feature = "defmt", derive(defmt::Format))
)]
pub struct ApiHashBits(pub u16);

impl ApiHashBits {
    /// The first two bytes of `hash`, little-endian; missing bytes are 0.
    pub fn of(hash: &[u8]) -> ApiHashBits {
        let byte = |i: usize| hash.get(i).copied().unwrap_or(0);
        ApiHashBits(u16::from_le_bytes([byte(0), byte(1)]))
    }
}

/// A node's id on a bus: 1..=63 on CAN, one type for every medium, narrowed by each (8 bits on RS-485, 16 over
/// UDP).
#[derive_shrink_wrap(
    borrowed,
    owned(feature = "std"),
    transparent,
    derive(Copy, Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Hash),
    cfg_attr_borrowed(feature = "defmt", derive(defmt::Format))
)]
pub struct NodeId(pub UNib32);

/// Who gave a node its id. The id is fixed or may move by it, unless a setting of the node says otherwise: a node
/// never leaves a fixed id by itself, also when another board has it.
// --8<-- [start:id_origin]
#[derive_shrink_wrap(
    borrowed,
    owned(feature = "std"),
    sized,
    ww_repr = u4,
    derive(Copy, Clone, Debug, PartialEq, Eq, Hash),
    cfg_attr_borrowed(feature = "defmt", derive(defmt::Format))
)]
pub enum IdOrigin {
    /// A person set it: with a tool, in the node's settings or in its firmware. It is fixed.
    Set = 0,
    /// The allocator gave it. It may move when two boards have it.
    Allocated = 1,
}
// --8<-- [end:id_origin]

/// A group of the bus API, by its position in the bus API's list of groups. On CAN, group `g` is the destination
/// address `0x60 + g`.
#[derive_shrink_wrap(
    borrowed,
    owned(feature = "std"),
    transparent,
    derive(Copy, Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Hash),
    cfg_attr_borrowed(feature = "defmt", derive(defmt::Format))
)]
pub struct GroupId(pub u8);

/// What tells the schedules of two nodes apart (`schedule!`, CBUS-23): equal on two nodes that send by the same table.
#[derive_shrink_wrap(
    borrowed,
    owned(feature = "std"),
    transparent,
    derive(Copy, Clone, Debug, PartialEq, Eq, Hash),
    cfg_attr_borrowed(feature = "defmt", derive(defmt::Format))
)]
pub struct ScheduleHash(pub u64);

/// A member's place in its group, from 0: `WriteEach` holds the value of rank `r` at `r × size`.
pub type Rank = Index<units::Member, u8>;

/// Time since a node started, in whole seconds, wrapping after 2^23 s (97 days). A host that hears a node every
/// second unwraps it; a drop far from the wrap point is a reboot.
pub type Uptime = Fixed<Second, One, U23>;

/// How a node is doing, as Cyphal's heartbeat says it.
#[derive_shrink_wrap(
    borrowed,
    owned(feature = "std"),
    sized,
    ww_repr = u2,
    derive(Copy, Clone, Debug, PartialEq, Eq, Hash),
    cfg_attr_borrowed(feature = "defmt", derive(defmt::Format))
)]
pub enum Health {
    /// Works normally.
    Nominal = 0,
    /// Works, with a minor problem.
    Advisory = 1,
    /// Works with reduced performance, or may fail soon.
    Caution = 2,
    /// Does not work as it should.
    Warning = 3,
}

/// What a node is doing, as Cyphal's heartbeat says it.
#[derive_shrink_wrap(
    borrowed,
    owned(feature = "std"),
    sized,
    ww_repr = u2,
    derive(Copy, Clone, Debug, PartialEq, Eq, Hash),
    cfg_attr_borrowed(feature = "defmt", derive(defmt::Format))
)]
pub enum Mode {
    /// Runs its application.
    Operational = 0,
    /// Starts up, or is waiting for a node id.
    Initialization = 1,
    /// Is being configured or calibrated.
    Maintenance = 2,
    /// Is updating its firmware.
    Update = 3,
}

/// What every node sends once a second to every node, in one classic CAN frame with the Chorus kind before it
/// (64 bits): it is on the bus, since when, how it is doing, which board it is and which API it serves. A node
/// that misses 3 heartbeats is offline.
///
/// The field widths are set here alone, so that the frame stays one classic CAN frame.
// --8<-- [start:heartbeat]
#[derive_shrink_wrap(
    borrowed,
    owned(feature = "std"),
    sized,
    derive(Copy, Clone, Debug, PartialEq, Eq),
    cfg_attr_borrowed(feature = "defmt", derive(defmt::Format))
)]
pub struct Heartbeat {
    /// Whether the node's id is fixed: a node whose id may move leaves it to one whose id is fixed.
    pub fixed: bool,
    /// Time since the node started.
    pub uptime: Uptime,
    /// How the node is doing.
    pub health: Health,
    /// What the node is doing.
    pub mode: Mode,
    /// The hash of the node's unique id: two nodes that send with one node id compare it.
    pub uid_hash: UidHash,
    /// The first 16 bits of the node's API hash.
    pub api_hash: ApiHashBits,
}
// --8<-- [end:heartbeat]

/// How good a time leader's time is, by where it comes from: lower is better. It is no measured error, so it doesn't
/// move with jitter, and the choice of the leader stays steady.
#[derive_shrink_wrap(
    borrowed,
    owned(feature = "std"),
    transparent,
    derive(Copy, Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Hash),
    cfg_attr_borrowed(feature = "defmt", derive(defmt::Format))
)]
pub struct TimeQuality(pub U4);

impl TimeQuality {
    /// Of the leader that somebody chose by configuration, whatever its clock: before all others.
    pub const EXPLICIT: TimeQuality = TimeQuality::new(0);
    /// From a sync line (IRIG-B, PPS): µs to UTC.
    pub const LINE: TimeQuality = TimeQuality::new(2);
    /// From a PC's clock: the host itself, or a node that a host steers.
    pub const HOST: TimeQuality = TimeQuality::new(6);
    /// The worst one.
    pub const WORST: TimeQuality = TimeQuality::new(15);

    /// Quality `quality`, 15 for a larger one.
    pub const fn new(quality: u8) -> Self {
        TimeQuality(match U4::new(quality) {
            Some(quality) => quality,
            None => U4::max(),
        })
    }

    /// Its number, 0 to 15.
    pub const fn get(self) -> u8 {
        self.0.value()
    }

    /// The quality of a clock that follows a leader of this one: one worse. After an [explicit](Self::EXPLICIT) one,
    /// which doesn't tell how good its clock is, one worse than [TimeQuality::HOST].
    #[must_use]
    pub const fn follower(self) -> Self {
        match self.get() {
            0 => Self::HOST.follower(),
            quality => Self::new(quality.saturating_add(1)),
        }
    }
}

/// The number of a [TimeSync] of its leader, wrapping after 16.
pub type TimeSyncSeq = Seq<units::TimeSyncs, U4>;

/// The bus's shared time (CBUS-5), from its time leader to every node, in one classic CAN frame with the Chorus kind
/// before it (64 bits). Each carries the time at which the one before it started on the wire, which the leader's
/// controller measured.
///
/// The field widths are set here alone, so that the frame stays one classic CAN frame.
// --8<-- [start:time_sync]
#[derive_shrink_wrap(
    borrowed,
    owned(feature = "std"),
    sized,
    derive(Copy, Clone, Debug, PartialEq, Eq),
    cfg_attr_borrowed(feature = "defmt", derive(defmt::Format))
)]
pub struct TimeSync {
    /// This sync's number.
    pub seq: TimeSyncSeq,
    /// How good the leader's time is.
    pub quality: TimeQuality,
    /// UTC when the leader's sync `seq - 1` started on the wire, 0 when the leader doesn't know it. Lasts until 2112.
    pub prev: UnixMicros<U52>,
}
// --8<-- [end:time_sync]

/// A node's member place in one group.
#[derive_shrink_wrap(
    borrowed,
    owned(feature = "std"),
    sized,
    derive(Copy, Clone, Debug, PartialEq, Eq, Hash),
    cfg_attr_borrowed(feature = "defmt", derive(defmt::Format))
)]
pub struct Membership {
    /// The group.
    pub group: GroupId,
    /// The node's rank in it.
    pub rank: Rank,
}

/// What a node tells about itself when asked by a roll call ([BusNode::info]): enough for a host to tell boards
/// apart, to find the node's API in its cache and to know its groups.
#[derive_shrink_wrap(owned(feature = "std"), derive(Clone, Debug, PartialEq, Eq))]
pub struct NodeInfo<'i> {
    /// The node's own id.
    pub unique_id: UniqueId,
    /// The node's full API hash without doc strings (`ApiHashPair::no_docs`).
    pub api_hash: ApiHash<'i>,
    /// The wire version of the bus API the node was built for.
    pub bus_wire: WireVersion,
    /// The node's firmware version.
    pub firmware: Version<'i>,
    /// The groups the node is a member of, with its rank in each.
    pub groups: RefVec<'i, Membership>,
    /// The board's serial number, the same text as its USB serial number, so a host sees that a board on USB and a
    /// node on CAN are one. `None` when the board has none.
    #[default = None]
    pub serial: Option<&'i str>,
}

#[cfg(feature = "std")]
impl NodeInfoOwned {
    /// The serial number to show for the node: [NodeInfo::serial], or the unique id in hex when the node has none.
    pub fn serial_text(&self) -> String {
        match self.serial.as_deref() {
            Some(serial) if !serial.is_empty() => serial.to_owned(),
            _ => {
                let bytes = self.unique_id.0.iter();
                bytes.map(|byte| format!("{byte:02x}")).collect()
            }
        }
    }
}

/// One bit rate of a bus, in bits per second.
pub type BitRate = Fixed<BitPerSecond, One, u32>;

/// The bit rates a node uses on its bus.
#[derive_shrink_wrap(
    borrowed,
    owned(feature = "std"),
    derive(Copy, Clone, Debug, PartialEq, Eq),
    cfg_attr_borrowed(feature = "defmt", derive(defmt::Format))
)]
pub struct BusBitRates {
    /// The arbitration bit rate, the only one of classic CAN.
    pub nominal: BitRate,
    /// The data phase bit rate of CAN FD frames with bit rate switch; none on classic CAN.
    pub data: Option<BitRate>,
}

/// How long a node stays at the bit rates of a switch without [SwitchStep::Keep], on its own clock from the moment
/// it switched. Then it returns to the bit rates it keeps over reboots.
pub const SWITCH_TRIAL: Millis<u16> = Millis::new(4000);

/// A step of a bit-rate switch of the whole bus, after every node staged it with [BusNode::switch_bit_rate].
// --8<-- [start:switch_step]
#[derive_shrink_wrap(
    borrowed,
    owned(feature = "std"),
    sized,
    ww_repr = u4,
    derive(Copy, Clone, Debug, PartialEq, Eq, Hash),
    cfg_attr_borrowed(feature = "defmt", derive(defmt::Format))
)]
pub enum SwitchStep {
    /// Switch at the time staged. A node already at the new bit rates answers this too: it is there.
    Commit = 0,
    /// Every node is at the new bit rates: keep them over reboots.
    Keep = 1,
    /// The bus doesn't switch: forget the staged switch, or return from it.
    CallOff = 2,
}
// --8<-- [end:switch_step]

// --8<-- [start:roles]
/// The role every node of a Chorus bus serves: its node info, and its configuration by unique id.
///
/// [BusNode::set_node_id] and [BusNode::set_bit_rate] are sent to All and name the node by its [UniqueId]: a node
/// that has no node id yet, or one at the wrong bit rate alone with a host on a bench, takes them too. Every other
/// node ignores them.
#[ww_trait]
#[effect(edit)]
pub trait BusNode {
    /// What the node tells about itself, read by a roll call to All.
    property!(ro info: NodeInfo<'i>);

    /// The node with `unique_id` takes the node id `node` and keeps it over reboots, with who gave it. The allocator
    /// sends it in answer to [Allocator::allocate] with [IdOrigin::Allocated], which a node with a fixed id refuses; a
    /// host sends it with [IdOrigin::Set] to re-address a node. Sessions to the node's old id end. A node that takes
    /// a fixed id listens first whether another board has it, and answers once it uses the id.
    #[effect(edit, persist, reset)]
    fn set_node_id(unique_id: UniqueId, node: NodeId, origin: IdOrigin);

    /// The node with `unique_id` takes the bit rates `rates` and keeps them over reboots, from the end of this
    /// message on.
    #[effect(edit, persist, reset)]
    fn set_bit_rate(unique_id: UniqueId, rates: BusBitRates);

    /// Stages a switch of the whole bus to the bit rates `rates`. It is sent to All inside a timed request, whose
    /// time names the switch in [BusNode::switch_step]. It changes nothing by itself: a node that gets no
    /// [SwitchStep::Commit] before that time forgets it.
    #[effect(edit)]
    fn switch_bit_rate(rates: BusBitRates);

    /// The next step of the switch staged for the shared time `t`, sent to All. A committed node switches at `t` on
    /// trial: without [SwitchStep::Keep] it returns to its old bit rates after [SWITCH_TRIAL]. A node that doesn't
    /// have that switch refuses [SwitchStep::Commit] and [SwitchStep::Keep].
    #[effect(edit, persist, reset)]
    fn switch_step(t: UnixMicros<u64>, step: SwitchStep);
}

/// The role that hands out node ids to the nodes of a bus that have none, served by the host or by one node.
///
/// It keeps a table from unique id to node id, so a board gets the same node id each time it asks.
#[ww_trait]
#[effect(edit)]
pub trait Allocator {
    /// A node without a node id asks for one, from an anonymous source address to the allocator address, with no
    /// reply. The allocator answers with [BusNode::set_node_id] to All. `preferred` is the id the node had last,
    /// if it knows one.
    fn allocate(unique_id: UniqueId, preferred: Option<NodeId>);

    /// The board `unique_id` has the fixed id `node`, and another board uses it. The board sends nothing as `node` and
    /// repeats this from an anonymous source address every 1 to 2.05 s, with no reply, until a person gives it another
    /// id with [BusNode::set_node_id].
    fn id_conflict(unique_id: UniqueId, node: NodeId);
}
// --8<-- [end:roles]

/// How long the frames of a node wait before they go on the bus (TR-50): an optional part of a node's own API, for
/// debugging a bus. A node on several buses mounts it once for each, in an array.
///
/// ```ignore
/// #[optional]
/// ww_impl!(tx_waits: ww_chorus_api::TxWaits);
/// ```
// --8<-- [start:tx_waits]
#[ww_trait]
pub trait TxWaits {
    /// The numbers of the frames of one priority, 0 the lowest and 7 the highest, since the node started or since
    /// [TxWaits::reset].
    property!(ro waits[]: PriorityWaits<'i>);

    /// Starts the numbers of all priorities again at zero.
    #[effect(edit)]
    fn reset();
}
// --8<-- [end:tx_waits]

/// Which schedule a node sends by and what became of its slots (CBUS-23): an optional part of a node's own API, for
/// debugging a bus. `ww bus schedule` reads it from every node of a bus.
///
/// ```ignore
/// #[optional]
/// ww_impl!(schedule: ww_chorus_api::SlotSchedule);
/// ```
// --8<-- [start:slot_schedule]
#[ww_trait]
pub trait SlotSchedule {
    /// The hash of the node's schedule table: equal on two nodes that send by the same one.
    property!(ro hash: ScheduleHash);

    /// Whether the node sends in its slots at the moment, or why it doesn't.
    property!(ro sending: Sending);

    /// What became of each of the node's own slots since it started, the first one of a cycle first. The counts wrap:
    /// a reader takes differences.
    property!(ro slots[]: SlotReport);
}
// --8<-- [end:slot_schedule]

/// How a node publishes the values that have a slot.
#[derive_shrink_wrap(
    borrowed,
    owned(feature = "std"),
    ww_repr = u4,
    derive(Copy, Clone, Debug, PartialEq, Eq),
    cfg_attr_borrowed(feature = "defmt", derive(defmt::Format))
)]
pub enum Sending {
    /// In its slots.
    Slots,
    /// As ordinary messages, once in each period.
    Ordinary(Cause),
}

/// Why a node doesn't send in its slots.
#[derive_shrink_wrap(
    borrowed,
    owned(feature = "std"),
    ww_repr = u4,
    derive(Copy, Clone, Debug, PartialEq, Eq, Hash),
    cfg_attr_borrowed(feature = "defmt", derive(defmt::Format))
)]
pub enum Cause {
    /// A later cycle decides: the timer interrupt has not run yet, the shared clock came, went or jumped, or the node
    /// is still handing an ordinary message to its driver.
    Waiting = 0,
    /// The node was not told the bit rates of its bus.
    BusUnknown = 1,
    /// The node has no node id.
    NoNodeId = 2,
    /// The table is made for the other one of classic CAN and CAN FD.
    OtherFormat = 3,
    /// The CAN FD frames stay at the nominal bit rate, and the slots are too short for that.
    NoRateSwitch = 4,
    /// A bit rate is below those the table is made for.
    TooSlow = 5,
    /// The node has more slots than its firmware has room for.
    TooManySlots = 6,
    /// The node's clock doesn't have the bus's time.
    NoClock = 7,
    /// The node's clock may be further from the bus's time than a schedule allows.
    ClockOff = 8,
}

/// What became of one of a node's slots.
#[derive_shrink_wrap(
    borrowed,
    owned(feature = "std"),
    derive(Copy, Clone, Debug, PartialEq, Eq),
    cfg_attr_borrowed(feature = "defmt", derive(defmt::Format))
)]
pub struct SlotReport {
    /// The slot's place in the node's table.
    pub slot: Index<units::ScheduleSlot, u16>,
    /// When the slot starts, from the start of a cycle.
    pub start: Micros<UNib32>,
    /// Frames given to the controller.
    pub sent: Fixed<Frame, One, UNib32>,
    /// Those of [SlotReport::sent] that came later in their slot than a frame may start.
    pub late: Fixed<Frame, One, UNib32>,
    /// Slots left empty: there was no new value, or it was older than one period.
    pub empty: Fixed<Frame, One, UNib32>,
    /// Slots not sent, because the node's interrupt came after the end of the block, or the node lost its id or clock
    /// or changed its groups in it.
    pub skipped: Fixed<Frame, One, UNib32>,
    /// Those of [SlotReport::sent] that no bus of the node sent before the block closed.
    pub not_sent: Fixed<Frame, One, UNib32>,
    /// Those of [SlotReport::sent] beside which the node sent a stop, so they may have been late. A node does not see
    /// the stops of other nodes.
    pub delayed: Fixed<Frame, One, UNib32>,
}

/// How long the frames of one priority waited.
#[derive_shrink_wrap(owned(feature = "std"), derive(Clone, Debug, PartialEq, Eq))]
pub struct PriorityWaits<'i> {
    /// Frames that went out and whose start on the wire is known. The times below are theirs.
    pub started: Fixed<Frame, One, UNib32>,
    /// Frames that never went out: cancelled, or without room in the controller for too long.
    pub never_sent: Fixed<Frame, One, UNib32>,
    /// Frames that went out at an unknown time, because the controller lost the event that tells it.
    pub events_lost: Fixed<Frame, One, UNib32>,
    /// The frame that waited longest.
    pub longest: Option<LongestWait>,
    /// The waits before the controller took the frame: it had no room.
    pub before: RefVec<'i, WaitBucket>,
    /// The waits in the controller: other frames went first, or an attempt failed and was repeated.
    pub in_controller: RefVec<'i, WaitBucket>,
}

/// How many frames waited at least `from`, and less than twice that. A bucket without frames is not sent.
#[derive_shrink_wrap(
    borrowed,
    owned(feature = "std"),
    self_describing,
    derive(Copy, Clone, Debug, PartialEq, Eq),
    cfg_attr_borrowed(feature = "defmt", derive(defmt::Format))
)]
pub struct WaitBucket {
    /// The shortest wait of the bucket. The first bucket starts at 0 and ends where the second one starts, at a power
    /// of two. The node's last bucket has no end.
    pub from: Micros<UNib32>,
    /// The frames in it.
    pub frames: Fixed<Frame, One, UNib32>,
}

/// The frame that waited longest.
#[derive_shrink_wrap(
    borrowed,
    owned(feature = "std"),
    derive(Copy, Clone, Debug, PartialEq, Eq),
    cfg_attr_borrowed(feature = "defmt", derive(defmt::Format))
)]
pub struct LongestWait {
    /// The identifier it had on the bus.
    pub id: CanFrameId,
    /// How long it waited before the controller took it.
    pub before: Micros<UNib32>,
    /// How long it waited in the controller, until its start on the wire.
    pub in_controller: Micros<UNib32>,
}

/// The 29-bit identifier of a CAN frame, the highest byte first, so that tools show the digits a bus monitor shows.
#[derive_shrink_wrap(
    borrowed,
    owned(feature = "std"),
    transparent,
    derive(Copy, Clone, Debug, PartialEq, Eq, Hash),
    cfg_attr_borrowed(feature = "defmt", derive(defmt::Format))
)]
pub struct CanFrameId(pub [u8; 4]);

impl CanFrameId {
    /// The bytes of the identifier `raw`.
    pub const fn from_raw(raw: u32) -> Self {
        CanFrameId(raw.to_be_bytes())
    }

    /// The identifier as a number.
    pub const fn to_raw(self) -> u32 {
        u32::from_be_bytes(self.0)
    }
}

/// The arguments of the roles' methods as a request's `args` holds them, the same struct `ww_codegen!` generates
/// for each method: a node serves the roles itself, without generated dispatch, and the allocator builds its
/// answer from them. `tests/it/roles.rs` of `ww_chorus` checks them against the generated server.
pub mod args {
    use super::*;

    /// The items of [BusNode] by resource index, as a request's path names them (a raw protocol field).
    pub mod bus_node {
        /// [BusNode::info](super::super::BusNode::info).
        pub const INFO: u32 = 0;
        /// [BusNode::set_node_id](super::super::BusNode::set_node_id).
        pub const SET_NODE_ID: u32 = 1;
        /// [BusNode::set_bit_rate](super::super::BusNode::set_bit_rate).
        pub const SET_BIT_RATE: u32 = 2;
        /// [BusNode::switch_bit_rate](super::super::BusNode::switch_bit_rate).
        pub const SWITCH_BIT_RATE: u32 = 3;
        /// [BusNode::switch_step](super::super::BusNode::switch_step).
        pub const SWITCH_STEP: u32 = 4;
    }

    /// The items of [Allocator] by resource index (a raw protocol field).
    pub mod allocator {
        /// [Allocator::allocate](super::super::Allocator::allocate).
        pub const ALLOCATE: u32 = 0;
        /// [Allocator::id_conflict](super::super::Allocator::id_conflict).
        pub const ID_CONFLICT: u32 = 1;
    }

    /// [BusNode::set_node_id]'s arguments.
    #[derive_shrink_wrap(
        borrowed,
        owned(feature = "std"),
        derive(Copy, Clone, Debug, PartialEq, Eq),
        cfg_attr_borrowed(feature = "defmt", derive(defmt::Format))
    )]
    pub struct SetNodeIdArgs {
        pub unique_id: UniqueId,
        pub node: NodeId,
        pub origin: IdOrigin,
    }

    /// [BusNode::set_bit_rate]'s arguments.
    #[derive_shrink_wrap(
        borrowed,
        owned(feature = "std"),
        derive(Copy, Clone, Debug, PartialEq, Eq),
        cfg_attr_borrowed(feature = "defmt", derive(defmt::Format))
    )]
    pub struct SetBitRateArgs {
        pub unique_id: UniqueId,
        pub rates: BusBitRates,
    }

    /// [BusNode::switch_bit_rate]'s arguments.
    #[derive_shrink_wrap(
        borrowed,
        owned(feature = "std"),
        derive(Copy, Clone, Debug, PartialEq, Eq),
        cfg_attr_borrowed(feature = "defmt", derive(defmt::Format))
    )]
    pub struct SwitchBitRateArgs {
        pub rates: BusBitRates,
    }

    /// [BusNode::switch_step]'s arguments.
    #[derive_shrink_wrap(
        borrowed,
        owned(feature = "std"),
        derive(Copy, Clone, Debug, PartialEq, Eq),
        cfg_attr_borrowed(feature = "defmt", derive(defmt::Format))
    )]
    pub struct SwitchStepArgs {
        pub t: UnixMicros<u64>,
        pub step: SwitchStep,
    }

    /// [Allocator::allocate]'s arguments.
    #[derive_shrink_wrap(
        borrowed,
        owned(feature = "std"),
        derive(Copy, Clone, Debug, PartialEq, Eq),
        cfg_attr_borrowed(feature = "defmt", derive(defmt::Format))
    )]
    pub struct AllocateArgs {
        pub unique_id: UniqueId,
        pub preferred: Option<NodeId>,
    }

    /// [Allocator::id_conflict]'s arguments.
    #[derive_shrink_wrap(
        borrowed,
        owned(feature = "std"),
        derive(Copy, Clone, Debug, PartialEq, Eq),
        cfg_attr_borrowed(feature = "defmt", derive(defmt::Format))
    )]
    pub struct IdConflictArgs {
        pub unique_id: UniqueId,
        pub node: NodeId,
    }
}
