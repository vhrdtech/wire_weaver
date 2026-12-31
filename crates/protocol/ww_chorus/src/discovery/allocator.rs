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
//! own or another host's ([IdAllocator::set_hosts]). With every id taken a request gets no answer, and its node asks
//! again.
//!
//! A board that asks isn't in the table yet: anybody can ask, in any board's name. It waits in one of
//! [UNCONFIRMED_MAX] places for [UNCONFIRMED_FOR], and gets into the table with its own heartbeat from the id it was
//! given ([IdAllocator::heard]). With every place taken a board that is not in the table gets no answer until one is
//! free. So requests that nobody stands behind take no ids for longer than that, and a board of the table gets its id
//! whatever else is asked.
//!
//! The table lives as long as the
//! allocator; a host that keeps it over restarts reads [IdAllocator::entries] and fills it with
//! [IdAllocator::insert].

use wire_weaver::prelude::*;
use ww_chorus_api::args::{AllocateArgs, allocator};
use ww_chorus_api::{Heartbeat, IdOrigin, NodeId, UniqueId};
use ww_si::Micros;
use ww_si::origins::DeviceMicros;

use super::host::HOSTS_MAX;
use super::roster::Roster;
use super::{ALLOCATOR_GID, Destination, Source, Transmit, request};
use crate::{ChorusMessage, ChorusTarget};

/// The boards that were given an id and didn't send a heartbeat from it yet, at most.
pub const UNCONFIRMED_MAX: usize = 8;

/// How long a board has to send a heartbeat from the id it was given. It sends one at once, so this is for lost
/// frames: a board that heard no answer asks again after 2.05 s at most.
pub const UNCONFIRMED_FOR: Micros<u64> = Micros::new(5_000_000);

/// What a board without a node id asks for, `None` for another message or one that can't be read.
pub fn allocation(message: &ChorusMessage<'_>) -> Option<AllocateArgs> {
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
    AllocateArgs::from_ww_bytes(args.0).ok()
}

/// A board that was given an id and wasn't heard on it yet.
#[derive(Copy, Clone, Debug)]
struct Unconfirmed {
    unique_id: UniqueId,
    node: NodeId,
    /// Raw µs since boot. Asking again doesn't extend it
    expires: u64,
}

/// The node ids of a bus by unique id, `N - 1` the highest (64 on CAN, like the [Roster] it reads). In a `static`
/// on a node (`const fn new`).
pub struct IdAllocator<const N: usize> {
    own: NodeId,
    owners: [Option<UniqueId>; N],
    unconfirmed: [Option<Unconfirmed>; UNCONFIRMED_MAX],
    hosts: [Option<NodeId>; HOSTS_MAX],
}

impl<const N: usize> IdAllocator<N> {
    /// An empty table of the allocator on node `own`, which it never gives out.
    pub const fn new(own: NodeId) -> Self {
        IdAllocator {
            own,
            owners: [None; N],
            unconfirmed: [None; UNCONFIRMED_MAX],
            hosts: [None; HOSTS_MAX],
        }
    }

    /// The allocator is on node `own` from now on.
    pub fn set_own(&mut self, own: NodeId) {
        self.own = own;
    }

    /// The node ids of the other hosts on the bus now, which it never gives out. More than [HOSTS_MAX] are not taken.
    pub fn set_hosts(&mut self, hosts: impl IntoIterator<Item = NodeId>) {
        self.hosts = [None; HOSTS_MAX];
        for (slot, host) in self.hosts.iter_mut().zip(hosts) {
            *slot = Some(host);
        }
    }

    /// Whether a board of the table, or one that waits for its heartbeat, has `node`.
    pub fn is_given(&self, now: DeviceMicros<u64>, node: NodeId) -> bool {
        let owned = self.owners.get(node.0.0 as usize);
        owned.is_some_and(Option::is_some)
            || self.waiting(now.raw()).any(|board| board.node == node)
    }

    fn waiting(&self, now: u64) -> impl Iterator<Item = &Unconfirmed> {
        self.unconfirmed
            .iter()
            .flatten()
            .filter(move |board| now < board.expires)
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

    /// Takes a Chorus message received at `now`: an allocation request gets its answer written into `buf`
    /// (96 bytes hold it), to send from the allocator's node id. `None` for every other message, when every
    /// node id is taken, and when [UNCONFIRMED_MAX] boards wait already.
    pub fn handle<'b>(
        &mut self,
        now: DeviceMicros<u64>,
        message: &ChorusMessage<'_>,
        roster: &mut Roster<N>,
        buf: &'b mut [u8],
    ) -> Option<Transmit<'b>> {
        let args = allocation(message)?;
        let node = self.give(now.raw(), args.unique_id, args.preferred, roster)?;
        self.answer(args.unique_id, node, roster, buf)
    }

    /// Takes a heartbeat from `node`: a board that was given that id, by the hash of its unique id, gets into the table
    /// with it, and out of the place the table had for it. Returns the board.
    pub fn heard(
        &mut self,
        now: DeviceMicros<u64>,
        node: NodeId,
        heartbeat: &Heartbeat,
    ) -> Option<UniqueId> {
        let is_heard = |board: &Unconfirmed| {
            now.raw() < board.expires
                && board.node == node
                && board.unique_id.hash() == heartbeat.uid_hash
        };
        let place = self
            .unconfirmed
            .iter_mut()
            .find(|place| place.as_ref().is_some_and(is_heard))?;
        let unique_id = place.take()?.unique_id;
        self.insert(unique_id, node).then_some(unique_id)
    }

    /// Moves one of two boards that answered as `node` ([RosterEvent::Conflict](super::roster::RosterEvent)) to
    /// another id: the board the table has on `node` keeps it, else the one with the lower unique id. The answer is
    /// written into `buf`. The table follows with the board's heartbeat from its new id ([IdAllocator::heard]).
    ///
    /// `None` when every node id is taken, when the ids are fixed (a person resolves it with
    /// [request::set_node_id]), and when the heartbeats from `node` don't agree with both boards, by the hashes of
    /// their unique ids: boards with other hashes settle it themselves, and an answer that no heartbeat stands behind
    /// moves nobody.
    pub fn resolve<'b>(
        &mut self,
        now: DeviceMicros<u64>,
        node: NodeId,
        unique_ids: [UniqueId; 2],
        roster: &mut Roster<N>,
        buf: &'b mut [u8],
    ) -> Option<Transmit<'b>> {
        let member = roster.get(node).filter(|member| member.online)?;
        // both alike: of a fixed and a movable one the nodes themselves move the movable one
        if member.heartbeat.fixed {
            return None;
        }
        let hash = member.heartbeat.uid_hash;
        if unique_ids.iter().any(|unique_id| unique_id.hash() != hash) {
            return None;
        }
        let [a, b] = unique_ids;
        let table = self.owners.get(node.0.0 as usize).copied().flatten();
        let (keeper, mover) = if table == Some(b) || (table != Some(a) && b < a) {
            (b, a)
        } else {
            (a, b)
        };
        self.insert(keeper, node);
        let moved = self.give(now.raw(), mover, None, roster)?;
        self.answer(mover, moved, roster, buf)
    }

    fn answer<'b>(
        &self,
        unique_id: UniqueId,
        node: NodeId,
        roster: &mut Roster<N>,
        buf: &'b mut [u8],
    ) -> Option<Transmit<'b>> {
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

    /// The id for `unique_id`: the table's, or one it is to be heard on, for which it gets a place.
    fn give(
        &mut self,
        now: u64,
        unique_id: UniqueId,
        preferred: Option<NodeId>,
        roster: &Roster<N>,
    ) -> Option<NodeId> {
        let is_free = |node: &NodeId| self.is_free(now, unique_id, *node, roster);
        if let Some(node) = self.node_of(unique_id).filter(is_free) {
            return Some(node);
        }
        let current = |place: &Option<Unconfirmed>| place.filter(|board| now < board.expires);
        let own_place = self
            .unconfirmed
            .iter()
            .position(|place| current(place).is_some_and(|board| board.unique_id == unique_id));
        let index = own_place.or_else(|| {
            let mut places = self.unconfirmed.iter();
            places.position(|place| current(place).is_none())
        })?;
        let known = self.unconfirmed[index].filter(|_| own_place.is_some());
        let node = known
            .map(|board| board.node)
            .filter(is_free)
            .or_else(|| self.pick(now, unique_id, preferred, roster))?;
        let expires = known.map_or(now + UNCONFIRMED_FOR.get(), |board| board.expires);
        self.unconfirmed[index] = Some(Unconfirmed {
            unique_id,
            node,
            expires,
        });
        Some(node)
    }

    /// Whether `node` can be the id of `unique_id`: nobody else has it, or is to be heard on it.
    fn is_free(&self, now: u64, unique_id: UniqueId, node: NodeId, roster: &Roster<N>) -> bool {
        let index = node.0.0 as usize;
        index != 0
            && index < N
            && node != self.own
            && !self.hosts.contains(&Some(node))
            && self.owners[index].is_none_or(|owner| owner == unique_id)
            && !self
                .waiting(now)
                .any(|board| board.node == node && board.unique_id != unique_id)
            && roster.get(node).is_none_or(|member| {
                !member.online || member.heartbeat.uid_hash == unique_id.hash()
            })
    }

    /// An id for a board that gets another one than the table's.
    fn pick(
        &self,
        now: u64,
        unique_id: UniqueId,
        preferred: Option<NodeId>,
        roster: &Roster<N>,
    ) -> Option<NodeId> {
        let is_free = |node: &NodeId| self.is_free(now, unique_id, *node, roster);
        let highest = |also: &dyn Fn(NodeId) -> bool| {
            (1..N).rev().map(node_id).find(|node| {
                is_free(node) && self.owners[node.0.0 as usize].is_none() && also(*node)
            })
        };
        preferred
            .filter(is_free)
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
