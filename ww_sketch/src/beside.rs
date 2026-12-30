//! The server that runs beside a blocking loop.

use core::cell::Cell;

use critical_section::Mutex;
use ww_device::Instant;
use ww_device::blocking::Server;
use ww_registry::Frozen;

use crate::port::{Buffers, PACKET_LEN_MAX, Port, here};

/// Packets one poll takes at most, so that a busy host leaves time to the loop.
pub const PACKETS_MAX: usize = 8;

/// The server of the firmware's [Sketch](crate::Sketch).
static SKETCH: Beside = Beside::new();

/// Serve the sketch's clients once: take what they sent, answer, keep the link up.
///
/// Call it every few milliseconds, from any one or several contexts: a timer's interrupt at the lowest priority, the
/// loop, a delay function. It returns `false` when there was nothing to run: before [start](crate::Sketch::start), or
/// inside another poll.
pub fn poll() -> bool {
    SKETCH.poll()
}

/// The time of the last poll in µs, by the clock of the sketch's port.
pub(crate) fn time() -> u64 {
    critical_section::with(|cs| SKETCH.time.borrow(cs).get())
}

/// Whether the poll that runs now, if one does, is of `context`: then the caller is inside of it, or interrupted it,
/// and it goes on only after the caller returned.
pub(crate) fn is_inside_poll(context: usize) -> bool {
    critical_section::with(|cs| SKETCH.polled_in.borrow(cs).get()) == Some(context)
}

pub(crate) fn start(server: &'static mut dyn Polled) {
    SKETCH.put(server);
}

/// A place in a `static` for a running server, polled from any context.
///
/// It holds only a reference, so taking the server out and putting it back are two short critical sections; the server
/// itself runs with interrupts on.
pub struct Beside {
    server: Mutex<Cell<Option<&'static mut dyn Polled>>>,
    /// The [context](Polled::context) of the poll that runs.
    polled_in: Mutex<Cell<Option<usize>>>,
    /// When the last poll was, in µs.
    time: Mutex<Cell<u64>>,
}

/// What a [Beside] runs.
pub trait Polled: Send {
    /// Do what there is to do and return, with the time it is.
    fn poll(&mut self) -> Instant;

    /// What this runs in, see [Port::context].
    fn context(&self) -> usize {
        here()
    }
}

impl Beside {
    /// Without a server.
    pub const fn new() -> Self {
        Beside {
            server: Mutex::new(Cell::new(None)),
            polled_in: Mutex::new(Cell::new(None)),
            time: Mutex::new(Cell::new(0)),
        }
    }

    /// Give it the server, in place of the one it has.
    pub fn put(&self, server: &'static mut dyn Polled) {
        critical_section::with(|cs| {
            self.server.borrow(cs).set(Some(server));
            self.polled_in.borrow(cs).set(None);
        });
    }

    /// Run the server once; `false` when it isn't there, as another context is running it.
    pub fn poll(&self) -> bool {
        let server = critical_section::with(|cs| {
            let server = self.server.borrow(cs).take()?;
            self.polled_in.borrow(cs).set(Some(server.context()));
            Some(server)
        });
        let Some(server) = server else {
            return false;
        };
        let now = server.poll().as_micros();
        critical_section::with(|cs| self.time.borrow(cs).set(now));
        self.put(server);
        true
    }
}

impl Default for Beside {
    fn default() -> Self {
        Self::new()
    }
}

/// A sketch's API and its server on the port `P`.
pub(crate) struct Running<P: Port> {
    server: Server<'static, P>,
    context: fn() -> usize,
    api: Frozen,
    packet: [u8; PACKET_LEN_MAX],
}

impl<P: Port> Running<P> {
    pub fn new(port: P, api: Frozen, buffers: &'static mut Buffers) -> Self {
        let context = port.context();
        let server = Server::new(
            api.link_config(),
            port,
            &mut buffers.tx_frame,
            buffers.rx.assembly_buf(PACKET_LEN_MAX),
            &mut buffers.scratch,
            &mut buffers.events,
        );
        Running {
            server,
            context,
            api,
            packet: [0; PACKET_LEN_MAX],
        }
    }
}

impl<P: Port> Polled for Running<P> {
    fn context(&self) -> usize {
        (self.context)()
    }

    fn poll(&mut self) -> Instant {
        let now = self.server.sink_mut().now();
        let is_connected = self.server.sink_mut().is_connected();
        // a failed write takes the transport down too: up again, the next hello starts a session
        match (is_connected, self.server.is_transport_up()) {
            (true, false) => self.server.on_transport_up(now),
            (false, true) => _ = self.server.on_transport_down(),
            _ => {}
        }
        for _ in 0..PACKETS_MAX {
            let Some(len) = self.server.sink_mut().read_packet(&mut self.packet) else {
                break;
            };
            let packet = self.packet.get(..len).unwrap_or(&self.packet);
            _ = self.server.on_packet(now, packet, &mut self.api);
        }
        let now = self.server.sink_mut().now();
        let link = self.server.link();
        let here = link.is_up().then(|| link.connection());
        let mut out = self.server.sink(now);
        if self
            .api
            .send_replies(|caller| Some(caller) == here, &mut out)
        {
            // a failed write takes the transport down, which the next poll sees
            _ = out.sink.flush();
        }
        _ = self.server.poll(now);
        now
    }
}
