//! Tasks and a clock without real time. A task is polled only after its waker was called: a lost wakeup stops the
//! test instead of hiding behind a busy loop.

use std::cell::RefCell;
use std::collections::VecDeque;
use std::future::{Future, poll_fn};
use std::pin::Pin;
use std::rc::Rc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::task::{Context, Poll, Wake, Waker};

use ww_device::{Clock, Instant};

/// Time that moves when every task waits.
#[derive(Clone, Default)]
pub struct SimClock(Arc<Mutex<Time>>);

#[derive(Default)]
struct Time {
    now: u64,
    waits: Vec<(u64, Waker)>,
}

impl SimClock {
    /// Moves on to the next time somebody waits for, at most `until`; `false` when it is there.
    pub fn step(&self, until: u64) -> bool {
        let mut time = self.0.lock().unwrap();
        if time.now >= until {
            return false;
        }
        let next = time.waits.iter().map(|(at, _)| *at).min();
        time.now = next.unwrap_or(until).clamp(time.now, until);
        let now = time.now;
        let due: Vec<_> = time.waits.extract_if(.., |(at, _)| *at <= now).collect();
        drop(time);
        for (_, waker) in due {
            waker.wake();
        }
        true
    }

    /// Microseconds since the start.
    pub fn us(&self) -> u64 {
        self.0.lock().unwrap().now
    }
}

impl Clock for SimClock {
    fn now(&self) -> Instant {
        Instant::from_micros(self.us())
    }

    async fn wait_until(&self, at: Instant) {
        poll_fn(|cx| {
            let mut time = self.0.lock().unwrap();
            if time.now >= at.as_micros() {
                return Poll::Ready(());
            }
            time.waits.push((at.as_micros(), cx.waker().clone()));
            Poll::Pending
        })
        .await
    }
}

struct Flag(AtomicBool);

impl Wake for Flag {
    fn wake(self: Arc<Self>) {
        self.0.store(true, Ordering::Relaxed);
    }
}

/// A future that is polled when it was woken.
pub struct Task<'a, T> {
    future: Pin<Box<dyn Future<Output = T> + 'a>>,
    is_woken: Arc<Flag>,
    pub result: Option<T>,
}

impl<'a, T> Task<'a, T> {
    pub fn new(future: impl Future<Output = T> + 'a) -> Self {
        Self {
            future: Box::pin(future),
            is_woken: Arc::new(Flag(AtomicBool::new(true))),
            result: None,
        }
    }

    /// Polls once if it was woken; says whether it was.
    pub fn step(&mut self) -> bool {
        if self.result.is_some() || !self.is_woken.0.swap(false, Ordering::Relaxed) {
            return false;
        }
        let waker = Waker::from(self.is_woken.clone());
        if let Poll::Ready(result) = self.future.as_mut().poll(&mut Context::from_waker(&waker)) {
            self.result = Some(result);
        }
        true
    }

    /// Never drops the future.
    pub fn forget(self) {
        std::mem::forget(self.future);
    }
}

/// The tasks that run beside what a test does.
pub struct World<'a> {
    pub clock: SimClock,
    tasks: Vec<Task<'a, ()>>,
}

impl<'a> World<'a> {
    pub fn new(clock: &SimClock) -> Self {
        Self {
            clock: clock.clone(),
            tasks: vec![],
        }
    }

    pub fn spawn(&mut self, future: impl Future<Output = ()> + 'a) {
        self.tasks.push(Task::new(future));
    }

    /// Polls every woken task once, says whether there was one.
    pub fn step(&mut self) -> bool {
        self.tasks.iter_mut().fold(false, |any, t| t.step() | any)
    }

    /// Runs all tasks until each waits, without time passing.
    pub fn settle(&mut self) {
        let mut rounds = 0;
        while self.step() {
            rounds += 1;
            assert!(rounds < 10_000, "a task wakes itself for good");
        }
    }

    /// Runs `tasks` too, until each waits.
    pub fn settle_with<T>(&mut self, tasks: &mut [Task<'_, T>]) {
        while tasks.iter_mut().fold(self.step(), |any, t| t.step() | any) {}
    }

    /// Lets time pass.
    pub fn pass(&mut self, ms: u64) {
        let until = self.clock.us() + ms * 1000;
        self.settle();
        while self.clock.step(until) {
            self.settle();
        }
    }

    /// Runs `future` to its end, for a minute at most.
    pub fn run<T>(&mut self, future: impl Future<Output = T>) -> T {
        self.finish(Task::new(future))
    }

    /// Runs `task` to its end, for a minute at most.
    pub fn finish<T>(&mut self, task: Task<'_, T>) -> T {
        self.finish_all(vec![task]).remove(0)
    }

    /// Runs `tasks` side by side to their end, for a minute at most.
    pub fn finish_all<T>(&mut self, mut tasks: Vec<Task<'_, T>>) -> Vec<T> {
        let until = self.clock.us() + 60_000_000;
        loop {
            self.settle_with(&mut tasks);
            if tasks.iter().all(|task| task.result.is_some()) {
                return tasks.into_iter().filter_map(|task| task.result).collect();
            }
            assert!(self.clock.step(until), "it waits for good");
        }
    }
}

/// A queue between tasks.
pub struct Mailbox<T>(Rc<RefCell<(VecDeque<T>, Option<Waker>)>>);

impl<T> Clone for Mailbox<T> {
    fn clone(&self) -> Self {
        Self(self.0.clone())
    }
}

impl<T> Default for Mailbox<T> {
    fn default() -> Self {
        Self::new()
    }
}

impl<T> Mailbox<T> {
    pub fn new() -> Self {
        Self(Rc::new(RefCell::new((VecDeque::new(), None))))
    }

    pub fn push(&self, item: T) {
        let mut inner = self.0.borrow_mut();
        inner.0.push_back(item);
        if let Some(waker) = inner.1.take() {
            waker.wake();
        }
    }

    pub fn try_take(&self) -> Option<T> {
        self.0.borrow_mut().0.pop_front()
    }

    pub async fn take(&self) -> T {
        poll_fn(|cx| {
            let mut inner = self.0.borrow_mut();
            if let Some(item) = inner.0.pop_front() {
                return Poll::Ready(item);
            }
            inner.1 = Some(cx.waker().clone());
            Poll::Pending
        })
        .await
    }
}
