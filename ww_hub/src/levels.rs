//! The levels that programs behind the hub arm through the trait `Arming` (SRV-122, [arming](crate::arming)): the hub
//! passes their pings on and never makes one. When a program is gone, the hub drops what it still had queued and tells
//! the device at once, instead of letting the time run out.
//!
//! The hub sees the ids of the programs pass. They stay in [Taken]: no list, log line or error carries one.

use std::collections::BTreeMap;
use std::sync::Arc;
use std::time::{Duration, Instant};

use tokio::sync::oneshot;
use wire_weaver::shrink_wrap::tail_bytes::TailBytesOwned;
use wire_weaver::shrink_wrap::{DeserializeShrinkWrap, SerializeShrinkWrapOwned};
use wire_weaver_client::internal::ForwardCheck;
use ww_arming::calls::{self, DisarmArgs};
use ww_arming::{ArmId, End, Granted, NotArmed};
use ww_client_server::terms::holder_name;
use ww_client_server::{Event, EventKind, Priority, Request, RequestKindOwned};
use ww_hub_api::DisarmErrorOwned;
use ww_si::origins::UnixMillis;

use crate::Hub;
use crate::arming::{self, ArmingCall, LEVELS_PER_TUNNEL_MAX, Told, ToldLevel};
use crate::device::ToDevice;
use crate::envelope;
use crate::in_slot::{Spot, Tags};
use crate::locked::Locked;
use crate::tunnel::TunnelQueue;
pub(crate) use acts::Acts;
use life::{LevelClock, Life, Over};

mod acts;
mod life;

/// How long a program that asks about levels waits for the device.
const ANSWER_TIMEOUT: Duration = Duration::from_secs(5);

/// How long after its last ping an armed level stands in the way of a claim, or twice its time where that is longer:
/// the device ended it by then.
const SILENCE_MAX: Duration = Duration::from_secs(10);

/// The levels armed through the hub on one device, each known by its id and its path: a program has one id for all its
/// levels on a device.
#[derive(Default)]
pub(crate) struct Levels {
    taken: Vec<Taken>,
    /// What a request replaced that takes a level again, until its answer: one of [Levels::taken] goes on as this when
    /// the device refuses
    replaced: Vec<Replaced>,
    /// Levels whose programs left before the device answered their disarm, with the priority of their loss: it is told
    /// when the device doesn't disarm them
    leaving: Vec<(Taken, Priority)>,
    /// The lowest priority each connected program used: its loss is told with this one, so it overtakes none of its
    /// requests on the way
    lowest: BTreeMap<u32, Priority>,
    /// Tunnels a program with this id left for a newer one: what is still read from them takes no level back
    past: Vec<(ArmId, u32)>,
    /// Which levels the programs arm: only their calls there are read
    told: Told,
    clock: LevelClock,
    /// The id the last one got
    last_id: u32,
}

/// What the device's answer to a ping or a disarm says.
enum Heard {
    Open,
    Over,
    Else,
}

impl Heard {
    fn from_answer(answer: &[u8]) -> Self {
        match Result::<(), NotArmed>::from_ww_bytes(answer) {
            Ok(Ok(())) => Heard::Open,
            Ok(Err(NotArmed::Ended(_) | NotArmed::UnknownId)) => Heard::Over,
            _ => Heard::Else,
        }
    }

    /// Whether the answer to a disarm says that the level is over. It is answered with nothing when it worked.
    fn is_ended(answer: &[u8]) -> bool {
        matches!(Self::from_answer(answer), Heard::Open | Heard::Over)
    }
}

/// The time granted with a level.
fn granted(answer: &[u8]) -> Option<Duration> {
    let time = Granted::from_ww_bytes(answer).ok()?.time;
    Some(Duration::from_millis(time.get().0.into()))
}

/// What a request does to a level.
enum Act<'r> {
    /// Armed for the program with this name
    Arm(&'r str),
    Ping,
    Disarm,
}

/// A level a program armed, as far as the hub heard. Without `Debug`: it has the secret.
pub(crate) struct Taken {
    id: u32,
    /// The tunnel its last ping came through: a program that reconnects takes its levels along
    tunnel: u32,
    /// Its path from the device's root
    level: Vec<u32>,
    /// The item id of the trait in it
    mount: u32,
    /// The APIs its program has it in, where it is in a mount slot: once another module is there, it is another level
    tags: Tags,
    /// The secret of its program
    secret: ArmId,
    who: String,
    /// The device said so
    open: bool,
    /// Its program asked for it or the device said so, not only a ping: no claim of another program goes over
    /// it
    standing: bool,
    /// The time the device granted, or the one its program told. Zero where the hub knows neither
    time: Duration,
    /// The last ping through the hub
    fed_at: Instant,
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

/// A request about an armed level, to be matched with the device's answer.
pub(crate) enum Asked {
    /// With when. What it replaces goes on when the device refuses
    Arm(u32, Instant),
    Ping(u32, Instant),
    /// The program disarms it: free once the device says so, armed as before when it refuses, and lost when the program
    /// is gone by then
    Disarm(u32),
    /// The program disarms it without an answer, or the hub tells that it is lost: forgotten already
    Gone,
    /// A person disarms it through the hub's API
    ByHub {
        id: u32,
        done: oneshot::Sender<Result<(), DisarmErrorOwned>>,
    },
}

impl Asked {
    /// The level it is about, `None` for one that is forgotten already.
    fn level(&self) -> Option<u32> {
        match self {
            Asked::Arm(id, _)
            | Asked::Ping(id, _)
            | Asked::Disarm(id)
            | Asked::ByHub { id, .. } => Some(*id),
            Asked::Gone => None,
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

impl From<NotEnded> for DisarmErrorOwned {
    fn from(e: NotEnded) -> Self {
        match e {
            NotEnded::UnknownId => DisarmErrorOwned::UnknownId,
            NotEnded::NoAnswer => DisarmErrorOwned::NoAnswer,
            NotEnded::Refused(why) => DisarmErrorOwned::Refused { why },
        }
    }
}

/// An armed level for a list.
#[derive(Debug, PartialEq, Eq)]
pub(crate) struct Held {
    pub(crate) id: u32,
    pub(crate) tunnel: u32,
    pub(crate) path: Vec<u32>,
    pub(crate) who: String,
    /// The time in force, where the hub knows it
    pub(crate) time: Option<Duration>,
    pub(crate) since: UnixMillis,
    pub(crate) fed: UnixMillis,
}

fn now() -> UnixMillis {
    UnixMillis::from_raw(crate::unix_ms())
}

impl Levels {
    /// Notes what a request of `tunnel` does to a level it told of. Give what it returns to [Levels::answered] with the
    /// device's answer.
    pub(crate) fn sent(&mut self, tunnel: u32, bytes: &[u8]) -> Option<Asked> {
        let request = Request::from_ww_bytes(bytes).ok()?;
        let priority = Priority::from_wire(request.priority);
        self.used(tunnel, priority);
        let (told, call) = self.told.call(tunnel, &request)?;
        let (secret, act) = match call {
            ArmingCall::Arm { id, who } => (id, Act::Arm(who)),
            ArmingCall::Ping { id } => (id, Act::Ping),
            ArmingCall::Disarm { id } => (id, Act::Disarm),
        };
        let asked_at = self.clock.now();
        let life = Arc::<Life>::default();
        if let Some(time) = told.time {
            life.timed(time);
        }
        let mut taken = Taken {
            id: 0,
            tunnel,
            level: told.level.clone(),
            mount: told.mount,
            tags: Tags::of(&request.kind),
            secret,
            who: told.who.clone(),
            open: false,
            standing: false,
            time: told.time.unwrap_or_default(),
            fed_at: asked_at,
            life,
            since: now(),
            fed: now(),
            ending: false,
        };
        taken.tunnel = self.moved(secret, tunnel);
        // it is back
        self.leaving.retain(|(held, _)| !held.is(&taken));
        match act {
            Act::Arm(who) => {
                taken.who = holder_name(who).to_string();
                taken.standing = true;
                taken.time = Duration::ZERO;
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
                Some(Asked::Arm(id, asked_at))
            }
            Act::Ping => {
                let mut known = self.taken.iter_mut();
                let known = known.find(|held| held.is(&taken));
                if let Some(held) = known {
                    held.fed = now();
                    held.fed_at = asked_at;
                    return Some(Asked::Ping(held.id, asked_at));
                }
                Some(Asked::Ping(self.note(taken), asked_at))
            }
            // without a seq no answer comes
            Act::Disarm if request.seq.0 == 0 => {
                _ = self.take_out(&taken);
                Some(Asked::Gone)
            }
            Act::Disarm => {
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
        }
    }

    /// The program behind `tunnel` arms this level: from now on its calls of the trait there are known.
    pub(crate) fn tell(&mut self, tunnel: u32, level: ToldLevel) {
        self.told.tell(tunnel, level);
    }

    /// Whether a request of `tunnel` is only for who has armed the level already, a ping or its end: the
    /// device compares the id, so no claim has to refuse it.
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

    /// The device answered with `event`. Returns a request of the hub's own that this calls for, with a seq placeholder
    /// in front.
    pub(crate) fn answered(&mut self, asked: Asked, event: &[u8]) -> Option<(Vec<u8>, Asked)> {
        // the module with the level is gone, and nothing ran
        let is_changed = envelope::is_mount_changed(event);
        let event = Event::from_ww_bytes(event);
        let value = match event.as_ref().map(|event| &event.result) {
            Ok(Ok(EventKind::Value { data })) => Ok(data.0),
            Ok(Ok(_)) => Err("not an answer to a call".to_string()),
            Ok(Err(e)) => Err(format!("{:?}", e.kind)),
            Err(e) => Err(format!("unreadable: {e:?}")),
        };
        if value.is_ok()
            && let Some(id) = asked.level()
        {
            self.outlived(id);
        }
        match asked {
            Asked::Arm(id, _) if is_changed => {
                _ = self.replaced_by(id);
                self.lost(id);
            }
            Asked::Ping(id, _) if is_changed => self.lost(id),
            Asked::Arm(id, asked_at) => match value {
                Ok(answer) => {
                    _ = self.replaced_by(id);
                    self.opened(id);
                    self.renewed(id);
                    self.timed(id, granted(answer));
                    self.heard(id, asked_at);
                }
                Err(_) => self.refused(id),
            },
            Asked::Ping(id, asked_at) => match value.map_or(Heard::Else, Heard::from_answer) {
                Heard::Open => {
                    self.opened(id);
                    self.heard(id, asked_at);
                }
                Heard::Over => self.lost(id),
                Heard::Else => {}
            },
            Asked::Disarm(id) => {
                let is_ended = value.is_ok_and(Heard::is_ended);
                if !is_ended && !is_changed {
                    return self.goes_on(id);
                }
                self.forget(id);
                _ = self.left_behind(id);
            }
            Asked::Gone => {}
            Asked::ByHub { id, done } => {
                let ended = value.as_ref().is_ok_and(|answer| Heard::is_ended(answer));
                let ended = ended || is_changed;
                if ended {
                    self.lost(id);
                }
                let result = match value {
                    _ if ended => Ok(()),
                    Ok(_) => Err("the device goes on for the program".to_string()),
                    Err(why) => Err(why),
                };
                // they may be gone
                _ = done.send(result.map_err(|why| NotEnded::Refused(why).into()));
            }
        }
        None
    }

    /// No answer comes: the request never went out, or the device said nothing for long. Returns a request as
    /// [Holds::answered] does.
    pub(crate) fn unanswered(&mut self, asked: Asked) -> Option<(Vec<u8>, Asked)> {
        match asked {
            Asked::Arm(id, _) => _ = self.replaced_by(id),
            Asked::Ping(..) | Asked::Gone => {}
            Asked::Disarm(id) => return self.goes_on(id),
            Asked::ByHub { done, .. } => _ = done.send(Err(NotEnded::NoAnswer.into())),
        }
        None
    }

    /// `tunnel` is gone: the requests that tell the device its levels are lost, a level before the ones above it. All
    /// have one priority, so they stay in this order.
    pub(crate) fn left(&mut self, tunnel: u32) -> Vec<Vec<u8>> {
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
        gone.sort_by_key(|held| std::cmp::Reverse(held.level.len()));
        gone.iter().filter_map(|held| held.lost(lowest)).collect()
    }

    /// `tunnel` goes with the hub, not with its program: the program pings its levels through the next hub, or
    /// their time runs out.
    pub(crate) fn handed_on(&mut self, tunnel: u32) {
        self.taken.retain(|held| held.tunnel != tunnel);
        self.replaced.retain(|before| before.held.tunnel != tunnel);
        self.told.forget(tunnel);
    }

    /// The request with which a person disarms the level `id`. `None` without such a level.
    pub(crate) fn end(&self, id: u32) -> Option<Vec<u8>> {
        let held = self.taken.iter().find(|held| held.id == id)?;
        let lowest = self.lowest.get(&held.tunnel);
        let lowest = lowest.copied().unwrap_or(Priority::NORMAL);
        held.disarm(lowest, End::Stopped)
    }

    /// The levels the device armed for programs that told the hub of them.
    pub(crate) fn open(&self) -> Vec<Held> {
        let open = self.taken.iter().filter(|held| held.open);
        open.map(|held| Held {
            id: held.id,
            tunnel: held.tunnel,
            path: held.level.clone(),
            who: held.who.clone(),
            time: Some(held.time).filter(|time| !time.is_zero()),
            since: held.since,
            fed: held.fed,
        })
        .collect()
    }

    /// The levels no claim of another program goes over. One silent for longer than [SILENCE_MAX] isn't among them: the
    /// device ended it, and its program didn't ask since.
    pub(crate) fn standing(&self) -> Vec<Standing> {
        let now = self.clock.now();
        let lives = |held: &&Taken| {
            let silence = now.saturating_duration_since(held.fed_at);
            held.standing && silence < held.time.saturating_mul(2).max(SILENCE_MAX)
        };
        let standing = self.taken.iter().filter(lives);
        standing
            .map(|held| Standing {
                tunnel: held.tunnel,
                path: held.level.clone(),
                who: held.who.clone(),
                since: held.since,
            })
            .collect()
    }

    fn note(&mut self, mut taken: Taken) -> u32 {
        let own = |held: &Taken| held.tunnel == taken.tunnel;
        if self.taken.iter().filter(|held| own(held)).count() >= LEVELS_PER_TUNNEL_MAX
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

    /// The device granted `time` to the level `id`. `None`: it didn't say.
    fn timed(&mut self, id: u32, time: Option<Duration>) {
        if let Some(held) = self.known(id) {
            held.time = time.unwrap_or_default();
            if let Some(time) = time {
                held.life.timed(time);
            }
        }
    }

    /// The device answered the ping that came through the hub at `asked_at`.
    fn heard(&mut self, id: u32, asked_at: Instant) {
        if let Some(held) = self.known(id) {
            held.life.heard(asked_at);
        }
    }

    /// The device granted the level `id` again. When the one before ran out meanwhile, the level went to its safe state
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
        Some((held.lost(lowest)?, Asked::Gone))
    }

    /// Takes out the level `id` of a program that left while it was disarmed.
    fn left_behind(&mut self, id: u32) -> Option<(Taken, Priority)> {
        let at = self.leaving.iter().position(|(held, _)| held.id == id)?;
        Some(self.leaving.remove(at))
    }

    /// The device ended the level `id`.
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
    /// innermost level of its program over each thing it `acts` on is still armed. `None`: it has none over them. One
    /// that is over already isn't asked about, for what the program sends after a loss is a new command.
    pub(crate) fn check(
        &self,
        (tunnel, seq): (u32, u32),
        queue: &Arc<TunnelQueue>,
        (acts, tags): (Acts, &Tags),
    ) -> Option<ForwardCheck> {
        let now = self.clock.now();
        let own = self
            .taken
            .iter()
            .filter(|held| held.tunnel == tunnel || self.past.contains(&(held.secret, tunnel)));
        let lives =
            |held: &&Taken| !held.ending && !held.life.is_over(now) && held.tags.agrees(tags);
        let over = own.filter(lives).map(|held| Over {
            level: held.level.clone(),
            life: held.life.clone(),
        });
        let levels: Vec<Over> = over.filter(|over| acts.reaches(&over.level)).collect();
        (!levels.is_empty())
            .then(|| life::check(acts, levels, self.clock.clone(), (queue.clone(), seq)))
    }

    /// Runs on a clock whose PC slept for what `slept` says.
    #[cfg(test)]
    pub(crate) fn sleep_for_test(&mut self, slept: Arc<std::sync::Mutex<Duration>>) {
        self.clock = LevelClock::with_sleep(slept);
    }

    pub(crate) fn is_empty(&self) -> bool {
        self.taken.is_empty()
    }

    /// The device refused to arm the level `id` again: the one before goes on, with the program that has it now. One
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
    fn moved(&mut self, secret: ArmId, tunnel: u32) -> u32 {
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
        self.disarm(priority, End::Lost)
    }

    /// Ends the arming of the program. Seq placeholder in front.
    fn disarm(&self, priority: Priority, how: End) -> Option<Vec<u8>> {
        let id = self.secret;
        let args = DisarmArgs { id, how }.to_ww_bytes_owned().ok()?;
        let args = TailBytesOwned(args);
        let disarm = Spot {
            path: arming::call_path(&self.level, self.mount, calls::DISARM),
            tags: self.tags.clone(),
        };
        disarm.request(priority, RequestKindOwned::Call { args })
    }
}

/// An armed level as a claim meets it.
pub(crate) struct Standing {
    pub(crate) tunnel: u32,
    pub(crate) path: Vec<u32>,
    pub(crate) who: String,
    pub(crate) since: UnixMillis,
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
    /// The levels of the device `key` for a list, none for a device the hub doesn't hold open.
    pub(crate) async fn levels_of(&self, key: &str) -> Vec<Held> {
        let asked = self.ask_open(key, |reply| ToDevice::Levels { reply });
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
