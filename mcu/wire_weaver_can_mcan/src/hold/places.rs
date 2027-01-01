//! The frames in the controller: which request is at which [Place], and the rules of [TakeBack] for an M_CAN.
//!
//! # What the manuals leave open
//!
//! "Transmit cancellation is not intended for Tx FIFO operation" (RM0444 Rev 6). Of a cancelled element at the get index
//! it says that "the get index is incremented to the next Tx buffer with pending transmission request and the Tx FIFO
//! free level is recalculated". It doesn't say where the index goes when no request is left, nor when a cancellation
//! ends while the controller is bus-off. This module is right for every answer:
//!
//! - After frames were taken back, no frame is queued until each has ended and the FIFO says that it is empty. When it
//!   still isn't a millisecond later, the task restarts the controller ([Fifo::is_stuck]).
//! - A cancelled frame has no outcome until the registers tell it, however long that takes. The cancellation is written
//!   again at every change, so none goes out after a bus-off.
//!
//! # Between two critical sections
//!
//! Frames that were taken back are read one by one, each in a section of its own, and other interrupts run in between.
//! What holds then:
//!
//! - Every frame that waited is cancelled, so none of them goes out except the one whose attempt runs.
//! - The next frame goes into the element at the put index, and the cancelled one in there has to be read before. So no
//!   frame goes into the FIFO until that one was read, was sent or isn't wanted any more ([Fifo::in_the_way]). The others
//!   stay where they are and are read later. The index is asked for, and never worked out: a frame in a wrong place would
//!   take the data of one that is still to be sent. The buffer for the stop is none of these elements.
//! - Any interrupt may go on with the next frame. The hold knows which one it is.
//!
//! # A frame prepared for its slot
//!
//! It is in the element at the put index without a request, so nothing keeps the element for it: the next frame that is
//! queued takes it, and frames that are taken back may move the index. Both forget the prepared frame, and the hold
//! prepares it again.
//!
//! # A frame that hardware requests
//!
//! A timer and DMA may request the prepared frame at any moment, also between two register accesses of a critical section
//! (TR-55). Three rules keep the books right:
//!
//! - While the frame is armed, [Fifo::room] has none: the request of the DMA names the element, not the frame in it.
//! - Each step asks whether the DMA has written before it compares, counts or cancels requests ([Fifo::update]). The
//!   number of pending requests is read before that question. A frame requested in between then only costs a look at the
//!   outcomes, and never hides one.
//! - Whoever needs the FIFO first stops the DMA, in the same critical section. After that the DMA has written, and the
//!   frame is one of those in the controller, or it never will, and the frame is a prepared one again.

use canzone::{PreparedTx, TxBufferIdx, TxPending, TxRequest};
use ww_device::Instant;
use ww_device::can::hold::{Arming, Outcome, Place, ReadFirst, TakeBack, Taken, TxFrame};

use crate::Error;

/// The places a hold has beside those of the FIFO: for a stop, a slot and a sync.
pub(super) const PASSING: usize = 3;

/// The longest data of a frame.
pub(super) const DATA_LEN_MAX: usize = 64;

/// What became of a frame that was given to the controller.
pub(super) enum Queued<R> {
    Yes(R),
    /// No room right now
    Full,
    /// The controller can never send it
    Refused(Error),
}

/// The frames that the controller refused because it can never send them.
pub(super) struct Refusals {
    /// Since the start
    count: u32,
    /// Those of them that were stops
    stops: u32,
    /// The last stop in this step
    stop: Option<Error>,
    /// The last other frame in this step, by its identifier
    frame: Option<(u32, Error)>,
}

impl Refusals {
    const fn new() -> Self {
        Refusals {
            count: 0,
            stops: 0,
            stop: None,
            frame: None,
        }
    }

    /// Whether a frame with `id` is of the highest priority: the first 3 of the 29 bits are 0.
    const fn is_stop(id: u32) -> bool {
        id >> 26 == 0
    }

    fn add(&mut self, id: u32, error: Error) {
        self.count = self.count.saturating_add(1);
        if Self::is_stop(id) {
            self.stops = self.stops.wrapping_add(1);
            self.stop = Some(error);
        } else {
            self.frame = Some((id, error));
        }
    }

    /// Why the frame with `id` was refused in this step. For a stop, why any was: what refuses one refuses all.
    pub(super) fn of(&self, id: u32) -> Option<Error> {
        if Self::is_stop(id) {
            return self.stop;
        }
        let (refused, error) = self.frame?;
        (refused == id).then_some(error)
    }

    /// Whether a stop was refused in this step.
    pub(super) const fn has_stop(&self) -> bool {
        self.stop.is_some()
    }

    /// Stops that were refused since the start, wrapping.
    pub(super) const fn stops(&self) -> u32 {
        self.stops
    }

    pub(super) const fn count(&self) -> u32 {
        self.count
    }
}

/// The frames that were taken back and not read yet, as the next frame of the FIFO finds them.
enum Way {
    Free,
    /// The one at this place has to be read first.
    Blocked(Place),
    /// The controller doesn't say where the next frame goes.
    Unknown,
}

/// Names one frame that was queued.
pub(super) trait Request {
    /// Names one that was only written, see [Controller::prepare].
    type Prepared;
    /// Names one that hardware requests, see [Controller::arm].
    type Armed;
    /// Names the element of a frame.
    type Element: PartialEq;
    /// Where the frame was written.
    fn element(&self) -> Self::Element;
    /// The first look at a frame after [Controller::start], while it is on the wire. Later it takes long: the bits of a
    /// frame that ended look the same as those of the one before in its element, until many reads told them apart.
    fn look(&self);
}

impl Request for TxRequest {
    type Prepared = PreparedTx;
    #[cfg(feature = "slot-dma")]
    type Armed = canzone::ArmedTx;
    /// There is none, so nothing of the armed state is in the build.
    #[cfg(not(feature = "slot-dma"))]
    type Armed = core::convert::Infallible;
    type Element = TxBufferIdx;

    fn element(&self) -> TxBufferIdx {
        self.buffer()
    }

    fn look(&self) {
        // canzone keeps what it saw, and whoever wants the outcome asks again
        let _is_open = self.outcome();
    }
}

/// The requests that hadn't ended at one look at the controller.
pub(super) trait Pending<R> {
    fn count(&self) -> usize;
    fn contains(&self, request: &R) -> bool;
}

impl Pending<TxRequest> for TxPending<'_> {
    fn count(&self) -> usize {
        self.count() as usize
    }

    fn contains(&self, request: &TxRequest) -> bool {
        self.contains(request)
    }
}

/// What the driver calls a frame that was written and not started.
type Prepared<C> = <<C as Controller>::Request as Request>::Prepared;

/// What the driver calls a frame that hardware requests.
type Armed<C> = <<C as Controller>::Request as Request>::Armed;

/// What [Fifo] needs of a controller that is not stopped.
pub(super) trait Controller: Sized {
    type Request: Request;
    /// See [pending](Self::pending)
    type Pending<'p>: Pending<Self::Request>
    where
        Self: 'p;

    /// Neither bus-off nor on its way back from it.
    fn is_on_bus(&self) -> bool;
    /// An error counter is past its limit, as after 16 attempts that nobody acknowledged.
    fn is_error_passive(&self) -> bool;
    /// Whether every element of the TX FIFO is free, by the FIFO's own count. Waits a few microseconds for it.
    fn is_fifo_empty(&self) -> bool;
    /// The element of the FIFO that the next frame is written to. `None` when it takes none, or doesn't tell yet.
    fn next_element(&self) -> Option<<Self::Request as Request>::Element>;
    fn transmit(&mut self, frame: TxFrame<'_>) -> Queued<Self::Request>;
    /// Puts a frame into the buffer for the stop.
    fn transmit_stop(&mut self, frame: TxFrame<'_>) -> Queued<Self::Request>;
    /// Writes a frame into the FIFO without a request, `None` when it can't now.
    fn prepare(&mut self, frame: TxFrame<'_>) -> Option<Prepared<Self>>;
    /// Requests a prepared frame, `None` when its element was taken.
    fn start(&mut self, prepared: Prepared<Self>) -> Option<Self::Request>;
    /// Has hardware request a prepared frame at `at`. Gives the frame back when it can't, `None` when its element was
    /// taken.
    fn arm(
        &mut self,
        prepared: Prepared<Self>,
        at: Instant,
    ) -> Result<Armed<Self>, Option<Prepared<Self>>>;
    /// Whether the hardware has requested the frame of [arm](Self::arm).
    fn has_requested(&self) -> bool;
    /// Stops the hardware of [arm](Self::arm), and says whether it had requested the frame. It never will after this.
    fn stop_hardware(&mut self) -> bool;
    /// The frame that the hardware requested before it was stopped, `None` when the controller lost it.
    fn requested(&mut self, armed: Armed<Self>) -> Option<Self::Request>;
    /// The frame that the hardware didn't request before it was stopped, `None` when the controller lost it.
    fn release(&mut self, armed: Armed<Self>) -> Option<Prepared<Self>>;
    /// Requests that haven't ended, in the FIFO and in the buffer for the stop.
    fn pending(&self) -> Self::Pending<'_>;
    /// Cancels every request that hasn't ended.
    fn cancel_pending(&mut self);
    /// Cancels all `requests` at once. One on the wire ends its attempt.
    fn cancel<'r>(&mut self, requests: impl Iterator<Item = &'r Self::Request>)
    where
        Self::Request: 'r;
    /// All frames of the FIFO were taken back. They are sent again later, unless `is_dropped`.
    fn taken_back(&mut self, _is_dropped: bool) {}
    /// Reads the data of a frame back that was queued and not replaced yet: its length, `None` when that isn't possible.
    fn read(&self, request: &Self::Request, data: &mut [u8]) -> Option<usize>;
    /// Whether a frame ended, or the controller left the bus or came back, since the last call.
    fn take_changed(&mut self) -> bool;
    /// How a request ended, `None` while it is open. The controller may be stopped.
    fn outcome(request: &Self::Request) -> Option<Outcome>;
}

/// A frame in the controller, or one whose outcome nobody read yet.
struct Entry<R> {
    /// `None` for one that the controller refused
    request: Option<R>,
    id: u32,
    mark: Option<u8>,
    /// Counts up with each frame, to tell the oldest one
    number: u32,
    /// Its outcome will be asked for
    is_watched: bool,
    is_cancelled: bool,
    /// It was taken back, and its data is still wanted from the controller
    is_unread: bool,
    outcome: Option<Outcome>,
    /// The hold has the outcome
    is_told: bool,
}

impl<R> Entry<R> {
    const fn is_open(&self) -> bool {
        self.outcome.is_none()
    }

    /// Asks the controller for the outcome, unless it is known.
    fn refresh<C: Controller<Request = R>>(&mut self) {
        if self.is_open() {
            self.outcome = match &self.request {
                Some(request) => C::outcome(request),
                None => Some(Outcome::NotSent),
            };
        }
    }
}

/// A frame in the FIFO that nobody requested yet.
struct Waiting<P> {
    frame: P,
    /// Free when it was prepared, and until another frame is queued
    at: usize,
    id: u32,
    mark: Option<u8>,
}

impl<P> Waiting<P> {
    /// The driver's name of the frame, and where the frame is without it.
    fn split(self) -> (P, Waiting<()>) {
        let Waiting {
            frame,
            at,
            id,
            mark,
        } = self;
        let spot = Waiting {
            frame: (),
            at,
            id,
            mark,
        };
        (frame, spot)
    }
}

impl Waiting<()> {
    fn with<P>(self, frame: P) -> Waiting<P> {
        Waiting {
            frame,
            at: self.at,
            id: self.id,
            mark: self.mark,
        }
    }
}

/// A frame of the FIFO that was requested at its slot. It becomes an [Entry] with the next step.
struct Started<R> {
    request: R,
    at: usize,
    id: u32,
    mark: Option<u8>,
}

/// How many frames of the FIFO there are of each kind. Each step asks several times, with interrupts masked, and a walk
/// over all places takes microseconds on an STM32G0.
#[derive(Copy, Clone, Debug, Default, PartialEq, Eq)]
struct Counts {
    /// Their outcome isn't known
    open: usize,
    /// Of these, the cancelled ones
    cancelled: usize,
    /// Their outcome is known, and the hold hasn't asked for it
    untold: usize,
    /// Their data is still wanted from the controller
    unread: usize,
}

impl Counts {
    const NONE: Self = Counts {
        open: 0,
        cancelled: 0,
        untold: 0,
        unread: 0,
    };

    fn add<R>(&mut self, entry: &Entry<R>) {
        if entry.is_open() {
            self.open += 1;
            self.cancelled += usize::from(entry.is_cancelled);
        } else {
            self.untold += usize::from(!entry.is_told);
        }
        self.unread += usize::from(entry.is_unread);
    }
}

/// The frames of one controller. `FRAMES` is that of the hold; the FIFO uses [Self::DEPTH] of them.
pub(super) struct Places<R: Request, const FRAMES: usize> {
    /// Only the first [DEPTH](Self::DEPTH) are used, see [used](Self::used)
    fifo: [Option<Entry<R>>; FRAMES],
    stop: Option<Entry<R>>,
    prepared: Option<Waiting<R::Prepared>>,
    /// The hardware requests it at its time, or has done so since the last look
    armed: Option<Waiting<R::Armed>>,
    /// Where the frame is that the hardware requested, until the hold asks
    by_hardware: Option<Place>,
    started: Option<Started<R>>,
    /// Of `fifo`, by [recount](Self::recount)
    counts: Counts,
    next_number: u32,
    /// Frames were taken back, and the FIFO wasn't seen empty since
    needs_empty: bool,
    /// How often the FIFO didn't tell in time that it is empty, since the start
    late_levels: u32,
    /// It didn't in this step
    is_level_late: bool,
    /// It didn't while frames were still to be read: these are read first then, without a wait for each
    reads_before_empty: bool,
    pub(super) refusals: Refusals,
}

impl<R: Request, const FRAMES: usize> Places<R, FRAMES> {
    /// The frames that the FIFO gets at most: the rest of the hold is for what passes them.
    const DEPTH: usize = {
        assert!(
            FRAMES > PASSING,
            "room for the FIFO beside a stop, a slot and a sync"
        );
        FRAMES - PASSING
    };

    /// The places that a frame can be at. A walk over the others takes time with interrupts masked.
    fn used(&self) -> &[Option<Entry<R>>] {
        &self.fifo[..Self::DEPTH]
    }

    fn used_mut(&mut self) -> &mut [Option<Entry<R>>] {
        &mut self.fifo[..Self::DEPTH]
    }

    pub(super) const fn new() -> Self {
        Places {
            fifo: [const { None }; FRAMES],
            stop: None,
            prepared: None,
            armed: None,
            by_hardware: None,
            started: None,
            counts: Counts::NONE,
            next_number: 0,
            needs_empty: false,
            late_levels: 0,
            is_level_late: false,
            reads_before_empty: false,
            refusals: Refusals::new(),
        }
    }

    /// Enters the frame that was started since the last step, and looks at it for the first time. That is left for later as
    /// the start of a slot on another bus may wait for it, but only until every bus has its frame.
    fn enter_started(&mut self) {
        let Some(started) = self.started.take() else {
            return;
        };
        self.enter(started.at, started.id, started.mark, Some(started.request));
    }

    /// Enters the frame of a slot, which was prepared at `at` and requested since. Without a `request` the controller lost
    /// it, and it counts as not sent.
    fn enter(&mut self, at: usize, id: u32, mark: Option<u8>, request: Option<R>) {
        if let Some(request) = &request {
            request.look();
        }
        let entry = self.entry(id, mark, request, true);
        if let Some(place) = self.fifo.get_mut(at) {
            *place = Some(entry);
        }
        self.recount();
    }

    /// A new step of the hold: what was refused before is told by now.
    fn start_step(&mut self) {
        self.enter_started();
        self.refusals.stop = None;
        self.refusals.frame = None;
        self.is_level_late = false;
    }

    pub(super) const fn late_levels(&self) -> u32 {
        self.late_levels
    }

    /// The controller went through its configuration mode, and every outcome was read or is of no interest.
    ///
    /// # Panics
    ///
    /// Hardware may still request a frame: it would request whatever is in its element later.
    pub(super) fn clear(&mut self) {
        assert!(
            self.armed.is_none(),
            "the hardware is stopped before the configuration mode"
        );
        self.by_hardware = None;
        self.fifo = [const { None }; FRAMES];
        self.stop = None;
        self.prepared = None;
        self.started = None;
        self.counts = Counts::NONE;
        self.needs_empty = false;
        self.reads_before_empty = false;
    }

    /// Whether the FIFO still has to tell that it is empty, see [Fifo::is_stuck].
    pub(super) const fn needs_empty(&self) -> bool {
        self.needs_empty
    }

    /// Whether the data of a frame that was taken back is still in the FIFO, where a new frame could overwrite it.
    fn has_unread(&self) -> bool {
        self.counts().unread > 0
    }

    /// Frames in the FIFO, with the one on the wire.
    fn open(&self) -> usize {
        self.counts().open
    }

    fn counts(&self) -> Counts {
        debug_assert_eq!(self.counts, self.count(), "counted after each change");
        self.counts
    }

    fn count(&self) -> Counts {
        let mut counts = Counts::NONE;
        for entry in self.used().iter().flatten() {
            counts.add(entry);
        }
        counts
    }

    /// After every change of `fifo`.
    fn recount(&mut self) {
        self.counts = self.count();
    }

    fn entry(
        &mut self,
        id: u32,
        mark: Option<u8>,
        request: Option<R>,
        is_watched: bool,
    ) -> Entry<R> {
        let number = self.next_number;
        self.next_number = number.wrapping_add(1);
        Entry {
            request,
            id,
            mark,
            number,
            is_watched,
            is_cancelled: false,
            is_unread: false,
            outcome: None,
            is_told: false,
        }
    }

    /// The oldest frame of the FIFO that wasn't cancelled.
    fn oldest(&mut self) -> Option<(usize, &mut Entry<R>)> {
        let next = self.next_number;
        let open = self.used_mut().iter_mut().enumerate();
        let open = open.filter_map(|(at, entry)| Some((at, entry.as_mut()?)));
        open.filter(|(_, entry)| entry.is_open() && !entry.is_cancelled)
            .max_by_key(|(_, entry)| next.wrapping_sub(entry.number))
    }
}

/// The controller as the hold sees it, for one call. `can` is `None` while the firmware has it stopped.
pub(super) struct Fifo<'a, C: Controller, const FRAMES: usize, const STOP_BUFFER: bool> {
    pub(super) can: Option<C>,
    pub(super) places: &'a mut Places<C::Request, FRAMES>,
    /// The frames that are taken back now are dropped for good
    pub(super) is_dropping: bool,
    /// Neither stopped nor bus-off when the step began. A frame queued just as the controller leaves the bus is one of
    /// those that wait there.
    is_on_bus: bool,
    has_ended: bool,
    /// Frames were taken back in this step
    has_taken: bool,
    /// See [Self::wait_apart]
    waits_apart: bool,
    got_empty: bool,
    /// It didn't tell so in time, and no frame was read in this step
    has_waited: bool,
    /// See [Self::update]
    is_up_to_date: bool,
}

impl<'a, C: Controller, const FRAMES: usize, const STOP_BUFFER: bool>
    Fifo<'a, C, FRAMES, STOP_BUFFER>
{
    /// The [Place] of the buffer for the stop, behind those of the FIFO.
    const STOP: Place = {
        assert!(FRAMES < u8::MAX as usize, "a number for each place");
        Place(FRAMES as u8)
    };

    pub(super) const fn is_on_bus(&self) -> bool {
        self.is_on_bus
    }

    /// Frames whose outcome isn't known, with one in the buffer for the stop.
    fn open(&self) -> usize {
        let stop = self.places.stop.as_ref().is_some_and(Entry::is_open);
        self.places.open() + usize::from(stop)
    }

    /// Reads the outcomes that are known, and frees the places of frames that nobody asks about.
    ///
    /// An outcome takes 5 registers of the controller, and a register up to 40 cycles on an STM32H725. So they are read
    /// only when fewer requests are pending than frames are open here, and only for those that aren't pending: only this
    /// module queues frames, and the hardware that it armed.
    ///
    /// Once in a step: what ends after that has an interrupt of its own. A frame that was cancelled or refused in this
    /// step ends at once, so whoever does that has the next call look again.
    fn update(&mut self) {
        if self.is_up_to_date {
            return;
        }
        self.is_up_to_date = true;
        if self.places.armed.is_none() && self.open() == 0 {
            return;
        }
        // before the look at the hardware: one that ended may not be made up for by one that is requested just now
        let pending = self.can.as_ref().map(|can| can.pending().count());
        self.look_at_hardware();
        let open = self.open();
        if open == 0 || pending == Some(open) {
            return;
        }
        let pending = self.can.as_ref().map(C::pending);
        let places = self.places.fifo.iter_mut().take(Self::DEPTH);
        for place in places.chain([&mut self.places.stop]) {
            let Some(entry) = place else {
                continue;
            };
            let was_open = entry.is_open();
            if let (Some(pending), Some(request)) = (&pending, &entry.request)
                && was_open
                && pending.contains(request)
            {
                continue;
            }
            entry.refresh::<C>();
            self.has_ended |= was_open && !entry.is_open();
            if !entry.is_open() && !entry.is_watched {
                *place = None;
            }
        }
        self.places.recount();
    }

    /// The controller for one step of the hold: what ended before it is known then.
    pub(super) fn new(can: Option<C>, places: &'a mut Places<C::Request, FRAMES>) -> Self {
        places.start_step();
        let is_on_bus = can.as_ref().is_some_and(C::is_on_bus);
        let mut fifo = Fifo {
            can,
            places,
            is_dropping: false,
            is_on_bus,
            has_ended: false,
            has_taken: false,
            waits_apart: false,
            got_empty: false,
            has_waited: false,
            is_up_to_date: false,
        };
        if !fifo.is_on_bus {
            fifo.stop_hardware();
        }
        fifo.cancel_again();
        fifo
    }

    /// Enters the frame that the hardware requested since the last look.
    fn look_at_hardware(&mut self) {
        let has_requested = || self.can.as_ref().is_some_and(C::has_requested);
        if self.places.armed.is_some() && has_requested() {
            self.stop_hardware();
        }
    }

    /// Stops the hardware. The frame that it had requested is entered among the others, and any other is a prepared one
    /// again. Does nothing when no frame is armed.
    pub(super) fn stop_hardware(&mut self) {
        // the driver calls this before it stops the controller
        let Some(can) = &mut self.can else {
            return;
        };
        let Some((frame, spot)) = self.places.armed.take().map(Waiting::split) else {
            return;
        };
        if can.stop_hardware() {
            let request = can.requested(frame);
            self.is_up_to_date &= request.is_some();
            self.places.enter(spot.at, spot.id, spot.mark, request);
            self.places.by_hardware = Some(Place(spot.at as u8)); // below `FRAMES`, see `STOP`
        } else {
            self.places.prepared = can.release(frame).map(|frame| spot.with(frame));
        }
    }

    /// The controller for a frame that has to start at once: no look before it. `is_on_bus` is that of the last step. A
    /// frame for a controller that left the bus since waits there, as every other, until the slots close.
    pub(super) const fn at_once(
        can: Option<C>,
        places: &'a mut Places<C::Request, FRAMES>,
        is_on_bus: bool,
    ) -> Self {
        Fifo {
            can,
            places,
            is_dropping: false,
            is_on_bus,
            has_ended: false,
            has_taken: false,
            waits_apart: false,
            got_empty: false,
            has_waited: false,
            is_up_to_date: false,
        }
    }

    /// Whether this step read the outcome of a frame, which takes 5 registers for each one that waits. A frame is copied
    /// in the next critical section then.
    pub(super) const fn has_ended(&self) -> bool {
        self.has_ended
    }

    /// Whether this step took frames back, which leaves no time to do more in its critical section.
    pub(super) const fn has_taken(&self) -> bool {
        self.has_taken
    }

    /// Cancels the cancelled frames again that still have a request, so that no bus-off can bring one back.
    fn cancel_again(&mut self) {
        self.update();
        if !self.has_cancelled() {
            return;
        }
        let Some(can) = &mut self.can else {
            return;
        };
        self.is_up_to_date = false;
        let places = self.places.used().iter().chain([&self.places.stop]);
        let cancelled = places.flatten().filter(|e| e.is_open() && e.is_cancelled);
        let mut requests = cancelled.filter_map(|e| e.request.as_ref()).peekable();
        if requests.peek().is_some() {
            can.cancel(requests);
        }
    }

    /// Whether a frame was cancelled whose outcome isn't known.
    fn has_cancelled(&self) -> bool {
        self.places.counts().cancelled > 0 || self.is_cancelled(Self::STOP)
    }

    /// Whether every frame that was taken back has ended, but the FIFO doesn't say that it is empty.
    pub(super) fn is_stuck(&mut self) -> bool {
        self.update();
        self.places.needs_empty
            && self.places.open() == 0
            && self.is_on_bus()
            && !self.is_fifo_empty()
    }

    /// [Controller::is_fifo_empty] after all frames ended. A FIFO that doesn't tell in time is counted, and not asked
    /// again in this step: it would only make the critical section longer.
    fn is_fifo_empty(&mut self) -> bool {
        let Some(can) = self.can.as_ref().filter(|_| !self.places.is_level_late) else {
            return false;
        };
        let is_empty = can.is_fifo_empty();
        if !is_empty {
            self.places.is_level_late = true;
            self.places.late_levels = self.places.late_levels.saturating_add(1);
        }
        is_empty
    }

    /// A step that had to wait until the FIFO told that it is empty queues no frame: that is copied in the next critical
    /// section, see [Self::has_waited].
    pub(super) const fn wait_apart(&mut self) {
        self.waits_apart = true;
    }

    /// Whether this step waited for the FIFO, and the next one has something to do: a frame may find room then, or one is
    /// read.
    pub(super) const fn has_waited(&self) -> bool {
        self.got_empty || self.has_waited
    }

    /// Which frame that was taken back is in the element of the next one.
    fn in_the_way(&self) -> Way {
        if !self.places.has_unread() {
            return Way::Free;
        }
        let Some(next) = self.can.as_ref().and_then(C::next_element) else {
            return Way::Unknown;
        };
        let is_there = |entry: &Entry<C::Request>| {
            let request = entry.request.as_ref().filter(|_| entry.is_unread);
            request.is_some_and(|request| request.element() == next)
        };
        let mut places = self.places.used().iter();
        match places.position(|place| place.as_ref().is_some_and(is_there)) {
            Some(at) => Way::Blocked(Place(at as u8)), // below `FRAMES`, see `STOP`
            None => Way::Free,
        }
    }

    /// Whether the frame at `place` was cancelled, and its outcome isn't known.
    fn is_cancelled(&self, place: Place) -> bool {
        let entry = if place == Self::STOP {
            self.places.stop.as_ref()
        } else {
            let entry = self.places.fifo.get(usize::from(place.0));
            entry.and_then(Option::as_ref)
        };
        entry.is_some_and(|entry| entry.is_open() && entry.is_cancelled)
    }

    /// Where the next frame of the FIFO goes, `None` while it takes none.
    fn room(&mut self) -> Option<usize> {
        self.update();
        // the hardware requests the next element, whatever is in it then
        if self.places.armed.is_some() {
            return None;
        }
        if !self.is_on_bus() {
            return None;
        }
        let open = self.places.open();
        // ES0491 Rev 9, 2.22.2: "only one Tx FIFO element is pending for transmission at any time"
        if open > 0 && self.places.stop.as_ref().is_some_and(Entry::is_open) {
            return None;
        }
        if self.places.needs_empty {
            let has_unread = self.places.has_unread();
            if open > 0 || has_unread && self.places.reads_before_empty {
                return None;
            }
            if !self.is_fifo_empty() {
                self.places.reads_before_empty = has_unread;
                self.has_waited = has_unread && self.waits_apart;
                return None;
            }
            self.places.needs_empty = false;
            self.got_empty = self.waits_apart;
        }
        if self.got_empty || !matches!(self.in_the_way(), Way::Free) {
            return None;
        }
        let mut places = self.places.used().iter();
        places.position(Option::is_none)
    }

    fn put(&mut self, frame: TxFrame<'_>, is_watched: bool) -> Option<Place> {
        let at = self.room()?;
        let request = match self.can.as_mut()?.transmit(frame) {
            Queued::Yes(request) => {
                // it took the element
                self.places.prepared = None;
                Some(request)
            }
            Queued::Full => return None,
            Queued::Refused(error) => {
                self.places.refusals.add(frame.id, error);
                self.is_up_to_date = false;
                None
            }
        };
        let entry = (self.places).entry(frame.id, frame.mark, request, is_watched);
        *self.places.fifo.get_mut(at)? = Some(entry);
        self.places.recount();
        Some(Place(at as u8)) // below `FRAMES`, see `STOP`
    }
}

impl<C: Controller, const FRAMES: usize, const STOP_BUFFER: bool> TakeBack
    for Fifo<'_, C, FRAMES, STOP_BUFFER>
{
    /// A longer FIFO isn't filled further than that, and a shorter one refuses frames earlier.
    const DEPTH: usize = Places::<C::Request, FRAMES>::DEPTH;

    fn waiting(&mut self) -> usize {
        self.update();
        self.open()
    }

    const HAS_STOP_BUFFER: bool = STOP_BUFFER;

    fn queue(&mut self, frame: TxFrame<'_>) -> bool {
        self.put(frame, false).is_some()
    }

    fn queue_watched(&mut self, frame: TxFrame<'_>) -> Option<Place> {
        self.put(frame, true)
    }

    fn queue_stop(&mut self, frame: TxFrame<'_>) -> Option<Place> {
        if !STOP_BUFFER {
            return self.put(frame, true);
        }
        self.update();
        let can = self.can.as_mut().filter(|can| can.is_on_bus())?;
        // the same erratum: also a frame that was cancelled is pending until its attempt ends
        if self.places.stop.is_some() || self.places.open() > 1 {
            return None;
        }
        let request = match can.transmit_stop(frame) {
            Queued::Yes(request) => Some(request),
            Queued::Full => return None,
            Queued::Refused(error) => {
                self.places.refusals.add(frame.id, error);
                self.is_up_to_date = false;
                None
            }
        };
        let stop = (self.places).entry(frame.id, frame.mark, request, true);
        self.places.stop = Some(stop);
        Some(Self::STOP)
    }

    fn cancel_stop(&mut self) {
        let Some(stop) = &mut self.places.stop else {
            return;
        };
        stop.is_cancelled = true;
        if let Some(can) = &mut self.can
            && stop.is_open()
        {
            can.cancel(stop.request.iter());
            self.is_up_to_date = false;
        }
    }

    fn take_back(&mut self, mut taken: impl FnMut(Place, Taken)) {
        assert!(
            self.places.armed.is_none(),
            "the hold calls an armed frame off first"
        );
        self.update();
        // a controller on its way to the configuration mode loses its frames there
        let Some(can) = &mut self.can else {
            return;
        };
        let open = self.places.used().iter().flatten();
        let open = open.filter(|e| e.is_open() && !e.is_cancelled);
        let mut requests = open.filter_map(|e| e.request.as_ref()).peekable();
        if requests.peek().is_none() {
            return;
        }
        if self.places.stop.is_none() {
            // two registers instead of 5 for each frame; the frames that were cancelled before are so again
            can.cancel_pending();
        } else {
            can.cancel(requests);
        }
        self.has_taken = true;
        self.is_up_to_date = false;
        can.taken_back(self.is_dropping);
        self.places.needs_empty = true;
        self.places.reads_before_empty = false;
        self.places.prepared = None;
        while let Some((at, entry)) = self.places.oldest() {
            entry.is_cancelled = true;
            entry.is_watched = true;
            entry.is_unread = true;
            let (id, mark) = (entry.id, entry.mark);
            taken(Place(at as u8), Taken { id, mark }); // below `FRAMES`, see `STOP`
        }
        self.places.recount();
    }

    /// Also while the frame is on the wire. `None` while the controller is stopped too: its message RAM can't be read then.
    fn read(&mut self, place: Place, data: &mut [u8]) -> Option<usize> {
        let slot = self.places.fifo.get_mut(usize::from(place.0))?;
        let entry = slot.as_mut().filter(|entry| entry.is_unread)?;
        let read = |can: &C| can.read(entry.request.as_ref()?, data);
        let len = self.can.as_ref().and_then(read);
        debug_assert!(len.is_some(), "no other frame took its element");
        self.forget(place);
        len
    }

    /// The one in the element of the next frame.
    fn read_first(&mut self) -> ReadFirst {
        if self.has_waited() {
            return ReadFirst::NotNow;
        }
        // While one of the cancelled frames hasn't ended, the index may point at it, and the look at it takes long. A
        // wrong index is no harm here: [Self::room] asks again once the FIFO is empty.
        if self.places.armed.is_some() || self.places.needs_empty && self.places.open() > 0 {
            return ReadFirst::Any;
        }
        match self.in_the_way() {
            Way::Blocked(place) => ReadFirst::At(place),
            Way::Free | Way::Unknown => ReadFirst::Any,
        }
    }

    fn forget(&mut self, place: Place) {
        let Some(slot) = self.places.fifo.get_mut(usize::from(place.0)) else {
            return;
        };
        if let Some(entry) = slot {
            entry.is_unread = false;
            if entry.is_told {
                *slot = None;
            }
        }
        self.places.recount();
    }

    /// Of a frame that wasn't cancelled, what the last [waiting](Self::waiting) or the start of the step saw.
    fn outcome(&mut self, place: Place) -> Option<Outcome> {
        if self.is_cancelled(place) {
            // it ends at once when it isn't on the wire
            self.is_up_to_date = false;
            self.update();
        }
        let slot = if place == Self::STOP {
            &mut self.places.stop
        } else {
            self.places.fifo.get_mut(usize::from(place.0))?
        };
        let entry = slot.as_mut().filter(|entry| !entry.is_told)?;
        let outcome = entry.outcome?;
        entry.is_told = true;
        // nobody reads one that was sent
        if outcome == Outcome::Sent || !entry.is_unread {
            *slot = None;
        }
        self.places.recount();
        Some(outcome)
    }

    fn has_outcomes(&self) -> bool {
        let is_untold = |stop: &Entry<_>| !stop.is_open() && !stop.is_told;
        self.places.counts().untold > 0
            || self.has_cancelled()
            || self.places.stop.as_ref().is_some_and(is_untold)
    }

    /// One that the controller refuses isn't counted here, but by [queue_watched](Self::queue_watched) in its slot.
    fn prepare(&mut self, frame: TxFrame<'_>) -> bool {
        self.places.prepared = None;
        let Some(at) = self.room() else {
            return false;
        };
        let prepared = self.can.as_mut().and_then(|can| can.prepare(frame));
        self.places.prepared = prepared.map(|written| Waiting {
            frame: written,
            at,
            id: frame.id,
            mark: frame.mark,
        });
        self.is_prepared()
    }

    /// The first access to the controller is the request. The next step enters the frame among the others.
    fn start(&mut self) -> Option<Place> {
        self.places.enter_started();
        let prepared = self.places.prepared.take()?;
        // one FIFO frame at a time beside the buffer, see `room`
        if !self.is_on_bus || STOP_BUFFER && self.places.open() > 0 {
            return None;
        }
        let request = self.can.as_mut()?.start(prepared.frame)?;
        self.places.started = Some(Started {
            request,
            at: prepared.at,
            id: prepared.id,
            mark: prepared.mark,
        });
        Some(Place(prepared.at as u8)) // below `FRAMES`, see `STOP`
    }

    fn is_prepared(&self) -> bool {
        self.places.prepared.is_some()
    }

    fn arm(&mut self, at: Instant) -> Arming {
        // as in `start`, which the hardware can't ask at the time of the slot
        if !self.is_on_bus || STOP_BUFFER && self.open() > 0 {
            return Arming::Later;
        }
        let (Some(can), Some(prepared)) = (&mut self.can, self.places.prepared.take()) else {
            return Arming::Never;
        };
        let (frame, spot) = prepared.split();
        match can.arm(frame, at) {
            Ok(frame) => {
                self.places.armed = Some(spot.with(frame));
                Arming::Armed
            }
            Err(frame) => {
                self.places.prepared = frame.map(|frame| spot.with(frame));
                Arming::Never
            }
        }
    }

    fn armed_started(&mut self) -> Option<Place> {
        self.look_at_hardware();
        self.places.by_hardware.take()
    }

    fn call_off(&mut self) -> Option<Place> {
        self.stop_hardware();
        self.places.by_hardware.take()
    }
}

/// How `request` ended, as [Hold](ww_device::can::hold::Hold) wants it. One that the configuration mode dropped wasn't
/// sent, as far as anybody can tell: receivers drop a repeat by its transfer count.
pub(super) fn outcome_of(request: &TxRequest) -> Option<Outcome> {
    match request.outcome() {
        Ok(None) => None,
        Ok(Some(outcome)) if outcome.is_sent() => Some(Outcome::Sent),
        Ok(Some(_)) | Err(_) => Some(Outcome::NotSent),
    }
}
