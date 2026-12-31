//! A timer that wakes on time to a few tens of microseconds, for the frame accumulation window (CLT-50): tokio's
//! timer counts whole milliseconds and rounds a deadline up to the next one, so a 1 ms window cost 1-2 ms more than
//! asked. One thread for the whole process keeps the deadlines that are near and wakes their waiters; deadlines
//! further away wait on tokio's timer first.

use std::cmp::Reverse;
use std::collections::BinaryHeap;
use std::sync::OnceLock;
use std::sync::mpsc;
use std::time::{Duration, Instant};

use tokio::sync::oneshot;

/// Deadlines closer than this are left to the fine timer thread, further ones first wait on tokio's timer for the
/// rest: its rounding (up to 1 ms late) is then still before the deadline.
const FINE_SPAN: Duration = Duration::from_millis(2);

/// Sleep until `deadline` on tokio's clock, waking within a few tens of microseconds of it on a running clock.
///
/// On a paused clock (`start_paused` tests) the fine timer thread isn't asked: tokio's own timer ends the sleep, as it
/// moves the paused clock forward. A wake from the thread would do more than nothing there. The system may stop the
/// thread in the middle of it, with the task marked as woken and not queued yet: nothing else can wake the task then,
/// the runtime looks idle and the paused clock runs ahead, past timeouts, while the task has work.
pub(crate) async fn sleep_until(deadline: tokio::time::Instant) {
    let fine = async {
        if let Some(coarse) = deadline.checked_sub(FINE_SPAN)
            && coarse > tokio::time::Instant::now()
        {
            tokio::time::sleep_until(coarse).await;
        }
        if tokio::time::Instant::now() < deadline {
            if is_paused() {
                return std::future::pending().await;
            }
            // read after the check, whose time is part of the wait then
            let left = deadline.saturating_duration_since(tokio::time::Instant::now());
            wait(left).await;
        }
        if tokio::time::Instant::now() < deadline {
            // the clock was paused meanwhile: tokio's timer ends the sleep
            std::future::pending::<()>().await;
        }
    };
    tokio::select! {
        _ = fine => {}
        _ = tokio::time::sleep_until(deadline) => {}
    }
}

/// Whether tokio's clock stands still while the wall clock goes on, which tokio doesn't tell. A running clock reads the
/// wall clock, so it moved once the wall clock did: that takes one tick, tens of nanoseconds.
fn is_paused() -> bool {
    let before = tokio::time::Instant::now();
    let wall = Instant::now();
    while Instant::now() <= wall {
        std::hint::spin_loop();
    }
    tokio::time::Instant::now() == before
}

/// Waits `d` on the wall clock, on the fine timer thread.
async fn wait(d: Duration) {
    let (tx, rx) = oneshot::channel();
    if thread().send((Instant::now() + d, tx)).is_err() {
        // no timer thread: tokio's timer ends the sleep
        return std::future::pending().await;
    }
    _ = rx.await;
}

type Entry = (Instant, oneshot::Sender<()>);

fn thread() -> &'static mpsc::Sender<Entry> {
    static TX: OnceLock<mpsc::Sender<Entry>> = OnceLock::new();
    TX.get_or_init(|| {
        let (tx, rx) = mpsc::channel::<Entry>();
        let spawned = std::thread::Builder::new()
            .name("ww-fine-timer".into())
            .spawn(move || run(rx));
        if let Err(e) = spawned {
            tracing::warn!("no fine timer thread, accumulation windows are rounded up to ms: {e}");
        }
        tx
    })
}

/// Wakes each waiter at its deadline; a waiter that went away (its sleep was cancelled) is dropped then.
fn run(rx: mpsc::Receiver<Entry>) {
    // ordered by deadline only, the sender is carried along
    struct ByDeadline(Entry);
    impl PartialEq for ByDeadline {
        fn eq(&self, other: &Self) -> bool {
            self.0.0 == other.0.0
        }
    }
    impl Eq for ByDeadline {}
    impl PartialOrd for ByDeadline {
        fn partial_cmp(&self, other: &Self) -> Option<std::cmp::Ordering> {
            Some(self.cmp(other))
        }
    }
    impl Ord for ByDeadline {
        fn cmp(&self, other: &Self) -> std::cmp::Ordering {
            self.0.0.cmp(&other.0.0)
        }
    }

    let mut waiting: BinaryHeap<Reverse<ByDeadline>> = BinaryHeap::new();
    loop {
        let now = Instant::now();
        while waiting.peek().is_some_and(|Reverse(e)| e.0.0 <= now) {
            let Reverse(ByDeadline((_, tx))) = waiting.pop().expect("peeked");
            _ = tx.send(());
        }
        let next = match waiting.peek() {
            Some(Reverse(e)) => rx.recv_timeout(e.0.0 - now),
            None => rx.recv().map_err(|_| mpsc::RecvTimeoutError::Disconnected),
        };
        match next {
            Ok(entry) => waiting.push(Reverse(ByDeadline(entry))),
            Err(mpsc::RecvTimeoutError::Timeout) => {}
            Err(mpsc::RecvTimeoutError::Disconnected) => return,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::pin::pin;
    use std::sync::Arc;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::task::{Context, Wake, Waker};

    /// Counts its wakes.
    #[derive(Default)]
    struct Wakes(AtomicUsize);

    impl Wake for Wakes {
        fn wake(self: Arc<Self>) {
            self.0.fetch_add(1, Ordering::SeqCst);
        }
    }

    /// Polls a sleep of 1 ms once, lets the fine timer thread go past its deadline on the wall clock, and says how
    /// often the thread woke the sleep.
    fn wakes_from_the_thread() -> usize {
        let wakes = Arc::new(Wakes::default());
        let waker = Waker::from(wakes.clone());
        let deadline = tokio::time::Instant::now() + Duration::from_millis(1);
        let mut sleep = pin!(sleep_until(deadline));
        assert!(
            sleep
                .as_mut()
                .poll(&mut Context::from_waker(&waker))
                .is_pending()
        );
        // the thread wakes in the order of the deadlines: it is done with the sleep once it answers a later one
        let (tx, rx) = oneshot::channel();
        let later = Instant::now() + Duration::from_millis(1);
        thread().send((later, tx)).expect("the thread runs");
        rx.blocking_recv().expect("the thread answers");
        wakes.0.load(Ordering::SeqCst)
    }

    /// The runtime isn't polled meanwhile, so every wake is the thread's. One on a paused clock lets the clock run
    /// ahead when the system stops the thread in the middle of it.
    #[test]
    fn the_thread_wakes_a_sleep_on_a_running_clock_only() {
        let runtime = |paused| {
            tokio::runtime::Builder::new_current_thread()
                .enable_time()
                .start_paused(paused)
                .build()
                .expect("a runtime")
        };
        for (paused, wakes) in [(false, 1), (true, 0)] {
            let runtime = runtime(paused);
            let _entered = runtime.enter();
            assert_eq!(is_paused(), paused);
            assert_eq!(wakes_from_the_thread(), wakes, "paused: {paused}");
        }
    }

    /// Wakes after the deadline, never before; on a paused clock the sleep ends exactly at it.
    #[tokio::test(start_paused = true)]
    async fn paused_clock_ends_at_the_deadline() {
        let t = tokio::time::Instant::now();
        sleep_until(t + Duration::from_micros(1500)).await;
        assert!(t.elapsed() >= Duration::from_micros(1500));
        // tokio's own timer moves the paused clock to the next whole ms
        assert!(t.elapsed() <= Duration::from_millis(2), "{:?}", t.elapsed());
    }

    /// On the wall clock it never wakes before the deadline (how late it wakes depends on the PC's load, which a
    /// test can't bound).
    #[tokio::test]
    async fn never_wakes_early() {
        for us in [0, 50, 300, 900, 2500] {
            let t = tokio::time::Instant::now();
            let deadline = t + Duration::from_micros(us);
            sleep_until(deadline).await;
            assert!(tokio::time::Instant::now() >= deadline, "{us} us");
        }
    }
}
