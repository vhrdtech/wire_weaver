//! The allocator role ([ww_chorus_api::Allocator]), sans-IO: hands node ids to nodes that have none, keeping a
//! table from unique id to node id so a board gets the same id each time, and moves one of two boards found on one
//! node id, unless their ids are fixed.
//!
//! It answers [Allocator::allocate](ww_chorus_api::Allocator) with [BusNode::set_node_id](ww_chorus_api::BusNode)
//! to All, picking in this order:
//!
//! 1. the node id the table has for the board;
//! 2. the id it asks for (`preferred`, the one it had last);
//! 3. the highest id nobody has: not in the table, never heard in the [Roster];
//! 4. the highest id not in the table whose node is offline.
//!
//! An id is never given while the [Roster] hears another board (another unique-id hash) on it, nor the allocator's
//! own. With every id taken a request gets no answer, and its node asks again. The table lives as long as the
//! allocator; a host that keeps it over restarts reads [IdAllocator::entries] and fills it with
//! [IdAllocator::insert].

use wire_weaver::prelude::*;
use ww_chorus_api::args::{AllocateArgs, allocator};
use ww_chorus_api::{IdOrigin, NodeId, UniqueId};

use super::roster::Roster;
use super::{ALLOCATOR_GID, Destination, Source, Transmit, request};
use crate::{ChorusMessage, ChorusTarget};

/// The node ids of a bus by unique id, `N - 1` the highest (64 on CAN, like the [Roster] it reads). In a `static`
/// on a node (`const fn new`).
pub struct IdAllocator<const N: usize> {
    own: NodeId,
    owners: [Option<UniqueId>; N],
}

impl<const N: usize> IdAllocator<N> {
    /// An empty table of the allocator on node `own`, which it never gives out.
    pub const fn new(own: NodeId) -> Self {
        IdAllocator {
            own,
            owners: [None; N],
        }
    }

    /// Gives `node` to the board `unique_id` in the table, from a table kept over restarts or a static plan; it
    /// takes the place of what the table had for either. `false`: `node` is 0, the allocator's own or above `N - 1`.
    pub fn insert(&mut self, unique_id: UniqueId, node: NodeId) -> bool {
        let index = node.0.0 as usize;
        if index == 0 || index >= N || node == self.own {
            return false;
        }
        self.forget(unique_id);
        self.owners[index] = Some(unique_id);
        true
    }

    /// The node id the table has for `unique_id`.
    pub fn node_of(&self, unique_id: UniqueId) -> Option<NodeId> {
        self.owners
            .iter()
            .position(|owner| *owner == Some(unique_id))
            .map(node_id)
    }

    /// The table, by node id.
    pub fn entries(&self) -> impl Iterator<Item = (NodeId, UniqueId)> + '_ {
        self.owners
            .iter()
            .enumerate()
            .filter_map(|(index, owner)| Some((node_id(index), (*owner)?)))
    }

    /// Takes a Chorus message received from `source`: an allocation request gets its answer written into `buf`
    /// (96 bytes hold it), to send from the allocator's node id. `None` for every other message, and when every
    /// node id is taken.
    pub fn handle<'b>(
        &mut self,
        message: &ChorusMessage<'_>,
        roster: &mut Roster<N>,
        buf: &'b mut [u8],
    ) -> Option<Transmit<'b>> {
        let ChorusMessage::Call {
            target: ChorusTarget::Item { trait_gid, item },
            args,
            ..
        } = message
        else {
            return None;
        };
        if *trait_gid != ALLOCATOR_GID || item.get().0 != allocator::ALLOCATE {
            return None;
        }
        let args = AllocateArgs::from_ww_bytes(args.0).ok()?;
        let node = self.pick(args.unique_id, args.preferred, roster)?;
        self.answer(args.unique_id, node, roster, buf)
    }

    /// Moves one of two boards that answered as `node` ([RosterEvent::Conflict](super::roster::RosterEvent)) to
    /// another id: the board the table has on `node` keeps it, else the one with the lower unique id. The answer is
    /// written into `buf`, `None` when every node id is taken, and when the ids are fixed: a person resolves it with
    /// [request::set_node_id].
    pub fn resolve<'b>(
        &mut self,
        node: NodeId,
        unique_ids: [UniqueId; 2],
        roster: &mut Roster<N>,
        buf: &'b mut [u8],
    ) -> Option<Transmit<'b>> {
        // both alike: of a fixed and a movable one the nodes themselves move the movable one
        if roster
            .get(node)
            .is_some_and(|member| member.heartbeat.fixed)
        {
            return None;
        }
        let [a, b] = unique_ids;
        let index = node.0.0 as usize;
        let table = self.owners.get(index).copied().flatten();
        let (keeper, mover) = if table == Some(b) || (table != Some(a) && b < a) {
            (b, a)
        } else {
            (a, b)
        };
        self.insert(keeper, node);
        self.forget(mover);
        let moved = self.pick(mover, None, roster)?;
        self.answer(mover, moved, roster, buf)
    }

    fn answer<'b>(
        &mut self,
        unique_id: UniqueId,
        node: NodeId,
        roster: &mut Roster<N>,
        buf: &'b mut [u8],
    ) -> Option<Transmit<'b>> {
        self.insert(unique_id, node);
        Some(Transmit {
            source: Source::Node(self.own),
            destination: Destination::All,
            bytes: request::set_node_id(
                roster.next_seq(),
                unique_id,
                node,
                IdOrigin::Allocated,
                buf,
            )?,
        })
    }

    fn pick(
        &self,
        unique_id: UniqueId,
        preferred: Option<NodeId>,
        roster: &Roster<N>,
    ) -> Option<NodeId> {
        let free_for = |node: NodeId| {
            let index = node.0.0 as usize;
            index != 0
                && index < N
                && node != self.own
                && self.owners[index].is_none_or(|owner| owner == unique_id)
                && roster.get(node).is_none_or(|member| {
                    !member.online || member.heartbeat.uid_hash == unique_id.hash()
                })
        };
        let highest = |also: &dyn Fn(NodeId) -> bool| {
            (1..N).rev().map(node_id).find(|node| {
                free_for(*node) && self.owners[node.0.0 as usize].is_none() && also(*node)
            })
        };
        self.node_of(unique_id)
            .filter(|node| free_for(*node))
            .or(preferred.filter(|node| free_for(*node)))
            .or_else(|| highest(&|node| roster.get(node).is_none()))
            .or_else(|| highest(&|_| true))
    }

    fn forget(&mut self, unique_id: UniqueId) {
        for owner in &mut self.owners {
            if *owner == Some(unique_id) {
                *owner = None;
            }
        }
    }
}

fn node_id(index: usize) -> NodeId {
    NodeId(UNib32(index as u32))
}
