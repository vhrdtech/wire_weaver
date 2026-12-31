//! Taking back a part of the frames that wait: [Hold::drop_all_but].

use super::super::age::Age;
use super::{Hold, Phase, Slots, TakeBack, Watch};

impl<const FRAMES: usize, const LEN: usize, A: Age> Hold<FRAMES, LEN, A> {
    /// Drops the oldest frames that [wait](Self::waiting), in the controller and here, and keeps the `newest` ones. For
    /// [CanQueue::cancel_all_but](crate::can::CanQueue::cancel_all_but).
    ///
    /// The controller can't cancel a part of its queue, so outside of a hold all its frames come back first, and
    /// [go_on](Self::go_on) gives those that stay back to it. Stops and slots stay too, and the hold itself goes on.
    ///
    /// Frames that were dropped before, for their age or by [drop_held](Self::drop_held), may be among the newest ones.
    /// Where they were is not known any more, so fewer frames are kept then: one too many could be delivered twice.
    pub fn drop_all_but<C: TakeBack>(&mut self, can: &mut C, newest: usize) {
        // the ones that were cancelled for good end by themselves
        if self.waiting(can) <= newest + self.dropped() {
            return;
        }
        if self.phase == Phase::Open {
            self.take(can, Slots::Kept { reserved: 0 });
        }
        self.missing = self.missing.min(newest);
        // during a hold a sync may be in the controller, and it stays there
        let syncs = self.watches(Watch::Sync);
        let mut left = newest.saturating_sub(self.missing + syncs);
        let mut has_others = syncs > 0;
        // from the newest one on
        for at in (self.stops()..self.len).rev() {
            if !self.kept[at].kind.is_waiting() {
                continue;
            }
            if left > 0 {
                left -= 1;
                has_others = true;
            } else {
                self.drop_kept(can, at);
            }
        }
        if self.missing > 0 {
            self.has_others = has_others;
        }
    }
}
