//! Holds on trait levels (SRV-118): a program takes a level, gives signs of life, and the device acts when they stop.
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
//! ```
//!
//! A server without it ([NoTimed](crate::timed::NoTimed), the default) has no code for holds: its dispatcher refuses
//! a hold as a request it doesn't know.

use core::cell::RefCell;

use embassy_sync::blocking_mutex::CriticalSectionMutex;
use wire_weaver::ConnectionId;
use wire_weaver::lifecycle::{Gate, HoldRule, Instant, Level, Levels, PLACES_MAX, Place};
use wire_weaver::shrink_wrap;
use wire_weaver::shrink_wrap::{DeserializeShrinkWrap, UNib32, UVlq32};
use ww_client_server::hold::{
    HOLD_TIME_MIN, HOLDER_NAME_LEN_MAX, HoldDescription, HoldEnd, HoldEvent, HoldGranted, HoldOp,
    HoldProgress, HoldRecord, HoldRefusal, HoldState, HoldTerms, HoldToken, ItemCount, WithoutHost,
    holder_name, ser_answer,
};
use ww_client_server::{PathKind, Request, RequestKind, util::ser_err_event};

use crate::fmt::error;
use crate::timed::{Next, TimedRequests, sealed};

type Millis<T> = ww_client_server::hold::Millis<T>;

/// Longest path of a level from the root.
pub const LEVEL_PATH_LEN_MAX: usize = 8;

/// Bytes a device keeps of a holder's own values, for each place, unless [Holds] says otherwise.
pub const VALUES_LEN: usize = 64;

/// The holds of a device with `PLACES` places (`PLACES` of its generated server) and `BYTES` for the values of each
/// holder, a `static` of the firmware.
pub struct Holds<const PLACES: usize, const BYTES: usize = VALUES_LEN> {
    gate: Gate,
    table: CriticalSectionMutex<RefCell<[Hold<BYTES>; PLACES]>>,
}

/// The hold of one place.
struct Hold<const BYTES: usize> {
    state: State,
    token: HoldToken,
    time: Millis<u32>,
    /// The last sign of life, or when the hold ended
    at: Instant,
    /// The connection it was taken or fed on last
    connection: ConnectionId,
    who: [u8; HOLDER_NAME_LEN_MAX],
    who_len: u8,
    /// The holder's own values, and after the action the errors of the writes that failed
    #[expect(
        dead_code,
        reason = "TODO(SRV-118): written by `Values`, which is refused until then"
    )]
    values: [u8; BYTES],
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum State {
    /// Never held since the device started
    Free,
    Open,
    Ended(HoldEvent),
}

impl<const BYTES: usize> Hold<BYTES> {
    /// All zeros but the state, so that a table in a `static` takes no flash.
    const FREE: Self = Hold {
        state: State::Free,
        token: HoldToken::from_random(0),
        time: Millis::new(0),
        at: Instant::from_micros(0),
        connection: ConnectionId::LOCAL,
        who: [0; HOLDER_NAME_LEN_MAX],
        who_len: 0,
        values: [0; BYTES],
    };

    fn who(&self) -> &str {
        let who = self.who.get(..usize::from(self.who_len));
        who.and_then(|who| core::str::from_utf8(who).ok())
            .unwrap_or_default()
    }

    /// When the hold ends without another sign of life.
    fn deadline(&self) -> Option<Instant> {
        let time = core::time::Duration::from_millis(self.time.get().into());
        (self.state == State::Open).then(|| self.at + time)
    }

    fn record(&self, event: HoldEvent, now: Instant) -> HoldRecord<'_> {
        let ago = now.saturating_duration_since(self.at).as_millis();
        HoldRecord {
            event,
            who: self.who(),
            ago: Millis::new(UVlq32(u32::try_from(ago).unwrap_or(u32::MAX))),
            progress: HoldProgress::Acting,
            failed: shrink_wrap::RefVec::Slice { slice: &[] },
            more: ItemCount::new(UNib32(0)),
        }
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
            table: CriticalSectionMutex::new(RefCell::new([const { Hold::FREE }; PLACES])),
        }
    }

    /// What the generated server asks before it runs a handler.
    pub const fn gate(&self) -> &Gate {
        &self.gate
    }

    fn with<R>(&self, place: Place, f: impl FnOnce(&mut Hold<BYTES>) -> R) -> Option<R> {
        self.table
            .lock(|table| table.borrow_mut().get_mut(place.number()).map(f))
    }

    /// Ends the hold of `place`, from now on without its token.
    fn end(&self, place: Place, hold: &mut Hold<BYTES>, event: HoldEvent, now: Instant) {
        hold.state = State::Ended(event);
        hold.at = now;
        self.gate.set_held(place, false);
    }

    fn take(
        &self,
        at: Held<'_>,
        token: HoldToken,
        asked: Option<Millis<UNib32>>,
        who: &str,
    ) -> Answer {
        let Held {
            place,
            rule,
            now,
            connection,
            ..
        } = at;
        self.with(place, |hold| {
            if hold.state == State::Open && hold.token != token {
                return Answer::InUse;
            }
            let time = asked.map_or(rule.time.get(), |time| time.get().0);
            let time = time.min(rule.time_max.get()).max(HOLD_TIME_MIN.get());
            let who = holder_name(who).as_bytes();
            hold.who[..who.len()].copy_from_slice(who);
            hold.who_len = who.len() as u8;
            hold.state = State::Open;
            hold.token = token;
            hold.time = Millis::new(time);
            hold.at = now;
            hold.connection = connection;
            self.gate.set_held(place, true);
            Answer::Granted(hold.time)
        })
        .unwrap_or(Answer::NotSupported)
    }

    fn feed(&self, at: Held<'_>, token: HoldToken) -> Answer {
        self.with(at.place, |hold| {
            if hold.state == State::Free || hold.token != token {
                return Answer::NotHeld;
            }
            if hold.state == State::Open {
                hold.at = at.now;
                hold.connection = at.connection;
            }
            Answer::State
        })
        .unwrap_or(Answer::NotSupported)
    }

    fn finish(&self, at: Held<'_>, token: HoldToken, how: HoldEnd) -> Answer {
        let event = match how {
            HoldEnd::Closed => HoldEvent::Closed,
            HoldEnd::Lost => HoldEvent::Lost,
            HoldEnd::Leave if at.rule.required => return Answer::LeaveNotAllowed,
            HoldEnd::Leave => HoldEvent::Left,
            HoldEnd::Unknown(_) => return Answer::NotSupported,
        };
        self.with(at.place, |hold| {
            if hold.state == State::Free || hold.token != token {
                return Answer::NotHeld;
            }
            if hold.state == State::Open {
                self.end(at.place, hold, event, at.now);
            }
            Answer::State
        })
        .unwrap_or(Answer::NotSupported)
    }

    /// Writes `answer` to the request `seq` into `scratch`.
    fn ser<'s>(
        &self,
        answer: Answer,
        at: Held<'_>,
        scratch: &'s mut [u8],
    ) -> Result<&'s [u8], shrink_wrap::Error> {
        let seq = at.seq;
        let refused = match answer {
            Answer::Granted(time) => {
                let time = Millis::new(UNib32(time.get()));
                return ser_answer(scratch, seq, &HoldGranted { time });
            }
            Answer::NotHeld => return ser_answer(scratch, seq, &HoldState::NotHeld),
            Answer::State => {
                return self
                    .with(at.place, |hold| {
                        let state = match hold.state {
                            State::Free => HoldState::NotHeld,
                            State::Open => HoldState::Held,
                            State::Ended(event) => HoldState::Ended {
                                record: hold.record(event, at.now),
                            },
                        };
                        ser_answer(scratch, seq, &state)
                    })
                    .unwrap_or(Ok(&[]));
            }
            Answer::Description => {
                return self
                    .with(at.place, |hold| {
                        ser_answer(scratch, seq, &at.description(hold))
                    })
                    .unwrap_or(Ok(&[]));
            }
            Answer::InUse => {
                return self
                    .with(at.place, |hold| {
                        let refused = HoldRefusal::InUse { by: hold.who() };
                        ser_err_event(scratch, seq, refused.error())
                    })
                    .unwrap_or(Ok(&[]));
            }
            Answer::LeaveNotAllowed => HoldRefusal::LeaveNotAllowed,
            Answer::NotSupported => HoldRefusal::NotSupported,
        };
        ser_err_event(scratch, seq, refused.error())
    }
}

/// A [HoldOp] that reached a place.
#[derive(Clone, Copy)]
struct Held<'l> {
    seq: u32,
    place: Place,
    rule: &'l HoldRule,
    now: Instant,
    connection: ConnectionId,
}

impl Held<'_> {
    fn description<'h, const BYTES: usize>(&self, hold: &'h Hold<BYTES>) -> HoldDescription<'h> {
        let ms = |time: Millis<u32>| Millis::new(UNib32(time.get()));
        HoldDescription {
            terms: Some(HoldTerms {
                required: self.rule.required,
                keep_going: self.rule.keep_going,
                time: ms(self.rule.time),
                time_max: ms(self.rule.time_max),
                without_host: WithoutHost::Stop,
            }),
            holder: (hold.state == State::Open).then(|| hold.who()),
            last: match hold.state {
                State::Ended(event) => Some(hold.record(event, self.now)),
                State::Free | State::Open => None,
            },
            values: shrink_wrap::RefVec::Slice { slice: &[] },
        }
    }
}

/// What a [HoldOp] is answered with.
enum Answer {
    Granted(Millis<u32>),
    /// [HoldState] of the place
    State,
    NotHeld,
    Description,
    InUse,
    LeaveNotAllowed,
    NotSupported,
}

/// What a server asks its holds, whatever their size. Sealed: [Holds] implements it.
pub trait HoldTable: Sync + private::Table {
    /// Answers a `RequestKind::Hold` that came on `connection`, `None` for any other request: the dispatcher's.
    /// An answer is empty when none is expected.
    fn arrived<'s>(
        &self,
        request: &[u8],
        connection: ConnectionId,
        now: Instant,
        levels: Option<&mut dyn Levels>,
        scratch: &'s mut [u8],
    ) -> Option<&'s [u8]>;

    /// When the first open hold ends without a sign of life.
    fn wake(&self) -> Option<Instant>;

    /// Ends the holds whose time is over.
    fn expire(&self, now: Instant);

    /// Whether a hold was taken or fed last on `connection`: its session is never evicted.
    fn holds_on(&self, connection: ConnectionId) -> bool;
}

mod private {
    pub trait Table {}
    impl<const PLACES: usize, const BYTES: usize> Table for super::Holds<PLACES, BYTES> {}
}

impl<const PLACES: usize, const BYTES: usize> HoldTable for Holds<PLACES, BYTES> {
    fn arrived<'s>(
        &self,
        request: &[u8],
        connection: ConnectionId,
        now: Instant,
        levels: Option<&mut dyn Levels>,
        scratch: &'s mut [u8],
    ) -> Option<&'s [u8]> {
        // the dispatcher answers what doesn't decode
        let request = Request::from_ww_bytes(request).ok()?;
        let RequestKind::Hold { op } = &request.kind else {
            return None;
        };
        self.expire(now);
        let seq = request.seq.0;
        let levels = levels.map_or(&[][..], |levels| levels.levels());
        let reached = place_of(&request.path_kind, levels)
            .and_then(|(level, place)| Some((level.hold.as_ref()?, place)));
        let (Some((rule, place)), Ok(op)) = (reached, op.read()) else {
            let refused = HoldRefusal::NotSupported.error();
            return Some(sent(ser_err_event(scratch, seq, refused)));
        };
        let at = Held {
            seq,
            place,
            rule,
            now,
            connection,
        };
        let answer = match op {
            HoldOp::Take { token, time, who } => self.take(at, token, time, who),
            HoldOp::Feed { token } => self.feed(at, token),
            HoldOp::End { token, how } => self.finish(at, token, how),
            HoldOp::Describe => Answer::Description,
            // TODO(SRV-118): the holder's own values are checked, kept and applied by the engine
            HoldOp::Values { .. } | HoldOp::Unknown(_) => Answer::NotSupported,
        };
        Some(sent(self.ser(answer, at, scratch)))
    }

    fn wake(&self) -> Option<Instant> {
        self.table
            .lock(|table| table.borrow().iter().filter_map(Hold::deadline).min())
    }

    fn expire(&self, now: Instant) {
        self.table.lock(|table| {
            for (number, hold) in (0u8..).zip(table.borrow_mut().iter_mut()) {
                if hold.deadline().is_some_and(|end| end <= now)
                    && let Some(place) = Place::new(number)
                {
                    self.end(place, hold, HoldEvent::Lost, now);
                }
            }
        });
    }

    fn holds_on(&self, connection: ConnectionId) -> bool {
        self.table.lock(|table| {
            let table = table.borrow();
            let mut open = table.iter().filter(|hold| hold.state == State::Open);
            open.any(|hold| hold.connection == connection)
        })
    }
}

/// The level at an absolute path, and its place.
fn place_of(path: &PathKind<'_>, levels: &'static [Level]) -> Option<(&'static Level, Place)> {
    let PathKind::Absolute { path } = path else {
        return None;
    };
    let mut ids = [UNib32(0); LEVEL_PATH_LEN_MAX];
    let mut len = 0;
    for id in path.iter() {
        *ids.get_mut(len)? = id.ok()?.get();
        len += 1;
    }
    let path = ids.get(..len)?;
    levels
        .iter()
        .find_map(|level| Some((level, level.place_at(path)?)))
}

/// Without room for an answer the host runs into its timeout.
fn sent(answer: Result<&[u8], shrink_wrap::Error>) -> &[u8] {
    answer.unwrap_or_else(|e| {
        error!("no answer to a hold: {:?}", e);
        &[]
    })
}

/// A server's requests at a shared time or by priority `Q`, with the device's holds beside them, see
/// `with_lifecycle`.
pub struct WithHolds<'a, Q> {
    timed: Q,
    holds: &'a dyn HoldTable,
}

impl<'a, Q: TimedRequests> WithHolds<'a, Q> {
    /// `holds` in front of `timed`, [NoTimed](crate::timed::NoTimed) without any.
    pub fn new(holds: &'a dyn HoldTable, timed: Q) -> Self {
        WithHolds { timed, holds }
    }
}

impl<Q> sealed::Sealed for WithHolds<'_, Q> {}

impl<Q: TimedRequests> TimedRequests for WithHolds<'_, Q> {
    const QUEUES: bool = Q::QUEUES;
    const TURNS: bool = Q::TURNS;
    const HOLDS: bool = true;

    fn holds(&self) -> Option<&dyn HoldTable> {
        Some(self.holds)
    }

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
        self.holds.expire(now);
        self.timed.rearm(now);
    }

    fn wake(&self) -> Option<Instant> {
        let wakes = [self.timed.wake(), self.holds.wake()];
        wakes.into_iter().flatten().min()
    }

    fn forget(&mut self, connection: ConnectionId) {
        self.timed.forget(connection);
    }

    fn clear(&mut self) {
        self.timed.clear();
    }

    fn keep(&mut self, request: &[u8], connection: ConnectionId) -> bool {
        self.timed.keep(request, connection)
    }

    fn turn_before(&mut self, kind: u8, message: &[u8]) -> bool {
        self.timed.turn_before(kind, message)
    }

    fn next_turn(&mut self) -> Option<(ConnectionId, &[u8])> {
        self.timed.next_turn()
    }

    fn waits(&self) -> bool {
        self.timed.waits()
    }
}
