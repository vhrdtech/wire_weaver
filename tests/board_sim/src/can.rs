//! A board on a simulated CAN bus, on tokio's paused time.

use std::marker::PhantomData;
use std::time::Duration;

use ww_can_sim::{Driver, Node};
use ww_device::can::{CanSink, CanSource};
use ww_device::transport::RxFramer;
use ww_device::{Clock, FramedRx, FramedTx, Instant};
use ww_link::can::{CanFdFraming, CanForm, CanFraming, CanNodeId, CanSender};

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
pub type CanTx<'b, F = CanFraming> = FramedTx<'b, CanSink<Driver, F>>;
/// The receiving half of a node.
pub type CanRx<'b, F = CanFraming> =
    FramedRx<'b, CanSource<Driver, 64, SLOTS, F>, ww_tap::NoTap, RxFramer<'b, F, CanSender, SLOTS>>;

/// What the loop of a node receives into.
pub struct CanBuffers<F = CanFraming> {
    frame: Vec<u8>,
    assembly: Vec<u8>,
    len_max: usize,
    form: PhantomData<F>,
}

impl CanBuffers {
    /// For messages of `len_max` bytes on classic CAN.
    pub fn new(len_max: usize) -> Self {
        Self::with_form(len_max)
    }
}

impl CanBuffers<CanFdFraming> {
    /// For messages of `len_max` bytes in packed CAN FD frames.
    pub fn fd(len_max: usize) -> Self {
        Self::with_form(len_max)
    }
}

impl<F: CanForm> CanBuffers<F> {
    fn with_form(len_max: usize) -> Self {
        Self {
            frame: vec![0; F::FRAME_LEN],
            assembly: vec![0; SLOTS * len_max + F::FRAME_LEN],
            len_max,
            form: PhantomData,
        }
    }

    fn driver(node: Node) -> Driver {
        if F::PACKED {
            Driver::fd(node, true)
        } else {
            Driver::new(node)
        }
    }

    /// What a loop on `node` sends and receives with.
    pub fn halves(&mut self, node: Node, id: CanNodeId) -> (CanTx<'_, F>, CanRx<'_, F>) {
        let sink = CanSink::new(Self::driver(node.clone()), id);
        let source = CanSource::new(Self::driver(node), id);
        let rx = FramedRx::with_slots(source, &mut self.assembly, self.len_max);
        (FramedTx::new(sink, &mut self.frame), rx)
    }
}
