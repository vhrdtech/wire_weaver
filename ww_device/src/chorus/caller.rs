//! A node that asks the others (CLT-130), given to a server with `with_caller`.
//!
//! [BusCaller] is a `static`: tasks ask through the client that `client = "embedded_bus"` generates over it, the
//! server's loop sends and receives. [Published] is another one, for an item that other nodes publish.
//!
//! The files below: `request.rs` has what a task writes and awaits, `published.rs` what other nodes publish. What is
//! known of the nodes and which answers count is [ww_chorus::caller]'s.

use core::cell::RefCell;
use core::future::{Future, poll_fn};
use core::task::Poll;

use critical_section::Mutex;
use embassy_futures::select::select;
use wire_weaver::shrink_wrap::UNib32;
use wire_weaver::ww_version::WireVersion;
use ww_chorus::caller::{self, CallStore, CallTable};
pub use ww_chorus::caller::{CallTo, ROLES_MAX, Role, SYNC_POINTS_MAX};
pub use ww_chorus::ww_chorus_api::{GroupId, NodeId};

use super::{BusMedium, BusNext, BusReply, BusRequests, Member, NodeKey, sealed};
use crate::client::{WakerCell, Wakers};
use crate::server::EmbassyClock;
use crate::time::Instant;
use crate::timed::Unanswered;
use crate::transport::Addressed;

mod published;
mod request;

pub use published::{BusItem, Listener, Published};
pub use request::{
    Arguments, AskError, BusCall, BusGroup, BusProperty, BusRequest, BusScope, BusSync, Collected,
    EachOf, NoRequest, NodeError, NodeResult, RequestLens, SyncRequest,
};

/// What a node needs to ask others, a `static` of the firmware: the request under way, `ANSWER_LEN` bytes for the
/// answer of each of `NODES` nodes, and what is known of these. The generated `robot::ANSWER_LEN` and
/// `robot::REQUEST_LEN` are the lengths of the bus API.
///
/// One request is under way at a time; tasks that ask meanwhile wait. `C` is the clock of the waits, the same one as
/// the loop's. The memory is all zero at the start.
pub struct BusCaller<
    const NODES: usize,
    const ANSWER_LEN: usize,
    const REQUEST_LEN: usize,
    C = EmbassyClock,
> {
    store: Mutex<RefCell<CallStore<NODES, ANSWER_LEN, REQUEST_LEN>>>,
    wakers: LineWakers,
    clock: C,
}

/// Who waits for what of a caller.
pub(super) struct LineWakers {
    /// `driver`: the loop, for a request to send. The parked ones wait for the request under way to end.
    pub(super) loop_and_parked: Wakers,
    /// The task whose request is under way.
    pub(super) asking: WakerCell,
}

/// A [BusCaller] whatever its sizes and clock.
pub trait BusLine: sealed::Sealed + Sync {
    #[doc(hidden)]
    fn with(&self, f: &mut dyn FnMut(&mut CallTable<'_>));

    #[doc(hidden)]
    fn wakers(&self) -> LineWakersRef<'_>;
}

/// Who waits for what of a [BusLine].
#[doc(hidden)]
#[derive(Clone, Copy)]
pub struct LineWakersRef<'p>(pub(super) &'p LineWakers);

impl<const NODES: usize, const ANSWER_LEN: usize, const REQUEST_LEN: usize>
    BusCaller<NODES, ANSWER_LEN, REQUEST_LEN>
{
    /// A caller that knows no node yet, with the time of embassy.
    #[expect(
        clippy::new_without_default,
        reason = "a static is made by a const fn, which a `Default` can't be"
    )]
    pub const fn new() -> Self {
        Self::with_clock(EmbassyClock)
    }
}

impl<const NODES: usize, const ANSWER_LEN: usize, const REQUEST_LEN: usize, C>
    BusCaller<NODES, ANSWER_LEN, REQUEST_LEN, C>
{
    /// A caller that knows no node yet, with the time of `clock`.
    pub const fn with_clock(clock: C) -> Self {
        Self {
            store: Mutex::new(RefCell::new(CallStore::new())),
            wakers: LineWakers {
                loop_and_parked: Wakers::new(),
                asking: WakerCell::new(),
            },
            clock,
        }
    }

    /// Requests to `to` for the item of a role; the generated client calls it. `wire` is the bus API's version.
    #[doc(hidden)]
    pub fn scope(&self, to: CallTo, wire: WireVersion) -> BusScope<'_, C>
    where
        C: Sync,
    {
        BusScope::new(self, &self.clock, to, wire)
    }

    /// Forgets a node that was taken off the bus: requests to all don't wait for it any more.
    pub fn forget(&self, node: NodeId)
    where
        C: Sync,
    {
        self.with(&mut |table| table.forget(node));
    }
}

impl<const NODES: usize, const ANSWER_LEN: usize, const REQUEST_LEN: usize, C> sealed::Sealed
    for BusCaller<NODES, ANSWER_LEN, REQUEST_LEN, C>
{
}

impl<const NODES: usize, const ANSWER_LEN: usize, const REQUEST_LEN: usize, C: Sync> BusLine
    for BusCaller<NODES, ANSWER_LEN, REQUEST_LEN, C>
{
    fn with(&self, f: &mut dyn FnMut(&mut CallTable<'_>)) {
        critical_section::with(|cs| {
            let mut store = self.store.borrow_ref_mut(cs);
            f(&mut store.table());
        });
    }

    fn wakers(&self) -> LineWakersRef<'_> {
        LineWakersRef(&self.wakers)
    }
}

/// How a request's destination is written on the medium.
pub trait CallTx<K> {
    /// The key of `to`, `None` for one the medium has no address for.
    fn key_of(to: CallTo) -> Option<K>;
}

/// Asks other nodes and hears what they publish, around the node `C`.
pub struct Calling<'a, C> {
    chorus: C,
    line: &'a dyn BusLine,
    listeners: &'a [&'a dyn Listener],
}

impl<'a, C> Calling<'a, C> {
    pub(crate) fn new(chorus: C, line: &'a dyn BusLine, listeners: &'a [&'a dyn Listener]) -> Self {
        line.with(&mut |table| table.set_loop(true));
        // tasks that started before the loop
        line.wakers().0.loop_and_parked.wake_parked();
        Self {
            chorus,
            line,
            listeners,
        }
    }

    /// The node itself.
    pub fn chorus(&mut self) -> &mut C {
        &mut self.chorus
    }

    /// A request is under way that may end now: without a loop nothing answers it.
    fn stop(&self) {
        let wakers = self.line.wakers().0;
        wakers.asking.wake();
        wakers.loop_and_parked.wake_parked();
    }
}

impl<C> Drop for Calling<'_, C> {
    fn drop(&mut self) {
        self.line.with(&mut |table| table.set_loop(false));
        self.stop();
    }
}

impl<C> sealed::Sealed for Calling<'_, C> {}

impl<C: Member> Member for Calling<'_, C> {
    fn is_in(&mut self, group: ww_chorus::GroupId) -> bool {
        self.chorus.is_in(group)
    }
}

impl<K: NodeKey, C: BusRequests<K>> BusRequests<K> for Calling<'_, C> {
    const SERVES: bool = C::SERVES;
    type Later<'s> = C::Later<'s>;

    fn split(scratch: &mut [u8], answers: bool) -> (&mut [u8], Self::Later<'_>) {
        C::split(scratch, answers)
    }

    fn answers(&self) -> bool {
        self.chorus.answers()
    }

    /// Answers and publications end here. A heartbeat is looked at and passed on.
    fn receive<'b>(
        &mut self,
        now: Instant,
        from: K,
        addressed: Addressed,
        message: &[u8],
        out: &'b mut [u8],
    ) -> Option<BusReply<'b, K>> {
        if from.is_node() {
            let node = NodeId(UNib32(u32::from(from.node().0)));
            let mut may_go_on = false;
            let mut wire = None;
            self.line.with(&mut |table| {
                may_go_on = table.receive(node, message);
                wire = table.wire_of(node);
            });
            let wakers = self.line.wakers().0;
            if may_go_on {
                wakers.asking.wake();
            }
            for listener in self.listeners {
                listener.hear(node, wire, message);
            }
        }
        if caller::is_for_caller(message) {
            return None;
        }
        self.chorus.receive(now, from, addressed, message, out)
    }

    fn next<'q, 'b>(&'q mut self, out: &'b mut [u8]) -> Option<BusNext<'q, 'b, K>> {
        self.chorus.next(out)
    }

    fn answered<'b>(&mut self, event: &[u8], out: &'b mut [u8]) -> Option<BusReply<'b, K>> {
        self.chorus.answered(event, out)
    }

    fn rearm(&mut self, now: Instant) {
        self.chorus.rearm(now);
    }

    fn wake(&self) -> Option<Instant> {
        self.chorus.wake()
    }

    async fn or_changed(&self, other: impl Future<Output = ()>) {
        let driver = &self.line.wakers().0.loop_and_parked.driver;
        let asked = poll_fn(|cx| {
            driver.set(cx);
            let mut has_message = false;
            self.line
                .with(&mut |table| has_message = table.has_message());
            // a node without an id has no address to be answered at
            if has_message && self.chorus.answers() {
                Poll::Ready(())
            } else {
                Poll::Pending
            }
        });
        select(self.chorus.or_changed(other), asked).await;
    }

    fn clear(&mut self) {
        self.chorus.clear();
    }

    fn forget_if(&mut self, gone: &dyn Fn(&[u8]) -> bool) -> Option<Unanswered> {
        self.chorus.forget_if(gone)
    }

    fn dropped<'b>(
        &mut self,
        request: Unanswered,
        event: &[u8],
        out: &'b mut [u8],
    ) -> Option<BusReply<'b, K>> {
        self.chorus.dropped(request, event, out)
    }
}

impl<K, Tx, Rx, C> BusMedium<K, Tx, Rx> for Calling<'_, C>
where
    K: NodeKey,
    Tx: CallTx<K>,
    C: BusMedium<K, Tx, Rx> + BusRequests<K>,
{
    const SENDS: bool = true;

    fn poll_transmit<'b>(
        &mut self,
        now: Instant,
        tx: &mut Tx,
        rx: &mut Rx,
        out: &'b mut [u8],
    ) -> Option<BusReply<'b, K>> {
        // the node's own first: heartbeats and the time are not held up by requests
        if let Some(BusReply {
            to,
            priority,
            message,
            mark,
        }) = self.chorus.poll_transmit(now, tx, rx, out)
        {
            let len = message.len();
            return Some(BusReply {
                to,
                priority,
                message: out.get(..len)?,
                mark,
            });
        }
        if !self.chorus.answers() {
            return None;
        }
        let (mut sent, mut had_message) = (None, false);
        self.line.with(&mut |table| {
            had_message = table.has_message();
            let message = table.poll_send(out);
            sent = message.and_then(|message| Some((message, Tx::key_of(message.to)?)));
            if message.is_some() && sent.is_none() {
                table.no_address();
            }
        });
        if had_message {
            // also when it can't be sent
            self.line.wakers().0.asking.wake();
        }
        let (sent, to) = sent?;
        Some(BusReply {
            to,
            priority: sent.priority,
            message: out.get(..sent.len)?,
            mark: None,
        })
    }
}
