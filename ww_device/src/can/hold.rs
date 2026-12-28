//! Holds a node's waiting frames back while the bus belongs to a schedule (TR-51): the steps of an interrupt, and their
//! logic without hardware.
//!
//! A schedule gives blocks of the bus's time to frames that go out at a set time, its slots. The controller sends in
//! the order of its queue, so an ordinary frame that waits there would hold a slot up. A timer interrupt therefore does
//! this for each block ([CanHold]):
//!
//! 1. **Hold:** it takes the waiting frames back from the controller and keeps them. A frame on the wire ends its
//!    attempt.
//! 2. **Send:** at each slot of the node it queues the slot's frame.
//! 3. **Close:** it cancels the frames of slots that still wait. They are dropped, the next cycle has newer values.
//! 4. **Release:** the kept frames go back in their old order with their old identifiers, then new ones follow.
//!
//! [Hold] is the logic for one controller. What it needs from the controller is [TakeBack], a few lines over the
//! registers. A driver keeps a [Hold] beside its queue, in one lock with it.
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
//! # The age of a value
//!
//! A `Hold` with a [MaxAge] drops a published value that waited too long, with a schedule or without
//! one, see [age](super::age). The driver calls [Hold::drop_old] when the time that it gave last has come.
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
//! then never told, and the driver says so with [Hold::reset].

use core::ops::Range;
use core::time::Duration;

use ww_client_server::ww_si::{Count, units};
use ww_link::can::may_overtake;

use super::age::{Age, MaxAge, NoAge};
use crate::time::Instant;
use crate::{Clock, Priority};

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

/// What became of a frame that left the controller.
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
#[cfg_attr(feature = "defmt", derive(defmt::Format))]
pub enum Outcome {
    /// It was sent and acknowledged, also when it was cancelled during that attempt.
    Sent,
    /// It was cancelled, and either never started or its last attempt failed.
    NotSent,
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
/// of a new node id or for a bit rate, calls [Hold::reset] before the controller is back on the bus and before any other
/// call of the [Hold]. The same goes for every other reset of the controller. A bus-off keeps the registers and needs
/// none.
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

    /// Cancels every waiting frame of the queue and hands each to `taken`, in the order they were queued. One on the wire is among
    /// them; it ends its attempt and isn't repeated. Frames that were cancelled before are left out, and so is one in
    /// the [buffer for the stop](Self::HAS_STOP_BUFFER).
    fn take_back(&mut self, taken: impl FnMut(Place, TxFrame<'_>));

    /// What became of the frame that was at `place`, `None` while it waits or is on the wire. It is told once.
    fn outcome(&mut self, place: Place) -> Option<Outcome>;
}

/// The steps of a block, for the interrupt that runs a schedule. A controller has them, and an array of controllers for
/// a node on several buses, whose blocks start and end together. None of them waits.
pub trait CanHold {
    /// How many buses these are, each with a controller of its own.
    const BUSES: usize = 1;

    /// Takes the waiting frames back. From now on only slots, the time sync and a stop go out. Call it before the
    /// block, by the time of the longest ordinary frame. Does nothing during a hold.
    fn hold(&mut self);

    /// A block starts in which this node has no slots: it holds nothing, and only the time of the block matters. By default
    /// nothing happens. `&redundant::RedundantCan` needs it, as the copies of other nodes' frames wait for the block.
    fn block_starts(&mut self) {}

    /// The block of [block_starts](Self::block_starts) is over. Does nothing without one.
    fn block_ends(&mut self) {}

    /// Drops the ordinary frames that the hold keeps and `is` picks, up to level 5; the others keep their order. Between
    /// [hold](Self::hold) and [release](Self::release), and nothing at another time. One that is on the wire may still
    /// be sent, but never goes back. On several buses `is` gets the frames of each bus.
    ///
    /// For a node that goes over from ordinary messages to slots: a value that waited since before would go out after a
    /// newer one in its slot.
    fn drop_held(&mut self, is: impl FnMut(TxFrame<'_>) -> bool);

    /// Queues the frame of a slot, between [hold](Self::hold) and [close](Self::close), with a count of [SlotNumbers].
    /// One that finds no room goes out as soon as there is some. A slot outside a hold, or without memory left, is
    /// dropped and counted.
    fn send_slot(&mut self, frame: TxFrame<'_>);

    /// Drops the slots' frames that still wait. One on the wire ends its attempt.
    fn close(&mut self);

    /// Lets the kept frames go back, and new ones after them. It closes the block when that wasn't done.
    fn release(&mut self);

    /// From the hold until the last kept frame is back in the controller. The [age](super::age) of a value stands still
    /// from the hold to the release, not while it waits for room after that.
    fn is_held(&mut self) -> bool;

    /// What became of the slots' frames on `bus` by now, with every outcome that the controller knows: see
    /// [Hold::count_slots]. A controller has bus 0 alone.
    fn slots(&mut self, bus: usize) -> SlotCounts;
}

/// Several controllers that get the same slots, with one identifier.
///
/// For the buses of a node whose frames go out on each of them, take `redundant::RedundantCan` instead: it also counts
/// the frames for all buses, and leaves the held time out when it looks for a bus that is stuck.
impl<T: CanHold, const BUSES: usize> CanHold for [T; BUSES] {
    const BUSES: usize = BUSES * T::BUSES;

    fn hold(&mut self) {
        self.iter_mut().for_each(T::hold);
    }

    fn block_starts(&mut self) {
        self.iter_mut().for_each(T::block_starts);
    }

    fn block_ends(&mut self) {
        self.iter_mut().for_each(T::block_ends);
    }

    fn drop_held(&mut self, mut is: impl FnMut(TxFrame<'_>) -> bool) {
        for bus in self {
            bus.drop_held(&mut is);
        }
    }

    fn send_slot(&mut self, frame: TxFrame<'_>) {
        self.iter_mut().for_each(|bus| bus.send_slot(frame));
    }

    fn close(&mut self) {
        self.iter_mut().for_each(T::close);
    }

    fn release(&mut self) {
        self.iter_mut().for_each(T::release);
    }

    fn is_held(&mut self) -> bool {
        self.iter_mut().any(T::is_held)
    }

    fn slots(&mut self, bus: usize) -> SlotCounts {
        let mut bus = bus;
        for controllers in self {
            if bus < T::BUSES {
                return controllers.slots(bus);
            }
            bus -= T::BUSES;
        }
        SlotCounts::default()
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
}

impl At {
    const fn place(self) -> Option<Place> {
        match self {
            At::Here => None,
            At::Queued(place) | At::Cancelled(place) => Some(place),
        }
    }
}

/// A frame the controller doesn't have or was asked to give back, or a stop.
#[derive(Copy, Clone, Debug)]
struct Kept<const LEN: usize, D> {
    id: u32,
    data: [u8; LEN],
    len: u8,
    mark: Option<u8>,
    kind: Kind,
    at: At,
    /// When it is too old, for a value with a limit
    due: Option<D>,
}

impl<const LEN: usize, D> Kept<LEN, D> {
    const EMPTY: Self = Kept {
        id: 0,
        data: [0; LEN],
        len: 0,
        mark: None,
        kind: Kind::Ordinary,
        at: At::Here,
        due: None,
    };

    /// `frame` has at most `LEN` bytes of data, which every way in here checked.
    fn new(frame: TxFrame<'_>, kind: Kind, at: At) -> Self {
        debug_assert!(frame.data.len() <= LEN, "a frame too long for this bus");
        let mut kept = Kept {
            id: frame.id,
            len: frame.data.len().min(LEN) as u8,
            mark: frame.mark,
            kind,
            at,
            ..Self::EMPTY
        };
        for (to, from) in kept.data.iter_mut().zip(frame.data) {
            *to = *from;
        }
        kept
    }

    fn frame(&self) -> TxFrame<'_> {
        TxFrame {
            id: self.id,
            data: &self.data[..usize::from(self.len)],
            mark: self.mark,
        }
    }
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
/// - [try_send](Self::try_send) for each frame of [CanTx](super::CanTx) and [CanQueue](super::CanQueue)
/// - [on_change](Self::on_change) in the interrupt for a frame that was sent or cancelled, and for the end of a bus-off
/// - [drop_waiting](Self::drop_waiting) for [CanQueue::cancel_waiting](super::CanQueue::cancel_waiting), and in the
///   bus-off interrupt of a driver that drops its frames there
/// - [reset](Self::reset) when the controller forgot its frames
/// - the steps of [CanHold]
/// - the calls of [CanStop]
/// - [set_age](Self::set_age), [next_is_value](Self::next_is_value), [drop_if_old](Self::drop_if_old) and
///   [drop_old](Self::drop_old), for a limit on the age of a value: `A` is a [MaxAge], or [NoAge] by default
#[derive(Debug)]
pub struct Hold<const FRAMES: usize, const LEN: usize, A: Age = NoAge> {
    phase: Phase,
    /// The first `len` are in use: the stops, then the others, the oldest one of each kind first
    kept: [Kept<LEN, A::Due>; FRAMES],
    len: usize,
    watched: [Option<Watched<A::Due>>; FRAMES],
    slots: SlotCounts,
    /// The last stop that was delivered, `None` once there is a new one
    delivered: Option<StopCount>,
    /// The last stop known to be delivered on another bus, while one waits here
    elsewhere: Option<StopCount>,
    /// The stops up to this one were delivered on another bus, and are given up then
    give_up: Option<(StopCount, Instant)>,
    /// Every bus has to deliver a stop
    stops_on_every_bus: bool,
    age: A,
    /// When the value is too old that is offered now, `None` for another frame
    offered: Option<A::Due>,
    /// Frames dropped since one was last seen to go out, too old or picked by [drop_held](Self::drop_held)
    missing: usize,
    /// Another frame waits, or was queued, since the last one was dropped
    has_others: bool,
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
        Hold {
            phase: Phase::Open,
            kept: [Kept::EMPTY; FRAMES],
            len: 0,
            watched: [None; FRAMES],
            slots: SlotCounts::NEW,
            delivered: None,
            elsewhere: None,
            give_up: None,
            stops_on_every_bus: false,
            age,
            offered: None,
            missing: 0,
            has_others: false,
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
    /// back. The caller tries again after the next change. During a hold, a sync that finds the controller full is kept
    /// and goes out as soon as there is room; it gets false when the memory is full.
    ///
    /// A frame of level 7 is a stop, see [send_stop](Self::send_stop). Here it isn't compared with one that waits.
    ///
    /// # Panics
    ///
    /// With more than `LEN` bytes of data.
    pub fn try_send<C: TakeBack>(&mut self, can: &mut C, frame: TxFrame<'_>) -> bool {
        // here, so that no interrupt finds such a frame in the controller
        assert!(frame.data.len() <= LEN, "a frame too long for this bus");
        self.on_change(can);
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
            Kind::Sync => self.pass(can, frame, Kind::Sync),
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
        let now = self.age.now();
        let is_old = self.offered.is_some_and(|due| A::is_old(&due, now));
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

    /// Drops the values that are too old, in the controller and here, and says when the next one is. The driver calls it
    /// then: nothing else happens at that moment on a bus that is busy or down. `None` while no value waits or a hold
    /// lasts, so ask again after each of the other calls.
    pub fn drop_old<C: TakeBack>(&mut self, can: &mut C) -> Option<Instant> {
        self.on_change(can);
        if !A::USED || self.phase != Phase::Open {
            return None;
        }
        let queued = self.watched.iter().flatten();
        let queued = queued.filter_map(|watched| match watched.what {
            Watch::Value(due) => Some(due),
            _ => None,
        });
        // the end of an attempt decides about one that was cancelled
        let here = (self.kept[..self.len].iter()).filter(|kept| kept.at == At::Here);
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
        self.on_change(can);
        let is_stop = matches!(Kind::of(frame.id), Kind::Stop);
        debug_assert!(is_stop, "a stop is of level 7");
        if !is_stop || frame.data.len() > LEN {
            return false;
        }
        let is_same = |kept: &Kept<LEN, A::Due>| {
            (kept.id ^ frame.id) & !COUNT_MASK == 0 && kept.frame().data == frame.data
        };
        if let Some(at) = self.kept[..self.stops()].iter().position(is_same) {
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
    /// given up then. Call it again and again while it is true: a stop waits.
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
            self.give_up = None;
            return stops > 0;
        }
        self.elsewhere = delivered.or(self.elsewhere);
        if self.give_up.is_none()
            && let Some(last) = self.elsewhere
            && StopCount::of(self.kept[0].id).is_up_to(last)
        {
            self.give_up = Some((last, now + window));
        }
        if let Some((last, at)) = self.give_up
            && now >= at
        {
            self.give_up = None;
            let old = self.kept[..stops].iter();
            let old = old.take_while(|kept| StopCount::of(kept.id).is_up_to(last));
            let count = old.count();
            self.drop_stops(can, 0..count);
        }
        self.stops() > 0
    }

    /// Gives up the stops at `range`.
    fn drop_stops<C: TakeBack>(&mut self, can: &mut C, range: Range<usize>) {
        let is_queued = |kept: &Kept<LEN, A::Due>| matches!(kept.at, At::Queued(_));
        if self.kept[range.clone()].iter().any(is_queued) {
            can.cancel_stop();
            self.take(can, Slots::Kept { reserved: 0 });
        }
        let first = range.start;
        for _ in range {
            let at = self.kept[first].at;
            self.remove(first);
            if let Some(place) = at.place() {
                self.watch(place, Watch::Dropped);
            }
        }
        self.on_change(can);
    }

    /// See [CanHold::hold].
    pub fn hold<C: TakeBack>(&mut self, can: &mut C) {
        const { Self::assert_room::<C>() };
        if self.phase == Phase::Open {
            self.settle(can);
            // the clock stands still from here on
            self.drop_values(can);
            self.age.pause();
            self.phase = Phase::Held;
            self.take(can, Slots::Dropped);
        }
        self.on_change(can);
    }

    /// See [CanHold::drop_held]. The frames aren't counted. They weren't sent, so they count as [waiting](Self::waiting)
    /// as a value does that was dropped for its age.
    pub fn drop_held<C: TakeBack>(&mut self, can: &mut C, mut is: impl FnMut(TxFrame<'_>) -> bool) {
        self.on_change(can);
        if self.phase == Phase::Open {
            return;
        }
        let (mut at, mut is_picked) = (0, false);
        while at < self.len {
            let kept = &self.kept[at];
            if kept.kind != Kind::Ordinary || !is(kept.frame()) {
                at += 1;
                continue;
            }
            is_picked = true;
            let place = kept.at.place();
            self.remove(at);
            match place {
                Some(place) => self.watch(place, Watch::Missing),
                None => self.missing += 1,
            }
        }
        if is_picked {
            self.look_for_others(can);
        }
    }

    /// See [CanHold::send_slot]. One with more than `LEN` bytes of data is dropped and counted too.
    pub fn send_slot<C: TakeBack>(&mut self, can: &mut C, frame: TxFrame<'_>) {
        self.on_change(can);
        let is_open = self.phase == Phase::Held && frame.data.len() <= LEN;
        if !is_open || !self.pass(can, frame, Kind::Slot) {
            self.slots.add(Outcome::NotSent);
        }
    }

    /// See [CanHold::close].
    pub fn close<C: TakeBack>(&mut self, can: &mut C) {
        if self.phase == Phase::Held {
            self.settle(can);
            self.phase = Phase::Closed;
            let mut at = 0;
            while at < self.len {
                if self.kept[at].kind == Kind::Slot {
                    self.drop_kept(at);
                } else {
                    at += 1;
                }
            }
            if self.watches(Watch::Slot) > 0 {
                self.take(can, Slots::Dropped);
            }
        }
        self.on_change(can);
    }

    /// See [CanHold::release].
    pub fn release<C: TakeBack>(&mut self, can: &mut C) {
        self.close(can);
        self.phase = Phase::Open;
        self.age.resume();
        self.on_change(can);
    }

    /// A frame was sent or cancelled, or the controller is back on the bus: what became of the cancelled frames, and
    /// those that may go back now do. Values that are too old are dropped.
    pub fn on_change<C: TakeBack>(&mut self, can: &mut C) {
        self.settle(can);
        self.drop_values(can);
        let mut at = 0;
        while at < self.len {
            let kept = &self.kept[at];
            match (kept.kind, kept.at) {
                (Kind::Ordinary, _) | (_, At::Queued(_)) => at += 1,
                (_, At::Cancelled(_)) => return,
                (Kind::Stop, At::Here) => {
                    let Some(place) = can.queue_stop(kept.frame()) else {
                        return;
                    };
                    self.kept[at].at = At::Queued(place);
                    at += 1;
                }
                (kind @ (Kind::Sync | Kind::Slot), At::Here) => {
                    let Some(place) = can.queue_watched(kept.frame()) else {
                        return;
                    };
                    self.watch(place, Watch::of(kind));
                    self.remove(at);
                }
            }
        }
        if self.phase != Phase::Open {
            return;
        }
        // only stops in the controller are left before them
        let at = self.stops();
        while self.len > at {
            let kept = &self.kept[at];
            if kept.at != At::Here {
                return;
            }
            let Ok(value) = Self::queue(can, kept.frame(), kept.due) else {
                return;
            };
            if let Some(value) = value {
                self.watch(value.place, value.what);
            }
            self.remove(at);
        }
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

    /// Drops the values that are too old, outside a hold: it takes all frames back when the controller has one, as it
    /// can't cancel a single frame of its queue. One whose outcome isn't known yet is decided at the next change.
    fn drop_values<C: TakeBack>(&mut self, can: &mut C) {
        if !A::USED || self.phase != Phase::Open {
            return;
        }
        let queued = self.watched.iter().flatten();
        let queued = queued.filter(|watched| matches!(watched.what, Watch::Value(_)));
        let has_kept = self.kept[..self.len].iter().any(|kept| kept.due.is_some());
        if queued.count() == 0 && !has_kept {
            return;
        }
        let now = self.age.now();
        let is_old = |watched: &Watched<A::Due>| match &watched.what {
            Watch::Value(due) => A::is_old(due, now),
            _ => false,
        };
        if self.watched.iter().flatten().any(is_old) {
            self.take(can, Slots::Kept { reserved: 0 });
            self.settle(can);
        }
        let (mut at, mut dropped) = (0, 0);
        while at < self.len {
            let kept = &self.kept[at];
            let is_old = kept.due.is_some_and(|due| A::is_old(&due, now));
            if kept.at == At::Here && is_old {
                self.remove(at);
                dropped += 1;
            } else {
                at += 1;
            }
        }
        if dropped > 0 {
            self.age.dropped(dropped);
            self.missing += dropped;
            self.look_for_others(can);
        }
    }

    /// Drops every frame that waits, in the controller and here, but a stop: that is queued again. The hold itself goes
    /// on.
    pub fn drop_waiting<C: TakeBack>(&mut self, can: &mut C) {
        self.settle(can);
        let stops = self.stops();
        while self.len > stops {
            self.drop_kept(self.len - 1);
        }
        can.take_back(|place, _| {
            if self.cancelled(place) {
                return;
            }
            let what = match self.unwatch(place) {
                Some(Watch::Slot) => Watch::Slot,
                _ => Watch::Dropped,
            };
            self.watch(place, what);
        });
        // the caller knows of all of them
        self.missing = 0;
        for watched in self.watched.iter_mut().flatten() {
            if watched.what == Watch::Missing {
                watched.what = Watch::Dropped;
            }
        }
        self.on_change(can);
    }

    /// The controller forgot its frames, see [TakeBack]: nothing tells any more what became of them. The hold itself goes
    /// on.
    ///
    /// - Ordinary frames that were taken back are kept as if they weren't sent, and go back at the release. Receivers
    ///   drop one that they have already, by its transfer count.
    /// - A slot in the controller counts as dropped.
    /// - A stop goes out again with the next [on_change](Self::on_change). Receivers that have it drop the repeat.
    /// - A sync that was queued during the hold is lost with the controller's queue, as every other frame in it. A driver
    ///   therefore waits for the queue to empty before it resets the controller, for a limited time.
    ///
    /// The kept frames have the identifiers they were given. When the node gets another node id, call
    /// [drop_waiting](Self::drop_waiting) before, as another node may have the old one by now, and
    /// [readdress_stops](Self::readdress_stops) after.
    pub fn reset(&mut self) {
        for kept in &mut self.kept[..self.len] {
            kept.at = At::Here;
        }
        for entry in &mut self.watched {
            match entry.take().map(|watched| watched.what) {
                Some(Watch::Slot) => self.slots.add(Outcome::NotSent),
                Some(Watch::Missing) => {
                    self.missing += 1;
                    let mut kept = self.kept[..self.len].iter();
                    self.has_others = kept.any(|kept| kept.kind.is_waiting());
                }
                Some(Watch::Value(_) | Watch::Sync | Watch::Dropped) | None => {}
            }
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
            match kept.at {
                At::Here => here += usize::from(is_counted),
                _ => others += usize::from(!is_counted),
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

    /// Reads the outcomes that are known now. Whether there were any.
    fn settle<C: TakeBack>(&mut self, can: &mut C) -> bool {
        let mut is_changed = false;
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
            let place = self.kept[at].at.place();
            let outcome = place.and_then(|place| can.outcome(place));
            is_changed |= outcome.is_some();
            match outcome {
                Some(Outcome::Sent) => {
                    match self.kept[at].kind {
                        Kind::Slot => self.slots.add(Outcome::Sent),
                        Kind::Stop => self.delivered = Some(StopCount::of(self.kept[at].id)),
                        Kind::Ordinary | Kind::Sync => {}
                    }
                    self.remove(at);
                }
                Some(Outcome::NotSent) => {
                    self.kept[at].at = At::Here;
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
        let mut slots_max = match slots {
            Slots::Dropped => 0,
            Slots::Kept { reserved } => {
                let in_controller = self.in_controller(can);
                let known = self.open() + self.watches(Watch::Slot) + self.dropped();
                let others = in_controller.saturating_sub(known);
                FRAMES.saturating_sub(self.len + others + reserved)
            }
        };
        let mut at = self.stops();
        can.take_back(|place, frame| {
            if self.cancelled(place) {
                return;
            }
            let mut kind = Kind::of(frame.id);
            let mut due = None;
            match self.unwatch(place) {
                Some(Watch::Slot) => {
                    if slots_max == 0 {
                        self.watch(place, Watch::Slot);
                        return;
                    }
                    slots_max -= 1;
                    kind = Kind::Slot;
                }
                Some(Watch::Value(value_due)) => due = Some(value_due),
                Some(Watch::Sync | Watch::Dropped | Watch::Missing) | None => {}
            }
            let kept = Kept::new(frame, kind, At::Cancelled(place));
            self.insert(at, Kept { due, ..kept });
            at += 1;
        });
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

    /// Forgets a kept frame that is no stop. A slot is counted, once it is known what became of it.
    fn drop_kept(&mut self, at: usize) {
        let (kind, place) = (self.kept[at].kind, self.kept[at].at.place());
        self.remove(at);
        match (kind, place) {
            (Kind::Slot, Some(place)) => self.watch(place, Watch::Slot),
            (Kind::Slot, None) => self.slots.add(Outcome::NotSent),
            (_, Some(place)) => self.watch(place, Watch::Dropped),
            (_, None) => {}
        }
    }

    /// Frames that were cancelled for good and are still in the controller.
    fn dropped(&self) -> usize {
        self.watches(Watch::Dropped) + self.watches(Watch::Missing)
    }

    /// Kept frames that are in the controller too.
    fn open(&self) -> usize {
        let kept = self.kept[..self.len].iter();
        kept.filter(|kept| kept.at != At::Here).count()
    }

    /// Frames in the controller, all of whose outcomes were read: one that ends meanwhile isn't counted twice.
    fn in_controller<C: TakeBack>(&mut self, can: &mut C) -> usize {
        loop {
            let waiting = can.waiting();
            // each turn uses up an outcome, and there are at most `DEPTH`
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
        self.len + in_controller + reserved.count() < FRAMES + open + dropped
    }

    /// Whether a frame of `kind` takes a place in the memory, or will when it is taken back. A slot in the controller
    /// doesn't: it isn't kept.
    fn has_place(&self, kind: Kind) -> bool {
        let mut kept = self.kept[..self.len].iter();
        kept.any(|kept| kept.kind == kind)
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
        if self.phase == Phase::Held {
            add_one(&mut self.slots.stops);
        }
        self.delivered = None;
        let stops = self.stops();
        if C::HAS_STOP_BUFFER
            && stops == 0
            && let Some(place) = can.queue_stop(frame)
        {
            self.insert(0, Kept::new(frame, Kind::Stop, At::Queued(place)));
            return true;
        }
        // behind other stops it is in its place
        if self.in_controller(can) > self.open() {
            self.take(can, Slots::Kept { reserved: 1 });
        }
        self.insert(self.stops(), Kept::new(frame, Kind::Stop, At::Here));
        self.on_change(can);
        true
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
        match place {
            Some(place) => self.watch(place, Watch::of(kind)),
            None => self.insert(self.len, Kept::new(frame, kind, At::Here)),
        }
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

    fn insert(&mut self, at: usize, kept: Kept<LEN, A::Due>) {
        // an interrupt never panics in firmware: a driver that breaks the rules of `TakeBack` loses a frame
        debug_assert!(
            self.len < FRAMES,
            "the controller holds at most `DEPTH` frames"
        );
        if self.len >= FRAMES {
            return;
        }
        self.kept.copy_within(at..self.len, at + 1);
        self.kept[at] = kept;
        self.len += 1;
    }

    fn remove(&mut self, at: usize) {
        self.kept.copy_within(at + 1..self.len, at);
        self.len -= 1;
    }
}
