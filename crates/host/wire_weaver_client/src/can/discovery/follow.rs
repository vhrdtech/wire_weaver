//! Discovery on a bus the ww hub shares (CBUS-22): the hub reads the nodes' infos and hands out node ids for all
//! programs, a discovery follows the heartbeats and takes the rest from the hub.

use std::sync::Arc;

use tokio::sync::broadcast;
use tokio::task::AbortHandle;
use tokio::time::Instant;
use ww_hub_api::BusPart;

use super::{
    DiscoveryEvent, NodeId, Role, Shared, UniqueId, emit, learn, random_below, tell_liveliness,
};
use crate::can::over_hub::{Fact, HubLink, Wish};

/// A discovery's part in the hub's: what it wants the hub to do, and the task that takes what the hub learns.
pub(super) struct Follow {
    wish: Wish,
    task: AbortHandle,
}

impl Drop for Follow {
    fn drop(&mut self) {
        self.task.abort();
    }
}

fn part_of(role: Role) -> BusPart {
    BusPart {
        host: role != Role::Listener,
        allocator: role == Role::Allocator,
    }
}

impl Follow {
    pub(super) fn start(link: &Arc<HubLink>, shared: Arc<Shared>, role: Role) -> Follow {
        let facts = link.facts();
        // what came before the facts are followed
        for fact in link.known() {
            shared.take_fact(fact);
        }
        let task = tokio::spawn(follow(link.clone(), facts, shared));
        Follow {
            wish: Wish::new(link.clone(), part_of(role)),
            task: task.abort_handle(),
        }
    }

    pub(super) fn set_role(&self, role: Role) {
        self.wish.set(part_of(role));
    }

    /// The hub's allocator table, by node id: empty without the allocator role.
    pub(super) fn allocations(&self) -> Vec<(NodeId, UniqueId)> {
        self.wish.allocations()
    }
}

async fn follow(link: Arc<HubLink>, mut facts: broadcast::Receiver<Fact>, shared: Arc<Shared>) {
    loop {
        match facts.recv().await {
            Ok(fact) => shared.take_fact(fact),
            Err(broadcast::error::RecvError::Lagged(_)) => {
                for fact in link.known() {
                    shared.take_fact(fact);
                }
            }
            Err(broadcast::error::RecvError::Closed) => return,
        }
    }
}

impl Shared {
    fn take_fact(&self, fact: Fact) {
        // discovery stopped with its bus
        let Some(events) = self.events.upgrade() else {
            return;
        };
        let event = match fact {
            Fact::Ids(ids) => {
                let mut state = self.state.lock().expect("not poisoned");
                state.roster.set_seqs(ids, random_below(u32::MAX));
                state.liveliness.set_deaf(Instant::now(), false);
                // it waits for publications again
                self.wake.notify_one();
                return;
            }
            Fact::Missed => {
                let mut state = self.state.lock().expect("not poisoned");
                state.liveliness.host_missed_messages(Instant::now());
                return;
            }
            Fact::Away => {
                let mut state = self.state.lock().expect("not poisoned");
                state.liveliness.set_deaf(Instant::now(), true);
                return;
            }
            Fact::Info { node, info } => {
                let mut state = self.state.lock().expect("not poisoned");
                let state = &mut *state;
                if let Some(event) = learn(&mut state.roster, &mut state.infos, node, info) {
                    tell_liveliness(&mut state.liveliness, &state.roster, &event);
                    // it may wait for the node's next publication now
                    self.wake.notify_one();
                    emit(&events, event);
                }
                return;
            }
            Fact::Conflict { node, unique_ids } => DiscoveryEvent::Conflict { node, unique_ids },
            Fact::Allocated { unique_id, node } => DiscoveryEvent::Allocated { unique_id, node },
        };
        emit(&events, event);
    }
}
