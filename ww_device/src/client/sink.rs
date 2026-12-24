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

use core::cell::Cell;
use core::marker::PhantomData;

use critical_section::Mutex;
use wire_weaver::shrink_wrap::{self, SerializeShrinkWrap};
use ww_client_server::ResourceIndex;
use ww_client_server::util::Routed;
use ww_link::WireVersion;
use ww_stream::sink::{SinkConfig, SinkItem, SinkStore, SinkTx, SinkTxError};

use super::lend::LendCell;
use super::ring::{RecordRing, Writer};
use super::route::{Door, RouteEnd, RouteMessage, Ticket, sealed};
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
pub trait SinkFlow: sealed::Sealed + Sync + 'static {}

/// Items are sent once, as fast as the link takes them.
#[derive(Copy, Clone, Debug)]
pub enum PlainSink {}

/// The board grants how many bytes it takes, and items it didn't get are sent again.
#[derive(Copy, Clone, Debug)]
pub enum CreditSink {}

impl sealed::Sealed for PlainSink {}
impl sealed::Sealed for CreditSink {}
impl SinkFlow for PlainSink {}
impl SinkFlow for CreditSink {}

/// Bytes in front of each item in the ring of a [Sink]: room for the head of its message, written when it is sent, so
/// that the message goes out from where the item lies.
pub(super) const SINK_HEAD_LEN: usize = 32;

/// When a credit sink asks the board where it is, and when it gives up: those of the PC client.
const TIMING: SinkConfig = SinkConfig {
    query_interval_ms: 1000,
    stall_timeout_ms: Some(30_000),
};

/// Unacknowledged items as marks: the bytes are records of a ring or are read again. `ITEMS` of them at most.
#[derive(Debug)]
pub struct Marks<const ITEMS: usize> {
    items: [SinkItem; ITEMS],
    first: u8,
    len: u8,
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
        }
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

    fn push(&mut self, _item: SinkItem, _new: usize) {
        todo!("CLT-129")
    }

    fn item(&self, _at: usize) -> Option<SinkItem> {
        todo!("CLT-129")
    }

    fn pop(&mut self) {
        todo!("CLT-129")
    }

    fn clear(&mut self) {
        todo!("CLT-129")
    }
}

/// A sink to write, for a `static`: items wait in `BYTES` bytes until the board has them, each with
/// 34 bytes in front. `ITEMS` of them can be on their way.
///
/// - Its loop has it in its list: [PeerLink::with_routes](super::PeerLink::with_routes).
/// - The generated method opens it, for one task at a time. Dropping the [SinkWriter] closes it; await
///   [flush](SinkWriter::flush) first.
///
/// After a lost link the loop opens it again, and a credit sink goes on where the board is.
pub struct Sink<S: SinkOf, const BYTES: usize, const ITEMS: usize = 8> {
    door: Door,
    records: RecordRing<[u8; BYTES]>,
    /// Of the loop.
    tx: LendCell<SinkTx<Marks<ITEMS>>>,
    sink: PhantomData<fn() -> S>,
}

impl<S: SinkOf, const BYTES: usize, const ITEMS: usize> Sink<S, BYTES, ITEMS> {
    /// A sink that isn't open.
    #[expect(
        clippy::new_without_default,
        reason = "a static is made by a const fn, which a `Default` can't be"
    )]
    pub const fn new() -> Self {
        Self {
            door: Door::new(),
            records: RecordRing::new(),
            tx: LendCell::new(SinkTx::with_store(TIMING, Marks::new())),
            sink: PhantomData,
        }
    }
}

impl<S: SinkOf, const BYTES: usize, const ITEMS: usize> sealed::Sealed for Sink<S, BYTES, ITEMS> {}

impl<S: SinkOf, const BYTES: usize, const ITEMS: usize> Route for Sink<S, BYTES, ITEMS> {
    fn door(&self) -> &Door {
        &self.door
    }

    /// `StreamKind::Open` with the cursor of [SinkTx::open], after a lost link of [SinkTx::resume].
    fn write_open(
        &self,
        _seq: u32,
        _path: &[ResourceIndex],
        _out: &mut [u8],
    ) -> Result<usize, shrink_wrap::Error> {
        todo!("CLT-129")
    }

    fn opened(&self, _now: u64, _value: &[u8]) -> Result<(), RouteEnd> {
        todo!("CLT-129")
    }

    /// `StreamSideband::Close`.
    fn write_close(
        &self,
        _path: &[ResourceIndex],
        _out: &mut [u8],
    ) -> Result<usize, shrink_wrap::Error> {
        todo!("CLT-129")
    }

    fn lost(&self, _is_kept: bool) {
        todo!("CLT-129")
    }

    /// The sideband of the board, for [SinkTx::on_sideband].
    fn receive(&self, _now: u64, _event: &mut Routed<'_>) -> Result<(), RouteEnd> {
        todo!("CLT-129")
    }

    fn has_work(&self) -> bool {
        todo!("CLT-129")
    }

    /// An item again, a new one, or what [SinkTx::due] says. An item is a `Place::Record`.
    fn next<'r>(
        &'r self,
        _now: u64,
        _path: &[ResourceIndex],
        _len_max: usize,
        _scratch: &mut [u8],
    ) -> Option<RouteMessage<'r>> {
        todo!("CLT-129")
    }

    fn poll_timeout(&self) -> Option<u64> {
        todo!("CLT-129")
    }
}

/// Where the bytes of a [SinkFrom] come from.
pub trait SinkSource: Send + 'static {
    /// Writes the bytes at `at` into `out`, and returns how many: less than `out` only at the end of the data. The
    /// same position can be asked for again, and gives the same bytes. The loop calls it: it must not take long.
    fn read(&mut self, at: u64, out: &mut [u8]) -> usize;
}

impl<F: FnMut(u64, &mut [u8]) -> usize + Send + 'static> SinkSource for F {
    fn read(&mut self, at: u64, out: &mut [u8]) -> usize {
        self(at, out)
    }
}

/// A credit sink of bytes that are read from `F` when they are sent, for a `static`: RAM holds one message of `BYTES`
/// bytes. `ITEMS` of them can be on their way.
///
/// Used as a [Sink]; its task has a [SinkFeed].
pub struct SinkFrom<S: SinkOf<Flow = CreditSink>, F, const BYTES: usize, const ITEMS: usize = 8> {
    door: Door,
    /// Of the loop.
    source: LendCell<(SinkTx<Marks<ITEMS>>, F)>,
    message: LendCell<[u8; BYTES]>,
    /// Up to where the task wants the data sent, and up to where the board has it.
    marks: Mutex<Cell<FeedMarks>>,
    sink: PhantomData<fn() -> S>,
}

/// How far a [SinkFrom] is.
#[derive(Copy, Clone, Debug)]
struct FeedMarks {
    until: u64,
    acked: u64,
}

impl<S: SinkOf<Flow = CreditSink>, F, const BYTES: usize, const ITEMS: usize>
    SinkFrom<S, F, BYTES, ITEMS>
{
    /// A sink that isn't open.
    pub const fn new(source: F) -> Self {
        const { assert!(S::IS_BYTES, "only a sink of bytes is read at a position") };
        Self {
            door: Door::new(),
            source: LendCell::new((SinkTx::with_store(TIMING, Marks::new()), source)),
            message: LendCell::new([0; BYTES]),
            marks: Mutex::new(Cell::new(FeedMarks { until: 0, acked: 0 })),
            sink: PhantomData,
        }
    }
}

impl<S: SinkOf<Flow = CreditSink>, F, const BYTES: usize, const ITEMS: usize> sealed::Sealed
    for SinkFrom<S, F, BYTES, ITEMS>
{
}

/// The same session as of a [Sink], with other bytes; what they share is a function on `SinkTx<Marks<ITEMS>>`.
impl<S: SinkOf<Flow = CreditSink>, F: SinkSource, const BYTES: usize, const ITEMS: usize> Route
    for SinkFrom<S, F, BYTES, ITEMS>
{
    fn door(&self) -> &Door {
        &self.door
    }

    fn write_open(
        &self,
        _seq: u32,
        _path: &[ResourceIndex],
        _out: &mut [u8],
    ) -> Result<usize, shrink_wrap::Error> {
        todo!("CLT-129")
    }

    fn opened(&self, _now: u64, _value: &[u8]) -> Result<(), RouteEnd> {
        todo!("CLT-129")
    }

    fn write_close(
        &self,
        _path: &[ResourceIndex],
        _out: &mut [u8],
    ) -> Result<usize, shrink_wrap::Error> {
        todo!("CLT-129")
    }

    fn lost(&self, _is_kept: bool) {
        todo!("CLT-129")
    }

    fn receive(&self, _now: u64, _event: &mut Routed<'_>) -> Result<(), RouteEnd> {
        todo!("CLT-129")
    }

    fn has_work(&self) -> bool {
        todo!("CLT-129")
    }

    /// An item is a `Place::Own`: its head and the source's bytes, written into `message`.
    fn next<'r>(
        &'r self,
        _now: u64,
        _path: &[ResourceIndex],
        _len_max: usize,
        _scratch: &mut [u8],
    ) -> Option<RouteMessage<'r>> {
        todo!("CLT-129")
    }

    fn poll_timeout(&self) -> Option<u64> {
        todo!("CLT-129")
    }
}

/// Why a sink takes nothing more, or not this item.
#[derive(Clone, Debug, PartialEq)]
#[cfg_attr(feature = "defmt", derive(defmt::Format))]
pub enum SinkError {
    /// The item is longer than the ring, the board's buffer or its longest message. The next one can fit.
    TooLong,
    /// No units, or more than a board can grant.
    BadUnits,
    /// The board has another session: it restarted, or the sink was taken over. What it had is gone; open the sink
    /// again and start anew.
    SessionLost,
    /// The board took nothing for as long as its buffer may be full.
    Stalled,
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

/// The task's side of an open [Sink]. Dropping it closes the sink: what the board doesn't have yet is not sent.
pub struct SinkWriter<'p, S: SinkOf> {
    /// In front of `ticket`: dropped first, so that the next writer finds the ring free.
    records: Writer<'p>,
    ticket: Ticket<'p>,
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
    pub async fn send(&mut self, _item: &S::Item<'_>) -> Result<(), SinkError> {
        todo!("CLT-129")
    }

    /// [send](Self::send) for an item of `units` units, e.g. a batch of samples; of a credit sink that isn't one of
    /// bytes.
    ///
    /// # Errors
    ///
    /// See [SinkError].
    pub async fn send_units(&mut self, _item: &S::Item<'_>, _units: u32) -> Result<(), SinkError> {
        todo!("CLT-129")
    }

    /// Waits until the board has every item; a plain sink until all are sent.
    ///
    /// # Errors
    ///
    /// See [SinkError].
    pub async fn flush(&mut self) -> Result<(), SinkError> {
        todo!("CLT-129")
    }

    /// Whether the board has the sink open: `false` before its answer, and while there is no link.
    pub fn is_open(&self) -> bool {
        self.ticket.is_open()
    }
}

/// The task's side of an open [SinkFrom]. Dropping it closes the sink.
pub struct SinkFeed<'p> {
    marks: &'p Mutex<Cell<FeedMarks>>,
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
    pub async fn send_until(&mut self, _end: u64) -> Result<(), SinkError> {
        todo!("CLT-129")
    }

    /// Up to where the board has the data.
    pub fn acked(&self) -> u64 {
        critical_section::with(|cs| self.marks.borrow(cs).get().acked)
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
        _sink: &'p Sink<S, BYTES, ITEMS>,
        _path: [ResourceIndex; N],
        _since: Option<WireVersion>,
    ) -> Result<SinkWriter<'p, S>, RouteError> {
        todo!("CLT-129")
    }

    /// Opens `sink` at `path`, whose bytes come from its source; generated methods call this.
    ///
    /// # Errors
    ///
    /// [RouteError::InUse] while another task feeds it.
    pub fn open_sink_from<S, F, const N: usize, const BYTES: usize, const ITEMS: usize>(
        self,
        _sink: &'p SinkFrom<S, F, BYTES, ITEMS>,
        _path: [ResourceIndex; N],
        _since: Option<WireVersion>,
    ) -> Result<SinkFeed<'p>, RouteError>
    where
        S: SinkOf<Flow = CreditSink>,
        F: SinkSource,
    {
        todo!("CLT-129")
    }
}
