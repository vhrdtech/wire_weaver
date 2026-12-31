//! What a node keeps to ask the others of its bus: one request at a time and the answers to it (CLT-130), without IO.
//!
//! [CallStore] is the memory, all zero at the start, for a `static`. The task that asks and the loop that has the bus
//! work on its [CallTable], one after the other: the task [begins](CallTable::begin) a request, the loop
//! [takes](CallTable::poll_send) what to send and gives it what the bus [brings](CallTable::receive), the task reads
//! the [answers](CallTable::answer) and [ends](CallTable::end) the request.
//!
//! The nodes are those that answered once. The store learns a node's bus API from its `BusNode` info before an answer
//! of it counts, once, and again after the hash in its heartbeat changed. An answer is keyed by its node and the
//! request's number, the first one counts.
//!
//! Everything a node sends is bounded here: an answer longer than its place is an error, one of a node more than
//! `NODES` is counted ([CallTable::overflow]) and dropped.

use wire_weaver::Priority;
use wire_weaver::shrink_wrap::{BufWriter, DeserializeShrinkWrap, Error, UNib32};
use ww_chorus_api::{ApiHashBits, GroupId, NodeId, NodeInfo, args};
use ww_client_server::ResourceIndex;
use ww_version::{GlobalTypeId, WireVersion};

use crate::SyncSeq;
use crate::wire::{self, Heard};

/// The sync points of a bus API whose syncs a store numbers. A sync of a later one is refused before it is sent.
pub const SYNC_POINTS_MAX: usize = 8;

/// The roles of a bus API of which a store knows the nodes that serve them.
pub const ROLES_MAX: usize = 16;

/// Bytes a request has before its arguments at most, on top of the same request to a device: its kind, number and
/// target form, and the trait's id.
pub const REQUEST_HEAD_LEN: usize = 9;

/// Request numbers wrap here, so that one takes two bytes at most. Even ones are requests, odd ones reads of the node
/// info.
const SEQ_END: u16 = 512;

/// Whom a request goes to.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CallTo {
    /// Every node: those that serve the trait answer.
    All,
    /// The members of a group.
    Group {
        /// The group.
        id: GroupId,
        /// How many members the bus API gives it.
        members: u8,
    },
    /// One node.
    Node(NodeId),
}

/// A role of the bus API: the trait, and its place in the API.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Role {
    /// The trait's id in the `ww_global` ledger.
    pub gid: GlobalTypeId,
    /// The role's position in the bus API, below [ROLES_MAX].
    pub index: u8,
}

/// What a request does with its item.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u8)]
pub enum CallKind {
    /// Calls the method.
    Call = wire::kind::CALL,
    /// Reads the property.
    Read = wire::kind::READ,
    /// Writes one value on every node reached.
    Write = wire::kind::WRITE,
    /// Writes to each member its own of the values, which are in rank order.
    WriteEach = wire::kind::WRITE_EACH,
}

/// What to send.
#[derive(Clone, Copy, Debug)]
pub enum Request<'a> {
    /// A request for an item of a role.
    Item {
        /// What to do.
        kind: CallKind,
        /// The role.
        role: Role,
        /// The item in the role's trait.
        path: &'a [ResourceIndex],
    },
    /// A sync of a sync point: it goes to every node, and each applies what it has staged for it. The store numbers the
    /// syncs of each point.
    Sync {
        /// The sync point's position in the bus API.
        point: u32,
        /// The roles with an item staged for it, a bit for each [Role::index]: only their nodes answer.
        roles: u16,
    },
    /// An update of this node's own item, to whoever listens. Never answered.
    Publish {
        /// The role this node serves.
        role: Role,
        /// The item in the role's trait.
        path: &'a [ResourceIndex],
    },
}

/// How a request goes out and what comes back.
#[derive(Clone, Copy, Debug)]
pub struct CallOptions {
    /// Whom it goes to.
    pub to: CallTo,
    /// The level it is sent at; the nodes answer at the same one.
    pub priority: Priority,
    /// Whether the nodes answer.
    pub answers: bool,
    /// The bus API version this node was built for, with the revision its item needs: a node of another line or an
    /// older revision is [Answer::Incompatible].
    pub needs: WireVersion,
}

/// Why a request did not start. Nothing was sent.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BeginError {
    /// Another task's request is under way.
    Busy,
    /// No loop runs the bus.
    NoLoop,
    /// The request is longer than its place, or its arguments can't be written.
    Unwritable(Error),
    /// The sync point is past [SYNC_POINTS_MAX].
    SyncPoint,
}

/// Names a request until it [ends](CallTable::end).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct CallId(u16);

/// The answer of one node.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Answer<'a> {
    /// It ran the request: the serialized value, empty for a method without one and for a write.
    Value(&'a [u8]),
    /// It failed: the serialized `ww_client_server::ErrorKind`.
    Failed {
        /// Which site of the node's code raised it.
        err_seq: u32,
        /// The error.
        kind: &'a [u8],
    },
    /// The node did not run it, for a reason only a bus has: the discriminant of a [ChorusError](crate::ChorusError).
    Refused(u8),
    /// Its value or its error is longer than the place for an answer.
    TooLong(u16),
    /// It was built for another line of the bus API or an older revision than the item: what it said is dropped.
    Incompatible(WireVersion),
    /// It answered, but not which bus API it was built for: a node without discovery refuses that, or the messages
    /// were lost. What it said is dropped.
    VersionUnknown,
    /// It answered nothing yet.
    Missing,
}

/// What a node said to the request under way.
#[derive(Clone, Copy, Debug, Default)]
enum Said {
    #[default]
    Nothing,
    Value,
    Failed {
        err_seq: u32,
    },
    Refused(u8),
    TooLong,
}

/// The bus API of a node.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
enum Built {
    /// Not known: its info is to be read.
    #[default]
    Unknown,
    /// Its info was asked for in the request under way.
    Asked,
    /// It refused to tell in the request under way.
    Untold,
    /// Of this line and revision, both cut to a byte.
    Known(u8, u8),
}

/// A node that answered once.
#[derive(Clone, Copy, Debug)]
struct Entry {
    /// `None` for a free entry.
    node: Option<u16>,
    api_hash: ApiHashBits,
    built: Built,
    /// The roles it answered for, by [Role::index].
    roles: u16,
    /// The groups it answered in, by id.
    groups: u32,
    /// It got other firmware since: `roles` and `groups` hold until it answers or the request under way ended.
    is_changed: bool,
    said: Said,
    /// Bytes of its answer.
    len: u16,
}

impl Entry {
    const FREE: Self = Self {
        node: None,
        api_hash: ApiHashBits(0),
        built: Built::Unknown,
        roles: 0,
        groups: 0,
        is_changed: false,
        said: Said::Nothing,
        len: 0,
    };

    fn is_known(&self) -> bool {
        matches!(self.built, Built::Known(..))
    }

    /// Whether its info is to be read: it answered, and what it was built for is not known.
    fn is_to_be_asked(&self) -> bool {
        self.built == Built::Unknown && !matches!(self.said, Said::Nothing)
    }

    fn is_answered(&self) -> bool {
        let is_settled = self.is_known() || self.built == Built::Untold;
        !matches!(self.said, Said::Nothing) && is_settled
    }

    /// Nothing said to the next request yet.
    fn rearm(&mut self) {
        self.said = Said::Nothing;
        if matches!(self.built, Built::Asked | Built::Untold) {
            self.built = Built::Unknown;
        }
        self.forget_old();
    }

    /// What the firmware before did is not what the one of now does.
    fn forget_old(&mut self) {
        if self.is_changed {
            (self.roles, self.groups, self.is_changed) = (0, 0, false);
        }
    }

    /// Whether the node is known to be one of those `sent` went to.
    fn is_meant(&self, sent: &Sent) -> bool {
        let has_said = !matches!(self.said, Said::Nothing);
        match sent.to {
            CallTo::All => self.node.is_some() && (has_said || self.roles & sent.roles != 0),
            CallTo::Group { id, .. } => self.groups & group_bit(id) != 0,
            CallTo::Node(node) => self.node.map(u32::from) == Some(node.0.0),
        }
    }
}

fn role_bit(index: u8) -> u16 {
    1u16.checked_shl(index.into()).unwrap_or(0)
}

fn group_bit(id: GroupId) -> u32 {
    1u32.checked_shl(id.0.into()).unwrap_or(0)
}

/// How far a request is.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
enum Phase {
    /// There is none.
    #[default]
    Idle,
    /// Written, to be sent.
    Ready,
    /// Sent.
    Sent,
    /// The medium has no address for its nodes, or the loop's buffer no room for it.
    Unsendable,
}

/// What a request was, for its answers: also of the one before, whose late answers still tell about their nodes.
#[derive(Clone, Copy, Debug)]
struct Sent {
    seq: u16,
    to: CallTo,
    /// `None` for a sync.
    role: Option<u8>,
    /// The roles whose nodes answer, by bit.
    roles: u16,
    /// The sync point it numbers.
    point: Option<u8>,
}

#[derive(Debug)]
struct State {
    has_loop: bool,
    phase: Phase,
    /// The next request's number less 2, even.
    seq: u16,
    current: Option<Sent>,
    before: Option<Sent>,
    len: u16,
    wants_answers: bool,
    needs: (u8, u8),
    priority: Option<Priority>,
    syncs: [u8; SYNC_POINTS_MAX],
    overflow: u16,
}

/// The memory of a node that asks others: for a request of `REQUEST_LEN` bytes, and answers of `ANSWER_LEN` from
/// `NODES` nodes.
#[derive(Debug)]
pub struct CallStore<const NODES: usize, const ANSWER_LEN: usize, const REQUEST_LEN: usize> {
    state: State,
    entries: [Entry; NODES],
    answers: [[u8; ANSWER_LEN]; NODES],
    request: [u8; REQUEST_LEN],
}

impl<const NODES: usize, const ANSWER_LEN: usize, const REQUEST_LEN: usize>
    CallStore<NODES, ANSWER_LEN, REQUEST_LEN>
{
    /// An empty store.
    pub const fn new() -> Self {
        const {
            assert!(NODES > 0, "a store keeps the answer of one node at least");
            assert!(
                REQUEST_LEN <= u16::MAX as usize && ANSWER_LEN <= u16::MAX as usize,
                "a message is at most 65535 bytes long"
            );
        }
        Self {
            state: State {
                has_loop: false,
                phase: Phase::Idle,
                seq: 0,
                current: None,
                before: None,
                len: 0,
                wants_answers: false,
                needs: (0, 0),
                priority: None,
                syncs: [0; SYNC_POINTS_MAX],
                overflow: 0,
            },
            entries: [Entry::FREE; NODES],
            answers: [[0; ANSWER_LEN]; NODES],
            request: [0; REQUEST_LEN],
        }
    }

    /// The store without its sizes.
    pub fn table(&mut self) -> CallTable<'_> {
        CallTable {
            state: &mut self.state,
            entries: &mut self.entries,
            answers: self.answers.as_flattened_mut(),
            answer_len: ANSWER_LEN,
            request: &mut self.request,
        }
    }
}

impl<const NODES: usize, const ANSWER_LEN: usize, const REQUEST_LEN: usize> Default
    for CallStore<NODES, ANSWER_LEN, REQUEST_LEN>
{
    fn default() -> Self {
        Self::new()
    }
}

/// A message to send: `len` bytes of the buffer given to [CallTable::poll_send].
#[derive(Clone, Copy, Debug)]
pub struct Outgoing {
    /// Whom it goes to.
    pub to: CallTo,
    /// The level it is sent at.
    pub priority: Priority,
    /// Its length.
    pub len: usize,
}

/// A [CallStore] whatever its sizes.
#[derive(Debug)]
pub struct CallTable<'s> {
    state: &'s mut State,
    entries: &'s mut [Entry],
    /// `answer_len` bytes for each entry.
    answers: &'s mut [u8],
    answer_len: usize,
    request: &'s mut [u8],
}

impl CallTable<'_> {
    /// The loop runs (`true`) or ended. Without one no request starts; the one under way ends without more answers.
    pub fn set_loop(&mut self, runs: bool) {
        self.state.has_loop = runs;
    }

    /// Whether a loop runs the bus.
    pub fn has_loop(&self) -> bool {
        self.state.has_loop
    }

    /// Writes a request; `args` writes its arguments or value. The loop sends it at its next turn.
    ///
    /// # Errors
    ///
    /// See [BeginError].
    pub fn begin(
        &mut self,
        request: &Request<'_>,
        options: &CallOptions,
        args: &mut dyn FnMut(&mut BufWriter<'_>) -> Result<(), Error>,
    ) -> Result<CallId, BeginError> {
        if !self.state.has_loop {
            return Err(BeginError::NoLoop);
        }
        if self.state.phase != Phase::Idle {
            return Err(BeginError::Busy);
        }
        let seq = match self.state.seq + 2 {
            SEQ_END => 2,
            seq => seq,
        };
        let on_wire = if options.answers { u32::from(seq) } else { 0 };
        let len = self
            .write(request, options.to, on_wire, args)
            .map_err(BeginError::Unwritable)?;
        let len = len.ok_or(BeginError::SyncPoint)?;
        let (role, roles, point) = match *request {
            Request::Item { role, .. } => (Some(role.index), role_bit(role.index), None),
            Request::Sync { point, roles } => (None, roles, u8::try_from(point).ok()),
            Request::Publish { .. } => (None, 0, None),
        };
        self.entries.iter_mut().for_each(Entry::rearm);
        let state = &mut *self.state;
        state.seq = seq;
        state.before = state.current.replace(Sent {
            seq,
            to: options.to,
            role,
            roles,
            point,
        });
        // checked by the store: a request is at most 65535 bytes long
        state.len = len as u16;
        state.wants_answers = options.answers && !matches!(request, Request::Publish { .. });
        state.needs = cut(options.needs);
        state.priority = Some(options.priority);
        state.phase = Phase::Ready;
        state.overflow = 0;
        Ok(CallId(seq))
    }

    /// The length of the request, `None` for a sync point that is not numbered.
    fn write(
        &mut self,
        request: &Request<'_>,
        to: CallTo,
        seq: u32,
        args: &mut dyn FnMut(&mut BufWriter<'_>) -> Result<(), Error>,
    ) -> Result<Option<usize>, Error> {
        if let Request::Sync { point, .. } = *request {
            let index = usize::try_from(point).ok();
            let Some(n) = index.and_then(|index| self.state.syncs.get(index)) else {
                return Ok(None);
            };
            let len = wire::sync(self.request, seq, point, SyncSeq::new(*n))?;
            return Ok(Some(len));
        }
        let mut wr = BufWriter::new(self.request);
        match *request {
            Request::Item { kind, role, path } => {
                let to_group = matches!(to, CallTo::Group { .. });
                wire::item_head(&mut wr, kind as u8, seq, role.gid, path, to_group)?;
            }
            Request::Publish { role, path } => wire::publish_head(&mut wr, role.gid, path)?,
            Request::Sync { .. } => {}
        }
        args(&mut wr)?;
        Ok(Some(wr.finish()?.len()))
    }

    /// Whether [poll_send](Self::poll_send) has something to send.
    pub fn has_message(&self) -> bool {
        match self.state.phase {
            Phase::Idle | Phase::Unsendable => false,
            Phase::Ready => true,
            Phase::Sent => self.entries.iter().any(Entry::is_to_be_asked),
        }
    }

    /// The bus API version `node` was built for, `None` as long as it is not known. A line or revision past 255 reads
    /// as 255.
    pub fn wire_of(&self, node: NodeId) -> Option<WireVersion> {
        let is_it = |entry: &&Entry| entry.node.map(u32::from) == Some(node.0.0);
        match self.entries.iter().find(is_it)?.built {
            Built::Known(line, revision) => Some(WireVersion::new(line.into(), revision.into())),
            Built::Unknown | Built::Asked | Built::Untold => None,
        }
    }

    /// The next message for the bus, written to `out`: the request, then a read of the info of each node that answered
    /// and is not known. `None` when there is nothing to send.
    pub fn poll_send(&mut self, out: &mut [u8]) -> Option<Outgoing> {
        let state = &mut *self.state;
        let sent = state.current?;
        let priority = state.priority?;
        match state.phase {
            Phase::Idle | Phase::Unsendable => None,
            Phase::Ready => {
                state.phase = Phase::Unsendable;
                let message = self.request.get(..state.len.into())?;
                out.get_mut(..message.len())?.copy_from_slice(message);
                state.phase = Phase::Sent;
                // the nodes count the numbers they miss: one that is not sent uses none
                let point = sent.point.map(usize::from);
                if let Some(n) = point.and_then(|point| state.syncs.get_mut(point)) {
                    *n = n.wrapping_add(1);
                }
                Some(Outgoing {
                    to: sent.to,
                    priority,
                    len: message.len(),
                })
            }
            Phase::Sent => {
                let mut entries = self.entries.iter_mut();
                let unknown = entries.find(|entry| entry.is_to_be_asked())?;
                unknown.built = Built::Asked;
                let node = NodeId(UNib32(unknown.node?.into()));
                let info = [ResourceIndex::new(UNib32(args::bus_node::INFO))];
                let mut wr = BufWriter::new(out);
                let gid = ww_chorus_api::BUS_NODE_COMPACT_GID?.gid;
                let seq = u32::from(sent.seq) | 1;
                wire::item_head(&mut wr, wire::kind::READ, seq, gid, &info, false).ok()?;
                Some(Outgoing {
                    to: CallTo::Node(node),
                    priority,
                    len: wr.finish().ok()?.len(),
                })
            }
        }
    }

    /// The medium has no address for the request that [poll_send](Self::poll_send) gave last: it was not sent.
    pub fn no_address(&mut self) {
        if self.state.phase == Phase::Sent {
            self.state.phase = Phase::Unsendable;
        }
    }

    /// Takes a message from `from`, a node with an id. `true` when the task that waits may go on.
    pub fn receive(&mut self, from: NodeId, message: &[u8]) -> bool {
        let Ok(node) = u16::try_from(from.0.0) else {
            return false;
        };
        let (seq, said, bytes) = match wire::heard(message) {
            Some(Heard::Value { seq, data }) => (seq, Said::Value, data),
            Some(Heard::Refused { seq, why, error }) => match error {
                Some(error) => {
                    let err_seq = error.err_seq;
                    (seq, Said::Failed { err_seq }, error.kind)
                }
                None => (seq, Said::Refused(why), &[][..]),
            },
            Some(Heard::Alive(hash)) => {
                self.alive(node, hash);
                return false;
            }
            None => return false,
        };
        if seq % 2 == 1 {
            return match said {
                Said::Value => self.info(node, bytes),
                _ => self.untold(node),
            };
        }
        let is_seq = |sent: &Option<Sent>| sent.filter(|sent| u32::from(sent.seq) == seq);
        let state = &mut *self.state;
        let current = is_seq(&state.current).filter(|_| state.wants_answers);
        let Some(sent) = current.or(is_seq(&state.before)) else {
            return false;
        };
        let Some(index) = self.find_or_add(node) else {
            if current.is_some() {
                self.state.overflow = self.state.overflow.saturating_add(1);
            }
            return false;
        };
        let entry = &mut self.entries[index];
        entry.forget_old();
        // a node that is asked alone tells it doesn't have the role, others say nothing
        let has_role =
            !matches!(said, Said::Refused(why) if why == wire::Refusal::TraitNotHere as u8);
        if let Some(role) = sent.role.filter(|_| has_role) {
            entry.roles |= role_bit(role);
        }
        if let CallTo::Group { id, .. } = sent.to {
            entry.groups |= group_bit(id);
        }
        if current.is_none()
            || self.state.phase != Phase::Sent
            || !matches!(entry.said, Said::Nothing)
        {
            return false;
        }
        let at = index * self.answer_len;
        let place = &mut self.answers[at..at + self.answer_len];
        entry.said = said;
        entry.len = u16::try_from(bytes.len()).unwrap_or(u16::MAX);
        match place.get_mut(..bytes.len()) {
            Some(place) => place.copy_from_slice(bytes),
            None => entry.said = Said::TooLong,
        }
        true
    }

    /// The hash in a heartbeat: a node that got other firmware since is asked for its info again. What it said to the
    /// request under way was in the terms of the old one.
    fn alive(&mut self, node: u16, hash: ApiHashBits) {
        let entry = self
            .entries
            .iter_mut()
            .find(|entry| entry.node == Some(node));
        if let Some(entry) = entry
            && entry.is_known()
            && entry.api_hash != hash
        {
            entry.built = Built::Unknown;
            entry.said = Said::Nothing;
            entry.is_changed = true;
        }
    }

    /// `node` refused to tell its info: `true` when its answer is settled with that.
    fn untold(&mut self, node: u16) -> bool {
        let mut entries = self.entries.iter_mut();
        let asked = entries.find(|entry| entry.node == Some(node) && entry.built == Built::Asked);
        let Some(entry) = asked else {
            return false;
        };
        entry.built = Built::Untold;
        true
    }

    /// The info of `node`; `true` when its answer counts from now on.
    fn info(&mut self, node: u16, info: &[u8]) -> bool {
        let Some(entry) = self
            .entries
            .iter_mut()
            .find(|entry| entry.node == Some(node))
        else {
            return false;
        };
        let Ok(info) = NodeInfo::from_ww_bytes(info) else {
            return false;
        };
        let mut hash = info.api_hash.hash.iter().map_while(Result::ok);
        let mut byte = || hash.next().unwrap_or(0);
        entry.api_hash = ApiHashBits::of(&[byte(), byte()]);
        let (line, revision) = cut(info.bus_wire);
        entry.built = Built::Known(line, revision);
        true
    }

    /// The entry of `node`, a free one when it has none, `None` when there is none left.
    fn find_or_add(&mut self, node: u16) -> Option<usize> {
        let at = |node| self.entries.iter().position(|entry| entry.node == node);
        if let Some(index) = at(Some(node)) {
            return Some(index);
        }
        let index = at(None)?;
        self.entries[index].node = Some(node);
        Some(index)
    }

    /// Whether the request went out; also when it ended.
    pub fn is_sent(&self, id: CallId) -> bool {
        self.sent(id).is_none() || self.state.phase == Phase::Sent
    }

    /// Whether the request can't be sent, however long the task waits.
    pub fn is_unsendable(&self, id: CallId) -> bool {
        self.sent(id).is_some() && self.state.phase == Phase::Unsendable
    }

    /// Whether no more answers are waited for: every member of the group answered, the one node, or every node known to
    /// serve the role. A node that never answered yet is not known, so the first request to all waits until its
    /// deadline. Also when the loop or the request ended.
    pub fn is_complete(&self, id: CallId) -> bool {
        let Some(sent) = self.sent(id) else {
            return true;
        };
        if !self.state.has_loop {
            return true;
        }
        if self.state.phase != Phase::Sent {
            return false;
        }
        if !self.state.wants_answers {
            return true;
        }
        let meant = || self.entries.iter().filter(|entry| entry.is_meant(sent));
        let answered = meant().filter(|entry| entry.is_answered()).count();
        let expected = match sent.to {
            CallTo::All => meant().count().max(1),
            CallTo::Group { members, .. } => usize::from(members),
            CallTo::Node(_) => 1,
        };
        answered >= expected
    }

    fn sent(&self, id: CallId) -> Option<&Sent> {
        let sent = self.state.current.as_ref()?;
        (sent.seq == id.0 && self.state.phase != Phase::Idle).then_some(sent)
    }

    /// The answer of the next node the request was for, from `index` on: the index after it, the node and what it
    /// said. `None` after the last. A node known to serve the role that said nothing is [Answer::Missing].
    pub fn answer(&self, id: CallId, index: usize) -> Option<(usize, NodeId, Answer<'_>)> {
        let sent = self.sent(id)?;
        let mut entries = self.entries.iter().enumerate().skip(index);
        let (index, entry) = entries.find(|(_, entry)| entry.is_meant(sent))?;
        let bytes = &self.answers[index * self.answer_len..][..self.answer_len];
        let bytes = bytes.get(..entry.len.into());
        let answer = match (entry.built, entry.said) {
            (_, Said::Nothing) => Answer::Missing,
            (Built::Unknown | Built::Asked | Built::Untold, _) => Answer::VersionUnknown,
            (Built::Known(line, revision), _) if !self.is_compatible(line, revision) => {
                Answer::Incompatible(WireVersion::new(line.into(), revision.into()))
            }
            (_, Said::Value) => Answer::Value(bytes.unwrap_or_default()),
            (_, Said::Failed { err_seq }) => Answer::Failed {
                err_seq,
                kind: bytes.unwrap_or_default(),
            },
            (_, Said::Refused(why)) => Answer::Refused(why),
            (_, Said::TooLong) => Answer::TooLong(entry.len),
        };
        Some((index + 1, NodeId(UNib32(entry.node?.into())), answer))
    }

    fn is_compatible(&self, line: u8, revision: u8) -> bool {
        let (our_line, needed) = self.state.needs;
        line == our_line && revision >= needed
    }

    /// How many answers the request got from nodes there is no place for.
    pub fn overflow(&self) -> u16 {
        self.state.overflow
    }

    /// Ends a request, also one that waits for answers: the next one may begin. Answers that come late still tell about
    /// their nodes.
    pub fn end(&mut self, id: CallId) {
        if self.sent(id).is_some() {
            self.state.phase = Phase::Idle;
        }
    }

    /// Forgets a node that was taken off the bus, so that no request waits for it any more.
    pub fn forget(&mut self, node: NodeId) {
        let is_it = |entry: &&mut Entry| entry.node.map(u32::from) == Some(node.0.0);
        if let Some(entry) = self.entries.iter_mut().find(is_it) {
            *entry = Entry::FREE;
        }
    }
}

/// A line and a revision, each cut to a byte.
fn cut(wire: WireVersion) -> (u8, u8) {
    let byte = |n: UNib32| u8::try_from(n.0).unwrap_or(u8::MAX);
    (byte(wire.line), byte(wire.revision))
}

/// The value of a publication of the item at `path` of the trait `gid`, `None` for any other message.
pub fn published<'m>(message: &'m [u8], gid: GlobalTypeId, path: &[u32]) -> Option<&'m [u8]> {
    let published = wire::published(message)?;
    (published.gid == gid && published.is_at(path)).then_some(published.data)
}

/// Whether a message is for the node's part that asks others and no other: an answer or a publication.
pub fn is_for_caller(message: &[u8]) -> bool {
    let kind = message.first().map(|head| head >> 4);
    matches!(
        kind,
        Some(
            wire::kind::VALUE
                | wire::kind::REFUSED
                | wire::kind::PUBLISH
                | wire::kind::PUBLISH_PATH
        )
    )
}

#[cfg(test)]
mod tests;
