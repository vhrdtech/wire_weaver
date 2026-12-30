//! Counts why [Server::wait_until](crate::server::Server::wait_until) returns, and how often it is polled. For a bench.
//!
//! One server only: its task is the one writer, so a load and a store are enough.

use core::sync::atomic::{AtomicU32, Ordering::Relaxed};

/// A number that one task counts up, wrapping.
pub struct Count(AtomicU32);

impl Count {
    pub const fn new() -> Self {
        Count(AtomicU32::new(0))
    }

    #[inline(always)]
    pub fn add(&self) {
        self.0.store(self.0.load(Relaxed).wrapping_add(1), Relaxed);
    }

    pub fn get(&self) -> u32 {
        self.0.load(Relaxed)
    }
}

impl Default for Count {
    fn default() -> Self {
        Self::new()
    }
}

/// What ended a wait.
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub enum End {
    Message,
    TransportDown,
    /// The deadline of the link
    Link,
    /// The deadline of the shared time, of the node on the bus (time sync, heartbeat, schedule) or of the calls
    Timed,
    /// The deadline of the caller
    Due,
    /// A request that waits, or a change that another task made
    Turn,
    Urgent,
}

/// The names of [End], in its order.
pub const ENDS: [&str; 7] = ["message", "down", "link", "timed", "due", "turn", "urgent"];

/// Waits that ended at their first poll, by [End]: no wake was needed.
pub static AT_ONCE: [Count; ENDS.len()] = [const { Count::new() }; ENDS.len()];
/// Waits that ended at a later poll, by [End]: a wake did that.
pub static WOKEN: [Count; ENDS.len()] = [const { Count::new() }; ENDS.len()];
/// First polls that found nothing: the task sleeps then.
pub static SLEEPS: Count = Count::new();
/// Later polls that found nothing: a wake for nothing.
pub static FOR_NOTHING: Count = Count::new();

/// Notes a poll of the wait. `end` is `None` when it goes on.
#[inline(always)]
pub(crate) fn polled(is_first: bool, end: Option<End>) {
    let count = match (end, is_first) {
        (Some(end), true) => AT_ONCE.get(end as usize),
        (Some(end), false) => WOKEN.get(end as usize),
        (None, true) => Some(&SLEEPS),
        (None, false) => Some(&FOR_NOTHING),
    };
    if let Some(count) = count {
        count.add();
    }
}
