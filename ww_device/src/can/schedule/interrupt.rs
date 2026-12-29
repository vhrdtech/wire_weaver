//! The timer interrupt of a schedule: the hold, the slots and the release of each cycle.

use ww_chorus::schedule::{LATE_START, Micros};
use ww_chorus::time::Reading;
use ww_link::can::FD_FRAME_LEN;

#[cfg(not(feature = "slot-servo"))]
use super::no_servo::Servo;
#[cfg(feature = "slot-servo")]
use super::servo::Servo;
use super::{Filled, NoSlotCounts, Own, Schedule, Sending, SlotCounting};
use crate::can::hold::{Arming, CanHold, TxFrame};
use crate::time::Instant;

/// How much too early a step may run, in µs: two clocks that count whole µs differ by that much.
const EARLY: i64 = 2;

/// How long after the time given to [CanHold::arm_slot] the interrupt of the slot comes, in µs. It may run [EARLY], and
/// the hardware needs its time: an interrupt that finds the frame not started starts it itself.
const ARMED_WAKE: u64 = 5;

const _: () = assert!(
    ARMED_WAKE > EARLY as u64 + 1,
    "the hardware has a µs at least"
);

/// How long the counts of a slot take until that was measured, in µs. Not less than on a small controller, so that they
/// delay not even the first slots.
const COUNTS_TAKE: u64 = 300;

/// The shortest time between two frames that a hold takes back, in µs. An interrupt sooner than [EARLY] would run on.
const PAUSE_MIN: u64 = 10;

/// `micros` after `at`. A `Duration` takes a division, which is long on a small controller.
const fn after(at: Instant, micros: u64) -> Instant {
    Instant::from_micros(at.as_micros().saturating_add(micros))
}

/// `micros` before `at`.
const fn before(at: Instant, micros: Micros<u32>) -> Instant {
    Instant::from_micros(at.as_micros().saturating_sub(micros.get() as u64))
}

/// How long before its slot a frame is prepared, unless [SlotInterrupt::with_lead] says otherwise.
pub const LEAD_DEFAULT: Micros<u32> = Micros::new(300);

/// How much earlier than a slot its interrupt comes, and how much earlier the driver is told to start the frame. In
/// between, the interrupt waits. For [SlotInterrupt::with_start].
#[derive(Copy, Clone, Debug, Default, PartialEq, Eq)]
#[cfg_attr(feature = "defmt", derive(defmt::Format))]
pub struct SlotStart {
    /// Longer than the time from the timer's match to the call of the driver, with all that delays the interrupt. The
    /// CPU does nothing else but more urgent interrupts for the rest of it, once for each slot of the node.
    pub wake_ahead: Micros<u32>,
    /// The shortest time from the call of the driver to the start of the frame on an idle bus, or less. With more, the
    /// frame starts before its slot.
    ///
    /// With the feature `slot-servo` that is only the value to begin with, and 0 will do: the interrupt then measures the
    /// time for each bus. It keeps this value on a bus whose driver gives it no timestamps.
    pub start_ahead: Micros<u32>,
}

impl SlotStart {
    /// The interrupt comes at the slot and doesn't wait.
    pub const AT_SLOT: Self = SlotStart {
        wake_ahead: Micros::new(0),
        start_ahead: Micros::new(0),
    };
}

/// How far the shared time may go back for the cycle to go on, in µs. Its clock slews, so more than that is a jump.
const BACK_MAX: u64 = 1_000;

/// How long a driver takes at most to read a received frame of each bus, in µs for one bus. A frame that the CPU starts
/// comes first when it is due within that time.
pub(super) const READ_TAKES: u64 = 50;

/// The most received frames of each bus read in one go: those of a controller with room for 3, and one that came
/// meanwhile.
const READS_MAX: usize = 4;

/// The most slots of a node.
pub(super) const OWN_MAX: usize = 64;

/// The timer of a [SlotInterrupt], one channel of a hardware timer that runs on the server's clock.
pub trait SlotTimer {
    /// The longest wait the timer can be set to. A 16-bit counter of µs wraps after 65 ms, and one with a longer wait
    /// passes it more than once: take less than half of that.
    const WAIT_MAX: Micros<u32>;

    /// The time now, on the clock of the server ([Clock](crate::Clock)) and of the CAN controller's timestamps.
    fn now(&mut self) -> Instant;

    /// Raises the interrupt at `at`, in place of the time set before: at once when that is now or over. `at` is at most
    /// [Self::WAIT_MAX] after the last [now](Self::now).
    fn wake_at(&mut self, at: Instant);

    /// Returns at `at`, or at once when that is over. It is called with [SlotInterrupt::with_start] only, and `at` is at
    /// most the time given there after the last [now](Self::now).
    ///
    /// By itself it asks [now](Self::now) again and again, so it returns up to one such call late. A timer whose counter is
    /// read faster than its clock should wait for the count.
    fn wait_until(&mut self, at: Instant) {
        while self.now() < at {
            core::hint::spin_loop();
        }
    }
}

/// Which clock the cycles are counted by.
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
enum Line {
    Shared,
    /// The node's own one, as long as there is no shared time
    Own,
}

/// Something to do in a cycle, in the order it is done.
#[derive(Copy, Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
struct Step {
    /// µs since the start of the cycle
    at: u32,
    order: u8,
}

/// The orders of the steps at one time. Those of a slot have its number added, the last two twice: a slot is prepared
/// and sent before the next one is prepared.
mod order {
    pub(super) const HOLD: u8 = 0;
    pub(super) const RING: u8 = 1;
    pub(super) const PREPARE: u8 = 65;
    pub(super) const SEND: u8 = 66;
    pub(super) const CLOSE: u8 = u8::MAX;
}

const _: () = {
    assert!(
        OWN_MAX <= (order::PREPARE - order::RING) as usize,
        "an order for each ring"
    );
    assert!(
        2 * OWN_MAX <= (order::CLOSE - order::PREPARE) as usize,
        "two orders for each slot"
    );
};

/// The next slot of the node, once it is prepared.
#[derive(Copy, Clone, Debug)]
struct Next {
    n: usize,
    step: Step,
    /// When it starts, on the node's own clock
    at: Instant,
    /// When its interrupt comes, on the same clock
    wake: Instant,
    /// The end of the block, on the same clock
    until: Instant,
    filled: Filled,
    /// When the hardware is to start it, on the same clock
    hardware: Instant,
    /// Whether the hardware does. After [Arming::Later] the driver sees to that by itself when it can
    arming: Arming,
}

/// The hold takes the waiting frames back, and the interrupt gives way between two of them.
#[derive(Copy, Clone, Debug)]
struct TakingBack {
    /// When the rest is taken back at once, on the node's own clock: some time before the first slot is prepared
    until: Instant,
}

/// A frame that went out in its slot, and isn't counted yet.
#[derive(Copy, Clone, Debug)]
struct Uncounted {
    n: usize,
    number: u32,
    /// The buses that were told too late, a bit for each
    late: u32,
    /// The next frame was prepared before this one was counted
    is_put_off: bool,
}

/// The time of an interrupt.
#[derive(Copy, Clone)]
struct Now<'a> {
    /// On the node's own clock
    now: Instant,
    /// µs since the start of the cycle
    offset: u32,
    reading: Option<&'a Reading>,
}

impl Now<'_> {
    /// When the cycle is `at` µs old, on the node's own clock.
    fn own_time(&self, at: u32) -> Instant {
        let Some(ahead) = at.checked_sub(self.offset).map(Micros::new) else {
            let ago = u64::from(self.offset - at);
            return Instant::from_micros(self.now.as_micros().saturating_sub(ago));
        };
        let ahead = self
            .reading
            .map_or(ahead, |reading| reading.local_span(ahead));
        after(self.now, ahead.get().into())
    }
}

#[derive(Copy, Clone, Debug)]
struct Cycle {
    line: Line,
    /// When it started, µs of its clock
    start: u64,
    /// The last step that was done
    done: Option<Step>,
    /// The last slot that was sent before all else. Steps of an earlier time may still be due then.
    sent: Option<Step>,
    in_slots: bool,
    is_held: bool,
}

/// The timer interrupt of a [Schedule], from [Schedule::interrupt].
///
/// The interrupt handler of the timer calls [on_interrupt](Self::on_interrupt), and the firmware once at the start: that
/// sets the first wake-up.
pub struct SlotInterrupt<
    C,
    T,
    const OWN: usize = { super::OWN_DEFAULT },
    K: SlotCounting = NoSlotCounts,
> {
    schedule: &'static Schedule<OWN, K>,
    can: C,
    timer: T,
    cycle: Option<Cycle>,
    /// When it was to run next
    due: Instant,
    lead: Micros<u32>,
    start: SlotStart,
    servo: Servo,
    /// From the hold until all frames are back
    taking_back: Option<TakingBack>,
    next: Option<Next>,
    /// With [CanHold::ARMS_SLOTS] only: the next frame is prepared before the last one is counted
    uncounted: Option<Uncounted>,
    /// How long the counts of the last frame took, in µs
    counts_take: u64,
    /// The frame of `next`
    data: [u8; FD_FRAME_LEN],
}

impl<C: CanHold, T: SlotTimer, const OWN: usize, K: SlotCounting> SlotInterrupt<C, T, OWN, K> {
    pub(super) const fn new(schedule: &'static Schedule<OWN, K>, can: C, timer: T) -> Self {
        const { assert!(T::WAIT_MAX.get() > 0, "a timer that can wait") };
        const { assert!(C::BUSES <= K::BUSES, "`EachSlot<BUSES>` for every bus") };
        const { assert!(C::BUSES <= u32::BITS as usize, "a bit for every bus") };
        const { assert!(C::BUSES <= Servo::BUSES, "8 buses with `slot-servo`") };
        SlotInterrupt {
            schedule,
            can,
            timer,
            cycle: None,
            due: Instant::from_micros(0),
            lead: LEAD_DEFAULT,
            start: SlotStart::AT_SLOT,
            servo: Servo::new(SlotStart::AT_SLOT, C::ARMED_AHEAD),
            taking_back: None,
            next: None,
            uncounted: None,
            counts_take: COUNTS_TAKE,
            data: [0; FD_FRAME_LEN],
        }
    }

    /// Prepares the frame of a slot `lead` before the slot, 300 µs ([LEAD_DEFAULT]) without this call. It has to be
    /// longer than all that delays the interrupt and the time it needs to fill the frame and give it to the driver of
    /// each bus.
    ///
    /// A value that is set after that goes out in the next cycle. Of two own slots closer together than `lead`, the
    /// second one is prepared right after the first one started, so it is late when the time between them is too short
    /// for that.
    #[must_use]
    pub const fn with_lead(mut self, lead: Micros<u32>) -> Self {
        self.lead = lead;
        self
    }

    /// Runs the interrupt before each slot and waits in it for the time to start the frame, so that neither the way into
    /// the interrupt nor what delays it a little moves the frame. Without this call it is [SlotStart::AT_SLOT].
    ///
    /// Where the driver has hardware that starts a frame ([CanHold::arm_slot]), that does so [CanHold::ARMED_AHEAD] before
    /// the slot. The interrupt then comes after it and doesn't wait. Both values are for the frames that the hardware
    /// doesn't take.
    ///
    /// Measure both values on the chip: first with a `start_ahead` of 0, where the smallest distance of a frame from its
    /// slot is the `start_ahead` to take. The wait holds up all interrupts that are not more urgent.
    ///
    /// # Panics
    ///
    /// `start_ahead` is longer than `wake_ahead`.
    #[must_use]
    pub const fn with_start(mut self, start: SlotStart) -> Self {
        assert!(
            start.start_ahead.get() <= start.wake_ahead.get(),
            "a frame starts after its interrupt came"
        );
        self.start = start;
        self.servo = Servo::new(start, C::ARMED_AHEAD);
        self
    }

    /// Does what is due, and sets the timer for the next step. One that comes too early or too often does no harm.
    ///
    /// Don't call it inside a critical section, as with a `critical_section::Mutex` around the [SlotInterrupt]: the
    /// function of a stop then waits for all of it, however high its interrupt is. Let the handler own the
    /// [SlotInterrupt], as the [example](super) does. The driver masks interrupts by itself, for each step.
    pub fn on_interrupt(&mut self) {
        let from = self.timer.now();
        let mut now = from;
        let waits = self.start != SlotStart::AT_SLOT;
        // before everything else, the shared time too: what the slot needs is known since it was prepared
        let is_due = |next: &Next| {
            now.as_micros() + EARLY as u64 >= next.wake.as_micros() && now < next.until
        };
        if let Some(next) = self.next.filter(is_due)
            && !self.arms_now(&next, now)
        {
            let is_armed = next.is_armed::<C>();
            let mut told = None;
            if C::ARMS_SLOTS && next.arming == Arming::Later {
                // asking the driver took some time
                now = self.timer.now();
            }
            if waits && !is_armed {
                let from = before(next.at, self.servo.ahead::<C>(self.start));
                told = Some((from, now <= from));
                self.timer.wait_until(from);
            }
            self.send(&next, told);
            if let Some(cycle) = &mut self.cycle {
                cycle.sent = Some(next.step);
            }
            if waits || is_armed {
                now = self.timer.now();
            }
        }
        let wait = self.run(now).get();
        self.count_in_time(after(now, wait.into()));
        // the counts take long
        self.read_received();
        self.due = after(now, wait.min(T::WAIT_MAX.get()).into());
        // after the block nobody sends it any more
        let is_ahead = |next: &Next| (waits || next.is_armed::<C>()) && now < next.until;
        if let Some(next) = self.next.filter(is_ahead) {
            self.due = self.due.min(next.wake);
        }
        if let Some(at) = self.take_back(from) {
            self.due = self.due.min(at);
        }
        self.timer.wake_at(self.due);
    }

    /// Does what is due at `now`, and returns how long to wait for the next step.
    fn run(&mut self, now: Instant) -> Micros<u32> {
        let schedule = self.schedule;
        let every = schedule.every().get();
        let reading = schedule.clock.read(now);
        let (line, time) = match &reading {
            Some(reading) => (Line::Shared, reading.shared.raw()),
            None => (Line::Own, now.as_micros()),
        };
        let mut cycle = match self.cycle.take() {
            Some(cycle) if cycle.goes_on(line, time, every) => cycle,
            broken => {
                if let Some(cycle) = broken {
                    self.leave(cycle, now);
                }
                let joined = Cycle::joined(line, time, every);
                let is_open = time - joined.start < u64::from(schedule.table.close.get());
                if line == Line::Shared && is_open {
                    self.can.block_starts();
                }
                joined
            }
        };
        let left = loop {
            let offset = (time as i64).wrapping_sub(cycle.start as i64);
            let next = schedule.next_step(&cycle, self.lead);
            let at = i64::from(next.map_or(every, |step| step.at));
            // a frame may start a little before its slot
            let is_sent = next.is_some() && next == cycle.sent;
            if !is_sent && let Some(wait) = self.waits_for_hardware(next, now) {
                break wait;
            }
            if at > offset + EARLY && !is_sent {
                // below two periods and `BACK_MAX`
                break (at - offset) as u32;
            }
            match next {
                Some(step) => {
                    let now = Now {
                        now,
                        offset: offset.max(0) as u32,
                        reading: reading.as_ref(),
                    };
                    self.step(&mut cycle, step, now);
                    cycle.done = Some(step);
                    self.read_received();
                }
                None => {
                    self.count_last();
                    schedule.count_cycle(&mut self.can);
                    let start = cycle.start + u64::from(every);
                    let sending = schedule.begin(start, reading.as_ref());
                    cycle = Cycle {
                        line,
                        start,
                        done: None,
                        sent: None,
                        in_slots: sending == Sending::Slots,
                        is_held: false,
                    };
                    if schedule.waits_for_server() {
                        // on a busy bus the driver may have no room for it before
                        self.can.hold();
                        self.drop_ordinary();
                        self.can.release();
                        self.finish();
                    }
                    self.read_received();
                }
            }
        };
        self.cycle = Some(cycle);
        match &reading {
            Some(reading) => reading.local_span(Micros::new(left)),
            None => Micros::new(left),
        }
    }

    /// How long until the interrupt of the frame that `step` sends, in µs, while the hardware may not have started it
    /// yet. `None` when the step can be done.
    fn waits_for_hardware(&self, step: Option<Step>, now: Instant) -> Option<u32> {
        let next = self.next.filter(Next::is_armed::<C>)?;
        let wait = next.wake.as_micros().saturating_sub(now.as_micros());
        let is_waiting = step == Some(next.step) && wait > EARLY as u64 && now < next.until;
        // the time between the preparation and the slot, less than a cycle
        is_waiting.then_some(wait as u32)
    }

    /// Does `step` of `cycle`.
    fn step(&mut self, cycle: &mut Cycle, step: Step, now: Now<'_>) {
        let schedule = self.schedule;
        let is_open = now.offset < schedule.table.close.get();
        if step.order >= order::PREPARE {
            self.finish_taking_back();
        }
        match step.order {
            order::HOLD if !cycle.in_slots => {
                if is_open {
                    self.can.block_starts();
                }
            }
            order::HOLD if is_open => {
                self.can.hold();
                cycle.is_held = true;
                let first = schedule.first_slot().unwrap_or(0);
                let ahead = self.lead.get().saturating_mul(2);
                let until = now.own_time(first.saturating_sub(ahead));
                self.taking_back = Some(TakingBack { until });
            }
            // too late for the whole block
            order::HOLD => schedule.skip(|_, _| true),
            order::CLOSE => {
                self.count_last();
                if cycle.is_held {
                    self.can.close();
                    self.can.release();
                    self.finish();
                    schedule.count_slots(&mut self.can);
                    cycle.is_held = false;
                } else {
                    self.can.block_ends();
                }
            }
            order if order < order::PREPARE => schedule.ring(usize::from(order - order::RING)),
            // counted at the hold
            _ if !cycle.is_held => {}
            // before all else
            _ if cycle.sent == Some(step) => {}
            order => {
                let of_slot = usize::from(order - order::PREPARE);
                let n = of_slot / 2;
                if of_slot % 2 == 0 {
                    self.next = None;
                    if is_open {
                        self.prepare(n, step, now);
                    }
                } else if let Some(next) = self.next.filter(|_| is_open) {
                    self.send(&next, None);
                } else if !self.end_armed() {
                    self.count_last();
                    schedule.skip(|_, own| own == n);
                }
            }
        }
    }

    /// Makes room in the controllers after a step: at the start of a block the slots of all nodes come close together, and
    /// this interrupt works for longer than a few of them take.
    fn read_received(&mut self) {
        if !C::READS_RECEIVED {
            return;
        }
        for _ in 0..READS_MAX {
            if let Some(next) = self.next.filter(|next| !next.is_armed::<C>()) {
                let takes = READ_TAKES * C::BUSES as u64;
                if after(self.timer.now(), takes) >= next.wake {
                    return;
                }
            }
            if !self.can.read_received() {
                return;
            }
        }
    }

    /// Drops the ordinary messages with values that wait, during a hold: the slots have newer ones.
    fn drop_ordinary(&mut self) {
        let schedule = self.schedule;
        if schedule.take_waiting() {
            while self.can.drop_held(|frame| schedule.is_ordinary(frame)) {}
        }
    }

    /// Lets the driver move the frames that a step left, one at a time: a stop may come after each.
    fn finish(&mut self) {
        self.can.go_on_all();
    }

    /// Takes at most one frame back, in an interrupt that came at `from`. Returns when to go on: the tasks and interrupts
    /// below this one get as long as it took. A task that sets the value of a slot would come too late otherwise.
    fn take_back(&mut self, from: Instant) -> Option<Instant> {
        let TakingBack { until } = self.taking_back?;
        if self.timer.now() >= until {
            self.finish_taking_back();
            return None;
        }
        // the sync that waits goes first
        if !self.can.go_on() {
            // one that was on the wire may still come back
            return Some(until);
        }
        let now = self.timer.now();
        let took = now.as_micros().saturating_sub(from.as_micros());
        Some(after(now, took.max(PAUSE_MIN)).min(until))
    }

    /// Takes back at once what is left, before anything that needs the controllers.
    fn finish_taking_back(&mut self) {
        if self.taking_back.take().is_some() {
            self.finish();
            self.drop_ordinary();
        }
    }

    /// Fills the frame of own slot `n` and gives it to the driver, which doesn't send it yet.
    fn prepare(&mut self, n: usize, step: Step, now: Now<'_>) {
        if let Some(last) = &mut self.uncounted {
            // close behind the last slot: this frame has to be ready before anything else
            last.is_put_off = true;
        } else {
            // the last slot is over, and the next one is some time away
            self.servo.look(&mut self.can, self.start, self.schedule);
        }
        // zeros behind the value go out too
        self.data = [0; FD_FRAME_LEN];
        let late = Micros::new(now.offset.saturating_sub(step.at));
        let Some((start, filled)) = self.schedule.fill(n, now.now, late, &mut self.data) else {
            return;
        };
        let at = now.own_time(start.get());
        // nothing to start otherwise
        let wake_ahead = match filled {
            Filled::Frame { .. } => self.start.wake_ahead,
            Filled::Empty | Filled::Lost => Micros::new(0),
        };
        self.next = Some(Next {
            n,
            step: Step {
                at: start.get(),
                order: order::SEND + 2 * n as u8,
            },
            at,
            wake: before(at, wake_ahead),
            until: now.own_time(self.schedule.table.close.get()),
            filled,
            hardware: before(at, self.servo.armed_ahead::<C>()),
            arming: Arming::Never,
        });
        if let Filled::Frame { id, len, .. } = filled
            && let Some(data) = self.data.get(..len)
        {
            let mark = Servo::mark::<C>(self.start, n);
            self.can.prepare_slot(TxFrame { id, data, mark });
            self.finish();
            self.arm();
        }
    }

    /// Has the hardware start the frame that was prepared, where the driver can.
    fn arm(&mut self) {
        if C::ARMS_SLOTS
            && let Some(next) = &mut self.next
        {
            next.arming = self.can.arm_slot(next.hardware);
            if next.arming == Arming::Armed {
                next.wake = after(next.hardware, ARMED_WAKE);
            }
        }
    }

    /// Whether the hardware starts the frame of `next` after all, which another frame kept from being armed. Its interrupt
    /// came to start it: with less than half of `wake_ahead` left, it does.
    fn arms_now(&mut self, next: &Next, now: Instant) -> bool {
        if !C::ARMS_SLOTS || next.arming != Arming::Later {
            return false;
        }
        let half = u64::from(self.start.wake_ahead.get() / 2);
        if after(now, half) >= next.hardware {
            return false;
        }
        self.arm();
        self.next.is_some_and(|next| next.is_armed::<C>())
    }

    /// Forgets the next slot, whose frame may not go out any more. Whether the hardware had started it: it is counted as
    /// sent then.
    fn end_armed(&mut self) -> bool {
        // on several buses, the hardware of one may have started it when the others have none
        let Some(next) = self.next.take().filter(|_| C::ARMS_SLOTS) else {
            return false;
        };
        let Filled::Frame { number, .. } = next.filled else {
            return false;
        };
        let is_started = self.can.is_slot_started();
        if is_started {
            self.count_last();
            self.count(next.n, number, 0, false);
        }
        is_started
    }

    /// The slot of `next` begins: sends its frame first, then counts. `told` is when the driver was to be told, and
    /// whether the interrupt was there by then. `None` when nobody waited for that time.
    fn send(&mut self, next: &Next, told: Option<(Instant, bool)>) {
        let schedule = self.schedule;
        let (id, len, number) = match next.filled {
            Filled::Frame { id, len, number } if schedule.may_start() => (id, len, number),
            Filled::Empty => {
                self.next = None;
                return schedule.count_empty(next.n);
            }
            // the node lost its id or changed its groups, before it was filled or after that
            Filled::Frame { .. } | Filled::Lost => {
                if !self.end_armed() {
                    schedule.skip(|_, own| own == next.n);
                }
                return;
            }
        };
        self.next = None;
        // `fill` wrote so many, so there is always a frame
        let Some(data) = self.data.get(..len) else {
            return schedule.skip(|_, own| own == next.n);
        };
        let mark = Servo::mark::<C>(self.start, next.n);
        let in_time = after(next.at, LATE_START.get().into());
        let (timer, mut late, mut by_hand) = (&mut self.timer, 0, 0);
        // the time is read right after each request: what follows it delays no frame
        let started = |bus: usize| {
            let now = timer.now();
            late |= u32::from(now > in_time) << bus;
            by_hand |= 1 << bus;
        };
        self.can
            .start_slot_on_each(TxFrame { id, data, mark }, started);
        if C::ARMS_SLOTS {
            // one that the hardware should have started says nothing of how long the CPU takes
            let was_armed = next.is_armed::<C>().then_some((next.hardware, false));
            if let Some(told) = told.or(was_armed) {
                self.servo.sends(next.n, told, next.hardware, by_hand);
            }
            self.count_last();
            self.uncounted = Some(Uncounted {
                n: next.n,
                number,
                late,
                is_put_off: false,
            });
        } else {
            if let Some(told) = told {
                self.servo.sends(next.n, told, told.0, u32::MAX);
            }
            self.count(next.n, number, late, false);
            self.finish();
        }
    }

    /// Counts the last frame, unless the CPU has something to do for the next one soon: that comes first then. `due` is
    /// when the next step is.
    fn count_in_time(&mut self, due: Instant) {
        if !C::ARMS_SLOTS || self.uncounted.is_none() {
            return;
        }
        let due = match &self.next {
            // the hardware starts it, whatever is done here
            Some(next) if next.is_armed::<C>() => None,
            Some(next) => Some(next.wake.min(due)),
            None => Some(due),
        };
        let done = after(self.timer.now(), self.counts_take);
        if due.is_none_or(|due| done <= due) {
            self.count_last();
        }
    }

    /// Counts the last frame, if that wasn't done. It has to be before the counts of the next one and of the block.
    fn count_last(&mut self) {
        if !C::ARMS_SLOTS {
            return;
        }
        let Some(last) = self.uncounted.take() else {
            return;
        };
        let from = self.timer.now().as_micros();
        // none were read since the slot was prepared, and the counts take long
        self.read_received();
        self.count(last.n, last.number, last.late, last.is_put_off);
        if last.is_put_off {
            self.servo.look(&mut self.can, self.start, self.schedule);
        }
        self.finish();
        self.counts_take = self.timer.now().as_micros().saturating_sub(from);
    }

    /// The frame of own slot `n` is on its way with the value `number`, too late on each bus whose bit is set in `late`.
    /// `is_put_off` when that was a while ago.
    fn count(&mut self, n: usize, number: u32, late: u32, is_put_off: bool) {
        let schedule = self.schedule;
        schedule.count_sent(n, number, late);
        // a stop before it, then the slot, then what became of it
        let has_stop = schedule.count_stops(&mut self.can);
        schedule.count_given(n);
        if has_stop && is_put_off {
            // or it came after the slot, and may delay the next one
            schedule.count_stop_before();
        }
        schedule.count_slots(&mut self.can);
    }

    /// Ends a cycle that the clock jumped out of, or that is long over because the interrupt came so late.
    ///
    /// The slots that the cycle still had are skipped. When the interrupt was late by a cycle or more, every slot of the
    /// node is: once, however many cycles were missed, as nobody decided how to send in those.
    fn leave(&mut self, cycle: Cycle, now: Instant) {
        self.finish_taking_back();
        let armed = self.next.map(|next| next.step);
        let started = armed.filter(|_| self.end_armed());
        self.count_last();
        // a period from now on is after the end of the cycle
        let every = u64::from(self.schedule.every().get());
        self.schedule.leave(after(now, every));
        if cycle.is_held {
            self.can.release();
            self.finish();
            self.schedule.count_slots(&mut self.can);
        } else {
            self.can.block_ends();
        }
        if cycle.in_slots {
            // late by a period or more then, but for the drift of the clock; a jump comes with an interrupt on time
            let late = now.as_micros().saturating_sub(self.due.as_micros());
            let has_missed = late > every / 2;
            let done = cycle.done.max(cycle.sent).max(started);
            self.schedule
                .skip(|own, n| has_missed || Some(Step::of_slot(own, n)) > done);
        }
    }
}

impl Next {
    /// Whether the driver's hardware starts it.
    const fn is_armed<C: CanHold>(&self) -> bool {
        C::ARMS_SLOTS && matches!(self.arming, Arming::Armed)
    }
}

impl Step {
    const fn of_slot<S>(own: &Own<S>, n: usize) -> Self {
        Step {
            at: own.start.get(),
            order: order::SEND + 2 * n as u8,
        }
    }

    /// When the frame of own slot `n` is prepared: `lead` before the slot, but in the block and after the slot
    /// `before`.
    const fn of_preparation<S>(
        own: &Own<S>,
        n: usize,
        lead: Micros<u32>,
        before: Option<&Own<S>>,
    ) -> Self {
        let at = own.start.get().saturating_sub(lead.get());
        let from = match before {
            Some(before) => before.start.get(),
            None => 0,
        };
        Step {
            at: if at > from { at } else { from },
            order: order::PREPARE + 2 * n as u8,
        }
    }
}

impl Cycle {
    /// The cycle that is on at `time`. The node takes part from the next one on.
    fn joined(line: Line, time: u64, every: u32) -> Self {
        let offset = (time % u64::from(every)) as u32;
        Cycle {
            line,
            start: time - u64::from(offset),
            done: Some(Step {
                at: offset,
                order: order::CLOSE,
            }),
            sent: None,
            in_slots: false,
            is_held: false,
        }
    }

    /// Whether `time` of `line` is in this cycle or the next one.
    fn goes_on(&self, line: Line, time: u64, every: u32) -> bool {
        let end = self.start + 2 * u64::from(every);
        self.line == line && (self.start.saturating_sub(BACK_MAX)..end).contains(&time)
    }
}

impl<const OWN: usize, K: SlotCounting> Schedule<OWN, K> {
    /// When the first slot of the node starts, in µs since the start of the cycle.
    fn first_slot(&self) -> Option<u32> {
        self.with(|state| {
            let own = state.own.iter().flatten();
            own.map(|own| own.start.get()).min()
        })?
    }

    /// What to do next in `cycle`, `None` when only its end is left.
    fn next_step(&self, cycle: &Cycle, lead: Micros<u32>) -> Option<Step> {
        let every = self.table.every.get();
        let next = self.with(|state| {
            let block = [
                Step {
                    at: 0,
                    order: order::HOLD,
                },
                Step {
                    at: self.table.close.get(),
                    order: order::CLOSE,
                },
            ];
            let slots = state.own.iter().flatten().enumerate();
            let sends = slots.clone().map(|(n, own)| Step::of_slot(own, n));
            let prepares = slots.map(|(n, own)| {
                let before = n.checked_sub(1).and_then(|n| state.own.get(n)?.as_ref());
                (own, Step::of_preparation(own, n, lead, before))
            });
            // the time of the block matters also to a node without slots
            let block = block.into_iter().filter(|_| cycle.line == Line::Shared);
            let sends = sends.filter(|_| cycle.in_slots);
            // so long before the preparation, as the value has to be there then
            let rings = prepares.clone().enumerate();
            let rings = rings.filter_map(|(n, (own, prepare))| {
                let ahead = self.values.get(usize::from(own.value))?.lead()?.get();
                let ahead = self.period.remainder(ahead.into());
                Some(Step {
                    // in the cycle before, for one of the next cycle
                    at: match prepare.at.checked_sub(ahead) {
                        Some(at) => at,
                        None => prepare.at + every - ahead,
                    },
                    order: order::RING + n as u8,
                })
            });
            let prepares = prepares.map(|(_, step)| step);
            let sends = sends.chain(prepares.filter(|_| cycle.in_slots));
            let steps = block.chain(sends).chain(rings);
            steps.filter(|step| Some(*step) > cycle.done).min()
        });
        next.flatten()
    }
}
