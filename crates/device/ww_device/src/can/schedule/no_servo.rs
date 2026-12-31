//! The start offset of the slots without the feature `slot-servo`: the one the firmware names. Nothing here takes any
//! memory or time.

use ww_chorus::schedule::Micros;

use super::{Schedule, SlotCounting, SlotStart};
use crate::can::hold::CanHold;
use crate::time::Instant;

pub(super) struct Servo;

impl Servo {
    /// No limit of its own: that of the [SlotInterrupt](super::SlotInterrupt).
    pub(super) const BUSES: usize = u32::BITS as usize;

    pub(super) const fn new(_start: SlotStart, _armed_ahead: Micros<u32>) -> Self {
        Servo
    }

    #[inline(always)]
    pub(super) fn ahead<C: CanHold>(&self, start: SlotStart) -> Micros<u32> {
        start.start_ahead
    }

    #[inline(always)]
    pub(super) fn armed_ahead<C: CanHold>(&self) -> Micros<u32> {
        C::ARMED_AHEAD
    }

    #[inline(always)]
    pub(super) fn mark<C: CanHold>(_start: SlotStart, _n: usize) -> Option<u8> {
        None
    }

    #[inline(always)]
    pub(super) fn sends(
        &mut self,
        _n: usize,
        _told: (Instant, bool),
        _armed: Instant,
        _by_hand: u32,
    ) {
    }

    #[inline(always)]
    pub(super) fn look<C: CanHold, const OWN: usize, K: SlotCounting>(
        &mut self,
        _can: &mut C,
        _start: SlotStart,
        _schedule: &Schedule<OWN, K>,
    ) {
    }
}
