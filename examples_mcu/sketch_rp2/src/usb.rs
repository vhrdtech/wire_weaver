//! The USB of the chip as the cable of a sketch.
//!
//! Two interrupts work beside the loop, and nothing in the sketch has to wait for them:
//!
//! - `SWI_IRQ_0` moves packets between the USB peripheral and two queues.
//! - `SWI_IRQ_1`, of a lower priority, polls the sketch every [POLL_INTERVAL]: it answers what is in one queue into
//!   the other. While it waits for room in a full queue, the first interrupt goes on making it.
//!
//! Call [ww_sketch::poll] only from the loop or an interrupt of priority `P3`, for the same reason.
//!
//! The errata of the RP2040 (datasheet, appendix B) that a person may meet, and embassy-rp has no code against them:
//!
//! - RP2040-E5 "USB device fails to exit RESET state on busy USB bus", RP2040B0 and RP2040B1, fixed in RP2040B2. The
//!   datasheet's workaround needs GPIO 15 during a bus reset, which a sketch may use for itself. Its other advice:
//!   "Connecting the RP2040 to a separate USB hub to any busy devices will also fix the problem."
//! - RP2040-E15 "USB Device controller will hang if certain bus errors occur during an IN transfer", all revisions, at
//!   a Raspberry Pi 4 or 400. "VL805 firmware version 0138c1" of that computer has the fix: `rpi-eeprom-update -a`.

use core::cell::Cell;

use critical_section::Mutex;
use defmt_rtt as _;
use embassy_executor::InterruptExecutor;
use embassy_futures::join::join;
use embassy_futures::select::select3;
use embassy_rp::interrupt::{InterruptExt, Priority};
use embassy_rp::peripherals::USB;
use embassy_rp::usb::{Driver, InterruptHandler};
use embassy_rp::{Peri, bind_interrupts, interrupt};
use embassy_sync::blocking_mutex::raw::CriticalSectionRawMutex;
use embassy_sync::channel::Channel;
use embassy_sync::signal::Signal;
use embassy_time::{Duration, Timer};
use embassy_usb::{Builder, Config, Handler};
use static_cell::{ConstStaticCell, StaticCell};
use wire_weaver::api_id::{USB_STRING_MAX_CHARS, encode_into};
use wire_weaver::ww_version::FullVersion;
use wire_weaver_usb_embassy::{Receiver, Sender, State, TEST_USB_ID, UsbFraming, WireWeaverClass};
use ww_device::blocking::PacketSink;
use ww_device::{Instant, LinkConfig};
use ww_sketch::{Home, PACKET_LEN_MAX, Port};

use crate::board::now;

/// How often the interrupt polls the sketch.
const POLL_INTERVAL: Duration = Duration::from_millis(2);

/// A packet that the host didn't take for this long means that its program is gone, see [Port].
const HOST_TIMEOUT: Duration = Duration::from_millis(50);

/// Packets that wait in each direction at most.
const QUEUE_LEN: usize = 4;

bind_interrupts!(struct Irqs {
    USBCTRL_IRQ => InterruptHandler<USB>;
});

type Queue = Channel<CriticalSectionRawMutex, Packet, QUEUE_LEN>;

static TO_PC: Queue = Channel::new();
static FROM_PC: Queue = Channel::new();

/// The link to the host. The USB task changes it, the port follows.
static LINK: Mutex<Cell<Link>> = Mutex::new(Cell::new(Link {
    number: 0,
    is_up: false,
}));
/// Tells the USB task that [LINK] changed under it.
static LINK_CHANGED: Signal<CriticalSectionRawMutex, ()> = Signal::new();

static USB_TASKS: InterruptExecutor = InterruptExecutor::new();
static POLL_TASK: InterruptExecutor = InterruptExecutor::new();

#[interrupt]
unsafe fn SWI_IRQ_0() {
    // SAFETY: this is the handler of the interrupt that the executor is started with, and nothing else calls it. The
    // interrupt is unmasked by `start`, so it doesn't run before.
    unsafe { USB_TASKS.on_interrupt() }
}

#[interrupt]
unsafe fn SWI_IRQ_1() {
    // SAFETY: as for `SWI_IRQ_0`
    unsafe { POLL_TASK.on_interrupt() }
}

#[derive(Clone, Copy)]
struct Packet {
    len: usize,
    bytes: [u8; PACKET_LEN_MAX],
}

impl Packet {
    fn new(packet: &[u8]) -> Option<Self> {
        let mut bytes = [0; PACKET_LEN_MAX];
        bytes.get_mut(..packet.len())?.copy_from_slice(packet);
        Some(Packet {
            len: packet.len(),
            bytes,
        })
    }

    fn as_slice(&self) -> &[u8] {
        self.bytes.get(..self.len).unwrap_or(&self.bytes)
    }
}

/// One time that the host set up the device.
#[derive(Clone, Copy, PartialEq, Eq)]
struct Link {
    /// Counts the changes, so that the port sees a link that went and came back between two polls.
    number: u32,
    is_up: bool,
}

impl Link {
    fn now() -> Self {
        critical_section::with(|cs| LINK.borrow(cs).get())
    }

    /// Start a new link, or end the one there is. Packets of the old one are dropped.
    fn change(is_up: bool) {
        critical_section::with(|cs| {
            let link = LINK.borrow(cs);
            let number = link.get().number.wrapping_add(1);
            link.set(Link { number, is_up });
            TO_PC.clear();
            FROM_PC.clear();
        });
        LINK_CHANGED.signal(());
    }
}

/// Follows what the host does with the device.
struct HostWatch;

impl Handler for HostWatch {
    fn reset(&mut self) {
        Link::change(false);
    }

    fn configured(&mut self, is_configured: bool) {
        Link::change(is_configured);
    }
}

/// Why a packet wasn't sent. The sketch then ends the link and waits for the next client.
#[derive(Clone, Copy, Debug, defmt::Format)]
pub enum UsbError {
    /// Longer than [PACKET_LEN_MAX].
    TooLong,
    /// The host reset the device, or the cable is out.
    Disconnected,
    /// The host takes no packets.
    Timeout,
}

/// The board's USB connector as the cable of a sketch.
///
/// The host sees a device named as the sketch, with the shared test ID `c0de:cafe`. A product has an ID of its own.
pub struct UsbPort {
    /// Until the start.
    usb: Option<Peri<'static, USB>>,
    serial_number: &'static str,
    /// As the last [is_connected](Port::is_connected) saw it.
    link: Link,
    /// What it answered.
    is_connected: bool,
}

impl UsbPort {
    pub fn new(usb: Peri<'static, USB>, serial_number: &'static str) -> Self {
        UsbPort {
            usb: Some(usb),
            serial_number,
            link: Link::now(),
            is_connected: false,
        }
    }
}

impl PacketSink for UsbPort {
    type Error = UsbError;
    type Framing = UsbFraming;

    fn write_packet(&mut self, packet: &[u8]) -> Result<(), UsbError> {
        let packet = Packet::new(packet).ok_or(UsbError::TooLong)?;
        let start = embassy_time::Instant::now();
        loop {
            // one critical section: the link can't change between the look at it and the packet
            let is_sent = critical_section::with(|cs| {
                if LINK.borrow(cs).get() != self.link || !self.link.is_up {
                    return Err(UsbError::Disconnected);
                }
                Ok(TO_PC.try_send(packet).is_ok())
            })?;
            if is_sent {
                return Ok(());
            }
            if start.elapsed() > HOST_TIMEOUT {
                return Err(UsbError::Timeout);
            }
            core::hint::spin_loop();
        }
    }
}

impl Port for UsbPort {
    /// Appear at the host, with the name, the version and the hash of the API.
    fn start(&mut self, api: &LinkConfig<'static>) {
        static API_ID: ConstStaticCell<[u8; USB_STRING_MAX_CHARS]> =
            ConstStaticCell::new([0; USB_STRING_MAX_CHARS]);

        let usb = self.usb.take().expect("a sketch starts its port once");
        let version = api.user_api_version;
        let hash = api.api_hash.no_docs.hash.as_slice();
        let api_id = encode_into(&version, hash, None, API_ID.take())
            .expect("a sketch's name has 32 characters at most");

        interrupt::SWI_IRQ_0.set_priority(Priority::P2);
        interrupt::SWI_IRQ_1.set_priority(Priority::P3);
        let usb_tasks = USB_TASKS.start(interrupt::SWI_IRQ_0);
        usb_tasks.spawn(
            serve_usb(usb, self.serial_number, version, api_id).expect("it is spawned once"),
        );
        let poll_task = POLL_TASK.start(interrupt::SWI_IRQ_1);
        poll_task.spawn(poll_sketch().expect("it is spawned once"));
    }

    fn now(&mut self) -> Instant {
        now()
    }

    /// `false` once after every change, so that the server ends its session with the old link first.
    fn is_connected(&mut self) -> bool {
        let link = Link::now();
        self.is_connected = link == self.link && link.is_up;
        self.link = link;
        self.is_connected
    }

    fn read_packet(&mut self, bytes: &mut [u8; PACKET_LEN_MAX]) -> Option<usize> {
        // packets of a link the server hasn't seen yet wait for the next poll
        if !self.is_connected || Link::now() != self.link {
            return None;
        }
        let packet = FROM_PC.try_receive().ok()?;
        *bytes = packet.bytes;
        Some(packet.len)
    }

    fn home() -> &'static Home<Self> {
        static HOME: Home<UsbPort> = Home::new();
        &HOME
    }
}

/// Serve the clients of the sketch whatever its loop does.
#[embassy_executor::task]
async fn poll_sketch() {
    loop {
        ww_sketch::poll();
        Timer::after(POLL_INTERVAL).await;
    }
}

/// The USB device: its descriptors, its control requests and its packets.
#[embassy_executor::task]
async fn serve_usb(
    usb: Peri<'static, USB>,
    serial_number: &'static str,
    version: FullVersion<'static>,
    api_id: &'static str,
) {
    static CONFIG_DESCRIPTOR: ConstStaticCell<[u8; 96]> = ConstStaticCell::new([0; 96]);
    static BOS_DESCRIPTOR: ConstStaticCell<[u8; 40]> = ConstStaticCell::new([0; 40]);
    static MSOS_DESCRIPTOR: ConstStaticCell<[u8; 330]> = ConstStaticCell::new([0; 330]);
    // the longest string descriptor fits
    static CONTROL: ConstStaticCell<[u8; 256]> = ConstStaticCell::new([0; 256]);
    static STATE: StaticCell<State> = StaticCell::new();
    static HOST_WATCH: StaticCell<HostWatch> = StaticCell::new();

    let mut config = Config::new(TEST_USB_ID.vid, TEST_USB_ID.pid);
    config.manufacturer = Some("WireWeaver");
    config.product = Some(version.crate_id);
    config.serial_number = Some(serial_number);
    // one device of several functions, which Windows needs to find the driver by itself
    config.device_class = 0xEF;
    config.device_sub_class = 0x02;
    config.device_protocol = 0x01;
    config.composite_with_iads = true;

    let mut builder = Builder::new(
        Driver::new(usb, Irqs),
        config,
        CONFIG_DESCRIPTOR.take(),
        BOS_DESCRIPTOR.take(),
        MSOS_DESCRIPTOR.take(),
        CONTROL.take(),
    );
    builder.handler(HOST_WATCH.init(HostWatch));
    let class = WireWeaverClass::new(
        &mut builder,
        STATE.init(State::new()),
        PACKET_LEN_MAX as u16,
        true,
        HOST_TIMEOUT,
        &version,
        api_id,
    );
    let mut device = builder.build();
    let (sender, receiver) = class.split();
    join(device.run(), move_packets(sender, receiver)).await;
}

/// Move packets between the queues and the endpoints, from the start again whenever the link changes.
async fn move_packets(
    mut sender: Sender<'static, Driver<'static, USB>>,
    mut receiver: Receiver<'static, Driver<'static, USB>>,
) {
    loop {
        receiver.wait_connection().await;
        select3(
            LINK_CHANGED.wait(),
            send_packets(&mut sender),
            receive_packets(&mut receiver),
        )
        .await;
    }
}

/// Send what the sketch writes until the host takes no more.
async fn send_packets(sender: &mut Sender<'static, Driver<'static, USB>>) {
    loop {
        let packet = TO_PC.receive().await;
        if sender.write_packet(packet.as_slice()).await.is_err() {
            defmt::warn!("the host takes no packets: the link starts again");
            Link::change(true);
            return;
        }
    }
}

/// Take what the host sends. A full queue makes it wait.
async fn receive_packets(receiver: &mut Receiver<'static, Driver<'static, USB>>) {
    let mut bytes = [0; PACKET_LEN_MAX];
    while let Ok(len) = receiver.read_packet(&mut bytes).await {
        FROM_PC.send(Packet { len, bytes }).await;
    }
}
