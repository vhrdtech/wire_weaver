//! Holds of the programs behind the hub (SRV-118): the hub passes their signs of life on and never makes one. When a
//! program is gone, the hub drops what it still had queued and tells the device at once, instead of letting the hold
//! time run out.
//!
//! The hub sees the tokens of the holds pass. They stay in [Taken]: no list, log line or error carries one.

use std::collections::BTreeMap;
use std::sync::Arc;
use std::time::{Duration, Instant};

use tokio::sync::oneshot;
use wire_weaver::shrink_wrap::{
    DeserializeShrinkWrap, SerializeShrinkWrapOwned, UNib32, UVlq32Backfill,
};
use wire_weaver_client::internal::ForwardCheck;
use ww_client_server::hold::{
    HoldDescription, HoldEnd, HoldGranted, HoldOp, HoldOpOwned, HoldState, HoldToken, holder_name,
};
use ww_client_server::target::{self, Place};
use ww_client_server::{
    Event, EventKind, PathKindOwned, Priority, Request, RequestKindOwned, RequestOwned,
};
use ww_hub_api::{EndHoldErrorOwned, HoldEntryOwned, HoldId};
use ww_si::origins::UnixMillis;

use crate::Hub;
use crate::device::ToDevice;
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
    /// The lowest priority each connected program used: its loss is told with this one, so it overtakes none of its
    /// requests on the way
    lowest: BTreeMap<u32, Priority>,
    /// Tunnels a program with this token left for a newer one: what is still read from them takes no hold back
    past: Vec<(HoldToken, u32)>,
    clock: HoldClock,
    /// The id the last one got
    last_id: u32,
}

/// A hold a program took, as far as the hub heard. Without `Debug`: it has the token.
pub(crate) struct Taken {
    id: u32,
    /// The tunnel its last sign of life came through: a program that reconnects takes its holds along
    tunnel: u32,
    path: PathKindOwned,
    /// `path` as on the wire, to compare it
    level: Vec<u8>,
    token: HoldToken,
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
}

/// A request about a hold, to be matched with the device's answer.
pub(crate) enum Asked {
    /// With when, and the hold it replaces, which goes on when the device refuses
    Take(u32, Instant, Option<Box<Taken>>),
    Feed(u32, Instant),
    /// The program ends it: forgotten already, and back when the device refuses
    End(Option<Box<Taken>>),
    /// The hub asks for the longest hold time of the level
    Terms(u32),
    /// A person ends it through the hub's API
    ByHub {
        id: u32,
        done: oneshot::Sender<Result<(), EndHoldErrorOwned>>,
    },
}

/// An open hold for a list.
#[derive(Debug, PartialEq, Eq)]
pub(crate) struct Held {
    pub(crate) id: u32,
    pub(crate) tunnel: u32,
    /// `None`: the program named the level by its trait
    pub(crate) path: Option<Vec<u32>>,
    pub(crate) who: String,
    since: UnixMillis,
    fed: UnixMillis,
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
        let op = request.kind.hold()?;
        let path = request.path_kind.make_owned().ok()?;
        let level = path.to_ww_bytes_owned().ok()?;
        let place = target::target(bytes).ok().map(|target| target.place);
        let tunnel = match token_of(&request) {
            Some(token) => self.moved(token, tunnel),
            None => tunnel,
        };
        let asked_at = self.clock.now();
        let taken = |token, who: &str| Taken {
            id: 0,
            tunnel,
            path: path.clone(),
            level: level.clone(),
            token,
            who: holder_name(who).to_string(),
            open: false,
            standing: false,
            time: None,
            fed_at: asked_at,
            place: place.clone(),
            life: Arc::default(),
            since: now(),
            fed: now(),
        };
        match op {
            HoldOp::Take { token, who, .. } => {
                let mut taken = taken(token, who);
                taken.standing = true;
                taken.time = Some(Duration::ZERO);
                let before = self.take_out(token, &level);
                if let Some(before) = &before {
                    taken.since = before.since;
                    taken.time = before.time;
                    if !before.life.is_over(asked_at) {
                        taken.life = before.life.clone();
                    }
                }
                let id = self.note(taken);
                Some(Asked::Take(id, asked_at, before.map(Box::new)))
            }
            HoldOp::Feed { token } => {
                let known = self.taken.iter_mut().find(|held| held.is(token, &level));
                if let Some(held) = known {
                    held.fed = now();
                    held.fed_at = asked_at;
                    return Some(Asked::Feed(held.id, asked_at));
                }
                Some(Asked::Feed(self.note(taken(token, "")), asked_at))
            }
            HoldOp::End { token, .. } => {
                Some(Asked::End(self.take_out(token, &level).map(Box::new)))
            }
            HoldOp::Values { .. } | HoldOp::Describe | HoldOp::Unknown(_) => None,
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
        let event = Event::from_ww_bytes(event);
        let value = match event.as_ref().map(|event| &event.result) {
            Ok(Ok(EventKind::Value { data })) => Ok(data.0),
            Ok(Ok(_)) => Err("not an answer to a hold".to_string()),
            Ok(Err(e)) => Err(format!("{:?}", e.kind)),
            Err(e) => Err(format!("unreadable: {e:?}")),
        };
        let state = value.as_ref().ok().map(|v| HoldState::from_ww_bytes(v));
        let ended = matches!(
            state,
            Some(Ok(HoldState::Ended { .. } | HoldState::NotHeld))
        );
        match asked {
            Asked::Take(id, asked_at, before) => match value {
                Ok(granted) => {
                    self.opened(id);
                    let time = HoldGranted::from_ww_bytes(granted).ok();
                    let time = time.map(|g| Duration::from_millis(g.time.get().0.into()));
                    self.renewed(id);
                    self.timed(id, time);
                    self.heard(id, asked_at);
                }
                Err(_) => self.refused(id, before),
            },
            Asked::Feed(id, _) if ended => self.lost(id),
            Asked::Feed(id, asked_at) => {
                if matches!(state, Some(Ok(HoldState::Held))) {
                    self.opened(id);
                    self.heard(id, asked_at);
                    return self.ask_terms(id);
                }
            }
            Asked::Terms(id) => {
                let described = value.ok().map(HoldDescription::from_ww_bytes);
                let terms = described.and_then(Result::ok).and_then(|d| d.terms);
                let time = terms.map(|t| Duration::from_millis(t.time_max.get().0.into()));
                self.timed(id, time);
            }
            Asked::End(taken) => {
                if value.is_err() && here {
                    self.taken.extend(taken.map(|taken| *taken));
                }
            }
            Asked::ByHub { id, done } => {
                if ended {
                    self.lost(id);
                }
                let result = match value {
                    Ok(_) if ended => Ok(()),
                    Ok(_) => Err("the hold goes on".to_string()),
                    Err(why) => Err(why),
                };
                // whoever asked may be gone
                _ = done.send(result.map_err(|why| EndHoldErrorOwned::Refused { why }));
            }
        }
        None
    }

    /// No answer comes: the request never went out, or the device said nothing for long.
    pub(crate) fn unanswered(&mut self, asked: Asked, here: bool) {
        match asked {
            Asked::Take(..) | Asked::Feed(..) => {}
            Asked::Terms(id) => self.timed(id, None),
            Asked::End(taken) => {
                if here {
                    self.taken.extend(taken.map(|taken| *taken));
                }
            }
            // whoever asked may be gone
            Asked::ByHub { done, .. } => _ = done.send(Err(EndHoldErrorOwned::NoAnswer)),
        }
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
        let gone = self.taken.extract_if(.., |held| held.tunnel == tunnel);
        let mut gone: Vec<Taken> = gone.collect();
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
    }

    /// Whether a level is named by its trait: the order of the ends needs the device's API then.
    pub(crate) fn needs_api(&self) -> bool {
        let by_trait = |held: &Taken| matches!(held.place, Some(Place::Trait(..)));
        self.taken.iter().any(by_trait)
    }

    /// The request that ends the hold `id` as lost, `None` without such a hold.
    pub(crate) fn end(&self, id: u32) -> Option<Vec<u8>> {
        let held = self.taken.iter().find(|held| held.id == id)?;
        let lowest = self.lowest.get(&held.tunnel);
        held.lost(lowest.copied().unwrap_or(Priority::NORMAL))
    }

    /// The holds the device granted, as far as their programs asked about them.
    pub(crate) fn list(&self) -> Vec<Held> {
        let open = self.taken.iter().filter(|held| held.open);
        open.map(|held| Held {
            id: held.id,
            tunnel: held.tunnel,
            path: match &held.path {
                PathKindOwned::Absolute { path } => Some(path.iter().map(|n| n.get().0).collect()),
                _ => None,
            },
            who: held.who.clone(),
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

    fn opened(&mut self, id: u32) {
        if let Some(held) = self.taken.iter_mut().find(|held| held.id == id) {
            held.open = true;
            held.standing = true;
        }
    }

    /// The device granted `time` to the hold `id`, or at most this. `None`: it didn't say.
    fn timed(&mut self, id: u32, time: Option<Duration>) {
        if let Some(held) = self.taken.iter_mut().find(|held| held.id == id) {
            held.time = Some(time.unwrap_or_default());
            if let Some(time) = time {
                held.life.timed(time);
            }
        }
    }

    /// The device answered the sign of life that came through the hub at `asked_at`.
    fn heard(&self, id: u32, asked_at: Instant) {
        if let Some(held) = self.taken.iter().find(|held| held.id == id) {
            held.life.heard(asked_at);
        }
    }

    /// The device granted the hold `id` again. When the one before ran out meanwhile, the level went to its safe state
    /// in between: what waited since then goes with that one.
    fn renewed(&mut self, id: u32) {
        let now = self.clock.now();
        let renewed = self.taken.iter_mut().find(|held| held.id == id);
        if let Some(held) = renewed.filter(|held| held.life.is_over(now)) {
            held.life.lose();
            held.life = Arc::default();
        }
    }

    /// The device ended the hold `id`.
    fn lost(&mut self, id: u32) {
        if let Some(held) = self.taken.iter().find(|held| held.id == id) {
            held.life.lose();
        }
        self.forget(id);
    }

    /// What a call or write of `tunnel` with `seq` has to be asked as it goes out: whether the innermost hold of its
    /// program over each thing it `acts` on still lives. `None`: there is no hold over them. One that is over already
    /// isn't asked about, for what the program sends after a loss is a new command. `path_of`: where a level is.
    pub(crate) fn check(
        &self,
        (tunnel, seq): (u32, u32),
        queue: &Arc<TunnelQueue>,
        acts: Acts,
        path_of: impl Fn(&Place) -> Option<Vec<u32>>,
    ) -> Option<ForwardCheck> {
        let now = self.clock.now();
        let own = self
            .taken
            .iter()
            .filter(|held| held.tunnel == tunnel || self.past.contains(&(held.token, tunnel)));
        let over = own.filter(|held| !held.life.is_over(now)).map(|held| Over {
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

    /// The device refused to take the hold `id` again: the one `before` goes on, with the program that has it now.
    fn refused(&mut self, id: u32, before: Option<Box<Taken>>) {
        let Some(at) = self.taken.iter().position(|held| held.id == id) else {
            return;
        };
        let refused = self.taken.remove(at);
        self.taken.extend(before.map(|before| Taken {
            tunnel: refused.tunnel,
            ..*before
        }));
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
    }

    fn take_out(&mut self, token: HoldToken, level: &[u8]) -> Option<Taken> {
        let at = self.taken.iter().position(|held| held.is(token, level))?;
        Some(self.taken.remove(at))
    }

    /// `tunnel` sent a request of `priority`.
    fn used(&mut self, tunnel: u32, priority: Priority) {
        let lowest = self.lowest.entry(tunnel).or_insert(Priority::NORMAL);
        *lowest = priority.min(*lowest);
    }

    /// The program with `token` asks through `tunnel`: all its holds go with this connection from now on, unless it is
    /// one the program left before. Returns the tunnel they go with.
    fn moved(&mut self, token: HoldToken, tunnel: u32) -> u32 {
        let Some(from) = self.taken.iter().find(|held| held.token == token) else {
            return tunnel;
        };
        let from = from.tunnel;
        if from == tunnel || self.past.contains(&(token, tunnel)) {
            return from;
        }
        self.past.push((token, from));
        if let Some(lowest) = self.lowest.get(&from).copied() {
            self.used(tunnel, lowest);
        }
        for held in self.taken.iter_mut().filter(|held| held.token == token) {
            held.tunnel = tunnel;
        }
        tunnel
    }
}

impl Taken {
    fn is(&self, token: HoldToken, level: &[u8]) -> bool {
        self.token == token && self.level == level
    }

    /// Tells the device that the program is gone. Seq placeholder in front.
    fn lost(&self, priority: Priority) -> Option<Vec<u8>> {
        let op = HoldOpOwned::End {
            token: self.token,
            how: HoldEnd::Lost,
        };
        self.request(priority, op)
    }

    /// Asks the device about this level. Seq placeholder in front.
    fn request(&self, priority: Priority, op: HoldOpOwned) -> Option<Vec<u8>> {
        RequestOwned {
            seq: UVlq32Backfill(0),
            priority: priority.to_wire(),
            context: None,
            path_kind: self.path.clone(),
            kind: RequestKindOwned::from_hold(op),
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

/// The token a request about a hold carries.
fn token_of(request: &Request<'_>) -> Option<HoldToken> {
    match request.kind.hold()? {
        HoldOp::Take { token, .. }
        | HoldOp::Feed { token }
        | HoldOp::Values { token, .. }
        | HoldOp::End { token, .. } => Some(token),
        HoldOp::Describe | HoldOp::Unknown(_) => None,
    }
}

/// Whether a request is only for who has the hold already: a sign of life, its values or its end. The device compares
/// the token, so no claim has to refuse it, and another program's changes nothing.
pub(crate) fn is_holders_own(request: &[u8]) -> bool {
    let Ok(request) = Request::from_ww_bytes(request) else {
        return false;
    };
    matches!(
        request.kind.hold(),
        Some(HoldOp::Feed { .. } | HoldOp::Values { .. } | HoldOp::End { .. })
    )
}

/// Why the hub has nothing to say about a device's holds.
enum Unasked {
    NotOpen,
    NoAnswer,
}

impl Hub {
    /// `Holds::list`: the open ones on `key`. A device the hub doesn't hold open has none.
    pub(crate) async fn holds_on(&self, key: &str) -> Vec<HoldEntryOwned> {
        let asked = self.ask_open(key, |reply| ToDevice::Holds { reply }).await;
        let held = asked.unwrap_or_default();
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
            Err(Unasked::NotOpen) => Err(EndHoldErrorOwned::UnknownHold),
            Err(Unasked::NoAnswer) => Err(EndHoldErrorOwned::NoAnswer),
        }
    }

    /// Asks the task of the device `key`, which isn't opened for it.
    async fn ask_open<T>(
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
