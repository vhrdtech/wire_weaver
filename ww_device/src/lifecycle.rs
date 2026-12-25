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
//! At the end of its time, once the server found its receive queue empty: a sign of life that already arrived counts. A
//! host that never stops sending can't put it off for longer than [LATE_MESSAGES_MAX] messages.
//!
//! A server without holds ([NoTimed](crate::timed::NoTimed), the default) has no code for them: its dispatcher refuses
//! a hold as a request it doesn't know.

use core::cell::{Cell, RefCell};
use core::time::Duration;

use embassy_sync::blocking_mutex::CriticalSectionMutex;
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
    FailedWrite, HELD_ERRORS_MAX, HOLD_TIME_MIN, HOLDER_NAME_LEN_MAX, HeldWrite, HoldDescription,
    HoldEnd, HoldEvent, HoldGranted, HoldOp, HoldProgress, HoldRecord, HoldRefusal, HoldState,
    HoldTerms, HoldToken, ItemCount, RefusedWrite, SafeWrite, ValuesKept, WithoutHost, holder_name,
    ser_answer,
};
use ww_client_server::util::{Reply, read_reply, ser_err_event};
use ww_client_server::ww_si::Index;
use ww_client_server::{Error, ErrorKind, PathKind, Request, RequestKind, ResourceIndex, err_seq};

use crate::fmt::{error, warn};
use crate::link::earliest;
use crate::timed::{Next, OwnWrite, TimedRequests, Unanswered, sealed};

type Millis<T> = ww_client_server::hold::Millis<T>;

/// Bytes a device keeps of a holder's own values, for each place, unless [Holds] says otherwise.
pub const VALUES_LEN: usize = 64;

/// Bytes a device keeps of the errors of an action, for each place. What doesn't fit is only counted.
pub const FAILED_LEN: usize = 48;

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

/// The seq of the holds' own writes: any but 0, so that they are answered.
const OWN_SEQ: u32 = 1;

/// The holds of a device with `PLACES` places (`PLACES` of its generated server) and `BYTES` for the values of each
/// holder, a `static` of the firmware.
pub struct Holds<const PLACES: usize, const BYTES: usize = VALUES_LEN> {
    gate: Gate,
    table: CriticalSectionMutex<RefCell<Table<PLACES, BYTES>>>,
}

/// All zeros at first, so that it takes no flash.
struct Table<const PLACES: usize, const BYTES: usize> {
    /// Of the generated server, `None` before the first request for a hold.
    levels: Option<&'static [Level]>,
    /// The last link number given to a server
    links: u32,
    /// Counts the ends of holds: a server compares it to find what it has to drop
    ends: u32,
    /// The device is going down: the levels stay closed after their action
    closed: bool,
    holds: [Hold<BYTES>; PLACES],
}

/// The hold of one place, and the last action of it.
struct Hold<const BYTES: usize> {
    state: State,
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
    who: [u8; HOLDER_NAME_LEN_MAX],
    who_len: u8,

    turn: Turn,
    /// The place whose hold ended, or [DEVICE]: what has the same one is one action
    root: u8,
    phase: Phase,
    /// Steps: 1 after the first one. Values: the next one to write
    index: u8,
    /// When the first step ran
    since: Instant,
    /// When the action goes on
    wake: Instant,
    /// [Table::ends] when the action started, 0 before the first
    ended: u32,
    progress: HoldProgress,

    /// The holder's own values, a list of [HeldWrite]
    values: [u8; BYTES],
    values_len: usize,
    /// The writes that failed, a list of [FailedWrite]
    failed: [u8; FAILED_LEN],
    failed_len: usize,
    /// Failed writes that are not in `failed`
    failed_more: u32,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum State {
    /// Never held since the device started
    Free = 0,
    Open,
    Ended,
}

/// Where a place is in the action it belongs to.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Turn {
    /// None is on
    Idle = 0,
    Waits,
    /// Over, but not that of the other places
    Done,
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
    element: u32,
}

/// The place whose turn it is.
#[derive(Clone, Copy)]
struct Current {
    spot: Spot,
    phase: Phase,
    index: u8,
    since: Instant,
    event: Event,
    ended: u32,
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
    fn acts_on<const BYTES: usize>(self, hold: &Hold<BYTES>) -> bool {
        match self {
            By::Link(link) => hold.root != DEVICE && (hold.link == link || hold.link == NO_LINK),
            By::Device(_) => hold.root == DEVICE,
        }
    }
}

impl Spot {
    /// The ids of its path from the root.
    fn path(&self) -> impl Iterator<Item = u32> + use<> {
        let Spot { level, element, .. } = *self;
        level.path.iter().map(move |id| id.unwrap_or(element))
    }

    /// Whether `other` is this place or one under it.
    fn covers(&self, other: &Spot) -> bool {
        let len = self.level.path.len();
        len <= other.level.path.len() && self.path().eq(other.path().take(len))
    }

    /// Whether what is at `path` is this place, over it or under it.
    fn reaches(&self, path: &[UNib32]) -> bool {
        self.path().zip(path).all(|(own, id)| own == id.0)
    }
}

/// Every place, in the order the actions run in.
fn spots(levels: &'static [Level]) -> impl DoubleEndedIterator<Item = Spot> {
    levels.iter().flat_map(|level| {
        (0..u32::from(level.elements.get())).filter_map(move |element| {
            Some(Spot {
                level,
                place: level.place(element)?,
                element,
            })
        })
    })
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

impl<const BYTES: usize> Hold<BYTES> {
    /// All zeros, so that a table in a `static` takes no flash.
    const FREE: Self = Hold {
        state: State::Free,
        event: HoldEvent::Closed,
        token: HoldToken::from_random(0),
        time: Millis::new(0),
        at: Instant::from_micros(0),
        link: NO_LINK,
        connection: ConnectionId::LOCAL,
        late: 0,
        keep_going: false,
        who: [0; HOLDER_NAME_LEN_MAX],
        who_len: 0,
        turn: Turn::Idle,
        root: 0,
        phase: Phase::Forget,
        index: 0,
        since: Instant::from_micros(0),
        wake: Instant::from_micros(0),
        ended: 0,
        progress: HoldProgress::Acting,
        values: [0; BYTES],
        values_len: 0,
        failed: [0; FAILED_LEN],
        failed_len: 0,
        failed_more: 0,
    };

    fn who(&self) -> &str {
        let who = self.who.get(..usize::from(self.who_len));
        who.and_then(|who| core::str::from_utf8(who).ok())
            .unwrap_or_default()
    }

    /// Who has the level, as a refusal names it.
    fn by(&self) -> &str {
        match self.who() {
            "" => "the device",
            who => who,
        }
    }

    /// When the hold ends without another sign of life.
    fn deadline(&self) -> Option<Instant> {
        (self.state == State::Open).then(|| self.at + duration(self.time))
    }

    /// Whether `level` keeps its outputs when the holder is lost. One without terms of its own does what the held one
    /// does.
    fn keeps(&self, level: &Level, held_keeps: bool) -> bool {
        match &level.hold {
            Some(rule) => rule.keep_going && self.keep_going,
            None => held_keeps,
        }
    }

    /// Starts the action of its place, a part of the one of `root`.
    fn begin(&mut self, root: u8, ended: u32, now: Instant) {
        self.turn = Turn::Waits;
        self.root = root;
        self.phase = Phase::Forget;
        self.index = 0;
        self.since = now;
        self.wake = now;
        self.ended = ended;
        self.progress = HoldProgress::Acting;
    }

    fn clear_failed(&mut self) {
        self.failed_len = 0;
        self.failed_more = 0;
    }

    fn failed(&self) -> RefVec<'_, FailedWrite<'_>> {
        match self.failed.get(..self.failed_len) {
            // what was written by `keep_failed`
            Some(bytes) if !bytes.is_empty() => RefVec::from_ww_bytes(bytes).unwrap_or_default(),
            _ => RefVec::new(),
        }
    }

    fn keep_failed(&mut self, write: &FailedWrite<'_>) {
        let mut longer = [0; FAILED_LEN];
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
        buf: &mut [u8; FAILED_LEN],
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

    fn record(&self, now: Instant) -> HoldRecord<'_> {
        let ago = now.saturating_duration_since(self.at).as_millis();
        HoldRecord {
            event: self.event,
            who: self.who(),
            ago: Millis::new(UVlq32(u32::try_from(ago).unwrap_or(u32::MAX))),
            progress: self.progress,
            failed: self.failed(),
            more: ItemCount::new(UNib32(self.failed_more)),
        }
    }
}

/// A place in a set of them, as the gate keeps it.
fn place_bit(place: Place) -> u32 {
    const {
        assert!(
            PLACES_MAX <= u32::BITS as usize,
            "a set has a bit for each place"
        )
    };
    1 << place.number()
}

fn duration(time: Millis<u32>) -> Duration {
    Duration::from_millis(time.get().into())
}

impl<const PLACES: usize, const BYTES: usize> Table<PLACES, BYTES> {
    fn spots(&self) -> impl DoubleEndedIterator<Item = Spot> + use<PLACES, BYTES> {
        spots(self.levels.unwrap_or_default())
    }

    fn hold(&self, spot: &Spot) -> Option<&Hold<BYTES>> {
        self.holds.get(spot.place.number())
    }

    fn hold_mut(&mut self, spot: &Spot) -> Option<&mut Hold<BYTES>> {
        self.holds.get_mut(spot.place.number())
    }

    /// The open hold that covers `spot`.
    fn holder_of(&self, spot: &Spot) -> Option<&Hold<BYTES>> {
        let mut over = self.spots().filter(|held| held.covers(spot));
        over.find_map(|held| self.hold(&held).filter(|hold| hold.state == State::Open))
    }

    /// Whether an open hold on another level than `root` covers `spot`.
    fn held_beside(&self, spot: &Spot, root: &Spot) -> bool {
        let mut over = self
            .spots()
            .filter(|held| held.place != root.place && held.covers(spot));
        over.any(|held| self.hold(&held).is_some_and(|h| h.state == State::Open))
    }

    /// Whether an open hold on a level under `root` covers `path`, one of those in `ending` (a bit for each place)
    /// aside: the end of `root` leaves it alone.
    fn held_inside(&self, path: &[UNib32], root: &Spot, ending: u32) -> bool {
        let mut inside = self.spots().filter(|held| {
            held.place != root.place
                && root.covers(held)
                && ending & place_bit(held.place) == 0
                && held.level.path.len() <= path.len()
                && held.reaches(path)
        });
        inside.any(|held| self.hold(&held).is_some_and(|h| h.state == State::Open))
    }

    /// Calls `each` with the place whose turn it is in every action of `by`, until it returns false. Places of one
    /// action come in its order.
    fn currents(&self, by: By, mut each: impl FnMut(Spot, &Hold<BYTES>) -> bool) {
        // a start runs from the parents to their children
        let backwards = matches!(by, By::Device(Event::Start(_)));
        let mut spots = self.spots();
        let mut seen = 0_u32;
        while let Some(spot) = if backwards {
            spots.next_back()
        } else {
            spots.next()
        } {
            let Some(hold) = self.hold(&spot) else {
                continue;
            };
            let root = 1 << (u32::from(hold.root) % u32::BITS);
            if !by.acts_on(hold) || hold.turn != Turn::Waits || seen & root != 0 {
                continue;
            }
            seen |= root;
            if !each(spot, hold) {
                return;
            }
        }
    }

    /// The place to act on at `now`, and claims it for the server that asks.
    fn current(&mut self, by: By, now: Instant) -> Option<Current> {
        let mut found = self.spots().find(|spot| {
            // what waits is dropped in the whole action before its first step
            self.hold(spot).is_some_and(|hold| {
                hold.turn == Turn::Waits && hold.phase == Phase::Forget && by.acts_on(hold)
            })
        });
        if found.is_none() {
            self.currents(by, |spot, hold| {
                if hold.wake <= now {
                    found = Some(spot);
                }
                found.is_none()
            });
        }
        let spot = found?;
        let hold = self.hold_mut(&spot)?;
        let event = match by {
            By::Link(link) => {
                hold.link = link;
                match hold.event {
                    HoldEvent::Closed => Event::Closed,
                    _ => Event::Lost,
                }
            }
            By::Device(event) => event,
        };
        Some(Current {
            spot,
            phase: hold.phase,
            index: hold.index,
            since: hold.since,
            event,
            ended: hold.ended,
        })
    }

    /// The hold of the action `at` was read from, unless another one took its place since.
    fn acting(&mut self, place: Place, ended: u32) -> Option<&mut Hold<BYTES>> {
        let hold = self.holds.get_mut(place.number())?;
        (hold.turn == Turn::Waits && hold.ended == ended).then_some(hold)
    }
}

impl<const PLACES: usize, const BYTES: usize> Default for Holds<PLACES, BYTES> {
    fn default() -> Self {
        Self::new()
    }
}

impl<const PLACES: usize, const BYTES: usize> Holds<PLACES, BYTES> {
    /// Nothing held.
    pub const fn new() -> Self {
        const { assert!(PLACES <= PLACES_MAX, "a gate has a bit for each place") };
        Holds {
            gate: Gate::new(),
            table: CriticalSectionMutex::new(RefCell::new(Table {
                levels: None,
                links: NO_LINK,
                ends: 0,
                closed: false,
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
    /// It counts only where the author wrote `keep_going`. False when there is no such place.
    pub fn set_without_host(&self, place: Place, without_host: WithoutHost) -> bool {
        self.lock(|table| {
            let hold = table.holds.get_mut(place.number());
            hold.map(|hold| hold.keep_going = matches!(without_host, WithoutHost::KeepGoing))
                .is_some()
        })
    }

    fn lock<R>(&self, f: impl FnOnce(&mut Table<PLACES, BYTES>) -> R) -> R {
        self.table.lock(|table| f(&mut table.borrow_mut()))
    }

    /// Ends the hold of `root` and starts the action of every place it covers. What an open hold of the same program
    /// under it covers stays held and doesn't act, unless that one is in `ending`: a bit for each place whose hold
    /// ends at once with this one, in the same action.
    fn end(
        &self,
        table: &mut Table<PLACES, BYTES>,
        root: &Spot,
        event: HoldEvent,
        now: Instant,
        ending: u32,
    ) {
        let Some(held) = table.hold(root) else {
            return;
        };
        let (token, link, who, who_len) = (held.token, held.link, held.who, held.who_len);
        let held_keeps = held.keeps(root.level, false);
        let root_number = root.place.number() as u8;
        table.ends = table.ends.wrapping_add(1);
        let ended = table.ends;
        for spot in table.spots().filter(|spot| root.covers(spot)) {
            // what another hold of the program covers is still held
            let beside = spot.place != root.place && table.held_beside(&spot, root);
            let inside = Path::to(&spot).is_none_or(|at| table.held_inside(at.ids(), root, ending));
            if inside || event == HoldEvent::Left && beside {
                continue;
            }
            let Some(hold) = table.hold_mut(&spot) else {
                continue;
            };
            if hold.turn != Turn::Idle {
                // on its way already, after a hold under this one: it goes on as a part of this action
                hold.root = root_number;
                hold.link = link;
                continue;
            }
            let acts = match event {
                HoldEvent::Left => false,
                HoldEvent::Lost => !hold.keeps(spot.level, held_keeps),
                _ => true,
            };
            if !acts || hold.state != State::Open {
                hold.values_len = 0;
            }
            hold.state = State::Ended;
            hold.event = if acts { event } else { HoldEvent::Left };
            hold.token = token;
            hold.link = link;
            hold.who = who;
            hold.who_len = who_len;
            hold.at = now;
            hold.clear_failed();
            if acts {
                hold.begin(root_number, ended, now);
                self.gate.set_acting(spot.place, true);
            } else {
                hold.progress = HoldProgress::Done;
            }
        }
        for spot in table.spots().filter(|spot| root.covers(spot)) {
            self.gate
                .set_held(spot.place, table.holder_of(&spot).is_some());
        }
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
                return Answer::InUse(at.spot.place);
            }
            for other in table.spots() {
                if !(at.spot.covers(&other) || other.covers(&at.spot)) {
                    continue;
                }
                let Some(hold) = table.hold(&other) else {
                    continue;
                };
                // a program has one token for all its holds: those over and under each other both stand
                let foreign = hold.state == State::Open && hold.token != token;
                if hold.turn != Turn::Idle || foreign {
                    return Answer::InUse(other.place);
                }
            }
            let Some(hold) = table.hold_mut(&at.spot) else {
                return Answer::NotSupported;
            };
            if hold.state != State::Open {
                hold.values_len = 0;
            }
            let time = time.map_or(rule.time.get(), |time| time.get().0);
            let time = time.min(rule.time_max.get()).max(HOLD_TIME_MIN.get());
            let who = holder_name(who).as_bytes();
            hold.who[..who.len()].copy_from_slice(who);
            hold.who_len = who.len() as u8;
            hold.state = State::Open;
            hold.token = token;
            hold.time = Millis::new(time);
            at.fed(hold);
            let granted = hold.time;
            for spot in table.spots().filter(|spot| at.spot.covers(spot)) {
                self.gate.set_held(spot.place, true);
            }
            Answer::Granted(granted)
        })
    }

    fn feed(&self, at: &Asked, token: HoldToken) -> Answer {
        self.lock(|table| match table.hold_mut(&at.spot) {
            Some(hold) if hold.state != State::Free && hold.token == token => {
                if hold.state == State::Open {
                    at.fed(hold);
                }
                Answer::State
            }
            _ => Answer::NotHeld,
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
            let Some(hold) = table.hold(&at.spot) else {
                return Answer::NotSupported;
            };
            if hold.state == State::Free || hold.token != token {
                return Answer::NotHeld;
            }
            if hold.state == State::Ended {
                return Answer::State;
            }
            let held_keeps = hold.keeps(at.spot.level, false);
            let mut covered = table.spots().filter(|spot| at.spot.covers(spot));
            let must_stop = covered.any(|spot| {
                let required = spot.level.hold.is_some_and(|rule| rule.required);
                let keeps = |hold: &Hold<BYTES>| hold.keeps(spot.level, held_keeps);
                required
                    && !table.held_beside(&spot, &at.spot)
                    && !table.hold(&spot).is_some_and(keeps)
            });
            if event == HoldEvent::Left && must_stop {
                return Answer::LeaveNotAllowed;
            }
            self.end(table, &at.spot, event, at.now, 0);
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
        levels: &dyn Levels,
        scratch: &'s mut [u8],
    ) -> Result<&'s [u8], ShrinkWrapError> {
        let refusal = self.lock(|table| match table.hold(&at.spot) {
            Some(hold) if hold.state == State::Open && hold.token == token => None,
            Some(hold) if hold.state == State::Open || hold.turn != Turn::Idle => {
                Some(Answer::InUse(at.spot.place))
            }
            _ => Some(Answer::Required),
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
            if let Some(hold) = table.hold_mut(&at.spot)
                && hold.state == State::Open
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
        levels: &dyn Levels,
        scratch: &'s mut [u8],
    ) -> Result<&'s [u8], ShrinkWrapError> {
        let (scratch, behind) = scratch.split_at_mut(scratch.len() / 2);
        let (list, value) = behind.split_at_mut(behind.len() / 2);
        let values = match declared_values(&at.spot, levels, list, value) {
            Ok(list) => RefVec::from_ww_bytes(list)?,
            Err(_) => {
                let error = Error::response_ser_failed(err_seq::HOLD_LEVEL);
                return ser_err_event(scratch, at.seq, error);
            }
        };
        self.lock(|table| {
            let ms = |time: Millis<u32>| Millis::new(UNib32(time.get()));
            let hold = table.hold(&at.spot);
            let keeps = hold.is_some_and(|hold| hold.keeps(at.spot.level, false));
            let description = HoldDescription {
                terms: at.spot.level.hold.map(|rule| HoldTerms {
                    required: rule.required,
                    keep_going: rule.keep_going,
                    time: ms(rule.time),
                    time_max: ms(rule.time_max),
                    without_host: if keeps {
                        WithoutHost::KeepGoing
                    } else {
                        WithoutHost::Stop
                    },
                }),
                holder: table.holder_of(&at.spot).map(Hold::who),
                last: hold
                    .filter(|hold| hold.state == State::Ended)
                    .map(|hold| hold.record(at.now)),
                values,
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
            Answer::NotHeld => return ser_answer(scratch, seq, &HoldState::NotHeld),
            Answer::State => {
                return self.lock(|table| {
                    let state = match table.hold(&at.spot) {
                        Some(hold) if hold.state == State::Open => HoldState::Held,
                        Some(hold) if hold.state == State::Ended => HoldState::Ended {
                            record: hold.record(at.now),
                        },
                        _ => HoldState::NotHeld,
                    };
                    ser_answer(scratch, seq, &state)
                });
            }
            Answer::InUse(place) => return self.ser_in_use(place, seq, scratch),
            Answer::LeaveNotAllowed => HoldRefusal::LeaveNotAllowed,
            Answer::Required => HoldRefusal::Required,
            Answer::NotSupported => HoldRefusal::NotSupported,
        };
        ser_err_event(scratch, seq, refused.error())
    }

    fn ser_in_use<'s>(
        &self,
        place: Place,
        seq: u32,
        scratch: &'s mut [u8],
    ) -> Result<&'s [u8], ShrinkWrapError> {
        if seq == 0 {
            return Ok(&[]);
        }
        self.lock(|table| {
            let hold = table.holds.get(place.number());
            let by = hold.map_or("the device", Hold::by);
            ser_err_event(scratch, seq, HoldRefusal::InUse { by }.error())
        })
    }

    /// Goes on with `phase` of a place.
    fn go_on(&self, at: &Current, phase: Phase) {
        self.lock(|table| {
            if let Some(hold) = table.acting(at.spot.place, at.ended) {
                hold.phase = phase;
                hold.index = 0;
            }
        });
    }

    /// Runs one step of a level.
    fn step(&self, at: &Current, now: Instant, levels: &mut dyn Levels) {
        let since = if at.index == 0 { now } else { at.since };
        let end = since + duration(at.spot.level.limit.unwrap_or(STEP_LIMIT));
        let failure = if at.index != 0 && end <= now {
            Some(HoldProgress::StepLate)
        } else {
            match levels.step(at.spot.place, at.event, now) {
                Step::Done => None,
                Step::Failed => Some(HoldProgress::StepFailed),
                // a start is short: it takes no steps
                Step::Again(_) if matches!(at.event, Event::Start(_)) => None,
                Step::Again(after) => {
                    let after = Millis::new(u32::from(after.get()).max(1));
                    self.lock(|table| {
                        if let Some(hold) = table.acting(at.spot.place, at.ended) {
                            hold.index = 1;
                            hold.since = since;
                            hold.wake = (now + duration(after)).min(end);
                        }
                    });
                    return;
                }
            }
        };
        self.lock(|table| {
            if let Some(hold) = table.acting(at.spot.place, at.ended) {
                if let Some(failure) = failure {
                    hold.progress = failure;
                }
                hold.phase = Phase::Own;
                hold.index = 0;
            }
        });
    }

    /// Writes the request of the next of the holder's own values into `scratch`, `None` past the last.
    fn own_value(
        &self,
        at: &Current,
        scratch: &mut [u8],
    ) -> Result<Option<usize>, ShrinkWrapError> {
        self.lock(|table| {
            let hold = table.hold(&at.spot);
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
            let path = join(&at.spot, &write.path)?;
            write_own(scratch, path.ids(), &write.value).map(Some)
        })
    }

    /// The write that was the place's turn is over.
    fn wrote(&self, place: Place, ended: u32, failed: Option<(&[ResourceIndex], Error<'_>)>) {
        self.lock(|table| {
            let Some(hold) = table.acting(place, ended) else {
                return;
            };
            hold.index = hold.index.saturating_add(1);
            if let Some((path, error)) = failed {
                let write = FailedWrite {
                    path: RefVec::Slice { slice: path },
                    declared: hold.phase == Phase::Declared,
                    error,
                };
                hold.keep_failed(&write);
            }
        });
    }

    /// The action of a place is over. After the last one of them the levels are open again.
    fn done(&self, at: &Current) {
        self.lock(|table| {
            let Some(hold) = table.acting(at.spot.place, at.ended) else {
                return;
            };
            hold.turn = Turn::Done;
            hold.values_len = 0;
            if hold.progress == HoldProgress::Acting {
                hold.progress = HoldProgress::Done;
            }
            let root = hold.root;
            let closed = table.closed;
            let of_root = |hold: &Hold<BYTES>| hold.root == root && hold.turn != Turn::Idle;
            let mut others = table.holds.iter().filter(|hold| of_root(hold));
            if others.any(|hold| hold.turn == Turn::Waits) {
                return;
            }
            for (number, hold) in (0..).zip(&mut table.holds) {
                if of_root(hold)
                    && let Some(place) = Place::new(number)
                {
                    hold.turn = Turn::Idle;
                    self.gate.set_acting(place, closed);
                }
            }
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
    fn fed<const BYTES: usize>(&self, hold: &mut Hold<BYTES>) {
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
    InUse(Place),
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
    levels: &dyn Levels,
) -> Result<(), Error<'static>> {
    let no_path = || Error::new(err_seq::HOLD_VALUES_PATH, ErrorKind::BadPath);
    let path = join(spot, &write.path).map_err(|_| no_path())?;
    let own_len = spot.level.path.len();
    // a level with a declaration of its own has its own values
    let mut under = spots(levels.levels()).filter(|level| level.level.path.len() > own_len);
    if under.any(|level| {
        let len = level.level.path.len();
        len <= path.len && level.reaches(path.ids())
    }) {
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
    levels: &dyn Levels,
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
    levels: &dyn Levels,
    scratch: &mut [u8],
) -> Result<Option<usize>, ShrinkWrapError> {
    let (request, buf) = scratch.split_at_mut(scratch.len() / 2);
    let mut ids = [UNib32(0); SAFE_PATH_LEN_MAX];
    let value = levels.safe_value(at.spot.place, at.event, at.index.into(), &mut ids, buf)?;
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
        connection: ConnectionId,
        now: Instant,
        levels: Option<&mut dyn Levels>,
        scratch: &'s mut [u8],
    ) -> Option<&'s [u8]>;

    /// When `by` has something to do next: a hold ends, or an action goes on. `None` for a device's action that is
    /// over.
    fn wake(&self, by: By) -> Option<Instant>;

    /// Ends the holds of `link` whose time is over. `received`: a message arrived, so more of them can wait, a sign of
    /// life too.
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

mod private {
    pub trait Table {}
    impl<const PLACES: usize, const BYTES: usize> Table for super::Holds<PLACES, BYTES> {}
}

impl<const PLACES: usize, const BYTES: usize> HoldTable for Holds<PLACES, BYTES> {
    fn join(&self) -> u32 {
        self.lock(|table| {
            table.links = table.links.wrapping_add(1).max(NO_LINK + 1);
            table.links
        })
    }

    fn leave(&self, link: u32) {
        self.lock(|table| {
            for hold in table.holds.iter_mut().filter(|hold| hold.link == link) {
                hold.link = NO_LINK;
            }
        });
    }

    fn arrived<'s>(
        &self,
        request: &[u8],
        link: u32,
        connection: ConnectionId,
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
        self.lock(|table| table.levels = Some(list));
        let Some(spot) = spot_of(&request.path_kind, list).filter(|s| s.place.number() < PLACES)
        else {
            return Some(sent(ser_err_event(scratch, seq, refused.error())));
        };
        let at = Asked {
            seq,
            spot,
            now,
            link,
            connection,
        };
        let answer = match (op, &spot.level.hold) {
            (HoldOp::Describe, _) => return Some(sent(self.describe(&at, levels, scratch))),
            (_, None) | (HoldOp::Unknown(_), _) => Answer::NotSupported,
            (HoldOp::Take { token, time, who }, Some(rule)) => {
                self.take(&at, rule, token, time, who)
            }
            (HoldOp::Feed { token }, _) => self.feed(&at, token),
            (HoldOp::End { token, how }, _) => self.finish(&at, token, how),
            (HoldOp::Values { token, writes }, _) => {
                return Some(sent(self.keep_values(&at, token, &writes, levels, scratch)));
            }
        };
        Some(sent(self.ser(answer, &at, scratch)))
    }

    fn wake(&self, by: By) -> Option<Instant> {
        self.lock(|table| {
            let mut wake = None;
            table.currents(by, |_, hold| {
                wake = earliest(wake, Some(hold.wake));
                true
            });
            if let By::Link(link) = by {
                for hold in &table.holds {
                    if hold.link == link || hold.link == NO_LINK {
                        wake = earliest(wake, hold.deadline());
                    }
                }
            }
            wake
        })
    }

    fn expire(&self, link: u32, now: Instant, received: bool) {
        self.lock(|table| {
            let mut ending = 0;
            for spot in table.spots() {
                let Some(hold) = table.hold_mut(&spot) else {
                    continue;
                };
                let own = hold.link == link || hold.link == NO_LINK;
                if !own || hold.deadline().is_none_or(|end| now < end) {
                    continue;
                }
                if received && hold.late < LATE_MESSAGES_MAX {
                    hold.late += 1;
                    continue;
                }
                ending |= place_bit(spot.place);
            }
            // a level before those under it: over at once, they are one action, and each acts once
            for spot in table.spots().rev() {
                let open = table.hold(&spot).is_some_and(|h| h.state == State::Open);
                if ending & place_bit(spot.place) != 0 && open {
                    warn!("no sign of life from a holder, its level goes to the safe state");
                    self.end(table, &spot, HoldEvent::Lost, now, ending);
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
            table.levels = Some(levels);
            table.closed = ended_by == HoldEvent::GoingDown;
            table.ends = table.ends.wrapping_add(1);
            let ended = table.ends;
            // children first: the hold over a level is still open when its holder is asked for
            for spot in table.spots() {
                let holder = table
                    .holder_of(&spot)
                    .map(|hold| (hold.token, hold.who, hold.who_len));
                let Some(hold) = table.hold_mut(&spot) else {
                    continue;
                };
                if let Some((token, who, who_len)) = holder {
                    (hold.token, hold.who, hold.who_len) = (token, who, who_len);
                } else {
                    hold.who_len = 0;
                }
                if starts {
                    hold.token = HoldToken::from_random(0);
                }
                hold.state = State::Ended;
                hold.event = ended_by;
                hold.at = now;
                hold.values_len = 0;
                hold.clear_failed();
                hold.begin(DEVICE, ended, now);
                self.gate.set_held(spot.place, false);
                self.gate.set_acting(spot.place, true);
            }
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
            let place = at.spot.place;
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
                    return Some(OwnWrite {
                        place,
                        ended: at.ended,
                        len,
                    });
                }
                Ok(None) if at.phase == Phase::Own => self.go_on(&at, Phase::Declared),
                Ok(None) => self.done(&at),
                Err(e) => {
                    error!("a safe value can't be written: {:?}", e);
                    let error = Error::response_ser_failed(crate::GENERIC_ERROR_SEQ);
                    self.wrote(place, at.ended, Some((&[], error)));
                }
            }
        }
    }

    fn written(&self, write: OwnWrite, request: &[u8], reply: &[u8]) {
        let failed = match read_reply(reply) {
            Ok((_, Reply::Failed(e))) => match ErrorKind::from_ww_bytes(e.kind) {
                Ok(kind) => Error::new(e.err_seq, kind),
                Err(_) => Error::response_ser_failed(e.err_seq),
            },
            Ok(_) => return self.wrote(write.place, write.ended, None),
            // a write with a seq is always answered
            Err(_) => Error::response_ser_failed(crate::GENERIC_ERROR_SEQ),
        };
        warn!("a safe value was refused");
        let path = Request::from_ww_bytes(request).ok();
        let path = path.and_then(|request| Path::of(&request.path_kind));
        let path = path.unwrap_or(Path::EMPTY);
        let level = self.lock(|table| {
            let spot = table.spots().find(|spot| spot.place == write.place);
            spot.map_or(0, |spot| spot.level.path.len())
        });
        let ids = path.indices();
        let ids = ids.get(level..path.len).unwrap_or_default();
        self.wrote(write.place, write.ended, Some((ids, failed)));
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
            let ends = table.ends;
            let new = ends.wrapping_sub(seen);
            let mut ended = table.spots().filter(|spot| {
                table
                    .hold(spot)
                    .is_some_and(|hold| hold.ended != 0 && ends.wrapping_sub(hold.ended) < new)
            });
            ended
                .find(|spot| {
                    path.is_none_or(|path| {
                        // what another hold still covers goes on
                        spot.reaches(path.ids()) && !table.held_inside(path.ids(), spot, 0)
                    })
                })
                .map(|spot| spot.place)
        })
    }

    fn ser_dropped<'s>(&self, place: Place, seq: u32, scratch: &'s mut [u8]) -> &'s [u8] {
        sent(self.ser_in_use(place, seq, scratch))
    }

    fn holds_on(&self, link: u32, connection: ConnectionId) -> bool {
        self.lock(|table| {
            table.holds.iter().any(|hold| {
                hold.state == State::Open && hold.link == link && hold.connection == connection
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
    spots(levels).find(|spot| {
        spot.level.path.len() == path.len && spot.level.place_at(path.ids()) == Some(spot.place)
    })
}

/// Without room for an answer the host runs into its timeout.
fn sent(answer: Result<&[u8], ShrinkWrapError>) -> &[u8] {
    answer.unwrap_or_else(|e| {
        error!("no answer to a hold: {:?}", e);
        &[]
    })
}

/// A server's requests at a shared time or by priority `Q`, with the device's holds beside them, see
/// `with_lifecycle`.
///
/// Dropped, its holds go to any other server of the device: one has to be left that runs their actions.
pub struct WithHolds<Q> {
    timed: Q,
    holds: &'static dyn HoldTable,
    /// This server's number
    link: u32,
    /// The ends of holds whose requests were dropped here
    seen: u32,
    /// What happens to the whole device
    device: Option<Event>,
}

impl<Q: TimedRequests> WithHolds<Q> {
    /// `holds` in front of `timed`, [NoTimed](crate::timed::NoTimed) without any.
    pub fn new(holds: &'static dyn HoldTable, timed: Q) -> Self {
        WithHolds {
            timed,
            holds,
            link: holds.join(),
            seen: holds.ends(),
            device: None,
        }
    }
}

impl<Q> Drop for WithHolds<Q> {
    fn drop(&mut self) {
        self.holds.leave(self.link);
    }
}

impl<Q> sealed::Sealed for WithHolds<Q> {}

impl<Q: TimedRequests> TimedRequests for WithHolds<Q> {
    const QUEUES: bool = Q::QUEUES;
    const TURNS: bool = Q::TURNS;
    const HOLDS: bool = true;

    fn arrived<'s>(
        &mut self,
        request: &[u8],
        connection: ConnectionId,
        scratch: &'s mut [u8],
    ) -> Option<&'s [u8]> {
        self.timed.arrived(request, connection, scratch)
    }

    fn due(&self) -> bool {
        self.timed.due()
    }

    fn next<'q, 's>(&'q mut self, scratch: &'s mut [u8]) -> Option<Next<'q, 's>> {
        self.timed.next(scratch)
    }

    fn rearm(&mut self, now: Instant) {
        self.timed.rearm(now);
    }

    fn wake(&self) -> Option<Instant> {
        let holds = earliest(self.holds.wake(By::Link(self.link)), self.device_wake());
        earliest(self.timed.wake(), holds)
    }

    fn forget(&mut self, connection: ConnectionId) {
        self.timed.forget(connection);
    }

    fn clear(&mut self) {
        self.timed.clear();
    }

    fn forget_if(&mut self, gone: &dyn Fn(&[u8]) -> bool) -> Option<Unanswered> {
        self.timed.forget_if(gone)
    }

    fn keep(&mut self, request: &[u8], connection: ConnectionId) -> bool {
        self.timed.keep(request, connection)
    }

    /// A hold is looked at when it arrives, for a sign of life must not wait. Only its end comes after the requests its
    /// program sent before.
    fn turn_before(&mut self, kind: u8, message: &[u8]) -> bool {
        match hold_op_in(kind, message) {
            Some(ends) => ends && self.timed.waits(),
            None => self.timed.turn_before(kind, message),
        }
    }

    fn next_turn(&mut self) -> Option<(ConnectionId, &[u8])> {
        self.timed.next_turn()
    }

    fn waits(&self) -> bool {
        self.timed.waits()
    }

    fn hold_arrived<'s>(
        &mut self,
        request: &[u8],
        connection: ConnectionId,
        now: Instant,
        levels: Option<&mut dyn Levels>,
        scratch: &'s mut [u8],
    ) -> Option<&'s [u8]> {
        self.holds
            .arrived(request, self.link, connection, now, levels, scratch)
    }

    fn expire(&mut self, now: Instant, received: bool) {
        self.holds.expire(self.link, now, received);
    }

    fn next_dropped<'s>(&mut self, scratch: &'s mut [u8]) -> Option<(Unanswered, &'s [u8])> {
        let ends = self.holds.ends();
        if ends == self.seen {
            return None;
        }
        let (holds, seen) = (self.holds, self.seen);
        let ended = Cell::new(None);
        let dropped = self.timed.forget_if(&|request| {
            let place = holds.ended_since(request, seen);
            ended.set(place.or(ended.get()));
            place.is_some()
        });
        let (Some(dropped), Some(place)) = (dropped, ended.get()) else {
            self.seen = ends;
            return None;
        };
        let answer = holds.ser_dropped(place, dropped.seq, scratch);
        Some((dropped, answer))
    }

    fn begin(&mut self, event: Event, now: Instant, levels: Option<&mut dyn Levels>) {
        if let Some(levels) = levels {
            self.device = Some(event);
            self.holds.begin(event, now, levels.levels());
        }
    }

    fn device_wake(&self) -> Option<Instant> {
        self.holds.wake(By::Device(self.device?))
    }

    fn own_write(
        &mut self,
        now: Instant,
        levels: Option<&mut dyn Levels>,
        scratch: &mut [u8],
    ) -> Option<OwnWrite> {
        let Some(levels) = levels else {
            self.device = None;
            return None;
        };
        let of_link = By::Link(self.link);
        if let Some(write) = self.holds.act(of_link, now, &mut *levels, &mut *scratch) {
            return Some(write);
        }
        let device = By::Device(self.device?);
        let write = self.holds.act(device, now, levels, scratch);
        if write.is_none() && self.holds.wake(device).is_none() {
            self.device = None;
        }
        write
    }

    fn written(&mut self, write: OwnWrite, request: &[u8], reply: &[u8]) {
        self.holds.written(write, request, reply);
    }

    fn gate(&self) -> Option<&'static Gate> {
        Some(self.holds.gate())
    }

    fn holds_on(&self, connection: ConnectionId) -> bool {
        self.holds.holds_on(self.link, connection)
    }
}

/// Whether a received message is a request for a hold: true when it ends one by the word of its holder.
fn hold_op_in(kind: u8, message: &[u8]) -> Option<bool> {
    if kind != ww_link::Kind::Data0 as u8 {
        return None;
    }
    let request = Request::from_ww_bytes(message).ok()?;
    Some(matches!(
        request.kind.hold()?,
        HoldOp::End {
            how: HoldEnd::Closed | HoldEnd::Leave,
            ..
        }
    ))
}

/// Holds next to the queue of requests that wait for their turn, on the blocking server. The rest is in
/// `tests/lifecycle`.
#[cfg(all(test, feature = "waiting"))]
mod tests {
    extern crate std;
    use std::vec::Vec;

    use wire_weaver::WireWeaverApiBackend;
    use wire_weaver::lifecycle::SafeValue;
    use ww_client_server::hold::write_hold;
    use ww_client_server::ww_si::Fixed;
    use ww_client_server::{Event as Answered, EventKind, resource_path};
    use ww_link::{FullVersion, Message};
    use ww_version::Version;

    use super::*;
    use crate::blocking;
    use crate::tests::{Packets, config, get_device_info, link_setup};
    use crate::waiting::{RequestQueue, Waiting};

    const LEVELS: &[Level] = &[Level {
        path: &[Some(0)],
        first: Place::new(0).expect("the first place"),
        elements: Fixed::new(1),
        hold: Some(HoldRule {
            required: false,
            keep_going: false,
            time: Millis::new(500),
            time_max: Millis::new(500),
        }),
        limit: None,
    }];

    /// The values its only property was set to.
    #[derive(Default)]
    struct Output(Vec<u8>);

    impl Levels for Output {
        fn levels(&self) -> &'static [Level] {
            LEVELS
        }

        fn forget(&mut self, _place: Place) {}

        fn step(&mut self, _place: Place, _event: Event, _now: Instant) -> Step {
            Step::Done
        }

        fn safe_value<'b>(
            &self,
            _place: Place,
            _event: Event,
            index: usize,
            path: &'b mut [UNib32],
            value: &'b mut [u8],
        ) -> Result<Option<SafeValue<'b>>, ShrinkWrapError> {
            if index > 0 {
                return Ok(None);
            }
            path[..2].fill(UNib32(0));
            value[0] = 0;
            Ok(Some(SafeValue {
                path: &path[..2],
                value: &value[..1],
            }))
        }

        fn check(&self, _path: &[UNib32], _value: &[u8]) -> Result<(), CheckError> {
            Err(CheckError::NotWritable)
        }
    }

    impl WireWeaverApiBackend for Output {
        type Medium = ();

        fn process_bytes<'a>(
            &mut self,
            _origin: &wire_weaver::CallContext,
            _out: &mut wire_weaver::BlockingEventQueue<'_>,
            _medium: (),
            data: &[u8],
            scratch: &'a mut [u8],
        ) -> Result<&'a [u8], ShrinkWrapError> {
            let request = Request::from_ww_bytes(data)?;
            let RequestKind::Write { data } = &request.kind else {
                panic!("only writes in these tests");
            };
            self.0.push(data.0[0]);
            Answered {
                seq: UVlq32(request.seq.0),
                result: Ok(EventKind::Written),
            }
            .to_ww_bytes(scratch)
        }

        fn version(&self) -> FullVersion<'_> {
            FullVersion::new("test_api", Version::new(0, 3, 1))
        }

        fn levels(&mut self) -> Option<&mut dyn Levels> {
            Some(self)
        }
    }

    type Device<'a> = blocking::Server<
        'a,
        &'a mut Packets,
        (),
        WithHolds<Waiting<'a, crate::timed::NoTimed, 4, 32>>,
    >;

    /// Runs `test` on a device whose only level is held since 100 ms.
    fn with_held_output(test: impl FnOnce(&mut Device<'_>, &mut Output)) {
        let holds = std::boxed::Box::leak(std::boxed::Box::new(Holds::<1>::new()));
        let mut queue = RequestQueue::<4, 32>::new();
        let mut sent = Packets::default();
        let (mut frame, mut rx) = ([0; 64], [0; 320]);
        let (mut scratch, mut events) = ([0; 256], [0; 256]);
        let mut server = blocking::Server::new(
            config(),
            &mut sent,
            &mut frame,
            &mut rx,
            &mut scratch,
            &mut events,
        )
        .with_waiting(&mut queue)
        .with_lifecycle(holds);
        let mut output = Output::default();
        server.on_transport_up(Instant::from_millis(100));
        let host = FullVersion::new("test_api", Version::new(0, 3, 0));
        for message in [get_device_info(), link_setup(host)] {
            feed(&mut server, &mut output, 100, &message);
        }
        assert!(server.is_up());
        ask(
            &mut server,
            &mut output,
            100,
            &HoldOp::Take {
                token: HoldToken::from_random(5),
                time: None,
                who: "bench",
            },
        );
        assert!(holds.gate().any_held());
        test(&mut server, &mut output);
    }

    fn feed(server: &mut Device<'_>, output: &mut Output, ms: u64, message: &Message<'_>) {
        let mut buf = [0; 256];
        let (kind, payload) = message.encode(&mut buf).unwrap();
        server.on_message(Instant::from_millis(ms), kind, payload, output);
    }

    fn ask(server: &mut Device<'_>, output: &mut Output, ms: u64, op: &HoldOp<'_>) {
        let mut buf = [0; 64];
        let bytes = write_hold(&mut buf, 1, Priority::NORMAL, &resource_path([0]), op).unwrap();
        feed(server, output, ms, &Message::Data { channel: 0, bytes });
    }

    fn set(server: &mut Device<'_>, output: &mut Output, ms: u64, value: u8) {
        let mut buf = [0; 32];
        let path = resource_path([0, 0]);
        let kind = PlainKind::Write(&[value]);
        let bytes = write_request(&mut buf, 2, Priority::NORMAL, &path, kind).unwrap();
        feed(server, output, ms, &Message::Data { channel: 0, bytes });
    }

    #[test]
    fn a_request_that_waits_for_its_turn_is_dropped() {
        with_held_output(|server, output| {
            set(server, output, 200, 7);
            set(server, output, 200, 8);
            assert!(output.0.is_empty(), "both wait");
            server.poll_timed(Instant::from_millis(600), output);
            assert_eq!(output.0, [0]);
            assert_eq!(server.timed_timeout(), None, "nothing waits any more");
            // a new one is a new command
            set(server, output, 700, 9);
            server.poll_timed(Instant::from_millis(700), output);
            assert_eq!(output.0, [0, 9]);
        });
    }

    /// The holder's word comes after what it asked for before.
    #[test]
    fn a_holder_that_ends_its_hold_gets_its_requests_done_first() {
        for (how, values) in [(HoldEnd::Closed, &[7, 0][..]), (HoldEnd::Lost, &[0][..])] {
            with_held_output(|server, output| {
                set(server, output, 200, 7);
                let token = HoldToken::from_random(5);
                ask(server, output, 200, &HoldOp::End { token, how });
                server.poll_timed(Instant::from_millis(200), output);
                assert_eq!(output.0, values, "{how:?}");
            });
        }
    }
}
