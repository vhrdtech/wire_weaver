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
//! | 7 | The stop | Not held |
//! | 6 | Slots and the time sync ([SLOT_PRIORITY]), one transfer count ([SlotNumbers]) | Not held |
//! | 0 to 5 | All others; a server's messages 0 to 4 ([ORDINARY_MAX]), urgent events 4 and 5 ([URGENT_MAX]) | Held |
//!
//! A frame of level 6 or 7 that waits when the hold begins goes back to the controller at once, before any slot. Held
//! until the release, a sync would leave after slots with later counts. A schedule keeps the sync out of its blocks
//! by not queueing one shortly before them.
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

use ww_client_server::ww_si::{Count, units};
use ww_link::can::may_overtake;

use crate::Priority;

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
        !may_overtake(SLOT_PRIORITY, Priority::saturating(5)),
        "it would break a split message of level 5"
    );
};

/// The transfer count in an identifier.
const COUNT_MASK: u32 = 0x3F;

/// The level in the identifier `id` of the bus link.
const fn level(id: u32) -> u8 {
    7 - (id >> 26 & 0b111) as u8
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

    /// Frames in the queue right now, with the one on the wire (M_CAN: the bits set in `TXBAR` or `TXBRP`). A request
    /// stays in `TXBAR` while the controller scans its buffers, and moves to `TXBRP` after that. Read `TXBAR` first, or
    /// one that moves between the two reads is missed.
    fn waiting(&mut self) -> usize;

    /// Queues a frame behind the others, false when there is no room or the controller is off the bus.
    ///
    /// The place of a frame that was [taken back](Self::take_back) or [watched](Self::queue_watched) is no room until
    /// its [outcome](Self::outcome) was read: a new request clears the registers that tell it. In a TX FIFO of M_CAN the
    /// places of frames that were cancelled behind the one on the wire are no room either until that attempt ends.
    fn queue(&mut self, frame: TxFrame<'_>) -> bool;

    /// [Self::queue], and [Self::outcome] tells what became of the frame. `None` when it isn't queued.
    fn queue_watched(&mut self, frame: TxFrame<'_>) -> Option<Place>;

    /// Cancels every waiting frame and hands each to `taken`, in the order they were queued. One on the wire is among
    /// them; it ends its attempt and isn't repeated. Frames that were cancelled before are left out.
    fn take_back(&mut self, taken: impl FnMut(Place, TxFrame<'_>));

    /// What became of the frame that was at `place`, `None` while it waits or is on the wire. It is told once.
    fn outcome(&mut self, place: Place) -> Option<Outcome>;
}

/// The steps of a block, for the interrupt that runs a schedule. A controller has them, and an array of controllers for
/// a node on several buses, whose blocks start and end together. None of them waits.
pub trait CanHold {
    /// Takes the waiting frames back. From now on only slots, the time sync and a stop go out. Call it before the
    /// block, by the time of the longest ordinary frame. Does nothing during a hold.
    fn hold(&mut self);

    /// Queues the frame of a slot, between [hold](Self::hold) and [close](Self::close), with a count of [SlotNumbers].
    /// One that finds no room goes out as soon as there is some. A slot outside a hold, or without memory left, is
    /// dropped and counted.
    fn send_slot(&mut self, frame: TxFrame<'_>);

    /// Drops the slots' frames that still wait. One on the wire ends its attempt.
    fn close(&mut self);

    /// Lets the kept frames go back, and new ones after them. It closes the block when that wasn't done.
    fn release(&mut self);

    /// From the hold until the last kept frame is back in the controller. The time a frame is held doesn't count
    /// towards a limit on how long it may wait.
    fn is_held(&mut self) -> bool;
}

/// All buses of a node: they get the same slots, with one identifier.
impl<T: CanHold, const BUSES: usize> CanHold for [T; BUSES] {
    fn hold(&mut self) {
        self.iter_mut().for_each(T::hold);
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
}

/// The transfer count of level 6. A server's sink and the interrupt of the slots both send at that level, and a frame
/// gets its count when it is queued, so the counts are in the order of the frames. One for each node, however many
/// buses it is on, in one lock with the queue.
#[derive(Clone, Debug, Default)]
pub struct SlotNumbers(u8);

impl SlotNumbers {
    /// Starts at 0.
    pub const fn new() -> Self {
        SlotNumbers(0)
    }

    /// Calls `queue` with `id`, whose count is the next one when it is of level 6. The count is used up when `queue`
    /// returns true.
    pub fn number(&mut self, id: u32, queue: impl FnOnce(u32) -> bool) -> bool {
        if level(id) != SLOT_PRIORITY.level() {
            return queue(id);
        }
        let is_queued = queue(id & !COUNT_MASK | u32::from(self.0));
        if is_queued {
            self.0 = (self.0 + 1) & COUNT_MASK as u8;
        }
        is_queued
    }
}

/// What became of the slots' frames.
#[derive(Copy, Clone, Debug, Default, PartialEq, Eq)]
#[cfg_attr(feature = "defmt", derive(defmt::Format))]
pub struct SlotCounts {
    pub sent: Count<units::Frame, u32>,
    /// Not sent before the block was closed, or never queued.
    pub dropped: Count<units::Frame, u32>,
}

impl SlotCounts {
    fn add(&mut self, outcome: Outcome) {
        let count = match outcome {
            Outcome::Sent => &mut self.sent,
            Outcome::NotSent => &mut self.dropped,
        };
        *count = Count::new(count.get().wrapping_add(1));
    }
}

/// What a frame is to the hold.
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
enum Kind {
    /// Goes back at the release.
    Ordinary,
    /// The time sync: goes back at once.
    Sync,
    /// Goes back at once.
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

    /// What such a frame is watched for in the controller, none for one that waits for the release.
    const fn watch(self) -> Option<Watch> {
        match self {
            Kind::Ordinary => None,
            Kind::Sync => Some(Watch::Sync),
            Kind::Stop => Some(Watch::Stop),
            Kind::Slot => Some(Watch::Slot),
        }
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

/// A frame the controller doesn't have, or that it was asked to give back.
#[derive(Copy, Clone, Debug)]
struct Kept<const LEN: usize> {
    id: u32,
    data: [u8; LEN],
    len: u8,
    mark: Option<u8>,
    kind: Kind,
    /// It was cancelled there, and its outcome isn't known yet
    open: Option<Place>,
}

impl<const LEN: usize> Kept<LEN> {
    const EMPTY: Self = Kept {
        id: 0,
        data: [0; LEN],
        len: 0,
        mark: None,
        kind: Kind::Ordinary,
        open: None,
    };

    fn new(frame: TxFrame<'_>, kind: Kind, open: Option<Place>) -> Self {
        let mut kept = Kept {
            id: frame.id,
            len: frame.data.len() as u8,
            mark: frame.mark,
            kind,
            open,
            ..Self::EMPTY
        };
        kept.data[..frame.data.len()].copy_from_slice(frame.data);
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
struct Watched {
    place: Place,
    what: Watch,
}

#[derive(Copy, Clone, Debug, PartialEq, Eq)]
enum Watch {
    /// Goes back to the controller when it is taken from it
    Sync,
    /// As [Self::Sync]
    Stop,
    Slot,
    /// Cancelled for good
    Dropped,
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
#[derive(Debug)]
pub struct Hold<const FRAMES: usize, const LEN: usize> {
    phase: Phase,
    /// The first `len` are in use, the oldest one of each kind first
    kept: [Kept<LEN>; FRAMES],
    len: usize,
    watched: [Option<Watched>; FRAMES],
    slots: SlotCounts,
}

impl<const FRAMES: usize, const LEN: usize> Default for Hold<FRAMES, LEN> {
    fn default() -> Self {
        Self::new()
    }
}

impl<const FRAMES: usize, const LEN: usize> Hold<FRAMES, LEN> {
    /// Nothing is held.
    pub const fn new() -> Self {
        const { assert!(LEN == 8 || LEN == 64, "the data of a CAN or CAN FD frame") };
        Hold {
            phase: Phase::Open,
            kept: [Kept::EMPTY; FRAMES],
            len: 0,
            watched: [None; FRAMES],
            slots: SlotCounts {
                sent: Count::new(0),
                dropped: Count::new(0),
            },
        }
    }

    /// Queues a frame that is no slot, false when it has to wait: there is no room, or a hold keeps ordinary frames
    /// back. The caller tries again after the next change. During a hold, a stop or a sync that finds the controller full
    /// is kept and goes out as soon as there is room. One stop always has a place, so an interrupt that can't wait may
    /// send one. A second one, or a sync, gets false when the memory is full.
    ///
    /// # Panics
    ///
    /// With more than `LEN` bytes of data, during a hold.
    pub fn try_send<C: TakeBack>(&mut self, can: &mut C, frame: TxFrame<'_>) -> bool {
        self.on_change(can);
        if self.is_free() {
            return can.queue(frame);
        }
        let kind = Kind::of(frame.id);
        kind != Kind::Ordinary && self.pass(can, frame, kind)
    }

    /// See [CanHold::hold].
    pub fn hold<C: TakeBack>(&mut self, can: &mut C) {
        const {
            assert!(
                FRAMES >= C::DEPTH + PASSING,
                "room for the queue, a stop, a slot and a sync"
            )
        };
        if self.phase == Phase::Open {
            self.settle(can);
            self.phase = Phase::Held;
            self.take(can);
        }
        self.on_change(can);
    }

    /// See [CanHold::send_slot].
    ///
    /// # Panics
    ///
    /// With more than `LEN` bytes of data.
    pub fn send_slot<C: TakeBack>(&mut self, can: &mut C, frame: TxFrame<'_>) {
        self.on_change(can);
        if self.phase != Phase::Held || !self.pass(can, frame, Kind::Slot) {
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
                    self.remove(at);
                    self.slots.add(Outcome::NotSent);
                } else {
                    at += 1;
                }
            }
            if self.watches(Watch::Slot) > 0 {
                self.take(can);
            }
        }
        self.on_change(can);
    }

    /// See [CanHold::release].
    pub fn release<C: TakeBack>(&mut self, can: &mut C) {
        self.close(can);
        self.phase = Phase::Open;
        self.on_change(can);
    }

    /// A frame was sent or cancelled, or the controller is back on the bus: what became of the cancelled frames, and
    /// those that may go back now do.
    pub fn on_change<C: TakeBack>(&mut self, can: &mut C) {
        self.settle(can);
        let mut at = 0;
        while at < self.len {
            let kept = &self.kept[at];
            let Some(watch) = kept.kind.watch() else {
                at += 1;
                continue;
            };
            if kept.open.is_some() {
                return;
            }
            let Some(place) = can.queue_watched(kept.frame()) else {
                return;
            };
            self.watch(place, watch);
            self.remove(at);
        }
        if self.phase != Phase::Open {
            return;
        }
        while self.len > 0 {
            let kept = &self.kept[0];
            if kept.open.is_some() || !can.queue(kept.frame()) {
                return;
            }
            self.remove(0);
        }
    }

    /// Drops every frame that waits, in the controller and here. The hold itself goes on.
    pub fn drop_waiting<C: TakeBack>(&mut self, can: &mut C) {
        self.settle(can);
        for at in 0..self.len {
            let kept = &self.kept[at];
            let (kind, open) = (kept.kind, kept.open);
            if let Some(place) = open {
                self.watch(place, Watch::Dropped);
            }
            if kind == Kind::Slot {
                self.slots.add(Outcome::NotSent);
            }
        }
        self.len = 0;
        can.take_back(|place, _| {
            if self.unwatch(place) == Some(Watch::Slot) {
                self.watch(place, Watch::Slot);
            } else {
                self.watch(place, Watch::Dropped);
            }
        });
        self.settle(can);
    }

    /// The controller forgot its frames, see [TakeBack]: nothing tells any more what became of them. The hold itself goes
    /// on.
    ///
    /// - Ordinary frames that were taken back are kept as if they weren't sent, and go back at the release. Receivers
    ///   drop one that they have already, by its transfer count.
    /// - A slot in the controller counts as dropped.
    /// - A stop or a sync that was queued during the hold is lost with the controller's queue, as every frame in it. A
    ///   driver therefore waits for the queue to empty before it resets the controller, for a limited time.
    ///
    /// The kept frames have the identifiers they were given. When the node gets another node id, call
    /// [drop_waiting](Self::drop_waiting) before: another node may have the old one by now.
    pub fn reset(&mut self) {
        for entry in &mut self.watched {
            if entry
                .take()
                .is_some_and(|watched| watched.what == Watch::Slot)
            {
                self.slots.add(Outcome::NotSent);
            }
        }
        for kept in &mut self.kept[..self.len] {
            kept.open = None;
        }
    }

    /// Frames of [try_send](Self::try_send) that weren't sent yet, in the controller and here: what
    /// [CanQueueState::waiting](super::CanQueueState::waiting) counts.
    pub fn waiting<C: TakeBack>(&mut self, can: &mut C) -> usize {
        let in_controller = self.in_controller(can);
        let kept = self.kept[..self.len].iter();
        let here = kept.filter(|kept| kept.kind != Kind::Slot && kept.open.is_none());
        // a controller that was reset has fewer frames than are watched, until `reset` is called
        in_controller.saturating_sub(self.watches(Watch::Slot)) + here.count()
    }

    /// Whether nothing is held, so that frames go to the controller as without a schedule.
    pub const fn is_free(&self) -> bool {
        matches!(self.phase, Phase::Open) && self.len == 0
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
            if watched.what == Watch::Slot {
                self.slots.add(outcome);
            }
            *entry = None;
            is_changed = true;
        }
        let mut at = 0;
        while at < self.len {
            let outcome = self.kept[at].open.and_then(|place| can.outcome(place));
            is_changed |= outcome.is_some();
            match outcome {
                Some(Outcome::Sent) => {
                    if self.kept[at].kind == Kind::Slot {
                        self.slots.add(Outcome::Sent);
                    }
                    self.remove(at);
                }
                Some(Outcome::NotSent) => {
                    self.kept[at].open = None;
                    at += 1;
                }
                None => at += 1,
            }
        }
        is_changed
    }

    /// Takes the frames in the controller back, before those kept already: they were queued earlier. The slots among
    /// them are dropped.
    fn take<C: TakeBack>(&mut self, can: &mut C) {
        let mut at = 0;
        can.take_back(|place, frame| {
            if self.unwatch(place) == Some(Watch::Slot) {
                self.watch(place, Watch::Slot);
                return;
            }
            self.insert(at, Kept::new(frame, Kind::of(frame.id), Some(place)));
            at += 1;
        });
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
        let kept = &self.kept[..self.len];
        // in the controller too
        let open = kept.iter().filter(|kept| kept.open.is_some()).count();
        let dropped = self.watches(Watch::Slot) + self.watches(Watch::Dropped);
        let needs_place = |other: &&Kind| kind.yields_to(**other) && !self.has_place(**other);
        let reserved = [Kind::Stop, Kind::Slot].iter().filter(needs_place);
        self.len + in_controller + reserved.count() < FRAMES + open + dropped
    }

    /// Whether a frame of `kind` takes a place in the memory, or will when it is taken back. A slot in the controller
    /// doesn't: it isn't kept.
    fn has_place(&self, kind: Kind) -> bool {
        let mut kept = self.kept[..self.len].iter();
        kept.any(|kept| kept.kind == kind) || (kind == Kind::Stop && self.watches(Watch::Stop) > 0)
    }

    /// Whether a frame that goes before a new one of level 6 or 7 is kept.
    fn has_urgent(&self) -> bool {
        let mut kept = self.kept[..self.len].iter();
        kept.any(|kept| kept.kind != Kind::Ordinary)
    }

    /// Sends a stop, a sync or a slot past the ordinary frames: to the controller, or here until that has room. False
    /// when it could not be kept.
    fn pass<C: TakeBack>(&mut self, can: &mut C, frame: TxFrame<'_>, kind: Kind) -> bool {
        // also before it goes to the controller: a hold may take it back from there
        if !self.has_memory(can, kind) {
            return false;
        }
        let place = match kind.watch() {
            Some(what) if !self.has_urgent() => can.queue_watched(frame).map(|place| (place, what)),
            _ => None,
        };
        match place {
            Some((place, what)) => self.watch(place, what),
            None => self.insert(self.len, Kept::new(frame, kind, None)),
        }
        true
    }

    fn watch(&mut self, place: Place, what: Watch) {
        let free = self.watched.iter_mut().find(|entry| entry.is_none());
        // each place is watched once, and there are fewer of them than entries
        *free.expect("a place is used again only after its outcome was read") =
            Some(Watched { place, what });
    }

    /// What the frame at `place` was watched for, which ends.
    fn unwatch(&mut self, place: Place) -> Option<Watch> {
        let mut entries = self.watched.iter_mut();
        let entry = entries.find(|entry| entry.is_some_and(|watched| watched.place == place))?;
        entry.take().map(|watched| watched.what)
    }

    fn watches(&self, what: Watch) -> usize {
        let entries = self.watched.iter().flatten();
        entries.filter(|watched| watched.what == what).count()
    }

    fn insert(&mut self, at: usize, kept: Kept<LEN>) {
        assert!(
            self.len < FRAMES,
            "the controller holds at most `DEPTH` frames"
        );
        self.kept.copy_within(at..self.len, at + 1);
        self.kept[at] = kept;
        self.len += 1;
    }

    fn remove(&mut self, at: usize) {
        self.kept.copy_within(at + 1..self.len, at);
        self.len -= 1;
    }
}
