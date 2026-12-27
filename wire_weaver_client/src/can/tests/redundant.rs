//! A host and a device with a session, both on several CAN buses (TR-49) that break while they talk.

use std::cell::RefCell;
use std::num::NonZeroU32;
use std::rc::Rc;

use wire_weaver::WireWeaverAsyncApiBackend;
use wire_weaver::shrink_wrap::BufReader;
use ww_can_sim::{Crystal, Event};
use ww_device::can::mutex::NoopRawMutex;
use ww_device::can::redundant::{CopyWindow, RedundantCan};
use ww_device::can::{CanRx as _, CanTx as _};

use super::*;
use crate::event_loop::device_e2e_tests::{Echo, TEST_API, serve_backend};

type Can<const BUSES: usize> = RedundantCan<NoopRawMutex, Driver, Crystal, BUSES>;

pub(super) fn redundant<const BUSES: usize>(nodes: &[Node; BUSES], bus: &Bus) -> Can<BUSES> {
    let window = CopyWindow::classic(NonZeroU32::new(1_000_000).unwrap());
    let drivers = nodes.each_ref().map(|node| Driver::new(node.clone()));
    Can::new(drivers, Crystal::new(bus, Duration::ZERO, 0), window)
}

/// The host's side of several buses, whose drivers run in a task of their own ([run_host_buses]).
struct RedundantInterface {
    out: mpsc::Sender<CanFrame>,
    received: tokio::sync::Mutex<mpsc::Receiver<CanFrame>>,
}

impl CanInterface for RedundantInterface {
    async fn send(&self, frame: &CanFrame) -> std::io::Result<()> {
        self.out.send(*frame).await.map_err(std::io::Error::other)
    }

    async fn receive(&self) -> std::io::Result<CanFrame> {
        let frame = self.received.lock().await.recv().await;
        frame.ok_or_else(|| std::io::ErrorKind::BrokenPipe.into())
    }

    fn take_rx_overflows(&self) -> u32 {
        0
    }

    fn is_fd(&self) -> bool {
        false
    }
}

async fn run_host_buses<const BUSES: usize>(
    can: Can<BUSES>,
    nodes: [Node; BUSES],
    mut out: mpsc::Receiver<CanFrame>,
    received: mpsc::Sender<CanFrame>,
) {
    let (mut tx, mut rx) = can.split::<_, 63, 8>(nodes.map(Driver::new));
    let sending = async {
        while let Some(frame) = out.recv().await {
            let sent = tx.send(frame.id, frame.data(), None).await;
            sent.expect("one bus works");
        }
    };
    let receiving = async {
        let mut buf = [0; 8];
        loop {
            let frame = rx.receive(&mut buf).await.expect("a driver doesn't fail");
            let data = &buf[..frame.len];
            let frame = CanFrame::new(frame.id, frame.extended, data).expect("8 bytes at most");
            if received.send(frame).await.is_err() {
                return;
            }
        }
    };
    tokio::join!(sending, receiving);
}

/// Echoes as [Echo] does, and notes the first bytes of each request it ran.
struct Counting(Rc<RefCell<Vec<u32>>>);

impl WireWeaverAsyncApiBackend for Counting {
    type Medium = ();
    type Lock = wire_weaver::CriticalSectionRawMutex;

    async fn process_bytes<'a>(
        &mut self,
        _: &wire_weaver::CallContext,
        _: &mut wire_weaver::EventQueue<'_, Self::Lock>,
        _: (),
        data: &[u8],
        scratch: &'a mut [u8],
    ) -> Result<&'a [u8], wire_weaver::shrink_wrap::Error> {
        let mut rd = BufReader::new(data);
        rd.read_uvlq32()?;
        let payload = &data[data.len() - rd.bytes_left()..];
        let number = payload[..4].try_into().expect("a number of 4 bytes");
        self.0.borrow_mut().push(u32::from_le_bytes(number));
        Echo::reply(data, scratch)
    }

    fn version(&self) -> wire_weaver::ww_version::FullVersion<'_> {
        TEST_API
    }
}

pub(super) async fn run_device<const BUSES: usize>(
    can: Can<BUSES>,
    nodes: [Node; BUSES],
    ran: Rc<RefCell<Vec<u32>>>,
) {
    let own = node_id(1);
    let (tx, rx) = can.split::<_, 63, 8>(nodes.map(Driver::new));
    let (mut frame, mut assembly) = ([0; 8], [0; 3 * DEV_MAX_MESSAGE + 8]);
    let source = CanSource::<_, 64, 3, CanFraming>::new(rx, own);
    let rx = ww_device::FramedRx::<
        _,
        _,
        ww_device::transport::RxFramer<'_, CanFraming, ww_link::can::CanSender, 3>,
    >::with_slots(source, &mut assembly, DEV_MAX_MESSAGE);
    let tx = ww_device::FramedTx::new(CanSink::<_, CanFraming>::new(tx, own), &mut frame);
    let (events, _events) = mpsc::unbounded_channel();
    serve_backend(link_config(), tx, rx, events, Counting(ran)).await;
}

/// What happens to a node's controller.
#[derive(Copy, Clone, Debug)]
pub(super) enum Break {
    Cut,
    BusOff,
}

/// 60 calls with a reply of 43 frames each, one after the other. Each bus in turn breaks in the middle of a reply, on
/// the device's side or the host's, and comes back.
async fn calls_go_on<const BUSES: usize>(how: Break) {
    let first = Bus::new(BusConfig::classic(BitRate::M1));
    let buses: [Bus; BUSES] = std::array::from_fn(|index| match index {
        0 => first.clone(),
        _ => first.beside(BusConfig::classic(BitRate::M1)),
    });
    let config = || NodeConfig {
        mailboxes: 3,
        rx_fifo_len: 31,
        cancel_at_bus_off: true,
        ..NodeConfig::default()
    };
    let attach = || buses.each_ref().map(|bus| bus.attach(config()));
    let (device, host) = (attach(), attach());
    let ran = Rc::default();
    let can = redundant(&device, &first);
    let _device = tokio::task::spawn_local(run_device(can, device.clone(), Rc::clone(&ran)));
    let (out, taken) = mpsc::channel(1);
    let (received_tx, received) = mpsc::channel(64);
    let can = redundant(&host, &first);
    let _buses = tokio::task::spawn_local(run_host_buses(can, host.clone(), taken, received_tx));
    let interface = RedundantInterface {
        out,
        received: received.into(),
    };
    let name = format!("redundant {BUSES} {how:?}");
    let config = CanBusConfig::new().first_counts([0; PRIORITY_LEVELS]);
    let bus = CanBus::attach(&name, interface, config).unwrap();
    let (cmd_tx, _host_loop) = start_host(&bus, node_id(1));
    connect(&cmd_tx, (0, 3)).await.result.unwrap();

    for n in 0..60u32 {
        let broken = n as usize / 2 % BUSES;
        let side = if n % 4 < 2 { &device } else { &host };
        let breaking = async {
            // a reply takes 6 ms
            tokio::time::sleep(Duration::from_micros(500 + u64::from(n) * 83)).await;
            match (n % 2, how) {
                (0, Break::Cut) => side[broken].set_connected(false),
                (0, Break::BusOff) => side[broken].force_bus_off(),
                _ => side[broken].set_connected(true),
            }
        };
        let payload = n.to_le_bytes();
        let call = request(&cmd_tx, &payload, Duration::from_millis(100));
        let (reply, ()) = tokio::join!(call, breaking);
        let reply = reply.unwrap_or_else(|e| panic!("call {n}: {e:?}"));
        assert_eq!((&reply[..4], reply.len()), (&payload[..], 300));
    }
    // each of them ran once, in order
    assert_eq!(*ran.borrow(), (0..60).collect::<Vec<_>>());
    // and each bus missed frames of the split replies
    let frames = |bus: &Bus| {
        let log = bus.log();
        let sent = log
            .iter()
            .filter(|e| matches!(e.event, Event::Frame { .. }));
        sent.count()
    };
    let counts = buses.each_ref().map(frames);
    assert!(counts.iter().all(|count| *count < 60 * 44), "{counts:?}");
}

#[tokio::test(start_paused = true)]
async fn calls_go_on_when_one_of_two_buses_is_cut() {
    let local = tokio::task::LocalSet::new();
    local.run_until(calls_go_on::<2>(Break::Cut)).await;
}

#[tokio::test(start_paused = true)]
async fn calls_go_on_when_one_of_two_buses_goes_off() {
    let local = tokio::task::LocalSet::new();
    local.run_until(calls_go_on::<2>(Break::BusOff)).await;
}

#[tokio::test(start_paused = true)]
async fn calls_go_on_when_one_of_three_buses_is_cut() {
    let local = tokio::task::LocalSet::new();
    local.run_until(calls_go_on::<3>(Break::Cut)).await;
}
