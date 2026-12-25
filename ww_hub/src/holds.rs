//! Holds of the programs behind the hub (SRV-118): the hub passes their signs of life on and never makes one. When a
//! program is gone, the hub drops what it still had queued and tells the device at once, instead of letting the hold
//! time run out.
//!
//! The hub sees the tokens of the holds pass. They stay in [Taken]: no list, log line or error carries one.

use std::time::Duration;

use tokio::sync::oneshot;
use wire_weaver::shrink_wrap::{
    DeserializeShrinkWrap, SerializeShrinkWrapOwned, UNib32, UVlq32Backfill,
};
use ww_client_server::hold::{HoldEnd, HoldOp, HoldOpOwned, HoldState, HoldToken, holder_name};
use ww_client_server::{
    Event, EventKind, PathKindOwned, Priority, Request, RequestKind, RequestKindOwned, RequestOwned,
};
use ww_hub_api::{EndHoldErrorOwned, HoldEntryOwned, HoldId};
use ww_si::origins::UnixMillis;

use crate::Hub;
use crate::device::ToDevice;
use crate::locked::Locked;

/// Holds remembered for one program; the oldest is forgotten for a new one, and ends by its time then.
const HOLDS_PER_TUNNEL_MAX: usize = 64;

/// How long a program that asks about holds waits for the device.
const ANSWER_TIMEOUT: Duration = Duration::from_secs(5);

/// The holds taken through the hub on one device, each known by its token and its level: a program has one token for
/// all its holds on a device.
#[derive(Default)]
pub(crate) struct Holds {
    taken: Vec<Taken>,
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
    /// The lowest priority the program used since: its loss is told with this one, so it overtakes none of its
    /// requests on the way
    lowest: Priority,
    /// The device said so
    open: bool,
    since: UnixMillis,
    fed: UnixMillis,
}

/// A request about a hold, to be matched with the device's answer.
pub(crate) enum Asked {
    Take(u32),
    Feed(u32),
    /// The program ends it: forgotten already, and back when the device refuses
    End(Option<Box<Taken>>),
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
    pub(crate) fn sent(&mut self, tunnel: u32, request: &[u8]) -> Option<Asked> {
        let request = Request::from_ww_bytes(request).ok()?;
        let priority = Priority::from_wire(request.priority);
        for held in self.taken.iter_mut().filter(|held| held.tunnel == tunnel) {
            held.lowest = held.lowest.min(priority);
        }
        let RequestKind::Hold { op } = &request.kind else {
            return None;
        };
        let op = op.read().ok()?;
        let path = request.path_kind.make_owned().ok()?;
        let level = path.to_ww_bytes_owned().ok()?;
        if let HoldOp::Take { token, .. }
        | HoldOp::Feed { token }
        | HoldOp::Values { token, .. }
        | HoldOp::End { token, .. } = &op
        {
            self.moved(*token, tunnel, priority);
        }
        let taken = |token, who: &str| Taken {
            id: 0,
            tunnel,
            path: path.clone(),
            level: level.clone(),
            token,
            who: holder_name(who).to_string(),
            lowest: priority.min(Priority::NORMAL),
            open: false,
            since: now(),
            fed: now(),
        };
        match op {
            HoldOp::Take { token, who, .. } => {
                let mut taken = taken(token, who);
                if let Some(before) = self.take_out(token, &level) {
                    taken.since = before.since;
                    taken.lowest = taken.lowest.min(before.lowest);
                }
                Some(Asked::Take(self.note(taken)))
            }
            HoldOp::Feed { token } => {
                let known = self.taken.iter_mut().find(|held| held.is(token, &level));
                if let Some(held) = known {
                    held.fed = now();
                    return Some(Asked::Feed(held.id));
                }
                Some(Asked::Feed(self.note(taken(token, ""))))
            }
            HoldOp::End { token, .. } => {
                Some(Asked::End(self.take_out(token, &level).map(Box::new)))
            }
            HoldOp::Values { .. } | HoldOp::Describe | HoldOp::Unknown(_) => None,
        }
    }

    /// The device answered with `event`. `here`: the program that asked is still connected.
    pub(crate) fn answered(&mut self, asked: Asked, event: &[u8], here: bool) {
        let event = Event::from_ww_bytes(event);
        let value = match event.as_ref().map(|event| &event.result) {
            Ok(Ok(EventKind::Value { data })) => Ok(data.0),
            Ok(Ok(_)) => Err("not an answer to a hold".to_string()),
            Ok(Err(e)) => Err(format!("{:?}", e.kind)),
            Err(e) => Err(format!("unreadable: {e:?}")),
        };
        let state = value.as_ref().ok().map(|v| HoldState::from_ww_bytes(*v));
        let ended = matches!(
            state,
            Some(Ok(HoldState::Ended { .. } | HoldState::NotHeld))
        );
        match asked {
            Asked::Take(id) => match value {
                Ok(_) => self.opened(id),
                Err(_) => self.forget(id),
            },
            Asked::Feed(id) if ended => self.forget(id),
            Asked::Feed(id) => {
                if matches!(state, Some(Ok(HoldState::Held))) {
                    self.opened(id);
                }
            }
            Asked::End(taken) => {
                if value.is_err() && here {
                    self.taken.extend(taken.map(|taken| *taken));
                }
            }
            Asked::ByHub { id, done } => {
                if ended {
                    self.forget(id);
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
    }

    /// No answer comes: the request never went out, or the device said nothing for long.
    pub(crate) fn unanswered(&mut self, asked: Asked, here: bool) {
        match asked {
            Asked::Take(_) | Asked::Feed(_) => {}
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
    /// have one priority, so they stay in this order.
    pub(crate) fn left(&mut self, tunnel: u32) -> Vec<Vec<u8>> {
        let gone = self.taken.extract_if(.., |held| held.tunnel == tunnel);
        let mut gone: Vec<Taken> = gone.collect();
        gone.sort_by_key(|held| std::cmp::Reverse(held.depth()));
        let lowest = gone.iter().map(|held| held.lowest).min();
        let lowest = lowest.unwrap_or(Priority::NORMAL);
        gone.iter().filter_map(|held| held.lost(lowest)).collect()
    }

    /// `tunnel` goes with the hub, not with its program: the program feeds its holds through the next hub, or their
    /// time runs out.
    pub(crate) fn handed_on(&mut self, tunnel: u32) {
        self.taken.retain(|held| held.tunnel != tunnel);
    }

    /// The request that ends the hold `id` as lost, `None` without such a hold.
    pub(crate) fn end(&self, id: u32) -> Option<Vec<u8>> {
        let held = self.taken.iter().find(|held| held.id == id)?;
        held.lost(held.lowest)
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
        }
    }

    fn forget(&mut self, id: u32) {
        self.taken.retain(|held| held.id != id);
    }

    fn take_out(&mut self, token: HoldToken, level: &[u8]) -> Option<Taken> {
        let at = self.taken.iter().position(|held| held.is(token, level))?;
        Some(self.taken.remove(at))
    }

    /// The program with `token` asks through `tunnel`: all its holds go with this connection from now on.
    fn moved(&mut self, token: HoldToken, tunnel: u32, priority: Priority) {
        for held in self.taken.iter_mut().filter(|held| held.token == token) {
            held.tunnel = tunnel;
            held.lowest = held.lowest.min(priority);
        }
    }
}

impl Taken {
    fn is(&self, token: HoldToken, level: &[u8]) -> bool {
        self.token == token && self.level == level
    }

    /// How far below the root the level is, 0 when only its trait is known: the device itself then takes the levels
    /// under it first.
    fn depth(&self) -> usize {
        match &self.path {
            PathKindOwned::Absolute { path } => path.len(),
            _ => 0,
        }
    }

    /// Tells the device that the program is gone. Seq placeholder in front.
    fn lost(&self, priority: Priority) -> Option<Vec<u8>> {
        let op = HoldOpOwned::End {
            token: self.token,
            how: HoldEnd::Lost,
        };
        RequestOwned {
            seq: UVlq32Backfill(0),
            priority: priority.to_wire(),
            context: None,
            path_kind: self.path.clone(),
            kind: RequestKindOwned::Hold { op: Box::new(op) },
        }
        .to_ww_bytes_owned()
        .ok()
    }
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
