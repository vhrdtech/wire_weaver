//! What comes between two steps of a look at the queues, as from an interrupt.

use core::cell::Cell;
use core::convert::Infallible;
use core::future::pending;
use core::num::NonZeroU32;
use core::task::Waker;

use super::*;

struct Stopped;

impl Clock for Stopped {
    fn now(&self) -> Instant {
        NOW
    }

    async fn wait_until(&self, _at: Instant) {
        pending().await
    }
}

const NOW: Instant = Instant::from_micros(1000);

/// A driver with a stop that the test sets.
struct Fake<'a> {
    has_stop: &'a Cell<bool>,
}

impl CanTx for Fake<'_> {
    type Error = Infallible;

    async fn send(&mut self, _id: u32, _data: &[u8], _mark: Option<u8>) -> Result<(), Infallible> {
        Ok(())
    }
}

impl CanQueue for Fake<'_> {
    const KEEPS_STOP: bool = true;

    fn try_send(&mut self, _: u32, _: &[u8], _: Option<u8>) -> Result<bool, Infallible> {
        Ok(true)
    }

    fn state(&mut self) -> CanQueueState {
        CanQueueState {
            waiting: 0,
            on_bus: true,
            times_off: 0,
        }
    }

    fn cancel_waiting(&mut self) {}

    fn wake_on_change(&mut self, _waker: &Waker) {}

    fn limit_stops(&mut self, _: Option<StopCount>, _: Instant, _: Duration) -> bool {
        self.has_stop.get()
    }
}

impl CanStop for Fake<'_> {
    fn send_stop(&mut self, _frame: TxFrame<'_>) -> bool {
        self.has_stop.set(true);
        true
    }

    fn stop(&mut self) -> StopState {
        StopState::Idle
    }

    fn drop_stop(&mut self) {
        self.has_stop.set(false);
    }
}

type Can<'a> = RedundantCan<NoopRawMutex, Fake<'a>, Stopped, 2>;

fn can(has_stop: &Cell<bool>) -> Can<'_> {
    let window = CopyWindow::classic(NonZeroU32::new(1_000_000).expect("not zero"));
    RedundantCan::new([Fake { has_stop }, Fake { has_stop }], Stopped, window)
}

fn stop(mut can: &Can<'_>) -> bool {
    can.send_stop(TxFrame {
        id: 0,
        data: &[7],
        mark: None,
    })
}

/// The time of the next look, and whether a stop may wait.
fn next(can: &Can<'_>) -> (bool, bool) {
    can.with(|shared| (shared.look_at.is_some(), shared.may_have_stop))
}

#[test]
fn a_stop_during_a_look_has_a_time_to_look_again() {
    let has_stop = Cell::new(false);
    let can = can(&has_stop);
    let number = can.with(Shared::start_look);
    assert!(stop(&can), "every bus takes it");
    let ended = can.with(|shared| shared.end_look(number, NOW, false));
    can.with(|shared| assert_eq!(ended, shared.looks, "it is the newest"));
    assert_eq!(next(&can), (true, true));
    // it is kept as long as the stop
    can.look(NOW);
    assert_eq!(next(&can), (true, true));
    has_stop.set(false);
    can.look(NOW);
    assert_eq!(next(&can), (false, false));
}

/// The outer look has asked the first bus about the stop, and the inner one sees none noted.
#[test]
fn a_look_within_another_one_keeps_the_time_to_look_again() {
    let has_stop = Cell::new(false);
    let can = can(&has_stop);
    assert!(stop(&can), "every bus takes it");
    let number = can.with(Shared::start_look);
    can.with(|shared| shared.may_have_stop = false);
    can.look(NOW);
    assert_eq!(next(&can), (false, false));
    can.with(|shared| shared.may_have_stop = true);
    let ended = can.with(|shared| shared.end_look(number, NOW, false));
    can.with(|shared| assert_ne!(ended, shared.looks, "too old at once"));
    assert_eq!(next(&can), (true, true));
}
