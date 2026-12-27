//! Holds on trait levels (SRV-118): a program takes a level, gives signs of life, and the device brings the level to
//! its safe state when they stop.
//!
//! [Holds] is the table, a `static` of the firmware. Every server of the device gets it with
//! [with_lifecycle](crate::Server::with_lifecycle), so a hold taken over USB counts on CAN too, and its
//! [gate](Holds::gate) goes to the generated server, which refuses what a closed level doesn't take:
//!
//! ```ignore
//! static HOLDS: Holds<{ api_impl::PLACES }> = Holds::new();
//!
//! let mut server = ww_device::Server::new(..).with_lifecycle(&HOLDS);
//! // in the backend: fn levels(&mut self) -> Option<&mut dyn Levels> { Some(&mut self.server) }
//! // in the server:  fn lifecycle_gate(&self) -> &Gate { HOLDS.gate() }
//! server.on_device_start(start, &mut backend).await;
//! // the loop; before a reset:
//! server.on_going_down(GoingDown::Reboot, &mut backend).await;
//! ```
//!
//! # What an action does
//!
//! A hold covers its level and every declared level under it. A program has one token for all its holds: it may hold a
//! level and another one over or under it, each with its own time. The end of one leaves what the other covers under it
//! as it is. When a hold ends, each other level it covers has an action, children before their parent:
//!
//! 1. what still waits for the level is dropped, on every server of the device: requests at a shared time or by
//!    priority (each answered with an error), staged values, open sinks;
//! 2. the level's steps run, for its limit at most;
//! 3. the holder's own values are written, when it was lost;
//! 4. the declared safe values are written. They are the last, so they win.
//!
//! The levels take no other writes until the last of these actions is over. The values are written as any request,
//! through the backend of the server the hold was taken or fed on last, also while that one has no session.
//!
//! # When a hold ends
//!
//! At the end of its time, once the server found its receive queue empty: a sign of life that already arrived counts,
//! also when a write to the medium went over the end. A host that never stops sending can't put it off for longer than
//! [LATE_MESSAGES_MAX] messages.
//!
//! # When a server is stuck
//!
//! The host may stop reading. A write that waits for it is given up when a hold ends: the write fails, the transport is
//! down, and the action goes on. While the server acts, all it sends may delay the action by [SENDS_MAX] together. A
//! message that comes when half of this is used up is dropped, so a medium that takes 50 ms for one keeps its link.
//!
//! A session with a hold is never evicted for a new host. A program that comes back from a new address, as over UDP,
//! needs a free session for it: while all are taken it waits until its old one ends, and can lose its hold meanwhile.
//! Give the server one session more than it has programs.
//!
//! A handler is never stopped. While one waits for longer than a hold's time, another server of the device ends the
//! hold [TAKE_OVER_AFTER] its time was over, and runs the whole action. For this the other server needs a task of its
//! own and a backend of its own:
//!
//! ```ignore
//! // what both share is locked for a moment only, never while a handler waits
//! struct Backend { shared: &'static Mutex<RefCell<State>>, server: ApiServer }
//!
//! #[embassy_executor::task]
//! async fn usb(mut server: UsbServer, mut backend: Backend) -> ! { server.run(&mut backend).await }
//! #[embassy_executor::task]
//! async fn can(mut server: CanServer, mut backend: Backend) -> ! { server.run(&mut backend).await }
//! ```
//!
//! Servers in one task, or that share one backend behind a lock, can't take over: a handler that waits stops them all.
//! There, as with one server, the action waits for the handler, however long that takes.
//!
//! A server without holds ([NoTimed](crate::timed::NoTimed), the default) has no code for them: its dispatcher refuses
//! a hold as a request it doesn't know.

use core::cell::RefCell;
use core::task::{Context, Poll};
use core::time::Duration;

use embassy_sync::blocking_mutex::CriticalSectionMutex;
use embassy_sync::waitqueue::WakerRegistration;
use wire_weaver::lifecycle::{
    CheckError, Event, Gate, GoingDown, HoldRule, Instant, Level, Levels, PLACES_MAX, Place,
    ResetCause, SAFE_PATH_LEN_MAX, Start, Step,
};
use wire_weaver::shrink_wrap::{
    BufWriter, DeserializeShrinkWrap, Error as ShrinkWrapError, RefVec, RefVecBuilder,
    SerializeShrinkWrap, UNib32, UVlq32,
};
use wire_weaver::ww_api::ww_error::{CommonError, Detail};
use wire_weaver::{ConnectionId, Priority};
use ww_client_server::builder::{PlainKind, write_request};
use ww_client_server::hold::{
    HELD_ERRORS_MAX, HOLD_TIME_MIN, HeldWrite, HoldEnd, HoldEvent, HoldGranted, HoldOp,
    HoldProgress, HoldRefusal, HoldTerms, HoldToken, ItemCount, RefusedWrite, SafeWrite,
    ValuesKept, WithoutHost, ser_answer,
};
use ww_client_server::util::{ErrorBytes, Reply, read_reply, ser_err_event};
use ww_client_server::ww_si::Index;
use ww_client_server::{
    Error, ErrorKind, ErrorKindDiscriminants, PathKind, Request, RequestKind, ResourceIndex,
    err_seq,
};

use crate::fmt::{error, warn};
use crate::link::earliest;
use crate::timed::OwnWrite;

mod record;
mod shown;
mod with_holds;

use record::{FailedWrite, HoldDescription, HoldRecord, HoldState, Listed, RawError};

use shown::Last;
pub use shown::{HolderName, LastAction, OpenHold};
pub use with_holds::WithHolds;

type Millis<T> = ww_client_server::hold::Millis<T>;

/// Short times of the table. A [Duration] is seconds and nanoseconds: each sum with one takes a 64 bit product.
type Micros = ww_client_server::ww_si::Micros<u32>;

/// Bytes a device keeps of a holder's own values, for each place, unless [Holds] says otherwise.
pub const VALUES_LEN: usize = 64;

/// Bytes a device keeps of the errors of an action, for each place, unless [Holds] says otherwise. What doesn't fit is
/// only counted.
pub const FAILED_LEN: usize = 48;

/// How long everything a server sends may delay an action altogether: the outputs come first. Only the time inside the
/// writes counts, and of that only what is past the time of the next step. Late steps and slow handlers cost nothing.
pub const SENDS_MAX: Duration = Duration::from_millis(100);

/// [SENDS_MAX] as the table counts it.
const SENDS: Micros = micros(SENDS_MAX);

/// What has to be left of [SENDS_MAX] for another message.
const SEND_MIN: Micros = Micros::new(SENDS.get() / 2);

/// Async servers a device can have, unless [Holds] says otherwise: each sleeps in a task that a hold can wake.
pub const SERVERS_MAX: usize = 4;

/// How long another server of the device waits for the one a hold was taken on, before it ends the hold or goes on with
/// the action itself.
pub const TAKE_OVER_AFTER: Duration = Duration::from_millis(100);

/// [TAKE_OVER_AFTER] as the table counts it.
const LATER: Micros = micros(TAKE_OVER_AFTER);

/// Messages a server takes in past the end of a hold, before it ends the hold with more of them waiting.
pub const LATE_MESSAGES_MAX: u8 = 64;

/// How long the steps of a level may take that names no limit.
const STEP_LIMIT: Millis<u32> = Millis::new(1000);

/// Values a level writes at an event. A backend that never comes to its last one stops here.
const VALUES_MAX: u8 = u8::MAX;

/// [Hold::root] of an action of the whole device.
const DEVICE: u8 = u8::MAX;

/// [Hold::link] of a hold whose server is gone: any other one runs its action.
const NO_LINK: u32 = 0;

/// What has a level while its action is on: the words the generated server refuses a write with.
const SAFE_STATE: &str = "the way to its safe state";

/// The seq of the holds' own writes: any but 0, so that they are answered.
const OWN_SEQ: u32 = 1;

/// The holds of a device with `PLACES` places (`PLACES` of its generated server) and `BYTES` for the values of each
/// holder, a `static` of the firmware. `SERVERS` is how many async servers can have it, a blocking one takes no room.
/// `REPORT` is the bytes kept of the errors of an action, for each place.
///
/// Two parts are left out of a small firmware with 0, code and memory alike; a hold is as safe without them. With 0
/// `BYTES` the device refuses a holder's own values, [HoldRefusal::NotSupported]. With 0 `REPORT` its answer to
/// `Describe` has neither the values the API declares nor the writes that failed, which are still counted.
/// [SmallHolds] is a table without both.
pub struct Holds<
    const PLACES: usize,
    const BYTES: usize = VALUES_LEN,
    const SERVERS: usize = SERVERS_MAX,
    const REPORT: usize = FAILED_LEN,
> {
    gate: Gate,
    table: CriticalSectionMutex<RefCell<Table<PLACES, BYTES, SERVERS, REPORT>>>,
}

/// [Holds] for a small firmware: without the holder's own values and without the detailed report.
pub type SmallHolds<const PLACES: usize, const SERVERS: usize = SERVERS_MAX> =
    Holds<PLACES, 0, SERVERS, 0>;

/// All zeros at first, so that it takes no flash.
struct Table<const PLACES: usize, const BYTES: usize, const SERVERS: usize, const REPORT: usize> {
    /// Of the generated server, `None` before the first request for a hold.
    levels: Option<&'static [Level]>,
    /// What each place covers, itself too: worked out when `levels` come
    under: [Places; PLACES],
    /// Places with an open hold
    open: Places,
    /// Places whose hold ended, until the next one
    ended: Places,
    /// Places with an action that is on, over at some of them already
    acting: Places,
    /// Those of `acting` whose own part isn't over
    waits: Places,
    /// The last link number given to a server
    links: u32,
    /// Counts the ends of holds: a server compares it to find what it has to drop
    ends: u32,
    /// The device is going down: the levels stay closed after their action
    closed: bool,
    /// Counts what can give a server something to do earlier than it knew when it began to wait
    changes: u32,
    /// The task of each async server, by its link number, [NO_LINK] where none is
    waiting: [(u32, WakerRegistration); SERVERS],
    /// The last action of any place
    last: Last,
    /// Counts the holds taken and ended, see [Holds::open_changes]
    open_changes: u32,
    holds: [Hold<BYTES, REPORT>; PLACES],
}

/// The hold of one place, and the last action of it.
struct Hold<const BYTES: usize, const REPORT: usize> {
    /// What ended it
    event: HoldEvent,
    token: HoldToken,
    time: Millis<u32>,
    /// The last sign of life, or when the hold ended
    at: Instant,
    /// The server and its connection it was taken or fed on last
    link: u32,
    connection: ConnectionId,
    /// Messages that arrived since its time was over
    late: u8,
    /// A person chose that the level keeps its outputs without a host
    keep_going: bool,
    /// The hold time a person chose, 0 without one: of a program that asks for none
    time_chosen: Millis<u32>,
    who: HolderName,

    /// The place whose hold ended, or [DEVICE]: what has the same one is one action
    root: u8,
    phase: Phase,
    /// Steps: 1 after the first one. Values: the next one to write
    index: u8,
    /// When the first step ran
    since: Instant,
    /// When the action goes on. The same for all of its places
    wake: Instant,
    /// How long messages delayed the action so far, see [SENDS_MAX], also between the end of the hold and its start. The
    /// same for all of its places.
    sent: Micros,
    /// [Table::ends] when the action started, 0 before the first
    ends: u32,
    progress: HoldProgress,
    /// One of its values is being written
    writing: bool,

    /// The holder's own values, a list of [HeldWrite]
    values: [u8; BYTES],
    values_len: usize,
    /// The writes that failed, a list of [FailedWrite]
    failed: [u8; REPORT],
    failed_len: usize,
    /// Failed writes that are not in `failed`
    failed_more: u32,
}

/// A set of places, a bit for each by its number, as the gate keeps it. A place's number is where it stands in the order
/// the actions run in: children before their parent.
#[derive(Clone, Copy, PartialEq, Eq)]
struct Places(u32);

impl Places {
    const NONE: Self = Places(0);

    const fn of(number: usize) -> Self {
        const {
            assert!(
                PLACES_MAX == u32::BITS as usize,
                "a set has a bit for each place"
            )
        };
        Places(1 << (number % PLACES_MAX))
    }

    const fn has(self, number: usize) -> bool {
        self.0 & Places::of(number).0 != 0
    }

    const fn with(self, others: Self) -> Self {
        Places(self.0 | others.0)
    }

    const fn without(self, others: Self) -> Self {
        Places(self.0 & !others.0)
    }

    const fn of_both(self, others: Self) -> Self {
        Places(self.0 & others.0)
    }
}

/// What a place does next.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Phase {
    /// Drop staged values and open sinks. Every place of an action does it before the first step.
    Forget = 0,
    Steps,
    Own,
    Declared,
}

/// A place and the level it is of.
#[derive(Clone, Copy)]
struct Spot {
    level: &'static Level,
    place: Place,
}

/// The place whose turn it is.
#[derive(Clone, Copy)]
struct Current {
    place: Place,
    phase: Phase,
    index: u8,
    since: Instant,
    event: Event,
    ends: u32,
}

/// Whose actions are meant.
#[derive(Clone, Copy)]
pub enum By {
    /// Those of the holds on a server, by its link number.
    Link(u32),
    /// The one of the whole device.
    Device(Event),
}

impl By {
    /// Whether it is an action of this kind, of any server.
    fn is_kind_of<const BYTES: usize, const REPORT: usize>(
        self,
        hold: &Hold<BYTES, REPORT>,
    ) -> bool {
        matches!(self, By::Device(_)) == (hold.root == DEVICE)
    }

    fn acts_on<const BYTES: usize, const REPORT: usize>(self, hold: &Hold<BYTES, REPORT>) -> bool {
        self.is_kind_of(hold)
            && match self {
                By::Link(link) => hold.link == link,
                By::Device(_) => true,
            }
    }
}

impl Spot {
    fn number(&self) -> usize {
        self.place.number()
    }

    /// The ids of its path from the root.
    fn path(&self) -> impl Iterator<Item = u32> + use<> {
        let Spot { level, place } = *self;
        let element = place.number().saturating_sub(level.first.number()) as u32;
        level.path.iter().map(move |id| id.unwrap_or(element))
    }

    /// Whether what is at `path` is this place, over it or under it.
    fn reaches(&self, path: &[UNib32]) -> bool {
        self.path().zip(path).all(|(own, id)| own == id.0)
    }

    /// Whether what is at `path` is this place or under it.
    fn covers(&self, path: &[UNib32]) -> bool {
        self.level.path.len() <= path.len() && self.reaches(path)
    }
}

/// The place with this number.
#[inline(never)]
fn spot_at(levels: &'static [Level], number: usize) -> Option<Spot> {
    levels.iter().find_map(|level| {
        let element = number.checked_sub(level.first.number())?;
        let place = level.place(element as u32)?;
        Some(Spot { level, place })
    })
}

/// Every place, in the order the actions run in.
fn spots(levels: &'static [Level]) -> impl Iterator<Item = Spot> {
    (0..PLACES_MAX).filter_map(move |number| spot_at(levels, number))
}

/// A path from the root.
#[derive(Clone, Copy)]
struct Path {
    ids: [UNib32; SAFE_PATH_LEN_MAX],
    len: usize,
}

impl Path {
    const EMPTY: Self = Path {
        ids: [UNib32(0); SAFE_PATH_LEN_MAX],
        len: 0,
    };

    fn push(&mut self, id: UNib32) -> Option<()> {
        *self.ids.get_mut(self.len)? = id;
        self.len += 1;
        Some(())
    }

    /// `None`: one through a global trait ID, or longer than any level.
    fn of(path: &PathKind<'_>) -> Option<Self> {
        let PathKind::Absolute { path } = path else {
            return None;
        };
        let mut ids = Path::EMPTY;
        for id in path.iter() {
            ids.push(id.ok()?.get())?;
        }
        Some(ids)
    }

    /// The path of a place, `None` when it is longer than any level's.
    fn to(spot: &Spot) -> Option<Self> {
        let mut ids = Path::EMPTY;
        for id in spot.path() {
            ids.push(UNib32(id))?;
        }
        Some(ids)
    }

    fn ids(&self) -> &[UNib32] {
        &self.ids[..self.len]
    }

    fn indices(&self) -> [ResourceIndex; SAFE_PATH_LEN_MAX] {
        self.ids.map(ResourceIndex::new)
    }
}

impl<const BYTES: usize, const REPORT: usize> Hold<BYTES, REPORT> {
    /// All zeros, so that a table in a `static` takes no flash.
    const FREE: Self = Hold {
        event: HoldEvent::Closed,
        token: HoldToken::from_random(0),
        time: Millis::new(0),
        at: Instant::from_micros(0),
        link: NO_LINK,
        connection: ConnectionId::LOCAL,
        late: 0,
        keep_going: false,
        time_chosen: Millis::new(0),
        who: HolderName::NONE,
        root: 0,
        phase: Phase::Forget,
        index: 0,
        since: Instant::from_micros(0),
        wake: Instant::from_micros(0),
        sent: Micros::new(0),
        ends: 0,
        progress: HoldProgress::Acting,
        writing: false,
        values: [0; BYTES],
        values_len: 0,
        failed: [0; REPORT],
        failed_len: 0,
        failed_more: 0,
    };

    fn who(&self) -> &str {
        self.who.as_str()
    }

    /// Who has the level, as a refusal names it.
    fn by(&self) -> &str {
        match self.who() {
            "" => "the device",
            who => who,
        }
    }

    /// When the server `link` goes on with the action whose turn is at this place. `None` while another one is inside a
    /// handler for it: a handler is never run twice at once.
    fn wake_for(&self, link: u32) -> Option<Instant> {
        let is_own = self.is_own(link);
        (!self.writing || is_own).then(|| later_for(self.wake, is_own))
    }

    /// Whether the server `link` runs its action, or any one may.
    fn is_own(&self, link: u32) -> bool {
        self.link == link || self.link == NO_LINK
    }

    /// Whether a level with this `rule` keeps its outputs when the holder is lost. One without terms of its own does what the held one
    /// does.
    fn keeps(&self, rule: Option<&HoldRule>, held_keeps: bool) -> bool {
        match rule {
            Some(rule) => rule.keep_going && self.keep_going,
            None => held_keeps,
        }
    }

    /// The hold time of a program that asks for none.
    fn time_of(&self, rule: &HoldRule) -> Millis<u32> {
        let chosen = self.time_chosen.get() != 0;
        let time = if chosen { self.time_chosen } else { rule.time };
        time.min(rule.time_max)
    }

    /// Starts the action of its place, a part of the one of `root`.
    fn begin(&mut self, root: u8, ends: u32, now: Instant, sent: Micros) {
        self.root = root;
        self.phase = Phase::Forget;
        self.index = 0;
        self.since = now;
        self.wake = now;
        self.sent = sent;
        self.ends = ends;
        self.progress = HoldProgress::Acting;
        self.writing = false;
    }

    fn clear_failed(&mut self) {
        self.failed_len = 0;
        self.failed_more = 0;
    }

    fn failed(&self) -> RefVec<'_, FailedWrite<'_>> {
        if REPORT == 0 {
            return RefVec::new();
        }
        match self.failed.get(..self.failed_len) {
            // what was written by `keep_failed`
            Some(bytes) if !bytes.is_empty() => RefVec::from_ww_bytes(bytes).unwrap_or_default(),
            _ => RefVec::new(),
        }
    }

    fn keep_failed(&mut self, write: &FailedWrite<'_>) {
        if REPORT == 0 {
            self.failed_more = self.failed_more.saturating_add(1);
            return;
        }
        let mut longer = [0; REPORT];
        match self.failed_and(write, &mut longer) {
            Ok(len) => {
                self.failed = longer;
                self.failed_len = len;
            }
            Err(_) => self.failed_more = self.failed_more.saturating_add(1),
        }
    }

    /// Writes the list with `write` at its end into `buf`.
    fn failed_and(
        &self,
        write: &FailedWrite<'_>,
        buf: &mut [u8; REPORT],
    ) -> Result<usize, ShrinkWrapError> {
        let mut wr = BufWriter::new(buf);
        let mut list = RefVecBuilder::with_max_len(&mut wr, HELD_ERRORS_MAX)?;
        for kept in self.failed().iter() {
            list.push(&mut wr, &kept?)?;
        }
        list.push(&mut wr, write)?;
        list.finish(&mut wr)?;
        Ok(wr.finish_and_take()?.len())
    }

    fn record(&self, now: Instant) -> HoldRecord<'_, REPORT> {
        HoldRecord {
            event: self.event,
            who: self.who(),
            ago: Millis::new(UVlq32(ago(self.at, now).get())),
            progress: self.progress,
            failed: Listed(self.failed()),
            more: ItemCount::new(UNib32(self.failed_more)),
        }
    }
}

/// Milliseconds from `at` to `now`.
fn ago(at: Instant, now: Instant) -> Millis<u32> {
    let ago = now.as_micros().saturating_sub(at.as_micros()) / 1000;
    Millis::new(u32::try_from(ago).unwrap_or(u32::MAX))
}

const fn micros(time: Duration) -> Micros {
    Micros::new(time.as_micros() as u32)
}

/// `time` after `at`.
#[inline(never)]
fn after(at: Instant, time: Millis<u32>) -> Instant {
    Instant::from_micros(at.as_micros() + u64::from(time.get()) * 1000)
}

/// `time` after `at`.
fn later(at: Instant, time: Micros) -> Instant {
    Instant::from_micros(at.as_micros() + u64::from(time.get()))
}

/// `at` for the server that runs an action, later for another one, see [TAKE_OVER_AFTER].
fn later_for(at: Instant, is_own: bool) -> Instant {
    later(at, if is_own { Micros::new(0) } else { LATER })
}

/// From `start` to `end`, 0 when it is earlier.
#[inline(never)]
fn span(start: Instant, end: Instant) -> Micros {
    let span = end.as_micros().saturating_sub(start.as_micros());
    Micros::new(u32::try_from(span).unwrap_or(u32::MAX))
}

/// What a message has left of [SENDS_MAX].
fn left_of(sent: Micros) -> Micros {
    Micros::new(SENDS.get().saturating_sub(sent.get()))
}

impl<const PLACES: usize, const BYTES: usize, const SERVERS: usize, const REPORT: usize>
    Table<PLACES, BYTES, SERVERS, REPORT>
{
    /// Wakes the servers that wait: they work out again when they have something to do.
    fn changed(&mut self) {
        self.changes = self.changes.wrapping_add(1);
        for (_, task) in &mut self.waiting {
            task.wake();
        }
    }

    /// Keeps the levels of the generated server, and what each covers.
    fn use_levels(&mut self, levels: &'static [Level]) {
        if self
            .levels
            .is_some_and(|known| core::ptr::eq(known, levels))
        {
            return;
        }
        self.levels = Some(levels);
        for (number, under) in self.under.iter_mut().enumerate() {
            *under = Places::NONE;
            let Some(spot) = spot_at(levels, number) else {
                continue;
            };
            for other in 0..PLACES {
                let path = spot_at(levels, other).and_then(|other| Path::to(&other));
                if path.is_some_and(|path| spot.covers(path.ids())) {
                    *under = under.with(Places::of(other));
                }
            }
        }
    }

    fn spot(&self, number: usize) -> Option<Spot> {
        spot_at(self.levels?, number)
    }

    /// The terms of a hold on the place, `None` when it can't be held.
    fn rule(&self, number: usize) -> Option<&'static HoldRule> {
        self.spot(number)?.level.hold.as_ref()
    }

    /// Whether the place covers `other`, or is it.
    fn covers(&self, number: usize, other: usize) -> bool {
        self.under.get(number).is_some_and(|under| under.has(other))
    }

    /// Everything the places of `of` cover.
    fn covered_by(&self, of: Places) -> Places {
        let mut covered = Places::NONE;
        for (number, under) in self.under.iter().enumerate() {
            if of.has(number) {
                covered = covered.with(*under);
            }
        }
        covered
    }

    /// The open hold that covers the place.
    fn holder_of(&self, number: usize) -> Option<&Hold<BYTES, REPORT>> {
        let mut over = self.holds.iter().enumerate();
        over.find(|(held, _)| self.open.has(*held) && self.covers(*held, number))
            .map(|(_, hold)| hold)
    }

    /// Whether an open hold on a level under `root` covers `path`: the end of `root` leaves it alone.
    fn held_inside(&self, path: &[UNib32], root: usize) -> bool {
        (0..PLACES).any(|held| {
            held != root
                && self.open.has(held)
                && self.covers(root, held)
                && self.spot(held).is_some_and(|spot| spot.covers(path))
        })
    }

    /// When the server `link` ends the hold of the place, unless there is another sign of life: later when it is another
    /// server's. `None` without an open hold.
    #[inline(never)]
    fn deadline_for(&self, number: usize, link: u32) -> Option<Instant> {
        let hold = self.holds.get(number)?;
        self.open
            .has(number)
            .then(|| later_for(after(hold.at, hold.time), hold.is_own(link)))
    }

    /// The place whose turn it is in every action of the kind of `by`, whichever server runs it.
    fn turns(&self, by: By) -> Places {
        // a start runs from the parents to their children
        let backwards = matches!(by, By::Device(Event::Start(_)));
        let mut turns = Places::NONE;
        let mut seen = Places::NONE;
        for at in 0..PLACES {
            let number = if backwards { PLACES - 1 - at } else { at };
            let Some(hold) = self.holds.get(number) else {
                continue;
            };
            let root = Places::of(hold.root.into());
            if self.waits.has(number) && by.is_kind_of(hold) && seen.without(root) == seen {
                seen = seen.with(root);
                turns = turns.with(Places::of(number));
            }
        }
        turns
    }

    /// When `by` has something to do next.
    fn wake(&self, by: By) -> Option<Instant> {
        let turns = self.turns(by);
        let mut wake = None;
        for (number, hold) in self.holds.iter().enumerate() {
            let at = match by {
                By::Link(link) if turns.has(number) => hold.wake_for(link),
                By::Link(link) => self.deadline_for(number, link),
                By::Device(_) => turns.has(number).then_some(hold.wake),
            };
            wake = earliest(wake, at);
        }
        wake
    }

    /// Whether the place waits for a part of an action that holds up what the server `link` sends.
    fn acts_for(&self, number: usize, link: u32) -> bool {
        let hold = self.holds.get(number);
        self.waits.has(number) && hold.is_some_and(|hold| hold.root == DEVICE || hold.link == link)
    }

    /// Gives the server `link` the actions no server runs any more, each as a whole: one server keeps its order.
    fn take_over(&mut self, turns: Places, link: u32, now: Instant) {
        for number in 0..PLACES {
            let Some(hold) = self.holds.get(number).filter(|_| turns.has(number)) else {
                continue;
            };
            if hold.link == link || hold.wake_for(link).is_none_or(|wake| now < wake) {
                continue;
            }
            let root = hold.root;
            for (other, hold) in self.holds.iter_mut().enumerate() {
                if self.acting.has(other) && hold.root == root {
                    hold.link = link;
                }
            }
        }
    }

    /// The place to act on at `now`.
    fn current(&mut self, by: By, now: Instant) -> Option<Current> {
        let turns = self.turns(by);
        if let By::Link(link) = by {
            self.take_over(turns, link, now);
        }
        // what waits is dropped in the whole action before its first step
        let find = |forgets: bool| {
            let mut holds = self.holds.iter().enumerate();
            holds.find(|(number, hold)| {
                by.acts_on(hold)
                    && if forgets {
                        self.waits.has(*number) && hold.phase == Phase::Forget
                    } else {
                        turns.has(*number) && hold.wake <= now
                    }
            })
        };
        let (number, hold) = find(true).or_else(|| find(false))?;
        let event = match by {
            By::Link(_) => match hold.event {
                HoldEvent::Closed => Event::Closed,
                _ => Event::Lost,
            },
            By::Device(event) => event,
        };
        Some(Current {
            place: Place::new(number as u8)?,
            phase: hold.phase,
            index: hold.index,
            since: hold.since,
            event,
            ends: hold.ends,
        })
    }

    /// The hold of the action that began when `ends` were counted, unless another one took its place since.
    fn acting(&mut self, place: Place, ends: u32) -> Option<&mut Hold<BYTES, REPORT>> {
        let hold = self.holds.get_mut(place.number())?;
        (self.waits.has(place.number()) && hold.ends == ends).then_some(hold)
    }
}

impl<const PLACES: usize, const BYTES: usize, const SERVERS: usize, const REPORT: usize> Default
    for Holds<PLACES, BYTES, SERVERS, REPORT>
{
    fn default() -> Self {
        Self::new()
    }
}

impl<const PLACES: usize, const BYTES: usize, const SERVERS: usize, const REPORT: usize>
    Holds<PLACES, BYTES, SERVERS, REPORT>
{
    /// Nothing held.
    pub const fn new() -> Self {
        const { assert!(PLACES <= PLACES_MAX, "a gate has a bit for each place") };
        Holds {
            gate: Gate::new(),
            table: CriticalSectionMutex::new(RefCell::new(Table {
                levels: None,
                under: [Places::NONE; PLACES],
                open: Places::NONE,
                ended: Places::NONE,
                acting: Places::NONE,
                waits: Places::NONE,
                links: NO_LINK,
                ends: 0,
                closed: false,
                changes: 0,
                waiting: [const { (NO_LINK, WakerRegistration::new()) }; SERVERS],
                last: Last::NONE,
                open_changes: 0,
                holds: [const { Hold::FREE }; PLACES],
            })),
        }
    }

    /// What the generated server asks before it runs a handler.
    pub const fn gate(&self) -> &Gate {
        &self.gate
    }

    /// What `place` does when its holder is lost, a person's choice: with [WithoutHost::KeepGoing] it keeps its
    /// outputs, and a program may leave it. [WithoutHost::Stop] after a start.
    ///
    /// It counts at once, for an open hold too, and only where the author wrote `keep_going`. False when there is no such place.
    pub fn set_without_host(&self, place: Place, without_host: WithoutHost) -> bool {
        self.lock(|table| {
            let hold = table.holds.get_mut(place.number());
            hold.map(|hold| hold.keep_going = matches!(without_host, WithoutHost::KeepGoing))
                .is_some()
        })
    }

    /// The hold time `place` gives a program that asks for none, a person's choice. `None` is the author's `time`, as
    /// after a start.
    ///
    /// It counts from the next `Take` on: an open hold keeps the time it was granted. It is cut to 10 ms at least and
    /// the author's `time_max` at most, as a program's own time is. False when there is no such place.
    pub fn set_time(&self, place: Place, time: Option<Millis<u32>>) -> bool {
        self.lock(|table| {
            let hold = table.holds.get_mut(place.number());
            hold.map(|hold| {
                hold.time_chosen = time.map_or(Millis::new(0), |time| time.max(HOLD_TIME_MIN));
            })
            .is_some()
        })
    }

    fn lock<R>(&self, f: impl FnOnce(&mut Table<PLACES, BYTES, SERVERS, REPORT>) -> R) -> R {
        self.table.lock(|table| f(&mut table.borrow_mut()))
    }

    /// Ends the hold of `root` and starts the action of every place it covers. What an open hold of the same program
    /// under it covers stays held and doesn't act, unless that one is in `ending`: the places whose hold ends at once
    /// with this one, in the same action.
    fn end(
        &self,
        table: &mut Table<PLACES, BYTES, SERVERS, REPORT>,
        root: usize,
        event: HoldEvent,
        now: Instant,
        ending: Places,
    ) {
        let Some(held) = table.holds.get(root) else {
            return;
        };
        let (token, mut link, who, sent) = (held.token, held.link, held.who, held.sent);
        let held_keeps = held.keeps(table.rule(root), false);
        let root_only = Places::of(root);
        let covered = table.covered_by(root_only);
        let others = table.open.without(root_only);
        // what another hold of the program covers is still held
        let mut stays = table.covered_by(others.of_both(covered).without(ending));
        if event == HoldEvent::Left {
            stays = stays.with(table.covered_by(others).without(root_only));
        }
        let ends = covered.without(stays);
        table.open_changes = table.open_changes.wrapping_add(1);
        table.ends = table.ends.wrapping_add(1);
        // a server that is inside a handler for a part of it runs the rest too
        for (number, hold) in table.holds.iter().enumerate() {
            if covered.has(number) && hold.writing {
                link = hold.link;
            }
        }
        let mut any_acts = false;
        for number in 0..PLACES {
            if !ends.has(number) {
                continue;
            }
            let rule = table.rule(number);
            let Some(hold) = table.holds.get_mut(number) else {
                continue;
            };
            let place = Places::of(number);
            hold.link = link;
            if table.acting.has(number) {
                // on its way already, after a hold under this one: it goes on as a part of this action
                hold.root = root as u8;
                any_acts = true;
                continue;
            }
            let acts = match event {
                HoldEvent::Left => false,
                HoldEvent::Lost => !hold.keeps(rule, held_keeps),
                _ => true,
            };
            if !acts || !table.open.has(number) {
                hold.values_len = 0;
            }
            table.open = table.open.without(place);
            table.ended = table.ended.with(place);
            hold.event = if acts { event } else { HoldEvent::Left };
            hold.token = token;
            hold.who = who;
            hold.at = now;
            hold.clear_failed();
            any_acts |= acts;
            if acts {
                hold.begin(root as u8, table.ends, now, sent);
                table.acting = table.acting.with(place);
                table.waits = table.waits.with(place);
            } else {
                hold.progress = HoldProgress::Done;
            }
        }
        self.mark(table);
        table.last.ended(root as u8, event, who, now, any_acts);
        table.changed();
    }

    /// Tells the gate what is held and what acts. A place is held until its action is over: a request that would reset
    /// the device waits for the safe state.
    fn mark(&self, table: &Table<PLACES, BYTES, SERVERS, REPORT>) {
        let held = table.covered_by(table.open).with(table.acting);
        let acting = if table.closed {
            Places(u32::MAX)
        } else {
            table.acting
        };
        self.gate.set_places(held.0, acting.0);
    }

    fn take(
        &self,
        at: &Asked,
        rule: &HoldRule,
        token: HoldToken,
        time: Option<Millis<UNib32>>,
        who: &str,
    ) -> Answer {
        self.lock(|table| {
            if table.closed {
                return Answer::Acting;
            }
            let number = at.spot.number();
            for (other, hold) in table.holds.iter().enumerate() {
                if !table.covers(number, other) && !table.covers(other, number) {
                    continue;
                }
                // a program has one token for all its holds: those over and under each other both stand
                if table.acting.has(other) {
                    return Answer::Acting;
                }
                if table.open.has(other) && hold.token != token {
                    return Answer::InUse(other);
                }
            }
            let Some(hold) = table.holds.get_mut(number) else {
                return Answer::NotSupported;
            };
            if !table.open.has(number) {
                hold.values_len = 0;
            }
            let time = time.map_or(hold.time_of(rule), |time| Millis::new(time.get().0));
            let time = time.min(rule.time_max).max(HOLD_TIME_MIN);
            hold.who = HolderName::cut(who);
            hold.token = token;
            hold.time = time;
            at.fed(hold);
            table.open = table.open.with(Places::of(number));
            table.ended = table.ended.without(Places::of(number));
            table.open_changes = table.open_changes.wrapping_add(1);
            self.mark(table);
            table.changed();
            Answer::Granted(time)
        })
    }

    fn feed(&self, at: &Asked, token: HoldToken) -> Answer {
        self.lock(|table| {
            let number = at.spot.number();
            let is_open = table.open.has(number);
            match table.holds.get_mut(number) {
                Some(hold) if (is_open || table.ended.has(number)) && hold.token == token => {
                    if is_open {
                        at.fed(hold);
                    }
                    Answer::State
                }
                _ => Answer::NotHeld,
            }
        })
    }

    fn finish(&self, at: &Asked, token: HoldToken, how: HoldEnd) -> Answer {
        let event = match how {
            HoldEnd::Closed => HoldEvent::Closed,
            HoldEnd::Lost => HoldEvent::Lost,
            HoldEnd::Leave => HoldEvent::Left,
            HoldEnd::Unknown(_) => return Answer::NotSupported,
        };
        self.lock(|table| {
            let root = at.spot.number();
            let Some(hold) = table.holds.get(root) else {
                return Answer::NotSupported;
            };
            let is_open = table.open.has(root);
            if !(is_open || table.ended.has(root)) || hold.token != token {
                return Answer::NotHeld;
            }
            if !is_open {
                return Answer::State;
            }
            if event == HoldEvent::Left {
                let held_keeps = hold.keeps(at.spot.level.hold.as_ref(), false);
                let beside = table.covered_by(table.open.without(Places::of(root)));
                let must_stop = table.holds.iter().enumerate().any(|(number, hold)| {
                    let rule = table.rule(number);
                    table.covers(root, number)
                        && rule.is_some_and(|rule| rule.required)
                        && (number == root || !beside.has(number))
                        && !hold.keeps(rule, held_keeps)
                });
                if must_stop {
                    return Answer::LeaveNotAllowed;
                }
            }
            self.end(table, root, event, at.now, Places::NONE);
            Answer::State
        })
    }

    /// Keeps the holder's own values, and answers what it kept.
    #[inline(never)]
    fn keep_values<'s>(
        &self,
        at: &Asked,
        token: HoldToken,
        writes: &RefVec<'_, HeldWrite<'_>>,
        levels: &mut dyn Levels,
        scratch: &'s mut [u8],
    ) -> Result<&'s [u8], ShrinkWrapError> {
        if BYTES == 0 {
            return self.ser(Answer::NotSupported, at, scratch);
        }
        let number = at.spot.number();
        let refusal = self.lock(|table| {
            if table.acting.has(number) {
                Some(Answer::Acting)
            } else if !table.open.has(number) {
                Some(Answer::Required)
            } else if table
                .holds
                .get(number)
                .is_none_or(|hold| hold.token != token)
            {
                Some(Answer::InUse(number))
            } else {
                None
            }
        });
        if let Some(refusal) = refusal {
            return self.ser(refusal, at, scratch);
        }
        let mut kept = [0; BYTES];
        let mut wr = BufWriter::new(&mut kept);
        let mut list = RefVecBuilder::<HeldWrite<'_>>::new(&mut wr)?;
        let none = |_| RefusedWrite {
            index: Index::new(UNib32(0)),
            error: Error::new(0, ErrorKind::BadPath),
        };
        let mut refused: [RefusedWrite<'_>; HELD_ERRORS_MAX] = core::array::from_fn(none);
        let mut refused_len = 0;
        let mut more = 0;
        for (index, write) in (0_u32..).zip(writes.iter()) {
            let write = write?;
            let full = |_| Error::new(err_seq::HOLD_VALUES_FULL, ErrorKind::Overloaded);
            let checked = check_value(&at.spot, &write, levels);
            let Err(error) = checked.and_then(|()| list.push(&mut wr, &write).map_err(full)) else {
                continue;
            };
            match refused.get_mut(refused_len) {
                Some(slot) => {
                    *slot = RefusedWrite {
                        index: Index::new(UNib32(index)),
                        error,
                    };
                    refused_len += 1;
                }
                None => more += 1,
            }
        }
        let count = list.len();
        list.finish(&mut wr)?;
        let len = wr.finish_and_take()?.len();
        self.lock(|table| {
            // still open: an end of it runs on this server, or takes another task's turn
            if table.open.has(number)
                && let Some(hold) = table.holds.get_mut(number)
                && hold.token == token
            {
                hold.values = kept;
                hold.values_len = if count == 0 { 0 } else { len };
            }
        });
        let answer = ValuesKept {
            kept: ItemCount::new(UNib32(u32::try_from(count).unwrap_or(u32::MAX))),
            refused: RefVec::Slice {
                slice: &refused[..refused_len],
            },
            more: ItemCount::new(UNib32(more)),
        };
        ser_answer(scratch, at.seq, &answer)
    }

    /// What the level does at each event. Its declared values are collected behind the answer.
    #[inline(never)]
    fn describe<'s>(
        &self,
        at: &Asked,
        levels: &mut dyn Levels,
        scratch: &'s mut [u8],
    ) -> Result<&'s [u8], ShrinkWrapError> {
        if REPORT == 0 {
            return self.ser_description(at, RefVec::new(), scratch);
        }
        let (scratch, behind) = scratch.split_at_mut(scratch.len() / 2);
        let (list, value) = behind.split_at_mut(behind.len() / 2);
        let values = match declared_values(&at.spot, levels, list, value) {
            Ok(list) => RefVec::from_ww_bytes(list)?,
            Err(_) => {
                let error = Error::response_ser_failed(err_seq::HOLD_LEVEL);
                return ser_err_event(scratch, at.seq, error);
            }
        };
        self.ser_description(at, values, scratch)
    }

    fn ser_description<'s>(
        &self,
        at: &Asked,
        values: RefVec<'_, SafeWrite<'_>>,
        scratch: &'s mut [u8],
    ) -> Result<&'s [u8], ShrinkWrapError> {
        self.lock(|table| {
            let ms = |time: Millis<u32>| Millis::new(UNib32(time.get()));
            let number = at.spot.number();
            let hold = table.holds.get(number);
            let rule = at.spot.level.hold.as_ref();
            let keeps = hold.is_some_and(|hold| hold.keeps(rule, false));
            let description = HoldDescription {
                terms: rule.map(|rule| HoldTerms {
                    required: rule.required,
                    keep_going: rule.keep_going,
                    time: ms(hold.map_or(rule.time, |hold| hold.time_of(rule))),
                    time_max: ms(rule.time_max),
                    without_host: if keeps {
                        WithoutHost::KeepGoing
                    } else {
                        WithoutHost::Stop
                    },
                }),
                holder: table.holder_of(number).map(Hold::who),
                last: hold
                    .filter(|_| table.ended.has(number))
                    .map(|hold| hold.record(at.now)),
                values: Listed::<_, REPORT>(values),
            };
            ser_answer(scratch, at.seq, &description)
        })
    }

    /// Writes `answer` into `scratch`.
    fn ser<'s>(
        &self,
        answer: Answer,
        at: &Asked,
        scratch: &'s mut [u8],
    ) -> Result<&'s [u8], ShrinkWrapError> {
        let seq = at.seq;
        let refused = match answer {
            Answer::Granted(time) => {
                let time = Millis::new(UNib32(time.get()));
                return ser_answer(scratch, seq, &HoldGranted { time });
            }
            Answer::NotHeld => return ser_answer(scratch, seq, &HoldState::<REPORT>::NotHeld),
            Answer::State => {
                return self.lock(|table| {
                    let number = at.spot.number();
                    let state = match table.holds.get(number) {
                        Some(_) if table.open.has(number) => HoldState::Held,
                        Some(hold) if table.ended.has(number) => HoldState::Ended {
                            record: hold.record(at.now),
                        },
                        _ => HoldState::NotHeld,
                    };
                    ser_answer(scratch, seq, &state)
                });
            }
            Answer::InUse(number) => return self.ser_in_use(number, seq, scratch),
            Answer::Acting => HoldRefusal::InUse { by: SAFE_STATE },
            Answer::LeaveNotAllowed => HoldRefusal::LeaveNotAllowed,
            Answer::Required => HoldRefusal::Required,
            Answer::NotSupported => HoldRefusal::NotSupported,
        };
        ser_err_event(scratch, seq, refused.error())
    }

    fn ser_in_use<'s>(
        &self,
        number: usize,
        seq: u32,
        scratch: &'s mut [u8],
    ) -> Result<&'s [u8], ShrinkWrapError> {
        if seq == 0 {
            return Ok(&[]);
        }
        self.lock(|table| {
            let hold = table.holds.get(number);
            let by = hold.map_or("the device", Hold::by);
            ser_err_event(scratch, seq, HoldRefusal::InUse { by }.error())
        })
    }

    /// Goes on with `phase` of a place.
    fn go_on(&self, at: &Current, phase: Phase) {
        self.lock(|table| {
            if let Some(hold) = table.acting(at.place, at.ends) {
                hold.phase = phase;
                hold.index = 0;
            }
        });
    }

    /// Runs one step of a level.
    fn step(&self, at: &Current, now: Instant, levels: &mut dyn Levels) {
        let since = if at.index == 0 { now } else { at.since };
        let level = spot_at(levels.levels(), at.place.number());
        let limit = level.and_then(|spot| spot.level.limit);
        let end = after(since, limit.unwrap_or(STEP_LIMIT));
        let failure = if at.index != 0 && end <= now {
            Some(HoldProgress::StepLate)
        } else {
            match levels.step(at.place, at.event, now) {
                Step::Done => None,
                Step::Failed => Some(HoldProgress::StepFailed),
                // a start is short: it takes no steps
                Step::Again(_) if matches!(at.event, Event::Start(_)) => None,
                Step::Again(time) => {
                    let time = Millis::new(u32::from(time.get()).max(1));
                    self.lock(|table| {
                        let Some(hold) = table.acting(at.place, at.ends) else {
                            return;
                        };
                        let wake = after(now, time).min(end);
                        hold.index = 1;
                        hold.since = since;
                        let root = hold.root;
                        for (number, hold) in table.holds.iter_mut().enumerate() {
                            if table.waits.has(number) && hold.root == root {
                                hold.wake = wake;
                            }
                        }
                        table.changed();
                    });
                    return;
                }
            }
        };
        self.lock(|table| {
            if let Some(hold) = table.acting(at.place, at.ends) {
                hold.phase = Phase::Own;
                hold.index = 0;
                if let Some(failure) = failure {
                    hold.progress = failure;
                    let root = hold.root;
                    table.last.step_failed(root, failure);
                }
            }
        });
    }

    /// Writes the request of the next of the holder's own values into `scratch`, `None` past the last.
    fn own_value(
        &self,
        at: &Current,
        scratch: &mut [u8],
    ) -> Result<Option<usize>, ShrinkWrapError> {
        if BYTES == 0 {
            return Ok(None);
        }
        self.lock(|table| {
            let number = at.place.number();
            let hold = table.holds.get(number);
            let Some(values) = hold
                .and_then(|hold| hold.values.get(..hold.values_len))
                .filter(|values| at.event == Event::Lost && !values.is_empty())
            else {
                return Ok(None);
            };
            let values = RefVec::<HeldWrite<'_>>::from_ww_bytes(values)?;
            let Some(write) = values.iter().nth(at.index.into()) else {
                return Ok(None);
            };
            let write = write?;
            let Some(spot) = table.spot(number) else {
                return Ok(None);
            };
            let path = join(&spot, &write.path)?;
            write_own(scratch, path.ids(), &write.value).map(Some)
        })
    }

    /// The write that was the place's turn is over.
    fn wrote(&self, place: Place, ends: u32, failed: Option<(&[ResourceIndex], ErrorBytes<'_>)>) {
        self.lock(|table| {
            let Some(hold) = table.acting(place, ends) else {
                return;
            };
            hold.index = hold.index.saturating_add(1);
            hold.writing = false;
            if let Some((path, error)) = failed {
                let write = FailedWrite {
                    path: RefVec::Slice { slice: path },
                    declared: hold.phase == Phase::Declared,
                    error: RawError(error),
                };
                hold.keep_failed(&write);
                let root = hold.root;
                table.last.write_failed(root);
            }
        });
    }

    /// The action of a place is over. After the last one of them the levels are open again, and what began to wait
    /// meanwhile is dropped as what waited before.
    fn done(&self, at: &Current) {
        self.lock(|table| {
            let Some(hold) = table.acting(at.place, at.ends) else {
                return;
            };
            hold.values_len = 0;
            if hold.progress == HoldProgress::Acting {
                hold.progress = HoldProgress::Done;
            }
            let root = hold.root;
            table.waits = table.waits.without(Places::of(at.place.number()));
            let mut of_root = Places::NONE;
            for (number, hold) in table.holds.iter().enumerate() {
                if table.acting.has(number) && hold.root == root {
                    of_root = of_root.with(Places::of(number));
                }
            }
            if of_root.of_both(table.waits) != Places::NONE {
                return;
            }
            table.last.done(root);
            table.ends = table.ends.wrapping_add(1);
            for (number, hold) in table.holds.iter_mut().enumerate() {
                if of_root.has(number) {
                    hold.ends = table.ends;
                }
            }
            table.acting = table.acting.without(of_root);
            self.mark(table);
        });
    }
}

/// Where a [HoldOp] arrived, and when.
struct Asked {
    seq: u32,
    spot: Spot,
    now: Instant,
    link: u32,
    connection: ConnectionId,
}

impl Asked {
    /// `hold` got a sign of life.
    fn fed<const BYTES: usize, const REPORT: usize>(&self, hold: &mut Hold<BYTES, REPORT>) {
        hold.sent = Micros::new(0);
        hold.at = self.now;
        hold.link = self.link;
        hold.connection = self.connection;
        hold.late = 0;
    }
}

/// What a [HoldOp] is answered with.
enum Answer {
    Granted(Millis<u32>),
    /// [HoldState] of the place
    State,
    NotHeld,
    /// By the one that has this place
    InUse(usize),
    /// On its way to its safe state
    Acting,
    LeaveNotAllowed,
    Required,
    NotSupported,
}

/// The path of `rest` under `spot` from the root.
fn join(spot: &Spot, rest: &RefVec<'_, ResourceIndex>) -> Result<Path, ShrinkWrapError> {
    let mut path = Path::EMPTY;
    let long = ShrinkWrapError::MaxLenExceeded;
    for id in spot.path() {
        path.push(UNib32(id)).ok_or(long)?;
    }
    for id in rest.iter() {
        path.push(id?.get()).ok_or(long)?;
    }
    Ok(path)
}

/// Whether the device can write a holder's own value when the time comes, and why not.
fn check_value(
    spot: &Spot,
    write: &HeldWrite<'_>,
    levels: &mut dyn Levels,
) -> Result<(), Error<'static>> {
    let no_path = || Error::new(err_seq::HOLD_VALUES_PATH, ErrorKind::BadPath);
    let path = join(spot, &write.path).map_err(|_| no_path())?;
    let own_len = spot.level.path.len();
    // a level with a declaration of its own has its own values
    let mut under = spots(levels.levels()).filter(|under| under.level.path.len() > own_len);
    if under.any(|under| under.covers(path.ids())) {
        return Err(no_path());
    }
    levels
        .check(path.ids(), &write.value)
        .map_err(|refused| match refused {
            CheckError::NotWritable => no_path(),
            CheckError::NotByItself => {
                let reason = Detail::text("has an effect the device can't cause by itself");
                // where a plain write is refused too
                Error::new(
                    err_seq::property::HANDLER,
                    ErrorKind::Common(CommonError::Refused { reason }),
                )
            }
            CheckError::Malformed(_) => Error::new(
                err_seq::property::WRITE_DECODE,
                ErrorKind::PropertyDesFailed,
            ),
        })
}

/// Writes the list of the values a level declares, by event, into `list`. `buf` holds one of them.
fn declared_values<'l>(
    spot: &Spot,
    levels: &mut dyn Levels,
    list: &'l mut [u8],
    buf: &mut [u8],
) -> Result<&'l [u8], ShrinkWrapError> {
    let start = Start {
        cause: ResetCause::Unknown,
        was_held: false,
    };
    let mut wr = BufWriter::new(list);
    let mut writes = RefVecBuilder::<SafeWrite<'_>>::new(&mut wr)?;
    for (event, of) in [
        (HoldEvent::Closed, Event::Closed),
        (HoldEvent::Lost, Event::Lost),
        (HoldEvent::GoingDown, Event::GoingDown(GoingDown::Reboot)),
        (HoldEvent::Start, Event::Start(start)),
    ] {
        for index in 0..VALUES_MAX {
            let mut ids = [UNib32(0); SAFE_PATH_LEN_MAX];
            let Some(value) =
                levels.safe_value(spot.place, of, index.into(), &mut ids, &mut *buf)?
            else {
                break;
            };
            let mut path = [const { ResourceIndex::new(UNib32(0)) }; SAFE_PATH_LEN_MAX];
            let rest = value.path.get(spot.level.path.len()..).unwrap_or_default();
            for (to, id) in path.iter_mut().zip(rest) {
                *to = ResourceIndex::new(*id);
            }
            let write = SafeWrite {
                event,
                path: RefVec::Slice {
                    slice: path.get(..rest.len()).unwrap_or_default(),
                },
                value: RefVec::Slice { slice: value.value },
            };
            writes.push_with(&mut wr, |wr| write.ser_shrink_wrap(wr))?;
        }
    }
    writes.finish(&mut wr)?;
    wr.finish_and_take()
}

/// Writes the request of the next declared value into the front of `scratch`, `None` past the last.
fn declared_value(
    at: &Current,
    levels: &mut dyn Levels,
    scratch: &mut [u8],
) -> Result<Option<usize>, ShrinkWrapError> {
    let (request, buf) = scratch.split_at_mut(scratch.len() / 2);
    let mut ids = [UNib32(0); SAFE_PATH_LEN_MAX];
    let value = levels.safe_value(at.place, at.event, at.index.into(), &mut ids, buf)?;
    value
        .map(|value| write_own(request, value.path, value.value))
        .transpose()
}

/// Writes the request that sets the property at `path` to `value` into `buf`, and returns its length.
fn write_own(buf: &mut [u8], path: &[UNib32], value: &[u8]) -> Result<usize, ShrinkWrapError> {
    let mut ids = Path::EMPTY;
    for id in path {
        ids.push(*id).ok_or(ShrinkWrapError::MaxLenExceeded)?;
    }
    let path = ids.indices();
    let kind = PlainKind::Write(value);
    let request = write_request(buf, OWN_SEQ, Priority::URGENT, &path[..ids.len], kind)?;
    Ok(request.len())
}

/// The kind of the error of a safe value whose request or answer didn't fit, as its bytes.
fn not_written() -> u8 {
    ErrorKindDiscriminants::ResponseSerFailed.discriminant()
}

/// Whether a request that waits can change nothing: it may run after the safe state.
fn only_reads(request: Request<'_>) -> bool {
    let request = request.at_once();
    request.is_ok_and(|request| {
        matches!(
            request.kind,
            RequestKind::Read | RequestKind::Observe { .. } | RequestKind::Introspect
        )
    })
}

/// What a server asks its holds, whatever their size. Sealed: [Holds] implements it.
pub trait HoldTable: Sync + private::Table {
    /// The number of a server that begins to use the holds, its link.
    fn join(&self) -> u32;

    /// The server `link` is gone: any other one takes over its holds.
    fn leave(&self, link: u32);

    /// Answers a request for a hold that came on `connection` of `link`, `None` for any other request: the
    /// dispatcher's. An answer is empty when none is expected.
    fn arrived<'s>(
        &self,
        request: &[u8],
        link: u32,
        connection: Option<ConnectionId>,
        now: Instant,
        levels: Option<&mut dyn Levels>,
        scratch: &'s mut [u8],
    ) -> Option<&'s [u8]>;

    /// When `by` has something to do next: a hold ends, or an action goes on. `None` for a device's action that is
    /// over.
    fn wake(&self, by: By) -> Option<Instant>;

    /// When a write to the medium that `link` begins at `start` is given up.
    fn write_end(&self, link: u32, start: Instant) -> WriteEnd;

    /// A server was inside a write from `start` to `end`: counts what this delays its actions, see [SENDS_MAX].
    fn sent(&self, link: u32, start: Instant, end: Instant);

    /// Gives the async server `link` a place for its waker.
    ///
    /// # Panics
    ///
    /// When more servers have one than `SERVERS` of [Holds].
    fn wake_task_of(&self, link: u32);

    /// What a server that begins to wait takes to [poll_changed](Self::poll_changed), before it asks for
    /// [wake](Self::wake).
    fn changes(&self) -> u32;

    /// Ready once a hold was taken or ended, or an action went on, after `seen` was read.
    fn poll_changed(&self, link: u32, seen: u32, cx: &mut Context<'_>) -> Poll<()>;

    /// Ends the holds of `link` whose time is over, and those of another server that doesn't. `received`: a message
    /// arrived, so more of them can wait, a sign of life too.
    fn expire(&self, link: u32, now: Instant, received: bool);

    /// Starts the action of the whole device, in place of any other.
    fn begin(&self, event: Event, now: Instant, levels: &'static [Level]);

    /// Runs the actions of `by` until one has something to write: the request is at the start of `scratch`.
    fn act(
        &self,
        by: By,
        now: Instant,
        levels: &mut dyn Levels,
        scratch: &mut [u8],
    ) -> Option<OwnWrite>;

    /// The write `act` returned ran: its `request`, and the event that answers it.
    fn written(&self, write: OwnWrite, request: &[u8], reply: &[u8]);

    /// Counts the ends of holds.
    fn ends(&self) -> u32;

    /// The place whose hold ended after `seen` of them, and that `request`, one that waits, would change.
    fn ended_since(&self, request: &[u8], seen: u32) -> Option<Place>;

    /// The answer to the request `seq` that was dropped for the end of the hold of `place`.
    fn ser_dropped<'s>(&self, place: Place, seq: u32, scratch: &'s mut [u8]) -> &'s [u8];

    /// Whether a hold was taken or fed last on `connection` of `link`: its session is never evicted.
    fn holds_on(&self, link: u32, connection: ConnectionId) -> bool;

    /// What the generated server asks.
    fn gate(&self) -> &Gate;
}

/// How long a server may wait for its medium.
#[derive(Clone, Copy, Debug)]
pub struct WriteEnd {
    /// When a hold needs the server, `None` without a limit.
    pub at: Option<Instant>,
    /// Too little time is left to begin another message.
    pub is_late: bool,
}

mod private {
    pub trait Table {}
    impl<const PLACES: usize, const BYTES: usize, const SERVERS: usize, const REPORT: usize> Table
        for super::Holds<PLACES, BYTES, SERVERS, REPORT>
    {
    }
}

impl<const PLACES: usize, const BYTES: usize, const SERVERS: usize, const REPORT: usize> HoldTable
    for Holds<PLACES, BYTES, SERVERS, REPORT>
{
    fn join(&self) -> u32 {
        self.lock(|table| {
            table.links = table.links.wrapping_add(1).max(NO_LINK + 1);
            table.links
        })
    }

    fn leave(&self, link: u32) {
        self.lock(|table| {
            for hold in &mut table.holds {
                if hold.link == link {
                    hold.link = NO_LINK;
                    hold.writing = false;
                }
            }
            for (of, _) in table.waiting.iter_mut().filter(|(of, _)| *of == link) {
                *of = NO_LINK;
            }
            table.changed();
        });
    }

    fn arrived<'s>(
        &self,
        request: &[u8],
        link: u32,
        connection: Option<ConnectionId>,
        now: Instant,
        levels: Option<&mut dyn Levels>,
        scratch: &'s mut [u8],
    ) -> Option<&'s [u8]> {
        // the dispatcher answers what doesn't decode
        let request = Request::from_ww_bytes(request).ok()?;
        let op = request.kind.hold()?;
        let seq = request.seq.0;
        let refused = HoldRefusal::NotSupported;
        let Some(levels) = levels else {
            return Some(sent(ser_err_event(scratch, seq, refused.error())));
        };
        let list = levels.levels();
        self.lock(|table| table.use_levels(list));
        let Some(spot) = spot_of(&request.path_kind, list).filter(|s| s.place.number() < PLACES)
        else {
            if let Some(element) = element_without_place(&request.path_kind, list) {
                return Some(sent(ser_no_place(element, seq, scratch)));
            }
            return Some(sent(ser_err_event(scratch, seq, refused.error())));
        };
        let at = Asked {
            seq,
            spot,
            now,
            link,
            connection: connection.unwrap_or(ConnectionId::LOCAL),
        };
        let answer = match (op, &spot.level.hold) {
            (HoldOp::Describe, _) => return Some(sent(self.describe(&at, levels, scratch))),
            (_, None) | (HoldOp::Unknown(_), _) => Answer::NotSupported,
            (HoldOp::Take { token, time, who }, Some(rule)) => {
                self.take(&at, rule, token, time, who)
            }
            (HoldOp::Feed { token }, _) => self.feed(&at, token),
            (HoldOp::End { token, how }, _) => {
                // what its program sent before didn't run: the level is not as it believes
                let how = connection.map_or(HoldEnd::Lost, |_| how);
                self.finish(&at, token, how)
            }
            (HoldOp::Values { token, writes }, _) => {
                return Some(sent(self.keep_values(&at, token, &writes, levels, scratch)));
            }
        };
        Some(sent(self.ser(answer, &at, scratch)))
    }

    fn wake(&self, by: By) -> Option<Instant> {
        self.lock(|table| table.wake(by))
    }

    fn write_end(&self, link: u32, start: Instant) -> WriteEnd {
        self.lock(|table| {
            let mut acting = None;
            // while a hold is over and its action has not begun
            let mut overdue = SENDS;
            for (number, hold) in table.holds.iter().enumerate() {
                let left = left_of(hold.sent);
                if table.acts_for(number, link) {
                    acting = earliest(acting, Some(later(start.max(hold.wake), left)));
                } else if table
                    .deadline_for(number, link)
                    .is_some_and(|end| end <= start)
                {
                    overdue = overdue.min(left);
                }
            }
            let end = match (acting, table.wake(By::Link(link))) {
                (Some(end), _) => end,
                // over already, but what arrived is still looked at: its answers have the same time
                (None, Some(over)) if over <= start => later(start, overdue),
                (None, at) => return WriteEnd { at, is_late: false },
            };
            WriteEnd {
                at: Some(end),
                is_late: span(start, end) < SEND_MIN,
            }
        })
    }

    fn sent(&self, link: u32, start: Instant, end: Instant) {
        self.lock(|table| {
            for number in 0..PLACES {
                let due = if table.acts_for(number, link) {
                    // while the steps wait a message is free
                    table.holds.get(number).map(|hold| hold.wake)
                } else {
                    table.deadline_for(number, link)
                };
                if let (Some(due), Some(hold)) = (due, table.holds.get_mut(number)) {
                    let sent = span(start.max(due), end).get();
                    hold.sent = Micros::new(hold.sent.get().saturating_add(sent));
                }
            }
        });
    }

    fn wake_task_of(&self, link: u32) {
        let has_place = self.lock(|table| {
            let mut places = table.waiting.iter_mut();
            let free = places.find(|(of, _)| *of == NO_LINK);
            free.map(|(of, _)| *of = link).is_some()
        });
        assert!(has_place, "more async servers than `SERVERS` of `Holds`");
    }

    fn changes(&self) -> u32 {
        self.lock(|table| table.changes)
    }

    fn poll_changed(&self, link: u32, seen: u32, cx: &mut Context<'_>) -> Poll<()> {
        self.lock(|table| {
            if table.changes != seen {
                return Poll::Ready(());
            }
            let mut tasks = table.waiting.iter_mut();
            let own = tasks.find(|(of, _)| *of == link);
            debug_assert!(own.is_some(), "`with_lifecycle` gave the server its place");
            if let Some((_, task)) = own {
                task.register(cx.waker());
            }
            Poll::Pending
        })
    }

    fn expire(&self, link: u32, now: Instant, received: bool) {
        self.lock(|table| {
            let mut ending = Places::NONE;
            for number in 0..PLACES {
                let deadline = table.deadline_for(number, link);
                let Some(hold) = table.holds.get_mut(number) else {
                    continue;
                };
                if deadline.is_none_or(|end| now < end) {
                    continue;
                }
                if hold.is_own(link) && received && hold.late < LATE_MESSAGES_MAX {
                    hold.late += 1;
                    continue;
                }
                hold.link = link;
                ending = ending.with(Places::of(number));
            }
            // a level before those under it: over at once, they are one action, and each acts once
            for number in (0..PLACES).rev() {
                if ending.of_both(table.open).has(number) {
                    warn!("no sign of life from a holder, its level goes to the safe state");
                    self.end(table, number, HoldEvent::Lost, now, ending);
                }
            }
        });
    }

    fn begin(&self, event: Event, now: Instant, levels: &'static [Level]) {
        let (ended_by, starts) = match event {
            Event::Closed => (HoldEvent::Closed, false),
            Event::Lost => (HoldEvent::Lost, false),
            Event::GoingDown(_) => (HoldEvent::GoingDown, false),
            Event::Start(_) => (HoldEvent::Start, true),
        };
        self.lock(|table| {
            table.use_levels(levels);
            table.closed = ended_by == HoldEvent::GoingDown;
            table.open_changes = table.open_changes.wrapping_add(1);
            table.ends = table.ends.wrapping_add(1);
            table
                .last
                .ended(DEVICE, ended_by, HolderName::NONE, now, true);
            // children first: the hold over a level still has its holder when it is asked for
            for number in 0..PLACES {
                let holder = table.holder_of(number).map(|hold| (hold.token, hold.who));
                let covers = table.covers(number, number);
                let Some(hold) = table.holds.get_mut(number).filter(|_| covers) else {
                    continue;
                };
                hold.who = HolderName::NONE;
                if let Some(holder) = holder {
                    (hold.token, hold.who) = holder;
                }
                if starts {
                    hold.token = HoldToken::from_random(0);
                }
                hold.event = ended_by;
                hold.at = now;
                hold.values_len = 0;
                hold.clear_failed();
                hold.begin(DEVICE, table.ends, now, Micros::new(0));
                table.waits = table.waits.with(Places::of(number));
            }
            table.acting = table.waits;
            table.ended = table.waits;
            table.open = Places::NONE;
            self.mark(table);
        });
    }

    fn act(
        &self,
        by: By,
        now: Instant,
        levels: &mut dyn Levels,
        scratch: &mut [u8],
    ) -> Option<OwnWrite> {
        loop {
            let at = self.lock(|table| table.current(by, now))?;
            let place = at.place;
            let next = match at.phase {
                Phase::Forget => {
                    levels.forget(place);
                    self.go_on(&at, Phase::Steps);
                    continue;
                }
                Phase::Steps => {
                    self.step(&at, now, levels);
                    continue;
                }
                _ if at.index == VALUES_MAX => Ok(None),
                Phase::Own => self.own_value(&at, scratch),
                Phase::Declared => declared_value(&at, levels, scratch),
            };
            match next {
                Ok(Some(len)) => {
                    self.lock(|table| {
                        if let Some(hold) = table.acting(place, at.ends) {
                            hold.writing = true;
                        }
                    });
                    return Some(OwnWrite {
                        place,
                        ends: at.ends,
                        len,
                    });
                }
                Ok(None) if at.phase == Phase::Own => self.go_on(&at, Phase::Declared),
                Ok(None) => self.done(&at),
                Err(e) => {
                    error!("a safe value can't be written: {:?}", e);
                    let kind = [not_written()];
                    let error = ErrorBytes {
                        err_seq: crate::GENERIC_ERROR_SEQ,
                        kind: &kind,
                    };
                    self.wrote(place, at.ends, Some((&[], error)));
                }
            }
        }
    }

    fn written(&self, write: OwnWrite, request: &[u8], reply: &[u8]) {
        let kind = [not_written()];
        let failed = match read_reply(reply) {
            Ok((_, Reply::Failed(error))) => error,
            Ok(_) => return self.wrote(write.place, write.ends, None),
            // a write with a seq is always answered
            Err(_) => ErrorBytes {
                err_seq: crate::GENERIC_ERROR_SEQ,
                kind: &kind,
            },
        };
        warn!("a safe value was refused");
        if REPORT == 0 {
            return self.wrote(write.place, write.ends, Some((&[], failed)));
        }
        let path = Request::from_ww_bytes(request).ok();
        let path = path.and_then(|request| Path::of(&request.path_kind));
        let path = path.unwrap_or(Path::EMPTY);
        let level = self.lock(|table| {
            let spot = table.spot(write.place.number());
            spot.map_or(0, |spot| spot.level.path.len())
        });
        let ids = path.indices();
        let ids = ids.get(level..path.len).unwrap_or_default();
        self.wrote(write.place, write.ends, Some((ids, failed)));
    }

    fn ends(&self) -> u32 {
        self.lock(|table| table.ends)
    }

    fn ended_since(&self, request: &[u8], seen: u32) -> Option<Place> {
        let request = Request::from_ww_bytes(request).ok()?;
        // a path the holds don't know may lead to any level
        let path = Path::of(&request.path_kind);
        if only_reads(request) {
            return None;
        }
        self.lock(|table| {
            let new = table.ends.wrapping_sub(seen);
            let number = (0..PLACES).find(|number| {
                let ends = table.holds.get(*number).map_or(0, |hold| hold.ends);
                ends != 0
                    && table.ends.wrapping_sub(ends) < new
                    && path.is_none_or(|path| {
                        // what another hold still covers goes on
                        table
                            .spot(*number)
                            .is_some_and(|spot| spot.reaches(path.ids()))
                            && !table.held_inside(path.ids(), *number)
                    })
            })?;
            Place::new(number as u8)
        })
    }

    fn ser_dropped<'s>(&self, place: Place, seq: u32, scratch: &'s mut [u8]) -> &'s [u8] {
        sent(self.ser_in_use(place.number(), seq, scratch))
    }

    fn holds_on(&self, link: u32, connection: ConnectionId) -> bool {
        self.lock(|table| {
            let mut holds = table.holds.iter().enumerate();
            holds.any(|(number, hold)| {
                table.open.has(number) && hold.link == link && hold.connection == connection
            })
        })
    }

    fn gate(&self) -> &Gate {
        &self.gate
    }
}

/// The place at an absolute path.
fn spot_of(path: &PathKind<'_>, levels: &'static [Level]) -> Option<Spot> {
    let path = Path::of(path)?;
    levels.iter().find_map(|level| {
        let place = level.place_at(path.ids())?;
        Some(Spot { level, place })
    })
}

/// The index of an array element past `hold_elements` at an absolute path: its level can be held, but it can't.
fn element_without_place(path: &PathKind<'_>, levels: &'static [Level]) -> Option<u32> {
    let path = Path::of(path)?;
    levels.iter().find_map(|level| {
        let at = level.path.iter().position(Option::is_none)?;
        let element = path.ids().get(at)?.0;
        let mut ids = level.path.iter().zip(path.ids());
        let fits =
            level.path.len() == path.len && ids.all(|(own, id)| own.is_none_or(|own| own == id.0));
        (fits && level.place(element).is_none()).then_some(element)
    })
}

/// Refuses a hold on `element` as the generated server refuses a write there.
#[cold]
fn ser_no_place(element: u32, seq: u32, scratch: &mut [u8]) -> Result<&[u8], ShrinkWrapError> {
    const BEFORE: &[u8] = b"element ";
    const AFTER: &[u8] = b" has no place, raise `hold_elements`";
    const DIGITS_MAX: usize = 10;
    // by hand: a firmware without `core::fmt` stays without it
    let mut text = [0; BEFORE.len() + DIGITS_MAX + AFTER.len()];
    let digits_len = element.checked_ilog10().map_or(1, |log| log as usize + 1);
    let end = BEFORE.len() + digits_len;
    text[..BEFORE.len()].copy_from_slice(BEFORE);
    let mut rest = element;
    for digit in text[BEFORE.len()..end].iter_mut().rev() {
        *digit = b'0' + (rest % 10) as u8;
        rest /= 10;
    }
    text[end..end + AFTER.len()].copy_from_slice(AFTER);
    let text = core::str::from_utf8(&text[..end + AFTER.len()]);
    let reason = Detail::text(text.unwrap_or("no place, raise `hold_elements`"));
    let kind = ErrorKind::Common(CommonError::Refused { reason });
    ser_err_event(scratch, seq, Error::new(err_seq::HOLD_LEVEL, kind))
}

/// Without room for an answer the host runs into its timeout.
fn sent(answer: Result<&[u8], ShrinkWrapError>) -> &[u8] {
    answer.unwrap_or_else(|e| {
        error!("no answer to a hold: {:?}", e);
        &[]
    })
}

/// Holds next to the queue of requests that wait for their turn, on the blocking server. The rest is in
/// `tests/lifecycle`.
#[cfg(all(test, feature = "waiting"))]
mod tests;
