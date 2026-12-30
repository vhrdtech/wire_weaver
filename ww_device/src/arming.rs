//! The device's side of `ww_arming::Arming` (SRV-122): a program arms a level of the API, pings, and the device writes
//! the level's safe values when the pings stop.
//!
//! Each level has one program at most and a deadline of its own. The id a program drew may arm several levels: it pings
//! each of them.
//!
//! ```ignore
//! static ARMS: Arms<{ api_impl::PLACES }> = Arms::new(&api_impl::ARMING);
//!
//! let mut server = ww_device::Server::new(..).with_arming(&ARMS);
//! // in the backend: fn levels(&mut self) -> Option<&mut dyn Levels> { Some(&mut self.server) }
//! // in the server:  fn lifecycle_gate(&self) -> &Gate { ARMS.gate() }
//! //                 fn arming(&self) -> &Arms<{ api_impl::PLACES }> { &ARMS }   (only with the property `state`)
//! server.on_device_start(start, &mut backend).await;
//! ```
//!
//! # When an arming ends
//!
//! At its deadline, once the server read what had arrived by then: a ping that waits in the receive queue counts. A
//! host that never stops sending puts the end off by [LATE_MESSAGES_MAX] messages or [LATE_MAX], whichever comes
//! first. An end is final: a ping after it is answered with [NotArmed] and how the arming ended.
//!
//! Then, in this order:
//!
//! 1. what still waits for the level is dropped, on every server of the device: requests at a shared time or by
//!    priority (each answered with an error), staged values, open sinks;
//! 2. the level's [Lifecycle](wire_weaver::lifecycle::Lifecycle) runs, for its `limit` at most;
//! 3. the declared safe values are written, each through the property's own handler. The ones that fail are counted.
//!
//! Until this is over the level refuses every write and call that changes something, and a reset of the device.
//!
//! # Conditions
//!
//! - **Every write to a medium ends in time.** A host that no longer reads can hold up a server in the middle of a
//!   write. Either the transport gives such a write up, or `with_send_limit` does (feature `send-limit`). That limit
//!   adds to the time a safe state takes.
//! - **Every handler returns in time.** None is interrupted.
//! - **All servers with one table run at one priority on one core.** While a safe value is written the
//!   [gate](Arms::gate) is open for this write, and a server that preempts it there passes too.
//! - **The server a level was armed or pinged on last ends the arming.** It has to be waited on for as long as the
//!   device runs. The levels of a dropped server go to the others, which see it the next time they are waited on.

use core::cell::RefCell;

use embassy_sync::blocking_mutex::CriticalSectionMutex;
use wire_weaver::ConnectionId;
use wire_weaver::lifecycle::{
    ArmTable, Event, Gate, HoldRule, Instant, Level, Levels, PLACES_MAX, Place, SAFE_PATH_LEN_MAX,
    Step,
};
use wire_weaver::prelude::derive_shrink_wrap;
use wire_weaver::shrink_wrap::{
    ArrayString, DeserializeShrinkWrap, Error as ShrinkWrapError, UNib32,
};
use wire_weaver::ww_version::Version;
use ww_arming::{
    ArmId, ArmState, End, EndRecord, Ended, Granted, NAME_LEN_MAX, NotArmed, Steps, Take,
};
use ww_client_server::builder::{PlainKind, write_request};
use ww_client_server::terms::{
    HOLD_TIME_MIN, HOLDER_NAME_LEN_MAX, HoldRefusal, ItemCount, Millis, WithoutHost, holder_name,
    ser_answer,
};
use ww_client_server::util::{Reply, read_reply, ser_err_event};
use ww_client_server::{ErrorKind, PathKind, Request, RequestKind, ResourceIndex, err_seq};

use crate::fmt::{error, warn};
use crate::link::earliest;
use crate::timed::{
    ForgetIf, Next, OwnGate, OwnWrite, TimedRequests, Unanswered, after, ago, sealed,
};

mod shown;

use shown::Last;
pub use shown::{ArmedLevel, LastEnd};

/// Servers one table can have.
pub const SERVERS_MAX: usize = 4;

/// Messages a server reads past a deadline, before it ends the arming with more of them waiting.
pub const LATE_MESSAGES_MAX: u8 = 64;

/// How long a server reads such messages, from when it saw the deadline pass.
pub const LATE_MAX: Millis<u32> = Millis::new(100);

/// The resource ids of the trait's methods.
const ARM: u32 = 0;
const PING: u32 = 1;
const DISARM: u32 = 2;

/// The number of no server: any one ends the arming.
const ANY_SERVER: u8 = u8::MAX;

/// What a level on its way to its safe values refuses a program with.
const SAFE_STATE: &str = "the way to its safe state";

/// The seq of the engine's own writes: any but 0, so that they are answered.
const OWN_SEQ: u32 = 1;

const _: () = assert!(
    NAME_LEN_MAX == HOLDER_NAME_LEN_MAX,
    "a cut name has to fit a slot"
);

/// The arguments of `arm`, with the bytes of the generated client's.
#[derive_shrink_wrap]
struct ArmArgs<'i> {
    id: ArmId,
    take: Take<'i>,
}

/// The argument of `ping`.
#[derive_shrink_wrap(borrowed)]
struct PingArgs {
    id: ArmId,
}

/// The arguments of `disarm`.
#[derive_shrink_wrap(borrowed)]
struct DisarmArgs {
    id: ArmId,
    how: End,
}

/// The armed levels of a device with `PLACES` places (`PLACES` of its generated server), a `static` of the firmware.
pub struct Arms<const PLACES: usize> {
    gate: Gate,
    of_api: &'static ArmTable,
    table: CriticalSectionMutex<RefCell<Table<PLACES>>>,
}

struct Table<const PLACES: usize> {
    slots: [Slot; PLACES],
    /// Places whose waiting requests each server still has to drop
    drop: [u32; SERVERS_MAX],
    /// The numbers of servers in use, a bit each
    servers: u32,
    /// Counts the ends, for a write that is under way when another end begins
    ends: u32,
    /// The device is going down: the levels stay closed after their safe values
    closed: bool,
    /// Places whose state changed since the last [Arms::take_changed]
    changed: u32,
    /// The latest time a server gave: the property `state` is read without a clock
    now: Instant,
    /// Counts what [Arms::armed] and [Arms::last_end] show
    changes: u32,
    last: Last,
    /// What the whole device acts for, in the places with [Ended::GoingDown] and [Ended::Start]
    device: Option<Event>,
}

/// One place: its arming, or how the last one ended.
struct Slot {
    id: ArmId,
    /// The last sign of life, or when the arming ended
    at: Instant,
    /// When the program took the level, or when its arming ended
    since: Instant,
    /// When the way to the safe values goes on. While armed: when a server first saw that the time is over
    wake: Instant,
    time: Millis<u32>,
    /// The time a person chose, 0 without one
    time_chosen: Millis<u32>,
    /// [Table::ends] when it ended
    end: u32,
    by: ArrayString<NAME_LEN_MAX>,
    phase: Phase,
    ending: Ending,
    /// The connection of the last sign of life
    connection: ConnectionId,
    /// The server that ends the arming and writes the safe values
    server: u8,
    /// Messages that were read since its deadline
    late: u8,
    /// What comes next on the way to the safe values
    next: Way,
    /// A person chose that the level keeps its outputs without a program
    keeps_going: bool,
}

/// How an arming ended, and what came of it.
#[derive(Clone, Copy)]
struct Ending {
    why: Ended,
    steps: Steps,
    /// The outputs stayed as they were
    kept: bool,
    /// Safe values that were not written
    failed: u8,
}

impl Ending {
    const fn new(why: Ended, kept: bool) -> Self {
        Ending {
            why,
            steps: Steps::Fine,
            kept,
            failed: 0,
        }
    }

    fn record(&self, done: bool) -> EndRecord {
        EndRecord {
            why: self.why,
            done,
            kept: self.kept,
            steps: self.steps,
            failed: ItemCount::new(UNib32(self.failed.into())),
        }
    }
}

/// Where and when something came from.
#[derive(Clone, Copy)]
struct Origin {
    now: Instant,
    server: u8,
    connection: ConnectionId,
}

impl Origin {
    /// The server itself, or a connection that is gone.
    const fn server(now: Instant, server: u8) -> Self {
        Origin {
            now,
            server,
            connection: ConnectionId::LOCAL,
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Phase {
    /// Never armed
    Free,
    Armed,
    /// On its way to the safe values
    Acting,
    Ended,
}

/// The way to the safe values.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Way {
    /// The first step of the level's driver
    First,
    /// One more step
    Again,
    /// The declared value with this index
    Value(u8),
}

/// A call of the trait, and the level it is for.
struct Call<'r> {
    place: Place,
    rule: &'static HoldRule,
    method: u32,
    args: &'r [u8],
}

/// Where a request for the trait goes.
enum Asked<'r> {
    Now(Call<'r>),
    /// At a shared time: it would outlive its program in the device's queue
    #[cfg(feature = "timed")]
    Later,
    /// The element has no place
    NoPlace,
}

/// What a call is answered with.
enum Answer {
    Granted(Granted),
    Done(Result<(), NotArmed>),
    /// By the program in the slot
    InUse,
    Refused(HoldRefusal<'static>),
}

const ACTING: Answer = Answer::Refused(HoldRefusal::InUse { by: SAFE_STATE });

impl Slot {
    const FREE: Self = Slot {
        id: ArmId::from_random(0),
        at: Instant::from_micros(0),
        since: Instant::from_micros(0),
        wake: Instant::from_micros(0),
        time: Millis::new(0),
        time_chosen: Millis::new(0),
        end: 0,
        by: ArrayString::new(),
        phase: Phase::Free,
        ending: Ending::new(Ended::Closed, false),
        connection: ConnectionId::LOCAL,
        server: 0,
        late: 0,
        next: Way::First,
        keeps_going: false,
    };

    fn is_of(&self, server: u8) -> bool {
        self.server == server || self.server == ANY_SERVER
    }

    /// When the server has something to do here.
    fn wake_for(&self, server: u8) -> Option<Instant> {
        match self.phase {
            _ if !self.is_of(server) => None,
            Phase::Armed => Some(after(self.at, self.time)),
            Phase::Acting => Some(self.wake),
            Phase::Free | Phase::Ended => None,
        }
    }

    fn is_alive(&mut self, from: Origin) {
        self.at = from.now;
        self.server = from.server;
        self.connection = from.connection;
        self.late = 0;
    }

    fn record(&self) -> EndRecord {
        self.ending.record(self.phase == Phase::Ended)
    }

    /// Whether the outputs stay on when the program is gone.
    fn keeps(&self, rule: &HoldRule) -> bool {
        rule.keep_going && self.keeps_going
    }

    /// Why the program `id` doesn't have the level.
    fn refusal(&self, id: ArmId) -> NotArmed {
        match self.phase {
            Phase::Acting | Phase::Ended if self.id == id => NotArmed::Ended(self.record()),
            _ => NotArmed::UnknownId,
        }
    }
}

const fn bit(number: usize) -> u32 {
    1 << (number % u32::BITS as usize)
}

impl<const PLACES: usize> Table<PLACES> {
    /// The place whose way to the safe values goes on at `now`, by `server`, which has it from now on.
    fn current(&mut self, server: u8, now: Instant) -> Option<usize> {
        let mut slots = self.slots.iter_mut().enumerate();
        let (number, slot) = slots.find(|(_, slot)| {
            slot.phase == Phase::Acting && slot.is_of(server) && slot.wake <= now
        })?;
        slot.server = server;
        Some(number)
    }

    fn event_of(&self, slot: &Slot) -> Event {
        match (slot.ending.why, self.device) {
            (Ended::GoingDown | Ended::Start, Some(event)) => event,
            (Ended::Closed, _) => Event::Closed,
            _ => Event::Lost,
        }
    }

    /// Notes something about the end a place acts for.
    fn note(&mut self, number: usize, note: impl Fn(&mut Ending)) {
        if let Some(slot) = self.slots.get_mut(number) {
            note(&mut slot.ending);
        }
        if self.last.is_of(number) {
            note(&mut self.last.ending);
        }
    }
}

impl<const PLACES: usize> Arms<PLACES> {
    /// Nothing armed. `of_api` is `ARMING` of the generated server.
    ///
    /// # Panics
    ///
    /// At build time in a `static`: when the API has another version of `ww_arming` than this crate, one that doesn't
    /// fit it.
    pub const fn new(of_api: &'static ArmTable) -> Self {
        const {
            assert!(PLACES <= PLACES_MAX, "a gate has a bit for each place");
        }
        assert!(
            is_compatible(&of_api.version, &ww_arming::ARMING_FULL_GID.version),
            "the API and ww_device have versions of ww_arming that don't fit together"
        );
        Arms {
            gate: Gate::new(),
            of_api,
            table: CriticalSectionMutex::new(RefCell::new(Table {
                slots: [const { Slot::FREE }; PLACES],
                drop: [0; SERVERS_MAX],
                servers: 0,
                ends: 0,
                closed: false,
                changed: 0,
                now: Instant::from_micros(0),
                changes: 0,
                last: Last::NONE,
                device: None,
            })),
        }
    }

    /// What the generated server asks before it runs a handler.
    pub const fn gate(&self) -> &Gate {
        &self.gate
    }

    /// What `place` does when its program is gone, a person's choice, at once for an arming too. It counts only where
    /// the author wrote `keep_going`.
    pub fn set_without_host(&self, place: Place, without_host: WithoutHost) {
        self.lock(|table| {
            if let Some(slot) = table.slots.get_mut(place.number()) {
                slot.keeps_going = matches!(without_host, WithoutHost::KeepGoing);
            }
        });
    }

    /// The time `place` gives a program that asks for none, a person's choice, `None` for the author's. It is cut to
    /// the author's longest one.
    pub fn set_time(&self, place: Place, time: Option<Millis<u32>>) {
        self.lock(|table| {
            if let Some(slot) = table.slots.get_mut(place.number()) {
                slot.time_chosen = time.unwrap_or(Millis::new(0));
            }
        });
    }

    /// Who has `place`, and how its last arming ended: the property `state`. An element without a place is free.
    ///
    /// Its ages count to the latest time a server looked at its clock, which is before each request it handles.
    pub fn state(&self, place: impl Into<Option<Place>>) -> ArmState {
        let place = place.into();
        self.lock(|table| {
            let Some(slot) = place.and_then(|place| table.slots.get(place.number())) else {
                return ArmState::Free;
            };
            let on_wire = |time: Millis<u32>| Millis::new(UNib32(time.get()));
            let (by, ago) = (slot.by, on_wire(ago(slot.since, table.now)));
            match slot.phase {
                Phase::Free => ArmState::Free,
                Phase::Armed => ArmState::Armed {
                    by,
                    time: on_wire(slot.time),
                    ago,
                },
                Phase::Acting | Phase::Ended => ArmState::Ended {
                    by,
                    ago,
                    end: slot.record(),
                },
            }
        })
    }

    /// The places whose [state](Self::state) changed since the last call, a bit each by its number. The generated
    /// `poll_properties` takes them, so one server struct of the device can observe `state`.
    pub fn take_changed(&self) -> u32 {
        self.lock(|table| core::mem::take(&mut table.changed))
    }

    fn lock<R>(&self, f: impl FnOnce(&mut Table<PLACES>) -> R) -> R {
        self.table.lock(|table| f(&mut table.borrow_mut()))
    }

    /// The level of a place.
    fn level_of(&self, number: usize) -> Option<&'static Level> {
        self.of_api.levels.iter().find(|level| {
            let element = number.checked_sub(level.first.number());
            element.is_some_and(|element| element < level.elements.get().into())
        })
    }

    /// Tells the gate what is armed and what acts. A place counts as held until its safe values are written: a request
    /// that would reset the device waits for them.
    fn mark(&self, table: &mut Table<PLACES>, number: usize) {
        table.changed |= bit(number);
        table.changes = table.changes.wrapping_add(1);
        let (mut held, mut acting) = (0, 0);
        for (number, slot) in table.slots.iter().enumerate() {
            match slot.phase {
                Phase::Acting => acting |= bit(number),
                Phase::Armed => held |= bit(number),
                Phase::Free | Phase::Ended => {}
            }
        }
        held |= acting;
        self.gate
            .set_places(held, if table.closed { u32::MAX } else { acting });
    }

    /// Ends the arming of a place, on `server`.
    #[inline(never)]
    fn end(&self, table: &mut Table<PLACES>, number: usize, why: Ended, from: Origin) {
        table.ends = table.ends.wrapping_add(1);
        let Some(slot) = table.slots.get_mut(number) else {
            return;
        };
        let kept = match why {
            Ended::Left => true,
            Ended::TimeOver | Ended::Lost => {
                let rule = self.level_of(number).and_then(|level| level.hold.as_ref());
                rule.is_some_and(|rule| slot.keeps(rule))
            }
            _ => false,
        };
        slot.ending = Ending::new(why, kept);
        slot.at = from.now;
        slot.since = from.now;
        slot.wake = from.now;
        slot.server = from.server;
        slot.next = Way::First;
        slot.end = table.ends;
        table.last.ended(number, slot);
        if kept {
            slot.phase = Phase::Ended;
        } else {
            slot.phase = Phase::Acting;
            for drop in &mut table.drop {
                *drop |= bit(number);
            }
        }
        self.mark(table, number);
    }

    /// `arm`: takes the place for a program, or changes the terms of its arming.
    fn arm(&self, call: &Call<'_>, args: &ArmArgs<'_>, from: Origin) -> Answer {
        let (number, rule, take) = (call.place.number(), call.rule, &args.take);
        self.lock(|table| {
            let closed = table.closed;
            let Some(slot) = table.slots.get_mut(number) else {
                return Answer::Refused(HoldRefusal::NotSupported);
            };
            if closed || slot.phase == Phase::Acting {
                return ACTING;
            }
            if slot.phase == Phase::Armed && slot.id != args.id {
                return Answer::InUse;
            }
            let chosen = Some(slot.time_chosen).filter(|time| time.get() != 0);
            let asked = take.time.map(|time| Millis::new(time.get().0));
            let time = asked.or(chosen).unwrap_or(rule.time);
            slot.time = time.min(rule.time_max).max(HOLD_TIME_MIN);
            slot.id = args.id;
            slot.by = ArrayString::try_from(holder_name(take.who)).unwrap_or_default();
            if slot.phase != Phase::Armed {
                slot.phase = Phase::Armed;
                slot.since = from.now;
            }
            slot.is_alive(from);
            let granted = Granted {
                time: Millis::new(UNib32(slot.time.get())),
                keeps_going: slot.keeps(rule),
            };
            self.mark(table, number);
            Answer::Granted(granted)
        })
    }

    /// `ping`: a sign of life of the program that has the place.
    fn ping(&self, call: &Call<'_>, id: ArmId, from: Origin) -> Answer {
        self.lock(|table| {
            Answer::Done(match table.slots.get_mut(call.place.number()) {
                Some(slot) if slot.phase == Phase::Armed && slot.id == id => {
                    slot.is_alive(from);
                    Ok(())
                }
                Some(slot) => Err(slot.refusal(id)),
                None => Err(NotArmed::UnknownId),
            })
        })
    }

    /// `disarm`: ends the arming of a program.
    fn disarm(&self, call: &Call<'_>, id: ArmId, how: End, from: Origin) -> Answer {
        let (number, rule) = (call.place.number(), call.rule);
        let why = match how {
            End::Closed => Ended::Closed,
            End::Lost => Ended::Lost,
            End::Leave => Ended::Left,
            End::Stopped => Ended::Stopped,
            End::Unknown(_) => return Answer::Refused(HoldRefusal::NotSupported),
        };
        self.lock(|table| {
            let Some(slot) = table.slots.get(number) else {
                return Answer::Done(Err(NotArmed::UnknownId));
            };
            if slot.phase != Phase::Armed || slot.id != id {
                // sent again after a lost answer
                let is_repeated =
                    slot.phase != Phase::Free && slot.id == id && slot.ending.why == why;
                return Answer::Done(match slot.phase {
                    Phase::Acting | Phase::Ended if is_repeated => Ok(()),
                    _ => Err(slot.refusal(id)),
                });
            }
            let may_leave = !rule.required || slot.keeps(rule);
            if why == Ended::Left && !may_leave {
                return Answer::Refused(HoldRefusal::LeaveNotAllowed);
            }
            self.end(table, number, why, from);
            Answer::Done(Ok(()))
        })
    }

    /// What a request asks of the trait, `None` for any other one.
    fn asked<'r>(&self, request: &Request<'r>) -> Option<Asked<'r>> {
        let (ids, len) = ids_of(&request.path_kind)?;
        let [level @ .., UNib32(item), UNib32(method)] = ids.get(..len)? else {
            return None;
        };
        if !matches!(*method, ARM | PING | DISARM) {
            return None;
        }
        let mut levels = self.of_api.levels.iter().zip(self.of_api.items);
        let (level, element) = levels.find_map(|(at, arming)| {
            let is_arming = *arming == Some(*item);
            Some((at, at.element_at(level).filter(|_| is_arming)?))
        })?;
        let args = match &request.kind {
            RequestKind::Call { args } => args.as_slice(),
            #[cfg(feature = "timed")]
            RequestKind::At { .. } => return Some(Asked::Later),
            // the dispatcher says that a method doesn't take it
            _ => return None,
        };
        let (Some(place), Some(rule)) = (level.place(element), &level.hold) else {
            return Some(Asked::NoPlace);
        };
        Some(Asked::Now(Call {
            place,
            rule,
            method: *method,
            args,
        }))
    }

    /// Answers a call of the trait, `None` for any other request. Without the levels of the backend nothing can write
    /// a safe value: `has_levels` is false and nothing is armed.
    fn arrived<'s>(
        &self,
        request: &[u8],
        from: Origin,
        has_levels: bool,
        scratch: &'s mut [u8],
    ) -> Option<&'s [u8]> {
        self.lock(|table| table.now = from.now);
        // the dispatcher answers what doesn't decode
        let request = Request::from_ww_bytes(request).ok()?;
        let seq = request.seq.0;
        let answered = match self.asked(&request)? {
            _ if !has_levels => ser_err_event_of(scratch, seq, HoldRefusal::NotSupported),
            #[cfg(feature = "timed")]
            Asked::Later => ser_refusal(scratch, seq, ww_client_server::dispatch::arming_refusal()),
            Asked::NoPlace => ser_err_event_of(scratch, seq, HoldRefusal::NotSupported),
            Asked::Now(call) => match self.run(&call, from) {
                Ok(answer) => self.ser(&answer, call.place, seq, scratch),
                Err(_) => ser_refusal(scratch, seq, bad_arguments()),
            },
        };
        // without room for an answer the host runs into its timeout
        Some(answered.unwrap_or_else(|e| {
            error!("no answer to an arming call: {:?}", e);
            &[]
        }))
    }

    fn run(&self, call: &Call<'_>, from: Origin) -> Result<Answer, ShrinkWrapError> {
        Ok(match call.method {
            ARM => self.arm(call, &ArmArgs::from_ww_bytes(call.args)?, from),
            PING => self.ping(call, PingArgs::from_ww_bytes(call.args)?.id, from),
            _ => {
                let DisarmArgs { id, how } = DisarmArgs::from_ww_bytes(call.args)?;
                self.disarm(call, id, how, from)
            }
        })
    }

    fn ser<'s>(
        &self,
        answer: &Answer,
        place: Place,
        seq: u32,
        scratch: &'s mut [u8],
    ) -> Result<&'s [u8], ShrinkWrapError> {
        match answer {
            Answer::Granted(granted) => ser_answer(scratch, seq, granted),
            Answer::Done(done) => ser_answer(scratch, seq, done),
            Answer::InUse => {
                let by = self.lock(|table| table.slots.get(place.number()).map(|slot| slot.by));
                let by = by.unwrap_or_default();
                ser_err_event_of(scratch, seq, HoldRefusal::InUse { by: by.as_str() })
            }
            Answer::Refused(refusal) => ser_err_event_of(scratch, seq, *refusal),
        }
    }

    /// Takes a ping or the end of an arming out of a message, after the link it came on went down.
    ///
    /// The requests its program sent before are not run any more, so its end counts as a loss, and nothing is armed
    /// for a program that gets no answer.
    fn sign(&self, message: &[u8], from: Origin) {
        let Ok(request) = Request::from_ww_bytes(message) else {
            return;
        };
        if let Some(Asked::Now(call)) = self.asked(&request) {
            let answer = match call.method {
                PING => self.run(&call, from),
                DISARM => DisarmArgs::from_ww_bytes(call.args).map(|args| {
                    let how = match args.how {
                        End::Stopped => End::Stopped,
                        _ => End::Lost,
                    };
                    self.disarm(&call, args.id, how, from)
                }),
                _ => return,
            };
            if answer.is_err() {
                warn!("the arguments of an arming call can't be read");
            }
        }
    }

    fn expire(&self, now: Instant, server: u8, received: bool) {
        self.lock(|table| {
            table.now = now;
            for number in 0..PLACES {
                let Some(slot) = table.slots.get_mut(number) else {
                    return;
                };
                let deadline = match slot.phase {
                    Phase::Armed if slot.is_of(server) => after(slot.at, slot.time),
                    _ => continue,
                };
                if deadline > now {
                    continue;
                }
                // the time counts from here: a server that was away for long still reads what came meanwhile
                if slot.late == 0 {
                    slot.wake = now;
                }
                let may_wait = slot.late < LATE_MESSAGES_MAX && now < after(slot.wake, LATE_MAX);
                if received && may_wait {
                    slot.late += 1;
                    continue;
                }
                warn!("no ping of a program: its arming ends");
                self.end(table, number, Ended::TimeOver, Origin::server(now, server));
            }
        });
    }

    /// Brings every place to its values for `event`, on `server`, in place of anything under way.
    fn begin(&self, event: Event, from: Origin) {
        self.lock(|table| {
            table.closed = matches!(event, Event::GoingDown(_));
            table.device = Some(event);
            let why = match event {
                Event::Start(_) => Ended::Start,
                _ => Ended::GoingDown,
            };
            for number in 0..PLACES {
                if let Some(slot) = table.slots.get_mut(number)
                    && slot.phase != Phase::Armed
                {
                    slot.by = ArrayString::new();
                }
                self.end(table, number, why, from);
            }
            table.last.is_of_device();
        });
    }

    /// Goes on with the ways to the safe values until one has a value to write: its request is at the start of
    /// `scratch`.
    fn act(
        &self,
        now: Instant,
        server: u8,
        levels: &mut dyn Levels,
        scratch: &mut [u8],
    ) -> Option<OwnWrite> {
        loop {
            let (number, next, end, ended_at, event) = self.lock(|table| {
                let number = table.current(server, now)?;
                let slot = table.slots.get(number)?;
                let event = table.event_of(slot);
                Some((number, slot.next, slot.end, slot.at, event))
            })?;
            let place = Place::new(number as u8)?;
            let index = match next {
                Way::Value(index) => index,
                Way::First | Way::Again => {
                    let limit = self.level_of(number).and_then(|level| level.limit);
                    let until = after(ended_at, limit.unwrap_or(Millis::new(0)));
                    if next == Way::First {
                        levels.forget(place);
                    }
                    let step = if next == Way::Again && now >= until {
                        warn!(
                            "the steps of a level took too long, its safe values are written now"
                        );
                        self.lock(|table| table.note(number, |end| end.steps = Steps::Late));
                        Step::Done
                    } else {
                        levels.step(place, event, now)
                    };
                    self.stepped(number, step, event, (now, until));
                    continue;
                }
            };
            // values that never come to a last one stop here
            let written = if index == u8::MAX {
                Ok(None)
            } else {
                declared_value(place, event, index, levels, scratch)
            };
            match written {
                Ok(Some(len)) => {
                    return Some(OwnWrite {
                        place,
                        ends: end,
                        len,
                    });
                }
                Ok(None) => self.done(number),
                Err(e) => {
                    error!("a safe value can't be written: {:?}", e);
                    self.wrote(number, end, true);
                }
            }
        }
    }

    /// A step of a place ran: the next one comes after the time it asked for, `until` at the latest, or the values.
    fn stepped(&self, number: usize, step: Step, event: Event, (now, until): (Instant, Instant)) {
        self.lock(|table| {
            if step == Step::Failed {
                warn!("a step of a level failed, its safe values are written now");
                table.note(number, |end| end.steps = Steps::Failed);
            }
            let Some(slot) = table.slots.get_mut(number) else {
                return;
            };
            slot.next = match step {
                // a start is short: it takes no steps
                Step::Again(time) if !matches!(event, Event::Start(_)) => {
                    slot.wake = after(now, Millis::new(time.get().into())).min(until);
                    Way::Again
                }
                Step::Again(_) | Step::Failed | Step::Done => Way::Value(0),
            };
        });
    }

    /// A value was written, or not, after the end `end` of a place.
    fn wrote(&self, number: usize, end: u32, failed: bool) {
        self.lock(|table| {
            let slot = table.slots.get_mut(number);
            // unless another end came since
            if let Some(slot) = slot.filter(|slot| slot.end == end)
                && let Way::Value(index) = slot.next
            {
                slot.next = Way::Value(index.saturating_add(1));
                if failed {
                    table.note(number, |end| end.failed = end.failed.saturating_add(1));
                }
            }
        });
    }

    /// The safe values of a place are written. What began to wait meanwhile is dropped as what waited before.
    fn done(&self, number: usize) {
        self.lock(|table| {
            if let Some(slot) = table.slots.get_mut(number) {
                slot.phase = Phase::Ended;
            }
            for drop in &mut table.drop {
                *drop |= bit(number);
            }
            self.mark(table, number);
        });
    }

    fn wake(&self, server: u8, acting_only: bool) -> Option<Instant> {
        self.lock(|table| {
            let slots = table.slots.iter();
            slots
                .filter(|slot| !acting_only || slot.phase == Phase::Acting)
                .fold(None, |wake, slot| earliest(wake, slot.wake_for(server)))
        })
    }

    /// Gives a server a number.
    fn join(&self) -> Option<u8> {
        self.lock(|table| {
            let number = table.servers.trailing_ones() as usize;
            *table.drop.get_mut(number)? = 0;
            table.servers |= bit(number);
            Some(number as u8)
        })
    }

    /// The server is gone: the others end what was armed on it.
    fn leave(&self, server: u8) {
        self.lock(|table| {
            table.servers &= !bit(server.into());
            for slot in table.slots.iter_mut().filter(|slot| slot.server == server) {
                slot.server = ANY_SERVER;
            }
        });
    }
}

/// The rule of semantic versions.
const fn is_compatible(api: &Version<'_>, own: &Version<'_>) -> bool {
    api.major.0 == own.major.0 && (own.major.0 != 0 || api.minor.0 == own.minor.0)
}

/// The error of a call whose arguments don't decode, as the dispatcher's.
fn bad_arguments() -> ww_client_server::Error<'static> {
    ww_client_server::Error::new(err_seq::method::ARGS, ErrorKind::ArgsDesFailed)
}

fn ser_err_event_of<'s>(
    scratch: &'s mut [u8],
    seq: u32,
    refusal: HoldRefusal<'_>,
) -> Result<&'s [u8], ShrinkWrapError> {
    ser_refusal(scratch, seq, refusal.error())
}

fn ser_refusal<'s>(
    scratch: &'s mut [u8],
    seq: u32,
    error: ww_client_server::Error<'_>,
) -> Result<&'s [u8], ShrinkWrapError> {
    if seq == 0 {
        return Ok(&[]);
    }
    ser_err_event(scratch, seq, error)
}

/// A path from the root, `None` when it is longer than any of the trait or through a global trait id.
fn ids_of(path: &PathKind<'_>) -> Option<([UNib32; PATH_LEN_MAX], usize)> {
    let PathKind::Absolute { path } = path else {
        return None;
    };
    let mut ids = [UNib32(0); PATH_LEN_MAX];
    let mut len = 0;
    for id in path.iter() {
        *ids.get_mut(len)? = id.ok()?.get();
        len += 1;
    }
    Some((ids, len))
}

/// Ids of the longest path the engine compares: a method of the trait, two ids past a level.
const PATH_LEN_MAX: usize = SAFE_PATH_LEN_MAX + 2;

/// Whether a request that waits would change something at the places in `gone`, or over one of them.
fn changes(request: &[u8], gone: u32, levels: &'static [Level]) -> bool {
    let Ok(request) = Request::from_ww_bytes(request) else {
        return false;
    };
    let path = ids_of(&request.path_kind);
    let only_reads = request.at_once().is_ok_and(|request| {
        matches!(
            request.kind,
            RequestKind::Read | RequestKind::Observe { .. } | RequestKind::Introspect
        )
    });
    if only_reads {
        return false;
    }
    // a path the table doesn't know may lead to any level
    let Some((ids, len)) = path else {
        return true;
    };
    let ids = ids.get(..len).unwrap_or_default();
    levels.iter().any(|level| {
        (0..level.elements.get()).any(|element| {
            let number = level.first.number() + usize::from(element);
            let mut both = level.path.iter().zip(ids);
            gone & bit(number) != 0 && both.all(|(own, id)| own.unwrap_or(element.into()) == id.0)
        })
    })
}

/// Writes the request of a declared value into the front of `scratch`, `None` past the last.
fn declared_value(
    place: Place,
    event: Event,
    index: u8,
    levels: &mut dyn Levels,
    scratch: &mut [u8],
) -> Result<Option<usize>, ShrinkWrapError> {
    let (request, buf) = scratch.split_at_mut(scratch.len() / 2);
    let mut ids = [UNib32(0); SAFE_PATH_LEN_MAX];
    let Some(value) = levels.safe_value(place, event, index.into(), &mut ids, buf)? else {
        return Ok(None);
    };
    let mut path = [const { ResourceIndex::new(UNib32(0)) }; SAFE_PATH_LEN_MAX];
    for (to, id) in path.iter_mut().zip(value.path) {
        *to = ResourceIndex::new(*id);
    }
    let path = path.get(..value.path.len()).unwrap_or_default();
    let kind = PlainKind::Write(value.value);
    let urgent = wire_weaver::Priority::URGENT;
    Ok(Some(
        write_request(request, OWN_SEQ, urgent, path, kind)?.len(),
    ))
}

/// A server's requests at a shared time or by priority `Q`, with the armed levels beside them, see `with_arming`.
pub struct WithArms<Q, const PLACES: usize> {
    timed: Q,
    arms: &'static Arms<PLACES>,
    /// This server's number
    server: u8,
}

impl<Q: TimedRequests, const PLACES: usize> WithArms<Q, PLACES> {
    /// `arms` in front of `timed`, [NoTimed](crate::timed::NoTimed) without any.
    ///
    /// # Panics
    ///
    /// When more than [SERVERS_MAX] servers have `arms`.
    pub fn new(arms: &'static Arms<PLACES>, timed: Q) -> Self {
        let server = arms
            .join()
            .expect("a table of armed levels has 4 servers at most");
        WithArms {
            timed,
            arms,
            server,
        }
    }
}

impl<Q, const PLACES: usize> Drop for WithArms<Q, PLACES> {
    fn drop(&mut self) {
        self.arms.leave(self.server);
    }
}

impl<Q, const PLACES: usize> sealed::Sealed for WithArms<Q, PLACES> {}

impl<Q: TimedRequests, const PLACES: usize> TimedRequests for WithArms<Q, PLACES> {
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
        earliest(self.timed.wake(), self.arms.wake(self.server, false))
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

    /// `arm` and `ping` are looked at as they arrive: a sign of life must not wait. A program that is done comes after
    /// the requests it sent before.
    fn turn_before(&mut self, kind: u8, message: &[u8]) -> bool {
        if !self.timed.waits() {
            return self.timed.turn_before(kind, message);
        }
        let is_data = kind == ww_link::Kind::Data0 as u8;
        let request = Request::from_ww_bytes(message).ok().filter(|_| is_data);
        match request.and_then(|request| self.arms.asked(&request)) {
            Some(Asked::Now(call)) if call.method == DISARM => {
                let args = DisarmArgs::from_ww_bytes(call.args);
                args.is_ok_and(|args| matches!(args.how, End::Closed | End::Leave))
            }
            Some(_) => false,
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
        let from = Origin {
            now,
            server: self.server,
            connection,
        };
        self.arms.arrived(request, from, levels.is_some(), scratch)
    }

    fn sign(
        &mut self,
        kind: u8,
        message: &[u8],
        now: Instant,
        _levels: Option<&mut dyn Levels>,
        _scratch: &mut [u8],
    ) {
        if kind == ww_link::Kind::Data0 as u8 {
            self.arms.sign(message, Origin::server(now, self.server));
        }
    }

    fn expire(&mut self, now: Instant, received: bool) {
        self.arms.expire(now, self.server, received);
    }

    fn next_dropped<'s>(
        &mut self,
        bus: &mut ForgetIf<'_>,
        scratch: &'s mut [u8],
    ) -> Option<(Unanswered, &'s [u8])> {
        let server = usize::from(self.server);
        let gone = self
            .arms
            .lock(|table| table.drop.get(server).copied().unwrap_or(0));
        if gone == 0 {
            return None;
        }
        let levels = self.arms.of_api.levels;
        let gone = |request: &[u8]| changes(request, gone, levels);
        let dropped = self.timed.forget_if(&gone).or_else(|| bus(&gone));
        let Some(dropped) = dropped else {
            self.arms.lock(|table| {
                if let Some(drop) = table.drop.get_mut(server) {
                    *drop = 0;
                }
            });
            return None;
        };
        let refusal = HoldRefusal::InUse { by: SAFE_STATE };
        let answer = ser_err_event_of(scratch, dropped.seq, refusal).unwrap_or_else(|e| {
            error!("no answer to a dropped request: {:?}", e);
            &[]
        });
        Some((dropped, answer))
    }

    fn begin(&mut self, event: Event, now: Instant, levels: Option<&mut dyn Levels>) {
        if levels.is_some() {
            self.arms.begin(event, Origin::server(now, self.server));
        }
    }

    fn device_wake(&self) -> Option<Instant> {
        self.arms.wake(self.server, true)
    }

    fn own_write(
        &mut self,
        now: Instant,
        levels: Option<&mut dyn Levels>,
        scratch: &mut [u8],
    ) -> Option<OwnWrite> {
        self.arms.act(now, self.server, levels?, scratch)
    }

    fn written(&mut self, write: OwnWrite, _request: &[u8], reply: &[u8]) {
        // a write with a seq is always answered
        let failed = !matches!(read_reply(reply), Ok((_, Reply::Ran(_))));
        if failed {
            warn!("a safe value was refused");
        }
        self.arms.wrote(write.place.number(), write.ends, failed);
    }

    fn gate(&self) -> OwnGate {
        OwnGate(Some(self.arms.gate()))
    }

    fn holds_on(&self, connection: ConnectionId) -> bool {
        self.arms.lock(|table| {
            table.slots.iter().any(|slot| {
                slot.phase == Phase::Armed
                    && slot.server == self.server
                    && slot.connection == connection
            })
        })
    }
}
