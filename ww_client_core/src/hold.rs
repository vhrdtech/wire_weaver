//! When a program gives the next sign of life for a level it has armed (SRV-122), and when it has to
//! take the level for lost.

use ww_client_server::terms::Millis;

use crate::time::{Span, Time};

/// Signs of life in the time of one arming. Two in a row may be lost: the third goes out with a part of the time left for it.
pub const FEEDS_PER_TIME: u32 = 4;

/// The times of one arming on the program's own clock: the client's loop asks it what is due.
#[derive(Clone, Copy, Debug)]
pub struct Feeding<T: Time> {
    time: T::Span,
    /// The last sign of life sent
    sent: T,
    /// When the last one the device answered was sent: its time runs from there at the earliest
    answered: T,
    in_flight: bool,
}

impl<T: Time> Feeding<T> {
    /// An arming granted for `time`, asked for at `taken`.
    pub fn new(time: Millis<u32>, taken: T) -> Self {
        Feeding {
            time: T::Span::from_millis(time),
            sent: taken,
            answered: taken,
            in_flight: false,
        }
    }

    /// When the next sign of life is due.
    pub fn next(&self) -> T {
        self.sent.after(self.time / FEEDS_PER_TIME)
    }

    /// One was sent.
    pub fn sent(&mut self, now: T) {
        self.sent = now;
        self.in_flight = true;
    }

    /// The device answered the last one: the level is armed.
    pub fn answered(&mut self) {
        if core::mem::take(&mut self.in_flight) {
            self.answered = self.sent;
        }
    }

    /// From when on the device may have ended the arming, without another answer. The device counts from when a sign
    /// arrived, so it never ends one earlier.
    pub fn lost_at(&self) -> T {
        self.answered.after(self.time)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn two_signs_may_be_lost() {
        let mut feeding = Feeding::new(Millis::new(400), 1_000_000_u64);
        assert_eq!(feeding.next(), 1_100_000);
        assert_eq!(feeding.lost_at(), 1_400_000);
        feeding.sent(1_100_000);
        assert_eq!((feeding.next(), feeding.lost_at()), (1_200_000, 1_400_000));
        feeding.answered();
        assert_eq!(feeding.lost_at(), 1_500_000);
        feeding.sent(1_200_000);
        feeding.sent(1_300_000);
        // a quarter of the time is left for the third one
        assert_eq!((feeding.next(), feeding.lost_at()), (1_400_000, 1_500_000));
    }
}
