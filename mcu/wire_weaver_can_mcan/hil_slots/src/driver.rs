//! The CAN controllers: the driver of each with its hold and stops, the slot timer, and what the bench notes around them.
//!
//! [Watched] stands between the driver of a bus and its users on both sides. Going out, it marks the frames of slots, so
//! that the controller stamps them. Coming in, it notes the slots and the stops of the other board. [Passed] notes what
//! is left for the server when the copies of several buses are one frame again.

use core::cell::{Cell, RefCell};
use core::fmt;
use core::ops::Range;
use core::sync::atomic::{AtomicBool, Ordering::Relaxed};
use core::task::{Context, Waker};
use core::time::Duration;

use canzone::config::{FrameTransmissionConfig, TimestampSource};
use canzone::interrupt::Interrupts;
use canzone::{ConfigMode, FdCan, FdCanInstance, InterruptLine, RxFifo};
use critical_section::Mutex;
use embassy_stm32::pac;
use heapless::Deque;
use static_cell::{ConstStaticCell, StaticCell};
use wire_weaver_can_mcan::{
    Buses, McanCan, McanHeldTx, McanHold, McanRx, RxQueue, StopReceiver, TxFormat,
    set_filters_with_stop,
};
use ww_device::can::age::MaxAge;
use ww_device::can::hold::{
    Arming, CanHold, CanStop, Hold, SLOT_PRIORITY, SlotCounts, StopCount, StopState, TxFrame,
};
use ww_device::can::schedule::{EachSlot, SlotInterrupt, SlotStart};
use ww_device::can::{CanFilters, CanQueue, CanQueueState, CanRx, CanRxFrame, CanTx, TxStamp};
use ww_device::{Clock, EmbassyClock, Instant, Priority};
use ww_link::CanId;
use ww_link::can::{ALL, CanNodeId};
use ww_si::Micros;

use crate::board::{self, BUSES, DATA, INSTANCES, NOMINAL, ROOM, SlotTimerParts};
use crate::latency::{self, NotedTimer};
use crate::masked::{Part, in_step};
use crate::node::{EVERY, OWN_SLOTS, SCHEDULE};
use crate::slot_dma::Starter;
use crate::stats::add;
use crate::{costs, cycles, slot_dma, slots, stops, trace, watch, who};

/// The longest data.
const LEN: usize = 64;
/// What a hold keeps: the TX FIFO, a stop, a slot and a time sync.
const FRAMES: usize = ROOM + 3;
/// Room for stops in the queue of received frames.
const STOPS: usize = 2;
/// Received frames that wait for the server.
const RX_FRAMES: usize = 64;

/// The registers of each controller.
#[cfg(not(feature = "two_buses"))]
const REGISTERS: [pac::can::Fdcan; BUSES] = [pac::FDCAN1];
#[cfg(feature = "two_buses")]
const REGISTERS: [pac::can::Fdcan; BUSES] = [pac::FDCAN1, board::SECOND];
/// Whether the flag of a lost frame was set at the last look.
static HAD_LOST: [AtomicBool; BUSES] = [const { AtomicBool::new(false) }; BUSES];

type Age = MaxAge<EmbassyClock>;
type HeldTx = McanHeldTx<FRAMES, LEN, Age>;
/// The transmit half of a controller, as the bus's users get it.
pub type OneBus = Watched<HeldTx>;

/// What sends slots and stops: the controller, or the buses of a `RedundantCan`.
#[cfg(not(feature = "redundant"))]
pub type Can = OneBus;
#[cfg(feature = "redundant")]
pub type Can = &'static with_redundant::OnBuses;

type Interrupt = SlotInterrupt<Can, NotedTimer, OWN_SLOTS, EachSlot<BUSES>>;

static CANS: [StaticCell<McanCan>; BUSES] = [const { StaticCell::new() }; BUSES];
/// A value that waited for a whole cycle is dropped, as the next one is there.
static HOLDS: [McanHold<FRAMES, LEN, Age>; BUSES] = [const {
    McanHold::new(Hold::with_max_age(MaxAge::new(
        EmbassyClock,
        Duration::from_micros(EVERY as u64),
    )))
}; BUSES];
static RX_QUEUE: ConstStaticCell<RxQueue<{ RX_FRAMES + STOPS }, LEN, STOPS>> =
    ConstStaticCell::new(RxQueue::new());
#[cfg(feature = "two_buses")]
static RX_QUEUE_2: ConstStaticCell<RxQueue<{ board::RX_FRAMES_2 }, LEN, STOPS>> =
    ConstStaticCell::new(RxQueue::new());
/// One for all buses: the first copy of a stop calls the function.
pub static STOP: StopReceiver = StopReceiver::new(stops::on_stop);

/// Hands the slots over to the handler of the timer.
static INTERRUPT: Mutex<Cell<Option<Interrupt>>> = Mutex::new(Cell::new(None));
/// Hands the stamps' source of each bus over to its handler of line 0.
static STAMPERS: [Mutex<Cell<Option<HeldTx>>>; BUSES] =
    [const { Mutex::new(Cell::new(None)) }; BUSES];
/// The stamps of the server's own marks on each bus: the time sync.
static SYNC_STAMPS: [Mutex<RefCell<Deque<TxStamp, 4>>>; BUSES] =
    [const { Mutex::new(RefCell::new(Deque::new())) }; BUSES];
/// Whether the controller of each bus has the count of TIM3 as its timestamps.
static HAS_STAMPS: [AtomicBool; BUSES] = [const { AtomicBool::new(false) }; BUSES];

/// Marks from here on are slots, with the item in the low bits. A time sync has marks up to 15.
const SLOT_MARKS: u8 = 0x80;

#[cfg(feature = "slot-servo")]
const _: () = assert!(
    SLOT_MARKS == ww_device::can::hold::SLOT_MARKS,
    "the schedule marks its slots as the bench does"
);

/// The stamps of the newest slots of each bus, oldest first, for the schedule. The handler of line 0 takes it from the driver.
#[cfg(feature = "slot-servo")]
static SLOT_STARTS: [Mutex<RefCell<Deque<TxStamp, { ww_device::can::hold::SLOT_STAMPS }>>>; BUSES] =
    [const { Mutex::new(RefCell::new(Deque::new())) }; BUSES];

/// How long before a slot its interrupt comes, and how long before it the frame is started.
#[cfg(not(feature = "start_ahead_0"))]
pub const START: SlotStart = board::START;
#[cfg(feature = "start_ahead_0")]
pub const START: SlotStart = SlotStart {
    start_ahead: ww_si::Micros::new(0),
    ..board::START
};

/// The clock of the server and the count of TIM3, read together.
fn clock_and_count() -> (Instant, u16) {
    critical_section::with(|_| (EmbassyClock.now(), pac::TIM3.cnt().read().cnt()))
}

/// The bus of a controller.
pub fn bus_of(instance: FdCanInstance) -> usize {
    let bus = INSTANCES.iter().position(|of_bus| *of_bus == instance);
    // only these controllers were started
    bus.unwrap_or(0)
}

/// Whether the frames of `bus` have timestamps.
pub fn has_stamps(bus: usize) -> bool {
    HAS_STAMPS.get(bus).is_some_and(|has| has.load(Relaxed))
}

/// Whether the frames of all buses have timestamps, so that no slot of this board goes out unseen.
pub fn has_all_stamps() -> bool {
    HAS_STAMPS.iter().all(|has| has.load(Relaxed))
}

/// The name of a bus behind other words, nothing while there is one only.
pub struct OnBus(pub usize);

impl fmt::Display for OnBus {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        if BUSES == 1 {
            return Ok(());
        }
        write!(f, " on bus {}", self.0 + 1)
    }
}

/// The halves for the server, the handle for stops, and the controllers for their counts.
pub struct Parts<Tx, Rx> {
    pub cans: [&'static McanCan; BUSES],
    pub buses: [OneBus; BUSES],
    pub stopper: Can,
    pub tx: Tx,
    pub rx: Rx,
}

/// Takes each controller on its bus. The handlers may run from now on, but the slots only after [start_slots].
pub fn start(
    cans: [FdCan<ConfigMode>; BUSES],
    timer_parts: SlotTimerParts,
    own: CanNodeId,
) -> (Parts<impl CanTx, impl CanRx>, NotedTimer) {
    // it starts TIM3, which the controllers take their timestamps from
    let (timer, starters) = slot_dma::timer(timer_parts, clock_and_count);
    cycles::meet_timer();

    let mut bus = 0;
    let mut starters = starters.into_iter();
    let started = cans.map(|can| {
        let starter = starters.next().expect("one for each bus");
        let started = start_bus(bus, can, starter, own);
        bus += 1;
        started
    });
    let cans = started.each_ref().map(|started| started.can);
    let buses = started.each_ref().map(|started| started.tx);
    let rx = started.map(|started| started.rx);
    (parts(cans, buses, rx), NotedTimer::new(timer))
}

/// One bus after [start_bus].
struct Started {
    can: &'static McanCan,
    tx: OneBus,
    rx: Watched<McanRx<'static>>,
}

fn start_bus(bus: usize, mut can: FdCan<ConfigMode>, starter: Starter, own: CanNodeId) -> Started {
    can.set_nominal_bit_timing(NOMINAL);
    can.set_data_bit_timing(DATA[bus]);
    can.set_frame_transmit(FrameTransmissionConfig::AllowFdCanAndBRS);
    can.set_timestamp_counter_source(TimestampSource::FromTIM3);
    can.set_automatic_bus_off_recovery(false); // the driver waits longer each time
    let mut can = if bus == 0 { costs::measure(can) } else { can };
    // six filters and the two of the stops are all that the B129A has
    let filters = CanFilters::<6>::of_node(Some(own), [crate::node::GROUP.0]);
    set_filters_with_stop(&mut can, filters.as_slice())
        .expect("two filter elements for each filter");
    let can = can
        .into_normal()
        .map_err(|(error, _)| error)
        .expect("the bus is idle for 11 bits within the timeout");
    let has_stamps = bus == 0 || second_has_timer();
    HAS_STAMPS[bus].store(has_stamps, Relaxed);
    let format = TxFormat::Fd {
        bit_rate_switching: true,
    };
    #[cfg(not(feature = "two_buses"))]
    let can = McanCan::new_with_stop(can, format, RX_QUEUE.take(), &STOP);
    #[cfg(feature = "two_buses")]
    let can = if bus == 0 {
        McanCan::new_with_stop(can, format, RX_QUEUE.take(), &STOP)
    } else {
        McanCan::new_with_stop(can, format, RX_QUEUE_2.take(), &STOP)
    };
    let can = if has_stamps {
        can.with_timestamps(clock_and_count)
    } else {
        can
    };
    let can = slot_dma::with_starter(can, starter);
    let can: &'static McanCan = CANS[bus].init(can);
    let buses = if cfg!(feature = "redundant") {
        Buses::Several
    } else {
        Buses::One
    };
    let (held, rx) = can.split_held(&HOLDS[bus], buses);
    critical_section::with(|cs| STAMPERS[bus].borrow(cs).set(Some(held)));
    Started {
        can,
        tx: Watched { half: held, bus },
        rx: Watched { half: rx, bus },
    }
}

#[cfg(not(feature = "two_buses"))]
fn second_has_timer() -> bool {
    false
}

/// Whether the second controller takes its timestamps from TIM3. RM0468 Rev 3 names that input for FDCAN1 only, so ask
/// the controller: with this source "TSC reflects the external timestamp counter value" (61.5.9; RM0444 Rev 6, 36.4.9).
#[cfg(feature = "two_buses")]
fn second_has_timer() -> bool {
    // a count that stands still can't follow the timer each time
    (0..4).all(|_| {
        cortex_m::asm::delay(100 * board::CPU_MHZ);
        let count = || pac::TIM3.cnt().read().cnt();
        let (before, stamp, after) =
            critical_section::with(|_| (count(), board::SECOND.tscv().read().tsc(), count()));
        // it may be some counts behind
        const BEHIND: u16 = 3;
        let from = before.wrapping_sub(BEHIND);
        stamp.wrapping_sub(from) <= after.wrapping_sub(from)
    })
}

#[cfg(not(feature = "redundant"))]
fn parts(
    cans: [&'static McanCan; BUSES],
    buses: [OneBus; BUSES],
    [rx]: [Watched<McanRx<'static>>; BUSES],
) -> Parts<impl CanTx, impl CanRx> {
    let [bus] = buses;
    Parts {
        cans,
        buses,
        stopper: bus,
        tx: bus,
        rx: Passed(rx),
    }
}

#[cfg(feature = "redundant")]
fn parts(
    cans: [&'static McanCan; BUSES],
    buses: [OneBus; BUSES],
    rx: [Watched<McanRx<'static>>; BUSES],
) -> Parts<impl CanTx, impl CanRx> {
    let all = with_redundant::start(buses);
    let (tx, rx) = all.split::<_, 63, LEN>(rx);
    Parts {
        cans,
        buses,
        stopper: all,
        tx,
        rx: Passed(rx),
    }
}

/// Takes the frames back in time that a stuck bus didn't send, while the server is busy.
#[cfg(feature = "two_buses")]
#[embassy_executor::task]
pub async fn take_back(can: Can) {
    can.run().await;
}

/// All buses as one, also when there is one only.
#[cfg(feature = "redundant")]
mod with_redundant {
    use super::*;
    use ww_device::can::mutex::CriticalSectionRawMutex;
    use ww_device::can::redundant::{CopyWindow, Own, RedundantCan, Slots};

    use crate::node::Syncs;

    pub type OnBuses = RedundantCan<
        CriticalSectionRawMutex,
        OneBus,
        EmbassyClock,
        BUSES,
        Own<&'static Syncs>,
        Slots,
    >;

    const fn rate(rate: u32) -> core::num::NonZeroU32 {
        core::num::NonZeroU32::new(rate).expect("a bit rate above 0")
    }

    pub fn start(buses: [OneBus; BUSES]) -> &'static OnBuses {
        static ALL_BUSES: StaticCell<OnBuses> = StaticCell::new();
        let window = CopyWindow::fd(rate(board::NOMINAL_RATE), rate(board::DATA_RATE));
        let can = RedundantCan::new(buses, EmbassyClock, window);
        ALL_BUSES.init(can.with_slots().with_own_bytes(&crate::node::SYNCS))
    }
}

/// Starts the slots, before their interrupt is unmasked.
pub fn start_slots(can: Can, timer: NotedTimer) {
    let mut interrupt = SCHEDULE
        .interrupt(can, timer)
        .with_start(START)
        .with_lead(board::SLOT_LEAD);
    interrupt.on_interrupt(); // sets the timer for the first time
    critical_section::with(|cs| INTERRUPT.borrow(cs).set(Some(interrupt)));
}

/// What the handlers own.
pub struct TimerOwn(Option<Interrupt>);
/// Of the handler of line 0. The controllers of an STM32G0 share it, so it has a place for each.
pub struct Line0Own([Option<HeldTx>; BUSES]);

impl TimerOwn {
    pub const NEW: Self = TimerOwn(None);
}

impl Line0Own {
    pub const NEW: Self = Line0Own([None; BUSES]);
}

/// The handler of the slot timer.
#[inline(always)]
pub fn on_slot_timer(own: &mut TimerOwn) {
    latency::handler_runs();
    who::SLOT_TIMER.add();
    if own.0.is_none() {
        own.0 = critical_section::with(|cs| INTERRUPT.borrow(cs).take());
    }
    if let Some(interrupt) = &mut own.0 {
        trace::TIMER.run(|| interrupt.on_interrupt());
    }
}

/// The handler of line 0 of the controllers of `buses`.
pub fn on_line_0(own: &mut Line0Own, buses: Range<usize>) {
    if trace::IS_ON {
        note_loss(buses.clone());
    }
    let each = own.0.iter_mut().enumerate();
    for (bus, held) in each.skip(buses.start).take(buses.len()) {
        line_0_of(bus, held);
    }
}

/// Notes what ran before this handler when a controller lost a received frame since the last look. The server clears the
/// flag of the driver now and then, which is what makes a new loss visible.
fn note_loss(buses: Range<usize>) {
    let (next, at) = (trace::next(), cycles::now());
    let lost = Interrupts::rx_fifo_message_lost(RxFifo::Fifo0).bits();
    let each = REGISTERS.iter().zip(&HAD_LOST);
    for (registers, had_lost) in each.skip(buses.start).take(buses.len()) {
        let has_lost = registers.ir().read().0 & lost != 0;
        if has_lost && !had_lost.load(Relaxed) {
            trace::LATEST_LOSS.count(next, at);
        }
        had_lost.store(has_lost, Relaxed);
    }
}

/// The stamps of slots are the bench's, those of other marks go to the server.
fn line_0_of(bus: usize, held: &mut Option<HeldTx>) {
    // before the driver clears it
    let new = Interrupts::rx_fifo_new_message(RxFifo::Fifo0).bits();
    if REGISTERS[bus].ir().read().0 & new != 0 {
        who::WITH_FRAME.add();
    } else {
        who::WITHOUT_FRAME.add();
    }
    wire_weaver_can_mcan::on_interrupt(INSTANCES[bus], InterruptLine::Line0);
    if held.is_none() {
        *held = critical_section::with(|cs| STAMPERS[bus].borrow(cs).take());
    }
    let Some(held) = held else {
        return;
    };
    // the driver keeps 4
    for _ in 0..4 {
        let Some(stamp) = held.take_tx_stamp() else {
            break;
        };
        if stamp.mark >= SLOT_MARKS {
            own_slot(bus, stamp);
        } else {
            critical_section::with(|cs| {
                let mut stamps = SYNC_STAMPS[bus].borrow(cs).borrow_mut();
                if stamps.is_full() {
                    stamps.pop_front();
                }
                // there is room now
                _ = stamps.push_back(stamp);
            });
        }
    }
    // the driver keeps those of slots apart then
    #[cfg(feature = "slot-servo")]
    while let Some(stamp) = held.take_slot_start(0) {
        own_slot(bus, stamp);
        critical_section::with(|cs| {
            let mut starts = SLOT_STARTS[bus].borrow(cs).borrow_mut();
            if starts.is_full() {
                starts.pop_front();
            }
            // there is room now
            _ = starts.push_back(stamp);
        });
    }
}

/// The frame of a slot of this board started on `bus`.
fn own_slot(bus: usize, stamp: TxStamp) {
    watch::own_slot(bus, stamp.started);
    let item = usize::from(stamp.mark - SLOT_MARKS);
    add(&slots::OWN[bus].frames, 1);
    let start = slots::OWN[bus].started(item, stamp.started);
    if BUSES > 1 {
        slots::OWN_FIRST.started(item, start);
    }
}

/// The handler of line 1 of the controllers of `buses`.
#[inline(always)]
pub fn on_line_1(buses: Range<usize>) {
    who::STOP_LINE.add();
    let (next, at) = (trace::next(), cycles::now());
    trace::STOP.run(|| {
        for instance in &INSTANCES[buses] {
            STOP.on_interrupt(*instance);
        }
    });
    // after the function, which this would delay
    trace::LATEST_STOP.note(next, at);
}

/// A half of the driver of a bus, watched.
#[derive(Copy, Clone)]
pub struct Watched<T> {
    half: T,
    bus: usize,
}

impl OneBus {
    pub fn values_dropped(&self) -> u32 {
        self.half.values_dropped()
    }

    pub fn restarts(&self) -> u32 {
        self.half.restarts()
    }

    pub fn late_levels(&self) -> u32 {
        self.half.late_levels()
    }

    pub fn refused(&self) -> u32 {
        self.half.refused()
    }
}

impl<T: CanTx> CanTx for Watched<T> {
    type Error = T::Error;
    const IS_SCHEDULED: bool = T::IS_SCHEDULED;
    const DROPS_OLD: bool = T::DROPS_OLD;

    async fn send(&mut self, id: u32, data: &[u8], mark: Option<u8>) -> Result<(), T::Error> {
        self.half.send(id, data, mark).await
    }

    async fn send_frame(
        &mut self,
        id: u32,
        data: &[u8],
        mark: Option<u8>,
        is_value: bool,
    ) -> Result<(), T::Error> {
        self.half.send_frame(id, data, mark, is_value).await
    }

    fn set_age(&mut self, age: Duration) {
        self.half.set_age(age);
    }

    fn stamps_tx(&self) -> bool {
        self.half.stamps_tx()
    }

    /// The handler of line 0 took it from the driver.
    fn take_tx_stamp(&mut self) -> Option<TxStamp> {
        critical_section::with(|cs| SYNC_STAMPS[self.bus].borrow(cs).borrow_mut().pop_front())
    }
}

impl<T: CanQueue> CanQueue for Watched<T> {
    const KEEPS_STOP: bool = T::KEEPS_STOP;

    fn try_send(&mut self, id: u32, data: &[u8], mark: Option<u8>) -> Result<bool, T::Error> {
        self.half.try_send(id, data, mark)
    }

    fn tries_again(&mut self) -> bool {
        self.half.tries_again()
    }

    fn state(&mut self) -> CanQueueState {
        self.half.state()
    }

    fn cancel_waiting(&mut self) {
        self.half.cancel_waiting();
    }

    fn cancel_all_but(&mut self, newest: usize) -> bool {
        self.half.cancel_all_but(newest)
    }

    fn wake_on_change(&mut self, waker: &Waker) {
        self.half.wake_on_change(waker);
    }

    fn next_is_value(&mut self, is_value: bool) {
        self.half.next_is_value(is_value);
    }

    fn drop_if_old(&mut self) -> bool {
        self.half.drop_if_old()
    }

    fn has_only_dropped(&mut self) -> bool {
        self.half.has_only_dropped()
    }

    fn delivered_stop(&mut self) -> Option<StopCount> {
        self.half.delivered_stop()
    }

    fn limit_stops(
        &mut self,
        delivered: Option<StopCount>,
        now: Instant,
        window: Duration,
    ) -> bool {
        self.half.limit_stops(delivered, now, window)
    }
}

/// The frame of a slot with a mark that tells its item, for the stamp of the controller. The schedule's own mark stays: it
/// has the number of the slot, which is that of the item, as both go by the order of `schedule!`.
fn marked(frame: TxFrame<'_>) -> TxFrame<'_> {
    let item = slots::value_of(frame.data).map(slots::item_of);
    let mark = item.map(|item| SLOT_MARKS | item as u8);
    TxFrame {
        mark: frame.mark.or(mark),
        ..frame
    }
}

/// The steps of the timer's interrupt, each told apart in the critical sections.
impl<T: CanHold> CanHold for Watched<T> {
    const BUSES: usize = T::BUSES;
    #[cfg(feature = "slot-servo")]
    const STAMPS_SLOTS: bool = T::STAMPS_SLOTS;
    const ARMS_SLOTS: bool = T::ARMS_SLOTS;
    const ARMED_AHEAD: Micros<u32> = T::ARMED_AHEAD;
    const READS_RECEIVED: bool = T::READS_RECEIVED;

    fn read_received(&mut self) -> bool {
        self.half.read_received()
    }

    /// The handler of line 0 took it from the driver.
    #[cfg(feature = "slot-servo")]
    fn take_slot_start(&mut self, _bus: usize) -> Option<TxStamp> {
        critical_section::with(|cs| SLOT_STARTS[self.bus].borrow(cs).borrow_mut().pop_front())
    }

    fn hold(&mut self) {
        in_step(Part::Hold, || self.half.hold());
    }

    fn block_starts(&mut self) {
        self.half.block_starts();
    }

    fn block_ends(&mut self) {
        self.half.block_ends();
    }

    fn go_on(&mut self) -> bool {
        in_step(Part::Move, || self.half.go_on())
    }

    fn drop_held(&mut self, is: impl FnMut(TxFrame<'_>) -> bool) -> bool {
        in_step(Part::Drop, || self.half.drop_held(is))
    }

    fn prepare_slot(&mut self, frame: TxFrame<'_>) {
        in_step(Part::Prepare, || self.half.prepare_slot(marked(frame)));
    }

    fn arm_slot(&mut self, at: Instant) -> Arming {
        let is_over = EmbassyClock.now() >= at;
        let arming = in_step(Part::Prepare, || self.half.arm_slot(at));
        slot_dma::ARMING[self.bus].note(arming, is_over);
        arming
    }

    fn is_slot_started(&mut self) -> bool {
        T::ARMS_SLOTS && in_step(Part::Slot, || self.half.is_slot_started())
    }

    fn request_slot(&mut self) -> bool {
        if self.is_slot_started() {
            // the match of the interrupt came later, so there is no time from it to the frame
            add(&slot_dma::STARTED[self.bus], 1);
            return in_step(Part::Slot, || self.half.request_slot());
        }
        let mut is_requested = false;
        latency::queue_slot(|| is_requested = in_step(Part::Slot, || self.half.request_slot()));
        is_requested
    }

    fn start_slot(&mut self, frame: TxFrame<'_>) {
        let frame = marked(frame);
        latency::queue_slot(|| in_step(Part::Slot, || self.half.start_slot(frame)));
    }

    fn send_slot(&mut self, frame: TxFrame<'_>) {
        let frame = marked(frame);
        latency::queue_slot(|| in_step(Part::Slot, || self.half.send_slot(frame)));
    }

    fn close(&mut self) {
        in_step(Part::Close, || self.half.close());
    }

    fn release(&mut self) {
        in_step(Part::Release, || self.half.release());
    }

    fn is_held(&mut self) -> bool {
        self.half.is_held()
    }

    fn slots(&mut self, bus: usize) -> SlotCounts {
        self.half.slots(bus)
    }
}

impl<T: CanStop> CanStop for Watched<T> {
    fn send_stop(&mut self, frame: TxFrame<'_>) -> bool {
        self.half.send_stop(frame)
    }

    fn move_one(&mut self) -> bool {
        self.half.move_one()
    }

    fn stop(&mut self) -> StopState {
        self.half.stop()
    }

    fn drop_stop(&mut self) {
        self.half.drop_stop();
    }
}

impl<R: CanRx> CanRx for Watched<R> {
    type Error = R::Error;

    async fn receive(&mut self, buf: &mut [u8]) -> Result<CanRxFrame, R::Error> {
        let frame = self.half.receive(buf).await?;
        match of_other(&frame, buf) {
            Some(Noted::Stop) => {
                if let Some(at) = frame.stamp {
                    stops::received(self.bus, frame.id, at);
                }
            }
            Some(Noted::Slot(value)) => {
                let (slots, item) = (&slots::OTHER[self.bus], slots::item_of(value));
                add(&slots.frames, 1);
                if let Some(at) = frame.stamp {
                    let start = slots.started(item, at);
                    if BUSES > 1 {
                        slots::OTHER_FIRST.started(item, start);
                    }
                }
            }
            None => {}
        }
        Ok(frame)
    }

    fn next_priority(&mut self) -> Option<Priority> {
        self.half.next_priority()
    }

    fn has_frame(&mut self, upkeep: Option<&mut Context<'_>>) -> Option<bool> {
        self.half.has_frame(upkeep)
    }

    fn take_rx_overflows(&mut self) -> u32 {
        let lost = self.half.take_rx_overflows();
        crate::load::add_overflows(lost);
        lost
    }
}

/// The receive half of all buses, whose frames go to the server: one of each, whichever bus brought it.
pub struct Passed<R>(R);

impl<R: CanRx> CanRx for Passed<R> {
    type Error = R::Error;

    async fn receive(&mut self, buf: &mut [u8]) -> Result<CanRxFrame, R::Error> {
        let frame = who::received(self.0.receive(buf)).await?;
        if let Some(Noted::Slot(value)) = of_other(&frame, buf)
            && let Some(values) = slots::VALUES.get(slots::item_of(value))
        {
            values.note(slots::number_of(value));
        }
        Ok(frame)
    }

    fn take_rx_overflows(&mut self) -> u32 {
        self.0.take_rx_overflows()
    }
}

/// A frame of the other board that the bench notes.
enum Noted {
    Stop,
    /// With its value
    Slot(i16),
}

/// What the other board sent to every node in `frame`, whose data is in `buf`.
fn of_other(frame: &CanRxFrame, buf: &[u8]) -> Option<Noted> {
    let id = CanId::from_raw(frame.id)?;
    if id.source != board::OTHER_NODE || id.destination != ALL {
        return None;
    }
    if id.priority == ww_device::Priority::HIGHEST {
        Some(Noted::Stop)
    } else if id.priority == SLOT_PRIORITY {
        slots::value_of(buf.get(..frame.len)?).map(Noted::Slot)
    } else {
        None
    }
}
