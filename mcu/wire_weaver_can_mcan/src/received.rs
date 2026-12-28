//! Received frames: the interrupt moves them from the controller into a queue in RAM, [McanRx](crate::McanRx) takes
//! them.

use core::cell::RefCell;

use canzone::{FdCanInstance, Id, RxFifoReceiver, RxFrameHeader};
use embassy_sync::blocking_mutex::Mutex;
use embassy_sync::blocking_mutex::raw::CriticalSectionRawMutex;
use ww_device::Instant;
use ww_device::can::{CanRxFrame, instant_of};

use crate::Counter;

/// The most data a frame carries, with CAN FD.
pub(crate) const DATA_LEN_MAX: usize = 64;

/// The most elements an RX FIFO has, 3 on the G0 and up to 64 on the H7.
pub(crate) const FIFO_LEN_MAX: usize = 64;

/// Received frames that wait for the server, in a `static`: `FRAMES` of them with up to `LEN` data bytes.
///
/// The server reads nothing while it sends or runs a handler, and the controller alone keeps 3 frames on the G0. Make
/// room for everything the other nodes send meanwhile. A classic frame has 7 bytes of a message, so a request of 100
/// bytes takes 15 frames. A board that calls others needs room for one request and one answer per call in flight.
///
/// `LEN` is 8 on classic CAN and 64 on CAN FD. A frame takes `LEN` + 24 bytes of RAM.
///
/// `STOPS` of the `FRAMES` are kept free for stops ([StopReceiver](crate::StopReceiver)), so a stop reaches the server
/// also when other frames fill the rest. 0 without a stop receiver.
pub struct RxQueue<const FRAMES: usize, const LEN: usize = 8, const STOPS: usize = 0> {
    /// `len` of them from `first` on, round the end
    frames: [Frame<LEN>; FRAMES],
    first: usize,
    len: usize,
}

struct Frame<const LEN: usize> {
    /// `len` is within `data`.
    head: CanRxFrame,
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
        data: Data([0; LEN]),
    };
}

/// Aligned for copies word by word: the Cortex-M0+ copies other data byte by byte.
#[repr(align(4))]
struct Data<const LEN: usize>([u8; LEN]);

impl<const FRAMES: usize, const LEN: usize, const STOPS: usize> RxQueue<FRAMES, LEN, STOPS> {
    pub const fn new() -> Self {
        const {
            assert!(
                FRAMES > STOPS,
                "a queue has room for a frame that is no stop"
            );
            assert!(LEN >= 8, "a classic frame has up to 8 bytes");
            assert!(LEN <= DATA_LEN_MAX, "no frame has more than 64 bytes");
        }
        Self {
            frames: [const { Frame::EMPTY }; FRAMES],
            first: 0,
            len: 0,
        }
    }

    /// The place of the frame that has `ahead` others before it, up to `FRAMES`.
    const fn place(&self, ahead: usize) -> usize {
        let place = self.first + ahead;
        if place < FRAMES {
            place
        } else {
            place - FRAMES
        }
    }
}

impl<const FRAMES: usize, const LEN: usize, const STOPS: usize> Default
    for RxQueue<FRAMES, LEN, STOPS>
{
    fn default() -> Self {
        Self::new()
    }
}

/// An [RxQueue] of any size. A frame is written straight into its place, as a copy of 64 bytes takes long on a G0.
pub(crate) trait Queue: Send {
    /// The frames that wait.
    fn len(&self) -> usize;
    /// Whether it has no room for a frame that is no stop.
    fn is_full(&self) -> bool;
    /// Where the data of the next frame goes, `None` without room. That kept for stops counts as room.
    fn next_data(&mut self) -> Option<&mut [u8]>;
    /// Adds the frame whose data was written to [next_data](Self::next_data).
    fn push(&mut self, head: CanRxFrame);
    /// The oldest frame and its data.
    fn front(&self) -> Option<(CanRxFrame, &[u8])>;
    fn drop_front(&mut self);
    fn clear(&mut self);
}

impl<const FRAMES: usize, const LEN: usize, const STOPS: usize> Queue
    for RxQueue<FRAMES, LEN, STOPS>
{
    fn len(&self) -> usize {
        self.len
    }

    fn is_full(&self) -> bool {
        self.len >= FRAMES - STOPS
    }

    fn next_data(&mut self) -> Option<&mut [u8]> {
        if self.len >= FRAMES {
            return None;
        }
        let place = self.place(self.len);
        Some(&mut self.frames.get_mut(place)?.data.0)
    }

    fn push(&mut self, head: CanRxFrame) {
        debug_assert!(self.len < FRAMES, "there was room for its data");
        debug_assert!(head.len <= LEN, "its data was written");
        let place = self.place(self.len);
        if self.len < FRAMES
            && let Some(frame) = self.frames.get_mut(place)
        {
            frame.head = head;
            self.len += 1;
        }
    }

    fn front(&self) -> Option<(CanRxFrame, &[u8])> {
        if self.len == 0 {
            return None;
        }
        let frame = self.frames.get(self.first)?;
        Some((frame.head, frame.data.0.get(..frame.head.len)?))
    }

    fn drop_front(&mut self) {
        if self.len > 0 {
            self.first = self.place(1);
            self.len -= 1;
        }
    }

    fn clear(&mut self) {
        self.len = 0;
    }
}

/// The frames of one instance.
struct Received {
    fifo: RxFifoReceiver,
    queue: &'static mut dyn Queue,
    /// The clock to put the controller's timestamps on. `None` without timestamps.
    counter: Option<Counter>,
    lost: u32,
    /// The most frames that waited at once.
    peak: usize,
}

/// One per FDCAN instance (H7 has three). A static because the interrupt handler has nothing else to reach them
/// through: it only knows its instance.
static RECEIVED: [Mutex<CriticalSectionRawMutex, RefCell<Option<Received>>>; 3] =
    [const { Mutex::new(RefCell::new(None)) }; 3];

fn with<R>(instance: FdCanInstance, f: impl FnOnce(&mut Received) -> R) -> Option<R> {
    RECEIVED[instance as usize].lock(|received| received.borrow_mut().as_mut().map(f))
}

/// The frames of `fifo` go into `queue` from now on.
pub(crate) fn start(instance: FdCanInstance, fifo: RxFifoReceiver, queue: &'static mut dyn Queue) {
    queue.clear();
    let received = Received {
        fifo,
        queue,
        counter: None,
        lost: 0,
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
/// for one of them at most.
///
/// Another interrupt may come in between and take the next ones: they keep their order, as each section takes the
/// oldest one. A frame that comes after the last look raises the interrupt again.
pub(crate) fn read_frames(instance: FdCanInstance) {
    for _ in 0..FIFO_LEN_MAX {
        if with(instance, Received::read_one) != Some(true) {
            break;
        }
    }
}

/// In the interrupt of the stops: puts a stop behind the frames that came before it. Uses the room kept for stops.
pub(crate) fn push_stop(instance: FdCanInstance, header: &RxFrameHeader, data: &[u8]) {
    read_frames(instance);
    with(instance, |received| received.push_copy(header, data));
}

/// Counts a frame that couldn't be read.
pub(crate) fn count_lost(instance: FdCanInstance) {
    with(instance, |received| {
        received.lost = received.lost.saturating_add(1);
    });
}

/// Copies the oldest frame's data into `buf` and gives its head, `None` without a frame.
pub(crate) fn take(
    instance: FdCanInstance,
    buf: &mut [u8],
) -> Result<Option<CanRxFrame>, canzone::Error> {
    let taken = with(instance, |received| {
        let was_full = received.queue.is_full();
        (take_front(received.queue, buf), was_full)
    });
    let Some((taken, was_full)) = taken else {
        return Ok(None);
    };
    if was_full {
        // the interrupt left frames in the controller, and doesn't come for them again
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

/// The frames lost in the queue since the last call: their data was longer than its `LEN`, or couldn't be read.
pub(crate) fn take_lost(instance: FdCanInstance) -> u32 {
    with(instance, |received| core::mem::take(&mut received.lost)).unwrap_or_default()
}

/// The most frames that waited at once since the last call.
pub(crate) fn take_peak(instance: FdCanInstance) -> usize {
    with(instance, |received| {
        core::mem::replace(&mut received.peak, received.queue.len())
    })
    .unwrap_or_default()
}

impl Received {
    /// Moves the oldest frame of the controller into the queue. False when there is none, or no more room: what stays in
    /// the controller is lost only when its own FIFO overflows, which it counts.
    fn read_one(&mut self) -> bool {
        if self.queue.is_full() {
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
                self.lose();
                false
            }
        }
    }

    /// Drops a frame that is longer than those of the queue: it would stay in the controller, before all others.
    #[cold]
    fn drop_long(&mut self) -> bool {
        self.lose();
        let taken = self.fifo.try_receive(&mut [0; DATA_LEN_MAX]);
        matches!(taken, Ok(Some(_)))
    }

    /// Puts a frame into the queue, or counts it as lost.
    fn push_copy(&mut self, header: &RxFrameHeader, data: &[u8]) {
        let to = self.queue.next_data();
        match to.and_then(|to| to.get_mut(..data.len())) {
            Some(to) => {
                to.copy_from_slice(data);
                self.push(header, data.len());
            }
            None => self.lose(),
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
        self.queue.push(CanRxFrame {
            id,
            extended,
            len,
            stamp,
        });
        self.peak = self.peak.max(self.queue.len());
    }

    fn lose(&mut self) {
        self.lost = self.lost.saturating_add(1);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn head(id: u32) -> CanRxFrame {
        CanRxFrame {
            id,
            extended: true,
            len: 0,
            stamp: None,
        }
    }

    /// Whether there was room for the frame, its data included.
    fn push(queue: &mut impl Queue, id: u32, data: &[u8]) -> bool {
        let Some(to) = queue.next_data().and_then(|to| to.get_mut(..data.len())) else {
            return false;
        };
        to.copy_from_slice(data);
        queue.push(CanRxFrame {
            len: data.len(),
            ..head(id)
        });
        true
    }

    #[test]
    fn frames_come_out_in_their_order_with_their_data() {
        let mut queue = RxQueue::<3>::new();
        for round in 0..5 {
            for id in 0..3u8 {
                let data = [round, id, 7];
                assert!(push(&mut queue, id.into(), &data[..usize::from(id) + 1]));
            }
            assert!(queue.is_full());
            assert!(!push(&mut queue, 9, &[]), "no room, and none is replaced");
            for id in 0..3u8 {
                let mut buf = [0xff; 8];
                let taken = take_front(&mut queue, &mut buf).unwrap().unwrap();
                let len = usize::from(id) + 1;
                assert_eq!((taken.id, taken.len), (u32::from(id), len));
                assert_eq!(buf[..len], [round, id, 7][..len]);
                assert_eq!(buf[len], 0xff);
            }
            assert_eq!(take_front(&mut queue, &mut [0; 8]), Ok(None));
        }
    }

    #[test]
    fn a_short_buffer_keeps_the_frame() {
        let mut queue = RxQueue::<1>::new();
        assert!(push(&mut queue, 1, &[1, 2, 3]));
        let too_short = take_front(&mut queue, &mut [0; 2]);
        assert_eq!(too_short, Err(canzone::Error::BufferTooSmall));
        assert!(take_front(&mut queue, &mut [0; 3]).unwrap().is_some());
    }

    /// Other frames fill the queue only up to the room for stops, and a stop keeps its place among them.
    #[test]
    fn a_full_queue_has_room_for_its_stops() {
        let mut queue = RxQueue::<4, 8, 1>::new();
        for id in 0..3 {
            assert!(!queue.is_full());
            assert!(push(&mut queue, id, &[]));
        }
        assert!(queue.is_full(), "for frames that are no stop");
        assert!(push(&mut queue, 100, &[1]), "a stop");
        assert!(
            !push(&mut queue, 101, &[2]),
            "one more than it has room for"
        );
        let taken = |queue: &mut RxQueue<4, 8, 1>| {
            let frame = take_front(queue, &mut [0; 8]).unwrap();
            frame.map(|frame| frame.id)
        };
        assert_eq!(taken(&mut queue), Some(0));
        assert!(queue.is_full(), "the stop still uses its room");
        assert_eq!(taken(&mut queue), Some(1));
        assert!(!queue.is_full());
        assert!(push(&mut queue, 3, &[]));
        let rest = [(); 4].map(|()| taken(&mut queue));
        assert_eq!(rest, [Some(2), Some(100), Some(3), None]);
    }

    #[test]
    fn a_frame_longer_than_the_queue_takes_is_refused() {
        let mut queue = RxQueue::<2>::new();
        assert!(!push(&mut queue, 1, &[0; 12]));
        assert_eq!(take_front(&mut queue, &mut [0; 64]), Ok(None));
        let mut queue = RxQueue::<2, 64>::new();
        assert!(push(&mut queue, 1, &[0; 64]));
    }
}
