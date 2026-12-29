//! A driver may start a timer while it is polled, so each poll has to carry the task's own waker.

use std::cell::Cell;
use std::convert::Infallible;
use std::future::{Future, pending, poll_fn};
use std::num::NonZeroU32;
use std::pin::pin;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::task::{Context, Poll, Wake, Waker};

use wire_weaver::lifecycle::Instant;
use ww_device::Clock;
use ww_device::can::mutex::NoopRawMutex;
use ww_device::can::redundant::{CopyWindow, RedundantCan};
use ww_device::can::{CanQueue, CanQueueState, CanRx, CanRxFrame, CanTx};

struct Stopped;

impl Clock for Stopped {
    fn now(&self) -> Instant {
        Instant::from_micros(1000)
    }

    async fn wait_until(&self, _at: Instant) {
        pending().await
    }
}

/// Sends nothing.
struct NoTx;

impl CanTx for NoTx {
    type Error = Infallible;

    async fn send(&mut self, _id: u32, _data: &[u8], _mark: Option<u8>) -> Result<(), Infallible> {
        Ok(())
    }
}

impl CanQueue for NoTx {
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
}

/// Wakes its task with every poll, as a driver does that waits for a time that is over. Has a frame when `frames` is
/// not zero.
struct WakingRx<'a> {
    polls: &'a Cell<usize>,
    frames: Cell<usize>,
}

impl CanRx for WakingRx<'_> {
    type Error = Infallible;

    async fn receive(&mut self, _buf: &mut [u8]) -> Result<CanRxFrame, Infallible> {
        poll_fn(|cx| {
            self.polls.set(self.polls.get() + 1);
            cx.waker().wake_by_ref();
            let Some(left) = self.frames.get().checked_sub(1) else {
                return Poll::Pending;
            };
            self.frames.set(left);
            Poll::Ready(Ok(CanRxFrame {
                id: 0x123,
                extended: false,
                len: 0,
                stamp: None,
            }))
        })
        .await
    }

    fn take_rx_overflows(&mut self) -> u32 {
        0
    }
}

struct Wakes(AtomicUsize);

impl Wake for Wakes {
    fn wake(self: Arc<Self>) {
        self.0.fetch_add(1, Ordering::Relaxed);
    }
}

#[test]
fn every_poll_of_a_driver_can_wake_the_task() {
    let window = CopyWindow::classic(NonZeroU32::new(1_000_000).unwrap());
    let can = RedundantCan::<NoopRawMutex, _, _, 2>::new([NoTx, NoTx], Stopped, window);
    let polls = Cell::new(0);
    let drivers = [0, 1].map(|frames| WakingRx {
        polls: &polls,
        frames: Cell::new(frames),
    });
    let (_tx, mut rx) = can.split::<_, 32, 8>(drivers);
    let wakes = Arc::new(Wakes(AtomicUsize::new(0)));
    let waker = Waker::from(wakes.clone());
    let mut cx = Context::from_waker(&waker);
    let mut buf = [0; 8];

    // one bus has a frame, then none has
    assert!(pin!(rx.receive(&mut buf)).poll(&mut cx).is_ready());
    assert!(pin!(rx.receive(&mut buf)).poll(&mut cx).is_pending());
    assert!(polls.get() > 3, "both were polled each time");
    assert_eq!(wakes.0.load(Ordering::Relaxed), polls.get());
}
