//! Received frames: the interrupt moves them from the controller into a queue in RAM, [McanRx](crate::McanRx) takes
//! them.

use core::cell::RefCell;

use canzone::{FdCanInstance, Id, RxFifoReceiver, RxFrameHeader, StatusReader};
use embassy_sync::blocking_mutex::Mutex;
use embassy_sync::blocking_mutex::raw::CriticalSectionRawMutex;
use ww_device::can::{CanRxFrame, instant_of};
use ww_device::{Instant, Priority};

use crate::{Counter, bus_off, wakers};

/// The most data a frame carries, with CAN FD.
pub(crate) const DATA_LEN_MAX: usize = 64;

/// The most elements an RX FIFO has, 3 on the G0 and up to 64 on the H7.
pub(crate) const FIFO_LEN_MAX: usize = 64;

/// The priority in an identifier. All bits are 0 at the highest one, that of the stops.
pub(crate) const PRIORITY_BITS: u32 = 0b111 << 26;
/// These bits of a slot or a time sync, priority 6.
const URGENT_BITS: u32 = 0b001 << 26;
/// The transfer count in an identifier: the only bits that differ between two frames of one kind from one node.
const COUNT_BITS: u32 = 0x3F;

/// Received frames that wait for the server, in a `static`: `FRAMES` of them with up to `LEN` data bytes, and `URGENT`
/// more.
///
/// The server reads nothing while it sends or runs a handler, and the controller alone keeps 3 frames on the G0. Make
/// room for everything the other nodes send meanwhile. A classic frame has 7 bytes of a message, so a request of 100
/// bytes takes 15 frames. A board that calls others needs room for one request and one answer per call in flight.
///
/// `LEN` is 8 on classic CAN and 64 on CAN FD. The queue has `FRAMES` + `URGENT` + 1 places, and each takes `LEN` + 40
/// bytes of RAM.
///
/// `STOPS` of the `FRAMES` are kept free for stops ([StopReceiver](crate::StopReceiver)), so a stop reaches the server
/// also when other frames fill the rest. 0 without a stop receiver.
///
/// `URGENT` places are for frames of priority 6, the slots of a schedule and the time of the bus: other frames never take
/// them. Make room for the slots of one cycle that this node receives. With 0 these frames wait among the others. When
/// they are full, a new frame takes the place of the oldest one with its identifier, else of the oldest one: only the
/// newest value of a slot is of use. The identifier tells the sender, but not which of its values it is. The dropped
/// frame counts as lost. No frame takes the place of a stop.
///
/// The server gets the stops first, then the urgent frames, then the others. Frames of one priority keep their order.
/// When the others have no more room, the interrupt drops the new ones and goes on, so that an urgent frame behind them
/// comes through. With `URGENT` 0 it leaves them in the controller until there is room.
pub struct RxQueue<
    const FRAMES: usize,
    const LEN: usize = 8,
    const STOPS: usize = 0,
    const URGENT: usize = 8,
> {
    frames: [Frame<LEN>; FRAMES],
    urgent: [Frame<LEN>; URGENT],
    /// With it there is always a free place, so a frame is read before anybody knows whether it has room
    spare: Frame<LEN>,
    /// The place that the next frame is read into
    reading: Link,
    /// Places that were used before
    free: List,
    /// This many places were used so far
    used: usize,
    waiting: Rings,
}

struct Frame<const LEN: usize> {
    /// `len` is within `data`.
    head: CanRxFrame,
    /// The one behind it
    next: Link,
    data: Data<LEN>,
}

impl<const LEN: usize> Frame<LEN> {
    const EMPTY: Self = Frame {
        head: CanRxFrame {
            id: 0,
            extended: false,
            len: 0,
            stamp: None,
        },
        next: Link::NONE,
        data: Data([0; LEN]),
    };
}

/// Aligned for copies word by word: the Cortex-M0+ copies other data byte by byte.
#[repr(align(4))]
struct Data<const LEN: usize>([u8; LEN]);

/// The number of a place from 1 on, 0 for none: an empty queue is all zeros and takes no flash.
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
struct Link(u16);

impl Link {
    const NONE: Self = Link(0);

    /// `place` is below the number of places, which fits.
    const fn to(place: usize) -> Self {
        Link(place as u16 + 1)
    }

    fn place(self) -> Option<usize> {
        usize::from(self.0).checked_sub(1)
    }
}

/// Places in their order, linked by [Frame::next].
struct List {
    first: Link,
    last: Link,
    len: usize,
}

impl List {
    const EMPTY: Self = List {
        first: Link::NONE,
        last: Link::NONE,
        len: 0,
    };
}

/// The frames that wait, those of each kind in their order.
struct Rings {
    stops: List,
    urgent: List,
    others: List,
}

impl Rings {
    const EMPTY: Self = Rings {
        stops: List::EMPTY,
        urgent: List::EMPTY,
        others: List::EMPTY,
    };
}

/// Which frames have room of their own.
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub(crate) enum Kind {
    Stop,
    Urgent,
    Other,
}

/// Received frames that were lost since the start, wrapping, see `McanCan::rx_lost`.
///
/// Frames that the controller lost in its own FIFO aren't in it, as it doesn't tell what they were.
#[derive(Copy, Clone, Debug, Default, PartialEq, Eq)]
#[cfg_attr(feature = "defmt", derive(defmt::Format))]
pub struct RxLost {
    /// Stops, whose function ran all the same
    pub stops: u32,
    /// Frames of priority 6: slots and the time of the bus
    pub urgent: u32,
    /// All others, and those that couldn't be read
    pub others: u32,
}

impl RxLost {
    const NONE: Self = RxLost {
        stops: 0,
        urgent: 0,
        others: 0,
    };

    fn add(&mut self, kind: Kind) {
        let count = match kind {
            Kind::Stop => &mut self.stops,
            Kind::Urgent => &mut self.urgent,
            Kind::Other => &mut self.others,
        };
        *count = count.wrapping_add(1);
    }

    const fn sum(self) -> u32 {
        (self.stops)
            .wrapping_add(self.urgent)
            .wrapping_add(self.others)
    }
}

impl<const FRAMES: usize, const LEN: usize, const STOPS: usize, const URGENT: usize>
    RxQueue<FRAMES, LEN, STOPS, URGENT>
{
    pub const fn new() -> Self {
        const {
            assert!(
                FRAMES > STOPS,
                "a queue has room for a frame that is no stop"
            );
            assert!(LEN >= 8, "a classic frame has up to 8 bytes");
            assert!(LEN <= DATA_LEN_MAX, "no frame has more than 64 bytes");
            assert!(
                FRAMES + URGENT < u16::MAX as usize,
                "a number for each place"
            );
        }
        Self {
            frames: [const { Frame::EMPTY }; FRAMES],
            urgent: [const { Frame::EMPTY }; URGENT],
            spare: Frame::EMPTY,
            reading: Link::NONE,
            free: List::EMPTY,
            used: 0,
            waiting: Rings::EMPTY,
        }
    }

    /// Where a frame waits: one without room of its own does so among those below it.
    const fn kind(head: &CanRxFrame) -> Kind {
        if !head.extended {
            return Kind::Other;
        }
        match head.id & PRIORITY_BITS {
            0 if STOPS > 0 => Kind::Stop,
            0 | URGENT_BITS if URGENT > 0 => Kind::Urgent,
            _ => Kind::Other,
        }
    }

    const fn room(kind: Kind) -> usize {
        match kind {
            Kind::Stop => STOPS,
            Kind::Urgent => URGENT,
            Kind::Other => FRAMES - STOPS,
        }
    }

    const fn ring(&mut self, kind: Kind) -> &mut List {
        match kind {
            Kind::Stop => &mut self.waiting.stops,
            Kind::Urgent => &mut self.waiting.urgent,
            Kind::Other => &mut self.waiting.others,
        }
    }

    fn frame(&self, place: usize) -> Option<&Frame<LEN>> {
        let Some(place) = place.checked_sub(FRAMES) else {
            return self.frames.get(place);
        };
        if place == URGENT {
            Some(&self.spare)
        } else {
            self.urgent.get(place)
        }
    }

    fn frame_mut(&mut self, place: usize) -> Option<&mut Frame<LEN>> {
        let Some(place) = place.checked_sub(FRAMES) else {
            return self.frames.get_mut(place);
        };
        if place == URGENT {
            Some(&mut self.spare)
        } else {
            self.urgent.get_mut(place)
        }
    }

    /// Takes the first place out of `list`, `None` when that is empty.
    fn unlink(&mut self, list: impl Fn(&mut Self) -> &mut List) -> Option<usize> {
        let place = list(self).first.place()?;
        let next = self.frame(place)?.next;
        let list = list(self);
        list.first = next;
        list.len -= 1;
        Some(place)
    }

    /// Puts `place` behind the others of `list`.
    fn link(&mut self, place: usize, list: impl Fn(&mut Self) -> &mut List) {
        if let Some(frame) = self.frame_mut(place) {
            frame.next = Link::NONE;
        }
        let to = list(self);
        // that of an empty list is an old one
        let last = to.last.place().filter(|_| to.len > 0);
        to.last = Link::to(place);
        to.len += 1;
        match last {
            Some(last) => {
                if let Some(frame) = self.frame_mut(last) {
                    frame.next = Link::to(place);
                }
            }
            None => list(self).first = Link::to(place),
        }
    }

    /// Drops the urgent frame that a new one with the identifier `id` replaces: the oldest from the same sender, else the
    /// oldest. False when only stops wait there.
    ///
    /// The new one goes behind the others, not into this place, so the transfer counts of a sender stay in order.
    fn drop_older(&mut self, id: u32) -> bool {
        let mut found = None;
        let mut before = None;
        let mut at = self.waiting.urgent.first.place();
        for _ in 0..self.waiting.urgent.len {
            let Some((place, frame)) = at.and_then(|at| Some((at, self.frame(at)?))) else {
                break;
            };
            let is_same = (frame.head.id ^ id) & !COUNT_BITS == 0;
            let is_stop = frame.head.id & PRIORITY_BITS == 0;
            if !is_stop && (is_same || found.is_none()) {
                found = Some((before, place));
                if is_same {
                    break;
                }
            }
            before = Some(place);
            at = frame.next.place();
        }
        let Some((before, place)) = found else {
            return false;
        };
        self.unlink_after(before, place);
        self.link(place, |queue| &mut queue.free);
        true
    }

    /// Takes `place` out of the urgent frames, where it comes after `before`, or first.
    fn unlink_after(&mut self, before: Option<usize>, place: usize) {
        let next = self.frame(place).map_or(Link::NONE, |frame| frame.next);
        match before.and_then(|before| self.frame_mut(before)) {
            Some(before) => before.next = next,
            None => self.waiting.urgent.first = next,
        }
        let urgent = &mut self.waiting.urgent;
        if urgent.last == Link::to(place) {
            urgent.last = before.map_or(Link::NONE, Link::to);
        }
        urgent.len -= 1;
    }

    /// The kind of the frame that the server gets next.
    const fn next_kind(&self) -> Option<Kind> {
        if self.waiting.stops.len > 0 {
            Some(Kind::Stop)
        } else if self.waiting.urgent.len > 0 {
            Some(Kind::Urgent)
        } else if self.waiting.others.len > 0 {
            Some(Kind::Other)
        } else {
            None
        }
    }
}

impl<const FRAMES: usize, const LEN: usize, const STOPS: usize, const URGENT: usize> Default
    for RxQueue<FRAMES, LEN, STOPS, URGENT>
{
    fn default() -> Self {
        Self::new()
    }
}

/// An [RxQueue] of any size. A frame is written straight into its place, as a copy of 64 bytes takes long on a G0.
pub(crate) trait Queue: Send {
    /// The frames that wait, without stops and urgent ones.
    fn others(&self) -> usize;
    /// Whether the frames of the controller stay there for now.
    fn is_closed(&self) -> bool;
    /// Where the data of the next frame goes. There is always a place.
    fn next_data(&mut self) -> Option<&mut [u8]>;
    /// Adds the frame whose data was written to [next_data](Self::next_data). Without room a frame is lost, and this tells
    /// its kind: an older urgent one that this one replaces, else this one.
    fn push(&mut self, head: CanRxFrame) -> Option<Kind>;
    /// Whether no frame waits for the server, of any kind.
    fn is_empty(&self) -> bool;
    /// The frame that the server gets next, and its data.
    fn front(&self) -> Option<(CanRxFrame, &[u8])>;
    fn drop_front(&mut self);
    fn clear(&mut self);
}

impl<const FRAMES: usize, const LEN: usize, const STOPS: usize, const URGENT: usize> Queue
    for RxQueue<FRAMES, LEN, STOPS, URGENT>
{
    fn others(&self) -> usize {
        self.waiting.others.len
    }

    fn is_closed(&self) -> bool {
        URGENT == 0 && self.waiting.others.len >= Self::room(Kind::Other)
    }

    fn next_data(&mut self) -> Option<&mut [u8]> {
        let place = match self.reading.place() {
            Some(place) => place,
            None => {
                let place = match self.unlink(|queue| &mut queue.free) {
                    Some(place) => place,
                    None => {
                        self.used += 1;
                        self.used - 1
                    }
                };
                self.reading = Link::to(place);
                place
            }
        };
        let frame = self.frame_mut(place);
        debug_assert!(frame.is_some(), "one place more than frames may wait");
        Some(&mut frame?.data.0)
    }

    fn push(&mut self, head: CanRxFrame) -> Option<Kind> {
        debug_assert!(head.len <= LEN, "its data was written");
        let kind = Self::kind(&head);
        let is_full = self.ring(kind).len >= Self::room(kind);
        if is_full && !(kind == Kind::Urgent && self.drop_older(head.id)) {
            // the next frame is read into its place
            return Some(kind);
        }
        let Some(place) = self.reading.place() else {
            return Some(kind);
        };
        let Some(frame) = self.frame_mut(place) else {
            return Some(kind);
        };
        frame.head = head;
        self.reading = Link::NONE;
        self.link(place, |queue| queue.ring(kind));
        is_full.then_some(kind)
    }

    fn is_empty(&self) -> bool {
        self.next_kind().is_none()
    }

    fn front(&self) -> Option<(CanRxFrame, &[u8])> {
        let ring = match self.next_kind()? {
            Kind::Stop => &self.waiting.stops,
            Kind::Urgent => &self.waiting.urgent,
            Kind::Other => &self.waiting.others,
        };
        let frame = self.frame(ring.first.place()?)?;
        Some((frame.head, frame.data.0.get(..frame.head.len)?))
    }

    fn drop_front(&mut self) {
        if let Some(kind) = self.next_kind()
            && let Some(place) = self.unlink(|queue| queue.ring(kind))
        {
            self.link(place, |queue| &mut queue.free);
        }
    }

    fn clear(&mut self) {
        self.reading = Link::NONE;
        self.free = List::EMPTY;
        self.used = 0;
        self.waiting = Rings::EMPTY;
    }
}

/// The frames of one instance.
struct Received {
    fifo: RxFifoReceiver,
    status: StatusReader,
    bus_off: bus_off::Watch,
    queue: &'static mut dyn Queue,
    /// The clock to put the controller's timestamps on. `None` without timestamps.
    counter: Option<Counter>,
    /// Since the start
    lost: RxLost,
    /// Their sum at the last [take_lost]
    told: u32,
    /// The most frames that waited at once, without stops and urgent ones.
    peak: usize,
}

/// One per FDCAN instance (H7 has three). A static because the interrupt handler has nothing else to reach them
/// through: it only knows its instance.
static RECEIVED: [Mutex<CriticalSectionRawMutex, RefCell<Option<Received>>>; 3] =
    [const { Mutex::new(RefCell::new(None)) }; 3];

fn with<R>(instance: FdCanInstance, f: impl FnOnce(&mut Received) -> R) -> Option<R> {
    RECEIVED[instance as usize].lock(|received| received.borrow_mut().as_mut().map(f))
}

/// The frames of `fifo` go into `queue` from now on. `status` is that of the same controller.
pub(crate) fn start(
    instance: FdCanInstance,
    fifo: RxFifoReceiver,
    status: StatusReader,
    queue: &'static mut dyn Queue,
) {
    queue.clear();
    let received = Received {
        fifo,
        status,
        bus_off: bus_off::Watch::new(),
        queue,
        counter: None,
        lost: RxLost::NONE,
        told: 0,
        peak: 0,
    };
    RECEIVED[instance as usize].lock(|r| r.replace(Some(received)));
}

/// Frames read from now on carry the time they started.
pub(crate) fn set_counter(instance: FdCanInstance, counter: Counter) {
    with(instance, |received| received.counter = Some(counter));
}

/// Drops the frames nobody took.
pub(crate) fn clear(instance: FdCanInstance) {
    with(instance, |received| received.queue.clear());
}

/// In the interrupt: takes the frames out of the controller, each in a critical section of its own, so that a stop waits
/// for one of them at most. Wakes the receive half when there was one.
///
/// Another interrupt may come in between and take the next ones: they keep their order, as each section takes the
/// oldest one. A frame that comes after the last look raises the interrupt again.
pub(crate) fn read_frames(instance: FdCanInstance) {
    read_up_to(
        FIFO_LEN_MAX,
        || with(instance, Received::read_one) == Some(true),
        || wakers(instance).rx.wake(),
    );
}

/// Takes the oldest frame out of the controller, and wakes the receive half. False when there is none, or it has to stay
/// there.
pub(crate) fn read_frame(instance: FdCanInstance) -> bool {
    read_up_to(
        1,
        || with(instance, Received::read_one) == Some(true),
        || wakers(instance).rx.wake(),
    )
}

/// Calls `read_one` until it finds no frame, `frames_max` times at most, then `wake` if it found any. Whether it did.
///
/// Whoever reads a frame wakes the receive half for it. The controller's own interrupt still comes after another one read
/// the frame, but finds nothing then, and can't tell that somebody has to be woken.
fn read_up_to(frames_max: usize, mut read_one: impl FnMut() -> bool, wake: impl FnOnce()) -> bool {
    let has_read = (0..frames_max).take_while(|_| read_one()).count() > 0;
    if has_read {
        wake();
    }
    has_read
}

/// In the interrupt: whether the receive half has to look at the bus-off state, see [bus_off::Watch].
pub(crate) fn is_bus_off_due(instance: FdCanInstance) -> bool {
    with(instance, |received| {
        received.bus_off.is_due(received.status.is_bus_off())
    }) == Some(true)
}

/// In the interrupt of the stops: uses the room kept for them. The frames that came before stay in the controller for
/// their own interrupt: reading them here would keep the timer of a schedule waiting for a whole FIFO.
pub(crate) fn push_stop(instance: FdCanInstance, header: &RxFrameHeader, data: &[u8]) {
    with(instance, |received| received.push_copy(header, data));
}

/// Counts a stop that couldn't be read.
pub(crate) fn count_lost_stop(instance: FdCanInstance) {
    with(instance, |received| received.lost.add(Kind::Stop));
}

/// Whether [take] gives a frame.
pub(crate) fn has_frame(instance: FdCanInstance) -> bool {
    with(instance, |received| !received.queue.is_empty()) == Some(true)
}

/// The priority of the frame that [take] gives next.
pub(crate) fn next_priority(instance: FdCanInstance) -> Option<Priority> {
    with(instance, |received| {
        received.queue.front().map(|(head, _)| head.priority())
    })
    .flatten()
}

/// Copies the next frame's data into `buf` and gives its head, `None` without a frame.
pub(crate) fn take(
    instance: FdCanInstance,
    buf: &mut [u8],
) -> Result<Option<CanRxFrame>, canzone::Error> {
    let taken = with(instance, |received| {
        let was_closed = received.queue.is_closed();
        (take_front(received.queue, buf), was_closed)
    });
    let Some((taken, was_closed)) = taken else {
        return Ok(None);
    };
    if was_closed {
        // The interrupt left frames in the controller, and doesn't come for them again. This wakes the task that is running
        // now, which costs one more poll, only after a queue was full.
        read_frames(instance);
    }
    taken
}

fn take_front(queue: &mut dyn Queue, buf: &mut [u8]) -> Result<Option<CanRxFrame>, canzone::Error> {
    let Some((head, data)) = queue.front() else {
        return Ok(None);
    };
    let Some(to) = buf.get_mut(..data.len()) else {
        return Err(canzone::Error::BufferTooSmall);
    };
    to.copy_from_slice(data);
    queue.drop_front();
    Ok(Some(head))
}

/// The frames lost since the last call: no room, longer data than the `LEN` of the queue, or they couldn't be read.
pub(crate) fn take_lost(instance: FdCanInstance) -> u32 {
    with(instance, |received| {
        let sum = received.lost.sum();
        sum.wrapping_sub(core::mem::replace(&mut received.told, sum))
    })
    .unwrap_or_default()
}

/// What was lost since the start.
pub(crate) fn lost(instance: FdCanInstance) -> RxLost {
    with(instance, |received| received.lost).unwrap_or_default()
}

/// The most frames that waited at once since the last call, without stops and urgent ones.
pub(crate) fn take_peak(instance: FdCanInstance) -> usize {
    with(instance, |received| {
        core::mem::replace(&mut received.peak, received.queue.others())
    })
    .unwrap_or_default()
}

impl Received {
    /// Moves the oldest frame of the controller into the queue, or drops it when its kind has no more room. False when
    /// there is none, or the queue is closed: what stays in the controller is lost only when its own FIFO overflows,
    /// which it counts.
    fn read_one(&mut self) -> bool {
        if self.queue.is_closed() {
            return false;
        }
        let Some(data) = self.queue.next_data() else {
            return false;
        };
        match self.fifo.try_receive(data) {
            Ok(Some((header, len))) => {
                // remote frames carry no data and are skipped
                if !header.rtr {
                    self.push(&header, len);
                }
                true
            }
            Ok(None) => false,
            Err(canzone::Error::BufferTooSmall) => self.drop_long(),
            Err(_) => {
                self.lost.add(Kind::Other);
                false
            }
        }
    }

    /// Drops a frame that is longer than those of the queue: it would stay in the controller, before all others.
    #[cold]
    fn drop_long(&mut self) -> bool {
        self.lost.add(Kind::Other);
        let taken = self.fifo.try_receive(&mut [0; DATA_LEN_MAX]);
        matches!(taken, Ok(Some(_)))
    }

    /// Puts a stop into the queue, or counts it as lost.
    fn push_copy(&mut self, header: &RxFrameHeader, data: &[u8]) {
        let to = self.queue.next_data();
        match to.and_then(|to| to.get_mut(..data.len())) {
            Some(to) => {
                to.copy_from_slice(data);
                self.push(header, data.len());
            }
            None => self.lost.add(Kind::Stop),
        }
    }

    /// Adds the frame whose `len` bytes of data are in their place.
    fn push(&mut self, header: &RxFrameHeader, len: usize) {
        let (id, extended) = match header.id {
            Id::Standard(id) => (u32::from(id.as_raw()), false),
            Id::Extended(id) => (id.as_raw(), true),
        };
        let stamp: Option<Instant> = self.counter.map(|counter| {
            let (now, counter) = counter();
            instant_of(now, counter, header.timestamp)
        });
        let lost = self.queue.push(CanRxFrame {
            id,
            extended,
            len,
            stamp,
        });
        if let Some(kind) = lost {
            self.lost.add(kind);
        }
        self.peak = self.peak.max(self.queue.others());
    }
}

#[cfg(test)]
mod tests {
    use core::cell::Cell;

    use super::*;

    /// An identifier of priority 7, 6 and 0.
    const STOP: u32 = 0;
    const SLOT: u32 = 0b001 << 26;
    const OTHER: u32 = 0b111 << 26;

    fn head(id: u32) -> CanRxFrame {
        CanRxFrame {
            id,
            extended: true,
            len: 0,
            stamp: None,
        }
    }

    /// Whether there was room for the frame, its data included. False also when it replaced an older one.
    fn push(queue: &mut impl Queue, id: u32, data: &[u8]) -> bool {
        let Some(to) = queue.next_data().and_then(|to| to.get_mut(..data.len())) else {
            return false;
        };
        to.copy_from_slice(data);
        let lost = queue.push(CanRxFrame {
            len: data.len(),
            ..head(id)
        });
        lost.is_none()
    }

    fn taken(queue: &mut impl Queue) -> Option<u32> {
        let frame = take_front(queue, &mut [0; 64]).unwrap();
        frame.map(|frame| frame.id)
    }

    #[test]
    fn frames_come_out_in_their_order_with_their_data() {
        let mut queue = RxQueue::<3>::new();
        for round in 0..5 {
            for id in 0..3u8 {
                let data = [round, id, 7];
                let id = u32::from(id);
                assert!(push(&mut queue, OTHER | id, &data[..id as usize + 1]));
            }
            assert!(
                !push(&mut queue, OTHER | 9, &[9]),
                "no room, and none is replaced"
            );
            for id in 0..3u8 {
                let mut buf = [0xff; 8];
                let taken = take_front(&mut queue, &mut buf).unwrap().unwrap();
                let len = usize::from(id) + 1;
                assert_eq!((taken.id, taken.len), (OTHER | u32::from(id), len));
                assert_eq!(buf[..len], [round, id, 7][..len]);
                assert_eq!(buf[len], 0xff);
            }
            assert_eq!(take_front(&mut queue, &mut [0; 8]), Ok(None));
        }
    }

    #[test]
    fn a_short_buffer_keeps_the_frame() {
        let mut queue = RxQueue::<1>::new();
        assert!(push(&mut queue, OTHER, &[1, 2, 3]));
        let too_short = take_front(&mut queue, &mut [0; 2]);
        assert_eq!(too_short, Err(canzone::Error::BufferTooSmall));
        assert!(take_front(&mut queue, &mut [0; 3]).unwrap().is_some());
    }

    #[test]
    fn a_queue_is_empty_without_a_frame_of_any_kind() {
        let mut queue = RxQueue::<2, 8, 1>::new();
        assert!(queue.is_empty());
        for id in [STOP, SLOT, OTHER] {
            assert!(push(&mut queue, id, &[]));
            assert!(!queue.is_empty());
            assert_eq!(taken(&mut queue), Some(id));
            assert!(queue.is_empty());
        }
    }

    /// Other frames fill the queue only up to the room for stops, and a stop passes them.
    #[test]
    fn a_full_queue_has_room_for_its_stops() {
        let mut queue = RxQueue::<4, 8, 1>::new();
        for id in 0..3 {
            assert!(push(&mut queue, OTHER | id, &[]));
        }
        assert!(!push(&mut queue, OTHER | 3, &[]));
        assert!(push(&mut queue, STOP | 1, &[1]));
        assert!(!push(&mut queue, STOP | 2, &[2]), "one more than its room");
        assert_eq!(taken(&mut queue), Some(STOP | 1));
        assert!(
            !push(&mut queue, OTHER | 4, &[]),
            "the room of the stop stays its own"
        );
        let rest = [(); 4].map(|()| taken(&mut queue));
        assert_eq!(rest, [Some(OTHER), Some(OTHER | 1), Some(OTHER | 2), None]);
    }

    /// The slots of the other boards on a bus that is full of ordinary frames.
    #[test]
    fn a_full_queue_loses_no_slot() {
        let mut queue = RxQueue::<4, 8, 1, 2>::new();
        for round in 0..5 {
            let mut lost = 0;
            for id in 0..10 {
                lost += u32::from(!push(&mut queue, OTHER | id, &[]));
            }
            assert_eq!(lost, 7);
            assert!(!queue.is_closed(), "the frames behind them come through");
            assert!(push(&mut queue, SLOT | 1, &[round, 1]));
            assert!(push(&mut queue, STOP, &[]));
            assert!(push(&mut queue, SLOT | 2, &[round, 2]));
            assert_eq!(queue.others(), 3);

            assert_eq!(taken(&mut queue), Some(STOP));
            for id in 1..=2u8 {
                let mut buf = [0; 8];
                let slot = take_front(&mut queue, &mut buf).unwrap().unwrap();
                assert_eq!(slot.id, SLOT | u32::from(id));
                assert_eq!(buf[..2], [round, id]);
            }
            let rest = [(); 4].map(|()| taken(&mut queue));
            assert_eq!(rest, [Some(OTHER), Some(OTHER | 1), Some(OTHER | 2), None]);
        }
    }

    /// The server doesn't read for many cycles.
    #[test]
    fn a_new_slot_replaces_the_oldest_of_its_sender() {
        // the source is above the count
        let (a, b) = (SLOT | 1 << 6, SLOT | 2 << 6);
        let mut queue = RxQueue::<1, 8, 0, 3>::new();
        assert!(push(&mut queue, b, &[0]));
        assert!(push(&mut queue, a | 62, &[1]));
        assert!(push(&mut queue, a | 63, &[2]));
        for round in 0..20u8 {
            let to = queue.next_data().expect("there is always a place");
            to[0] = 3 + round;
            let lost = queue.push(CanRxFrame {
                len: 1,
                ..head(a | u32::from(round))
            });
            assert_eq!(lost, Some(Kind::Urgent), "the older one counts as lost");
        }
        let rest = [(); 4].map(|()| {
            let mut buf = [0; 8];
            let frame = take_front(&mut queue, &mut buf).unwrap();
            frame.map(|frame| (frame.id, buf[0]))
        });
        let newest = [Some((b, 0)), Some((a | 18, 21)), Some((a | 19, 22)), None];
        assert_eq!(rest, newest, "in their order, and that of B is kept");
        assert!(push(&mut queue, a, &[]), "it has room again");
    }

    #[test]
    fn a_new_slot_replaces_the_oldest_of_all_without_one_of_its_sender() {
        let [a, b, c] = [1, 2, 3].map(|source| SLOT | source << 6);
        let mut queue = RxQueue::<1, 8, 0, 2>::new();
        assert!(push(&mut queue, a, &[]));
        assert!(push(&mut queue, b, &[]));
        assert!(!push(&mut queue, c, &[]));
        // the last one of the list, and then one behind it
        assert!(!push(&mut queue, c | 1, &[]));
        assert!(!push(&mut queue, b | 1, &[]));
        let rest = [(); 3].map(|()| taken(&mut queue));
        assert_eq!(rest, [Some(c | 1), Some(b | 1), None]);
    }

    /// Without room of its own a stop waits among the slots.
    #[test]
    fn a_slot_never_replaces_a_stop() {
        let mut queue = RxQueue::<1, 8, 0, 2>::new();
        assert!(push(&mut queue, STOP, &[]));
        assert!(push(&mut queue, SLOT, &[]));
        assert!(!push(&mut queue, SLOT | 1 << 6, &[]));
        assert!(!push(&mut queue, STOP | 1, &[]), "it takes that of a slot");
        assert!(!push(&mut queue, SLOT, &[]), "only stops wait");
        let rest = [(); 3].map(|()| taken(&mut queue));
        assert_eq!(rest, [Some(STOP), Some(STOP | 1), None]);
    }

    #[test]
    fn one_urgent_place_has_the_newest_slot() {
        let mut queue = RxQueue::<1, 8, 0, 1>::new();
        assert!(push(&mut queue, SLOT, &[]));
        for count in 1..5 {
            assert!(!push(&mut queue, SLOT | count, &[]));
        }
        assert_eq!(taken(&mut queue), Some(SLOT | 4));
        assert_eq!(taken(&mut queue), None);
    }

    /// Reads out of `fifo`, and counts in `woken`.
    fn read(fifo: &Cell<usize>, woken: &Cell<usize>, frames_max: usize) -> bool {
        let read_one = || {
            let left = fifo.get().checked_sub(1);
            fifo.set(left.unwrap_or(0));
            left.is_some()
        };
        read_up_to(frames_max, read_one, || woken.set(woken.get() + 1))
    }

    #[test]
    fn frames_wake_the_receiver_once_and_an_empty_controller_never() {
        let (fifo, woken) = (Cell::new(0), Cell::new(0));
        assert!(!read(&fifo, &woken, FIFO_LEN_MAX));
        assert_eq!(woken.get(), 0, "the interrupt of a sent frame");
        fifo.set(3);
        assert!(read(&fifo, &woken, FIFO_LEN_MAX));
        assert_eq!((fifo.get(), woken.get()), (0, 1));
    }

    /// The interrupt of a schedule, or that of the other controller of an STM32G0, comes first. The controller's own one
    /// finds nothing after that.
    #[test]
    fn a_frame_that_another_interrupt_reads_wakes_the_receiver() {
        let (fifo, woken) = (Cell::new(1), Cell::new(0));
        assert!(read(&fifo, &woken, 1));
        assert_eq!(woken.get(), 1);
        assert!(!read(&fifo, &woken, FIFO_LEN_MAX));
        assert_eq!(woken.get(), 1);
    }

    /// Frames that come as fast as they are read.
    #[test]
    fn the_receiver_is_woken_also_when_the_reading_ends_at_its_limit() {
        for frames_max in [1, FIFO_LEN_MAX] {
            let (fifo, woken) = (Cell::new(1000), Cell::new(0));
            assert!(read(&fifo, &woken, frames_max));
            assert_eq!((fifo.get(), woken.get()), (1000 - frames_max, 1));
        }
    }

    /// Without room of their own, slots and stops keep their place among the others, and nothing is dropped here.
    #[test]
    fn a_queue_without_urgent_places_closes() {
        let mut queue = RxQueue::<3, 8, 0, 0>::new();
        let ids = [OTHER, SLOT, STOP];
        for id in ids {
            assert!(!queue.is_closed());
            assert!(push(&mut queue, id, &[]));
        }
        assert!(queue.is_closed());
        assert_eq!([(); 3].map(|()| taken(&mut queue)), ids.map(Some));
        assert!(!queue.is_closed());
    }

    /// Without a stop receiver a stop still passes the ordinary frames.
    #[test]
    fn a_stop_without_room_of_its_own_is_urgent() {
        let mut queue = RxQueue::<1>::new();
        assert!(push(&mut queue, OTHER, &[]));
        assert!(push(&mut queue, SLOT, &[]));
        assert!(push(&mut queue, STOP, &[]));
        let order = [(); 3].map(|()| taken(&mut queue));
        assert_eq!(order, [Some(SLOT), Some(STOP), Some(OTHER)]);
    }

    /// An identifier of 11 bits has no priority, though its upper bits read as 0.
    #[test]
    fn a_standard_frame_is_an_ordinary_one() {
        let mut queue = RxQueue::<2, 8, 1>::new();
        for _ in 0..2 {
            assert!(queue.next_data().is_some());
            _ = queue.push(CanRxFrame {
                extended: false,
                ..head(5)
            });
        }
        assert_eq!(queue.others(), 1);
    }

    #[test]
    fn a_cleared_queue_has_all_its_places_again() {
        let mut queue = RxQueue::<2, 8, 0, 1>::new();
        for _ in 0..3 {
            assert!(push(&mut queue, OTHER, &[]));
            assert!(push(&mut queue, SLOT, &[]));
            assert!(push(&mut queue, OTHER | 1, &[]));
            assert_eq!(taken(&mut queue), Some(SLOT));
            queue.clear();
            assert_eq!(taken(&mut queue), None);
        }
    }

    #[test]
    fn a_frame_longer_than_the_queue_takes_is_refused() {
        let mut queue = RxQueue::<2>::new();
        assert!(!push(&mut queue, OTHER, &[0; 12]));
        assert_eq!(take_front(&mut queue, &mut [0; 64]), Ok(None));
        let mut queue = RxQueue::<2, 64>::new();
        assert!(push(&mut queue, OTHER, &[0; 64]));
    }
}
