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

use core::marker::PhantomData;

use wire_weaver::shrink_wrap::{self, DeserializeShrinkWrap};
use ww_client_server::ResourceIndex;
use ww_client_server::request::RequestInfo;
use ww_client_server::util::Routed;
use ww_link::WireVersion;
use ww_stream::rx::{Cause, Delivery, Receiver};

use super::lend::LendCell;
use super::ring::{Reader, RecordRing};
use super::route::{ArgsCell, Door, RouteEnd, RouteMessage, Ticket, sealed};
use super::{CallError, Caller, Route, RouteError};

/// A stream of an API; a generated client implements it for the stream's `request::<name>::Open`.
pub trait StreamOf: RequestInfo + Sync {
    /// An item, borrowed from the ring. The bytes of a stream of bytes are `TailBytes`.
    type Item<'i>: DeserializeShrinkWrap<'i>;
    /// How it is delivered: [PlainStream], [CountedStream] or [ReliableStream].
    type Delivery: StreamDelivery;
}

/// How a stream is delivered. A type, so that a client of plain streams has no code for positions.
pub trait StreamDelivery: sealed::Sealed + Sync + 'static {
    /// What the loop keeps to receive it.
    #[doc(hidden)]
    type State: Send;
    #[doc(hidden)]
    const STATE: Self::State;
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
}

impl StreamDelivery for CountedStream {
    type State = Receiver;
    const STATE: Receiver = Receiver::new(Delivery::Counted);
}

impl StreamDelivery for ReliableStream {
    type State = Receiver;
    /// The window is set when the stream is opened: half of the ring's bytes.
    const STATE: Receiver = Receiver::new(Delivery::Reliable);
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
    state: LendCell<<S::Delivery as StreamDelivery>::State>,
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
            state: LendCell::new(<S::Delivery as StreamDelivery>::STATE),
        }
    }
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
        _seq: u32,
        _path: &[ResourceIndex],
        _out: &mut [u8],
    ) -> Result<usize, shrink_wrap::Error> {
        todo!("CLT-127")
    }

    /// Of a plain stream `value` is a `StreamOpened` too. The function's own result goes into the ring, only the first
    /// time; an `Err` ends the route with `End::Own`. The gaps the board reports go into the ring.
    fn opened(&self, _now: u64, _value: &[u8]) -> Result<(), RouteEnd> {
        todo!("CLT-127")
    }

    /// `StreamSideband::Close`.
    fn write_close(
        &self,
        _path: &[ResourceIndex],
        _out: &mut [u8],
    ) -> Result<usize, shrink_wrap::Error> {
        todo!("CLT-127")
    }

    /// Kept: a gap of unknown length for a plain stream, nothing for the others. Else the receiver starts anew.
    fn lost(&self, _is_kept: bool) {
        todo!("CLT-127")
    }

    fn receive(&self, _now: u64, _event: &mut Routed<'_>) -> Result<(), RouteEnd> {
        todo!("CLT-127")
    }

    fn has_work(&self) -> bool {
        todo!("CLT-127")
    }

    fn next<'r>(
        &'r self,
        _now: u64,
        _path: &[ResourceIndex],
        _len_max: usize,
        _scratch: &mut [u8],
    ) -> Option<RouteMessage<'r>> {
        todo!("CLT-127")
    }

    fn poll_timeout(&self) -> Option<u64> {
        todo!("CLT-127")
    }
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
    stream: PhantomData<fn() -> S>,
}

impl<S: StreamOf> StreamReader<'_, S> {
    /// Waits for the board's answer to the open: the result of the stream's function. [next](Self::next) skips it.
    ///
    /// # Errors
    ///
    /// The function's own error, or why the board can't have the stream. While there is no link it waits.
    pub async fn opened(&mut self) -> Result<S::Output<'_>, CallError<'_, S::Error<'_>>> {
        todo!("CLT-127")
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
        todo!("CLT-127")
    }

    /// The next item if it is there already, else `None`.
    ///
    /// # Errors
    ///
    /// As [next](Self::next).
    pub fn try_next(&mut self) -> Result<Option<S::Item<'_>>, StreamError> {
        todo!("CLT-127")
    }

    /// Whether the board has the stream open: `false` before its answer, and while there is no link.
    pub fn is_open(&self) -> bool {
        self.ticket.is_open()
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
        _stream: &'p Stream<S, BYTES, ARGS>,
        _path: [ResourceIndex; N],
        _since: Option<WireVersion>,
        _args: &S::Args<'_>,
    ) -> Result<StreamReader<'p, S>, RouteError> {
        todo!("CLT-127")
    }
}
