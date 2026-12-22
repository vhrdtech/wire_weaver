//! Completion candidates for the device selection flags ([`crate::DeviceArgs`]), listed live from connected devices
//! without opening them. Completion must never fail loudly: any error gives no candidates.

use clap_complete::CompletionCandidate;
use std::collections::BTreeMap;
use wire_weaver_client::DeviceInfo;

/// Devices reporting a WireWeaver API id, empty on any error.
fn connected_devices() -> Vec<DeviceInfo> {
    let Ok(rt) = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
    else {
        return vec![];
    };
    rt.block_on(wire_weaver_client::list_usb_devices())
        .unwrap_or_default()
}

/// One candidate per distinct non-empty value, with the product (and label) of the devices it came from as help.
pub fn candidates(value: impl Fn(&DeviceInfo) -> Vec<String>) -> Vec<CompletionCandidate> {
    let mut values: BTreeMap<String, Vec<String>> = BTreeMap::new();
    for device in connected_devices() {
        let help = if device.user_label.is_empty() {
            device.product.clone()
        } else {
            format!("{} ({})", device.product, device.user_label)
        };
        for v in value(&device).into_iter().filter(|v| !v.is_empty()) {
            let helps = values.entry(v).or_default();
            if !helps.contains(&help) {
                helps.push(help.clone());
            }
        }
    }
    values
        .into_iter()
        .map(|(v, helps)| CompletionCandidate::new(v).help(Some(helps.join(", ").into())))
        .collect()
}

/// More serial numbers for `-s`: devices that are no WireWeaver devices, but that a command speaks to (a boot ROM in
/// BOOTSEL mode for `ww dfu rp`). The crate of that command registers its source with
/// `inventory::submit!(SerialSource(list))`; `list` gives no candidates on any error.
pub struct SerialSource(pub fn() -> Vec<CompletionCandidate>);

inventory::collect!(SerialSource);

/// Serial numbers of WireWeaver devices, and those of every registered [SerialSource].
pub fn serials() -> Vec<CompletionCandidate> {
    let mut all = candidates(|d| d.serials.clone());
    for source in inventory::iter::<SerialSource>() {
        all.extend((source.0)());
    }
    all
}

/// Serial numbers and user labels of WireWeaver devices (`ww sync DEVICE...`).
pub fn serials_and_labels() -> Vec<CompletionCandidate> {
    candidates(|d| {
        let mut v = d.serials.clone();
        v.push(d.user_label.clone());
        v
    })
}

/// Device keys of `ww hub who`, as the hub names them (`usb:<vid>:<pid>:<serial>`, `usb:<vid>:<pid>@<bus>-<ports>`,
/// `rtt:..` from lock files), with
/// product and label as help.
pub fn device_keys() -> Vec<CompletionCandidate> {
    use wire_weaver_client::holders::{self, DeviceRef};
    let mut out: BTreeMap<String, String> = BTreeMap::new();
    for d in connected_devices() {
        let Some(u) = &d.usb else { continue };
        let key = holders::key_for(DeviceRef::Usb {
            device: u,
            iface: None,
        });
        let help = if d.user_label.is_empty() {
            d.product.clone()
        } else {
            format!("{} ({})", d.product, d.user_label)
        };
        out.insert(key, help);
    }
    for (key, holder) in holders::list() {
        let base = key
            .rsplit_once(':')
            .filter(|(_, i)| i.parse::<u8>().is_ok());
        let known = out.contains_key(&key) || base.is_some_and(|(b, _)| out.contains_key(b));
        if !known {
            out.insert(key, format!("held by {}", holder.program));
        }
    }
    out.into_iter()
        .map(|(k, h)| CompletionCandidate::new(k).help(Some(h.into())))
        .collect()
}

/// Debug probes for `--probe`: serial numbers, and VID:PID for a probe without one, with the probe's name as help.
pub fn probes() -> Vec<CompletionCandidate> {
    wire_weaver_client::list_probes()
        .into_iter()
        .map(|p| {
            let vid_pid = format!("{:04x}:{:04x}", p.vid, p.pid);
            match p.serial {
                Some(serial) => CompletionCandidate::new(serial)
                    .help(Some(format!("{} ({vid_pid})", p.name).into())),
                None => CompletionCandidate::new(vid_pid).help(Some(p.name.into())),
            }
        })
        .collect()
}

/// probe-rs chip names for `--rtt` starting with what is typed so far (a whole list is several thousand names).
pub fn rtt_chips(current: &std::ffi::OsStr) -> Vec<CompletionCandidate> {
    let Some(current) = current.to_str() else {
        return vec![];
    };
    wire_weaver_client::rtt_chips(current)
        .into_iter()
        .map(CompletionCandidate::new)
        .collect()
}

/// Bit rates offered after the `@` of a bus name.
const CAN_BIT_RATES: [&str; 4] = ["1M", "500k", "250k", "125k"];

/// `--can BUS:NODE`: the nodes the ww hub knows (`can:<bus>:<node>` keys) with their product and serial as help, then
/// the buses of this PC as `ww list --can` names them; those starting with what is typed so far.
pub fn can_nodes(current: &std::ffi::OsStr) -> Vec<CompletionCandidate> {
    let Some(current) = current.to_str() else {
        return vec![];
    };
    let buses = can_buses(&wire_weaver_client::can::list_adapters_blocking(), current);
    hub_can_nodes()
        .into_iter()
        .chain(buses)
        .filter(|(value, _)| value.starts_with(current))
        .map(|(value, help)| CompletionCandidate::new(value).help(Some(help.into())))
        .collect()
}

/// The names of the buses of `list` that can be opened, each with its help: up to the `@` of a bit rate first, then
/// with common ones once that is typed.
fn can_buses(list: &wire_weaver_client::can::AdapterList, current: &str) -> Vec<(String, String)> {
    use wire_weaver_client::can::{AdapterRate, AdapterState};
    let mut out = vec![];
    for adapter in &list.adapters {
        if matches!(adapter.state, AdapterState::Blocked(_)) {
            continue;
        }
        let what = [adapter.product.as_str(), adapter.label.as_str()]
            .into_iter()
            .chain([adapter.state.text()])
            .filter(|s| !s.is_empty())
            .collect::<Vec<_>>()
            .join(", ");
        for name in adapter.short.iter().chain([&adapter.name]) {
            let at = format!("{name}@");
            match adapter.rate {
                AdapterRate::OfInterface(_) => out.push((name.clone(), what.clone())),
                AdapterRate::InName if current.starts_with(&at) => out.extend(
                    CAN_BIT_RATES
                        .map(|rate| (format!("{at}{rate}"), format!("{what}, {rate}bit/s"))),
                ),
                AdapterRate::InName => out.push((at, format!("{what}; add the bit rate, 1M"))),
            }
        }
    }
    out
}

/// The CAN nodes the running ww hub lists, `BUS:NODE` with product and serial; empty without a hub or on any error.
fn hub_can_nodes() -> Vec<(String, String)> {
    if !wire_weaver_client::hub::hub_running() {
        return vec![];
    }
    let Ok(rt) = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
    else {
        return vec![];
    };
    rt.block_on(async {
        let hub = wire_weaver_client::hub::HubClient::config(|c| c.hub_api().hub_reconnect(None))
            .connect()
            .await
            .ok()?;
        let devices = hub.registry().devices().call().await.ok()?;
        Some(
            devices
                .into_iter()
                .filter_map(|d| {
                    let node = d.key.strip_prefix("can:")?.to_owned();
                    let help = [d.product.as_str(), d.serial.as_str()]
                        .into_iter()
                        .filter(|s| !s.is_empty())
                        .collect::<Vec<_>>()
                        .join(" ");
                    Some((node, help))
                })
                .collect(),
        )
    })
    .unwrap_or_default()
}

pub fn labels() -> Vec<CompletionCandidate> {
    candidates(|d| vec![d.user_label.clone()])
}

pub fn products() -> Vec<CompletionCandidate> {
    candidates(|d| vec![d.product.clone()])
}

pub fn manufacturers() -> Vec<CompletionCandidate> {
    candidates(|d| vec![d.manufacturer.clone()])
}

pub fn apis() -> Vec<CompletionCandidate> {
    candidates(|d| {
        d.api
            .iter()
            .flat_map(|api| [api.gid.clone(), format!("{}@^{}", api.gid, api.version)])
            .collect()
    })
}

pub fn vid_pids() -> Vec<CompletionCandidate> {
    candidates(|d| d.usb.iter().map(|u| u.id.to_string()).collect())
}

pub fn usb_paths() -> Vec<CompletionCandidate> {
    candidates(|d| {
        d.usb
            .iter()
            .filter_map(|u| u.path.as_ref().map(ToString::to_string))
            .collect()
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn rom_serials() -> Vec<CompletionCandidate> {
        vec![
            CompletionCandidate::new("E661640843522C2F").help(Some("RP2350 Boot (BOOTSEL)".into())),
        ]
    }

    inventory::submit!(SerialSource(rom_serials));

    #[test]
    fn serials_take_the_registered_sources() {
        let all = serials();
        assert!(
            all.iter().any(|c| c.get_value() == "E661640843522C2F"),
            "{all:?}"
        );
    }

    #[test]
    fn can_buses_that_open_complete_with_their_bit_rate_last() {
        use wire_weaver_client::can::{AdapterList, AdapterRate, AdapterState, CanAdapter};
        let opens = || AdapterState::Opens("free".into());
        let down = AdapterState::Blocked("down".into());
        let list = AdapterList::from_iter([
            CanAdapter::new("ww_can:0B135A01", AdapterRate::InName, opens())
                .short(Some("ww_can".into())),
            CanAdapter::new("can0", AdapterRate::OfInterface(None), opens()),
            CanAdapter::new("can1", AdapterRate::OfInterface(None), down),
        ]);
        let names = |current: &str| -> Vec<String> {
            let buses = can_buses(&list, current).into_iter();
            buses.map(|(name, _)| name).collect()
        };
        assert_eq!(names(""), ["ww_can@", "ww_can:0B135A01@", "can0"]);
        let rates = names("ww_can@");
        assert_eq!(rates.first().map(String::as_str), Some("ww_can@1M"));
        assert!(rates.contains(&"ww_can@500k".to_owned()), "{rates:?}");
    }
}
