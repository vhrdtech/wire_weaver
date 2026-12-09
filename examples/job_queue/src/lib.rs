//! A print queue served on the PC to many programs at once, on `wire_weaver_server`.
//!
//! [Queue] is the service: the jobs, the holds and the news every connection hears. Each connection gets a
//! [backend::QueueBackend] of its own, made by [backend::QueueBackend::new] when the connection's link is up, and all
//! of them share one [Queue]. [serve] has the ways to serve it: in the same process, on a local socket, on TCP, on
//! stdio, on UDP and on a socket systemd passed; [access] the hook that decides who may do what.

pub mod access;
pub mod backend;
pub mod client;
pub mod serve;

use job_queue_api::{JobId, Pages, Queued};
use std::collections::VecDeque;
use std::sync::{Arc, Mutex, MutexGuard};
use wire_weaver::{ConnectionId, Principal, Uid};
use wire_weaver_server::Fanout;
use ww_si::Fixed;

/// How many printed jobs a slow listener may fall behind before it misses the oldest.
const PRINTED_QUEUE_LEN_MAX: usize = 16;

// --8<-- [start:queue]
/// The print queue: what every connection's backend shares.
pub struct Queue {
    state: Mutex<State>,
    /// News of a change of `paused`, for the other connections' observers.
    pub paused_changed: Fanout<()>,
    /// Every job as it is printed, for the `printed` streams.
    pub printed: Fanout<JobId>,
}

struct State {
    next_id: u32,
    jobs: VecDeque<Job>,
    paused: bool,
    /// The connections that hold the queue.
    holds: Vec<ConnectionId>,
    /// Who the hook let clear the queue last.
    cleared_by: Option<Principal>,
}

struct Job {
    id: JobId,
    /// The user who submitted it, `None` for a caller without one.
    owner: Option<Uid>,
    pages: Pages,
}
// --8<-- [end:queue]

/// Why [Queue::cancel] refused.
#[derive(Debug, PartialEq, Eq)]
pub enum Refused {
    NoSuchJob,
    NotYours,
}

impl Queue {
    /// An empty queue, not paused.
    pub fn new() -> Arc<Self> {
        Arc::new(Queue {
            state: Mutex::new(State {
                next_id: 1,
                jobs: VecDeque::new(),
                paused: false,
                cleared_by: None,
                holds: vec![],
            }),
            paused_changed: Fanout::new(1),
            printed: Fanout::new(PRINTED_QUEUE_LEN_MAX),
        })
    }

    fn state(&self) -> MutexGuard<'_, State> {
        // a panic while the lock is held leaves the queue as it was, nothing half done
        self.state
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
    }

    /// Queues a job of `owner`.
    pub fn submit(&self, owner: Option<Uid>, pages: Pages) -> JobId {
        let mut state = self.state();
        let id = JobId(state.next_id);
        state.next_id += 1;
        state.jobs.push_back(Job { id, owner, pages });
        id
    }

    /// Cancels `job` for `user`: only the job's owner may.
    pub fn cancel(&self, user: Option<Uid>, job: JobId) -> Result<(), Refused> {
        let mut state = self.state();
        let at = state
            .jobs
            .iter()
            .position(|j| j.id == job)
            .ok_or(Refused::NoSuchJob)?;
        if state.jobs[at].owner.is_none() || state.jobs[at].owner != user {
            return Err(Refused::NotYours);
        }
        state.jobs.remove(at);
        Ok(())
    }

    /// Removes every waiting job, for `by`: the principal the hook named, if any.
    pub fn clear(&self, by: Option<Principal>) {
        let mut state = self.state();
        state.jobs.clear();
        state.cleared_by = by;
    }

    /// Who the queue was cleared for last.
    pub fn cleared_by(&self) -> Option<Principal> {
        self.state().cleared_by
    }

    /// How many jobs and pages wait.
    pub fn queued(&self) -> Queued {
        let state = self.state();
        Queued {
            jobs: Fixed::new(state.jobs.len() as u16),
            pages: Fixed::new(state.jobs.iter().map(|j| u32::from(j.pages.get())).sum()),
        }
    }

    /// Whether the printer takes no jobs.
    pub fn paused(&self) -> bool {
        self.state().paused
    }

    /// Pauses or resumes the printer, and tells every connection.
    pub fn set_paused(&self, paused: bool) {
        self.state().paused = paused;
        self.paused_changed.send(());
    }

    /// `connection` holds the queue until [release](Self::release).
    pub fn hold(&self, connection: ConnectionId) {
        let mut state = self.state();
        if !state.holds.contains(&connection) {
            state.holds.push(connection);
        }
    }

    /// `connection` lets go of its hold, if it has one.
    pub fn release(&self, connection: ConnectionId) {
        self.state().holds.retain(|c| *c != connection);
    }

    /// The printer's turn: prints the oldest job unless the printer is paused or a client holds the queue.
    pub fn print_next(&self) -> Option<JobId> {
        let job = {
            let mut state = self.state();
            if state.paused || !state.holds.is_empty() {
                return None;
            }
            state.jobs.pop_front()?.id
        };
        self.printed.send(job);
        Some(job)
    }
}

#[cfg(test)]
mod tests;
