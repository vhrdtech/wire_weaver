//! The state of one node's CAN controller: TX mailboxes, RX FIFO and error counters.

use std::collections::VecDeque;
use std::sync::Arc;
use std::task::Waker;
use std::time::Duration;

use tokio::sync::Notify;

use crate::frame::{Frame, Id};
use crate::node::{ErrorState, FifoFull, NodeConfig, Received, Recovery, Started, Stats, TxOrder};

/// Either error counter above this makes a node error passive
const PASSIVE_ABOVE: u16 = 127;
/// A transmit error counter above this takes a node off the bus
const BUS_OFF_ABOVE: u16 = 255;
/// What a failed transmission adds to the transmit error counter, and what the receiver that reported an error adds
/// to its receive error counter
const ERROR_PENALTY: u16 = 8;
/// Sequences of 11 recessive bits a node waits for before it is back from bus-off
const RECOVERY_SEQUENCES: u32 = 128;

/// A frame waiting to be sent
#[derive(Clone, Debug)]
pub(crate) struct Mailbox {
    pub(crate) frame: Frame,
    pub(crate) queued_at: Duration,
    pub(crate) retries: u32,
    mark: Option<u8>,
    /// Taken back while on the wire: this attempt is its last
    cancelled: bool,
    /// Order of the requests of this node
    order: u64,
}

/// A bus-off node on its way back
#[derive(Copy, Clone, Debug)]
pub(crate) struct Returning {
    /// Sequences of 11 recessive bits still missing
    pub(crate) sequences: u32,
    /// Since when the bus is recessive for this node, while it is idle
    pub(crate) since: Duration,
}

#[derive(Debug)]
pub(crate) struct Controller {
    pub(crate) config: NodeConfig,
    mailboxes: Vec<Option<Mailbox>>,
    /// The mailbox being sent
    sending: Option<usize>,
    requests: u64,
    rx: VecDeque<Received>,
    /// Marked frames that went out
    started: VecDeque<Started>,
    tec: u16,
    rec: u16,
    bus_off: bool,
    /// Its cable is broken, see [Node::set_connected](crate::Node::set_connected)
    pub(crate) cut: bool,
    /// Times it went bus-off, wrapping
    pub(crate) bus_offs: u32,
    pub(crate) returning: Option<Returning>,
    /// An error passive node waits a little after its own transmission before it starts the next
    pub(crate) suspended_until: Duration,
    pub(crate) stats: Stats,
    /// Woken with every change a caller can wait for
    pub(crate) changed: Arc<Notify>,
    /// Woken once with the next change, for a caller that polls
    pub(crate) waker: Option<Waker>,
}

impl Controller {
    pub(crate) fn new(config: NodeConfig) -> Self {
        assert!(config.mailboxes > 0, "a node needs a TX mailbox");
        assert!(config.rx_fifo_len > 0, "a node needs an RX FIFO");
        Self {
            mailboxes: vec![None; config.mailboxes],
            config,
            sending: None,
            requests: 0,
            rx: VecDeque::new(),
            started: VecDeque::new(),
            tec: 0,
            rec: 0,
            bus_off: false,
            cut: false,
            bus_offs: 0,
            returning: None,
            suspended_until: Duration::ZERO,
            stats: Stats::default(),
            changed: Arc::new(Notify::new()),
            waker: None,
        }
    }

    /// Wakes everyone who waits for a change.
    pub(crate) fn notify(&mut self) {
        self.changed.notify_waiters();
        if let Some(waker) = self.waker.take() {
            waker.wake();
        }
    }

    /// Puts `frame` into the first free mailbox, as bxCAN does. `false` when all are taken.
    pub(crate) fn queue(&mut self, frame: Frame, mark: Option<u8>, now: Duration) -> bool {
        let Some(free) = self.mailboxes.iter_mut().find(|m| m.is_none()) else {
            return false;
        };
        *free = Some(Mailbox {
            frame,
            queued_at: now,
            retries: 0,
            mark,
            cancelled: false,
            order: self.requests,
        });
        self.requests += 1;
        true
    }

    pub(crate) fn is_full(&self) -> bool {
        self.mailboxes.iter().all(Option::is_some)
    }

    pub(crate) fn pending(&self) -> usize {
        self.mailboxes.iter().flatten().count()
    }

    /// Drops the frames not being sent right now, and says how many there were. The one being sent ends its attempt and
    /// is not repeated.
    pub(crate) fn abort_pending(&mut self) -> usize {
        let before = self.pending();
        let sending = self.sending;
        for (index, mailbox) in self.mailboxes.iter_mut().enumerate() {
            if sending != Some(index) {
                *mailbox = None;
            } else if let Some(mailbox) = mailbox {
                mailbox.cancelled = true;
            }
        }
        self.notify();
        before - self.pending()
    }

    /// When this node would start sending on a bus idle since `idle`, `None` when it has nothing to send.
    pub(crate) fn ready_at(&self, idle: Duration) -> Option<Duration> {
        if self.bus_off || self.cut {
            return None;
        }
        let queued = self.mailboxes.iter().flatten().map(|m| m.queued_at).min()?;
        Some(queued.max(idle).max(self.suspended_until))
    }

    /// The frame this node offers to the arbitration at `at`.
    pub(crate) fn offer(&mut self, at: Duration) -> Option<&Mailbox> {
        let tx_order = self.config.tx_order;
        let (index, mailbox) = self
            .mailboxes
            .iter()
            .enumerate()
            .filter_map(|(index, mailbox)| Some((index, mailbox.as_ref()?)))
            .filter(|(_, mailbox)| mailbox.queued_at <= at)
            .min_by_key(|(index, mailbox)| match tx_order {
                TxOrder::Request => (0, mailbox.order),
                TxOrder::Priority => (mailbox.frame.id().arbitration(), *index as u64),
            })?;
        self.sending = Some(index);
        Some(mailbox)
    }

    /// The frame it offered lost the arbitration and stays in its mailbox.
    pub(crate) fn lost_arbitration(&mut self) {
        self.sending = None;
        self.stats.arbitration_lost += 1;
    }

    /// The frame it sent since `started` got through.
    pub(crate) fn sent(&mut self, started: Duration) {
        if let Some(index) = self.sending.take()
            && let Some(mailbox) = self.mailboxes[index].take()
            && let Some(mark) = mailbox.mark
        {
            self.started.push_back(Started { mark, at: started });
        }
        self.tec = self.tec.saturating_sub(1);
        self.stats.sent += 1;
        self.notify();
    }

    /// The transmission failed; the frame stays in its mailbox. `counted` is off for a missing ACK that an error
    /// passive node sees. Returns whether the node is off the bus with this.
    pub(crate) fn send_failed(&mut self, counted: bool, now: Duration) -> bool {
        if let Some(index) = self.sending.take()
            && let Some(mailbox) = &mut self.mailboxes[index]
        {
            mailbox.retries += 1;
            if mailbox.cancelled {
                self.mailboxes[index] = None;
            }
        }
        self.stats.tx_errors += 1;
        if counted {
            self.tec += ERROR_PENALTY;
        }
        self.notify();
        if self.tec <= BUS_OFF_ABOVE {
            return false;
        }
        self.go_bus_off(now);
        true
    }

    /// The cable breaks: a frame on the wire stays in its mailbox.
    pub(crate) fn disconnect(&mut self) {
        self.cut = true;
        if let Some(index) = self.sending.take()
            && self.mailboxes[index].as_ref().is_some_and(|m| m.cancelled)
        {
            self.mailboxes[index] = None;
        }
        self.notify();
    }

    pub(crate) fn go_bus_off(&mut self, now: Duration) {
        self.sending = None;
        self.bus_off = true;
        self.bus_offs = self.bus_offs.wrapping_add(1);
        self.returning = None;
        if self.config.cancel_at_bus_off {
            self.mailboxes.fill(None);
        }
        if self.config.recovery == Recovery::Automatic {
            self.start_return(now);
        }
        self.notify();
    }

    /// Starts counting recessive bits towards the way back. Nothing happens on a node that is on the bus, or that is
    /// counting already.
    pub(crate) fn start_return(&mut self, now: Duration) {
        if self.bus_off && self.returning.is_none() {
            self.returning = Some(Returning {
                sequences: RECOVERY_SEQUENCES,
                since: now,
            });
        }
    }

    /// The cable is whole again: what waits goes out from `now` on, not from when it was queued.
    pub(crate) fn reconnect(&mut self, now: Duration) {
        if self.cut {
            self.cut = false;
            self.suspended_until = self.suspended_until.max(now);
            self.notify();
        }
    }

    pub(crate) fn recovered(&mut self, now: Duration) {
        self.suspended_until = self.suspended_until.max(now);
        self.bus_off = false;
        self.returning = None;
        self.tec = 0;
        self.rec = 0;
        self.notify();
    }

    /// A frame without an error reached this node.
    pub(crate) fn receive(&mut self, received: Received) {
        self.rec = match self.rec {
            rec if rec > PASSIVE_ABOVE => PASSIVE_ABOVE,
            rec => rec.saturating_sub(1),
        };
        if !self.accepts(received.frame.id()) {
            return;
        }
        if self.rx.len() >= self.config.rx_fifo_len {
            self.stats.rx_lost += 1;
            match self.config.fifo_full {
                FifoFull::DropNew => return,
                FifoFull::ReplaceNewest => self.rx.pop_back(),
                FifoFull::ReplaceOldest => self.rx.pop_front(),
            };
        }
        self.rx.push_back(received);
        self.stats.received += 1;
        self.notify();
    }

    fn accepts(&self, id: Id) -> bool {
        let filters = &self.config.filters;
        filters.is_empty() || filters.iter().any(|filter| filter.accepts(id))
    }

    /// The controller took the frame and had no room for it.
    pub(crate) fn overrun(&mut self) {
        self.stats.rx_lost += 1;
    }

    /// A frame failed while this node received it; `reported` when it was this node that saw the error first.
    pub(crate) fn receive_failed(&mut self, reported: bool) {
        let penalty = if reported { 1 + ERROR_PENALTY } else { 1 };
        self.rec = (self.rec + penalty).min(u16::from(u8::MAX));
        self.stats.rx_errors += 1;
        self.notify();
    }

    pub(crate) fn pop(&mut self) -> Option<Received> {
        self.rx.pop_front()
    }

    pub(crate) fn take_started(&mut self) -> Option<Started> {
        self.started.pop_front()
    }

    pub(crate) fn error_state(&self) -> ErrorState {
        if self.bus_off {
            ErrorState::BusOff
        } else if self.tec > PASSIVE_ABOVE || self.rec > PASSIVE_ABOVE {
            ErrorState::Passive
        } else {
            ErrorState::Active
        }
    }

    pub(crate) fn error_counters(&self) -> (u16, u16) {
        (self.tec, self.rec)
    }
}
