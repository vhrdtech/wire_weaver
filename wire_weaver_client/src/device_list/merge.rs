//! One list from the hub's and the direct sources' (CLT-96).

use std::collections::{BTreeMap, BTreeSet};

use semver::Version;
use ww_version::ApiHashOwned;

use super::sources::{Direct, entry};
use super::{DeviceState, ListedDevice, Reach};
use crate::ApiInfo;

/// The hub's entries (reach [Reach::Hub]), then the direct ones it doesn't have; one it has too becomes
/// [Reach::Both], with the hub's key and state and the direct fields the hub left empty. The lock files' holders set
/// the state of the direct ones; a held device found nowhere else is listed as direct when the hub doesn't have it.
/// Sorted by key.
pub(super) fn merge(hub: Option<Vec<ListedDevice>>, direct: Direct) -> Vec<ListedDevice> {
    let Direct {
        found: mut direct,
        held,
    } = direct;
    let mut held_alone = Vec::new();
    for (key, holder) in held {
        let state = DeviceState::Held(Box::new(holder));
        let mut matched = false;
        for d in direct.iter_mut().filter(|d| same_device(&d.key, &key)) {
            matched = true;
            d.state = state.clone();
        }
        if !matched {
            held_alone.push((key, state));
        }
    }
    let mut all: BTreeMap<String, ListedDevice> = hub
        .unwrap_or_default()
        .into_iter()
        .map(|d| (d.key.clone(), d))
        .collect();
    for (key, state) in held_alone {
        if !all.keys().any(|k| same_device(k, &key)) {
            let mut d = entry(key);
            d.state = state;
            all.insert(d.key.clone(), d);
        }
    }
    // a hub entry stands for one device: identical boards without a serial number share its key
    let mut taken = BTreeSet::new();
    for d in direct {
        let mut matched = false;
        for h in all
            .values_mut()
            .filter(|h| h.reach == Reach::Hub && same_device(&h.key, &d.key))
        {
            if taken.insert(h.key.clone()) {
                matched = true;
                h.reach = Reach::Both;
                fill(h, &d);
            }
        }
        if !matched {
            all.insert(d.key.clone(), d);
        }
    }
    all.into_values().collect()
}

/// Two keys of one device: equal, or one is the other with a suffix (`usb:..:<serial>:<iface>` of a holder,
/// `rtt:<probe serial>:<chip>` of a probe found without its chip).
pub(super) fn same_device(a: &str, b: &str) -> bool {
    let longer_of = |long: &str, short: &str| {
        long.strip_prefix(short)
            .is_some_and(|rest| rest.starts_with(':'))
    };
    a == b || longer_of(a, b) || longer_of(b, a)
}

/// The fields of `direct` that `hub` doesn't know.
fn fill(hub: &mut ListedDevice, direct: &ListedDevice) {
    let (h, d) = (&mut hub.info, &direct.info);
    if h.location == hub.key && !d.location.is_empty() {
        h.location.clone_from(&d.location);
    }
    for (field, from) in [
        (&mut h.manufacturer, &d.manufacturer),
        (&mut h.product, &d.product),
        (&mut h.user_label, &d.user_label),
    ] {
        if field.is_empty() {
            field.clone_from(from);
        }
    }
    if h.serials.is_empty() {
        h.serials.clone_from(&d.serials);
    }
    match (&mut h.api, &d.api) {
        (None, Some(api)) => h.api = Some(api.clone()),
        (Some(ha), Some(da)) if ha.gid == da.gid => {
            if ha.signature.hash.is_empty() {
                ha.signature.clone_from(&da.signature);
            }
            if ha.short_name.is_none() {
                ha.short_name.clone_from(&da.short_name);
            }
            if ha.board.is_none() {
                ha.board.clone_from(&da.board);
            }
        }
        _ => {}
    }
    if h.usb.is_none() {
        h.usb.clone_from(&d.usb);
    }
    if hub.urls.is_empty() {
        hub.urls.clone_from(&direct.urls);
    }
}

/// `crate@version` as the hub and the LAN announce an API, with its truncated hash in hex (`None` where the source has
/// none); `None` when it doesn't parse. Short name and board are left `None`.
#[cfg_attr(
    not(any(feature = "hub", feature = "dns_sd")),
    expect(
        dead_code,
        reason = "only the hub's and the LAN's entries name an API in text"
    )
)]
pub(super) fn api_info(api: &str, hash: Option<&str>) -> Option<ApiInfo> {
    let (gid, version) = api.rsplit_once('@')?;
    Some(ApiInfo {
        gid: gid.to_owned(),
        version: Version::parse(version).ok()?,
        signature: ApiHashOwned {
            hash: hash.and_then(|h| hex::decode(h).ok()).unwrap_or_default(),
        },
        short_name: None,
        board: None,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::DeviceInfo;
    use crate::device_list::Transport;
    use crate::holders::{Holder, Mode};

    fn direct(found: Vec<ListedDevice>, held: Vec<(&str, Holder)>) -> Direct {
        Direct {
            found,
            held: held.into_iter().map(|(k, h)| (k.to_owned(), h)).collect(),
        }
    }

    fn holder(pid: u32, mode: Mode) -> Holder {
        Holder {
            pid,
            program: "pw".into(),
            exe: String::new(),
            mode,
            since: std::time::UNIX_EPOCH,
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

    fn device(key: &str, reach: Reach, state: DeviceState) -> ListedDevice {
        ListedDevice {
            key: key.to_owned(),
            transport: Transport::of_key(key),
            reach,
            state,
            tunnels: 0,
            info: DeviceInfo {
                location: key.to_owned(),
                manufacturer: String::new(),
                product: String::new(),
                serials: Vec::new(),
                user_label: String::new(),
                api: None,
                usb: None,
            },
            urls: Vec::new(),
        }
    }

    #[test]
    fn keys_of_one_device() {
        assert!(same_device("usb:c0de:cafe:A1", "usb:c0de:cafe:A1"));
        assert!(same_device("usb:c0de:cafe:A1:2", "usb:c0de:cafe:A1"));
        assert!(same_device("rtt:0B13", "rtt:0B13:STM32H725"));
        assert!(same_device("usb:c0de:cafe@3-1.2:2", "usb:c0de:cafe@3-1.2"));
        assert!(!same_device("usb:c0de:cafe@3-1", "usb:c0de:cafe@3-2"));
        assert!(!same_device("usb:c0de:cafe@3-1", "usb:c0de:cafe@3-1.2"));
        assert!(!same_device("usb:c0de:cafe:A1", "usb:c0de:cafe:A12"));
        assert!(!same_device("rtt:0B1", "rtt:0B13:STM32H725"));
    }

    /// Without a hub every entry is direct; with one, a device both see is `Both` with the hub's key and state and
    /// the direct location, one only the hub has is `Hub`, one only found directly `Direct`.
    #[test]
    fn hub_first_then_direct() {
        let mut usb = device("usb:c0de:cafe:A1", Reach::Direct, DeviceState::Present);
        usb.info.location = "usb 3-1.2 c0de:cafe".into();
        usb.info.product = "Widget".into();
        let probe = device("rtt:0B13", Reach::Direct, DeviceState::Present);
        let inproc = device("inproc:sim/a", Reach::Direct, DeviceState::Present);
        let found = vec![usb.clone(), probe, inproc];

        let alone = merge(None, direct(found.clone(), vec![]));
        assert_eq!(alone.len(), 3);
        assert!(alone.iter().all(|d| d.reach == Reach::Direct));

        let mut hub_usb = device("usb:c0de:cafe:A1", Reach::Hub, DeviceState::Open);
        hub_usb.tunnels = 2;
        hub_usb.info.product = "Widget (hub)".into();
        let hub_rtt = device("rtt:0B13:STM32H725", Reach::Hub, DeviceState::Open);
        let hub_only = device("usbsim:/run/a.sock", Reach::Hub, DeviceState::Open);
        let merged = merge(
            Some(vec![hub_usb, hub_rtt, hub_only]),
            direct(found, vec![]),
        );
        let by_key = |k: &str| merged.iter().find(|d| d.key == k).expect(k);
        let usb = by_key("usb:c0de:cafe:A1");
        assert_eq!(
            (usb.reach, &usb.state, usb.tunnels),
            (Reach::Both, &DeviceState::Open, 2)
        );
        assert_eq!(usb.info.location, "usb 3-1.2 c0de:cafe");
        assert_eq!(
            usb.info.product, "Widget (hub)",
            "the hub's own fields stay"
        );
        assert_eq!(by_key("rtt:0B13:STM32H725").reach, Reach::Both);
        assert!(merged.iter().all(|d| d.key != "rtt:0B13"));
        assert_eq!(by_key("usbsim:/run/a.sock").reach, Reach::Hub);
        assert_eq!(by_key("inproc:sim/a").reach, Reach::Direct);
        let keys: Vec<_> = merged.iter().map(|d| d.key.as_str()).collect();
        let mut sorted = keys.clone();
        sorted.sort_unstable();
        assert_eq!(keys, sorted);
    }

    /// Two identical boards without a serial number: the hub's entry is the one at its port, the other is listed too.
    #[test]
    fn boards_without_a_serial_stay_apart() {
        let one = device("usb:c0de:cafe@3-1", Reach::Direct, DeviceState::Present);
        let two = device("usb:c0de:cafe@3-2", Reach::Direct, DeviceState::Present);
        let hub = device("usb:c0de:cafe@3-1", Reach::Hub, DeviceState::Open);
        let merged = merge(Some(vec![hub]), direct(vec![one, two], vec![]));
        assert_eq!(
            merged
                .iter()
                .map(|d| (d.key.as_str(), d.reach))
                .collect::<Vec<_>>(),
            [
                ("usb:c0de:cafe@3-1", Reach::Both),
                ("usb:c0de:cafe@3-2", Reach::Direct)
            ]
        );
    }

    /// A holder's lock file sets the state of the device it names, by its longer key too; a held device found
    /// nowhere else is listed as direct, unless the hub has it (the hub reads the same lock files).
    #[test]
    fn lock_files_name_holders() {
        let usb = device("usb:c0de:cafe:A1", Reach::Direct, DeviceState::Present);
        let found = vec![usb];
        let held = || {
            vec![
                ("usb:c0de:cafe:A1:2", holder(7, Mode::Direct)),
                ("ipc:/run/dev.sock", holder(9, Mode::Hub)),
            ]
        };
        let alone = merge(None, direct(found.clone(), held()));
        assert_eq!(
            alone
                .iter()
                .map(|d| (d.key.as_str(), d.reach, &d.state))
                .collect::<Vec<_>>(),
            [
                (
                    "ipc:/run/dev.sock",
                    Reach::Direct,
                    &DeviceState::Held(Box::new(holder(9, Mode::Hub)))
                ),
                (
                    "usb:c0de:cafe:A1",
                    Reach::Direct,
                    &DeviceState::Held(Box::new(holder(7, Mode::Direct)))
                ),
            ]
        );

        let hub_ipc = device("ipc:/run/dev.sock", Reach::Hub, DeviceState::Open);
        let merged = merge(Some(vec![hub_ipc.clone()]), direct(found, held()));
        assert_eq!(
            merged[0], hub_ipc,
            "the hub's entry, not made direct by its lock file"
        );
        assert_eq!(merged.len(), 2);
    }

    #[test]
    fn api_strings_parse() {
        let api = api_info("blinky_api@0.1.2", Some("0a1b")).expect("parses");
        assert_eq!(
            (api.gid.as_str(), api.version.to_string()),
            ("blinky_api", "0.1.2".into())
        );
        assert_eq!(api.signature.hash, [0x0a, 0x1b]);
        assert!(api_info("blinky_api", None).is_none());
        assert!(api_info("blinky_api@x", None).is_none());
    }

    /// A hub entry without a short name and board (an older hub's) takes those the device's USB API id names, for the
    /// same API.
    #[test]
    fn short_name_and_board_from_the_direct_entry() {
        let mut hub = device("usb:c0de:cafe:A1", Reach::Hub, DeviceState::Open);
        hub.info.api = api_info("blinky_api@0.1.2", None);
        let mut usb = device("usb:c0de:cafe:A1", Reach::Direct, DeviceState::Present);
        let id = wire_weaver::api_id::parse("ww:blinky_api@0.1.2 n=pw b=b135b").expect("an API id");
        usb.info.api = Some(ApiInfo {
            signature: ApiHashOwned {
                hash: vec![0x0a, 0x1b],
            },
            ..ApiInfo::from(&id)
        });
        let merged = merge(Some(vec![hub]), direct(vec![usb], vec![]));
        let api = merged[0].info.api.as_ref().expect("an API");
        assert_eq!(api.short_name.as_deref(), Some("pw"));
        assert_eq!(api.board.as_deref(), Some("b135b"));
        assert_eq!(api.signature.hash, [0x0a, 0x1b]);
    }
}
