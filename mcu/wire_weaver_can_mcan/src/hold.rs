//! Holding a node's frames back for a schedule (TR-51), a stop that passes them (TR-53) and a limit on the age of a value
//! (TR-54), on the FDCAN: [McanHold] and its transmit half [McanHeldTx].
//!
//! `ww_device::can::hold` has the rules, and [places] what they need of the controller. Here is the lock around both,
//! the way from the interrupt to them, and the transmit half.
//!
//! A critical section copies one frame at most, as a stop or a slot waits for its end. A step only decides what becomes of
//! the frames; [Held::go_on] then moves one of them, and is called until none is left to move.

mod places;
#[cfg(test)]
mod tests;

use core::cell::RefCell;
#[cfg(not(feature = "slot-dma"))]
use core::convert::Infallible;
use core::future::{Future, poll_fn};
use core::pin::pin;
use core::task::{Context, Poll, Waker};
use core::time::Duration;

use canzone::{
    BusOffState, ConfigMode, ExtendedId, FdCan, FdCanInstance, Interrupts, NormalOperationMode,
    PreparedTx, TxBufferIdx, TxPending, TxRequest,
};
use embassy_sync::blocking_mutex::Mutex;
use embassy_sync::blocking_mutex::raw::CriticalSectionRawMutex;
use embassy_time::{Timer, with_timeout};
use ww_device::can::age::{Age, MaxAge, NoAge};
#[cfg(any(test, feature = "slot-dma"))]
use ww_device::can::hold::Arming;
use ww_device::can::hold::{
    CanHold, CanStop, Hold, Outcome, SlotCounts, SlotNumbers, StopCount, StopState, TxFrame,
};
use ww_device::can::{CanQueue, CanQueueState, CanTx, TxStamp};
use ww_device::{EmbassyClock, Instant};

#[cfg(feature = "slot-dma")]
use ww_si::Micros;

#[cfg(feature = "tx-waits")]
use crate::waits;
use crate::{Error, McanCan, McanRx, TxFormat, stamps, wakers};
use places::{Controller, DATA_LEN_MAX, Fifo, Places, Queued, Request};

/// How long the TX FIFO may say that it isn't empty after all its frames were taken back and have ended. Then the
/// controller is restarted. The FIFO needs a few clock cycles.
const STUCK_MAX: embassy_time::Duration = embassy_time::Duration::from_millis(1);

/// How long a critical section waits for the FIFO to tell that it is empty, after all its frames ended. On an STM32G0B1
/// and an STM32H725 it took 4 µs at most (`hil`). Later than that, the next change or the task looks again.
const LEVEL_WAIT_MAX: embassy_time::Duration = embassy_time::Duration::from_micros(10);

/// The limit of an [McanHold] on the age of a value: [NoAge], or a [MaxAge] on the clock of embassy-time, whose timer wakes
/// the driver when a value is too old.
pub trait HoldAge: Age<Due: Send> + Send + 'static {}

impl HoldAge for NoAge {}
impl HoldAge for MaxAge<EmbassyClock> {}

/// On how many buses the node sends each frame.
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
#[cfg_attr(feature = "defmt", derive(defmt::Format))]
pub enum Buses {
    /// On this one. Frames that wait outlast a bus-off, and the driver numbers the slots and stops.
    One,
    /// On several, with a `RedundantCan` over them. A bus-off drops the frames that wait, except a stop, as the other
    /// bus delivers them. Slots and stops come with their transfer count, which is the same on each bus.
    ///
    /// **Never without the `RedundantCan`.** A schedule also takes an array of [McanHeldTx], and that compiles, but then
    /// nobody numbers the slots: all of them go out with count 0, and receivers drop them as repeats.
    Several,
}

/// The frames that a controller holds back, a `static` of the firmware for [McanCan::split_held].
///
/// - `FRAMES` is how many it can keep: 3 more than the TX FIFO holds, so 6 on the STM32G0. On the H7 a longer FIFO is
///   filled with `FRAMES - 3` frames at most. With a stop buffer the FIFO takes one frame at a time, so 4 are enough.
/// - `LEN` is the longest data, 8 bytes or 64.
/// - `A` is a [MaxAge] or [NoAge], see `ww_device::can::age`.
/// - `STOP_BUFFER` is true for a stop with a dedicated TX buffer, see `McanCan::split_held_with_stop_buffer`.
///
/// ```ignore
/// static HOLD: McanHold<6, 8> = McanHold::new(Hold::new());
/// ```
pub struct McanHold<
    const FRAMES: usize,
    const LEN: usize,
    A: HoldAge = NoAge,
    const STOP_BUFFER: bool = false,
> {
    held: Mutex<CriticalSectionRawMutex, RefCell<Held<TxRequest, FRAMES, LEN, A, STOP_BUFFER>>>,
}

impl<const FRAMES: usize, const LEN: usize, A: HoldAge, const STOP_BUFFER: bool>
    McanHold<FRAMES, LEN, A, STOP_BUFFER>
{
    /// Around `hold`: `Hold::new()`, or `Hold::with_max_age(MaxAge::new(EmbassyClock, period))`.
    pub const fn new(hold: Hold<FRAMES, LEN, A>) -> Self {
        McanHold {
            held: Mutex::new(RefCell::new(Held::new(hold))),
        }
    }

    /// Runs `change` on the hold and the controller of `can` in one critical section.
    fn step<T>(
        &self,
        can: &McanCan,
        change: impl FnOnce(
            &mut Held<TxRequest, FRAMES, LEN, A, STOP_BUFFER>,
            Option<Port<'_>>,
        ) -> (T, IsFreed),
    ) -> T {
        let (result, is_freed) = can.can.lock(|state| {
            self.held.lock(|held| {
                let (mut state, mut held) = (state.borrow_mut(), held.borrow_mut());
                let stop_buffer = held.stop_buffer;
                let port = state.running().map(|controller| Port {
                    controller,
                    driver: can,
                    stop_buffer,
                });
                change(&mut held, port)
            })
        });
        if is_freed.0 {
            wakers(can.instance).tx.wake();
        }
        result
    }

    /// The most frames moved in one go. Each of them comes out of the controller and goes back once; the rest is for what
    /// other interrupts add meanwhile. What is left after that is moved at the next change, or by the receive half,
    /// which [Self::wake_to_tend] wakes for it.
    const MOVES_MAX: usize = 4 * FRAMES;

    /// Moves the frames that can go now, each in a critical section of its own. Whether more can go, after the most moves.
    fn go_on(&self, can: &McanCan) -> bool {
        go_on_while(true, Self::MOVES_MAX, || {
            self.step(can, |held, port| held.go_on(port))
        })
    }

    /// After the changes of the controller were taken: wakes the receive half when [Handler::tend] has something to do.
    /// `is_more` when the moves came to their limit. Whoever takes the changes calls this, as no interrupt tells them again.
    fn wake_to_tend(&self, can: &McanCan, is_more: bool) {
        if is_more || self.look(|held| held.is_due()) {
            wakers(can.instance).rx.wake();
        }
    }

    /// Without the controller.
    fn look<T>(&self, f: impl FnOnce(&mut Held<TxRequest, FRAMES, LEN, A, STOP_BUFFER>) -> T) -> T {
        self.held.lock(|held| f(&mut held.borrow_mut()))
    }
}

/// Calls `go_on` while there `is_more` to do, `moves_max` times at most. Whether there still is.
fn go_on_while(mut is_more: bool, moves_max: usize, mut go_on: impl FnMut() -> bool) -> bool {
    for _ in 0..moves_max {
        if !is_more {
            break;
        }
        is_more = go_on();
    }
    is_more
}

/// Whether the last held frame went back to the controller, so that new ones may follow.
struct IsFreed(bool);

/// What [McanHold] locks.
struct Held<
    R: Request,
    const FRAMES: usize,
    const LEN: usize,
    A: Age = NoAge,
    const STOP_BUFFER: bool = false,
> {
    hold: Hold<FRAMES, LEN, A>,
    places: Places<R, FRAMES>,
    /// `None` when the counts of level 6 and 7 come with the frames
    numbers: Option<SlotNumbers>,
    drops_at_bus_off: bool,
    stop_buffer: Option<TxBufferIdx>,
    /// At the last look
    is_on_bus: bool,
    times_off: u32,
    /// See [CanQueueState::unsent_at_off]
    unsent_at_off: Option<usize>,
    /// Woken once with the next change
    waker: Option<Waker>,
    /// When the receive half looks for a value that is too old
    looks_at: Option<Instant>,
    /// The task that its timer wakes then
    looks_waker: Option<Waker>,
    /// Since when [Fifo::is_stuck]
    stuck_since: Option<embassy_time::Instant>,
    restarts: u32,
    /// What the last [Self::try_send] needs before it is called again
    left: Left,
    /// The last [Self::go_on_unless] left something to do, see [Hold::has_left]
    has_left: bool,
}

/// Why a frame wasn't queued in the critical section that tried it.
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
enum Left {
    /// It was, or has to wait
    Nothing,
    /// The outcomes of other frames were read instead, or the frames were dropped as the bus went off
    Again,
    /// Values are too old and have to be dropped first
    Old,
}

/// What to do about a FIFO that doesn't get empty.
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
enum Stuck {
    No,
    /// Look again then
    LookAt(embassy_time::Instant),
    Restart,
}

impl<R: Request, const FRAMES: usize, const LEN: usize, A: Age, const STOP_BUFFER: bool>
    Held<R, FRAMES, LEN, A, STOP_BUFFER>
{
    const fn new(hold: Hold<FRAMES, LEN, A>) -> Self {
        Held {
            hold,
            places: Places::new(),
            numbers: Some(SlotNumbers::new()),
            drops_at_bus_off: false,
            stop_buffer: None,
            is_on_bus: true,
            times_off: 0,
            unsent_at_off: None,
            waker: None,
            looks_at: None,
            looks_waker: None,
            stuck_since: None,
            restarts: 0,
            left: Left::Nothing,
            has_left: false,
        }
    }

    /// Looks at the controller, runs `change` and wakes those who wait for room when nothing is held any more. `can` is
    /// `None` while the firmware has the controller stopped.
    fn step<C: Controller<Request = R>, T>(
        &mut self,
        can: Option<C>,
        change: impl FnOnce(
            &mut Hold<FRAMES, LEN, A>,
            &mut Option<SlotNumbers>,
            &mut Fifo<'_, C, FRAMES, STOP_BUFFER>,
        ) -> T,
    ) -> (T, IsFreed) {
        let was_free = self.hold.is_free();
        let was_on_bus = self.is_on_bus;
        let mut fifo = Fifo::new(can, &mut self.places);
        self.is_on_bus = fifo.is_on_bus();
        if was_on_bus && !self.is_on_bus {
            self.times_off = self.times_off.wrapping_add(1);
            // before they are dropped, and unknown when the firmware stopped the controller
            let counts = self.drops_at_bus_off && fifo.can.is_some();
            self.unsent_at_off = counts.then(|| self.hold.waiting(&mut fifo));
        }
        // also at the first look after it came back: a frame could have got in just as the controller stopped
        if self.drops_at_bus_off && !(was_on_bus && self.is_on_bus) {
            drop_waiting(&mut self.hold, &mut fifo);
        }
        let result = change(&mut self.hold, &mut self.numbers, &mut fifo);
        // it would be offered and refused again at each change
        if fifo.places.refusals.has_stop() {
            self.hold.drop_stop(&mut fifo);
        }
        drop(fifo);
        let is_freed = !was_free && self.hold.is_free();
        if is_freed || was_on_bus != self.is_on_bus {
            self.wake();
        }
        (result, IsFreed(is_freed))
    }

    fn wake(&mut self) {
        if let Some(waker) = self.waker.take() {
            waker.wake();
        }
    }

    /// After the driver stopped or started the controller. Whether a frame ended too, or the bus-off state changed.
    fn on_change<C: Controller<Request = R>>(&mut self, mut can: Option<C>) -> (bool, IsFreed) {
        // taken before the look, so that a change after it comes with an interrupt of its own
        let has_changed = can.as_mut().is_some_and(C::take_changed);
        // `go_on` does the rest
        let ((), is_freed) = self.step(can, |hold, _, fifo| hold.read_outcomes(fifo));
        if has_changed {
            self.wake();
        }
        (has_changed, is_freed)
    }

    /// In the interrupt: `None` when it came for a received frame only, which changes nothing here. Else whether to go on
    /// with [Self::go_on], which this did once.
    fn on_interrupt<C: Controller<Request = R>>(
        &mut self,
        mut can: Option<C>,
    ) -> (Option<bool>, IsFreed) {
        // taken before the look, as in `on_change`
        if !can.as_mut().is_some_and(C::take_changed) {
            return (None, IsFreed(false));
        }
        let (is_more, is_freed) = self.go_on_in_interrupt(can);
        self.wake();
        (Some(is_more), is_freed)
    }

    /// Reads the outcomes of the frames that ended, or waits until the TX FIFO tells that it is empty, or moves one frame, out
    /// of the controller or back into it, or does one step of dropping old values. False when there is nothing more to do
    /// right now.
    fn go_on<C: Controller<Request = R>>(&mut self, can: Option<C>) -> (bool, IsFreed) {
        self.go_on_unless(can, |_| false)
    }

    /// [Self::go_on] for the interrupt of the controller: leaves what [can wait](Hold::can_wait).
    fn go_on_in_interrupt<C: Controller<Request = R>>(
        &mut self,
        can: Option<C>,
    ) -> (bool, IsFreed) {
        self.go_on_unless(can, Hold::can_wait)
    }

    /// [Self::go_on]. Moves no frame when `is_left` says so, but reads the outcomes.
    fn go_on_unless<C: Controller<Request = R>>(
        &mut self,
        can: Option<C>,
        is_left: impl FnOnce(&Hold<FRAMES, LEN, A>) -> bool,
    ) -> (bool, IsFreed) {
        if can.is_none() {
            // a frame in it can't be read then, and waits until it was saved
            return (false, IsFreed(false));
        }
        let mut has_left = false;
        let result = self.step(can, |hold, _, fifo| {
            let is_done = if fifo.has_ended() {
                hold.read_outcomes(fifo);
                true
            } else if is_left(hold) {
                has_left = hold.has_left(fifo);
                false
            } else {
                fifo.wait_apart();
                hold.go_on(fifo) || fifo.got_empty()
            };
            // with nothing held and no old value, another look finds nothing
            is_done && (!hold.is_free() || hold.has_old())
        });
        self.has_left = has_left;
        result
    }

    /// Queues a frame of the server, false when it has to wait. An error when the controller can never send it. `None`
    /// when this only read the outcomes of frames that ended, or found values that are too old: then call
    /// [Self::tries_again] and this once more, each in a critical section of its own.
    fn try_send<C: Controller<Request = R>>(
        &mut self,
        can: Option<C>,
        frame: TxFrame<'_>,
    ) -> (Result<Option<bool>, Error>, IsFreed) {
        let mut left = Left::Nothing;
        let tried = self.step(can, |hold, numbers, fifo| {
            if fifo.has_taken() {
                // the bus went off, and the frames that waited were dropped
                left = Left::Again;
                return Ok(None);
            }
            if fifo.has_ended() {
                hold.read_outcomes(fifo);
                left = Left::Again;
                return Ok(None);
            }
            let mut queued_as = frame.id;
            let mut queue = |id| {
                queued_as = id;
                let is_queued = hold.try_send_step(fifo, TxFrame { id, ..frame });
                if is_queued.is_none() {
                    left = Left::Old;
                }
                is_queued == Some(true)
            };
            let is_queued = match numbers {
                Some(numbers) => numbers.number(frame.id, queue),
                None => queue(frame.id),
            };
            match fifo.places.refusals.of(queued_as) {
                Some(error) => Err(error),
                None => Ok((left == Left::Nothing).then_some(is_queued)),
            }
        });
        self.left = left;
        if matches!(tried.0, Ok(Some(true))) {
            // the count was without this frame
            self.unsent_at_off = None;
        }
        tried
    }

    /// Whether to call [Self::try_send] again at once. Does a step of dropping old values before when it needs one.
    fn tries_again<C: Controller<Request = R>>(&mut self, can: Option<C>) -> (bool, IsFreed) {
        match core::mem::replace(&mut self.left, Left::Nothing) {
            Left::Nothing => (false, IsFreed(false)),
            Left::Again => (true, IsFreed(false)),
            Left::Old => {
                // an interrupt may have done it meanwhile, and a stopped controller gives no frame back
                self.step(can, |hold, _, fifo| hold.tidy_step(fifo) || !hold.has_old())
            }
        }
    }

    /// Keeps a stop, which [Self::go_on] then gives to the controller, or puts it into its buffer at once. False when it
    /// can't be kept or the controller can never send it.
    fn send_stop<C: Controller<Request = R>>(
        &mut self,
        can: Option<C>,
        frame: TxFrame<'_>,
    ) -> (bool, IsFreed) {
        self.step(can, |hold, numbers, fifo| {
            let is_kept = hold.send_stop(fifo, frame, numbers.as_mut());
            is_kept && !fifo.places.refusals.has_stop()
        })
    }

    fn send_slot<C: Controller<Request = R>>(
        &mut self,
        can: Option<C>,
        frame: TxFrame<'_>,
    ) -> ((), IsFreed) {
        self.step(can, |hold, numbers, fifo| {
            let mut send = |id| {
                hold.send_slot(fifo, TxFrame { id, ..frame });
                true
            };
            match numbers {
                Some(numbers) => numbers.number(frame.id, send),
                None => send(frame.id),
            };
        })
    }

    /// Keeps the frame of the next slot, with the next count. [Self::go_on] then writes it into the controller.
    fn prepare_slot<C: Controller<Request = R>>(
        &mut self,
        can: Option<C>,
        frame: TxFrame<'_>,
    ) -> ((), IsFreed) {
        self.step(can, |hold, numbers, fifo| {
            let mut prepare = |id| hold.prepare_slot(fifo, TxFrame { id, ..frame });
            match numbers {
                Some(numbers) => numbers.number(frame.id, prepare),
                None => prepare(frame.id),
            };
        })
    }

    /// Requests the frame of [Self::prepare_slot], false when the controller doesn't have it. The next step does the rest.
    fn request_slot<C: Controller<Request = R>>(&mut self, can: Option<C>) -> (bool, IsFreed) {
        let mut fifo =
            Fifo::<_, FRAMES, STOP_BUFFER>::at_once(can, &mut self.places, self.is_on_bus);
        (self.hold.request_slot(&mut fifo), IsFreed(false))
    }

    /// Starts the frame of [Self::prepare_slot], false when there is none. It comes at the time of the slot, so nothing is
    /// looked at before.
    fn start_slot<C: Controller<Request = R>>(&mut self, can: Option<C>) -> (bool, IsFreed) {
        let mut fifo =
            Fifo::<_, FRAMES, STOP_BUFFER>::at_once(can, &mut self.places, self.is_on_bus);
        (self.hold.start_slot(&mut fifo), IsFreed(false))
    }

    /// Has hardware request the frame of [Self::prepare_slot] at `at`, when it can.
    #[cfg(any(test, feature = "slot-dma"))]
    fn arm_slot<C: Controller<Request = R>>(
        &mut self,
        can: Option<C>,
        at: Instant,
    ) -> (Arming, IsFreed) {
        self.step(can, |hold, _, fifo| hold.arm_slot(fifo, at))
    }

    /// Whether the hardware requested the frame of [Self::arm_slot]. Where it didn't, it never will. Nothing is looked at
    /// before, as in [Self::request_slot], which comes next.
    #[cfg(any(test, feature = "slot-dma"))]
    fn is_slot_started<C: Controller<Request = R>>(&mut self, can: Option<C>) -> (bool, IsFreed) {
        let mut fifo =
            Fifo::<_, FRAMES, STOP_BUFFER>::at_once(can, &mut self.places, self.is_on_bus);
        (self.hold.is_slot_started(&mut fifo), IsFreed(false))
    }

    /// The controller is about to leave the bus: stops the hardware, and enters the frame that it requested before.
    #[cfg(any(test, feature = "slot-dma"))]
    fn stop_hardware<C: Controller<Request = R>>(&mut self, can: C) {
        Fifo::<_, FRAMES, STOP_BUFFER>::at_once(Some(can), &mut self.places, self.is_on_bus)
            .stop_hardware();
    }

    fn state<C: Controller<Request = R>>(&mut self, can: Option<C>) -> (CanQueueState, IsFreed) {
        let is_error_passive = can.as_ref().map(C::is_error_passive);
        let (waiting, is_freed) = self.step(can, |hold, _, fifo| hold.waiting(fifo));
        let state = CanQueueState {
            waiting,
            on_bus: self.is_on_bus,
            is_error_passive,
            times_off: self.times_off,
            unsent_at_off: self.unsent_at_off,
        };
        (state, is_freed)
    }

    /// Whether every frame of the server went out or was dropped. Those that were dropped still count as waiting in
    /// [Self::state] until a later one goes out, which may never happen.
    fn is_empty<C: Controller<Request = R>>(&mut self, can: Option<C>) -> (bool, IsFreed) {
        self.step(can, |hold, _, fifo| {
            hold.waiting(fifo) == 0 || hold.has_only_dropped(fifo)
        })
    }

    /// When the next value is too old, and whether the receive half has to look earlier than it knows: queueing a value is
    /// no change of the controller.
    fn next_old(&self) -> (Option<Instant>, bool) {
        let next = self.hold.next_old();
        let is_earlier = next.is_some_and(|next| self.looks_at.is_none_or(|at| next < at));
        (next, is_earlier)
    }

    /// Whether the receive half has to look after the hold, once the interrupt did its part. It is woken for one of these, and
    /// not for a frame that just went out:
    ///
    /// - **The FIFO** didn't tell yet that it is empty. No interrupt comes when it does, or when it never does and the
    ///   controller has to be restarted: only a timer of a task finds that ([Self::stuck]).
    /// - **A value** gets too old before the timer of the receive half ends. Nothing else happens at that time on a bus that
    ///   is busy. A value has no such time while its attempt ends for a stop or a hold, so the timer may be off by then.
    /// - **Work of a hold** that the interrupt left to the tasks ([Hold::can_wait]). The interrupt of the schedule does it too,
    ///   but maybe only at the slot, which is late then.
    ///
    /// Frames that wait for room need no task: the interrupt of the frame before them moves them.
    fn is_due(&self) -> bool {
        !self.is_fifo_fine() || self.has_left || self.next_old().1
    }

    /// Whether the receive half has nothing to do for the task of `waker`: no frame is held, the FIFO works, and no value
    /// is too old before the timer of that task ends. The task polls it for each received frame.
    fn is_quiet(&mut self, waker: &Waker) -> bool {
        if !self.is_fifo_fine() || !self.hold.is_free() {
            return false;
        }
        let Some(next) = self.hold.next_old() else {
            // or the next value would seem to be waited for
            self.looks_at = None;
            return true;
        };
        let is_in_time =
            |at: Instant| at <= next && embassy_time::Instant::now() < embassy_instant(at);
        self.looks_at.is_some_and(is_in_time)
            && (self.looks_waker.as_ref()).is_some_and(|of| of.will_wake(waker))
    }

    /// When the receive half has to look next, for a timer of the task of `waker`.
    fn look_again(&mut self, waker: &Waker) -> Option<Instant> {
        self.looks_at = self.next_old().0;
        if self.looks_at.is_some() {
            match &mut self.looks_waker {
                Some(old) => old.clone_from(waker),
                none => *none = Some(waker.clone()),
            }
        }
        self.looks_at
    }

    /// Whether [Self::stuck] has nothing to look at.
    const fn is_fifo_fine(&self) -> bool {
        !self.places.needs_empty() && self.stuck_since.is_none()
    }

    /// Whether the FIFO is stuck at `now` ([Fifo::is_stuck]), and since when.
    fn stuck<C: Controller<Request = R>>(
        &mut self,
        can: Option<C>,
        now: embassy_time::Instant,
    ) -> (Stuck, IsFreed) {
        let (is_stuck, is_freed) = self.step(can, |hold, _, fifo| {
            // the FIFO may have become empty without an interrupt
            hold.on_change(fifo);
            fifo.is_stuck()
        });
        if !is_stuck {
            self.stuck_since = None;
            return (Stuck::No, is_freed);
        }
        let until = *self.stuck_since.get_or_insert(now) + STUCK_MAX;
        if now < until {
            return (Stuck::LookAt(until), is_freed);
        }
        self.stuck_since = None;
        self.restarts = self.restarts.saturating_add(1);
        (Stuck::Restart, is_freed)
    }

    /// Reads one frame that was taken back out of the controller, before that goes to its configuration mode.
    fn save<C: Controller<Request = R>>(&mut self, can: C) -> (bool, IsFreed) {
        self.step(Some(can), |hold, _, fifo| hold.save(fifo))
    }

    /// The controller is in its configuration mode, which cleared its queue. canzone saved the outcomes before that: a
    /// frame that was sent isn't sent again.
    fn forget<C: Controller<Request = R>>(&mut self, can: Option<C>) -> ((), IsFreed) {
        let result = self.step(can, |hold, _, fifo| {
            hold.on_change(fifo);
            hold.reset();
        });
        self.places.clear();
        self.stuck_since = None;
        result
    }
}

/// [Hold::drop_waiting]. The controller learns that these frames won't come back.
fn drop_waiting<
    C: Controller,
    const FRAMES: usize,
    const LEN: usize,
    A: Age,
    const BUFFER: bool,
>(
    hold: &mut Hold<FRAMES, LEN, A>,
    fifo: &mut Fifo<'_, C, FRAMES, BUFFER>,
) {
    fifo.is_dropping = true;
    hold.drop_waiting(fifo);
    fifo.is_dropping = false;
}

/// Whether `is` gets true within `wait_max`. `now` counts whole ticks, so with a slow one it may take two of them.
fn is_soon(
    wait_max: embassy_time::Duration,
    mut now: impl FnMut() -> embassy_time::Instant,
    mut is: impl FnMut() -> bool,
) -> bool {
    if is() {
        return true;
    }
    let start = now();
    loop {
        // before the look, so that the last one comes after the whole wait
        let is_over = now().saturating_duration_since(start) > wait_max;
        if is() {
            return true;
        }
        if is_over {
            return false;
        }
    }
}

/// A controller in normal operation, for [Fifo].
struct Port<'a> {
    controller: &'a mut FdCan<NormalOperationMode>,
    driver: &'a McanCan,
    #[cfg_attr(
        not(feature = "h7"),
        expect(dead_code, reason = "the lite cores have no dedicated TX buffers")
    )]
    stop_buffer: Option<TxBufferIdx>,
}

impl Port<'_> {
    fn queued(result: Result<TxRequest, canzone::Error>) -> Queued<TxRequest> {
        match result {
            Ok(request) => Queued::Yes(request),
            // the put index is late after a request or a cancellation
            Err(canzone::Error::TxQueueFull | canzone::Error::TxBufferPending) => Queued::Full,
            Err(error) => Queued::Refused(error.into()),
        }
    }

    /// Whether every frame needs a marker from the bookkeeping of the waits, which numbers them as they are queued. A frame
    /// that is prepared would get its number too early.
    fn has_waits(&self) -> bool {
        #[cfg(feature = "tx-waits")]
        let has_waits = waits::is_running(self.driver.instance);
        #[cfg(not(feature = "tx-waits"))]
        let has_waits = false;
        has_waits
    }
}

impl Controller for Port<'_> {
    type Request = TxRequest;
    type Pending<'p>
        = TxPending<'p>
    where
        Self: 'p;

    fn is_on_bus(&self) -> bool {
        self.controller.bus_off_state() == BusOffState::OnBus
    }

    fn is_error_passive(&self) -> bool {
        self.controller.is_error_passive()
    }

    fn is_fifo_empty(&self) -> bool {
        is_soon(LEVEL_WAIT_MAX, embassy_time::Instant::now, || {
            self.controller.tx_fifo_is_empty()
        })
    }

    fn transmit(&mut self, frame: TxFrame<'_>) -> Queued<TxRequest> {
        let header = match self.driver.header(frame.id, frame.mark) {
            Ok(header) => header,
            Err(error) => return Queued::Refused(error),
        };
        #[cfg(not(feature = "tx-waits"))]
        let queued = self.controller.transmit(header, frame.data);
        #[cfg(feature = "tx-waits")]
        let queued = waits::Call::single(self.driver.instance, frame.id, frame.mark).transmit(
            self.controller,
            header,
            frame.data,
        );
        Self::queued(queued)
    }

    #[cfg(feature = "h7")]
    fn transmit_stop(&mut self, frame: TxFrame<'_>) -> Queued<TxRequest> {
        let Some(buffer) = self.stop_buffer else {
            return Queued::Refused(canzone::Error::TxBufferIndexOutOfRange.into());
        };
        let mut header = match self.driver.header(frame.id, frame.mark) {
            Ok(header) => header,
            Err(error) => return Queued::Refused(error),
        };
        // the markers belong to the waits then, which don't know this buffer
        if cfg!(feature = "tx-waits") {
            header.marker = None;
        }
        Self::queued((self.controller).write_tx_buffer_pend(buffer, header, frame.data))
    }

    /// Never called: no hold for these chips has a stop buffer.
    #[cfg(not(feature = "h7"))]
    fn transmit_stop(&mut self, _frame: TxFrame<'_>) -> Queued<TxRequest> {
        Queued::Refused(canzone::Error::TxBufferIndexOutOfRange.into())
    }

    fn prepare(&mut self, frame: TxFrame<'_>) -> Option<PreparedTx> {
        if self.has_waits() {
            return None;
        }
        let header = self.driver.header(frame.id, frame.mark).ok()?;
        self.controller.prepare_transmit(header, frame.data).ok()
    }

    fn start(&mut self, prepared: PreparedTx) -> Option<TxRequest> {
        self.controller.start_transmit_at_once(prepared).ok()
    }

    #[cfg(feature = "slot-dma")]
    fn arm(
        &mut self,
        prepared: PreparedTx,
        at: Instant,
    ) -> Result<canzone::ArmedTx, Option<PreparedTx>> {
        if self.driver.slot_dma(|_| ()).is_none() {
            return Err(Some(prepared));
        }
        let Ok(armed) = self.controller.arm_transmit(prepared) else {
            return Err(None);
        };
        let (register, bits) = (armed.request_register(), armed.request_bits());
        let is_armed = self.driver.slot_dma(|dma| dma.arm(register, bits, at));
        if is_armed == Some(true) {
            Ok(armed)
        } else {
            Err(self.controller.call_off_transmit(armed).ok())
        }
    }

    #[cfg(feature = "slot-dma")]
    fn has_requested(&self) -> bool {
        self.driver.slot_dma(|dma| dma.has_written()) == Some(true)
    }

    #[cfg(feature = "slot-dma")]
    fn stop_hardware(&mut self) -> bool {
        self.driver.slot_dma(|dma| dma.stop()) == Some(true)
    }

    #[cfg(feature = "slot-dma")]
    fn requested(&mut self, armed: canzone::ArmedTx) -> Option<TxRequest> {
        self.controller.armed_transmit_started(armed).ok()
    }

    #[cfg(feature = "slot-dma")]
    fn release(&mut self, armed: canzone::ArmedTx) -> Option<PreparedTx> {
        self.controller.call_off_transmit(armed).ok()
    }

    #[cfg(not(feature = "slot-dma"))]
    fn arm(
        &mut self,
        prepared: PreparedTx,
        _at: Instant,
    ) -> Result<Infallible, Option<PreparedTx>> {
        Err(Some(prepared))
    }

    #[cfg(not(feature = "slot-dma"))]
    fn has_requested(&self) -> bool {
        false
    }

    #[cfg(not(feature = "slot-dma"))]
    fn stop_hardware(&mut self) -> bool {
        false
    }

    #[cfg(not(feature = "slot-dma"))]
    fn requested(&mut self, armed: Infallible) -> Option<TxRequest> {
        match armed {}
    }

    #[cfg(not(feature = "slot-dma"))]
    fn release(&mut self, armed: Infallible) -> Option<PreparedTx> {
        match armed {}
    }

    fn pending(&self) -> TxPending<'_> {
        self.controller.tx_pending()
    }

    fn cancel_pending(&mut self) {
        self.controller.cancel_pending();
    }

    fn cancel<'r>(&mut self, requests: impl Iterator<Item = &'r TxRequest>) {
        let is_own = self.controller.cancel_all(requests);
        debug_assert!(is_own.is_ok(), "the requests are of this controller");
    }

    #[cfg(feature = "tx-waits")]
    fn taken_back(&mut self, is_dropped: bool) {
        if is_dropped {
            waits::cancelled(self.driver.instance);
        } else {
            waits::taken_back(self.driver.instance);
        }
    }

    fn read(&self, request: &TxRequest, data: &mut [u8]) -> Option<usize> {
        let (_, len) = self.controller.read_tx_frame(request, data).ok()?;
        Some(len)
    }

    fn take_changed(&mut self) -> bool {
        let changes = Interrupts::TX_COMPLETED
            .union(Interrupts::TX_CANCELLATION_FINISHED)
            .union(Interrupts::BUS_OFF);
        !self.controller.take_interrupt_flags(changes).is_empty()
    }

    fn outcome(request: &TxRequest) -> Option<Outcome> {
        places::outcome_of(request)
    }
}

/// What the driver tells the hold of a controller, without its sizes.
trait Handler: Sync {
    /// After the driver stopped or started the controller.
    fn on_change(&self, can: &McanCan);
    /// In the interrupt. Whether a frame ended, or the controller left the bus or came back. Wakes the receive half when
    /// [Self::tend] has something to do after that.
    fn on_interrupt(&self, can: &McanCan) -> bool;
    /// Every frame of the server went out or was dropped.
    fn is_empty(&self, can: &McanCan) -> bool;
    /// `controller` is about to leave the bus, in the critical section of this call. No DMA starts a frame after it.
    #[cfg(feature = "slot-dma")]
    fn stop_hardware(&self, can: &McanCan, controller: &mut FdCan<NormalOperationMode>);
    /// `controller`, which was taken out of `can`, is about to go to its configuration mode.
    fn save(&self, can: &McanCan, controller: &mut FdCan<NormalOperationMode>);
    /// The controller is in its configuration mode.
    fn forget(&self, can: &McanCan);
    /// Moves frames that can go, drops old values, looks after the FIFO, and has the task of `cx` woken to look again.
    fn tend(&self, can: &McanCan, cx: &mut Context<'_>);
    /// Restarts a controller whose FIFO is stuck.
    fn unstick(&self, can: &McanCan, cx: &mut Context<'_>);
}

impl<const FRAMES: usize, const LEN: usize, A: HoldAge, const STOP_BUFFER: bool> Handler
    for McanHold<FRAMES, LEN, A, STOP_BUFFER>
{
    fn on_change(&self, can: &McanCan) {
        let has_changed = self.step(can, |held, port| held.on_change(port));
        let is_more = self.go_on(can);
        self.wake_to_tend(can, is_more);
        if has_changed {
            // the interrupt doesn't see this change any more
            let wakers = wakers(can.instance);
            wakers.tx.wake();
            wakers.idle.wake();
        }
    }

    fn on_interrupt(&self, can: &McanCan) -> bool {
        let Some(is_more) = self.step(can, |held, port| held.on_interrupt(port)) else {
            return false;
        };
        let is_more = go_on_while(is_more, Self::MOVES_MAX, || {
            // moving all of them takes longer than a FIFO of 3 received frames needs to fill
            crate::read_all_frames(can.instance);
            self.step(can, |held, port| held.go_on_in_interrupt(port))
        });
        self.wake_to_tend(can, is_more);
        true
    }

    fn is_empty(&self, can: &McanCan) -> bool {
        self.step(can, |held, port| held.is_empty(port))
    }

    #[cfg(feature = "slot-dma")]
    fn stop_hardware(&self, can: &McanCan, controller: &mut FdCan<NormalOperationMode>) {
        self.look(|held| {
            let stop_buffer = held.stop_buffer;
            held.stop_hardware(Port {
                controller,
                driver: can,
                stop_buffer,
            });
        });
    }

    fn save(&self, can: &McanCan, controller: &mut FdCan<NormalOperationMode>) {
        // each move takes one of the frames out
        for _ in 0..FRAMES {
            let (is_more, is_freed) = self.look(|held| {
                let port = Port {
                    controller: &mut *controller,
                    driver: can,
                    stop_buffer: held.stop_buffer,
                };
                held.save(port)
            });
            if is_freed.0 {
                wakers(can.instance).tx.wake();
            }
            if !is_more {
                break;
            }
        }
    }

    fn forget(&self, can: &McanCan) {
        self.step(can, |held, port| held.forget(port));
    }

    fn tend(&self, can: &McanCan, cx: &mut Context<'_>) {
        if self.look(|held| held.is_quiet(cx.waker())) {
            return;
        }
        self.unstick(can, cx);
        self.go_on(can);
        if !A::USED {
            return;
        }
        if let Some(next) = self.look(|held| held.look_again(cx.waker())) {
            wake_at(embassy_instant(next), cx);
        }
    }

    fn unstick(&self, can: &McanCan, cx: &mut Context<'_>) {
        if self.look(|held| held.is_fifo_fine()) {
            return;
        }
        let now = embassy_time::Instant::now();
        match self.step(can, |held, port| held.stuck(port, now)) {
            Stuck::No => {}
            Stuck::LookAt(at) => wake_at(at, cx),
            Stuck::Restart => can.restart(),
        }
    }
}

/// The task of `cx` is woken at `at`. What is due then is looked up with the next poll.
fn wake_at(at: embassy_time::Instant, cx: &mut Context<'_>) {
    let _ = pin!(Timer::at(at)).poll(cx);
}

/// `at` is on the [EmbassyClock], see [HoldAge].
fn embassy_instant(at: Instant) -> embassy_time::Instant {
    embassy_time::Instant::from_micros(at.as_micros())
}

/// A controller and its hold.
type Pair = (&'static McanCan, &'static dyn Handler);

/// The controllers with a hold, one place per FDCAN instance (H7 has three). A static because the interrupt handler has
/// nothing else to reach them through: it only knows its instance.
static HOLDS: [Mutex<CriticalSectionRawMutex, RefCell<Option<Pair>>>; 3] =
    [const { Mutex::new(RefCell::new(None)) }; 3];

fn with_hold(instance: FdCanInstance, f: impl FnOnce(&'static McanCan, &'static dyn Handler)) {
    let pair = HOLDS[instance as usize].lock(|pair| *pair.borrow());
    if let Some((can, hold)) = pair {
        f(can, hold);
    }
}

/// After the driver stopped or started the controller. Does nothing for one without a hold, as the other functions here.
pub(crate) fn on_change(instance: FdCanInstance) {
    with_hold(instance, |can, hold| hold.on_change(can));
}

/// In the interrupt. False when it came for nothing but a received frame, true for a controller without a hold, where
/// nobody looks.
pub(crate) fn on_interrupt(instance: FdCanInstance) -> bool {
    let mut has_changed = true;
    with_hold(instance, |can, hold| has_changed = hold.on_interrupt(can));
    has_changed
}

/// With each poll of the receive half.
pub(crate) fn tend(instance: FdCanInstance, cx: &mut Context<'_>) {
    with_hold(instance, |can, hold| hold.tend(can, cx));
}

pub(crate) fn is_empty(instance: FdCanInstance) -> bool {
    let mut is_empty = true;
    with_hold(instance, |can, hold| is_empty = hold.is_empty(can));
    is_empty
}

/// `controller` is about to leave the bus or to come back: no DMA starts a frame after this call, and one that a DMA
/// started before is known. Call it in the critical section that takes the controller, before anything else.
#[cfg(feature = "slot-dma")]
pub(crate) fn stop_hardware(instance: FdCanInstance, controller: &mut FdCan<NormalOperationMode>) {
    with_hold(instance, |can, hold| hold.stop_hardware(can, controller));
}

/// Reads the frames that were taken back out of `controller`, before it goes to its configuration mode.
pub(crate) fn save(instance: FdCanInstance, controller: &mut FdCan<NormalOperationMode>) {
    with_hold(instance, |can, hold| hold.save(can, controller));
}

/// The controller is in its configuration mode.
pub(crate) fn forget(instance: FdCanInstance) {
    with_hold(instance, |can, hold| hold.forget(can));
}

/// Whether a frame of `format` can have `len` data bytes.
fn is_frame_len(format: TxFormat, len: usize) -> bool {
    match format {
        TxFormat::Classic => len <= 8,
        TxFormat::Fd { .. } => matches!(len, 0..=8 | 12 | 16 | 20 | 24 | 32 | 48 | 64),
    }
}

/// The longest data that a hold of `len` bytes gives to a controller that sends `format`.
fn data_len_max(format: TxFormat, len: usize) -> usize {
    match format {
        TxFormat::Classic => len.min(8),
        TxFormat::Fd { .. } => len.min(DATA_LEN_MAX),
    }
}

/// Panics when a TX element with room for `element` bytes is too short for the frames of a hold of `len` bytes.
fn assert_element_len(element: usize, format: TxFormat, len: usize) {
    assert!(
        element >= data_len_max(format, len),
        "a TX element of the message RAM layout is shorter than the frames of the hold"
    );
}

impl McanCan {
    /// The halves of a controller whose waiting frames can be held back for a schedule, and that sends a stop before
    /// them, instead of [McanCan::split]. `hold` keeps the frames, and works for one controller.
    ///
    /// A stop takes the frames that wait out of the TX FIFO, goes in first, and they follow it. A frame that is on the wire
    /// when the stop comes ends its attempt before. On the STM32H7 `McanCan::split_held_with_stop_buffer` leaves the
    /// frames where they are when it can.
    ///
    /// Call it once. The bus needs a [GOOD_AFTER](crate::GOOD_AFTER) as without a hold: the halves bring the controller
    /// back after a bus-off.
    ///
    /// # Panics
    ///
    /// The TX elements of the message RAM layout are shorter than the longest frame: `LEN` bytes, or 8 with
    /// [TxFormat::Classic]. The controller would refuse such a frame. On the STM32G0 they always fit.
    pub fn split_held<const FRAMES: usize, const LEN: usize, A: HoldAge>(
        &'static self,
        hold: &'static McanHold<FRAMES, LEN, A>,
        buses: Buses,
    ) -> (McanHeldTx<FRAMES, LEN, A>, McanRx<'static>) {
        self.split_with(hold, None, buses)
    }

    /// [McanCan::split_held] with `stop`, a dedicated TX buffer of the message RAM layout that nothing else uses. The
    /// controller sends the buffer with the lowest identifier next, so a stop there passes the TX FIFO by itself.
    ///
    /// ES0491 Rev 9, 2.22.2 "Tx FIFO messages inverted under specific buffer usage and priority setting": "Two
    /// consecutive messages from the Tx FIFO may be inverted in the transmit sequence" when the "FDCAN uses both a
    /// dedicated Tx buffer and a Tx FIFO" and "the messages contained in the Tx buffer have a higher internal CAN
    /// priority". The workaround used is the first one, "Ensure that only one Tx FIFO element is pending for
    /// transmission at any time". On such a layout canzone keeps to it always, so frames of a burst go into the
    /// controller one by one, each in the interrupt of the one before.
    ///
    /// The STM32G0 has no dedicated buffers beside its FIFO.
    ///
    /// # Panics
    ///
    /// As [McanCan::split_held]: the elements of the buffer and the FIFO have one length.
    #[cfg(feature = "h7")]
    pub fn split_held_with_stop_buffer<const FRAMES: usize, const LEN: usize, A: HoldAge>(
        &'static self,
        hold: &'static McanHold<FRAMES, LEN, A, true>,
        stop: TxBufferIdx,
        buses: Buses,
    ) -> (McanHeldTx<FRAMES, LEN, A, true>, McanRx<'static>) {
        self.split_with(hold, Some(stop), buses)
    }

    fn split_with<const FRAMES: usize, const LEN: usize, A: HoldAge, const STOP_BUFFER: bool>(
        &'static self,
        hold: &'static McanHold<FRAMES, LEN, A, STOP_BUFFER>,
        stop_buffer: Option<TxBufferIdx>,
        buses: Buses,
    ) -> (McanHeldTx<FRAMES, LEN, A, STOP_BUFFER>, McanRx<'static>) {
        if let Some(element) = self.lock(|can| can.tx_data_len_max()) {
            assert_element_len(element, self.format, LEN);
        }
        hold.held.lock(|held| {
            let mut held = held.borrow_mut();
            held.stop_buffer = stop_buffer;
            held.drops_at_bus_off = buses == Buses::Several;
            held.numbers = (buses == Buses::One).then(SlotNumbers::new);
        });
        let pair: Pair = (self, hold);
        HOLDS[self.instance as usize].lock(|place| place.replace(Some(pair)));
        self.lock(|can| can.enable_interrupts(Interrupts::TX_CANCELLATION_FINISHED));
        (McanHeldTx { can: self, hold }, McanRx { can: self })
    }
}

/// The transmit half of a controller with an [McanHold], from [McanCan::split_held].
///
/// Copies are handles of one controller: one for the server's `CanSink` or the `RedundantCan`, one for the interrupt of
/// the schedule, one for an interrupt that sends a stop. None of the calls of [CanHold], [CanStop] and [CanQueue] waits, so
/// an interrupt of every priority can make them. Each takes critical sections that copy one frame at most.
pub struct McanHeldTx<
    const FRAMES: usize,
    const LEN: usize,
    A: HoldAge = NoAge,
    const STOP_BUFFER: bool = false,
> {
    can: &'static McanCan,
    hold: &'static McanHold<FRAMES, LEN, A, STOP_BUFFER>,
}

impl<const FRAMES: usize, const LEN: usize, A: HoldAge, const STOP_BUFFER: bool> Copy
    for McanHeldTx<FRAMES, LEN, A, STOP_BUFFER>
{
}

impl<const FRAMES: usize, const LEN: usize, A: HoldAge, const STOP_BUFFER: bool> Clone
    for McanHeldTx<FRAMES, LEN, A, STOP_BUFFER>
{
    fn clone(&self) -> Self {
        *self
    }
}

impl<const FRAMES: usize, const LEN: usize, const STOP_BUFFER: bool>
    McanHeldTx<FRAMES, LEN, MaxAge<EmbassyClock>, STOP_BUFFER>
{
    /// Values dropped so far because they were too old, wrapping.
    pub fn values_dropped(&self) -> u32 {
        self.with_hold(|hold| hold.values_dropped().get())
    }
}

impl<const FRAMES: usize, const LEN: usize, A: HoldAge, const STOP_BUFFER: bool>
    McanHeldTx<FRAMES, LEN, A, STOP_BUFFER>
{
    /// Drops the values that are too old now, and says when the next one is. The server's task does it by itself, but as
    /// late as a handler keeps it busy. A firmware that needs it on time calls this in an interrupt of its own then.
    pub fn drop_old(&self) -> Option<Instant> {
        self.hold.go_on(self.can);
        self.hold.look(|held| held.next_old().0)
    }

    /// How often the controller was restarted because its TX FIFO wasn't empty after all frames were taken back, since
    /// the start.
    pub fn restarts(&self) -> u32 {
        (self.hold.held).lock(|held| held.borrow().restarts)
    }

    /// How often the TX FIFO didn't tell within 10 µs that it is empty, after all frames were taken back and had ended,
    /// since the start. The frames that wait went back later then, and a slot may have been late.
    pub fn late_levels(&self) -> u32 {
        (self.hold.held).lock(|held| held.borrow().places.late_levels())
    }

    /// Frames that the controller refused because it can never send them, since the start. [CanTx::send] and
    /// [CanStop::send_stop] tell it for a frame that goes to the controller at once. One that was held, a slot, or a stop
    /// with [Buses::Several] is dropped later, and only this count tells it. It stays 0 unless the message RAM layout has
    /// no TX FIFO, or the buffer for the stop is one of another controller.
    pub fn refused(&self) -> u32 {
        (self.hold.held).lock(|held| held.borrow().places.refusals.count())
    }

    /// [McanCan::reconfigure] for a node that gets another node id. The frames that still wait after the send timeout
    /// are dropped, as another node may have the old id by now. A stop is kept, and `id` gives it its new identifier.
    pub async fn reconfigure_as<T>(
        &self,
        id: impl FnMut(u32) -> u32,
        f: impl FnOnce(&mut FdCan<ConfigMode>) -> Result<T, Error>,
    ) -> Result<T, Error> {
        let configure = |can: &mut FdCan<ConfigMode>| {
            self.change(|hold, fifo| {
                drop_waiting(hold, fifo);
                hold.readdress_stops(id);
            });
            f(can)
        };
        self.can.reconfigure(configure).await
    }

    fn change<T>(
        &self,
        change: impl FnOnce(
            &mut Hold<FRAMES, LEN, A>,
            &mut Fifo<'_, Port<'_>, FRAMES, STOP_BUFFER>,
        ) -> T,
    ) -> T {
        self.hold.step(self.can, |held, port| {
            held.step(port, |hold, _, fifo| change(hold, fifo))
        })
    }

    /// Without the controller.
    fn with_hold<T>(&self, f: impl FnOnce(&mut Hold<FRAMES, LEN, A>) -> T) -> T {
        self.hold.look(|held| f(&mut held.hold))
    }

    /// Moves the frames that can go, for a caller that nobody stands above. With [Buses::Several] that is the
    /// `RedundantCan`: it calls this half in a critical section, which a loop would make longer.
    fn go_on_alone(&self) {
        if !self.hold.look(|held| held.drops_at_bus_off) {
            self.hold.go_on(self.can);
        }
    }

    /// [Hold] takes no longer frame, and the controller no other length.
    fn check(&self, id: u32, data: &[u8]) -> Result<(), Error> {
        ExtendedId::new(id).ok_or(Error::Identifier)?;
        if data.len() > LEN || !is_frame_len(self.can.format, data.len()) {
            return Err(canzone::Error::WrongDataSize.into());
        }
        Ok(())
    }

    /// Queues a frame that was checked, false when it has to wait.
    fn queue(&self, frame: TxFrame<'_>) -> Result<bool, Error> {
        // each further try comes after a frame that ended, and the controller has only a few
        loop {
            if self.with_hold(|hold| !hold.is_free()) {
                // the frames that were held go first
                self.go_on_alone();
            }
            let tried = (self.hold).step(self.can, |held, port| held.try_send(port, frame))?;
            let Some(is_queued) = tried else {
                // the `RedundantCan` masks interrupts around this, and asks by itself
                if self.hold.look(|held| held.drops_at_bus_off) || !self.asks_again() {
                    return Ok(false);
                }
                continue;
            };
            if is_queued {
                self.set_timer();
            }
            return Ok(is_queued);
        }
    }

    /// See [CanQueue::tries_again].
    fn asks_again(&self) -> bool {
        (self.hold).step(self.can, |held, port| held.tries_again(port))
    }

    /// Has the receive half look when the next value is too old.
    fn set_timer(&self) {
        if !A::USED {
            return;
        }
        let (_, is_earlier) = self.hold.look(|held| held.next_old());
        if is_earlier {
            wakers(self.can.instance).rx.wake();
        }
    }
}

/// The interrupt of a schedule. After each step it calls [go_on](CanHold::go_on) until that returns false.
impl<const FRAMES: usize, const LEN: usize, A: HoldAge, const STOP_BUFFER: bool> CanHold
    for McanHeldTx<FRAMES, LEN, A, STOP_BUFFER>
{
    #[cfg(feature = "slot-servo")]
    const STAMPS_SLOTS: bool = true;

    #[cfg(feature = "slot-dma")]
    const ARMS_SLOTS: bool = true;
    /// Measured on the STM32G0B1 and the STM32H725 in a loopback, the same on both.
    #[cfg(feature = "slot-dma")]
    const ARMED_AHEAD: Micros<u32> = Micros::new(2);

    const READS_RECEIVED: bool = true;

    #[cfg(feature = "slot-servo")]
    fn take_slot_start(&mut self, _bus: usize) -> Option<TxStamp> {
        stamps::take_slot(self.can.instance)
    }

    fn read_received(&mut self) -> bool {
        crate::received::read_frame(self.can.instance)
    }

    fn hold(&mut self) {
        self.change(|hold, fifo| hold.hold(fifo));
    }

    fn go_on(&mut self) -> bool {
        self.hold.step(self.can, |held, port| held.go_on(port))
    }

    fn drop_held(&mut self, is: impl FnMut(TxFrame<'_>) -> bool) -> bool {
        self.change(|hold, fifo| hold.drop_held(fifo, is))
    }

    /// [go_on](CanHold::go_on) then writes the frame into the TX FIFO, again when a stop took its element. With
    /// `McanCan::with_tx_waits` the frame is written in its slot instead: the numbers that tell the waits apart are given
    /// as the frames are queued.
    fn prepare_slot(&mut self, frame: TxFrame<'_>) {
        (self.hold).step(self.can, |held, port| held.prepare_slot(port, frame));
    }

    /// After [McanCan::with_slot_dma], and [Arming::Never] without. The critical section writes about 10 registers of the
    /// timer and the DMA.
    #[cfg(feature = "slot-dma")]
    fn arm_slot(&mut self, at: Instant) -> Arming {
        (self.hold).step(self.can, |held, port| held.arm_slot(port, at))
    }

    #[cfg(feature = "slot-dma")]
    fn is_slot_started(&mut self) -> bool {
        (self.hold).step(self.can, |held, port| held.is_slot_started(port))
    }

    /// One register write, and what canzone does for it.
    fn request_slot(&mut self) -> bool {
        (self.hold).step(self.can, |held, port| held.request_slot(port))
    }

    /// One register write starts the frame. When nothing was prepared, it is sent as with [send_slot](Self::send_slot).
    fn start_slot(&mut self, frame: TxFrame<'_>) {
        if !(self.hold).step(self.can, |held, port| held.start_slot(port)) {
            self.send_slot(frame);
        }
    }

    /// A frame that the controller can't send counts as dropped.
    fn send_slot(&mut self, frame: TxFrame<'_>) {
        (self.hold).step(self.can, |held, port| held.send_slot(port, frame));
    }

    fn close(&mut self) {
        self.change(|hold, fifo| hold.close(fifo));
    }

    fn release(&mut self) {
        self.change(|hold, fifo| hold.release(fifo));
        self.set_timer();
    }

    fn is_held(&mut self) -> bool {
        !self.with_hold(|hold| hold.is_free())
    }

    fn slots(&mut self, _bus: usize) -> SlotCounts {
        self.change(|hold, fifo| hold.count_slots(fifo))
    }
}

/// A stop, also from an interrupt.
impl<const FRAMES: usize, const LEN: usize, A: HoldAge, const STOP_BUFFER: bool> CanStop
    for McanHeldTx<FRAMES, LEN, A, STOP_BUFFER>
{
    fn send_stop(&mut self, frame: TxFrame<'_>) -> bool {
        if self.check(frame.id, frame.data).is_err() {
            return false;
        }
        // what refuses one stop refuses all, so it doesn't matter whose it is
        let refused = || self.hold.look(|held| held.places.refusals.stops());
        let refused_before = refused();
        let is_kept = (self.hold).step(self.can, |held, port| held.send_stop(port, frame));
        self.go_on_alone();
        is_kept && refused() == refused_before
    }

    /// With [Buses::One] the calls that need it do it by themselves.
    fn move_one(&mut self) -> bool {
        self.go_on()
    }

    fn stop(&mut self) -> StopState {
        self.change(|hold, fifo| hold.stop(fifo))
    }

    fn drop_stop(&mut self) {
        self.change(|hold, fifo| hold.drop_stop(fifo));
        self.go_on_alone();
    }
}

impl<const FRAMES: usize, const LEN: usize, A: HoldAge, const STOP_BUFFER: bool> CanTx
    for McanHeldTx<FRAMES, LEN, A, STOP_BUFFER>
{
    type Error = Error;
    const IS_SCHEDULED: bool = true;
    const DROPS_OLD: bool = A::USED;

    /// Waits for room and for the end of a hold, then queues the frame. When that takes longer than the send timeout, which
    /// has to be longer than a block, drops all frames that wait but a stop and fails with [Error::SendTimeout].
    async fn send(&mut self, id: u32, data: &[u8], mark: Option<u8>) -> Result<(), Error> {
        self.send_frame(id, data, mark, false).await
    }

    /// [Self::send]. A value that is too old before there is room is dropped.
    async fn send_frame(
        &mut self,
        id: u32,
        data: &[u8],
        mark: Option<u8>,
        is_value: bool,
    ) -> Result<(), Error> {
        self.check(id, data)?;
        let (this, can) = (*self, self.can);
        let frame = TxFrame { id, data, mark };
        this.with_hold(|hold| hold.next_is_value(is_value));
        let sent = poll_fn(|cx| {
            // before the look, so that a change in between still wakes this task
            wakers(can.instance).tx.register(cx.waker());
            can.keep_on_bus(cx);
            this.hold.unstick(can, cx);
            match this.queue(frame) {
                Ok(true) => return Poll::Ready(Ok(())),
                Ok(false) => {}
                Err(error) => return Poll::Ready(Err(error)),
            }
            if this.with_hold(Hold::drop_if_old) {
                return Poll::Ready(Ok(()));
            }
            if can.is_stopped() {
                return Poll::Ready(Err(Error::OffBus));
            }
            if let Some(at) = this.with_hold(|hold| hold.old_at()) {
                wake_at(embassy_instant(at), cx);
            }
            Poll::Pending
        });
        match with_timeout(can.send_timeout, sent).await {
            Ok(result) => result,
            Err(_) => {
                this.change(|hold, fifo| drop_waiting(hold, fifo));
                Err(Error::SendTimeout)
            }
        }
    }

    fn set_age(&mut self, age: Duration) {
        self.with_hold(|hold| hold.set_age(age));
    }

    fn stamps_tx(&self) -> bool {
        stamps::is_running(self.can.instance)
    }

    fn take_tx_stamp(&mut self) -> Option<TxStamp> {
        stamps::take(self.can.instance)
    }
}

/// For one of several buses, after [McanCan::split_held] with [Buses::Several].
impl<const FRAMES: usize, const LEN: usize, A: HoldAge, const STOP_BUFFER: bool> CanQueue
    for McanHeldTx<FRAMES, LEN, A, STOP_BUFFER>
{
    fn try_send(&mut self, id: u32, data: &[u8], mark: Option<u8>) -> Result<bool, Error> {
        self.check(id, data)?;
        self.queue(TxFrame { id, data, mark })
    }

    fn tries_again(&mut self) -> bool {
        self.asks_again()
    }

    /// The frames that are held wait too. A stop isn't counted.
    fn state(&mut self) -> CanQueueState {
        (self.hold).step(self.can, |held, port| held.state(port))
    }

    fn cancel_waiting(&mut self) {
        self.change(|hold, fifo| drop_waiting(hold, fifo));
    }

    /// The controller gives all frames back, and the interrupt puts the newest ones into it again, one by one.
    fn cancel_all_but(&mut self, newest: usize) -> bool {
        self.change(|hold, fifo| hold.drop_all_but(fifo, newest));
        true
    }

    /// Give it the waker of the task itself, see `McanRedundantTx`.
    fn wake_on_change(&mut self, waker: &Waker) {
        self.hold
            .held
            .lock(|held| match &mut held.borrow_mut().waker {
                Some(old) => old.clone_from(waker),
                none => *none = Some(waker.clone()),
            });
        self.can.keep_on_bus(&mut Context::from_waker(waker));
    }

    fn next_is_value(&mut self, is_value: bool) {
        self.with_hold(|hold| hold.next_is_value(is_value));
    }

    fn drop_if_old(&mut self) -> bool {
        self.with_hold(Hold::drop_if_old)
    }

    fn has_only_dropped(&mut self) -> bool {
        self.change(|hold, fifo| hold.has_only_dropped(fifo))
    }

    const KEEPS_STOP: bool = true;

    fn delivered_stop(&mut self) -> Option<StopCount> {
        self.change(|hold, fifo| hold.delivered_stop(fifo))
    }

    fn limit_stops(
        &mut self,
        delivered: Option<StopCount>,
        now: Instant,
        window: Duration,
    ) -> bool {
        self.change(|hold, fifo| hold.limit_stops(fifo, delivered, now, window))
    }
}
