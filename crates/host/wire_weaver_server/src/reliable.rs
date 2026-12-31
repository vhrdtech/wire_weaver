//! Reliable streams served from a local trait (SRV-115): the connection sends the trait's items as a device's
//! sender does ([ww_stream::window]), and takes no more of them while the window the host granted is on its way. The
//! service sees a stream that isn't polled; an `Ack` of the host goes on with it.
//!
//! The host asks for lost events with a `Resend`: [Pumps::on_sideband](crate::Pumps::on_sideband) stops the pump and
//! says where the trait is to resume, [Pumps::add_reliable](crate::Pumps::add_reliable) goes on with the resumed
//! items in the same window. When no `Ack` comes the pump asks the host with a `Query`.
//!
//! An event counts with its whole length, a little more than its items, which is what the host counts: the host's
//! memory stays within the window it granted. Positions the trait doesn't give any more (it dropped them, or an item
//! is too long for the link) are the next event's `lost`.

use std::pin::Pin;
use std::sync::{Arc, Mutex};
use std::task::{Context, Poll};

use futures_util::stream::{Stream, StreamExt};
use wire_weaver::call::Error;
use wire_weaver::grow::GrowBuffer;
use wire_weaver::shrink_wrap::{Error as ShrinkWrapError, UVlq64};
use wire_weaver::stream::{Cursor, Positioned, Run, Session};
use ww_client_server::StreamSideband;
use ww_client_server::stream::StreamHead;
use ww_client_server::ww_si::Bytes;
use ww_device::Instant;
use ww_stream::window::Window;

use crate::batch::{BatchSeal, Batches};
use crate::positioned::{Heads, Position};
use crate::pump::{Items, Kept, Polled, Pump, PumpId};
use crate::sync::locked;

/// Records of what is in flight, per run; more events than this share records.
const RECORDS_MAX: usize = 64;

/// What an item that is held back counts in the window: as if sent and lost, so the host is asked about it.
const HELD_BACK_LEN: u64 = 1;

/// How a reliable stream's pump starts: with the pump's id for an open or a resume of the host, with a [Resend].
#[derive(Debug)]
pub enum ReliableStart {
    /// The host opened or resumed the stream: a new window.
    Opened(PumpId),
    /// The host asked for events again: the stream's window goes on.
    Resent(Resend),
}

impl ReliableStart {
    pub(crate) fn id(&self) -> &PumpId {
        match self {
            ReliableStart::Opened(id) => id,
            ReliableStart::Resent(resend) => &resend.id,
        }
    }

    pub(crate) fn is_resent(&self) -> bool {
        matches!(self, ReliableStart::Resent(_))
    }

    /// A later `Resend` of the stream took over: its items count.
    pub(crate) fn is_stale(&self) -> bool {
        match self {
            ReliableStart::Opened(_) => false,
            ReliableStart::Resent(resend) => locked(&resend.sending).resends != resend.number,
        }
    }
}

impl From<PumpId> for ReliableStart {
    fn from(id: PumpId) -> Self {
        ReliableStart::Opened(id)
    }
}

impl From<Resend> for ReliableStart {
    fn from(resend: Resend) -> Self {
        ReliableStart::Resent(resend)
    }
}

/// A host's `Resend` that the implementation answers with a resume from [cursor](Self::cursor).
///
/// The pump sends nothing while this is held. Dropped without new items (the resume failed), the pump goes on
/// with its next item, whose `lost` tells the host what it doesn't get.
#[derive(Debug)]
pub struct Resend {
    id: PumpId,
    cursor: Cursor,
    sending: Arc<Mutex<Sending>>,
    /// Which resend of the stream this is: a later one takes over.
    number: u64,
}

impl Resend {
    /// Where the implementation resumes.
    pub fn cursor(&self) -> Cursor {
        self.cursor
    }
}

impl Drop for Resend {
    fn drop(&mut self) {
        let mut sending = locked(&self.sending);
        if sending.resends == self.number {
            sending.is_resending = false;
        }
    }
}

/// An event serialized last, sent once the pump hands it out.
#[derive(Debug, Clone, Copy)]
struct Attempt {
    pos: u64,
    end: u64,
    /// Items of the implementation in it.
    items: u64,
}

/// The sending state of one reliable stream, from its open to its close.
#[derive(Debug)]
pub(crate) struct Sending {
    window: Window<RECORDS_MAX>,
    /// Where the host expects the next event of the live run and of the backfill run: what an event starts later is
    /// its `lost`.
    expect: [u64; 2],
    attempt: Option<Attempt>,
    /// Items the pump took from the implementation, and those it sent or skipped.
    taken: u64,
    gone: u64,
    /// The implementation's backfill ended after this many items.
    backfill_ends_after: Option<u64>,
    /// Resends so far; the last one is being answered while `is_resending`.
    resends: u64,
    is_resending: bool,
}

fn run_index(run: Run) -> usize {
    match run {
        Run::Live => 0,
        Run::Backfill => 1,
    }
}

impl Sending {
    fn opened(session: &Session) -> Self {
        let live_from = session.live_from;
        let backfill = session.resume_from.filter(|&from| from < live_from);
        let mut window = Window::new();
        window.attach(live_from, backfill);
        Sending {
            window,
            expect: [live_from, backfill.unwrap_or(live_from)],
            attempt: None,
            taken: 0,
            gone: 0,
            backfill_ends_after: None,
            resends: 0,
            is_resending: false,
        }
    }

    /// Bytes on the way to the host.
    pub(crate) fn in_flight(&self) -> Bytes<UVlq64> {
        Bytes::new(UVlq64(self.window.in_flight()))
    }

    /// New items take over, of a `Resend`.
    fn restart_items(&mut self) {
        self.attempt = None;
        self.taken = 0;
        self.gone = 0;
        self.backfill_ends_after = None;
    }

    /// The head of the event being serialized with `items` items, `lost` everything the host won't get before it.
    fn head(&mut self, head: &StreamHead, items: usize) -> StreamHead {
        self.attempt = Some(Attempt {
            pos: head.pos,
            end: head.end(),
            items: items as u64,
        });
        let expect = self.expect[run_index(self.window.run_of(head.pos))];
        let lost = head.pos.saturating_sub(expect);
        StreamHead {
            lost: (lost > 0).then_some(lost),
            ..*head
        }
    }

    /// The pump handed out the event serialized last, `len` long, or skipped it (None: too long for the link).
    fn done_with(&mut self, len: Option<usize>) {
        let Some(attempt) = self.attempt.take() else {
            // the end event
            return;
        };
        self.gone += attempt.items;
        if let Some(len) = len {
            let run = self.window.run_of(attempt.pos);
            self.window
                .sent(run, attempt.pos, attempt.end, len.max(1) as u64);
            let expect = &mut self.expect[run_index(run)];
            *expect = attempt.end.max(*expect);
        }
        self.end_backfill();
    }

    /// End the host's backfill run once the implementation's last item of it went out, when some of it is missing.
    fn end_backfill(&mut self) {
        let is_over = self.backfill_ends_after.is_some_and(|n| self.gone >= n);
        if is_over && self.window.to_send(Run::Backfill).is_some() {
            self.window.backfill_gone();
        }
    }

    /// The implementation's backfill ended.
    fn backfill_done(&mut self) {
        self.backfill_ends_after = Some(self.taken);
        self.end_backfill();
    }

    /// The host's sideband; where to resume after a `Resend`.
    fn on_sideband(&mut self, sideband: &StreamSideband) -> Option<u64> {
        let change = self.window.on_sideband(sideband, None);
        if let StreamSideband::Ack { have, backfill, .. } = sideband
            && !change.is_overrun
        {
            let backfill = backfill.map_or(0, |b| b.0);
            self.expect = [self.expect[0].max(have.0), self.expect[1].max(backfill)];
        }
        let (run, from) = change.resend?;
        self.expect[run_index(run)] = from;
        self.resends += 1;
        self.is_resending = true;
        // one resume gives both runs: what the backfill run still sends too
        let backfill = self.window.to_send(Run::Backfill).map(|(next, _)| next);
        Some(backfill.map_or(from, |next| next.min(from)))
    }
}

/// The host's `sideband` for the stream of pump `id`: a [Resend] when the implementation has to resume.
pub(crate) fn on_sideband(id: &PumpId, kept: &Kept, sideband: &StreamSideband) -> Option<Resend> {
    let sending = kept.sending.as_ref()?;
    let session = locked(&kept.position).session;
    let mut state = locked(sending);
    let pos = state.on_sideband(sideband)?;
    Some(Resend {
        id: id.clone(),
        cursor: Cursor { session, pos },
        sending: sending.clone(),
        number: state.resends,
    })
}

/// The state of the pump that `start` starts in `session`, and its items in the order the host takes them.
fn started<T, S>(
    start: &ReliableStart,
    session: &Session,
    items: S,
    seal: Option<BatchSeal>,
) -> (Arc<Mutex<Sending>>, Kept, Heads<InOrder<S>>)
where
    S: Stream<Item = Result<Positioned<T>, Error>> + Unpin,
{
    let sending = match start {
        ReliableStart::Opened(_) => Arc::new(Mutex::new(Sending::opened(session))),
        ReliableStart::Resent(resend) => {
            locked(&resend.sending).restart_items();
            resend.sending.clone()
        }
    };
    let position = Arc::new(Mutex::new(Position::of_session(session)));
    let items = InOrder {
        items,
        session: session.session,
        sending: sending.clone(),
        hold_from: start.is_resent().then(|| backfill_end(session)).flatten(),
        is_held_back: false,
        is_stalled: false,
    };
    let kept = Kept {
        position: position.clone(),
        seal,
        sending: Some(sending.clone()),
    };
    (sending, kept, Heads::new(items, position))
}

/// Where the live run of a session with a backfill starts.
fn backfill_end(session: &Session) -> Option<u64> {
    session
        .resume_from
        .is_some_and(|from| from < session.live_from)
        .then_some(session.live_from)
}

/// The `Close` after a pump's items.
fn close<E>(mut sideband: E) -> impl FnMut(&mut [u8]) -> Result<usize, ShrinkWrapError>
where
    E: FnMut(&StreamSideband, &mut [u8]) -> Result<usize, ShrinkWrapError>,
{
    move |buf| sideband(&StreamSideband::Close, buf)
}

/// A pump of one item per event within the host's window, see [Pumps::add_reliable](crate::Pumps::add_reliable).
pub(crate) fn items<T, S, F, E>(
    start: &ReliableStart,
    session: &Session,
    items: S,
    mut ser: F,
    sideband: E,
) -> (impl Pump + use<T, S, F, E>, Kept)
where
    S: Stream<Item = Result<Positioned<T>, Error>> + Unpin,
    F: FnMut(&StreamHead, &T, &mut [u8]) -> Result<usize, ShrinkWrapError>,
    E: FnMut(&StreamSideband, &mut [u8]) -> Result<usize, ShrinkWrapError> + Clone,
{
    let (sending, kept, heads) = started(start, session, items, None);
    let state = sending.clone();
    let pump = Items::new(
        Box::pin(heads),
        move |(head, item): &(StreamHead, T), buf: &mut [u8]| {
            let head = locked(&state).head(head, 1);
            ser(&head, item, buf)
        },
        Some(close(sideband.clone())),
    );
    (
        Windowed {
            pump,
            sending,
            sideband,
        },
        kept,
    )
}

/// A pump of batches within the host's window, see
/// [Pumps::add_reliable_batched](crate::Pumps::add_reliable_batched).
pub(crate) fn batches<W, S, F, E>(
    start: &ReliableStart,
    session: &Session,
    items: S,
    seal: BatchSeal,
    mut ser: F,
    sideband: E,
) -> (impl Pump + use<W, S, F, E>, Kept)
where
    S: Stream<Item = Result<Positioned<W>, Error>> + Unpin,
    F: FnMut(&StreamHead, &[W], &mut [u8]) -> Result<usize, ShrinkWrapError>,
    E: FnMut(&StreamSideband, &mut [u8]) -> Result<usize, ShrinkWrapError> + Clone,
{
    let (sending, kept, heads) = started(start, session, items, Some(seal));
    let state = sending.clone();
    let live_from = locked(&sending).window.to_send(Run::Backfill);
    let pump = Batches::new(
        Box::pin(heads.map(|(head, item)| (Some(head), item))),
        seal,
        move |head: Option<&StreamHead>, items: &[W], buf: &mut [u8]| {
            let head = head.expect("a reliable stream's items have heads");
            let head = locked(&state).head(head, items.len());
            ser(&head, items, buf)
        },
        Some(close(sideband.clone())),
    )
    .split_at(live_from.map(|(_, end)| end));
    (
        Windowed {
            pump,
            sending,
            sideband,
        },
        kept,
    )
}

/// The pump `P` of a reliable stream, polled only while the host's window has room.
struct Windowed<P, E> {
    pump: P,
    sending: Arc<Mutex<Sending>>,
    /// Serializes a `Query`.
    sideband: E,
}

impl<P, E> Pump for Windowed<P, E>
where
    P: Pump,
    E: FnMut(&StreamSideband, &mut [u8]) -> Result<usize, ShrinkWrapError>,
{
    fn poll_event(
        &mut self,
        cx: &mut Context<'_>,
        buf: &mut GrowBuffer,
        now: Instant,
    ) -> Poll<Option<Polled>> {
        let (query, has_credit) = {
            let mut sending = locked(&self.sending);
            if sending.is_resending {
                return Poll::Pending;
            }
            let query = sending.window.poll_query(now.as_micros() / 1_000);
            (query, sending.window.has_credit())
        };
        if let Some(query) = query {
            let sent = buf.write(|buf| (self.sideband)(&query, buf));
            return Poll::Ready(Some(Polled::Event(sent)));
        }
        if !has_credit {
            // the host's Ack wakes the connection
            return Poll::Pending;
        }
        let polled = self.pump.poll_event(cx, buf, now);
        if let Poll::Ready(Some(Polled::Event(sent))) = &polled {
            locked(&self.sending).done_with(sent.as_ref().ok().copied());
        }
        polled
    }

    fn wake(&self) -> Option<Instant> {
        let sending = locked(&self.sending);
        if sending.is_resending {
            return None;
        }
        let query = sending.window.query_at_ms().map(Instant::from_millis);
        let pump = sending
            .window
            .has_credit()
            .then(|| self.pump.wake())
            .flatten();
        query.into_iter().chain(pump).min()
    }
}

/// The items of a reliable stream in the order its host takes them.
///
/// A resume within the host's session (a `Resend`, or a service that is a client itself and reconnected) may give the
/// newest items before the backlog, as a device does. The host, which was not told of new runs, takes them only in
/// order: they are held back until the backlog is through, then the host asks for them again.
struct InOrder<S> {
    items: S,
    session: u32,
    sending: Arc<Mutex<Sending>>,
    /// The backlog up to here comes first.
    hold_from: Option<u64>,
    /// An item was held back.
    is_held_back: bool,
    /// The backlog is through and something was held back: the host's `Resend` brings new items.
    is_stalled: bool,
}

impl<S> InOrder<S> {
    /// The backlog is through.
    fn release(&mut self) {
        self.hold_from = None;
        if std::mem::take(&mut self.is_held_back) {
            self.is_stalled = true;
            locked(&self.sending).window.ask_now();
        }
    }
}

impl<S, T> Stream for InOrder<S>
where
    S: Stream<Item = Result<Positioned<T>, Error>> + Unpin,
{
    type Item = Result<Positioned<T>, Error>;

    fn poll_next(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Option<Self::Item>> {
        let this = &mut *self;
        loop {
            if this.is_stalled {
                return Poll::Pending;
            }
            let Poll::Ready(item) = this.items.poll_next_unpin(cx) else {
                return Poll::Pending;
            };
            match &item {
                Some(Ok(Positioned::Item { pos, units, .. })) => {
                    let (pos, end) = (*pos, pos + units);
                    if this.hold_from.is_some_and(|from| pos >= from) {
                        this.is_held_back = true;
                        let window = &mut locked(&this.sending).window;
                        window.sent(Run::Live, pos, end, HELD_BACK_LEN);
                        continue;
                    }
                    locked(&this.sending).taken += 1;
                    if this.hold_from.is_some_and(|from| end >= from) {
                        this.release();
                    }
                }
                Some(Ok(Positioned::BackfillDone)) => {
                    locked(&this.sending).backfill_done();
                    this.release();
                }
                Some(Ok(Positioned::Session(session))) => {
                    if session.session != this.session {
                        // the host's positions end here: it opens the stream again
                        return Poll::Ready(None);
                    }
                    this.hold_from = backfill_end(session);
                    if this.hold_from.is_none() {
                        this.release();
                    }
                }
                _ => {}
            }
            return Poll::Ready(item);
        }
    }
}

#[cfg(test)]
mod tests;
