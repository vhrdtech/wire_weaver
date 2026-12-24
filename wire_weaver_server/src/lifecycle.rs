//! What the server shares with its connections: its stage (keep going, finish up, or stop now) and its load.

use crate::sync::locked;
use std::collections::HashMap;
use std::sync::Mutex;
use std::sync::atomic::{AtomicU8, AtomicUsize, Ordering};
use std::task::{Context, Waker};
use wire_weaver::DisconnectReason;

/// Where the server is in its life.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) enum Stage {
    /// Serving.
    Run = 0,
    /// Shutting down: connections finish the requests they have and disconnect.
    Drain = 1,
    /// The grace time is over: connections disconnect at once.
    Abort = 2,
}

/// The server's stage and load, shared with every connection.
pub(crate) struct Lifecycle {
    stage: AtomicU8,
    watchers: Mutex<Watchers>,
    /// Requests that run now, across all connections.
    running: AtomicUsize,
    /// What connections tell their clients when they disconnect for the shutdown.
    reason: Mutex<DisconnectReason>,
}

/// The connections' tasks to wake at the next stage, by the key of their [Watch].
#[derive(Default)]
struct Watchers {
    wakers: HashMap<u64, Waker>,
    /// The key of the next [Watch]: a `u64` never wraps here.
    next_key: u64,
}

/// One connection's watch on the server's stage. Dropped with the connection, it takes its waker along: a waker keeps
/// the whole memory of its task, also after the task ended (SRV-114).
pub(crate) struct Watch<'a> {
    life: &'a Lifecycle,
    key: u64,
}

impl Watch<'_> {
    /// The stage now; the task of `cx`, and only the one of the last call, is woken when it changes.
    pub(crate) fn stage(&mut self, cx: &mut Context<'_>) -> Stage {
        let waker = cx.waker();
        let replaced = {
            let mut watchers = locked(&self.life.watchers);
            match watchers.wakers.get(&self.key) {
                Some(known) if known.will_wake(waker) => None,
                _ => watchers.wakers.insert(self.key, waker.clone()),
            }
        };
        // outside the lock: a task that goes with its last waker may drop a watch
        drop(replaced);
        // after the waker is in place: a change from here on wakes it
        self.life.stage()
    }
}

impl Drop for Watch<'_> {
    fn drop(&mut self) {
        let waker = locked(&self.life.watchers).wakers.remove(&self.key);
        // outside the lock, as in `stage`
        drop(waker);
    }
}

/// What a server's shutdown future completes with: the reason its connections give their clients. `()` is
/// [DisconnectReason::Shutdown]; a program that goes away for a reason of its own (the ww hub handing over to a
/// newer one) completes with that [DisconnectReason].
pub trait ShutdownReason {
    /// The reason clients are told.
    fn disconnect_reason(self) -> DisconnectReason;
}

impl ShutdownReason for () {
    fn disconnect_reason(self) -> DisconnectReason {
        DisconnectReason::Shutdown
    }
}

impl ShutdownReason for DisconnectReason {
    fn disconnect_reason(self) -> DisconnectReason {
        self
    }
}

/// A request counted as running; counted down when dropped.
pub(crate) struct Running<'a>(&'a AtomicUsize);

impl Drop for Running<'_> {
    fn drop(&mut self) {
        self.0.fetch_sub(1, Ordering::AcqRel);
    }
}

impl Lifecycle {
    pub(crate) fn new() -> Self {
        Lifecycle {
            stage: AtomicU8::new(Stage::Run as u8),
            watchers: Mutex::default(),
            running: AtomicUsize::new(0),
            reason: Mutex::new(DisconnectReason::Shutdown),
        }
    }

    /// Count a request as running, unless `max` of them run already.
    pub(crate) fn start_request(&self, max: usize) -> Option<Running<'_>> {
        self.running
            .try_update(Ordering::AcqRel, Ordering::Acquire, |n| {
                (n < max).then_some(n + 1)
            })
            .ok()
            .map(|_| Running(&self.running))
    }

    /// A watch on the stage for one connection.
    pub(crate) fn watch(&self) -> Watch<'_> {
        let mut watchers = locked(&self.watchers);
        let key = watchers.next_key;
        watchers.next_key += 1;
        Watch { life: self, key }
    }

    pub(crate) fn stage(&self) -> Stage {
        match self.stage.load(Ordering::Acquire) {
            0 => Stage::Run,
            1 => Stage::Drain,
            _ => Stage::Abort,
        }
    }

    /// What connections tell their clients when they disconnect.
    pub(crate) fn reason(&self) -> DisconnectReason {
        *locked(&self.reason)
    }

    /// Shutdown was asked for with `reason`: [Stage::Drain].
    pub(crate) fn shut_down(&self, reason: DisconnectReason) {
        *locked(&self.reason) = reason;
        self.set(Stage::Drain);
    }

    /// Move on to `stage` and wake every connection.
    pub(crate) fn set(&self, stage: Stage) {
        self.stage.store(stage as u8, Ordering::Release);
        let wakers = std::mem::take(&mut locked(&self.watchers).wakers);
        wakers.into_values().for_each(Waker::wake);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Arc;
    use std::task::Wake;

    /// A task that counts its wakes.
    #[derive(Default)]
    struct Task(AtomicUsize);

    impl Wake for Task {
        fn wake(self: Arc<Self>) {
            self.0.fetch_add(1, Ordering::Relaxed);
        }
    }

    impl Task {
        fn wakes(&self) -> usize {
            self.0.load(Ordering::Relaxed)
        }
    }

    fn poll(watch: &mut Watch<'_>, task: &Arc<Task>) -> Stage {
        watch.stage(&mut Context::from_waker(&Waker::from(task.clone())))
    }

    #[test]
    fn an_ended_connection_leaves_no_waker() {
        let life = Lifecycle::new();
        let stays = Arc::new(Task::default());
        let mut staying = life.watch();
        assert_eq!(poll(&mut staying, &stays), Stage::Run);
        for _ in 0..1000 {
            let task = Arc::new(Task::default());
            let mut watch = life.watch();
            assert_eq!(poll(&mut watch, &task), Stage::Run);
            assert_eq!(poll(&mut watch, &task), Stage::Run);
            assert_eq!(locked(&life.watchers).wakers.len(), 2);
            drop(watch);
            assert_eq!(Arc::strong_count(&task), 1, "a waker of an ended task");
        }
        assert_eq!(locked(&life.watchers).wakers.len(), 1);
    }

    #[test]
    fn a_moved_connection_keeps_only_its_new_waker() {
        let life = Lifecycle::new();
        let (old, new) = (Arc::new(Task::default()), Arc::new(Task::default()));
        let mut watch = life.watch();
        poll(&mut watch, &old);
        poll(&mut watch, &new);
        assert_eq!(Arc::strong_count(&old), 1, "a waker of the old task");
        life.shut_down(DisconnectReason::Shutdown);
        assert_eq!((old.wakes(), new.wakes()), (0, 1));
    }

    #[test]
    fn every_live_connection_is_woken_at_each_stage() {
        let life = Lifecycle::new();
        let tasks: Vec<_> = (0..100).map(|_| Arc::new(Task::default())).collect();
        let mut watches: Vec<_> = tasks.iter().map(|_| life.watch()).collect();
        // others came and went between them
        for _ in 0..10 {
            poll(&mut life.watch(), &Arc::new(Task::default()));
        }
        for (n, stage) in [Stage::Run, Stage::Drain, Stage::Abort]
            .into_iter()
            .enumerate()
        {
            if stage != Stage::Run {
                life.set(stage);
            }
            for (watch, task) in watches.iter_mut().zip(&tasks) {
                assert_eq!(task.wakes(), n);
                assert_eq!(poll(watch, task), stage);
            }
        }
    }
}
