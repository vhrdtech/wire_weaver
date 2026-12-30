//! A simulated device behind a simulated line, for clients of firmware (`client = "embedded"`, CLT-14): the generated
//! server on [ww_device::blocking::Server], the packets or bytes between the two, and a clock that moves only while
//! the client waits. Nothing runs in a thread and nothing takes real time.

use std::cell::{Cell, RefCell};
use std::collections::VecDeque;
use std::rc::Rc;
use std::time::Duration;

use wire_weaver::lifecycle::{GoingDown, Levels};
use wire_weaver::prelude::*;
use wire_weaver::shrink_wrap::{BufReader, Error as ShrinkWrapError};
use wire_weaver::ww_version::FullVersion;
use wire_weaver::{BlockingEventQueue, CallContext, WireWeaverApiBackend};
use ww_client_server::ww_si::Millis;
use ww_client_server::{Event, EventKind};
use ww_device::arming::{Arms, WithArms};
use ww_device::blocking::{LimitWait, PacketSink, Server};
use ww_device::client::blocking::{Clock, Duplex, Line, PacketSource};
use ww_device::lifecycle::{HoldTable, WithHolds};
use ww_device::timed::{NoTimed, TimedRequests};
use ww_device::uart::{
    BlockingRead, BlockingUartSink, BlockingUartSource, BlockingWrite, blocking_line,
};
use ww_device::{Instant, LinkConfig, LinkEvent, RxBuffer};
use ww_framer::uart::{Decoder, decoder_len_min};
use ww_link::uart::UART_HOST_FRAME_LEN_MAX;
use ww_link::{DisconnectReason, UsbFraming};

/// Bytes of the longest packet.
const FRAME_LEN: usize = 64;
/// Bytes of the longest message the device takes or sends.
const MESSAGE_LEN: usize = 512;
/// How long one turn of the client's loop takes.
const IDLE: Duration = Duration::from_micros(100);

/// What a [Wire] does with a packet or a piece of bytes on its way: it may change it, and drops it on `false`.
type Noise = Box<dyn FnMut(&mut Vec<u8>) -> bool>;

/// One direction of a line. Clones are the same one.
#[derive(Clone, Default)]
pub struct Wire(Rc<RefCell<WireState>>);

#[derive(Default)]
struct WireState {
    chunks: VecDeque<Vec<u8>>,
    noise: Option<Noise>,
    is_cut: bool,
}

/// The line is cut ([Wire::cut]).
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub struct LineCut;

impl Wire {
    /// Everything sent from now on goes through `noise`, which may change it, and drops it by returning `false`.
    pub fn set_noise(&self, noise: impl FnMut(&mut Vec<u8>) -> bool + 'static) {
        self.0.borrow_mut().noise = Some(Box::new(noise));
    }

    /// The driver at both ends fails from now on, or works again.
    pub fn cut(&self, is_cut: bool) {
        self.0.borrow_mut().is_cut = is_cut;
    }

    fn push(&self, chunk: &[u8]) -> Result<(), LineCut> {
        let mut wire = self.0.borrow_mut();
        if wire.is_cut {
            return Err(LineCut);
        }
        let mut chunk = chunk.to_vec();
        if wire.noise.as_mut().is_none_or(|noise| noise(&mut chunk)) {
            wire.chunks.push_back(chunk);
        }
        Ok(())
    }

    fn pop(&self) -> Result<Option<Vec<u8>>, LineCut> {
        let mut wire = self.0.borrow_mut();
        if wire.is_cut {
            return Err(LineCut);
        }
        Ok(wire.chunks.pop_front())
    }
}

/// What the line carries: [Packets] or the bytes of a [Uart].
pub trait Medium: Default {
    /// How the device sends.
    type Sink: PacketSink + LimitWait;
    /// The client's end.
    type Host: Line;

    /// The device's sender.
    fn sink(to_host: Wire) -> Self::Sink;
    /// The client's end.
    fn host(to_device: Wire, to_host: Wire) -> Self::Host;
    /// The packets the device received with `chunk`.
    fn receive(&mut self, chunk: Vec<u8>) -> Vec<Vec<u8>>;
}

/// Whole packets of up to 64 bytes, as over USB.
#[derive(Default)]
pub struct Packets;

/// One end of a line of packets, in one direction.
pub struct PacketEnd(Wire);

impl PacketSink for PacketEnd {
    type Error = LineCut;
    type Framing = UsbFraming;

    fn write_packet(&mut self, packet: &[u8]) -> Result<(), LineCut> {
        assert!(packet.len() <= FRAME_LEN, "a packet fits the endpoint");
        self.0.push(packet)
    }
}

impl LimitWait for PacketEnd {
    /// Nothing to limit: the wire takes any number of packets.
    fn limit_wait(&mut self, _until: Option<ww_device::Instant>) {}

    fn now(&self) -> Option<ww_device::Instant> {
        None
    }
}

impl PacketSource for PacketEnd {
    type Error = LineCut;

    fn read_packet(&mut self, buf: &mut [u8]) -> Result<Option<usize>, LineCut> {
        let Some(packet) = self.0.pop()? else {
            return Ok(None);
        };
        buf.get_mut(..packet.len())
            .expect("the client takes packets of the longest length")
            .copy_from_slice(&packet);
        Ok(Some(packet.len()))
    }
}

impl Medium for Packets {
    type Sink = PacketEnd;
    type Host = Duplex<PacketEnd, PacketEnd>;

    fn sink(to_host: Wire) -> PacketEnd {
        PacketEnd(to_host)
    }

    fn host(to_device: Wire, to_host: Wire) -> Self::Host {
        Duplex {
            sink: PacketEnd(to_device),
            source: PacketEnd(to_host),
        }
    }

    fn receive(&mut self, chunk: Vec<u8>) -> Vec<Vec<u8>> {
        vec![chunk]
    }
}

/// A serial line: bytes in pieces of any length.
pub struct Uart {
    decoder: Decoder<Vec<u8>>,
}

impl Default for Uart {
    fn default() -> Self {
        Self {
            decoder: Decoder::new(
                vec![0; decoder_len_min(UART_HOST_FRAME_LEN_MAX)],
                UART_HOST_FRAME_LEN_MAX,
            ),
        }
    }
}

/// One end of a serial line, in one direction.
pub struct ByteEnd {
    wire: Wire,
    /// Received and not read yet.
    rest: VecDeque<u8>,
}

impl ByteEnd {
    fn new(wire: Wire) -> Self {
        Self {
            wire,
            rest: VecDeque::new(),
        }
    }
}

impl BlockingWrite for ByteEnd {
    type Error = LineCut;

    fn write_all(&mut self, bytes: &[u8]) -> Result<(), LineCut> {
        self.wire.push(bytes)
    }
}

impl LimitWait for ByteEnd {
    /// Nothing to limit: the wire takes any number of bytes.
    fn limit_wait(&mut self, _until: Option<ww_device::Instant>) {}

    fn now(&self) -> Option<ww_device::Instant> {
        None
    }
}

impl BlockingRead for ByteEnd {
    type Error = LineCut;

    /// A few bytes at a time, as a receive FIFO gives them.
    fn read(&mut self, buf: &mut [u8]) -> Result<usize, LineCut> {
        while self.rest.is_empty() {
            match self.wire.pop()? {
                Some(chunk) => self.rest.extend(chunk),
                None => return Ok(0),
            }
        }
        let len = buf.len().min(5).min(self.rest.len());
        for (to, byte) in buf.iter_mut().zip(self.rest.drain(..len)) {
            *to = byte;
        }
        Ok(len)
    }
}

impl Medium for Uart {
    type Sink = BlockingUartSink<ByteEnd>;
    type Host = Duplex<BlockingUartSink<ByteEnd>, BlockingUartSource<ByteEnd>>;

    fn sink(to_host: Wire) -> Self::Sink {
        BlockingUartSink::new(ByteEnd::new(to_host))
    }

    fn host(to_device: Wire, to_host: Wire) -> Self::Host {
        blocking_line(ByteEnd::new(to_device), ByteEnd::new(to_host))
    }

    fn receive(&mut self, chunk: Vec<u8>) -> Vec<Vec<u8>> {
        let mut packets = vec![];
        for byte in chunk {
            if let Some(to) = self.decoder.staging_buf().first_mut() {
                *to = byte;
            }
            self.decoder.commit(1);
            while let Some(packet) = self.decoder.next_packet() {
                packets.push(packet.to_vec());
            }
        }
        packets
    }
}

/// What becomes of a request's answer.
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub enum Reply {
    /// It goes out at once.
    AtOnce,
    /// The request runs and its answer is lost.
    Never,
    /// It goes out after this long.
    After(Duration),
    /// The device says that the request waits this long, and answers after it.
    Queued(Duration),
}

/// An answer that waits for its time.
struct Held {
    at: Instant,
    event: Vec<u8>,
}

/// The device: the generated server `B` on the medium `M`, with holds when `Q` says so.
pub struct Device<M: Medium, B, Q = NoTimed> {
    now: Instant,
    server: Server<'static, M::Sink, (), Q>,
    medium: M,
    /// The generated server's state.
    pub backend: B,
    /// From the client.
    pub to_device: Wire,
    /// To the client.
    pub to_host: Wire,
    /// Every request that reached the server, as it was on the wire.
    pub requests: Vec<Vec<u8>>,
    /// What becomes of the next requests, in order; those after them are answered at once.
    pub replies: VecDeque<Reply>,
    held: Vec<Held>,
    /// Whether it has power.
    pub is_on: bool,
    /// What happened to the link.
    pub links: Vec<LinkEvent>,
}

impl<M: Medium, B: WireWeaverApiBackend<Medium = ()>, Q: TimedRequests> Device<M, B, Q> {
    /// Ends the link from the device's side.
    pub fn disconnect(&mut self, reason: DisconnectReason) {
        self.server.disconnect(self.now, reason);
    }

    fn run(&mut self, step: Duration) {
        self.now = self.now + step;
        let now = self.now;
        while let Ok(Some(chunk)) = self.to_device.pop() {
            if !self.is_on {
                continue;
            }
            for packet in self.medium.receive(chunk) {
                let mut backend = Intercept {
                    now,
                    backend: &mut self.backend,
                    requests: &mut self.requests,
                    replies: &mut self.replies,
                    held: &mut self.held,
                };
                self.links
                    .extend(self.server.on_packet(now, &packet, &mut backend));
            }
        }
        if !self.is_on {
            return;
        }
        let (due, held) = std::mem::take(&mut self.held)
            .into_iter()
            .partition(|held| held.at <= now);
        self.held = held;
        let due: Vec<Held> = due;
        for answer in due {
            if self.server.is_up() {
                self.server
                    .send(now, &answer.event)
                    .expect("an answer fits the device's frames");
            }
        }
        self.links.extend(self.server.poll(now));
        // the holds whose time is over; it does not flush what `poll` does
        self.links
            .extend(self.server.poll_timed(now, &mut self.backend));
    }
}

/// The clock of a server that waits: each look at it takes [IDLE].
fn tick(now: &Cell<Instant>) -> Instant {
    now.set(now.get() + IDLE);
    now.get()
}

impl<M: Medium, B: WireWeaverApiBackend<Medium = ()>> Device<M, B, WithHolds<NoTimed>> {
    /// The device is about to restart or lose power: it ends every hold and writes the safe values. Time passes
    /// while the levels' steps wait.
    pub fn go_down(&mut self, why: GoingDown) {
        let now = Cell::new(self.now);
        self.server
            .on_going_down(why, || tick(&now), &mut self.backend);
        self.now = now.get();
    }
}

impl<M: Medium, B: WireWeaverApiBackend<Medium = ()>, const PLACES: usize>
    Device<M, B, WithArms<NoTimed, PLACES>>
{
    /// The device is about to restart or lose power: it ends every arming and writes the safe values. Time passes
    /// while the levels' steps wait.
    pub fn go_down(&mut self, why: GoingDown) {
        let now = Cell::new(self.now);
        self.server
            .on_going_down(why, || tick(&now), &mut self.backend);
        self.now = now.get();
    }
}

/// The generated server, with its requests noted and its answers held.
struct Intercept<'a, B> {
    now: Instant,
    backend: &'a mut B,
    requests: &'a mut Vec<Vec<u8>>,
    replies: &'a mut VecDeque<Reply>,
    held: &'a mut Vec<Held>,
}

impl<B: WireWeaverApiBackend<Medium = ()>> WireWeaverApiBackend for Intercept<'_, B> {
    type Medium = ();

    fn process_bytes<'a>(
        &mut self,
        origin: &CallContext,
        out: &mut BlockingEventQueue<'_>,
        medium: (),
        data: &[u8],
        scratch: &'a mut [u8],
    ) -> Result<&'a [u8], ShrinkWrapError> {
        self.requests.push(data.to_vec());
        let event = self
            .backend
            .process_bytes(origin, out, medium, data, scratch)?
            .to_vec();
        let mut hold = |after| {
            self.held.push(Held {
                at: self.now + after,
                event: event.clone(),
            });
        };
        match self.replies.pop_front().unwrap_or(Reply::AtOnce) {
            Reply::AtOnce => {
                let reply = &mut scratch[..event.len()];
                reply.copy_from_slice(&event);
                Ok(reply)
            }
            Reply::Never => Ok(&[]),
            Reply::After(after) => {
                hold(after);
                Ok(&[])
            }
            Reply::Queued(wait) => {
                hold(wait);
                let millis = u32::try_from(wait.as_millis()).expect("a wait of a test is short");
                // the context gets the number only inside the generated server
                let seq = BufReader::new(data).read_uvlq32()?;
                let queued = Event {
                    seq: UVlq32(seq),
                    result: Ok(EventKind::Queued {
                        wait: Millis::new(UVlq32(millis)),
                    }),
                };
                queued.to_ww_bytes(scratch)
            }
        }
    }

    fn version(&self) -> FullVersion<'_> {
        self.backend.version()
    }

    fn levels(&mut self) -> Option<&mut dyn Levels> {
        self.backend.levels()
    }
}

/// The simulation: the client's [Clock], which runs the [Device] while the client waits. Clones are the same one.
pub struct Sim<M: Medium, B, Q = NoTimed>(Rc<RefCell<Device<M, B, Q>>>);

impl<M: Medium, B, Q> Clone for Sim<M, B, Q> {
    fn clone(&self) -> Self {
        Self(self.0.clone())
    }
}

impl<M: Medium, B: WireWeaverApiBackend<Medium = ()>> Sim<M, B> {
    /// A device with power that serves `backend`.
    pub fn new(config: LinkConfig<'static>, backend: B) -> Self {
        let (to_device, to_host) = (Wire::default(), Wire::default());
        let server = server::<M>(config, to_host.clone());
        Self::start(server, backend, to_device, to_host)
    }
}

impl<M: Medium, B: WireWeaverApiBackend<Medium = ()>> Sim<M, B, WithHolds<NoTimed>> {
    /// A device with power that serves `backend` and lets programs hold its levels with `holds`.
    pub fn with_lifecycle(
        config: LinkConfig<'static>,
        backend: B,
        holds: &'static dyn HoldTable,
    ) -> Self {
        let (to_device, to_host) = (Wire::default(), Wire::default());
        let server = server::<M>(config, to_host.clone()).with_lifecycle(holds);
        Self::start(server, backend, to_device, to_host)
    }
}

impl<M: Medium, B: WireWeaverApiBackend<Medium = ()>, const PLACES: usize>
    Sim<M, B, WithArms<NoTimed, PLACES>>
{
    /// A device with power that serves `backend` and lets programs arm its levels with `arms`.
    pub fn with_arming(
        config: LinkConfig<'static>,
        backend: B,
        arms: &'static Arms<PLACES>,
    ) -> Self {
        let (to_device, to_host) = (Wire::default(), Wire::default());
        let server = server::<M>(config, to_host.clone()).with_arming(arms);
        Self::start(server, backend, to_device, to_host)
    }
}

/// The server of a [Device] that sends on `to_host`.
fn server<M: Medium>(config: LinkConfig<'static>, to_host: Wire) -> Server<'static, M::Sink> {
    // the server borrows its buffers, and a test's process is short
    let rx: &'static mut RxBuffer<FRAME_LEN, MESSAGE_LEN> = Box::leak(Box::new(RxBuffer::new()));
    Server::new(
        config,
        M::sink(to_host),
        Box::leak(Box::new([0; FRAME_LEN])),
        rx.assembly_buf(FRAME_LEN),
        Box::leak(Box::new([0; MESSAGE_LEN])),
        Box::leak(Box::new([0; MESSAGE_LEN])),
    )
}

impl<M: Medium, B: WireWeaverApiBackend<Medium = ()>, Q: TimedRequests> Sim<M, B, Q> {
    fn start(
        mut server: Server<'static, M::Sink, (), Q>,
        backend: B,
        to_device: Wire,
        to_host: Wire,
    ) -> Self {
        let now = Instant::from_millis(10);
        server.on_transport_up(now);
        Self(Rc::new(RefCell::new(Device {
            now,
            server,
            medium: M::default(),
            backend,
            to_device,
            to_host,
            requests: vec![],
            replies: VecDeque::new(),
            held: vec![],
            is_on: true,
            links: vec![],
        })))
    }

    /// The client's end of the line.
    pub fn line(&self) -> M::Host {
        let device = self.0.borrow();
        M::host(device.to_device.clone(), device.to_host.clone())
    }

    /// The device, to look at it or to change what it does.
    pub fn device(&self) -> std::cell::RefMut<'_, Device<M, B, Q>> {
        self.0.borrow_mut()
    }

    /// Time passes while the client does something else.
    pub fn pass(&self, time: Duration) {
        let steps = time.as_micros() / IDLE.as_micros();
        for _ in 0..steps {
            self.device().run(IDLE);
        }
    }

    /// What the next requests' answers do, in order.
    pub fn set_replies(&self, replies: impl IntoIterator<Item = Reply>) {
        self.device().replies = replies.into_iter().collect();
    }
}

impl<M: Medium, B: WireWeaverApiBackend<Medium = ()>, Q: TimedRequests> Clock for Sim<M, B, Q> {
    fn now(&self) -> Instant {
        self.0.borrow().now
    }

    fn idle(&self) {
        self.device().run(IDLE);
    }
}
