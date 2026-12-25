//! A hold this board has on a level of another one (SRV-118): when to give the next sign of life, and when to take
//! the hold for lost. The async and the blocking client share it.

use ww_client_core::{Feeding, Time};
use ww_client_server::hold::{HoldGranted, HoldOp, HoldState, HoldToken};
use ww_client_server::ww_si::Millis;

use crate::time::Instant;

/// A hold the other board granted.
pub struct Held {
    token: HoldToken,
    feeding: Feeding<u64>,
    is_open: bool,
}

impl Held {
    /// The hold taken with `token` by the request sent at `taken`.
    pub fn new(token: HoldToken, granted: &HoldGranted, taken: Instant) -> Self {
        let time = Millis::new(granted.time.get().0);
        Held {
            token,
            feeding: Feeding::new(time, taken.as_micros()),
            is_open: true,
        }
    }

    /// When to look again.
    pub fn next(&self) -> Instant {
        Instant::from_micros(self.feeding.next().min(self.feeding.lost_at()))
    }

    /// The sign of life to send now, `None` before it is due and once the hold is lost.
    pub fn feed(&mut self, now: Instant) -> Option<HoldOp<'static>> {
        let at = now.as_micros();
        if !self.is_open(now) || !self.feeding.next().is_due(at) {
            return None;
        }
        self.feeding.sent(at);
        Some(HoldOp::Feed { token: self.token })
    }

    /// What the board answered to a sign of life.
    pub fn answered(&mut self, state: &HoldState<'_>) {
        match state {
            HoldState::Held => self.feeding.answered(),
            HoldState::Ended { .. } | HoldState::NotHeld | HoldState::Unknown(_) => {
                self.is_open = false;
            }
        }
    }

    /// Whether the level is still held, as far as this board can know.
    pub fn is_open(&self, now: Instant) -> bool {
        self.is_open && !self.feeding.lost_at().is_due(now.as_micros())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use shrink_wrap::UNib32;

    #[test]
    fn a_hold_is_lost_without_answers() {
        let at = |ms: u64| Instant::from_micros(ms * 1000);
        let granted = HoldGranted {
            time: Millis::new(UNib32(300)),
        };
        let mut held = Held::new(HoldToken::from_random(7), &granted, at(0));
        assert!(held.feed(at(50)).is_none());
        assert!(matches!(held.feed(at(100)), Some(HoldOp::Feed { .. })));
        assert!(held.feed(at(100)).is_none(), "one at a time");
        held.answered(&HoldState::Held);
        assert!(held.feed(at(200)).is_some());
        assert!(held.is_open(at(399)));
        assert!(!held.is_open(at(400)), "the last answered one was at 100");
        assert!(held.feed(at(400)).is_none());

        let mut held = Held::new(HoldToken::from_random(7), &granted, at(0));
        held.answered(&HoldState::NotHeld);
        assert!(!held.is_open(at(1)));
    }
}
