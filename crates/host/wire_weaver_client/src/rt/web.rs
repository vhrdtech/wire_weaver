//! The browser's half: one thread, so a task is a future on the page's event loop and all sleeps share one
//! `setTimeout`.
//!
//! The page's timers count whole milliseconds, and a hidden tab's fire about once a second: a sleep ends late there,
//! never early.

use std::cell::RefCell;
use std::collections::BTreeMap;
use std::future::Future;
use std::pin::Pin;
use std::sync::Arc;
use std::task::{Context, Poll, Waker};
use std::time::Duration;

use gloo_timers::callback::Timeout;
use tokio::sync::{Notify, oneshot};
pub(crate) use web_time::{Instant, SystemTime, UNIX_EPOCH};

/// The longest `setTimeout` asked for, in milliseconds: the page takes 31 bits. A longer sleep is armed again.
const TIMEOUT_MS_MAX: u32 = 3_600_000;

/// Random bits of the page, for seeding an id beside the time.
pub(crate) fn entropy() -> u64 {
    // a float in 0..1 with 52 random bits
    js_sys::Math::random().to_bits()
}

thread_local! {
    static TIMERS: RefCell<Timers> = const { RefCell::new(Timers::new()) };
}

/// The sleeps that wait, by deadline, and the page's timer for the earliest.
struct Timers {
    waiting: BTreeMap<(Instant, u64), Waker>,
    next_id: u64,
    /// The deadline the page's timer is armed for; dropping the [Timeout] disarms it
    armed: Option<(Instant, Timeout)>,
}

impl Timers {
    const fn new() -> Self {
        Timers {
            waiting: BTreeMap::new(),
            next_id: 0,
            armed: None,
        }
    }

    /// Arms the page's timer for the earliest deadline, unless it is.
    fn arm(&mut self) {
        let Some((&(at, _), _)) = self.waiting.first_key_value() else {
            self.armed = None;
            return;
        };
        if self.armed.as_ref().is_some_and(|(armed, _)| *armed == at) {
            return;
        }
        let ms = timeout_ms(at.saturating_duration_since(Instant::now()));
        self.armed = Some((at, Timeout::new(ms, fire)));
    }
}

/// `left` in whole milliseconds, rounded up: a timer that fires early would be armed again.
fn timeout_ms(left: Duration) -> u32 {
    let ms = left.as_nanos().div_ceil(1_000_000);
    u32::try_from(ms).map_or(TIMEOUT_MS_MAX, |ms| ms.min(TIMEOUT_MS_MAX))
}

/// The page's timer fired: wakes every sleep that is due and arms the timer for the next one.
fn fire() {
    let due = TIMERS.with_borrow_mut(|t| {
        // fired: its handle must not disarm a later one
        if let Some((_, timeout)) = t.armed.take() {
            timeout.forget();
        }
        let later = t.waiting.split_off(&(Instant::now(), u64::MAX));
        let due = std::mem::replace(&mut t.waiting, later);
        t.arm();
        due
    });
    // outside the borrow: a waker may drop or start a sleep
    due.into_values().for_each(Waker::wake);
}

/// Sleeps until `deadline`.
pub(crate) fn sleep_until(deadline: Instant) -> Sleep {
    Sleep { deadline, id: None }
}

/// Sleeps `duration` from now.
pub(crate) fn sleep(duration: Duration) -> Sleep {
    let now = Instant::now();
    sleep_until(
        now.checked_add(duration)
            .unwrap_or(now + Duration::from_secs(u32::MAX.into())),
    )
}

/// A sleep; dropping it takes it off the timer.
#[must_use = "a sleep does nothing until it is awaited"]
pub(crate) struct Sleep {
    deadline: Instant,
    /// Its number among the waiting ones, once polled
    id: Option<u64>,
}

impl Future for Sleep {
    type Output = ();

    fn poll(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<()> {
        if Instant::now() >= self.deadline {
            return Poll::Ready(());
        }
        let deadline = self.deadline;
        let known = self.id;
        self.id = Some(TIMERS.with_borrow_mut(|t| {
            let id = known.unwrap_or_else(|| {
                t.next_id += 1;
                t.next_id
            });
            t.waiting.insert((deadline, id), cx.waker().clone());
            t.arm();
            id
        }));
        Poll::Pending
    }
}

impl Drop for Sleep {
    fn drop(&mut self) {
        let Some(id) = self.id else { return };
        // the page's timer stays armed: it finds nothing due and arms itself for what is left
        let waker = TIMERS.with_borrow_mut(|t| t.waiting.remove(&(self.deadline, id)));
        drop(waker);
    }
}

/// The time given to [timeout] ran out.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Elapsed;

/// The output of `future`, or [Elapsed] when it takes longer than `duration`.
pub(crate) async fn timeout<F: Future>(
    duration: Duration,
    future: F,
) -> Result<F::Output, Elapsed> {
    tokio::select! {
        biased;
        output = future => Ok(output),
        () = sleep(duration) => Err(Elapsed),
    }
}

/// Runs `task` on the page's event loop.
pub(crate) fn spawn<T: 'static>(task: impl Future<Output = T> + 'static) -> JoinHandle<T> {
    let (done_tx, done) = oneshot::channel();
    let abort = Arc::new(Notify::new());
    let aborted = Arc::clone(&abort);
    wasm_bindgen_futures::spawn_local(async move {
        tokio::select! {
            biased;
            () = abort.notified() => {}
            output = task => {
                _ = done_tx.send(output);
            }
        }
    });
    JoinHandle {
        done,
        abort: aborted,
    }
}

/// A task's output once it ended, as tokio's: dropping the handle lets the task go on.
#[derive(Debug)]
pub(crate) struct JoinHandle<T> {
    done: oneshot::Receiver<T>,
    abort: Arc<Notify>,
}

impl<T> JoinHandle<T> {
    /// Stops the task at its next await.
    #[cfg_attr(
        not(feature = "clock_sync"),
        allow(dead_code, reason = "only the clock's tasks are stopped")
    )]
    pub(crate) fn abort(&self) {
        self.abort.notify_one();
    }
}

/// The task was stopped before it ended.
#[derive(Clone, Copy, Debug, PartialEq, Eq, thiserror::Error)]
#[error("task was cancelled")]
pub(crate) struct JoinError;

impl JoinError {
    /// As tokio's. A panic ends the page's program, so none arrives here.
    pub(crate) const fn is_panic(self) -> bool {
        false
    }
}

impl<T> Future for JoinHandle<T> {
    type Output = Result<T, JoinError>;

    fn poll(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Self::Output> {
        // the task drops its sender without a value only when it was stopped
        Pin::new(&mut self.done).poll(cx).map_err(|_| JoinError)
    }
}
