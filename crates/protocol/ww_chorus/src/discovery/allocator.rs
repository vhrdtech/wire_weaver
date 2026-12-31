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
//! 4. the highest id not in the table whose node is offline;
//! 5. an id a host had that left since. Only then: the host may come back on it.
//!
//! An id is never given while the [Roster] hears another board (another unique-id hash) on it, nor the allocator's
//! own, another host's ([IdAllocator::set_hosts]) or [DEFAULT_HOST_NODE], which the next host starts on. With every id
//! taken a request gets no answer, and its node asks again.
//!
//! A board that asks isn't in the table yet: anybody can ask, in any board's name. It waits in one of
//! [UNCONFIRMED_MAX] places for [unconfirmed_for], and gets into the table with its own heartbeat from the id it was
//! given ([IdAllocator::heard]). With every place taken a board that is not in the table gets no answer until one is
//! free. So requests that nobody stands behind take no ids for longer than that, and a board of the table gets its id
//! whatever else is asked. A board a person gives an id to gets into the table the same way ([IdAllocator::expect]).
//!
//! The table lives as long as the
//! allocator; a host that keeps it over restarts reads [IdAllocator::entries] and fills it with
//! [IdAllocator::insert].

use wire_weaver::prelude::*;
use ww_chorus_api::args::{AllocateArgs, allocator};
use ww_chorus_api::{Heartbeat, IdOrigin, NodeId, UniqueId};
use ww_si::origins::DeviceMicros;
use ww_si::{Micros, Millis};

use super::host::{DEFAULT_HOST_NODE, HOSTS_MAX};
use super::roster::Roster;
use super::{ALLOCATOR_GID, Destination, Source, Transmit, listen_max, request};
use crate::{ChorusMessage, ChorusTarget};

/// The boards that were given an id and didn't send a heartbeat from it yet, at most.
pub const UNCONFIRMED_MAX: usize = 8;

/// How long a board has to send a heartbeat from the id it was given, at least ([unconfirmed_for]). A movable one sends
/// it at once, so this is for lost frames: a board that heard no answer asks again after 2.05 s at most.
pub const UNCONFIRMED_FOR: Micros<u64> = Micros::new(5_000_000);

/// What a board that listened first has left for its heartbeat to arrive.
const HEARTBEAT_SPARE: Micros<u64> = Micros::new(1_000_000);

/// How long a board has to send a heartbeat from the id it was given, on a bus whose boards send one each `period`:
/// [UNCONFIRMED_FOR], or longer where a board that keeps its id fixed listens longer before it uses it.
pub fn unconfirmed_for(period: Millis<u16>) -> Micros<u64> {
    let listens = listen_max(period).get() + HEARTBEAT_SPARE.get();
    Micros::new(listens.max(UNCONFIRMED_FOR.get()))
}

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
    /// A host was heard on the id once
    had_host: [bool; N],
}

impl<const N: usize> IdAllocator<N> {
    /// An empty table of the allocator on node `own`, which it never gives out.
    pub const fn new(own: NodeId) -> Self {
        IdAllocator {
            own,
            owners: [None; N],
            unconfirmed: [None; UNCONFIRMED_MAX],
            hosts: [None; HOSTS_MAX],
            had_host: [false; N],
        }
    }

    /// The allocator is on node `own` from now on.
    pub fn set_own(&mut self, own: NodeId) {
        self.own = own;
    }

    /// The node ids of the other hosts on the bus now, which it never gives out. More than [HOSTS_MAX] are not taken.
    /// An id that is missing the next time stays kept back until no other is free.
    pub fn set_hosts(&mut self, hosts: impl IntoIterator<Item = NodeId>) {
        self.hosts = [None; HOSTS_MAX];
        for (slot, host) in self.hosts.iter_mut().zip(hosts) {
            *slot = Some(host);
            if let Some(had_host) = self.had_host.get_mut(host.0.0 as usize) {
                *had_host = true;
            }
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

    /// A person gives `node` to the board `unique_id`: nobody else gets that id, and the board gets into the table with
    /// it once it is heard there ([IdAllocator::heard]). Until then the table has for it what it had. `false`: every
    /// place is taken, or `node` is one that [IdAllocator::insert] refuses.
    pub fn expect(
        &mut self,
        now: DeviceMicros<u64>,
        unique_id: UniqueId,
        node: NodeId,
        roster: &Roster<N>,
    ) -> bool {
        let index = node.0.0 as usize;
        if index == 0 || index >= N || node == self.own {
            return false;
        }
        let now = now.raw();
        let Some((place, _)) = self.place(now, unique_id) else {
            return false;
        };
        self.unconfirmed[place] = Some(Unconfirmed {
            unique_id,
            node,
            expires: now + unconfirmed_for(roster.heartbeat_period()).get(),
        });
        true
    }

    /// The board `unique_id` is not waited for any more: it refused its id, or has it ([IdAllocator::insert]).
    pub fn withdraw(&mut self, unique_id: UniqueId) {
        for place in &mut self.unconfirmed {
            if place.is_some_and(|board| board.unique_id == unique_id) {
                *place = None;
            }
        }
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
        let (index, known) = self.place(now, unique_id)?;
        let node = known
            .map(|board| board.node)
            .filter(is_free)
            .or_else(|| self.pick(now, unique_id, preferred, roster))?;
        let wait = unconfirmed_for(roster.heartbeat_period());
        let expires = known.map_or(now + wait.get(), |board| board.expires);
        self.unconfirmed[index] = Some(Unconfirmed {
            unique_id,
            node,
            expires,
        });
        Some(node)
    }

    /// The place of the board `unique_id` and what is in it, or a free one. `None` with every place taken.
    fn place(&self, now: u64, unique_id: UniqueId) -> Option<(usize, Option<Unconfirmed>)> {
        let current = self
            .unconfirmed
            .map(|place| place.filter(|board| now < board.expires));
        let own = current
            .iter()
            .position(|place| place.is_some_and(|board| board.unique_id == unique_id));
        let index = own.or_else(|| current.iter().position(Option::is_none))?;
        Some((index, current[index]))
    }

    /// Whether `node` can be the id of `unique_id`: nobody else has it, or is to be heard on it.
    fn is_free(&self, now: u64, unique_id: UniqueId, node: NodeId, roster: &Roster<N>) -> bool {
        let index = node.0.0 as usize;
        index != 0
            && index < N
            && node != self.own
            && node != DEFAULT_HOST_NODE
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
        // `is_free` and `highest` ask only about ids below N
        let had_host = |node: NodeId| self.had_host[node.0.0 as usize];
        preferred
            .filter(|node| is_free(node) && !had_host(*node))
            .or_else(|| highest(&|node| roster.get(node).is_none() && !had_host(node)))
            .or_else(|| highest(&|node| !had_host(node)))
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
