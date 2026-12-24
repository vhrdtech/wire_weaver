//! A small executor for the async client's bench and flash images: tasks polled only after they were woken, and a
//! clock that moves when none is.

use core::cell::{Cell, RefCell};
use core::future::{Future, poll_fn};
use core::pin::Pin;
use core::sync::atomic::{AtomicBool, Ordering};
use core::task::{Context, Poll, RawWaker, RawWakerVTable, Waker};

use critical_section::Mutex;
use ww_device::{Clock, Instant};

/// Waits for a time at once: the loop's, and a call's.
const WAITS_MAX: usize = 4;

static VTABLE: RawWakerVTable =
    RawWakerVTable::new(|flag| RawWaker::new(flag, &VTABLE), wake, wake, |_| {});

fn wake(flag: *const ()) {
    // SAFETY: every waker of `VTABLE` is made by `Flag::waker` from a `&'static AtomicBool`
    unsafe { &*flag.cast::<AtomicBool>() }.store(true, Ordering::Relaxed);
}

/// Whether a task was woken.
pub struct Flag(AtomicBool);

impl Flag {
    pub const fn new() -> Self {
        Self(AtomicBool::new(true))
    }

    fn waker(&'static self) -> Waker {
        let raw = RawWaker::new((&raw const self.0).cast(), &VTABLE);
        // SAFETY: the functions of `VTABLE` only store to the flag, which is a static and atomic
        unsafe { Waker::from_raw(raw) }
    }

    /// Has the task polled.
    pub fn wake(&self) {
        self.0.store(true, Ordering::Relaxed);
    }

    /// Polls the task if it was woken; `None` when it wasn't.
    #[inline(always)]
    pub fn poll<F: Future>(&'static self, task: Pin<&mut F>) -> Option<Poll<F::Output>> {
        if !self.0.load(Ordering::Relaxed) {
            return None;
        }
        self.0.store(false, Ordering::Relaxed);
        Some(task.poll(&mut Context::from_waker(&self.waker())))
    }
}

type Waits = [Option<(Instant, Waker)>; WAITS_MAX];

static NOW: Mutex<Cell<Instant>> = Mutex::new(Cell::new(Instant::from_micros(0)));
static WAITS: Mutex<RefCell<Waits>> = Mutex::new(RefCell::new([const { None }; WAITS_MAX]));

/// The time last given to [Time::set].
#[derive(Clone, Copy)]
pub struct Time;

impl Time {
    /// Moves on and wakes who waited for it.
    pub fn set(self, now: Instant) {
        critical_section::with(|cs| {
            NOW.borrow(cs).set(now);
            for wait in WAITS.borrow(cs).borrow_mut().iter_mut() {
                if let Some((_, waker)) = wait.take_if(|(at, _)| *at <= now) {
                    waker.wake();
                }
            }
        });
    }
}

impl Clock for Time {
    #[inline(never)]
    fn now(&self) -> Instant {
        critical_section::with(|cs| NOW.borrow(cs).get())
    }

    async fn wait_until(&self, at: Instant) {
        poll_fn(|cx| {
            if self.now() >= at {
                return Poll::Ready(());
            }
            critical_section::with(|cs| {
                let mut waits = WAITS.borrow(cs).borrow_mut();
                let is_mine = |wait: &Option<(Instant, Waker)>| {
                    wait.as_ref()
                        .is_none_or(|(_, waker)| waker.will_wake(cx.waker()))
                };
                match waits.iter().position(is_mine) {
                    // a call and the loop wait for one time each
                    Some(free) => waits[free] = Some((at, cx.waker().clone())),
                    // look again
                    None => cx.waker().wake_by_ref(),
                }
            });
            Poll::Pending
        })
        .await
    }
}
