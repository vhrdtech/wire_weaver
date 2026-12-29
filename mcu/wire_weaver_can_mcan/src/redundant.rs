//! One of two redundant buses (TR-49): [McanRedundantTx] tells about its queue, takes waiting frames back, and the
//! interrupt drops them when the controller leaves the bus.
//!
//! # Cancelling in FIFO mode
//!
//! RM0444 Rev 5 and RM0468 Rev 3, "Transmit cancellation": "Transmit cancellation is not intended for Tx FIFO
//! operation." The reason is in RM0444 "Tx FIFO": only the cancellation of the element at the get index moves that
//! index and gives its room back. After any other one "the Get Index and the FIFO Free Level remain unchanged", so a
//! single cancelled frame leaves a hole. This driver cancels every pending frame at once. The get index then has no
//! pending element left to stop at, and the whole FIFO is free again. With a frame on the wire that happens when its
//! attempt ends, so a full FIFO has no room until then.
//!
//! [CanQueue::cancel_all_but] cancels the oldest frames only, all of them with one write. RM0444 "Tx FIFO" on the get
//! index: it "is incremented to the next Tx buffer with pending transmission request". So it passes every cancelled element
//! up to the oldest frame that stays, and no hole is left. While the oldest frame is on the wire, the index moves only
//! when its attempt ends, and the cancelled ones behind it are holes until then. The put index never points at one of
//! them: it is behind the frames that stay, and a FIFO without another free element is full. The manuals don't say
//! where the index goes when the cancelled frame on the wire was sent after all; this takes it to be the same.
//!
//! "Transmit cancellation" also says what becomes of a frame on the wire: its TXBRP bit stays set until the attempt
//! ends, and "if the transmission was not successful, it is not repeated". The errata sheets ES0548 Rev 4 (STM32G0B1)
//! and ES0491 Rev 9 (STM32H72x/73x) list nothing about cancelling: 2.15.2 and 2.22.2 need a dedicated TX buffer next
//! to the FIFO, and 2.22.3 needs automatic retransmission off.

use core::cell::RefCell;
use core::task::{Context, Waker};

use canzone::{BusOffState, FdCan, FdCanInstance, Interrupts, NormalOperationMode, TxRequest};
use embassy_sync::blocking_mutex::Mutex;
use embassy_sync::blocking_mutex::raw::CriticalSectionRawMutex;
use ww_device::can::{CanQueue, CanQueueState, CanTx, TxStamp};

#[cfg(feature = "tx-waits")]
use crate::waits;
use crate::{Error, McanCan, McanRx, stamps};

/// The controllers in redundant use, one place per FDCAN instance (H7 has three). A static because the interrupt
/// handler has nothing else to reach them through: it only knows its instance.
static CONTROLLERS: [Mutex<CriticalSectionRawMutex, RefCell<Option<&'static McanCan>>>; 3] =
    [const { Mutex::new(RefCell::new(None)) }; 3];

/// In the interrupt, and after the driver stopped or started the controller: drops the waiting frames of a controller
/// off the bus and wakes the task that waits for a change. Does nothing for a controller on a single bus.
pub(crate) fn on_change(instance: FdCanInstance) {
    let can = CONTROLLERS[instance as usize].lock(|can| *can.borrow());
    if let Some(can) = can {
        can.watched(Watch::on_change);
    }
}

/// As many frames as the TX FIFO holds, or more: 3 elements on the G0 and at most 32 on the H7. A power of two.
const QUEUED_MAX: usize = if cfg!(feature = "h7") { 32 } else { 4 };

/// What [Watch] needs of a controller that is not stopped.
pub(crate) trait Controller {
    /// Names one frame that was queued.
    type Request;

    /// Neither bus-off nor on its way back from it.
    fn is_on_bus(&self) -> bool;
    /// An error counter is past its limit, as after 16 attempts that nobody acknowledged.
    fn is_error_passive(&self) -> bool;
    /// No room for a frame.
    fn is_full(&self) -> bool;
    /// Frames queued and not finished, with the one on the wire.
    fn waiting(&self) -> usize;
    /// Whether the frame is one of those.
    fn is_waiting(&self, request: &Self::Request) -> bool;
    /// Takes back every frame. One on the wire ends its attempt and is not repeated.
    fn cancel(&mut self);
    /// Takes back those of `requests` that wait, as [cancel](Self::cancel) does, with one write. `newest` frames stay.
    fn cancel_these<'r>(
        &mut self,
        requests: impl Iterator<Item = &'r Self::Request>,
        newest: usize,
    ) where
        Self::Request: 'r;
    /// Whether a frame went out or was cancelled, or the controller left the bus or came back, since the last call.
    fn take_changed(&mut self) -> bool;
}

impl Controller for FdCan<NormalOperationMode> {
    type Request = TxRequest;

    fn is_on_bus(&self) -> bool {
        self.bus_off_state() == BusOffState::OnBus
    }

    fn is_error_passive(&self) -> bool {
        FdCan::is_error_passive(self)
    }

    fn is_full(&self) -> bool {
        self.tx_queue_is_full()
    }

    fn waiting(&self) -> usize {
        // Not the FIFO's free level: it counts cancelled elements behind a frame on the wire as taken.
        self.tx_pending_count() as usize
    }

    fn is_waiting(&self, request: &TxRequest) -> bool {
        self.tx_pending().contains(request)
    }

    fn cancel(&mut self) {
        self.cancel_pending();
        #[cfg(feature = "tx-waits")]
        waits::cancelled(self.instance());
    }

    #[cfg_attr(
        not(feature = "tx-waits"),
        expect(unused_variables, reason = "only the waits need the number")
    )]
    fn cancel_these<'r>(&mut self, requests: impl Iterator<Item = &'r TxRequest>, newest: usize) {
        let is_own = self.cancel_all(requests);
        debug_assert!(is_own.is_ok(), "the requests are of this controller");
        #[cfg(feature = "tx-waits")]
        waits::cancelled_all_but(self.instance(), newest);
    }

    fn take_changed(&mut self) -> bool {
        let changes = Interrupts::TX_COMPLETED
            .union(Interrupts::TX_CANCELLATION_FINISHED)
            .union(Interrupts::BUS_OFF);
        !self.take_interrupt_flags(changes).is_empty()
    }
}

/// Follows one controller. Every call gets the controller, `None` while the firmware has it stopped, and runs in one
/// critical section.
pub(crate) struct Watch<R = TxRequest> {
    /// At the last look.
    on_bus: bool,
    times_off: u32,
    /// See [CanQueueState::unsent_at_off]
    unsent_at_off: Option<usize>,
    /// The last frames that were queued, a ring
    requests: [Option<R>; QUEUED_MAX],
    /// Where the next one goes
    next: usize,
    /// Woken once with the next change. The interrupt's other wakers belong to [McanRx] and `send`.
    waker: Option<Waker>,
}

impl<R> Watch<R> {
    pub(crate) const fn new() -> Self {
        Self {
            on_bus: true,
            times_off: 0,
            unsent_at_off: None,
            requests: [const { None }; QUEUED_MAX],
            next: 0,
            waker: None,
        }
    }

    /// Whether the controller is on the bus now. Counts when it left, and drops the frames of the time before.
    ///
    /// Nothing is queued while the controller is off the bus, so what waits then is stale. The first look after it came
    /// back cancels too, before a new frame is queued: a frame could have got in just as the controller stopped.
    fn look<C: Controller<Request = R>>(&mut self, can: Option<&mut C>) -> bool {
        let was_on_bus = self.on_bus;
        self.on_bus = false;
        let mut unsent = None;
        if let Some(can) = can {
            self.on_bus = can.is_on_bus();
            if !(was_on_bus && self.on_bus) {
                // before the cancellation: a frame that went out has no request any more
                unsent = Some(can.waiting());
                can.cancel();
            }
        }
        if was_on_bus && !self.on_bus {
            self.times_off = self.times_off.wrapping_add(1);
            self.unsent_at_off = unsent;
        }
        self.on_bus
    }

    fn on_change<C: Controller<Request = R>>(&mut self, mut can: Option<&mut C>) {
        // taken before the look, so that a change after it comes with an interrupt of its own
        let has_changed = can.as_mut().is_some_and(|can| can.take_changed());
        let was_on_bus = self.on_bus;
        let is_on_bus = self.look(can);
        if (has_changed || was_on_bus != is_on_bus)
            && let Some(waker) = self.waker.take()
        {
            waker.wake();
        }
    }

    /// Runs `queue` when the controller is on the bus and has room. False when it is not or has none, or `queue` found
    /// none.
    fn try_send<C: Controller<Request = R>>(
        &mut self,
        mut can: Option<&mut C>,
        queue: impl FnOnce(&mut C) -> Result<Option<R>, Error>,
    ) -> Result<bool, Error> {
        if !self.look(can.as_deref_mut()) {
            return Ok(false);
        }
        let Some(can) = can.filter(|can| !can.is_full()) else {
            return Ok(false);
        };
        let Some(request) = queue(can)? else {
            return Ok(false);
        };
        // the count was without this frame
        self.unsent_at_off = None;
        if let Some(place) = self.requests.get_mut(self.next) {
            *place = Some(request);
        }
        self.next = (self.next + 1) % QUEUED_MAX;
        Ok(true)
    }

    /// Takes back all frames but the `newest` ones.
    fn cancel_all_but<C: Controller<Request = R>>(&self, can: &mut C, newest: usize) {
        // the newest one first
        let places = (1..=QUEUED_MAX).map(|age| (self.next + QUEUED_MAX - age) % QUEUED_MAX);
        let mut requests = places.filter_map(|at| self.requests.get(at)?.as_ref());
        let mut kept = 0;
        while kept < newest {
            let Some(request) = requests.next() else {
                return;
            };
            kept += usize::from(can.is_waiting(request));
        }
        can.cancel_these(requests, newest);
    }

    fn state<C: Controller<Request = R>>(&mut self, mut can: Option<&mut C>) -> CanQueueState {
        CanQueueState {
            on_bus: self.look(can.as_deref_mut()),
            is_error_passive: can.as_ref().map(|can| can.is_error_passive()),
            waiting: can.map_or(0, |can| can.waiting()),
            times_off: self.times_off,
            unsent_at_off: self.unsent_at_off,
        }
    }

    fn wake_on_change(&mut self, waker: &Waker) {
        match &mut self.waker {
            Some(old) => old.clone_from(waker),
            None => self.waker = Some(waker.clone()),
        }
    }
}

impl McanCan {
    /// The halves of one of two redundant buses, instead of [McanCan::split].
    ///
    /// From now on the interrupt drops all waiting frames when the controller goes bus-off, and they are never sent
    /// after the recovery: the other bus delivered them long ago, and a receiver would take a late copy for a new frame.
    ///
    /// Don't use it for a single bus. There, no other copy exists, and one dropped frame loses its message.
    pub fn split_redundant(&'static self) -> (McanRedundantTx, McanRx<'static>) {
        CONTROLLERS[self.instance as usize].lock(|can| can.replace(Some(self)));
        (McanRedundantTx { can: self }, McanRx { can: self })
    }
}

/// The transmit half of one of two redundant buses, from [McanCan::split_redundant].
pub struct McanRedundantTx {
    can: &'static McanCan,
}

impl CanTx for McanRedundantTx {
    type Error = Error;

    /// Waits until the controller is on the bus and has room, then queues the frame. When that takes longer than the
    /// send timeout, drops the frames in the FIFO and fails with [Error::SendTimeout].
    async fn send(&mut self, id: u32, data: &[u8], mark: Option<u8>) -> Result<(), Error> {
        let can = self.can;
        can.send_with(|| self.try_send(id, data, mark)).await
    }

    fn stamps_tx(&self) -> bool {
        stamps::is_running(self.can.instance)
    }

    /// A cancelled frame gives no stamp, unless it was on the wire and got through: the stamp is then its own.
    fn take_tx_stamp(&mut self) -> Option<TxStamp> {
        stamps::take(self.can.instance)
    }
}

impl CanQueue for McanRedundantTx {
    fn try_send(&mut self, id: u32, data: &[u8], mark: Option<u8>) -> Result<bool, Error> {
        let header = self.can.header(id, mark)?;
        #[cfg(feature = "tx-waits")]
        let mut call = waits::Call::single(self.can.instance, id, mark);
        self.can.watched(|watch, can| {
            watch.try_send(can, |can| {
                #[cfg(not(feature = "tx-waits"))]
                let queued = can.transmit(header, data);
                #[cfg(feature = "tx-waits")]
                let queued = call.transmit(can, header, data);
                match queued {
                    Ok(request) => Ok(Some(request)),
                    // the put index is late after a request or a cancellation
                    Err(canzone::Error::TxQueueFull | canzone::Error::TxBufferPending) => Ok(None),
                    Err(e) => Err(e.into()),
                }
            })
        })
    }

    fn state(&mut self) -> CanQueueState {
        self.can.watched(Watch::state)
    }

    fn cancel_waiting(&mut self) {
        self.can.lock(|can| can.cancel_pending());
        #[cfg(feature = "tx-waits")]
        waits::cancelled(self.can.instance);
    }

    fn cancel_all_but(&mut self, newest: usize) -> bool {
        self.can.watched(|watch, can| {
            // a stopped one has none
            if let Some(can) = can {
                watch.cancel_all_but(can, newest);
            }
        });
        true
    }

    /// Give it the waker of the task itself. It also gets the end of the wait after a bus-off, so that the controller
    /// comes back when nobody receives: the timer of embassy-time takes no other waker.
    fn wake_on_change(&mut self, waker: &Waker) {
        self.can.watched(|watch, _| watch.wake_on_change(waker));
        self.can.keep_on_bus(&mut Context::from_waker(waker));
    }
}

#[cfg(test)]
mod tests {
    extern crate std;

    use super::*;
    use core::sync::atomic::{AtomicU32, Ordering};
    use std::sync::Arc;
    use std::task::Wake;
    use std::vec::Vec;

    /// An element of the TX FIFO.
    struct Element {
        frame: u8,
        /// Which request it was
        request: u32,
        /// False for one that was cancelled behind the get index: a hole
        is_pending: bool,
    }

    /// The TX FIFO of an M_CAN: frames by a number. The elements are those from the get index to the put index, the
    /// oldest first, and all others are free.
    #[derive(Default)]
    struct Fake {
        is_off: bool,
        elements: Vec<Element>,
        requests: u32,
        /// The frame at the get index is on the wire.
        is_sending: bool,
        /// The frame on the wire was cancelled.
        is_last_attempt: bool,
        sent: Vec<u8>,
        has_changed: bool,
    }

    const ROOM: usize = 3;

    impl Controller for Fake {
        type Request = u32;

        fn is_on_bus(&self) -> bool {
            !self.is_off
        }

        fn is_error_passive(&self) -> bool {
            false
        }

        fn is_full(&self) -> bool {
            self.elements.len() >= ROOM
        }

        fn waiting(&self) -> usize {
            self.pending().count()
        }

        fn is_waiting(&self, request: &u32) -> bool {
            self.pending().any(|element| element.request == *request)
        }

        fn cancel(&mut self) {
            let requests: Vec<_> = self.pending().map(|element| element.request).collect();
            self.cancel_these(requests.iter(), 0);
        }

        fn cancel_these<'r>(&mut self, requests: impl Iterator<Item = &'r u32>, newest: usize) {
            let requests: Vec<_> = requests.collect();
            for (at, element) in self.elements.iter_mut().enumerate() {
                if !element.is_pending || !requests.contains(&&element.request) {
                    continue;
                }
                if at == 0 && self.is_sending {
                    self.is_last_attempt = true;
                } else {
                    element.is_pending = false;
                }
                self.has_changed = true;
            }
            self.move_get_index();
            let stay = self.waiting() - usize::from(self.is_last_attempt);
            assert!(stay <= newest, "{stay} frames stay");
        }

        fn take_changed(&mut self) -> bool {
            core::mem::take(&mut self.has_changed)
        }
    }

    impl Fake {
        fn pending(&self) -> impl Iterator<Item = &Element> {
            self.elements.iter().filter(|element| element.is_pending)
        }

        /// The frames that wait, the oldest first.
        fn frames(&self) -> Vec<u8> {
            self.pending().map(|element| element.frame).collect()
        }

        /// Writes the element at the put index and requests it, also without a free one.
        fn queue(&mut self, frame: u8) -> u32 {
            self.requests += 1;
            self.elements.push(Element {
                frame,
                request: self.requests,
                is_pending: true,
            });
            self.requests
        }

        /// The element at the get index ended or was cancelled: the index goes to the next one that is pending.
        fn move_get_index(&mut self) {
            while self.elements.first().is_some_and(|first| !first.is_pending) {
                self.elements.remove(0);
            }
        }

        /// The attempt on the wire ends.
        fn finish(&mut self, is_acknowledged: bool) {
            assert!(self.is_sending, "a frame is on the wire");
            self.is_sending = false;
            let is_last_attempt = core::mem::take(&mut self.is_last_attempt);
            if is_acknowledged {
                self.sent.push(self.elements[0].frame);
            }
            if is_acknowledged || is_last_attempt {
                self.elements[0].is_pending = false;
                self.move_get_index();
                self.has_changed = true;
            }
        }

        fn set_off(&mut self, is_off: bool) {
            assert_ne!(self.is_off, is_off, "bus-off changes");
            if self.is_sending {
                self.finish(false);
            }
            self.is_off = is_off;
            self.has_changed = true;
        }

        fn send_all(&mut self) {
            while !self.is_off && !self.elements.is_empty() {
                self.is_sending = true;
                self.finish(true);
            }
        }
    }

    fn try_send(watch: &mut Watch<u32>, can: &mut Fake, frame: u8) -> bool {
        let queue = |can: &mut Fake| Ok(Some(can.queue(frame)));
        watch.try_send(Some(can), queue).unwrap()
    }

    fn state(waiting: usize, on_bus: bool, times_off: u32) -> CanQueueState {
        CanQueueState {
            waiting,
            on_bus,
            is_error_passive: Some(false),
            times_off,
            unsent_at_off: None,
        }
    }

    /// Off the bus, which it left with `unsent` frames.
    fn off(times_off: u32, unsent: usize) -> CanQueueState {
        CanQueueState {
            unsent_at_off: Some(unsent),
            ..state(0, false, times_off)
        }
    }

    #[derive(Default)]
    struct Wakes(AtomicU32);

    impl Wake for Wakes {
        fn wake(self: Arc<Self>) {
            self.0.fetch_add(1, Ordering::Relaxed);
        }
    }

    impl Wakes {
        fn count(&self) -> u32 {
            self.0.load(Ordering::Relaxed)
        }
    }

    #[test]
    fn bus_off_drops_the_waiting_frames_for_good() {
        let (mut watch, mut can) = (Watch::new(), Fake::default());
        for frame in 0..3 {
            assert!(try_send(&mut watch, &mut can, frame));
        }
        assert!(!try_send(&mut watch, &mut can, 3), "no room");
        can.set_off(true);
        watch.on_change(Some(&mut can));
        assert!(can.elements.is_empty(), "dropped in the interrupt");
        assert!(!try_send(&mut watch, &mut can, 4), "off the bus");
        assert_eq!(watch.state(Some(&mut can)), off(1, 3));

        can.set_off(false);
        watch.on_change(Some(&mut can));
        assert!(try_send(&mut watch, &mut can, 5));
        can.send_all();
        assert_eq!(can.sent, [5]);
        assert_eq!(watch.state(Some(&mut can)), state(0, true, 1));
    }

    #[test]
    fn a_bus_off_between_two_looks_is_counted_once() {
        let (mut watch, mut can) = (Watch::new(), Fake::default());
        assert_eq!(watch.state(Some(&mut can)), state(0, true, 0));
        for is_off in [true, false] {
            can.set_off(is_off);
            watch.on_change(Some(&mut can));
        }
        let back = CanQueueState {
            on_bus: true,
            ..off(1, 0)
        };
        assert_eq!(watch.state(Some(&mut can)), back);

        // the caller sees it before the interrupt does
        assert!(try_send(&mut watch, &mut can, 0));
        can.set_off(true);
        assert_eq!(watch.state(Some(&mut can)), off(2, 1));
        watch.on_change(Some(&mut can));
        assert_eq!(watch.state(Some(&mut can)), off(2, 1));
    }

    /// The interrupt of the bus-off is the first one after the frame went out.
    #[test]
    fn a_frame_sent_right_before_the_bus_off_is_not_unsent() {
        let (mut watch, mut can) = (Watch::new(), Fake::default());
        for frame in 0..3 {
            assert!(try_send(&mut watch, &mut can, frame));
        }
        can.is_sending = true;
        can.finish(true);
        can.is_sending = true;
        can.set_off(true);
        watch.on_change(Some(&mut can));
        assert_eq!(can.sent, [0]);
        assert_eq!(watch.state(Some(&mut can)), off(1, 2));
    }

    #[test]
    fn a_cancelled_frame_on_the_wire_is_not_repeated() {
        for is_acknowledged in [false, true] {
            let (mut watch, mut can) = (Watch::new(), Fake::default());
            for frame in 0..3 {
                assert!(try_send(&mut watch, &mut can, frame));
            }
            can.is_sending = true;
            can.cancel();
            assert_eq!(watch.state(Some(&mut can)), state(1, true, 0));
            can.finish(is_acknowledged);
            assert_eq!(watch.state(Some(&mut can)), state(0, true, 0));
            can.send_all();
            assert_eq!(can.sent.len(), usize::from(is_acknowledged));
        }
    }

    #[test]
    fn the_oldest_frames_are_taken_back_and_leave_no_hole() {
        for newest in 1..=4 {
            let (mut watch, mut can) = (Watch::new(), Fake::default());
            // so that the ring of the requests starts again
            for frame in 0..5 {
                assert!(try_send(&mut watch, &mut can, frame));
                can.send_all();
            }
            for frame in 5..8 {
                assert!(try_send(&mut watch, &mut can, frame));
            }
            watch.cancel_all_but(&mut can, newest);
            let stay: Vec<u8> = (5..8).skip(3_usize.saturating_sub(newest)).collect();
            assert_eq!(can.frames(), stay, "{newest}");
            assert_eq!(can.elements.len(), stay.len(), "their elements are free");
            assert_eq!(try_send(&mut watch, &mut can, 8), newest < 3);
            can.send_all();
            let last = if newest < 3 { 8 } else { 7 };
            assert_eq!(can.sent[5..].first(), stay.first());
            assert_eq!(can.sent.last(), Some(&last));
        }
    }

    /// The oldest frame is on the wire, so the one behind it is a hole until its attempt ended.
    #[test]
    fn a_hole_is_no_room_while_the_oldest_frame_is_on_the_wire() {
        for is_acknowledged in [false, true] {
            let (mut watch, mut can) = (Watch::new(), Fake::default());
            for frame in 0..3 {
                assert!(try_send(&mut watch, &mut can, frame));
            }
            can.is_sending = true;
            watch.cancel_all_but(&mut can, 1);
            assert_eq!(can.frames(), [0, 2]);
            assert_eq!(watch.state(Some(&mut can)), state(2, true, 0));
            assert!(!try_send(&mut watch, &mut can, 3), "the hole is no room");
            // again before it ended: nothing more to cancel
            watch.cancel_all_but(&mut can, 1);
            can.finish(is_acknowledged);
            assert_eq!(watch.state(Some(&mut can)), state(1, true, 0));
            assert!(try_send(&mut watch, &mut can, 3), "both are free");
            can.send_all();
            let sent: &[u8] = if is_acknowledged { &[0, 2, 3] } else { &[2, 3] };
            assert_eq!(can.sent, sent);
        }
    }

    /// The controller stops between the check and the request, so the interrupt finds no frame yet.
    #[test]
    fn a_frame_queued_as_the_controller_stops_is_dropped() {
        let (mut watch, mut can) = (Watch::new(), Fake::default());
        can.set_off(true);
        watch.on_change(Some(&mut can));
        can.queue(0);
        // the restart
        watch.on_change(Some(&mut can));
        assert!(can.elements.is_empty());

        // and one that shows only when the controller is back, before the interrupt tells of it
        can.queue(1);
        can.set_off(false);
        assert!(try_send(&mut watch, &mut can, 2));
        watch.on_change(Some(&mut can));
        can.send_all();
        assert_eq!(can.sent, [2], "the new frame stays");
    }

    #[test]
    fn a_stopped_controller_is_off_the_bus() {
        let (mut watch, mut can) = (Watch::new(), Fake::default());
        watch.on_change(None::<&mut Fake>);
        let stopped = CanQueueState {
            is_error_passive: None,
            ..state(0, false, 1)
        };
        assert_eq!(watch.state(None::<&mut Fake>), stopped);
        let never = |_: &mut Fake| panic!("nothing to queue in");
        assert_eq!(watch.try_send(None, never), Ok(false));
        watch.on_change(Some(&mut can));
        assert_eq!(watch.state(Some(&mut can)), state(0, true, 1));
    }

    #[test]
    fn a_change_wakes_once_and_nothing_else_does() {
        let (mut watch, mut can) = (Watch::new(), Fake::default());
        let wakes = Arc::new(Wakes::default());
        let waker = Waker::from(wakes.clone());
        let mut expected = 0;
        let mut check = |watch: &mut Watch<u32>, can: &mut Fake, change: fn(&mut Fake)| {
            watch.wake_on_change(&waker);
            watch.on_change(Some(can));
            assert_eq!(wakes.count(), expected, "a received frame is no change");
            change(can);
            watch.on_change(Some(can));
            watch.on_change(Some(can));
            expected += 1;
            assert_eq!(wakes.count(), expected);
        };
        assert!(try_send(&mut watch, &mut can, 0));
        check(&mut watch, &mut can, Fake::send_all);
        assert!(try_send(&mut watch, &mut can, 1));
        check(&mut watch, &mut can, Fake::cancel);
        check(&mut watch, &mut can, |can| can.set_off(true));
        check(&mut watch, &mut can, |can| can.set_off(false));
        watch.wake_on_change(&waker);
        watch.on_change(None::<&mut Fake>);
        assert_eq!(wakes.count(), 5, "the firmware stopped it");
    }

    #[test]
    fn a_later_waker_replaces_the_one_before() {
        let (mut watch, mut can) = (Watch::new(), Fake::default());
        let [first, second] = [(); 2].map(|()| Arc::new(Wakes::default()));
        watch.wake_on_change(&Waker::from(first.clone()));
        watch.wake_on_change(&Waker::from(second.clone()));
        can.set_off(true);
        watch.on_change(Some(&mut can));
        assert_eq!((first.count(), second.count()), (0, 1));
    }
}
