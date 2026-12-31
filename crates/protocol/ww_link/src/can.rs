//! The bus link on CAN: [CanFraming] (classic CAN) and [CanFdFraming] (CAN FD), and the 29-bit identifier ([CanId])
//! that carries a frame's priority, its framer head ([CanHeadBits]), its destination and source, and a transfer
//! count.
//!
//! | Bits  | Field                                                                                    |
//! |-------|------------------------------------------------------------------------------------------|
//! | 28-26 | priority, 0 the most urgent: [Priority] level `l` is `7 - l`                            |
//! | 25-24 | channel, the head's `uu`: user kind 0..=2, or 3 with the user kind in the first byte    |
//! | 23    | always 1, so that Cyphal nodes discard the frame                                         |
//! | 22-21 | the head's `mm`: Full, Start, Continue or End                                            |
//! | 20    | packed: a CAN FD frame with in-band heads, several messages (0 on classic CAN)          |
//! | 19-13 | destination: a node 0x01..=0x3F, a group 0x60..=0x7D, the allocator 0x7E, everyone 0x7F |
//! | 12-6  | source                                                                                   |
//! | 5-0   | transfer count, per source and priority                                                  |
//!
//! On classic CAN the DLC gives a frame's length, so a Full or a Continue fills all 8 bytes of a classic frame, a
//! Start 6 after its 2-byte total length and an End 6 before the CRC-16 of the whole message (split messages only).
//!
//! On CAN FD the DLC gives only a step (12, 16, 20, 24, 32, 48 or 64 bytes above 8), so a frame keeps its heads in
//! band ([CanFdHead]) and sets the packed bit. It holds as many messages as fit, and zero bytes pad it to the
//! length of its DLC. The identifier's head bits repeat those of the frame's first piece. A bus carries one form:
//! a receiver drops frames of the other one.
//!
//! A bxCAN controller in priority mode (TXFP = 0) sends its mailboxes lowest ID first, so the frames of a split
//! message overtake each other where the count wraps from 63 to 0: a driver for it sends in request order (TXFP = 1).
//! `ww_can_sim`'s `priority_order_breaks_a_message_where_the_count_wraps` shows the reordering.
//!
//! Both ends of a link, node and host, keep the same state: a [CanTransmitter] stamps each frame's count, a
//! [CanReceiver] keeps the frames to its node, drops repeats and finds gaps with a count table ([RxCounts]), and
//! counts what it drops ([CanStats]).
//!
//! A node without a node id sends from an anonymous source ([AnonymousId]) to the allocator and listens to frames to
//! every node (CBUS-2). A receiver takes a frame from its own node id only on Data1, where Chorus heartbeats travel:
//! another node that took the same id shows up there.

pub mod redundant;

use core::marker::PhantomData;
use ww_framer::can::{CanFdHead, CanHead, CanHeadBits};

use ww_framer::crc::{Crc16Usb, CrcChecksum};
use ww_framer::prefix::NopPrefix;
use ww_framer::traits::{MessageKind, NopTail};

use crate::{Framing, Kind, OutOfBand};
use wire_weaver::Priority;

/// The head bits go in the identifier, the length is the DLC: one message per frame, see [CanHead].
pub type CanLinkHead = CanHead;
/// CRC-16 on split messages: CAN checks every frame itself, the CRC catches a lost or reordered frame of a message.
pub type CanChecksum = CrcChecksum<Crc16Usb>;
/// Frames keep their boundaries, no delimiter.
pub type CanTail = NopTail;
/// No prefix: the identifier's count tells lost and repeated frames apart.
pub type CanPrefix = NopPrefix;

/// Classic CAN: one message, or one piece of it, per frame, its head in the identifier ([CanId]).
pub struct CanFraming;

impl Framing for CanFraming {
    type Head = CanLinkHead;
    type Checksum = CanChecksum;
    type Tail = CanTail;
    type Prefix = CanPrefix;
}

/// CAN FD: the heads in band ([CanFdHead]), as many messages per frame as fit, the frame padded with zero bytes to
/// the length of its DLC, see the [module docs](self).
pub struct CanFdFraming;

impl Framing for CanFdFraming {
    type Head = CanFdHead;
    type Checksum = CanChecksum;
    type Tail = CanTail;
    type Prefix = CanPrefix;
}

/// A form of the bus link's frames on CAN: [CanFraming] on classic CAN, [CanFdFraming] on CAN FD.
pub trait CanForm: Framing {
    /// The longest frame, in bytes.
    const FRAME_LEN: usize;
    /// Whether a frame keeps its heads in band and holds several messages: the identifier's packed bit.
    const PACKED: bool;

    /// The head bits of the identifier of `frame`, which the framer sent with `out_of_band`.
    fn id_head(frame: &[u8], out_of_band: OutOfBand<Self>) -> CanHeadBits;

    /// What the framer takes of a received frame's identifier head bits ([Delivery::head]).
    fn out_of_band(head: CanHeadBits) -> OutOfBand<Self>;
}

impl CanForm for CanFraming {
    const FRAME_LEN: usize = CLASSIC_FRAME_LEN;
    const PACKED: bool = false;

    #[inline(always)]
    fn id_head(_frame: &[u8], out_of_band: CanHeadBits) -> CanHeadBits {
        out_of_band
    }

    #[inline(always)]
    fn out_of_band(head: CanHeadBits) -> CanHeadBits {
        head
    }
}

impl CanForm for CanFdFraming {
    const FRAME_LEN: usize = FD_FRAME_LEN;
    const PACKED: bool = true;

    /// The `mm` and `uu` bits of the first piece's head, its first byte (`mmuu_....`).
    #[inline(always)]
    fn id_head(frame: &[u8], _: ()) -> CanHeadBits {
        let first = frame.first().copied().unwrap_or_default();
        CanHeadBits::from_bits(first >> 4)
    }

    /// Nothing: the heads are in the frame.
    #[inline(always)]
    fn out_of_band(_head: CanHeadBits) {}
}

/// Payload bytes of a classic CAN frame.
pub const CLASSIC_FRAME_LEN: usize = 8;
/// Payload bytes of the longest CAN FD frame.
pub const FD_FRAME_LEN: usize = ww_framer::can::FD_FRAME_LEN;

/// Destination of a frame for every node.
pub const ALL: u8 = 0x7F;
/// Destination of a frame for the node id allocator.
pub const ALLOCATOR: u8 = 0x7E;
/// The first group address; groups go up to 0x7D.
pub const FIRST_GROUP: u8 = 0x60;

/// The last group address.
pub const LAST_GROUP: u8 = 0x7D;

const ADDRESS_MASK: u32 = 0x7F;
const COUNT_MASK: u32 = 0x3F;
const OURS: u32 = 1 << 23;

/// A frame's 29-bit identifier, see the [module docs](self).
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
#[cfg_attr(feature = "defmt", derive(defmt::Format))]
pub struct CanId {
    pub priority: Priority,
    pub head: CanHeadBits,
    /// A CAN FD frame with its heads in-band; false on classic CAN.
    pub packed: bool,
    /// 7 bits.
    pub destination: u8,
    /// 7 bits.
    pub source: u8,
    /// 6 bits, counted per source and priority, wrapping.
    pub count: u8,
}

impl CanId {
    /// The 29-bit identifier.
    pub fn to_raw(self) -> u32 {
        u32::from(7 - self.priority.level()) << 26
            | u32::from(self.head.channel & 0b11) << 24
            | OURS
            | u32::from(self.head.kind as u8) << 21
            | u32::from(self.packed) << 20
            | (u32::from(self.destination) & ADDRESS_MASK) << 13
            | (u32::from(self.source) & ADDRESS_MASK) << 6
            | (u32::from(self.count) & COUNT_MASK)
    }

    /// From a 29-bit identifier (higher bits are ignored); None for a frame that isn't the bus link's (bit 23 clear).
    pub fn from_raw(raw: u32) -> Option<Self> {
        if raw & OURS == 0 {
            return None;
        }
        let bits = |shift: u32, mask: u32| ((raw >> shift) & mask) as u8;
        Some(CanId {
            priority: Priority::saturating(7 - bits(26, 0b111)),
            head: CanHeadBits::from_bits(bits(21, 0b11) << 2 | bits(24, 0b11)),
            packed: raw & (1 << 20) != 0,
            destination: bits(13, ADDRESS_MASK),
            source: bits(6, ADDRESS_MASK),
            count: bits(0, COUNT_MASK),
        })
    }
}

/// An acceptance filter for a CAN controller: it takes a 29-bit identifier that equals `id` in the bits set in
/// `mask`. A node with [to_node](Self::to_node), [ALL](Self::ALL) and one [to_group](Self::to_group) for each group it is
/// in is not interrupted by frames for others: [CanFilters::of_node].
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
#[cfg_attr(feature = "defmt", derive(defmt::Format))]
pub struct CanFilter {
    pub id: u32,
    pub mask: u32,
}

impl CanFilter {
    /// The frames to every group and to every node, in one filter: the two top bits of the destination are set. It
    /// takes those to the allocator too, which [CanReceiver] drops.
    pub const MULTICAST: CanFilter = Self::to(FIRST_GROUP, FIRST_GROUP);
    /// The frames to every node.
    pub const ALL: CanFilter = Self::to(ALL, ADDRESS_MASK as u8);

    /// The frames to node `own` alone.
    pub const fn to_node(own: CanNodeId) -> Self {
        Self::to(own.0, ADDRESS_MASK as u8)
    }

    /// The frames to the group number `group`, from 0. None above the last one, [LAST_GROUP].
    pub const fn to_group(group: u8) -> Option<Self> {
        if group > LAST_GROUP - FIRST_GROUP {
            return None;
        }
        Some(Self::to(FIRST_GROUP + group, ADDRESS_MASK as u8))
    }

    const fn to(destination: u8, mask: u8) -> Self {
        CanFilter {
            id: OURS | (destination as u32) << 13,
            mask: OURS | (mask as u32) << 13,
        }
    }

    /// Whether a frame with the 29-bit identifier `id` passes.
    pub const fn accepts(self, id: u32) -> bool {
        (id ^ self.id) & self.mask == 0
    }
}

/// The acceptance filters of one node, at most `N`: as many as its CAN controller has room for.
#[derive(Copy, Clone, Debug)]
#[cfg_attr(feature = "defmt", derive(defmt::Format))]
pub struct CanFilters<const N: usize> {
    filters: [CanFilter; N],
    len: usize,
}

impl<const N: usize> CanFilters<N> {
    /// Takes the frames to `own`, to every node and to the group numbers `groups`, from 0.
    ///
    /// When there are more groups than places, it takes the frames to all groups ([CanFilter::MULTICAST]): the node wakes
    /// for more of them, and misses none. `own` is `None` for a node without a node id. Set the filters again when the node
    /// joins another group.
    pub fn of_node(own: Option<CanNodeId>, groups: impl IntoIterator<Item = u8>) -> Self {
        const { assert!(N >= 2, "one place for the node and one for all others") };
        let mut taken = CanFilters {
            filters: [CanFilter::ALL; N],
            len: 0,
        };
        if let Some(own) = own {
            taken.push(CanFilter::to_node(own));
        }
        let shared = taken.len;
        taken.push(CanFilter::ALL);
        for group in groups {
            let has_room = CanFilter::to_group(group).is_some_and(|filter| taken.push(filter));
            if !has_room {
                taken.len = shared;
                taken.push(CanFilter::MULTICAST);
                break;
            }
        }
        taken
    }

    /// False when it is full.
    fn push(&mut self, filter: CanFilter) -> bool {
        let Some(place) = self.filters.get_mut(self.len) else {
            return false;
        };
        *place = filter;
        self.len += 1;
        true
    }

    /// The filters, in any order.
    pub fn as_slice(&self) -> &[CanFilter] {
        self.filters.get(..self.len).unwrap_or(&self.filters)
    }
}

/// The first node id: 0 is reserved.
pub const FIRST_NODE: u8 = 0x01;
/// The last node id: 0x40..=0x5F are reserved.
pub const LAST_NODE: u8 = 0x3F;
/// The first anonymous source, the pseudo-id of a node without a node id; they go up to 0x7F.
pub const FIRST_ANONYMOUS: u8 = 0x60;
/// The last anonymous source.
pub const LAST_ANONYMOUS: u8 = 0x7F;
/// Priority levels the identifier carries.
pub const PRIORITY_LEVELS: usize = 8;

/// A node's id on a CAN bus, [FIRST_NODE]..=[LAST_NODE]: the source of its frames and the destination of frames to
/// it alone. A host has one too.
#[derive(Copy, Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
#[cfg_attr(feature = "defmt", derive(defmt::Format))]
pub struct CanNodeId(u8);

impl CanNodeId {
    /// None outside [FIRST_NODE]..=[LAST_NODE].
    pub const fn new(id: u8) -> Option<Self> {
        if id >= FIRST_NODE && id <= LAST_NODE {
            Some(CanNodeId(id))
        } else {
            None
        }
    }

    /// The 7-bit address.
    pub const fn get(self) -> u8 {
        self.0
    }
}

/// The source of a node without a node id, [FIRST_ANONYMOUS]..=[LAST_ANONYMOUS]: it sends only to the allocator
/// ([ALLOCATOR]). Two nodes that pick the same one garble each other's split messages, which then fail their CRC:
/// each tries again with another one.
#[derive(Copy, Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
#[cfg_attr(feature = "defmt", derive(defmt::Format))]
pub struct AnonymousId(u8);

impl AnonymousId {
    /// None outside [FIRST_ANONYMOUS]..=[LAST_ANONYMOUS].
    pub const fn new(id: u8) -> Option<Self> {
        if id >= FIRST_ANONYMOUS && id <= LAST_ANONYMOUS {
            Some(AnonymousId(id))
        } else {
            None
        }
    }

    /// The anonymous source that the low 5 bits of `bits` pick, from a random number or a hash of the unique id.
    pub const fn from_bits(bits: u32) -> Self {
        AnonymousId(FIRST_ANONYMOUS | (bits & 0x1F) as u8)
    }

    /// The 7-bit address.
    pub const fn get(self) -> u8 {
        self.0
    }
}

/// The source of a frame: a node id, or the anonymous source of a node without one.
#[derive(Copy, Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
#[cfg_attr(feature = "defmt", derive(defmt::Format))]
pub enum SourceId {
    Node(CanNodeId),
    Anonymous(AnonymousId),
}

impl SourceId {
    /// The source of the 7-bit `address`, None for one that is neither a node id nor anonymous.
    pub const fn new(address: u8) -> Option<Self> {
        if let Some(node) = CanNodeId::new(address) {
            Some(SourceId::Node(node))
        } else if let Some(anonymous) = AnonymousId::new(address) {
            Some(SourceId::Anonymous(anonymous))
        } else {
            None
        }
    }

    /// The 7-bit address.
    pub const fn get(self) -> u8 {
        match self {
            SourceId::Node(node) => node.get(),
            SourceId::Anonymous(anonymous) => anonymous.get(),
        }
    }

    /// The node id, None for an anonymous source.
    pub const fn node(self) -> Option<CanNodeId> {
        match self {
            SourceId::Node(node) => Some(node),
            SourceId::Anonymous(_) => None,
        }
    }
}

impl From<CanNodeId> for SourceId {
    fn from(node: CanNodeId) -> Self {
        SourceId::Node(node)
    }
}

/// The class of `priority` among `LEVELS` classes of neighbouring levels, and the place of its level in the class.
/// Classes split the 8 levels evenly, the lowest levels in class 0: `LEVELS = 8` is one level per class, `LEVELS = 3`
/// gives the classes 0..=2, 3..=5 and 6..=7.
pub const fn priority_class<const LEVELS: usize>(priority: Priority) -> (u8, u8) {
    let class = class_among(priority, LEVELS);
    let first = (class * PRIORITY_LEVELS).div_ceil(LEVELS);
    (class as u8, (priority.level() as usize - first) as u8)
}

const fn class_among(priority: Priority, levels: usize) -> usize {
    priority.level() as usize * levels / PRIORITY_LEVELS
}

/// The fewest classes a receiver may keep ([RxCounts]).
const LEVELS_MIN: usize = 3;

/// Whether a sender may send a one-frame message of `urgent` between the frames of a split message of `split`
/// (TR-35): the two are in different classes ([priority_class]) for every receiver, however many classes it keeps, so
/// each one goes on assembling the split message. [Priority::URGENT] may pass [Priority::NORMAL] and below.
///
/// A receiver needs no framer slot for the urgent message: it is read past the split one, see
/// [FramedRx](ww_framer::FramedRx#senders).
pub const fn may_overtake(urgent: Priority, split: Priority) -> bool {
    if !urgent.is_urgent() || urgent.level() <= split.level() {
        return false;
    }
    let mut levels = LEVELS_MIN;
    while levels <= PRIORITY_LEVELS {
        if class_among(urgent, levels) == class_among(split, levels) {
            return false;
        }
        levels += 1;
    }
    true
}

/// The transfer counts of a sender, one per priority level: each frame takes the next count of its level, whatever
/// its destination.
#[derive(Clone, Debug, Default)]
pub struct TxCounts([u8; PRIORITY_LEVELS]);

impl TxCounts {
    pub const fn new() -> Self {
        TxCounts([0; PRIORITY_LEVELS])
    }

    /// Counts that start at `first`, one per level (6 bits each, higher bits are dropped). A host starts at random
    /// counts, so that its first frame after a restart is not taken for a repeat of its last one.
    pub const fn starting_at(first: [u8; PRIORITY_LEVELS]) -> Self {
        let mut counts = [0; PRIORITY_LEVELS];
        let mut level = 0;
        while level < PRIORITY_LEVELS {
            counts[level] = first[level] & COUNT_MASK as u8;
            level += 1;
        }
        TxCounts(counts)
    }

    /// The count of the next frame of `priority`.
    pub fn next(&mut self, priority: Priority) -> u8 {
        let count = &mut self.0[usize::from(priority.level())];
        let this = *count;
        *count = (this + 1) & COUNT_MASK as u8;
        this
    }
}

/// The sender of a frame as a receiver reassembles its messages: its source and the class of its priority (see
/// [priority_class]). A sender ends a split message before it starts another one, and lets only one-frame messages of
/// another class pass it ([may_overtake]), so a class never holds two split messages at once.
#[derive(Copy, Clone, Debug, PartialEq, Eq, Hash)]
#[cfg_attr(feature = "defmt", derive(defmt::Format))]
pub struct CanSender {
    /// The source: a node, or a node without a node id when the receiver takes frames to the allocator.
    pub source: SourceId,
    pub class: u8,
}

/// What a receiver makes of a frame's transfer count, see [RxCounts::check].
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
#[cfg_attr(feature = "defmt", derive(defmt::Format))]
pub enum Sequence {
    /// The count after the last one of the sender's level, or the sender's first frame.
    Next,
    /// The same count, level and content as the last frame: CAN's double reception, the frame is dropped.
    Duplicate,
    /// Frames are missing before this one: sent to other nodes, or lost. Also when exactly 63 are, and the count is the
    /// last one again. A split message being assembled for the
    /// sender's class is incomplete.
    Gap,
    /// The sender's class went on with another level than its last frame's, whose count says nothing about this
    /// one's. A sender mixes no other level of a class into a split message, so this frame starts a message unless
    /// frames were lost.
    Switched,
}

/// An [RxCounts] entry of a class no frame came in yet: its level offset 3 is past the largest (2).
const UNHEARD: u8 = 0xFF;

/// The last transfer count heard per source and priority class, a byte each: `SOURCES` sources from address 0
/// (64 covers every node id) and `LEVELS` classes (3..=8, see [priority_class]). With each goes a [FrameHash]. A host
/// keeps 64 x 8 (1.5 KB), a node that only talks to a few hosts fewer.
///
/// Counts run per level and the entry keeps the level's place in its class beside the count, so frames of two
/// levels of one class are never taken for duplicates.
///
/// A count comes back after 64 frames, and those between may have gone to other nodes. So a frame with the count last heard
/// is a repeat only when its hash is the same too. No time decides: a sender that left the bus with a frame half
/// acknowledged repeats it when it is back.
#[derive(Clone, Debug)]
pub struct RxCounts<const SOURCES: usize, const LEVELS: usize> {
    last: [[u8; LEVELS]; SOURCES],
    hashes: [[FrameHash; LEVELS]; SOURCES],
}

/// 16 bits of a frame's destination, head and data, to tell a repeat, which has the same, from a new frame.
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
#[cfg_attr(feature = "defmt", derive(defmt::Format))]
pub struct FrameHash(u16);

impl FrameHash {
    /// Of the frame with the 29-bit identifier `id`.
    pub fn new(id: u32, data: &[u8]) -> Self {
        // one multiplication for each word: a Cortex-M0+ has it in one cycle, and no carry-less one
        const ODD: u32 = 0x9E37_79B1;
        let mix = |hash: u32, word: u32| (hash.rotate_left(5) ^ word).wrapping_mul(ODD);
        let (words, rest) = data.as_chunks::<4>();
        let start = mix(data.len() as u32, id);
        let hash = words
            .iter()
            .fold(start, |hash, word| mix(hash, u32::from_le_bytes(*word)));
        let hash = rest
            .iter()
            .fold(hash, |hash, byte| mix(hash, u32::from(*byte)));
        FrameHash((hash >> 16) as u16)
    }
}

impl<const SOURCES: usize, const LEVELS: usize> Default for RxCounts<SOURCES, LEVELS> {
    fn default() -> Self {
        Self::new()
    }
}

impl<const SOURCES: usize, const LEVELS: usize> RxCounts<SOURCES, LEVELS> {
    pub const fn new() -> Self {
        const {
            assert!(
                LEVELS >= LEVELS_MIN && LEVELS <= PRIORITY_LEVELS,
                "a class holds at most 3 levels, so that a level's offset fits 2 bits"
            );
            assert!(SOURCES <= 128, "a source address is 7 bits");
        };
        RxCounts {
            last: [[UNHEARD; LEVELS]; SOURCES],
            hashes: [[FrameHash(0); LEVELS]; SOURCES],
        }
    }

    /// Takes in the count and the hash of a frame of `source` and `priority`; None for a source past the table.
    pub fn check(
        &mut self,
        source: u8,
        priority: Priority,
        count: u8,
        hash: FrameHash,
    ) -> Option<Sequence> {
        let (class, offset) = priority_class::<LEVELS>(priority);
        let (source, class) = (usize::from(source), usize::from(class));
        let entry = self.last.get_mut(source)?.get_mut(class)?;
        let before = core::mem::replace(self.hashes.get_mut(source)?.get_mut(class)?, hash);
        let heard = offset << 6 | (count & COUNT_MASK as u8);
        let sequence = if *entry == UNHEARD {
            Sequence::Next
        } else if *entry == heard && before == hash {
            Sequence::Duplicate
        } else if *entry >> 6 != offset {
            Sequence::Switched
        } else if (*entry + 1) & COUNT_MASK as u8 == heard & COUNT_MASK as u8 {
            Sequence::Next
        } else {
            Sequence::Gap
        };
        *entry = heard;
        Some(sequence)
    }

    /// Forgets the counts of `source` in every class but `kept`. Its next frame in each of them is no repeat and shows
    /// no gap.
    pub fn forget(&mut self, source: u8, kept: u8) {
        let Some(classes) = self.last.get_mut(usize::from(source)) else {
            return;
        };
        for (class, last) in classes.iter_mut().enumerate() {
            if class != usize::from(kept) {
                *last = UNHEARD;
            }
        }
    }
}

/// What a bus link receiver counted, see [CanReceiver]. Wrap around at `u32::MAX`.
#[derive(Copy, Clone, Debug, Default, PartialEq, Eq)]
#[cfg_attr(feature = "defmt", derive(defmt::Format))]
pub struct CanStats {
    /// Frames the controller lost to a full receive FIFO (M_CAN `RF0L`, bxCAN `FOVR`), as its driver reports them.
    pub rx_lost: u32,
    /// Repeats ([Sequence::Duplicate]). They are dropped, except for a stop to several nodes, which counts here and is
    /// delivered again, see [CanReceiver].
    pub duplicates: u32,
    /// Frames after a gap in their sender's counts ([Sequence::Gap]): frames to other destinations, or lost ones.
    pub gaps: u32,
    /// Frames of other protocols: a standard identifier, bit 23 clear (Cyphal), a frame of the other form (packed
    /// on classic CAN, not packed on CAN FD) or too long.
    pub foreign: u32,
    /// Frames of the bus link for another destination, from a source that is no node id, from an anonymous source to
    /// another destination than the allocator, or from this node's own id on another channel than Data1.
    pub not_for_us: u32,
    /// Frames from this node's own id, on any channel and to any destination: another sender has the id too. Those that
    /// are dropped count in `not_for_us` as well.
    pub own_source: u32,
}

/// A frame of the bus link for this receiver, see [CanReceiver::receive].
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
#[cfg_attr(feature = "defmt", derive(defmt::Format))]
pub struct Delivery {
    pub sender: CanSender,
    /// Whom it was sent to: this node, [ALL], or a group (see [CanReceiver::with_groups]).
    pub destination: u8,
    pub priority: Priority,
    /// The framer head's bits, for the framer with the frame.
    pub head: CanHeadBits,
    /// Frames of the sender's class are missing before this one: the framer drops the class's split message
    /// (`abort`) before it takes this frame.
    pub gap: bool,
}

/// Whether a frame is a stop to several nodes. Not one to a single node: that is a call, and a repeat would run it twice.
fn is_published_stop(id: &CanId) -> bool {
    id.priority == Priority::HIGHEST
        && id.head.kind == MessageKind::Full
        && id.head.channel == Kind::Data1 as u8
        && matches!(id.destination, ALL | FIRST_GROUP..=LAST_GROUP)
}

/// The receiving end of the bus link on CAN, the same on a node and on a host: keeps the frames of form `F` for
/// this node, checks their counts ([RxCounts]) and counts what it drops ([CanStats]).
///
/// It takes frames to its node id and to [ALL], from node ids, and to the groups with
/// [with_groups](Self::with_groups). A node without a node id takes frames to [ALL] only.
/// With [with_allocator](Self::with_allocator) it takes frames to [ALLOCATOR] too, from anonymous sources as well.
/// A Data1 frame to [ALL] from its own node id is delivered with that id as its source: Chorus finds a node id taken
/// twice by the heartbeats of the other node.
///
/// A repeat is dropped, with one exception: a published stop, which is a whole message of level 7 on Data1 to [ALL] or to
/// a group. A node that starts again counts from 0 again, so its first stop can look like a repeat of its last one. Such
/// a stop is delivered each time it comes, and who takes it has to stand it twice.
pub struct CanReceiver<const SOURCES: usize, const LEVELS: usize, F = CanFraming> {
    own: Option<CanNodeId>,
    groups: bool,
    allocator: bool,
    counts: RxCounts<SOURCES, LEVELS>,
    stats: CanStats,
    _form: PhantomData<fn() -> F>,
}

impl<const SOURCES: usize, const LEVELS: usize, F: CanForm> CanReceiver<SOURCES, LEVELS, F> {
    /// A receiver for node `own`: it takes frames to `own` and to [ALL].
    pub const fn new(own: CanNodeId) -> Self {
        Self::with_own(Some(own))
    }

    /// A receiver for a node without a node id: it takes frames to [ALL].
    pub const fn unaddressed() -> Self {
        Self::with_own(None)
    }

    const fn with_own(own: Option<CanNodeId>) -> Self {
        CanReceiver {
            own,
            groups: false,
            allocator: false,
            counts: RxCounts::new(),
            stats: CanStats {
                rx_lost: 0,
                duplicates: 0,
                gaps: 0,
                foreign: 0,
                not_for_us: 0,
                own_source: 0,
            },
            _form: PhantomData,
        }
    }

    /// Takes the frames to every group too, for a node of a Chorus bus, which knows the groups it is in.
    #[must_use]
    pub const fn with_groups(mut self) -> Self {
        self.groups = true;
        self
    }

    /// Also takes frames to [ALLOCATOR], from node ids and anonymous sources: the receiver of the node id allocator.
    /// Anonymous sources need a count table of 128 sources.
    #[must_use]
    pub const fn with_allocator(mut self) -> Self {
        self.allocator = true;
        self
    }

    /// The node it receives for, None without a node id.
    pub fn own(&self) -> Option<CanNodeId> {
        self.own
    }

    /// Receives for node `own` from now on (None: a node without a node id), after an allocation or a conflict.
    pub fn set_own(&mut self, own: Option<CanNodeId>) {
        self.own = own;
    }

    /// What it counted so far.
    pub fn stats(&self) -> CanStats {
        self.stats
    }

    /// Counts `frames` the controller lost ([CanStats::rx_lost]).
    pub fn count_rx_lost(&mut self, frames: u32) {
        self.stats.rx_lost = self.stats.rx_lost.wrapping_add(frames);
    }

    /// Forgets the counts of `sender`, whose hello just arrived: it may have started again since its last frame, and
    /// its counts with it. The counts of the hello's own class stay, so a repeat of the hello is still dropped.
    pub fn session_started(&mut self, sender: CanSender) {
        self.counts.forget(sender.source.get(), sender.class);
    }

    /// Whether a frame of `id` from `source` is for this receiver, see the [type docs](Self).
    fn takes(&self, id: &CanId, source: SourceId) -> bool {
        let own = self.own.map(CanNodeId::get);
        let to_allocator = self.allocator && id.destination == ALLOCATOR;
        match source {
            SourceId::Anonymous(_) => to_allocator,
            SourceId::Node(node) if Some(node.get()) == own => {
                id.head.channel == Kind::Data1 as u8 && id.destination == ALL
            }
            SourceId::Node(_) => match id.destination {
                ALL => true,
                FIRST_GROUP..=LAST_GROUP => self.groups,
                destination => Some(destination) == own || to_allocator,
            },
        }
    }

    /// A received frame with identifier `id` (`extended` for 29 bits) and `data`: its sender and head when it
    /// is for this node, None when it is dropped (counted in [CanStats]).
    pub fn receive(&mut self, id: u32, extended: bool, data: &[u8]) -> Option<Delivery> {
        let Some(can_id) = CanId::from_raw(id)
            .filter(|i| extended && i.packed == F::PACKED && data.len() <= F::FRAME_LEN)
        else {
            self.stats.foreign = self.stats.foreign.wrapping_add(1);
            return None;
        };
        if self.own.is_some_and(|own| own.get() == can_id.source) {
            self.stats.own_source = self.stats.own_source.wrapping_add(1);
        }
        let Some(source) = SourceId::new(can_id.source).filter(|s| self.takes(&can_id, *s)) else {
            self.stats.not_for_us = self.stats.not_for_us.wrapping_add(1);
            return None;
        };
        let gap = match self.counts.check(
            source.get(),
            can_id.priority,
            can_id.count,
            FrameHash::new(id, data),
        ) {
            None => {
                self.stats.not_for_us = self.stats.not_for_us.wrapping_add(1);
                return None;
            }
            Some(Sequence::Duplicate) => {
                self.stats.duplicates = self.stats.duplicates.wrapping_add(1);
                if !is_published_stop(&can_id) {
                    return None;
                }
                false
            }
            Some(Sequence::Switched)
                if matches!(can_id.head.kind, MessageKind::Full | MessageKind::Start) =>
            {
                false
            }
            Some(Sequence::Gap | Sequence::Switched) => {
                self.stats.gaps = self.stats.gaps.wrapping_add(1);
                true
            }
            Some(Sequence::Next) => false,
        };
        Some(Delivery {
            sender: CanSender {
                source,
                class: priority_class::<LEVELS>(can_id.priority).0,
            },
            destination: can_id.destination,
            priority: can_id.priority,
            head: can_id.head,
            gap,
        })
    }
}

/// The sending end of the bus link on CAN: the identifier of each frame of form `F` a node sends, with the next
/// count of its priority level ([TxCounts]). Frames go on the bus in the order identifiers are made: a driver
/// sends them in request order (bxCAN `TXFP = 1`, M_CAN's TX FIFO mode), see the [module docs](self).
pub struct CanTransmitter<F = CanFraming> {
    source: SourceId,
    counts: TxCounts,
    _form: PhantomData<fn() -> F>,
}

impl<F: CanForm> CanTransmitter<F> {
    /// A transmitter for node `own`, the source of its frames.
    pub const fn new(own: CanNodeId) -> Self {
        Self::with_counts(own, TxCounts::new())
    }

    /// A transmitter for node `own` whose counts start at `counts`.
    pub const fn with_counts(own: CanNodeId, counts: TxCounts) -> Self {
        CanTransmitter {
            source: SourceId::Node(own),
            counts,
            _form: PhantomData,
        }
    }

    /// A transmitter of a node without a node id, from the anonymous source `source`.
    pub const fn anonymous(source: AnonymousId) -> Self {
        CanTransmitter {
            source: SourceId::Anonymous(source),
            counts: TxCounts::new(),
            _form: PhantomData,
        }
    }

    /// The source of its frames.
    pub fn source(&self) -> SourceId {
        self.source
    }

    /// Sends from `source` from now on, after an allocation or a conflict. The counts go on.
    pub fn set_source(&mut self, source: SourceId) {
        self.source = source;
    }

    /// The identifier of the next frame to `destination` (7 bits) with `head` and `priority`, packed on CAN FD.
    pub fn next_id(&mut self, destination: u8, head: CanHeadBits, priority: Priority) -> CanId {
        CanId {
            priority,
            head,
            packed: F::PACKED,
            destination,
            source: self.source.get(),
            count: self.counts.next(priority),
        }
    }
}

#[cfg(test)]
mod tests {
    extern crate std;
    use super::*;
    use std::vec::Vec;

    #[test]
    fn identifier_round_trips() {
        let id = CanId {
            priority: Priority::URGENT,
            head: CanHeadBits {
                kind: MessageKind::Continue,
                channel: 2,
            },
            packed: false,
            destination: 0x05,
            source: 0x7E,
            count: 0x2A,
        };
        let raw = id.to_raw();
        // priority 7 - 4 = 3, channel 2, bit 23, Continue, not packed, 0x05, 0x7E, 0x2A
        assert_eq!(
            raw,
            3 << 26 | 2 << 24 | 1 << 23 | 2 << 21 | 0x05 << 13 | 0x7E << 6 | 0x2A
        );
        assert_eq!(CanId::from_raw(raw), Some(id));
        assert!(raw < 1 << 29);
    }

    #[test]
    fn a_frame_without_bit_23_is_not_ours() {
        assert_eq!(CanId::from_raw(0x1F7F_FFFF), None);
    }

    #[test]
    fn the_most_urgent_priority_wins_arbitration() {
        let id = |priority| {
            CanId {
                priority,
                head: CanHeadBits::default(),
                packed: false,
                destination: ALL,
                source: 1,
                count: 0,
            }
            .to_raw()
        };
        assert!(id(Priority::HIGHEST) < id(Priority::URGENT));
        assert!(id(Priority::URGENT) < id(Priority::LOWEST));
        assert_eq!(id(Priority::HIGHEST) >> 26, 0);
    }

    fn level(l: u8) -> Priority {
        Priority::new(l).unwrap()
    }

    #[test]
    fn classes_split_the_levels_evenly() {
        let classes = |f: fn(Priority) -> (u8, u8)| (0..8).map(|l| f(level(l))).collect::<Vec<_>>();
        assert_eq!(
            classes(priority_class::<3>),
            [
                (0, 0),
                (0, 1),
                (0, 2),
                (1, 0),
                (1, 1),
                (1, 2),
                (2, 0),
                (2, 1)
            ]
        );
        assert_eq!(
            classes(priority_class::<4>),
            [
                (0, 0),
                (0, 1),
                (1, 0),
                (1, 1),
                (2, 0),
                (2, 1),
                (3, 0),
                (3, 1)
            ]
        );
        assert_eq!(
            classes(priority_class::<8>),
            (0..8).map(|l| (l, 0)).collect::<Vec<_>>()
        );
    }

    const SAME: FrameHash = FrameHash(7);

    #[test]
    fn a_count_that_came_round_is_no_repeat() {
        for (channel, destination) in [(Kind::Data0, 5), (Kind::Data1, ALL)] {
            let mut rx = CanReceiver::<8, 3>::new(CanNodeId::new(5).unwrap());
            let id = CanId {
                priority: level(4),
                head: CanHeadBits {
                    kind: MessageKind::Full,
                    channel: channel as u8,
                },
                packed: false,
                destination,
                source: 1,
                count: 9,
            };
            // 63 frames to other nodes between each two of them
            let new = (0..=255).filter(|n| rx.receive(id.to_raw(), true, &[*n, 1, 2]).is_some());
            assert_eq!(new.count(), 256);
            let last = [255, 1, 2];
            assert!(rx.receive(id.to_raw(), true, &last).is_none());
            assert_eq!(rx.stats().duplicates, 1);
        }
    }

    #[test]
    fn frames_that_differ_a_little_differ_in_their_hash() {
        let data: [u8; 64] = core::array::from_fn(|i| (i * 7) as u8);
        for len in 0..=64 {
            let hash = FrameHash::new(0x1234_5678, &data[..len]);
            assert_eq!(hash, FrameHash::new(0x1234_5678, &data[..len]));
            assert_ne!(hash, FrameHash::new(0x1235_5678, &data[..len]), "{len}");
            for bit in 0..len * 8 {
                let mut other = data;
                other[bit / 8] ^= 1 << (bit % 8);
                assert_ne!(
                    hash,
                    FrameHash::new(0x1234_5678, &other[..len]),
                    "{len} {bit}"
                );
            }
        }
        // a value that counts up: 1 in 65536 would be by chance
        let of = |n: u32| FrameHash::new(0, &n.to_le_bytes());
        for step in [1, 63, 64, 256, 1000] {
            let same = (0..100_000).filter(|n| of(*n) == of(n + step)).count();
            assert!(same < 30, "{step}: {same}");
        }
    }

    #[test]
    fn counts_tell_repeats_and_gaps() {
        let mut counts = RxCounts::<4, 3>::new();
        let mut check = |level_: u8, count| counts.check(1, level(level_), count, SAME);
        assert_eq!(check(2, 5), Some(Sequence::Next));
        assert_eq!(check(2, 6), Some(Sequence::Next));
        assert_eq!(check(2, 6), Some(Sequence::Duplicate));
        assert_eq!(check(2, 9), Some(Sequence::Gap));
        // level 1 shares level 2's class: its count is no repeat of level 2's
        assert_eq!(check(1, 9), Some(Sequence::Switched));
        assert_eq!(check(1, 10), Some(Sequence::Next));
        // another class keeps its own
        assert_eq!(check(7, 10), Some(Sequence::Next));
        assert_eq!(check(1, 11), Some(Sequence::Next));
        // the count wraps at 64
        assert_eq!(check(1, 63), Some(Sequence::Gap));
        assert_eq!(check(1, 0), Some(Sequence::Next));
        assert_eq!(counts.check(4, level(0), 0, SAME), None);
    }

    #[test]
    fn a_new_session_forgets_the_counts_of_its_sender() {
        let mut counts = RxCounts::<4, 3>::new();
        let hello_class = priority_class::<3>(level(2)).0;
        for (source, level_) in [(1, 2), (1, 7), (2, 7)] {
            assert_eq!(
                counts.check(source, level(level_), 9, SAME),
                Some(Sequence::Next)
            );
        }
        counts.forget(1, hello_class);
        assert_eq!(counts.check(1, level(7), 9, SAME), Some(Sequence::Next));
        assert_eq!(
            counts.check(1, level(2), 9, SAME),
            Some(Sequence::Duplicate)
        );
        assert_eq!(
            counts.check(2, level(7), 9, SAME),
            Some(Sequence::Duplicate)
        );
        // a source past the table has no counts
        counts.forget(4, hello_class);
    }

    #[test]
    fn transmit_counts_run_per_level() {
        let own = CanNodeId::new(0x3F).unwrap();
        let mut tx = CanTransmitter::<CanFraming>::new(own);
        let head = CanHeadBits {
            kind: MessageKind::Full,
            channel: 0,
        };
        let counts: Vec<u8> = [2, 2, 4, 2, 4]
            .into_iter()
            .map(|l| tx.next_id(5, head, level(l)).count)
            .collect();
        assert_eq!(counts, [0, 1, 0, 2, 1]);
        // level 2 sent 3 frames, 61 more wrap it
        for _ in 0..61 {
            tx.next_id(5, head, level(2));
        }
        assert_eq!(tx.next_id(5, head, level(2)).count, 0);

        let mut first = [0; PRIORITY_LEVELS];
        first[2] = 0xFF;
        let mut tx = CanTransmitter::<CanFraming>::with_counts(own, TxCounts::starting_at(first));
        assert_eq!(tx.next_id(5, head, level(2)).count, 63);
        assert_eq!(tx.next_id(5, head, level(2)).count, 0);
        assert_eq!(tx.next_id(5, head, level(4)).count, 0);
    }

    #[test]
    fn a_receiver_keeps_frames_for_its_node() {
        let host = CanNodeId::new(0x3F).unwrap();
        let node = CanNodeId::new(5).unwrap();
        let mut rx = CanReceiver::<64, 8>::new(node);
        let id = |kind, destination, source, count| {
            CanId {
                priority: Priority::NORMAL,
                head: CanHeadBits { kind, channel: 0 },
                packed: false,
                destination,
                source,
                count,
            }
            .to_raw()
        };
        let start = rx.receive(id(MessageKind::Start, 5, 0x3F, 0), true, &[0; 8]);
        assert_eq!(
            start,
            Some(Delivery {
                sender: CanSender {
                    source: SourceId::Node(host),
                    class: 2
                },
                destination: 5,
                priority: Priority::NORMAL,
                head: CanHeadBits {
                    kind: MessageKind::Start,
                    channel: 0
                },
                gap: false,
            })
        );
        // to every node
        assert!(
            rx.receive(id(MessageKind::Full, ALL, 0x3F, 1), true, &[0; 1])
                .is_some()
        );
        // a Continue after a lost frame
        let continued = rx.receive(id(MessageKind::Continue, 5, 0x3F, 3), true, &[0; 8]);
        assert_eq!(continued.map(|d| d.gap), Some(true));
        // a sender switching levels inside a class starts a message, or frames were lost
        let mut rx = CanReceiver::<64, 3>::new(node);
        let at = |kind, priority: u8, count| {
            let mut raw = id(kind, 5, 0x3F, count) & !(0b111 << 26);
            raw |= u32::from(7 - priority) << 26;
            raw
        };
        assert_eq!(
            rx.receive(at(MessageKind::Full, 2, 0), true, &[0; 8])
                .map(|d| d.gap),
            Some(false)
        );
        assert_eq!(
            rx.receive(at(MessageKind::Start, 1, 7), true, &[0; 8])
                .map(|d| d.gap),
            Some(false)
        );
        assert_eq!(
            rx.receive(at(MessageKind::End, 0, 3), true, &[0; 8])
                .map(|d| d.gap),
            Some(true)
        );
        assert_eq!(rx.stats().gaps, 1);
        // dropped: packed, too long, from an anonymous source, from itself, to another node
        let packed = id(MessageKind::Full, 5, 0x3F, 9) | 1 << 20;
        assert!(rx.receive(packed, true, &[0; 8]).is_none());
        assert!(
            rx.receive(id(MessageKind::Full, 5, 0x3F, 9), true, &[0; 9])
                .is_none()
        );
        assert!(
            rx.receive(id(MessageKind::Full, 5, FIRST_ANONYMOUS, 0), true, &[0; 1])
                .is_none()
        );
        assert!(
            rx.receive(id(MessageKind::Full, 5, 5, 0), true, &[0; 1])
                .is_none()
        );
        assert!(
            rx.receive(id(MessageKind::Full, 6, 0x3F, 9), true, &[0; 1])
                .is_none()
        );
        assert_eq!(
            rx.stats(),
            CanStats {
                gaps: 1,
                foreign: 2,
                not_for_us: 3,
                own_source: 1,
                ..CanStats::default()
            }
        );
    }

    #[test]
    fn frames_from_the_own_id_are_counted_delivered_or_not() {
        let mut rx = CanReceiver::<64, 8>::new(CanNodeId::new(5).unwrap());
        assert!(rx.receive(data1(ALL, 5, 0), true, &[0; 8]).is_some());
        assert!(rx.receive(data1(6, 5, 1), true, &[0; 8]).is_none());
        assert!(rx.receive(data1(ALL, 6, 0), true, &[0; 8]).is_some());
        assert_eq!((rx.stats().own_source, rx.stats().not_for_us), (2, 1));
        // under another id they are another node's
        rx.set_own(CanNodeId::new(7));
        assert!(rx.receive(data1(ALL, 5, 2), true, &[0; 8]).is_some());
        assert_eq!(rx.stats().own_source, 2);
    }

    fn data1(destination: u8, source: u8, count: u8) -> u32 {
        CanId {
            priority: Priority::NORMAL,
            head: CanHeadBits {
                kind: MessageKind::Full,
                channel: Kind::Data1 as u8,
            },
            packed: false,
            destination,
            source,
            count,
        }
        .to_raw()
    }

    /// A node starts again and counts from 0 again: its first stop has the count of the last one before.
    #[test]
    fn a_published_stop_with_the_same_count_is_delivered_again() {
        let own = CanNodeId::new(5).unwrap();
        for destination in [ALL, FIRST_GROUP, LAST_GROUP] {
            let mut rx = CanReceiver::<64, 8>::new(own).with_groups();
            let stop = |count| CanId {
                priority: Priority::HIGHEST,
                ..CanId::from_raw(data1(destination, 7, count)).unwrap()
            };
            let mut receive = |id: CanId| rx.receive(id.to_raw(), true, &[0; 8]).map(|d| d.gap);
            assert_eq!(receive(stop(0)), Some(false));
            // three starts in a row, each with one stop
            for _ in 0..3 {
                assert_eq!(receive(stop(0)), Some(false));
            }
            // the count goes on behind it
            assert_eq!(receive(stop(1)), Some(false));
            // 64 stops, all but the last one to other nodes
            assert_eq!(receive(stop(1)), Some(false));
            assert_eq!(rx.stats().duplicates, 4);
            assert_eq!(rx.stats().gaps, 0);
        }
    }

    #[test]
    fn other_repeats_of_level_7_are_dropped_and_so_are_those_of_level_6() {
        let own = CanNodeId::new(5).unwrap();
        let stop = CanId {
            priority: Priority::HIGHEST,
            ..CanId::from_raw(data1(ALL, 7, 9)).unwrap()
        };
        let head = |kind, channel: Kind| CanHeadBits {
            kind,
            channel: channel as u8,
        };
        let others = [
            // a call of one node, on each channel
            CanId {
                destination: 5,
                ..stop
            },
            CanId {
                destination: 5,
                head: head(MessageKind::Full, Kind::Data0),
                ..stop
            },
            CanId {
                head: head(MessageKind::Full, Kind::Data0),
                ..stop
            },
            CanId {
                head: head(MessageKind::Full, Kind::Data2),
                ..stop
            },
            // a part of a message
            CanId {
                head: head(MessageKind::Start, Kind::Data1),
                ..stop
            },
            // a publication of level 6
            CanId {
                priority: Priority::saturating(6),
                ..stop
            },
        ];
        for id in others {
            let mut rx = CanReceiver::<64, 8>::new(own).with_groups();
            assert!(rx.receive(id.to_raw(), true, &[0; 8]).is_some(), "{id:?}");
            assert!(rx.receive(id.to_raw(), true, &[0; 8]).is_none(), "{id:?}");
            assert_eq!(rx.stats().duplicates, 1, "{id:?}");
        }
    }

    #[test]
    fn a_node_without_an_id_takes_frames_to_every_node() {
        let mut rx = CanReceiver::<64, 8>::unaddressed();
        assert_eq!(rx.own(), None);
        assert!(rx.receive(data1(ALL, 0x3F, 0), true, &[0; 8]).is_some());
        // to a node, to the allocator, from an anonymous source
        assert!(rx.receive(data1(5, 0x3F, 1), true, &[0; 8]).is_none());
        assert!(
            rx.receive(data1(ALLOCATOR, 0x3F, 2), true, &[0; 8])
                .is_none()
        );
        assert!(rx.receive(data1(ALL, 0x61, 0), true, &[0; 8]).is_none());
        assert_eq!(rx.stats().not_for_us, 3);
        // allocated
        rx.set_own(CanNodeId::new(5));
        assert!(rx.receive(data1(5, 0x3F, 3), true, &[0; 8]).is_some());
    }

    #[test]
    fn the_allocator_takes_anonymous_frames_to_it() {
        let host = CanNodeId::new(0x3F).unwrap();
        let mut rx = CanReceiver::<128, 8>::new(host).with_allocator();
        let anonymous = AnonymousId::from_bits(0xFFE1);
        assert_eq!(anonymous.get(), 0x61);
        assert_eq!(
            rx.receive(data1(ALLOCATOR, 0x61, 0), true, &[0; 8])
                .map(|d| d.sender.source),
            Some(SourceId::Anonymous(anonymous))
        );
        assert!(
            rx.receive(data1(ALLOCATOR, 0x05, 0), true, &[0; 8])
                .is_some()
        );
        // an anonymous source to another destination
        assert!(rx.receive(data1(ALL, 0x61, 1), true, &[0; 8]).is_none());
        assert!(rx.receive(data1(0x3F, 0x61, 2), true, &[0; 8]).is_none());
        // without the allocator
        let mut rx = CanReceiver::<128, 8>::new(host);
        assert!(
            rx.receive(data1(ALLOCATOR, 0x61, 0), true, &[0; 8])
                .is_none()
        );
        // a table too short for anonymous sources
        let mut rx = CanReceiver::<64, 8>::new(host).with_allocator();
        assert!(
            rx.receive(data1(ALLOCATOR, 0x61, 0), true, &[0; 8])
                .is_none()
        );
    }

    #[test]
    fn a_data1_frame_from_its_own_id_shows_a_conflict() {
        let node = CanNodeId::new(5).unwrap();
        let mut rx = CanReceiver::<64, 8>::new(node);
        assert_eq!(
            rx.receive(data1(ALL, 5, 0), true, &[0; 8])
                .map(|d| d.sender.source),
            Some(SourceId::Node(node))
        );
        // Data0, or to another destination than every node
        let data0 = data1(ALL, 5, 1) & !(0b11 << 24);
        assert!(rx.receive(data0, true, &[0; 8]).is_none());
        assert!(rx.receive(data1(0x3F, 5, 2), true, &[0; 8]).is_none());
    }

    #[test]
    fn an_anonymous_transmitter_takes_a_node_id() {
        let mut tx = CanTransmitter::<CanFraming>::anonymous(AnonymousId::from_bits(3));
        let head = CanHeadBits::default();
        let id = tx.next_id(ALLOCATOR, head, Priority::NORMAL);
        assert_eq!((id.source, id.count), (0x63, 0));
        let node = CanNodeId::new(9).unwrap();
        tx.set_source(node.into());
        assert_eq!(tx.source().node(), Some(node));
        let id = tx.next_id(ALL, head, Priority::NORMAL);
        assert_eq!((id.source, id.count), (9, 1));
    }

    #[test]
    fn sources_are_node_ids_or_anonymous() {
        assert_eq!(SourceId::new(0), None);
        assert_eq!(SourceId::new(0x40), None);
        assert_eq!(SourceId::new(0x5F), None);
        assert!(matches!(SourceId::new(0x3F), Some(SourceId::Node(_))));
        assert!(matches!(SourceId::new(0x60), Some(SourceId::Anonymous(_))));
        assert!(matches!(SourceId::new(0x7F), Some(SourceId::Anonymous(_))));
        assert_eq!(AnonymousId::new(0x5F), None);
    }

    #[test]
    fn a_receiver_with_groups_keeps_the_frames_to_them() {
        let node = CanNodeId::new(5).unwrap();
        let mut plain = CanReceiver::<64, 8>::new(node);
        let mut grouped = CanReceiver::<64, 8>::new(node).with_groups();
        let own = CanFilter::to_node(node);
        for destination in 0..=0x7F {
            let id = CanId {
                priority: Priority::URGENT,
                head: CanHeadBits::default(),
                packed: false,
                destination,
                source: 0x3F,
                count: destination & 0x3F,
            };
            let raw = id.to_raw();
            let taken = |rx: &mut CanReceiver<64, 8>| {
                let delivery = rx.receive(raw, true, &[0; 1])?;
                assert_eq!(delivery.priority, Priority::URGENT);
                Some(delivery.destination)
            };
            let to_one = destination == 5 || destination == ALL;
            let to_group = (FIRST_GROUP..=LAST_GROUP).contains(&destination);
            assert_eq!(taken(&mut plain), to_one.then_some(destination));
            let grouped = taken(&mut grouped);
            assert_eq!(grouped, (to_one || to_group).then_some(destination));

            // the controller's filters pass what the receivers take, and the allocator's frames with the groups'
            let filtered = own.accepts(raw) || CanFilter::ALL.accepts(raw);
            assert_eq!(filtered, to_one);
            let filtered = own.accepts(raw) || CanFilter::MULTICAST.accepts(raw);
            assert_eq!(filtered, grouped.is_some() || destination == ALLOCATOR);
            // a Cyphal frame passes none
            assert!(!CanFilter::MULTICAST.accepts(raw & !(1 << 23)));
        }
    }

    #[test]
    fn the_filters_of_a_node_take_only_its_groups() {
        let node = CanNodeId::new(5).unwrap();
        let taken = |filters: &[CanFilter]| {
            let id = |destination| CanId {
                priority: Priority::NORMAL,
                head: CanHeadBits::default(),
                packed: false,
                destination,
                source: 0x3F,
                count: 7,
            };
            let all = (0..=0x7F).filter(|to| filters.iter().any(|f| f.accepts(id(*to).to_raw())));
            all.collect::<std::vec::Vec<u8>>()
        };
        let every_group: std::vec::Vec<u8> = (FIRST_GROUP..=ALL).collect();
        let to_node_and = |others: &[u8]| [&[5], others].concat();

        let filters = CanFilters::<4>::of_node(Some(node), []);
        assert_eq!(taken(filters.as_slice()), [5, ALL]);
        let filters = CanFilters::<4>::of_node(None, [29]);
        assert_eq!(taken(filters.as_slice()), [LAST_GROUP, ALL]);
        let filters = CanFilters::<4>::of_node(Some(node), [0, 7]);
        assert_eq!(
            taken(filters.as_slice()),
            [5, FIRST_GROUP, FIRST_GROUP + 7, ALL]
        );
        // no place for the third group: all of them
        let filters = CanFilters::<4>::of_node(Some(node), [0, 7, 9]);
        assert_eq!(filters.as_slice().len(), 2);
        assert_eq!(taken(filters.as_slice()), to_node_and(&every_group));
        // not a group
        let filters = CanFilters::<4>::of_node(Some(node), [30]);
        assert_eq!(taken(filters.as_slice()), to_node_and(&every_group));
        assert_eq!(CanFilter::to_group(30), None);
    }

    #[test]
    fn a_can_fd_frame_is_packed_with_its_first_heads_bits_in_the_identifier() {
        let own = CanNodeId::new(0x3F).unwrap();
        let mut tx = CanTransmitter::<CanFdFraming>::new(own);
        // a Start of user kind 2 (`0110_1000`, a 2-byte length) ahead of the frame's other bytes
        let head = CanFdFraming::id_head(&[0b0110_1000, 100, 1, 2], ());
        assert_eq!(
            head,
            CanHeadBits {
                kind: MessageKind::Start,
                channel: 2
            }
        );
        let id = tx.next_id(5, head, Priority::NORMAL);
        assert!(id.packed);
        assert_eq!(CanId::from_raw(id.to_raw()), Some(id));
        // an extended user kind: channel 3, as on classic CAN
        assert_eq!(
            CanFdFraming::id_head(&[0b0011_0000, 0x40, 0], ()).channel,
            CanHeadBits::EXTENDED
        );
    }

    #[test]
    fn an_urgent_message_overtakes_a_lower_class_only() {
        let passes = |urgent| {
            (0..8)
                .filter(|&split| may_overtake(level(urgent), level(split)))
                .collect::<Vec<_>>()
        };
        assert!(passes(2).is_empty(), "not urgent");
        assert_eq!(passes(4), [0, 1, 2]);
        assert_eq!(passes(5), [0, 1, 2]);
        // with 5 classes, 5 and 6 share one
        assert_eq!(passes(6), [0, 1, 2, 3, 4]);
        assert_eq!(passes(7), [0, 1, 2, 3, 4, 5]);
    }

    #[test]
    fn a_can_fd_receiver_takes_packed_frames_up_to_64_bytes() {
        let node = CanNodeId::new(5).unwrap();
        let mut rx = CanReceiver::<64, 8, CanFdFraming>::new(node);
        let id = |packed, count| {
            CanId {
                priority: Priority::NORMAL,
                head: CanHeadBits::default(),
                packed,
                destination: 5,
                source: 0x3F,
                count,
            }
            .to_raw()
        };
        assert!(rx.receive(id(true, 0), true, &[0; 64]).is_some());
        assert!(rx.receive(id(true, 1), true, &[0; 12]).is_some());
        // dropped: a classic frame of the bus link, a frame longer than CAN FD's
        assert!(rx.receive(id(false, 2), true, &[0; 8]).is_none());
        assert!(rx.receive(id(true, 2), true, &[0; 65]).is_none());
        assert_eq!(
            rx.stats(),
            CanStats {
                foreign: 2,
                ..CanStats::default()
            }
        );
    }
}
