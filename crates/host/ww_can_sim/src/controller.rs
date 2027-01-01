//! The state of one node's CAN controller: TX mailboxes, RX FIFO and error counters.

use std::collections::VecDeque;
use std::sync::Arc;
use std::task::Waker;
use std::time::Duration;

use tokio::sync::Notify;

use crate::frame::{Frame, Id};
use crate::node::{
    ErrorState, FifoFull, NodeConfig, Outcome, Received, Recovery, Started, Stats, TakenBack,
    TxOrder,
};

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
    /// Somebody asks for its [Outcome]
    watched: bool,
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
    /// With [NodeConfig::stop_buffer] the last one is that buffer
    mailboxes: Vec<Option<Mailbox>>,
    /// The mailbox being sent
    sending: Option<usize>,
    /// Of the watched frames that left their mailbox, by mailbox. It is free once the outcome was read
    outcomes: Vec<Option<Outcome>>,
    /// Mailboxes cancelled while another one was being sent: the get index of a TX FIFO is still before them, so they are
    /// no room until that attempt is over
    behind: Vec<bool>,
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
    /// Frames that were in the mailboxes at the last bus-off, `None` once another one came after it
    pub(crate) unsent_at_off: Option<usize>,
    pub(crate) returning: Option<Returning>,
    /// An error passive node waits a little after its own transmission before it starts the next
    pub(crate) suspended_until: Duration,
    pub(crate) stats: Stats,
    /// How late the firmware's interrupts run
    pub(crate) interrupt_delay: Duration,
    /// Changes so far, wrapping
    pub(crate) changes: u64,
    /// Woken with every change a caller can wait for
    pub(crate) changed: Arc<Notify>,
    /// Woken once with the next change, for a caller that polls
    pub(crate) waker: Option<Waker>,
}

impl Controller {
    pub(crate) fn new(config: NodeConfig) -> Self {
        assert!(config.mailboxes > 0, "a node needs a TX mailbox");
        assert!(config.rx_fifo_len > 0, "a node needs an RX FIFO");
        let places = config.mailboxes + usize::from(config.stop_buffer);
        Self {
            mailboxes: vec![None; places],
            outcomes: vec![None; places],
            behind: vec![false; places],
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
            unsent_at_off: None,
            returning: None,
            suspended_until: Duration::ZERO,
            stats: Stats::default(),
            interrupt_delay: Duration::ZERO,
            changes: 0,
            changed: Arc::new(Notify::new()),
            waker: None,
        }
    }

    /// Wakes everyone who waits for a change.
    pub(crate) fn notify(&mut self) {
        self.changes = self.changes.wrapping_add(1);
        self.changed.notify_waiters();
        if let Some(waker) = self.waker.take() {
            waker.wake();
        }
    }

    /// Puts `frame` into the first free mailbox, as bxCAN does, and says which. `None` when all are taken.
    pub(crate) fn queue(&mut self, frame: Frame, mark: Option<u8>, now: Duration) -> Option<usize> {
        let free = self.free()?;
        self.put(free, frame, mark, now);
        Some(free)
    }

    /// Puts `frame` into the buffer for the stop and keeps its outcome. `None` when that is taken.
    pub(crate) fn queue_stop(
        &mut self,
        frame: Frame,
        mark: Option<u8>,
        now: Duration,
    ) -> Option<usize> {
        let place = self.free_stop_buffer()?;
        self.put(place, frame, mark, now);
        self.watch(place);
        Some(place)
    }

    /// The buffer for the stop, when it has room.
    pub(crate) fn free_stop_buffer(&self) -> Option<usize> {
        let place = self.stop_buffer()?;
        let is_free = self.mailboxes[place].is_none() && self.outcomes[place].is_none();
        is_free.then_some(place)
    }

    /// The place of the buffer for the stop.
    fn stop_buffer(&self) -> Option<usize> {
        self.config.stop_buffer.then_some(self.config.mailboxes)
    }

    fn put(&mut self, place: usize, frame: Frame, mark: Option<u8>, now: Duration) {
        self.mailboxes[place] = Some(Mailbox {
            frame,
            queued_at: now,
            retries: 0,
            mark,
            cancelled: false,
            watched: false,
            order: self.requests,
        });
        self.requests += 1;
        self.unsent_at_off = None;
        // the remedy for erratum 2.22.2 in ES0491, without which the controller may swap frames of the FIFO
        assert!(
            !self.has_stop() || self.pending() <= 2,
            "beside the buffer for the stop, one frame of the FIFO may be pending"
        );
    }

    /// Whether a frame is in the buffer for the stop.
    pub(crate) fn has_stop(&self) -> bool {
        let place = self.stop_buffer();
        place.is_some_and(|place| self.mailboxes[place].is_some())
    }

    /// Cancels the frame in the buffer for the stop. On the wire it ends its attempt and is not repeated.
    pub(crate) fn cancel_stop(&mut self) {
        let Some(place) = self.stop_buffer() else {
            return;
        };
        if self.sending != Some(place) {
            self.cancel(place);
        } else if let Some(mailbox) = &mut self.mailboxes[place] {
            mailbox.cancelled = true;
        }
        self.notify();
    }

    /// The first mailbox with room for a frame.
    pub(crate) fn free(&self) -> Option<usize> {
        (0..self.config.mailboxes).find(|index| {
            self.mailboxes[*index].is_none()
                && self.outcomes[*index].is_none()
                && !self.behind[*index]
        })
    }

    pub(crate) fn is_full(&self) -> bool {
        self.free().is_none()
    }

    /// Keeps the outcome of the frame in the mailbox `index`.
    pub(crate) fn watch(&mut self, index: usize) {
        if let Some(mailbox) = &mut self.mailboxes[index] {
            mailbox.watched = true;
        }
    }

    pub(crate) fn take_outcome(&mut self, index: usize) -> Option<Outcome> {
        self.outcomes.get_mut(index)?.take()
    }

    /// The frame in the mailbox `index` won't be sent again.
    fn leave(&mut self, index: usize, outcome: Outcome) -> Option<Mailbox> {
        let mailbox = self.mailboxes[index].take()?;
        if mailbox.watched {
            self.outcomes[index] = Some(outcome);
        }
        Some(mailbox)
    }

    /// The attempt that is on the wire is over.
    fn end_attempt(&mut self) -> Option<usize> {
        self.behind.fill(false);
        self.sending.take()
    }

    /// Cancels all frames but a stop in its buffer that weren't cancelled yet, and returns them in the order of the requests. The one being
    /// sent ends its attempt and is not repeated.
    pub(crate) fn take_back(&mut self) -> Vec<TakenBack> {
        let mut taken = Vec::new();
        let queue = &mut self.mailboxes[..self.config.mailboxes];
        for (place, mailbox) in queue.iter_mut().enumerate() {
            let Some(mailbox) = mailbox.as_mut().filter(|mailbox| !mailbox.cancelled) else {
                continue;
            };
            mailbox.cancelled = true;
            mailbox.watched = true;
            let (frame, mark) = (mailbox.frame, mailbox.mark);
            taken.push((mailbox.order, TakenBack { place, frame, mark }));
        }
        if taken.is_empty() {
            return Vec::new();
        }
        for (_, back) in &taken {
            if self.sending != Some(back.place) {
                self.cancel(back.place);
            }
        }
        self.notify();
        taken.sort_by_key(|(order, _)| *order);
        taken.into_iter().map(|(_, back)| back).collect()
    }

    /// Empties the mailbox `index`, which isn't the one being sent.
    fn cancel(&mut self, index: usize) {
        if self.leave(index, Outcome::NotSent).is_some() {
            let is_fifo = self.config.tx_order == TxOrder::Request;
            let sending = self
                .sending
                .filter(|place| Some(*place) != self.stop_buffer());
            self.behind[index] = is_fifo && sending.is_some();
        }
    }

    /// Forgets the frames, what became of others, and the FIFOs. A frame on the wire breaks off.
    pub(crate) fn reset(&mut self) {
        self.mailboxes.fill(None);
        self.outcomes.fill(None);
        self.end_attempt();
        self.rx.clear();
        self.started.clear();
        self.notify();
    }

    pub(crate) fn pending(&self) -> usize {
        self.mailboxes.iter().flatten().count()
    }

    /// Drops the frames not being sent right now, and says how many there were. The one being sent ends its attempt and
    /// is not repeated.
    pub(crate) fn abort_pending(&mut self) -> usize {
        self.abort_all_but(0)
    }

    /// [Self::abort_pending] without the `newest` frames.
    pub(crate) fn abort_all_but(&mut self, newest: usize) -> usize {
        let before = self.pending();
        let mailboxes = self.mailboxes.iter().enumerate();
        let mut waiting: Vec<_> = mailboxes
            .filter_map(|(index, mailbox)| Some((mailbox.as_ref()?.order, index)))
            .collect();
        waiting.sort_unstable();
        for (_, index) in &waiting[..before.saturating_sub(newest)] {
            if self.sending != Some(*index) {
                self.cancel(*index);
            } else if let Some(mailbox) = &mut self.mailboxes[*index] {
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
        let ready = |index: usize| {
            let mailbox = self.mailboxes[index].as_ref()?;
            (mailbox.queued_at <= at).then_some((index, mailbox))
        };
        let arbitration = |mailbox: &Mailbox| mailbox.frame.id().arbitration();
        let next = (0..self.config.mailboxes)
            .filter_map(ready)
            .min_by_key(|&(index, mailbox)| match tx_order {
                TxOrder::Request => (0, mailbox.order),
                TxOrder::Priority => (arbitration(mailbox), index as u64),
            });
        // of the FIFO's first frame and the stop, the one with the lower identifier
        let stop = self.stop_buffer().and_then(ready);
        let (index, _) =
            (next.into_iter().chain(stop)).min_by_key(|&(_, mailbox)| arbitration(mailbox))?;
        self.sending = Some(index);
        self.mailboxes[index].as_ref()
    }

    /// The frame it offered lost the arbitration and stays in its mailbox.
    pub(crate) fn lost_arbitration(&mut self) {
        self.sending = None;
        self.stats.arbitration_lost += 1;
    }

    /// The frame it sent since `started` got through.
    pub(crate) fn sent(&mut self, started: Duration) {
        if let Some(index) = self.end_attempt()
            && let Some(mailbox) = self.leave(index, Outcome::Sent)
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
        if let Some(index) = self.end_attempt()
            && let Some(mailbox) = &mut self.mailboxes[index]
        {
            mailbox.retries += 1;
            if mailbox.cancelled {
                self.leave(index, Outcome::NotSent);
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
        self.break_off();
        self.notify();
    }

    /// The frame on the wire breaks off: one that was cancelled is not repeated.
    fn break_off(&mut self) {
        if let Some(index) = self.end_attempt()
            && self.mailboxes[index].as_ref().is_some_and(|m| m.cancelled)
        {
            self.leave(index, Outcome::NotSent);
        }
    }

    pub(crate) fn go_bus_off(&mut self, now: Duration) {
        self.break_off();
        self.bus_off = true;
        self.bus_offs = self.bus_offs.wrapping_add(1);
        self.returning = None;
        self.unsent_at_off = Some(self.pending());
        if self.config.cancel_at_bus_off {
            for index in 0..self.mailboxes.len() {
                self.leave(index, Outcome::NotSent);
            }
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
