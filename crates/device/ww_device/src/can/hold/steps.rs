//! The steps of a block, [CanHold], and those of several controllers at once.

use ww_client_server::ww_si::Micros;

use super::{SlotCounts, TxFrame};
use crate::time::Instant;

/// Whether hardware starts the frame of a slot, see [CanHold::arm_slot]. The answers are in order: on several buses, the
/// last one of them holds for all.
#[derive(Copy, Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Arming {
    /// It does.
    Armed,
    /// Not yet, as another frame is in the way. The driver does it by itself when that one is gone, if there is time left.
    Later,
    /// It won't: there is no such hardware, it is too late for it, or no frame is prepared.
    Never,
}

/// The steps of a block, for the interrupt that runs a schedule. A controller has them, and an array of controllers for
/// a node on several buses, whose blocks start and end together. None of them waits.
///
/// A step may leave frames to move, for [go_on](Self::go_on): the interrupt calls [go_on_all](Self::go_on_all) after each
/// step. From the hold until all frames are back it calls [go_on_to_slot](Self::go_on_to_slot), and [go_on](Self::go_on)
/// now and then.
pub trait CanHold {
    /// How many buses these are, each with a controller of its own.
    const BUSES: usize = 1;

    /// Whether the driver has a [take_slot_start](Self::take_slot_start). The frames of slots then come with marks from
    /// [SLOT_MARKS](super::SLOT_MARKS) on, when the schedule has a use for that. False by default.
    #[cfg(feature = "slot-servo")]
    const STAMPS_SLOTS: bool = false;

    /// The oldest stamp of a frame that went out on `bus` with a mark from [SLOT_MARKS](super::SLOT_MARKS) on, once. The
    /// driver keeps the last [SLOT_STAMPS](super::SLOT_STAMPS) of them here, and
    /// [take_tx_stamp](crate::can::CanTx::take_tx_stamp) gives the others only. `None`
    /// when there is no more, and while the driver stamps no frames. A controller has bus 0 alone.
    #[cfg(feature = "slot-servo")]
    fn take_slot_start(&mut self, bus: usize) -> Option<crate::can::TxStamp> {
        let _ = bus;
        None
    }

    /// Whether the driver has an [arm_slot](Self::arm_slot). A schedule asks for a start by hardware only then. False by
    /// default.
    const ARMS_SLOTS: bool = false;

    /// How long before a slot its frame is requested by [arm_slot](Self::arm_slot), for the way from the hardware to the
    /// bus. That is a property of the chip, not of the firmware. 0 by default.
    const ARMED_AHEAD: Micros<u32> = Micros::new(0);

    /// Whether the driver has a [read_received](Self::read_received). False by default.
    const READS_RECEIVED: bool = false;

    /// Takes one received frame out of each controller, into the queue of the driver, where the server gets it from. The
    /// interrupt of a schedule holds up the one that does so otherwise, and a controller may have room for 3 frames only:
    /// between its steps it calls this, until it says false: no controller had one. The driver still wakes the server
    /// afterwards. By default there is none.
    fn read_received(&mut self) -> bool {
        false
    }

    /// Moves at most one frame to or from a controller, with interrupts masked for that long only. False when nothing
    /// is left that can be done now. See [Hold::go_on](super::Hold::go_on). By default a step leaves nothing.
    fn go_on(&mut self) -> bool {
        false
    }

    /// Calls [go_on](Self::go_on) until nothing is left that can be done now. Several controllers finish one after the
    /// other: one that has nothing left isn't asked again for each frame of the next.
    fn go_on_all(&mut self) {
        while self.go_on() {}
    }

    /// Whether a frame that goes out during a hold waits for a place in the controller: a stop, a sync, or the frame of a
    /// slot. A driver that can't tell says true, as by default: [go_on_to_slot](Self::go_on_to_slot) then does all that
    /// [go_on_all](Self::go_on_all) does.
    fn slot_waits(&mut self) -> bool {
        true
    }

    /// Calls [go_on](Self::go_on) until no frame [waits for a place](Self::slot_waits), or nothing is left that can be done
    /// now. The ordinary frames that the hold has not taken out of the controller by then stay there, for later calls of
    /// [go_on](Self::go_on). Several controllers finish one after the other.
    fn go_on_to_slot(&mut self) {
        while self.slot_waits() && self.go_on() {}
    }

    /// Takes one frame out of a controller whose place the next slot is going to need, before that is prepared: then the
    /// preparation moves the slot alone. Call it in place of [go_on](Self::go_on) during a hold, and that one when it says
    /// false: no such frame is known now, or one [waits for a place](Self::slot_waits), which comes first. By default that
    /// is so.
    fn clear_way(&mut self) -> bool {
        false
    }

    /// Takes the waiting frames back. From now on only slots, the time sync and a stop go out. Call it before the
    /// block, by the time of the longest ordinary frame. Does nothing during a hold.
    fn hold(&mut self);

    /// A block starts in which this node has no slots: it holds nothing, and only the time of the block matters. By default
    /// nothing happens. `&redundant::RedundantCan` needs it, as the copies of other nodes' frames wait for the block.
    fn block_starts(&mut self) {}

    /// The block of [block_starts](Self::block_starts) is over. Does nothing without one.
    fn block_ends(&mut self) {}

    /// Asks `is` about one of the ordinary frames that the hold keeps, up to level 5, and drops it when it is picked;
    /// the others keep their order. Call it until it says false: each frame is asked about once in a hold. Between
    /// [hold](Self::hold) and [release](Self::release), and nothing at another time. One that is on the wire may still
    /// be sent, but never goes back. On several buses `is` gets the frames of each bus.
    ///
    /// For a node that goes over from ordinary messages to slots: a value that waited since before would go out after a
    /// newer one in its slot.
    fn drop_held(&mut self, is: impl FnMut(TxFrame<'_>) -> bool) -> bool;

    /// Gives the frame of the next slot to the controller, which doesn't send it yet, between [hold](Self::hold) and
    /// [close](Self::close). It replaces one that wasn't started. The time sync waits from here to the start, since its
    /// transfer count would be the later one. By default nothing happens.
    fn prepare_slot(&mut self, frame: TxFrame<'_>) {
        let _ = frame;
    }

    /// Has hardware request the frame that was [prepared](Self::prepare_slot) at `at`, whatever the CPU does then. Call it
    /// after the preparation, when [go_on_to_slot](Self::go_on_to_slot) is through. On several buses each does so by itself.
    ///
    /// [Arming::Armed]: every bus has it so. The frame then starts by itself, and the calls for the start of the slot come
    /// some µs after `at`: they enter the frame, and start it on a bus where the hardware didn't. A stop, the
    /// [close](Self::close) and all else that needs the controller's queue end this again before anything else. After a
    /// stop the driver arms the frame again by itself.
    ///
    /// Otherwise a bus isn't ready: the calls for the start come for the slot as without this one. After
    /// [Arming::Later] call it again shortly before the slot, when the driver may have done it.
    ///
    /// By default nothing happens, and it says [Arming::Never].
    fn arm_slot(&mut self, at: Instant) -> Arming {
        let _ = at;
        Arming::Never
    }

    /// [go_on_to_slot](Self::go_on_to_slot), and then [arm_slot](Self::arm_slot). On several buses each is armed right after
    /// its own frames were moved, so that the later ones don't hold it up.
    fn go_on_and_arm(&mut self, at: Instant) -> Arming {
        self.go_on_to_slot();
        self.arm_slot(at)
    }

    /// Whether hardware started the frame of [arm_slot](Self::arm_slot), on one bus at least. Where it didn't, it never
    /// will after this call. The answer stays the same until the slot is started or closed. False by default.
    fn is_slot_started(&mut self) -> bool {
        false
    }

    /// The slot of the frame that was [prepared](Self::prepare_slot) begins: sends it. `frame` is the same one again,
    /// for a driver that didn't keep it: it goes out as with [send_slot](Self::send_slot), which is what happens by
    /// default.
    fn start_slot(&mut self, frame: TxFrame<'_>) {
        self.send_slot(frame);
    }

    /// The first half of [start_slot](Self::start_slot), for a caller with several controllers: requests the frame that
    /// was [prepared](Self::prepare_slot), and leaves the rest to the next step, which [go_on](Self::go_on) is.
    ///
    /// When it says true, the frame is on its way, also when [hardware started it](Self::arm_slot): don't call
    /// [start_slot](Self::start_slot) for it. When it says false, nothing was done, and [start_slot](Self::start_slot)
    /// sends the frame. That is so by default.
    fn request_slot(&mut self) -> bool {
        false
    }

    /// [start_slot](Self::start_slot), and calls `started` with the number of each bus right after the frame was requested
    /// there. Several controllers get their requests first, one after the other, and then the rest. By default all buses
    /// are told of at the end.
    ///
    /// A bus whose frame [hardware started](Self::arm_slot) isn't told of: that was on time.
    fn start_slot_on_each(&mut self, frame: TxFrame<'_>, started: impl FnMut(usize)) {
        let is_started = self.is_slot_started();
        if !self.request_slot() {
            self.start_slot(frame);
        }
        if !is_started {
            (0..Self::BUSES).for_each(started);
        }
    }

    /// Queues the frame of a slot, between [hold](Self::hold) and [close](Self::close), with a count of
    /// [SlotNumbers](super::SlotNumbers).
    /// One that finds no room goes out as soon as there is some. A slot outside a hold, or without memory left, is
    /// dropped and counted.
    fn send_slot(&mut self, frame: TxFrame<'_>);

    /// Drops the slots' frames that still wait. One on the wire ends its attempt.
    fn close(&mut self);

    /// Lets the kept frames go back, and new ones after them. It closes the block when that wasn't done.
    fn release(&mut self);

    /// From the hold until the last kept frame is back in the controller. The [age](crate::can::age) of a value stands still
    /// from the hold to the release, not while it waits for room after that.
    fn is_held(&mut self) -> bool;

    /// What became of the slots' frames on `bus` by now, with every outcome that the controller knows: see
    /// [Hold::count_slots](super::Hold::count_slots). A controller has bus 0 alone.
    fn slots(&mut self, bus: usize) -> SlotCounts;
}

/// Several controllers that get the same slots, with one identifier.
///
/// For the buses of a node whose frames go out on each of them, take `redundant::RedundantCan` instead: it also counts
/// the frames for all buses, and leaves the held time out when it looks for a bus that is stuck.
impl<T: CanHold, const BUSES: usize> CanHold for [T; BUSES] {
    const BUSES: usize = BUSES * T::BUSES;
    #[cfg(feature = "slot-servo")]
    const STAMPS_SLOTS: bool = T::STAMPS_SLOTS;
    const ARMS_SLOTS: bool = T::ARMS_SLOTS;
    const ARMED_AHEAD: Micros<u32> = T::ARMED_AHEAD;
    const READS_RECEIVED: bool = T::READS_RECEIVED;

    fn read_received(&mut self) -> bool {
        let mut has_read = false;
        for can in self {
            has_read |= can.read_received();
        }
        has_read
    }

    #[cfg(feature = "slot-servo")]
    fn take_slot_start(&mut self, bus: usize) -> Option<crate::can::TxStamp> {
        let mut bus = bus;
        for controllers in self {
            if bus < T::BUSES {
                return controllers.take_slot_start(bus);
            }
            bus -= T::BUSES;
        }
        None
    }

    fn go_on(&mut self) -> bool {
        self.iter_mut().any(T::go_on)
    }

    fn go_on_all(&mut self) {
        self.iter_mut().for_each(T::go_on_all);
    }

    fn slot_waits(&mut self) -> bool {
        self.iter_mut().any(T::slot_waits)
    }

    fn go_on_to_slot(&mut self) {
        self.iter_mut().for_each(T::go_on_to_slot);
    }

    fn clear_way(&mut self) -> bool {
        !self.slot_waits() && self.iter_mut().any(T::clear_way)
    }

    fn hold(&mut self) {
        self.iter_mut().for_each(T::hold);
    }

    fn block_starts(&mut self) {
        self.iter_mut().for_each(T::block_starts);
    }

    fn block_ends(&mut self) {
        self.iter_mut().for_each(T::block_ends);
    }

    fn drop_held(&mut self, mut is: impl FnMut(TxFrame<'_>) -> bool) -> bool {
        self.iter_mut().any(|bus| bus.drop_held(&mut is))
    }

    fn prepare_slot(&mut self, frame: TxFrame<'_>) {
        self.iter_mut().for_each(|bus| bus.prepare_slot(frame));
    }

    fn arm_slot(&mut self, at: Instant) -> Arming {
        let mut arming = Arming::Armed;
        // each one, also after one that can't
        for bus in self {
            arming = arming.max(bus.arm_slot(at));
        }
        arming
    }

    fn go_on_and_arm(&mut self, at: Instant) -> Arming {
        let mut arming = Arming::Armed;
        for bus in self {
            arming = arming.max(bus.go_on_and_arm(at));
        }
        arming
    }

    fn is_slot_started(&mut self) -> bool {
        let mut is_started = false;
        // each one, as the call also stops the hardware
        for bus in self {
            is_started |= bus.is_slot_started();
        }
        is_started
    }

    fn start_slot(&mut self, frame: TxFrame<'_>) {
        self.start_slot_on_each(frame, |_| {});
    }

    fn start_slot_on_each(&mut self, frame: TxFrame<'_>, mut started: impl FnMut(usize)) {
        let mut is_requested = [false; BUSES];
        for (at, bus) in self.iter_mut().enumerate() {
            let is_started = bus.is_slot_started();
            is_requested[at] = bus.request_slot();
            if is_requested[at] && !is_started {
                (0..T::BUSES).for_each(|of| started(at * T::BUSES + of));
            }
        }
        for (at, bus) in self.iter_mut().enumerate() {
            if !is_requested[at] {
                bus.start_slot_on_each(frame, |of| started(at * T::BUSES + of));
            }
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
