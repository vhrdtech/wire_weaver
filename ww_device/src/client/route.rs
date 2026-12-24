//! What the board sends by itself, and what is sent to it without an answer: streams, observed properties and sinks.
//!
//! Each of them is a `static` of its own, a [Route]: a task opens it and works with its data, the loop talks to the
//! board. The loop gets the ones of a board as a list ([PeerLink::with_routes](super::PeerLink::with_routes)); a
//! board without a list has no code for them.
//!
//! What they have in common is here. A task says what it wants at the [Door], and the loop has it so:
//!
//! 1. The link is up and the route is wanted: the loop sends its open ([Route::write_open]).
//! 2. The board agreed ([Route::opened]): events go to [Route::receive], messages come from [Route::next].
//! 3. The link is lost ([Route::lost]): the loop opens it again, by itself, once there is a link.
//! 4. The task dropped its handle, or the board refused: the loop sends [Route::write_close] where it has to.
//!
//! So a task that drops a wait, e.g. in a `select`, never leaves a route half open.

use core::cell::{Cell, RefCell};
use core::convert::Infallible;
use core::ops::Range;
use core::task::Context;

use critical_section::Mutex;
use wire_weaver::CommonError;
use wire_weaver::shrink_wrap::{self, BufWriter, DeserializeShrinkWrap};
use ww_client_core::{Span, Time, earliest};
use ww_client_server::util::{Routed, RoutedKind, read_routed};
use ww_client_server::ww_si::{Bytes, Millis};
use ww_client_server::{ResourceIndex, resource_path};
use ww_link::WireVersion;

use super::answer::{Returned, returned};
use super::error::{Failure, without_text};
use super::lend::Lent;
use super::pool::{LinkState, Pool, Shared};
use super::ring::Reader;
use super::session::WriteArgs;
use super::slot::WakerCell;
use super::{CallError, Refusal};
use crate::fmt::{debug, warn};

/// The longest path of a route: the levels above it and its own index. The generator checks it.
pub const PATH_LEN_MAX: usize = 8;

/// How long after an open got no answer to send it again.
const OPEN_AGAIN: Millis<u32> = Millis::new(500);

/// Most routes of one board: the loop counts them in a byte.
const ROUTES_MAX: usize = u8::MAX as usize;

/// Where a route is in the API.
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub struct RoutePath {
    at: [ResourceIndex; PATH_LEN_MAX],
    len: u8,
}

impl RoutePath {
    const EMPTY: Self = Self {
        at: resource_path([0; PATH_LEN_MAX]),
        len: 0,
    };

    /// The path of a stream or a sink; of an observed property that of its level.
    pub fn new<const N: usize>(path: [ResourceIndex; N]) -> Self {
        const { assert!(N <= PATH_LEN_MAX, "the path of a route is too long") };
        let mut at = Self::EMPTY.at;
        for (to, from) in at.iter_mut().zip(path) {
            *to = from;
        }
        // at most `PATH_LEN_MAX`
        Self { at, len: N as u8 }
    }

    /// The indices.
    pub fn as_slice(&self) -> &[ResourceIndex] {
        self.at.get(..self.len.into()).unwrap_or(&[])
    }

    fn is(&self, event: &Routed<'_>) -> bool {
        let of_event = event.path.iter().map(Result::ok);
        of_event.eq(self.as_slice().iter().map(|index| Some(*index)))
    }
}

/// Why a route ended, for its task.
#[derive(Clone, Debug, PartialEq)]
pub(super) enum End {
    /// It can't be asked for: the board is too old for it, or its message is too long.
    Failed(Failure),
    /// The board refused it with an error every API shares.
    Common(CommonError<'static>),
    /// The board's generated code refused it.
    Refused(Refusal),
    /// The board's own error. The route keeps it for its task.
    Own,
    /// The board ended it.
    Closed,
    /// The board doesn't have it anymore: the loop opens it again, its task isn't told.
    Again,
}

/// Why a route gives nothing more. Its static can be opened again.
#[derive(Clone, Debug, PartialEq)]
#[cfg_attr(feature = "defmt", derive(defmt::Format))]
pub enum RouteError {
    /// Another task has this static open.
    InUse,
    /// The loop of this board doesn't have the static: list it in
    /// [PeerLink::with_routes](super::PeerLink::with_routes).
    NotListed,
    /// The board refused it, or can't have it. Never `Timeout`, `Disconnected` or `NotConnected`: the loop opens a
    /// route again by itself. `Incompatible` and `Generation` stay until the board runs another firmware.
    Refused(CallError<'static, Infallible>),
    /// The board's own error, in what the stream's open returned.
    Own,
    /// The board ended it, e.g. a stream that is complete.
    Closed,
}

impl From<End> for RouteError {
    fn from(end: End) -> Self {
        match end {
            End::Failed(failure) => Self::Refused(failure.into()),
            End::Common(error) => Self::Refused(CallError::Common(error)),
            End::Refused(refusal) => Self::Refused(CallError::Refused(refusal)),
            End::Own => Self::Own,
            // `Again` never reaches a task
            End::Closed | End::Again => Self::Closed,
        }
    }
}

/// What a task wants of a route.
#[derive(Copy, Clone, Debug)]
struct Wish {
    /// Changes whenever a task opens or drops the route.
    turn: u32,
    is_wanted: bool,
    path: RoutePath,
    /// The wire version the item is in the API from.
    since: Option<WireVersion>,
}

/// How far the loop is with a route.
#[derive(Copy, Clone, Debug, Default, PartialEq, Eq)]
#[repr(u8)]
enum Stage {
    /// The board doesn't have it open.
    #[default]
    Closed,
    /// It is to be opened at this time.
    Due(u64),
    /// The open is sent and waits for its answer.
    Asked,
    Open,
    /// The board has to be told that it isn't wanted anymore.
    Leaving,
}

/// The loop's side of a [Door].
#[derive(Copy, Clone, Debug)]
struct Opening {
    stage: Stage,
    /// Of the wish that `stage` is about.
    turn: u32,
    path: RoutePath,
    /// Whether the board may have it open while it is `Due`: its answer didn't come, or was no use.
    is_sent: bool,
}

impl Opening {
    fn is_of(&self, wish: &Wish) -> bool {
        wish.is_wanted && wish.turn == self.turn
    }
}

/// Where the task and the loop of a [Route] meet: a part of its static.
pub struct Door {
    wish: Mutex<Cell<Wish>>,
    end: Mutex<RefCell<Option<End>>>,
    opening: Mutex<Cell<Opening>>,
    /// The task, which waits for an item, a value or for room.
    waker: WakerCell,
    /// Whose loop has it: the address of the [Shared] of its peer, 0 for none.
    listed: Mutex<Cell<usize>>,
}

fn id_of(shared: &Shared) -> usize {
    core::ptr::from_ref(shared).addr()
}

impl Door {
    pub(super) const fn new() -> Self {
        Self {
            wish: Mutex::new(Cell::new(Wish {
                turn: 0,
                is_wanted: false,
                path: RoutePath::EMPTY,
                since: None,
            })),
            end: Mutex::new(RefCell::new(None)),
            opening: Mutex::new(Cell::new(Opening {
                stage: Stage::Closed,
                turn: 0,
                path: RoutePath::EMPTY,
                is_sent: false,
            })),
            waker: WakerCell::new(),
            listed: Mutex::new(Cell::new(0)),
        }
    }

    /// Takes the route for a task. `prepare` puts what the open needs into the static, before the loop looks at it.
    ///
    /// # Errors
    ///
    /// [RouteError::InUse] while another [Ticket] has it.
    pub(super) fn open<'r>(
        &'r self,
        pool: &'r dyn Pool,
        path: RoutePath,
        since: Option<WireVersion>,
        prepare: impl FnOnce() -> Result<(), RouteError>,
    ) -> Result<Ticket<'r>, RouteError> {
        let turn = critical_section::with(|cs| {
            let cell = self.wish.borrow(cs);
            let wish = cell.get();
            // an odd turn has a ticket
            if wish.turn % 2 == 1 {
                return None;
            }
            let turn = wish.turn.wrapping_add(1);
            let is_wanted = false;
            cell.set(Wish {
                turn,
                is_wanted,
                path,
                since,
            });
            Some(turn)
        });
        let ticket = Ticket {
            door: self,
            pool,
            turn: turn.ok_or(RouteError::InUse)?,
        };
        critical_section::with(|cs| *self.end.borrow_ref_mut(cs) = None);
        prepare()?;
        self.change(|wish| wish.is_wanted = true);
        pool.shared().wakers.driver.wake();
        Ok(ticket)
    }

    fn change(&self, f: impl FnOnce(&mut Wish)) {
        critical_section::with(|cs| {
            let cell = self.wish.borrow(cs);
            let mut wish = cell.get();
            f(&mut wish);
            cell.set(wish);
        });
    }

    fn wish(&self) -> Wish {
        critical_section::with(|cs| self.wish.borrow(cs).get())
    }

    fn opening(&self) -> Opening {
        critical_section::with(|cs| self.opening.borrow(cs).get())
    }

    fn set_stage(&self, stage: Stage) {
        critical_section::with(|cs| {
            let cell = self.opening.borrow(cs);
            let before = cell.get();
            cell.set(Opening {
                stage,
                is_sent: matches!(
                    (before.stage, stage),
                    (Stage::Asked | Stage::Open, Stage::Due(_))
                ),
                ..before
            });
        });
    }

    /// Says to the task that there is something for it, or room.
    pub(super) fn wake(&self) {
        self.waker.wake();
    }

    /// Whether the route is open on the board, for the ticket that has it now.
    pub(super) fn is_open(&self) -> bool {
        let opening = self.opening();
        opening.stage == Stage::Open && opening.turn == self.wish().turn
    }

    /// The route is over for the ticket at `turn`; the loop doesn't open it again.
    fn finish(&self, turn: u32, end: End) {
        debug!("a route ended");
        let is_told = critical_section::with(|cs| {
            let cell = self.wish.borrow(cs);
            let mut wish = cell.get();
            let is_told = wish.turn == turn && wish.is_wanted;
            if is_told {
                wish.is_wanted = false;
                cell.set(wish);
                *self.end.borrow_ref_mut(cs) = Some(end);
            }
            is_told
        });
        if is_told {
            self.wake();
        }
    }
}

/// A task's hold on a [Route]. Dropping it closes the route.
pub(super) struct Ticket<'r> {
    door: &'r Door,
    pool: &'r dyn Pool,
    turn: u32,
}

impl Ticket<'_> {
    /// Wakes the task of `cx` at the next [Door::wake]. Look for data after this, not before.
    pub(super) fn park(&self, cx: &Context<'_>) {
        self.door.waker.set(cx);
        // a link that comes up can show that the loop doesn't have this route
        self.pool.shared().wakers.park(cx);
    }

    /// Why the route gives nothing more, `None` while it does or may again.
    pub(super) fn end(&self) -> Option<RouteError> {
        let end = critical_section::with(|cs| self.door.end.borrow_ref(cs).clone());
        if let Some(end) = end {
            return Some(end.into());
        }
        let shared = self.pool.shared();
        match shared.link() {
            LinkState::Up { .. } => {
                let listed = critical_section::with(|cs| self.door.listed.borrow(cs).get());
                (listed != id_of(shared)).then_some(RouteError::NotListed)
            }
            LinkState::Down(failure @ (Failure::Incompatible { .. } | Failure::Generation(_))) => {
                Some(RouteError::Refused(failure.into()))
            }
            LinkState::Down(_) | LinkState::Never => None,
        }
    }

    /// Whether the board has the route open: `false` before its answer, and while there is no link.
    pub(super) fn is_open(&self) -> bool {
        self.door.is_open()
    }

    /// Has the loop ask [Route::has_work] and [Route::next].
    pub(super) fn wake_loop(&self) {
        self.pool.shared().wakers.driver.wake();
    }
}

impl Drop for Ticket<'_> {
    fn drop(&mut self) {
        self.door.change(|wish| {
            wish.turn = self.turn.wrapping_add(1);
            wish.is_wanted = false;
        });
        self.wake_loop();
    }
}

/// The serialized arguments of a route, which it needs each time it is opened.
pub(super) struct ArgsCell<const N: usize>(Mutex<RefCell<(u16, [u8; N])>>);

impl<const N: usize> ArgsCell<N> {
    pub(super) const fn new() -> Self {
        Self(Mutex::new(RefCell::new((0, [0; N]))))
    }

    /// Serializes `args`, for the `prepare` of [Door::open].
    pub(super) fn set(&self, args: &dyn WriteArgs) -> Result<(), RouteError> {
        // not in the critical section: the type's own code writes them
        let mut bytes = [0; N];
        let mut wr = BufWriter::new(&mut bytes);
        let written = args.write(&mut wr).and_then(|()| wr.finish_and_take());
        let Ok(len) = written.map(|args| args.len()) else {
            return Err(RouteError::Refused(CallError::TooLong {
                len: None,
                max: Bytes::new(u32::try_from(N).unwrap_or(u32::MAX)),
            }));
        };
        let len = u16::try_from(len).unwrap_or(u16::MAX);
        critical_section::with(|cs| *self.0.borrow_ref_mut(cs) = (len, bytes));
        Ok(())
    }

    /// Reads a copy of the arguments.
    pub(super) fn with<R>(&self, f: impl FnOnce(&[u8]) -> R) -> R {
        let (len, bytes) = critical_section::with(|cs| *self.0.borrow_ref(cs));
        f(bytes.get(..len.into()).unwrap_or(&[]))
    }
}

/// Where a message to send lies.
pub(super) enum Place<'r> {
    /// The first bytes of the buffer that [Route::next] got.
    Scratch(usize),
    /// In the oldest records of a sink: this range of the record `nth`.
    Record {
        reader: Reader<'r>,
        nth: usize,
        range: Range<usize>,
    },
    /// In a buffer of the route.
    Own {
        bytes: Lent<'r, [u8]>,
        range: Range<usize>,
    },
}

impl Place<'_> {
    pub(super) fn bytes<'a>(&'a self, scratch: &'a [u8]) -> &'a [u8] {
        let found = match self {
            Self::Scratch(len) => scratch.get(..*len),
            Self::Record { reader, nth, range } => reader
                .record(*nth)
                .and_then(|record| record.get(range.clone())),
            Self::Own { bytes, range } => bytes.get(range.clone()),
        };
        found.unwrap_or(&[])
    }
}

/// The loop's side of a stream, of an observed property or of a sink: what it asks of their statics.
///
/// Every method but [door](Self::door) is called by the one loop of the board, never from two places at once. State of
/// the loop goes into a `LendCell` of the static, which is free whenever the loop asks; what the task sees goes into
/// a ring or a cell, followed by a `Door::wake`. `now` is in microseconds. No message of the board may panic it.
pub trait Route: Sync + sealed::Sealed {
    /// Where the task and the loop meet.
    #[doc(hidden)]
    fn door(&self) -> &Door;

    /// Writes the request that opens the route under the number `seq`, and gives its length. After a lost link it
    /// asks to continue where the route was, if the route can.
    #[doc(hidden)]
    fn write_open(
        &self,
        seq: u32,
        path: &[ResourceIndex],
        out: &mut [u8],
    ) -> Result<usize, shrink_wrap::Error>;

    /// The board agreed, and `value` is what it answered. The route is open unless this fails.
    #[doc(hidden)]
    fn opened(&self, now: u64, value: &[u8]) -> Result<(), RouteEnd>;

    /// Writes the message that closes the route, under the number 0, and gives its length.
    #[doc(hidden)]
    fn write_close(
        &self,
        path: &[ResourceIndex],
        out: &mut [u8],
    ) -> Result<usize, shrink_wrap::Error>;

    /// The route isn't open anymore. `is_kept`: the same ticket still wants it, so it will be opened again and goes on
    /// where it was; else the next one starts anew. `false` may come more than once.
    ///
    /// By then the next ticket can have the static already: a task drops a route and opens it again, with other
    /// arguments, values or first items, before the loop saw either. So the `prepare` of [Door::open] makes new what
    /// the task and the loop share, and this resets only the loop's own state. It never clears a ring, a value or the
    /// arguments, and what the loop still writes for the old ticket must not reach the new one.
    #[doc(hidden)]
    fn lost(&self, is_kept: bool);

    /// Reads an event with the route's path. The route is open.
    #[doc(hidden)]
    fn receive(&self, now: u64, event: &mut Routed<'_>) -> Result<(), RouteEnd>;

    /// Whether [next](Self::next) has a message. The route is open.
    #[doc(hidden)]
    fn has_work(&self) -> bool;

    /// The next message of an open route, `None` when it has nothing to say: an acknowledgement, a sink's item. It is
    /// at most as long as `len_max` and gets no answer. A short one is written into `scratch`.
    #[doc(hidden)]
    fn next<'r>(
        &'r self,
        now: u64,
        path: &[ResourceIndex],
        len_max: usize,
        scratch: &mut [u8],
    ) -> Option<RouteMessage<'r>>;

    /// When [next](Self::next) has a message though nothing happened, e.g. an acknowledgement that waits for more.
    /// The loop asks up to 10 us early.
    #[doc(hidden)]
    fn poll_timeout(&self) -> Option<u64>;
}

pub(super) mod sealed {
    pub trait Sealed {}
}

/// See [Place]; opaque outside of the client.
#[doc(hidden)]
pub struct RouteMessage<'r>(pub(super) Place<'r>);

/// See [End]; opaque outside of the client.
#[doc(hidden)]
pub struct RouteEnd(pub(super) End);

impl From<shrink_wrap::Error> for RouteEnd {
    fn from(e: shrink_wrap::Error) -> Self {
        warn!("malformed message of a route: {:?}", e);
        Self(End::Failed(Failure::Malformed))
    }
}

/// The routes of a board: [NoRoutes], or [Routes]. Nothing else implements it.
pub trait RouteList<'p>: sealed::Sealed {
    /// Whether there are any: `false` leaves their code out.
    #[doc(hidden)]
    const ROUTES: bool;
    /// A message of one, on its way out.
    #[doc(hidden)]
    type Message: Outgoing;

    #[doc(hidden)]
    fn list(&self) -> &'p [&'p dyn Route];

    /// Whose turn it is to send.
    #[doc(hidden)]
    fn round(&self) -> Option<&Cell<Round>>;

    #[doc(hidden)]
    fn message(message: RouteMessage<'p>) -> Option<Self::Message>;
}

/// Most messages of open routes between two looks at what came in: a task that fills a sink all the time must not keep
/// the loop from reading.
pub(super) const SENT_IN_A_ROW_MAX: u8 = 8;

/// Which route of a list sends next, so that a busy one doesn't hold up those behind it.
#[doc(hidden)]
#[derive(Copy, Clone, Debug)]
pub struct Round {
    /// Its place in the list.
    first: u8,
    /// Messages that may still go out before the loop reads again.
    left: u8,
}

impl Round {
    pub(super) const NEW: Self = Self {
        first: 0,
        left: SENT_IN_A_ROW_MAX,
    };

    /// The loop has read what came in.
    pub(super) fn start(&mut self) {
        self.left = SENT_IN_A_ROW_MAX;
    }
}

/// A message on its way out.
#[doc(hidden)]
pub trait Outgoing {
    fn bytes<'a>(&'a self, scratch: &'a [u8]) -> &'a [u8];
}

impl Outgoing for Infallible {
    fn bytes<'a>(&'a self, _scratch: &'a [u8]) -> &'a [u8] {
        match *self {}
    }
}

impl Outgoing for RouteMessage<'_> {
    fn bytes<'a>(&'a self, scratch: &'a [u8]) -> &'a [u8] {
        self.0.bytes(scratch)
    }
}

/// No streams, observed properties or sinks: the default of a [PeerLink](super::PeerLink), without any code.
#[derive(Copy, Clone, Debug, Default)]
pub struct NoRoutes;

impl sealed::Sealed for NoRoutes {}

impl<'p> RouteList<'p> for NoRoutes {
    const ROUTES: bool = false;
    type Message = Infallible;

    #[inline(always)]
    fn list(&self) -> &'p [&'p dyn Route] {
        &[]
    }

    #[inline(always)]
    fn round(&self) -> Option<&Cell<Round>> {
        None
    }

    fn message(_message: RouteMessage<'p>) -> Option<Infallible> {
        None
    }
}

/// The streams, observed properties and sinks of a board, see [PeerLink::with_routes](super::PeerLink::with_routes).
pub struct Routes<'p> {
    list: &'p [&'p dyn Route],
    round: Cell<Round>,
}

impl Drop for Routes<'_> {
    /// The loop is gone.
    fn drop(&mut self) {
        run::unlist(self.list);
    }
}

impl sealed::Sealed for Routes<'_> {}

impl<'p> RouteList<'p> for Routes<'p> {
    const ROUTES: bool = true;
    type Message = RouteMessage<'p>;

    fn list(&self) -> &'p [&'p dyn Route] {
        self.list
    }

    fn round(&self) -> Option<&Cell<Round>> {
        Some(&self.round)
    }

    fn message(message: RouteMessage<'p>) -> Option<RouteMessage<'p>> {
        Some(message)
    }
}

impl<'p> Routes<'p> {
    /// Marks every route of `list` as one of the peer `shared`.
    ///
    /// # Panics
    ///
    /// When another loop has one of them, or when there are too many.
    pub(super) fn new(shared: &Shared, list: &'p [&'p dyn Route]) -> Self {
        assert!(list.len() <= ROUTES_MAX, "a board has at most 255 routes");
        for route in list {
            let door = route.door();
            let other = critical_section::with(|cs| door.listed.borrow(cs).replace(id_of(shared)));
            assert!(other == 0, "a route is in the list of one loop, once");
        }
        Self {
            list,
            round: Cell::new(Round::NEW),
        }
    }
}

/// What the loop does for a list of routes. Not generic: it is there once, whatever the peers are.
pub(super) mod run {
    use super::*;

    /// The loop is gone.
    pub(crate) fn unlist(list: &[&dyn Route]) {
        lost(list);
        for route in list {
            critical_section::with(|cs| route.door().listed.borrow(cs).set(0));
        }
    }

    /// The link is lost, or not there yet.
    #[inline(never)]
    pub(crate) fn lost(list: &[&dyn Route]) {
        for route in list {
            let door = route.door();
            let opening = door.opening();
            if opening.stage != Stage::Closed {
                door.set_stage(Stage::Closed);
                let wish = door.wish();
                route.lost(opening.is_of(&wish));
            }
            // the board can have come back as another one, which the task learns from its ticket
            door.wake();
        }
    }

    /// Follows what the tasks want. The link is up, and `check` says whether the board has an item since a revision.
    /// `true`: there is something to send.
    #[inline(never)]
    pub(crate) fn advance(
        list: &[&dyn Route],
        now: u64,
        has_number: bool,
        check: &dyn Fn(Option<WireVersion>) -> Result<(), Failure>,
    ) -> bool {
        let mut has_work = false;
        for route in list {
            let door = route.door();
            let (wish, opening) = (door.wish(), door.opening());
            leave(*route);
            if door.opening().stage == Stage::Closed && wish.is_wanted {
                match check(wish.since) {
                    Ok(()) => {
                        // another ticket's place was kept when the link was lost
                        if wish.turn != opening.turn {
                            route.lost(false);
                        }
                        critical_section::with(|cs| {
                            door.opening.borrow(cs).set(Opening {
                                stage: Stage::Due(now),
                                turn: wish.turn,
                                path: wish.path,
                                is_sent: false,
                            });
                        });
                    }
                    Err(failure) => door.finish(wish.turn, End::Failed(failure)),
                }
            }
            has_work |= is_ready(*route, now, has_number);
        }
        has_work
    }

    /// Takes back what no task wants anymore.
    fn leave(route: &dyn Route) {
        let door = route.door();
        let opening = door.opening();
        if opening.is_of(&door.wish()) {
            return;
        }
        match opening.stage {
            Stage::Due(_) if !opening.is_sent => door.set_stage(Stage::Closed),
            Stage::Asked | Stage::Open | Stage::Due(_) => {
                door.set_stage(Stage::Leaving);
                route.lost(false);
            }
            Stage::Closed | Stage::Leaving => {}
        }
    }

    fn is_ready(route: &dyn Route, now: u64, has_number: bool) -> bool {
        match route.door().opening().stage {
            Stage::Leaving => true,
            Stage::Due(at) => has_number && at.is_due(now),
            Stage::Open => {
                route.has_work() || route.poll_timeout().is_some_and(|at| at.is_due(now))
            }
            Stage::Closed | Stage::Asked => false,
        }
    }

    /// Whether a task did something since [advance]. The link is up.
    #[inline(never)]
    pub(crate) fn has_changed(list: &[&dyn Route]) -> bool {
        list.iter().any(|route| {
            let door = route.door();
            let (wish, opening) = (door.wish(), door.opening());
            let is_same = opening.is_of(&wish);
            match opening.stage {
                Stage::Closed => wish.is_wanted,
                Stage::Open => !is_same || route.has_work(),
                Stage::Asked | Stage::Due(_) => !is_same,
                Stage::Leaving => true,
            }
        })
    }

    /// When [advance] has something to do at the latest. An open that waits for a number isn't due: the answer that
    /// frees one comes first.
    #[inline(never)]
    pub(crate) fn poll_timeout(list: &[&dyn Route], has_number: bool) -> Option<u64> {
        list.iter().fold(None, |due, route| {
            let of_route = match route.door().opening().stage {
                Stage::Due(at) if has_number => Some(at),
                Stage::Open => route.poll_timeout(),
                _ => None,
            };
            earliest(due, of_route)
        })
    }

    /// An open on its way out: the route at `nth` waits for the answer, at `turn` of its door.
    pub(crate) struct Asks {
        pub(crate) nth: u8,
        pub(crate) turn: u32,
    }

    /// Whether [next_open] needs a number.
    pub(crate) fn is_open_due(list: &[&dyn Route], now: u64) -> bool {
        list.iter()
            .any(|route| matches!(route.door().opening().stage, Stage::Due(at) if at.is_due(now)))
    }

    /// The next open or close. `seq` is a number for an open, `None` when none may be sent now.
    #[inline(never)]
    pub(crate) fn next_open<'p>(
        list: &[&'p dyn Route],
        now: u64,
        seq: Option<u32>,
        len_max: usize,
        scratch: &mut [u8],
    ) -> Option<(RouteMessage<'p>, Option<Asks>)> {
        let len_max = len_max.min(scratch.len());
        // a task can have changed its mind since `advance`
        for route in list {
            leave(*route);
        }
        // closes first: two statics can have the same path, and the board knows the path alone
        for route in list {
            let door = route.door();
            let opening = door.opening();
            if opening.stage != Stage::Leaving {
                continue;
            }
            let out = scratch.get_mut(..len_max)?;
            door.set_stage(Stage::Closed);
            // one longer than a message had an open that was too: the board doesn't have it
            if let Ok(len) = route.write_close(opening.path.as_slice(), out) {
                return Some((RouteMessage(Place::Scratch(len)), None));
            }
        }
        let seq = seq?;
        for (nth, route) in (0..).zip(list) {
            let door = route.door();
            let opening = door.opening();
            if !matches!(opening.stage, Stage::Due(at) if at.is_due(now)) {
                continue;
            }
            let turn = opening.turn;
            let out = scratch.get_mut(..len_max)?;
            let written = route.write_open(seq, opening.path.as_slice(), out);
            // a task of a higher priority opened it anew meanwhile: this path isn't of what was written
            if !opening.is_of(&door.wish()) {
                continue;
            }
            door.set_stage(Stage::Asked);
            if let Ok(len) = written {
                return Some((RouteMessage(Place::Scratch(len)), Some(Asks { nth, turn })));
            }
            door.set_stage(Stage::Closed);
            let too_long = Failure::TooLong {
                len: None,
                max: Bytes::new(u32::try_from(len_max).unwrap_or(u32::MAX)),
            };
            door.finish(turn, End::Failed(too_long));
        }
        None
    }

    /// The next message of an open route, `None` too when enough went out in a row.
    #[inline(never)]
    pub(crate) fn next<'p>(
        list: &[&'p dyn Route],
        round: &mut Round,
        now: u64,
        len_max: usize,
        scratch: &mut [u8],
    ) -> Option<RouteMessage<'p>> {
        let left = round.left.checked_sub(1)?;
        let (before, from) = list.split_at_checked(round.first.into())?;
        let in_turn = (round.first..).zip(from).chain((0..).zip(before));
        for (nth, route) in in_turn {
            let (wish, opening) = (route.door().wish(), route.door().opening());
            // what a new ticket has to say waits for its own open
            if opening.stage != Stage::Open || wish.turn != opening.turn {
                continue;
            }
            let Some(message) = route.next(now, opening.path.as_slice(), len_max, scratch) else {
                continue;
            };
            let behind = nth.wrapping_add(1);
            round.first = if usize::from(behind) < list.len() {
                behind
            } else {
                0
            };
            round.left = left;
            return Some(message);
        }
        None
    }

    /// Whether nobody waits for the answer to the open of the route `nth` anymore, sent at `turn`.
    pub(crate) fn is_gone(list: &[&dyn Route], nth: u8, turn: u32) -> bool {
        list.get(usize::from(nth)).is_none_or(|route| {
            let (wish, opening) = (route.door().wish(), route.door().opening());
            // the answer to the open of a dropped ticket is no use to the next one
            opening.stage != Stage::Asked || opening.turn != turn || !opening.is_of(&wish)
        })
    }

    /// The open of the route `nth` got no answer in time.
    pub(crate) fn timed_out(list: &[&dyn Route], now: u64, nth: u8, turn: u32) {
        if is_gone(list, nth, turn) {
            return;
        }
        if let Some(route) = list.get(usize::from(nth)) {
            debug!("no answer to the open of a route");
            route
                .door()
                .set_stage(Stage::Due(now.after(Span::from_millis(OPEN_AGAIN))));
        }
    }

    /// The answer to the open of the route `nth`, sent at `turn`.
    #[inline(never)]
    pub(crate) fn answered(list: &[&dyn Route], now: u64, nth: u8, turn: u32, event: &[u8]) {
        if is_gone(list, nth, turn) {
            return;
        }
        let Some(route) = list.get(usize::from(nth)) else {
            return;
        };
        let door = route.door();
        // a handler can answer the open of a plain stream or sink with a sideband of its own
        let sideband = read_routed(event).is_some_and(|routed| routed.kind == RoutedKind::Sideband);
        let answer = if sideband {
            Ok(Returned::Value(&[]))
        } else {
            returned(event)
        };
        let end = match answer {
            Ok(Returned::Value(value)) => {
                door.set_stage(Stage::Open);
                match route.opened(now, value) {
                    Ok(()) => {
                        door.wake();
                        return;
                    }
                    Err(RouteEnd(end)) => end,
                }
            }
            Ok(Returned::Own(_)) => End::Own,
            Ok(Returned::Refused(refusal)) => End::Refused(refusal),
            Ok(Returned::Common(mut rd)) => match CommonError::des_shrink_wrap(&mut rd) {
                Ok(error) => End::Common(without_text(error)),
                Err(_) => End::Failed(Failure::Malformed),
            },
            Err(failure) => End::Failed(failure),
        };
        close(*route, now, turn, end);
    }

    fn close(route: &dyn Route, now: u64, turn: u32, end: End) {
        let door = route.door();
        if end == End::Again {
            route.lost(true);
            // not at once: a board that always ends it would get an open in every round trip
            door.set_stage(Stage::Due(now.after(Span::from_millis(OPEN_AGAIN))));
            return;
        }
        // the board forgot the route already where it refused or ended it
        let is_known = matches!(end, End::Failed(_)) && door.opening().stage == Stage::Open;
        door.set_stage(if is_known {
            Stage::Leaving
        } else {
            Stage::Closed
        });
        route.lost(false);
        door.finish(turn, end);
    }

    /// Gives an event to the routes it belongs to. `false`: to none.
    #[inline(never)]
    pub(crate) fn receive(list: &[&dyn Route], now: u64, message: &[u8]) -> bool {
        let Some(event) = read_routed(message) else {
            return false;
        };
        let mut is_ours = false;
        for route in list {
            let door = route.door();
            let opening = door.opening();
            if opening.stage != Stage::Open || !opening.path.is(&event) {
                continue;
            }
            is_ours = true;
            if door.wish().turn != opening.turn {
                continue;
            }
            if let Err(RouteEnd(end)) = route.receive(now, &mut event.clone()) {
                close(*route, now, opening.turn, end);
            }
            // a level's observed properties share its path
            if event.kind != RoutedKind::Update {
                break;
            }
        }
        is_ours
    }
}

#[cfg(test)]
mod tests;
