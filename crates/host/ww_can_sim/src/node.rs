//! A node's end of the bus.

use std::sync::Arc;
use std::task::Waker;
use std::time::Duration;

use thiserror::Error;
use tokio::sync::Notify;

use crate::bus::{Bus, Shared};
use crate::controller::Controller;
use crate::frame::{Filter, Frame};

/// Names a node of one bus, in [Fault](crate::Fault) and [LogEntry](crate::LogEntry). Keys are never reused.
#[derive(Copy, Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct NodeKey(pub(crate) u32);

/// Which of a node's waiting frames goes out first.
#[derive(Copy, Clone, Debug, Default, PartialEq, Eq)]
pub enum TxOrder {
    /// The one queued first (bxCAN with TXFP set, a TX FIFO of M_CAN).
    #[default]
    Request,
    /// The one with the lowest identifier, and of equal ones the one in the lowest mailbox (bxCAN's default, a TX
    /// queue of M_CAN). A new frame takes the first free mailbox, so frames with equal identifiers can overtake
    /// each other.
    Priority,
}

/// What happens to a frame that finds the RX FIFO full.
#[derive(Copy, Clone, Debug, Default, PartialEq, Eq)]
pub enum FifoFull {
    /// It is lost (M_CAN in blocking mode, bxCAN with RFLM set).
    #[default]
    DropNew,
    /// It replaces the newest one in the FIFO (bxCAN's default).
    ReplaceNewest,
    /// It replaces the oldest one in the FIFO (M_CAN in overwrite mode).
    ReplaceOldest,
}

/// How a node comes back from bus-off.
#[derive(Copy, Clone, Debug, Default, PartialEq, Eq)]
pub enum Recovery {
    /// By itself, after 128 sequences of 11 recessive bits.
    #[default]
    Automatic,
    /// After the same wait, once the firmware asks for it with [Node::recover].
    Manual,
}

/// A node's controller.
#[derive(Clone, Debug)]
pub struct NodeConfig {
    /// How many frames can wait to be sent.
    pub mailboxes: usize,
    /// One more TX buffer beside them, for a stop: the dedicated TX buffer of an M_CAN beside its TX FIFO, see
    /// [Node::try_send_stop].
    pub stop_buffer: bool,
    /// Which of them goes first.
    pub tx_order: TxOrder,
    /// How many received frames wait for the firmware.
    pub rx_fifo_len: usize,
    /// What happens to the next one.
    pub fifo_full: FifoFull,
    /// Frames that pass none of these don't reach the FIFO. Without filters all frames do.
    pub filters: Vec<Filter>,
    /// The way back from bus-off.
    pub recovery: Recovery,
    /// The firmware's bus-off interrupt drops the frames that wait. Without it they stay, as in a real controller, and
    /// go out once the node is back.
    pub cancel_at_bus_off: bool,
    /// Where the node is on the cable, as the time a signal takes to it from one end (about 5 ns a metre). It only
    /// moves [Received::started]: the arbitration and the bits don't see it.
    pub cable: Duration,
}

impl Default for NodeConfig {
    /// Three TX mailboxes and an RX FIFO of three, as bxCAN has, with frames sent in the order of the requests.
    fn default() -> Self {
        Self {
            mailboxes: 3,
            stop_buffer: false,
            tx_order: TxOrder::default(),
            rx_fifo_len: 3,
            fifo_full: FifoFull::default(),
            filters: Vec::new(),
            recovery: Recovery::default(),
            cancel_at_bus_off: false,
            cable: Duration::ZERO,
        }
    }
}

/// How much a node still takes part in the bus, from its error counters.
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub enum ErrorState {
    /// It destroys frames it sees an error in.
    Active,
    /// It saw many errors. It still sends and receives but can't destroy a frame any more.
    Passive,
    /// It is off the bus.
    BusOff,
}

/// A frame from the bus.
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub struct Received {
    /// The frame.
    pub frame: Frame,
    /// The sender was error passive (the ESI bit; a classic frame doesn't carry it).
    pub sender_passive: bool,
    /// When its end of frame ended, since the bus was made.
    pub at: Duration,
    /// When its start of frame reached this node: what a controller stamps received frames with.
    pub started: Duration,
}

/// When a marked frame went out, see [Node::send_marked].
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub struct Started {
    /// The frame's mark.
    pub mark: u8,
    /// When the start of frame of the attempt that got through left this node, since the bus was made.
    pub at: Duration,
}

/// A frame of [Node::take_back].
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub struct TakenBack {
    /// The mailbox it was in, for [Node::outcome].
    pub place: usize,
    /// The frame.
    pub frame: Frame,
    /// Its mark, see [Node::send_marked].
    pub mark: Option<u8>,
}

/// What became of a frame that left its mailbox, see [Node::outcome].
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub enum Outcome {
    /// It was sent and acknowledged, also when it was cancelled on the wire (M_CAN: `TXBTO` and `TXBCF`).
    Sent,
    /// It was cancelled before it started, or its last attempt failed (M_CAN: `TXBCF` alone).
    NotSent,
}

/// What a node's controller counted.
#[derive(Copy, Clone, Debug, Default, PartialEq, Eq)]
pub struct Stats {
    /// Frames sent and acknowledged.
    pub sent: u64,
    /// Frames put into the RX FIFO.
    pub received: u64,
    /// Frames lost to a full RX FIFO.
    pub rx_lost: u64,
    /// Transmissions that failed.
    pub tx_errors: u64,
    /// Frames that failed while being received.
    pub rx_errors: u64,
    /// Times another node's frame went first.
    pub arbitration_lost: u64,
}

/// Why a frame isn't queued.
#[derive(Copy, Clone, Debug, PartialEq, Eq, Error)]
pub enum SendError {
    /// All TX mailboxes are taken.
    #[error("all TX mailboxes are taken")]
    Full,
    /// A CAN FD frame on a classic bus.
    #[error("a CAN FD frame can't be sent on a classic bus")]
    ClassicBus,
}

/// A node on a [Bus](crate::Bus). Clones are handles to the same controller, so one task can send while another
/// receives. Dropping the last one takes the node off the bus, as if it lost its power: a frame it is sending breaks
/// off.
#[derive(Clone)]
pub struct Node {
    attached: Arc<Attached>,
}

struct Attached {
    shared: Arc<Shared>,
    key: NodeKey,
    changed: Arc<Notify>,
}

impl Drop for Attached {
    fn drop(&mut self) {
        self.shared.detach(self.key);
    }
}

impl Node {
    pub(crate) fn new(shared: Arc<Shared>, key: NodeKey, changed: Arc<Notify>) -> Self {
        Self {
            attached: Arc::new(Attached {
                shared,
                key,
                changed,
            }),
        }
    }

    /// The node's name in faults and in the log.
    pub fn key(&self) -> NodeKey {
        self.attached.key
    }

    /// Queues `frame` for sending, waiting for a free TX mailbox. Cancel-safe: a frame is queued or it is not.
    ///
    /// # Errors
    ///
    /// [SendError::ClassicBus] for a CAN FD frame on a classic bus.
    pub async fn send(&self, frame: Frame) -> Result<(), SendError> {
        self.queue(frame, None).await
    }

    /// [Self::send], and the controller notes when the frame starts under `mark`, for [Self::take_started]: the TX
    /// event of an M_CAN. Cancel-safe.
    ///
    /// # Errors
    ///
    /// [SendError::ClassicBus] for a CAN FD frame on a classic bus.
    pub async fn send_marked(&self, frame: Frame, mark: u8) -> Result<(), SendError> {
        self.queue(frame, Some(mark)).await
    }

    async fn queue(&self, frame: Frame, mark: Option<u8>) -> Result<(), SendError> {
        self.wait(|node| match node.try_queue(frame, mark) {
            Err(SendError::Full) => None,
            result => Some(result.map(drop)),
        })
        .await
    }

    /// The oldest marked frame that went out and wasn't taken yet.
    pub fn take_started(&self) -> Option<Started> {
        self.with(Controller::take_started)
    }

    /// Queues `frame` for sending if a TX mailbox is free.
    ///
    /// # Errors
    ///
    /// [SendError::Full] when none is, [SendError::ClassicBus] for a CAN FD frame on a classic bus.
    pub fn try_send(&self, frame: Frame) -> Result<(), SendError> {
        self.try_queue(frame, None).map(drop)
    }

    /// [Self::try_send], and the controller notes when the frame starts under `mark`, as [Self::send_marked] does.
    ///
    /// # Errors
    ///
    /// [SendError::Full] when none is, [SendError::ClassicBus] for a CAN FD frame on a classic bus.
    pub fn try_send_marked(&self, frame: Frame, mark: u8) -> Result<(), SendError> {
        self.try_queue(frame, Some(mark)).map(drop)
    }

    fn try_queue(&self, frame: Frame, mark: Option<u8>) -> Result<usize, SendError> {
        let key = self.attached.key;
        if self.with(|controller| controller.is_full()) {
            // nothing changes, so nobody is woken: a caller that polls would wake itself for ever
            return Err(SendError::Full);
        }
        self.attached.shared.change(|medium, now| {
            if frame.is_fd() && medium.config.data_rate.is_none() {
                return Err(SendError::ClassicBus);
            }
            medium
                .node(key)
                .queue(frame, mark, now)
                .ok_or(SendError::Full)
        })
    }

    /// Whether a TX mailbox is free.
    #[cfg(feature = "ww_device")]
    pub(crate) fn has_room(&self) -> bool {
        !self.with(|controller| controller.is_full())
    }

    /// The mailbox that the next frame takes, `None` without a free one.
    #[cfg(feature = "ww_device")]
    pub(crate) fn next_mailbox(&self) -> Option<usize> {
        self.with(|controller| controller.free())
    }

    /// [Self::try_send] or [Self::try_send_marked], and the controller keeps what becomes of the frame. Returns its
    /// mailbox, which stays taken until [Self::outcome] told that.
    ///
    /// # Errors
    ///
    /// As [Self::try_send].
    pub fn try_send_watched(&self, frame: Frame, mark: Option<u8>) -> Result<usize, SendError> {
        let place = self.try_queue(frame, mark)?;
        // nothing goes on the wire before this task waits
        self.with(|controller| controller.watch(place));
        Ok(place)
    }

    /// Puts `frame` into the buffer for the stop ([NodeConfig::stop_buffer]), whose frame competes with the first one in
    /// the mailboxes: the lower identifier goes first. The controller keeps what becomes of the frame. Returns the place
    /// for [Self::outcome].
    ///
    /// # Errors
    ///
    /// As [Self::try_send]; [SendError::Full] also on a node without that buffer.
    ///
    /// # Panics
    ///
    /// More than one frame is pending in the mailboxes. On an STM32H72x and H73x such a use may swap them (ES0491,
    /// 2.22.2). For the same reason, [Self::try_send] panics when another one is pending beside a stop.
    pub fn try_send_stop(&self, frame: Frame, mark: Option<u8>) -> Result<usize, SendError> {
        let key = self.attached.key;
        if self.with(|controller| controller.free_stop_buffer().is_none()) {
            // nothing changes, as in `try_queue`
            return Err(SendError::Full);
        }
        self.attached.shared.change(|medium, now| {
            if frame.is_fd() && medium.config.data_rate.is_none() {
                return Err(SendError::ClassicBus);
            }
            let node = medium.node(key);
            node.queue_stop(frame, mark, now).ok_or(SendError::Full)
        })
    }

    /// Whether a frame is in the buffer for the stop.
    pub fn has_stop(&self) -> bool {
        self.with(|controller| controller.has_stop())
    }

    /// Cancels the frame in the buffer for the stop. One on the wire ends its attempt and is not repeated.
    pub fn cancel_stop(&self) {
        let key = self.attached.key;
        self.attached
            .shared
            .change(|medium, _| medium.node(key).cancel_stop());
    }

    /// Cancels the queued frames and returns them, in the order they were queued. A stop in its buffer stays. One on the wire right now is among
    /// them: it ends its attempt and is not repeated, and until then the other mailboxes are no room, as in a TX FIFO of
    /// M_CAN ([TxOrder::Request]). Those that were cancelled before are left out.
    ///
    /// Each mailbox stays taken until [Self::outcome] told what became of its frame.
    pub fn take_back(&self) -> Vec<TakenBack> {
        let key = self.attached.key;
        self.attached
            .shared
            .change(|medium, _| medium.node(key).take_back())
    }

    /// Takes the controller through its configuration mode, as firmware does for a new node id or bit rate. It forgets
    /// the queued frames, the outcomes nobody read ([Self::outcome]), and the frames and stamps that were received. A
    /// frame it is sending breaks off, and other nodes have it already when only its last bits were missing. The error
    /// counters stay.
    pub fn reset(&self) {
        let key = self.attached.key;
        self.attached
            .shared
            .change(|medium, now| medium.reset(key, now));
    }

    /// What became of the frame that was in the mailbox `place`, for one that was taken back or sent with
    /// [Self::try_send_watched]. `None` while it waits or is on the wire, and once it was told.
    pub fn outcome(&self, place: usize) -> Option<Outcome> {
        self.with(|controller| controller.take_outcome(place))
    }

    /// Sets how long the node's firmware takes to run an interrupt, see [Self::interrupt]. Zero at first.
    pub fn set_interrupt_delay(&self, delay: Duration) {
        self.with(|controller| controller.interrupt_delay = delay);
    }

    /// Waits as long as an interrupt that is due now takes to run: what an interrupt handler of a simulated firmware
    /// starts with.
    pub async fn interrupt(&self) {
        let delay = self.with(|controller| controller.interrupt_delay);
        if !delay.is_zero() {
            Bus::of(self.attached.shared.clone()).sleep(delay).await;
        }
    }

    /// Waits until every queued frame is sent.
    pub async fn flush(&self) {
        self.wait(|node| node.with(|c| (c.pending() == 0).then_some(())))
            .await;
    }

    /// Drops the queued frames, a stop in its buffer too, and returns how many there were. A frame on the wire right now stays for this attempt and
    /// is not repeated when it fails, as in M_CAN. Until it is over, the mailboxes of the others are no room
    /// ([TxOrder::Request]), as after [Self::take_back].
    pub fn abort_pending(&self) -> usize {
        let key = self.attached.key;
        self.attached
            .shared
            .change(|medium, _| medium.node(key).abort_pending())
    }

    /// [Self::abort_pending] for the oldest frames: the `newest` ones stay, in their order.
    pub fn abort_all_but(&self, newest: usize) -> usize {
        let key = self.attached.key;
        self.attached
            .shared
            .change(|medium, _| medium.node(key).abort_all_but(newest))
    }

    /// Frames queued and not finished yet, with the one on the wire.
    pub fn waiting(&self) -> usize {
        self.with(|controller| controller.pending())
    }

    /// Times the node went bus-off, wrapping.
    pub fn bus_offs(&self) -> u32 {
        self.with(|controller| controller.bus_offs)
    }

    /// Frames that waited at the last bus-off, `None` before the first one and once another frame was queued.
    #[cfg(feature = "ww_device")]
    pub(crate) fn unsent_at_off(&self) -> Option<usize> {
        self.with(|controller| controller.unsent_at_off)
    }

    /// Wakes `waker` once with the next change of the controller. It replaces the waker given before.
    pub fn wake_on_change(&self, waker: &Waker) {
        self.with(|controller| match &mut controller.waker {
            Some(kept) => kept.clone_from(waker),
            none => *none = Some(waker.clone()),
        });
    }

    /// The oldest frame in the RX FIFO, waiting for one. Cancel-safe.
    pub async fn recv(&self) -> Received {
        self.wait(Self::try_recv).await
    }

    /// The oldest frame in the RX FIFO.
    pub fn try_recv(&self) -> Option<Received> {
        self.with(Controller::pop)
    }

    /// How much the node takes part in the bus.
    pub fn error_state(&self) -> ErrorState {
        self.with(|controller| controller.error_state())
    }

    /// Waits until the node is in `state`.
    pub async fn wait_error_state(&self, state: ErrorState) {
        self.wait(|node| (node.error_state() == state).then_some(()))
            .await;
    }

    /// The transmit and the receive error counter.
    pub fn error_counters(&self) -> (u16, u16) {
        self.with(|controller| controller.error_counters())
    }

    /// What the controller counted.
    pub fn stats(&self) -> Stats {
        self.with(|controller| controller.stats)
    }

    /// Takes the node off the bus, as too many failed transmissions do. A frame it is sending breaks off. Its queued
    /// frames stay and go out once it is back, unless [Self::abort_pending] or [NodeConfig::cancel_at_bus_off] drops them.
    pub fn force_bus_off(&self) {
        let key = self.attached.key;
        self.attached
            .shared
            .change(|medium, now| medium.force_bus_off(key, now));
    }

    /// Breaks the node's cable, or repairs it. Without it the node gets no frames, a frame it is sending breaks off, and
    /// its queued frames stay: nobody acknowledges them, so its controller tries for ever and never goes bus-off. Those
    /// attempts are not in the log or the counters.
    pub fn set_connected(&self, connected: bool) {
        let key = self.attached.key;
        self.attached
            .shared
            .change(|medium, now| medium.set_connected(key, connected, now));
    }

    /// Asks for the way back from bus-off ([Recovery::Manual]). Does nothing on a node that is on the bus.
    pub fn recover(&self) {
        let key = self.attached.key;
        self.attached
            .shared
            .change(|medium, now| medium.node(key).start_return(now));
    }

    fn with<T>(&self, use_controller: impl FnOnce(&mut Controller) -> T) -> T {
        let key = self.attached.key;
        self.attached
            .shared
            .read(|medium| use_controller(medium.node(key)))
    }

    /// What the node was attached with.
    #[cfg(feature = "ww_device")]
    pub(crate) fn config(&self) -> NodeConfig {
        self.with(|controller| controller.config.clone())
    }

    /// Changes of the controller so far, wrapping.
    #[cfg(feature = "ww_device")]
    pub(crate) fn changes(&self) -> u64 {
        self.with(|controller| controller.changes)
    }

    /// Wakes everyone who waits for a change of the controller: what its driver waits with has changed.
    #[cfg(feature = "ww_device")]
    pub(crate) fn wake(&self) {
        self.with(Controller::notify);
    }

    /// Waits until `ready` returns something, asking again with every change of the controller.
    pub(crate) async fn wait<T>(&self, mut ready: impl FnMut(&Self) -> Option<T>) -> T {
        loop {
            let mut changed = std::pin::pin!(self.attached.changed.notified());
            // from here on no change is missed
            changed.as_mut().enable();
            if let Some(value) = ready(self) {
                return value;
            }
            changed.await;
        }
    }
}
