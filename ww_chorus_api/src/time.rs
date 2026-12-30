//! The bus's shared time.

use ww_api::prelude::*;
use ww_api::shrink_wrap::un::{U4, U52};
use ww_si::Seq;
use ww_si::origins::UnixMicros;

use crate::units;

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
