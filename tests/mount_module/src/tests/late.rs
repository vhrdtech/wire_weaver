//! Links that deliver an old request behind newer ones (SRV-129): priorities, two CAN buses, UDP.

use std::cell::{Cell, RefCell};
use std::num::NonZeroU32;
use std::rc::Rc;
use std::sync::atomic::Ordering;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use tests_common::Fate;
use tokio::sync::mpsc;
use tokio::task::LocalSet;
use wire_weaver::prelude::*;
use wire_weaver::shrink_wrap::tail_bytes::TailBytesOwned;
use wire_weaver::ww_api::mount::LoadCount;
use wire_weaver_client::can::{CanBus, CanBusConfig, CanFrame, CanInterface};
use wire_weaver_client::internal::Command;
use wire_weaver_client::{Commander, Error};
use ww_can_sim::{BitRate, Bus, BusConfig, Crystal, Driver, Frame, Id, Node, NodeConfig};
use ww_client_server::{ErrorKindOwned, PathKindOwned, RequestKindOwned, RequestOwned};
use ww_device::can::mutex::NoopRawMutex;
use ww_device::can::redundant::{CopyWindow, RedundantCan};
use ww_device::can::{CanSink, CanSource};
use ww_device::transport::RxFramer;
use ww_device::ww_link::CanFraming;
use ww_device::ww_link::can::{CanId, CanNodeId, CanSender};
use ww_device::{FramedRx, FramedTx, LinkConfig, Server};

use super::reload::{LEVEL, cell, load, supply, tag_of};
use super::{API, HUB, clients, connect, kind_of, no_cache, path, raw};
use crate::tv::{Control, MSG, Served, api_impl, start_udp, tv};

const BUSES: usize = 2;
const BIT_RATE: NonZeroU32 = NonZeroU32::new(1_000_000).unwrap();
type Can = RedundantCan<NoopRawMutex, Driver, Crystal, BUSES>;

/// A request at the slot's property, with a priority.
async fn send(
    cmd: &Commander,
    priority: Priority,
    kind: RequestKindOwned,
) -> Result<Vec<u8>, Error> {
    let bytes = RequestOwned {
        seq: UVlq32Backfill(0),
        priority: priority.to_wire(),
        context: None,
        path_kind: PathKindOwned::Absolute {
            path: path(&[HUB, API, LEVEL]),
        },
        kind,
    }
    .to_ww_bytes_owned()
    .unwrap();
    let (tx, rx) = tokio::sync::oneshot::channel();
    cmd.send(Command::SendMessage {
        bytes,
        done_tx: Some((tx.into(), Duration::from_secs(2))),
        trace: None,
    })
    .await?;
    rx.await.expect("event loop answers")
}

/// A write of 500 with more bytes behind it, so that it takes `len` bytes: a module that got it would set its `u16`.
fn long_write(len: usize) -> RequestKindOwned {
    let mut data = 500u16.to_ww_bytes_owned().unwrap();
    data.extend(MARK.iter().cycle().take(len - data.len()));
    RequestKindOwned::Write {
        data: TailBytesOwned(data),
    }
}

const MARK: [u8; 6] = *b"stale!";

/// What the test does to the frames of one priority on their way to the device.
#[derive(Default)]
struct Delay {
    priority: Cell<Option<Priority>>,
    /// Frames of that priority that still pass, on both buses.
    pass: Cell<usize>,
    held: RefCell<Vec<CanFrame>>,
}

/// The host's CAN interface: its two controllers, each frame on both buses unless [Delay] holds it.
struct Port {
    out: mpsc::UnboundedSender<CanFrame>,
    received: tokio::sync::Mutex<mpsc::UnboundedReceiver<CanFrame>>,
}

impl CanInterface for Port {
    async fn send(&self, frame: &CanFrame) -> std::io::Result<()> {
        self.out.send(*frame).map_err(std::io::Error::other)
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

fn controller(bus: &Bus) -> Node {
    bus.attach(NodeConfig {
        mailboxes: 3,
        rx_fifo_len: 31,
        cancel_at_bus_off: true,
        ..NodeConfig::default()
    })
}

/// A device with a slot on two CAN buses, and a client on them.
struct TwoBuses {
    first: Bus,
    host: [Node; BUSES],
    delay: Rc<Delay>,
    control: Arc<Mutex<Control>>,
    client: clients::tv::Client,
    _bus: CanBus,
}

impl TwoBuses {
    async fn new(name: &str) -> Self {
        let first = Bus::new(BusConfig::classic(BitRate::M1));
        let second = first.beside(BusConfig::classic(BitRate::M1));
        let nodes = [&first, &second].map(controller);
        let host = [&first, &second].map(controller);
        let own = CanNodeId::new(16).expect("a node id");
        let control = Arc::new(Mutex::new(Control::default()));
        tokio::task::spawn_local(serve(
            nodes,
            first.clone(),
            own,
            Served(tv(control.clone())),
        ));

        let delay = Rc::new(Delay::default());
        let (out, mut taken) = mpsc::unbounded_channel::<CanFrame>();
        let (arrived, received) = mpsc::unbounded_channel();
        let (to_buses, delayed) = (host.clone(), delay.clone());
        tokio::task::spawn_local(async move {
            while let Some(frame) = taken.recv().await {
                let priority = CanId::from_raw(frame.id).map(|id| id.priority);
                let passes = delayed.pass.get();
                if priority.is_none() || priority != delayed.priority.get() {
                    put(&to_buses, &frame).await;
                } else if passes > 0 {
                    delayed.pass.set(passes - 1);
                    put(&to_buses, &frame).await;
                } else {
                    delayed.held.borrow_mut().push(frame);
                }
            }
        });
        // both buses carry what the device says: the host listens to one
        let listener = host[0].clone();
        tokio::task::spawn_local(async move {
            use ww_device::can::CanRx as _;
            let mut driver = Driver::new(listener);
            let mut buf = [0; 8];
            loop {
                let Ok(frame) = driver.receive(&mut buf).await;
                let frame = CanFrame::new(frame.id, frame.extended, &buf[..frame.len]);
                if arrived.send(frame.expect("a classic frame")).is_err() {
                    return;
                }
            }
        });
        let port = Port {
            out,
            received: tokio::sync::Mutex::new(received),
        };
        let bus = CanBus::attach(name, port, CanBusConfig::new()).expect("a new bus name");
        let client = clients::tv::Client::config(|c| c.can(name, own).resolver(no_cache()))
            .connect()
            .await
            .expect("connect");
        TwoBuses {
            first,
            host,
            delay,
            control,
            client,
            _bus: bus,
        }
    }

    /// From now on frames of `priority` are held back, all but the next `pass`.
    fn hold(&self, priority: Priority, pass: usize) {
        self.delay.pass.set(pass);
        self.delay.priority.set(Some(priority));
    }

    /// Until `frames` are held back.
    async fn wait_held(&self, frames: usize) {
        while self.delay.held.borrow().len() < frames {
            tokio::time::sleep(Duration::from_micros(100)).await;
        }
        // what passed reaches the device
        self.first.sleep(Duration::from_millis(2)).await;
    }

    /// Puts the frames held back on `buses`.
    async fn release(&self, buses: &[Node]) {
        self.delay.priority.set(None);
        for frame in self.delay.held.take() {
            put(buses, &frame).await;
        }
    }
}

async fn put(buses: &[Node], frame: &CanFrame) {
    let id = Id::extended(frame.id).expect("29 bits");
    let frame = Frame::classic(id, frame.data()).expect("8 bytes at most");
    for bus in buses {
        while bus.try_send(frame).is_err() {
            tokio::time::sleep(Duration::from_micros(50)).await;
        }
    }
}

/// Serves the TV on both buses, as a firmware does, and gives it a turn each millisecond.
async fn serve(nodes: [Node; BUSES], time: Bus, own: CanNodeId, mut tv: Served) {
    let clock = Crystal::new(&time, Duration::ZERO, 0);
    let drivers = nodes.each_ref().map(|node| Driver::new(node.clone()));
    let can = Can::new(drivers, clock.clone(), CopyWindow::classic(BIT_RATE));
    let (mut frame, mut assembly) = ([0; 8], [0; 3 * MSG + 8]);
    let (mut scratch, mut event_scratch) = ([0; MSG], [0; MSG]);
    let config = LinkConfig::new(
        mounts_api::TV_FULL_GID,
        mounts_api::TV_WIRE_VERSION,
        api_impl::api_hash(),
        api_impl::image_facts(),
        ww_client_server::COMPACT_VERSION,
    );
    let (tx, rx) = can.split::<_, 32, 8>(nodes.map(Driver::new));
    let source = CanSource::<_, 64, 3, CanFraming>::new(rx, own);
    let rx = FramedRx::<_, _, RxFramer<'_, CanFraming, CanSender, 3>>::with_slots(
        source,
        &mut assembly,
        MSG,
    );
    let tx = FramedTx::new(CanSink::<_, CanFraming>::new(tx, own), &mut frame);
    let mut server = Server::new(config, tx, rx, clock, &mut scratch, &mut event_scratch);
    loop {
        tokio::select! {
            ready = server.wait() => {
                server.handle(ready, &mut tv).await;
            }
            _ = tokio::time::sleep(Duration::from_millis(1)) => tv.turn(&mut server.sink()).await,
        }
    }
}

fn is_changed(answer: Result<Vec<u8>, Error>) -> bool {
    matches!(kind_of(answer), Some(ErrorKindOwned::MountChanged))
}

/// The device has half of a long write of a low priority when the module is replaced, and an urgent request overtakes
/// the rest of it.
#[tokio::test(start_paused = true)]
async fn an_urgent_request_passes_a_split_old_one() {
    LocalSet::new()
        .run_until(async {
            let buses = TwoBuses::new("mount_split").await;
            let (old, _) = supply("limit", cell(1));
            let write = long_write(120).in_mount(tag_of(&old));
            load(&buses.control, old).await;
            buses.hold(Priority::LOWEST, 5);
            let cmd = buses.client.cmd.clone();
            let late =
                tokio::task::spawn_local(async move { send(&cmd, Priority::LOWEST, write).await });
            buses.wait_held(5).await;

            let power = cell(2);
            let (module, requests) = supply("power", power);
            let read = RequestKindOwned::Read.in_mount(tag_of(&module));
            load(&buses.control, module).await;
            let answer = send(&buses.client.cmd, Priority::URGENT, read).await;
            assert!(answer.is_ok(), "{answer:?}");
            assert_eq!(requests.load(Ordering::SeqCst), 1);

            assert!(!late.is_finished());
            buses.release(&buses.host).await;
            assert!(is_changed(late.await.unwrap()));
            assert_eq!((requests.load(Ordering::SeqCst), power.get()), (1, 2));
            assert_eq!(buses.control.lock().unwrap().counters.stale, 1);
        })
        .await;
}

/// The first bus misses an urgent write. The second one, behind, brings it after a newer request of a low priority came
/// over both.
#[tokio::test(start_paused = true)]
async fn the_other_bus_brings_an_old_request_late() {
    LocalSet::new()
        .run_until(async {
            let buses = TwoBuses::new("mount_two_buses").await;
            let (old, _) = supply("limit", cell(1));
            let write = super::reload::write(500).in_mount(tag_of(&old));
            load(&buses.control, old).await;
            buses.hold(Priority::URGENT, 0);
            let cmd = buses.client.cmd.clone();
            let late =
                tokio::task::spawn_local(async move { send(&cmd, Priority::URGENT, write).await });
            buses.wait_held(1).await;

            let power = cell(2);
            let (module, requests) = supply("power", power);
            let read = RequestKindOwned::Read.in_mount(tag_of(&module));
            load(&buses.control, module).await;
            let answer = send(&buses.client.cmd, Priority::LOWEST, read).await;
            assert!(answer.is_ok(), "{answer:?}");
            assert_eq!(requests.load(Ordering::SeqCst), 1);

            assert!(!late.is_finished());
            buses.release(&buses.host[1..]).await;
            assert!(is_changed(late.await.unwrap()));
            assert_eq!((requests.load(Ordering::SeqCst), power.get()), (1, 2));
            assert_eq!(buses.control.lock().unwrap().counters.stale, 1);
        })
        .await;
}

/// The first bus misses an urgent commit. The second one brings it once the same API was loaded again and something was
/// written there.
#[tokio::test(start_paused = true)]
async fn the_other_bus_brings_an_old_commit_late() {
    LocalSet::new()
        .run_until(async {
            let buses = TwoBuses::new("mount_late_commit").await;
            let (old, _) = supply("limit", cell(1));
            let api = tag_of(&old);
            load(&buses.control, old).await;
            let staged = super::reload::write(5).in_mount(api);
            let answer = send(&buses.client.cmd, Priority::NORMAL, staged).await;
            assert!(answer.is_ok(), "{answer:?}");
            buses.hold(Priority::URGENT, 0);
            let cmd = buses.client.cmd.clone();
            let commit = RequestKindOwned::Commit.in_load(LoadCount(1)).in_mount(api);
            let late =
                tokio::task::spawn_local(async move { send(&cmd, Priority::URGENT, commit).await });
            buses.wait_held(1).await;

            let (module, requests) = supply("limit", cell(1));
            load(&buses.control, module).await;
            let write = super::reload::write(6).in_mount(api);
            let answer = send(&buses.client.cmd, Priority::LOWEST, write).await;
            assert!(answer.is_ok(), "{answer:?}");

            assert!(!late.is_finished());
            buses.release(&buses.host[1..]).await;
            assert!(is_changed(late.await.unwrap()));
            assert_eq!(requests.load(Ordering::SeqCst), 1);
            assert_eq!(buses.control.lock().unwrap().counters.stale, 1);
        })
        .await;
}

/// The frame counter of UDP has 4 bits: a datagram held back behind 12 later ones counts as new (TR-33), so the link
/// delivers the old write.
#[tokio::test(start_paused = true)]
async fn udp_brings_an_old_request_behind_twelve() {
    LocalSet::new()
        .run_until(async {
            let is_old = |datagram: &[u8]| datagram.windows(MARK.len()).any(|part| part == MARK);
            let held = Arc::new(tokio::sync::Notify::new());
            let holds = held.clone();
            let impair = Box::new(move |datagram: &[u8]| match is_old(datagram) {
                true => {
                    holds.notify_one();
                    Fate::Delay(12)
                }
                false => Fate::Deliver,
            });
            let control = Arc::new(Mutex::new(Control::default()));
            let device = start_udp("mount_module/late_datagram", control.clone(), impair);
            let tv = connect(&device).await;
            let (old, _) = supply("limit", cell(1));
            let write = long_write(20).in_mount(tag_of(&old));
            load(&control, old).await;
            let cmd = tv.cmd.clone();
            let late =
                tokio::task::spawn_local(async move { raw(&cmd, &[HUB, API, LEVEL], write).await });
            held.notified().await;

            let power = cell(2);
            let (module, requests) = supply("power", power);
            let api = tag_of(&module);
            load(&control, module).await;
            let mut reads = 0;
            while control.lock().unwrap().counters.stale == 0 {
                assert!(reads < 12, "it comes behind 12 datagrams");
                let read = RequestKindOwned::Read.in_mount(api);
                let answer = raw(&tv.cmd, &[HUB, API, LEVEL], read).await;
                assert!(answer.is_ok(), "{answer:?}");
                reads += 1;
            }
            assert!(reads > 1, "newer requests ran before it");
            assert!(is_changed(late.await.unwrap()));
            assert_eq!((requests.load(Ordering::SeqCst), power.get()), (reads, 2));
        })
        .await;
}
