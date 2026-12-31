//! Nodes of a bus API without Chorus: a request to the bus reaches each through its own connection, all at once.

use std::fmt::Debug;
use std::pin::Pin;
use std::time::Duration;

use tokio::task::JoinSet;
use wire_weaver::Priority;
use wire_weaver::shrink_wrap::prelude::{DeserializeShrinkWrapOwned, RefVec};
use ww_chorus::ChorusErrorOwned;
use ww_chorus::ww_chorus_api::{Membership, NodeId, Rank};
use ww_client_server::{PathKind, ResourceIndex};
use ww_si::origins::UnixMicros;
use ww_version::{CompactVersion, GlobalTypeId};

use super::BusTarget;
use crate::{
    Commander, DecodeReply, Error, OutcomeError, PreparedCall, PreparedCommit, PreparedRead,
    PreparedWrite,
};

/// A node of the bus API that is reached through its own connection, over any transport: firmware without Chorus, or a
/// board on another link. The host knows its roles, groups and ranks, since the node itself has none.
///
/// A request to the bus becomes one to the role's trait on each of these nodes, sent together with it: a sync commits
/// the staged items of each. An answer after the deadline is not kept.
#[derive(Clone)]
pub struct SessionNode {
    node: NodeId,
    commander: Commander,
    roles: Vec<(GlobalTypeId, Option<Rank>)>,
    groups: Vec<Membership>,
}

impl SessionNode {
    /// The node `node` behind `commander`, without a role yet. An id that a node on the bus has too means that one: its
    /// Chorus replies are not used then.
    pub fn new(node: NodeId, commander: Commander) -> Self {
        SessionNode {
            node,
            commander,
            roles: Vec::new(),
            groups: Vec::new(),
        }
    }

    /// The node serves the trait `gid`.
    pub fn role(mut self, gid: GlobalTypeId) -> Self {
        self.roles.push((gid, None));
        self
    }

    /// The node serves the trait `gid`, number `rank` of all nodes that do: the place of its value in a
    /// [write_each](super::BusProperty::write_each) to all of them.
    pub fn ranked_role(mut self, gid: GlobalTypeId, rank: Rank) -> Self {
        self.roles.push((gid, Some(rank)));
        self
    }

    /// The node is a member of a group.
    pub fn member(mut self, membership: Membership) -> Self {
        self.groups.push(membership);
        self
    }

    /// Its node id.
    pub fn node(&self) -> NodeId {
        self.node
    }

    pub(super) fn commander(&self) -> &Commander {
        &self.commander
    }

    pub(super) fn serves(&self, role: GlobalTypeId) -> bool {
        self.roles.iter().any(|(gid, _)| *gid == role)
    }

    pub(super) fn is_in(&self, target: BusTarget, roles: &[GlobalTypeId]) -> bool {
        match target {
            BusTarget::All => roles.iter().any(|role| self.serves(*role)),
            BusTarget::Group(group) => self.groups.iter().any(|member| member.group == group),
            BusTarget::Node(node) => self.node == node,
        }
    }

    /// The node's place among those `target` names, `None` when it has none: always for a request to it alone.
    pub(super) fn rank(&self, target: BusTarget, role: GlobalTypeId) -> Option<usize> {
        let rank = match target {
            BusTarget::All => self
                .roles
                .iter()
                .find_map(|(gid, rank)| rank.as_ref().filter(|_| *gid == role)),
            BusTarget::Group(group) => self
                .groups
                .iter()
                .find(|member| member.group == group)
                .map(|member| &member.rank),
            BusTarget::Node(_) => None,
        };
        rank.map(|rank| usize::from(rank.get()))
    }
}

/// How the request to a [SessionNode] is sent.
pub(super) struct SessionTerms {
    pub(super) priority: Priority,
    pub(super) at: Option<UnixMicros<u64>>,
    /// For an answer, from when the request runs.
    pub(super) timeout: Duration,
}

type SessionFuture<T, E> = Pin<Box<dyn Future<Output = Result<T, E>> + Send>>;

/// The request to one [SessionNode], not sent yet.
pub(super) trait SessionRequest<T, E>: Send {
    /// Sends it and waits for the answer.
    fn ask(self: Box<Self>) -> SessionFuture<T, E>;

    /// Sends it without asking for an answer: once the future is done, a request sent later arrives later.
    fn tell(self: Box<Self>) -> SessionFuture<(), Error>;
}

impl<T, E> SessionRequest<T, E> for PreparedCall<T, E>
where
    T: DeserializeShrinkWrapOwned + Send + 'static,
    E: DecodeReply<T> + Send + 'static,
{
    fn ask(self: Box<Self>) -> SessionFuture<T, E> {
        Box::pin((*self).call())
    }

    fn tell(self: Box<Self>) -> SessionFuture<(), Error> {
        Box::pin((*self).call_forget())
    }
}

impl<T> SessionRequest<T, Error> for PreparedRead<T>
where
    T: DeserializeShrinkWrapOwned + Debug + Send + 'static,
{
    fn ask(self: Box<Self>) -> SessionFuture<T, Error> {
        Box::pin((*self).read())
    }

    /// A read without an answer does nothing on the node.
    fn tell(self: Box<Self>) -> SessionFuture<(), Error> {
        Box::pin(std::future::ready(Ok(())))
    }
}

impl<E> SessionRequest<(), E> for PreparedWrite<E>
where
    E: OutcomeError + Send + 'static,
{
    fn ask(self: Box<Self>) -> SessionFuture<(), E> {
        Box::pin((*self).write())
    }

    fn tell(self: Box<Self>) -> SessionFuture<(), Error> {
        Box::pin((*self).write_forget())
    }
}

/// The commits of a sync point's items, all at once: the first error is the result.
impl SessionRequest<(), Error> for Vec<PreparedCommit> {
    fn ask(self: Box<Self>) -> SessionFuture<(), Error> {
        let commits = (*self).into_iter();
        all(commits.map(PreparedCommit::commit).collect())
    }

    fn tell(self: Box<Self>) -> SessionFuture<(), Error> {
        let commits = (*self).into_iter();
        all(commits.map(PreparedCommit::commit_forget).collect())
    }
}

/// Runs `requests` together.
fn all<F>(requests: Vec<F>) -> SessionFuture<(), Error>
where
    F: Future<Output = Result<(), Error>> + Send + 'static,
{
    Box::pin(async move {
        let mut running: JoinSet<_> = requests.into_iter().collect();
        let mut result = Ok(());
        while let Some(done) = running.join_next().await {
            let done = done.unwrap_or_else(|e| Err(Error::Other(e.to_string())));
            result = result.and(done);
        }
        result
    })
}

/// The request of a [BusRequest](super::BusRequest) to one [SessionNode], with the request's serialized arguments or
/// value; or why the node can't take it.
pub(super) type SessionCall<T, E> = Box<
    dyn Fn(
            &SessionNode,
            &SessionTerms,
            &[u8],
        ) -> Result<Box<dyn SessionRequest<T, E>>, ChorusErrorOwned>
        + Send
        + Sync,
>;

/// The item at `path` of the trait `role`, wherever a node has the trait.
pub(super) fn trait_item(role: CompactVersion, path: &[ResourceIndex]) -> PathKind<'_> {
    PathKind::GlobalCompact {
        gid: role,
        path_from_trait: RefVec::Slice { slice: path },
    }
}
