//! Received frames: the interrupt moves them from the controller into a queue in RAM, [McanRx](crate::McanRx) takes
//! them.

use core::cell::RefCell;

use canzone::{FdCanInstance, Id, RxFifoReceiver, RxFrameHeader};
use embassy_sync::blocking_mutex::Mutex;
use embassy_sync::blocking_mutex::raw::CriticalSectionRawMutex;
use heapless::Deque;
use ww_device::Instant;
use ww_device::can::{CanRxFrame, instant_of};

use crate::Counter;

/// The most data a frame carries, with CAN FD.
pub(crate) const DATA_LEN_MAX: usize = 64;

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
    frames: Deque<Frame<LEN>, FRAMES>,
}

struct Frame<const LEN: usize> {
    /// `len` is within `data`.
    head: CanRxFrame,
    data: [u8; LEN],
}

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
            frames: Deque::new(),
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

/// An [RxQueue] of any size.
pub(crate) trait Queue: Send {
    /// The frames that wait.
    fn len(&self) -> usize;
    /// Whether it has no room for a frame that is no stop.
    fn is_full(&self) -> bool;
    /// Whether there was room for the frame, its data included. Also takes the room kept for stops.
    fn push(&mut self, head: CanRxFrame, data: &[u8]) -> bool;
    /// The oldest frame and its data.
    fn front(&self) -> Option<(CanRxFrame, &[u8])>;
    fn drop_front(&mut self);
    fn clear(&mut self);
}

impl<const FRAMES: usize, const LEN: usize, const STOPS: usize> Queue
    for RxQueue<FRAMES, LEN, STOPS>
{
    fn len(&self) -> usize {
        self.frames.len()
    }

    fn is_full(&self) -> bool {
        if STOPS == 0 {
            self.frames.is_full()
        } else {
            self.frames.len() >= FRAMES - STOPS
        }
    }

    fn push(&mut self, head: CanRxFrame, from: &[u8]) -> bool {
        let mut data = [0; LEN];
        let Some(to) = data.get_mut(..from.len()) else {
            return false;
        };
        to.copy_from_slice(from);
        let len = from.len();
        let head = CanRxFrame { len, ..head };
        self.frames.push_back(Frame { head, data }).is_ok()
    }

    fn front(&self) -> Option<(CanRxFrame, &[u8])> {
        let frame = self.frames.front()?;
        Some((frame.head, frame.data.get(..frame.head.len)?))
    }

    fn drop_front(&mut self) {
        self.frames.pop_front();
    }

    fn clear(&mut self) {
        self.frames.clear();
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

/// In the interrupt: takes the frames out of the controller.
pub(crate) fn read_frames(instance: FdCanInstance) {
    with(instance, Received::read);
}

/// In the interrupt of the stops: puts a stop behind the frames that came before it. Uses the room kept for stops.
pub(crate) fn push_stop(instance: FdCanInstance, header: &RxFrameHeader, data: &[u8]) {
    with(instance, |received| {
        received.read();
        received.push(header, data);
        received.peak = received.peak.max(received.queue.len());
    });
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
    with(instance, |received| {
        let was_full = received.queue.is_full();
        let taken = take_front(received.queue, buf);
        if was_full {
            // the interrupt left frames in the controller, and doesn't come for them again
            received.read();
        }
        taken
    })
    .unwrap_or(Ok(None))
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
    /// Reads until the controller has no more frames or the queue no more room. What stays in the controller is lost
    /// only when its own FIFO overflows, which it counts.
    fn read(&mut self) {
        let mut data = [0; DATA_LEN_MAX];
        while !self.queue.is_full() {
            match self.fifo.try_receive(&mut data) {
                Ok(Some((header, _))) if header.rtr => {}
                Ok(Some((header, len))) => self.push(&header, data.get(..len).unwrap_or(&[])),
                Ok(None) => break,
                Err(_) => {
                    self.lost = self.lost.saturating_add(1);
                    break;
                }
            }
        }
        self.peak = self.peak.max(self.queue.len());
    }

    /// Puts a frame into the queue, or counts it as lost.
    fn push(&mut self, header: &RxFrameHeader, data: &[u8]) {
        let (id, extended) = match header.id {
            Id::Standard(id) => (u32::from(id.as_raw()), false),
            Id::Extended(id) => (id.as_raw(), true),
        };
        let stamp: Option<Instant> = self.counter.map(|counter| {
            let (now, counter) = counter();
            instant_of(now, counter, header.timestamp)
        });
        let head = CanRxFrame {
            id,
            extended,
            len: data.len(),
            stamp,
        };
        if !self.queue.push(head, data) {
            self.lost = self.lost.saturating_add(1);
        }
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

    #[test]
    fn frames_come_out_in_their_order_with_their_data() {
        let mut queue = RxQueue::<3>::new();
        for round in 0..5 {
            for id in 0..3u8 {
                let data = [round, id, 7];
                assert!(queue.push(head(id.into()), &data[..usize::from(id) + 1]));
            }
            assert!(queue.is_full());
            assert!(!queue.push(head(9), &[]), "no room, and none is replaced");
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
        assert!(queue.push(head(1), &[1, 2, 3]));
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
            assert!(queue.push(head(id), &[]));
        }
        assert!(queue.is_full(), "for frames that are no stop");
        assert!(queue.push(head(100), &[1]), "a stop");
        assert!(
            !queue.push(head(101), &[2]),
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
        assert!(queue.push(head(3), &[]));
        let rest = [(); 4].map(|()| taken(&mut queue));
        assert_eq!(rest, [Some(2), Some(100), Some(3), None]);
    }

    #[test]
    fn a_frame_longer_than_the_queue_takes_is_refused() {
        let mut queue = RxQueue::<2>::new();
        assert!(!queue.push(head(1), &[0; 12]));
        assert_eq!(take_front(&mut queue, &mut [0; 64]), Ok(None));
        let mut queue = RxQueue::<2, 64>::new();
        assert!(queue.push(head(1), &[0; 64]));
    }
}
