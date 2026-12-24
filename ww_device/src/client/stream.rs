//! Streams of a board: its items go through a ring in a `static`, from the loop to the task that reads them.
//!
//! ```ignore
//! static TEMPS: Stream<request::temps::Open, 256> = Stream::new();
//! static ROUTES: [&dyn Route; 1] = [&TEMPS];
//!
//! let mut temps = thermo.temps(&TEMPS, Millis::new(100))?;
//! loop {
//!     match temps.next().await {
//!         Ok(temp) => show(temp),
//!         Err(StreamError::Missed(missed)) => count(missed),
//!         Err(e) => break,
//!     }
//! }
//! ```
//!
//! # What is in the ring
//!
//! A record per thing the task is told, in the order it happened: the board's answer to the open, an item, a gap. The
//! first byte says which. A counted or reliable item has its position and units in front, for the acknowledgement.
//!
//! A full ring drops the newest item and counts it; the count goes into the ring as a gap, in front of the next item
//! that fits. A reliable stream loses none: the ring is its window, and an item without room is asked for again.

use core::cell::Cell;
use core::future::poll_fn;
use core::marker::PhantomData;
use core::task::Poll;

use critical_section::Mutex;
use wire_weaver::Priority;
use wire_weaver::shrink_wrap::tail_bytes::TailBytes;
use wire_weaver::shrink_wrap::{self, BufReader, DeserializeShrinkWrap};
use ww_client_server::builder::{RequestWriter, StreamKind};
use ww_client_server::request::RequestInfo;
use ww_client_server::stream::{StreamCursor, StreamOpened};
use ww_client_server::util::{Routed, RoutedKind};
use ww_client_server::ww_si::Bytes;
use ww_client_server::{ResourceIndex, StreamSideband};
use ww_link::WireVersion;
use ww_stream::rx::{Cause, Delivery, Receiver};

use super::error::Failure;
use super::lend::LendCell;
use super::ring::{Pushed, Reader, RecordRing, Writer};
use super::route::{ArgsCell, Door, End, Place, RouteEnd, RouteMessage, RoutePath, Ticket, sealed};
use super::{Caller, Route, RouteError};

/// A stream of an API; a generated client implements it for the stream's `request::<name>::Open`.
pub trait StreamOf: RequestInfo + Sync {
    /// An item, borrowed from the ring. The bytes of a stream of bytes are `TailBytes`.
    type Item<'i>: DeserializeShrinkWrap<'i>;
    /// How it is delivered: [PlainStream], [CountedStream] or [ReliableStream].
    type Delivery: StreamDelivery;
}

/// How a stream is delivered. A type, so that a client of plain streams has no code for positions.
///
/// The hidden methods are what the loop does where the kinds differ; what they share is in [Stream].
pub trait StreamDelivery: sealed::Sealed + Sync + 'static {
    /// What the loop keeps to receive it.
    #[doc(hidden)]
    type State: Send;
    #[doc(hidden)]
    const STATE: Self::State;

    /// The loop's half of an open, for a ring of `ring` bytes: where to go on. `is_new`: it starts anew.
    #[doc(hidden)]
    fn resume(state: &mut Self::State, is_new: bool, ring: usize) -> Option<StreamCursor>;

    /// The board has it open, again unless `is_new`: puts the gaps into the ring.
    #[doc(hidden)]
    fn opened(
        state: &mut Self::State,
        opened: &StreamOpened<'_>,
        is_new: bool,
        records: &mut Records<'_>,
    );

    /// An event of the open stream. Events of a kind it doesn't have are left alone.
    #[doc(hidden)]
    fn receive(
        state: &mut Self::State,
        event: &mut Routed<'_>,
        records: &mut Records<'_>,
    ) -> Result<(), RouteEnd>;

    /// What to tell the board now, at `now_ms`. `done`: up to where the task is done with the items.
    #[doc(hidden)]
    fn poll(state: &mut Self::State, now_ms: u64, done: &Done) -> Option<StreamSideband>;

    /// When [poll](Self::poll) has something to say, in ms.
    #[doc(hidden)]
    fn poll_at(state: &Self::State, done: &Done) -> Option<u64>;
}

/// Items without a position. What the ring had no room for is counted, what was lost on the way isn't noticed.
#[derive(Copy, Clone, Debug)]
pub enum PlainStream {}

/// Items with a position: every missing unit is reported, nothing is sent again.
#[derive(Copy, Clone, Debug)]
pub enum CountedStream {}

/// Items with a position, acknowledged when the task asks for the one after, and sent again when lost.
#[derive(Copy, Clone, Debug)]
pub enum ReliableStream {}

impl sealed::Sealed for PlainStream {}
impl sealed::Sealed for CountedStream {}
impl sealed::Sealed for ReliableStream {}

impl StreamDelivery for PlainStream {
    type State = ();
    const STATE: () = ();

    fn resume((): &mut (), _is_new: bool, _ring: usize) -> Option<StreamCursor> {
        None
    }

    fn opened((): &mut (), _opened: &StreamOpened<'_>, is_new: bool, records: &mut Records<'_>) {
        if !is_new {
            records.gap(Missed {
                units: None,
                by: MissedBy::Link,
            });
        }
    }

    fn receive(
        (): &mut (),
        event: &mut Routed<'_>,
        records: &mut Records<'_>,
    ) -> Result<(), RouteEnd> {
        if event.kind == RoutedKind::Data {
            let data: TailBytes<'_> = event.rest.read()?;
            records.item(None, data.0, 1);
        }
        Ok(())
    }

    fn poll((): &mut (), _now_ms: u64, _done: &Done) -> Option<StreamSideband> {
        None
    }

    fn poll_at((): &(), _done: &Done) -> Option<u64> {
        None
    }
}

impl StreamDelivery for CountedStream {
    type State = Receiver;
    const STATE: Receiver = Receiver::new(Delivery::Counted);

    fn resume(_state: &mut Receiver, _is_new: bool, _ring: usize) -> Option<StreamCursor> {
        todo!("CLT-127")
    }

    fn opened(
        _state: &mut Receiver,
        _opened: &StreamOpened<'_>,
        _is_new: bool,
        _records: &mut Records<'_>,
    ) {
        todo!("CLT-127")
    }

    /// An item without room is a gap of its units, by [MissedBy::Ring].
    fn receive(
        _state: &mut Receiver,
        _event: &mut Routed<'_>,
        _records: &mut Records<'_>,
    ) -> Result<(), RouteEnd> {
        todo!("CLT-127")
    }

    fn poll(_state: &mut Receiver, _now_ms: u64, _done: &Done) -> Option<StreamSideband> {
        None
    }

    fn poll_at(_state: &Receiver, _done: &Done) -> Option<u64> {
        None
    }
}

impl StreamDelivery for ReliableStream {
    type State = Receiver;
    /// The window is set when the stream is opened: half of the ring's bytes.
    const STATE: Receiver = Receiver::new(Delivery::Reliable);

    fn resume(_state: &mut Receiver, _is_new: bool, _ring: usize) -> Option<StreamCursor> {
        todo!("CLT-127")
    }

    fn opened(
        _state: &mut Receiver,
        _opened: &StreamOpened<'_>,
        _is_new: bool,
        _records: &mut Records<'_>,
    ) {
        todo!("CLT-127")
    }

    /// Asks [Records::has_room] before [Receiver::on_item]: an item without room was never there, and is sent again.
    fn receive(
        _state: &mut Receiver,
        _event: &mut Routed<'_>,
        _records: &mut Records<'_>,
    ) -> Result<(), RouteEnd> {
        todo!("CLT-127")
    }

    /// Tells [Receiver::delivered] what `done` says is new, then [Receiver::poll].
    fn poll(_state: &mut Receiver, _now_ms: u64, _done: &Done) -> Option<StreamSideband> {
        todo!("CLT-127")
    }

    fn poll_at(_state: &Receiver, _done: &Done) -> Option<u64> {
        todo!("CLT-127")
    }
}

/// What a record of the ring is: its first byte. The rest is little endian.
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
#[repr(u8)]
enum Tag {
    /// The function's serialized result.
    Opened,
    /// An item without a position.
    Item,
    /// An item behind its position (`u64`) and units (`u32`).
    ItemAt,
    /// Who lost how much: [Missed] as a `u8` and a `u32`.
    Gap,
    /// An item was longer than the ring.
    TooLong,
}

impl Tag {
    const ALL: [Self; 5] = [
        Self::Opened,
        Self::Item,
        Self::ItemAt,
        Self::Gap,
        Self::TooLong,
    ];

    /// The tag of a record and what follows it.
    fn split(record: &[u8]) -> Option<(Self, &[u8])> {
        let (tag, rest) = record.split_first()?;
        let tag = Self::ALL.into_iter().find(|of| *of as u8 == *tag)?;
        Some((tag, rest))
    }
}

/// Bytes of an item's position and units in front of it.
const POSITION_LEN: usize = 12;
/// A gap of an unknown length: no gap is that long.
const UNKNOWN: u32 = u32::MAX;

/// Where an item is in a counted or reliable stream.
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
#[doc(hidden)]
pub struct Position {
    pub(super) pos: u64,
    pub(super) units: u32,
}

/// The loop's side of the ring: puts items into it, and what is missing in front of them.
#[doc(hidden)]
pub struct Records<'r> {
    writer: Writer<'r>,
    ring: &'r RecordRing,
    pending: &'r mut Pending,
}

/// What the loop knows of the ring's reader and couldn't tell it yet.
#[derive(Copy, Clone, Debug, Default)]
struct Pending {
    /// Of the reader the stream was opened for.
    epoch: u16,
    /// The board had it open for this reader.
    was_open: bool,
    /// Units without room since the last item, 0 for none.
    dropped: u32,
    /// Another gap without room.
    gap: Option<Missed>,
}

impl Records<'_> {
    /// Whether an item of `len` bytes with a position fits now.
    #[expect(dead_code, reason = "the reliable stream of CLT-127 asks")]
    pub(super) fn has_room(&self, len: usize) -> bool {
        self.pending.dropped == 0
            && self.pending.gap.is_none()
            && len + POSITION_LEN < self.ring.room()
    }

    /// Adds an item, behind what is missing before it. Without room it is dropped, and its units are counted.
    pub(super) fn item(&mut self, at: Option<Position>, data: &[u8], units: u32) {
        let is_told = self.tell_missing();
        let pushed = match at {
            _ if !is_told => Pushed::Full,
            None => self.push(Tag::Item, &[data]),
            Some(at) => {
                let (pos, units) = (at.pos.to_le_bytes(), at.units.to_le_bytes());
                self.push(Tag::ItemAt, &[&pos, &units, data])
            }
        };
        let is_dropped = match pushed {
            Pushed::Stored | Pushed::Stale => false,
            Pushed::TooLong => self.push(Tag::TooLong, &[]) != Pushed::Stored,
            Pushed::Full => true,
        };
        if is_dropped {
            self.pending.dropped = self.pending.dropped.saturating_add(units).min(UNKNOWN - 1);
        }
    }

    /// Adds a gap. Without room it waits for the next item; one that waits already is told as one of unknown length.
    pub(super) fn gap(&mut self, missed: Missed) {
        if self.tell_missing() && self.push_gap(missed) {
            return;
        }
        let is_first = self.pending.gap.is_none();
        self.pending.gap = Some(Missed {
            units: missed.units.filter(|_| is_first),
            ..missed
        });
    }

    /// Whether everything missing is in the ring.
    fn tell_missing(&mut self) -> bool {
        if self.pending.dropped > 0 {
            let missed = Missed {
                units: Some(self.pending.dropped),
                by: MissedBy::Ring,
            };
            if !self.push_gap(missed) {
                return false;
            }
            self.pending.dropped = 0;
        }
        if let Some(missed) = self.pending.gap {
            if !self.push_gap(missed) {
                return false;
            }
            self.pending.gap = None;
        }
        true
    }

    fn push_gap(&mut self, missed: Missed) -> bool {
        let units = missed.units.unwrap_or(UNKNOWN).to_le_bytes();
        self.push(Tag::Gap, &[&[missed.by as u8], &units]) != Pushed::Full
    }

    fn push(&mut self, tag: Tag, parts: &[&[u8]]) -> Pushed {
        let tag = [tag as u8];
        let mut all: [&[u8]; 4] = [&tag, &[], &[], &[]];
        for (to, part) in all.iter_mut().skip(1).zip(parts) {
            *to = part;
        }
        self.writer.push(self.pending.epoch, &all)
    }
}

/// What the task is done with since the stream was opened: a reliable stream acknowledges it.
#[doc(hidden)]
#[derive(Copy, Clone, Debug)]
pub struct Done {
    /// The newest item it is done with, `None` before the first one.
    pub(super) at: Option<Position>,
    /// Bytes of all of them, wraps.
    pub(super) bytes: u32,
}

impl Done {
    const NONE: Self = Self { at: None, bytes: 0 };
}

/// A stream to read, for a `static`: items wait in `BYTES` bytes for the task, each with up to 24 more in front.
/// `ARGS` bytes hold the arguments, which are sent again after a reconnect.
///
/// - Its loop has it in its list: [PeerLink::with_routes](super::PeerLink::with_routes).
/// - The generated method opens it, for one task at a time. Dropping the [StreamReader] closes it.
///
/// After a lost link the loop opens it again. A counted or reliable stream goes on where it was, as far as the board
/// kept its items; the task sees at most a gap.
pub struct Stream<S: StreamOf, const BYTES: usize, const ARGS: usize = 16> {
    door: Door,
    args: ArgsCell<ARGS>,
    records: RecordRing<[u8; BYTES]>,
    /// Of the loop.
    state: LendCell<Loop<<S::Delivery as StreamDelivery>::State>>,
    done: Mutex<Cell<Done>>,
}

/// What the loop keeps of a [Stream].
struct Loop<T> {
    delivery: T,
    pending: Pending,
}

impl<S: StreamOf, const BYTES: usize, const ARGS: usize> Stream<S, BYTES, ARGS> {
    /// A stream that isn't open.
    #[expect(
        clippy::new_without_default,
        reason = "a static is made by a const fn, which a `Default` can't be"
    )]
    pub const fn new() -> Self {
        Self {
            door: Door::new(),
            args: ArgsCell::new(),
            records: RecordRing::new(),
            state: LendCell::new(Loop {
                delivery: <S::Delivery as StreamDelivery>::STATE,
                pending: Pending {
                    epoch: 0,
                    was_open: false,
                    dropped: 0,
                    gap: None,
                },
            }),
            done: Mutex::new(Cell::new(Done::NONE)),
        }
    }

    fn done(&self) -> Done {
        critical_section::with(|cs| self.done.borrow(cs).get())
    }

    /// Runs `f` with the state of the loop and the writing side of the ring, which the loop alone takes.
    fn with<T>(
        &self,
        f: impl FnOnce(&mut <S::Delivery as StreamDelivery>::State, &mut Records<'_>) -> T,
    ) -> Option<T> {
        let mut state = self.state.lend()?;
        let Loop { delivery, pending } = &mut *state;
        let ring: &RecordRing = &self.records;
        let mut records = Records {
            writer: ring.writer()?,
            ring,
            pending,
        };
        Some(f(delivery, &mut records))
    }
}

/// Whether the serialized `Result` of a stream's function is an `Err`.
fn is_err(result: &[u8]) -> bool {
    BufReader::new(result).read_bool() == Ok(false)
}

impl<S: StreamOf, const BYTES: usize, const ARGS: usize> sealed::Sealed for Stream<S, BYTES, ARGS> {}

impl<S: StreamOf, const BYTES: usize, const ARGS: usize> Route for Stream<S, BYTES, ARGS> {
    fn door(&self) -> &Door {
        &self.door
    }

    /// `StreamKind::Open`: the arguments at first; from the receiver's cursor, without arguments, once the stream had
    /// a session.
    fn write_open(
        &self,
        seq: u32,
        path: &[ResourceIndex],
        out: &mut [u8],
    ) -> Result<usize, shrink_wrap::Error> {
        let resume = self.with(|delivery, records| {
            let is_new = !records.pending.was_open;
            S::Delivery::resume(delivery, is_new, BYTES)
        });
        let resume = resume.flatten();
        self.args.with(|args| {
            let args = if resume.is_none() { args } else { &[] };
            let kind = StreamKind::Open {
                resume,
                max_age: None,
                raw: true,
            };
            write_stream(out, seq, path, &kind, args)
        })
    }

    /// Of a plain stream `value` is a `StreamOpened` too. The function's own result goes into the ring, only the first
    /// time; an `Err` ends the route with `End::Own`. The gaps the board reports go into the ring.
    fn opened(&self, _now: u64, value: &[u8]) -> Result<(), RouteEnd> {
        let opened = StreamOpened::from_ww_bytes(value)?;
        let result = opened.result.0;
        self.with(|delivery, records| {
            let is_new = !records.pending.was_open;
            if is_new {
                records.pending.epoch = records.ring.epoch();
                records.pending.was_open = true;
                if records.push(Tag::Opened, &[result]) == Pushed::TooLong {
                    return Err(RouteEnd(End::Failed(Failure::TooLong {
                        len: u32::try_from(result.len()).ok().map(Bytes::new),
                        max: Bytes::new(u32::try_from(BYTES).unwrap_or(u32::MAX)),
                    })));
                }
            }
            if S::VALUE_IS_RESULT && !result.is_empty() && is_err(result) {
                return Err(RouteEnd(End::Own));
            }
            S::Delivery::opened(delivery, &opened, is_new, records);
            Ok(())
        })
        .unwrap_or(Ok(()))
    }

    /// `StreamSideband::Close`.
    fn write_close(
        &self,
        path: &[ResourceIndex],
        out: &mut [u8],
    ) -> Result<usize, shrink_wrap::Error> {
        write_stream(
            out,
            0,
            path,
            &StreamKind::Sideband(StreamSideband::Close),
            &[],
        )
    }

    /// The receiver goes on where it was if it is kept, else it starts anew.
    fn lost(&self, is_kept: bool) {
        if !is_kept && let Some(mut state) = self.state.lend() {
            state.pending = Pending::default();
        }
    }

    fn receive(&self, _now: u64, event: &mut Routed<'_>) -> Result<(), RouteEnd> {
        let received = self.with(|delivery, records| {
            if event.kind == RoutedKind::Sideband
                && event.rest.clone().read::<StreamSideband>()? == StreamSideband::Close
            {
                return Err(RouteEnd(End::Closed));
            }
            S::Delivery::receive(delivery, event, records)
        });
        self.door.wake();
        received.unwrap_or(Ok(()))
    }

    /// Only an acknowledgement, which [poll_timeout](Route::poll_timeout) names.
    fn has_work(&self) -> bool {
        false
    }

    fn next<'r>(
        &'r self,
        now: u64,
        path: &[ResourceIndex],
        len_max: usize,
        scratch: &mut [u8],
    ) -> Option<RouteMessage<'r>> {
        let mut state = self.state.lend()?;
        let sideband = S::Delivery::poll(&mut state.delivery, now / 1000, &self.done())?;
        let len_max = len_max.min(scratch.len());
        let out = scratch.get_mut(..len_max)?;
        let len = write_stream(out, 0, path, &StreamKind::Sideband(sideband), &[]).ok()?;
        Some(RouteMessage(Place::Scratch(len)))
    }

    fn poll_timeout(&self) -> Option<u64> {
        let state = self.state.lend()?;
        let at = S::Delivery::poll_at(&state.delivery, &self.done())?;
        Some(at.saturating_mul(1000))
    }
}

/// Writes a request of a stream or a sink with serialized `data`, and gives its length.
#[inline(never)]
pub(super) fn write_stream(
    out: &mut [u8],
    seq: u32,
    path: &[ResourceIndex],
    kind: &StreamKind,
    data: &[u8],
) -> Result<usize, shrink_wrap::Error> {
    let mut wr = RequestWriter::to_stream(out, seq, Priority::NORMAL, path, kind)?;
    if !data.is_empty() {
        wr.data().write(&TailBytes(data))?;
    }
    Ok(wr.finish()?.len())
}

/// What a stream lost, told in front of the item after it.
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
#[cfg_attr(feature = "defmt", derive(defmt::Format))]
pub struct Missed {
    /// How many units, items of a plain stream; `None` when nobody can know: a plain stream was open again after the
    /// link was lost.
    pub units: Option<u32>,
    /// Who lost them.
    pub by: MissedBy,
}

/// Who lost a part of a stream.
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
#[cfg_attr(feature = "defmt", derive(defmt::Format))]
#[repr(u8)]
pub enum MissedBy {
    /// The ring was full: the task is too slow, or the ring too short.
    Ring,
    /// The board dropped them before it sent them.
    Device,
    /// They were lost on the way.
    Link,
    /// The board didn't keep them until the link was up again.
    Store,
}

impl From<Cause> for MissedBy {
    fn from(cause: Cause) -> Self {
        match cause {
            Cause::Device => Self::Device,
            Cause::Link => Self::Link,
            Cause::Store => Self::Store,
            Cause::Host => Self::Ring,
        }
    }
}

impl Missed {
    /// From the content of a [Tag::Gap].
    fn read(record: &[u8]) -> Option<Self> {
        const ALL: [MissedBy; 4] = [
            MissedBy::Ring,
            MissedBy::Device,
            MissedBy::Link,
            MissedBy::Store,
        ];
        let (by, units) = record.split_first()?;
        let units = u32::from_le_bytes(units.try_into().ok()?);
        Some(Self {
            units: (units != UNKNOWN).then_some(units),
            by: ALL.into_iter().find(|of| *of as u8 == *by)?,
        })
    }
}

/// Why [StreamReader::opened] has no result.
#[derive(Clone, Debug, PartialEq)]
#[cfg_attr(feature = "defmt", derive(defmt::Format))]
pub enum OpenError<E> {
    /// The function's own error: the board didn't open the stream.
    Api(E),
    /// The answer isn't what this API says.
    Malformed,
    /// [next](StreamReader::next) was called before, which skips the answer.
    Skipped,
    /// The board can't have the stream.
    Ended(RouteError),
}

/// Why [StreamReader::next] has no item.
#[derive(Clone, Debug, PartialEq)]
#[cfg_attr(feature = "defmt", derive(defmt::Format))]
pub enum StreamError {
    /// Items are missing here. The next call goes on after them.
    Missed(Missed),
    /// An item isn't what this API says, or is longer than the whole ring. The next call goes on after it.
    Malformed,
    /// There are no more items.
    Ended(RouteError),
}

/// The task's side of an open [Stream]. Dropping it closes the stream; its static can be opened again.
pub struct StreamReader<'p, S: StreamOf> {
    /// In front of `ticket`: dropped first, so that the next reader finds the ring free.
    records: Reader<'p>,
    ticket: Ticket<'p>,
    done: &'p Mutex<Cell<Done>>,
    /// The task has the oldest record, an item.
    is_taken: bool,
    /// The answer to the open isn't in the ring anymore.
    is_skipped: bool,
    stream: PhantomData<fn() -> S>,
}

impl<'p, S: StreamOf> StreamReader<'p, S> {
    /// Waits for the board's answer to the open: the result of the stream's function. [next](Self::next) skips it.
    ///
    /// # Errors
    ///
    /// The function's own error, or why the board can't have the stream. While there is no link it waits.
    pub async fn opened(&mut self) -> Result<S::Output<'_>, OpenError<S::Error<'_>>> {
        if self.is_skipped {
            return Err(OpenError::Skipped);
        }
        self.filled().await.map_err(OpenError::Ended)?;
        let Some((Tag::Opened, result)) = self.oldest() else {
            return Err(OpenError::Malformed);
        };
        if S::VALUE_IS_RESULT {
            let result = Result::<S::Output<'_>, S::Error<'_>>::from_ww_bytes(result);
            result
                .map_err(|_malformed| OpenError::Malformed)?
                .map_err(OpenError::Api)
        } else {
            S::Output::from_ww_bytes(result).map_err(|_malformed| OpenError::Malformed)
        }
    }

    /// Waits for the next item. Asking for it acknowledges the one before, so an item is lost by nobody while the task
    /// works on it.
    ///
    /// The future can be dropped at any time, e.g. by a `select`: no item is lost.
    ///
    /// # Errors
    ///
    /// See [StreamError]. After [StreamError::Ended] every call returns the same.
    pub async fn next(&mut self) -> Result<S::Item<'_>, StreamError> {
        loop {
            self.filled().await.map_err(StreamError::Ended)?;
            if self.advance()? {
                return self.item();
            }
        }
    }

    /// The next item if it is there already, else `None`.
    ///
    /// # Errors
    ///
    /// As [next](Self::next).
    pub fn try_next(&mut self) -> Result<Option<S::Item<'_>>, StreamError> {
        loop {
            self.leave_taken();
            if self.records.record(0).is_none() {
                return match self.ticket.end() {
                    Some(end) => Err(StreamError::Ended(end)),
                    None => Ok(None),
                };
            }
            if self.advance()? {
                return self.item().map(Some);
            }
        }
    }

    /// Whether the board has the stream open: `false` before its answer, and while there is no link.
    pub fn is_open(&self) -> bool {
        self.ticket.is_open()
    }

    fn oldest(&self) -> Option<(Tag, &[u8])> {
        Tag::split(self.records.record(0)?)
    }

    /// Waits until a record is there that the task doesn't have yet, or none will come.
    async fn filled(&mut self) -> Result<(), RouteError> {
        self.leave_taken();
        poll_fn(|cx| {
            self.ticket.park(cx);
            // records before the end: what was received is given out first
            let end = self.ticket.end();
            if self.records.record(0).is_some() {
                return Poll::Ready(Ok(()));
            }
            end.map_or(Poll::Pending, |end| Poll::Ready(Err(end)))
        })
        .await
    }

    /// The task is done with the item it had.
    fn leave_taken(&mut self) {
        if !core::mem::take(&mut self.is_taken) {
            return;
        }
        let item = self.oldest().and_then(|(tag, rest)| {
            let (at, item) = rest.split_first_chunk::<POSITION_LEN>()?;
            let (pos, units) = at.split_first_chunk::<8>()?;
            (tag == Tag::ItemAt).then_some((
                Position {
                    pos: u64::from_le_bytes(*pos),
                    units: u32::from_le_bytes(units.try_into().ok()?),
                },
                item.len(),
            ))
        });
        self.records.pop();
        if let Some((at, len)) = item {
            critical_section::with(|cs| {
                let done = self.done.borrow(cs);
                let bytes = done.get().bytes.wrapping_add(len as u32);
                done.set(Done {
                    at: Some(at),
                    bytes,
                });
            });
            self.ticket.wake_loop();
        }
    }

    /// Looks at the oldest record: `true` for an item, which stays there while the task has it.
    fn advance(&mut self) -> Result<bool, StreamError> {
        self.is_skipped = true;
        let Some((tag, rest)) = self.oldest() else {
            return Ok(false);
        };
        let gap = match tag {
            Tag::Item | Tag::ItemAt => {
                self.is_taken = true;
                return Ok(true);
            }
            Tag::Opened => Ok(false),
            Tag::Gap => Err(Missed::read(rest).map_or(StreamError::Malformed, StreamError::Missed)),
            Tag::TooLong => Err(StreamError::Malformed),
        };
        self.records.pop();
        gap
    }

    fn item(&self) -> Result<S::Item<'_>, StreamError> {
        let item = match self.oldest() {
            Some((Tag::Item, item)) => Some(item),
            Some((_, item)) => item.get(POSITION_LEN..),
            None => None,
        };
        let item = item.map(S::Item::from_ww_bytes);
        item.and_then(Result::ok).ok_or(StreamError::Malformed)
    }
}

impl<'p, C> Caller<'p, C> {
    /// Opens `stream` at `path`; generated methods call this. The loop sends the open, and again after a reconnect.
    ///
    /// # Errors
    ///
    /// [RouteError::InUse] while another task reads it, [RouteError::Refused] when `args` are longer than `ARGS`.
    pub fn open_stream<S: StreamOf, const N: usize, const BYTES: usize, const ARGS: usize>(
        self,
        stream: &'p Stream<S, BYTES, ARGS>,
        path: [ResourceIndex; N],
        since: Option<WireVersion>,
        args: &S::Args<'_>,
    ) -> Result<StreamReader<'p, S>, RouteError> {
        let ring: &RecordRing = &stream.records;
        let mut reader = None;
        let ticket = stream
            .door
            .open(self.pool, RoutePath::new(path), since, || {
                stream.args.set(args)?;
                let mut records = ring.reader().ok_or(RouteError::InUse)?;
                records.restart();
                critical_section::with(|cs| stream.done.borrow(cs).set(Done::NONE));
                reader = Some(records);
                Ok(())
            })?;
        Ok(StreamReader {
            records: reader.ok_or(RouteError::InUse)?,
            ticket,
            done: &stream.done,
            is_taken: false,
            is_skipped: false,
            stream: PhantomData,
        })
    }
}
