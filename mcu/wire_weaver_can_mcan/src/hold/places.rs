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

use canzone::TxRequest;
use ww_device::can::hold::{Outcome, Place, TakeBack, TxFrame};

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
    /// The last stop in this step
    stop: Option<Error>,
    /// The last other frame in this step, by its identifier
    frame: Option<(u32, Error)>,
}

impl Refusals {
    const fn new() -> Self {
        Refusals {
            count: 0,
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

    pub(super) const fn count(&self) -> u32 {
        self.count
    }
}

/// What [Fifo] needs of a controller that is not stopped.
pub(super) trait Controller {
    /// Names one frame that was queued.
    type Request;

    /// Neither bus-off nor on its way back from it.
    fn is_on_bus(&self) -> bool;
    /// Whether every element of the TX FIFO is free, by the FIFO's own count. Waits a few microseconds for it.
    fn is_fifo_empty(&self) -> bool;
    fn transmit(&mut self, frame: TxFrame<'_>) -> Queued<Self::Request>;
    /// Puts a frame into the buffer for the stop.
    fn transmit_stop(&mut self, frame: TxFrame<'_>) -> Queued<Self::Request>;
    /// Requests that haven't ended, in the FIFO and in the buffer for the stop.
    fn pending(&self) -> usize;
    /// Cancels every request that hasn't ended.
    fn cancel_pending(&mut self);
    /// Cancels all `requests` at once. One on the wire ends its attempt.
    fn cancel<'r>(&mut self, requests: impl Iterator<Item = &'r Self::Request>)
    where
        Self::Request: 'r;
    /// All frames of the FIFO were taken back. They are sent again later, unless `is_dropped`.
    fn taken_back(&mut self, _is_dropped: bool) {}
    /// Reads a frame back that was queued and not replaced yet: its identifier and the length of its data.
    fn read(&self, request: &Self::Request, data: &mut [u8; DATA_LEN_MAX]) -> Option<(u32, usize)>;
    /// Whether a frame ended, or the controller left the bus or came back, since the last call.
    fn take_changed(&mut self) -> bool;
    /// How a request ended, `None` while it is open. The controller may be stopped.
    fn outcome(request: &Self::Request) -> Option<Outcome>;
}

/// A frame in the controller, or one whose outcome nobody read yet.
struct Entry<R> {
    /// `None` for one that the controller refused
    request: Option<R>,
    mark: Option<u8>,
    /// Counts up with each frame, to tell the oldest one
    number: u32,
    /// Its outcome will be asked for
    is_watched: bool,
    is_cancelled: bool,
    outcome: Option<Outcome>,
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

/// The frames of one controller. `FRAMES` is that of the hold; the FIFO uses [Fifo::DEPTH](TakeBack::DEPTH) of them.
pub(super) struct Places<R, const FRAMES: usize> {
    fifo: [Option<Entry<R>>; FRAMES],
    stop: Option<Entry<R>>,
    next_number: u32,
    /// Frames were taken back, and the FIFO wasn't seen empty since
    needs_empty: bool,
    /// How often the FIFO didn't tell in time that it is empty, since the start
    late_levels: u32,
    /// It didn't in this step
    is_level_late: bool,
    pub(super) refusals: Refusals,
}

impl<R, const FRAMES: usize> Places<R, FRAMES> {
    pub(super) const fn new() -> Self {
        Places {
            fifo: [const { None }; FRAMES],
            stop: None,
            next_number: 0,
            needs_empty: false,
            late_levels: 0,
            is_level_late: false,
            refusals: Refusals::new(),
        }
    }

    /// A new step of the hold: what was refused before is told by now.
    fn start_step(&mut self) {
        self.refusals.stop = None;
        self.refusals.frame = None;
        self.is_level_late = false;
    }

    pub(super) const fn late_levels(&self) -> u32 {
        self.late_levels
    }

    /// The controller went through its configuration mode, and every outcome was read or is of no interest.
    pub(super) fn clear(&mut self) {
        self.fifo = [const { None }; FRAMES];
        self.stop = None;
        self.needs_empty = false;
    }

    /// Frames in the FIFO, with the one on the wire.
    fn open(&self) -> usize {
        self.fifo.iter().flatten().filter(|e| e.is_open()).count()
    }

    fn entry(&mut self, frame: TxFrame<'_>, request: Option<R>, is_watched: bool) -> Entry<R> {
        let number = self.next_number;
        self.next_number = number.wrapping_add(1);
        Entry {
            request,
            mark: frame.mark,
            number,
            is_watched,
            is_cancelled: false,
            outcome: None,
        }
    }

    /// The oldest frame of the FIFO that wasn't cancelled.
    fn oldest(&mut self) -> Option<(usize, &mut Entry<R>)> {
        let next = self.next_number;
        let open = self.fifo.iter_mut().enumerate();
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
}

impl<'a, C: Controller, const FRAMES: usize, const STOP_BUFFER: bool>
    Fifo<'a, C, FRAMES, STOP_BUFFER>
{
    /// The [Place] of the buffer for the stop, behind those of the FIFO.
    const STOP: Place = {
        assert!(
            FRAMES > PASSING,
            "room for the FIFO beside a stop, a slot and a sync"
        );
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
    /// only when fewer requests are pending than frames are open here: only this module queues frames.
    fn update(&mut self) {
        let open = self.open();
        if open == 0 || self.can.as_ref().is_some_and(|can| can.pending() == open) {
            return;
        }
        let places = self.places.fifo.iter_mut();
        for place in places.chain([&mut self.places.stop]) {
            let Some(entry) = place else {
                continue;
            };
            entry.refresh::<C>();
            if !entry.is_open() && !entry.is_watched {
                *place = None;
            }
        }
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
        };
        fifo.cancel_again();
        fifo
    }

    /// Cancels the cancelled frames again that still have a request, so that no bus-off can bring one back.
    fn cancel_again(&mut self) {
        self.update();
        let Some(can) = &mut self.can else {
            return;
        };
        let places = self.places.fifo.iter().chain([&self.places.stop]);
        let cancelled = places.flatten().filter(|e| e.is_open() && e.is_cancelled);
        let mut requests = cancelled.filter_map(|e| e.request.as_ref()).peekable();
        if requests.peek().is_some() {
            can.cancel(requests);
        }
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

    fn put(&mut self, frame: TxFrame<'_>, is_watched: bool) -> Option<Place> {
        self.update();
        if !self.is_on_bus() {
            return None;
        }
        let open = self.places.open();
        // ES0491 Rev 9, 2.22.2: "only one Tx FIFO element is pending for transmission at any time"
        if open > 0 && self.places.stop.as_ref().is_some_and(Entry::is_open) {
            return None;
        }
        if self.places.needs_empty {
            if open > 0 || !self.is_fifo_empty() {
                return None;
            }
            self.places.needs_empty = false;
        }
        let mut places = self.places.fifo.iter().take(Self::DEPTH);
        let at = places.position(Option::is_none)?;
        let request = match self.can.as_mut()?.transmit(frame) {
            Queued::Yes(request) => Some(request),
            Queued::Full => return None,
            Queued::Refused(error) => {
                self.places.refusals.add(frame.id, error);
                None
            }
        };
        let entry = self.places.entry(frame, request, is_watched);
        *self.places.fifo.get_mut(at)? = Some(entry);
        Some(Place(at as u8)) // below `FRAMES`, see `STOP`
    }
}

impl<C: Controller, const FRAMES: usize, const STOP_BUFFER: bool> TakeBack
    for Fifo<'_, C, FRAMES, STOP_BUFFER>
{
    /// A longer FIFO isn't filled further than that, and a shorter one refuses frames earlier.
    const DEPTH: usize = FRAMES - PASSING;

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
                None
            }
        };
        self.places.stop = Some(self.places.entry(frame, request, true));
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
        }
    }

    fn take_back(&mut self, mut taken: impl FnMut(Place, TxFrame<'_>)) {
        self.update();
        // a controller on its way to the configuration mode loses its frames there
        let Some(can) = &mut self.can else {
            return;
        };
        let open = self.places.fifo.iter().flatten();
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
        can.taken_back(self.is_dropping);
        self.places.needs_empty = true;
        let mut data = [0; DATA_LEN_MAX];
        while let Some((at, entry)) = self.places.oldest() {
            entry.is_cancelled = true;
            let request = entry.request.as_ref();
            let Some((id, len)) = request.and_then(|request| can.read(request, &mut data)) else {
                // not to happen: the element is written again only by a later frame
                debug_assert!(false, "a frame that waits can be read back");
                entry.is_watched = false;
                continue;
            };
            entry.is_watched = true;
            let frame = TxFrame {
                id,
                data: data.get(..len).unwrap_or(&data),
                mark: entry.mark,
            };
            taken(Place(at as u8), frame); // below `FRAMES`, see `STOP`
        }
    }

    /// Of a frame that wasn't cancelled, what the last [waiting](Self::waiting) or the start of the step saw.
    fn outcome(&mut self, place: Place) -> Option<Outcome> {
        if self.is_cancelled(place) {
            // it ends at once when it isn't on the wire
            self.update();
        }
        let slot = if place == Self::STOP {
            &mut self.places.stop
        } else {
            self.places.fifo.get_mut(usize::from(place.0))?
        };
        let outcome = slot.as_ref()?.outcome?;
        *slot = None;
        Some(outcome)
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
