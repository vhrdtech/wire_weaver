//! What comes between two steps of a look at the queues, as from an interrupt.

use core::cell::{Cell, RefCell};
use core::convert::Infallible;
use core::future::pending;
use core::num::NonZeroU32;
use core::pin::pin;
use core::task::{Context, Poll, Waker};
use std::vec::Vec;

use super::*;
use crate::wakers::tests::first_waker;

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
            is_error_passive: None,
            times_off: 0,
            unsent_at_off: None,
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

/// A driver that has to do so many pieces of work before it queues a frame.
struct Busy<'a> {
    left: &'a Cell<u32>,
    /// What was called: true for a try
    calls: &'a RefCell<Vec<bool>>,
}

impl CanTx for Busy<'_> {
    type Error = Infallible;

    async fn send(&mut self, _id: u32, _data: &[u8], _mark: Option<u8>) -> Result<(), Infallible> {
        Ok(())
    }
}

impl CanQueue for Busy<'_> {
    fn try_send(&mut self, _: u32, _: &[u8], _: Option<u8>) -> Result<bool, Infallible> {
        self.calls.borrow_mut().push(true);
        Ok(self.left.get() == 0)
    }

    fn tries_again(&mut self) -> bool {
        self.calls.borrow_mut().push(false);
        let left = self.left.get();
        self.left.set(left.saturating_sub(1));
        left > 0
    }

    fn state(&mut self) -> CanQueueState {
        CanQueueState {
            waiting: 0,
            on_bus: true,
            is_error_passive: None,
            times_off: 0,
            unsent_at_off: None,
        }
    }

    fn cancel_waiting(&mut self) {}

    fn wake_on_change(&mut self, _waker: &Waker) {}
}

/// A queue that the test sets, and whether its driver can cancel a part of it.
struct Queue<'a> {
    state: &'a Cell<CanQueueState>,
    has_part: bool,
}

impl CanTx for Queue<'_> {
    type Error = Infallible;

    async fn send(&mut self, _id: u32, _data: &[u8], _mark: Option<u8>) -> Result<(), Infallible> {
        Ok(())
    }
}

impl Queue<'_> {
    fn keep(&self, waiting: usize) {
        let state = self.state.get();
        self.state.set(CanQueueState { waiting, ..state });
    }
}

impl CanQueue for Queue<'_> {
    fn try_send(&mut self, _: u32, _: &[u8], _: Option<u8>) -> Result<bool, Infallible> {
        self.keep(self.state.get().waiting + 1);
        Ok(true)
    }

    fn state(&mut self) -> CanQueueState {
        self.state.get()
    }

    fn cancel_waiting(&mut self) {
        self.keep(0);
    }

    fn cancel_all_but(&mut self, newest: usize) -> bool {
        if self.has_part {
            self.keep(newest);
        }
        self.has_part
    }

    fn wake_on_change(&mut self, _waker: &Waker) {}
}

/// Bus 0 sent the first of 3 frames and left. A driver that can't cancel that one alone gives up all, and its bus gets
/// one frame for trial then.
#[test]
fn a_driver_that_cancels_no_part_cancels_all() {
    let window = CopyWindow::classic(NonZeroU32::new(1_000_000).expect("not zero"));
    for (has_part, waiting) in [(true, 2), (false, 0)] {
        let state = Cell::new(CanQueueState {
            waiting: 0,
            on_bus: true,
            is_error_passive: None,
            times_off: 0,
            unsent_at_off: None,
        });
        let states = [state.clone(), state];
        let bus = |at: usize| Queue {
            state: &states[at],
            has_part,
        };
        let can: RedundantCan<NoopRawMutex, _, _, 2> =
            RedundantCan::new([bus(0), bus(1)], Stopped, window);
        for _ in 0..3 {
            let send = pin!(can.send(1, &[7], None));
            let sent = send.poll(&mut Context::from_waker(Waker::noop()));
            assert_eq!(sent, Poll::Ready(Ok(())), "there is room");
        }
        assert_eq!(states[1].get().waiting, 3);
        states[0].set(CanQueueState {
            waiting: 0,
            on_bus: false,
            is_error_passive: None,
            times_off: 1,
            unsent_at_off: Some(2),
        });
        can.look(NOW);
        assert_eq!(states[1].get().waiting, 3, "within the window");
        let look = can.look(NOW + Duration::from_millis(3));
        assert_eq!(look.states[1].waiting, waiting, "{has_part}");
        assert_eq!(states[1].get().waiting, waiting);
        // the bus takes the next frame in either case
        let send = pin!(can.send(1, &[7], None));
        let sent = send.poll(&mut Context::from_waker(Waker::noop()));
        assert_eq!(sent, Poll::Ready(Ok(())));
        assert_eq!(states[1].get().waiting, waiting + 1, "{has_part}");
    }
}

/// No change follows the work of the driver, so a frame that waited for one would wait forever.
#[test]
fn a_frame_is_tried_again_while_its_driver_has_work() {
    let window = CopyWindow::classic(NonZeroU32::new(1_000_000).expect("not zero"));
    let lefts = [Cell::new(2), Cell::new(0)];
    let calls = [const { RefCell::new(Vec::new()) }; 2];
    let bus = |at: usize| Busy {
        left: &lefts[at],
        calls: &calls[at],
    };
    let can: RedundantCan<NoopRawMutex, _, _, 2> =
        RedundantCan::new([bus(0), bus(1)], Stopped, window);
    let mut send = pin!(can.send(1, &[7], None));
    let sent = send.as_mut().poll(&mut Context::from_waker(Waker::noop()));
    assert_eq!(sent, Poll::Ready(Ok(())), "it doesn't wait");
    assert_eq!(*calls[0].borrow(), [true, false, true, false, true]);
    assert_eq!(*calls[1].borrow(), [true], "no other bus is asked again");
}

#[test]
fn a_task_that_waits_again_does_not_wake_itself() {
    let [one, other] = [Cell::new(0), Cell::new(0)];
    let has_stop = Cell::new(false);
    let can = can(&has_stop);
    let [first, second] = [first_waker(&one), first_waker(&other)];
    assert!(!first.clone().will_wake(&first), "two vtables of one task");
    for _ in 0..3 {
        assert!(
            can.poll_queued(&mut Context::from_waker(&first))
                .is_pending()
        );
    }
    assert_eq!(one.get(), 0, "it would be polled without end");
    // another task takes the place, and the one before may register again
    assert!(
        can.poll_queued(&mut Context::from_waker(&second))
            .is_pending()
    );
    assert_eq!((one.get(), other.get()), (1, 0));
    can.with(|shared| shared.waker.wake());
    assert_eq!((one.get(), other.get()), (1, 1));
}

#[test]
fn each_rank_gives_its_frames_in_the_order_they_were_read() {
    let read = |id: u32| Read::<()> {
        at: CameAt::exact(Instant::from_micros(u64::from(id & 0x3F))),
        id,
        len: 0,
        extended: true,
        is_stamped: true,
        free: (),
    };
    let (stop, ordinary) = (|count| count, |count: u32| 5 << 26 | count);
    let id_at =
        |fronts: &Fronts<8, ()>, place: usize| fronts.places[place].read.as_ref().unwrap().id;
    let mut fronts = Fronts::<8, ()>::EMPTY;
    assert!(fronts.is_empty());
    // the count of the reads wraps within this
    for round in 0..200 {
        fronts.keep(0, read(ordinary(round % 64)));
        fronts.keep(2, read(stop(1)));
        // an interrupt brought a second stop, into a place before the first one's
        fronts.keep(1, read(stop(2)));
        assert_eq!(
            (fronts.first(0), fronts.first(1), fronts.first(2)),
            (Some(2), None, Some(0))
        );
        assert_eq!(fronts.take(2).unwrap().id, stop(1));
        assert_eq!(id_at(&fronts, fronts.first(0).unwrap()), stop(2));
        assert_eq!(fronts.take(1).unwrap().id, stop(2));
        assert_eq!((fronts.first(0), fronts.first(2)), (None, Some(0)));
        assert!(fronts.take(1).is_none());
        fronts.take(0).unwrap();
        assert!(fronts.is_empty());
    }
}
