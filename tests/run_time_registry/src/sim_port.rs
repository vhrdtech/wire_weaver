//! A device's end of simulated USB, driven without waiting, and what runs beside the test: an interrupt, a loop.

use std::sync::mpsc;
use std::time::Duration;

use futures_util::FutureExt;
use wire_weaver_client::in_process::{Disconnected, UsbSink, UsbSource, usb_device};
use ww_device::{Instant, PacketSink as _, PacketSource as _, blocking};
use ww_link::UsbFraming;
use ww_sketch::{Home, PACKET_LEN_MAX, Port};

/// A USB device in this process, driven without waiting.
pub struct SimPort {
    sink: UsbSink,
    source: UsbSource,
    is_connected: bool,
    since: std::time::Instant,
}

impl SimPort {
    pub fn new(path: &str) -> Self {
        let (sink, source) = usb_device(path, PACKET_LEN_MAX);
        SimPort {
            sink,
            source,
            is_connected: false,
            since: std::time::Instant::now(),
        }
    }
}

impl blocking::PacketSink for SimPort {
    type Error = Disconnected;
    type Framing = UsbFraming;

    fn write_packet(&mut self, packet: &[u8]) -> Result<(), Disconnected> {
        let write = self.sink.write_packet(packet).now_or_never();
        write.expect("the simulated endpoint always takes a packet")
    }
}

impl Port for SimPort {
    fn now(&mut self) -> Instant {
        let elapsed = self.since.elapsed().as_micros();
        Instant::from_micros(elapsed.try_into().expect("a test is short"))
    }

    fn is_connected(&mut self) -> bool {
        self.is_connected |= self.source.wait_connected().now_or_never().is_some();
        self.is_connected
    }

    fn read_packet(&mut self, packet: &mut [u8; PACKET_LEN_MAX]) -> Option<usize> {
        match self.source.read_packet(packet).now_or_never()? {
            Ok((len, ())) => Some(len),
            Err(Disconnected) => {
                self.is_connected = false;
                None
            }
        }
    }

    fn home() -> &'static Home<Self> {
        static HOME: Home<SimPort> = Home::new();
        &HOME
    }
}

/// The interrupt of the board, or the firmware's loop: runs `poll` every millisecond until it is dropped.
pub struct Interrupt(Option<(mpsc::Sender<()>, std::thread::JoinHandle<()>)>);

impl Interrupt {
    pub fn start(mut poll: impl FnMut() + Send + 'static) -> Self {
        let (stop, stopped) = mpsc::channel();
        let tick = Duration::from_millis(1);
        let thread = std::thread::spawn(move || {
            while stopped.recv_timeout(tick) == Err(mpsc::RecvTimeoutError::Timeout) {
                poll();
            }
        });
        Interrupt(Some((stop, thread)))
    }
}

impl Drop for Interrupt {
    fn drop(&mut self) {
        if let Some((stop, thread)) = self.0.take() {
            drop(stop);
            if thread.join().is_err() && !std::thread::panicking() {
                panic!("the interrupt panicked");
            }
        }
    }
}
