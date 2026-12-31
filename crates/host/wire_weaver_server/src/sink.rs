//! Sinks of a server generated with `serve_trait` (CLT-76): the items a host writes to a sink reach the local
//! trait's implementation as an [ItemSource](wire_weaver::call::ItemSource) it reads, and how fast it reads is the
//! flow control.
//!
//! A session of a sink is one call of its trait function. It starts with the host's `Open` (a credit sink's new
//! session), or a plain sink's first write without one; the host's `Close` ends its items once the implementation
//! read the ones before. The call runs as a pump of the connection, so it goes on between requests and ends with the
//! connection.
//!
//! The items wait in a queue between the write handler and the implementation. A plain sink's write waits while
//! [SinkLimits::items_queued_max] items are queued: the host's next request waits behind it. A credit sink's host
//! sends only what its grant allows, the [SinkLimits::credit_bytes] buffer; an item read gives its bytes back.
//!
//! When the implementation returns before the host closed, the items still queued and those written later are
//! dropped (and their credit given back) until the host closes or opens again. Its result reaches nobody: a sink
//! has no answer.

use std::collections::VecDeque;
use std::pin::Pin;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::task::{Context, Poll, Waker};

use futures_util::stream::Stream;
use ww_client_server::StreamSideband;
use ww_client_server::stream::StreamStatus;
use ww_stream::sink::{MAX_WINDOW, SinkCredit, SinkVerdict};
use ww_stream::{Opened, StreamCursor};

use crate::sync::locked;

/// How much a server generated with `serve_trait` buffers of each sink session, from
/// [ServesSinks::sink_limits](crate::ServesSinks::sink_limits).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub struct SinkLimits {
    /// Items of a plain sink queued for the implementation before a write waits for it to read one.
    pub items_queued_max: usize,
    /// Buffer of a credit sink in bytes, the most its host has in flight. It is raised to the sink's largest item
    /// and capped at [MAX_WINDOW].
    pub credit_bytes: u32,
}

impl SinkLimits {
    /// 16 items of a plain sink, 16 KiB of a credit sink.
    pub const DEFAULT: SinkLimits = SinkLimits {
        items_queued_max: 16,
        credit_bytes: 16 * 1024,
    };

    /// `items_queued_max` items of a plain sink, `credit_bytes` of a credit sink.
    pub const fn new(items_queued_max: usize, credit_bytes: u32) -> Self {
        SinkLimits {
            items_queued_max,
            credit_bytes,
        }
    }

    /// The credit of a credit sink whose largest item takes `max_item_bytes` (the generated
    /// `<name>_max_item_bytes()`, None when unbounded).
    pub fn credit(&self, max_item_bytes: Option<u32>) -> SinkCredit {
        let capacity = self
            .credit_bytes
            .max(max_item_bytes.unwrap_or(0))
            .min(MAX_WINDOW);
        SinkCredit::new(capacity)
    }
}

impl Default for SinkLimits {
    fn default() -> Self {
        SinkLimits::DEFAULT
    }
}

/// One sink of a connection, an element's for a sink of a resource array, and its current session: what the
/// generated handlers of a sink share with the implementation reading it. Cloning gives another handle to it.
pub struct SinkSession<T>(Arc<Shared<T>>);

impl<T> Clone for SinkSession<T> {
    fn clone(&self) -> Self {
        SinkSession(self.0.clone())
    }
}

struct Shared<T> {
    state: Mutex<State<T>>,
    /// No call runs and no credit session is open: the connection may forget the sink. Kept apart from `state`,
    /// so that the connection reads it without taking a second lock.
    idle: AtomicBool,
}

struct State<T> {
    /// Items written and not read yet, with their length in bytes (what a credit sink gives back once read).
    queue: VecDeque<(T, u32)>,
    /// Bytes of the queued items.
    queued_bytes: u64,
    credit: Option<SinkCredit>,
    items_queued_max: usize,
    phase: Phase,
    /// The session's number: a source or a call of an earlier session changes nothing.
    generation: u64,
    /// The source of the session is still there to read.
    reading: bool,
    /// The host closed the session: the source ends after the queued items.
    closed: bool,
    /// The source waits for an item.
    reader: Option<Waker>,
    /// A write waits for room.
    writer: Option<Waker>,
    /// The session's pump waits for credit to give back.
    pump: Option<Waker>,
}

/// Where a sink's session is.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Phase {
    /// No session: a plain sink's write starts one.
    Idle,
    /// The implementation's call runs.
    Running,
    /// The call returned before the host closed: writes are dropped until the host closes or opens again.
    Ended,
}

impl<T> SinkSession<T> {
    /// A sink without a session: plain, or with `credit`.
    pub(crate) fn new(limits: &SinkLimits, credit: Option<SinkCredit>) -> Self {
        SinkSession(Arc::new(Shared {
            state: Mutex::new(State {
                queue: VecDeque::new(),
                queued_bytes: 0,
                credit,
                items_queued_max: limits.items_queued_max.max(1),
                phase: Phase::Idle,
                generation: 0,
                reading: false,
                closed: false,
                reader: None,
                writer: None,
                pump: None,
            }),
            idle: AtomicBool::new(true),
        }))
    }

    /// No call runs and no credit session is open.
    pub(crate) fn is_idle(&self) -> bool {
        self.0.idle.load(Ordering::Acquire)
    }

    /// True when a write finds no session: a plain sink's write then starts one first
    /// ([Pumps::start_sink](crate::Pumps::start_sink)).
    pub fn needs_start(&self) -> bool {
        locked(&self.0.state).phase == Phase::Idle
    }

    /// Start a session, ending the one before: its queued items are dropped, its source ends. The source of the new
    /// one is for the implementation's call, which [Pumps::start_sink](crate::Pumps::start_sink) runs.
    pub(crate) fn start(&self) -> SinkSource<T> {
        let mut state = locked(&self.0.state);
        state.drop_queued();
        state.generation += 1;
        state.phase = Phase::Running;
        state.reading = true;
        state.closed = false;
        state.wake_all();
        self.0.idle.store(false, Ordering::Release);
        SinkSource {
            session: self.clone(),
            generation: state.generation,
        }
    }

    /// The host closed the sink: the source ends once the queued items are read, a session that already ended is
    /// over.
    pub fn close(&self) {
        let mut state = locked(&self.0.state);
        state.closed = true;
        if state.phase == Phase::Ended {
            state.phase = Phase::Idle;
        }
        state.wake_all();
        self.update_idle(&state);
    }

    /// Queue the item the host wrote for the implementation, waiting for room: a plain sink holds
    /// [SinkLimits::items_queued_max] items, a credit sink its buffer (an item larger than what is free waits for
    /// an empty queue). A credit sink's item counts the length [SinkCredit::on_write] accepted last. Dropped when no
    /// session reads, its credit given back.
    pub async fn write(&self, item: T) {
        let mut item = Some(item);
        std::future::poll_fn(|cx| {
            let mut state = locked(&self.0.state);
            let len = state.credit.as_ref().map_or(0, SinkCredit::last_item_len);
            if !state.reading {
                if let Some(credit) = state.credit.as_mut() {
                    credit.free(len);
                }
                state.wake_pump();
                return Poll::Ready(());
            }
            let room = match &state.credit {
                None => state.queue.len() < state.items_queued_max,
                Some(credit) => {
                    state.queue.is_empty()
                        || state.queued_bytes + u64::from(len) <= u64::from(credit.capacity())
                }
            };
            if !room {
                state.writer = Some(cx.waker().clone());
                return Poll::Pending;
            }
            let item = item.take().expect("polled again after it was queued");
            state.queue.push_back((item, len));
            state.queued_bytes += u64::from(len);
            if let Some(reader) = state.reader.take() {
                reader.wake();
            }
            Poll::Ready(())
        })
        .await;
    }

    /// The credit of a credit sink, for the dispatcher's `credit_<name>`.
    pub fn credit(&self) -> SinkCreditHandle<T> {
        SinkCreditHandle(self.clone())
    }

    /// The call of `generation` returned.
    fn call_ended(&self, generation: u64) {
        let mut state = locked(&self.0.state);
        if state.generation != generation {
            return;
        }
        state.reading = false;
        state.drop_queued();
        state.phase = if state.closed {
            Phase::Idle
        } else {
            Phase::Ended
        };
        state.wake_all();
        self.update_idle(&state);
    }

    /// Credit to give back, an `Ack`; else the pump waits for one.
    fn take_ack(&self, cx: &mut Context<'_>) -> Option<StreamSideband> {
        let mut state = locked(&self.0.state);
        let ack = state.credit.as_mut().and_then(SinkCredit::take_ack);
        if ack.is_none() {
            state.pump = Some(cx.waker().clone());
        }
        ack
    }

    fn update_idle(&self, state: &State<T>) {
        let idle = state.phase == Phase::Idle && state.credit.as_ref().is_none_or(|c| !c.is_open());
        self.0.idle.store(idle, Ordering::Release);
    }

    /// Run `f` on the credit; panics on a plain sink.
    fn with_credit<R>(&self, f: impl FnOnce(&mut SinkCredit) -> R) -> R {
        let mut state = locked(&self.0.state);
        let credit = state
            .credit
            .as_mut()
            .expect("only the handlers of a credit sink take its credit");
        let r = f(credit);
        self.update_idle(&state);
        r
    }
}

impl<T> State<T> {
    /// Drop the queued items, giving their credit back.
    fn drop_queued(&mut self) {
        for (_, len) in self.queue.drain(..) {
            if let Some(credit) = self.credit.as_mut() {
                credit.free(len);
            }
        }
        self.queued_bytes = 0;
    }

    fn wake_pump(&mut self) {
        if let Some(pump) = self.pump.take() {
            pump.wake();
        }
    }

    fn wake_all(&mut self) {
        for waker in [self.reader.take(), self.writer.take(), self.pump.take()]
            .into_iter()
            .flatten()
        {
            waker.wake();
        }
    }
}

/// The credit of a credit sink, as the dispatcher's `credit_<name>` gives it: [SinkCredit]'s calls, each taking
/// the session's lock for itself.
pub struct SinkCreditHandle<T>(SinkSession<T>);

impl<T> SinkCreditHandle<T> {
    /// [SinkCredit::session].
    pub fn session(&self) -> Option<u32> {
        self.0.with_credit(|c| c.session())
    }

    /// [SinkCredit::open].
    pub fn open(&self, cursor: StreamCursor) -> Opened {
        self.0.with_credit(|c| c.open(cursor))
    }

    /// [SinkCredit::close].
    pub fn close(&self) {
        self.0.with_credit(SinkCredit::close);
    }

    /// [SinkCredit::on_write].
    pub fn on_write(&self, pos: u32, units: u64, len: u32) -> SinkVerdict {
        self.0.with_credit(|c| c.on_write(pos, units, len))
    }

    /// [SinkCredit::take_ack].
    pub fn take_ack(&self) -> Option<StreamSideband> {
        self.0.with_credit(SinkCredit::take_ack)
    }

    /// [SinkCredit::on_query].
    pub fn on_query(&self, sent: u64) -> Option<StreamSideband> {
        self.0.with_credit(|c| c.on_query(sent))
    }

    /// [SinkCredit::capacity].
    pub fn capacity(&self) -> u32 {
        self.0.with_credit(|c| c.capacity())
    }

    /// [SinkCredit::status].
    pub fn status(&self) -> StreamStatus {
        self.0.with_credit(|c| c.status())
    }
}

/// The items of a sink's session as the implementation reads them: ends when the host closed and the items before
/// were read, or when a later session started. A read item gives its credit back.
pub struct SinkSource<T> {
    session: SinkSession<T>,
    generation: u64,
}

impl<T> Stream for SinkSource<T> {
    type Item = T;

    fn poll_next(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Option<T>> {
        let mut state = locked(&self.session.0.state);
        if state.generation != self.generation {
            return Poll::Ready(None);
        }
        match state.queue.pop_front() {
            Some((item, len)) => {
                state.queued_bytes -= u64::from(len);
                if let Some(credit) = state.credit.as_mut() {
                    credit.free(len);
                }
                if let Some(writer) = state.writer.take() {
                    writer.wake();
                }
                state.wake_pump();
                Poll::Ready(Some(item))
            }
            None if state.closed => Poll::Ready(None),
            None => {
                state.reader = Some(cx.waker().clone());
                Poll::Pending
            }
        }
    }
}

impl<T> Drop for SinkSource<T> {
    /// Nobody reads the session any more: what is queued and written later is dropped.
    fn drop(&mut self) {
        let mut state = locked(&self.session.0.state);
        if state.generation == self.generation {
            state.reading = false;
            state.drop_queued();
            state.wake_all();
        }
    }
}

/// The pump of a sink's session: runs the implementation's `call` and gives back the credit of what it read, as
/// `Ack` sidebands; ends with the call.
pub(crate) struct SinkPump<T, F: ?Sized> {
    session: SinkSession<T>,
    generation: u64,
    call: Option<Pin<Box<F>>>,
}

/// A [SinkPump] before its call is made: the source moves into it.
pub(crate) struct SinkPumpOf<T> {
    session: SinkSession<T>,
    generation: u64,
}

impl<T> SinkPumpOf<T> {
    /// The pump of the session `source` is of.
    pub(crate) fn of(source: &SinkSource<T>) -> Self {
        SinkPumpOf {
            session: source.session.clone(),
            generation: source.generation,
        }
    }

    /// The pump running `call`.
    pub(crate) fn with_call<F: ?Sized>(self, call: Pin<Box<F>>) -> SinkPump<T, F> {
        SinkPump {
            session: self.session,
            generation: self.generation,
            call: Some(call),
        }
    }
}

impl<T, F, R> Stream for SinkPump<T, F>
where
    F: Future<Output = R> + ?Sized,
{
    type Item = StreamSideband;

    fn poll_next(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Option<StreamSideband>> {
        if let Some(call) = self.call.as_mut()
            && call.as_mut().poll(cx).is_ready()
        {
            self.call = None;
            self.session.call_ended(self.generation);
        }
        if let Some(ack) = self.session.take_ack(cx) {
            return Poll::Ready(Some(ack));
        }
        if self.call.is_none() {
            Poll::Ready(None)
        } else {
            Poll::Pending
        }
    }
}

impl<T, F: ?Sized> Unpin for SinkPump<T, F> {}

#[cfg(test)]
mod tests {
    use super::*;
    use std::pin::pin;
    use std::task::Waker;
    use wire_weaver::shrink_wrap::{UVlq32, UVlq64};
    use ww_stream::sink::SinkVerdict;

    /// One poll of `f` with a waker that does nothing.
    fn poll_once<F: Future>(f: Pin<&mut F>) -> Poll<F::Output> {
        f.poll(&mut Context::from_waker(Waker::noop()))
    }

    fn next<T>(source: &mut SinkSource<T>) -> Poll<Option<T>> {
        Pin::new(source).poll_next(&mut Context::from_waker(Waker::noop()))
    }

    fn plain(items_queued_max: usize) -> SinkSession<u32> {
        SinkSession::new(&SinkLimits::new(items_queued_max, 0), None)
    }

    #[test]
    fn a_full_queue_holds_the_write_until_the_source_reads() {
        let session = plain(2);
        assert!(session.needs_start());
        let mut source = session.start();
        assert!(!session.is_idle());
        for n in 0..2 {
            assert!(poll_once(pin!(session.write(n))).is_ready());
        }
        let mut third = Box::pin(session.write(2));
        assert!(poll_once(third.as_mut()).is_pending());
        assert_eq!(next(&mut source), Poll::Ready(Some(0)));
        assert!(poll_once(third.as_mut()).is_ready());
        assert_eq!(next(&mut source), Poll::Ready(Some(1)));
        assert_eq!(next(&mut source), Poll::Ready(Some(2)));
        assert_eq!(next(&mut source), Poll::Pending);
        // the host's close ends the items once they were read
        assert!(poll_once(pin!(session.write(3))).is_ready());
        session.close();
        assert_eq!(next(&mut source), Poll::Ready(Some(3)));
        assert_eq!(next(&mut source), Poll::Ready(None));
    }

    #[test]
    fn a_call_that_returned_drops_the_writes_until_the_host_closes() {
        let session = plain(1);
        let source = session.start();
        let mut pump = SinkPumpOf::of(&source).with_call(Box::pin(async {}));
        drop(source);
        // the call returned: the pump ends, the sink waits for the host's close
        let mut cx = Context::from_waker(Waker::noop());
        assert_eq!(Pin::new(&mut pump).poll_next(&mut cx), Poll::Ready(None));
        assert!(!session.needs_start());
        assert!(!session.is_idle());
        for n in 0..3 {
            assert!(
                poll_once(pin!(session.write(n))).is_ready(),
                "dropped, not queued"
            );
        }
        session.close();
        assert!(session.needs_start());
        assert!(session.is_idle());
    }

    #[test]
    fn a_new_session_ends_the_source_of_the_one_before() {
        let session = plain(4);
        let mut first = session.start();
        assert!(poll_once(pin!(session.write(1))).is_ready());
        let mut second = session.start();
        assert_eq!(next(&mut first), Poll::Ready(None));
        // the queued item was the earlier session's
        assert_eq!(next(&mut second), Poll::Pending);
        drop(first);
        assert!(poll_once(pin!(session.write(2))).is_ready());
        assert_eq!(next(&mut second), Poll::Ready(Some(2)));
    }

    #[test]
    fn an_item_read_gives_its_credit_back_as_an_ack() {
        let limits = SinkLimits::new(1, 64);
        let session = SinkSession::<u32>::new(&limits, Some(limits.credit(Some(16))));
        let credit = session.credit();
        assert_eq!(credit.capacity(), 64);
        let cursor = StreamCursor {
            session: UVlq32(7),
            pos: UVlq64(0),
        };
        credit.open(cursor);
        assert!(credit.take_ack().is_some(), "the grant after an open");
        let mut source = session.start();
        let mut pump = SinkPumpOf::of(&source).with_call(Box::pin(std::future::pending::<()>()));
        let mut cx = Context::from_waker(Waker::noop());
        // four items of 16 bytes fill the window: the host sends no more until they are read
        for n in 0..4u32 {
            let verdict = credit.on_write(n * 16, 16, 16);
            assert!(matches!(verdict, SinkVerdict::Accept), "{verdict:?}");
            assert!(poll_once(pin!(session.write(n))).is_ready());
        }
        assert_eq!(Pin::new(&mut pump).poll_next(&mut cx), Poll::Pending);
        for n in 0..4 {
            assert_eq!(next(&mut source), Poll::Ready(Some(n)));
        }
        let ack = Pin::new(&mut pump).poll_next(&mut cx);
        assert!(
            matches!(ack, Poll::Ready(Some(StreamSideband::Ack { .. }))),
            "{ack:?}"
        );
        credit.close();
        session.close();
        assert_eq!(next(&mut source), Poll::Ready(None));
    }
}
