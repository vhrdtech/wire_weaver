//! Levels armed through the trait `ww_arming::Arming` (SRV-122), as far as the programs behind the hub say so. An arming
//! call is an ordinary call: the hub knows one only by its path, and the client library tells the hub which levels its
//! program arms (`Armed::tell` of the hub's API). The hub never makes a ping, and no list, log line or error has an id.

use std::time::Duration;

use crate::Hub;
use crate::device::ToDevice;
use crate::holds::{Listed, NotEnded};
use crate::locked::Locked;

use wire_weaver::shrink_wrap::{DeserializeShrinkWrap, UNib32};
use ww_arming::ArmId;
use ww_arming::calls::{self, ArmArgs, DisarmArgs, PingArgs};
use ww_client_server::{PathKind, Request, RequestKind};
use ww_hub_api::{ArmedEntryOwned, ArmedId, DisarmErrorOwned, TellError, TraitIdOwned};
use ww_si::Millis;

/// Levels remembered for one program; the oldest is forgotten for a new one, and its pings pass as ordinary calls then.
pub(crate) const LEVELS_PER_TUNNEL_MAX: usize = 64;

/// A level a program arms, as it told the hub.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct ToldLevel {
    /// From the device's root.
    pub(crate) level: Vec<u32>,
    /// The item id of the trait in the level.
    pub(crate) mount: u32,
    /// The program's name.
    pub(crate) who: String,
    /// The time in force, `None` when the program doesn't know it yet.
    pub(crate) time: Option<Duration>,
}

/// What the programs told of one device, each with its tunnel: what one tells changes nothing for another one's calls.
#[derive(Default)]
pub(crate) struct Told(Vec<(u32, ToldLevel)>);

/// One of the trait's calls.
pub(crate) enum ArmingCall<'r> {
    Arm { id: ArmId, who: &'r str },
    Ping { id: ArmId },
    Disarm { id: ArmId },
}

impl Told {
    /// The program behind `tunnel` arms this level, or tells it again.
    pub(crate) fn tell(&mut self, tunnel: u32, told: ToldLevel) {
        let own = |(of, _): &(u32, ToldLevel)| *of == tunnel;
        self.0.retain(|one| !own(one) || one.1.level != told.level);
        if self.0.iter().filter(|one| own(one)).count() >= LEVELS_PER_TUNNEL_MAX
            && let Some(oldest) = self.0.iter().position(own)
        {
            self.0.remove(oldest);
        }
        self.0.push((tunnel, told));
    }

    /// `tunnel` is gone.
    pub(crate) fn forget(&mut self, tunnel: u32) {
        self.0.retain(|(of, _)| *of != tunnel);
    }

    /// The arming call `request` of `tunnel` is, with its level. `None` for any other request, also for one whose
    /// arguments can't be read: the device refuses that.
    pub(crate) fn call<'s, 'r>(
        &'s self,
        tunnel: u32,
        request: &Request<'r>,
    ) -> Option<(&'s ToldLevel, ArmingCall<'r>)> {
        let (PathKind::Absolute { path }, RequestKind::Call { args }) =
            (&request.path_kind, &request.kind)
        else {
            return None;
        };
        if self.0.is_empty() {
            return None;
        }
        let path: Vec<u32> = path
            .iter()
            .map(|index| index.ok().map(|index| index.get().0))
            .collect::<Option<_>>()?;
        let (method, mount) = path.split_last()?;
        let (item, level) = mount.split_last()?;
        let mut told = self.0.iter().filter(|(of, _)| *of == tunnel);
        let (_, told) = told.find(|(_, told)| told.mount == *item && told.level == level)?;
        let call = match *method {
            calls::ARM => {
                let args = ArmArgs::from_ww_bytes(args.0).ok()?;
                ArmingCall::Arm {
                    id: args.id,
                    who: args.take.who,
                }
            }
            calls::PING => ArmingCall::Ping {
                id: PingArgs::from_ww_bytes(args.0).ok()?.id,
            },
            calls::DISARM => ArmingCall::Disarm {
                id: DisarmArgs::from_ww_bytes(args.0).ok()?.id,
            },
            _ => return None,
        };
        Some((told, call))
    }
}

/// The trait whose calls [Told::call] reads: another line of its wire version has other ones.
fn is_known(of: &TraitIdOwned) -> bool {
    let known = ww_arming::WIRE;
    of.crate_id == "ww_arming" && of.name == "Arming" && of.wire.line == known.line
}

impl Hub {
    /// `Armed::tell` of the connection `client`, for the connections of its program to the device `key`.
    pub(crate) async fn tell(
        &self,
        client: u32,
        key: &str,
        of: &TraitIdOwned,
        level: ToldLevel,
    ) -> Result<(), TellError> {
        if !is_known(of) {
            return Err(TellError::UnknownTrait);
        }
        let tunnels = {
            let state = self.state.locked();
            let owner = crate::owner_of(&state, client);
            let ids = state.clients.keys().copied();
            ids.filter(|id| crate::owner_of(&state, *id) == owner)
                .collect()
        };
        let ask = |reply| ToDevice::Tell {
            tunnels,
            level,
            reply,
        };
        match self.ask_open(key, ask).await {
            Ok(true) => Ok(()),
            Ok(false) | Err(_) => Err(TellError::NotConnected),
        }
    }

    /// `Armed::list`: the ones on `key`.
    pub(crate) async fn armed_on(&self, key: &str) -> Vec<ArmedEntryOwned> {
        let armed = self.levels_of(key, Listed::Armed).await;
        let state = self.state.locked();
        let armed = armed.into_iter().map(|armed| ArmedEntryOwned {
            id: ArmedId(armed.id),
            // an armed level is always known by its path
            path: armed
                .path
                .unwrap_or_default()
                .into_iter()
                .map(UNib32)
                .collect(),
            who: armed.who,
            time: armed.time.map(millis),
            client: crate::client_entry(&state, armed.tunnel),
            since: armed.since,
            pinged: armed.fed,
        });
        armed.collect()
    }

    /// `Armed::disarm`: the device hears that a person stopped the program, and says so.
    pub(crate) async fn disarm(&self, key: &str, id: ArmedId) -> Result<(), DisarmErrorOwned> {
        let ask = |done| ToDevice::Disarm { id: id.0, done };
        match self.ask_open(key, ask).await {
            Ok(ended) => ended,
            Err(e) => Err(NotEnded::from(e).into()),
        }
    }
}

/// The time of an arming, which is at most a `u32` of milliseconds on the wire.
fn millis(time: Duration) -> Millis<UNib32> {
    Millis::new(UNib32(u32::try_from(time.as_millis()).unwrap_or(u32::MAX)))
}

/// The path of a call of the trait mounted at `mount` in `level`.
pub(crate) fn call_path(level: &[u32], mount: u32, method: u32) -> Vec<u32> {
    level.iter().copied().chain([mount, method]).collect()
}

#[cfg(test)]
mod tests;
