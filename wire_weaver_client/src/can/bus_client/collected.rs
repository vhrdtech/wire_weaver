//! What the nodes answered to a bus request.

use std::collections::{BTreeMap, BTreeSet};
use std::time::Duration;

use tokio::time::Instant;
use tracing::{debug, trace};
use wire_weaver::shrink_wrap::prelude::*;
use ww_chorus::ww_chorus_api::NodeId;
use ww_chorus::{ChorusErrorOwned, ChorusMessageOwned};
use ww_version::WireVersion;

use super::BusBudget;
use crate::can::{BusMessage, CanNodeId, ChorusPort, ChorusRecvError, SourceId};
use crate::{Error, OutcomeError};

/// What one node did with a bus request.
#[derive(Debug)]
pub enum NodeResult<T, E = Error> {
    /// It ran the request.
    Ok(T),
    /// The request ran and failed, or its path or arguments were refused: the error a point-to-point request gets.
    Err(E),
    /// The node did not run it, for a reason only a bus has: no value for its rank, no shared clock for a timed
    /// request, no such role. [ChorusErrorOwned::Request] is [NodeResult::Err] instead.
    Refused(ChorusErrorOwned),
    /// No answer until the deadline, or the node is offline. A later answer is in [Collected::late].
    Missing,
    /// The node answered a request to a group its node info doesn't list: it joined or left since. Its info is read
    /// again.
    NotMember,
    /// The node was built for another line of the bus API, or for a revision from before the item. What it answers is
    /// dropped.
    Incompatible {
        /// The wire version of the bus API it was built for.
        wire: WireVersion,
    },
}

impl<T, E> NodeResult<T, E> {
    /// The node's value, `None` when it has another result.
    pub fn ok(&self) -> Option<&T> {
        match self {
            NodeResult::Ok(value) => Some(value),
            _ => None,
        }
    }
}

/// The result of one node.
#[derive(Debug)]
pub struct NodeAnswer<T, E = Error> {
    /// The node.
    pub node: NodeId,
    /// What it did.
    pub result: NodeResult<T, E>,
}

/// The result of every node a [BusRequest](super::BusRequest) was for, by node id.
#[must_use = "a node may not have answered"]
pub struct Collected<T, E = Error> {
    answers: Vec<NodeAnswer<T, E>>,
    late: Vec<NodeAnswer<T, E>>,
    budget: BusBudget,
    /// `None` when nothing was sent over Chorus.
    follow: Option<Follow<T, E>>,
}

/// The result of each node.
pub(super) type Results<T, E> = BTreeMap<NodeId, NodeResult<T, E>>;

/// Where the late answers come in.
pub(super) struct Follow<T, E> {
    /// The message that ended the wait for answers: read from the port after the deadline.
    pub(super) first_late: Option<BusMessage>,
    pub(super) port: ChorusPort,
    pub(super) replies: Replies<T, E>,
}

impl<T, E> Collected<T, E> {
    pub(super) fn new(
        answers: Results<T, E>,
        budget: BusBudget,
        follow: Option<Follow<T, E>>,
    ) -> Self {
        let answers = answers
            .into_iter()
            .map(|(node, result)| NodeAnswer { node, result });
        Collected {
            answers: answers.collect(),
            late: Vec::new(),
            budget,
            follow,
        }
    }

    /// Every node's result, by node id.
    pub fn answers(&self) -> &[NodeAnswer<T, E>] {
        &self.answers
    }

    /// The result of `node`, `None` when the request wasn't for it.
    pub fn get(&self, node: NodeId) -> Option<&NodeResult<T, E>> {
        let at = self.answers.binary_search_by_key(&node, |a| a.node).ok()?;
        Some(&self.answers[at].result)
    }

    /// The values of the nodes that ran the request.
    pub fn values(&self) -> impl Iterator<Item = (NodeId, &T)> {
        let answers = self.answers.iter();
        answers.filter_map(|answer| Some((answer.node, answer.result.ok()?)))
    }

    /// The nodes with another result than [NodeResult::Ok].
    pub fn failures(&self) -> impl Iterator<Item = &NodeAnswer<T, E>> {
        let answers = self.answers.iter();
        answers.filter(|answer| answer.result.ok().is_none())
    }

    /// Whether every node ran the request, and there was one.
    pub fn is_all_ok(&self) -> bool {
        !self.answers.is_empty() && self.failures().next().is_none()
    }

    /// The deadline the answers were collected with.
    pub fn budget(&self) -> &BusBudget {
        &self.budget
    }

    /// The answers that came after the deadline and were read by [Self::wait_late], as they came. The nodes stay
    /// [NodeResult::Missing] in [Self::answers]: whoever decided at the deadline decided without them.
    pub fn late(&self) -> &[NodeAnswer<T, E>] {
        &self.late
    }
}

impl<T, E: OutcomeError> Collected<T, E> {
    /// Reads the answers of missing nodes that came since the deadline into [Self::late], and waits up to `wait` for
    /// more, until none is missing. Zero takes what is there.
    ///
    /// It waits the whole time while a node that can't answer is missing: one that is offline, or one with its own
    /// connection, whose late answer is not followed.
    ///
    /// # Errors
    ///
    /// The bus is closed.
    pub async fn wait_late(&mut self, wait: Duration) -> Result<(), Error> {
        let Some(Follow {
            first_late,
            port,
            replies,
        }) = &mut self.follow
        else {
            return Ok(());
        };
        let mut missing: BTreeSet<NodeId> = self
            .answers
            .iter()
            .filter(|answer| matches!(answer.result, NodeResult::Missing))
            .map(|answer| answer.node)
            .collect();
        for answer in &self.late {
            missing.remove(&answer.node);
        }
        let deadline = Instant::now() + wait;
        while !missing.is_empty() {
            let message = match first_late.take() {
                Some(message) => message,
                None => {
                    let message = tokio::select! {
                        biased;
                        message = port.recv() => message,
                        () = tokio::time::sleep_until(deadline) => break,
                    };
                    let Some(message) = received(message)? else {
                        continue;
                    };
                    message
                }
            };
            let Some((node, seq, reply)) = replies.read(&message) else {
                continue;
            };
            if seq == replies.seq && missing.remove(&node) {
                let result = replies.result(reply);
                self.late.push(NodeAnswer { node, result });
            }
        }
        Ok(())
    }
}

/// A message from a port, `None` when some were missed: a node whose reply was among them counts as missing.
pub(super) fn received(
    message: Result<BusMessage, ChorusRecvError>,
) -> Result<Option<BusMessage>, Error> {
    match message {
        Ok(message) => Ok(Some(message)),
        Err(ChorusRecvError::Missed(missed)) => {
            debug!("a bus request missed {missed} Chorus messages");
            Ok(None)
        }
        Err(ChorusRecvError::Closed(reason)) => Err(Error::Transport(reason)),
    }
}

/// A node's reply before its value is decoded.
pub(super) enum Reply {
    Value(Vec<u8>),
    Refused(ChorusErrorOwned),
}

/// Reads the replies to one request.
pub(super) struct Replies<T, E> {
    /// The host's node id.
    pub(super) own: CanNodeId,
    pub(super) seq: UNib32,
    /// From the reply's bytes and [Self::resource].
    pub(super) decode: fn(&[u8], &'static str) -> Result<T, E>,
    /// The item's name in errors.
    pub(super) resource: &'static str,
}

impl<T, E: OutcomeError> Replies<T, E> {
    /// The node, the request id and the reply of a message that is one to the host.
    pub(super) fn read(&self, message: &BusMessage) -> Option<(NodeId, UNib32, Reply)> {
        let SourceId::Node(source) = message.source else {
            return None;
        };
        if message.destination != self.own.get() {
            return None;
        }
        let node = NodeId(UNib32(u32::from(source.get())));
        match ChorusMessageOwned::from_ww_bytes_owned(&message.bytes) {
            Ok(ChorusMessageOwned::Value { seq, data }) => Some((node, seq, Reply::Value(data.0))),
            Ok(ChorusMessageOwned::Refused { seq, error }) => {
                Some((node, seq, Reply::Refused(error)))
            }
            Ok(_) => None,
            Err(e) => {
                trace!("not a Chorus message from node {}: {e:?}", source.get());
                None
            }
        }
    }

    pub(super) fn result(&self, reply: Reply) -> NodeResult<T, E> {
        match reply {
            Reply::Value(bytes) => match (self.decode)(&bytes, self.resource) {
                Ok(value) => NodeResult::Ok(value),
                Err(e) => NodeResult::Err(e),
            },
            Reply::Refused(ChorusErrorOwned::Request(error)) => {
                let error = Error::from_item(error, None);
                NodeResult::Err(E::from_client(error, self.resource))
            }
            Reply::Refused(why) => NodeResult::Refused(why),
        }
    }
}
