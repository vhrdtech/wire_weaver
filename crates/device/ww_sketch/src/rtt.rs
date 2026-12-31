//! RTT as the medium of a sketch: a debug probe is the cable.

use rtt_target::{DownChannel, UpChannel};
use ww_device::Instant;
use ww_device::blocking::PacketSink;
use ww_device::rtt::{BlockingRttSink, BlockingRttSource, RttError, RttFraming};

use crate::port::{Home, PACKET_LEN_MAX, Port, here};

/// A [Port] over two RTT channels, which a debug probe reads and writes in the RAM of any chip.
///
/// Nothing of the board is used, so [App::delay_ms](crate::App::delay_ms) alone serves the clients.
pub struct RttPort {
    sink: BlockingRttSink<fn() -> Instant>,
    source: BlockingRttSource,
    now: fn() -> Instant,
    context: fn() -> usize,
}

impl RttPort {
    /// The port and its channels, for a firmware that uses RTT for nothing else. `now` is the board's clock.
    ///
    /// # Panics
    ///
    /// The second time.
    #[cfg(feature = "rtt-init")]
    pub fn init(now: fn() -> Instant) -> Self {
        let (up, down) = ww_device::rtt::init_channels();
        Self::new(up, down, now)
    }

    /// A port on channels made with `rtt_target::rtt_init!`, beside others such as a log's. `now` is the board's clock.
    ///
    /// Clients look for the names `ww_up` and `ww_down`. Give the up channel the mode `NoBlockTrim` and 1 KiB, the down
    /// channel 256 bytes.
    pub fn new(up: UpChannel, down: DownChannel, now: fn() -> Instant) -> Self {
        RttPort {
            sink: BlockingRttSink::new(up, now),
            source: BlockingRttSource::new(down),
            now,
            context: here,
        }
    }

    /// For a sketch that both cores of a chip use: `core` gives the number of the core it runs on, see
    /// [Port::context].
    pub fn on_cores(self, core: fn() -> usize) -> Self {
        RttPort {
            context: core,
            ..self
        }
    }
}

impl PacketSink for RttPort {
    type Error = RttError;
    type Framing = RttFraming;

    const WHOLE_MESSAGES: bool = true;

    fn write_packet(&mut self, packet: &[u8]) -> Result<(), RttError> {
        self.sink.write_packet(packet)
    }

    fn write_message(&mut self, kind: u8, message: &[u8]) -> Result<bool, RttError> {
        self.sink.write_message(kind, message)
    }
}

impl Port for RttPort {
    fn now(&mut self) -> Instant {
        (self.now)()
    }

    /// A probe comes and goes without a sign.
    fn is_connected(&mut self) -> bool {
        true
    }

    /// Nothing while earlier answers wait for the probe, so that the next ones find room and no poll waits. A probe
    /// that attaches empties the ring first.
    fn read_packet(&mut self, packet: &mut [u8; PACKET_LEN_MAX]) -> Option<usize> {
        if !self.sink.is_drained() {
            return None;
        }
        self.source.read_packet(packet)
    }

    fn context(&self) -> fn() -> usize {
        self.context
    }

    fn home() -> &'static Home<Self> {
        static HOME: Home<RttPort> = Home::new();
        &HOME
    }
}
