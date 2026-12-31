//! The holder's side of a live link handover (CLT-44): a program holding a device directly hands its live link to the
//! user's hub (`ww_hub_api::Adopt`) and goes on through a tunnel, the device never seeing a reconnect. The event loop
//! drives it (`event_loop::live`); this is the talk with the hub.

use std::path::PathBuf;

use ww_byte_stream::{Preamble, Target};
use ww_hub_api::AdoptErrorOwned;

use super::{HubClient, ensure_running};
use crate::CallError;
use crate::adopt::{ADOPT_COMMIT_WAIT, HandoverOwned};
use crate::local_socket::{OpenError, Tunnel};

/// Why a step with the hub didn't go through.
#[derive(Debug)]
pub(crate) enum Refused {
    /// The hub answered no (another version, the device busy, a hub before CLT-44): the program hands the device over
    /// by releasing it instead (CLT-43)
    ByHub(String),
    /// The hub couldn't be asked or went away: the program goes on holding the device
    Gone(String),
}

impl std::fmt::Display for Refused {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Refused::ByHub(why) => write!(f, "the ww hub refused: {why}"),
            Refused::Gone(why) => write!(f, "the ww hub is gone: {why}"),
        }
    }
}

/// A connection to the user's hub API for one adoption: what it prepared lives as long as this does.
pub(crate) struct HubSide {
    hub: HubClient,
    socket: PathBuf,
}

/// Connects to the user's running hub (the program asking for the device started it).
pub(crate) async fn connect() -> Result<HubSide, Refused> {
    let socket = ensure_running(false)
        .await
        .map_err(|e| Refused::ByHub(e.to_string()))?;
    let at = socket.display().to_string();
    let hub = connect_hub(at)
        .await
        .map_err(|e| Refused::ByHub(format!("{e:#}")))?;
    Ok(HubSide { hub, socket })
}

/// A trait object with its type in the signature: this runs inside an event loop, and the hub client's connect starts
/// one, so the future's type can't contain itself.
fn connect_hub(
    at: String,
) -> std::pin::Pin<Box<dyn std::future::Future<Output = anyhow::Result<HubClient>> + Send>> {
    // a hub that goes takes the adoption with it: never connect again (or start another one)
    Box::pin(HubClient::config(move |c| c.hub_api_at(at.clone()).hub_reconnect(None)).connect())
}

fn refused(e: CallError<AdoptErrorOwned>) -> Refused {
    match e {
        CallError::Device(e) => Refused::ByHub(format!("{e:?}")),
        CallError::Common(c) => Refused::ByHub(c.to_string()),
        CallError::Unimplemented { .. } => {
            Refused::ByHub("the hub is too old to take this live link".into())
        }
        // it answered, so it is there: one without the method says that its API has no such item
        CallError::Client(e @ crate::Error::RemoteError(_)) => Refused::ByHub(e.to_string()),
        CallError::Client(e) => Refused::Gone(e.to_string()),
    }
}

impl HubSide {
    /// `Adopt::prepare`: the id for [Self::commit] and [Self::tunnel]. A link with streams or observed levels in mount
    /// slots goes to `Adopt::prepare_in_slots`: a hub before it refuses, instead of losing them.
    pub(crate) async fn prepare(&self, handover: &HandoverOwned) -> Result<u64, Refused> {
        let bytes = handover
            .encode()
            .map_err(|e| Refused::ByHub(format!("handover: {e}")))?;
        let adopt = self.hub.adopt();
        let prepared = match handover.is_in_slots() {
            true => adopt.prepare_in_slots(bytes).call().await,
            false => adopt.prepare(bytes).call().await,
        };
        prepared.map_err(refused)
    }

    /// `Adopt::commit`, once this program let go of the device: the hub answers within
    /// [crate::adopt::ADOPT_COMMIT_TIMEOUT], or is gone when its connection closes.
    pub(crate) async fn commit(&self, id: u64) -> Result<(), Refused> {
        self.hub
            .adopt()
            .commit(id)
            .with_timeout(ADOPT_COMMIT_WAIT)
            .call()
            .await
            .map_err(refused)
    }

    /// The tunnel this program goes on through, to the adopted link.
    pub(crate) async fn tunnel(&self, key: &str, id: u64) -> Result<Tunnel, OpenError> {
        let preamble = Preamble::new(Target::Device(key.to_string())).with_adopt(id);
        let answer_timeout = crate::byte_stream::LOCAL_ANSWER_TIMEOUT;
        crate::local_socket::open_preamble(&self.socket, preamble, answer_timeout).await
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::adopt::LinkResidualOwned;
    use crate::adopt::tests::{handover, link, observe};
    use crate::client::mount_tags::tests::tag;
    use crate::event_loop::command::Command;
    use crate::{Commander, Error, WwClient as _};
    use tokio::sync::mpsc;
    use wire_weaver::shrink_wrap::{DeserializeShrinkWrapOwned, SerializeShrinkWrapOwned};
    use ww_client_server::{ErrorKindOwned, ErrorOwned, PathKindOwned, RequestOwned};

    /// Method ids in `ww_hub_api::Adopt`.
    const PREPARE: u32 = 0;
    const PREPARE_IN_SLOTS: u32 = 2;

    /// What a hub from before `Adopt::prepare_in_slots` answers, and the method that was asked.
    async fn ask_old_hub(link: LinkResidualOwned) -> (Result<u64, Refused>, u32) {
        let (cmd_tx, mut cmd_rx) = mpsc::channel(4);
        let side = HubSide {
            hub: HubClient::try_from_cmd(Commander::new(cmd_tx)).unwrap(),
            socket: PathBuf::new(),
        };
        let old_hub = async {
            let Some(Command::SendMessage {
                bytes,
                done_tx: Some((done_tx, _)),
                ..
            }) = cmd_rx.recv().await
            else {
                panic!("no request");
            };
            let request = RequestOwned::from_ww_bytes_owned(&bytes).unwrap();
            let PathKindOwned::Absolute { path } = &request.path_kind else {
                panic!("the hub's API is asked by absolute paths");
            };
            let method = path.last().unwrap().get().0;
            done_tx
                .send(match method {
                    PREPARE => Ok(Ok::<u64, AdoptErrorOwned>(5).to_ww_bytes_owned().unwrap()),
                    _ => Err(Error::RemoteError(ErrorOwned::new(
                        0,
                        ErrorKindOwned::BadPath,
                    ))),
                })
                .unwrap();
            method
        };
        let handover = handover(link);
        tokio::join!(side.prepare(&handover), old_hub)
    }

    #[tokio::test]
    async fn an_old_hub_takes_a_link_without_slots() {
        let (id, method) = ask_old_hub(link()).await;
        assert_eq!((id.unwrap(), method), (5, PREPARE));
    }

    /// The holder still has the device then, and hands it over by releasing it.
    #[tokio::test]
    async fn an_old_hub_refuses_a_link_with_slots() {
        let slots = LinkResidualOwned {
            observed: vec![observe(&[tag(1)])],
            ..link()
        };
        let (refused, method) = ask_old_hub(slots).await;
        assert!(matches!(refused, Err(Refused::ByHub(_))), "{refused:?}");
        assert_eq!(method, PREPARE_IN_SLOTS);
    }
}
