//! Live move of a device back from the ww hub (CLT-98): a program that reaches a device through the hub's tunnel
//! takes the hub's live link to it into its own process ([Commander::move_to_direct](crate::Commander::move_to_direct)).
//! The device sees nothing; calls in flight are answered, streams and observers go on.
//!
//! 1. The program pauses its tunnel link ([TxCore::pause]): what it wrote went out, new requests wait. It asks the
//!    hub to give the link back (`Claims::give_live`), naming how many messages it wrote, and reads the tunnel
//!    meanwhile.
//! 2. The hub waits until its tunnel read them all, so every request is in its event loop, then pauses its link
//!    ([give_back]): the same pause as CLT-44's handover ([pause_link]). It lets go of the device, answers the link
//!    residual with a map of the requests in flight from device seqs to tunnel seqs, and closes the tunnel.
//! 3. The program reads the tunnel to its end, so every answer the hub had is in, and opens the device from the
//!    residual ([take_back]). The link goes on with the hub's token and seqs ([TxCore::taken_back]): what waits for
//!    an answer under a tunnel seq waits under the device's, a request the hub never sent fails with
//!    [Error::Disconnected](crate::Error::Disconnected), and the program's observers are sent again.
//!
//! A hub that can't pause its medium, or a program whose medium is no tunnel, answers [DirectMove::NotLive]: the
//! caller moves the device by release and reopen (CLT-97). A device the program fails to open after the hub let go
//! ends the link as the hub's close says: the keeper reconnects directly, as after that release.

use std::collections::HashMap;
use std::sync::Arc;
use std::time::Duration;

use tokio::sync::{mpsc, oneshot};
use tracing::{debug, info, warn};
use ww_hub_api::{GiveErrorOwned, GivenBackOwned};
use ww_link::Kind;

use super::command::GaveBack;
use super::core::{ToRx, TxCore, now};
use super::live::{RxCtl, link_residual, pause_link, write_outputs};
use super::medium::{self, MediumRx, MediumTx};
use super::transport::{Adopting, MessageRx, Transport};
use crate::adopt::HandoverOwned;
use crate::tap::ClientTap;
use crate::{CallError, SeqTy};

/// Longest the program reads the tunnel to its end after the hub gave the link back: the hub wrote all of it before
/// it answered.
const TUNNEL_END_WAIT: Duration = Duration::from_secs(5);

/// [Command::MoveToDirect](super::command::Command::MoveToDirect): take the hub's live link to the device back.
pub struct MoveToDirect {
    pub(crate) give: GiveLive,
    pub(crate) done_tx: oneshot::Sender<DirectMove>,
}

/// What the program asks the hub, and how it opens the device itself.
pub(crate) struct GiveLive {
    /// The hub, connected as the same client the tunnel is
    pub hub: Arc<crate::hub::HubClient>,
    /// The device's key in the hub
    pub key: String,
    pub direct: Direct,
}

/// How the program opens the device it takes back.
pub(crate) enum Direct {
    /// A simulated USB device on this socket, held in the holders registry as `config` says
    UsbSim {
        path: std::path::PathBuf,
        config: Box<crate::config::ValidatedConfig>,
    },
    /// A USB device
    #[cfg(feature = "usb")]
    Usb(Box<crate::usb::UsbTarget>),
}

/// How a [MoveToDirect] went.
pub(crate) enum DirectMove {
    /// The link goes on directly; the hub's claim `claim` is the caller's to release
    Live { claim: u32 },
    /// The link goes directly to the device already
    Already,
    /// The link can't go over live (why): the hub didn't give it, the link goes on through the tunnel
    NotLive(String),
    /// The hub refused to give the device
    Refused(Box<CallError<GiveErrorOwned>>),
    /// The hub gave the link, but the device didn't open here: the link ends, the keeper reconnects directly
    Lost { claim: u32, why: String },
}

/// The hub's side: gives the link to the program behind the tunnel, see the [module docs](self). True when the link
/// was given: the event loop exits without a word to the device. False: it goes on as before, `done` answered why.
pub(crate) async fn give_back(
    core: &mut TxCore,
    slot: &mut Option<MediumTx>,
    to_rx: &mpsc::UnboundedSender<ToRx>,
    rx_ctl: &mpsc::UnboundedSender<RxCtl>,
    tap: &mut Option<ClientTap>,
    done: oneshot::Sender<Result<GaveBack, String>>,
) -> bool {
    let Some(tx) = slot.as_mut() else {
        _ = done.send(Err("no medium".into()));
        return false;
    };
    if !tx.live() {
        _ = done.send(Err("the device's medium can't be paused".into()));
        return false;
    }
    let mut paused = match pause_link(core, tx, to_rx, rx_ctl, tap).await {
        Ok(paused) => paused,
        Err(e) => {
            _ = done.send(Err(e));
            return false;
        }
    };
    let forwards = std::mem::take(&mut paused.part.forwards);
    let mut rx = paused.rx;
    let handover = HandoverOwned {
        client_version: crate::adopt::CLIENT_VERSION.into(),
        key: paused.key,
        link: link_residual(core.link_part(), paused.part),
        medium: paused.medium,
    };
    if let Err(e) = medium::let_go(tx, &mut rx).await {
        warn!("{}: letting go of the device: {e}", handover.key);
    }
    // the lock file goes with the halves: the program takes it before it opens the device
    drop(medium::take_claim(tx, &mut rx));
    *slot = None;
    drop(rx);
    info!(
        "{}: gave the live link back ({} requests in flight)",
        handover.key,
        forwards.len()
    );
    _ = done.send(Ok(GaveBack { handover, forwards }));
    true
}

/// The program's side: takes the hub's live link back over the medium in the slot, which must be the hub's tunnel,
/// see the [module docs](self).
pub(crate) async fn take_back(
    core: &mut TxCore,
    slot: &mut Option<MediumTx>,
    to_rx: &mpsc::UnboundedSender<ToRx>,
    rx_ctl: &mpsc::UnboundedSender<RxCtl>,
    tap: &mut Option<ClientTap>,
    m: MoveToDirect,
) {
    let MoveToDirect { give, done_tx } = m;
    let answer = |a: DirectMove| _ = done_tx.send(a);
    let Some(tx) = slot.as_mut().filter(|tx| tx.tunnel_written().is_some()) else {
        return answer(DirectMove::NotLive("the link is no ww hub tunnel".into()));
    };
    if !core.pause(now()) {
        return answer(DirectMove::NotLive(
            "the link can't be paused now (not up, or a loopback test runs)".into(),
        ));
    }
    if let Err(e) = write_outputs(core, tx, to_rx, tap).await {
        return answer(DirectMove::NotLive(format!("pausing the link: {e}")));
    }
    let written = tx
        .tunnel_written()
        .expect("the slot holds a tunnel, checked above");
    let (lend_tx, lend_rx) = oneshot::channel();
    let lent = match rx_ctl.send(RxCtl::Lend(lend_tx)) {
        Ok(()) => lend_rx.await.ok(),
        Err(_) => None,
    };
    let Some(mut rx) = lent else {
        core.resume(now());
        return answer(DirectMove::NotLive("the rx task is gone".into()));
    };
    let mut tunnel = TunnelEnd::default();
    let asked = give
        .hub
        .claims()
        .give_live(give.key.clone(), ww_si::Fixed::new(written))
        .call();
    let given = tunnel.read_while(&mut rx, rx_ctl, asked).await;
    let given = match given {
        Ok(given) => given,
        Err(e) => {
            tunnel.feed_end(rx_ctl);
            _ = rx_ctl.send(RxCtl::Return(Box::new(rx)));
            core.resume(now());
            return answer(match e {
                CallError::Device(GiveErrorOwned::NotLive { why }) => DirectMove::NotLive(why),
                e if e.is_unimplemented() => {
                    DirectMove::NotLive("the running ww hub can't give a link back live".into())
                }
                e => DirectMove::Refused(Box::new(e)),
            });
        }
    };
    let claim = given.claim;
    if tokio::time::timeout(TUNNEL_END_WAIT, tunnel.read_to_end(&mut rx, rx_ctl))
        .await
        .is_err()
    {
        debug!(
            "{}: the tunnel didn't end after the hub gave the link",
            give.key
        );
    }
    let opened = match open(core.host_max_message_len(), tap, give.direct, &given).await {
        Ok(opened) => opened,
        Err(why) => {
            warn!("{}: taking the live link back: {why}", give.key);
            // the link ends as the hub's close says: the keeper opens the device directly
            tunnel.feed_end(rx_ctl);
            _ = rx_ctl.send(RxCtl::Return(Box::new(rx)));
            core.resume(now());
            return answer(DirectMove::Lost { claim, why });
        }
    };
    // what the tunnel brought is dispatched under its seqs before they change
    let (part_tx, part_rx) = oneshot::channel();
    _ = rx_ctl.send(RxCtl::Part(part_tx));
    if let Err(e) = part_rx.await {
        // the link ends with the rx task
        warn!("{}: the rx task is gone: {e}", give.key);
    }
    drop(rx);
    let Opened {
        handover,
        device_info,
        map,
        tx: new_tx,
        rx: new_rx,
    } = opened;
    *slot = Some(new_tx);
    let tx = slot.as_mut().expect("the slot was just filled");
    core.taken_back(now(), &handover.link, device_info, map);
    if let Err(e) = write_outputs(core, tx, to_rx, tap).await {
        // the next read ends the link
        warn!("{}: after taking the live link back: {e}", give.key);
    }
    _ = rx_ctl.send(RxCtl::Return(Box::new(new_rx)));
    info!("{}: took the live link back from the ww hub", give.key);
    answer(DirectMove::Live { claim });
}

/// The device opened from the hub's handover.
struct Opened {
    handover: HandoverOwned,
    device_info: ww_link::DeviceInfoOwned,
    /// Tunnel seq to device seq
    map: HashMap<SeqTy, SeqTy>,
    tx: MediumTx,
    rx: MediumRx,
}

/// Opens the device `direct` names, going on from the handover the hub `given`.
async fn open(
    max_message_len: usize,
    tap: &Option<ClientTap>,
    direct: Direct,
    given: &GivenBackOwned,
) -> Result<Opened, String> {
    let handover = HandoverOwned::decode(&given.handover)?;
    if !crate::adopt::same_minor(&handover.client_version, crate::adopt::CLIENT_VERSION) {
        return Err(format!(
            "the ww hub's wire_weaver_client {} isn't {}",
            handover.client_version,
            crate::adopt::CLIENT_VERSION
        ));
    }
    let device_info = handover.link.device_info()?;
    let in_flight: std::collections::HashSet<u32> =
        handover.link.in_flight.iter().copied().collect();
    let mut map = HashMap::new();
    for m in &given.in_flight {
        if !in_flight.contains(&m.device.0) {
            return Err(format!("seq {} isn't in flight on the device", m.device.0));
        }
        map.insert(m.tunnel.0, m.device.0);
    }
    let medium = handover.medium.clone();
    let tap = tap.clone().unwrap_or_else(|| ClientTap::new(None));
    let (tx, rx) = match direct {
        Direct::UsbSim { path, config } => {
            let key = crate::usb_sim::key_for(&path);
            let claim =
                crate::local_socket::hold(&config, &key, true).map_err(|e| format!("{e:#}"))?;
            let handle = Box::new(Adopting {
                handle: Box::new(crate::usb_sim::UsbSimTarget { path, claim }),
                medium,
            });
            let o = crate::usb_sim::UsbSimTransport
                .connect(handle, tap, max_message_len)
                .await?;
            (o.tx.into(), o.rx.into())
        }
        #[cfg(feature = "usb")]
        Direct::Usb(target) => {
            let handle = Box::new(Adopting {
                handle: target,
                medium,
            });
            let o = crate::usb::NusbTransport
                .connect(handle, tap, max_message_len)
                .await?;
            (o.tx.into(), o.rx.into())
        }
    };
    Ok(Opened {
        handover,
        device_info,
        map,
        tx,
        rx,
    })
}

/// The tunnel read while the hub gives the link back: every message goes to the rx task but its `Disconnect`, kept
/// for a move that fails.
#[derive(Default)]
struct TunnelEnd {
    /// The tunnel's `Disconnect`, or why it ended without one
    end: Option<Result<Vec<u8>, String>>,
}

impl TunnelEnd {
    /// Reads the tunnel until `call` answers.
    async fn read_while<T>(
        &mut self,
        rx: &mut MediumRx,
        rx_ctl: &mpsc::UnboundedSender<RxCtl>,
        call: impl Future<Output = T>,
    ) -> T {
        let mut call = std::pin::pin!(call);
        loop {
            tokio::select! {
                answer = &mut call => return answer,
                () = self.read_one(rx, rx_ctl), if self.end.is_none() => {}
            }
        }
    }

    /// Reads the tunnel to its end.
    async fn read_to_end(&mut self, rx: &mut MediumRx, rx_ctl: &mpsc::UnboundedSender<RxCtl>) {
        while self.end.is_none() {
            self.read_one(rx, rx_ctl).await;
        }
    }

    /// Reads one message: cancel-safe, as the tunnel's reads are.
    async fn read_one(&mut self, rx: &mut MediumRx, rx_ctl: &mpsc::UnboundedSender<RxCtl>) {
        match rx.read_message().await {
            Ok((kind, message)) if kind == Kind::Disconnect as u8 => {
                self.end = Some(Ok(message.to_vec()));
            }
            Ok((kind, message)) => _ = rx_ctl.send(RxCtl::Feed(vec![(kind, message.to_vec())])),
            Err(e) => self.end = Some(Err(e)),
        }
    }

    /// The tunnel's `Disconnect` goes to the rx task after all: the link ends as the hub said.
    fn feed_end(&mut self, rx_ctl: &mpsc::UnboundedSender<RxCtl>) {
        if let Some(Ok(message)) = self.end.take() {
            _ = rx_ctl.send(RxCtl::Feed(vec![(Kind::Disconnect as u8, message)]));
        }
    }
}
