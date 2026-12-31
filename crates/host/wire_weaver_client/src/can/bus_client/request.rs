//! A request to nodes of a bus, and the wait for their answers.

use std::collections::BTreeMap;
use std::sync::Arc;
use std::time::Duration;

use tokio::sync::broadcast::error::RecvError;
use tokio::task::JoinSet;
use tokio::time::Instant;
use tracing::debug;
use wire_weaver::Priority;
use wire_weaver::shrink_wrap::prelude::*;
use wire_weaver::shrink_wrap::tail_bytes::TailBytes;
use ww_chorus::{ChorusErrorOwned, ChorusMessage, ChorusTarget, SyncPointIndex, SyncSeq};
use ww_client_server::ResourceIndex;
use ww_si::origins::UnixMicros;
use ww_version::{CompactVersion, GlobalTypeId, WireVersion};

use super::budget::{ReplyLen, message_time};
use super::collected::{Follow, Replies, Reply, Results, received};
use super::members::{Probe, Roll, Standing};
use super::session::{SessionCall, SessionRequest, SessionTerms, trait_item};
use super::{
    BusBudget, BusClient, BusProperty, BusTarget, Collected, Inner, NodeResult, SessionNode,
    next_seq, resource_path,
};
use crate::can::{BusMessage, ChorusPort, LAST_NODE};
use crate::{DecodeReply, Error, OutcomeError};

/// What a message adds to its arguments and path at most: kinds, request ids, trait id, time and lengths.
const MESSAGE_OVERHEAD: usize = 64;

/// The most bytes of one id of a path.
const PATH_ID_LEN: usize = 6;

/// How much longer than the deadline the request to a node with its own connection lives.
const SESSION_GRACE: Duration = Duration::from_secs(1);

/// The requests a role takes, at one [BusTarget]: what generated clients make their methods from.
#[derive(Clone)]
pub struct BusScope {
    pub(super) client: BusClient,
    pub(super) target: BusTarget,
    pub(super) role: CompactVersion,
    pub(super) members: Option<u8>,
    /// Where the items are in the trait.
    base: Arc<[u32]>,
    since: Option<WireVersion>,
}

impl BusScope {
    /// Requests to `target` for the trait `role`. For a group it is the trait the bus API binds the group to: the
    /// request itself doesn't name it.
    pub fn new(client: &BusClient, target: BusTarget, role: CompactVersion) -> Self {
        BusScope {
            client: client.clone(),
            target,
            role,
            members: None,
            base: Arc::from([]),
            since: None,
        }
    }

    /// The requests of the level at `path` of this one: paths start there.
    pub fn level(&self, path: &[u32]) -> Self {
        BusScope {
            base: self.join(path),
            ..self.clone()
        }
    }

    /// The items are in the bus API since this wire version, see [BusRequest::since]. A later one set before stays: an
    /// item isn't older than the level it is in.
    pub fn since(mut self, since: WireVersion) -> Self {
        self.since = Some(later(self.since, since));
        self
    }

    fn join(&self, path: &[u32]) -> Arc<[u32]> {
        self.base.iter().chain(path).copied().collect()
    }

    /// The group has this many members: a [BusProperty::write_each] with more values is an error.
    pub fn members(mut self, members: u8) -> Self {
        self.members = Some(members);
        self
    }

    /// A call of the method at `path` of the trait, with its serialized arguments. `E` is [Error] for a method without
    /// a `Result`, [CallError](crate::CallError) for one with it; `resource` names the method in errors.
    pub fn call<T, E>(
        &self,
        path: &[u32],
        args: Result<Vec<u8>, Error>,
        resource: &'static str,
    ) -> BusRequest<T, E>
    where
        T: DeserializeShrinkWrapOwned + Send + 'static,
        E: DecodeReply<T> + Send + 'static,
    {
        let (role, path) = (self.role, self.join(path));
        let session: SessionCall<T, E> = {
            let path = path.clone();
            Box::new(move |node, terms, args| {
                let path = resource_path(&path);
                let item = trait_item(role, &path);
                let mut call = node
                    .commander()
                    .prepare_call::<T, E>(item, Ok(args.to_vec()), resource)
                    .priority(terms.priority)
                    .with_timeout(terms.timeout);
                if let Some(t) = terms.at {
                    call = call.at(t);
                }
                Ok(Box::new(call))
            })
        };
        let payload = args.map(|data| Payload::Item {
            op: Op::Call,
            path,
            data,
        });
        let how = How {
            decode: |bytes, _| E::decode_reply(bytes),
            session,
            resource,
            reply_len: ReplyLen::of(<T as DeserializeShrinkWrapOwned>::ELEMENT_SIZE),
        };
        BusRequest::new(self, payload, how)
    }

    /// The property at `path` of the trait, `resource` its name in errors.
    pub fn property<T, A, E>(&self, path: &[u32], resource: &'static str) -> BusProperty<T, A, E> {
        BusProperty::new(self.clone(), self.join(path), resource)
    }
}

/// The one of two revisions of a bus API that has both items.
fn later(before: Option<WireVersion>, since: WireVersion) -> WireVersion {
    before
        .filter(|before| before.revision > since.revision)
        .unwrap_or(since)
}

/// What a request does with its item.
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub(super) enum Op {
    Call,
    Read,
    Write,
    WriteEach,
}

/// What a request asks.
pub(super) enum Payload {
    Item {
        op: Op,
        path: Arc<[u32]>,
        /// The arguments, the value or the values.
        data: Vec<u8>,
    },
    Sync {
        point: u32,
    },
}

/// How a request's answers are read, and how it reaches nodes with their own connection.
pub(super) struct How<T, E> {
    pub(super) decode: fn(&[u8], &'static str) -> Result<T, E>,
    pub(super) session: SessionCall<T, E>,
    pub(super) resource: &'static str,
    pub(super) reply_len: ReplyLen,
}

/// When and how urgently a request goes out, as its builder set it.
struct Terms {
    since: Option<WireVersion>,
    priority: Priority,
    at: Option<UnixMicros<u64>>,
    deadline: Option<Duration>,
    repeat: u8,
}

/// A request to nodes of a bus, ready to send with [Self::collect] or [Self::send].
#[must_use = "a BusRequest does nothing unless collect() or send() is used"]
pub struct BusRequest<T, E = Error> {
    client: BusClient,
    target: BusTarget,
    roles: Vec<GlobalTypeId>,
    /// The error of serializing it is told when it is sent.
    payload: Result<Payload, Error>,
    how: How<T, E>,
    terms: Terms,
}

impl<T, E> BusRequest<T, E> {
    pub(super) fn new(scope: &BusScope, payload: Result<Payload, Error>, how: How<T, E>) -> Self {
        let (client, roles) = (scope.client.clone(), vec![scope.role.gid]);
        let mut request = Self::with_roles(client, scope.target, roles, payload, how);
        request.terms.since = scope.since;
        request
    }

    fn with_roles(
        client: BusClient,
        target: BusTarget,
        roles: Vec<GlobalTypeId>,
        payload: Result<Payload, Error>,
        how: How<T, E>,
    ) -> Self {
        BusRequest {
            client,
            target,
            roles,
            payload,
            how,
            terms: Terms {
                since: None,
                priority: Priority::NORMAL,
                at: None,
                deadline: None,
                repeat: 1,
            },
        }
    }

    /// The item is in the bus API since this wire version: a node built for an older one is
    /// [NodeResult::Incompatible]. Generated clients set it from the item's `#[since]`. The later one stays when the
    /// level the item is in has its own.
    pub fn since(mut self, since: WireVersion) -> Self {
        self.terms.since = Some(later(self.terms.since, since));
        self
    }

    /// Send the request at `priority`, [Priority::NORMAL] by default. The nodes answer at the same one.
    pub fn priority(mut self, priority: Priority) -> Self {
        self.terms.priority = priority;
        self
    }

    /// Run the request on every node at the bus's shared time `t` instead of when it arrives; one that passed runs it
    /// at once. The answers come when it ran, and the deadline runs from then. A node without a locked clock refuses
    /// ([ChorusErrorOwned::ClockNotLocked]).
    pub fn at(mut self, t: UnixMicros<u64>) -> Self {
        self.terms.at = Some(t);
        self
    }

    /// Wait this long for the answers instead of the computed time ([Self::budget]).
    pub fn deadline(mut self, deadline: Duration) -> Self {
        self.terms.deadline = Some(deadline);
        self
    }

    /// Send the frames of the request `times` times in [Self::send], against a lost one: only for a request that may
    /// run more than once. [Self::collect] sends it once, since its answers tell who missed it.
    pub fn repeat(mut self, times: u8) -> Self {
        self.terms.repeat = times.max(1);
        self
    }

    /// How long [Self::collect] would wait at most if it was sent now, and why. `None` when the request can't be
    /// sent: [Self::collect] tells the error.
    pub fn budget(&self) -> Option<BusBudget> {
        let payload = self.payload.as_ref().ok()?;
        let inner = &*self.client.inner;
        let roll = Roll::new(inner, self.target, &self.roles, self.terms.since);
        let probes = roll.probes();
        let outgoing = Outgoing {
            inner,
            target: self.target,
            role: self.roles.first().copied(),
            terms: &self.terms,
            payload,
        };
        outgoing
            .budget(&roll, &probes, self.sessions(), self.how.reply_len)
            .ok()
    }

    fn sessions(&self) -> usize {
        self.client.inner.sessions(self.target, &self.roles).len()
    }
}

impl<T, E> BusRequest<T, E>
where
    T: Send + 'static,
    E: OutcomeError + Send + 'static,
{
    /// Sends the request without asking for an answer: one message, whatever the number of nodes. It is sent also when
    /// every node known is incompatible, so that a stop reaches whoever is there.
    ///
    /// A request of the same or a lower priority sent after this returned reaches every node after this one; one of a
    /// higher priority may overtake it. As a node that isn't on the bus, one whose own connection is down misses it:
    /// only [Self::collect] tells.
    ///
    /// # Errors
    ///
    /// The request could not be serialized, or the bus is closed.
    ///
    /// # Panics
    ///
    /// Outside of a tokio runtime, with nodes that have their own connection.
    pub async fn send(self) -> Result<(), Error> {
        let payload = self.payload?;
        let inner = &*self.client.inner;
        let sessions = inner.sessions(self.target, &self.roles);
        let outgoing = Outgoing {
            inner,
            target: self.target,
            role: self.roles.first().copied(),
            terms: &self.terms,
            payload: &payload,
        };
        if !is_session_only(self.target, &sessions) {
            let mut port = inner.discovery.bus().chorus();
            let times = self.terms.repeat;
            outgoing.send(&mut port, UNib32(0), times).await?;
        }
        let terms = self.terms.for_session(SESSION_GRACE);
        let mut running = JoinSet::new();
        for node in sessions {
            // a node without a place among the values has nothing to do, as on the bus
            if let Ok(request) = (self.how.session)(node, &terms, payload.data()) {
                let node = node.node();
                running.spawn(async move { (node, request.tell().await) });
            }
        }
        while let Some(done) = running.join_next().await {
            if let Ok((node, Err(e))) = done {
                debug!("{} not sent to node {}: {e}", self.how.resource, node.0.0);
            }
        }
        Ok(())
    }

    /// Sends the request and collects a result per node: until every online node asked has answered, or the deadline.
    ///
    /// An answer is in time when it is read before the deadline. One the bus received in time is late when the program
    /// stalled past the deadline before it read it: [Collected::wait_late] with zero gives it.
    ///
    /// # Errors
    ///
    /// The request could not be serialized, or the bus is closed. What a node does is in its [NodeResult].
    pub async fn collect(self) -> Result<Collected<T, E>, Error> {
        let payload = self.payload?;
        let inner = &*self.client.inner;
        let sessions = inner.sessions(self.target, &self.roles);
        let roll = Roll::new(inner, self.target, &self.roles, self.terms.since);
        let probes = roll.probes();
        let outgoing = Outgoing {
            inner,
            target: self.target,
            role: self.roles.first().copied(),
            terms: &self.terms,
            payload: &payload,
        };
        let budget = outgoing.budget(&roll, &probes, sessions.len(), self.how.reply_len)?;
        let deadline = Instant::now() + budget.total();

        let bus = inner.discovery.bus();
        // before the first frame goes out: a reply may come back before the send returns
        let mut events = inner.discovery.events();
        let mut answers = Answers {
            roll,
            replies: Replies {
                own: bus.own(),
                seq: next_seq(bus),
                decode: self.how.decode,
                resource: self.how.resource,
            },
            probes: BTreeMap::new(),
            results: BTreeMap::new(),
            has_sessions: !sessions.is_empty(),
        };
        let mut port = bus.chorus();
        let sent = !is_session_only(self.target, &sessions) && !answers.roll.all_incompatible();
        if sent {
            let priority = self.terms.priority;
            outgoing.send(&mut port, answers.replies.seq, 1).await?;
            for probe in probes {
                let seq = next_seq(bus);
                answers.probes.insert(seq.0, probe);
                let bytes = probe_message(seq, probe)?;
                port.send(BusTarget::Node(probe.node).address()?, priority, &bytes)
                    .await
                    .map_err(Error::Transport)?;
            }
        }
        let terms = self.terms.for_session(budget.answers() + SESSION_GRACE);
        // dropped with this future, and at the deadline: what still runs then is given up
        let mut running = JoinSet::new();
        for session in &sessions {
            let node = session.node();
            match (self.how.session)(session, &terms, payload.data()) {
                Ok(request) => {
                    running.spawn(async move { (node, request.ask().await) });
                }
                Err(why) => {
                    answers.results.insert(node, NodeResult::Refused(why));
                }
            }
        }
        let mut first_late = None;
        // the timer of tokio fires up to a millisecond after the deadline, so the time is checked as well
        while ((sent && answers.are_due()) || !running.is_empty()) && Instant::now() < deadline {
            tokio::select! {
                biased;
                () = tokio::time::sleep_until(deadline) => break,
                message = port.recv(), if sent => {
                    if let Some(message) = received(message)? {
                        if Instant::now() >= deadline {
                            first_late = Some(message);
                            break;
                        }
                        answers.take(&message);
                    }
                }
                Some(done) = running.join_next(), if !running.is_empty() => {
                    // a panic in the client code of one node leaves the node missing
                    if let Ok((node, result)) = done {
                        let result = match result {
                            Ok(value) => NodeResult::Ok(value),
                            Err(e) => NodeResult::Err(e),
                        };
                        answers.results.insert(node, result);
                    }
                }
                event = events.recv() => {
                    // a node's info may settle whether it is asked: nothing more to do for it
                    if let Err(RecvError::Closed) = event {
                        return Err(Error::Transport(inner.discovery.stop_reason()));
                    }
                }
            }
        }
        let (results, replies) = answers.finish(&sessions);
        let follow = sent.then_some(Follow {
            first_late,
            port,
            replies,
        });
        Ok(Collected::new(results, budget, follow))
    }
}

impl BusRequest<(), Error> {
    pub(super) fn sync(
        client: BusClient,
        point: u32,
        name: &'static str,
        staged: &'static [(CompactVersion, &'static [u32])],
    ) -> Self {
        let mut roles: Vec<GlobalTypeId> = Vec::new();
        for (role, _) in staged {
            if !roles.contains(&role.gid) {
                roles.push(role.gid);
            }
        }
        let how = How {
            decode: |_, _| Ok(()),
            session: Box::new(move |node, terms, _| Ok(commit(node, terms, staged))),
            resource: name,
            reply_len: ReplyLen::of(<() as DeserializeShrinkWrapOwned>::ELEMENT_SIZE),
        };
        let payload = Ok(Payload::Sync { point });
        Self::with_roles(client, BusTarget::All, roles, payload, how)
    }
}

/// Commits of the items of `staged` that `node` has.
fn commit(
    node: &SessionNode,
    terms: &SessionTerms,
    staged: &'static [(CompactVersion, &'static [u32])],
) -> Box<dyn SessionRequest<(), Error>> {
    let mut commits = Vec::new();
    for (role, path) in staged {
        if !node.serves(role.gid) {
            continue;
        }
        let path = resource_path(path);
        let mut commit = node
            .commander()
            .prepare_commit(trait_item(*role, &path))
            .priority(terms.priority)
            .with_timeout(terms.timeout);
        if let Some(t) = terms.at {
            commit = commit.at(t);
        }
        commits.push(commit);
    }
    Box::new(commits)
}

/// Whether a request to `target` goes to a node with its own connection, and not over the bus.
fn is_session_only(target: BusTarget, sessions: &[&SessionNode]) -> bool {
    matches!(target, BusTarget::Node(_)) && !sessions.is_empty()
}

impl Terms {
    fn for_session(&self, timeout: Duration) -> SessionTerms {
        SessionTerms {
            priority: self.priority,
            at: self.at,
            timeout,
        }
    }
}

impl Payload {
    fn data(&self) -> &[u8] {
        match self {
            Payload::Item { data, .. } => data,
            Payload::Sync { .. } => &[],
        }
    }
}

/// A request as it goes out over Chorus.
struct Outgoing<'a> {
    inner: &'a Inner,
    target: BusTarget,
    /// The trait of an item: a sync has none.
    role: Option<GlobalTypeId>,
    terms: &'a Terms,
    payload: &'a Payload,
}

impl Outgoing<'_> {
    /// Sends it `times` times as request `seq`. A sync takes the next number of its sync point: one that fails or is
    /// given up before its first message is queued uses none, and syncs go out in the order of their numbers.
    async fn send(&self, port: &mut ChorusPort, seq: UNib32, times: u8) -> Result<(), Error> {
        let destination = self.target.address()?;
        // held until it is queued, so that no later number goes out before it
        let mut sync = match self.payload {
            Payload::Sync { point } => Some((*point, self.inner.next_syncs.lock().await)),
            Payload::Item { .. } => None,
        };
        let n = match &sync {
            Some((point, next)) => next.get(point).copied().unwrap_or(0),
            None => 0,
        };
        let bytes = self.encode(seq, SyncSeq::new(n))?;
        for _ in 0..times {
            port.send(destination, self.terms.priority, &bytes)
                .await
                .map_err(Error::Transport)?;
            if let Some((point, next)) = &mut sync {
                next.insert(*point, n.wrapping_add(1));
            }
        }
        Ok(())
    }

    /// The message as request `seq`; `n` is the number of a sync, an item has none.
    fn encode(&self, seq: UNib32, n: SyncSeq) -> Result<Vec<u8>, Error> {
        match self.payload {
            Payload::Item { op, path, data } => {
                let ids = resource_path(path);
                let target = self.item(&ids)?;
                let message = match op {
                    Op::Call => ChorusMessage::Call {
                        seq,
                        target,
                        args: TailBytes(data),
                    },
                    Op::Read => ChorusMessage::Read { seq, target },
                    Op::Write => ChorusMessage::Write {
                        seq,
                        target,
                        data: TailBytes(data),
                    },
                    Op::WriteEach => ChorusMessage::WriteEach {
                        seq,
                        target,
                        values: TailBytes(data),
                    },
                };
                self.timed(&message, data.len() + PATH_ID_LEN * path.len())
            }
            Payload::Sync { point } => {
                let message = ChorusMessage::Sync {
                    seq,
                    point: SyncPointIndex::new(UNib32(*point)),
                    n,
                };
                self.timed(&message, 0)
            }
        }
    }

    fn item<'i>(&self, path: &'i [ResourceIndex]) -> Result<ChorusTarget<'i>, Error> {
        let role = self.role.ok_or_else(|| {
            Error::Other("a request to an item without the trait it is in".to_owned())
        })?;
        Ok(match (self.target, path) {
            (BusTarget::Group(_), [item]) => ChorusTarget::GroupItem(*item),
            (BusTarget::Group(_), path) => ChorusTarget::GroupPath(RefVec::Slice { slice: path }),
            (_, [item]) => ChorusTarget::Item {
                trait_gid: role,
                item: *item,
            },
            (_, path) => ChorusTarget::Path {
                trait_gid: role,
                path: RefVec::Slice { slice: path },
            },
        })
    }

    /// The bytes of `message`, inside of a [ChorusMessage::At] when it has a time.
    fn timed(&self, message: &ChorusMessage<'_>, len: usize) -> Result<Vec<u8>, Error> {
        match self.terms.at {
            Some(t) => {
                let at = ChorusMessage::At {
                    // the answer that it is queued says nothing the one that it ran doesn't
                    seq: UNib32(0),
                    t,
                    inner: RefBox::new(message),
                };
                serialize(&at, len)
            }
            None => serialize(message, len),
        }
    }

    fn budget(
        &self,
        roll: &Roll<'_>,
        probes: &[Probe],
        sessions: usize,
        reply_len: ReplyLen,
    ) -> Result<BusBudget, Error> {
        let bus = self.inner.discovery.bus();
        let format = bus.format();
        let rates = self.inner.bit_rates();
        let time = |bytes: &[u8]| message_time(format, rates, bytes).map_err(Error::Transport);
        let mut requests = time(&self.encode(next_seq(bus), SyncSeq::new(0))?)?;
        // each node with its own connection gets a message of its own
        requests *= u32::try_from(1 + sessions).unwrap_or(u32::MAX);
        let mut probes_time = Duration::ZERO;
        for probe in probes {
            probes_time += time(&probe_message(next_seq(bus), *probe)?)?;
        }
        let reply = |len: usize| {
            let data = vec![0; len];
            let message = ChorusMessage::Value {
                seq: next_seq(bus),
                data: TailBytes(&data),
            };
            time(&serialize(&message, len)?)
        };
        // the answers to probes are not known to be short
        let probe_replies =
            reply(ReplyLen::Assumed.bytes())? * u32::try_from(probes.len()).unwrap_or(u32::MAX);
        let asked = roll
            .standings()
            .filter(|(_, standing)| matches!(standing, Standing::Asked | Standing::Unknown));
        let replies = match asked.count() {
            0 if sessions == 0 && roll.is_empty() && !roll.has_online() => usize::from(LAST_NODE),
            asked => asked + sessions,
        };
        let until = self.terms.at.map(|t| self.inner.discovery.until(t));
        Ok(BusBudget {
            until: until.unwrap_or_default(),
            requests: requests + probes_time + probe_replies,
            reply: reply(reply_len.bytes())?,
            reply_len,
            replies,
            handler: self.inner.config.handler_time,
            margin: self.inner.config.margin,
            rates,
            given: self.terms.deadline,
        })
    }
}

/// A read of the first item of the trait: a node without the trait says so, whatever the item is in one that has it.
fn probe_message(seq: UNib32, probe: Probe) -> Result<Vec<u8>, Error> {
    let target = ChorusTarget::Item {
        trait_gid: probe.role,
        item: ResourceIndex::new(UNib32(0)),
    };
    serialize(&ChorusMessage::Read { seq, target }, 0)
}

/// The bytes of a message whose arguments and path take `len` at most.
fn serialize(message: &ChorusMessage<'_>, len: usize) -> Result<Vec<u8>, Error> {
    let mut buf = vec![0; len + MESSAGE_OVERHEAD];
    Ok(message.to_ww_bytes(&mut buf)?.to_vec())
}

/// The answers to a request so far.
struct Answers<'a, T, E> {
    roll: Roll<'a>,
    replies: Replies<T, E>,
    /// By request id.
    probes: BTreeMap<u32, Probe>,
    results: Results<T, E>,
    has_sessions: bool,
}

impl<T, E: OutcomeError> Answers<'_, T, E> {
    /// Whether an answer over Chorus is still waited for.
    fn are_due(&self) -> bool {
        if self.roll.is_empty() {
            // nobody known: whoever answers until the deadline. With others online, none of them can.
            return !self.has_sessions && !self.roll.has_online();
        }
        self.roll.standings().any(|(node, standing)| {
            matches!(standing, Standing::Asked | Standing::Unknown)
                && !self.results.contains_key(&node)
        })
    }

    fn take(&mut self, message: &BusMessage) {
        let Some((node, seq, reply)) = self.replies.read(message) else {
            return;
        };
        if let Some(probe) = self.probes.get(&seq.0) {
            if probe.node == node {
                let serves = !matches!(reply, Reply::Refused(ChorusErrorOwned::TraitNotHere));
                self.roll.learn(probe, serves);
            }
            return;
        }
        if seq != self.replies.seq
            || self.results.contains_key(&node)
            || !self.roll.may_answer(node)
        {
            return;
        }
        self.roll.answered(node);
        if self.roll.incompatible(node).is_some() {
            return;
        }
        let result = if self.roll.is_member(node) == Some(false) {
            self.roll.read_info(node);
            NodeResult::NotMember
        } else {
            self.replies.result(reply)
        };
        self.results.insert(node, result);
    }

    /// The result of every node, the missing and the incompatible ones added.
    fn finish(self, sessions: &[&SessionNode]) -> (Results<T, E>, Replies<T, E>) {
        let mut results = self.results;
        for (node, standing) in self.roll.standings() {
            let result = match standing {
                Standing::NotAsked => continue,
                Standing::Asked | Standing::Unknown | Standing::Offline => NodeResult::Missing,
                Standing::Incompatible(wire) => NodeResult::Incompatible { wire },
            };
            results.entry(node).or_insert(result);
        }
        for session in sessions {
            let result = results.entry(session.node());
            result.or_insert(NodeResult::Missing);
        }
        (results, self.replies)
    }
}
