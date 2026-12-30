//! Levels armed through the trait `ww_arming::Arming` (SRV-122), as far as the programs behind the hub say so. An arming
//! call is an ordinary call: the hub knows one only by its path, and the client library tells the hub which levels its
//! program arms (`Armed::tell` of the hub's API). The hub never makes a ping, and no list, log line or error has an id.

use std::sync::Arc;
use std::time::Duration;

use crate::Hub;
use crate::claims::Target;
use crate::device::{Device, ToDevice};
use crate::holds::{Acts, Listed, NotEnded};
use crate::locked::Locked;

use wire_weaver::shrink_wrap::{DeserializeShrinkWrap, SerializeShrinkWrap, UNib32, UVlq32};
use wire_weaver_client::ww_self::{
    ApiBundleOwned, ApiItemKindOwned, ApiItemOwned, ApiLevelLocationOwned, ApiLevelOwned,
};
use ww_arming::ArmId;
use ww_arming::calls::{self, ArmArgs, DisarmArgs, PingArgs};
use ww_client_server::dispatch::arming_refusal;
use ww_client_server::target::{self, Access, Place};
use ww_client_server::{Event, PathKind, Request, RequestKind};
use ww_hub_api::{ArmedEntryOwned, ArmedId, DisarmErrorOwned, TellError, TraitIdOwned};
use ww_si::Millis;

/// The crate and the name of the trait.
const TRAIT: (&str, &str) = ("ww_arming", "Arming");

/// How long a program that tells of a level waits for the device's API. Later than this its word is taken: it arms the
/// level next.
const API_TIMEOUT: Duration = Duration::from_secs(5);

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

    /// The seq of a request of `tunnel` that has a call of the trait in it and doesn't run as it arrives, or runs for
    /// several items: it is refused, see [late_reply]. No claim and no list would know what it does and when.
    pub(crate) fn late(&self, tunnel: u32, bytes: &[u8]) -> Option<u32> {
        let mut told = self.0.iter().filter(|(of, _)| *of == tunnel).peekable();
        told.peek()?;
        let request = Request::from_ww_bytes(bytes).ok()?;
        // a time is around the wrappers of mount slots, several items are inside
        let waits = matches!(request.kind, RequestKind::At { .. });
        let kind = request.kind.innermost();
        if !waits && !matches!(kind, Ok(RequestKind::MultiCall { .. })) {
            return None;
        }
        let asked = target::target(bytes).ok()?;
        let (Access::Call, Place::Absolute(path)) = (asked.access, asked.place) else {
            return None;
        };
        let acts = Acts::of(bytes, Some(path));
        let calls = [calls::ARM, calls::PING, calls::DISARM];
        let has_call = |(_, told): &(u32, ToldLevel)| {
            let paths = calls.map(|method| call_path(&told.level, told.mount, method));
            paths.iter().any(|path| acts.reaches(path))
        };
        told.any(has_call).then_some(request.seq.0)
    }

    /// The arming call `request` of `tunnel` is, with its level. `None` for any other request, also for one whose
    /// arguments can't be read: the device refuses that. A level in a mount slot is one as any other.
    pub(crate) fn call<'s, 'r>(
        &'s self,
        tunnel: u32,
        request: &Request<'r>,
    ) -> Option<(&'s ToldLevel, ArmingCall<'r>)> {
        if self.0.is_empty() {
            return None;
        }
        let PathKind::Absolute { path } = &request.path_kind else {
            return None;
        };
        let RequestKind::Call { args } = request.kind.innermost().ok()? else {
            return None;
        };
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
    (of.crate_id.as_str(), of.name.as_str()) == TRAIT && of.wire.line == known.line
}

/// The answer to a request with `seq` that [Told::late] found.
pub(crate) fn late_reply(seq: u32) -> Vec<u8> {
    let event = Event {
        seq: UVlq32(seq),
        result: Err(arming_refusal()),
    };
    let mut buf = [0; 128];
    let reply = event.to_ww_bytes(&mut buf);
    reply.map(<[u8]>::to_vec).unwrap_or_default()
}

/// What a claim has to know of a call of the trait.
pub(crate) enum ToClaims {
    /// A ping or a disarm: only for who has the level armed
    Own,
    /// It arms what this reaches
    Arms(Target),
}

/// What the call of `target` is. `told`: the level it arms, as its program told it. Else the device's API says it, for
/// after a reconnect the first pings of a program can be here before what it tells. `None`: no call of the trait, or
/// the API doesn't say.
pub(crate) fn to_claims(
    told: Option<&[u32]>,
    target: &Target,
    bundle: Option<&ApiBundleOwned>,
) -> Option<ToClaims> {
    if let Some(level) = told {
        return Some(ToClaims::Arms(Target::Under(level.to_vec())));
    }
    let (Target::At(path), Some(bundle)) = (target, bundle) else {
        return None;
    };
    let (method, mount) = path.split_last()?;
    let (_, level) = mount.split_last()?;
    if has_trait(bundle, mount) != Some(true) {
        return None;
    }
    match *method {
        calls::ARM => Some(ToClaims::Arms(Target::Under(level.to_vec()))),
        calls::PING | calls::DISARM => Some(ToClaims::Own),
        _ => None,
    }
}

/// Whether the item at `path` is the trait. `None` where the API doesn't say: behind a mount slot, whose API is another
/// one, and in a trait that wasn't found.
fn has_trait(bundle: &ApiBundleOwned, path: &[u32]) -> Option<bool> {
    let mut level = &bundle.root;
    let mut omitted = bundle.root_omitted.as_ref();
    let mut rest = path;
    while let Some((id, after)) = rest.split_first() {
        let left_out = omitted.is_some_and(|ids| ids.iter().any(|left| left.0 == *id));
        let item = level.items.iter().find(|item| item.id.0 == *id);
        let Some(item) = item.filter(|_| !left_out) else {
            return Some(false);
        };
        rest = match (item.is_array(), after.split_first()) {
            (true, Some((_, after))) => after,
            // all elements at once
            (true, None) => return Some(false),
            (false, _) => after,
        };
        if rest.is_empty() {
            return is_trait(bundle, item);
        }
        match &item.kind {
            ApiItemKindOwned::Trait { omitted: ids, .. } => omitted = ids.as_ref(),
            ApiItemKindOwned::Mount { .. } => return None,
            _ => return Some(false),
        }
        level = item.get_as_level(bundle).ok()?;
    }
    // the root
    Some(false)
}

/// Whether `item` is the trait, see [has_trait].
fn is_trait(bundle: &ApiBundleOwned, item: &ApiItemOwned) -> Option<bool> {
    let ApiItemKindOwned::Trait { trait_idx, .. } = &item.kind else {
        return Some(false);
    };
    let (crate_idx, name) = match bundle.traits.get(trait_idx.0 as usize)? {
        ApiLevelLocationOwned::InLine { level, .. } => {
            let ApiLevelOwned {
                crate_idx,
                trait_name,
                ..
            } = level;
            (crate_idx, trait_name)
        }
        ApiLevelLocationOwned::SkippedFullVersion {
            crate_idx,
            trait_name,
            ..
        } => (crate_idx, trait_name),
        ApiLevelLocationOwned::SkippedCompactVersion { .. } => return None,
    };
    let crate_name = bundle.crate_name(crate_idx.0).ok()?;
    Some((crate_name, name.as_str()) == TRAIT)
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
        let device = self.open_device(key).await;
        let device = device.ok_or(TellError::NotConnected)?;
        let mut mount = level.level.clone();
        mount.push(level.mount);
        let api = tokio::time::timeout(API_TIMEOUT, device.known_api()).await;
        if let Ok(Some(api)) = api
            && has_trait(&api, &mount) == Some(false)
        {
            return Err(TellError::NoSuchLevel);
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
            Ok(true) => {
                // the program arms the level after this answer: a capture of the device has no id of it
                let mount: Vec<_> = mount.into_iter().map(UNib32).collect();
                device.cmd.note_arming(&mount);
                Ok(())
            }
            Ok(false) | Err(_) => Err(TellError::NotConnected),
        }
    }

    /// The device `key`, if the hub has it open.
    async fn open_device(&self, key: &str) -> Option<Arc<Device>> {
        let slot = self.devices.locked().get(key).cloned()?;
        let handle = slot.lock().await;
        handle.as_ref().map(|open| open.device.clone())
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
pub(crate) mod tests;
