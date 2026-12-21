//! candleLight and other gs_usb adapters (feature `gs_usb`), over nusb: the host sets the bit rates and starts the
//! channel, then sends and receives `gs_host_frame`s on two bulk endpoints.
//!
//! An adapter sends each frame back once it was on the bus (its echo id). That confirms a frame in flight
//! ([InFlight]): the firmware of many adapters puts frames into the controller's transmit buffers, which send by
//! identifier, so by default the next frame waits for the echo of the one before. An adapter that lost frames sets the
//! overflow flag of the next one, or sends an RX overflow error frame; both count as lost.
//!
//! An adapter the kernel's gs_usb driver holds is its SocketCAN interface (`can0`); this backend opens only one that
//! no driver claimed.

mod protocol;

use std::collections::VecDeque;
use std::io;
use std::str::FromStr;
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use exact_units::Fixed;
use exact_units::prefix::One;
use exact_units::units::{BitPerSecond, Hertz};
use nusb::descriptors::TransferType;
use nusb::transfer::{Bulk, ControlIn, ControlOut, ControlType, Direction, In, Out, Recipient};
use nusb::{DeviceInfo, Endpoint, Interface, MaybeFuture};
use tokio::sync::{Notify, mpsc};
use tokio::task::AbortHandle;
use tracing::{debug, trace};

use super::in_flight::{InFlight, TxWindow};
use super::{AdapterName, BusBitRates, CanFrame, CanInterface, GS_USB_PREFIX, ParseNameError};
use protocol::{BitTimingConst, DeviceConfig, Received, TxLayout, feature, request};

/// A bit rate of the bus.
pub type BitRate = Fixed<BitPerSecond, One, u32>;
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
/// Frames received and not read yet; past this the reader stops taking transfers and the adapter's queue fills.
const RX_QUEUE_MAX: usize = 256;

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
    shared: Arc<Shared>,
    to_adapter: mpsc::Sender<Vec<u8>>,
    channel: u8,
    fd: bool,
    layout: TxLayout,
    /// The channel's bit timing limits, for [CanInterface::set_bit_rates]
    limits: BitTimingConst,
    echo_ids: AtomicU32,
    tasks: [AbortHandle; 2],
    /// Stops the channel when dropped
    interface: Interface,
}

/// What the reader and writer tasks share with the [GsUsb].
struct Shared {
    window: TxWindow,
    frames: Mutex<VecDeque<CanFrame>>,
    /// A frame was queued, or the adapter is gone
    frame_ready: Notify,
    /// A frame was taken from a full queue
    room: Notify,
    lost: AtomicU32,
    /// Why the adapter is gone
    closed: Mutex<Option<String>>,
}

impl Shared {
    fn close(&self, reason: String) {
        debug!("gs_usb: {reason}");
        self.closed
            .lock()
            .expect("not poisoned")
            .get_or_insert(reason);
        self.frame_ready.notify_one();
    }

    fn closed(&self) -> io::Error {
        let reason = self.closed.lock().expect("not poisoned");
        io::Error::new(
            io::ErrorKind::BrokenPipe,
            format!("gs_usb: {}", reason.as_deref().unwrap_or("closed")),
        )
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
        let device = info.open().wait()?;
        let number = vendor_interface(&info)?;
        let interface = device.claim_interface(number).wait().map_err(|e| {
            if e.kind() == nusb::ErrorKind::Busy {
                anyhow::anyhow!(
                    "{e}: the kernel's gs_usb driver holds the adapter, use its SocketCAN interface (`ip link`)"
                )
            } else {
                e.into()
            }
        })?;
        let setup = setup(&interface, config)?;
        let (ep_in, ep_out) = bulk_endpoints(&interface)?;
        let ep_in = interface.endpoint::<Bulk, In>(ep_in)?;
        let ep_out = interface.endpoint::<Bulk, Out>(ep_out)?;

        let shared = Arc::new(Shared {
            window: TxWindow::new(config.in_flight),
            frames: Mutex::new(VecDeque::new()),
            frame_ready: Notify::new(),
            room: Notify::new(),
            lost: AtomicU32::new(0),
            closed: Mutex::new(None),
        });
        let (to_adapter, from_host) = mpsc::channel(usize::from(frames));
        let reader = tokio::spawn(read_frames(ep_in, shared.clone(), config.channel));
        let writer = tokio::spawn(write_frames(ep_out, from_host, shared.clone()));
        Ok(GsUsb {
            shared,
            to_adapter,
            channel: config.channel,
            fd: config.data_bit_rate.is_some(),
            layout: TxLayout::of(setup.features),
            limits: setup,
            echo_ids: AtomicU32::new(0),
            tasks: [reader.abort_handle(), writer.abort_handle()],
            interface,
        })
    }

    /// Whether the channel runs CAN FD.
    pub fn is_fd(&self) -> bool {
        self.fd
    }
}

impl Drop for GsUsb {
    fn drop(&mut self) {
        for task in &self.tasks {
            task.abort();
        }
        // the adapter would go on acknowledging frames on the bus
        let reset = protocol::mode(protocol::MODE_RESET, 0);
        let stop = self.interface.control_out(
            control_out(request::MODE, self.channel, &self.interface, &reset),
            CONTROL_TIMEOUT,
        );
        if let Ok(runtime) = tokio::runtime::Handle::try_current() {
            runtime.spawn(async move {
                if let Err(e) = stop.await {
                    debug!("gs_usb: stopping the channel: {e}");
                }
            });
        }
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
        // any id but the one of received frames: the echo only confirms one frame in flight, whichever
        let echo_id = self.echo_ids.fetch_add(1, Ordering::Relaxed) % u32::from(IN_FLIGHT_MAX);
        let (bytes, len) = protocol::encode(frame, echo_id, self.channel, self.layout)
            .map_err(|e| io::Error::new(io::ErrorKind::InvalidInput, e))?;
        self.shared.window.reserve().await?;
        trace!("gs_usb tx {:02x?}", &bytes[..len]);
        self.to_adapter
            .send(bytes[..len].to_vec())
            .await
            .map_err(|_closed| self.shared.closed())
    }

    /// Cancel-safe: a frame is taken from the queue and returned without an await between.
    async fn receive(&self) -> io::Result<CanFrame> {
        loop {
            let ready = self.shared.frame_ready.notified();
            tokio::pin!(ready);
            ready.as_mut().enable();
            let frame = {
                let mut frames = self.shared.frames.lock().expect("not poisoned");
                let full = frames.len() >= RX_QUEUE_MAX;
                let frame = frames.pop_front();
                if full && frame.is_some() {
                    self.shared.room.notify_one();
                }
                frame
            };
            if let Some(frame) = frame {
                return Ok(frame);
            }
            if self.shared.closed.lock().expect("not poisoned").is_some() {
                return Err(self.shared.closed());
            }
            ready.await;
        }
    }

    fn take_rx_overflows(&self) -> u32 {
        self.shared.lost.swap(0, Ordering::Relaxed)
    }

    fn is_fd(&self) -> bool {
        self.fd
    }

    fn sets_bit_rates(&self) -> bool {
        true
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
            let out = control_out(request, self.channel, &self.interface, &data);
            self.interface
                .control_out(out, CONTROL_TIMEOUT)
                .await
                .map_err(io::Error::other)?;
        }
        // the reset dropped the frames in flight, no echo confirms them
        self.shared.window.clear();
        Ok(())
    }
}

/// The adapter `serial` names, or the only one.
fn find_adapter(serial: Option<&str>) -> Result<DeviceInfo, anyhow::Error> {
    let adapters: Vec<DeviceInfo> = nusb::list_devices()
        .wait()?
        .filter(|d| ADAPTERS.contains(&(d.vendor_id(), d.product_id())))
        .filter(|d| serial.is_none_or(|s| d.serial_number() == Some(s)))
        .collect();
    match (adapters.len(), serial) {
        (1, _) => Ok(adapters.into_iter().next().expect("one")),
        (0, Some(serial)) => anyhow::bail!("no gs_usb adapter with serial number {serial}"),
        (0, None) => anyhow::bail!("no gs_usb adapter"),
        (_, _) => {
            let serials: Vec<&str> = adapters
                .iter()
                .map(|d| d.serial_number().unwrap_or("(none)"))
                .collect();
            anyhow::bail!(
                "{} gs_usb adapters, name one by its serial number: {}",
                adapters.len(),
                serials.join(", ")
            )
        }
    }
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

/// Sets the channel up as `config` says and starts it.
fn setup(interface: &Interface, config: &GsUsbConfig) -> Result<BitTimingConst, anyhow::Error> {
    let send = |request, value, data: &[u8]| {
        interface
            .control_out(
                control_out(request, value, interface, data),
                CONTROL_TIMEOUT,
            )
            .wait()
    };
    let receive = |request, value, length| {
        interface
            .control_in(
                control_in(request, value, interface, length),
                CONTROL_TIMEOUT,
            )
            .wait()
    };
    // the byte order request of older firmware; newer firmware takes little-endian only and may refuse it
    if let Err(e) = send(
        request::HOST_FORMAT,
        1,
        &protocol::HOST_FORMAT_LE.to_le_bytes(),
    ) {
        debug!("gs_usb: host format request: {e}");
    }
    let device = receive(request::DEVICE_CONFIG, 1, DeviceConfig::LEN)?;
    let device = DeviceConfig::parse(&device)
        .ok_or_else(|| anyhow::anyhow!("gs_usb: a short device config"))?;
    debug!("gs_usb: {device:?}");
    anyhow::ensure!(
        config.channel < device.channels,
        "the gs_usb adapter has {} channels, no channel {}",
        device.channels,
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
        send(request, config.channel, &data)?;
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

/// Keeps bulk IN transfers submitted and sorts what they bring: frames into the queue, echoes to the window.
async fn read_frames(mut ep: Endpoint<Bulk, In>, shared: Arc<Shared>, channel: u8) {
    let len = protocol::RX_FRAME_LEN_MAX.next_multiple_of(ep.max_packet_size());
    for _ in 0..RX_TRANSFERS {
        let buffer = ep.allocate(len);
        ep.submit(buffer);
    }
    loop {
        let completion = ep.next_complete().await;
        if let Err(e) = completion.status {
            shared.close(format!("bulk IN: {e}"));
            return;
        }
        let bytes = &completion.buffer[..completion.actual_len];
        trace!("gs_usb rx {bytes:02x?}");
        let (received, overflow) = protocol::decode(bytes, channel);
        if overflow {
            shared.lost.fetch_add(1, Ordering::Relaxed);
        }
        match received {
            Received::Data(frame) => {
                loop {
                    let room = shared.room.notified();
                    tokio::pin!(room);
                    room.as_mut().enable();
                    {
                        let mut frames = shared.frames.lock().expect("not poisoned");
                        if frames.len() < RX_QUEUE_MAX {
                            frames.push_back(frame);
                            break;
                        }
                    }
                    room.await;
                }
                shared.frame_ready.notify_one();
            }
            Received::Echo => shared.window.confirm(),
            Received::RxOverflow => {
                shared.lost.fetch_add(1, Ordering::Relaxed);
            }
            Received::Other => {}
        }
        let mut buffer = completion.buffer;
        buffer.set_requested_len(len);
        ep.submit(buffer);
    }
}

/// Sends what the [GsUsb] hands over, one transfer at a time.
async fn write_frames(
    mut ep: Endpoint<Bulk, Out>,
    mut from_host: mpsc::Receiver<Vec<u8>>,
    shared: Arc<Shared>,
) {
    while let Some(bytes) = from_host.recv().await {
        let mut buffer = ep.allocate(bytes.len());
        buffer.extend_from_slice(&bytes);
        ep.submit(buffer);
        let completion = ep.next_complete().await;
        if let Err(e) = completion.status {
            shared.close(format!("bulk OUT: {e}"));
            return;
        }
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
