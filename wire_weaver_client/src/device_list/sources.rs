//! What each source of a [DeviceList] finds (CLT-96).

#[cfg(feature = "dns_sd")]
use super::merge;
use super::{DeviceList, DeviceState, ListError, ListedDevice, Reach, Transport};
use crate::DeviceInfo;
use crate::holders::Holder;

/// A device found directly at `key`, present, its location the key: callers fill in what they know.
pub(super) fn entry(key: String) -> ListedDevice {
    ListedDevice {
        transport: Transport::of_key(&key),
        reach: Reach::Direct,
        state: DeviceState::Present,
        tunnels: 0,
        info: DeviceInfo {
            location: key.clone(),
            manufacturer: String::new(),
            product: String::new(),
            serials: Vec::new(),
            user_label: String::new(),
            api: None,
            usb: None,
        },
        urls: Vec::new(),
        key,
    }
}

/// What the direct sources find.
pub(super) struct Direct {
    /// The devices found, present.
    pub(super) found: Vec<ListedDevice>,
    /// The lock files' holders, by device key.
    pub(super) held: Vec<(String, Holder)>,
}

/// Every device the direct sources find, and the lock files' holders.
pub(super) async fn direct(list: &DeviceList) -> Result<Direct, ListError> {
    #[cfg_attr(
        not(any(
            feature = "usb",
            feature = "rtt",
            feature = "in_process",
            feature = "dns_sd"
        )),
        expect(unused_mut, reason = "every source that adds to it is off")
    )]
    let mut found: Vec<ListedDevice> = Vec::new();
    #[cfg(feature = "usb")]
    {
        use super::UsbSource;
        let usb = match list.usb {
            UsbSource::Off => Vec::new(),
            UsbSource::WireWeaver => crate::list_usb_devices().await.map_err(ListError::Usb)?,
            UsbSource::All => crate::list_all_usb_devices()
                .await
                .map_err(ListError::Usb)?,
        };
        for info in usb {
            // identical boards without a serial number differ by their port, which their key holds
            let Some(key) = crate::hub::key_of(&info) else {
                continue;
            };
            let mut d = entry(key);
            d.info = info;
            found.push(d);
        }
    }
    #[cfg(feature = "rtt")]
    if list.rtt {
        // probe-rs enumerates USB synchronously
        let probes = tokio::task::spawn_blocking(crate::list_probes)
            .await
            .unwrap_or_default();
        for p in probes {
            let serial = p.serial.unwrap_or_default();
            let mut d = entry(format!("rtt:{serial}"));
            d.info.location = format!("probe {:04x}:{:04x}", p.vid, p.pid);
            d.info.product = p.name;
            d.info.serials = vec![serial].into_iter().filter(|s| !s.is_empty()).collect();
            found.push(d);
        }
    }
    #[cfg(feature = "in_process")]
    if list.in_process {
        for path in crate::in_process::devices() {
            found.push(entry(format!("inproc:{path}")));
        }
    }
    #[cfg(feature = "dns_sd")]
    if let Some(discovery) = &list.lan {
        for s in discovery.servers().iter() {
            let mut d = entry(format!("lan:{}", s.instance()));
            d.info.product = s.instance().to_owned();
            d.info.api = s.api().and_then(|api| merge::api_info(api, None));
            d.urls = s.websocket_urls();
            if let Some(url) = d.urls.first() {
                d.info.location.clone_from(url);
            }
            found.push(d);
        }
    }
    let held = if list.lock_files {
        // files and OS locks: off the runtime's thread
        tokio::task::spawn_blocking(crate::holders::list)
            .await
            .unwrap_or_default()
    } else {
        Vec::new()
    };
    Ok(Direct { found, held })
}

#[cfg(feature = "hub")]
pub(super) use hub::{HubFeed, connect_hub, hub_entries};
#[cfg(not(feature = "hub"))]
pub(super) use no_hub::{HubFeed, connect_hub, hub_entries};

#[cfg(not(feature = "hub"))]
mod no_hub {
    use super::{DeviceList, ListedDevice};
    use std::time::Duration;

    /// No hub without the `hub` feature.
    pub(in crate::device_list) enum Hub {}

    /// No hub's events either.
    pub(in crate::device_list) enum HubFeed {}

    impl HubFeed {
        pub(in crate::device_list) async fn subscribe(hub: Hub) -> Option<HubFeed> {
            match hub {}
        }

        pub(in crate::device_list) fn hub(&self) -> &Hub {
            match *self {}
        }

        pub(in crate::device_list) async fn changed(&mut self) -> bool {
            match *self {}
        }
    }

    pub(in crate::device_list) async fn connect_hub(_list: &DeviceList) -> Option<Hub> {
        None
    }

    pub(in crate::device_list) async fn hub_entries(
        hub: &Hub,
        _timeout: Duration,
    ) -> Option<Vec<ListedDevice>> {
        match *hub {}
    }
}

#[cfg(feature = "hub")]
mod hub {
    use std::time::{Duration, SystemTime, UNIX_EPOCH};

    use tracing::debug;
    use ww_hub_api::{
        ClientEntryOwned, DeviceEntryOwned, DeviceStateOwned, EventOwned, HolderOwned,
    };

    use super::{DeviceList, DeviceState, ListedDevice, Reach, Transport, entry};
    use crate::device_list::HubSource;
    use crate::device_list::merge;
    use crate::holders::{Holder, Mode};

    pub(in crate::device_list) type Hub = crate::hub::HubClient;

    /// A hub with its registry's events, for a watch.
    pub(in crate::device_list) struct HubFeed {
        hub: Hub,
        events: crate::Stream<EventOwned>,
    }

    impl HubFeed {
        /// Follows `hub`'s events; `None` when it doesn't take the subscription.
        pub(in crate::device_list) async fn subscribe(hub: Hub) -> Option<HubFeed> {
            match hub.registry().events().call().await {
                Ok(events) => Some(HubFeed { hub, events }),
                Err(e) => {
                    debug!("device list: no events from the hub: {e:?}");
                    None
                }
            }
        }

        pub(in crate::device_list) fn hub(&self) -> &Hub {
            &self.hub
        }

        /// Waits for an event of the hub: `true` when the list may have changed, `false` when the hub goes (it
        /// exited, or hands over to a newer one).
        pub(in crate::device_list) async fn changed(&mut self) -> bool {
            match self.events.recv().await {
                Ok(EventOwned::Handover) => false,
                Ok(_) => true,
                Err(e) => {
                    debug!("device list: the hub's events ended: {e:?}");
                    false
                }
            }
        }
    }

    /// The hub [DeviceList] asks, when it runs and accepts within the list's timeout.
    pub(in crate::device_list) async fn connect_hub(list: &DeviceList) -> Option<Hub> {
        let at = match &list.hub {
            HubSource::Off => return None,
            HubSource::Running if !crate::hub::hub_running() => return None,
            HubSource::Running => None,
            HubSource::At(path) => Some(path.display().to_string()),
        };
        let connect = Hub::config(|c| match &at {
            Some(path) => c.hub_api_at(path.clone()),
            None => c,
        })
        .connect();
        match tokio::time::timeout(list.hub_timeout, connect).await {
            Ok(Ok(hub)) => Some(hub),
            Ok(Err(e)) => {
                debug!("device list without the hub: {e:#}");
                None
            }
            Err(_) => {
                debug!(
                    "device list without the hub: no answer within {:?}",
                    list.hub_timeout
                );
                None
            }
        }
    }

    /// The hub's registry, `None` when the hub doesn't answer within `timeout`.
    pub(in crate::device_list) async fn hub_entries(
        hub: &Hub,
        timeout: Duration,
    ) -> Option<Vec<ListedDevice>> {
        match hub.registry().devices().with_timeout(timeout).call().await {
            Ok(entries) => Some(entries.into_iter().map(listed).collect()),
            Err(e) => {
                debug!("device list without the hub: {e:?}");
                None
            }
        }
    }

    fn listed(e: DeviceEntryOwned) -> ListedDevice {
        let mut d = entry(e.key);
        d.transport = Transport::of_key(&d.key);
        d.reach = Reach::Hub;
        d.state = state(e.state);
        d.tunnels = e.tunnels;
        if let Some(location) = e.location {
            d.info.location = location;
        }
        d.info.product = e.product;
        d.info.serials = vec![e.serial]
            .into_iter()
            .filter(|s| !s.is_empty())
            .collect();
        d.info.user_label = e.label.unwrap_or_default();
        d.info.api = e
            .api
            .as_deref()
            .and_then(|api| merge::api_info(api, e.api_hash.as_deref()));
        if let Some(api) = &mut d.info.api {
            api.short_name = e.short_name;
            api.board = e.board;
        }
        d
    }

    fn state(state: DeviceStateOwned) -> DeviceState {
        match state {
            DeviceStateOwned::Absent => DeviceState::Absent,
            DeviceStateOwned::Present => DeviceState::Present,
            DeviceStateOwned::Open => DeviceState::Open,
            DeviceStateOwned::HeldElsewhere { holder } => DeviceState::Held(Box::new(held(holder))),
            DeviceStateOwned::Faulted { why } => DeviceState::Faulted(why),
            DeviceStateOwned::Lent { claim } => DeviceState::Lent {
                holder: Box::new(client(claim.holder)),
                purpose: claim.purpose,
            },
            DeviceStateOwned::Unknown(_) => DeviceState::Unknown,
        }
    }

    fn since(ms: u64) -> SystemTime {
        UNIX_EPOCH + Duration::from_millis(ms)
    }

    /// A holder as the hub read it from the lock file: the fields the hub's registry carries.
    fn held(h: HolderOwned) -> Holder {
        Holder {
            pid: h.pid,
            program: h.program,
            exe: h.exe,
            mode: if h.mode == "hub" {
                Mode::Hub
            } else {
                Mode::Direct
            },
            since: since(h.since_ms),
            ww_version: String::new(),
            kind: String::new(),
            user: String::new(),
            host: String::new(),
            label: String::new(),
            purpose: String::new(),
            instance_id: 0,
            handover: String::new(),
        }
    }

    /// A program connected to the hub, as a holder: it holds a lent device outside the hub.
    fn client(c: ClientEntryOwned) -> Holder {
        Holder {
            pid: c.pid,
            program: c.program,
            exe: String::new(),
            mode: Mode::Direct,
            since: since(c.since_ms),
            ww_version: String::new(),
            kind: c.kind,
            user: c.user,
            host: c.host,
            label: String::new(),
            purpose: String::new(),
            instance_id: c.instance_id,
            handover: String::new(),
        }
    }

    #[cfg(test)]
    mod tests {
        use super::*;

        /// A hub entry's short name and board list with the device's API.
        #[test]
        fn a_hub_entry_lists_with_its_short_name_and_board() {
            let d = listed(DeviceEntryOwned {
                key: "usb:c0de:cafe:A1".into(),
                product: "Power board".into(),
                serial: "A1".into(),
                api: Some("pw_api@0.1.0".into()),
                state: DeviceStateOwned::Open,
                tunnels: 1,
                location: None,
                label: None,
                api_hash: Some("0a1b".into()),
                short_name: Some("pw".into()),
                board: Some("b135b".into()),
            });
            let api = d.info.api.expect("the entry names its API");
            assert_eq!(api.short_name.as_deref(), Some("pw"));
            assert_eq!(api.board.as_deref(), Some("b135b"));
            assert_eq!(api.gid, "pw_api");
        }
    }
}
