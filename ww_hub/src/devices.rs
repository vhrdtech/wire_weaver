//! The devices the hub knows: WireWeaver USB devices plugged in (enumerated, not opened) and who holds them (the
//! CLT-38 lock files), with `Plugged` / `Unplugged` / `HolderChanged` events.

use crate::locked::Locked;
use std::collections::BTreeMap;
use std::sync::Arc;
use std::time::{Duration, UNIX_EPOCH};

use futures_lite::StreamExt;
use tracing::debug;
use wire_weaver_client::DeviceInfo;
use wire_weaver_client::holders::{self, DeviceRef, Holder};
use ww_hub_api::{DeviceEntryOwned, DeviceStateOwned, EventOwned, HolderOwned};

use crate::Hub;

/// Re-enumerated this often even without a hotplug event (a missed one, a lock file taken or released).
const RESCAN: Duration = Duration::from_secs(2);

/// Every device the hub can tell about now.
pub(crate) async fn entries(hub: &Hub) -> Vec<DeviceEntryOwned> {
    let usb = wire_weaver_client::list_usb_devices()
        .await
        .unwrap_or_default();
    // files and OS locks: off the hub's thread, its tunnels go on meanwhile
    let held = tokio::task::spawn_blocking(holders::list)
        .await
        .unwrap_or_default();
    let mut entries = BTreeMap::new();
    for d in &usb {
        if let Some((key, entry)) = usb_entry(d) {
            entries.insert(key, entry);
        }
    }
    for (key, holder) in held {
        // a holder's key carries the interface number (`usb:..:<serial>:<iface>`), enumeration doesn't
        let entry = entries
            .iter_mut()
            .find(|(k, _)| key == **k || key.starts_with(&format!("{k}:")))
            .map(|(_, e)| e);
        let state = DeviceStateOwned::HeldElsewhere {
            holder: holder_owned(&holder),
        };
        match entry {
            Some(e) => e.state = state,
            // e.g. an RTT probe: known from its lock file only
            None => {
                entries.insert(
                    key.clone(),
                    DeviceEntryOwned {
                        key,
                        product: String::new(),
                        serial: String::new(),
                        api: None,
                        state,
                        tunnels: 0,
                        location: None,
                        label: None,
                        api_hash: None,
                        short_name: None,
                        board: None,
                    },
                );
            }
        }
    }
    // what the hub holds itself: open, with its tunnels, whatever its own lock file says
    let open = hub.state.locked().open.clone();
    for (key, tunnels) in open {
        let entry = entries
            .iter_mut()
            .find(|(k, _)| key == **k || key.starts_with(&format!("{k}:")))
            .map(|(_, e)| e);
        match entry {
            Some(e) => {
                e.state = DeviceStateOwned::Open;
                e.tunnels = tunnels;
            }
            None => {
                entries.insert(
                    key.clone(),
                    DeviceEntryOwned {
                        key,
                        product: String::new(),
                        serial: String::new(),
                        api: None,
                        state: DeviceStateOwned::Open,
                        tunnels,
                        location: None,
                        label: None,
                        api_hash: None,
                        short_name: None,
                        board: None,
                    },
                );
            }
        }
    }
    // lent out (SRV-32): closed by the hub, maybe held by a tool that writes no lock file
    let lent: Vec<_> = {
        let state = hub.state.locked();
        state
            .claims
            .lent_out()
            .map(|c| (c.key.clone(), c.entry()))
            .collect()
    };
    for (key, claim) in lent {
        let state = DeviceStateOwned::Lent { claim };
        match entries
            .iter_mut()
            .find(|(k, _)| key == **k || key.starts_with(&format!("{k}:")))
        {
            Some((_, e)) => e.state = state,
            None => {
                entries.insert(
                    key.clone(),
                    DeviceEntryOwned {
                        key,
                        product: String::new(),
                        serial: String::new(),
                        api: None,
                        state,
                        tunnels: 0,
                        location: None,
                        label: None,
                        api_hash: None,
                        short_name: None,
                        board: None,
                    },
                );
            }
        }
    }
    // CAN nodes, known from what the hub opened only
    let can_nodes = hub.state.locked().can_nodes.clone();
    for (key, entry) in &mut entries {
        if let Some(node) = can_nodes.get(key) {
            node.fill(entry);
        }
    }
    crate::bus::add_to_registry(hub, &mut entries);
    entries.into_values().collect()
}

/// The registry's entry of a USB device plugged in, not opened, by its key: what enumeration tells, with the API,
/// its hash, short name and board from the WireWeaver interface string. `None` for a device without a USB location.
fn usb_entry(d: &DeviceInfo) -> Option<(String, DeviceEntryOwned)> {
    let usb = d.usb.as_ref()?;
    let serial = d.serials.first().map(String::as_str).unwrap_or("");
    let key = holders::key_for(DeviceRef::Usb {
        device: usb,
        iface: None,
    });
    let entry = DeviceEntryOwned {
        key: key.clone(),
        product: d.product.clone(),
        serial: serial.to_string(),
        api: d.api.as_ref().map(|a| format!("{}@{}", a.gid, a.version)),
        state: DeviceStateOwned::Present,
        tunnels: 0,
        location: Some(d.location.clone()),
        label: Some(d.user_label.clone()).filter(|l| !l.is_empty()),
        api_hash: d
            .api
            .as_ref()
            .filter(|a| !a.signature.hash.is_empty())
            .map(|a| a.signature.to_string()),
        short_name: d.api.as_ref().and_then(|a| a.short_name.clone()),
        board: d.api.as_ref().and_then(|a| a.board.clone()),
    };
    Some((key, entry))
}

pub(crate) fn holder_owned(h: &Holder) -> HolderOwned {
    HolderOwned {
        pid: h.pid,
        program: h.program.clone(),
        exe: h.exe.clone(),
        mode: h.mode.to_string(),
        since_ms: h
            .since
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_millis() as u64)
            .unwrap_or(0),
    }
}

/// Watches for plugs, unplugs and holder changes for as long as the hub runs, sending them as events.
pub(crate) async fn watch(hub: Arc<Hub>) {
    let mut hotplug = match nusb::watch_devices() {
        Ok(w) => Some(w),
        Err(e) => {
            debug!("ww hub: no hotplug events ({e}), rescanning every {RESCAN:?}");
            None
        }
    };
    let mut known: BTreeMap<String, DeviceStateOwned> = entries(&hub)
        .await
        .into_iter()
        .map(|e| (e.key, e.state))
        .collect();
    loop {
        let wait = async {
            match hotplug.as_mut() {
                Some(h) => {
                    let _ = tokio::time::timeout(RESCAN, h.next()).await;
                    // a plug comes with several events, and the device needs a moment to enumerate
                    tokio::time::sleep(Duration::from_millis(100)).await;
                }
                None => tokio::time::sleep(RESCAN).await,
            }
        };
        wait.await;
        let now: BTreeMap<String, DeviceStateOwned> = entries(&hub)
            .await
            .into_iter()
            .map(|e| (e.key, e.state))
            .collect();
        for (key, state) in &now {
            match known.get(key) {
                None => {
                    hub.events.send(EventOwned::Plugged { key: key.clone() });
                }
                Some(old) if old != state => {
                    hub.events
                        .send(EventOwned::HolderChanged { key: key.clone() });
                }
                Some(_) => {}
            }
        }
        for key in known.keys() {
            if !now.contains_key(key) {
                hub.events.send(EventOwned::Unplugged { key: key.clone() });
            }
        }
        known = now;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use wire_weaver_client::ApiInfo;

    /// A device's interface string names its short name (API-81) and board (SRV-112): the registry's entry carries
    /// them, with the API and its hash, and a device whose string has none has none.
    #[test]
    fn usb_entry_carries_the_short_name_and_board() {
        let device = |api_id: &str| DeviceInfo {
            location: "usb 3-1.2 c0de:cafe".into(),
            manufacturer: "Acme".into(),
            product: "Portwright".into(),
            serials: vec!["0B135A01".into()],
            user_label: String::new(),
            api: wire_weaver::api_id::parse(api_id)
                .as_ref()
                .map(ApiInfo::from),
            usb: Some("usb:c0de:cafe:0B135A01".parse().unwrap()),
        };
        let named = device("ww:portwright_api@0.2.0 h=042c28cc0c9da99b n=pw b=b135b");
        let (key, entry) = usb_entry(&named).unwrap();
        assert_eq!(key, entry.key);
        assert_eq!(entry.short_name.as_deref(), Some("pw"));
        assert_eq!(entry.board.as_deref(), Some("b135b"));
        assert_eq!(entry.api.as_deref(), Some("portwright_api@0.2.0"));
        assert_eq!(entry.api_hash.as_deref(), Some("042c28cc0c9da99b"));
        assert_eq!(entry.product, "Portwright");

        let unnamed = device("ww:portwright_api@0.2.0 h=042c28cc0c9da99b");
        let (_, entry) = usb_entry(&unnamed).unwrap();
        assert_eq!((entry.short_name, entry.board), (None, None));
    }
}
