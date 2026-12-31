//! The node side of Chorus (CBUS-3): a [Node] turns the messages of the bus into requests for the node's own API,
//! which its generated server runs as any other, and the server's answers into the replies the bus expects.

use crate::wire::{self, Refusal, kind, target};
use crate::{GroupId, Role, Table, units};
use wire_weaver::shrink_wrap::{self, BufReader, RefBox, UNib32};
use wire_weaver::{CallContext, ConnectionId, NodeId, Peer, Priority};
use ww_client_server::builder::{PlainKind, write_request};
use ww_client_server::held::{Held, PutError, SharedTime, Waiting};
use ww_client_server::util::{ErrorBytes, Reply, read_reply};
use ww_client_server::{ErrorKindDiscriminants, ResourceIndex, err_seq};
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

/// Set in the [ConnectionId] under which a request to this node alone waits for its time: it is for the node's id, one
/// to a group or to all is not. Handlers never see it, for [requester] drops it.
const TO_NODE: u32 = 1 << 30;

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
    /// The serialized [ChorusMessage](crate::ChorusMessage).
    pub message: &'m [u8],
}

/// A reply to send to the node that asked.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Answer<'b> {
    /// The node that asked.
    pub to: NodeId,
    /// The request's priority.
    pub priority: Priority,
    /// The serialized [ChorusMessage](crate::ChorusMessage).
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
        // half of the numbers are ahead (RFC 1982); 0 or a number behind is of a requester that started anew
        let ahead = n.wrapping_sub(self.n);
        if self.seen && self.from == from && n != 0 && (2..0x80).contains(&ahead) {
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
enum Stop {
    /// It is not for this node, or can't be read.
    Ignore,
    /// The requester is told why.
    Refuse(Refusal),
    /// The requester is told what a point-to-point request gets: which site refused it, and the error.
    Request(u32, ErrorKindDiscriminants),
}

/// A message that can't be read is ignored.
impl From<shrink_wrap::Error> for Stop {
    fn from(_: shrink_wrap::Error) -> Self {
        Stop::Ignore
    }
}

/// An item of a role in the node's own API.
struct Item<'p> {
    /// Position of the role in [Table::roles].
    number: u8,
    role: &'static Role,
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
/// `AT` requests can wait for a shared time ([ChorusMessage::At](crate::ChorusMessage::At));
/// [due](Self::due) hands them out. The default is none, for a device without a shared clock: it refuses them and has
/// no code for them.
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
    /// numbers. A jump to 0 is no missed one: there a requester starts, or starts again. `None` when the bus API
    /// declares no such sync point.
    pub fn missed_syncs(&self, point: usize) -> Option<Fixed<units::Sync, One, u16>> {
        self.table.sync_points.get(point)?;
        Some(Fixed::new(self.syncs[point].missed))
    }

    /// Take a message from the bus. The reply it returns, written into `out`, is a refusal or says that a request
    /// waits for its time; what runs now comes from [next_request](Self::next_request). `shared` is only asked for a
    /// [ChorusMessage::At](crate::ChorusMessage::At).
    ///
    /// Nothing happens for a message to a group the node isn't in, one to more nodes for a role this node lacks, and
    /// one that is no request. A message that doesn't decode never runs; it may be refused for what comes before the
    /// damage. A message in work is given up.
    ///
    /// Nothing happens either for a call or a write that leaves a lasting change ([Role::lasting]), is sent to this
    /// node alone and asks for no reply: its sender would never learn what became of it.
    pub fn receive<'b>(
        &mut self,
        received: &Received<'_>,
        shared: impl FnOnce() -> SharedTime,
        out: &'b mut [u8],
    ) -> Option<Answer<'b>> {
        self.take(received, true, shared, out)
    }

    /// As [receive](Self::receive), for a message from an anonymous address: its sender has no node id, so it can't be
    /// told anything, and no lasting change is taken from it. `received.from` is the address itself.
    pub fn receive_anonymous<'b>(
        &mut self,
        received: &Received<'_>,
        shared: impl FnOnce() -> SharedTime,
        out: &'b mut [u8],
    ) -> Option<Answer<'b>> {
        self.take(received, false, shared, out)
    }

    fn take<'b>(
        &mut self,
        received: &Received<'_>,
        has_id: bool,
        shared: impl FnOnce() -> SharedTime,
        out: &'b mut [u8],
    ) -> Option<Answer<'b>> {
        self.job.work = Work::None;
        let to = received.to;
        if let Destination::Group(group) = to {
            self.rank(group)?;
        }
        let mut rd = BufReader::new(received.message);
        // no reply is ever answered: two nodes would do so without end
        let (kind, seq) = wire::request_head(&mut rd).ok()??;
        self.job.from = received.from;
        self.job.priority = received.priority;
        self.job.seq = seq;
        let started = if kind == kind::AT {
            self.hold(to, has_id, &mut rd, shared)
        } else {
            self.start(to, has_id && seq != 0, kind, &mut rd)
        };
        match started {
            Ok(Work::None) => self.answer(|out, seq| wire::value(out, seq, &[]), out),
            Ok(work) => {
                self.job.work = work;
                None
            }
            Err(Stop::Ignore) => None,
            Err(Stop::Refuse(why)) => self.refuse(why, out),
            Err(Stop::Request(err_seq, kind)) => {
                let kind = &[kind.discriminant()];
                let error = ErrorBytes { err_seq, kind };
                self.answer(|out, seq| wire::request_failed(out, seq, error), out)
            }
        }
    }

    /// Keeps what the request inside an `At` makes the node run until its time. It is looked up now, so that the
    /// requester learns at once of a request that can't run.
    fn hold(
        &mut self,
        to: Destination,
        has_id: bool,
        rd: &mut BufReader<'_>,
        shared: impl FnOnce() -> SharedTime,
    ) -> Result<Work, Stop> {
        let t = UnixMicros::from_raw(rd.read_u64()?);
        let RefBox::Buf { buf: mut inner } = rd.read::<RefBox<'_, crate::ChorusMessage<'_>>>()?
        else {
            return Err(Stop::Ignore);
        };
        let (kind, seq) = match wire::request_head(&mut inner)? {
            Some((kind, seq)) if kind != kind::AT => (kind, seq),
            _ => return Err(Stop::Refuse(Refusal::NotTimed)),
        };
        let outer = core::mem::replace(&mut self.job.seq, seq);
        // either reply tells its sender what became of it
        let replies = has_id && (outer != 0 || seq != 0);
        let work = self.start(to, replies, kind, &mut inner);
        if outer != 0 {
            self.job.seq = outer;
        }
        let work = work?;
        if AT == 0 {
            return Err(Stop::Refuse(Refusal::AtQueueFull));
        }
        if !matches!(shared(), SharedTime::Locked(_)) {
            return Err(Stop::Refuse(Refusal::ClockNotLocked));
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
        let mut connection = connection(self.job.from);
        if to == Destination::Node {
            connection.0 |= TO_NODE;
        }
        match self.held.put(message, t, connection, waiting) {
            Ok(_) => {
                // its own seq is for when it ran
                self.job.seq = outer;
                Ok(Work::None)
            }
            Err(PutError::Full) => Err(Stop::Refuse(Refusal::AtQueueFull)),
            Err(PutError::TooLong) => Err(TOO_LONG),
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
                    let answer = self.refuse(Refusal::ClockNotLocked, out);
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

    /// Forget every request that waits for its time, with no answer: the node leaves the bus.
    pub fn clear(&mut self) {
        self.held.clear();
    }

    /// Forget the requests to this node alone that wait for their time, with no answer: the node loses its id or takes
    /// another one. Those to its groups and to all don't depend on the id, and still run.
    pub fn forget_own(&mut self) {
        self.held.forget_if(|on| on.0 & TO_NODE != 0);
    }

    /// Take out one request that waits for its time and that `gone` names by its bytes, those the server would get, and
    /// say who waits for its answer: the caller gives it. A sync point goes when `gone` names one of its commits, also
    /// the rest of one that has begun. `None` once none is left.
    pub fn forget_if(&mut self, gone: impl Fn(&[u8]) -> bool) -> Option<(ConnectionId, Waiting)> {
        let table = self.table;
        let names_commit = |point: u8, from: u8| {
            let commits = table.sync_points.get(usize::from(point));
            let commits = commits.and_then(|commits| commits.get(usize::from(from)..));
            commits.unwrap_or_default().iter().any(|path| {
                let mut buf = [0; BYTES];
                // `new` checked that it fits
                write_request(&mut buf, 0, Priority::LOWEST, path, PlainKind::Commit)
                    .is_ok_and(&gone)
            })
        };
        if let Work::Sync(point, next) = self.job.work
            && next > 0
            && names_commit(point, next)
        {
            let Job { from, priority, .. } = self.job;
            let seq = core::mem::take(&mut self.job.seq);
            self.job.work = Work::None;
            return Some((self::connection(from), Waiting { seq, priority }));
        }
        if AT == 0 {
            return None;
        }
        let (mut connection, waiting) = self.held.forget_where(|message| match message {
            [point] => names_commit(*point, 0),
            request => gone(request),
        })?;
        connection.0 &= !TO_NODE;
        Some((connection, waiting))
    }

    /// What the request of `kind` whose fields `rd` holds makes the node run, its request in the buffer. `replies`: its
    /// sender has a node id and waits for a reply.
    fn start(
        &mut self,
        to: Destination,
        replies: bool,
        kind: u8,
        rd: &mut BufReader<'_>,
    ) -> Result<Work, Stop> {
        if kind == kind::SYNC {
            let point = rd.read_unib32()?;
            let n = rd.read_u8()?;
            return self.sync(to, point as usize, n);
        }
        let mut path = [const { ResourceIndex::new(UNib32(0)) }; DEPTH_MAX];
        let item = find(self.table, to, rd, &mut path)?;
        if !replies
            && to == Destination::Node
            && kind != kind::READ
            && item.role.is_lasting(item.inside)
        {
            return Err(Stop::Ignore);
        }
        let data = rd.read_raw_slice(rd.bytes_left())?;
        let kind = match kind {
            kind::CALL => PlainKind::Call(data),
            kind::READ => PlainKind::Read,
            kind::WRITE => PlainKind::Write(data),
            kind::WRITE_EACH => PlainKind::Write(self.own_value(to, &item, data)?),
            _ => return Err(Stop::Refuse(Refusal::KindNotSupported)),
        };
        let Job { seq, priority, .. } = self.job;
        match write_request(&mut self.request, seq, priority, item.path, kind) {
            Ok(request) => Ok(Work::Request(request.len())),
            Err(_) => Err(TOO_LONG),
        }
    }

    /// This node's value among those of a `WriteEach` for `item`.
    fn own_value<'v>(
        &self,
        to: Destination,
        item: &Item<'_>,
        values: &'v [u8],
    ) -> Result<&'v [u8], Stop> {
        let each = item.role.each.iter().find(|each| each.path == item.inside);
        let size = each.map_or(0, |each| usize::from(each.size));
        if size == 0 {
            return Err(Stop::Refuse(Refusal::KindNotSupported));
        }
        let rank = match to {
            Destination::Node => None,
            Destination::Group(group) => self.rank(group),
            Destination::All => self.rank_of(Member::ROLE | item.number),
        };
        let start = usize::from(rank.ok_or(Stop::Refuse(Refusal::NoSlot))?) * size;
        let value = values.get(start..start + size);
        value.ok_or(Stop::Refuse(Refusal::NoSlot))
    }

    fn sync(&mut self, to: Destination, point: usize, n: u8) -> Result<Work, Stop> {
        let Some(commits) = self.table.sync_points.get(point) else {
            return Err(Stop::Refuse(Refusal::UnknownSyncPoint));
        };
        if commits.is_empty() {
            return Err(not_here(to));
        }
        // `new` checked that every sync point has one
        if let Some(sync) = self.syncs.get_mut(point) {
            sync.applied(self.job.from, n);
        }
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
        let (seq, reply) = read_reply(event).ok()?;
        if self.job.work != Work::None && !matches!(reply, Reply::Failed(_)) {
            return None;
        }
        let len = translate_reply(seq, reply, out)?;
        self.job.seq = 0;
        Some(self.to_requester(out.get(..len)?))
    }

    fn refuse<'b>(&self, why: Refusal, out: &'b mut [u8]) -> Option<Answer<'b>> {
        self.answer(|out, seq| wire::refused(out, seq, why), out)
    }

    /// The reply `write` writes, `None` when nobody waits for one or it doesn't fit.
    fn answer<'b>(
        &self,
        write: impl FnOnce(&mut [u8], u32) -> Result<usize, shrink_wrap::Error>,
        out: &'b mut [u8],
    ) -> Option<Answer<'b>> {
        if self.job.seq == 0 {
            return None;
        }
        let len = write(out, self.job.seq).ok()?;
        Some(self.to_requester(out.get(..len)?))
    }

    fn to_requester<'b>(&self, message: &'b [u8]) -> Answer<'b> {
        Answer {
            to: self.job.from,
            priority: self.job.priority,
            message,
        }
    }
}

/// The reply for the bus that says what the server's `event` does, written into `out`. `None` when the event is no
/// reply, or nobody waits for it. One that doesn't fit `out` becomes the error a link answers with then.
///
/// For the events of handlers that answer later: their route names the connection, [requester] the node to send it to.
pub fn translate<'b>(event: &[u8], out: &'b mut [u8]) -> Option<&'b [u8]> {
    let (seq, reply) = read_reply(event).ok()?;
    let len = translate_reply(seq, reply, out)?;
    out.get(..len)
}

fn translate_reply(seq: u32, reply: Reply<'_>, out: &mut [u8]) -> Option<usize> {
    if seq == 0 {
        return None;
    }
    let written = match reply {
        Reply::Ran(data) => wire::value(out, seq, data),
        Reply::Failed(error) => wire::request_failed(out, seq, error),
        Reply::Other => return None,
    };
    if let Ok(len) = written {
        return Some(len);
    }
    let over_limit = ErrorBytes {
        err_seq: err_seq::REPLY_OVER_LIMIT,
        kind: &[ErrorKindDiscriminants::ResponseSerFailed.discriminant()],
    };
    wire::request_failed(out, seq, over_limit).ok()
}

/// The item the [ChorusTarget](crate::ChorusTarget) at `rd` names, found in the node's API; its path is put together
/// in `path`.
fn find<'p>(
    table: &'static Table,
    to: Destination,
    rd: &mut BufReader<'_>,
    path: &'p mut [ResourceIndex; DEPTH_MAX],
) -> Result<Item<'p>, Stop> {
    let form = rd.read_nib_value()?;
    let gid = match form {
        target::ITEM | target::PATH => GlobalTypeId::new(rd.read_unib32()?),
        target::GROUP_ITEM | target::GROUP_PATH => {
            let group = match to {
                Destination::Group(group) => table.groups.get(usize::from(group.0)),
                Destination::Node | Destination::All => None,
            };
            let group = group.ok_or(Stop::Refuse(Refusal::TargetNotSupported))?;
            group.gid
        }
        _ => return Err(Stop::Refuse(Refusal::TargetNotSupported)),
    };
    let inside = match form {
        target::GROUP_PATH | target::PATH => rd.read_rev_len()?,
        _ => 1,
    };
    let number = role_of(table, gid).ok_or_else(|| not_here(to))?;
    let role = table.roles.get(usize::from(number));
    let role = role.ok_or_else(|| not_here(to))?;
    let base = role.base;
    let len = base.len().saturating_add(inside);
    let path = path.get_mut(..len).ok_or(TOO_DEEP)?;
    for (at, id) in path.iter_mut().enumerate() {
        *id = match base.get(at) {
            Some(id) => *id,
            None => ResourceIndex::new(UNib32(rd.read_unib32()?)),
        };
    }
    Ok(Item {
        number,
        role,
        inside: &path[base.len()..],
        path,
    })
}

/// The answer to a request for a role the node lacks: its own requester learns it, a multicast is for others.
fn not_here(to: Destination) -> Stop {
    match to {
        Destination::Node => Stop::Refuse(Refusal::TraitNotHere),
        Destination::Group(_) | Destination::All => Stop::Ignore,
    }
}

/// The request doesn't fit the node's buffer.
const TOO_LONG: Stop = Stop::Request(
    err_seq::BUS_TOO_LONG,
    ErrorKindDiscriminants::OperationNotSupported,
);

/// The path has more levels than the dispatcher takes.
const TOO_DEEP: Stop = Stop::Request(
    err_seq::REQUEST_PATH_TOO_DEEP,
    ErrorKindDiscriminants::BadPath,
);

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
