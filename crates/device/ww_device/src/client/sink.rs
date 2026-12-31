//! Sinks of a board: data on its way to it, from a task through the loop.
//!
//! Two kinds of `static`, by where the items are until the board has them:
//!
//! - [Sink]: in a ring. The task writes an item once there is room.
//! - [SinkFrom]: where they come from, e.g. an image in flash. A function writes the item at a position, also when it
//!   has to be sent again, so RAM holds one message.
//!
//! ```ignore
//! static IMAGE: SinkFrom<request::image::Sink, fn(u64, &mut [u8]) -> usize, 256> = SinkFrom::new(read_flash);
//! static ROUTES: [&dyn Route; 1] = [&IMAGE];
//!
//! let mut image = loader.image_from(&IMAGE)?;
//! image.send_until(IMAGE_LEN).await?;
//! ```
//!
//! A credit sink is a session of [SinkTx]: the board grants bytes, says up to where it has them, and gets the rest
//! again after a loss or a reconnect. A plain sink sends what it has and never knows.
//!
//! # Who writes what
//!
//! The task adds records to the ring, or moves the end of the data. The loop has the session in a `Sender`, and says in
//! `Progress` how far the board is. Each time a task opens the sink, `Progress` gets a new number, and every record
//! carries it: records of a task that is gone are never sent for the next one, and those of the next one are kept.

use core::cell::Cell;
use core::future::poll_fn;
use core::marker::PhantomData;
use core::ops::Range;
use core::task::Poll;

use critical_section::Mutex;
use wire_weaver::Priority;
use wire_weaver::shrink_wrap::{self, DeserializeShrinkWrap, SerializeShrinkWrap};
use ww_client_server::builder::{PlainKind, RequestWriter, StreamKind};
use ww_client_server::stream::{StreamCursor, StreamOpened};
use ww_client_server::util::{Routed, RoutedKind};
use ww_client_server::{ResourceIndex, StreamSideband};
use ww_link::WireVersion;
use ww_stream::Opened;
use ww_stream::sink::{
    MAX_WINDOW, SinkConfig, SinkDue, SinkItem, SinkOpenError, SinkSend, SinkSideband, SinkStore,
    SinkTx, SinkTxError,
};

use super::error::Failure;
use super::lend::LendCell;
use super::ring::{Pushed, Reader, RecordRing, Writer};
use super::route::{Door, End, Place, RouteEnd, RouteMessage, RoutePath, Ticket, sealed};
use super::stream::write_stream;
use super::{Caller, Route, RouteError};

/// A sink of an API; a generated client implements it for the type `Sink` in the sink's `request` module.
pub trait SinkOf: Sync + 'static {
    /// An item. The bytes of a sink of bytes are `TailBytes`.
    type Item<'i>: SerializeShrinkWrap;
    /// How it is controlled: [PlainSink] or [CreditSink].
    type Flow: SinkFlow;
    /// Whether an item is a piece of a row of bytes, each byte a unit. An item of another sink is one unit, unless
    /// [send_units](SinkWriter::send_units) says more.
    const IS_BYTES: bool;
}

/// How a sink is controlled. A type, so that a client of plain sinks has no code for credit.
pub trait SinkFlow: sealed::Sealed + Sync + 'static {
    #[doc(hidden)]
    const IS_CREDIT: bool;
}

/// Items are sent once, as fast as the link takes them.
#[derive(Copy, Clone, Debug)]
pub enum PlainSink {}

/// The board grants how many bytes it takes, and items it didn't get are sent again.
#[derive(Copy, Clone, Debug)]
pub enum CreditSink {}

impl sealed::Sealed for PlainSink {}
impl sealed::Sealed for CreditSink {}
impl SinkFlow for PlainSink {
    const IS_CREDIT: bool = false;
}
impl SinkFlow for CreditSink {
    const IS_CREDIT: bool = true;
}

/// Bytes in front of each item in the ring of a [Sink]: its [Tag], then room for the head of its message, written when
/// it is sent, so that the message goes out from where the item lies.
pub(super) const SINK_HEAD_LEN: usize = 32;

/// Bytes behind each item: the end of its message, the length of the path.
const SINK_TAIL_LEN: usize = 1;

/// The longest head of a message.
const HEAD_LEN_MAX: usize = SINK_HEAD_LEN - Tag::LEN;

/// When a credit sink asks the board where it is, and when it gives up: those of the PC client.
const TIMING: SinkConfig = SinkConfig {
    query_interval_ms: 1000,
    stall_timeout_ms: Some(30_000),
};

/// The loop counts in microseconds, [SinkTx] in milliseconds.
const US_PER_MS: u64 = 1000;

/// Unacknowledged items as marks: the bytes are records of a ring or are read again. `ITEMS` of them at most.
#[derive(Debug)]
pub struct Marks<const ITEMS: usize> {
    items: [SinkItem; ITEMS],
    first: u8,
    len: u8,
    /// Acknowledged since [take_popped](Self::take_popped): their records are still in the ring.
    popped: u8,
}

impl<const ITEMS: usize> Marks<ITEMS> {
    const fn new() -> Self {
        const {
            assert!(
                ITEMS <= u8::MAX as usize,
                "at most 255 items are on their way"
            )
        };
        Self {
            items: [SinkItem {
                pos: 0,
                units: 0,
                len: 0,
            }; ITEMS],
            first: 0,
            len: 0,
            popped: 0,
        }
    }

    /// Where the item `at` is; `None` when there is no place at all.
    fn place(&self, at: usize) -> Option<usize> {
        (usize::from(self.first) + at).checked_rem(ITEMS)
    }

    fn take_popped(&mut self) -> u8 {
        core::mem::take(&mut self.popped)
    }
}

/// `New` is the item's length: its bytes are in the ring already, or in the source.
impl<const ITEMS: usize> SinkStore for Marks<ITEMS> {
    type New<'a> = usize;

    fn len_of(&self, new: &usize) -> usize {
        *new
    }

    fn has_room(&self, _len: usize) -> bool {
        usize::from(self.len) < ITEMS
    }

    fn push(&mut self, item: SinkItem, _new: usize) {
        let place = self.place(self.len.into());
        if let Some(to) = place.and_then(|at| self.items.get_mut(at)) {
            *to = item;
            // `has_room` was asked: at most `ITEMS`
            self.len += 1;
        }
    }

    fn item(&self, at: usize) -> Option<SinkItem> {
        if at >= self.len.into() {
            return None;
        }
        self.items.get(self.place(at)?).copied()
    }

    fn pop(&mut self) {
        if self.len > 0 {
            // below `ITEMS`, which fits
            self.first = self.place(1).unwrap_or(0) as u8;
            self.len -= 1;
            self.popped = self.popped.saturating_add(1);
        }
    }

    fn clear(&mut self) {
        (self.first, self.len, self.popped) = (0, 0, 0);
    }
}

/// Why the loop gave a sink up while the board may still have it open.
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
enum Broken {
    SessionLost,
    Stalled,
    SourceEnded,
    /// The board takes no message long enough for the sink's path and a byte.
    TooLong,
}

/// How far a sink is, for its task and its loop: in items of a [Sink], in bytes of a [SinkFrom]. All zero at first.
#[derive(Copy, Clone, Debug)]
struct Progress {
    /// Changes each time a task opens the sink.
    opening: u32,
    /// Up to where the task gave data.
    until: u64,
    /// Up to where the board has it; of a plain sink, up to where it is sent.
    done: u64,
    /// An item was dropped, since the board can't take one that long.
    is_too_long: bool,
    /// The task waits for the board to have it all: ask, don't wait for the next acknowledgement.
    is_flushed: bool,
    broken: Option<Broken>,
}

impl Progress {
    const fn new(opening: u32) -> Self {
        Self {
            opening,
            until: 0,
            done: 0,
            is_too_long: false,
            is_flushed: false,
            broken: None,
        }
    }
}

/// The [Progress] of a sink, changed in short critical sections.
struct ProgressCell(Mutex<Cell<Progress>>);

impl ProgressCell {
    const fn new() -> Self {
        Self(Mutex::new(Cell::new(Progress::new(0))))
    }

    fn get(&self) -> Progress {
        critical_section::with(|cs| self.0.borrow(cs).get())
    }

    /// Starts anew for a task that opens the sink, and gives the number of this opening.
    fn begin(&self) -> u32 {
        critical_section::with(|cs| {
            let cell = self.0.borrow(cs);
            let opening = cell.get().opening.wrapping_add(1);
            cell.set(Progress::new(opening));
            opening
        })
    }

    /// Changes it, unless another task has opened the sink since `opening`.
    fn change(&self, opening: u32, f: impl FnOnce(&mut Progress)) {
        critical_section::with(|cs| {
            let cell = self.0.borrow(cs);
            let mut progress = cell.get();
            if progress.opening == opening {
                f(&mut progress);
                cell.set(progress);
            }
        });
    }
}

/// What a record of a [Sink] starts with. It stays in front of the message's head: an item can be sent again.
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
struct Tag {
    /// The opening of the task that wrote it.
    opening: u32,
    units: u32,
}

impl Tag {
    const LEN: usize = 8;

    fn to_bytes(self) -> [u8; Self::LEN] {
        let both = (u64::from(self.opening) << 32) | u64::from(self.units);
        both.to_le_bytes()
    }

    fn read(record: &[u8]) -> Option<Self> {
        let both = u64::from_le_bytes(*record.first_chunk::<{ Self::LEN }>()?);
        Some(Self {
            // the upper and the lower half
            opening: (both >> 32) as u32,
            units: both as u32,
        })
    }

    /// Whether a task wrote it that had the sink before `opening`. Openings wrap.
    fn is_before(self, opening: u32) -> bool {
        let ago = opening.wrapping_sub(self.opening);
        ago != 0 && ago <= u32::MAX / 2
    }
}

/// Bytes of the item in a record.
fn item_len(record: &[u8]) -> usize {
    record.len().saturating_sub(SINK_HEAD_LEN + SINK_TAIL_LEN)
}

/// Drops the records of tasks that had the sink before `opening`. Those of a later one stay.
fn drop_old(ring: &RecordRing, opening: u32) {
    let Some(mut reader) = ring.reader() else {
        return;
    };
    while reader
        .record(0)
        .is_some_and(|record| Tag::read(record).is_none_or(|tag| tag.is_before(opening)))
    {
        reader.pop();
    }
}

/// The message of an item without the item.
struct Frame {
    /// The head, then the tail. The longer rest is what the writer needs for a while.
    bytes: [u8; Self::LEN],
    head_len: usize,
}

impl Frame {
    const LEN: usize = HEAD_LEN_MAX + 8;

    /// Of a write to a plain sink; `None` when the head is too long.
    fn plain(path: &[ResourceIndex]) -> Option<Self> {
        Self::new(|out| {
            let wr = RequestWriter::new(out, 0, Priority::NORMAL, path, PlainKind::Write(&[]))?;
            Ok(wr.finish()?.len())
        })
    }

    /// Of a write to a credit sink; `None` when the head is too long.
    fn credit(path: &[ResourceIndex], send: &SinkSend) -> Option<Self> {
        let kind = StreamKind::SinkWrite {
            units: send.wire_units(),
            pos: send.wire_pos(),
        };
        Self::new(|out| write_stream(out, 0, path, &kind, &[]))
    }

    fn new(write: impl FnOnce(&mut [u8]) -> Result<usize, shrink_wrap::Error>) -> Option<Self> {
        let mut bytes = [0; Self::LEN];
        let head_len = write(&mut bytes).ok()?.checked_sub(SINK_TAIL_LEN)?;
        (head_len <= HEAD_LEN_MAX).then_some(Self { bytes, head_len })
    }

    /// Bytes of the message of an item of `len` bytes.
    fn len_with(&self, len: usize) -> usize {
        self.head_len + len + SINK_TAIL_LEN
    }

    /// Writes it around the item of `len` bytes at [SINK_HEAD_LEN]; says where the message is.
    fn put(&self, out: &mut [u8], len: usize) -> Option<Range<usize>> {
        let (head, tail) = self.bytes.split_at_checked(self.head_len)?;
        let start = SINK_HEAD_LEN - self.head_len;
        let end = SINK_HEAD_LEN + len;
        out.get_mut(start..SINK_HEAD_LEN)?.copy_from_slice(head);
        *out.get_mut(end)? = *tail.first()?;
        Some(start..end + SINK_TAIL_LEN)
    }
}

/// What [Route::next] is asked with.
struct Ask<'a> {
    now_ms: u64,
    path: &'a [ResourceIndex],
    len_max: usize,
}

/// What the loop keeps of a sink. All zero at first, so that a `static` one is in `.bss`.
struct Sender<const ITEMS: usize> {
    tx: SinkTx<Marks<ITEMS>>,
    /// The opening it sends for, see [Progress].
    opening: u32,
    /// The number of the last session. The board may know it from before a reset of this side: then
    /// [opened](Self::opened) takes the next one.
    session: u32,
    /// Since when something waits for the board, in ms.
    waits_since: Option<u64>,
    /// Since when the board closes the sink again and again, in ms, while the task waits and no unit is acknowledged.
    closes_since: Option<u64>,
    /// The board closed it, or answered from another session: [lost](Self::lost) comes for that, not for the link.
    is_reopened: bool,
    /// When to ask the board where it is, while something waits.
    query_at: u64,
    /// Ask at once: the grant isn't known, or nothing else brings the acknowledgement that an item waits for.
    asks: bool,
    /// Something was sent since the board was asked.
    has_sent: bool,
    /// There is an item, and no credit or no mark for it.
    is_stuck: bool,
    /// [Route::next] found nothing to say since the last event.
    is_settled: bool,
    /// The sink is given up, and the task knows.
    is_over: bool,
    /// Of a plain sink: the oldest record is on its way out.
    is_leaving: bool,
}

impl<const ITEMS: usize> Sender<ITEMS> {
    const fn new() -> Self {
        // the real one comes with the first session
        let config = SinkConfig {
            query_interval_ms: 0,
            stall_timeout_ms: None,
        };
        Self {
            tx: SinkTx::with_store(config, Marks::new()),
            opening: 0,
            session: 0,
            waits_since: None,
            closes_since: None,
            is_reopened: false,
            query_at: 0,
            asks: false,
            has_sent: false,
            is_stuck: false,
            is_settled: false,
            is_over: false,
            is_leaving: false,
        }
    }

    /// The cursor to open the sink with: of the session it has, or of a new one.
    fn open(&mut self, opening: u32) -> StreamCursor {
        self.opening = opening;
        // the time isn't known here; `SinkTx::opened` sets it, and `due` isn't asked before
        if let Some(cursor) = self.tx.resume(0) {
            return cursor;
        }
        self.tx.config = TIMING;
        self.session = self.session.wrapping_add(1).max(1);
        self.tx.open(self.session, 0)
    }

    /// The board's answer to the open.
    fn opened(
        &mut self,
        now_ms: u64,
        value: &[u8],
        progress: &ProgressCell,
    ) -> Result<(), RouteEnd> {
        if self.is_over {
            return Ok(());
        }
        let answer = StreamOpened::from_ww_bytes(value)?;
        let capacity = answer.capacity.map(|capacity| capacity.get().0);
        let opened = Opened::from_wire(&answer);
        // `SinkTx` would go on from there when nothing waits for an acknowledgement: right for a restarted PC, here
        // it would skip data
        let is_ahead =
            self.tx.session() == Some(opened.session) && opened.live_from > self.tx.sent();
        if is_ahead && self.tx.sent() == 0 {
            // the board had a session of this number before this side was reset: take another one
            self.tx.closed();
            return self.reopen(now_ms, progress);
        }
        let acked = self.tx.acked();
        let result = if is_ahead {
            Err(SinkOpenError::Ahead {
                device_at: opened.live_from,
                sent: self.tx.sent(),
            })
        } else {
            self.tx.opened(&opened, capacity, now_ms)
        };
        match result {
            Ok(_) => {
                self.note_acked(acked);
                // the grant can have come before this answer, when it was no use
                self.asks = true;
                self.heard(now_ms);
                Ok(())
            }
            Err(SinkOpenError::Stale) => Err(RouteEnd(End::Failed(Failure::Malformed))),
            Err(SinkOpenError::SessionLost { .. } | SinkOpenError::Ahead { .. }) => {
                // it stays open until the task drops it, which closes it on the board too
                self.give_up(progress, Broken::SessionLost);
                Ok(())
            }
        }
    }

    /// An event of the open sink.
    fn receive(
        &mut self,
        now_ms: u64,
        event: &Routed<'_>,
        progress: &ProgressCell,
    ) -> Result<(), RouteEnd> {
        if self.is_over || event.kind != RoutedKind::Sideband {
            return Ok(());
        }
        let sideband = event.rest.clone().read::<StreamSideband>()?;
        let acked = self.tx.acked();
        match self.tx.on_sideband(&sideband, now_ms) {
            SinkSideband::Credit => {
                self.note_acked(acked);
                self.heard(now_ms);
                Ok(())
            }
            SinkSideband::DeviceClosed => self.reopen(now_ms, progress),
            SinkSideband::Other => Ok(()),
        }
    }

    /// The board has more than the `before` units: closing the sink didn't keep it from going on.
    fn note_acked(&mut self, before: u64) {
        if self.tx.acked() > before {
            self.closes_since = None;
        }
    }

    /// The board wants the sink opened again. One that does nothing else for too long, while the task waits, stalls
    /// it: then it stays open until the task drops it.
    fn reopen(&mut self, now_ms: u64, progress: &ProgressCell) -> Result<(), RouteEnd> {
        let Progress { until, done, .. } = progress.get();
        if until > done {
            let since = *self.closes_since.get_or_insert(now_ms);
            if Some(now_ms.saturating_sub(since)) >= TIMING.stall_timeout_ms {
                self.give_up(progress, Broken::Stalled);
                return Ok(());
            }
        } else {
            self.closes_since = None;
        }
        self.is_reopened = true;
        Err(RouteEnd(End::Again))
    }

    /// The board said where it is.
    fn heard(&mut self, now_ms: u64) {
        self.query_at = now_ms.saturating_add(TIMING.query_interval_ms);
        self.has_sent &= !self.tx.all_acked();
        self.is_stuck = false;
        self.is_settled = false;
    }

    /// The sink isn't open anymore. Its session and what the board doesn't have yet stay if `is_kept`.
    fn lost(&mut self, is_kept: bool) {
        self.waits_since = None;
        // only a lost link gives the board new time
        if !(core::mem::take(&mut self.is_reopened) && is_kept) {
            self.closes_since = None;
        }
        self.asks = false;
        self.has_sent = false;
        self.is_stuck = false;
        self.is_settled = false;
        // sent again: nobody knows whether it went out
        self.is_leaving = false;
        if is_kept {
            self.tx.link_lost();
        } else {
            self.tx.closed();
            self.tx.store_mut().clear();
            self.is_over = false;
        }
    }

    /// There is an item that has to wait. `is_for_ack`: for an acknowledgement, not for credit, which the board gives
    /// by itself.
    fn wait(&mut self, is_for_ack: bool) {
        self.is_stuck = true;
        self.asks |= is_for_ack && self.has_sent;
    }

    fn give_up(&mut self, progress: &ProgressCell, why: Broken) {
        self.is_over = true;
        progress.change(self.opening, |progress| progress.broken = Some(why));
    }

    /// Whether there is something to do, when `has_data` says whether there is an item that was never sent.
    fn has_work(&self, has_data: bool, progress: &Progress) -> bool {
        !self.is_over
            && (!self.is_settled
                || (has_data && !self.is_stuck)
                || (self.has_sent && !self.is_stuck && progress.is_flushed))
    }

    fn poll_timeout(&self) -> Option<u64> {
        if self.is_over {
            return None;
        }
        self.waits_since
            .map(|_| self.query_at.saturating_mul(US_PER_MS))
    }

    /// Whether the board made no progress for too long, while something waited for it. It is found with a query, which
    /// a waiting sink sends every second.
    fn has_stalled(&mut self, now_ms: u64) -> bool {
        let waited = |since| now_ms.saturating_sub(since);
        // `SinkTx` counts from the last progress, also when nothing waited since; and anew from each open
        let is_stalled = self.waits_since.map(waited) >= TIMING.stall_timeout_ms
            && self.tx.due(now_ms) == Some(SinkDue::Stalled);
        let is_closing =
            self.waits_since.is_some() && self.closes_since.map(waited) >= TIMING.stall_timeout_ms;
        is_stalled || is_closing
    }

    /// Sent before, and to be sent again.
    fn again(&mut self) -> Option<SinkSend> {
        let send = self.tx.next_again();
        // it waits for credit
        self.is_stuck = send.is_none() && self.tx.resending();
        send
    }

    /// The next item from the ring that goes out. Drops those the board has, and those it can't take.
    fn next_record<'r>(
        &mut self,
        ring: &'r RecordRing,
        progress: &ProgressCell,
        door: &Door,
        ask: &Ask<'_>,
    ) -> Option<RouteMessage<'r>> {
        let mut reader = ring.reader()?;
        let mut done = 0;
        for _ in 0..self.tx.store_mut().take_popped() {
            reader.pop();
            done += 1;
        }
        let mut is_too_long = false;
        let picked = loop {
            match self.pick(&reader, ask) {
                Pick::Send(send, frame) => break Some((send, frame)),
                Pick::Nothing => break None,
                Pick::TooLong => {
                    reader.pop();
                    done += 1;
                    is_too_long = true;
                }
            }
        };
        if done > 0 {
            progress.change(self.opening, |progress| {
                progress.done += done;
                progress.is_too_long |= is_too_long;
            });
            door.wake();
        }
        let (send, frame) = picked?;
        self.has_sent = true;
        self.is_settled = false;
        let record = reader.record_mut(send.at)?;
        let len = item_len(record);
        let range = frame.put(record, len)?;
        Some(RouteMessage(Place::Record {
            reader,
            nth: send.at,
            range,
        }))
    }

    fn pick(&mut self, reader: &Reader<'_>, ask: &Ask<'_>) -> Pick {
        if let Some(send) = self.again() {
            return match Frame::credit(ask.path, &send) {
                Some(frame) => Pick::Send(send, frame),
                None => Pick::Nothing,
            };
        }
        if self.is_stuck {
            return Pick::Nothing;
        }
        let at = usize::from(self.tx.store().len);
        let Some(record) = reader.record(at) else {
            return Pick::Nothing;
        };
        let Some(tag) = Tag::read(record).filter(|tag| tag.opening == self.opening) else {
            return Pick::Nothing;
        };
        let len = item_len(record);
        let send = SinkSend {
            at,
            item: SinkItem {
                pos: self.tx.sent(),
                units: tag.units,
                len: u32::try_from(len).unwrap_or(u32::MAX),
            },
        };
        let frame = Frame::credit(ask.path, &send).filter(|f| f.len_with(len) <= ask.len_max);
        let taken = match &frame {
            Some(_) => self.tx.next_new(len, tag.units.into()).ok(),
            None => None,
        };
        match (taken, frame) {
            (Some(Some(send)), Some(frame)) => Pick::Send(send, frame),
            // the marks are of the records in front, so it has to be the oldest one to go
            (None, _) if at == 0 => Pick::TooLong,
            (None, _) => {
                self.wait(true);
                Pick::Nothing
            }
            _ => {
                self.wait(!self.tx.store().has_room(len));
                Pick::Nothing
            }
        }
    }

    /// The next item of a plain sink. Its record goes when the loop asks for the one after.
    fn next_plain<'r>(
        &mut self,
        ring: &'r RecordRing,
        progress: &ProgressCell,
        door: &Door,
        ask: &Ask<'_>,
    ) -> Option<RouteMessage<'r>> {
        let mut reader = ring.reader()?;
        let mut done = 0;
        if core::mem::take(&mut self.is_leaving) {
            reader.pop();
            done += 1;
        }
        let mut is_too_long = false;
        let mut picked = None;
        while let Some(record) = reader.record(0) {
            if Tag::read(record).is_none_or(|tag| tag.opening != self.opening) {
                break;
            }
            let len = item_len(record);
            picked = Frame::plain(ask.path)
                .filter(|frame| frame.len_with(len) <= ask.len_max)
                .map(|frame| (frame, len));
            if picked.is_some() {
                break;
            }
            reader.pop();
            done += 1;
            is_too_long = true;
        }
        if done > 0 {
            progress.change(self.opening, |progress| {
                progress.done += done;
                progress.is_too_long |= is_too_long;
            });
            door.wake();
        }
        let (frame, len) = picked?;
        let range = frame.put(reader.record_mut(0)?, len)?;
        self.is_leaving = true;
        Some(RouteMessage(Place::Record {
            reader,
            nth: 0,
            range,
        }))
    }

    /// Asks the board where it is, when it is time or nothing else tells. Called when there is no item to send.
    fn next_query<'r>(
        &mut self,
        ask: &Ask<'_>,
        is_flushed: bool,
        scratch: &mut [u8],
    ) -> Option<RouteMessage<'r>> {
        let waits = self.is_stuck || !self.tx.all_acked();
        let is_due = waits && self.waits_since.is_some() && ask.now_ms >= self.query_at;
        let is_unsure = self.has_sent && !self.is_stuck && is_flushed;
        if self.asks || is_due || is_unsure {
            self.asks = false;
            self.has_sent = false;
            self.query_at = ask.now_ms.saturating_add(TIMING.query_interval_ms);
            let query = StreamKind::Sideband(self.tx.query_now(ask.now_ms));
            let len_max = ask.len_max.min(scratch.len());
            let out = scratch.get_mut(..len_max)?;
            if let Ok(len) = write_stream(out, 0, ask.path, &query, &[]) {
                return Some(RouteMessage(Place::Scratch(len)));
            }
        }
        self.is_settled = true;
        if !waits {
            self.waits_since = None;
            self.closes_since = None;
        } else if self.waits_since.is_none() {
            self.waits_since = Some(ask.now_ms);
            self.query_at = ask.now_ms.saturating_add(TIMING.query_interval_ms);
        }
        None
    }
}

/// What [Sender::pick] found in the ring.
enum Pick {
    Send(SinkSend, Frame),
    /// The oldest item is longer than the board takes.
    TooLong,
    Nothing,
}

/// The message that closes a sink.
fn write_close(path: &[ResourceIndex], out: &mut [u8]) -> Result<usize, shrink_wrap::Error> {
    let close = StreamKind::Sideband(StreamSideband::Close);
    write_stream(out, 0, path, &close, &[])
}

/// The open of a credit sink. The board refuses one without a cursor.
fn write_open(
    seq: u32,
    path: &[ResourceIndex],
    resume: Option<StreamCursor>,
    out: &mut [u8],
) -> Result<usize, shrink_wrap::Error> {
    let kind = StreamKind::Open {
        resume,
        max_age: None,
        raw: true,
    };
    write_stream(out, seq, path, &kind, &[])
}

/// A sink to write, for a `static`: items wait in `BYTES` bytes until the board has them, each with 34 bytes in front
/// and one behind. `ITEMS` of them can be on their way, 0 is enough for a plain sink.
///
/// - Its loop has it in its list: [PeerLink::with_routes](super::PeerLink::with_routes).
/// - The generated method opens it, for one task at a time. Dropping the [SinkWriter] closes it; await
///   [flush](SinkWriter::flush) first.
///
/// After a lost link the loop opens it again, and a credit sink goes on where the board is. A plain sink sends the item
/// again whose message was on its way: the board can get that one twice.
pub struct Sink<S: SinkOf, const BYTES: usize, const ITEMS: usize = 8> {
    door: Door,
    records: RecordRing<[u8; BYTES]>,
    /// Of the loop.
    sender: LendCell<Sender<ITEMS>>,
    /// In items.
    progress: ProgressCell,
    sink: PhantomData<fn() -> S>,
}

impl<S: SinkOf, const BYTES: usize, const ITEMS: usize> Sink<S, BYTES, ITEMS> {
    /// A sink that isn't open.
    #[expect(
        clippy::new_without_default,
        reason = "a static is made by a const fn, which a `Default` can't be"
    )]
    pub const fn new() -> Self {
        const {
            assert!(
                ITEMS > 0 || !<S::Flow as SinkFlow>::IS_CREDIT,
                "a credit sink has at least one item on its way"
            );
        }
        Self {
            door: Door::new(),
            records: RecordRing::new(),
            sender: LendCell::new(Sender::new()),
            progress: ProgressCell::new(),
            sink: PhantomData,
        }
    }

    fn ring(&self) -> &RecordRing {
        &self.records
    }
}

impl<S: SinkOf, const BYTES: usize, const ITEMS: usize> sealed::Sealed for Sink<S, BYTES, ITEMS> {}

impl<S: SinkOf, const BYTES: usize, const ITEMS: usize> Route for Sink<S, BYTES, ITEMS> {
    fn door(&self) -> &Door {
        &self.door
    }

    /// `StreamKind::Open` with the cursor of [SinkTx::open], after a lost link of [SinkTx::resume]. A plain sink has
    /// no session: its open is `StreamSideband::Open`.
    fn write_open(
        &self,
        seq: u32,
        path: &[ResourceIndex],
        out: &mut [u8],
    ) -> Result<usize, shrink_wrap::Error> {
        let opening = self.progress.get().opening;
        let mut sender = self.sender.lend();
        if S::Flow::IS_CREDIT {
            let resume = sender.as_mut().map(|sender| sender.open(opening));
            return write_open(seq, path, resume, out);
        }
        if let Some(sender) = &mut sender {
            sender.opening = opening;
        }
        let open = StreamKind::Sideband(StreamSideband::Open);
        write_stream(out, seq, path, &open, &[])
    }

    fn opened(&self, now: u64, value: &[u8]) -> Result<(), RouteEnd> {
        if S::Flow::IS_CREDIT
            && let Some(mut sender) = self.sender.lend()
        {
            return sender.opened(now / US_PER_MS, value, &self.progress);
        }
        Ok(())
    }

    /// `StreamSideband::Close`.
    fn write_close(
        &self,
        path: &[ResourceIndex],
        out: &mut [u8],
    ) -> Result<usize, shrink_wrap::Error> {
        write_close(path, out)
    }

    /// Records of the next task can be in the ring already: only older ones go.
    fn lost(&self, is_kept: bool) {
        if let Some(mut sender) = self.sender.lend() {
            sender.lost(is_kept);
        }
        if !is_kept {
            drop_old(self.ring(), self.progress.get().opening);
            // the next task can wait for the room
            self.door.wake();
        }
    }

    /// The sideband of the board, for [SinkTx::on_sideband]; a plain sink only knows `Close`.
    fn receive(&self, now: u64, event: &mut Routed<'_>) -> Result<(), RouteEnd> {
        if S::Flow::IS_CREDIT {
            return match self.sender.lend() {
                Some(mut sender) => {
                    let result = sender.receive(now / US_PER_MS, event, &self.progress);
                    if sender.is_over {
                        self.door.wake();
                    }
                    result
                }
                None => Ok(()),
            };
        }
        if event.kind == RoutedKind::Sideband
            && event.rest.clone().read::<StreamSideband>()? == StreamSideband::Close
        {
            return Err(RouteEnd(End::Closed));
        }
        Ok(())
    }

    fn has_work(&self) -> bool {
        let Some(sender) = self.sender.lend() else {
            return false;
        };
        let records = self.ring().len();
        if S::Flow::IS_CREDIT {
            let has_data = records > usize::from(sender.tx.store().len);
            return sender.has_work(has_data, &self.progress.get());
        }
        records > 0
    }

    /// An item again, a new one, or a query. An item is a `Place::Record`.
    fn next<'r>(
        &'r self,
        now: u64,
        path: &[ResourceIndex],
        len_max: usize,
        scratch: &mut [u8],
    ) -> Option<RouteMessage<'r>> {
        let ask = Ask {
            now_ms: now / US_PER_MS,
            path,
            len_max,
        };
        let (ring, progress) = (self.ring(), &self.progress);
        let mut sender = self.sender.lend()?;
        if !S::Flow::IS_CREDIT {
            return sender.next_plain(ring, progress, &self.door, &ask);
        }
        if sender.is_over {
            return None;
        }
        if sender.has_stalled(ask.now_ms) {
            sender.give_up(progress, Broken::Stalled);
            self.door.wake();
            return None;
        }
        let item = sender.next_record(ring, progress, &self.door, &ask);
        item.or_else(|| sender.next_query(&ask, progress.get().is_flushed, scratch))
    }

    fn poll_timeout(&self) -> Option<u64> {
        if !S::Flow::IS_CREDIT {
            return None;
        }
        self.sender.lend()?.poll_timeout()
    }
}

/// Where the bytes of a [SinkFrom] come from.
pub trait SinkSource: Send + 'static {
    /// Writes the bytes at `at` into `out`, and returns how many: less than `out` only at the end of the data,
    /// which ends the sink with [SinkError::SourceEnded]: [send_until](SinkFeed::send_until) went too far. The same
    /// position can be asked for again, and gives the same bytes. The loop calls it: it must not take long.
    fn read(&mut self, at: u64, out: &mut [u8]) -> usize;
}

impl<F: FnMut(u64, &mut [u8]) -> usize + Send + 'static> SinkSource for F {
    fn read(&mut self, at: u64, out: &mut [u8]) -> usize {
        self(at, out)
    }
}

/// A credit sink of bytes that are read from `F` when they are sent, for a `static`: RAM holds one message, in `BYTES`
/// bytes, 33 of them for what is around the data. `ITEMS` of them can be on their way.
///
/// Used as a [Sink]; its task has a [SinkFeed].
pub struct SinkFrom<S: SinkOf<Flow = CreditSink>, F, const BYTES: usize, const ITEMS: usize = 8> {
    door: Door,
    /// Of the loop.
    source: LendCell<(Sender<ITEMS>, F)>,
    message: LendCell<[u8; BYTES]>,
    /// Up to where the task wants the data sent, and up to where the board has it.
    progress: ProgressCell,
    sink: PhantomData<fn() -> S>,
}

impl<S: SinkOf<Flow = CreditSink>, F, const BYTES: usize, const ITEMS: usize>
    SinkFrom<S, F, BYTES, ITEMS>
{
    /// Bytes of data in one message at most.
    const DATA_LEN: usize = BYTES.saturating_sub(SINK_HEAD_LEN + SINK_TAIL_LEN);

    /// A sink that isn't open.
    pub const fn new(source: F) -> Self {
        const {
            assert!(S::IS_BYTES, "only a sink of bytes is read at a position");
            assert!(Self::DATA_LEN > 0, "a message has at least 34 bytes");
            assert!(ITEMS > 0, "at least one message is on its way");
        }
        Self {
            door: Door::new(),
            source: LendCell::new((Sender::new(), source)),
            message: LendCell::new([0; BYTES]),
            progress: ProgressCell::new(),
            sink: PhantomData,
        }
    }
}

impl<S: SinkOf<Flow = CreditSink>, F, const BYTES: usize, const ITEMS: usize> sealed::Sealed
    for SinkFrom<S, F, BYTES, ITEMS>
{
}

impl<S: SinkOf<Flow = CreditSink>, F: SinkSource, const BYTES: usize, const ITEMS: usize>
    SinkFrom<S, F, BYTES, ITEMS>
{
    /// The next piece of the data, again or for the first time. `Err`: the source has less than it should, or no
    /// message fits.
    fn next_piece<'r>(
        &'r self,
        sender: &mut Sender<ITEMS>,
        source: &mut F,
        until: u64,
        ask: &Ask<'_>,
    ) -> Result<Option<RouteMessage<'r>>, Broken> {
        let send = match sender.again() {
            Some(send) => send,
            None if sender.is_stuck => return Ok(None),
            None => match Self::new_piece(sender, until, ask)? {
                Some(send) => send,
                None => return Ok(None),
            },
        };
        sender.has_sent = true;
        sender.is_settled = false;
        let len = send.item.len as usize;
        let frame = Frame::credit(ask.path, &send).ok_or(Broken::TooLong)?;
        let Some(mut message) = self.message.lend() else {
            return Ok(None);
        };
        let end = SINK_HEAD_LEN + len;
        let Some(data) = message.get_mut(SINK_HEAD_LEN..end) else {
            return Ok(None);
        };
        if source.read(send.item.pos, data) < len {
            return Err(Broken::SourceEnded);
        }
        let range = frame.put(&mut *message, len);
        Ok(range.map(|range| {
            let bytes = message.into_slice();
            RouteMessage(Place::Own { bytes, range })
        }))
    }

    /// Takes the next bytes in front of `until`: as many as a message holds, but at most half of what the board can
    /// have, so that one is on its way while it works on another. `Err`: no message fits.
    fn new_piece(
        sender: &mut Sender<ITEMS>,
        until: u64,
        ask: &Ask<'_>,
    ) -> Result<Option<SinkSend>, Broken> {
        let left = until.saturating_sub(sender.tx.sent());
        if left == 0 {
            return Ok(None);
        }
        let half = sender.tx.window().div_ceil(2);
        let most = u32::try_from(Self::DATA_LEN).unwrap_or(u32::MAX).min(half);
        let most = u32::try_from(left).unwrap_or(u32::MAX).min(most);
        let longest = SinkSend {
            at: 0,
            item: SinkItem {
                pos: sender.tx.sent(),
                units: most,
                len: most,
            },
        };
        let frame = Frame::credit(ask.path, &longest).ok_or(Broken::TooLong)?;
        let room = ask.len_max.saturating_sub(frame.len_with(0));
        if room == 0 {
            return Err(Broken::TooLong);
        }
        let len = room.min(most as usize);
        let send = if len == 0 {
            None
        } else {
            // a piece is never longer than the board's buffer
            sender.tx.next_new(len, len as u64).ok().flatten()
        };
        if send.is_none() {
            sender.wait(!sender.tx.store().has_room(len));
        }
        Ok(send)
    }
}

/// The same session as of a [Sink], with other bytes; what they share is in `Sender`.
impl<S: SinkOf<Flow = CreditSink>, F: SinkSource, const BYTES: usize, const ITEMS: usize> Route
    for SinkFrom<S, F, BYTES, ITEMS>
{
    fn door(&self) -> &Door {
        &self.door
    }

    fn write_open(
        &self,
        seq: u32,
        path: &[ResourceIndex],
        out: &mut [u8],
    ) -> Result<usize, shrink_wrap::Error> {
        let opening = self.progress.get().opening;
        let resume = self.source.lend().map(|mut state| state.0.open(opening));
        write_open(seq, path, resume, out)
    }

    fn opened(&self, now: u64, value: &[u8]) -> Result<(), RouteEnd> {
        match self.source.lend() {
            Some(mut state) => state.0.opened(now / US_PER_MS, value, &self.progress),
            None => Ok(()),
        }
    }

    fn write_close(
        &self,
        path: &[ResourceIndex],
        out: &mut [u8],
    ) -> Result<usize, shrink_wrap::Error> {
        write_close(path, out)
    }

    fn lost(&self, is_kept: bool) {
        if let Some(mut state) = self.source.lend() {
            state.0.lost(is_kept);
        }
    }

    fn receive(&self, now: u64, event: &mut Routed<'_>) -> Result<(), RouteEnd> {
        match self.source.lend() {
            Some(mut state) => {
                let result = state.0.receive(now / US_PER_MS, event, &self.progress);
                if state.0.is_over {
                    self.door.wake();
                }
                result
            }
            None => Ok(()),
        }
    }

    fn has_work(&self) -> bool {
        let Some(state) = self.source.lend() else {
            return false;
        };
        let progress = self.progress.get();
        let has_data = progress.until > state.0.tx.sent();
        state.0.has_work(has_data, &progress)
    }

    /// An item is a `Place::Own`: its head and the source's bytes, written into `message`.
    fn next<'r>(
        &'r self,
        now: u64,
        path: &[ResourceIndex],
        len_max: usize,
        scratch: &mut [u8],
    ) -> Option<RouteMessage<'r>> {
        let ask = Ask {
            now_ms: now / US_PER_MS,
            path,
            len_max,
        };
        let mut state = self.source.lend()?;
        let (sender, source) = &mut *state;
        let progress = self.progress.get();
        if sender.is_over || progress.opening != sender.opening {
            return None;
        }
        let acked = sender.tx.acked();
        if acked != progress.done {
            self.progress
                .change(sender.opening, |progress| progress.done = acked);
            self.door.wake();
        }
        let piece = if sender.has_stalled(ask.now_ms) {
            Err(Broken::Stalled)
        } else {
            self.next_piece(sender, source, progress.until, &ask)
        };
        match piece {
            Ok(Some(message)) => Some(message),
            Ok(None) => sender.next_query(&ask, progress.is_flushed, scratch),
            Err(why) => {
                sender.give_up(&self.progress, why);
                self.door.wake();
                None
            }
        }
    }

    fn poll_timeout(&self) -> Option<u64> {
        self.source.lend()?.0.poll_timeout()
    }
}

/// Why a sink takes nothing more, or not this item.
#[derive(Clone, Debug, PartialEq)]
#[cfg_attr(feature = "defmt", derive(defmt::Format))]
pub enum SinkError {
    /// The item is longer than the ring. The next one can fit.
    ///
    /// From [flush](SinkWriter::flush): an item sent before was longer than the board's buffer or its longest message,
    /// so it was left out. The board has the others.
    ///
    /// From [send_until](SinkFeed::send_until): the sink's path leaves no room for data in a message. Every further
    /// call returns the same.
    TooLong,
    /// No units, or more than a board can grant.
    BadUnits,
    /// The board has another session: it restarted, or the sink was taken over. What it had is gone; open the sink
    /// again and start anew.
    SessionLost,
    /// The board took nothing for as long as its buffer may be full, or did nothing but close the sink for that long.
    Stalled,
    /// The source of a [SinkFrom] has less data than was to be sent.
    SourceEnded,
    /// The sink ended.
    Ended(RouteError),
}

impl From<SinkTxError> for SinkError {
    fn from(e: SinkTxError) -> Self {
        match e {
            SinkTxError::ItemTooBig { .. } => Self::TooLong,
            SinkTxError::BadUnits { .. } => Self::BadUnits,
        }
    }
}

impl From<Broken> for SinkError {
    fn from(why: Broken) -> Self {
        match why {
            Broken::SessionLost => Self::SessionLost,
            Broken::Stalled => Self::Stalled,
            Broken::SourceEnded => Self::SourceEnded,
            Broken::TooLong => Self::TooLong,
        }
    }
}

/// Why nothing more goes to the board; `None` while something does.
fn end_of(progress: &Progress, ticket: &Ticket<'_>) -> Option<SinkError> {
    // the loop's own reason says more than that the route ended
    let broken = progress.broken.map(SinkError::from);
    broken.or_else(|| ticket.end().map(SinkError::Ended))
}

/// The task's side of an open [Sink]. Dropping it closes the sink: what the board doesn't have yet is not sent.
pub struct SinkWriter<'p, S: SinkOf> {
    /// In front of `ticket`: dropped first, so that the next writer finds the ring free.
    records: Writer<'p>,
    ticket: Ticket<'p>,
    ring: &'p RecordRing,
    progress: &'p ProgressCell,
    opening: u32,
    sink: PhantomData<fn() -> S>,
}

impl<S: SinkOf> SinkWriter<'_, S> {
    /// Waits until the ring has room, and puts the item there. The loop sends it.
    ///
    /// The future can be dropped at any time: the item is in the ring whole, or not at all.
    ///
    /// # Errors
    ///
    /// See [SinkError].
    pub async fn send(&mut self, item: &S::Item<'_>) -> Result<(), SinkError> {
        self.push(item, None).await
    }

    /// [send](Self::send) for an item of `units` units, e.g. a batch of samples; of a credit sink that isn't one of
    /// bytes.
    ///
    /// # Errors
    ///
    /// See [SinkError]; [SinkError::BadUnits] also for a sink without units of its own: a plain one, or one of bytes.
    pub async fn send_units(&mut self, item: &S::Item<'_>, units: u32) -> Result<(), SinkError> {
        let has_units = S::Flow::IS_CREDIT && !S::IS_BYTES;
        if !has_units || units == 0 || units > MAX_WINDOW {
            return Err(SinkError::BadUnits);
        }
        self.push(item, Some(units)).await
    }

    /// Puts an item into the ring. Without `units` it has one, or as many as bytes.
    async fn push(&mut self, item: &S::Item<'_>, units: Option<u32>) -> Result<(), SinkError> {
        poll_fn(|cx| {
            self.ticket.park(cx);
            if let Some(end) = end_of(&self.progress.get(), &self.ticket) {
                return Poll::Ready(Err(end));
            }
            match self.try_push(item, units) {
                Ok(Pushed::Stored) => {
                    self.progress.change(self.opening, |progress| {
                        progress.until += 1;
                        progress.is_flushed = false;
                    });
                    self.ticket.wake_loop();
                    Poll::Ready(Ok(()))
                }
                Ok(Pushed::TooLong) => Poll::Ready(Err(SinkError::TooLong)),
                // nobody starts this ring anew
                Ok(Pushed::Full | Pushed::Stale) => Poll::Pending,
                Err(e) => Poll::Ready(Err(e)),
            }
        })
        .await
    }

    fn try_push(&mut self, item: &S::Item<'_>, units: Option<u32>) -> Result<Pushed, SinkError> {
        let opening = self.opening;
        let mut is_empty = false;
        let mut write = |out: &mut [u8]| {
            let (front, rest) = out.split_at_mut_checked(SINK_HEAD_LEN)?;
            let len = item.to_ww_bytes(rest).ok()?.len();
            if len + SINK_TAIL_LEN > rest.len() {
                return None;
            }
            let units = match units {
                Some(units) => units,
                None if S::Flow::IS_CREDIT && S::IS_BYTES => {
                    is_empty = len == 0;
                    u32::try_from(len).ok().filter(|len| *len > 0)?
                }
                None => 1,
            };
            let tag = Tag { opening, units };
            *front.first_chunk_mut::<{ Tag::LEN }>()? = tag.to_bytes();
            Some(SINK_HEAD_LEN + len + SINK_TAIL_LEN)
        };
        let pushed = self.records.push_with(self.ring.epoch(), &mut write);
        if is_empty {
            // no bytes have no position
            return Err(SinkError::BadUnits);
        }
        Ok(pushed)
    }

    /// Waits until the board has every item; a plain sink until all are sent.
    ///
    /// # Errors
    ///
    /// See [SinkError].
    pub async fn flush(&mut self) -> Result<(), SinkError> {
        self.progress
            .change(self.opening, |progress| progress.is_flushed = true);
        self.ticket.wake_loop();
        poll_fn(|cx| {
            self.ticket.park(cx);
            // the end before the progress: what the board has by then counts
            let end = self.ticket.end();
            let progress = self.progress.get();
            if let Some(why) = progress.broken {
                return Poll::Ready(Err(why.into()));
            }
            if progress.done != progress.until {
                return end.map_or(Poll::Pending, |end| Poll::Ready(Err(SinkError::Ended(end))));
            }
            if progress.is_too_long {
                self.progress
                    .change(self.opening, |progress| progress.is_too_long = false);
                return Poll::Ready(Err(SinkError::TooLong));
            }
            Poll::Ready(Ok(()))
        })
        .await
    }

    /// Whether the board has the sink open: `false` before its answer, and while there is no link.
    pub fn is_open(&self) -> bool {
        self.ticket.is_open()
    }
}

/// The task's side of an open [SinkFrom]. Dropping it closes the sink.
pub struct SinkFeed<'p> {
    progress: &'p ProgressCell,
    opening: u32,
    ticket: Ticket<'p>,
}

impl SinkFeed<'_> {
    /// Has the loop send the bytes up to the position `end`, and waits until the board has them all.
    ///
    /// The future can be dropped at any time: the loop goes on, and another call waits for the rest.
    ///
    /// # Errors
    ///
    /// See [SinkError].
    pub async fn send_until(&mut self, end: u64) -> Result<(), SinkError> {
        self.progress.change(self.opening, |progress| {
            progress.until = progress.until.max(end);
            progress.is_flushed = true;
        });
        self.ticket.wake_loop();
        poll_fn(|cx| {
            self.ticket.park(cx);
            // the end before the progress: what the board has by then counts
            let ended = self.ticket.end();
            let progress = self.progress.get();
            if let Some(why) = progress.broken {
                return Poll::Ready(Err(why.into()));
            }
            if progress.done >= end {
                return Poll::Ready(Ok(()));
            }
            ended.map_or(Poll::Pending, |end| Poll::Ready(Err(SinkError::Ended(end))))
        })
        .await
    }

    /// Up to where the board has the data.
    pub fn acked(&self) -> u64 {
        self.progress.get().done
    }

    /// Whether the board has the sink open: `false` before its answer, and while there is no link.
    pub fn is_open(&self) -> bool {
        self.ticket.is_open()
    }
}

impl<'p, C> Caller<'p, C> {
    /// Opens `sink` at `path`; generated methods call this. A credit sink starts a new session at position 0.
    ///
    /// # Errors
    ///
    /// [RouteError::InUse] while another task writes it.
    pub fn open_sink<S: SinkOf, const N: usize, const BYTES: usize, const ITEMS: usize>(
        self,
        sink: &'p Sink<S, BYTES, ITEMS>,
        path: [ResourceIndex; N],
        since: Option<WireVersion>,
    ) -> Result<SinkWriter<'p, S>, RouteError> {
        let ring = sink.ring();
        let mut held = None;
        let path = RoutePath::new(path);
        let ticket = sink.door.open(self.pool, path, since, || {
            let records = ring.writer().ok_or(RouteError::InUse)?;
            held = Some((records, sink.progress.begin()));
            Ok(())
        })?;
        let (records, opening) = held.ok_or(RouteError::InUse)?;
        Ok(SinkWriter {
            records,
            ticket,
            ring,
            progress: &sink.progress,
            opening,
            sink: PhantomData,
        })
    }

    /// Opens `sink` at `path`, whose bytes come from its source; generated methods call this.
    ///
    /// # Errors
    ///
    /// [RouteError::InUse] while another task feeds it.
    pub fn open_sink_from<S, F, const N: usize, const BYTES: usize, const ITEMS: usize>(
        self,
        sink: &'p SinkFrom<S, F, BYTES, ITEMS>,
        path: [ResourceIndex; N],
        since: Option<WireVersion>,
    ) -> Result<SinkFeed<'p>, RouteError>
    where
        S: SinkOf<Flow = CreditSink>,
        F: SinkSource,
    {
        let mut opening = 0;
        let path = RoutePath::new(path);
        let ticket = sink.door.open(self.pool, path, since, || {
            opening = sink.progress.begin();
            Ok(())
        })?;
        Ok(SinkFeed {
            progress: &sink.progress,
            opening,
            ticket,
        })
    }
}

#[cfg(test)]
mod tests;
