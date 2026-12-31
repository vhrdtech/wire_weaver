//! Every device a program can reach, in one list (CLT-96): the ww hub's registry when a hub runs, then the devices
//! it doesn't see, found directly (USB, debug probes, the LAN over DNS-SD, devices served in this process, the lock
//! files of their holders). Each entry says how it is reached ([Reach]) and its [DeviceState].
//!
//! ```ignore
//! let devices = DeviceList::new().lan(discovery.clone());
//! for d in devices.list().await? {
//!     println!("{} {:?} {:?}", d.key, d.reach, d.state);
//! }
//! let mut watch = devices.watch().await?;
//! while let Some(change) = watch.next().await {
//!     // DeviceChange::Added, Changed or Removed; watch.devices() is the list after it
//! }
//! ```
//!
//! Listing opens no device: USB comes from the OS's enumeration, probes from probe-rs's, the hub answers from its
//! own registry. A hub is never started for a list.

mod boards;
mod merge;
mod sources;
mod watch;

use std::path::PathBuf;
use std::time::Duration;

pub use boards::{ListedBoard, boards};
pub use watch::{DeviceChange, DeviceWatch};

use crate::DeviceInfo;
use crate::holders::Holder;

/// Default of [DeviceList::rescan]: how often a watch looks again without a hotplug or hub event, as the hub does.
pub const RESCAN_DEFAULT: Duration = Duration::from_secs(2);
/// Default of [DeviceList::hotplug_settle]: a plug comes with several events, and the device needs a moment to
/// enumerate.
pub const HOTPLUG_SETTLE_DEFAULT: Duration = Duration::from_millis(100);
/// Default of [DeviceList::hub_timeout]: how long the hub may take to accept a connection and answer.
pub const HUB_TIMEOUT_DEFAULT: Duration = Duration::from_secs(3);

/// One device, see [DeviceList::list].
#[derive(Clone, Debug, PartialEq)]
pub struct ListedDevice {
    /// The key the hub and the holders' lock files know the device by: `usb:<vid>:<pid>:<serial>`,
    /// `usb:<vid>:<pid>@<bus>-<ports>` without a serial number (see [crate::hub::key_of]),
    /// `rtt:<probe serial>[:<chip>]`, `usbsim:<socket>`, `ipc:<socket>`, `inproc:<path>`, `lan:<instance>`,
    /// `can:<bus>:<node>`. Unique in a list.
    pub key: String,
    pub transport: Transport,
    pub reach: Reach,
    pub state: DeviceState,
    /// Connections to it through the hub, 0 when the hub doesn't hold it.
    pub tunnels: u32,
    /// What is known without opening it. `location` is the key when nothing better is known; a field that isn't
    /// known is empty or `None`.
    pub info: DeviceInfo,
    /// The WebSocket URLs a LAN server announced, empty for other transports.
    pub urls: Vec<String>,
}

impl ListedDevice {
    /// This process holds the device directly.
    pub fn is_held_here(&self) -> bool {
        matches!(&self.state, DeviceState::Held(h) if h.pid == std::process::id() && h.mode == crate::holders::Mode::Direct)
    }
}

/// How a device is reached: which of the lists saw it.
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub enum Reach {
    /// Only the hub's registry has it: a device the hub holds or knows from a lock file, that this program can't
    /// find directly.
    Hub,
    /// Only found directly: no hub runs, or the hub doesn't see it (a LAN server, a device served in this process).
    Direct,
    /// The hub has it, and this program finds it directly too.
    Both,
}

impl Reach {
    /// Through the hub, alone or with direct.
    pub fn hub(self) -> bool {
        matches!(self, Reach::Hub | Reach::Both)
    }

    /// Directly, alone or with the hub.
    pub fn direct(self) -> bool {
        matches!(self, Reach::Direct | Reach::Both)
    }
}

/// Who has a device now. The hub's view where the hub has the device, else the lock files'.
#[derive(Clone, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub enum DeviceState {
    /// Known from before, not plugged in now.
    Absent,
    /// There, and nobody holds it.
    Present,
    /// The hub holds it open: programs reach it through the hub ([ListedDevice::tunnels] of them now).
    Open,
    /// A program holds it ([holders](crate::holders)); [ListedDevice::is_held_here] tells when it is this one.
    Held(Box<Holder>),
    /// The hub's task for it failed, and why.
    Faulted(String),
    /// The hub lent it to a program outside the hub (`ww hub lend`, SRV-32), for `purpose`: closed by the hub until
    /// it is returned.
    Lent {
        holder: Box<Holder>,
        purpose: String,
    },
    /// The hub answered a state this client doesn't know (a newer hub).
    Unknown,
}

/// How a device is connected, from its key.
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub enum Transport {
    Usb,
    /// A simulated USB device on a local socket ([crate::usb_sim]).
    UsbSim,
    /// A debug probe (RTT).
    Rtt,
    /// A device served by another process on a local socket.
    LocalSocket,
    /// A device served in this process (`in_process` module, feature `in_process`).
    InProcess,
    /// A WebSocket server found on the LAN.
    Lan,
    /// A node on a CAN bus that the hub has open, `can:<bus>:<node>`.
    Can,
    /// A key this client doesn't know.
    Other,
}

impl Transport {
    /// The transport a key names by its prefix.
    pub fn of_key(key: &str) -> Transport {
        match key.split_once(':').map(|(prefix, _)| prefix) {
            Some("usb") => Transport::Usb,
            Some("usbsim") => Transport::UsbSim,
            Some("rtt") => Transport::Rtt,
            Some("ipc") => Transport::LocalSocket,
            Some("inproc") => Transport::InProcess,
            Some("lan") => Transport::Lan,
            Some("can") => Transport::Can,
            _ => Transport::Other,
        }
    }
}

/// Where [DeviceList] looks for devices; every source is on by default where its feature is built.
#[derive(Clone)]
pub struct DeviceList {
    pub(crate) hub: HubSource,
    pub(crate) usb: UsbSource,
    pub(crate) rtt: bool,
    pub(crate) in_process: bool,
    pub(crate) lock_files: bool,
    #[cfg(feature = "dns_sd")]
    pub(crate) lan: Option<crate::discovery::Discovery>,
    pub(crate) rescan: Duration,
    pub(crate) hotplug_settle: Duration,
    pub(crate) hub_timeout: Duration,
}

/// Which hub [DeviceList] asks.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum HubSource {
    /// None: direct sources only.
    Off,
    /// The user's hub, when it runs.
    Running,
    /// The hub on this socket (a hub in another runtime dir, tests).
    At(PathBuf),
}

/// Which USB devices [DeviceList] lists.
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub(crate) enum UsbSource {
    Off,
    /// Those reporting a WireWeaver API.
    WireWeaver,
    /// Every USB device.
    All,
}

impl Default for DeviceList {
    fn default() -> Self {
        Self::new()
    }
}

impl DeviceList {
    /// Every source: the user's hub when it runs, WireWeaver USB devices, debug probes, devices served in this
    /// process and the holders' lock files. The LAN needs `lan()` (feature `dns_sd`).
    pub fn new() -> Self {
        DeviceList {
            hub: HubSource::Running,
            usb: UsbSource::WireWeaver,
            rtt: true,
            in_process: true,
            lock_files: true,
            #[cfg(feature = "dns_sd")]
            lan: None,
            rescan: RESCAN_DEFAULT,
            hotplug_settle: HOTPLUG_SETTLE_DEFAULT,
            hub_timeout: HUB_TIMEOUT_DEFAULT,
        }
    }

    /// Direct sources only, even when a hub runs.
    pub fn no_hub(mut self) -> Self {
        self.hub = HubSource::Off;
        self
    }

    /// The hub on the socket at `path` instead of the user's (a hub run in another runtime dir, tests).
    pub fn hub_at(mut self, path: impl Into<PathBuf>) -> Self {
        self.hub = HubSource::At(path.into());
        self
    }

    /// No USB devices from this PC's enumeration (the hub's still come).
    pub fn no_usb(mut self) -> Self {
        self.usb = UsbSource::Off;
        self
    }

    /// Every USB device, also those not reporting a WireWeaver API.
    pub fn all_usb(mut self) -> Self {
        self.usb = UsbSource::All;
        self
    }

    /// No debug probes.
    pub fn no_rtt(mut self) -> Self {
        self.rtt = false;
        self
    }

    /// No devices served in this process.
    pub fn no_in_process(mut self) -> Self {
        self.in_process = false;
        self
    }

    /// No devices known only from a holder's lock file.
    pub fn no_lock_files(mut self) -> Self {
        self.lock_files = false;
        self
    }

    /// The servers `discovery` finds on the LAN.
    #[cfg(feature = "dns_sd")]
    pub fn lan(mut self, discovery: crate::discovery::Discovery) -> Self {
        self.lan = Some(discovery);
        self
    }

    /// How often a [DeviceWatch] looks again without a hotplug, LAN or hub event: lock files and debug probes
    /// tell nobody when they change. [RESCAN_DEFAULT] by default.
    pub fn rescan(mut self, every: Duration) -> Self {
        self.rescan = every;
        self
    }

    /// How long a [DeviceWatch] waits after a USB hotplug event before it looks ([HOTPLUG_SETTLE_DEFAULT]).
    pub fn hotplug_settle(mut self, wait: Duration) -> Self {
        self.hotplug_settle = wait;
        self
    }

    /// How long the hub may take to accept the connection and answer ([HUB_TIMEOUT_DEFAULT]); a hub that doesn't
    /// is left out.
    pub fn hub_timeout(mut self, timeout: Duration) -> Self {
        self.hub_timeout = timeout;
        self
    }

    /// Every device now, sorted by key.
    ///
    /// # Errors
    ///
    /// When the OS can't enumerate USB devices. A hub that doesn't answer is left out (logged at debug level).
    pub async fn list(&self) -> Result<Vec<ListedDevice>, ListError> {
        let hub = sources::connect_hub(self).await;
        let hub_entries = match &hub {
            Some(hub) => sources::hub_entries(hub, self.hub_timeout).await,
            None => None,
        };
        let direct = sources::direct(self).await?;
        Ok(merge::merge(hub_entries, direct))
    }

    /// The list now ([DeviceWatch::devices]) and its changes as they come ([DeviceWatch::next]), until the watch is
    /// dropped. It follows USB hotplug, the hub's events, the LAN and devices served in this process as they
    /// happen, and looks again every [Self::rescan].
    ///
    /// # Errors
    ///
    /// As [Self::list], for the first list.
    pub async fn watch(&self) -> Result<DeviceWatch, ListError> {
        watch::start(self.clone()).await
    }
}

/// Why [DeviceList::list] failed.
#[derive(Debug, thiserror::Error)]
#[non_exhaustive]
pub enum ListError {
    #[error("enumerating USB devices")]
    Usb(#[source] anyhow::Error),
}
