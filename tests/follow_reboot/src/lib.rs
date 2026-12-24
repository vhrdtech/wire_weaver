//! CLT-21 end to end without hardware: a simulated device whose app reboots into its updater
//! (`follow_reboot_api::Boot::reboot(Updater)`, standing in for a real `ww_dfu::BootControl::reboot(Updater)`, R7),
//! comes back as another USB device under the same serial number, takes a new image there and boots it.
//!
//! - The app is the `follow_reboot_api` server (`Node` + `Boot`) on `ww_device::Server`, over the simulated USB of
//!   `wire_weaver_client::in_process` at the path of its serial number. `Node::node` reports the version of the
//!   image the updater holds.
//! - The updater is a [SimUpdater]: [Loader] here, a simulated boot ROM where one is tested (ww_stdlib's
//!   `ww_boot_rom` tests put the RP2350 and STM32 boot ROMs under it). The app boots what the updater holds, so
//!   what the host wrote is what runs next.
//! - [SimBus] is what the host lists: the app or the updater, as a real USB bus would show them, with a short gap
//!   while the device re-enumerates.
//!
//! The crate is a test harness: other repositories' tests take it by git.

use crate::locked::Locked;
use std::sync::{Arc, Mutex};
use std::time::Duration;

pub use follow_reboot_api::BootTarget;
use follow_reboot_api::{Error, ImageInfo, ImageVersion, NodeInfo};
use tokio::sync::mpsc;
use wire_weaver::WireWeaverAsyncApiBackend;
use wire_weaver::prelude::*;
use wire_weaver_client::follow::Bus;
use wire_weaver_client::in_process::{self, TokioClock};
use wire_weaver_client::{
    ApiInfo, ClientConfig, Commander, DeviceInfo, UsbDevice, UsbId, UsbPath, UsbSerial, WwClient,
};
use ww_device::{DisconnectReason, LinkConfig};

/// VID:PID of the simulated app.
pub const APP_VID: u16 = 0xc0de;
pub const APP_PID: u16 = 0xcafe;
/// VID:PID of [Loader]: pid.codes' test ids, nothing a real device reports.
pub const LOADER_VID: u16 = 0x1209;
pub const LOADER_PID: u16 = 0x0001;
const MAX_MESSAGE: usize = 1024;
const USB_PACKET: usize = 64;
/// How long the device is off the bus while it resets and re-enumerates: on real USB at least the host's 100 ms
/// connect debounce plus the reset and enumeration.
pub const REENUMERATE: Duration = Duration::from_millis(200);
/// How often the device thread looks for the updater's reboot.
const UPDATER_POLL: Duration = Duration::from_millis(5);

/// A firmware image of the simulated app: a header with magic, version, length and checksum, then the body. The
/// simulated device boots it only when all of it is intact.
pub fn app_image(version: u32, len: usize) -> Vec<u8> {
    let body: Vec<u8> = (0..len - 16)
        .map(|i| (i as u32).wrapping_mul(31).wrapping_add(version) as u8)
        .collect();
    let sum = body.iter().fold(0u32, |s, b| s.wrapping_add(*b as u32));
    let mut image = b"WWFW".to_vec();
    image.extend(version.to_le_bytes());
    image.extend((len as u32).to_le_bytes());
    image.extend(sum.to_le_bytes());
    image.extend(body);
    image
}

/// The version of the [app_image] at `base` of a memory that `read(addr, len)` reads, `None` when there is no
/// intact image.
pub fn bootable_with(read: impl Fn(u32, usize) -> Vec<u8>, base: u32) -> Option<u32> {
    let header = read(base, 16);
    let word = |at: usize| u32::from_le_bytes(header[at..at + 4].try_into().unwrap());
    if &header[..4] != b"WWFW" {
        return None;
    }
    let len = word(8) as usize;
    let body = read(base + 16, len.checked_sub(16)?);
    let sum = body.iter().fold(0u32, |s, b| s.wrapping_add(*b as u32));
    (sum == word(12)).then_some(word(4))
}

/// How an updater shows on USB.
#[derive(Copy, Clone, Debug)]
pub struct UsbIdentity {
    pub vid: u16,
    pub pid: u16,
    pub manufacturer: &'static str,
    pub product: &'static str,
}

/// The updater asked to reboot.
#[derive(Copy, Clone, Debug)]
pub struct Reboot {
    /// How long it stays on the bus after the request.
    pub delay: Duration,
    /// Back into the updater instead of the app.
    pub into_updater: bool,
}

/// What a simulated device reboots into to take a new image: a boot ROM or another updater that speaks no
/// WireWeaver.
pub trait SimUpdater: Clone + Send + 'static {
    /// How it shows on USB.
    fn usb(&self) -> UsbIdentity;
    /// The version of the intact app image it holds, `None` when there is none.
    fn bootable(&self) -> Option<u32>;
    /// The device entered it: a fresh session, no reboot asked for.
    fn enter(&self);
    /// Whether the host asked it to reboot, polled while the device is in it.
    fn reboot(&self) -> Option<Reboot>;
}

/// What the device shows on USB.
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub enum Mode {
    /// Resetting, not enumerated.
    Off,
    /// The app with this image version.
    App(u32),
    /// The updater.
    Updater,
}

/// A running simulated device, stopped when dropped.
pub struct SimDevice<U> {
    pub serial: String,
    pub updater: U,
    product: &'static str,
    mode: Arc<Mutex<Mode>>,
    boots: mpsc::UnboundedReceiver<Mode>,
    _stop: mpsc::UnboundedSender<()>,
}

impl<U: SimUpdater> SimDevice<U> {
    /// Start a device with USB serial number `serial` whose app calls itself `product` and boots what `updater`
    /// holds; with no intact image it stays in the updater, as a blank chip does.
    pub fn start(serial: impl Into<String>, product: &'static str, updater: U) -> Self {
        let serial = serial.into();
        let mode = Arc::new(Mutex::new(Mode::Off));
        let (boots_tx, boots) = mpsc::unbounded_channel();
        let (stop_tx, stop_rx) = mpsc::unbounded_channel();
        let (t_updater, t_mode, t_serial) = (updater.clone(), mode.clone(), serial.clone());
        std::thread::spawn(move || {
            tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build()
                .unwrap()
                .block_on(device_thread(
                    t_serial, t_updater, t_mode, boots_tx, stop_rx,
                ))
        });
        SimDevice {
            serial,
            updater,
            product,
            mode,
            boots,
            _stop: stop_tx,
        }
    }

    /// The bus this device is on.
    pub fn bus(&self) -> SimBus<U> {
        SimBus {
            serial: self.serial.clone(),
            product: self.product,
            mode: self.mode.clone(),
            updater: self.updater.clone(),
        }
    }

    /// Wait for the next boot, returns what runs.
    pub async fn booted(&mut self) -> Mode {
        tokio::time::timeout(Duration::from_secs(5), self.boots.recv())
            .await
            .expect("device boots")
            .expect("device thread runs")
    }
}

async fn device_thread<U: SimUpdater>(
    serial: String,
    updater: U,
    mode: Arc<Mutex<Mode>>,
    boots: mpsc::UnboundedSender<Mode>,
    mut stop: mpsc::UnboundedReceiver<()>,
) {
    let mut to_updater = false;
    loop {
        tokio::time::sleep(REENUMERATE).await;
        let image = if to_updater { None } else { updater.bootable() };
        if let Some(version) = image {
            let usb = app_on_bus(&serial);
            *mode.locked() = Mode::App(version);
            _ = boots.send(Mode::App(version));
            let Some(into) = run_app(App::new(version), usb, &mut stop).await else {
                return;
            };
            *mode.locked() = Mode::Off;
            if into == BootTarget::App {
                continue;
            }
            tokio::time::sleep(REENUMERATE).await;
        }
        updater.enter();
        *mode.locked() = Mode::Updater;
        _ = boots.send(Mode::Updater);
        let reboot = loop {
            if let Some(r) = updater.reboot() {
                break r;
            }
            tokio::select! {
                _ = tokio::time::sleep(UPDATER_POLL) => {}
                _ = stop.recv() => return,
            }
        };
        // the reply to the reboot request is out, the updater waits its delay and resets
        tokio::time::sleep(reboot.delay).await;
        *mode.locked() = Mode::Off;
        to_updater = reboot.into_updater;
    }
}

/// The app: `Node` and `Boot`, the shape of an in-place device whose updater is its boot ROM.
pub struct App {
    version: u32,
    reboot: Option<BootTarget>,
}

impl App {
    fn node_node(&mut self, _cx: &mut Context<'_, impl BlockingEventOut>) -> RpcResult<NodeInfo> {
        Ready(NodeInfo {
            app: Some(ImageInfo {
                version: ImageVersion(self.version),
            }),
        })
    }

    // --8<-- [start:handler]
    fn boot_reboot(
        &mut self,
        _cx: &mut Context<'_, impl BlockingEventOut>,
        into: BootTarget,
    ) -> RpcResult<Result<(), wire_weaver::Error<'_, Error>>> {
        self.reboot = Some(into);
        Ready(Ok(()))
    }
    // --8<-- [end:handler]
}

impl App {
    pub fn new(version: u32) -> Self {
        App {
            version,
            reboot: None,
        }
    }
}

mod api_impl {
    wire_weaver::ww_codegen!(
        follow_reboot_api :: FollowRebootApp for super::App,
        server = true, no_alloc = true, use_async = false,
        method_model = "_=immediate",
        property_model = "_=get_set",
    );
}

struct Backend(App);

impl WireWeaverAsyncApiBackend for Backend {
    type Medium = ();
    type Lock = wire_weaver::CriticalSectionRawMutex;

    async fn process_bytes<'a>(
        &mut self,
        origin: &wire_weaver::CallContext,
        out: &mut wire_weaver::EventQueue<'_, Self::Lock>,
        _medium: (),
        data: &[u8],
        scratch: &'a mut [u8],
    ) -> Result<&'a [u8], ShrinkWrapError> {
        self.0.process_request_from(origin, data, scratch, out, ())
    }

    fn version(&self) -> ww_device::ww_link::FullVersion<'_> {
        follow_reboot_api::FOLLOW_REBOOT_APP_FULL_GID
    }
}

/// Put the app on the simulated USB at the path of its serial number. Call it before announcing the boot: a host that
/// hears of the device connects at once, and a device not on the bus yet is `No devices found`.
fn app_on_bus(serial: &str) -> (in_process::UsbSink, in_process::UsbSource) {
    in_process::usb_device(serial, USB_PACKET)
}

/// Run the app on `usb` until it is asked to reboot, `None` when stopped.
async fn run_app(
    app: App,
    usb: (in_process::UsbSink, in_process::UsbSource),
    stop: &mut mpsc::UnboundedReceiver<()>,
) -> Option<BootTarget> {
    let mut tx_buf = vec![0u8; USB_PACKET];
    let mut rx_buf = vec![0u8; MAX_MESSAGE + USB_PACKET];
    let mut scratch = vec![0u8; MAX_MESSAGE];
    let mut event_scratch = vec![0u8; MAX_MESSAGE];
    let (sink, source) = usb;
    let tx = ww_device::FramedTx::new(sink, &mut tx_buf);
    let rx = ww_device::FramedRx::new(source, &mut rx_buf);
    let config = LinkConfig::new(
        follow_reboot_api::FOLLOW_REBOOT_APP_FULL_GID,
        follow_reboot_api::FOLLOW_REBOOT_APP_WIRE_VERSION,
        api_impl::api_hash(),
        api_impl::image_facts(),
        ww_client_server::COMPACT_VERSION,
    );
    let mut server = ww_device::Server::new(
        config,
        tx,
        rx,
        TokioClock::new(),
        &mut scratch,
        &mut event_scratch,
    );
    let mut backend = Backend(app);
    loop {
        tokio::select! {
            ready = server.wait() => {
                _ = server.handle(ready, &mut backend).await;
            }
            _ = stop.recv() => return None,
        }
        if let Some(into) = backend.0.reboot.take() {
            // the reply is out with the Disconnect, then the device resets
            server.disconnect(DisconnectReason::RequestByUser).await;
            return Some(into);
        }
    }
}

/// The USB bus as the host sees it, with this one device on it.
#[derive(Clone)]
pub struct SimBus<U> {
    serial: String,
    product: &'static str,
    mode: Arc<Mutex<Mode>>,
    updater: U,
}

impl<U: SimUpdater> SimBus<U> {
    /// The updater behind `info` when the device is in it, as opening its USB interface would give it; `None` when
    /// it is gone.
    pub fn open(&self, info: &DeviceInfo) -> Option<U> {
        let in_updater = *self.mode.locked() == Mode::Updater;
        (in_updater && info.serials.contains(&self.serial)).then(|| self.updater.clone())
    }
}

impl<U: SimUpdater> Bus for SimBus<U> {
    async fn list(&mut self) -> anyhow::Result<Vec<DeviceInfo>> {
        let usb = |vid, pid| {
            Some(UsbDevice {
                id: UsbId::new(vid, pid),
                serial: UsbSerial::new(&self.serial).ok(),
                path: UsbPath::new("1", &[2]).ok(),
            })
        };
        let mode = *self.mode.locked();
        Ok(match mode {
            Mode::Off => vec![],
            Mode::App(_) => vec![DeviceInfo {
                location: format!("sim {APP_VID:04x}:{APP_PID:04x}"),
                manufacturer: "vhrd.tech".into(),
                product: self.product.into(),
                serials: vec![self.serial.clone()],
                user_label: String::new(),
                api: Some(ApiInfo {
                    gid: "follow_reboot_api".into(),
                    version: semver::Version::new(0, 1, 0),
                    signature: wire_weaver_client::ww_version::ApiHashOwned { hash: vec![] },
                    short_name: None,
                    board: None,
                }),
                usb: usb(APP_VID, APP_PID),
            }],
            Mode::Updater => {
                let id = self.updater.usb();
                vec![DeviceInfo {
                    location: format!("sim {:04x}:{:04x}", id.vid, id.pid),
                    manufacturer: id.manufacturer.into(),
                    product: id.product.into(),
                    serials: vec![self.serial.clone()],
                    user_label: String::new(),
                    api: None,
                    usb: usb(id.vid, id.pid),
                }]
            }
        })
    }
}

/// The simplest updater: holds the version of one image, which the host writes and then boots with
/// [Loader::boot]. It stands for any updater that speaks no WireWeaver.
#[derive(Clone, Default)]
pub struct Loader(Arc<Mutex<LoaderState>>);

#[derive(Default)]
struct LoaderState {
    version: Option<u32>,
    reboot: Option<Reboot>,
}

impl Loader {
    /// A loader holding the app of `version`.
    pub fn with_app(version: u32) -> Self {
        let loader = Loader::default();
        loader.write(version);
        loader
    }

    /// Write the app of `version`.
    pub fn write(&self, version: u32) {
        self.0.locked().version = Some(version);
    }

    /// Boot the app, after a delay as a boot ROM's reboot has.
    pub fn boot(&self) {
        self.0.locked().reboot = Some(Reboot {
            delay: Duration::from_millis(100),
            into_updater: false,
        });
    }
}

impl SimUpdater for Loader {
    fn usb(&self) -> UsbIdentity {
        UsbIdentity {
            vid: LOADER_VID,
            pid: LOADER_PID,
            manufacturer: "vhrd.tech",
            product: "sim loader",
        }
    }

    fn bootable(&self) -> Option<u32> {
        self.0.locked().version
    }

    fn enter(&self) {
        self.0.locked().reboot = None;
    }

    fn reboot(&self) -> Option<Reboot> {
        self.0.locked().reboot
    }
}

/// The host's client of the app.
pub struct AppClient {
    pub cmd: Commander,
}

impl WwClient for AppClient {
    fn default_config() -> ClientConfig {
        ClientConfig::default().default_timeout(Duration::from_secs(2))
    }

    fn try_from_cmd(cmd: Commander) -> Result<Self, wire_weaver_client::Error> {
        Ok(Self { cmd })
    }
}

mod api_client {
    wire_weaver::ww_codegen!(
        follow_reboot_api :: FollowRebootApp for super::AppClient,
        client = "std_client",
    );
}

/// Connect to the app with USB serial number `serial`.
pub async fn connect(serial: &str) -> AppClient {
    AppClient::config(|c| {
        c.in_process_path(serial.to_owned())
            .resolver(tests_common::resolver())
    })
    .connect()
    .await
    .expect("connect")
}

/// The version of the app `app` runs.
pub async fn app_version(app: &AppClient) -> u32 {
    let node = app.node().node().call().await.expect("node() answers");
    node.app.expect("an app image").version.0
}

mod locked;

#[cfg(test)]
mod tests;
