//! [Driver]: a simulated node as the CAN driver of a `ww_device` server or link, and [Crystal], its clock.

use std::convert::Infallible;
use std::task::Waker;
use std::time::Duration;

use ww_device::can::{BlockingCanTx, CanQueue, CanQueueState, CanRx, CanRxFrame, CanTx, TxStamp};
use ww_device::{Clock, Instant};

use crate::{Bus, ErrorState, Frame, Id, Node, SendError};

/// Parts of a rate in ppb.
const BILLION: i128 = 1_000_000_000;

/// A node's own µs clock: it runs faster or slower than the bus's time and started at another value. Its server's
/// [Clock], and with [Driver::with_crystal] what its controller stamps frames with.
#[derive(Clone)]
pub struct Crystal {
    bus: Bus,
    /// What it showed when the bus was made
    boot: Duration,
    ppb: i32,
}

impl Crystal {
    /// A clock that showed `boot` when `bus` was made and runs `ppb` faster than it.
    pub fn new(bus: &Bus, boot: Duration, ppb: i32) -> Self {
        Crystal {
            bus: bus.clone(),
            boot,
            ppb,
        }
    }

    /// What it shows at `at` since the bus was made.
    ///
    /// # Panics
    ///
    /// After some 500 000 years.
    pub fn at(&self, at: Duration) -> Instant {
        let passed = at.as_nanos() as i128 * (BILLION + i128::from(self.ppb)) / BILLION;
        let shown = self.boot.as_nanos() as i128 + passed;
        Instant::from_micros(u64::try_from(shown / 1000).expect("a short test"))
    }

    /// When it shows `at`, since the bus was made; zero for before that.
    fn when(&self, at: Instant) -> Duration {
        let passed = i128::from(at.as_micros()) * 1000 - self.boot.as_nanos() as i128;
        let rate = BILLION + i128::from(self.ppb);
        let passed = (passed.max(0) * BILLION + rate - 1) / rate;
        Duration::from_nanos(u64::try_from(passed).unwrap_or(u64::MAX / 2))
    }
}

impl Clock for Crystal {
    fn now(&self) -> Instant {
        self.at(self.bus.now())
    }

    async fn wait_until(&self, at: Instant) {
        let left = self.when(at).saturating_sub(self.bus.now());
        self.bus.sleep(left).await;
    }
}

/// A node of the simulated bus as a `ww_device` CAN driver: one for the sink, one for the source.
#[derive(Clone)]
pub struct Driver {
    pub(crate) node: Node,
    /// The node's lost frames counted so far
    lost: u64,
    /// Sends CAN FD frames, with a rate switch when `Some(true)`
    fd: Option<bool>,
    /// Stamps the frames, `None` for a controller without timestamps
    pub(crate) crystal: Option<Crystal>,
    /// Leaves the frames in the queue when it is asked to cancel them
    keeps_stale: bool,
}

impl Driver {
    /// Sends classic frames from `node`.
    pub fn new(node: Node) -> Self {
        Driver {
            node,
            lost: 0,
            fd: None,
            crystal: None,
            keeps_stale: false,
        }
    }

    /// Sends CAN FD frames from `node`, switching to the data bit rate when `rate_switch`.
    pub fn fd(node: Node, rate_switch: bool) -> Self {
        Driver {
            fd: Some(rate_switch),
            ..Driver::new(node)
        }
    }

    /// Stamps the frames it receives and those sent with a mark by `crystal`.
    pub fn with_crystal(self, crystal: Crystal) -> Self {
        Driver {
            crystal: Some(crystal),
            ..self
        }
    }

    /// A faulty [CanQueue]: [CanQueue::cancel_waiting] does nothing, so frames that wait on a dead bus go out once it
    /// works again. It shows what the cancelling is for.
    pub fn keeping_stale_frames(self) -> Self {
        Driver {
            keeps_stale: true,
            ..self
        }
    }

    fn try_queue(&self, id: u32, data: &[u8], mark: Option<u8>) -> Result<(), SendError> {
        let frame = self.frame(id, data);
        match mark {
            Some(mark) => self.node.try_send_marked(frame, mark),
            None => self.node.try_send(frame),
        }
    }

    pub(crate) fn frame(&self, id: u32, data: &[u8]) -> Frame {
        let id = Id::extended(id).expect("the link sends 29-bit identifiers");
        match self.fd {
            Some(rate_switch) => Frame::fd(id, data, rate_switch).expect("a DLC length"),
            None => Frame::classic(id, data).expect("at most 8 bytes"),
        }
    }

    fn tx_stamp(&self) -> Option<TxStamp> {
        let crystal = self.crystal.as_ref()?;
        let started = self.node.take_started()?;
        Some(TxStamp {
            mark: started.mark,
            started: crystal.at(started.at),
        })
    }
}

impl CanTx for Driver {
    type Error = SendError;

    /// Sends a frame with the 29-bit `id`.
    ///
    /// # Panics
    ///
    /// `id` is wider than 29 bits, or `data` is longer than the format allows or not a DLC length.
    async fn send(&mut self, id: u32, data: &[u8], mark: Option<u8>) -> Result<(), SendError> {
        let frame = self.frame(id, data);
        match mark {
            Some(mark) => self.node.send_marked(frame, mark).await,
            None => self.node.send(frame).await,
        }
    }

    fn stamps_tx(&self) -> bool {
        self.crystal.is_some()
    }

    fn take_tx_stamp(&mut self) -> Option<TxStamp> {
        self.tx_stamp()
    }
}

/// One of two redundant buses. Attach the node with
/// [NodeConfig::cancel_at_bus_off](crate::NodeConfig::cancel_at_bus_off), as [CanQueue] asks for.
impl CanQueue for Driver {
    /// # Panics
    ///
    /// As [CanTx::send] does.
    fn try_send(&mut self, id: u32, data: &[u8], mark: Option<u8>) -> Result<bool, SendError> {
        if self.node.error_state() == ErrorState::BusOff {
            return Ok(false);
        }
        match self.try_queue(id, data, mark) {
            Ok(()) => Ok(true),
            Err(SendError::Full) => Ok(false),
            Err(e) => Err(e),
        }
    }

    fn state(&mut self) -> CanQueueState {
        CanQueueState {
            waiting: self.node.waiting(),
            on_bus: self.node.error_state() != ErrorState::BusOff,
            is_error_passive: Some(self.node.error_state() != ErrorState::Active),
            times_off: self.node.bus_offs(),
            unsent_at_off: self.node.unsent_at_off(),
        }
    }

    fn cancel_waiting(&mut self) {
        if !self.keeps_stale {
            self.node.abort_pending();
        }
    }

    fn cancel_all_but(&mut self, newest: usize) -> bool {
        if !self.keeps_stale {
            self.node.abort_all_but(newest);
        }
        true
    }

    fn wake_on_change(&mut self, waker: &Waker) {
        self.node.wake_on_change(waker);
    }
}

/// For a blocking server. The simulated time stands still while it runs, so a full controller has no room later
/// either: give the node as many mailboxes as the server writes frames at once.
impl BlockingCanTx for Driver {
    type Error = SendError;

    /// Sends a frame with the 29-bit `id`, or fails with [SendError::Full].
    ///
    /// # Panics
    ///
    /// As [CanTx::send] does.
    fn send(&mut self, id: u32, data: &[u8], mark: Option<u8>) -> Result<(), SendError> {
        self.try_queue(id, data, mark)
    }

    fn stamps_tx(&self) -> bool {
        self.crystal.is_some()
    }

    fn take_tx_stamp(&mut self) -> Option<TxStamp> {
        self.tx_stamp()
    }
}

impl ww_device::blocking::LimitWait for Driver {
    /// Nothing to limit: a full controller fails the write at once.
    fn limit_wait(&mut self, _until: Option<ww_device::Instant>) {}

    fn now(&self) -> Option<ww_device::Instant> {
        None
    }
}

impl CanRx for Driver {
    type Error = Infallible;

    async fn receive(&mut self, buf: &mut [u8]) -> Result<CanRxFrame, Infallible> {
        let received = self.node.recv().await;
        let frame = received.frame;
        let data = frame.data();
        buf[..data.len()].copy_from_slice(data);
        Ok(CanRxFrame {
            id: frame.id().raw(),
            extended: frame.id().is_extended(),
            len: data.len(),
            stamp: self.crystal.as_ref().map(|c| c.at(received.started)),
        })
    }

    /// # Panics
    ///
    /// More than `u32::MAX` frames were lost since the last call.
    fn take_rx_overflows(&mut self) -> u32 {
        let lost = self.node.stats().rx_lost;
        let new = lost - self.lost;
        self.lost = lost;
        u32::try_from(new).expect("fewer than 2^32 frames lost between two calls")
    }
}
