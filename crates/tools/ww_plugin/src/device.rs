//! Device selection shared by all commands working with a device.
//!
//! Each setting is taken from the first source that has it: command line flag, environment variable,
//! project `ww.toml` (current directory or its closest parent), otherwise it is not used.
//! Settings of different kinds are combined, e.g. `api` from ww.toml and `--serial` narrow the selection together.
//!
//! `rtt` connects through a debug probe instead of USB (TOOL-20): `probe` and `probe_speed_khz` go with it, `elf` too,
//! the USB filters (`serial`, `label`, ..) don't, and `api` is checked once connected. `websocket` connects to one
//! WebSocket address instead of USB (CLT-85) the same way: no USB filters, `api` checked once connected. `can` connects
//! to one node of a CAN bus, `BUS:NODE` (TR-6), the same way again.

use crate::complete;
use anyhow::{Context, Result, bail};
use clap::parser::ValueSource;
use clap::{ArgMatches, Args, ValueHint};
use clap_complete::{ArgValueCandidates, ArgValueCompleter};
use semver::VersionReq;
use std::collections::BTreeMap;
use std::fmt::{Display, Formatter};
use std::path::{Path, PathBuf};
use std::time::Duration;
use wire_weaver_client::untrusted::escape;
use wire_weaver_client::{ClientConfig, UsbDevice, UsbId};

pub const CONFIG_FILE: &str = "ww.toml";
/// Table in ww.toml holding device selection settings.
pub const DEVICE_TABLE: &str = "device";

/// Setting names, same for command line flags (with '-' instead of '_'), ww.toml keys and environment variables
/// (upper case with `WW_` prefix).
pub const KEYS: [&str; 15] = [
    "serial",
    "label",
    "product",
    "manufacturer",
    "api",
    "vid_pid",
    "usb_path",
    "rtt",
    "websocket",
    "can",
    "probe",
    "elf",
    "probe_speed_khz",
    "timeout_ms",
    "link_setup_timeout_ms",
];

/// Settings holding a number (integers in ww.toml).
pub const NUMERIC_KEYS: [&str; 3] = ["timeout_ms", "link_setup_timeout_ms", "probe_speed_khz"];

/// Filters describing a USB device, which a device behind a debug probe doesn't have.
const USB_KEYS: [&str; 6] = [
    "serial",
    "label",
    "product",
    "manufacturer",
    "vid_pid",
    "usb_path",
];

/// The schemes of the keys `ww list` shows (`<scheme>:..`), see `wire_weaver_client::device_list::ListedDevice::key`.
const KEY_SCHEMES: [&str; 7] = ["usb", "usbsim", "ipc", "inproc", "rtt", "can", "lan"];

/// Whether `device` is a key `ww list` shows, `ipc:..` or `usb:..`, rather than a serial number or its part.
pub fn is_device_key(device: &str) -> bool {
    device
        .split_once(':')
        .is_some_and(|(scheme, _)| KEY_SCHEMES.contains(&scheme))
}

/// A key the hub alone takes: any but a USB one, which is also found and opened directly.
fn is_hub_only_key(device: &str) -> bool {
    is_device_key(device) && !device.starts_with("usb:")
}

/// The `serial` setting that names a device by a key only the hub takes.
fn hub_key_setting(settings: &[Setting]) -> Option<&Setting> {
    settings
        .iter()
        .find(|s| s.key == "serial" && is_hub_only_key(&s.value))
}

/// Settings that only mean something with `rtt` (`elf` also names the ELF `counters` and `report` decode with).
const PROBE_KEYS: [&str; 2] = ["probe", "probe_speed_khz"];

#[derive(Args)]
#[command(next_help_heading = "Device selection (flags > env variables > ww.toml)")]
pub struct DeviceArgs {
    /// Serial number or its part (case-insensitive), or a `ww list` key
    #[arg(short, long, env = "WW_SERIAL", global = true, add = ArgValueCandidates::new(complete::serials))]
    serial: Option<String>,

    /// User label (case-insensitive)
    #[arg(short, long, env = "WW_LABEL", global = true, add = ArgValueCandidates::new(complete::labels))]
    label: Option<String>,

    /// Product description containing this substring (case-insensitive)
    #[arg(short, long, env = "WW_PRODUCT", global = true, add = ArgValueCandidates::new(complete::products))]
    product: Option<String>,

    /// Manufacturer containing this substring (case-insensitive)
    #[arg(long, env = "WW_MANUFACTURER", global = true, add = ArgValueCandidates::new(complete::manufacturers))]
    manufacturer: Option<String>,

    /// Implemented API, optionally with a version requirement: name or name@req, e.g. blinky_api@^0.1
    #[arg(long, env = "WW_API", global = true, add = ArgValueCandidates::new(complete::apis), value_name = "NAME[@REQ]")]
    api: Option<String>,

    /// USB vendor and product id in hex, e.g. c0de:cafe
    #[arg(long, env = "WW_VID_PID", global = true, add = ArgValueCandidates::new(complete::vid_pids), value_name = "VID:PID")]
    vid_pid: Option<String>,

    /// USB bus and port chain as shown by 'ww list', e.g. 3-1.2
    #[arg(long, env = "WW_USB_PATH", global = true, add = ArgValueCandidates::new(complete::usb_paths), value_name = "BUS-PORTS")]
    usb_path: Option<String>,

    /// Connect over RTT through a debug probe instead of USB: the probe-rs chip name, e.g. STM32G0B1RETx
    #[arg(long, env = "WW_RTT", global = true, value_name = "CHIP", add = ArgValueCompleter::new(complete::rtt_chips))]
    rtt: Option<String>,

    /// Connect over WebSocket instead of USB: the device's URL, e.g. ws://127.0.0.1:8080/ww
    #[arg(long, env = "WW_WEBSOCKET", global = true, value_name = "URL", value_hint = ValueHint::Url)]
    websocket: Option<String>,

    /// Connect to a node of a CAN bus instead of USB: BUS:NODE, the bus name (ww_can@1M, gs_usb@500k, can0) and the
    /// node id 1-63, e.g. ww_can@1M:16; 'ww list --can' shows the buses, 'ww list --can BUS' the nodes of one
    #[arg(long, env = "WW_CAN", global = true, value_name = "BUS:NODE", num_args = 0..=1, default_missing_value = "", add = ArgValueCompleter::new(complete::can_nodes))]
    can: Option<String>,

    /// Debug probe to use with --rtt, when there are several: its serial number or a part of it, VID:PID in hex or
    /// VID:PID:SERIAL
    #[arg(long, env = "WW_PROBE", global = true, value_name = "SERIAL|VID:PID", add = ArgValueCandidates::new(complete::probes))]
    probe: Option<String>,

    /// Firmware ELF file: with --rtt the RTT control block address is taken from it instead of scanning RAM (~1.5 s on
    /// an ST-LINK; RAM is still scanned if the running firmware doesn't match it); `counters` and `report` decode
    /// with it when given here on the command line
    #[arg(long, env = "WW_ELF", global = true, value_name = "ELF", value_hint = ValueHint::FilePath)]
    elf: Option<String>,

    /// SWD clock with --rtt in kHz (the probe's default if not given)
    #[arg(long, env = "WW_PROBE_SPEED_KHZ", global = true, value_name = "KHZ")]
    probe_speed_khz: Option<String>,

    /// Request timeout in milliseconds
    #[arg(long, env = "WW_TIMEOUT_MS", global = true, value_name = "MS")]
    timeout_ms: Option<String>,

    /// How long to wait for the device to answer when connecting, in milliseconds (default depends on the transport:
    /// 1000 for USB), raise it if connecting fails with "LinkSetup was not received"
    #[arg(
        long,
        env = "WW_LINK_SETUP_TIMEOUT_MS",
        global = true,
        value_name = "MS"
    )]
    link_setup_timeout_ms: Option<String>,

    /// Project config file to use instead of ww.toml in the current directory or its closest parent
    #[arg(long, env = "WW_CONFIG", global = true, value_name = "PATH", value_hint = ValueHint::FilePath)]
    config: Option<PathBuf>,

    /// Do not load ww.toml
    #[arg(long, env = "WW_NO_CONFIG", global = true)]
    no_config: bool,
}

#[derive(Clone, Debug)]
pub enum Source {
    Flag,
    Env,
    File(PathBuf),
}

#[derive(Clone, Debug)]
pub struct Setting {
    pub key: &'static str,
    pub value: String,
    pub source: Source,
}

/// Resolved device selection.
pub struct Selection {
    pub settings: Vec<Setting>,
    /// USB filters left out because `rtt` from a source that comes first selects a debug probe.
    pub unused: Vec<Setting>,
    /// Project config file, if one was found and loaded.
    pub file: Option<PathBuf>,
    /// Where `--config`/`WW_CONFIG` points to, even if it does not exist yet.
    pub explicit_file: Option<PathBuf>,
    client_config: ClientConfig,
}

impl Selection {
    /// `allow_missing_file` lets `--config` point to a file that doesn't exist yet (to save into it).
    pub fn resolve(matches: &ArgMatches, allow_missing_file: bool) -> Result<Self> {
        let explicit_file = matches.get_one::<PathBuf>("config").cloned();
        let file = if matches.get_flag("no_config") {
            None
        } else if let Some(path) = &explicit_file {
            if path.is_file() {
                Some(path.clone())
            } else if allow_missing_file {
                None
            } else {
                bail!("config file '{}' not found", path.display());
            }
        } else {
            find_config_file()?
        };
        let file_table = file.as_deref().map(load_device_table).transpose()?;

        let mut settings = vec![];
        for key in KEYS {
            let from_args = matches.get_one::<String>(key).and_then(|value| {
                let source = match matches.value_source(key)? {
                    ValueSource::CommandLine => Source::Flag,
                    ValueSource::EnvVariable => Source::Env,
                    _ => return None,
                };
                Some((value.clone(), source))
            });
            let from_file = file_table.as_ref().and_then(|t| t.get(key)).map(|value| {
                (
                    value.clone(),
                    Source::File(file.clone().expect("table is only loaded from a file")),
                )
            });
            if let Some((value, source)) = from_args.or(from_file) {
                settings.push(Setting { key, value, source });
            }
        }

        let (used, unused) = split_by_transport(&settings)?;
        let client_config = client_config(&used)?;
        Ok(Self {
            settings,
            unused,
            file,
            explicit_file,
            client_config,
        })
    }

    pub fn client_config(&self) -> ClientConfig {
        self.client_config.clone()
    }

    /// The config for a command's DEVICE argument, a serial number or a key `ww list` shows, narrowed by the selection.
    /// A serial number is matched exactly.
    pub fn client_config_for(&self, device: &str) -> Result<ClientConfig> {
        if !is_device_key(device) {
            return Ok(self.client_config().serial_eq(device.to_owned()));
        }
        let mut settings = self.settings.clone();
        settings.retain(|s| s.key != "serial");
        settings.push(Setting {
            key: "serial",
            value: device.to_owned(),
            source: Source::Flag,
        });
        let (used, _) = split_by_transport(&settings)?;
        client_config(&used)
    }

    /// The key that selects the device through the hub alone (`ipc:`, `usbsim:`, `can:`, ..), from `--serial` or
    /// ww.toml. `None` for a USB key, which also selects a device found on USB.
    pub fn hub_only_key(&self) -> Option<&str> {
        hub_key_setting(&self.settings)
            .filter(|_| !self.unused.iter().any(|u| u.key == "serial"))
            .map(|s| s.value.as_str())
    }

    /// Refuses a selection that names no device to connect to: `--can` with a bus and no node, which only `ww list`
    /// takes; the error lists the buses. Called before connecting; [Selection::client_config] of such a selection
    /// finds nothing.
    pub fn check_connectable(&self) -> Result<()> {
        let Some(s) = self.settings.iter().find(|s| s.key == "can") else {
            return Ok(());
        };
        let Err(e) = parse_can(&s.value) else {
            return Ok(());
        };
        let list = wire_weaver_client::can::list_adapters_blocking();
        bail!(
            "invalid can '{}' from {}: {}",
            escape(&s.value),
            s.source.describe(s.key),
            no_node(&s.value, &e, &list)
        )
    }

    /// `--elf` from the command line: the ELF `counters` and `report` decode with instead of looking for the one
    /// with the device's build id. From an env variable or ww.toml it's only the RTT control block's.
    pub fn elf_flag(&self) -> Option<PathBuf> {
        self.settings
            .iter()
            .find(|s| s.key == "elf" && matches!(s.source, Source::Flag))
            .map(elf_path)
    }

    /// The chip, when the device is reached over RTT through a debug probe.
    pub fn rtt(&self) -> Option<&str> {
        self.get("rtt")
    }

    /// The URL, when the device is reached over WebSocket.
    pub fn websocket(&self) -> Option<&str> {
        self.get("websocket")
    }

    /// The bus and node, when the device is a node of a CAN bus.
    pub fn can(&self) -> Option<(&str, wire_weaver_client::can::CanNodeId)> {
        parse_can(self.get("can")?).ok()
    }

    /// The bus `--can` names, and its node when given: what `ww list --can` reads, where a bare bus name is the bus
    /// (`ww_can@1M`), and a value whose last `:` part is a node id names that node (`ww_can@1M:16`). An empty bus is
    /// `--can` without a value: the buses themselves.
    pub fn can_bus(&self) -> Option<(&str, Option<wire_weaver_client::can::CanNodeId>)> {
        let raw = self.get("can")?;
        Some(match parse_can(raw) {
            Ok((bus, node)) => (bus, Some(node)),
            Err(_) => (raw, None),
        })
    }

    /// The hub's name of the CAN node, `can:<bus>:<node>`.
    pub fn can_key(&self) -> Option<String> {
        let (bus, node) = self.can()?;
        Some(format!("can:{bus}:{}", node.get()))
    }

    /// How a failed connect names the way to see what there is: `ww list` for USB, `ww list --probes` for RTT,
    /// `ww list --can BUS` for a CAN bus, nothing for a WebSocket address.
    pub fn list_hint(&self) -> &'static str {
        if self.rtt().is_some() {
            ", run 'ww list --probes' to see connected debug probes"
        } else if self.can_bus().is_some() {
            ", run 'ww list --can' to see the buses, 'ww list --can BUS' the nodes of one"
        } else if self.websocket().is_some() {
            ""
        } else {
            ", run 'ww list' to see connected devices"
        }
    }

    pub fn get(&self, key: &str) -> Option<&str> {
        self.settings
            .iter()
            .find(|s| s.key == key)
            .map(|s| s.value.as_str())
    }

    /// The single debug probe `--probe` picks for `--rtt` (any one, when it doesn't narrow down to one).
    pub fn rtt_probe(&self) -> Result<wire_weaver_client::ProbeInfo> {
        let probes = wire_weaver_client::list_probes();
        if probes.is_empty() {
            bail!(
                "no debug probe found, is it plugged in? (`probe-rs list` shows what probe-rs sees)"
            );
        }
        let filter = self.get("probe").map(ProbeFilter::parse).transpose()?;
        let mut matching: Vec<_> = probes
            .iter()
            .filter(|p| filter.as_ref().is_none_or(|f| f.matches(p)))
            .cloned()
            .collect();
        match matching.len() {
            1 => Ok(matching.remove(0)),
            0 => bail!(
                "no debug probe matches --probe {}, found: {}",
                self.get("probe").unwrap_or_default(),
                probe_names(&probes)
            ),
            _ => bail!(
                "several debug probes found, pick one with --probe SERIAL: {}",
                probe_names(&matching)
            ),
        }
    }

    /// The hub's and the lock file's name of the device: `rtt:<probe serial>:<chip>` over RTT, see
    /// [holders::key_for](wire_weaver_client::holders::key_for).
    pub fn rtt_key(&self) -> Result<Option<String>> {
        let Some(chip) = self.rtt() else {
            return Ok(None);
        };
        let probe = self.rtt_probe()?;
        Ok(Some(wire_weaver_client::holders::key_for(
            wire_weaver_client::holders::DeviceRef::Rtt {
                probe_serial: probe.serial.as_deref().unwrap_or_default(),
                chip,
            },
        )))
    }

    /// Over RTT, WebSocket and CAN the device isn't known before connecting: checks `api` on the connected device.
    /// Nothing to do over USB, where the device was picked by it.
    pub fn check_connected(
        &self,
        api: &wire_weaver_client::ww_version::FullVersionOwned,
    ) -> Result<()> {
        if self.rtt().is_none()
            && self.websocket().is_none()
            && self.can().is_none()
            && self.hub_only_key().is_none()
        {
            return Ok(());
        }
        let Some(setting) = self.settings.iter().find(|s| s.key == "api") else {
            return Ok(());
        };
        let (gid, req) = parse_api(&setting.value)?;
        let version = semver::Version::new(
            api.version.major.0 as u64,
            api.version.minor.0 as u64,
            api.version.patch.0 as u64,
        );
        if api.crate_id != gid || !req.matches(&version) {
            bail!(
                "the device {} serves {} {version}, not api={} ({})",
                match (self.websocket(), self.can()) {
                    (Some(url), _) => format!("at {url}"),
                    (None, Some((bus, node))) => format!("{} on {bus}", node.get()),
                    (None, None) => match self.hub_only_key() {
                        Some(key) => format!("{} through the ww hub", escape(key)),
                        None => "behind the probe".to_owned(),
                    },
                },
                api.crate_id,
                setting.value,
                setting.source.describe(setting.key)
            );
        }
        Ok(())
    }

    /// Whether any of the settings came from the project config file.
    pub fn uses_file(&self) -> bool {
        self.settings
            .iter()
            .any(|s| matches!(s.source, Source::File(_)))
    }
}

impl Display for Selection {
    fn fmt(&self, f: &mut Formatter<'_>) -> std::fmt::Result {
        if self.settings.is_empty() {
            return write!(f, "no device selection filters");
        }
        let used = self
            .settings
            .iter()
            .filter(|s| !self.unused.iter().any(|u| u.key == s.key));
        for (i, s) in used.enumerate() {
            if i > 0 {
                write!(f, ", ")?;
            }
            write!(f, "{}={} ({})", s.key, s.value, s.source.describe(s.key))?;
        }
        if !self.unused.is_empty() {
            let keys: Vec<_> = self.unused.iter().map(|s| s.key).collect();
            let over = if self.hub_only_key().is_some() {
                "the ww hub"
            } else if self.rtt().is_some() {
                "RTT"
            } else if self.can().is_some() {
                "CAN"
            } else {
                "WebSocket"
            };
            write!(f, "; not used over {over}: {}", keys.join(", "))?;
        }
        Ok(())
    }
}

impl Source {
    /// Flags win over env variables, which win over ww.toml.
    fn rank(&self) -> u8 {
        match self {
            Source::Flag => 2,
            Source::Env => 1,
            Source::File(_) => 0,
        }
    }
}

/// Settings that pick a transport other than USB: a debug probe, a WebSocket address or a CAN node.
const TRANSPORT_KEYS: [&str; 3] = ["rtt", "websocket", "can"];

/// Settings used and left out. With `rtt`, `websocket` or `can`, the USB filters from a source that comes after it
/// (ww.toml under `--rtt`) are left out, the ones from the same or a stronger one are an error: they'd select a USB
/// device.
/// Without `rtt`, a probe setting is an error; two of `rtt`, `websocket` and `can` together are one too.
fn split_by_transport(settings: &[Setting]) -> Result<(Vec<Setting>, Vec<Setting>)> {
    if let Some(s) = settings.iter().find(|s| PROBE_KEYS.contains(&s.key))
        && !settings.iter().any(|s| s.key == "rtt")
    {
        bail!(
            "{}={} ({}) needs rtt: pass --rtt CHIP to connect through a debug probe",
            s.key,
            s.value,
            s.source.describe(s.key)
        );
    }
    let mut transports = settings.iter().filter(|s| TRANSPORT_KEYS.contains(&s.key));
    // a key only the hub takes picks the way too, unless another setting does (then it is a USB filter there)
    let Some(transport) = transports.next().or_else(|| hub_key_setting(settings)) else {
        return Ok((settings.to_vec(), vec![]));
    };
    if let Some(other) = transports.next() {
        bail!(
            "{}={} ({}) and {}={} ({}) both pick how to connect: pass one of them",
            transport.key,
            transport.value,
            transport.source.describe(transport.key),
            other.key,
            other.value,
            other.source.describe(other.key)
        );
    }
    let mut used = vec![];
    let mut unused = vec![];
    for s in settings {
        if !USB_KEYS.contains(&s.key) || std::ptr::eq(s, transport) {
            used.push(s.clone());
        } else if s.source.rank() < transport.source.rank() {
            unused.push(s.clone());
        } else {
            let hint = match transport.key {
                "rtt" => {
                    "connects through a debug probe: pick the probe with --probe SERIAL or VID:PID"
                }
                "can" => "connects to that node alone",
                "serial" => "names one device by its key",
                _ => "connects to that address alone",
            };
            bail!(
                "{}={} ({}) selects a USB device, but {}={} ({}) {hint}",
                s.key,
                s.value,
                s.source.describe(s.key),
                transport.key,
                transport.value,
                transport.source.describe(transport.key)
            );
        }
    }
    Ok((used, unused))
}

/// USB filters, or the device's filters, then RTT with the probe's (see [ClientConfig::rtt]) or the WebSocket URL.
fn client_config(settings: &[Setting]) -> Result<ClientConfig> {
    fn with_context<T>(r: Result<T>, s: &Setting) -> Result<T> {
        r.with_context(|| {
            format!(
                "invalid {} '{}' from {}",
                s.key,
                s.value,
                s.source.describe(s.key)
            )
        })
    }
    let rtt = settings.iter().find(|s| s.key == "rtt");
    let websocket = settings.iter().find(|s| s.key == "websocket");
    let can = settings.iter().find(|s| s.key == "can");
    let hub_key = hub_key_setting(settings)
        .filter(|_| !settings.iter().any(|s| TRANSPORT_KEYS.contains(&s.key)));
    let mut config = match (rtt, websocket, can) {
        (None, None, None) if hub_key.is_some() => {
            ClientConfig::new().hub_device(hub_key.map(|s| s.value.clone()).unwrap_or_default())
        }
        (Some(_), _, _) => ClientConfig::new(),
        (None, Some(s), _) => {
            with_context(check_websocket_url(&s.value), s)?;
            ClientConfig::new()
                .websocket_url(s.value.clone())
                .no_ww_usb()
        }
        // a bus without a node is what `ww list --can BUS` takes; connecting refuses it (check_connectable)
        (None, None, Some(s)) => match parse_can(&s.value) {
            Ok((bus, node)) => ClientConfig::new().can(bus.to_owned(), node).no_ww_usb(),
            Err(_) => ClientConfig::new().no_ww_usb().no_can(),
        },
        (None, None, None) => ClientConfig::new().usb(),
    };
    for s in settings.iter().filter(|s| {
        !TRANSPORT_KEYS.contains(&s.key)
            && s.key != "elf"
            && !PROBE_KEYS.contains(&s.key)
            && !hub_key.is_some_and(|k| std::ptr::eq(k, *s))
    }) {
        config = with_context(apply(config, s.key, &s.value), s)?;
    }
    let Some(rtt) = rtt else {
        return Ok(config);
    };
    let speed_hz = match settings.iter().find(|s| s.key == "probe_speed_khz") {
        Some(s) => {
            let khz = with_context(
                s.value.parse::<std::num::NonZeroU32>().map_err(Into::into),
                s,
            )?;
            Some(khz.get().saturating_mul(1000))
        }
        None => None,
    };
    with_context(check_chip(&rtt.value), rtt)?;
    config = config.rtt(rtt.value.clone(), speed_hz);
    if let Some(s) = settings.iter().find(|s| s.key == "probe") {
        config = with_context(ProbeFilter::parse(&s.value), s)?.apply(config);
    }
    if let Some(s) = settings.iter().find(|s| s.key == "elf") {
        config = config.rtt_elf(elf_path(s));
    }
    Ok(config)
}

/// Why the `--can` value `value` names no node, as [parse_can] says in `error`: the nodes of its bus when it names one
/// of `list`, else the buses there are.
fn no_node(
    value: &str,
    error: &anyhow::Error,
    list: &wire_weaver_client::can::AdapterList,
) -> String {
    let bus_of_node = value.rsplit_once(':').map(|(bus, _)| bus);
    let bus = [Some(value), bus_of_node]
        .into_iter()
        .flatten()
        .find(|bus| list.names(bus));
    match bus {
        Some(bus) => format!(
            "{error}; 'ww list --can {}' shows the nodes of the bus",
            escape(bus)
        ),
        None => match list.closest(value).filter(|_| !value.is_empty()) {
            Some(closest) => format!("{error}; try '{}:NODE'\n{list}", escape(&closest)),
            None => format!("{error}\n{list}"),
        },
    }
}

/// `BUS:NODE`: the bus name, which may hold `:` itself (`gs_usb:SERIAL@1M`), and the node id in decimal after the last
/// one.
pub fn parse_can(s: &str) -> Result<(&str, wire_weaver_client::can::CanNodeId)> {
    use wire_weaver_client::can::{CanNodeId, FIRST_NODE, LAST_NODE};
    let Some((bus, node)) = s.rsplit_once(':').filter(|(bus, _)| !bus.is_empty()) else {
        bail!("expected BUS:NODE, e.g. ww_can@1M:16");
    };
    let node = node
        .parse::<u8>()
        .ok()
        .and_then(CanNodeId::new)
        .with_context(|| format!("the node id is {FIRST_NODE} to {LAST_NODE}, not '{node}'"))?;
    Ok((bus, node))
}

/// A plain `ws://` URL: the client opens no `wss://`.
fn check_websocket_url(url: &str) -> Result<()> {
    match url.strip_prefix("ws://") {
        Some(rest) if !rest.is_empty() => Ok(()),
        _ => bail!("expected a ws:// URL, e.g. ws://127.0.0.1:8080/ww"),
    }
}

/// A chip probe-rs knows, else an error with the names starting like it.
fn check_chip(chip: &str) -> Result<()> {
    if wire_weaver_client::rtt_chip_known(chip) {
        return Ok(());
    }
    // shorten until something matches: `STM32G0B1RETX6` still finds the STM32G0B1RE
    let similar = (1..=chip.len())
        .rev()
        .filter(|&n| chip.is_char_boundary(n))
        .map(|n| wire_weaver_client::rtt_chips(&chip[..n]))
        .find(|found| !found.is_empty())
        .unwrap_or_default();
    match similar.len() {
        0 => bail!("probe-rs doesn't know the chip '{chip}' (`probe-rs chip list` names them)"),
        n if n > 12 => bail!(
            "probe-rs doesn't know the chip '{chip}', {n} start like it: {}, ... (the shell completes --rtt)",
            similar[..12].join(", ")
        ),
        _ => bail!(
            "probe-rs doesn't know the chip '{chip}', did you mean: {}",
            similar.join(", ")
        ),
    }
}

/// An ELF path from ww.toml is relative to the file's directory, from a flag or env variable to the current one.
pub fn elf_path(s: &Setting) -> PathBuf {
    let path = PathBuf::from(&s.value);
    match &s.source {
        Source::File(file) if path.is_relative() => {
            file.parent().map(|dir| dir.join(&path)).unwrap_or(path)
        }
        _ => path,
    }
}

/// `--probe`: a serial number or its part, VID:PID, or VID:PID:SERIAL.
#[derive(Debug, PartialEq)]
struct ProbeFilter {
    vid_pid: Option<UsbId>,
    serial: Option<String>,
}

impl ProbeFilter {
    fn parse(s: &str) -> Result<Self> {
        let parts: Vec<&str> = s.splitn(3, ':').collect();
        Ok(match parts.as_slice() {
            [serial] => ProbeFilter {
                vid_pid: None,
                serial: Some(serial.to_string()),
            },
            [vid, pid] => ProbeFilter {
                vid_pid: Some(format!("{vid}:{pid}").parse()?),
                serial: None,
            },
            [vid, pid, serial] => ProbeFilter {
                vid_pid: Some(format!("{vid}:{pid}").parse()?),
                serial: Some(serial.to_string()),
            },
            _ => unreachable!("splitn gives one to three parts"),
        })
    }

    fn matches(&self, p: &wire_weaver_client::ProbeInfo) -> bool {
        let vid_pid_ok = self.vid_pid.is_none_or(|v| v == UsbId::new(p.vid, p.pid));
        let serial_ok = self.serial.as_ref().is_none_or(|s| {
            p.serial
                .as_ref()
                .is_some_and(|ps| ps.to_lowercase().contains(&s.to_lowercase()))
        });
        vid_pid_ok && serial_ok
    }

    /// Filters after [ClientConfig::rtt] pick the probe.
    fn apply(self, mut config: ClientConfig) -> ClientConfig {
        if let Some(id) = self.vid_pid {
            config = config.usb_id(id);
        }
        if let Some(serial) = self.serial {
            config = config.serial_contains(serial);
        }
        config
    }
}

fn probe_names(probes: &[wire_weaver_client::ProbeInfo]) -> String {
    let names: Vec<_> = probes
        .iter()
        .map(|p| {
            format!(
                "{} {:04x}:{:04x}:{}",
                p.name,
                p.vid,
                p.pid,
                p.serial.as_deref().unwrap_or("<no serial>")
            )
        })
        .collect();
    names.join(", ")
}

impl Source {
    pub fn describe(&self, key: &str) -> String {
        match self {
            Source::Flag => format!("--{}", key.replace('_', "-")),
            Source::Env => env_var(key),
            Source::File(path) => path.display().to_string(),
        }
    }
}

pub fn env_var(key: &str) -> String {
    format!("WW_{}", key.to_uppercase())
}

fn apply(config: ClientConfig, key: &str, value: &str) -> Result<ClientConfig> {
    Ok(match key {
        "serial" if value.starts_with("usb:") => apply_usb_key(config, value)?,
        "serial" => config.serial_contains(value.into()),
        "label" => config.user_label_eq(value.into()),
        "product" => config.product_contains(value.into()),
        "manufacturer" => config.manufacturer_contains(value.into()),
        "api" => {
            let (gid, req) = parse_api(value)?;
            config.implements_api(gid, req)
        }
        "vid_pid" => config.usb_id(value.parse()?),
        "usb_path" => config.usb_path(value.parse()?),
        "timeout_ms" => config.default_timeout(Duration::from_millis(value.parse()?)),
        "link_setup_timeout_ms" => config.link_setup_timeout(Duration::from_millis(
            value.parse::<std::num::NonZeroU64>()?.get(),
        )),
        _ => unreachable!("unknown device selection key {key}"),
    })
}

/// The USB filters of a `usb:` key: its VID:PID, serial number or port. A lock file's key ends in `:<iface>`, which
/// a port doesn't take and a serial number stops before.
fn apply_usb_key(config: ClientConfig, key: &str) -> Result<ClientConfig> {
    let device: UsbDevice = key
        .parse()
        .ok()
        .or_else(|| key.rsplit_once(':')?.0.parse().ok())
        .with_context(|| format!("'{}' isn't a USB device key", escape(key)))?;
    let mut config = config.usb_id(device.id);
    if let Some(serial) = &device.serial {
        let serial = serial.as_str();
        let serial = serial.split_once(':').map_or(serial, |(serial, _)| serial);
        config = config.serial_eq(serial.to_owned());
    }
    if let Some(path) = device.path {
        config = config.usb_path(path);
    }
    Ok(config)
}

pub fn parse_api(s: &str) -> Result<(String, VersionReq)> {
    match s.split_once('@') {
        Some((gid, req)) => Ok((
            gid.to_string(),
            VersionReq::parse(req).context(format!("parsing version requirement '{req}'"))?,
        )),
        None => Ok((s.to_string(), VersionReq::STAR)),
    }
}

/// Look for ww.toml in the current directory and its parents.
fn find_config_file() -> Result<Option<PathBuf>> {
    let cwd = std::env::current_dir()?;
    Ok(cwd
        .ancestors()
        .map(|dir| dir.join(CONFIG_FILE))
        .find(|path| path.is_file()))
}

/// Load `[device]` table, values converted to strings, same as if they were given as flags.
fn load_device_table(path: &Path) -> Result<BTreeMap<String, String>> {
    let contents = std::fs::read_to_string(path).context(format!("reading {}", path.display()))?;
    let mut table: toml::Table =
        toml::from_str(&contents).context(format!("parsing {}", path.display()))?;
    let Some(device) = table.remove(DEVICE_TABLE) else {
        return Ok(BTreeMap::new());
    };
    let toml::Value::Table(device) = device else {
        bail!("{}: '{DEVICE_TABLE}' must be a table", path.display());
    };
    let mut strings = BTreeMap::new();
    for (key, value) in device {
        if !KEYS.contains(&key.as_str()) {
            bail!(
                "{}: unknown key '{key}' in [{DEVICE_TABLE}], expected one of: {}",
                path.display(),
                KEYS.join(", ")
            );
        }
        let value = match value {
            toml::Value::String(s) => s,
            toml::Value::Integer(i) if NUMERIC_KEYS.contains(&key.as_str()) => i.to_string(),
            other => bail!(
                "{}: [{DEVICE_TABLE}] {key} must be a {}, got {}",
                path.display(),
                if NUMERIC_KEYS.contains(&key.as_str()) {
                    "number"
                } else {
                    "string"
                },
                other.type_str()
            ),
        };
        strings.insert(key, value);
    }
    Ok(strings)
}

#[cfg(test)]
mod tests;
