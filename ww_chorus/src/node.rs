//! The node side of Chorus (CBUS-3): a [Node] turns the messages of the bus into requests for the node's own API,
//! which its generated server runs as any other, and the server's answers into the replies the bus expects.

use crate::{ChorusError, ChorusMessage, ChorusTarget, GroupId, SyncSeq, Table, units};
use wire_weaver::shrink_wrap::{
    DeserializeShrinkWrap, SerializeShrinkWrap, UNib32, tail_bytes::TailBytes,
};
use wire_weaver::{CallContext, ConnectionId, NodeId, Peer, Priority};
use ww_client_server::builder::{PlainKind, write_request};
use ww_client_server::held::{Held, PutError, SharedTime, Waiting};
use ww_client_server::util::{Reply, read_reply};
use ww_client_server::{Error, ErrorKind, ResourceIndex, err_seq};
use ww_si::{Fixed, Micros, origins::UnixMicros, prefix::One};
use ww_version::GlobalTypeId;

/// Groups a [Node] can be in unless the firmware names another number, its ranks among a role's nodes included.
pub const GROUPS_DEFAULT: usize = 8;

/// Sync points of the bus API a [Node] keeps account of unless the firmware names another number.
pub const SYNCS_DEFAULT: usize = 4;

/// Bytes of the longest request a [Node] takes unless the firmware names another number: about 10 for the item's path
/// in the node's API, and the arguments or the value. A `WriteEach` counts with the node's own value only.
pub const BYTES_DEFAULT: usize = 64;

/// Levels of the longest path to an item, as the generated dispatcher has it.
const DEPTH_MAX: usize = 16;

/// Set in the [ConnectionId] of a request from the bus; the requester's node id is below it. Link sessions are
/// numbered from 1 and never get there.
const CONNECTION: u32 = 1 << 31;

/// The connection the requests of the node `requester` come on, in the handlers' `cx.call()`.
pub const fn connection(requester: NodeId) -> ConnectionId {
    ConnectionId(CONNECTION | requester.0 as u32)
}

/// The node whose requests come on `connection`, `None` for one that isn't of the bus.
pub const fn requester(connection: ConnectionId) -> Option<NodeId> {
    if connection.0 & CONNECTION == 0 {
        return None;
    }
    Some(NodeId(connection.0 as u16))
}

/// Whom a message was sent to, from the medium's header.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Destination {
    /// This node alone.
    Node,
    /// The members of a group.
    Group(GroupId),
    /// Every node.
    All,
}

/// A message that came from the bus.
#[derive(Clone, Copy, Debug)]
pub struct Received<'m> {
    /// Who sent it.
    pub from: NodeId,
    /// Whom it was sent to.
    pub to: Destination,
    /// Its priority, which the replies take over.
    pub priority: Priority,
    /// The serialized [ChorusMessage].
    pub message: &'m [u8],
}

/// A reply to send to the node that asked.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Answer<'b> {
    /// The node that asked.
    pub to: NodeId,
    /// The request's priority.
    pub priority: Priority,
    /// The serialized [ChorusMessage].
    pub message: &'b [u8],
}

/// What [Node::due] found.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Due<'b> {
    /// Nothing yet.
    Nothing,
    /// A request whose time came: [Node::next_request] has it.
    Run,
    /// A request that was dropped, for the shared time is gone; its requester is told.
    Refused(Answer<'b>),
}

/// Why [Node::join] or [Node::join_role] refused.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum JoinError {
    /// The bus API declares no such group.
    NoSuchGroup,
    /// The group has fewer members.
    RankTooHigh,
    /// The node's API doesn't have the role.
    RoleNotHere,
    /// All `GROUPS` entries are taken.
    TableFull,
}

/// One entry of the group table.
#[derive(Clone, Copy)]
struct Member {
    /// A group's id, or [Member::ROLE] and the position of a role in [Table::roles].
    of: u8,
    rank: u8,
}

impl Member {
    const FREE: Member = Member {
        of: u8::MAX,
        rank: 0,
    };
    const ROLE: u8 = 0x80;
}

/// What the node knows of a sync point.
#[derive(Clone, Copy)]
struct SyncState {
    /// Who sent the last one; another node numbers its syncs on its own.
    from: NodeId,
    n: u8,
    seen: bool,
    missed: u16,
}

impl SyncState {
    const NEW: SyncState = SyncState {
        from: NodeId(0),
        n: 0,
        seen: false,
        missed: 0,
    };

    fn applied(&mut self, from: NodeId, n: u8) {
        // half of the numbers are ahead (RFC 1982); a number behind is of a requester that started anew
        let ahead = n.wrapping_sub(self.n);
        if self.seen && self.from == from && (2..0x80).contains(&ahead) {
            self.missed = self.missed.saturating_add(u16::from(ahead) - 1);
        }
        (self.from, self.n, self.seen) = (from, n, true);
    }
}

/// What the message in work still has to run.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Work {
    None,
    /// The request in the buffer, this long.
    Request(usize),
    /// The commits of the sync point with the first number, from the second number on.
    Sync(u8, u8),
}

/// The message in work.
#[derive(Clone, Copy)]
struct Job {
    from: NodeId,
    priority: Priority,
    /// 0 when nobody waits for a reply, or the one there was is sent.
    seq: u32,
    work: Work,
}

/// Why a message runs nothing.
enum Stop<'i> {
    /// It is not for this node.
    Ignore,
    /// The requester is told why.
    Refuse(ChorusError<'i>),
}

/// An item of a role in the node's own API.
struct Item<'p> {
    /// Position of the role in [Table::roles].
    role: usize,
    /// Its path inside the role's trait.
    inside: &'p [ResourceIndex],
    /// Its absolute path.
    path: &'p [ResourceIndex],
}

/// A node of a bus: the roles its API serves, the groups it is in and the message it works on.
///
/// It does no IO and runs no handler. The owner gives it each message ([receive](Self::receive)), then runs the
/// requests it makes of it ([next_request](Self::next_request)) through the generated `process_request_from` and
/// hands back what that returned ([answered](Self::answered)); each step may have a reply to send:
///
/// ```ignore
/// if let Some(answer) = node.receive(&received, shared_time, &mut reply) {
///     send(answer);
/// }
/// while let Some((origin, request)) = node.next_request() {
///     let event = server.process_request_from(&origin, request, &mut scratch, &mut out, ()).await?;
///     if let Some(answer) = node.answered(event, &mut reply) {
///         send(answer);
///     }
/// }
/// ```
///
/// [new](Self::new) is `const`, so a node is set up in place in a `static`. `GROUPS` entries hold its groups and
/// ranks, `SYNCS` is at least the number of sync points of the bus API, `BYTES` holds the longest request.
///
/// `AT` requests can wait for a shared time ([ChorusMessage::At]); [due](Self::due) hands them out. The default is
/// none, for a device without a shared clock: it refuses them and has no code for them.
pub struct Node<
    const GROUPS: usize = GROUPS_DEFAULT,
    const SYNCS: usize = SYNCS_DEFAULT,
    const BYTES: usize = BYTES_DEFAULT,
    const AT: usize = 0,
> {
    table: &'static Table,
    members: [Member; GROUPS],
    syncs: [SyncState; SYNCS],
    job: Job,
    request: [u8; BYTES],
    /// What waits for its time: a request for the server, or the one byte of a sync point.
    held: Held<AT, BYTES>,
}

impl<const GROUPS: usize, const SYNCS: usize, const BYTES: usize, const AT: usize>
    Node<GROUPS, SYNCS, BYTES, AT>
{
    /// A node in no group that serves the roles in `table`, the generated `Server::CHORUS`.
    ///
    /// # Panics
    ///
    /// When the bus API has more than `SYNCS` sync points, or `BYTES` can't hold the commit of a staged property: at
    /// compile time in a `static` or a `const`.
    pub const fn new(table: &'static Table) -> Self {
        assert!(
            table.sync_points.len() <= SYNCS,
            "the bus API has more sync points than SYNCS"
        );
        assert!(
            commits_fit(table, BYTES),
            "BYTES is too small for the path of a staged property"
        );
        Node {
            table,
            members: [Member::FREE; GROUPS],
            syncs: [SyncState::NEW; SYNCS],
            job: Job {
                from: NodeId(0),
                priority: Priority::LOWEST,
                seq: 0,
                work: Work::None,
            },
            request: [0; BYTES],
            held: Held::new(),
        }
    }

    /// The node as member `rank` of `group`, for a membership the firmware is built with.
    ///
    /// # Panics
    ///
    /// Where [join](Self::join) refuses: at compile time in a `static` or a `const`.
    #[must_use]
    pub const fn in_group(mut self, group: GroupId, rank: u8) -> Self {
        assert!(
            self.join(group, rank).is_ok(),
            "no such group or rank, a role this node lacks, or no free entry in GROUPS"
        );
        self
    }

    /// The node as number `rank` of the nodes with the role `gid`, see [join_role](Self::join_role).
    ///
    /// # Panics
    ///
    /// Where [join_role](Self::join_role) refuses: at compile time in a `static` or a `const`.
    #[must_use]
    pub const fn in_role(mut self, gid: GlobalTypeId, rank: u8) -> Self {
        assert!(
            self.join_role(gid, rank).is_ok(),
            "a role this node lacks, or no free entry in GROUPS"
        );
        self
    }

    /// Become member `rank` of `group`, or change the rank in it.
    ///
    /// # Errors
    ///
    /// See [JoinError]; nothing changed.
    pub const fn join(&mut self, group: GroupId, rank: u8) -> Result<(), JoinError> {
        if group.0 as usize >= self.table.groups.len() || group.0 >= Member::ROLE {
            return Err(JoinError::NoSuchGroup);
        }
        let bound = &self.table.groups[group.0 as usize];
        if rank >= bound.members {
            return Err(JoinError::RankTooHigh);
        }
        if role_of(self.table, bound.gid).is_none() {
            return Err(JoinError::RoleNotHere);
        }
        self.set_rank(group.0, rank)
    }

    /// Become number `rank` of all the nodes with the role `gid`, for a `WriteEach` sent to All: the torques of every
    /// joint in one message.
    ///
    /// # Errors
    ///
    /// See [JoinError]; nothing changed.
    pub const fn join_role(&mut self, gid: GlobalTypeId, rank: u8) -> Result<(), JoinError> {
        match role_of(self.table, gid) {
            Some(role) => self.set_rank(Member::ROLE | role, rank),
            None => Err(JoinError::RoleNotHere),
        }
    }

    const fn set_rank(&mut self, of: u8, rank: u8) -> Result<(), JoinError> {
        let mut free = None;
        let mut i = GROUPS;
        while i > 0 {
            i -= 1;
            if self.members[i].of == of {
                self.members[i].rank = rank;
                return Ok(());
            }
            if self.members[i].of == Member::FREE.of {
                free = Some(i);
            }
        }
        match free {
            Some(i) => {
                self.members[i] = Member { of, rank };
                Ok(())
            }
            None => Err(JoinError::TableFull),
        }
    }

    /// Leave `group`; nothing happens when the node isn't in it.
    pub fn leave(&mut self, group: GroupId) {
        if let Some(member) = self.members.iter_mut().find(|m| m.of == group.0) {
            *member = Member::FREE;
        }
    }

    /// The groups the node is in.
    pub fn groups(&self) -> impl Iterator<Item = GroupId> {
        let of = self.members.iter().map(|member| member.of);
        of.filter(|of| *of < Member::ROLE).map(GroupId)
    }

    /// The node's rank in `group`, `None` when it isn't in it.
    pub fn rank(&self, group: GroupId) -> Option<u8> {
        self.rank_of(group.0)
    }

    fn rank_of(&self, of: u8) -> Option<u8> {
        let member = self.members.iter().find(|member| member.of == of)?;
        Some(member.rank)
    }

    /// How many syncs of the sync point at `point` in the bus API the node did not get, from the jumps in their
    /// numbers. `None` when the bus API declares no such sync point.
    pub fn missed_syncs(&self, point: usize) -> Option<Fixed<units::Sync, One, u16>> {
        self.table.sync_points.get(point)?;
        Some(Fixed::new(self.syncs[point].missed))
    }

    /// Take a message from the bus. The reply it returns, written into `out`, is a refusal or says that a request
    /// waits for its time; what runs now comes from [next_request](Self::next_request). `shared` is only asked for a
    /// [ChorusMessage::At].
    ///
    /// Nothing happens for a message to a group the node isn't in, one to more nodes for a role this node lacks, and
    /// one that is no request or doesn't decode. A message in work is given up.
    pub fn receive<'b>(
        &mut self,
        received: &Received<'_>,
        shared: impl FnOnce() -> SharedTime,
        out: &'b mut [u8],
    ) -> Option<Answer<'b>> {
        self.job.work = Work::None;
        let to = received.to;
        if let Destination::Group(group) = to {
            self.rank(group)?;
        }
        let message = ChorusMessage::from_ww_bytes(received.message).ok()?;
        // no reply is ever answered: two nodes would do so without end
        if !message.is_request() {
            return None;
        }
        self.job.from = received.from;
        self.job.priority = received.priority;
        self.job.seq = message.seq()?.0;
        let started = if let ChorusMessage::At { t, inner, .. } = &message {
            match inner.read() {
                Ok(inner) => self.hold(to, *t, &inner, shared),
                Err(_) => return None,
            }
        } else {
            self.start(to, &message)
        };
        match started {
            Ok(Work::None) => self.reply(TailBytes(&[]), out),
            Ok(work) => {
                self.job.work = work;
                None
            }
            Err(Stop::Ignore) => None,
            Err(Stop::Refuse(error)) => self.refuse(error, out),
        }
    }

    /// Keeps what `inner` makes the node run until `t`. It is looked up now, so that the requester learns at once of a
    /// request that can't run.
    fn hold<'i>(
        &mut self,
        to: Destination,
        t: UnixMicros<u64>,
        inner: &ChorusMessage<'i>,
        shared: impl FnOnce() -> SharedTime,
    ) -> Result<Work, Stop<'i>> {
        let seq = match inner {
            ChorusMessage::At { .. } => None,
            inner if inner.is_request() => inner.seq(),
            _ => None,
        };
        let seq = seq.ok_or(Stop::Refuse(ChorusError::NotTimed))?.0;
        let outer = core::mem::replace(&mut self.job.seq, seq);
        let work = self.start(to, inner);
        if outer != 0 {
            self.job.seq = outer;
        }
        let work = work?;
        if AT == 0 {
            return Err(Stop::Refuse(ChorusError::AtQueueFull));
        }
        if !matches!(shared(), SharedTime::Locked(_)) {
            return Err(Stop::Refuse(ChorusError::ClockNotLocked));
        }
        let point;
        let message = match work {
            Work::None => return Ok(Work::None),
            Work::Request(len) => &self.request[..len],
            Work::Sync(number, _) => {
                point = [number];
                &point
            }
        };
        let waiting = Waiting {
            seq,
            priority: self.job.priority,
        };
        let connection = connection(self.job.from);
        match self.held.put(message, t, connection, waiting) {
            Ok(_) => {
                // its own seq is for when it ran
                self.job.seq = outer;
                Ok(Work::None)
            }
            Err(PutError::Full) => Err(Stop::Refuse(ChorusError::AtQueueFull)),
            Err(PutError::TooLong) => Err(refused(Error::not_supported(err_seq::BUS_TOO_LONG))),
        }
    }

    /// Look for a request whose time came at `shared`, to run as one that just arrived. Call it again until there is
    /// [nothing](Due::Nothing), then sleep for [sleep](Self::sleep).
    pub fn due<'b>(&mut self, shared: SharedTime, out: &'b mut [u8]) -> Due<'b> {
        if AT == 0 {
            return Due::Nothing;
        }
        self.job.work = Work::None;
        while let Some(released) = self.held.pop(shared) {
            // only `hold` fills it, with a connection of the bus
            let Some(from) = requester(released.connection) else {
                continue;
            };
            let Waiting { seq, priority } = released.waiting;
            self.job.from = from;
            self.job.priority = priority;
            self.job.seq = seq;
            match released.message {
                Some([point]) => self.job.work = Work::Sync(*point, 0),
                Some(request) => {
                    self.request[..request.len()].copy_from_slice(request);
                    self.job.work = Work::Request(request.len());
                }
                None if seq == 0 => continue,
                None => {
                    let answer = self.refuse(ChorusError::ClockNotLocked, out);
                    return answer.map_or(Due::Nothing, Due::Refused);
                }
            }
            return Due::Run;
        }
        Due::Nothing
    }

    /// How long the owner may sleep before it asks for what is [due](Self::due) again: `None` while nothing waits,
    /// zero when something is due or the shared time is gone. See [Held::sleep].
    pub fn sleep(&self, shared: SharedTime) -> Option<Micros<u64>> {
        self.held.sleep(shared)
    }

    /// Forget every request that waits for its time, with no answer: the node leaves the bus, or takes another id.
    pub fn clear(&mut self) {
        self.held.clear();
    }

    /// What `message` makes the node run, its request in the buffer.
    fn start<'i>(
        &mut self,
        to: Destination,
        message: &ChorusMessage<'i>,
    ) -> Result<Work, Stop<'i>> {
        let mut path = [const { ResourceIndex::new(UNib32(0)) }; DEPTH_MAX];
        let (target, kind) = match message {
            ChorusMessage::Call { target, args, .. } => (target, PlainKind::Call(args.0)),
            ChorusMessage::Read { target, .. } => (target, PlainKind::Read),
            ChorusMessage::Write { target, data, .. } => (target, PlainKind::Write(data.0)),
            ChorusMessage::WriteEach { target, values, .. } => {
                let item = find(self.table, to, target, &mut path)?;
                let value = self.own_value(to, &item, values.0)?;
                return self.write(item.path, PlainKind::Write(value));
            }
            ChorusMessage::Sync { point, n, .. } => {
                return self.sync(to, point.get().0 as usize, *n);
            }
            _ => return Err(Stop::Refuse(ChorusError::KindNotSupported)),
        };
        let item = find(self.table, to, target, &mut path)?;
        self.write(item.path, kind)
    }

    fn write<'i>(&mut self, path: &[ResourceIndex], kind: PlainKind<'_>) -> Result<Work, Stop<'i>> {
        let Job { seq, priority, .. } = self.job;
        match write_request(&mut self.request, seq, priority, path, kind) {
            Ok(request) => Ok(Work::Request(request.len())),
            Err(_) => Err(refused(Error::not_supported(err_seq::BUS_TOO_LONG))),
        }
    }

    /// This node's value among those of a `WriteEach` for `item`.
    fn own_value<'v, 'i>(
        &self,
        to: Destination,
        item: &Item<'_>,
        values: &'v [u8],
    ) -> Result<&'v [u8], Stop<'i>> {
        let role = &self.table.roles[item.role];
        let each = role.each.iter().find(|each| each.path == item.inside);
        let size = each.map_or(0, |each| usize::from(each.size));
        if size == 0 {
            return Err(Stop::Refuse(ChorusError::KindNotSupported));
        }
        let rank = match to {
            Destination::Node => None,
            Destination::Group(group) => self.rank(group),
            Destination::All => self.rank_of(Member::ROLE | item.role as u8),
        };
        let value = rank.and_then(|rank| values.chunks_exact(size).nth(usize::from(rank)));
        value.ok_or(Stop::Refuse(ChorusError::NoSlot))
    }

    fn sync<'i>(&mut self, to: Destination, point: usize, n: SyncSeq) -> Result<Work, Stop<'i>> {
        let Some(commits) = self.table.sync_points.get(point) else {
            return Err(Stop::Refuse(ChorusError::UnknownSyncPoint));
        };
        if commits.is_empty() {
            return Err(not_here(to));
        }
        self.syncs[point].applied(self.job.from, n.get());
        Ok(Work::Sync(point as u8, 0))
    }

    /// Whether [next_request](Self::next_request) has one.
    pub fn has_work(&self) -> bool {
        self.job.work != Work::None
    }

    /// The next request of the message in work: who asked, for the server's `process_request_from`, and its bytes.
    /// `None` when there is nothing more to run.
    pub fn next_request(&mut self) -> Option<(CallContext, &[u8])> {
        let len = match self.job.work {
            Work::None => return None,
            Work::Request(len) => {
                self.job.work = Work::None;
                len
            }
            Work::Sync(point, next) => {
                let commits = self.table.sync_points.get(usize::from(point))?;
                let path = commits.get(usize::from(next))?;
                let more = usize::from(next) + 1 < commits.len();
                self.job.work = if more {
                    Work::Sync(point, next + 1)
                } else {
                    Work::None
                };
                let Job { seq, priority, .. } = self.job;
                // `new` checked that it fits
                let commit = PlainKind::Commit;
                write_request(&mut self.request, seq, priority, path, commit)
                    .ok()?
                    .len()
            }
        };
        let origin = CallContext::new(self.job.seq)
            .with_priority(self.job.priority)
            .with_peer(Peer::Node(self.job.from))
            .with_connection(connection(self.job.from));
        Some((origin, self.request.get(..len)?))
    }

    /// Take the event the server answered the last [next_request](Self::next_request) with, empty when it has none,
    /// and return the reply for the bus, written into `out`.
    ///
    /// A sync answers once: with the first commit that failed, else when the last one ran.
    pub fn answered<'b>(&mut self, event: &[u8], out: &'b mut [u8]) -> Option<Answer<'b>> {
        if self.job.seq == 0 || event.is_empty() {
            return None;
        }
        let failed = matches!(read_reply(event), Ok((_, Reply::Failed(_))));
        if self.job.work != Work::None && !failed {
            return None;
        }
        let message = translate(event, out)?;
        self.job.seq = 0;
        Some(Answer {
            to: self.job.from,
            priority: self.job.priority,
            message,
        })
    }

    fn reply<'b>(&self, data: TailBytes<'_>, out: &'b mut [u8]) -> Option<Answer<'b>> {
        let seq = UNib32(self.job.seq);
        self.send(&ChorusMessage::Value { seq, data }, out)
    }

    fn refuse<'b>(&self, error: ChorusError<'_>, out: &'b mut [u8]) -> Option<Answer<'b>> {
        let seq = UNib32(self.job.seq);
        self.send(&ChorusMessage::Refused { seq, error }, out)
    }

    fn send<'b>(&self, message: &ChorusMessage<'_>, out: &'b mut [u8]) -> Option<Answer<'b>> {
        if self.job.seq == 0 {
            return None;
        }
        Some(Answer {
            to: self.job.from,
            priority: self.job.priority,
            message: message.to_ww_bytes(out).ok()?,
        })
    }
}

/// The reply for the bus that says what the server's `event` does, written into `out`. `None` when the event is no
/// reply, or nobody waits for it. One that doesn't fit `out` becomes the error a link answers with then.
///
/// For the events of handlers that answer later: their route names the connection, [requester] the node to send it to.
pub fn translate<'b>(event: &[u8], out: &'b mut [u8]) -> Option<&'b [u8]> {
    let (seq, reply) = read_reply(event).ok()?;
    if seq == 0 {
        return None;
    }
    let seq = UNib32(seq);
    let message = match reply {
        Reply::Ran(data) => ChorusMessage::Value {
            seq,
            data: TailBytes(data),
        },
        Reply::Failed(error) => ChorusMessage::Refused {
            seq,
            error: ChorusError::Request(error),
        },
        Reply::Other => return None,
    };
    let len = match message.to_ww_bytes(out) {
        Ok(bytes) => bytes.len(),
        Err(_) => {
            let error = Error::response_ser_failed(err_seq::REPLY_OVER_LIMIT);
            let error = ChorusError::Request(error);
            let refused = ChorusMessage::Refused { seq, error };
            refused.to_ww_bytes(out).ok()?.len()
        }
    };
    out.get(..len)
}

/// The item `target` names, found in the node's API; its path is put together in `path`.
fn find<'p, 'i>(
    table: &'static Table,
    to: Destination,
    target: &ChorusTarget<'i>,
    path: &'p mut [ResourceIndex; DEPTH_MAX],
) -> Result<Item<'p>, Stop<'i>> {
    let gid = match target {
        ChorusTarget::Item { trait_gid, .. } | ChorusTarget::Path { trait_gid, .. } => *trait_gid,
        ChorusTarget::GroupItem(_) | ChorusTarget::GroupPath(_) => {
            let group = match to {
                Destination::Group(group) => table.groups.get(usize::from(group.0)),
                Destination::Node | Destination::All => None,
            };
            let group = group.ok_or(Stop::Refuse(ChorusError::TargetNotSupported))?;
            group.gid
        }
        ChorusTarget::Unknown(_) => return Err(Stop::Refuse(ChorusError::TargetNotSupported)),
    };
    let role = role_of(table, gid).ok_or_else(|| not_here(to))?;
    let role = usize::from(role);
    let base = table.roles[role].base;
    let mut len = 0;
    let mut push = |id: ResourceIndex| {
        let too_deep = || Error::new(err_seq::REQUEST_PATH_TOO_DEEP, ErrorKind::BadPath);
        *path.get_mut(len).ok_or_else(|| refused(too_deep()))? = id;
        len += 1;
        Ok::<(), Stop<'i>>(())
    };
    for id in base {
        push(*id)?;
    }
    match target {
        ChorusTarget::GroupItem(item) | ChorusTarget::Item { item, .. } => push(*item)?,
        ChorusTarget::GroupPath(inside) | ChorusTarget::Path { path: inside, .. } => {
            for id in inside.iter() {
                let bad = |_| {
                    refused(Error::new(
                        err_seq::LEVEL_BAD_PATH,
                        ErrorKind::PathDesFailed,
                    ))
                };
                push(id.map_err(bad)?)?;
            }
        }
        ChorusTarget::Unknown(_) => {}
    }
    let path = &path[..len];
    Ok(Item {
        role,
        inside: &path[base.len()..],
        path,
    })
}

/// The answer to a request for a role the node lacks: its own requester learns it, a multicast is for others.
fn not_here<'i>(to: Destination) -> Stop<'i> {
    match to {
        Destination::Node => Stop::Refuse(ChorusError::TraitNotHere),
        Destination::Group(_) | Destination::All => Stop::Ignore,
    }
}

fn refused(error: Error<'_>) -> Stop<'_> {
    Stop::Refuse(ChorusError::Request(error))
}

/// The position of the role `gid` in [Table::roles].
const fn role_of(table: &Table, gid: GlobalTypeId) -> Option<u8> {
    let mut i = 0;
    while i < table.roles.len() && i < Member::ROLE as usize - 1 {
        if table.roles[i].gid.id.0 == gid.id.0 {
            return Some(i as u8);
        }
        i += 1;
    }
    None
}

/// Whether `bytes` hold the commit request of every staged property of the sync points: 5 bytes of seq at most, 2 of
/// the kinds, 1 or 2 of the path's length and 6 of each id at most.
const fn commits_fit(table: &Table, bytes: usize) -> bool {
    let mut point = 0;
    while point < table.sync_points.len() {
        let commits = table.sync_points[point];
        // numbered in a u8
        if commits.len() > u8::MAX as usize {
            return false;
        }
        let mut i = 0;
        while i < commits.len() {
            if 9 + 6 * commits[i].len() > bytes {
                return false;
            }
            i += 1;
        }
        point += 1;
    }
    true
}
