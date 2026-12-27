//! Holds on trait levels (SRV-118) with a small engine: a trial beside [lifecycle](crate::lifecycle), on the same
//! requests.
//!
//! A program takes a level with a token it drew at random, gives signs of life, and the device writes the level's safe
//! values when they stop. Each level has one holder and one deadline of its own; a program with several levels takes
//! and feeds each of them.
//!
//! ```ignore
//! static HOLDS: TinyHolds<{ api_impl::PLACES }> = TinyHolds::new(api_impl::NESTED);
//!
//! let mut server = ww_device::Server::new(..).with_tiny_holds(&HOLDS);
//! // in the backend: fn levels(&mut self) -> Option<&mut dyn Levels> { Some(&mut self.server) }
//! // in the server:  fn lifecycle_gate(&self) -> &Gate { HOLDS.gate() }
//! server.on_device_start(start, &mut backend).await;
//! ```
//!
//! # What it leaves out
//!
//! - The holder's own values and the description of a level: refused, [HoldRefusal::NotSupported].
//! - Which safe write failed: they are counted, [HoldRecord::more].
//! - A level with a declaration inside another one: [TinyHolds::new] doesn't compile.
//! - A server that takes over from a stuck one. The server a hold was taken or fed on last ends it, so every server
//!   with the table has to live as long as the device and to be waited on.
//!
//! # Conditions
//!
//! **Every write to a medium ends in time.** This engine doesn't give up a write to a host that no longer reads: the
//! transport has to, and that limit is added to the time a safe state takes.
//!
//! All servers with the table run at one priority on one core, as with the full engine.

use core::cell::RefCell;
use core::marker::PhantomData;

use embassy_sync::blocking_mutex::CriticalSectionMutex;
use wire_weaver::ConnectionId;
use wire_weaver::lifecycle::{Event, Gate, HoldRule, Instant, Level, Levels, Place, Step};
#[cfg(feature = "tiny-arms")]
use wire_weaver::prelude::{CommonError, Detail};
use wire_weaver::shrink_wrap::{DeserializeShrinkWrap, Error as ShrinkWrapError, UNib32};
#[cfg(feature = "tiny-holds")]
use wire_weaver::shrink_wrap::{RefVec, UVlq32};
use ww_client_server::builder::{PlainKind, write_request};
use ww_client_server::hold::{
    HOLD_TIME_MIN, HoldEnd, HoldEvent, HoldProgress, HoldRefusal, HoldToken, WithoutHost,
};
#[cfg(feature = "tiny-holds")]
use ww_client_server::hold::{HoldGranted, HoldOp, HoldRecord, HoldState, ItemCount, ser_answer};
use ww_client_server::util::{Reply, read_reply, ser_err_event};
use ww_client_server::{PathKind, Request, RequestKind, ResourceIndex};

use crate::fmt::{error, warn};
use crate::link::earliest;
use crate::timed::{ForgetIf, Next, OwnGate, OwnWrite, TimedRequests, Unanswered, sealed};

type Millis<T> = ww_client_server::hold::Millis<T>;

/// Servers one table can have.
pub const SERVERS_MAX: usize = 4;

/// Messages a server takes in past the end of a hold, before it ends the hold with more of them waiting.
pub const LATE_MESSAGES_MAX: u8 = 64;

/// Bytes kept of a holder's name.
pub const WHO_LEN_MAX: usize = 16;

/// How long the step of a level that names no limit may wait.
const STEP_LIMIT: Millis<u32> = Millis::new(1000);

/// What a level that acts refuses a hold with.
const SAFE_STATE: &str = "the way to its safe state";

/// The seq of the engine's own writes: any but 0, so that they are answered.
const OWN_SEQ: u32 = 1;

/// Ids of the longest path of a level or a property with a safe value.
const PATH_LEN_MAX: usize = wire_weaver::lifecycle::SAFE_PATH_LEN_MAX;

/// The holds of a device with `PLACES` places (`PLACES` of its generated server), a `static` of the firmware.
pub struct TinyHolds<const PLACES: usize> {
    gate: Gate,
    table: CriticalSectionMutex<RefCell<Table<PLACES>>>,
}

/// All zeros at first, so that it takes no flash.
struct Table<const PLACES: usize> {
    /// Of the generated server, `None` before the first request for a hold
    levels: Option<&'static [Level]>,
    slots: [Slot; PLACES],
    /// Places whose waiting requests each server still has to drop
    drop: [u32; SERVERS_MAX],
    links: u8,
    /// Counts the actions, for a write that is under way when another one begins
    actions: u32,
    /// The device is going down: the levels stay closed after their action
    closed: bool,
    /// When the request that is served now arrived, and at which server, `None` for one that waited for its time
    #[cfg(feature = "tiny-arms")]
    served: Option<(Instant, u8)>,
    /// Places whose state changed since the last `take_changed`
    #[cfg(feature = "tiny-arms")]
    changed: u32,
    /// What the whole device acts for, in the places with [HoldEvent::GoingDown] and [HoldEvent::Start]
    device: Option<Event>,
}

/// One place: its hold, or the last action of it.
struct Slot {
    token: HoldToken,
    /// The last sign of life, or when the hold ended
    at: Instant,
    /// When the action goes on
    wake: Instant,
    time: Millis<u32>,
    /// The hold time a person chose, 0 without one
    time_chosen: Millis<u32>,
    /// [Table::actions] when its action began
    action: u32,
    who: [u8; WHO_LEN_MAX],
    who_len: u8,
    phase: Phase,
    event: HoldEvent,
    progress: HoldProgress,
    /// The server that ends the hold and runs the action
    link: u8,
    /// Messages that arrived since its time was over
    late: u8,
    /// 0: the step, then the next declared value and one
    next: u8,
    /// Safe values that were not written
    failed: u8,
    /// A person chose that the level keeps its outputs without a host
    keep_going: bool,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Phase {
    /// Never held
    Free = 0,
    Held,
    Acting,
    Ended,
}

/// What a request for a hold is answered with.
enum Answer {
    Granted(Millis<u32>),
    /// [HoldState] of the place
    State,
    NotHeld,
    /// By its holder
    InUse,
    /// Any other refusal
    Refused(HoldRefusal<'static>),
}

const ACTING: Answer = Answer::Refused(HoldRefusal::InUse { by: SAFE_STATE });

impl Slot {
    const FREE: Self = Slot {
        token: HoldToken::from_random(0),
        at: Instant::from_micros(0),
        wake: Instant::from_micros(0),
        time: Millis::new(0),
        time_chosen: Millis::new(0),
        action: 0,
        who: [0; WHO_LEN_MAX],
        who_len: 0,
        phase: Phase::Free,
        event: HoldEvent::Closed,
        progress: HoldProgress::Acting,
        link: 0,
        late: 0,
        next: 0,
        failed: 0,
        keep_going: false,
    };

    #[cfg(feature = "tiny-holds")]
    fn who(&self) -> &str {
        let who = self.who.get(..self.who_len.into()).unwrap_or_default();
        core::str::from_utf8(who).unwrap_or_default()
    }

    fn set_who(&mut self, who: &str) {
        let mut len = who.len().min(WHO_LEN_MAX);
        while !who.is_char_boundary(len) {
            len -= 1;
        }
        self.who[..len].copy_from_slice(&who.as_bytes()[..len]);
        self.who_len = len as u8;
    }

    /// When the server `link` has something to do here.
    fn wake_for(&self, link: u8) -> Option<Instant> {
        match self.phase {
            _ if self.link != link => None,
            Phase::Held => Some(after(self.at, self.time)),
            Phase::Acting => Some(self.wake),
            Phase::Free | Phase::Ended => None,
        }
    }

    fn fed(&mut self, now: Instant, link: u8) {
        self.at = now;
        self.link = link;
        self.late = 0;
    }

    #[cfg(feature = "tiny-holds")]
    fn record(&self, now: Instant) -> HoldRecord<'_> {
        let ago = now.as_micros().saturating_sub(self.at.as_micros()) / 1000;
        HoldRecord {
            event: self.event,
            who: self.who(),
            ago: Millis::new(UVlq32(u32::try_from(ago).unwrap_or(u32::MAX))),
            progress: self.progress,
            failed: RefVec::new(),
            more: ItemCount::new(UNib32(self.failed.into())),
        }
    }
}

#[inline(never)]
fn after(at: Instant, time: Millis<u32>) -> Instant {
    Instant::from_micros(at.as_micros() + u64::from(time.get()) * 1000)
}

const fn bit(number: usize) -> u32 {
    1 << (number % u32::BITS as usize)
}

impl<const PLACES: usize> Table<PLACES> {
    /// The place whose action goes on at `now`, by the server `link`.
    fn current(&self, link: u8, now: Instant) -> Option<usize> {
        self.slots
            .iter()
            .position(|slot| slot.phase == Phase::Acting && slot.link == link && slot.wake <= now)
    }

    fn event_of(&self, slot: &Slot) -> Event {
        match (slot.event, self.device) {
            (HoldEvent::GoingDown | HoldEvent::Start, Some(event)) => event,
            (HoldEvent::Closed, _) => Event::Closed,
            _ => Event::Lost,
        }
    }
}

impl<const PLACES: usize> TinyHolds<PLACES> {
    /// Nothing held. `nested` is `NESTED` of the generated server.
    ///
    /// # Panics
    ///
    /// At build time in a `static`: when a declared level is inside another one.
    pub const fn new(nested: bool) -> Self {
        assert!(!nested, "a level with a declaration is inside another one");
        const {
            assert!(
                PLACES <= wire_weaver::lifecycle::PLACES_MAX,
                "a gate has a bit for each place"
            )
        };
        TinyHolds {
            gate: Gate::new(),
            table: CriticalSectionMutex::new(RefCell::new(Table {
                levels: None,
                slots: [const { Slot::FREE }; PLACES],
                drop: [0; SERVERS_MAX],
                links: 0,
                actions: 0,
                closed: false,
                #[cfg(feature = "tiny-arms")]
                served: None,
                #[cfg(feature = "tiny-arms")]
                changed: 0,
                device: None,
            })),
        }
    }

    /// What the generated server asks before it runs a handler.
    pub const fn gate(&self) -> &Gate {
        &self.gate
    }

    /// What `place` does when its holder is lost, a person's choice. It counts only where the author wrote
    /// `keep_going`.
    pub fn set_without_host(&self, place: Place, without_host: WithoutHost) {
        self.lock(|table| {
            if let Some(slot) = table.slots.get_mut(place.number()) {
                slot.keep_going = matches!(without_host, WithoutHost::KeepGoing);
            }
        });
    }

    /// The hold time `place` gives a program that asks for none, a person's choice, `None` for the author's.
    pub fn set_time(&self, place: Place, time: Option<Millis<u32>>) {
        self.lock(|table| {
            if let Some(slot) = table.slots.get_mut(place.number()) {
                slot.time_chosen = time.unwrap_or(Millis::new(0));
            }
        });
    }

    fn lock<R>(&self, f: impl FnOnce(&mut Table<PLACES>) -> R) -> R {
        self.table.lock(|table| f(&mut table.borrow_mut()))
    }

    /// Tells the gate what is held and what acts. A place is held until its action is over: a request that would reset
    /// the device waits for the safe state.
    #[cfg_attr(
        not(feature = "tiny-arms"),
        expect(unused_variables, reason = "of the shown state")
    )]
    fn mark(&self, table: &mut Table<PLACES>, number: usize) {
        #[cfg(feature = "tiny-arms")]
        {
            table.changed |= bit(number);
        }
        let (mut held, mut acting) = (0, 0);
        for (number, slot) in table.slots.iter().enumerate() {
            if slot.phase == Phase::Acting {
                acting |= bit(number);
            } else if slot.phase == Phase::Held {
                held |= bit(number);
            }
        }
        held |= acting;
        self.gate
            .set_places(held, if table.closed { u32::MAX } else { acting });
    }

    /// Ends the hold of a place for `event`, on the server `link`.
    #[inline(never)]
    fn end(
        &self,
        table: &mut Table<PLACES>,
        number: usize,
        event: HoldEvent,
        now: Instant,
        link: u8,
    ) {
        table.actions = table.actions.wrapping_add(1);
        let Some(slot) = table.slots.get_mut(number) else {
            return;
        };
        slot.event = event;
        slot.at = now;
        slot.wake = now;
        slot.link = link;
        slot.next = 0;
        slot.failed = 0;
        slot.action = table.actions;
        if event == HoldEvent::Left {
            slot.phase = Phase::Ended;
            slot.progress = HoldProgress::Done;
        } else {
            slot.phase = Phase::Acting;
            slot.progress = HoldProgress::Acting;
            for drop in &mut table.drop {
                *drop |= bit(number);
            }
        }
        self.mark(table, number);
    }

    /// Takes the place for `token`, or refreshes its hold.
    fn take(
        &self,
        number: usize,
        rule: &HoldRule,
        token: HoldToken,
        time: Option<Millis<u32>>,
        who: &str,
        (now, link): (Instant, u8),
    ) -> Answer {
        self.lock(|table| {
            let closed = table.closed;
            let Some(slot) = table.slots.get_mut(number) else {
                return Answer::Refused(HoldRefusal::NotSupported);
            };
            if closed || slot.phase == Phase::Acting {
                return ACTING;
            }
            if slot.phase == Phase::Held && slot.token != token {
                return Answer::InUse;
            }
            let chosen = Some(slot.time_chosen).filter(|time| time.get() != 0);
            let time = time.or(chosen).unwrap_or(rule.time);
            slot.time = time.min(rule.time_max).max(HOLD_TIME_MIN);
            slot.token = token;
            slot.set_who(who);
            slot.phase = Phase::Held;
            slot.fed(now, link);
            let time = slot.time;
            self.mark(table, number);
            Answer::Granted(time)
        })
    }

    fn feed(&self, number: usize, token: HoldToken, (now, link): (Instant, u8)) -> Answer {
        self.lock(|table| match table.slots.get_mut(number) {
            Some(slot) if slot.phase != Phase::Free && slot.token == token => {
                if slot.phase == Phase::Held {
                    slot.fed(now, link);
                }
                Answer::State
            }
            _ => Answer::NotHeld,
        })
    }

    fn finish(
        &self,
        number: usize,
        rule: &HoldRule,
        token: HoldToken,
        how: HoldEnd,
        (now, link): (Instant, u8),
    ) -> Answer {
        let event = match how {
            HoldEnd::Closed => HoldEvent::Closed,
            HoldEnd::Lost => HoldEvent::Lost,
            HoldEnd::Leave => HoldEvent::Left,
            HoldEnd::Unknown(_) => return Answer::Refused(HoldRefusal::NotSupported),
        };
        self.lock(|table| {
            let slot = table.slots.get(number);
            let Some(slot) = slot.filter(|slot| slot.phase != Phase::Free && slot.token == token)
            else {
                return Answer::NotHeld;
            };
            if slot.phase == Phase::Held {
                let may_leave = !rule.required || (rule.keep_going && slot.keep_going);
                if event == HoldEvent::Left && !may_leave {
                    return Answer::Refused(HoldRefusal::LeaveNotAllowed);
                }
                self.end(table, number, event, now, link);
            }
            Answer::State
        })
    }

    #[cfg(feature = "tiny-holds")]
    fn ser<'s>(
        &self,
        answer: &Answer,
        number: usize,
        seq: u32,
        now: Instant,
        scratch: &'s mut [u8],
    ) -> Result<&'s [u8], ShrinkWrapError> {
        if let Answer::Granted(time) = answer {
            let time = Millis::new(UNib32(time.get()));
            return ser_answer(scratch, seq, &HoldGranted { time });
        }
        self.lock(|table| {
            let slot = table.slots.get(number);
            let refusal = match (answer, slot) {
                (Answer::Refused(refusal), _) => *refusal,
                (Answer::InUse, Some(slot)) => HoldRefusal::InUse { by: slot.who() },
                (Answer::State, Some(slot)) => {
                    let state = match slot.phase {
                        Phase::Held => HoldState::Held,
                        _ => HoldState::Ended {
                            record: slot.record(now),
                        },
                    };
                    return ser_answer(scratch, seq, &state);
                }
                _ => return ser_answer(scratch, seq, &HoldState::NotHeld),
            };
            if seq == 0 {
                return Ok(&[]);
            }
            ser_err_event(scratch, seq, refusal.error())
        })
    }

    /// Answers a request for a hold, `None` for any other one.
    #[cfg(feature = "tiny-holds")]
    fn answer<'s>(
        &self,
        request: &[u8],
        at: (Instant, u8),
        levels: Option<&mut dyn Levels>,
        scratch: &'s mut [u8],
    ) -> Option<&'s [u8]> {
        // the dispatcher answers what doesn't decode
        let request = Request::from_ww_bytes(request).ok()?;
        let op = request.kind.hold()?;
        let spot = levels.and_then(|levels| {
            let levels = levels.levels();
            self.lock(|table| table.levels = Some(levels));
            place_at(levels, &request.path_kind)
        });
        let (number, answer) = match (spot, op) {
            (Some((number, rule)), HoldOp::Take { token, time, who }) => {
                let time = time.map(|time| Millis::new(time.get().0));
                (number, self.take(number, rule, token, time, who, at))
            }
            (Some((number, _)), HoldOp::Feed { token }) => (number, self.feed(number, token, at)),
            (Some((number, rule)), HoldOp::End { token, how }) => {
                (number, self.finish(number, rule, token, how, at))
            }
            _ => (0, Answer::Refused(HoldRefusal::NotSupported)),
        };
        let answer = self.ser(&answer, number, request.seq.0, at.0, scratch);
        // without room for an answer the host runs into its timeout
        Some(answer.unwrap_or_else(|e| {
            error!("no answer to a hold: {:?}", e);
            &[]
        }))
    }

    fn expire(&self, now: Instant, link: u8, received: bool) {
        self.lock(|table| {
            let levels = table.levels.unwrap_or_default();
            for number in 0..PLACES {
                let Some(slot) = table.slots.get_mut(number) else {
                    return;
                };
                let is_over =
                    slot.phase == Phase::Held && slot.wake_for(link).is_some_and(|end| end <= now);
                if !is_over {
                    continue;
                }
                if received && slot.late < LATE_MESSAGES_MAX {
                    slot.late += 1;
                    continue;
                }
                warn!("no sign of life from a holder, its level goes to the safe state");
                let keeps =
                    slot.keep_going && rule_of(levels, number).is_some_and(|r| r.keep_going);
                let event = if keeps {
                    HoldEvent::Left
                } else {
                    HoldEvent::Lost
                };
                self.end(table, number, event, now, link);
            }
        });
    }

    /// Starts the action of the whole device on the server `link`, in place of any other.
    fn begin(&self, event: Event, now: Instant, link: u8, levels: &'static [Level]) {
        self.lock(|table| {
            table.levels = Some(levels);
            table.closed = matches!(event, Event::GoingDown(_));
            table.device = Some(event);
            for number in 0..PLACES {
                let by = if let Event::Start(_) = event {
                    HoldEvent::Start
                } else {
                    HoldEvent::GoingDown
                };
                if let Some(slot) = table
                    .slots
                    .get_mut(number)
                    .filter(|s| s.phase != Phase::Held)
                {
                    slot.who_len = 0;
                }
                self.end(table, number, by, now, link);
            }
        });
    }

    /// Runs the actions of `link` until one has a value to write: its request is at the start of `scratch`.
    fn act(
        &self,
        now: Instant,
        link: u8,
        levels: &mut dyn Levels,
        scratch: &mut [u8],
    ) -> Option<OwnWrite> {
        loop {
            let (number, next, action, event) = self.lock(|table| {
                let number = table.current(link, now)?;
                let slot = table.slots.get(number)?;
                Some((number, slot.next, slot.action, table.event_of(slot)))
            })?;
            let place = Place::new(number as u8)?;
            let Some(index) = next.checked_sub(1) else {
                levels.forget(place);
                let step = levels.step(place, event, now);
                self.stepped(number, step, event, now, levels.levels());
                continue;
            };
            // values that never come to a last one stop here
            let written = if next == u8::MAX {
                Ok(None)
            } else {
                declared_value(place, event, index, levels, scratch)
            };
            match written {
                Ok(Some(len)) => {
                    return Some(OwnWrite {
                        place,
                        ends: action,
                        len,
                    });
                }
                Ok(None) => self.done(number),
                Err(e) => {
                    error!("a safe value can't be written: {:?}", e);
                    self.wrote(number, action, true);
                }
            }
        }
    }

    /// The step of a place ran: its values are next, after the time it asked for.
    fn stepped(
        &self,
        number: usize,
        step: Step,
        event: Event,
        now: Instant,
        levels: &'static [Level],
    ) {
        self.lock(|table| {
            let Some(slot) = table.slots.get_mut(number) else {
                return;
            };
            slot.next = 1;
            match step {
                // a start is short: it takes no steps
                Step::Again(time) if !matches!(event, Event::Start(_)) => {
                    let level = level_of(levels, number);
                    let limit = level.and_then(|level| level.limit).unwrap_or(STEP_LIMIT);
                    slot.wake = after(now, Millis::new(time.get().into()).min(limit));
                }
                Step::Failed => slot.progress = HoldProgress::StepFailed,
                _ => {}
            }
        });
    }

    /// A value of the action `action` was written, or not.
    fn wrote(&self, number: usize, action: u32, failed: bool) {
        self.lock(|table| {
            let slot = table.slots.get_mut(number);
            // unless another action took its place since
            if let Some(slot) = slot.filter(|slot| slot.action == action) {
                slot.next = slot.next.saturating_add(1);
                slot.failed = slot.failed.saturating_add(failed.into());
            }
        });
    }

    /// The action of a place is over. What began to wait meanwhile is dropped as what waited before.
    fn done(&self, number: usize) {
        self.lock(|table| {
            if let Some(slot) = table.slots.get_mut(number) {
                slot.phase = Phase::Ended;
                if slot.progress == HoldProgress::Acting {
                    slot.progress = HoldProgress::Done;
                }
            }
            for drop in &mut table.drop {
                *drop |= bit(number);
            }
            self.mark(table, number);
        });
    }

    fn wake(&self, link: u8, acting_only: bool) -> Option<Instant> {
        self.lock(|table| {
            let slots = table.slots.iter();
            slots
                .filter(|slot| !acting_only || slot.phase == Phase::Acting)
                .fold(None, |wake, slot| earliest(wake, slot.wake_for(link)))
        })
    }
}

fn level_of(levels: &'static [Level], number: usize) -> Option<&'static Level> {
    levels.iter().find(|level| {
        let element = number.checked_sub(level.first.number());
        element.is_some_and(|element| element < level.elements.get().into())
    })
}

fn rule_of(levels: &'static [Level], number: usize) -> Option<&'static HoldRule> {
    level_of(levels, number)?.hold.as_ref()
}

/// A path from the root, `None` when it is longer than any level's or through a global trait id.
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

/// The place that can be held at a path, and its terms.
#[cfg(feature = "tiny-holds")]
fn place_at(levels: &'static [Level], path: &PathKind<'_>) -> Option<(usize, &'static HoldRule)> {
    let (ids, len) = ids_of(path)?;
    let path = ids.get(..len)?;
    levels.iter().find_map(|level| {
        let place = level.place_at(path)?;
        Some((place.number(), level.hold.as_ref()?))
    })
}

/// Whether a request that waits would change something at the places in `gone`, or over one of them.
fn changes(request: &[u8], gone: u32, levels: &'static [Level]) -> bool {
    let Ok(request) = Request::from_ww_bytes(request) else {
        return false;
    };
    // a path the holds don't know may lead to any level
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
    let Some((ids, len)) = path else {
        return true;
    };
    let ids = ids.get(..len).unwrap_or_default();
    (0..u32::BITS as usize)
        .filter(|number| gone & bit(*number) != 0)
        .any(|number| {
            level_of(levels, number).is_some_and(|level| {
                let element = number.saturating_sub(level.first.number()) as u32;
                let mut both = level.path.iter().zip(ids);
                both.all(|(own, id)| own.unwrap_or(element) == id.0)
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
    let mut ids = [UNib32(0); PATH_LEN_MAX];
    let Some(value) = levels.safe_value(place, event, index.into(), &mut ids, buf)? else {
        return Ok(None);
    };
    let mut path = [const { ResourceIndex::new(UNib32(0)) }; PATH_LEN_MAX];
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

/// When a request about a hold is looked at.
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Turn {
    /// As it arrives: a sign of life must not wait
    Now,
    /// After what its program sent before
    AfterWaiting,
}

/// How programs ask for a hold: [HoldRequests] or [ArmCalls].
pub trait Asks: sealed::Sealed {
    /// `None` for any other request.
    #[doc(hidden)]
    fn turn<const PLACES: usize>(request: &Request<'_>, holds: &TinyHolds<PLACES>) -> Option<Turn>;

    /// Whether a handler answers it.
    #[doc(hidden)]
    fn is_call<const PLACES: usize>(request: &[u8], holds: &TinyHolds<PLACES>) -> bool;

    /// The answer, `None` when a handler gives it.
    #[doc(hidden)]
    fn arrived<'s, const PLACES: usize>(
        holds: &TinyHolds<PLACES>,
        request: &[u8],
        at: (Instant, u8),
        levels: Option<&mut dyn Levels>,
        scratch: &'s mut [u8],
    ) -> Option<&'s [u8]>;
}

/// With the request kind of holds, at the path of the level.
#[derive(Debug)]
pub enum HoldRequests {}

impl sealed::Sealed for HoldRequests {}

#[cfg(feature = "tiny-holds")]
impl Asks for HoldRequests {
    fn turn<const PLACES: usize>(
        request: &Request<'_>,
        _holds: &TinyHolds<PLACES>,
    ) -> Option<Turn> {
        Some(match request.kind.hold()? {
            HoldOp::End {
                how: HoldEnd::Closed | HoldEnd::Leave,
                ..
            } => Turn::AfterWaiting,
            _ => Turn::Now,
        })
    }

    fn is_call<const PLACES: usize>(_request: &[u8], _holds: &TinyHolds<PLACES>) -> bool {
        false
    }

    fn arrived<'s, const PLACES: usize>(
        holds: &TinyHolds<PLACES>,
        request: &[u8],
        at: (Instant, u8),
        levels: Option<&mut dyn Levels>,
        scratch: &'s mut [u8],
    ) -> Option<&'s [u8]> {
        holds.answer(request, at, levels, scratch)
    }
}

/// With the calls of `ww_arming::Arming`, which is the item `ITEM` of every declared level. The handlers of the
/// firmware call [TinyHolds::arm], [TinyHolds::disarm] and [TinyHolds::state].
#[cfg(feature = "tiny-arms")]
#[derive(Debug)]
pub enum ArmCalls<const ITEM: u32> {}

#[cfg(feature = "tiny-arms")]
impl<const ITEM: u32> sealed::Sealed for ArmCalls<ITEM> {}

#[cfg(feature = "tiny-arms")]
impl<const ITEM: u32> Asks for ArmCalls<ITEM> {
    fn turn<const PLACES: usize>(request: &Request<'_>, holds: &TinyHolds<PLACES>) -> Option<Turn> {
        if !matches!(request.kind, RequestKind::Call { .. }) {
            return None;
        }
        let (ids, len) = ids_of(&request.path_kind)?;
        let [level @ .., UNib32(item), UNib32(method)] = ids.get(..len)? else {
            return None;
        };
        let levels = holds.lock(|table| table.levels)?;
        if *item != ITEM || !levels.iter().any(|l| l.place_at(level).is_some()) {
            return None;
        }
        Some(if *method == 0 {
            Turn::Now
        } else {
            Turn::AfterWaiting
        })
    }

    fn is_call<const PLACES: usize>(request: &[u8], holds: &TinyHolds<PLACES>) -> bool {
        let request = Request::from_ww_bytes(request);
        request.is_ok_and(|request| Self::turn(&request, holds).is_some())
    }

    fn arrived<'s, const PLACES: usize>(
        holds: &TinyHolds<PLACES>,
        _request: &[u8],
        at: (Instant, u8),
        levels: Option<&mut dyn Levels>,
        _scratch: &'s mut [u8],
    ) -> Option<&'s [u8]> {
        let levels = levels.map(|levels| levels.levels());
        holds.lock(|table| {
            table.levels = levels.or(table.levels);
            table.served = Some(at);
        });
        None
    }
}

/// What the handlers of `ww_arming::Arming` call. The name of a holder in an answer is kept in `name`.
#[cfg(feature = "tiny-arms")]
impl<const PLACES: usize> TinyHolds<PLACES> {
    /// The call `arm`.
    ///
    /// # Errors
    ///
    /// The refusal the program gets.
    #[inline(never)]
    pub fn arm<'n>(
        &self,
        place: Option<Place>,
        id: ww_arming::ArmId,
        take: Option<ww_arming::Take<'_>>,
        name: &'n mut [u8; WHO_LEN_MAX],
    ) -> Result<Millis<UNib32>, CommonError<'n>> {
        let (number, rule, at) = self.asked(place)?;
        let id = HoldToken::from_random(id.0);
        let answer = match take {
            Some(take) => {
                let time = take.time.map(|time| Millis::new(time.get().0));
                self.take(number, rule, id, time, take.who, at)
            }
            None => self.feed(number, id, at),
        };
        match answer {
            Answer::Granted(time) => Ok(Millis::new(UNib32(time.get()))),
            Answer::InUse => Err(CommonError::InUse {
                by: Detail::text(self.name(number, name)),
            }),
            Answer::State => self
                .lock(|table| {
                    let slot = table.slots.get(number)?;
                    (slot.phase == Phase::Held).then(|| Millis::new(UNib32(slot.time.get())))
                })
                .ok_or(ENDED),
            Answer::NotHeld => Err(ENDED),
            Answer::Refused(refusal) => Err(refused(refusal)),
        }
    }

    /// The call `disarm`.
    ///
    /// # Errors
    ///
    /// The refusal the program gets.
    #[inline(never)]
    pub fn disarm(
        &self,
        place: Option<Place>,
        id: ww_arming::ArmId,
        how: ww_arming::End,
    ) -> Result<(), CommonError<'static>> {
        let (number, rule, at) = self.asked(place)?;
        let how = match how {
            ww_arming::End::Closed => HoldEnd::Closed,
            ww_arming::End::Leave => HoldEnd::Leave,
            // the safe direction, also for one of a newer version
            _ => HoldEnd::Lost,
        };
        match self.finish(number, rule, HoldToken::from_random(id.0), how, at) {
            Answer::NotHeld => Err(ENDED),
            Answer::Refused(refusal) => Err(refused(refusal)),
            _ => Ok(()),
        }
    }

    /// The property `state`.
    #[inline(never)]
    pub fn state<'n>(
        &self,
        place: Option<Place>,
        name: &'n mut [u8; WHO_LEN_MAX],
    ) -> ww_arming::ArmState<'n> {
        use ww_arming::{ArmState, Ended};
        let Some(number) = place.map(Place::number) else {
            return ArmState::Free;
        };
        let by = self.name(number, name);
        self.lock(|table| {
            let Some(slot) = table.slots.get(number) else {
                return ArmState::Free;
            };
            match slot.phase {
                Phase::Free => ArmState::Free,
                Phase::Held => ArmState::Armed { by },
                phase => ArmState::Ended {
                    by,
                    why: match slot.event {
                        HoldEvent::Closed => Ended::Closed,
                        HoldEvent::Left => Ended::Left,
                        HoldEvent::GoingDown => Ended::GoingDown,
                        HoldEvent::Start => Ended::Start,
                        _ => Ended::Lost,
                    },
                    done: phase == Phase::Ended,
                    failed: ww_client_server::ww_si::Fixed::new(UNib32(slot.failed.into())),
                },
            }
        })
    }

    /// The places whose `state` changed since the last call, a bit each: what a server that observes it marks changed.
    pub fn take_changed(&self) -> u32 {
        self.lock(|table| core::mem::take(&mut table.changed))
    }

    fn asked(
        &self,
        place: Option<Place>,
    ) -> Result<(usize, &'static HoldRule, (Instant, u8)), CommonError<'static>> {
        let number = place.ok_or(CommonError::Unsupported)?.number();
        let (levels, at) = self.lock(|table| (table.levels.unwrap_or_default(), table.served));
        let rule = rule_of(levels, number).ok_or(CommonError::Unsupported)?;
        // a ping a program left in the device must not outlive it
        let at = at.ok_or(CommonError::Unsupported)?;
        Ok((number, rule, at))
    }

    fn name<'n>(&self, number: usize, name: &'n mut [u8; WHO_LEN_MAX]) -> &'n str {
        let len = self.lock(|table| {
            table.slots.get(number).map_or(0, |slot| {
                *name = slot.who;
                slot.who_len
            })
        });
        let name = name.get(..len.into()).unwrap_or_default();
        core::str::from_utf8(name).unwrap_or_default()
    }
}

#[cfg(feature = "tiny-arms")]
fn refused(refusal: HoldRefusal<'static>) -> CommonError<'static> {
    match refusal {
        HoldRefusal::InUse { by } => CommonError::InUse {
            by: Detail::text(by),
        },
        HoldRefusal::LeaveNotAllowed => CommonError::Refused {
            reason: Detail::text("must not run without a host"),
        },
        _ => CommonError::Unsupported,
    }
}

/// A program that isn't the holder, any more.
#[cfg(feature = "tiny-arms")]
const ENDED: CommonError<'static> = CommonError::WrongState {
    reason: Detail::text("not armed by this program"),
};

/// A server's requests at a shared time or by priority `Q`, with a [TinyHolds] beside them, see `with_tiny_holds`.
pub struct WithTinyHolds<Q, const PLACES: usize, R = HoldRequests> {
    timed: Q,
    holds: &'static TinyHolds<PLACES>,
    /// This server's number
    link: u8,
    asks: PhantomData<R>,
}

impl<Q: TimedRequests, const PLACES: usize, R> WithTinyHolds<Q, PLACES, R> {
    /// `holds` in front of `timed`.
    ///
    /// # Panics
    ///
    /// When more than [SERVERS_MAX] servers have `holds`.
    pub fn new(holds: &'static TinyHolds<PLACES>, timed: Q) -> Self {
        let link = holds.lock(|table| {
            let link = table.links;
            table.links = link.saturating_add(1);
            link
        });
        assert!(
            usize::from(link) < SERVERS_MAX,
            "more servers than a table of holds can have"
        );
        WithTinyHolds {
            timed,
            holds,
            link,
            asks: PhantomData,
        }
    }
}

impl<Q, const PLACES: usize, R> sealed::Sealed for WithTinyHolds<Q, PLACES, R> {}

impl<Q: TimedRequests, const PLACES: usize, R: Asks> TimedRequests for WithTinyHolds<Q, PLACES, R> {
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
        #[cfg(feature = "tiny-arms")]
        if self.timed.due() {
            self.holds.lock(|table| table.served = None);
        }
        self.timed.next(scratch)
    }

    fn rearm(&mut self, now: Instant) {
        self.timed.rearm(now);
    }

    fn wake(&self) -> Option<Instant> {
        earliest(self.timed.wake(), self.holds.wake(self.link, false))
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
        // an answered request never comes here, a call of the trait does
        !R::is_call(request, self.holds) && self.timed.keep(request, connection)
    }

    /// A hold is looked at when it arrives, for a sign of life must not wait. Only its end comes after the requests its
    /// program sent before.
    fn turn_before(&mut self, kind: u8, message: &[u8]) -> bool {
        let is_data = kind == ww_link::Kind::Data0 as u8;
        let request = Request::from_ww_bytes(message).ok().filter(|_| is_data);
        match request.and_then(|request| R::turn(&request, self.holds)) {
            Some(Turn::AfterWaiting) => self.timed.waits(),
            Some(Turn::Now) => false,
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
        _connection: ConnectionId,
        now: Instant,
        levels: Option<&mut dyn Levels>,
        scratch: &'s mut [u8],
    ) -> Option<&'s [u8]> {
        R::arrived(self.holds, request, (now, self.link), levels, scratch)
    }

    fn expire(&mut self, now: Instant, received: bool) {
        self.holds.expire(now, self.link, received);
    }

    fn next_dropped<'s>(
        &mut self,
        bus: &mut ForgetIf<'_>,
        scratch: &'s mut [u8],
    ) -> Option<(Unanswered, &'s [u8])> {
        let link = usize::from(self.link);
        let (gone, levels) = self.holds.lock(|table| {
            let gone = table.drop.get(link).copied().unwrap_or(0);
            (gone, table.levels.unwrap_or_default())
        });
        if gone == 0 {
            return None;
        }
        let gone = |request: &[u8]| changes(request, gone, levels);
        let dropped = self.timed.forget_if(&gone).or_else(|| bus(&gone));
        let Some(dropped) = dropped else {
            self.holds.lock(|table| {
                if let Some(drop) = table.drop.get_mut(link) {
                    *drop = 0;
                }
            });
            return None;
        };
        let refusal = HoldRefusal::InUse { by: SAFE_STATE };
        let answer = match dropped.seq {
            0 => &[],
            seq => ser_err_event(scratch, seq, refusal.error()).unwrap_or_default(),
        };
        Some((dropped, answer))
    }

    fn begin(&mut self, event: Event, now: Instant, levels: Option<&mut dyn Levels>) {
        if let Some(levels) = levels {
            self.holds.begin(event, now, self.link, levels.levels());
        }
    }

    fn device_wake(&self) -> Option<Instant> {
        self.holds.wake(self.link, true)
    }

    fn own_write(
        &mut self,
        now: Instant,
        levels: Option<&mut dyn Levels>,
        scratch: &mut [u8],
    ) -> Option<OwnWrite> {
        self.holds.act(now, self.link, levels?, scratch)
    }

    fn written(&mut self, write: OwnWrite, _request: &[u8], reply: &[u8]) {
        // a write with a seq is always answered
        let failed = !matches!(read_reply(reply), Ok((_, Reply::Ran(_))));
        if failed {
            warn!("a safe value was refused");
        }
        self.holds.wrote(write.place.number(), write.ends, failed);
    }

    fn gate(&self) -> OwnGate {
        OwnGate(Some(self.holds.gate()))
    }
}
