//! Who wakes the task of the server, and how often it polls `receive` without a wake.
//!
//! embassy's timers refuse a foreign waker, so nothing wraps one. Instead each poll of the task notes where the task
//! stood, and which interrupts ran since the poll before.

use core::future::poll_fn;
use core::pin::pin;
use core::sync::atomic::{AtomicU8, Ordering::Relaxed};

use ww_device::wakes::Count;

/// Where the task stands while it doesn't run.
#[derive(Copy, Clone, Debug)]
pub enum Place {
    /// In [ww_device::Server::wait_until]
    Waits,
    /// In [ww_device::Server::handle]: a reply, a time sync or a heartbeat waits for room
    Handles,
    /// In the load: a message waits for room
    Sends,
    /// It let the other tasks run, and wakes itself
    Yields,
}

pub const PLACES: [&str; 4] = ["waits", "handles", "sends", "yields"];

/// What ran since the poll before, one bit each. Without one it was a timer, the task itself or another task.
const CAUSES: usize = 4;
pub const CAUSE_NAMES: [&str; CAUSES] = ["rx", "tx", "slot", "stop"];
/// Line 0 of a controller that had a new frame.
pub static WITH_FRAME: Count = Count::new();
/// Line 0 without one: a sent or cancelled frame, a change of the bus.
pub static WITHOUT_FRAME: Count = Count::new();
/// The timer of the slots.
pub static SLOT_TIMER: Count = Count::new();
/// Line 1.
pub static STOP_LINE: Count = Count::new();
static INTERRUPTS: [&Count; CAUSES] = [&WITH_FRAME, &WITHOUT_FRAME, &SLOT_TIMER, &STOP_LINE];

/// Polls of the task by [Place], and by the bits of what ran before.
pub static POLLS: [[Count; 1 << CAUSES]; PLACES.len()] =
    [const { [const { Count::new() }; 1 << CAUSES] }; PLACES.len()];
static PLACE: AtomicU8 = AtomicU8::new(Place::Waits as u8);

/// Rounds of the loop in `node::serve`, with the load on and off. Each ends with one yield.
pub static ROUNDS_LOADED: Count = Count::new();
pub static ROUNDS_IDLE: Count = Count::new();
/// Rounds that ended with the most messages, and not because nothing was left.
pub static ROUNDS_FULL: Count = Count::new();

/// Frames that `receive` gave the server, its errors too.
pub static FRAMES: Count = Count::new();
/// Polls of `receive` that found none.
pub static EMPTY: Count = Count::new();

/// Runs `serve`, the whole task, and notes each of its polls.
pub async fn noted<R>(serve: impl Future<Output = R>) -> R {
    let mut serve = pin!(serve);
    let mut before = [0; CAUSES];
    poll_fn(|cx| {
        let mut causes = 0;
        for (bit, (count, before)) in INTERRUPTS.iter().zip(&mut before).enumerate() {
            let now = count.get();
            if now != *before {
                causes |= 1 << bit;
            }
            *before = now;
        }
        let place = usize::from(PLACE.load(Relaxed));
        if let Some(count) = POLLS.get(place).and_then(|polls| polls.get(causes)) {
            count.add();
        }
        serve.as_mut().poll(cx)
    })
    .await
}

/// The task stands at `place` while `what` waits.
pub async fn at<R>(place: Place, what: impl Future<Output = R>) -> R {
    PLACE.store(place as u8, Relaxed);
    what.await
}

/// Counts the polls of `receive`, one call of it.
pub async fn received<R>(receive: impl Future<Output = R>) -> R {
    let mut receive = pin!(receive);
    poll_fn(|cx| {
        let polled = receive.as_mut().poll(cx);
        let count = if polled.is_ready() { &FRAMES } else { &EMPTY };
        count.add();
        polled
    })
    .await
}
