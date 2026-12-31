//! What a task asks of other nodes (CLT-130): the scope a generated client carries, the request it makes, and the
//! answers.

use core::convert::Infallible;
use core::fmt;
use core::future::poll_fn;
use core::marker::PhantomData;
use core::task::Poll;

use embassy_futures::select::{Either, select};
use wire_weaver::Priority;
use wire_weaver::shrink_wrap::{
    self, BufWriter, DeserializeShrinkWrap, ElementSize, SerializeShrinkWrap,
};
use wire_weaver::ww_version::WireVersion;
use ww_chorus::caller::{
    Answer, BeginError, CallId, CallKind, CallOptions, CallTo, REQUEST_HEAD_LEN, Request, Role,
};
use ww_chorus::ww_chorus_api::{GroupId, NodeId};
use ww_client_server::ResourceIndex;
use ww_client_server::max_len::{RequestPath, longest};
use ww_client_server::request::{RequestForm, RequestInfo};
use ww_client_server::util::ErrorBytes;
use ww_client_server::ww_si::Millis;

use super::BusLine;
use crate::client::{CallError, Returned, decode, failed};
use crate::fmt::warn;
use crate::server::Clock;

/// How long [BusRequest::send] waits until the loop sent the message.
const SEND_WITHIN: Millis<u32> = Millis::new(100);

/// Why a request was not sent.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[cfg_attr(feature = "defmt", derive(defmt::Format))]
pub enum AskError {
    /// No loop ran the bus with this caller in the time given.
    NoLoop,
    /// The time was over before it was sent: another task's request was under way, or this node has no id yet.
    NotSent,
    /// More tasks wait for the caller than it has room for.
    NoFreeSlot,
    /// The request is longer than the caller's `REQUEST_LEN`, or can't be written.
    TooLong,
    /// There are more values than the group has members.
    TooManyValues,
    /// The bus API has more sync points than are numbered.
    SyncPoint,
    /// The bus has no address for these nodes, or the server's buffer is shorter than the request.
    Unsendable,
}

impl fmt::Display for AskError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::NoLoop => "no loop runs the bus",
            Self::NotSent => "the time was over before the request was sent",
            Self::NoFreeSlot => "too many tasks wait to ask",
            Self::TooLong => "the request is longer than its place",
            Self::TooManyValues => "there are more values than members",
            Self::SyncPoint => "too many sync points",
            Self::Unsendable => "no address for the nodes, or no room for the request",
        })
    }
}

impl core::error::Error for AskError {}

impl From<BeginError> for AskError {
    fn from(error: BeginError) -> Self {
        match error {
            BeginError::NoLoop => Self::NoLoop,
            BeginError::Busy => Self::NotSent,
            BeginError::SyncPoint => Self::SyncPoint,
            BeginError::Unwritable(e) => {
                warn!("a request that can't be written: {:?}", e);
                Self::TooLong
            }
        }
    }
}

/// Why a node gave no value.
#[derive(Debug)]
pub enum NodeError<E, D> {
    /// It ran the request, which failed.
    Failed(CallError<'static, E, D>),
    /// It did not run it, for a reason only a bus has: the discriminant of a `ww_chorus::ChorusError`.
    Refused(u8),
    /// Its answer, a value or an error, has this many bytes, more than the caller's `ANSWER_LEN`.
    TooLong(u16),
    /// It was built for another line of the bus API, or a revision without the item.
    Incompatible(WireVersion),
    /// It answered, but not which bus API it was built for, so the value can't be trusted: the board has no discovery
    /// (`with_discovery`), or the messages were lost.
    VersionUnknown,
    /// It served the role before and answered nothing this time.
    Missing,
}

/// The answer of one node.
pub type NodeResult<T, E, D> = Result<T, NodeError<E, D>>;

/// A node and what it answered.
type OfNode<T, E, D> = (NodeId, NodeResult<T, E, D>);

/// The answers to one request, of `N` nodes at most.
#[derive(Debug)]
pub struct Collected<T, E, D, const N: usize> {
    answers: [Option<OfNode<T, E, D>>; N],
    /// Answers there was no place for.
    overflow: u16,
    /// Members of the group that no answer is known of.
    unknown: u8,
}

impl<T, E, D, const N: usize> Collected<T, E, D, N> {
    /// Every answer, with the nodes that answered before and not this time.
    pub fn answers(&self) -> impl Iterator<Item = (NodeId, &NodeResult<T, E, D>)> {
        self.answers
            .iter()
            .flatten()
            .map(|(node, result)| (*node, result))
    }

    /// The values of the nodes that gave one.
    pub fn values(&self) -> impl Iterator<Item = (NodeId, &T)> {
        self.answers()
            .filter_map(|(node, result)| Some((node, result.as_ref().ok()?)))
    }

    /// The nodes that gave none, and why.
    pub fn failures(&self) -> impl Iterator<Item = (NodeId, &NodeError<E, D>)> {
        self.answers()
            .filter_map(|(node, result)| Some((node, result.as_ref().err()?)))
    }

    /// The nodes known to serve the role that answered nothing.
    pub fn missing(&self) -> impl Iterator<Item = NodeId> {
        self.failures()
            .filter(|(_, error)| matches!(error, NodeError::Missing))
            .map(|(node, _)| node)
    }

    /// The answer of `node`.
    pub fn get(&self, node: NodeId) -> Option<&NodeResult<T, E, D>> {
        self.answers()
            .find_map(|(from, result)| (from == node).then_some(result))
    }

    /// How many members of the group no answer is known of: which ones they are was never learned.
    pub fn unknown(&self) -> u8 {
        self.unknown
    }

    /// How many answers came that there was no place for, in `N` or in the caller.
    pub fn overflow(&self) -> u16 {
        self.overflow
    }

    /// Whether at least one node answered, and each one, known or expected, with a value.
    pub fn is_all_ok(&self) -> bool {
        self.overflow == 0
            && self.unknown == 0
            && self.answers.iter().any(Option::is_some)
            && self.failures().next().is_none()
    }
}

/// What a request carries: a value as it is, or [one for each member](EachOf).
pub trait Arguments {
    /// How many nodes it has a value for, `None`: any number.
    fn members(&self) -> Option<usize>;

    /// Writes it at the end of the message.
    ///
    /// # Errors
    ///
    /// When there is no room, or a value can't be written.
    fn write(&self, wr: &mut BufWriter<'_>) -> Result<(), shrink_wrap::Error>;
}

impl<T: SerializeShrinkWrap> Arguments for T {
    fn members(&self) -> Option<usize> {
        None
    }

    fn write(&self, wr: &mut BufWriter<'_>) -> Result<(), shrink_wrap::Error> {
        self.ser_shrink_wrap(wr)
    }
}

/// A value for each member, in rank order.
#[derive(Clone, Copy, Debug)]
pub struct EachOf<'i, T>(&'i [T]);

impl<T: SerializeShrinkWrap> Arguments for EachOf<'_, T> {
    fn members(&self) -> Option<usize> {
        Some(self.0.len())
    }

    fn write(&self, wr: &mut BufWriter<'_>) -> Result<(), shrink_wrap::Error> {
        for value in self.0 {
            wr.write(value)?;
            wr.align_byte();
        }
        Ok(())
    }
}

/// The bytes a caller needs for requests and answers. The generated client takes the longest of its bus API.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct RequestLens {
    /// Of a request, `None` when one has no longest length.
    pub request: Option<usize>,
    /// Of an answer, `None` when one has no longest length.
    pub answer: Option<usize>,
}

impl RequestLens {
    /// Of the request `R`, with a value for each of `members` nodes when it is a write.
    pub const fn of<R: RequestInfo>(members: usize) -> Self {
        let value = shrink_wrap::MaxSize::buffer_len_of(R::Args::<'static>::MAX_SIZE);
        let more = match (R::FORM, value) {
            // only values of a fixed size can go to each member
            (RequestForm::Write, Some(len))
                if members > 1
                    && matches!(R::Args::<'static>::ELEMENT_SIZE, ElementSize::Sized { .. }) =>
            {
                len * (members - 1)
            }
            _ => 0,
        };
        Self {
            request: match R::REQUEST_MAX_LEN {
                Some(len) => Some(len + REQUEST_HEAD_LEN + more),
                None => None,
            },
            answer: R::ANSWER_SLOT_LEN,
        }
    }

    /// The longest of all `sets`, `None` when one has no longest length.
    pub const fn all(sets: &[Self]) -> Self {
        // a sync has two numbers and a counter
        let mut all = Self {
            request: Some(REQUEST_HEAD_LEN),
            answer: Some(1),
        };
        let mut i = 0;
        while i < sets.len() {
            all.request = longest(all.request, sets[i].request);
            all.answer = longest(all.answer, sets[i].answer);
            i += 1;
        }
        all
    }
}

/// Whom the requests of a generated client go to.
pub struct BusScope<'p, C> {
    line: &'p dyn BusLine,
    clock: &'p C,
    to: CallTo,
    wire: WireVersion,
}

impl<C> Copy for BusScope<'_, C> {}

impl<C> Clone for BusScope<'_, C> {
    fn clone(&self) -> Self {
        *self
    }
}

impl<'p, C> BusScope<'p, C> {
    pub(super) fn new(line: &'p dyn BusLine, clock: &'p C, to: CallTo, wire: WireVersion) -> Self {
        Self {
            line,
            clock,
            to,
            wire,
        }
    }

    /// The same requests to other nodes.
    #[doc(hidden)]
    pub fn to(self, to: CallTo) -> Self {
        Self { to, ..self }
    }

    /// A sync of the point `point`, to every node; those of `roles` have something staged for it, a bit for each.
    #[doc(hidden)]
    pub fn sync(self, point: u32, roles: u16) -> BusSync<'p, C> {
        self.request(What::Sync(point, roles), None, ())
    }

    /// The call `R` of the method at `path`, which exists since the revision `since`.
    #[doc(hidden)]
    pub fn call<'i, R: RequestInfo, const LEN: usize>(
        self,
        role: Role,
        path: [ResourceIndex; LEN],
        since: Option<WireVersion>,
        args: R::Args<'i>,
    ) -> BusCall<'p, 'i, C, R, LEN> {
        self.request(What::Item(CallKind::Call, role, path), since, args)
    }

    /// The property at `path`, read with `R` and written with `W`, each [NoRequest] when it can't be.
    #[doc(hidden)]
    pub fn property<R, W, const LEN: usize>(
        self,
        role: Role,
        path: [ResourceIndex; LEN],
        since: Option<WireVersion>,
    ) -> BusProperty<'p, C, R, W, LEN> {
        BusProperty {
            scope: self,
            role,
            path,
            since,
            requests: PhantomData,
        }
    }

    fn request<R, A, const LEN: usize>(
        self,
        what: What<LEN>,
        since: Option<WireVersion>,
        args: A,
    ) -> BusRequest<'p, C, R, A, LEN> {
        BusRequest {
            scope: self,
            what,
            needs: since.unwrap_or(WireVersion::new(self.wire.line.0, 0)),
            args,
            priority: Priority::NORMAL,
            request: PhantomData,
        }
    }
}

/// A call of a method.
pub type BusCall<'p, 'i, C, R, const LEN: usize> =
    BusRequest<'p, C, R, <R as RequestInfo>::Args<'i>, LEN>;

/// A sync of a sync point. The nodes that serve an item staged for it answer, also when no value waits.
pub type BusSync<'p, C> = BusRequest<'p, C, SyncRequest, (), 0>;

/// The request of a [BusSync].
#[derive(Clone, Copy, Debug)]
pub enum SyncRequest {}

impl RequestInfo for SyncRequest {
    const RESOURCE: &'static str = "sync";
    const FORM: RequestForm = RequestForm::Commit;
    const PATH: RequestPath<'static> = RequestPath::Absolute(&[]);
    type Args<'i> = ();
    type Output<'i> = ();
    type Error<'i> = Infallible;
    type Detail = Infallible;
}

/// A `group!` of the bus API, generated.
pub trait BusGroup {
    /// The requests of the role its members serve.
    type Role<'p, C: 'p>;

    /// How many members it has.
    const MEMBERS: u8;

    /// Its number on the bus, for a node that joins it too.
    fn id(&self) -> GroupId;

    /// The requests of the role to the nodes of `scope`.
    #[doc(hidden)]
    fn role<'p, C: 'p>(scope: BusScope<'p, C>) -> Self::Role<'p, C>;
}

/// In place of a request that a property doesn't have.
#[derive(Clone, Copy, Debug)]
pub enum NoRequest {}

/// A property of some nodes.
#[must_use = "nothing is sent before a request of it is awaited"]
pub struct BusProperty<'p, C, R, W, const LEN: usize> {
    scope: BusScope<'p, C>,
    role: Role,
    path: [ResourceIndex; LEN],
    since: Option<WireVersion>,
    requests: PhantomData<fn() -> (R, W)>,
}

impl<'p, C, R: RequestInfo, W, const LEN: usize> BusProperty<'p, C, R, W, LEN> {
    /// A read.
    pub fn read(self) -> BusRequest<'p, C, R, (), LEN> {
        let what = What::Item(CallKind::Read, self.role, self.path);
        self.scope.request(what, self.since, ())
    }

    /// An update of this node's own property, to whoever listens, whichever nodes the scope names. The node must serve
    /// the role.
    pub fn publish<'i>(
        self,
        value: R::Output<'i>,
    ) -> BusRequest<'p, C, NoRequest, R::Output<'i>, LEN> {
        self.scope
            .request(What::Publish(self.role, self.path), self.since, value)
    }
}

impl<'p, C, R, W: RequestInfo, const LEN: usize> BusProperty<'p, C, R, W, LEN> {
    /// A write of `value` to every node reached.
    pub fn write<'i>(self, value: W::Args<'i>) -> BusRequest<'p, C, W, W::Args<'i>, LEN> {
        let what = What::Item(CallKind::Write, self.role, self.path);
        self.scope.request(what, self.since, value)
    }

    /// A write of a value to each node, all in one message: the first one to the node with rank 0. To all nodes the
    /// rank is the node's among those that serve the role. A node whose rank has no value refuses, as does one asked
    /// alone, which has no rank.
    pub fn write_each<'i>(
        self,
        values: &'i [W::Args<'i>],
    ) -> BusRequest<'p, C, W, EachOf<'i, W::Args<'i>>, LEN> {
        const {
            assert!(
                matches!(W::Args::<'static>::ELEMENT_SIZE, ElementSize::Sized { .. }),
                "a node finds its value by the size of one: the type needs a fixed size"
            );
        }
        let what = What::Item(CallKind::WriteEach, self.role, self.path);
        self.scope.request(what, self.since, EachOf(values))
    }
}

#[derive(Clone, Copy)]
enum What<const LEN: usize> {
    Item(CallKind, Role, [ResourceIndex; LEN]),
    Sync(u32, u16),
    Publish(Role, [ResourceIndex; LEN]),
}

/// A request to some nodes: sent without waiting, or with the answers collected.
#[must_use = "nothing is sent before `send` or `collect` is awaited"]
pub struct BusRequest<'p, C, R, A, const LEN: usize> {
    scope: BusScope<'p, C>,
    what: What<LEN>,
    needs: WireVersion,
    args: A,
    priority: Priority,
    request: PhantomData<fn() -> R>,
}

/// A request that was written and not ended. Dropped with the future that asks, it makes way for the next one.
struct Asked<'p> {
    line: &'p dyn BusLine,
    id: CallId,
}

impl Drop for Asked<'_> {
    fn drop(&mut self) {
        self.line.with(&mut |table| table.end(self.id));
        self.line.wakers().0.loop_and_parked.wake_parked();
    }
}

/// Why a request was not sent in its time.
fn not_sent(line: &dyn BusLine) -> AskError {
    let mut has_loop = false;
    line.with(&mut |table| has_loop = table.has_loop());
    if has_loop {
        AskError::NotSent
    } else {
        AskError::NoLoop
    }
}

impl<'p, C: Clock, R, A: Arguments, const LEN: usize> BusRequest<'p, C, R, A, LEN> {
    /// Sends it at `priority`; the nodes answer at the same one. The default is `Priority::NORMAL`.
    pub fn priority(self, priority: Priority) -> Self {
        Self { priority, ..self }
    }

    /// Sends it and asks for no answer. Done when the loop took it to send.
    ///
    /// # Errors
    ///
    /// See [AskError]; the nodes got nothing then.
    pub async fn send(self) -> Result<(), AskError> {
        self.ask(false, SEND_WITHIN).await?;
        Ok(())
    }

    /// Starts it, and waits until it was sent, or, when it `answers`, until no more answers are waited for.
    async fn ask(&self, answers: bool, within: Millis<u32>) -> Result<Asked<'p>, AskError> {
        let line = self.scope.line;
        if let (Some(values), CallTo::Group { members, .. }) = (self.args.members(), self.scope.to)
            && values > usize::from(members)
        {
            return Err(AskError::TooManyValues);
        }
        let options = CallOptions {
            to: match self.what {
                What::Item(..) => self.scope.to,
                What::Sync(..) | What::Publish(..) => CallTo::All,
            },
            priority: self.priority,
            answers,
            needs: self.needs,
        };
        let clock = self.scope.clock;
        let at = clock.now() + within.into();
        let begun = poll_fn(|cx| {
            let waits = |begun| matches!(begun, Err(BeginError::Busy | BeginError::NoLoop));
            let mut begun = self.begin(&options);
            // at boot the loop may start after the task
            if waits(begun) {
                if !line.wakers().0.loop_and_parked.park(cx) {
                    return Poll::Ready(Err(AskError::NoFreeSlot));
                }
                // it may have ended before the waker was in its place
                begun = self.begin(&options);
            }
            if waits(begun) {
                Poll::Pending
            } else {
                Poll::Ready(begun.map_err(AskError::from))
            }
        });
        let id = match select(begun, clock.wait_until(at)).await {
            Either::First(id) => id?,
            Either::Second(()) => return Err(not_sent(line)),
        };
        let asked = Asked { line, id };
        line.wakers().0.loop_and_parked.driver.wake();
        let done = poll_fn(|cx| {
            line.wakers().0.asking.set(cx);
            let mut is_done = false;
            line.with(&mut |table| {
                is_done = table.is_unsendable(id)
                    || if answers {
                        table.is_complete(id)
                    } else {
                        table.is_sent(id) || !table.has_loop()
                    };
            });
            if is_done {
                Poll::Ready(())
            } else {
                Poll::Pending
            }
        });
        select(done, clock.wait_until(at)).await;
        let (mut is_sent, mut is_unsendable) = (false, false);
        line.with(&mut |table| {
            (is_sent, is_unsendable) = (table.is_sent(id), table.is_unsendable(id));
        });
        if is_sent {
            Ok(asked)
        } else if is_unsendable {
            Err(AskError::Unsendable)
        } else {
            Err(not_sent(line))
        }
    }

    fn begin(&self, options: &CallOptions) -> Result<CallId, BeginError> {
        let request = match &self.what {
            What::Item(kind, role, path) => Request::Item {
                kind: *kind,
                role: *role,
                path,
            },
            What::Sync(point, roles) => Request::Sync {
                point: *point,
                roles: *roles,
            },
            What::Publish(role, path) => Request::Publish { role: *role, path },
        };
        let mut begun = Err(BeginError::NoLoop);
        self.scope.line.with(&mut |table| {
            begun = table.begin(&request, options, &mut |wr| self.args.write(wr));
        });
        begun
    }
}

impl<C, R, A, T, E, D, const LEN: usize> BusRequest<'_, C, R, A, LEN>
where
    C: Clock,
    R: for<'i> RequestInfo<Output<'i> = T, Error<'i> = E, Detail = D>,
    A: Arguments,
    T: for<'i> DeserializeShrinkWrap<'i>,
    E: for<'i> DeserializeShrinkWrap<'i>,
    D: SerializeShrinkWrap + for<'i> DeserializeShrinkWrap<'i>,
{
    /// Sends it and collects the answers of `N` nodes at most: until every member of the group, the one node or every
    /// node known to serve the role answered, `within` this time at most. The first request to all waits the whole
    /// time, as no node is known.
    ///
    /// The first request a node answers also reads its info, which comes up to 66 ms later: nodes spread these over
    /// time. With a shorter `within` its answer is [NodeError::VersionUnknown]; the info still counts when it comes.
    ///
    /// The future can be dropped at any time; the nodes may have run the request then.
    ///
    /// # Errors
    ///
    /// See [AskError]; the nodes got nothing then. What each node said is in [Collected].
    pub async fn collect<const N: usize>(
        self,
        within: Millis<u32>,
    ) -> Result<Collected<T, E, D, N>, AskError> {
        let asked = self.ask(true, within).await?;
        let mut collected = Collected {
            answers: [const { None }; N],
            overflow: 0,
            unknown: 0,
        };
        let expected = match self.scope.to {
            CallTo::All => 0,
            CallTo::Group { members, .. } => members,
            CallTo::Node(_) => 1,
        };
        asked
            .line
            .with(&mut |table| collected.overflow = table.overflow());
        // each in its own critical section: decoding takes its time
        let (mut index, mut place) = (0, 0);
        loop {
            let mut next = None;
            asked.line.with(&mut |table| {
                let answer = table.answer(asked.id, index);
                next = answer.map(|(next, node, answer)| {
                    (next, node, node_result(answer, R::VALUE_IS_RESULT))
                });
            });
            let Some((next, node, result)) = next else {
                break;
            };
            index = next;
            if let Some(answer) = collected.answers.get_mut(place) {
                *answer = Some((node, result));
            } else {
                collected.overflow = collected.overflow.saturating_add(1);
            }
            place += 1;
        }
        let known = u8::try_from(place).unwrap_or(u8::MAX);
        collected.unknown = expected.saturating_sub(known);
        Ok(collected)
    }
}

/// Decodes the answer of a node. `is_result`: the value is a whole `Result`.
fn node_result<T, E, D>(answer: Answer<'_>, is_result: bool) -> NodeResult<T, E, D>
where
    T: for<'i> DeserializeShrinkWrap<'i>,
    E: for<'i> DeserializeShrinkWrap<'i>,
    D: SerializeShrinkWrap + for<'i> DeserializeShrinkWrap<'i>,
{
    let returned = match answer {
        Answer::Value(value) => Returned::Value(value),
        Answer::Failed { err_seq, kind } => {
            failed(&ErrorBytes { err_seq, kind }).map_err(|e| NodeError::Failed(e.into()))?
        }
        Answer::Refused(why) => return Err(NodeError::Refused(why)),
        Answer::TooLong(len) => return Err(NodeError::TooLong(len)),
        Answer::Incompatible(wire) => return Err(NodeError::Incompatible(wire)),
        Answer::VersionUnknown => return Err(NodeError::VersionUnknown),
        Answer::Missing => return Err(NodeError::Missing),
    };
    decode(returned, is_result).map_err(|e: CallError<'_, E, D>| NodeError::Failed(e.into_static()))
}
