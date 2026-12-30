//! Live link handover (CLT-44): a program holding a device directly hands the hub its live link, in two steps on its
//! hub API connection. `prepare` checks the handover (the link's residual and the medium's) and keeps the device's slot, so nobody opens the device meanwhile;
//! `commit` (the program let go of the device) opens it going on with the link, with the program's tunnel joined, and
//! waits [ATTACH_TIMEOUT] for that tunnel to connect.

use crate::locked::Locked;
use std::sync::Arc;
use std::time::Duration;

use tracing::{debug, info};
use wire_weaver_client::adopt::{ADOPT_COMMIT_TIMEOUT, HandoverOwned};
use ww_hub_api::AdoptErrorOwned;

use crate::Hub;
use crate::device::{self, DeviceHandle, Slot, ToDevice};
use crate::tunnel::TunnelQueue;

/// The program's tunnel must connect this soon after the commit, or the hub takes the program as gone: its requests
/// in flight are dropped, its streams closed on the device unless another client has them.
pub(crate) const ATTACH_TIMEOUT: Duration = Duration::from_secs(5);

use wire_weaver_client::adopt::CLIENT_VERSION;

/// An adoption prepared on a hub API connection, dropped with it.
pub(crate) struct Prepared {
    pub(crate) id: u64,
    handover: HandoverOwned,
    slot: Slot,
    /// The device's slot, held: a tunnel asking for the device meanwhile waits for the commit (or this to go)
    guard: tokio::sync::OwnedMutexGuard<Option<DeviceHandle>>,
}

/// A committed adoption whose tunnel hasn't connected yet.
pub(crate) struct Waiting {
    pub(crate) key: String,
    pub(crate) tunnel: u32,
    pub(crate) queue: Arc<TunnelQueue>,
    pub(crate) device: DeviceHandle,
}

pub(crate) async fn prepare(hub: &Arc<Hub>, bytes: &[u8]) -> Result<Prepared, AdoptErrorOwned> {
    let handover = HandoverOwned::decode(bytes).map_err(|why| {
        debug!("ww hub: adopt: bad handover: {why}");
        AdoptErrorOwned::Snapshot { why }
    })?;
    if !wire_weaver_client::adopt::same_minor(&handover.client_version, CLIENT_VERSION) {
        return Err(AdoptErrorOwned::Versions {
            hub: CLIENT_VERSION.into(),
        });
    }
    let key = handover.key.as_str();
    // the medium that opens the device by its key takes the medium residual: the same kind
    let scheme_fits = handover.medium.kind.scheme().is_some()
        && handover.medium.kind.scheme() == key.split_once(':').map(|(s, _)| s);
    if !scheme_fits || !device::has_transport(key) {
        return Err(AdoptErrorOwned::Snapshot {
            why: format!("the hub can't adopt {key} on this medium"),
        });
    }
    if hub.lent_to(key).is_some() {
        return Err(AdoptErrorOwned::Busy);
    }
    let slot = hub.device_slot(key);
    let guard = slot
        .clone()
        .try_lock_owned()
        .map_err(|_| AdoptErrorOwned::Busy)?;
    if guard.is_some() {
        // the hub holds it: whoever holds it directly can't (a stale handover)
        return Err(AdoptErrorOwned::Busy);
    }
    let id = loop {
        let id = wire_weaver_client::adopt::random_id();
        if id != 0 {
            break id;
        }
    };
    debug!("ww hub: adoption {id:#x} of {key} prepared");
    Ok(Prepared {
        id,
        handover,
        slot,
        guard,
    })
}

/// The program `client` (its hub API connection) let go of the device: opened with its link.
pub(crate) async fn commit(
    hub: &Arc<Hub>,
    client: u32,
    prepared: Prepared,
) -> Result<(), AdoptErrorOwned> {
    let Prepared {
        id,
        handover,
        slot,
        mut guard,
    } = prepared;
    let key = handover.key.clone();
    let tunnel = hub.client_like(client);
    let queue = TunnelQueue::new();
    let link = &handover.link;
    let in_flight = link.in_flight.len();
    let streams = link.streams.len() + link.streams_in_slots.len();
    let adopt = device::adopt(hub, handover, slot, tunnel, queue.clone());
    // the holder waits for this answer: give it before the holder gives up
    let adopted = tokio::time::timeout(ADOPT_COMMIT_TIMEOUT, adopt)
        .await
        .unwrap_or_else(|_| {
            Err(format!(
                "opening {key} didn't finish within {ADOPT_COMMIT_TIMEOUT:?}"
            ))
        });
    let handle = match adopted {
        Ok(handle) => handle,
        Err(why) => {
            hub.client_left(tunnel);
            return Err(AdoptErrorOwned::Open { why });
        }
    };
    *guard = Some(handle.clone());
    drop(guard);
    info!(
        "ww hub: adopted the live link to {key} ({in_flight} requests in flight, {streams} streams)"
    );
    hub.adoptions.locked().insert(
        id,
        Waiting {
            key: key.clone(),
            tunnel,
            queue,
            device: handle,
        },
    );
    let hub = hub.clone();
    tokio::spawn(async move {
        tokio::time::sleep(hub.adopt_attach).await;
        let gone = hub.adoptions.locked().remove(&id);
        if let Some(w) = gone {
            info!(
                "ww hub: the program whose link to {} was adopted didn't come back within {:?}",
                w.key, hub.adopt_attach
            );
            let _ = w.device.tx.send(ToDevice::Leave { id: w.tunnel });
            hub.client_left(w.tunnel);
        }
    });
    Ok(())
}

/// The tunnel of adoption `id` connected for `key`: what it goes on with.
pub(crate) fn attach(hub: &Hub, id: u64, key: &str) -> Option<Waiting> {
    let mut adoptions = hub.adoptions.locked();
    match adoptions.get(&id) {
        Some(w) if w.key == key => adoptions.remove(&id),
        _ => None,
    }
}
