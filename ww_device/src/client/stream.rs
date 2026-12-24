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
//! A record is the board's answer to the open, or an item. The first byte says which, and what is missing in front of
//! it: a count for each [MissedBy] that lost something. A reliable item has its position and units in front, for the
//! acknowledgement.
//!
//! A full ring drops the newest item and counts it. What is missing has no record of its own, which would take the room
//! of the items: it waits beside the ring for the next item that fits, or for the task that emptied the ring.
//!
//! A reliable stream loses none: an item without room is asked for again once the task took all the others.

use core::cell::Cell;
use core::future::poll_fn;
use core::marker::PhantomData;
use core::task::Poll;

use critical_section::Mutex;
use wire_weaver::Priority;
use wire_weaver::shrink_wrap::tail_bytes::TailBytes;
use wire_weaver::shrink_wrap::{self, BufReader, DeserializeShrinkWrap};
use ww_client_core::Time;
use ww_client_server::builder::{RequestWriter, StreamKind};
use ww_client_server::request::RequestInfo;
use ww_client_server::stream::{StreamCursor, StreamHead, StreamOpened};
use ww_client_server::util::{Routed, RoutedKind};
use ww_client_server::ww_si::Bytes;
use ww_client_server::{ResourceIndex, StreamSideband};
use ww_link::WireVersion;
use ww_stream::Run;
use ww_stream::rx::{Cause, Delivery, Gaps, Receiver, Verdict};

use super::error::Failure;
use super::lend::LendCell;
use super::ring::{Pushed, RECORD_HEAD_LEN, Reader, RecordRing, Writer};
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
    /// Whether the loop has something to do when the task took a record.
    #[doc(hidden)]
    const IS_ACKNOWLEDGED: bool = false;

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
    ) -> Result<(), RouteEnd>;

    /// An event of the open stream. Events of a kind it doesn't have are left alone.
    #[doc(hidden)]
    fn receive(
        state: &mut Self::State,
        event: &mut Routed<'_>,
        records: &mut Records<'_>,
    ) -> Result<(), RouteEnd>;

    /// What to tell the board now, at `now_ms`. `done`: up to where the task is done with the items. `is_empty`: the
    /// ring has none left.
    #[doc(hidden)]
    fn poll(
        state: &mut Self::State,
        now_ms: u64,
        done: &Done,
        is_empty: bool,
    ) -> Option<StreamSideband>;

    /// When [poll](Self::poll) has something to do, in ms, 0 for at once. It isn't 0 anymore after a few calls of it.
    #[doc(hidden)]
    fn poll_at(state: &Self::State, done: &Done, is_empty: bool) -> Option<u64>;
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

    fn opened(
        (): &mut (),
        _opened: &StreamOpened<'_>,
        is_new: bool,
        records: &mut Records<'_>,
    ) -> Result<(), RouteEnd> {
        if !is_new {
            records.missed(Missed::UNKNOWN);
        }
        Ok(())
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

    fn poll((): &mut (), _now_ms: u64, _done: &Done, _is_empty: bool) -> Option<StreamSideband> {
        None
    }

    fn poll_at((): &(), _done: &Done, _is_empty: bool) -> Option<u64> {
        None
    }
}

impl StreamDelivery for CountedStream {
    type State = Receiver;
    const STATE: Receiver = Receiver::new(Delivery::Counted);

    fn resume(state: &mut Receiver, is_new: bool, _ring: usize) -> Option<StreamCursor> {
        if is_new { None } else { state.cursor() }
    }

    fn opened(
        state: &mut Receiver,
        opened: &StreamOpened<'_>,
        is_new: bool,
        records: &mut Records<'_>,
    ) -> Result<(), RouteEnd> {
        receiver_opened(state, opened, is_new, records)
    }

    /// An item without room is a gap of its units, by [MissedBy::Ring].
    fn receive(
        state: &mut Receiver,
        event: &mut Routed<'_>,
        records: &mut Records<'_>,
    ) -> Result<(), RouteEnd> {
        if event.kind != RoutedKind::Item {
            return Ok(());
        }
        let (head, units, data) = read_item(event)?;
        if let Verdict::Accept { gaps, .. } = state.on_item(&head) {
            records.gaps(&gaps);
            records.item(None, data, units);
        }
        Ok(())
    }

    fn poll(
        _state: &mut Receiver,
        _now_ms: u64,
        _done: &Done,
        _is_empty: bool,
    ) -> Option<StreamSideband> {
        None
    }

    fn poll_at(_state: &Receiver, _done: &Done, _is_empty: bool) -> Option<u64> {
        None
    }
}

/// What the loop keeps to receive a [ReliableStream].
#[doc(hidden)]
pub struct Reliable {
    rx: Receiver,
    /// Where the live run started when the stream was opened the last time.
    live_from: u64,
    /// What `rx` knows of the task.
    told: Done,
    /// Behind the last item without room, of the live run and of the backlog; 0 for none.
    refused: [u64; 2],
    /// The session of the board as the ring's positions name it, see [Position::session].
    session: u8,
}

impl Reliable {
    /// The board says that it sent up to `sent` of a run. Once an item of the run was refused, the items behind it
    /// are asked for when the ring is empty and not before: 0, nothing is missing.
    fn asked(refused: &mut u64, sent: u64) -> u64 {
        if *refused == 0 {
            return sent;
        }
        *refused = sent.max(*refused);
        0
    }
}

/// How many bytes of items the board may have on their way to a ring of `ring` bytes, when an item has `len`: only
/// they count for the board, a record has more in front. At least one item; one is left out for the bytes at the end
/// of the ring that no record fits in.
fn window(ring: usize, len: usize) -> u32 {
    let record = RECORD_HEAD_LEN + 1 + POSITION_LEN + len;
    let items = (ring.saturating_sub(GAPS_LEN) / record).saturating_sub(1);
    u32::try_from(items.max(1) * len.max(1)).unwrap_or(u32::MAX)
}

impl StreamDelivery for ReliableStream {
    type State = Reliable;
    const STATE: Reliable = Reliable {
        rx: Receiver::new(Delivery::Reliable),
        live_from: 0,
        told: Done::NONE,
        refused: [0; 2],
        session: 0,
    };
    const IS_ACKNOWLEDGED: bool = true;

    /// The window is half of the ring until an item says how long they are, see `window`.
    fn resume(state: &mut Reliable, is_new: bool, ring: usize) -> Option<StreamCursor> {
        state.refused = [0; 2];
        if is_new {
            state.told = Done::NONE;
            state
                .rx
                .set_window(u32::try_from(ring / 2).unwrap_or(u32::MAX));
            return None;
        }
        // What waits in the ring isn't lost with the link, so the board needn't send it again. Of the backlog first:
        // the position in front of the live run is its end.
        state.rx.ack(state.live_from);
        state.rx.ack(state.rx.live_expect());
        state.rx.cursor()
    }

    fn opened(
        state: &mut Reliable,
        opened: &StreamOpened<'_>,
        is_new: bool,
        records: &mut Records<'_>,
    ) -> Result<(), RouteEnd> {
        let before = state.rx.session();
        receiver_opened(&mut state.rx, opened, is_new, records)?;
        if state.rx.session() != before {
            // what the ring still has of the session before says nothing about this one
            state.session = (state.session + 1) % Position::SESSIONS;
        }
        state.live_from = opened.live_from.0;
        Ok(())
    }

    /// Asks [Records::has_room] before [Receiver::on_item]: an item without room was never there, and is sent again.
    /// So are those behind it, also shorter ones: `rx` would ask for the refused one at once, with the ring still full.
    fn receive(
        state: &mut Reliable,
        event: &mut Routed<'_>,
        records: &mut Records<'_>,
    ) -> Result<(), RouteEnd> {
        if event.kind == RoutedKind::Sideband {
            if let StreamSideband::Query { sent, backfill } = event.rest.read()? {
                let [live, backlog] = &mut state.refused;
                let sent = Reliable::asked(live, sent.0);
                let backfill = backfill.map(|sent| Reliable::asked(backlog, sent.0));
                let gaps = state.rx.on_query(sent, backfill);
                records.gaps(&gaps);
            }
            return Ok(());
        }
        if event.kind != RoutedKind::Item {
            return Ok(());
        }
        let (head, units, data) = read_item(event)?;
        if units == 0 {
            // its position is that of the item behind it: it can be neither acknowledged nor asked for
            return Err(malformed());
        }
        // one that never fits is told in its place: the board would wait for its acknowledgement for good
        let fitting = Some(data).filter(|data| records.can_hold(data.len()));
        if fitting.is_some() {
            let window = window(records.ring.capacity(), data.len());
            state.rx.set_window(window);
        }
        let is_backlog = state.rx.is_backfilling() && head.pos < state.live_from;
        let [live, backlog] = &mut state.refused;
        let refused = if is_backlog { backlog } else { live };
        if *refused != 0 || !records.has_room(fitting.map_or(0, <[u8]>::len)) {
            *refused = head.end().max(*refused);
            return Ok(());
        }
        match state.rx.on_item(&head) {
            // `skip` is 0: the stream is never resumed from inside an item
            Verdict::Accept { run, gaps, .. } => {
                records.gaps(&gaps);
                let at = Position {
                    pos: head.pos,
                    units,
                    run,
                    session: state.session,
                };
                match fitting {
                    Some(data) => records.item(Some(at), data, units),
                    None => records.too_long(at),
                }
            }
            Verdict::Had { gaps, .. } => records.gaps(&gaps),
            Verdict::Duplicate | Verdict::Late | Verdict::OutOfOrder | Verdict::NotOpen => {}
        }
        Ok(())
    }

    /// Tells [Receiver::delivered] what `done` says is new, then [Receiver::poll].
    fn poll(
        state: &mut Reliable,
        now_ms: u64,
        done: &Done,
        is_empty: bool,
    ) -> Option<StreamSideband> {
        if *done != state.told {
            let mut bytes = done.bytes.wrapping_sub(state.told.bytes) as usize;
            let of_session = |at: &&Position| at.session == state.session;
            for at in done.at.iter().flatten().filter(of_session) {
                // both may be from before the link was lost: `rx` never goes back, nor beyond what it has
                state.rx.delivered(&at.head(), core::mem::take(&mut bytes));
            }
            state.told = *done;
        }
        if is_empty && state.refused != [0; 2] {
            // as if the board had asked: `rx` has it send what is missing up to there. It forgets what it asked for
            // before, which came while there was no room, or it would wait for its timeout. Of the other run too:
            // the board asks when nothing comes of it.
            state.rx.close();
            let [live, backlog] = core::mem::take(&mut state.refused);
            let backlog = state.rx.is_backfilling().then_some(backlog);
            state.rx.on_query(live, backlog);
        }
        state.rx.poll(now_ms)
    }

    fn poll_at(state: &Reliable, done: &Done, is_empty: bool) -> Option<u64> {
        if *done != state.told || (is_empty && state.refused != [0; 2]) {
            return Some(0);
        }
        state.rx.poll_at()
    }
}

/// The board has a counted or reliable stream open: `rx` goes on there, and what is lost goes into the ring.
#[inline(never)]
fn receiver_opened(
    rx: &mut Receiver,
    opened: &StreamOpened<'_>,
    is_new: bool,
    records: &mut Records<'_>,
) -> Result<(), RouteEnd> {
    let opened = ww_stream::Opened::from_wire(opened);
    if opened.live_from.max(opened.resume_from.unwrap_or(0)) > StreamHead::MAX_POS {
        return Err(malformed());
    }
    let cursor = if is_new { None } else { rx.cursor() };
    let (gaps, ended) = rx.opened(cursor, &opened);
    if ended.is_some() {
        // nobody knows how far the session before went
        records.missed(Missed::UNKNOWN);
    } else {
        records.gaps(&gaps);
    }
    Ok(())
}

/// The head of an item, its units and its bytes. [StreamHead::end] of the head doesn't overflow.
#[inline(never)]
fn read_item<'i>(event: &mut Routed<'i>) -> Result<(StreamHead, u32, &'i [u8]), RouteEnd> {
    let head: StreamHead = event.rest.read()?;
    let data: TailBytes<'i> = event.rest.read()?;
    let end = head.pos.checked_add(head.units);
    let units = u32::try_from(head.units).ok();
    match (end, units) {
        (Some(end), Some(units)) if end <= StreamHead::MAX_POS => Ok((head, units, data.0)),
        _ => Err(malformed()),
    }
}

fn malformed() -> RouteEnd {
    RouteEnd(End::Failed(Failure::Malformed))
}

/// What a record of the ring is: the low half of its first byte. The high half has a bit for each count of the
/// [Missing] behind it; then comes the content. Numbers are little endian.
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
#[repr(u8)]
enum Kind {
    /// The function's serialized result.
    Opened,
    /// An item without a position.
    Item,
    /// An item behind its [Position].
    ItemAt,
    /// An item was longer than the ring; of a reliable stream its [Position].
    TooLong,
}

impl Kind {
    const ALL: [Self; 4] = [Self::Opened, Self::Item, Self::ItemAt, Self::TooLong];
}

/// The first bit of a record's [Missing] in its first byte.
const MISSING_SHIFT: usize = 4;

/// A record of the ring.
struct Record<'r> {
    kind: Kind,
    /// In front of it.
    missing: Missing,
    content: &'r [u8],
}

impl<'r> Record<'r> {
    fn read(record: &'r [u8]) -> Option<Self> {
        let (first, mut content) = record.split_first()?;
        let kind = first & ((1 << MISSING_SHIFT) - 1);
        let kind = Kind::ALL.into_iter().find(|of| *of as u8 == kind)?;
        let mut missing = Missing::NONE;
        for (nth, units) in missing.0.iter_mut().enumerate() {
            if first & (1 << (MISSING_SHIFT + nth)) != 0 {
                let (count, rest) = content.split_first_chunk()?;
                *units = u32::from_le_bytes(*count);
                content = rest;
            }
        }
        Some(Self {
            kind,
            missing,
            content,
        })
    }

    /// Where the item is in its stream, and its bytes.
    fn positioned(&self) -> Option<(Position, &'r [u8])> {
        if !matches!(self.kind, Kind::ItemAt | Kind::TooLong) {
            return None;
        }
        let (at, item) = self.content.split_first_chunk()?;
        Some((Position::from_bytes(at), item))
    }
}

/// Units missing in one place, by who lost them, in the order of [MissedBy]: 0 for none, [UNKNOWN] when nobody can
/// know how many.
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
struct Missing([u32; MissedBy::ALL.len()]);

/// Bytes of the longest [Missing] in a record.
const GAPS_LEN: usize = 4 * MissedBy::ALL.len();
/// A gap of an unknown length: no gap is that long.
const UNKNOWN: u32 = u32::MAX;

impl Missing {
    const NONE: Self = Self([0; MissedBy::ALL.len()]);

    fn new(missed: Missed) -> Self {
        let units = missed.units.map_or(UNKNOWN, |units| units.min(UNKNOWN - 1));
        Self(MissedBy::ALL.map(|by| if by == missed.by { units } else { 0 }))
    }

    /// Both, as one gap for each who lost something.
    fn and(mut self, other: Self) -> Self {
        for (units, more) in self.0.iter_mut().zip(other.0) {
            *units = if *units == UNKNOWN || more == UNKNOWN {
                UNKNOWN
            } else {
                units.saturating_add(more).min(UNKNOWN - 1)
            };
        }
        self
    }

    /// Takes the first gap out of it.
    fn take_first(&mut self) -> Option<Missed> {
        let mut gaps = self.0.iter_mut().zip(MissedBy::ALL);
        let (units, by) = gaps.find(|(units, _)| **units != 0)?;
        let units = core::mem::take(units);
        Some(Missed {
            units: (units != UNKNOWN).then_some(units),
            by,
        })
    }

    /// Writes the counts, for a record: gives their bits of its first byte and their length.
    fn write(&self, out: &mut [u8; GAPS_LEN]) -> (u8, usize) {
        let (mut bits, mut len) = (0, 0);
        let (places, _) = out.as_chunks_mut::<4>();
        let gaps = self.0.iter().enumerate().filter(|(_, units)| **units != 0);
        for ((nth, units), place) in gaps.zip(places) {
            *place = units.to_le_bytes();
            bits |= 1 << (MISSING_SHIFT + nth);
            len += place.len();
        }
        (bits, len)
    }
}

/// What is missing behind the newest record, for the reader of an epoch of the ring. Whoever takes it tells it: the
/// loop in front of the next item, or the task when the ring is empty.
struct Owed(Mutex<Cell<(u16, Missing)>>);

impl Owed {
    const fn new() -> Self {
        Self(Mutex::new(Cell::new((0, Missing::NONE))))
    }

    /// Nothing yet, for the new reader of `epoch`.
    fn restart(&self, epoch: u16) {
        critical_section::with(|cs| self.0.borrow(cs).set((epoch, Missing::NONE)));
    }

    /// Adds `more`, unless its reader is gone.
    fn add(&self, epoch: u16, more: Missing) {
        critical_section::with(|cs| {
            let cell = self.0.borrow(cs);
            let (of, missing) = cell.get();
            if of == epoch {
                cell.set((of, missing.and(more)));
            }
        });
    }

    fn take(&self, epoch: u16) -> Missing {
        critical_section::with(|cs| {
            let cell = self.0.borrow(cs);
            let (of, missing) = cell.get();
            if of != epoch {
                return Missing::NONE;
            }
            cell.set((of, Missing::NONE));
            missing
        })
    }
}

/// Bytes of a [Position] in front of an item.
const POSITION_LEN: usize = 12;

/// Where an item is in a reliable stream.
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
#[doc(hidden)]
pub struct Position {
    /// At most [StreamHead::MAX_POS].
    pos: u64,
    units: u32,
    run: Run,
    /// Below [SESSIONS](Self::SESSIONS). After a restart of the board the ring can still have items of the session
    /// before, which don't acknowledge anything of the new one.
    session: u8,
}

impl Position {
    /// In the bytes of `pos`: the item is of the backlog.
    const BACKLOG: u64 = 1 << 63;
    /// In the bytes of `pos`: where the session starts, behind the longest position.
    const SESSION_SHIFT: u32 = 57;
    /// How many sessions are told apart: a ring doesn't have items of more.
    const SESSIONS: u8 = 1 << 6;

    fn to_bytes(self) -> [u8; POSITION_LEN] {
        let run = match self.run {
            Run::Live => 0,
            Run::Backfill => Self::BACKLOG,
        };
        const {
            assert!(
                StreamHead::MAX_POS < 1 << Self::SESSION_SHIFT,
                "a position leaves room for its session"
            );
        };
        let session = u64::from(self.session) << Self::SESSION_SHIFT;
        let mut bytes = [0; POSITION_LEN];
        let (pos, units) = bytes.split_at_mut(8);
        pos.copy_from_slice(&(self.pos | session | run).to_le_bytes());
        units.copy_from_slice(&self.units.to_le_bytes());
        bytes
    }

    fn from_bytes(bytes: &[u8; POSITION_LEN]) -> Self {
        let [a, b, c, d, e, f, g, h, units @ ..] = *bytes;
        let pos = u64::from_le_bytes([a, b, c, d, e, f, g, h]);
        Self {
            pos: pos & ((1 << Self::SESSION_SHIFT) - 1),
            units: u32::from_le_bytes(units),
            session: (pos >> Self::SESSION_SHIFT) as u8 % Self::SESSIONS,
            run: if pos & Self::BACKLOG == 0 {
                Run::Live
            } else {
                Run::Backfill
            },
        }
    }

    fn head(&self) -> StreamHead {
        StreamHead {
            units: self.units.into(),
            ..StreamHead::at(self.pos)
        }
    }
}

/// The loop's side of the ring: puts items into it, and what is missing in front of them.
#[doc(hidden)]
pub struct Records<'r> {
    writer: Writer<'r>,
    ring: &'r RecordRing,
    owed: &'r Owed,
    opening: &'r mut Opening,
}

/// Whom the loop has the stream open for.
#[derive(Copy, Clone, Debug, Default)]
struct Opening {
    /// Of the ring's reader when the arguments were sent.
    epoch: u16,
    /// The board had it open for this reader.
    was_open: bool,
}

impl Records<'_> {
    /// Whether an item of `len` bytes with a position, and any gaps in front of it, ever fit.
    fn can_hold(&self, len: usize) -> bool {
        RECORD_HEAD_LEN + 1 + GAPS_LEN + POSITION_LEN + len <= self.ring.capacity()
    }

    /// Whether an item of `len` bytes with a position, and any gaps in front of it, fit now.
    fn has_room(&self, len: usize) -> bool {
        1 + GAPS_LEN + POSITION_LEN + len <= self.ring.room()
    }

    /// Adds an item. Without room it is dropped, and its units are counted.
    fn item(&mut self, at: Option<Position>, data: &[u8], units: u32) {
        let is_too_long = RECORD_HEAD_LEN + 1 + data.len() > self.ring.capacity();
        let pushed = match at {
            Some(at) => self.push(Kind::ItemAt, &at.to_bytes(), data),
            None if is_too_long => self.push(Kind::TooLong, &[], &[]),
            None => self.push(Kind::Item, &[], data),
        };
        // `TooLong` with the gaps in front: it fits once the task took them
        if matches!(pushed, Pushed::Full | Pushed::TooLong) {
            self.missed(Missed {
                units: Some(units),
                by: MissedBy::Ring,
            });
        }
    }

    /// Says that the item at `at` never fits. [has_room](Self::has_room) said that there is room for this.
    fn too_long(&mut self, at: Position) {
        self.push(Kind::TooLong, &at.to_bytes(), &[]);
    }

    /// Adds the gaps that were found at once.
    fn gaps(&mut self, gaps: &Gaps) {
        for gap in gaps.iter() {
            self.missed(Missed {
                units: Some(u32::try_from(gap.units).unwrap_or(UNKNOWN - 1)),
                by: gap.cause.into(),
            });
        }
    }

    /// Adds a gap behind the newest record.
    fn missed(&mut self, missed: Missed) {
        self.owed.add(self.opening.epoch, Missing::new(missed));
    }

    /// Adds a record with what is missing in front of it, which waits on when there is no room.
    fn push(&mut self, kind: Kind, at: &[u8], data: &[u8]) -> Pushed {
        let epoch = self.opening.epoch;
        // taken first: a task on a higher priority would tell it once more
        let missing = self.owed.take(epoch);
        let mut gaps = [0; GAPS_LEN];
        let (bits, len) = missing.write(&mut gaps);
        let (gaps, _) = gaps.split_at(len);
        let pushed = self
            .writer
            .push(epoch, &[&[kind as u8 | bits], gaps, at, data]);
        if pushed != Pushed::Stored {
            self.owed.add(epoch, missing);
        }
        pushed
    }
}

/// What the task is done with since the stream was opened: a reliable stream acknowledges it.
#[doc(hidden)]
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub struct Done {
    /// The newest item it is done with, of the live run and of the backlog: after a reconnect both come at once.
    at: [Option<Position>; 2],
    /// Bytes of all of them, wraps.
    bytes: u32,
}

impl Done {
    const NONE: Self = Self {
        at: [None; 2],
        bytes: 0,
    };
}

/// A stream to read, for a `static`: items wait in `BYTES` bytes for the task, each with 3 more in front, 15 of a
/// reliable stream, and up to 16 more behind a gap. The board has about as many items of a reliable stream on their way
/// as there is room for. `ARGS` bytes hold the arguments, which are sent again after a reconnect.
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
    owed: Owed,
    /// Of the loop.
    state: LendCell<Loop<<S::Delivery as StreamDelivery>::State>>,
    done: Mutex<Cell<Done>>,
}

/// What the loop keeps of a [Stream].
struct Loop<T> {
    delivery: T,
    opening: Opening,
}

impl<S: StreamOf, const BYTES: usize, const ARGS: usize> Stream<S, BYTES, ARGS> {
    /// A stream that isn't open.
    #[expect(
        clippy::new_without_default,
        reason = "a static is made by a const fn, which a `Default` can't be"
    )]
    pub const fn new() -> Self {
        const {
            assert!(
                BYTES >= RECORD_HEAD_LEN + 1 + GAPS_LEN + POSITION_LEN,
                "a ring has room for the gaps and the position of an item"
            );
        };
        Self {
            door: Door::new(),
            args: ArgsCell::new(),
            records: RecordRing::new(),
            owed: Owed::new(),
            state: LendCell::new(Loop {
                delivery: <S::Delivery as StreamDelivery>::STATE,
                opening: Opening {
                    epoch: 0,
                    was_open: false,
                },
            }),
            done: Mutex::new(Cell::new(Done::NONE)),
        }
    }

    fn done(&self) -> Done {
        critical_section::with(|cs| self.done.borrow(cs).get())
    }

    fn is_empty(&self) -> bool {
        let ring: &RecordRing = &self.records;
        ring.len() == 0
    }

    /// When the loop has something to do for it, in ms, 0 for at once.
    fn poll_at(&self) -> Option<u64> {
        let state = self.state.lend()?;
        S::Delivery::poll_at(&state.delivery, &self.done(), self.is_empty())
    }

    /// Runs `f` with the state of the loop and the writing side of the ring, which the loop alone takes.
    fn with<T>(
        &self,
        f: impl FnOnce(&mut <S::Delivery as StreamDelivery>::State, &mut Records<'_>) -> T,
    ) -> Option<T> {
        let mut state = self.state.lend()?;
        let Loop { delivery, opening } = &mut *state;
        let ring: &RecordRing = &self.records;
        let mut records = Records {
            writer: ring.writer()?,
            ring,
            owed: &self.owed,
            opening,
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
            let is_new = !records.opening.was_open;
            if is_new {
                // before the arguments are read: a task that opens it anew writes them, then restarts the ring. So
                // the answer to these arguments never reaches the reader of others.
                records.opening.epoch = records.ring.epoch();
            }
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
            let is_new = !records.opening.was_open;
            if is_new {
                records.opening.was_open = true;
                if records.push(Kind::Opened, &[], result) == Pushed::TooLong {
                    return Err(RouteEnd(End::Failed(Failure::TooLong {
                        len: u32::try_from(result.len()).ok().map(Bytes::new),
                        max: Bytes::new(u32::try_from(BYTES).unwrap_or(u32::MAX)),
                    })));
                }
            }
            if S::VALUE_IS_RESULT && !result.is_empty() && is_err(result) {
                return Err(RouteEnd(End::Own));
            }
            S::Delivery::opened(delivery, &opened, is_new, records)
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
            state.opening = Opening::default();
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

    /// The task took something, or the board waits for an answer. An acknowledgement that can wait is named by
    /// [poll_timeout](Route::poll_timeout): the loop asks this one whenever a task woke it, and that one after it.
    fn has_work(&self) -> bool {
        self.poll_at() == Some(0)
    }

    fn next<'r>(
        &'r self,
        now: u64,
        path: &[ResourceIndex],
        len_max: usize,
        scratch: &mut [u8],
    ) -> Option<RouteMessage<'r>> {
        let mut state = self.state.lend()?;
        // the loop asks a little early: not yet due here, it would ask again at once
        let now_ms = now.latest_due() / 1000;
        let sideband =
            S::Delivery::poll(&mut state.delivery, now_ms, &self.done(), self.is_empty())?;
        let len_max = len_max.min(scratch.len());
        let out = scratch.get_mut(..len_max)?;
        let len = write_stream(out, 0, path, &StreamKind::Sideband(sideband), &[]).ok()?;
        Some(RouteMessage(Place::Scratch(len)))
    }

    fn poll_timeout(&self) -> Option<u64> {
        Some(self.poll_at()?.saturating_mul(1000))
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

/// What a stream lost, told in front of the item after it, or at once when the task has all items.
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
#[cfg_attr(feature = "defmt", derive(defmt::Format))]
pub struct Missed {
    /// How many units, items of a plain stream; `None` when nobody can know: the link was lost, and the stream is a
    /// plain one, or the board started it anew.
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

impl MissedBy {
    const ALL: [Self; 4] = [Self::Ring, Self::Device, Self::Link, Self::Store];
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
    /// The link was lost, and nobody knows what the board sent meanwhile.
    const UNKNOWN: Self = Self {
        units: None,
        by: MissedBy::Link,
    };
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
    owed: &'p Owed,
    /// Of the ring, for this reader.
    epoch: u16,
    /// What is missing in front of the oldest record, as far as the task wasn't told.
    untold: Missing,
    /// `untold` was read from the oldest record.
    is_begun: bool,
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
        poll_fn(|cx| {
            self.ticket.park(cx);
            // before the look at the ring: what was received is given out first
            let end = self.ticket.end();
            if self.records.record(0).is_some() {
                return Poll::Ready(Ok(()));
            }
            end.map_or(Poll::Pending, |end| Poll::Ready(Err(end)))
        })
        .await
        .map_err(OpenError::Ended)?;
        let Some(Record {
            kind: Kind::Opened,
            content: result,
            ..
        }) = self.oldest()
        else {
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
        poll_fn(|cx| {
            self.ticket.park(cx);
            // before the look at the ring: what was received is given out first
            let end = self.ticket.end();
            match self.advance() {
                Ok(true) => Poll::Ready(Ok(())),
                Ok(false) => end.map_or(Poll::Pending, |end| {
                    Poll::Ready(Err(StreamError::Ended(end)))
                }),
                Err(e) => Poll::Ready(Err(e)),
            }
        })
        .await?;
        self.item()
    }

    /// The next item if it is there already, else `None`.
    ///
    /// # Errors
    ///
    /// As [next](Self::next).
    pub fn try_next(&mut self) -> Result<Option<S::Item<'_>>, StreamError> {
        // before the look at the ring: what was received is given out first
        let end = self.ticket.end();
        if self.advance()? {
            return self.item().map(Some);
        }
        end.map_or(Ok(None), |end| Err(StreamError::Ended(end)))
    }

    /// Whether the board has the stream open: `false` before its answer, and while there is no link.
    pub fn is_open(&self) -> bool {
        self.ticket.is_open()
    }

    fn oldest(&self) -> Option<Record<'_>> {
        Record::read(self.records.record(0)?)
    }

    /// Goes on behind the item the task had: `true` for the next item, which stays in the ring while the task has it,
    /// `false` when there is nothing to tell now.
    fn advance(&mut self) -> Result<bool, StreamError> {
        if core::mem::take(&mut self.is_taken) {
            self.leave();
        }
        loop {
            if let Some(missed) = self.untold.take_first() {
                return Err(StreamError::Missed(missed));
            }
            let Some((kind, missing)) = self.oldest().map(|oldest| (oldest.kind, oldest.missing))
            else {
                self.untold = self.missing_at_end();
                if self.untold == Missing::NONE {
                    return Ok(false);
                }
                continue;
            };
            if !core::mem::replace(&mut self.is_begun, true) {
                self.untold = missing;
                continue;
            }
            match kind {
                Kind::Item | Kind::ItemAt => {
                    self.is_taken = true;
                    return Ok(true);
                }
                Kind::Opened => self.leave(),
                Kind::TooLong => {
                    self.leave();
                    return Err(StreamError::Malformed);
                }
            }
        }
    }

    /// Takes what is missing behind the last record, once the task has them all.
    fn missing_at_end(&self) -> Missing {
        // in one section with the look at the ring: the loop could add an item in between, which comes first
        critical_section::with(|_| {
            if self.records.record(0).is_some() {
                return Missing::NONE;
            }
            self.owed.take(self.epoch)
        })
    }

    /// Drops the oldest record. The loop acknowledges it if it has a position.
    fn leave(&mut self) {
        let item = if S::Delivery::IS_ACKNOWLEDGED {
            let positioned = self.oldest().and_then(|oldest| oldest.positioned());
            positioned.map(|(at, item)| (at, item.len()))
        } else {
            None
        };
        self.records.pop();
        self.is_begun = false;
        self.is_skipped = true;
        if let Some((at, len)) = item {
            critical_section::with(|cs| {
                let cell = self.done.borrow(cs);
                let mut done = cell.get();
                let [live, backlog] = &mut done.at;
                let newest = match at.run {
                    Run::Live => live,
                    Run::Backfill => backlog,
                };
                *newest = Some(at);
                // a ring is shorter than 64 KB
                done.bytes = done.bytes.wrapping_add(len as u32);
                cell.set(done);
            });
        }
        if S::Delivery::IS_ACKNOWLEDGED {
            // also without a position: a refused item is asked for again when the ring is empty
            self.ticket.wake_loop();
        }
    }

    fn item(&self) -> Result<S::Item<'_>, StreamError> {
        let item = self.oldest().and_then(|oldest| match oldest.kind {
            Kind::Item => Some(oldest.content),
            _ => Some(oldest.positioned()?.1),
        });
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
                let epoch = records.restart();
                stream.owed.restart(epoch);
                critical_section::with(|cs| stream.done.borrow(cs).set(Done::NONE));
                reader = Some((records, epoch));
                Ok(())
            })?;
        let (records, epoch) = reader.ok_or(RouteError::InUse)?;
        Ok(StreamReader {
            records,
            ticket,
            done: &stream.done,
            owed: &stream.owed,
            epoch,
            untold: Missing::NONE,
            is_begun: false,
            is_taken: false,
            is_skipped: false,
            stream: PhantomData,
        })
    }
}

#[cfg(test)]
mod tests;
