//! The bus link on CAN: [CanFraming] and the 29-bit identifier ([CanId]) that carries a frame's priority, its
//! framer head ([CanHeadBits]), its destination and source, and a transfer count.
//!
//! | Bits  | Field                                                                                    |
//! |-------|------------------------------------------------------------------------------------------|
//! | 28-26 | priority, 0 the most urgent: [Priority] level `l` is `7 - l`                            |
//! | 25-24 | channel, the head's `uu`: user kind 0..=2, or 3 with the user kind in the first byte    |
//! | 23    | always 1, so that Cyphal nodes discard the frame                                         |
//! | 22-21 | the head's `mm`: Full, Start, Continue or End                                            |
//! | 20    | packed: a CAN FD frame with in-band heads, several messages (0 on classic CAN)           |
//! | 19-13 | destination: a node 0x01..=0x3F, a group 0x60..=0x7D, the allocator 0x7E, everyone 0x7F |
//! | 12-6  | source                                                                                   |
//! | 5-0   | transfer count, per source and priority                                                  |
//!
//! The DLC gives a frame's length, so a Full or a Continue fills all 8 bytes of a classic frame, a Start 6 after its
//! 2-byte total length and an End 6 before the CRC-16 of the whole message (split messages only).
//!
//! A bxCAN controller in priority mode (TXFP = 0) sends its mailboxes lowest ID first, so the frames of a split
//! message overtake each other where the count wraps from 63 to 0: a driver for it sends in request order (TXFP = 1).
//! `ww_can_sim`'s `priority_order_breaks_a_message_where_the_count_wraps` shows the reordering.

use ww_framer::can::{CanHead, CanHeadBits};
use ww_framer::crc::{Crc16Usb, CrcChecksum};
use ww_framer::prefix::NopPrefix;
use ww_framer::traits::NopTail;

use crate::Framing;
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

/// Payload bytes of a classic CAN frame.
pub const CLASSIC_FRAME_LEN: usize = 8;

/// Destination of a frame for every node.
pub const ALL: u8 = 0x7F;
/// Destination of a frame for the node id allocator.
pub const ALLOCATOR: u8 = 0x7E;
/// The first group address; groups go up to 0x7D.
pub const FIRST_GROUP: u8 = 0x60;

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

#[cfg(test)]
mod tests {
    use super::*;
    use ww_framer::traits::MessageKind;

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
}
