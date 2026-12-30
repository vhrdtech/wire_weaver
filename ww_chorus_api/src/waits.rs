//! How long the frames of a node wait.

use ww_api::prelude::*;
use ww_si::prefix::One;
use ww_si::units::Frame;
use ww_si::{Fixed, Micros};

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
