//! Holds a node's waiting frames back while the bus belongs to a schedule (TR-51): the steps of an interrupt, and their
//! logic without hardware.
//!
//! A schedule gives blocks of the bus's time to frames that go out at a set time, its slots. The controller sends in
//! the order of its queue, so an ordinary frame that waits there would hold a slot up. A timer interrupt therefore does
//! this for each block ([CanHold]):
//!
//! 1. **Hold:** it takes the waiting frames back from the controller and keeps them. A frame on the wire ends its
//!    attempt.
//! 2. **Send:** it gives the frame of each slot to the controller a while before the slot, and only starts it there.
//! 3. **Close:** it cancels the frames of slots that still wait. They are dropped, the next cycle has newer values.
//! 4. **Release:** the kept frames go back in their old order with their old identifiers, then new ones follow.
//!
//! [Hold] is the logic for one controller. What it needs from the controller is [TakeBack], a few lines over the
//! registers. A driver keeps a [Hold] beside its queue, in one lock with it.
//!
//! # One frame at a time
//!
//! A stop has to wait while interrupts are masked, and copying a CAN FD frame to or from a controller takes far longer
//! than anything else here. The steps therefore only note what is to be done, and [Hold::go_on] does it: each call
//! moves at most one frame. A driver calls it after each step until it says false, with interrupts masked for each call
//! by itself. Any other step may come between two calls, and a stop that comes there goes first.
//!
//! Between two calls, a frame that was taken back may be in the controller's memory still. The controller doesn't send
//! it from there, and takes no other frame for its place. A frame that was sent, or is dropped, is never copied.
//!
//! # No frame is sent twice
//!
//! A frame that is cancelled may be on the wire already. The controller then ends the attempt, and only after that is it
//! known whether the frame was sent. Until then the frame is neither queued again nor passed by a later one of its
//! kind. It is forgotten when it was sent, and it is the first to go back when it was not.
//!
//! Receivers may have a frame that its sender counts as failed, after an error in the last bit. The frame keeps its
//! transfer count, so they drop the repeat, as they do for a repeat by the controller.
//!
//! # Levels
//!
//! | Level | Frames | During a block |
//! |---|---|---|
//! | 7 | The stop | Not held, goes before all others of its node |
//! | 6 | Slots and the time sync ([SLOT_PRIORITY]), one transfer count ([SlotNumbers]) | Not held |
//! | 0 to 5 | All others; a server's messages 0 to 4 ([ORDINARY_MAX]), urgent events 4 and 5 ([URGENT_MAX]) | Held |
//!
//! A frame of level 6 or 7 that waits when the hold begins goes back to the controller at once, before any slot. Held
//! until the release, a sync would leave after slots with later counts. A schedule keeps the sync out of its blocks
//! by not queueing one shortly before them.
//!
//! # The stop
//!
//! A stop is one frame of level 7 ([CanStop]). It goes before every frame of its node that still waits, also outside a
//! hold and without a schedule: these are taken back, the stop is queued, and they follow it in their old order. It is
//! sent with one call, also from an interrupt. A driver with a [Hold] sets
//! [CanTx::IS_SCHEDULED](super::CanTx::IS_SCHEDULED) also when no schedule runs: a stop may pass a split message only at
//! level 4 and below.
//!
//! The [Hold] keeps a copy of the stop until the controller reports it as sent and acknowledged. The stop therefore
//! outlasts what the other frames don't: [Hold::reset], a bus-off, and [Hold::drop_waiting].
//!
//! On several buses the stop is kept without a limit until one of them delivered it. The others then have one copy
//! window left, and give it up after that ([Hold::limit_stops]): a bus that comes back later must not stop a machine that
//! was started again. `redundant::RedundantCan` sees to it.
//!
//! A controller may have a TX buffer for the stop beside its queue ([TakeBack::HAS_STOP_BUFFER]). The other frames then
//! stay where they are when they don't stand in its way.
//!
//! # A frame that hardware starts
//!
//! A controller may have hardware beside it that requests the prepared frame at its time, such as a timer and a DMA
//! ([TakeBack::arm]). The frame then starts on time whatever the CPU does. From [Hold::arm_slot] on the hardware may
//! request it at any moment, also in the middle of a call. So two rules hold:
//!
//! - Every call first asks whether the hardware did ([TakeBack::armed_started]), before it counts or cancels anything.
//! - Whatever needs the queue, a stop too, first [calls the frame off](TakeBack::call_off). From then on nobody but the
//!   CPU requests it. When the hardware was faster, the frame is one that was started, and it goes out once. Otherwise
//!   it is prepared again as after every stop, and [armed](Hold::arm_slot) again when there is time left. Else the
//!   interrupt starts it, or it is dropped with the block.
//!
//! # The age of a value
//!
//! A `Hold` with a [MaxAge] drops a published value that waited too long, with a schedule or without
//! one, see [age](super::age). The driver calls [Hold::go_on] when the time has come that [Hold::next_old] gave last.
//!
//! # Memory
//!
//! `FRAMES` is how many frames a [Hold] can keep: those of the controller's queue ([TakeBack::DEPTH]) and at least 3
//! more, one each for a stop, a slot and a time sync. A sync leaves the room of the other two free, and a slot that of
//! the stop, so the first stop always finds room. Further ones are kept while there is room left. `LEN` is the longest
//! data, 8 bytes or 64.
//!
//! # When the controller forgets its frames
//!
//! A new node id or bit rate takes a controller through a mode that clears its queue. What became of the frames in it is
//! then never told, and the driver says so with [Hold::reset]. Before that it gets those that are still in the
//! controller's memory with [Hold::save].

mod partial;
mod steps;

use core::ops::Range;
use core::time::Duration;

use ww_client_server::ww_si::{Count, units};
use ww_link::can::may_overtake;

use super::age::{Age, MaxAge, NoAge};
use crate::time::Instant;
use crate::{Clock, Priority};

pub use steps::{Arming, CanHold};

/// The level of slots, which they share with the time sync of the bus.
pub const SLOT_PRIORITY: Priority = Priority::saturating(6);

/// The highest level of a server's messages on a bus with a schedule ([CanTx::IS_SCHEDULED](super::CanTx::IS_SCHEDULED)):
/// a slot may pass a split message of this level at every receiver, and of no higher one.
pub const ORDINARY_MAX: Priority = Priority::saturating(4);

/// The highest level of an urgent event (`UrgentQueue`) on such a bus: a block holds it.
pub const URGENT_MAX: Priority = Priority::saturating(5);

/// The places a [Hold] has beside those of the controller's queue: for a stop, a slot and a sync.
const PASSING: usize = 3;

const _: () = {
    assert!(
        URGENT_MAX.level() < SLOT_PRIORITY.level(),
        "no event goes out in a block"
    );
    assert!(
        may_overtake(SLOT_PRIORITY, ORDINARY_MAX),
        "a slot passes every split message"
    );
    assert!(
        may_overtake(Priority::HIGHEST, ORDINARY_MAX),
        "a stop passes every split message"
    );
    assert!(
        !may_overtake(SLOT_PRIORITY, Priority::saturating(5)),
        "it would break a split message of level 5"
    );
};

/// The levels of [SlotNumbers].
const SLOT_LEVEL: u8 = SLOT_PRIORITY.level();
const STOP_LEVEL: u8 = Priority::HIGHEST.level();

/// The transfer count in an identifier.
const COUNT_MASK: u32 = 0x3F;

/// The level in the identifier `id` of the bus link.
const fn level(id: u32) -> u8 {
    7 - (id >> 26 & 0b111) as u8
}

/// Whether the frame `id` is a stop for a [Hold].
#[cfg(feature = "redundant")]
pub(super) const fn is_stop(id: u32) -> bool {
    matches!(Kind::of(id), Kind::Stop)
}

/// Whether the frame `id` is of the level of slots and the time sync.
#[cfg(feature = "redundant")]
pub(super) const fn is_slot_level(id: u32) -> bool {
    level(id) == SLOT_LEVEL
}

/// The first mark of the frames of slots. The time sync has marks up to 15.
#[cfg(feature = "slot-servo")]
pub const SLOT_MARKS: u8 = 0x80;

/// How many stamps of slots a driver keeps for each bus, see [CanHold::take_slot_start]. The controller stamps a frame when
/// it has ended. The next slot may be prepared before that, and even be over before the interrupt reads the stamp.
#[cfg(feature = "slot-servo")]
pub const SLOT_STAMPS: usize = 2;

/// A frame to send, see [CanTx::send](super::CanTx::send).
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
#[cfg_attr(feature = "defmt", derive(defmt::Format))]
pub struct TxFrame<'a> {
    /// 29 bits.
    pub id: u32,
    pub data: &'a [u8],
    pub mark: Option<u8>,
}

/// Where the controller keeps a frame that waits: the number of its TX buffer.
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
#[cfg_attr(feature = "defmt", derive(defmt::Format))]
pub struct Place(pub u8);

/// A frame that [was taken back](TakeBack::take_back). Its data stays in the controller until [TakeBack::read].
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
#[cfg_attr(feature = "defmt", derive(defmt::Format))]
pub struct Taken {
    /// 29 bits.
    pub id: u32,
    pub mark: Option<u8>,
}

/// What became of a frame that left the controller.
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
#[cfg_attr(feature = "defmt", derive(defmt::Format))]
pub enum Outcome {
    /// It was sent and acknowledged, also when it was cancelled during that attempt.
    Sent,
    /// It was cancelled, and either never started or its last attempt failed.
    NotSent,
}

/// Which of the frames that were taken back is read first, see [TakeBack::read_first].
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub enum ReadFirst {
    /// None of them is better than another.
    Any,
    /// The next frame that is queued or prepared takes the place of this one.
    At(Place),
    /// None in this step, which took its time already.
    NotNow,
}

/// What [Hold] needs from a controller. Every call is made with the driver's lock held and returns at once.
///
/// On an M_CAN (RM0444, RM0468: "Transmit cancellation") cancelling is "not intended for Tx FIFO operation": one
/// cancelled frame in the middle of the FIFO leaves a hole. All waiting frames are therefore cancelled together, which
/// empties it. The registers tell the outcome of each: `TXBRP` stays set while its attempt lasts, then `TXBCF` is set,
/// and `TXBTO` too when the frame was sent.
///
/// **Configuration mode.** Setting `CCE` clears `TXBRP`, `TXBTO` and `TXBCF` (RM0444, "Software initialization"), so
/// outcomes that weren't read by then are lost. A driver that takes its controller through that mode, for the filters
/// of a new node id or for a bit rate, calls [Hold::save] until it says false before that mode, and [Hold::reset]
/// before the controller is back on the bus and before any other call of the [Hold]. The same goes for every other
/// reset of the controller. A bus-off keeps the registers and needs none.
pub trait TakeBack {
    /// How many frames the controller's queue has room for.
    const DEPTH: usize;

    /// Frames in the controller right now, with the one on the wire and one in the
    /// [buffer for the stop](Self::HAS_STOP_BUFFER) (M_CAN: the bits set in `TXBAR` or `TXBRP`). A request
    /// stays in `TXBAR` while the controller scans its buffers, and moves to `TXBRP` after that. Read `TXBAR` first, or
    /// one that moves between the two reads is missed.
    fn waiting(&mut self) -> usize;

    /// Whether the controller has a TX buffer for the stop beside its queue, whose frame goes next when it has the lowest
    /// identifier: [queue_stop](Self::queue_stop) then uses it. False by default.
    ///
    /// On an STM32H72x and H73x such a buffer beside a TX FIFO may swap two frames of the FIFO (ES0491, 2.22.2 "Tx FIFO
    /// messages inverted under specific buffer usage and priority setting"). The sheet's first remedy is that "only one Tx
    /// FIFO element is pending for transmission at any time". While the buffer is in use, a driver therefore refuses a
    /// frame for a FIFO that isn't empty, and it refuses a stop while more than one frame of the FIFO is pending. The
    /// [Hold] then takes these back and tries again.
    const HAS_STOP_BUFFER: bool = false;

    /// Queues a frame behind the others, false when there is no room or the controller is off the bus.
    ///
    /// The place of a frame that was [taken back](Self::take_back) or [watched](Self::queue_watched) is no room until
    /// its [outcome](Self::outcome) was read: a new request clears the registers that tell it. In a TX FIFO of M_CAN the
    /// places of frames that were cancelled behind the one on the wire are no room either until that attempt ends.
    fn queue(&mut self, frame: TxFrame<'_>) -> bool;

    /// [Self::queue], and [Self::outcome] tells what became of the frame. `None` when it isn't queued.
    fn queue_watched(&mut self, frame: TxFrame<'_>) -> Option<Place>;

    /// [Self::queue_watched] for a stop. A controller that [has a buffer](Self::HAS_STOP_BUFFER) for it puts it there, at
    /// a [Place] of its own.
    fn queue_stop(&mut self, frame: TxFrame<'_>) -> Option<Place> {
        self.queue_watched(frame)
    }

    /// Cancels the frame in the buffer for the stop; [Self::outcome] tells what became of it. Does nothing without
    /// [that buffer](Self::HAS_STOP_BUFFER).
    fn cancel_stop(&mut self) {}

    /// Cancels every waiting frame of the queue and hands each to `taken`, in the order they were queued, without its
    /// data. One on the wire is among them; it ends its attempt and isn't repeated. Frames that were cancelled before
    /// are left out, and so is one in the [buffer for the stop](Self::HAS_STOP_BUFFER).
    ///
    /// The place of each stays taken until its [outcome](Self::outcome) was told and, when it was not sent, until
    /// [read](Self::read) or [forget](Self::forget) was called for it.
    fn take_back(&mut self, taken: impl FnMut(Place, Taken));

    /// Copies the data of a frame that was taken back to the start of `data`, and says how long it is. Asked once for a
    /// frame, before its [outcome](Self::outcome) or after. `None` when it can't be read: the frame is then dropped, as
    /// after [forget](Self::forget).
    fn read(&mut self, place: Place, data: &mut [u8]) -> Option<usize>;

    /// Which frame to [read](Self::read) first while a stop, a slot or a sync waits for a place, or before a slot does
    /// ([CanHold::clear_way]). It returns at once, and a wrong answer only costs time. A controller that names
    /// the one in the way takes the waiting frame as soon as that one was read, whatever it still has of the others. By
    /// default it is any of them, for a controller that takes no frame before all were read.
    fn read_first(&mut self) -> ReadFirst {
        ReadFirst::Any
    }

    /// Nobody will [read](Self::read) the frame that was taken back from `place`. Its [outcome](Self::outcome) is still
    /// asked for, unless it was told before.
    fn forget(&mut self, place: Place);

    /// What became of the frame that was at `place`, `None` while it waits or is on the wire. It is told once.
    ///
    /// It may tell what the last call of [waiting](Self::waiting) saw, or of one that queues, or the start of the
    /// driver's step.
    fn outcome(&mut self, place: Place) -> Option<Outcome>;

    /// False when [outcome](Self::outcome) has nothing to tell of any place, which saves asking for each. True by default.
    fn has_outcomes(&self) -> bool {
        true
    }

    /// Writes the frame of a slot to where the next one is queued, without a request to send it. False when there is no
    /// room or the controller can't, which is so by default. It takes the place of one that was prepared before.
    ///
    /// Every other frame that is queued takes that place, and the prepared frame is gone.
    fn prepare(&mut self, frame: TxFrame<'_>) -> bool {
        let _ = frame;
        false
    }

    /// Whether a [prepared](Self::prepare) frame is still there.
    fn is_prepared(&self) -> bool {
        false
    }

    /// Requests to send the [prepared](Self::prepare) frame, which is then [watched](Self::queue_watched). `None` when
    /// it is gone, or can't go now. A slot begins with this call, so it does nothing else first.
    fn start(&mut self) -> Option<Place> {
        None
    }

    /// Has hardware request the [prepared](Self::prepare) frame at `at`. From then on nothing but the three calls below
    /// touches the place of the frame, and the driver queues no other frame there.
    ///
    /// In every other case the frame stays prepared: [Arming::Later] when it can't right now, as another frame has to end
    /// before. [Arming::Never] when `at` is too close or over, or without such hardware, which is so by default.
    fn arm(&mut self, at: Instant) -> Arming {
        let _ = at;
        Arming::Never
    }

    /// Where the frame of [arm](Self::arm) is once the hardware requested it, which is then
    /// [watched](Self::queue_watched). It is told once, here or by [call_off](Self::call_off). `None` until then, and
    /// without such a frame.
    ///
    /// [waiting](Self::waiting) may count the frame before this told of it.
    fn armed_started(&mut self) -> Option<Place> {
        None
    }

    /// Stops the hardware, without a wait: it requests nothing after this call. `None` when it hadn't requested the
    /// frame of [arm](Self::arm), which is then a [prepared](Self::prepare) one again, unless the controller lost it.
    /// Otherwise as [armed_started](Self::armed_started).
    ///
    /// The driver does the same by itself before the controller leaves the bus for its configuration mode or a bus-off.
    /// The next [armed_started](Self::armed_started) or [call_off](Self::call_off) still tells of a frame that was
    /// requested before.
    fn call_off(&mut self) -> Option<Place> {
        None
    }
}

/// Sends a stop past everything else that a node has to send. A controller with a [Hold] has it, and
/// `&redundant::RedundantCan` for a node on several buses. None of the calls waits, so an interrupt can make them, and
/// none needs a schedule.
///
/// Publish a stop, to all nodes or to a group. It can reach a server twice, so its handler has to stand a repeat: a
/// receiver can't tell a repeat from the first stop of a node that started again and counts from 0, and delivers both. A
/// repeated frame to one node is dropped, as it would run a call twice, and so may be such a first stop.
pub trait CanStop {
    /// Sends a stop: one frame, whose identifier is of level 7. The node's frames that wait go after it. A copy is kept
    /// until the stop was acknowledged, and queued again after a reset of the controller or a bus-off.
    ///
    /// True when it is on its way, also when the same stop was already: two that differ in their transfer count alone
    /// are the same, unless another bus of the node delivered the first one. Then this one is new, and replaces it.
    /// False when other stops take all the memory, which the first one never finds, or when the data is too long for the
    /// bus.
    fn send_stop(&mut self, frame: TxFrame<'_>) -> bool;

    /// Moves at most one frame to or from the controller, as [CanHold::go_on] does, for a driver whose
    /// [send_stop](Self::send_stop) only notes the stop so that its critical sections are short: call it after that and
    /// after [drop_stop](Self::drop_stop) until it says false. By default those two leave nothing.
    fn move_one(&mut self) -> bool {
        false
    }

    /// Whether a stop still waits for its acknowledgement.
    fn stop(&mut self) -> StopState;

    /// Gives up every stop that waits. One on the wire ends its attempt.
    ///
    /// A bus that nobody acknowledges on keeps its stop for as long as that lasts, and sends it afterwards. With several
    /// buses that is so until one of them delivered it: the others give it up a copy window later by themselves.
    fn drop_stop(&mut self);
}

/// Whether a stop still waits, see [CanStop::stop].
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
#[cfg_attr(feature = "defmt", derive(defmt::Format))]
pub enum StopState {
    /// None waits: each was acknowledged or given up.
    Idle,
    /// One waits on some of the buses. The others have sent it.
    SomeBuses,
    /// One waits, on every bus.
    Waiting,
}

/// The transfer count of a stop, to tell which of two is the later one. See [Hold::delivered_stop].
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
#[cfg_attr(feature = "defmt", derive(defmt::Format))]
pub struct StopCount(u8);

impl StopCount {
    pub(super) const fn of(id: u32) -> Self {
        StopCount((id & COUNT_MASK) as u8)
    }

    /// Whether `self` is `other` or an earlier stop. Of stops that wait at the same time, at most a few apart.
    pub(super) const fn is_up_to(self, other: Self) -> bool {
        other.0.wrapping_sub(self.0) & (COUNT_MASK as u8) < 32
    }

    /// A bit for each count.
    #[cfg(feature = "redundant")]
    pub(super) const fn bit(self) -> u64 {
        1 << self.0
    }

    /// The later one of two.
    #[must_use]
    pub const fn latest(self, other: Self) -> Self {
        if self.is_up_to(other) { other } else { self }
    }
}

/// The transfer counts of level 6 and level 7. A server's sink and an interrupt both send at these levels, and a frame
/// gets its count when it is queued, so the counts are in the order of the frames. One for each node, however many
/// buses it is on, in one lock with the queue.
#[derive(Clone, Debug, Default)]
pub struct SlotNumbers {
    slots: u8,
    stops: u8,
}

impl SlotNumbers {
    /// Both start at 0, also when the node starts again. A receiver delivers a published stop with a count it had before,
    /// so none is lost by that ([CanReceiver](ww_link::can::CanReceiver)).
    pub const fn new() -> Self {
        SlotNumbers { slots: 0, stops: 0 }
    }

    /// Calls `queue` with `id`, whose count is the next one when it is of level 6 or 7. The count is used up when `queue`
    /// returns true.
    pub fn number(&mut self, id: u32, queue: impl FnOnce(u32) -> bool) -> bool {
        let count = match level(id) {
            SLOT_LEVEL => &mut self.slots,
            STOP_LEVEL => &mut self.stops,
            _ => return queue(id),
        };
        let is_queued = queue(id & !COUNT_MASK | u32::from(*count));
        if is_queued {
            *count = (*count + 1) & COUNT_MASK as u8;
        }
        is_queued
    }

    /// Whether no frame of the level of `id`, which was numbered here, got a count after it.
    #[cfg(feature = "redundant")]
    pub(super) fn is_last(&self, id: u32) -> bool {
        let next = match level(id) {
            SLOT_LEVEL => self.slots,
            STOP_LEVEL => self.stops,
            _ => return true,
        };
        u32::from(next) == ((id & COUNT_MASK) + 1) & COUNT_MASK
    }

    /// The count of `id` was used up for a frame that no bus took: the next one of its level gets it, unless a frame got
    /// a later one meanwhile.
    #[cfg(feature = "redundant")]
    pub(super) fn give_back(&mut self, id: u32) {
        if !self.is_last(id) {
            return;
        }
        let count = (id & COUNT_MASK) as u8;
        match level(id) {
            SLOT_LEVEL => self.slots = count,
            STOP_LEVEL => self.stops = count,
            _ => {}
        }
    }

    /// Whether two identifiers differ in their count alone, or not at all.
    #[cfg(feature = "redundant")]
    pub(super) const fn is_same(id: u32, other: u32) -> bool {
        (id ^ other) & !COUNT_MASK == 0
    }
}

/// What became of the slots' frames.
#[derive(Copy, Clone, Debug, Default, PartialEq, Eq)]
#[cfg_attr(feature = "defmt", derive(defmt::Format))]
pub struct SlotCounts {
    pub sent: Count<units::Frame, u32>,
    /// Not sent before the block was closed, or never queued.
    pub dropped: Count<units::Frame, u32>,
    /// Stops this node sent between a hold and its close. Each may have delayed a slot by its own length, on any node.
    pub stops: Count<units::Frame, u32>,
}

pub(super) fn add_one(count: &mut Count<units::Frame, u32>) {
    *count = Count::new(count.get().wrapping_add(1));
}

impl SlotCounts {
    /// Nothing so far.
    pub(super) const NEW: Self = SlotCounts {
        sent: Count::new(0),
        dropped: Count::new(0),
        stops: Count::new(0),
    };

    fn add(&mut self, outcome: Outcome) {
        add_one(match outcome {
            Outcome::Sent => &mut self.sent,
            Outcome::NotSent => &mut self.dropped,
        });
    }
}

/// What a frame is to the hold.
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
enum Kind {
    /// Goes back at the release.
    Ordinary,
    /// The time sync: goes back at once.
    Sync,
    /// Goes back at once and before the others, and is kept until it was sent.
    Stop,
    /// Goes back at once, until the block is closed.
    Slot,
}

impl Kind {
    /// Of a frame that didn't come as a slot.
    const fn of(id: u32) -> Self {
        if level(id) > SLOT_PRIORITY.level() {
            Kind::Stop
        } else if level(id) == SLOT_PRIORITY.level() {
            Kind::Sync
        } else {
            Kind::Ordinary
        }
    }

    /// Whether [Hold::waiting] counts such a frame.
    const fn is_waiting(self) -> bool {
        matches!(self, Kind::Ordinary | Kind::Sync)
    }

    /// Whether such a frame leaves a place free for one of kind `other`, when none of that kind waits. A sync that is
    /// refused is tried again, a slot is dropped, and a stop must go out.
    const fn yields_to(self, other: Self) -> bool {
        matches!(
            (self, other),
            (Kind::Sync, Kind::Slot | Kind::Stop) | (Kind::Slot, Kind::Stop)
        )
    }
}

/// Where a [Kept] frame is.
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
enum At {
    /// Only here
    Here,
    /// A stop in the controller too, which sends it
    Queued(Place),
    /// It was cancelled in the controller, and its outcome isn't known yet
    Cancelled(Place),
    /// It wasn't sent, and its data is still in the controller
    Unread(Place),
}

impl At {
    const fn place(self) -> Option<Place> {
        match self {
            At::Here => None,
            At::Queued(place) | At::Cancelled(place) | At::Unread(place) => Some(place),
        }
    }

    /// Whether the controller counts it as [waiting](TakeBack::waiting).
    const fn is_open(self) -> bool {
        matches!(self, At::Queued(_) | At::Cancelled(_))
    }
}

/// A frame the controller doesn't have or was asked to give back, or a stop. Its data is apart, so that one that
/// changes its place in the order doesn't move it.
#[derive(Copy, Clone, Debug)]
struct Kept<D> {
    id: u32,
    mark: Option<u8>,
    kind: Kind,
    at: At,
    /// Which entry of [Hold::data] belongs to it
    memory: u8,
    len: u8,
    /// Its data was read
    has_data: bool,
    /// [Hold::drop_held] asked about it
    is_checked: bool,
    /// When it is too old, for a value with a limit
    due: Option<D>,
    /// When a stop is given up, once another bus delivered it
    give_up: Option<Instant>,
}

impl<D: Copy> Kept<D> {
    /// Without its data.
    const fn new(id: u32, mark: Option<u8>, kind: Kind, at: At, memory: u8) -> Self {
        Kept {
            id,
            mark,
            kind,
            at,
            memory,
            len: 0,
            has_data: false,
            is_checked: false,
            due: None,
            give_up: None,
        }
    }
}

/// The data of a kept frame, aligned so that a copy moves whole words.
#[derive(Copy, Clone, Debug)]
#[repr(align(4))]
struct Data<const LEN: usize>([u8; LEN]);

/// The frame of the next slot, in the last entry of [Hold::kept].
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
enum Next {
    None,
    /// The controller doesn't have it
    Here,
    /// The controller has it, unless another frame took its place. No other frame that goes before it is kept here but
    /// stops that the controller has: [Hold::request_slot] doesn't look
    Prepared,
    /// It was requested, and isn't [watched](Hold::watched) yet
    Requested(Place),
    /// The controller has it, and hardware requests it at its time, if it hasn't yet
    Armed,
    /// Hardware requested it, and it is [watched](Hold::watched). The interrupt of its slot hasn't come yet, which must
    /// not send it again
    Started,
}

/// A frame in the controller whose outcome is of interest, without a copy of it.
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
struct Watched<D> {
    place: Place,
    what: Watch<D>,
}

#[derive(Copy, Clone, Debug, PartialEq, Eq)]
enum Watch<D> {
    /// A published value, and when it is too old
    Value(D),
    /// Goes back to the controller when it is taken from it
    Sync,
    /// Dropped when the block is closed
    Slot,
    /// Cancelled for good
    Dropped,
    /// Cancelled for good too, and [missing](Hold::missing) unless it was sent all the same
    Missing,
}

impl<D> Watch<D> {
    /// Of a frame that passes the ordinary ones, `kind` being a slot or the sync.
    const fn of(kind: Kind) -> Self {
        match kind {
            Kind::Slot => Watch::Slot,
            _ => Watch::Sync,
        }
    }
}

/// The controller didn't take a frame.
struct NoRoom;

/// What happens to the slots that are taken back.
#[derive(Copy, Clone, Debug)]
enum Slots {
    /// Their time is over
    Dropped,
    /// They go back to the controller, as many as there is memory for beside `reserved` more frames
    Kept { reserved: usize },
}

#[derive(Copy, Clone, Debug, PartialEq, Eq)]
enum Phase {
    Open,
    Held,
    /// The slots are over, the ordinary frames are still held
    Closed,
}

/// The frames of one controller during a block, see the [module docs](self). Its methods take the controller, and the
/// driver calls them with interrupts masked:
///
/// - [go_on](Self::go_on) after each of the others until it says false, each call with interrupts masked for itself.
///   Also in the interrupt for a frame that was sent or cancelled, and for the end of a bus-off
/// - [try_send](Self::try_send) for each frame of [CanTx](super::CanTx) and [CanQueue](super::CanQueue)
/// - [drop_waiting](Self::drop_waiting) for [CanQueue::cancel_waiting](super::CanQueue::cancel_waiting), and in the
///   bus-off interrupt of a driver that drops its frames there
/// - [drop_all_but](Self::drop_all_but) for [CanQueue::cancel_all_but](super::CanQueue::cancel_all_but)
/// - [save](Self::save) before the controller forgets its frames, and [reset](Self::reset) after
/// - the steps of [CanHold]
/// - the calls of [CanStop]
/// - [set_age](Self::set_age), [next_is_value](Self::next_is_value), [drop_if_old](Self::drop_if_old) and
///   [next_old](Self::next_old), for a limit on the age of a value: `A` is a [MaxAge], or [NoAge] by default
#[derive(Debug)]
pub struct Hold<const FRAMES: usize, const LEN: usize, A: Age = NoAge> {
    phase: Phase,
    /// The first `len` are in use: the stops, then the others, the oldest one of each kind first. The last one is that
    /// of `next`, if there is one
    kept: [Kept<A::Due>; FRAMES],
    len: usize,
    data: [Data<LEN>; FRAMES],
    next: Next,
    /// When the hardware is to request the frame of `next`, until it can't any more
    arm_at: Option<Instant>,
    watched: [Option<Watched<A::Due>>; FRAMES],
    slots: SlotCounts,
    /// The last stop that was delivered, `None` once there is a new one
    delivered: Option<StopCount>,
    /// The last stop known to be delivered on another bus, while one waits here
    elsewhere: Option<StopCount>,
    /// Every bus has to deliver a stop
    stops_on_every_bus: bool,
    age: A,
    /// When the value is too old that is offered now, `None` for another frame
    offered: Option<A::Due>,
    /// Frames dropped since one was last seen to go out, too old or picked by [drop_held](Self::drop_held)
    missing: usize,
    /// Another frame waits, or was queued, since the last one was dropped
    has_others: bool,
    /// A stop is kept, and the frames that went to the controller before it have to be taken back first
    passes_all: bool,
}

impl<const FRAMES: usize, const LEN: usize> Default for Hold<FRAMES, LEN> {
    fn default() -> Self {
        Self::new()
    }
}

impl<const FRAMES: usize, const LEN: usize> Hold<FRAMES, LEN> {
    /// Nothing is held, and no value is too old.
    pub const fn new() -> Self {
        Self::with_age(NoAge)
    }
}

impl<const FRAMES: usize, const LEN: usize, C: Clock> Hold<FRAMES, LEN, MaxAge<C>> {
    /// Nothing is held, and values are dropped by `age`.
    pub const fn with_max_age(age: MaxAge<C>) -> Self {
        Self::with_age(age)
    }

    /// Values dropped so far because they were too old, wrapping.
    pub const fn values_dropped(&self) -> Count<units::Frame, u32> {
        self.age.values_dropped()
    }
}

impl<const FRAMES: usize, const LEN: usize, A: Age> Hold<FRAMES, LEN, A> {
    const fn with_age(age: A) -> Self {
        const { assert!(LEN == 8 || LEN == 64, "the data of a CAN or CAN FD frame") };
        const { assert!(FRAMES <= u8::MAX as usize, "an entry is found by a byte") };
        let mut kept = [Kept::new(0, None, Kind::Ordinary, At::Here, 0); FRAMES];
        let mut at = 0;
        while at < FRAMES {
            kept[at].memory = at as u8;
            at += 1;
        }
        Hold {
            phase: Phase::Open,
            kept,
            len: 0,
            data: [Data([0; LEN]); FRAMES],
            next: Next::None,
            arm_at: None,
            watched: [None; FRAMES],
            slots: SlotCounts::NEW,
            delivered: None,
            elsewhere: None,
            stops_on_every_bus: false,
            age,
            offered: None,
            missing: 0,
            has_others: false,
            passes_all: false,
        }
    }

    /// One of several buses, each with nodes that no other one reaches: this one keeps a stop until it delivered it,
    /// however late that is, also when another bus did.
    #[must_use]
    pub const fn with_stops_on_every_bus(mut self) -> Self {
        self.stops_on_every_bus = true;
        self
    }

    /// Queues a frame that is no slot, false when it has to wait: there is no room, or a hold keeps ordinary frames
    /// back, or some of them aren't back in the controller yet. The caller tries again after the next change. During a
    /// hold, a sync that finds the controller full is kept and goes out as soon as there is room; it gets false when
    /// the memory is full, and while a slot is [prepared](Self::prepare_slot).
    ///
    /// A frame of level 7 is a stop, see [send_stop](Self::send_stop). Here it isn't compared with one that waits.
    ///
    /// # Panics
    ///
    /// With more than `LEN` bytes of data.
    pub fn try_send<C: TakeBack>(&mut self, can: &mut C, frame: TxFrame<'_>) -> bool {
        self.on_change(can);
        self.try_send_tidy(can, frame)
    }

    /// [try_send](Self::try_send) for a driver that masks interrupts for one step only. `None` when values are too old: then
    /// call [tidy_step](Self::tidy_step) until it says false, each time in a critical section of its own, and try again.
    ///
    /// # Panics
    ///
    /// As [try_send](Self::try_send).
    pub fn try_send_step<C: TakeBack>(&mut self, can: &mut C, frame: TxFrame<'_>) -> Option<bool> {
        self.settle(can);
        if self.has_old() || self.old_kept().is_some() {
            return None;
        }
        Some(self.try_send_tidy(can, frame))
    }

    /// After the outcomes were read and the old values dropped.
    fn try_send_tidy<C: TakeBack>(&mut self, can: &mut C, frame: TxFrame<'_>) -> bool {
        // here, so that no interrupt finds such a frame in the controller
        assert!(frame.data.len() <= LEN, "a frame too long for this bus");
        let kind = Kind::of(frame.id);
        let is_queued = match kind {
            Kind::Stop => return self.pass_all(can, frame),
            _ if self.is_free() => {
                let due = self.offered.filter(|_| kind == Kind::Ordinary);
                let now = self.age.now();
                if due.is_some_and(|due| A::is_old(&due, now)) {
                    // `drop_if_old` tells the driver so
                    return false;
                }
                let queued = Self::queue(can, frame, due);
                if let Ok(Some(value)) = queued {
                    self.watch(value.place, value.what);
                    self.offered = None;
                }
                queued.is_ok()
            }
            Kind::Sync => !self.has_next() && self.pass(can, frame, Kind::Sync),
            _ => false,
        };
        if is_queued {
            self.has_others = true;
        }
        is_queued
    }

    /// The frame that [try_send](Self::try_send) gets from now on is a published value or, with false, another one. The
    /// age of the value starts here, or at what [set_age](Self::set_age) said. The driver calls it once for each frame of
    /// [CanTx](super::CanTx), before the first try. One that is too old by now is never queued: ask
    /// [drop_if_old](Self::drop_if_old) after a try that failed.
    pub fn next_is_value(&mut self, is_value: bool) {
        self.offered = match is_value {
            true => self.age.due(),
            false => None,
        };
    }

    /// How old the next published value is already, see [CanTx::set_age](super::CanTx::set_age). The next
    /// [next_is_value](Self::next_is_value) with true uses it up.
    pub fn set_age(&mut self, age: Duration) {
        self.age.set_age(age);
    }

    /// Whether the value that still finds no room is too old by now. It is counted as dropped then, and the driver
    /// doesn't try again.
    pub fn drop_if_old(&mut self) -> bool {
        let is_old = (self.offered).is_some_and(|due| A::is_old(&due, self.age.now()));
        if is_old {
            self.offered = None;
            self.age.dropped(1);
            // as those that were dropped from the queue
            self.missing += 1;
        }
        is_old
    }

    /// When the value that still finds no room is too old, unless a hold comes in between. `None` for another frame, and
    /// during a hold.
    pub fn old_at(&self) -> Option<Instant> {
        let due = self.offered.filter(|_| self.phase == Phase::Open)?;
        Some(self.age.old_at(&due))
    }

    /// When the next value is too old that waits in the controller or here. The driver calls [go_on](Self::go_on) then:
    /// nothing else happens at that moment on a bus that is busy or down. `None` while no value waits or a hold lasts,
    /// so ask again after each of the other calls, once [go_on](Self::go_on) said false.
    pub fn next_old(&self) -> Option<Instant> {
        if !A::USED || self.phase != Phase::Open {
            return None;
        }
        let queued = self.watched.iter().flatten();
        let queued = queued.filter_map(|watched| match watched.what {
            Watch::Value(due) => Some(due),
            _ => None,
        });
        // the end of an attempt decides about one that was cancelled
        let here = self.kept[..self.len].iter();
        let here = here.filter(|kept| !kept.at.is_open());
        let all = queued.chain(here.filter_map(|kept| kept.due));
        all.map(|due| self.age.old_at(&due)).min()
    }

    /// See [CanStop::send_stop]. `numbers` gives the stop its transfer count, `None` when it has one.
    pub fn send_stop<C: TakeBack>(
        &mut self,
        can: &mut C,
        frame: TxFrame<'_>,
        numbers: Option<&mut SlotNumbers>,
    ) -> bool {
        // values that are too old never go before it, and are dropped later
        self.settle(can);
        let is_stop = matches!(Kind::of(frame.id), Kind::Stop);
        debug_assert!(is_stop, "a stop is of level 7");
        if !is_stop || frame.data.len() > LEN {
            return false;
        }
        let is_same = |at: &usize| {
            let kept = self.frame(*at);
            (kept.id ^ frame.id) & !COUNT_MASK == 0 && kept.data == frame.data
        };
        if let Some(at) = (0..self.stops()).find(is_same) {
            let count = StopCount::of(self.kept[at].id);
            if !(self.elsewhere).is_some_and(|last| count.is_up_to(last)) {
                return true;
            }
            // receivers have that one from the other bus and would take its copy for a repeat
            self.drop_stops(can, at..at + 1);
        }
        let mut send = |id| self.pass_all(can, TxFrame { id, ..frame });
        match numbers {
            Some(numbers) => numbers.number(frame.id, send),
            None => send(frame.id),
        }
    }

    /// See [CanStop::stop].
    pub fn stop<C: TakeBack>(&mut self, can: &mut C) -> StopState {
        self.settle(can);
        match self.stops() {
            0 => StopState::Idle,
            _ => StopState::Waiting,
        }
    }

    /// See [CanStop::drop_stop].
    pub fn drop_stop<C: TakeBack>(&mut self, can: &mut C) {
        self.settle(can);
        self.drop_stops(can, 0..self.stops());
    }

    /// The last stop that this bus delivered, `None` when a newer one was sent since. For [limit_stops](Self::limit_stops)
    /// of the node's other buses.
    pub fn delivered_stop<C: TakeBack>(&mut self, can: &mut C) -> Option<StopCount> {
        self.settle(can);
        self.delivered
    }

    /// One of several buses: another one delivered the stops up to `delivered`. Those still wait here for `window` and are
    /// given up then. The time of each one starts with the first call that knows of its delivery. Call it again and again
    /// while it is true: a stop waits.
    pub fn limit_stops<C: TakeBack>(
        &mut self,
        can: &mut C,
        delivered: Option<StopCount>,
        now: Instant,
        window: Duration,
    ) -> bool {
        self.settle(can);
        let stops = self.stops();
        if stops == 0 || self.stops_on_every_bus {
            self.elsewhere = None;
            return stops > 0;
        }
        self.elsewhere = delivered.or(self.elsewhere);
        let mut old = 0;
        if let Some(last) = self.elsewhere {
            let kept = self.kept[..stops].iter_mut();
            for kept in kept.take_while(|kept| StopCount::of(kept.id).is_up_to(last)) {
                let give_up = *kept.give_up.get_or_insert(now + window);
                old += usize::from(now >= give_up);
            }
        }
        if old > 0 {
            // the first ones: a later stop is never delivered before an earlier one
            self.drop_stops(can, 0..old);
        }
        self.stops() > 0
    }

    /// Gives up the stops at `range`.
    fn drop_stops<C: TakeBack>(&mut self, can: &mut C, range: Range<usize>) {
        let is_queued = |kept: &Kept<A::Due>| matches!(kept.at, At::Queued(_));
        if self.kept[range.clone()].iter().any(is_queued) {
            can.cancel_stop();
            self.take(can, Slots::Kept { reserved: 0 });
        }
        let first = range.start;
        for _ in range {
            self.drop_kept(can, first);
        }
        self.settle(can);
    }

    /// See [CanHold::hold]. What became of the frames is read by the next step, and that drops the values that were too
    /// old by now.
    pub fn hold<C: TakeBack>(&mut self, can: &mut C) {
        const { Self::assert_room::<C>() };
        self.settle(can);
        if self.phase != Phase::Open {
            return;
        }
        // the clock stands still from here on, so no other value gets too old
        self.age.pause();
        self.phase = Phase::Held;
        for kept in &mut self.kept[..self.len] {
            kept.is_checked = false;
        }
        self.take(can, Slots::Dropped);
    }

    /// See [CanHold::drop_held]. The frames aren't counted. They weren't sent, so they count as [waiting](Self::waiting)
    /// as a value does that was dropped for its age.
    pub fn drop_held<C: TakeBack>(
        &mut self,
        can: &mut C,
        is: impl FnOnce(TxFrame<'_>) -> bool,
    ) -> bool {
        self.settle(can);
        if self.phase == Phase::Open {
            return false;
        }
        let is_next = |kept: &Kept<A::Due>| kept.kind == Kind::Ordinary && !kept.is_checked;
        let Some(at) = self.kept[..self.len].iter().position(is_next) else {
            return false;
        };
        if !self.kept[at].has_data && !self.read(can, at) {
            return true;
        }
        self.kept[at].is_checked = true;
        if is(self.frame(at)) {
            match self.discard(can, at) {
                Some(place) => self.watch(place, Watch::Missing),
                None => self.missing += 1,
            }
            self.look_for_others(can);
        }
        true
    }

    /// See [CanHold::prepare_slot]. The frame is kept, and [go_on](Self::go_on) gives it to the controller: at once
    /// when there is room, else later, and again when a stop took its place there.
    ///
    /// False when it isn't kept, outside a hold or without memory for it. Then call [send_slot](Self::send_slot) at the
    /// slot.
    pub fn prepare_slot<C: TakeBack>(&mut self, can: &mut C, frame: TxFrame<'_>) -> bool {
        self.settle(can);
        self.call_off(can);
        self.next = Next::None;
        self.arm_at = None;
        let is_open = self.phase == Phase::Held && frame.data.len() <= LEN;
        if !is_open || !self.has_memory(can, Kind::Slot) {
            return false;
        }
        self.write(FRAMES - 1, frame, Kind::Slot, At::Here);
        self.next = Next::Here;
        true
    }

    /// See [CanHold::arm_slot]: has the hardware of the controller request the frame of
    /// [prepare_slot](Self::prepare_slot) at `at`. When it doesn't, call [request_slot](Self::request_slot) for the slot.
    /// Call that one also when it does, some time after `at`.
    ///
    /// After [Arming::Later], and when a stop called the frame off, [go_on](Self::go_on) arms it as soon as it can.
    pub fn arm_slot<C: TakeBack>(&mut self, can: &mut C, at: Instant) -> Arming {
        self.settle(can);
        match self.next {
            Next::Armed => Arming::Armed,
            Next::Here | Next::Prepared => {
                self.arm_at = Some(at);
                self.arm(can)
            }
            Next::None | Next::Requested(_) | Next::Started => Arming::Never,
        }
    }

    /// Arms the frame of the next slot when the controller has it, and the hardware is to request it.
    fn arm<C: TakeBack>(&mut self, can: &mut C) -> Arming {
        let Some(at) = self.arm_at else {
            return Arming::Never;
        };
        if self.next != Next::Prepared || !can.is_prepared() {
            return Arming::Later;
        }
        let arming = can.arm(at);
        match arming {
            Arming::Armed => self.next = Next::Armed,
            Arming::Later => {}
            // its time doesn't come back
            Arming::Never => self.arm_at = None,
        }
        arming
    }

    /// See [CanHold::is_slot_started].
    pub fn is_slot_started<C: TakeBack>(&mut self, can: &mut C) -> bool {
        self.call_off(can);
        self.next == Next::Started
    }

    /// The hardware starts no frame from now on. One that it had started is watched then, and any other is as it was
    /// before it was armed.
    fn call_off<C: TakeBack>(&mut self, can: &mut C) {
        if self.next != Next::Armed {
            return;
        }
        match can.call_off() {
            Some(place) => self.enter_started(place),
            None => self.next = Next::Prepared,
        }
    }

    /// The hardware requested the frame of the next slot, which is at `place`.
    fn enter_started(&mut self, place: Place) {
        self.next = Next::Started;
        self.watch(place, Watch::Slot);
    }

    /// See [CanHold::request_slot]: requests the frame of [prepare_slot](Self::prepare_slot) and does nothing else. The
    /// next call of any other function does the rest. False when the controller doesn't have the frame ready: then call
    /// [start_slot](Self::start_slot).
    ///
    /// True as well when the hardware of [arm_slot](Self::arm_slot) had requested it. If it hadn't, that is called off.
    pub fn request_slot<C: TakeBack>(&mut self, can: &mut C) -> bool {
        if self.is_slot_started(can) {
            self.next = Next::None;
            return true;
        }
        if self.next != Next::Prepared {
            return false;
        }
        let Some(place) = can.start() else {
            self.next = Next::Here;
            return false;
        };
        self.next = Next::Requested(place);
        true
    }

    /// The frame of [request_slot](Self::request_slot) is one of those in the controller from now on.
    fn watch_requested(&mut self) {
        if let Next::Requested(place) = self.next {
            self.next = Next::None;
            self.watch(place, Watch::Slot);
        }
    }

    /// See [CanHold::start_slot]: starts the frame of [prepare_slot](Self::prepare_slot), before it does anything else.
    /// One that the controller doesn't have ready goes the way of [send_slot](Self::send_slot), without another copy of
    /// it. False when none was kept, also after [request_slot](Self::request_slot) said true.
    pub fn start_slot<C: TakeBack>(&mut self, can: &mut C) -> bool {
        if self.request_slot(can) {
            self.watch_requested();
            return true;
        }
        self.settle(can);
        if self.next == Next::None {
            return false;
        }
        self.next = Next::None;
        let place = match self.has_urgent() {
            true => None,
            false => can.queue_watched(self.frame(FRAMES - 1)),
        };
        match place {
            Some(place) => self.watch(place, Watch::Slot),
            None => {
                // its memory was counted since it was prepared
                self.kept.swap(self.len, FRAMES - 1);
                self.len += 1;
            }
        }
        true
    }

    /// See [CanHold::send_slot]. One with more than `LEN` bytes of data is dropped and counted too.
    pub fn send_slot<C: TakeBack>(&mut self, can: &mut C, frame: TxFrame<'_>) {
        self.settle(can);
        self.call_off(can);
        let is_open = self.phase == Phase::Held && frame.data.len() <= LEN;
        if !is_open || !self.pass(can, frame, Kind::Slot) {
            self.slots.add(Outcome::NotSent);
        }
    }

    /// See [CanHold::close]. A frame that was prepared and not started is dropped, and not counted.
    pub fn close<C: TakeBack>(&mut self, can: &mut C) {
        self.call_off(can);
        self.settle(can);
        if self.phase != Phase::Held {
            return;
        }
        self.phase = Phase::Closed;
        self.next = Next::None;
        let mut at = 0;
        while at < self.len {
            if self.kept[at].kind == Kind::Slot {
                self.drop_kept(can, at);
            } else {
                at += 1;
            }
        }
        if self.watches(Watch::Slot) > 0 {
            // the next step reads what became of them
            self.take(can, Slots::Dropped);
        }
    }

    /// See [CanHold::release].
    pub fn release<C: TakeBack>(&mut self, can: &mut C) {
        self.close(can);
        self.phase = Phase::Open;
        self.age.resume();
    }

    /// A frame was sent or cancelled: what became of it. Values that are too old are dropped. No frame is moved, that
    /// is for [go_on](Self::go_on), which does this first.
    pub fn on_change<C: TakeBack>(&mut self, can: &mut C) {
        while self.tidy_step(can) {}
    }

    /// Reads what became of the frames, and nothing else: the first part of each step.
    pub fn read_outcomes<C: TakeBack>(&mut self, can: &mut C) {
        self.settle(can);
    }

    /// [on_change](Self::on_change) for a driver that masks interrupts for one step only: reads what became of the frames,
    /// and does one piece of the work that values make that are too old. Whether it did one: call it again then.
    pub fn tidy_step<C: TakeBack>(&mut self, can: &mut C) -> bool {
        self.settle(can);
        self.take_old(can) || self.drop_old(can)
    }

    /// Moves at most one frame between the controller and here, and says whether it did: the first of these that there
    /// is. A step that drops a value for its age, or takes the frames back for that, moves none and says true as well.
    ///
    /// 0. The frames that a new stop has to pass come back.
    /// 1. A stop, a sync or a slot goes to the controller, in this order, or in the order they came for the last two.
    /// 2. During a hold, the frame of the next slot [is prepared](Self::prepare_slot). Once it is, it
    ///    [is armed](Self::arm_slot), which moves nothing.
    /// 3. One that was taken back and not sent is read. While one of the first two waits for a place, that is the frame
    ///    [in the way](TakeBack::read_first).
    /// 4. Outside of one, the oldest ordinary frame goes back.
    ///
    /// False when nothing can be done until the next change. One that the controller refuses stays here.
    pub fn go_on<C: TakeBack>(&mut self, can: &mut C) -> bool {
        self.settle(can);
        // a stop doesn't wait for the values that are dropped here
        if self.take_passed(can)
            || self.take_old(can)
            || self.send_urgent(can)
            || self.drop_old(can)
        {
            return true;
        }
        if self.phase == Phase::Held && !self.has_urgent() {
            if self.prepare(can) {
                return true;
            }
            self.arm(can);
        }
        if let Some(is_read) = self.read_next(can) {
            return is_read;
        }
        self.phase == Phase::Open && !self.has_urgent() && self.send_ordinary(can)
    }

    /// Reads one frame that was taken back and not sent. `None` without one, false when the controller has to do something
    /// else first.
    fn read_next<C: TakeBack>(&mut self, can: &mut C) -> Option<bool> {
        let is_unread = |kept: &Kept<A::Due>| matches!(kept.at, At::Unread(_));
        let is_passing = |kept: &Kept<A::Due>| kept.kind != Kind::Ordinary && is_unread(kept);
        let kept = &self.kept[..self.len];
        let any = kept.iter().position(is_unread)?;
        let mut first = kept.iter().position(is_passing);
        if self.slot_waits() {
            match can.read_first() {
                ReadFirst::NotNow => return Some(false),
                // those that pass the others keep their order
                ReadFirst::At(place) if first.is_none() => {
                    first = kept.iter().position(|kept| kept.at == At::Unread(place));
                }
                ReadFirst::At(_) | ReadFirst::Any => {}
            }
        }
        self.read(can, first.unwrap_or(any));
        Some(true)
    }

    /// See [CanHold::clear_way].
    pub fn clear_way<C: TakeBack>(&mut self, can: &mut C) -> bool {
        self.settle(can);
        if self.phase != Phase::Held || self.slot_waits() {
            return false;
        }
        let ReadFirst::At(place) = can.read_first() else {
            return false;
        };
        let is_there = |kept: &Kept<A::Due>| kept.at == At::Unread(place);
        let Some(at) = self.kept[..self.len].iter().position(is_there) else {
            return false;
        };
        self.read(can, at);
        true
    }

    /// See [CanHold::slot_waits].
    pub fn slot_waits(&self) -> bool {
        self.next == Next::Here || self.has_urgent()
    }

    /// Gives the first stop, sync or slot that waits here to the controller. One whose outcome or data is still missing
    /// holds up those after it.
    fn send_urgent<C: TakeBack>(&mut self, can: &mut C) -> bool {
        let is_next =
            |kept: &Kept<A::Due>| kept.kind != Kind::Ordinary && !matches!(kept.at, At::Queued(_));
        let Some(at) = self.kept[..self.len].iter().position(is_next) else {
            return false;
        };
        let kept = self.kept[at];
        if kept.at != At::Here {
            return false;
        }
        if kept.kind == Kind::Stop {
            let Some(place) = can.queue_stop(self.frame(at)) else {
                return false;
            };
            self.kept[at].at = At::Queued(place);
        } else {
            let Some(place) = can.queue_watched(self.frame(at)) else {
                return false;
            };
            self.watch(place, Watch::of(kept.kind));
            self.remove(at);
        }
        true
    }

    /// Gives the oldest ordinary frame back to the controller, when nothing else is kept but stops that it has.
    fn send_ordinary<C: TakeBack>(&mut self, can: &mut C) -> bool {
        let at = self.stops();
        if at >= self.len || self.kept[at].at != At::Here {
            return false;
        }
        let Ok(value) = Self::queue(can, self.frame(at), self.kept[at].due) else {
            return false;
        };
        if let Some(value) = value {
            self.watch(value.place, value.what);
        }
        self.remove(at);
        true
    }

    /// Gives the frame of the next slot to the controller, unless it has it.
    fn prepare<C: TakeBack>(&mut self, can: &mut C) -> bool {
        let is_missing = match self.next {
            Next::Here => true,
            Next::Prepared => !can.is_prepared(),
            Next::None | Next::Requested(_) | Next::Armed | Next::Started => false,
        };
        if !is_missing {
            return false;
        }
        let is_prepared = can.prepare(self.frame(FRAMES - 1));
        self.next = if is_prepared {
            Next::Prepared
        } else {
            Next::Here
        };
        is_prepared
    }

    /// Frames that go before the next slot wait here from now on: its frame is prepared again after them. They may wait
    /// for the outcome of one on the wire, and the prepared frame would pass them at its start.
    fn prepare_again(&mut self) {
        // a controller that was reset has no armed one either
        if matches!(self.next, Next::Prepared | Next::Armed) {
            self.next = Next::Here;
        }
    }

    /// Reads the data of a kept frame from the controller. False when that has none: the frame is lost then.
    fn read<C: TakeBack>(&mut self, can: &mut C, at: usize) -> bool {
        let Kept {
            at: state,
            kind,
            memory,
            ..
        } = self.kept[at];
        let Some(place) = state.place() else {
            return true;
        };
        let data = &mut self.data[usize::from(memory)].0;
        if let Some(len) = can.read(place, data) {
            debug_assert!(len <= LEN, "a frame too long for this bus");
            let kept = &mut self.kept[at];
            kept.len = len.min(LEN) as u8;
            kept.has_data = true;
            if let At::Unread(_) = state {
                kept.at = At::Here;
            }
            return true;
        }
        self.remove(at);
        match (kind, state.is_open()) {
            (Kind::Slot, true) => self.watch(place, Watch::Slot),
            (Kind::Slot, false) => self.slots.add(Outcome::NotSent),
            (_, true) => self.watch(place, Watch::Missing),
            (_, false) => self.missing += 1,
        }
        self.look_for_others(can);
        false
    }

    /// Reads one frame that was taken back, whatever its outcome, and says whether there was one. Call it until it says
    /// false before the controller forgets its frames, while its memory can be read: [reset](Self::reset) then loses
    /// none. No [hardware](Self::arm_slot) starts a frame from the first call on.
    pub fn save<C: TakeBack>(&mut self, can: &mut C) -> bool {
        self.call_off(can);
        self.settle(can);
        let mut kept = self.kept[..self.len].iter();
        let Some(at) = kept.position(|kept| !kept.has_data) else {
            return false;
        };
        self.read(can, at);
        true
    }

    /// Queues an ordinary frame. One that has a time when it is too old has to be watched from then on.
    fn queue<C: TakeBack>(
        can: &mut C,
        frame: TxFrame<'_>,
        due: Option<A::Due>,
    ) -> Result<Option<Watched<A::Due>>, NoRoom> {
        let Some(due) = due else {
            return if can.queue(frame) {
                Ok(None)
            } else {
                Err(NoRoom)
            };
        };
        const { Self::assert_room::<C>() };
        let place = can.queue_watched(frame).ok_or(NoRoom)?;
        let what = Watch::Value(due);
        Ok(Some(Watched { place, what }))
    }

    /// Takes all frames back when the controller has a value that is too old, as it can't cancel a single frame of its
    /// queue. Not during a hold. Whether it took any: [drop_old](Self::drop_old) comes next.
    fn take_old<C: TakeBack>(&mut self, can: &mut C) -> bool {
        if !self.has_old() {
            return false;
        }
        let queued = self.values_queued();
        self.take(can, Slots::Kept { reserved: 0 });
        // a controller that is stopped gives none back
        self.values_queued() != queued
    }

    /// Whether the controller has a value that is too old, and no hold lasts. The next [tidy_step](Self::tidy_step) or
    /// [go_on](Self::go_on) takes it back.
    pub fn has_old(&self) -> bool {
        if !A::USED || self.phase != Phase::Open || self.values_queued() == 0 {
            return false;
        }
        let now = self.age.now();
        let is_old = |watched: &Watched<A::Due>| match &watched.what {
            Watch::Value(due) => A::is_old(due, now),
            _ => false,
        };
        self.watched.iter().flatten().any(is_old)
    }

    /// Values in the controller.
    fn values_queued(&self) -> usize {
        let watched = self.watched.iter().flatten();
        watched
            .filter(|watched| matches!(watched.what, Watch::Value(_)))
            .count()
    }

    /// The first value that is too old and waits here. The outcome of one that is still open decides about it.
    fn old_kept(&self) -> Option<usize> {
        let kept = &self.kept[..self.len];
        if !A::USED || !kept.iter().any(|kept| kept.due.is_some()) {
            return None;
        }
        let now = self.age.now();
        kept.iter()
            .position(|kept| !kept.at.is_open() && kept.due.is_some_and(|due| A::is_old(&due, now)))
    }

    /// Drops one value that is too old and waits here. During a hold these are the values that were too old when it began.
    fn drop_old<C: TakeBack>(&mut self, can: &mut C) -> bool {
        let Some(at) = self.old_kept() else {
            return false;
        };
        self.discard(can, at);
        self.age.dropped(1);
        self.missing += 1;
        self.look_for_others(can);
        true
    }

    /// Drops every frame that waits, in the controller and here, but a stop: that is queued again. The hold itself goes
    /// on. What became of the frames in the controller is read by the next call.
    pub fn drop_waiting<C: TakeBack>(&mut self, can: &mut C) {
        self.call_off(can);
        self.settle(can);
        // the interrupt of a slot whose frame went out must not send it again
        if self.next != Next::Started {
            self.next = Next::None;
        }
        let stops = self.stops();
        while self.len > stops {
            self.drop_kept(can, self.len - 1);
        }
        let mut unneeded = [None; FRAMES];
        let mut entries = unneeded.iter_mut();
        can.take_back(|place, _| {
            if let Some(entry) = entries.next() {
                *entry = Some(place);
            }
            if self.cancelled(place) {
                return;
            }
            let what = match self.unwatch(place) {
                Some(Watch::Slot) => Watch::Slot,
                _ => Watch::Dropped,
            };
            self.watch(place, what);
        });
        unneeded
            .into_iter()
            .flatten()
            .for_each(|place| can.forget(place));
        // the caller knows of all of them
        self.missing = 0;
        for watched in self.watched.iter_mut().flatten() {
            if watched.what == Watch::Missing {
                watched.what = Watch::Dropped;
            }
        }
    }

    /// The controller forgot its frames, see [TakeBack]: nothing tells any more what became of them. The hold itself goes
    /// on.
    ///
    /// - Ordinary frames that were taken back are kept as if they weren't sent, and go back at the release. Receivers
    ///   drop one that they have already, by its transfer count. One that wasn't read is lost: call [save](Self::save)
    ///   before.
    /// - A slot in the controller counts as dropped.
    /// - A stop goes out again with the next [go_on](Self::go_on), and a slot that was prepared is prepared again. No
    ///   [hardware](Self::arm_slot) starts that one.
    ///   Receivers that have it drop the repeat.
    /// - A sync that was queued during the hold is lost with the controller's queue, as every other frame in it. A driver
    ///   therefore waits for the queue to empty before it resets the controller, for a limited time.
    ///
    /// The kept frames have the identifiers they were given. When the node gets another node id, call
    /// [drop_waiting](Self::drop_waiting) before, as another node may have the old one by now, and
    /// [readdress_stops](Self::readdress_stops) after.
    pub fn reset(&mut self) {
        self.watch_requested();
        self.prepare_again();
        // the CPU starts it: a restart may last longer than the time that is left
        self.arm_at = None;
        let missing = self.missing;
        let mut at = 0;
        while at < self.len {
            if self.kept[at].has_data {
                self.kept[at].at = At::Here;
                at += 1;
                continue;
            }
            match self.kept[at].kind {
                Kind::Slot => self.slots.add(Outcome::NotSent),
                _ => self.missing += 1,
            }
            self.remove(at);
        }
        for entry in &mut self.watched {
            match entry.take().map(|watched| watched.what) {
                Some(Watch::Slot) => self.slots.add(Outcome::NotSent),
                Some(Watch::Missing) => self.missing += 1,
                Some(Watch::Value(_) | Watch::Sync | Watch::Dropped) | None => {}
            }
        }
        if self.missing != missing {
            let mut kept = self.kept[..self.len].iter();
            self.has_others = kept.any(|kept| kept.kind.is_waiting());
        }
    }

    /// Gives the stops that wait other identifiers, for a node that got another node id. Call it after
    /// [reset](Self::reset) and before the controller is back on the bus.
    pub fn readdress_stops(&mut self, mut id: impl FnMut(u32) -> u32) {
        let stops = self.stops();
        for kept in &mut self.kept[..stops] {
            debug_assert!(kept.at == At::Here, "the controller forgot its frames");
            kept.id = id(kept.id);
        }
    }

    /// Frames of [try_send](Self::try_send) that weren't sent yet, in the controller and here: what
    /// [CanQueueState::waiting](super::CanQueueState::waiting) counts. Stops are left out, as one may outlast all others:
    /// see [stop](Self::stop).
    ///
    /// A frame that was dropped for its age or by [drop_held](Self::drop_held) counts too, until one after it was sent or
    /// all were cancelled. Who counts what was sent by what doesn't wait any more, as `redundant::RedundantCan` does, would
    /// take it for sent and the bus for one that works.
    pub fn waiting<C: TakeBack>(&mut self, can: &mut C) -> usize {
        let waiting = self.count_waiting(can);
        waiting + self.missing(waiting)
    }

    /// Whether [waiting](Self::waiting) counts nothing but frames that were dropped: none of them was sent, and the queue is
    /// empty.
    pub fn has_only_dropped<C: TakeBack>(&mut self, can: &mut C) -> bool {
        self.count_waiting(can) == 0 && self.missing(0) > 0
    }

    /// Dropped frames that still count as waiting while `waiting` others do.
    fn missing(&mut self, waiting: usize) -> usize {
        // the others went out, so the bus works
        if waiting == 0 && self.has_others {
            self.missing = 0;
        }
        self.missing
    }

    /// Frames were dropped: whether others still wait.
    fn look_for_others<C: TakeBack>(&mut self, can: &mut C) {
        let waiting = self.count_waiting(can);
        self.has_others = waiting > self.watches(Watch::Missing);
    }

    /// [Self::waiting] without the frames that were dropped, but with those the controller isn't done with.
    fn count_waiting<C: TakeBack>(&mut self, can: &mut C) -> usize {
        let in_controller = self.in_controller(can);
        let (mut here, mut others) = (0, self.watches(Watch::Slot));
        for kept in &self.kept[..self.len] {
            let is_counted = kept.kind.is_waiting();
            if kept.at.is_open() {
                others += usize::from(!is_counted);
            } else {
                here += usize::from(is_counted);
            }
        }
        // a controller that was reset has fewer frames than are watched, until `reset` is called
        in_controller.saturating_sub(others) + here
    }

    /// Whether nothing is held, so that frames go to the controller as without a schedule.
    pub const fn is_free(&self) -> bool {
        let mut at = 0;
        while at < self.len {
            if !matches!(self.kept[at].at, At::Queued(_)) {
                return false;
            }
            at += 1;
        }
        matches!(self.phase, Phase::Open)
    }

    /// How many stops are kept: they are the first ones.
    fn stops(&self) -> usize {
        let kept = self.kept[..self.len].iter();
        kept.take_while(|kept| kept.kind == Kind::Stop).count()
    }

    /// [Self::slots], with the outcomes that the controller knows by now: for [CanHold::slots].
    pub fn count_slots<C: TakeBack>(&mut self, can: &mut C) -> SlotCounts {
        self.settle(can);
        self.slots
    }

    /// What became of the slots' frames so far, wrapping.
    pub const fn slots(&self) -> SlotCounts {
        self.slots
    }

    /// Reads the outcomes that are known now, and whether hardware started the frame of the next slot. Whether there was
    /// anything new.
    fn settle<C: TakeBack>(&mut self, can: &mut C) -> bool {
        self.watch_requested();
        let started = match self.next {
            Next::Armed => can.armed_started(),
            _ => None,
        };
        let mut is_changed = started.is_some();
        if let Some(place) = started {
            self.enter_started(place);
        }
        if !can.has_outcomes() {
            return is_changed;
        }
        for entry in &mut self.watched {
            let Some(watched) = *entry else {
                continue;
            };
            let Some(outcome) = can.outcome(watched.place) else {
                continue;
            };
            match watched.what {
                Watch::Slot => self.slots.add(outcome),
                Watch::Missing if outcome == Outcome::NotSent => self.missing += 1,
                _ => {}
            }
            *entry = None;
            is_changed = true;
        }
        let mut at = 0;
        while at < self.len {
            let kept = self.kept[at];
            let place = kept.at.place().filter(|_| kept.at.is_open());
            let outcome = place.and_then(|place| can.outcome(place));
            is_changed |= outcome.is_some();
            match outcome {
                Some(Outcome::Sent) => {
                    match kept.kind {
                        Kind::Slot => self.slots.add(Outcome::Sent),
                        Kind::Stop => self.delivered = Some(StopCount::of(kept.id)),
                        Kind::Ordinary | Kind::Sync => {}
                    }
                    self.remove(at);
                }
                Some(Outcome::NotSent) => {
                    self.kept[at].at = match place {
                        Some(place) if !kept.has_data => At::Unread(place),
                        _ => At::Here,
                    };
                    at += 1;
                }
                None => at += 1,
            }
        }
        is_changed
    }

    /// Takes the frames in the controller back, before those kept already: they were queued earlier. A stop is kept as it
    /// is.
    fn take<C: TakeBack>(&mut self, can: &mut C, slots: Slots) {
        self.call_off(can);
        self.prepare_again();
        let mut slots_max = match slots {
            Slots::Dropped => 0,
            Slots::Kept { reserved } => {
                let in_controller = self.in_controller(can);
                let known = self.open() + self.watches(Watch::Slot) + self.dropped();
                let others = in_controller.saturating_sub(known);
                FRAMES.saturating_sub(self.used() + others + reserved)
            }
        };
        let mut at = self.stops();
        let mut unneeded = [None; FRAMES];
        let mut entries = unneeded.iter_mut();
        can.take_back(|place, taken| {
            if !self.take_one(at, place, taken, &mut slots_max) {
                if let Some(entry) = entries.next() {
                    *entry = Some(place);
                }
                return;
            }
            at += 1;
        });
        unneeded
            .into_iter()
            .flatten()
            .for_each(|place| can.forget(place));
    }

    /// Keeps a frame at `at` that was taken back, without its data. False when that isn't needed: there is a copy, or
    /// the frame is dropped.
    fn take_one(&mut self, at: usize, place: Place, taken: Taken, slots_max: &mut usize) -> bool {
        if self.cancelled(place) {
            return false;
        }
        let (mut kind, mut due) = (Kind::of(taken.id), None);
        match self.unwatch(place) {
            Some(Watch::Slot) => {
                if *slots_max == 0 {
                    self.watch(place, Watch::Slot);
                    return false;
                }
                *slots_max -= 1;
                kind = Kind::Slot;
            }
            Some(Watch::Value(value_due)) => due = Some(value_due),
            Some(Watch::Sync | Watch::Dropped | Watch::Missing) | None => {}
        }
        if !self.make_room(at) {
            self.watch(place, Watch::Missing);
            return false;
        }
        let memory = self.kept[at].memory;
        let kept = Kept::new(taken.id, taken.mark, kind, At::Cancelled(place), memory);
        self.kept[at] = Kept { due, ..kept };
        true
    }

    /// The frame at `place` was cancelled. Whether it is a stop, of which there is a copy.
    fn cancelled(&mut self, place: Place) -> bool {
        let mut kept = self.kept[..self.len].iter_mut();
        let Some(stop) = kept.find(|kept| kept.at == At::Queued(place)) else {
            return false;
        };
        stop.at = At::Cancelled(place);
        true
    }

    /// Forgets a kept frame. A slot is counted, once it is known what became of it.
    fn drop_kept<C: TakeBack>(&mut self, can: &mut C, at: usize) {
        let kind = self.kept[at].kind;
        match (kind, self.discard(can, at)) {
            (Kind::Slot, Some(place)) => self.watch(place, Watch::Slot),
            (Kind::Slot, None) => self.slots.add(Outcome::NotSent),
            (_, Some(place)) => self.watch(place, Watch::Dropped),
            (_, None) => {}
        }
    }

    /// Removes a kept frame, whose data nobody will read any more. Says where it was when its outcome isn't known yet.
    fn discard<C: TakeBack>(&mut self, can: &mut C, at: usize) -> Option<Place> {
        let kept = self.kept[at];
        self.remove(at);
        let place = kept.at.place()?;
        if !kept.has_data {
            can.forget(place);
        }
        kept.at.is_open().then_some(place)
    }

    /// Frames that were cancelled for good and are still in the controller.
    fn dropped(&self) -> usize {
        self.watches(Watch::Dropped) + self.watches(Watch::Missing)
    }

    /// Kept frames that are in the controller too.
    fn open(&self) -> usize {
        let kept = self.kept[..self.len].iter();
        kept.filter(|kept| kept.at.is_open()).count()
    }

    /// Entries in use, that of the next slot too.
    fn used(&self) -> usize {
        self.len + usize::from(self.has_next())
    }

    /// Whether a frame is kept for the next slot. One that hardware started isn't.
    fn has_next(&self) -> bool {
        !matches!(self.next, Next::None | Next::Started)
    }

    /// Frames in the controller, all of whose outcomes were read: one that ends meanwhile isn't counted twice.
    fn in_controller<C: TakeBack>(&mut self, can: &mut C) -> usize {
        loop {
            let waiting = can.waiting();
            // each turn uses up an outcome, and there are at most `DEPTH`, or it saw the start of a slot, of which there
            // is one
            if !self.settle(can) {
                return waiting;
            }
        }
    }

    /// Whether a frame of `kind` could be kept, with all in the controller that would come back and those it
    /// [yields to](Kind::yields_to).
    fn has_memory<C: TakeBack>(&mut self, can: &mut C, kind: Kind) -> bool {
        let in_controller = self.in_controller(can);
        // counted twice
        let open = self.open();
        let dropped = self.watches(Watch::Slot) + self.dropped();
        let needs_place = |other: &&Kind| kind.yields_to(**other) && !self.has_place(**other);
        let reserved = [Kind::Stop, Kind::Slot].iter().filter(needs_place);
        self.used() + in_controller + reserved.count() < FRAMES + open + dropped
    }

    /// Whether a frame of `kind` takes a place in the memory, or will when it is taken back. A slot in the controller
    /// doesn't: it isn't kept.
    fn has_place(&self, kind: Kind) -> bool {
        let mut kept = self.kept[..self.len].iter();
        kept.any(|kept| kept.kind == kind)
    }

    /// Whether what [go_on](Self::go_on) has to do can wait for the interrupt of the schedule: during a hold, with
    /// ordinary frames left only. An interrupt of the controller that moves them all would keep the task waiting that
    /// sets the values of the slots.
    pub fn can_wait(&self) -> bool {
        self.phase == Phase::Held && !self.slot_waits()
    }

    /// Whether a frame that goes before a new one of level 6 or 7 is kept.
    fn has_urgent(&self) -> bool {
        let mut kept = self.kept[..self.len].iter();
        kept.any(|kept| kept.kind != Kind::Ordinary && !matches!(kept.at, At::Queued(_)))
    }

    /// Sends a stop past all other frames of the node. False when it could not be kept.
    fn pass_all<C: TakeBack>(&mut self, can: &mut C, frame: TxFrame<'_>) -> bool {
        const { Self::assert_room::<C>() };
        if !self.has_memory(can, Kind::Stop) {
            return false;
        }
        // in one call with the stop, which then goes before the frame or right behind it
        self.call_off(can);
        if self.phase == Phase::Held {
            add_one(&mut self.slots.stops);
        }
        self.delivered = None;
        let stops = self.stops();
        if C::HAS_STOP_BUFFER
            && stops == 0
            && let Some(place) = can.queue_stop(frame)
        {
            return self.keep(0, frame, Kind::Stop, At::Queued(place));
        }
        self.prepare_again();
        // behind other stops it is in its place
        self.passes_all = true;
        self.keep(self.stops(), frame, Kind::Stop, At::Here)
    }

    /// Takes the frames back that a stop has to pass, a step of its own after [pass_all](Self::pass_all). Nothing else goes
    /// to the controller in between, as a stop is kept. Whether it took any.
    fn take_passed<C: TakeBack>(&mut self, can: &mut C) -> bool {
        if !core::mem::take(&mut self.passes_all) || self.stops() == 0 {
            return false;
        }
        let is_any = self.in_controller(can) > self.open();
        if is_any {
            self.take(can, Slots::Kept { reserved: 0 });
        }
        is_any
    }

    /// Checked where the frames of the controller may be taken back.
    const fn assert_room<C: TakeBack>() {
        assert!(
            FRAMES >= C::DEPTH + PASSING,
            "room for the queue, a stop, a slot and a sync"
        );
    }

    /// Sends a sync or a slot past the ordinary frames: to the controller, or here until that has room. False
    /// when it could not be kept.
    fn pass<C: TakeBack>(&mut self, can: &mut C, frame: TxFrame<'_>, kind: Kind) -> bool {
        // also before it goes to the controller: a hold may take it back from there
        if !self.has_memory(can, kind) {
            return false;
        }
        let place = match self.has_urgent() {
            true => None,
            false => can.queue_watched(frame),
        };
        let Some(place) = place else {
            return self.keep(self.len, frame, kind, At::Here);
        };
        self.watch(place, Watch::of(kind));
        true
    }

    fn watch(&mut self, place: Place, what: Watch<A::Due>) {
        let free = self.watched.iter_mut().find(|entry| entry.is_none());
        // each place is watched once, and there are fewer of them than entries
        debug_assert!(
            free.is_some(),
            "a place is used again only after its outcome was read"
        );
        if let Some(free) = free {
            *free = Some(Watched { place, what });
        }
    }

    /// What the frame at `place` was watched for, which ends.
    fn unwatch(&mut self, place: Place) -> Option<Watch<A::Due>> {
        let mut entries = self.watched.iter_mut();
        let entry = entries.find(|entry| entry.is_some_and(|watched| watched.place == place))?;
        entry.take().map(|watched| watched.what)
    }

    fn watches(&self, what: Watch<A::Due>) -> usize {
        let entries = self.watched.iter().flatten();
        entries.filter(|watched| watched.what == what).count()
    }

    /// A kept frame with its data.
    fn frame(&self, at: usize) -> TxFrame<'_> {
        let kept = &self.kept[at];
        debug_assert!(kept.has_data, "a frame is read before it goes out");
        TxFrame {
            id: kept.id,
            data: &self.data[usize::from(kept.memory)].0[..usize::from(kept.len)],
            mark: kept.mark,
        }
    }

    /// Copies `frame` to the unused entry `at`. It has at most `LEN` bytes of data, which every way in here checked.
    fn write(&mut self, at: usize, frame: TxFrame<'_>, kind: Kind, state: At) {
        debug_assert!(frame.data.len() <= LEN, "a frame too long for this bus");
        let memory = self.kept[at].memory;
        let len = frame.data.len().min(LEN);
        self.data[usize::from(memory)].0[..len].copy_from_slice(&frame.data[..len]);
        self.kept[at] = Kept {
            len: len as u8,
            has_data: true,
            ..Kept::new(frame.id, frame.mark, kind, state, memory)
        };
    }

    /// Keeps a copy of `frame` at `at`. False without room for it.
    fn keep(&mut self, at: usize, frame: TxFrame<'_>, kind: Kind, state: At) -> bool {
        let has_room = self.make_room(at);
        if has_room {
            self.write(at, frame, kind, state);
        }
        has_room
    }

    /// Makes `at` an entry that is to be written, before the one there now.
    fn make_room(&mut self, at: usize) -> bool {
        let has_room = self.used() < FRAMES;
        // an interrupt never panics in firmware: a driver that breaks the rules of `TakeBack` loses a frame
        debug_assert!(has_room, "the controller holds at most `DEPTH` frames");
        if has_room {
            // the entry behind the last one is unused, and its memory too
            let memory = self.kept[self.len].memory;
            self.kept.copy_within(at..self.len, at + 1);
            self.kept[at].memory = memory;
            self.len += 1;
        }
        has_room
    }

    fn remove(&mut self, at: usize) {
        let memory = self.kept[at].memory;
        self.kept.copy_within(at + 1..self.len, at);
        self.len -= 1;
        self.kept[self.len].memory = memory;
    }
}
