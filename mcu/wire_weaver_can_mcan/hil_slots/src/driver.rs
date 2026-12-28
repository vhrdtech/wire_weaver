//! The CAN controller: the driver with its hold, stops and slot timer, and what the bench notes around it.
//!
//! [Watched] stands between the driver and its users on both sides. Going out, it marks the frames of slots, so that the
//! controller stamps them. Coming in, it notes the slots and the stops of the other board.

use core::cell::{Cell, RefCell};
use core::task::Waker;
use core::time::Duration;

use canzone::config::{FrameTransmissionConfig, TimestampSource};
use canzone::{ConfigMode, FdCan, FdCanInstance, InterruptLine};
use critical_section::Mutex;
use embassy_stm32::Peri;
use embassy_stm32::pac;
use embassy_stm32::peripherals::TIM3;
use embassy_stm32::timer::Channel;
use heapless::Deque;
use static_cell::{ConstStaticCell, StaticCell};
use wire_weaver_can_mcan::{
    Buses, McanCan, McanHeldTx, McanHold, McanRx, McanSlotTimer, RxQueue, StopReceiver, TxFormat,
    set_filters_with_stop,
};
use ww_device::can::age::MaxAge;
use ww_device::can::hold::{
    CanHold, CanStop, Hold, SLOT_PRIORITY, SlotCounts, StopCount, StopState, TxFrame,
};
use ww_device::can::schedule::{EachSlot, SlotInterrupt, SlotStart};
use ww_device::can::{CanFilter, CanQueue, CanQueueState, CanRx, CanRxFrame, CanTx, TxStamp};
use ww_device::{Clock, EmbassyClock, Instant};
use ww_link::CanId;
use ww_link::can::{ALL, CanNodeId};
use ww_si::Micros;

use crate::board::{self, DATA, NOMINAL, ROOM};
use crate::latency::{self, NotedTimer};
use crate::masked::{Part, in_step};
use crate::node::{EVERY, OWN_SLOTS, SCHEDULE};
use crate::{costs, cycles, slots, stops, trace, watch};

const INSTANCE: FdCanInstance = FdCanInstance::FdCan1;
/// The longest data.
const LEN: usize = 64;
/// What a hold keeps: the TX FIFO, a stop, a slot and a time sync.
const FRAMES: usize = ROOM + 3;
/// Room for stops in the queue of received frames.
const STOPS: usize = 2;
/// Received frames that wait for the server.
const RX_FRAMES: usize = 64;

type Age = MaxAge<EmbassyClock>;
type HeldTx = McanHeldTx<FRAMES, LEN, Age>;
/// The transmit half of the controller, as the bus's users get it.
pub type OneBus = Watched<HeldTx>;

/// What sends slots and stops: the controller, or the one bus of a `RedundantCan`.
#[cfg(not(feature = "redundant"))]
pub type Can = OneBus;
#[cfg(feature = "redundant")]
pub type Can = &'static with_redundant::OnBuses;

type Interrupt = SlotInterrupt<Can, NotedTimer, OWN_SLOTS, EachSlot>;

static CAN: StaticCell<McanCan> = StaticCell::new();
/// A value that waited for a whole cycle is dropped, as the next one is there.
static HOLD: McanHold<FRAMES, LEN, Age> = McanHold::new(Hold::with_max_age(MaxAge::new(
    EmbassyClock,
    Duration::from_micros(EVERY as u64),
)));
static RX_QUEUE: ConstStaticCell<RxQueue<{ RX_FRAMES + STOPS }, LEN, STOPS>> =
    ConstStaticCell::new(RxQueue::new());
pub static STOP: StopReceiver = StopReceiver::new(stops::on_stop);

/// Hands the slots over to the handler of the timer.
static INTERRUPT: Mutex<Cell<Option<Interrupt>>> = Mutex::new(Cell::new(None));
/// Hands the stamps' source over to the handler of line 0.
static STAMPER: Mutex<Cell<Option<HeldTx>>> = Mutex::new(Cell::new(None));
/// The stamps of the server's own marks: the time sync.
static SYNC_STAMPS: Mutex<RefCell<Deque<TxStamp, 4>>> = Mutex::new(RefCell::new(Deque::new()));

/// Marks from here on are slots, with the item in the low bits. A time sync has marks up to 15.
const SLOT_MARKS: u8 = 0x80;

/// The clock of the server and the count of TIM3, read together.
fn clock_and_count() -> (Instant, u16) {
    critical_section::with(|_| (EmbassyClock.now(), pac::TIM3.cnt().read().cnt()))
}

/// The halves for the server, the handle for stops, and the controller for its counts.
pub struct Parts<Tx, Rx> {
    pub can: &'static McanCan,
    pub bus: OneBus,
    pub stopper: Can,
    pub tx: Tx,
    pub rx: Rx,
}

/// Takes the controller on the bus. The handlers may run from now on, but the slots only after [start_slots].
pub fn start(
    mut can: FdCan<ConfigMode>,
    timer: Peri<'static, TIM3>,
    own: CanNodeId,
) -> (Parts<impl CanTx, impl CanRx>, NotedTimer) {
    // it starts TIM3, which the controller takes its timestamps from
    let timer = McanSlotTimer::new(timer, Channel::Ch1, clock_and_count);
    cycles::meet_timer();

    can.set_nominal_bit_timing(NOMINAL);
    can.set_data_bit_timing(DATA);
    can.set_frame_transmit(FrameTransmissionConfig::AllowFdCanAndBRS);
    can.set_timestamp_counter_source(TimestampSource::FromTIM3);
    can.set_automatic_bus_off_recovery(false); // the driver waits longer each time
    let mut can = costs::measure(can);
    set_filters_with_stop(&mut can, &[CanFilter::to_node(own), CanFilter::MULTICAST])
        .expect("two filter elements for each filter");
    let can = can
        .into_normal()
        .map_err(|(error, _)| error)
        .expect("the bus is idle for 11 bits within the timeout");
    let format = TxFormat::Fd {
        bit_rate_switching: true,
    };
    let can = McanCan::new_with_stop(can, format, RX_QUEUE.take(), &STOP)
        .with_timestamps(clock_and_count);
    let can: &'static McanCan = CAN.init(can);
    let buses = if cfg!(feature = "redundant") {
        Buses::Several
    } else {
        Buses::One
    };
    let (held, rx) = can.split_held(&HOLD, buses);
    critical_section::with(|cs| STAMPER.borrow(cs).set(Some(held)));
    (
        parts(can, Watched(held), Watched(rx)),
        NotedTimer::new(timer),
    )
}

#[cfg(not(feature = "redundant"))]
fn parts(
    can: &'static McanCan,
    bus: OneBus,
    rx: Watched<McanRx<'static>>,
) -> Parts<impl CanTx, impl CanRx> {
    Parts {
        can,
        bus,
        stopper: bus,
        tx: bus,
        rx,
    }
}

#[cfg(feature = "redundant")]
fn parts(
    can: &'static McanCan,
    bus: OneBus,
    rx: Watched<McanRx<'static>>,
) -> Parts<impl CanTx, impl CanRx> {
    let all = with_redundant::start(bus);
    let (tx, rx) = all.split::<_, 63, LEN>([rx]);
    Parts {
        can,
        bus,
        stopper: all,
        tx,
        rx,
    }
}

/// The one bus as one of several.
#[cfg(feature = "redundant")]
mod with_redundant {
    use super::*;
    use ww_device::can::mutex::CriticalSectionRawMutex;
    use ww_device::can::redundant::{CopyWindow, Own, RedundantCan, Slots};

    use crate::node::Syncs;

    pub type OnBuses =
        RedundantCan<CriticalSectionRawMutex, OneBus, EmbassyClock, 1, Own<&'static Syncs>, Slots>;

    const fn rate(rate: u32) -> core::num::NonZeroU32 {
        core::num::NonZeroU32::new(rate).expect("a bit rate above 0")
    }

    pub fn start(bus: OneBus) -> &'static OnBuses {
        static ALL_BUSES: StaticCell<OnBuses> = StaticCell::new();
        let window = CopyWindow::fd(rate(board::NOMINAL_RATE), rate(board::DATA_RATE));
        let can = RedundantCan::new([bus], EmbassyClock, window);
        ALL_BUSES.init(can.with_slots().with_own_bytes(&crate::node::SYNCS))
    }
}

/// The interrupt of a slot comes this early and waits, which hides how long it takes to get there.
const START: SlotStart = SlotStart {
    wake_ahead: Micros::new(40),
    start_ahead: Micros::new(0),
};

/// Starts the slots, before their interrupt is unmasked.
pub fn start_slots(can: Can, timer: NotedTimer) {
    let mut interrupt = SCHEDULE.interrupt(can, timer).with_start(START);
    interrupt.on_interrupt(); // sets the timer for the first time
    critical_section::with(|cs| INTERRUPT.borrow(cs).set(Some(interrupt)));
}

/// What the handlers own.
pub struct TimerOwn(Option<Interrupt>);
pub struct Line0Own(Option<HeldTx>);

impl TimerOwn {
    pub const NEW: Self = TimerOwn(None);
}

impl Line0Own {
    pub const NEW: Self = Line0Own(None);
}

/// The handler of the slot timer.
#[inline(always)]
pub fn on_slot_timer(own: &mut TimerOwn) {
    latency::handler_runs();
    if own.0.is_none() {
        own.0 = critical_section::with(|cs| INTERRUPT.borrow(cs).take());
    }
    if let Some(interrupt) = &mut own.0 {
        trace::TIMER.run(|| interrupt.on_interrupt());
    }
}

/// The handler of line 0. The stamps of slots are the bench's, those of other marks go to the server.
pub fn on_line_0(own: &mut Line0Own) {
    wire_weaver_can_mcan::on_interrupt(INSTANCE, InterruptLine::Line0);
    if own.0.is_none() {
        own.0 = critical_section::with(|cs| STAMPER.borrow(cs).take());
    }
    let Some(held) = &mut own.0 else {
        return;
    };
    // the driver keeps 4
    for _ in 0..4 {
        let Some(stamp) = held.take_tx_stamp() else {
            break;
        };
        if stamp.mark >= SLOT_MARKS {
            watch::own_slot(stamp.started);
            slots::OWN.started(usize::from(stamp.mark - SLOT_MARKS), stamp.started);
        } else {
            critical_section::with(|cs| {
                let mut stamps = SYNC_STAMPS.borrow(cs).borrow_mut();
                if stamps.is_full() {
                    stamps.pop_front();
                }
                // there is room now
                _ = stamps.push_back(stamp);
            });
        }
    }
}

/// The handler of line 1.
#[inline(always)]
pub fn on_line_1() {
    let (next, at) = (trace::next(), cycles::now());
    trace::STOP.run(|| STOP.on_interrupt(INSTANCE));
    // after the function, which this would delay
    trace::LATEST_STOP.note(next, at);
}

/// A half of the driver, watched.
#[derive(Copy, Clone)]
pub struct Watched<T>(T);

impl OneBus {
    pub fn values_dropped(&self) -> u32 {
        self.0.values_dropped()
    }

    pub fn restarts(&self) -> u32 {
        self.0.restarts()
    }

    pub fn late_levels(&self) -> u32 {
        self.0.late_levels()
    }

    pub fn refused(&self) -> u32 {
        self.0.refused()
    }
}

impl<T: CanTx> CanTx for Watched<T> {
    type Error = T::Error;
    const IS_SCHEDULED: bool = T::IS_SCHEDULED;
    const DROPS_OLD: bool = T::DROPS_OLD;

    async fn send(&mut self, id: u32, data: &[u8], mark: Option<u8>) -> Result<(), T::Error> {
        self.0.send(id, data, mark).await
    }

    async fn send_frame(
        &mut self,
        id: u32,
        data: &[u8],
        mark: Option<u8>,
        is_value: bool,
    ) -> Result<(), T::Error> {
        self.0.send_frame(id, data, mark, is_value).await
    }

    fn set_age(&mut self, age: Duration) {
        self.0.set_age(age);
    }

    fn stamps_tx(&self) -> bool {
        self.0.stamps_tx()
    }

    /// The handler of line 0 took it from the driver.
    fn take_tx_stamp(&mut self) -> Option<TxStamp> {
        critical_section::with(|cs| SYNC_STAMPS.borrow(cs).borrow_mut().pop_front())
    }
}

impl<T: CanQueue> CanQueue for Watched<T> {
    const KEEPS_STOP: bool = T::KEEPS_STOP;

    fn try_send(&mut self, id: u32, data: &[u8], mark: Option<u8>) -> Result<bool, T::Error> {
        self.0.try_send(id, data, mark)
    }

    fn state(&mut self) -> CanQueueState {
        self.0.state()
    }

    fn cancel_waiting(&mut self) {
        self.0.cancel_waiting();
    }

    fn wake_on_change(&mut self, waker: &Waker) {
        self.0.wake_on_change(waker);
    }

    fn next_is_value(&mut self, is_value: bool) {
        self.0.next_is_value(is_value);
    }

    fn drop_if_old(&mut self) -> bool {
        self.0.drop_if_old()
    }

    fn has_only_dropped(&mut self) -> bool {
        self.0.has_only_dropped()
    }

    fn delivered_stop(&mut self) -> Option<StopCount> {
        self.0.delivered_stop()
    }

    fn limit_stops(
        &mut self,
        delivered: Option<StopCount>,
        now: Instant,
        window: Duration,
    ) -> bool {
        self.0.limit_stops(delivered, now, window)
    }
}

/// The frame of a slot with a mark that tells its item, for the stamp of the controller.
fn marked(frame: TxFrame<'_>) -> TxFrame<'_> {
    let item = slots::value_of(frame.data).map(slots::item_of);
    let mark = item.map(|item| SLOT_MARKS | item as u8);
    TxFrame { mark, ..frame }
}

/// The steps of the timer's interrupt, each told apart in the critical sections.
impl<T: CanHold> CanHold for Watched<T> {
    const BUSES: usize = T::BUSES;

    fn hold(&mut self) {
        in_step(Part::Hold, || self.0.hold());
    }

    fn block_starts(&mut self) {
        self.0.block_starts();
    }

    fn block_ends(&mut self) {
        self.0.block_ends();
    }

    fn go_on(&mut self) -> bool {
        in_step(Part::Move, || self.0.go_on())
    }

    fn drop_held(&mut self, is: impl FnMut(TxFrame<'_>) -> bool) -> bool {
        in_step(Part::Drop, || self.0.drop_held(is))
    }

    fn prepare_slot(&mut self, frame: TxFrame<'_>) {
        in_step(Part::Prepare, || self.0.prepare_slot(marked(frame)));
    }

    fn start_slot(&mut self, frame: TxFrame<'_>) {
        let frame = marked(frame);
        latency::queue_slot(|| in_step(Part::Slot, || self.0.start_slot(frame)));
    }

    fn send_slot(&mut self, frame: TxFrame<'_>) {
        let frame = marked(frame);
        latency::queue_slot(|| in_step(Part::Slot, || self.0.send_slot(frame)));
    }

    fn close(&mut self) {
        in_step(Part::Close, || self.0.close());
    }

    fn release(&mut self) {
        in_step(Part::Release, || self.0.release());
    }

    fn is_held(&mut self) -> bool {
        self.0.is_held()
    }

    fn slots(&mut self, bus: usize) -> SlotCounts {
        self.0.slots(bus)
    }
}

impl<T: CanStop> CanStop for Watched<T> {
    fn send_stop(&mut self, frame: TxFrame<'_>) -> bool {
        self.0.send_stop(frame)
    }

    fn move_one(&mut self) -> bool {
        self.0.move_one()
    }

    fn stop(&mut self) -> StopState {
        self.0.stop()
    }

    fn drop_stop(&mut self) {
        self.0.drop_stop();
    }
}

impl<R: CanRx> CanRx for Watched<R> {
    type Error = R::Error;

    async fn receive(&mut self, buf: &mut [u8]) -> Result<CanRxFrame, R::Error> {
        let frame = self.0.receive(buf).await?;
        if let (Some(id), Some(at), Some(data)) =
            (CanId::from_raw(frame.id), frame.stamp, buf.get(..frame.len))
        {
            note_received(id, frame.id, at, data);
        }
        Ok(frame)
    }

    fn take_rx_overflows(&mut self) -> u32 {
        let lost = self.0.take_rx_overflows();
        crate::load::add_overflows(lost);
        lost
    }
}

/// A frame of the other board, which started at `at`.
fn note_received(id: CanId, raw: u32, at: Instant, data: &[u8]) {
    if id.source != board::OTHER_NODE || id.destination != ALL {
        return;
    }
    if id.priority == ww_device::Priority::HIGHEST {
        stops::received(raw, at);
    } else if id.priority == SLOT_PRIORITY
        && let Some(value) = slots::value_of(data)
    {
        slots::OTHER.started(slots::item_of(value), at);
    }
}
