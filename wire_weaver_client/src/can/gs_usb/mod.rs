//! candleLight and other gs_usb adapters (feature `gs_usb`), over nusb: the host sets the bit rates and starts the
//! channel, then sends and receives `gs_host_frame`s on two bulk endpoints.
//!
//! An adapter sends each frame back once it was on the bus (its echo id). That confirms a frame in flight
//! ([InFlight]): the firmware of many adapters puts frames into the controller's transmit buffers, which send by
//! identifier, so by default the next frame waits for the echo of the one before. An adapter that lost frames sets the
//! overflow flag of the next one, or sends an RX overflow error frame; both count as lost.
//!
//! The channels of one adapter share its USB interface and the two tasks that read and write it ([Adapter]). Each channel
//! is opened, set up and stopped by itself. An error on USB closes all of them.
//!
//! An adapter the kernel's gs_usb driver holds is its SocketCAN interface (`can0`); this backend opens only one that
//! no driver claimed.

mod protocol;

use std::collections::BTreeMap;
use std::io;
use std::str::FromStr;
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, Weak};
use std::time::Duration;

use exact_units::Fixed;
use exact_units::prefix::One;
use exact_units::units::Hertz;
use nusb::descriptors::TransferType;
use nusb::transfer::{Bulk, ControlIn, ControlOut, ControlType, Direction, In, Out, Recipient};
use nusb::{DeviceId, DeviceInfo, Endpoint, Interface, MaybeFuture};
use tokio::sync::{mpsc, watch};
use tokio::task::AbortHandle;
use tracing::{debug, trace};

use super::in_flight::{InFlight, TxWindow};
use super::{
    AdapterName, AdapterRate, AdapterState, BusBitRates, CanAdapter, CanFrame, CanInterface,
    GS_USB_PREFIX, ParseNameError, RxQueue, TakeBack,
};
use protocol::{BitTimingConst, DeviceConfig, Received, TxLayout, feature, request};

pub use super::BitRate;
/// The adapter's CAN clock.
pub type ClockRate = Fixed<Hertz, One, u32>;

/// The gs_usb adapters by vendor and product id, as Linux's gs_usb driver knows them.
const ADAPTERS: [(u16, u16); 5] = [
    (0x1D50, 0x606F), // candleLight, the original id
    (0x1209, 0x2323), // candleLight
    (0x1CD2, 0x606F), // CES CANext FD
    (0x16D0, 0x10B8), // ABE CANdebugger FD
    (0x16D0, 0x0F30), // Xylanta SAINT3
];

/// How long a control request may take.
const CONTROL_TIMEOUT: Duration = Duration::from_secs(1);
/// Frames an adapter sends back before the host confirmed them: Linux's gs_usb driver keeps at most this many in
/// flight, the firmware's queue may hold no more.
pub const IN_FLIGHT_MAX: u8 = 10;
/// Bulk IN transfers kept submitted.
const RX_TRANSFERS: usize = 8;
/// Frames of a channel received and not read yet; past this they are lost, so that the other channels go on.
const RX_QUEUE_MAX: usize = 1024;

/// Which adapter and channel, the bit rates, and frames in flight.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct GsUsbConfig {
    serial: Option<String>,
    channel: u8,
    bit_rate: BitRate,
    data_bit_rate: Option<BitRate>,
    in_flight: InFlight,
}

impl GsUsbConfig {
    /// Channel 0 of the only gs_usb adapter, classic CAN at `bit_rate`.
    pub fn new(bit_rate: BitRate) -> Self {
        GsUsbConfig {
            serial: None,
            channel: 0,
            bit_rate,
            data_bit_rate: None,
            in_flight: InFlight::new(),
        }
    }

    /// The adapter with this serial number, of several.
    pub fn serial(mut self, serial: impl Into<String>) -> Self {
        self.serial = Some(serial.into());
        self
    }

    /// The channel of an adapter with several.
    pub fn channel(mut self, channel: u8) -> Self {
        self.channel = channel;
        self
    }

    /// CAN FD, the data phase at `bit_rate`.
    pub fn data_bit_rate(mut self, bit_rate: BitRate) -> Self {
        self.data_bit_rate = Some(bit_rate);
        self
    }

    /// Frames on the adapter before one is confirmed, at most [IN_FLIGHT_MAX].
    pub fn in_flight(mut self, in_flight: InFlight) -> Self {
        self.in_flight = in_flight;
        self
    }
}

/// Parses `gs_usb[:SERIAL][#CHANNEL]@BITRATE[/DATA_BITRATE]` ([AdapterName]): `gs_usb@500k` is channel 0 of the only
/// adapter, `gs_usb:0035003A5642500920363357#1@1M/5M` channel 1 of that adapter, CAN FD with a 5 Mbit/s data phase.
impl FromStr for GsUsbConfig {
    type Err = ParseNameError;

    fn from_str(name: &str) -> Result<Self, Self::Err> {
        let AdapterName {
            serial,
            channel,
            rates,
        } = AdapterName::parse(GS_USB_PREFIX, name)?;
        let channel = u8::try_from(channel.unwrap_or(0)).map_err(|_too_big| {
            ParseNameError::new(GS_USB_PREFIX, name, "the channel is above 255")
        })?;
        let mut config = GsUsbConfig::new(rates.nominal).channel(channel);
        if let Some(serial) = serial {
            config = config.serial(serial);
        }
        if let Some(data) = rates.data {
            config = config.data_bit_rate(data);
        }
        Ok(config)
    }
}

/// An opened channel of a gs_usb adapter, see the [module docs](self).
pub struct GsUsb {
    adapter: Arc<Adapter>,
    shared: Arc<Shared>,
    channel: u8,
    fd: bool,
    /// The bit rates it was opened with
    rates: BusBitRates,
    /// Those it runs at now
    now: Mutex<BusBitRates>,
    layout: TxLayout,
    /// The channel's bit timing limits, for [CanInterface::set_bit_rates]
    limits: BitTimingConst,
    echo_ids: AtomicU32,
    /// It is stopped, and another [GsUsb] may have the channel
    is_closed: AtomicBool,
}

/// What the reader and writer tasks share with the [GsUsb] of a channel.
struct Shared {
    window: TxWindow<u32>,
    received: RxQueue,
    /// Frames on their way to the adapter
    to_write: watch::Sender<usize>,
}

impl Shared {
    fn new(in_flight: InFlight) -> Self {
        Shared {
            window: TxWindow::new(in_flight),
            received: RxQueue::new("gs_usb", RX_QUEUE_MAX),
            to_write: watch::Sender::new(0),
        }
    }
}

/// A frame on its way to the adapter, and the channel it is for.
struct ToWrite {
    bytes: Vec<u8>,
    from: Arc<Shared>,
}

// spirit-level: allow(static-interior-mutability) K: one adapter is one USB interface, which this process claims once; the lock covers a look or a push, no I/O and no await
/// The adapters opened by this process.
static OPEN_ADAPTERS: Mutex<Vec<(DeviceId, Weak<Adapter>)>> = Mutex::new(Vec::new());

/// An opened adapter, which its channels share. The last one releases it.
struct Adapter {
    interface: Interface,
    config: DeviceConfig,
    channels: Arc<Channels>,
    to_adapter: mpsc::Sender<ToWrite>,
    tasks: [AbortHandle; 2],
}

impl Adapter {
    /// The adapter `info`, as another channel of it opened it, or opened now.
    fn of(info: &DeviceInfo) -> Result<Arc<Adapter>, anyhow::Error> {
        let id = info.id();
        let open = {
            let mut adapters = OPEN_ADAPTERS.lock().expect("not poisoned");
            adapters.retain(|(_, adapter)| adapter.strong_count() > 0);
            let same = adapters.iter().filter(|(other, _)| *other == id);
            let mut same = same.filter_map(|(_, adapter)| adapter.upgrade());
            same.find(|adapter| !adapter.channels.is_closed())
        };
        if let Some(adapter) = open {
            return Ok(adapter);
        }
        // when two threads open it at once, one of them is refused as busy
        let adapter = Arc::new(Adapter::open(info)?);
        let mut adapters = OPEN_ADAPTERS.lock().expect("not poisoned");
        adapters.push((id, Arc::downgrade(&adapter)));
        Ok(adapter)
    }

    fn open(info: &DeviceInfo) -> Result<Adapter, anyhow::Error> {
        let device = info.open().wait()?;
        let number = vendor_interface(info)?;
        let interface = device.claim_interface(number).wait().map_err(|e| {
            if e.kind() == nusb::ErrorKind::Busy {
                anyhow::anyhow!(
                    "{e}: the kernel's gs_usb driver holds the adapter, use its SocketCAN interface (`ip link`)"
                )
            } else {
                e.into()
            }
        })?;
        let config = device_config(&interface)?;
        let (ep_in, ep_out) = bulk_endpoints(&interface)?;
        let ep_in = interface.endpoint::<Bulk, In>(ep_in)?;
        let ep_out = interface.endpoint::<Bulk, Out>(ep_out)?;
        let channels = Arc::new(Channels::default());
        let (to_adapter, from_host) = mpsc::channel(usize::from(IN_FLIGHT_MAX));
        let reader = tokio::spawn(read_frames(ep_in, channels.clone()));
        let writer = tokio::spawn(write_frames(ep_out, from_host, channels.clone()));
        Ok(Adapter {
            interface,
            config,
            channels,
            to_adapter,
            tasks: [reader.abort_handle(), writer.abort_handle()],
        })
    }

    async fn control(&self, request: u8, channel: u8, data: &[u8]) -> io::Result<()> {
        let out = control_out(request, channel, &self.interface, data);
        let done = self.interface.control_out(out, CONTROL_TIMEOUT).await;
        done.map_err(io::Error::other)
    }

    /// Stops `channel`, which would go on acknowledging frames on the bus, and frees it.
    async fn stop(&self, channel: u8) -> io::Result<()> {
        let reset = protocol::mode(protocol::MODE_RESET, 0);
        let stopped = self.control(request::MODE, channel, &reset).await;
        self.channels.remove(channel);
        stopped
    }
}

impl Drop for Adapter {
    fn drop(&mut self) {
        for task in &self.tasks {
            task.abort();
        }
    }
}

/// The opened channels of an adapter.
#[derive(Default)]
struct Channels(Mutex<OpenChannels>);

#[derive(Default)]
struct OpenChannels {
    by_number: BTreeMap<u8, Arc<Shared>>,
    /// Why the adapter can't be used any more
    closed: Option<String>,
}

impl Channels {
    fn open(&self) -> MutexGuard<'_, OpenChannels> {
        self.0.lock().expect("not poisoned")
    }

    fn is_closed(&self) -> bool {
        self.open().closed.is_some()
    }

    fn add(&self, channel: u8, shared: Arc<Shared>) -> Result<(), anyhow::Error> {
        let mut open = self.open();
        if let Some(reason) = &open.closed {
            anyhow::bail!("gs_usb: {reason}");
        }
        anyhow::ensure!(
            !open.by_number.contains_key(&channel),
            "channel {channel} of the gs_usb adapter is open already"
        );
        open.by_number.insert(channel, shared);
        Ok(())
    }

    fn remove(&self, channel: u8) {
        self.open().by_number.remove(&channel);
    }

    /// Closes every channel for `reason`: the adapter is gone, and with it what was on its way.
    fn close(&self, reason: &str) {
        let channels = {
            let mut open = self.open();
            open.closed.get_or_insert_with(|| reason.to_owned());
            std::mem::take(&mut open.by_number)
        };
        for shared in channels.into_values() {
            shared.received.close(reason.to_owned());
            // wakes a take-back that waits for the writer
            shared.to_write.send_replace(0);
        }
    }

    /// Hands a transfer from the adapter to its channel: a frame to the queue, an echo to the window.
    fn sort(&self, bytes: &[u8]) {
        let Some(channel) = protocol::channel_of(bytes) else {
            return;
        };
        let Some(shared) = self.open().by_number.get(&channel).cloned() else {
            return;
        };
        let (received, overflow) = protocol::decode(bytes);
        if overflow {
            shared.received.overflow();
        }
        match received {
            Received::Data(frame) => {
                if !shared.received.try_push(frame) {
                    shared.received.overflow();
                }
            }
            Received::Echo(echo_id) => shared.window.confirm(|sent| *sent == echo_id),
            Received::RxOverflow => shared.received.overflow(),
            Received::Other => {}
        }
    }
}

impl GsUsb {
    /// Opens the adapter and channel `config` names, sets its bit rates and starts it. Blocks for its control
    /// requests.
    ///
    /// # Errors
    ///
    /// No such adapter or several without a serial number, the kernel or another program holds it, the adapter
    /// lacks CAN FD or the channel, or no bit timing of its clock gives a bit rate exactly.
    ///
    /// # Panics
    ///
    /// Outside of a tokio runtime.
    pub fn open(config: &GsUsbConfig) -> Result<GsUsb, anyhow::Error> {
        let frames = config.in_flight.max_frames().get();
        anyhow::ensure!(
            frames <= IN_FLIGHT_MAX,
            "gs_usb keeps at most {IN_FLIGHT_MAX} frames in flight, not {frames}"
        );
        let info = find_adapter(config.serial.as_deref())?;
        let adapter = Adapter::of(&info)?;
        let shared = Arc::new(Shared::new(config.in_flight));
        adapter.channels.add(config.channel, shared.clone())?;
        let limits = match setup(&adapter, config) {
            Ok(limits) => limits,
            Err(e) => {
                adapter.channels.remove(config.channel);
                return Err(e);
            }
        };
        let rates = BusBitRates {
            nominal: config.bit_rate,
            data: config.data_bit_rate,
        };
        Ok(GsUsb {
            adapter,
            shared,
            channel: config.channel,
            fd: config.data_bit_rate.is_some(),
            rates,
            now: Mutex::new(rates),
            layout: TxLayout::of(limits.features),
            limits,
            echo_ids: AtomicU32::new(0),
            is_closed: AtomicBool::new(false),
        })
    }

    /// Whether the channel runs CAN FD.
    pub fn is_fd(&self) -> bool {
        self.fd
    }
}

impl Drop for GsUsb {
    fn drop(&mut self) {
        if *self.is_closed.get_mut() {
            return;
        }
        let (adapter, channel) = (self.adapter.clone(), self.channel);
        let Ok(runtime) = tokio::runtime::Handle::try_current() else {
            adapter.channels.remove(channel);
            return;
        };
        runtime.spawn(async move {
            if let Err(e) = adapter.stop(channel).await {
                debug!("gs_usb: stopping channel {channel}: {e}");
            }
        });
    }
}

impl CanInterface for GsUsb {
    async fn send(&self, frame: &CanFrame) -> io::Result<()> {
        if frame.is_fd() && !self.fd {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "the gs_usb channel runs classic CAN: open it with a data bit rate for CAN FD",
            ));
        }
        // any id but the one of received frames, and another one than the frames before: an echo that was on its way
        // when the channel restarted confirms no later frame
        let echo_id = self.echo_ids.fetch_add(1, Ordering::Relaxed) % u32::from(IN_FLIGHT_MAX);
        let (bytes, len) = protocol::encode(frame, echo_id, self.channel, self.layout)
            .map_err(|e| io::Error::new(io::ErrorKind::InvalidInput, e))?;
        self.shared.window.reserve(echo_id).await?;
        trace!("gs_usb tx {:02x?}", &bytes[..len]);
        let Ok(place) = self.adapter.to_adapter.reserve().await else {
            return Err(self.shared.received.closed_error());
        };
        self.shared.to_write.send_modify(|frames| *frames += 1);
        place.send(ToWrite {
            bytes: bytes[..len].to_vec(),
            from: self.shared.clone(),
        });
        Ok(())
    }

    async fn receive(&self) -> io::Result<CanFrame> {
        self.shared.received.receive().await
    }

    fn take_rx_overflows(&self) -> u32 {
        self.shared.received.take_overflows()
    }

    fn is_fd(&self) -> bool {
        self.fd
    }

    fn bit_rates(&self) -> Option<BusBitRates> {
        Some(self.rates)
    }

    /// Resets the channel, sets its bit timings and starts it again; frames in flight are lost.
    async fn set_bit_rates(&self, rates: BusBitRates) -> io::Result<()> {
        if rates.data.is_some() != self.fd {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "the gs_usb channel keeps the format it was opened with: a data bit rate on CAN FD only",
            ));
        }
        let requests = start_requests(&self.limits, rates.nominal, rates.data)
            .map_err(|e| io::Error::new(io::ErrorKind::InvalidInput, e))?;
        for (request, data) in requests {
            let done = self.adapter.control(request, self.channel, &data);
            done.await?;
        }
        // the reset dropped the frames in flight, no echo confirms them
        self.shared.window.clear();
        *self.now.lock().expect("not poisoned") = rates;
        Ok(())
    }

    async fn settled(&self) -> io::Result<()> {
        self.shared.window.settled().await;
        Ok(())
    }

    /// Resets the channel and starts it again: the adapter drops what waits in it. A frame that is still on its way to
    /// the adapter would arrive after the reset, so it gets there first. An adapter that is gone holds no frame.
    async fn take_back(&self) -> io::Result<TakeBack> {
        let is_gone = || self.shared.received.is_closed();
        {
            let mut to_write = self.shared.to_write.subscribe();
            let written = to_write.wait_for(|frames| *frames == 0 || is_gone());
            drop(written.await.map_err(io::Error::other)?);
        }
        if is_gone() {
            self.shared.window.clear();
            return Ok(TakeBack::Dropped);
        }
        let rates = *self.now.lock().expect("not poisoned");
        self.set_bit_rates(rates).await?;
        Ok(TakeBack::Dropped)
    }

    async fn check_take_back(&self) -> io::Result<()> {
        Ok(())
    }

    /// Stops the channel. It can be opened again once this is done.
    async fn close(&self) -> io::Result<()> {
        if self.is_closed.load(Ordering::Acquire) {
            return Ok(());
        }
        let was_gone = self.shared.received.is_closed();
        let stopped = self.adapter.stop(self.channel).await;
        self.is_closed.store(true, Ordering::Release);
        self.shared.received.close("closed by the host".to_owned());
        // nobody has to stop an adapter that is gone
        if was_gone { Ok(()) } else { stopped }
    }
}

/// The adapter `serial` names, or the only one.
fn find_adapter(serial: Option<&str>) -> Result<DeviceInfo, anyhow::Error> {
    let mut adapters = plugged_in()?;
    if let Some(serial) = serial {
        adapters.retain(|d| {
            d.serial_number()
                .is_some_and(|s| s.eq_ignore_ascii_case(serial))
        });
    }
    match (adapters.len(), adapters.pop(), serial) {
        (1, Some(adapter), _) => Ok(adapter),
        (0, _, Some(serial)) => {
            anyhow::bail!("no gs_usb adapter with serial number {serial} is plugged in")
        }
        (0, _, None) => anyhow::bail!("no gs_usb adapter is plugged in"),
        (count, _, Some(serial)) => {
            anyhow::bail!("{count} gs_usb adapters have the serial number {serial}")
        }
        (count, _, None) => {
            anyhow::bail!("{count} gs_usb adapters are plugged in, name one by its serial number")
        }
    }
}

/// Every gs_usb adapter of this PC.
fn plugged_in() -> Result<Vec<DeviceInfo>, anyhow::Error> {
    Ok(nusb::list_devices()
        .wait()?
        .filter(|d| ADAPTERS.contains(&(d.vendor_id(), d.product_id())))
        .collect())
}

/// The gs_usb adapters of this PC with their bus names, none opened. A channel count is known only once an adapter
/// is open.
pub(super) fn list() -> Result<Vec<CanAdapter>, anyhow::Error> {
    let found: Vec<Found> = plugged_in()?
        .iter()
        .map(|d| Found {
            serial: d.serial_number().unwrap_or_default().to_owned(),
            product: d.product_string().unwrap_or(GS_USB_PREFIX).to_owned(),
            kernel: kernel_interfaces(d),
        })
        .collect();
    Ok(adapters(&found))
}

/// What the USB enumeration says of an adapter.
struct Found {
    serial: String,
    product: String,
    /// The SocketCAN interfaces of the kernel's driver, when that holds it
    kernel: Option<Vec<String>>,
}

fn adapters(found: &[Found]) -> Vec<CanAdapter> {
    let only = found.len() == 1;
    found
        .iter()
        .map(|adapter| {
            let named = !adapter.serial.is_empty();
            let state = match &adapter.kernel {
                Some(interfaces) if interfaces.is_empty() => {
                    AdapterState::Blocked("held by the kernel's gs_usb driver".to_owned())
                }
                Some(interfaces) => AdapterState::Blocked(format!(
                    "held by the kernel's gs_usb driver, use {}",
                    interfaces.join(", ")
                )),
                None if !named && !only => AdapterState::Blocked(
                    "it has no serial number to name it by, unplug the other gs_usb adapters"
                        .to_owned(),
                ),
                None => AdapterState::Opens("plugged in".to_owned()),
            };
            let name = if named {
                format!("{GS_USB_PREFIX}:{}", adapter.serial)
            } else {
                GS_USB_PREFIX.to_owned()
            };
            CanAdapter::new(name, AdapterRate::InName, state)
                .short((named && only).then(|| GS_USB_PREFIX.to_owned()))
                .product(adapter.product.as_str())
                .with_more_channels()
        })
        .collect()
}

/// The network interfaces the kernel's gs_usb driver made of `device`; `None` when that driver doesn't hold it.
#[cfg(target_os = "linux")]
fn kernel_interfaces(device: &DeviceInfo) -> Option<Vec<String>> {
    kernel_interfaces_at(device.sysfs_path())
}

#[cfg(not(target_os = "linux"))]
fn kernel_interfaces(_: &DeviceInfo) -> Option<Vec<String>> {
    None
}

/// [kernel_interfaces] of the USB device at `device` in sysfs: its USB interfaces are the directories `1-2:1.0` in it.
#[cfg(target_os = "linux")]
fn kernel_interfaces_at(device: &std::path::Path) -> Option<Vec<String>> {
    let names = |dir: std::path::PathBuf| -> Vec<String> {
        let Ok(entries) = std::fs::read_dir(dir) else {
            return vec![];
        };
        let names = entries.filter_map(|e| e.ok()?.file_name().into_string().ok());
        names.collect()
    };
    let interface = names(device.to_owned()).into_iter().find(|name| {
        let driver = std::fs::read_link(device.join(name).join("driver"));
        driver.is_ok_and(|driver| driver.file_name() == Some("gs_usb".as_ref()))
    })?;
    let mut interfaces = names(device.join(interface).join("net"));
    interfaces.sort();
    Some(interfaces)
}

/// The adapter's vendor-specific interface, the first one.
fn vendor_interface(info: &DeviceInfo) -> Result<u8, anyhow::Error> {
    const VENDOR_SPECIFIC: u8 = 0xFF;
    info.interfaces()
        .find(|i| i.class() == VENDOR_SPECIFIC)
        .map(nusb::InterfaceInfo::interface_number)
        .ok_or_else(|| anyhow::anyhow!("the gs_usb adapter has no vendor-specific interface"))
}

/// The bulk IN and OUT endpoint addresses.
fn bulk_endpoints(interface: &Interface) -> Result<(u8, u8), anyhow::Error> {
    let descriptor = interface
        .descriptor()
        .ok_or_else(|| anyhow::anyhow!("the gs_usb interface has no descriptor"))?;
    let bulk = |direction| {
        descriptor
            .endpoints()
            .find(|e| e.transfer_type() == TransferType::Bulk && e.direction() == direction)
            .map(|e| e.address())
    };
    match (bulk(Direction::In), bulk(Direction::Out)) {
        (Some(ep_in), Some(ep_out)) => Ok((ep_in, ep_out)),
        _ => anyhow::bail!("the gs_usb interface lacks a bulk IN or OUT endpoint"),
    }
}

fn control_out<'a>(
    request: u8,
    value: u8,
    interface: &Interface,
    data: &'a [u8],
) -> ControlOut<'a> {
    ControlOut {
        control_type: ControlType::Vendor,
        recipient: Recipient::Interface,
        request,
        value: u16::from(value),
        index: u16::from(interface.interface_number()),
        data,
    }
}

fn control_in(request: u8, value: u8, interface: &Interface, length: usize) -> ControlIn {
    ControlIn {
        control_type: ControlType::Vendor,
        recipient: Recipient::Interface,
        request,
        value: u16::from(value),
        index: u16::from(interface.interface_number()),
        length: u16::try_from(length).expect("a short reply"),
    }
}

fn send_control(
    interface: &Interface,
    request: u8,
    value: u8,
    data: &[u8],
) -> Result<(), nusb::transfer::TransferError> {
    let out = control_out(request, value, interface, data);
    interface.control_out(out, CONTROL_TIMEOUT).wait()
}

fn receive_control(
    interface: &Interface,
    request: u8,
    value: u8,
    length: usize,
) -> Result<Vec<u8>, nusb::transfer::TransferError> {
    let control = control_in(request, value, interface, length);
    interface.control_in(control, CONTROL_TIMEOUT).wait()
}

/// Sets the byte order, and asks the adapter for its channels.
fn device_config(interface: &Interface) -> Result<DeviceConfig, anyhow::Error> {
    // the byte order request of older firmware; newer firmware takes little-endian only and may refuse it
    let format = protocol::HOST_FORMAT_LE.to_le_bytes();
    if let Err(e) = send_control(interface, request::HOST_FORMAT, 1, &format) {
        debug!("gs_usb: host format request: {e}");
    }
    let device = receive_control(interface, request::DEVICE_CONFIG, 1, DeviceConfig::LEN)?;
    let device = DeviceConfig::parse(&device)
        .ok_or_else(|| anyhow::anyhow!("gs_usb: a short device config"))?;
    debug!("gs_usb: {device:?}");
    Ok(device)
}

/// Sets the channel up as `config` says and starts it.
fn setup(adapter: &Adapter, config: &GsUsbConfig) -> Result<BitTimingConst, anyhow::Error> {
    let receive =
        |request, value, length| receive_control(&adapter.interface, request, value, length);
    anyhow::ensure!(
        config.channel < adapter.config.channels,
        "the gs_usb adapter has {} channels, no channel {}",
        adapter.config.channels,
        config.channel
    );
    let limits = receive(request::BT_CONST, config.channel, BitTimingConst::LEN)?;
    let mut limits = BitTimingConst::parse(&limits)
        .ok_or_else(|| anyhow::anyhow!("gs_usb: short bit timing limits"))?;
    if config.data_bit_rate.is_some() {
        anyhow::ensure!(
            limits.features & feature::FD != 0,
            "the gs_usb adapter has no CAN FD"
        );
        anyhow::ensure!(
            limits.features & feature::BT_CONST_EXT != 0,
            "the gs_usb adapter does not say its data phase's bit timing limits"
        );
        let extended = receive(
            request::BT_CONST_EXT,
            config.channel,
            BitTimingConst::EXT_LEN,
        )?;
        limits = BitTimingConst::parse(&extended)
            .ok_or_else(|| anyhow::anyhow!("gs_usb: short data bit timing limits"))?;
    }
    for (request, data) in start_requests(&limits, config.bit_rate, config.data_bit_rate)? {
        send_control(&adapter.interface, request, config.channel, &data)?;
    }
    Ok(limits)
}

/// The control writes that reset a channel, set its bit timings and start it, CAN FD with `data_bit_rate`.
fn start_requests(
    limits: &BitTimingConst,
    bit_rate: BitRate,
    data_bit_rate: Option<BitRate>,
) -> Result<Vec<(u8, Vec<u8>)>, anyhow::Error> {
    let mut requests = vec![(
        request::MODE,
        protocol::mode(protocol::MODE_RESET, 0).to_vec(),
    )];
    let mut flags = 0;
    if let Some(data_bit_rate) = data_bit_rate {
        let data_limits = limits
            .data
            .ok_or_else(|| anyhow::anyhow!("the gs_usb adapter has no CAN FD"))?;
        let timing = protocol::bit_timing(limits.clock, data_bit_rate, &data_limits)?;
        requests.push((request::DATA_BITTIMING, timing.to_bytes().to_vec()));
        flags |= feature::FD;
    }
    let timing = protocol::bit_timing(limits.clock, bit_rate, &limits.nominal)?;
    debug!("gs_usb: {timing:?} from a {} Hz clock", limits.clock.get());
    requests.push((request::BITTIMING, timing.to_bytes().to_vec()));
    requests.push((
        request::MODE,
        protocol::mode(protocol::MODE_START, flags).to_vec(),
    ));
    Ok(requests)
}

/// Keeps bulk IN transfers submitted and [sorts](Channels::sort) what they bring.
async fn read_frames(mut ep: Endpoint<Bulk, In>, channels: Arc<Channels>) {
    let len = protocol::RX_FRAME_LEN_MAX.next_multiple_of(ep.max_packet_size());
    for _ in 0..RX_TRANSFERS {
        let buffer = ep.allocate(len);
        ep.submit(buffer);
    }
    loop {
        let completion = ep.next_complete().await;
        if let Err(e) = completion.status {
            channels.close(&format!("bulk IN: {e}"));
            return;
        }
        let bytes = &completion.buffer[..completion.actual_len];
        trace!("gs_usb rx {bytes:02x?}");
        channels.sort(bytes);
        let mut buffer = completion.buffer;
        buffer.set_requested_len(len);
        ep.submit(buffer);
    }
}

/// Sends what the channels hand over, one transfer at a time.
async fn write_frames(
    mut ep: Endpoint<Bulk, Out>,
    mut from_host: mpsc::Receiver<ToWrite>,
    channels: Arc<Channels>,
) {
    while let Some(ToWrite { bytes, from }) = from_host.recv().await {
        let mut buffer = ep.allocate(bytes.len());
        buffer.extend_from_slice(&bytes);
        ep.submit(buffer);
        let completion = ep.next_complete().await;
        if let Err(e) = completion.status {
            channels.close(&format!("bulk OUT: {e}"));
            return;
        }
        // it is 0 already when the reader closed the channels
        from.to_write
            .send_modify(|frames| *frames = frames.saturating_sub(1));
    }
}

#[cfg(test)]
mod tests {
    use super::protocol::TimingLimits;
    use super::*;

    fn parse(name: &str) -> GsUsbConfig {
        name.parse().expect("a gs_usb bus name")
    }

    #[test]
    fn a_bus_name_says_the_adapter_channel_and_bit_rates() {
        assert_eq!(
            parse("gs_usb@500k"),
            GsUsbConfig::new(BitRate::new(500_000))
        );
        let expected = GsUsbConfig::new(BitRate::new(1_000_000))
            .serial("0035003A5642")
            .channel(1)
            .data_bit_rate(BitRate::new(5_000_000));
        assert_eq!(parse("gs_usb:0035003A5642#1@1M/5M"), expected);
    }

    #[test]
    fn a_gs_usb_channel_is_one_byte() {
        let error = "gs_usb#256@500k"
            .parse::<GsUsbConfig>()
            .expect_err("channel 256");
        assert!(error.to_string().contains("above 255"), "{error}");
    }

    fn transfer(echo_id: u32, channel: u8) -> Vec<u8> {
        let frame = CanFrame::new(0x10 + u32::from(channel), true, &[channel]).unwrap();
        let (bytes, len) = protocol::encode(&frame, echo_id, channel, TxLayout::default()).unwrap();
        bytes[..len].to_vec()
    }

    #[tokio::test(start_paused = true)]
    async fn channels_of_one_adapter_get_their_own_frames_and_echoes() {
        let channels = Channels::default();
        let shared = [0, 1].map(|channel| {
            let shared = Arc::new(Shared::new(InFlight::new()));
            channels.add(channel, shared.clone()).expect("a free one");
            shared
        });
        let again = channels.add(1, Arc::new(Shared::new(InFlight::new())));
        again.expect_err("channel 1 is open already");

        channels.sort(&transfer(protocol::ECHO_ID_RX, 1));
        channels.sort(&transfer(protocol::ECHO_ID_RX, 0));
        channels.sort(&transfer(protocol::ECHO_ID_RX, 2));
        for (channel, shared) in (0x10..).zip(&shared) {
            assert_eq!(shared.received.receive().await.unwrap().id, channel);
        }

        for shared in &shared {
            shared.window.reserve(3).await.expect("a free place");
        }
        let is_settled = |channel: usize| {
            let window = &shared[channel].window;
            async move {
                futures_lite::future::poll_once(window.settled())
                    .await
                    .is_some()
            }
        };
        channels.sort(&transfer(2, 1));
        assert!(!is_settled(1).await, "the echo of an earlier frame");
        channels.sort(&transfer(3, 1));
        assert!(is_settled(1).await);
        assert!(!is_settled(0).await, "the other channel's frame");
    }

    #[tokio::test(start_paused = true)]
    async fn a_full_queue_of_one_channel_holds_up_no_other() {
        let channels = Channels::default();
        let shared = [0, 1].map(|channel| {
            let shared = Arc::new(Shared::new(InFlight::new()));
            channels.add(channel, shared.clone()).expect("a free one");
            shared
        });
        for _ in 0..RX_QUEUE_MAX + 2 {
            channels.sort(&transfer(protocol::ECHO_ID_RX, 0));
        }
        channels.sort(&transfer(protocol::ECHO_ID_RX, 1));
        assert_eq!(shared[1].received.receive().await.unwrap().id, 0x11);
        assert_eq!(shared[0].received.take_overflows(), 2);
    }

    #[tokio::test(start_paused = true)]
    async fn an_error_on_usb_closes_every_channel() {
        let channels = Channels::default();
        let shared = [0, 1].map(|channel| {
            let shared = Arc::new(Shared::new(InFlight::new()));
            channels.add(channel, shared.clone()).expect("a free one");
            shared
        });
        shared[0].to_write.send_replace(1);
        channels.close("bulk IN: unplugged");
        for shared in &shared {
            let e = shared.received.receive().await.expect_err("closed");
            assert!(e.to_string().contains("unplugged"), "{e}");
            assert_eq!(*shared.to_write.borrow(), 0, "nothing is on its way");
        }
        let late = channels.add(2, Arc::new(Shared::new(InFlight::new())));
        late.expect_err("the adapter is gone");
    }

    fn found(serial: &str, kernel: Option<&[&str]>) -> Found {
        Found {
            serial: serial.into(),
            product: "candleLight USB to CAN adapter".into(),
            kernel: kernel.map(|names| names.iter().map(|n| (*n).to_owned()).collect()),
        }
    }

    /// Name, short name and whether it opens.
    fn rows(found: &[Found]) -> Vec<(String, Option<String>, bool)> {
        let opens = |a: &CanAdapter| matches!(a.state, AdapterState::Opens(_));
        adapters(found)
            .into_iter()
            .map(|a| (a.name.clone(), a.short.clone(), opens(&a)))
            .collect()
    }

    #[test]
    fn adapters_are_named_by_serial_and_the_only_one_by_its_prefix_too() {
        let short = Some("gs_usb".to_owned());
        assert_eq!(
            rows(&[found("0035003A", None)]),
            [("gs_usb:0035003A".to_owned(), short, true)]
        );
        assert_eq!(
            rows(&[found("", None)]),
            [("gs_usb".to_owned(), None, true)]
        );
        assert_eq!(
            rows(&[found("0035003A", None), found("", None)]),
            [
                ("gs_usb:0035003A".to_owned(), None, true),
                ("gs_usb".to_owned(), None, false)
            ]
        );
    }

    #[test]
    fn an_adapter_of_the_kernel_points_at_its_interface() {
        let held = adapters(&[found("0035003A", Some(&["can0", "can1"]))]);
        let state = held.first().map(|a| a.state.clone());
        let expected = "held by the kernel's gs_usb driver, use can0, can1".to_owned();
        assert_eq!(state, Some(AdapterState::Blocked(expected)));
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn the_kernel_driver_is_found_in_sysfs() {
        let device = std::env::temp_dir().join(format!("ww_gs_usb_{}", std::process::id()));
        let interface = device.join("1-2:1.0");
        std::fs::create_dir_all(interface.join("net").join("can0")).unwrap();
        assert_eq!(kernel_interfaces_at(&device), None, "no driver");
        std::os::unix::fs::symlink("/drivers/gs_usb", interface.join("driver")).unwrap();
        assert_eq!(kernel_interfaces_at(&device), Some(vec!["can0".to_owned()]));
        std::fs::remove_dir_all(&device).unwrap();
    }

    /// candleLight's limits, a 48 MHz clock
    fn limits(fd: bool) -> BitTimingConst {
        let limits = TimingLimits {
            tseg1_min: 1,
            tseg1_max: 16,
            tseg2_min: 1,
            tseg2_max: 8,
            sjw_max: 4,
            brp_min: 1,
            brp_max: 1024,
            brp_inc: 1,
        };
        BitTimingConst {
            features: if fd { feature::FD } else { 0 },
            clock: ClockRate::new(48_000_000),
            nominal: limits,
            data: fd.then_some(limits),
        }
    }

    fn kinds(requests: &[(u8, Vec<u8>)]) -> Vec<u8> {
        requests.iter().map(|(request, _)| *request).collect()
    }

    #[test]
    fn a_start_resets_sets_the_timings_and_starts() {
        let classic = start_requests(&limits(false), BitRate::new(500_000), None).unwrap();
        let expected = [request::MODE, request::BITTIMING, request::MODE];
        assert_eq!(kinds(&classic), expected);
        assert_eq!(classic[0].1, protocol::mode(protocol::MODE_RESET, 0));
        assert_eq!(classic[2].1, protocol::mode(protocol::MODE_START, 0));

        let fd = BitRate::new(2_000_000);
        let fd = start_requests(&limits(true), BitRate::new(500_000), Some(fd)).unwrap();
        let expected = [
            request::MODE,
            request::DATA_BITTIMING,
            request::BITTIMING,
            request::MODE,
        ];
        assert_eq!(kinds(&fd), expected);
        assert_eq!(fd[3].1, protocol::mode(protocol::MODE_START, feature::FD));
    }

    #[test]
    fn a_start_is_refused_for_rates_the_adapter_does_not_have() {
        let fd = Some(BitRate::new(2_000_000));
        let error = start_requests(&limits(false), BitRate::new(500_000), fd).unwrap_err();
        assert!(error.to_string().contains("no CAN FD"), "{error}");
        // no prescaler of 48 MHz gives it exactly
        assert!(start_requests(&limits(false), BitRate::new(333_333), None).is_err());
    }
}
