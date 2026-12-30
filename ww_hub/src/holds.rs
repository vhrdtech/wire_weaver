//! The levels of the programs behind the hub, taken with hold requests (SRV-118) or armed through the trait `Arming`
//! (SRV-122, [arming](crate::arming)): the hub passes their signs of life on and never makes one. When a
//! program is gone, the hub drops what it still had queued and tells the device at once, instead of letting the hold
//! time run out.
//!
//! The hub sees the secrets of the programs pass. They stay in [Taken]: no list, log line or error carries one.

use std::collections::BTreeMap;
use std::sync::Arc;
use std::time::{Duration, Instant};

use tokio::sync::oneshot;
use wire_weaver::shrink_wrap::tail_bytes::TailBytesOwned;
use wire_weaver::shrink_wrap::{
    DeserializeShrinkWrap, SerializeShrinkWrapOwned, UNib32, UVlq32Backfill,
};
use wire_weaver_client::internal::ForwardCheck;
use ww_arming::calls::{self, DisarmArgs};
use ww_arming::{ArmId, End, Granted, NotArmed};
use ww_client_server::hold::{
    HoldDescription, HoldEnd, HoldGranted, HoldOp, HoldOpOwned, HoldState, HoldToken, holder_name,
};
use ww_client_server::target::{self, Place};
use ww_client_server::{
    Event, EventKind, PathKindOwned, Priority, Request, RequestKindOwned, RequestOwned,
    ResourceIndex,
};
use ww_hub_api::{DisarmErrorOwned, EndHoldErrorOwned, HoldEntryOwned, HoldId};
use ww_si::origins::UnixMillis;

use crate::Hub;
use crate::arming::{self, ArmingCall, Told, ToldLevel};
use crate::device::ToDevice;
use crate::envelope;
use crate::in_slot::{Spot, Tags};
use crate::locked::Locked;
use crate::tunnel::TunnelQueue;
pub(crate) use acts::Acts;
use life::{HoldClock, Life, Over};

mod acts;
mod life;

/// Holds remembered for one program; the oldest is forgotten for a new one, and ends by its time then.
const HOLDS_PER_TUNNEL_MAX: usize = 64;

/// How long a program that asks about holds waits for the device.
const ANSWER_TIMEOUT: Duration = Duration::from_secs(5);

/// How long after its last sign of life a hold stands in the way of a claim, or twice its time where that is longer:
/// the device ended it by then.
const SILENCE_MAX: Duration = Duration::from_secs(10);

/// The holds taken through the hub on one device, each known by its token and its level: a program has one token for
/// all its holds on a device.
#[derive(Default)]
pub(crate) struct Holds {
    taken: Vec<Taken>,
    /// What a request replaced that takes a level again, until its answer: one of [Holds::taken] goes on as this when
    /// the device refuses
    replaced: Vec<Replaced>,
    /// Levels whose programs left before the device answered their disarm, with the priority of their loss: it is told
    /// when the device doesn't disarm them
    leaving: Vec<(Taken, Priority)>,
    /// The lowest priority each connected program used: its loss is told with this one, so it overtakes none of its
    /// requests on the way
    lowest: BTreeMap<u32, Priority>,
    /// Tunnels a program with this token left for a newer one: what is still read from them takes no hold back
    past: Vec<(Secret, u32)>,
    /// Which levels the programs arm: their calls there are read like hold requests
    told: Told,
    clock: HoldClock,
    /// The id the last one got
    last_id: u32,
}

/// The secret of a program for all its levels on a device. Without `Debug`.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Secret {
    Hold(HoldToken),
    Arming(ArmId),
}

impl Secret {
    fn is_arming(self) -> bool {
        matches!(self, Secret::Arming(_))
    }
}

/// By which requests a program has a level.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum Protocol {
    Hold,
    /// Calls of the trait `Arming`, whose item id in the level this is
    Arming {
        mount: u32,
    },
}

/// What the device's answer to a sign of life says.
enum Heard {
    Open,
    Over,
    Else,
}

impl Protocol {
    /// The time granted with a level.
    fn granted(self, answer: &[u8]) -> Option<Duration> {
        let time = match self {
            Protocol::Hold => HoldGranted::from_ww_bytes(answer).ok()?.time,
            Protocol::Arming { .. } => Granted::from_ww_bytes(answer).ok()?.time,
        };
        Some(Duration::from_millis(time.get().0.into()))
    }

    fn heard(self, answer: &[u8]) -> Heard {
        match self {
            Protocol::Hold => match HoldState::from_ww_bytes(answer) {
                Ok(HoldState::Held) => Heard::Open,
                Ok(HoldState::Ended { .. } | HoldState::NotHeld) => Heard::Over,
                _ => Heard::Else,
            },
            Protocol::Arming { .. } => match Result::<(), NotArmed>::from_ww_bytes(answer) {
                Ok(Ok(())) => Heard::Open,
                Ok(Err(NotArmed::Ended(_) | NotArmed::UnknownId)) => Heard::Over,
                _ => Heard::Else,
            },
        }
    }

    /// Whether the answer to an end says that the level is over.
    fn is_ended(self, answer: &[u8]) -> bool {
        match (self, self.heard(answer)) {
            (_, Heard::Over) => true,
            // a disarm is answered with nothing when it worked
            (Protocol::Arming { .. }, Heard::Open) => true,
            _ => false,
        }
    }
}

/// What a request says about a level.
struct Said<'t, 'r> {
    secret: Secret,
    protocol: Protocol,
    /// The level it is about
    path: PathKindOwned,
    place: Option<Place>,
    /// The program's name and the time in force, as it told the hub before
    told: Option<&'t ToldLevel>,
    act: Act<'r>,
}

enum Act<'r> {
    /// Taken for the program with this name
    Take(&'r str),
    Sign,
    End,
    /// Something else that only the program can say
    Else,
}

/// A hold a program took, or a level it armed, as far as the hub heard. Without `Debug`: it has the secret.
pub(crate) struct Taken {
    id: u32,
    /// The tunnel its last sign of life came through: a program that reconnects takes its holds along
    tunnel: u32,
    path: PathKindOwned,
    /// `path` as on the wire, to compare it
    level: Vec<u8>,
    /// The APIs its program has it in, where it is in a mount slot: once another module is there, it is another level
    tags: Tags,
    secret: Secret,
    protocol: Protocol,
    /// Empty when the hub saw only signs of life: the hold is older than the hub or the program's way through it
    who: String,
    /// The device said so
    open: bool,
    /// Its program asked for it or the device said so, not only a sign of life: no claim of another program goes over
    /// it
    standing: bool,
    /// The hold time the device granted, or the longest it grants when the hub didn't hear the grant. `None`: not
    /// asked yet
    time: Option<Duration>,
    /// The last sign of life through the hub
    fed_at: Instant,
    /// Where the level is, `None` when the hub can't tell
    place: Option<Place>,
    /// For the requests that wait in the hub
    life: Arc<Life>,
    since: UnixMillis,
    fed: UnixMillis,
    /// Its program disarmed it, and the device didn't answer yet: it is no loss any more, and still in the way of others
    ending: bool,
}

/// A level as it was before its program asked for it again.
struct Replaced {
    /// The id it has since then
    by: u32,
    held: Taken,
}

/// A request about a hold or an armed level, to be matched with the device's answer.
pub(crate) enum Asked {
    /// With when. What it replaces goes on when the device refuses
    Take(u32, Instant, Protocol),
    Feed(u32, Instant, Protocol),
    /// The program ends it: forgotten already, and back when the device refuses
    End(Option<Box<Taken>>),
    /// The program disarms it: free once the device says so, armed as before when it refuses, and lost when the program
    /// is gone by then
    Disarm(u32),
    /// The hub asks for the longest hold time of the level
    Terms(u32),
    /// A person ends it through the hub's API
    ByHub {
        id: u32,
        protocol: Protocol,
        done: Done,
    },
}

impl Asked {
    /// The level it is about, `None` for one that is forgotten already.
    fn level(&self) -> Option<u32> {
        match self {
            Asked::Take(id, ..)
            | Asked::Feed(id, ..)
            | Asked::Disarm(id)
            | Asked::Terms(id)
            | Asked::ByHub { id, .. } => Some(*id),
            Asked::End(_) => None,
        }
    }
}

/// Which levels a list of the hub's API has.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum Listed {
    Held,
    Armed,
}

/// Whoever ended a level through the hub's API.
pub(crate) enum Done {
    Hold(oneshot::Sender<Result<(), EndHoldErrorOwned>>),
    Arming(oneshot::Sender<Result<(), DisarmErrorOwned>>),
}

impl Done {
    /// How it went; they may be gone.
    pub(crate) fn tell(self, ended: Result<(), NotEnded>) {
        match self {
            Done::Hold(done) => _ = done.send(ended.map_err(Into::into)),
            Done::Arming(done) => _ = done.send(ended.map_err(Into::into)),
        }
    }
}

/// Why a level is not ended by a person.
#[derive(Debug)]
pub(crate) enum NotEnded {
    /// The list has no such level any more
    UnknownId,
    NoAnswer,
    Refused(String),
}

impl From<NotEnded> for EndHoldErrorOwned {
    fn from(e: NotEnded) -> Self {
        match e {
            NotEnded::UnknownId => EndHoldErrorOwned::UnknownHold,
            NotEnded::NoAnswer => EndHoldErrorOwned::NoAnswer,
            NotEnded::Refused(why) => EndHoldErrorOwned::Refused { why },
        }
    }
}

impl From<NotEnded> for DisarmErrorOwned {
    fn from(e: NotEnded) -> Self {
        match e {
            NotEnded::UnknownId => DisarmErrorOwned::UnknownId,
            NotEnded::NoAnswer => DisarmErrorOwned::NoAnswer,
            NotEnded::Refused(why) => DisarmErrorOwned::Refused { why },
        }
    }
}

/// An open hold for a list.
#[derive(Debug, PartialEq, Eq)]
pub(crate) struct Held {
    pub(crate) id: u32,
    pub(crate) tunnel: u32,
    /// `None`: the program named the level by its trait
    pub(crate) path: Option<Vec<u32>>,
    pub(crate) who: String,
    /// The time in force, where the hub knows it
    pub(crate) time: Option<Duration>,
    pub(crate) since: UnixMillis,
    pub(crate) fed: UnixMillis,
}

fn now() -> UnixMillis {
    UnixMillis::from_raw(crate::unix_ms())
}

impl Holds {
    /// Notes what a request of `tunnel` does to a hold. Give what it returns to [Holds::answered] with the device's
    /// answer. A program can leave before the answer: ending a hold the device refused changes nothing there.
    pub(crate) fn sent(&mut self, tunnel: u32, bytes: &[u8]) -> Option<Asked> {
        let request = Request::from_ww_bytes(bytes).ok()?;
        let priority = Priority::from_wire(request.priority);
        self.used(tunnel, priority);
        let Said {
            secret,
            protocol,
            path,
            place,
            told,
            act,
        } = said(&self.told, tunnel, bytes, &request)?;
        let level = path.to_ww_bytes_owned().ok()?;
        let asked_at = self.clock.now();
        let life = Arc::<Life>::default();
        let told_time = told.and_then(|told| told.time);
        if let Some(time) = told_time {
            life.timed(time);
        }
        let mut taken = Taken {
            id: 0,
            tunnel,
            path,
            level,
            tags: Tags::of(&request.kind),
            secret,
            protocol,
            who: told.map(|told| told.who.clone()).unwrap_or_default(),
            open: false,
            standing: false,
            // a hold's is asked for later, an armed level has only what its program told
            time: told.map(|_| told_time.unwrap_or_default()),
            fed_at: asked_at,
            place,
            life,
            since: now(),
            fed: now(),
            ending: false,
        };
        taken.tunnel = self.moved(secret, tunnel);
        // it is back
        self.leaving.retain(|(held, _)| !held.is(&taken));
        match act {
            Act::Take(who) => {
                taken.who = holder_name(who).to_string();
                taken.standing = true;
                taken.time = Some(Duration::ZERO);
                taken.life = Arc::default();
                let before = self.take_out(&taken);
                // else armed anew behind its end
                if let Some(before) = before.as_ref().filter(|before| !before.ending) {
                    taken.since = before.since;
                    taken.time = before.time;
                    if !before.life.is_over(asked_at) {
                        taken.life = before.life.clone();
                    }
                }
                let id = self.note(taken);
                let replaced = before.map(|held| Replaced { by: id, held });
                self.replaced.extend(replaced);
                Some(Asked::Take(id, asked_at, protocol))
            }
            Act::Sign => {
                let mut known = self.taken.iter_mut();
                let known = known.find(|held| held.is(&taken));
                if let Some(held) = known {
                    held.fed = now();
                    held.fed_at = asked_at;
                    return Some(Asked::Feed(held.id, asked_at, protocol));
                }
                Some(Asked::Feed(self.note(taken), asked_at, protocol))
            }
            // without a seq no answer comes
            Act::End if secret.is_arming() && request.seq.0 != 0 => {
                let mut known = self.taken.iter_mut();
                let known = known.find(|held| held.is(&taken));
                if let Some(held) = known {
                    held.ending = true;
                    return Some(Asked::Disarm(held.id));
                }
                // armed before this hub, or over already: the answer tells
                taken.ending = true;
                Some(Asked::Disarm(self.note(taken)))
            }
            Act::End => Some(Asked::End(self.take_out(&taken).map(Box::new))),
            Act::Else => None,
        }
    }

    /// The program behind `tunnel` arms this level: from now on its calls of the trait there are known.
    pub(crate) fn tell(&mut self, tunnel: u32, level: ToldLevel) {
        self.told.tell(tunnel, level);
    }

    /// Whether a request of `tunnel` is only for who has armed the level already, a ping or its end: what
    /// [is_holders_own] says of a hold request.
    pub(crate) fn is_pinging(&self, tunnel: u32, request: &[u8]) -> bool {
        let Ok(request) = Request::from_ww_bytes(request) else {
            return false;
        };
        matches!(
            self.told.call(tunnel, &request),
            Some((_, ArmingCall::Ping { .. } | ArmingCall::Disarm { .. }))
        )
    }

    /// The seq of a request of `tunnel` that arms, pings or disarms a level later than at once, see [Told::late].
    pub(crate) fn late_arming(&self, tunnel: u32, request: &[u8]) -> Option<u32> {
        self.told.late(tunnel, request)
    }

    /// The level that `request` of `tunnel` arms, as its program told it.
    pub(crate) fn arms(&self, tunnel: u32, request: &[u8]) -> Option<&[u32]> {
        let request = Request::from_ww_bytes(request).ok()?;
        match self.told.call(tunnel, &request)? {
            (told, ArmingCall::Arm { .. }) => Some(&told.level),
            _ => None,
        }
    }

    /// The device answered with `event`. `here`: the program that asked is still connected. Returns a request of the
    /// hub's own that this calls for, with a seq placeholder in front.
    pub(crate) fn answered(
        &mut self,
        asked: Asked,
        event: &[u8],
        here: bool,
    ) -> Option<(Vec<u8>, Asked)> {
        // the module with the level is gone, and nothing ran
        let is_changed = envelope::is_mount_changed(event);
        let event = Event::from_ww_bytes(event);
        let value = match event.as_ref().map(|event| &event.result) {
            Ok(Ok(EventKind::Value { data })) => Ok(data.0),
            Ok(Ok(_)) => Err("not an answer to a hold".to_string()),
            Ok(Err(e)) => Err(format!("{:?}", e.kind)),
            Err(e) => Err(format!("unreadable: {e:?}")),
        };
        if value.is_ok()
            && let Some(id) = asked.level()
        {
            self.outlived(id);
        }
        match asked {
            Asked::Take(id, ..) if is_changed => {
                _ = self.replaced_by(id);
                self.lost(id);
            }
            Asked::Feed(id, ..) if is_changed => self.lost(id),
            Asked::Take(id, asked_at, protocol) => match value {
                Ok(granted) => {
                    _ = self.replaced_by(id);
                    self.opened(id);
                    let time = protocol.granted(granted);
                    self.renewed(id);
                    self.timed(id, time);
                    self.heard(id, asked_at);
                }
                Err(_) => self.refused(id),
            },
            Asked::Feed(id, asked_at, protocol) => {
                match value.map_or(Heard::Else, |answer| protocol.heard(answer)) {
                    Heard::Open => {
                        self.opened(id);
                        self.heard(id, asked_at);
                        return self.ask_terms(id);
                    }
                    Heard::Over => self.lost(id),
                    Heard::Else => {}
                }
            }
            Asked::Terms(id) => {
                let described = value.ok().map(HoldDescription::from_ww_bytes);
                let terms = described.and_then(Result::ok).and_then(|d| d.terms);
                let time = terms.map(|t| Duration::from_millis(t.time_max.get().0.into()));
                self.timed(id, time);
            }
            Asked::End(taken) => {
                if value.is_err() && !is_changed && here {
                    self.taken.extend(taken.map(|taken| *taken));
                }
            }
            Asked::Disarm(id) => {
                let protocol = Protocol::Arming { mount: 0 };
                let is_ended = value.is_ok_and(|answer| protocol.is_ended(answer));
                if !is_ended && !is_changed {
                    return self.goes_on(id);
                }
                self.forget(id);
                _ = self.left_behind(id);
            }
            Asked::ByHub { id, protocol, done } => {
                let ended = value.as_ref().is_ok_and(|answer| protocol.is_ended(answer));
                let ended = ended || is_changed;
                if ended {
                    self.lost(id);
                }
                let result = match value {
                    _ if ended => Ok(()),
                    Ok(_) => Err("the device goes on for the program".to_string()),
                    Err(why) => Err(why),
                };
                done.tell(result.map_err(NotEnded::Refused));
            }
        }
        None
    }

    /// No answer comes: the request never went out, or the device said nothing for long. Returns a request as
    /// [Holds::answered] does.
    pub(crate) fn unanswered(&mut self, asked: Asked, here: bool) -> Option<(Vec<u8>, Asked)> {
        match asked {
            Asked::Take(id, ..) => _ = self.replaced_by(id),
            Asked::Feed(..) => {}
            Asked::Terms(id) => self.timed(id, None),
            Asked::End(taken) => {
                if here {
                    self.taken.extend(taken.map(|taken| *taken));
                }
            }
            Asked::Disarm(id) => return self.goes_on(id),
            Asked::ByHub { done, .. } => done.tell(Err(NotEnded::NoAnswer)),
        }
        None
    }

    /// `tunnel` is gone: the requests that tell the device its holds are lost, a level before the ones above it. All
    /// have one priority, so they stay in this order. `path_of` finds a level, `None` for one it can't place: that one
    /// goes first, for a level named by its trait is seldom above one named by its path.
    pub(crate) fn left(
        &mut self,
        tunnel: u32,
        path_of: impl Fn(&Place) -> Option<Vec<u32>>,
    ) -> Vec<Vec<u8>> {
        let lowest = self.lowest.remove(&tunnel).unwrap_or(Priority::NORMAL);
        self.past.retain(|(_, past)| *past != tunnel);
        self.told.forget(tunnel);
        let gone = self.taken.extract_if(.., |held| held.tunnel == tunnel);
        let mut gone: Vec<Taken> = gone.collect();
        self.replaced.retain(|before| before.held.tunnel != tunnel);
        if gone.iter().all(|held| held.ending) {
            // the disarms the program asked for go out by themselves, and their answers decide
            self.leaving
                .extend(gone.into_iter().map(|held| (held, lowest)));
            return vec![];
        }
        // else they are dropped with all it had queued, so their levels are disarmed here too
        gone.sort_by_cached_key(|held| {
            let path = held.place.as_ref().and_then(&path_of);
            std::cmp::Reverse(path.map_or(usize::MAX, |path| path.len()))
        });
        gone.iter().filter_map(|held| held.lost(lowest)).collect()
    }

    /// `tunnel` goes with the hub, not with its program: the program feeds its holds through the next hub, or their
    /// time runs out.
    pub(crate) fn handed_on(&mut self, tunnel: u32) {
        self.taken.retain(|held| held.tunnel != tunnel);
        self.replaced.retain(|before| before.held.tunnel != tunnel);
        self.told.forget(tunnel);
    }

    /// Whether a level is named by its trait: the order of the ends needs the device's API then.
    pub(crate) fn needs_api(&self) -> bool {
        let by_trait = |held: &Taken| matches!(held.place, Some(Place::Trait(..)));
        self.taken.iter().any(by_trait)
    }

    /// The request with which a person ends the hold or the arming `id`, and how its answer is read. `None` without such
    /// a level.
    pub(crate) fn end(&self, of: Listed, id: u32) -> Option<(Vec<u8>, Protocol)> {
        let mut listed = self.taken.iter().filter(|held| held.is_in(of));
        let held = listed.find(|held| held.id == id)?;
        let lowest = self.lowest.get(&held.tunnel);
        let lowest = lowest.copied().unwrap_or(Priority::NORMAL);
        let end = match held.secret {
            // a hold has no word for a person
            Secret::Hold(_) => held.lost(lowest),
            Secret::Arming(id) => held.disarm(lowest, id, End::Stopped),
        };
        Some((end?, held.protocol))
    }

    /// The holds the device granted, as far as their programs asked about them.
    #[cfg(test)]
    pub(crate) fn list(&self) -> Vec<Held> {
        self.open(Listed::Held)
    }

    /// The levels the device gave programs, as far as they asked about them, or told the hub that they arm them.
    pub(crate) fn open(&self, of: Listed) -> Vec<Held> {
        let open = self.taken.iter();
        let open = open.filter(|held| held.open && held.is_in(of));
        open.map(|held| Held {
            id: held.id,
            tunnel: held.tunnel,
            path: match &held.path {
                PathKindOwned::Absolute { path } => Some(path.iter().map(|n| n.get().0).collect()),
                _ => None,
            },
            who: held.who.clone(),
            time: held.time.filter(|time| !time.is_zero()),
            since: held.since,
            fed: held.fed,
        })
        .collect()
    }

    /// The holds no claim of another program goes over. One silent for longer than [SILENCE_MAX] isn't among them: the
    /// device ended it, and its program didn't ask since. `path_of` finds a level, `None` for one it can't place.
    pub(crate) fn standing(&self, path_of: impl Fn(&Place) -> Option<Vec<u32>>) -> Vec<Standing> {
        let now = self.clock.now();
        let lives = |held: &&Taken| {
            let time = held.time.unwrap_or_default().saturating_mul(2);
            let silence = now.saturating_duration_since(held.fed_at);
            held.standing && silence < time.max(SILENCE_MAX)
        };
        let standing = self.taken.iter().filter(lives);
        standing
            .map(|held| Standing {
                tunnel: held.tunnel,
                path: held.place.as_ref().and_then(&path_of),
                who: held.who.clone(),
                since: held.since,
            })
            .collect()
    }

    fn note(&mut self, mut taken: Taken) -> u32 {
        let own = |held: &Taken| held.tunnel == taken.tunnel;
        if self.taken.iter().filter(|held| own(held)).count() >= HOLDS_PER_TUNNEL_MAX
            && let Some(oldest) = self.taken.iter().position(own)
        {
            self.taken.remove(oldest);
        }
        self.last_id = self.last_id.wrapping_add(1);
        taken.id = self.last_id;
        self.taken.push(taken);
        self.last_id
    }

    /// All levels, also the ones asked for again.
    fn all(&mut self) -> impl Iterator<Item = &mut Taken> {
        let replaced = self.replaced.iter_mut().map(|before| &mut before.held);
        self.taken.iter_mut().chain(replaced)
    }

    /// The level `id`. An answer can come after its program asked for the level again.
    fn known(&mut self, id: u32) -> Option<&mut Taken> {
        self.all().find(|held| held.id == id)
    }

    /// Takes out what the level `id` replaced.
    fn replaced_by(&mut self, id: u32) -> Option<Taken> {
        let at = self.replaced.iter().position(|before| before.by == id)?;
        Some(self.replaced.remove(at).held)
    }

    fn opened(&mut self, id: u32) {
        if let Some(held) = self.known(id) {
            held.open = true;
            held.standing = true;
        }
    }

    /// The device granted `time` to the hold `id`, or at most this. `None`: it didn't say.
    fn timed(&mut self, id: u32, time: Option<Duration>) {
        if let Some(held) = self.known(id) {
            held.time = Some(time.unwrap_or_default());
            if let Some(time) = time {
                held.life.timed(time);
            }
        }
    }

    /// The device answered the sign of life that came through the hub at `asked_at`.
    fn heard(&mut self, id: u32, asked_at: Instant) {
        if let Some(held) = self.known(id) {
            held.life.heard(asked_at);
        }
    }

    /// The device granted the hold `id` again. When the one before ran out meanwhile, the level went to its safe state
    /// in between: what waited since then goes with that one.
    fn renewed(&mut self, id: u32) {
        let now = self.clock.now();
        if let Some(held) = self.known(id).filter(|held| held.life.is_over(now)) {
            held.life.lose();
            held.life = Arc::default();
        }
    }

    /// The device didn't disarm `id`, as far as the hub knows. Returns what tells it that the program is gone, when it is.
    fn goes_on(&mut self, id: u32) -> Option<(Vec<u8>, Asked)> {
        if let Some(held) = self.known(id) {
            held.ending = false;
            return None;
        }
        let (held, lowest) = self.left_behind(id)?;
        Some((held.lost(lowest)?, Asked::End(None)))
    }

    /// Takes out the level `id` of a program that left while it was disarmed.
    fn left_behind(&mut self, id: u32) -> Option<(Taken, Priority)> {
        let at = self.leaving.iter().position(|(held, _)| held.id == id)?;
        Some(self.leaving.remove(at))
    }

    /// The device ended the hold `id`.
    fn lost(&mut self, id: u32) {
        if let Some(held) = self.known(id) {
            held.life.lose();
        }
        self.forget(id);
    }

    /// The device answered for the level `id`, so its API is the one mounted now: what the program had there before in
    /// another API went with that module.
    fn outlived(&mut self, id: u32) {
        let Some(at) = self.taken.iter().position(|held| held.id == id) else {
            return;
        };
        let now = &self.taken[at];
        // the ones after it can be of a module that came since
        let before = self.taken[..at].iter();
        let before = before.filter(|held| held.is_at(now) && held.tags != now.tags);
        let gone: Vec<u32> = before.map(|held| held.id).collect();
        for id in gone {
            self.lost(id);
        }
    }

    /// What a call or write of `tunnel` with `seq`, built for `tags`, has to be asked as it goes out: whether the
    /// innermost hold of its program over each thing it `acts` on still lives. `None`: there is no hold over them. One
    /// that is over already isn't asked about, for what the program sends after a loss is a new command. `path_of`:
    /// where a level is.
    pub(crate) fn check(
        &self,
        (tunnel, seq): (u32, u32),
        queue: &Arc<TunnelQueue>,
        (acts, tags): (Acts, &Tags),
        path_of: impl Fn(&Place) -> Option<Vec<u32>>,
    ) -> Option<ForwardCheck> {
        let now = self.clock.now();
        let own = self
            .taken
            .iter()
            .filter(|held| held.tunnel == tunnel || self.past.contains(&(held.secret, tunnel)));
        let lives =
            |held: &&Taken| !held.ending && !held.life.is_over(now) && held.tags.agrees(tags);
        let over = own.filter(lives).map(|held| Over {
            level: held.place.as_ref().and_then(&path_of),
            life: held.life.clone(),
        });
        // a level that can't be placed may be any
        let reached =
            over.filter(|over| over.level.as_ref().is_none_or(|level| acts.reaches(level)));
        let holds: Vec<Over> = reached.collect();
        (!holds.is_empty())
            .then(|| life::check(acts, holds, self.clock.clone(), (queue.clone(), seq)))
    }

    /// Runs on a clock whose PC slept for what `slept` says.
    #[cfg(test)]
    pub(crate) fn sleep_for_test(&mut self, slept: Arc<std::sync::Mutex<Duration>>) {
        self.clock = HoldClock::with_sleep(slept);
    }

    pub(crate) fn is_empty(&self) -> bool {
        self.taken.is_empty()
    }

    /// The device refused to take the hold `id` again: the one before goes on, with the program that has it now. One
    /// that ended meanwhile doesn't.
    fn refused(&mut self, id: u32) {
        let before = self.replaced_by(id);
        let Some(refused) = self.known(id) else {
            return;
        };
        match before {
            Some(before) => {
                *refused = Taken {
                    tunnel: refused.tunnel,
                    ..before
                }
            }
            None => self.forget(id),
        }
    }

    /// Asks once for the longest time of a hold whose grant the hub didn't hear. Until the answer it stands however
    /// long its program is silent.
    fn ask_terms(&mut self, id: u32) -> Option<(Vec<u8>, Asked)> {
        let mut unheard = self.taken.iter_mut().filter(|held| held.time.is_none());
        let held = unheard.find(|held| held.id == id)?;
        let describe = held.request(Priority::NORMAL, HoldOpOwned::Describe)?;
        held.time = Some(Duration::MAX);
        Some((describe, Asked::Terms(id)))
    }

    fn forget(&mut self, id: u32) {
        self.taken.retain(|held| held.id != id);
        self.replaced.retain(|before| before.held.id != id);
    }

    fn take_out(&mut self, same: &Taken) -> Option<Taken> {
        let at = self.taken.iter().position(|held| held.is(same))?;
        Some(self.taken.remove(at))
    }

    /// `tunnel` sent a request of `priority`.
    fn used(&mut self, tunnel: u32, priority: Priority) {
        let lowest = self.lowest.entry(tunnel).or_insert(Priority::NORMAL);
        *lowest = priority.min(*lowest);
    }

    /// The program with `secret` asks through `tunnel`: all its levels go with this connection from now on, unless it is
    /// one the program left before. Returns the tunnel they go with.
    fn moved(&mut self, secret: Secret, tunnel: u32) -> u32 {
        let Some(from) = self.taken.iter().find(|held| held.secret == secret) else {
            return tunnel;
        };
        let from = from.tunnel;
        if from == tunnel || self.past.contains(&(secret, tunnel)) {
            return from;
        }
        self.past.push((secret, from));
        if let Some(lowest) = self.lowest.get(&from).copied() {
            self.used(tunnel, lowest);
        }
        for held in self.all().filter(|held| held.secret == secret) {
            held.tunnel = tunnel;
        }
        tunnel
    }
}

impl Taken {
    fn is_in(&self, of: Listed) -> bool {
        matches!(self.protocol, Protocol::Arming { .. }) == (of == Listed::Armed)
    }

    /// Whether it is the same level of the same program.
    fn is(&self, other: &Taken) -> bool {
        self.is_at(other) && self.tags == other.tags
    }

    /// Whether the same program has it at the same path, maybe in another API.
    fn is_at(&self, other: &Taken) -> bool {
        self.secret == other.secret && self.level == other.level
    }

    /// Tells the device that the program is gone. Seq placeholder in front.
    fn lost(&self, priority: Priority) -> Option<Vec<u8>> {
        match self.secret {
            Secret::Hold(token) => {
                let how = HoldEnd::Lost;
                self.request(priority, HoldOpOwned::End { token, how })
            }
            Secret::Arming(id) => self.disarm(priority, id, End::Lost),
        }
    }

    /// Ends the arming of the program `id`. Seq placeholder in front.
    fn disarm(&self, priority: Priority, id: ArmId, how: End) -> Option<Vec<u8>> {
        let (Protocol::Arming { mount }, Some(Place::Absolute(level))) =
            (self.protocol, &self.place)
        else {
            return None;
        };
        let args = DisarmArgs { id, how }.to_ww_bytes_owned().ok()?;
        let args = TailBytesOwned(args);
        let disarm = Spot {
            path: arming::call_path(level, mount, calls::DISARM),
            tags: self.tags.clone(),
        };
        disarm.request(priority, RequestKindOwned::Call { args })
    }

    /// Asks the device about this level. Seq placeholder in front.
    fn request(&self, priority: Priority, op: HoldOpOwned) -> Option<Vec<u8>> {
        RequestOwned {
            seq: UVlq32Backfill(0),
            priority: priority.to_wire(),
            context: None,
            path_kind: self.path.clone(),
            kind: self.tags.wrap(RequestKindOwned::from_hold(op)),
        }
        .to_ww_bytes_owned()
        .ok()
    }
}

/// A hold as a claim meets it.
pub(crate) struct Standing {
    pub(crate) tunnel: u32,
    /// `None`: it can be any level
    pub(crate) path: Option<Vec<u32>>,
    pub(crate) who: String,
    pub(crate) since: UnixMillis,
}

/// What `request`, whose bytes these are, says about a level: a hold request, or a call of the trait `Arming` in a level
/// that the program behind `tunnel` told the hub.
fn said<'t, 'r>(
    told: &'t Told,
    tunnel: u32,
    bytes: &[u8],
    request: &Request<'r>,
) -> Option<Said<'t, 'r>> {
    if let Some((level, call)) = told.call(tunnel, request) {
        let (id, act) = match call {
            ArmingCall::Arm { id, who } => (id, Act::Take(who)),
            ArmingCall::Ping { id } => (id, Act::Sign),
            ArmingCall::Disarm { id } => (id, Act::End),
        };
        let path = level.level.iter();
        let path = path.map(|n| ResourceIndex::new(UNib32(*n))).collect();
        return Some(Said {
            secret: Secret::Arming(id),
            protocol: Protocol::Arming { mount: level.mount },
            path: PathKindOwned::Absolute { path },
            place: Some(Place::Absolute(level.level.clone())),
            told: Some(level),
            act,
        });
    }
    let (token, act) = match request.kind.innermost().ok()?.hold()? {
        HoldOp::Take { token, who, .. } => (token, Act::Take(who)),
        HoldOp::Feed { token } => (token, Act::Sign),
        HoldOp::End { token, .. } => (token, Act::End),
        HoldOp::Values { token, .. } => (token, Act::Else),
        HoldOp::Describe | HoldOp::Unknown(_) => return None,
    };
    Some(Said {
        secret: Secret::Hold(token),
        protocol: Protocol::Hold,
        path: request.path_kind.make_owned().ok()?,
        place: target::target(bytes).ok().map(|target| target.place),
        told: None,
        act,
    })
}

/// Whether a request is only for who has the hold already: a sign of life, its values or its end. The device compares
/// the token, so no claim has to refuse it, and another program's changes nothing.
pub(crate) fn is_holders_own(request: &[u8]) -> bool {
    let Ok(request) = Request::from_ww_bytes(request) else {
        return false;
    };
    let kind = request.kind.innermost().ok();
    matches!(
        kind.and_then(|kind| kind.hold()),
        Some(HoldOp::Feed { .. } | HoldOp::Values { .. } | HoldOp::End { .. })
    )
}

/// Why the hub has nothing to say about a device's levels.
pub(crate) enum Unasked {
    NotOpen,
    NoAnswer,
}

impl From<Unasked> for NotEnded {
    fn from(e: Unasked) -> Self {
        match e {
            Unasked::NotOpen => NotEnded::UnknownId,
            Unasked::NoAnswer => NotEnded::NoAnswer,
        }
    }
}

impl Hub {
    /// `Holds::list`: the open ones on `key`. A device the hub doesn't hold open has none.
    pub(crate) async fn holds_on(&self, key: &str) -> Vec<HoldEntryOwned> {
        let held = self.levels_of(key, Listed::Held).await;
        let state = self.state.locked();
        held.into_iter()
            .map(|held| HoldEntryOwned {
                id: HoldId(held.id),
                path: held.path.map(|p| p.into_iter().map(UNib32).collect()),
                who: held.who,
                client: crate::client_entry(&state, held.tunnel),
                since: held.since,
                fed: held.fed,
            })
            .collect()
    }

    /// `Holds::end`: the device hears that the holder is lost, and says so.
    pub(crate) async fn end_hold(&self, key: &str, id: HoldId) -> Result<(), EndHoldErrorOwned> {
        let ask = |done| ToDevice::EndHold { id: id.0, done };
        match self.ask_open(key, ask).await {
            Ok(ended) => ended,
            Err(e) => Err(NotEnded::from(e).into()),
        }
    }

    /// The levels of the device `key` for a list, none for a device the hub doesn't hold open.
    pub(crate) async fn levels_of(&self, key: &str, of: Listed) -> Vec<Held> {
        let asked = self.ask_open(key, |reply| ToDevice::Levels { of, reply });
        asked.await.unwrap_or_default()
    }

    /// Asks the task of the device `key`, which isn't opened for it.
    pub(crate) async fn ask_open<T>(
        &self,
        key: &str,
        ask: impl FnOnce(oneshot::Sender<T>) -> ToDevice,
    ) -> Result<T, Unasked> {
        let slot = self.devices.locked().get(key).cloned();
        let slot = slot.ok_or(Unasked::NotOpen)?;
        let handle = slot.lock().await.clone().ok_or(Unasked::NotOpen)?;
        let (reply, answer) = oneshot::channel();
        if handle.tx.send(ask(reply)).is_err() {
            return Err(Unasked::NotOpen);
        }
        match tokio::time::timeout(ANSWER_TIMEOUT, answer).await {
            Ok(Ok(answer)) => Ok(answer),
            // the device closed meanwhile, or takes nothing
            Ok(Err(_)) | Err(_) => Err(Unasked::NoAnswer),
        }
    }
}

#[cfg(test)]
pub(crate) mod tests;
