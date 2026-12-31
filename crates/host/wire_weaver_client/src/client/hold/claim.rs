//! The claim that goes with an armed level with `#[claim]` (SRV-34): the claim says who else may write, the arming what
//! happens when this program is gone. Claims live in the ww hub, so a direct link takes none.

use super::run_on_loop;
use crate::client::arming::tell::HubLink;
use crate::connection_event::is_through_hub;
use crate::event_loop::command::Command;
use crate::hub::HubClient;
use crate::{CallError, Error};
use tokio::sync::oneshot;
use tracing::{debug, warn};
use wire_weaver::shrink_wrap::UNib32;
use ww_client_server::ResourceIndex;
use ww_error::{CommonErrorOwned, DetailOwned, RawCommonErrorOwned};
use ww_hub_api::ClaimErrorOwned;

/// The claim to take with an arming, at the level's place in the device's own API.
pub(crate) struct ClaimTarget {
    link: HubLink,
    path: Vec<UNib32>,
}

/// A claim being taken.
pub(super) struct Claiming {
    /// Starts it.
    pub(super) start: Command,
    /// Whether nobody else has the claim.
    pub(super) taken: oneshot::Receiver<Result<(), Error>>,
    /// The claim is released once this is dropped.
    pub(super) held: oneshot::Sender<()>,
}

impl ClaimTarget {
    pub(crate) fn new(link: impl Into<HubLink>, path: &[ResourceIndex]) -> Self {
        ClaimTarget {
            link: link.into(),
            path: path.iter().map(|n| n.get()).collect(),
        }
    }

    /// Takes it for the program `who`.
    pub(super) fn take(self, who: String) -> Claiming {
        let (taken_tx, taken) = oneshot::channel();
        let (held, released) = oneshot::channel();
        Claiming {
            start: run_on_loop(move || self.keep(who, taken_tx, released)),
            taken,
            held,
        }
    }

    /// Holds the claim until `released` closes, and takes it again when the link reaches a hub anew: a new hub knows
    /// no claims, and a direct link had none.
    async fn keep(
        self,
        who: String,
        taken: oneshot::Sender<Result<(), Error>>,
        mut released: oneshot::Receiver<()>,
    ) {
        let kept = match &self.link {
            HubLink::Kept(reconnect) => reconnect.upgrade().map(|r| r.state.clone()),
            HubLink::Once(_) => return self.keep_once(&who, taken, released).await,
        };
        let Some(mut state) = kept else {
            _ = taken.send(Err(Error::Disconnected));
            return;
        };
        let through_hub = is_through_hub(&state.borrow_and_update());
        let mut held = None;
        if through_hub {
            match self.claim(&who).await {
                Ok(claimed) => held = claimed,
                Err(e) => {
                    _ = taken.send(Err(e));
                    return;
                }
            }
        }
        _ = taken.send(Ok(()));
        loop {
            tokio::select! {
                _ = &mut released => break,
                changed = state.changed() => if changed.is_err() { break },
            }
            let through_hub = is_through_hub(&state.borrow_and_update());
            if !through_hub {
                continue;
            }
            match self.claim(&who).await {
                // the same hub gives this program a second one: the first goes once the second is there
                Ok(Some(new)) => {
                    if let Some(old) = held.replace(new) {
                        old.release().await;
                    }
                }
                Ok(None) => {}
                Err(e) if e.is_link_gone() => debug!("no claim, the connection is gone: {e}"),
                Err(e) => warn!("the level stays armed without its claim: {e}"),
            }
        }
        if let Some(claimed) = held {
            claimed.release().await;
        }
    }

    /// Holds the claim until `released` closes, on a link through the hub that nothing connects again.
    async fn keep_once(
        &self,
        who: &str,
        taken: oneshot::Sender<Result<(), Error>>,
        released: oneshot::Receiver<()>,
    ) {
        let held = match self.claim(who).await {
            Ok(claimed) => claimed,
            Err(e) => {
                // whoever asked may be gone
                _ = taken.send(Err(e));
                return;
            }
        };
        _ = taken.send(Ok(()));
        // it closes, nothing is sent on it
        _ = released.await;
        if let Some(claimed) = held {
            claimed.release().await;
        }
    }

    /// `Ok(None)`: the hub can't give one out, but nobody else has one either.
    async fn claim(&self, who: &str) -> Result<Option<Claimed>, Error> {
        let reconnect;
        let (config, key) = match &self.link {
            HubLink::Kept(kept) => {
                reconnect = kept.upgrade().ok_or(Error::Disconnected)?;
                (reconnect.config(), reconnect.device_key())
            }
            HubLink::Once(link) => (&link.config, link.hub_key()),
        };
        let Some(key) = key else {
            return Ok(None);
        };
        let hub = match crate::device_move::connect_hub(config).await {
            Ok(hub) => hub,
            Err(e) => {
                warn!("no claim with the arming: {e}");
                return Ok(None);
            }
        };
        let claim = hub
            .claims()
            .claim(key, self.path.clone(), who.to_owned(), None)
            .call()
            .await;
        match claim {
            Ok(id) => Ok(Some(Claimed { hub, id })),
            Err(CallError::Device(
                ClaimErrorOwned::InUse { claim } | ClaimErrorOwned::Overlap { claim },
            )) => {
                let by = DetailOwned::text(&crate::hub::describe_claim(&claim));
                let in_use: RawCommonErrorOwned = CommonErrorOwned::InUse { by };
                Err(Error::Common(in_use.into()))
            }
            Err(e) => {
                warn!("no claim with the arming: {e:?}");
                Ok(None)
            }
        }
    }
}

struct Claimed {
    hub: HubClient,
    id: u32,
}

impl Claimed {
    async fn release(self) {
        if let Err(e) = self.hub.claims().release(self.id).call().await {
            // the hub frees it once this program's last connection closes
            debug!("the claim of an armed level is not released: {e:?}");
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Weak;
    use ww_client_server::PathKind;
    use ww_client_server::resource_path;

    /// The first command of a program that arms a level with `#[claim]`.
    async fn first_command(claims: bool) -> Command {
        let (tx, mut commands) = tokio::sync::mpsc::channel(4);
        let commander = crate::Commander::new(tx);
        let path = resource_path([0]);
        let mut arm = commander.prepare_arm(PathKind::absolute(&path), UNib32(0), "bench");
        arm.asking.claim = Some(ClaimTarget::new(Weak::new(), &path));
        if !claims {
            arm = arm.without_claim();
        }
        tokio::select! {
            _ = arm.send() => panic!("nobody answers"),
            command = commands.recv() => command.expect("a command"),
        }
    }

    #[tokio::test]
    async fn a_level_is_armed_with_its_claim_or_alone() {
        assert!(matches!(first_command(true).await, Command::Run(_)));
        let alone = first_command(false).await;
        assert!(matches!(alone, Command::SendMessage { .. }), "the arming");
    }
}
