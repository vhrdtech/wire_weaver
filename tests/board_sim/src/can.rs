//! A board on a simulated CAN bus, on tokio's paused time.

use std::time::Duration;

use ww_can_sim::{Driver, Node};
use ww_device::can::{CanSink, CanSource};
use ww_device::transport::RxFramer;
use ww_device::{Clock, FramedRx, FramedTx, Instant};
use ww_link::can::{CanFraming, CanNodeId, CanSender};

/// tokio's paused time.
pub struct TokioClock(tokio::time::Instant);

impl TokioClock {
    /// A clock that starts now.
    pub fn start() -> Self {
        Self(tokio::time::Instant::now())
    }
}

impl Clock for TokioClock {
    fn now(&self) -> Instant {
        Instant::from_micros(self.0.elapsed().as_micros() as u64)
    }

    async fn wait_until(&self, at: Instant) {
        tokio::time::sleep_until(self.0 + Duration::from_micros(at.as_micros())).await
    }
}

/// The node id `id`.
///
/// # Panics
///
/// When a node can't have it.
pub fn node_id(id: u8) -> CanNodeId {
    CanNodeId::new(id).expect("a node id")
}

/// Messages of other nodes that are received at a time.
const SLOTS: usize = 3;

/// The sending half of a node.
pub type CanTx<'b> = FramedTx<'b, CanSink<Driver, CanFraming>>;
/// The receiving half of a node.
pub type CanRx<'b> = FramedRx<
    'b,
    CanSource<Driver, 64, SLOTS, CanFraming>,
    ww_tap::NoTap,
    RxFramer<'b, CanFraming, CanSender, SLOTS>,
>;

/// What the loop of a node receives into.
pub struct CanBuffers {
    frame: [u8; 8],
    assembly: Vec<u8>,
    len_max: usize,
}

impl CanBuffers {
    /// For messages of `len_max` bytes.
    pub fn new(len_max: usize) -> Self {
        Self {
            frame: [0; 8],
            assembly: vec![0; SLOTS * len_max + 8],
            len_max,
        }
    }

    /// What a loop on `node` sends and receives with.
    pub fn halves(&mut self, node: Node, id: CanNodeId) -> (CanTx<'_>, CanRx<'_>) {
        let sink = CanSink::new(Driver::new(node.clone()), id);
        let source = CanSource::new(Driver::new(node), id);
        let rx = FramedRx::with_slots(source, &mut self.assembly, self.len_max);
        (FramedTx::new(sink, &mut self.frame), rx)
    }
}
