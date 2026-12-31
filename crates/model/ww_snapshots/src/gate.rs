//! A gate in front of a resolver's lookups, for tests (feature `test-support`): a closed gate holds every lookup and
//! every inlining until the test opens it, and names the threads that came through. A test proves with it that a
//! program does its lookups off its async runtime's threads, and that the runtime goes on meanwhile.

use crate::locked::Locked;
use std::sync::{Condvar, Mutex};
use std::thread::ThreadId;

/// Holds a resolver's lookups while closed ([crate::Resolver::with_gate]).
#[derive(Debug, Default)]
pub struct Gate {
    state: Mutex<State>,
    changed: Condvar,
}

#[derive(Debug, Default)]
struct State {
    closed: bool,
    /// The threads waiting at the gate now
    held: Vec<ThreadId>,
    /// Every thread that came to the gate, each once, in order
    came: Vec<ThreadId>,
}

impl Gate {
    /// An open gate: lookups pass, their threads are named.
    pub fn new() -> Self {
        Self::default()
    }

    /// A closed gate: the first lookup waits.
    pub fn closed() -> Self {
        let gate = Self::default();
        gate.close();
        gate
    }

    /// Holds the lookups from now on.
    pub fn close(&self) {
        self.state.locked().closed = true;
    }

    /// Lets every lookup through, those held and those after.
    pub fn open(&self) {
        self.state.locked().closed = false;
        self.changed.notify_all();
    }

    /// The thread of a lookup the closed gate holds, once there is one. Blocks the calling thread: an async test calls
    /// it through `spawn_blocking`.
    pub fn wait_held(&self) -> ThreadId {
        let mut state = self.state.locked();
        loop {
            if let Some(thread) = state.held.first() {
                return *thread;
            }
            state = self
                .changed
                .wait(state)
                .expect("lock poisoned: a thread panicked while holding it");
        }
    }

    /// Every thread that came to the gate, open or closed, each once.
    pub fn threads(&self) -> Vec<ThreadId> {
        self.state.locked().came.clone()
    }

    /// Passes the gate: waits while it is closed.
    pub(crate) fn pass(&self) {
        let me = std::thread::current().id();
        let mut state = self.state.locked();
        if !state.came.contains(&me) {
            state.came.push(me);
        }
        if !state.closed {
            return;
        }
        state.held.push(me);
        self.changed.notify_all();
        while state.closed {
            state = self
                .changed
                .wait(state)
                .expect("lock poisoned: a thread panicked while holding it");
        }
        state.held.retain(|t| *t != me);
    }
}
