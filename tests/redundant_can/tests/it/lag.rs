//! The receive queues of the buses hold frames of very different times, as after a bus was away while the server was slow.

use std::cell::{Cell, RefCell};
use std::collections::VecDeque;
use std::convert::Infallible;
use std::future::{Future, pending};
use std::pin::pin;
use std::rc::Rc;
use std::task::{Context, Poll, Waker};

use wire_weaver::Priority;
use wire_weaver::lifecycle::Instant;
use ww_device::Clock;
use ww_device::can::hold::{CanHold, SlotCounts, TxFrame};
use ww_device::can::mutex::NoopRawMutex;
use ww_device::can::redundant::{Majority, RedundantCan, Stop};
use ww_device::can::{CanQueue, CanQueueState, CanRx, CanRxFrame, CanTx};
use ww_framer::can::CanHeadBits;
use ww_link::CanFraming;
use ww_link::can::{ALL, CanNodeId, CanTransmitter};

use crate::station::WINDOW;

mod polls;

/// Between two frames, µs.
const EVERY: u64 = 200;
const SLOT: Priority = Priority::saturating(6);
/// The first byte of a slot, above the numbers of the others.
const SLOT_BYTE: u8 = 200;

/// Long after all frames came.
struct Late;

impl Clock for Late {
    fn now(&self) -> Instant {
        Instant::from_micros(1_000_000)
    }

    async fn wait_until(&self, _at: Instant) {
        pending().await
    }
}

/// Shows the time that a test sets, µs.
#[derive(Clone)]
struct ByHand(Rc<Cell<u64>>);

impl Clock for ByHand {
    fn now(&self) -> Instant {
        Instant::from_micros(self.0.get())
    }

    async fn wait_until(&self, _at: Instant) {
        pending().await
    }
}

/// Sends nothing.
struct NoTx;

impl CanHold for NoTx {
    fn hold(&mut self) {}

    fn drop_held(&mut self, _is: impl FnMut(TxFrame<'_>) -> bool) -> bool {
        false
    }

    fn send_slot(&mut self, _frame: TxFrame<'_>) {}

    fn close(&mut self) {}

    fn release(&mut self) {}

    fn is_held(&mut self) -> bool {
        false
    }

    fn slots(&mut self, _bus: usize) -> SlotCounts {
        SlotCounts::default()
    }
}

impl CanTx for NoTx {
    type Error = Infallible;

    async fn send(&mut self, _id: u32, _data: &[u8], _mark: Option<u8>) -> Result<(), Infallible> {
        Ok(())
    }
}

impl CanQueue for NoTx {
    fn try_send(&mut self, _: u32, _: &[u8], _: Option<u8>) -> Result<bool, Infallible> {
        Ok(true)
    }

    fn state(&mut self) -> CanQueueState {
        CanQueueState {
            waiting: 0,
            on_bus: true,
            is_error_passive: None,
            times_off: 0,
            unsent_at_off: None,
        }
    }

    fn cancel_waiting(&mut self) {}

    fn wake_on_change(&mut self, _waker: &Waker) {}
}

#[derive(Copy, Clone)]
struct Frame {
    id: u32,
    byte: u8,
    at: u64,
}

/// A receive queue that hands out slots before the others.
#[derive(Clone, Default)]
struct Queue {
    slots: Rc<RefCell<VecDeque<Frame>>>,
    others: Rc<RefCell<VecDeque<Frame>>>,
    is_stamped: bool,
}

impl Queue {
    fn of(frames: &[Frame]) -> Self {
        Queue {
            others: Rc::new(RefCell::new(frames.iter().copied().collect())),
            is_stamped: true,
            ..Queue::default()
        }
    }

    /// An interrupt puts `frames` into it, the stops and slots before the others.
    fn bring(&self, frames: Vec<Frame>) {
        let (slots, others): (Vec<_>, Vec<_>) =
            (frames.into_iter()).partition(|frame| frame.byte >= SLOT_BYTE);
        self.slots.borrow_mut().extend(slots);
        self.others.borrow_mut().extend(others);
    }
}

impl CanRx for Queue {
    type Error = Infallible;

    async fn receive(&mut self, buf: &mut [u8]) -> Result<CanRxFrame, Infallible> {
        let slot = self.slots.borrow_mut().pop_front();
        let Some(frame) = slot.or_else(|| self.others.borrow_mut().pop_front()) else {
            return pending().await;
        };
        buf[0] = frame.byte;
        Ok(CanRxFrame {
            id: frame.id,
            extended: true,
            len: 1,
            stamp: self.is_stamped.then(|| Instant::from_micros(frame.at)),
        })
    }

    fn next_priority(&mut self) -> Option<Priority> {
        let (slots, others) = (self.slots.borrow(), self.others.borrow());
        let next = slots.front().or_else(|| others.front())?;
        Some(Priority::saturating(7 - (next.id >> 26) as u8))
    }

    fn take_rx_overflows(&mut self) -> u32 {
        0
    }
}

/// A receive queue that an interrupt fills right after it was found empty, together with the queue of another bus.
struct FilledLate {
    queue: Queue,
    other: Queue,
    /// The frames that the interrupt brings to `queue` and to `other`
    arriving: Option<[Vec<Frame>; 2]>,
}

impl CanRx for FilledLate {
    type Error = Infallible;

    async fn receive(&mut self, buf: &mut [u8]) -> Result<CanRxFrame, Infallible> {
        let is_empty = self.queue.others.borrow().is_empty();
        if is_empty && let Some([here, there]) = self.arriving.take() {
            self.queue.bring(here);
            self.other.bring(there);
            return pending().await;
        }
        self.queue.receive(buf).await
    }

    fn next_priority(&mut self) -> Option<Priority> {
        self.queue.next_priority()
    }

    fn take_rx_overflows(&mut self) -> u32 {
        0
    }
}

/// A receive queue that an interrupt fills right after it told what is next, together with the queue of another bus.
struct Between {
    queue: Queue,
    other: Queue,
    /// The frames that the interrupt brings to `queue` and to `other`
    arriving: Option<[Vec<Frame>; 2]>,
}

impl CanRx for Between {
    type Error = Infallible;

    async fn receive(&mut self, buf: &mut [u8]) -> Result<CanRxFrame, Infallible> {
        self.queue.receive(buf).await
    }

    fn next_priority(&mut self) -> Option<Priority> {
        let next = self.queue.next_priority();
        if let Some([here, there]) = self.arriving.take() {
            self.queue.bring(here);
            self.other.bring(there);
        }
        next
    }

    fn take_rx_overflows(&mut self) -> u32 {
        0
    }
}

/// `count` frames of node 2, whose priority changes each 50 frames.
fn frames(link: &mut CanTransmitter<CanFraming>, count: u8) -> Vec<Frame> {
    let frame = |byte: u8| Frame {
        id: id(
            link,
            if (byte / 50).is_multiple_of(2) {
                Priority::NORMAL
            } else {
                Priority::URGENT
            },
        ),
        byte,
        at: 1000 + u64::from(byte) * EVERY,
    };
    (0..count).map(frame).collect()
}

fn id(link: &mut CanTransmitter<CanFraming>, priority: Priority) -> u32 {
    link.next_id(ALL, CanHeadBits::default(), priority).to_raw()
}

fn link() -> CanTransmitter<CanFraming> {
    CanTransmitter::new(CanNodeId::new(2).unwrap())
}

/// The bytes of all frames that are passed on until every queue is empty.
fn all_of(rx: &mut impl CanRx<Error: std::fmt::Debug>, mut each: impl FnMut(u8)) -> Vec<u8> {
    let mut cx = Context::from_waker(Waker::noop());
    let mut got = Vec::new();
    let mut buf = [0; 8];
    loop {
        let read = pin!(rx.receive(&mut buf)).poll(&mut cx);
        let Poll::Ready(read) = read else {
            return got;
        };
        read.expect("no driver fails");
        got.push(buf[0]);
        each(buf[0]);
    }
}

fn can<const BUSES: usize>() -> RedundantCan<NoopRawMutex, NoTx, Late, BUSES> {
    RedundantCan::new([(); BUSES].map(|()| NoTx), Late, WINDOW)
}

#[test]
fn a_queue_64_frames_behind_loses_and_repeats_nothing() {
    let all = frames(&mut link(), 190);
    let expected: Vec<u8> = (0..190).collect();
    for ahead in [64, 100] {
        let queues = || [Queue::of(&all[ahead..]), Queue::of(&all)];
        for is_swapped in [false, true] {
            let mut queues = queues();
            if is_swapped {
                queues.reverse();
            }
            let can = can::<2>();
            let (_tx, mut rx) = can.split::<_, 63, 8>(queues);
            assert_eq!(all_of(&mut rx, |_| {}), expected, "{ahead} {is_swapped}");
            let health = can.health();
            assert!(
                health
                    .iter()
                    .all(|bus| bus.rx.differing == 0 && bus.rx.late == 0)
            );
        }
    }
}

/// The second bus works again with a frame whose predecessor only the first one brought. One interrupt brings both frames
/// after the first queue was found empty and before the second one is looked at.
#[test]
fn frames_that_come_between_the_looks_at_two_queues_keep_their_order() {
    let all = frames(&mut link(), 5);
    let second = Queue::of(&[]);
    let first = FilledLate {
        queue: Queue::of(&all[..1]),
        other: second.clone(),
        arriving: Some([all[1..].to_vec(), all[2..].to_vec()]),
    };
    let second = FilledLate {
        queue: second,
        other: Queue::default(),
        arriving: None,
    };
    let can = can::<2>();
    let (_tx, mut rx) = can.split::<_, 63, 8>([first, second]);
    assert_eq!(all_of(&mut rx, |_| {}), [0, 1, 2, 3, 4]);
    assert!(can.health().iter().all(|bus| bus.rx.late == 0));
}

/// The second bus works again with a split message, while the first one's queue still holds older frames of another
/// priority. In the middle of the message they would end it for a receiver with one class for both priorities.
#[test]
fn older_frames_of_another_priority_pass_first() {
    let mut link = link();
    let priorities = [3, 4, 4, 4, 3, 3, 3].map(Priority::saturating);
    let frame = |(byte, priority): (u8, Priority)| Frame {
        id: id(&mut link, priority),
        byte,
        at: 1000 + u64::from(byte) * EVERY,
    };
    let all: Vec<_> = (0..).zip(priorities).map(frame).collect();
    let second = [&all[..2], &all[4..]].concat();
    for queues in [[&all, &second], [&second, &all]] {
        let can = can::<2>();
        let (_tx, mut rx) = can.split::<_, 63, 8>(queues.map(|frames| Queue::of(frames)));
        assert_eq!(all_of(&mut rx, |_| {}), [0, 1, 2, 3, 4, 5, 6]);
        assert!(can.health().iter().all(|bus| bus.rx.late == 0));

        // a node that doesn't know the schedule yet sends them in a block
        let now = Rc::new(Cell::new(0));
        let can = RedundantCan::<NoopRawMutex, _, _, 2>::new(
            [(); 2].map(|()| NoTx),
            ByHand(now.clone()),
            WINDOW,
        )
        .with_slots();
        now.set(500);
        (&can).block_starts();
        now.set(4500);
        (&can).block_ends();
        let (_tx, mut rx) = can.split::<_, 63, 8>(queues.map(|frames| Queue::of(frames)));
        assert_eq!(all_of(&mut rx, |_| {}), [0, 1, 2, 3, 4, 5, 6], "in a block");
    }
}

/// A frame of another priority, and then a split message of the priority of the frame before it.
fn one_before_a_split_message() -> Vec<Frame> {
    let mut link = link();
    let priorities = [4, 3, 4, 4].map(Priority::saturating);
    let frame = |(byte, priority): (u8, Priority)| Frame {
        id: id(&mut link, priority),
        byte,
        at: 1000 + u64::from(byte) * EVERY,
    };
    (0..).zip(priorities).map(frame).collect()
}

/// The second bus went off with the first two frames in its queue. The first frame of the message follows one that was
/// passed on, and the older frame is the first of its priority.
#[test]
fn an_older_frame_after_a_gap_passes_before_one_that_follows() {
    let all = one_before_a_split_message();
    let second = all[2..].to_vec();
    for queues in [[&all, &second], [&second, &all]] {
        let can = can::<2>();
        let (_tx, mut rx) = can.split::<_, 63, 8>(queues.map(|frames| Queue::of(frames)));
        assert_eq!(all_of(&mut rx, |_| {}), [0, 1, 2, 3]);
        assert!(can.health().iter().all(|bus| bus.rx.late == 0));
    }
}

/// The second bus lacks the frame before the message. One interrupt brings that and the message after the first queue was
/// found empty and before the second one is looked at.
#[test]
fn a_frame_that_comes_between_two_looks_passes_before_one_that_follows() {
    let all = one_before_a_split_message();
    let second = Queue::of(&[]);
    let first = FilledLate {
        queue: Queue::of(&all[..1]),
        other: second.clone(),
        arriving: Some([all[1..].to_vec(), all[2..].to_vec()]),
    };
    let second = FilledLate {
        queue: second,
        other: Queue::default(),
        arriving: None,
    };
    let can = can::<2>();
    let (_tx, mut rx) = can.split::<_, 63, 8>([first, second]);
    assert_eq!(all_of(&mut rx, |_| {}), [0, 1, 2, 3]);
    assert!(can.health().iter().all(|bus| bus.rx.late == 0));
}

/// The second bus was off and lacks the first of two slots, or of two stops. An ordinary frame of the first bus was read
/// before they came, and may not hide the first one: it would come too late after the second.
#[test]
fn a_slot_or_a_stop_behind_an_ordinary_frame_is_not_lost() {
    for priority in [SLOT, Priority::saturating(7)] {
        let mut link = link();
        let mut frame = |byte: u8, priority: Priority, after: u64| Frame {
            id: id(&mut link, priority),
            byte,
            at: 1000 + after * EVERY,
        };
        let ordinary = frame(0, Priority::NORMAL, 0);
        let urgent = [1, 2].map(|n: u8| frame(SLOT_BYTE + n, priority, u64::from(n)));
        let first = Queue::of(&[ordinary]);
        let second = FilledLate {
            queue: Queue::of(&[]),
            other: first.clone(),
            arriving: Some([urgent[1..].to_vec(), urgent.to_vec()]),
        };
        let first = FilledLate {
            queue: first,
            other: Queue::default(),
            arriving: None,
        };
        let can = can::<2>();
        let (_tx, mut rx) = can.split::<_, 63, 8>([first, second]);
        let got = all_of(&mut rx, |_| {});
        assert_eq!(got, [SLOT_BYTE + 1, SLOT_BYTE + 2, 0], "{priority:?}");
        assert!(can.health().iter().all(|bus| bus.rx.late == 0));
    }
}

/// The second bus was off and lacks the first of two ordinary frames. Both buses brought a slot after them, which the driver
/// of the first bus hands out first. It may not hide the first frame: that would come too late after the second.
#[test]
fn an_ordinary_frame_behind_a_slot_is_not_lost() {
    let mut link = link();
    let mut frame = |byte: u8, priority: Priority| Frame {
        id: id(&mut link, priority),
        byte,
        at: 1000 + u64::from(byte % SLOT_BYTE) * EVERY,
    };
    let [first, second] = [0, 1].map(|n| frame(n, Priority::NORMAL));
    let slot = frame(SLOT_BYTE + 2, SLOT);
    let here = Queue::of(&[first]);
    here.bring(vec![slot]);
    let there = Queue::of(&[second]);
    let first = Between {
        queue: here,
        other: there.clone(),
        arriving: Some([vec![], vec![slot]]),
    };
    let second = Between {
        queue: there,
        other: Queue::default(),
        arriving: None,
    };
    let can = can::<2>();
    let (_tx, mut rx) = can.split::<_, 63, 8>([first, second]);
    assert_eq!(all_of(&mut rx, |_| {}), [SLOT_BYTE + 2, 0, 1]);
    assert!(can.health().iter().all(|bus| bus.rx.late == 0));
}

/// An interrupt brings a second stop after the driver told that an ordinary frame is next.
#[test]
fn a_stop_between_the_question_and_the_read_keeps_its_place() {
    let mut link = link();
    let mut frame = |byte: u8, priority: Priority| Frame {
        id: id(&mut link, priority),
        byte,
        at: 1000 + u64::from(byte % SLOT_BYTE) * EVERY,
    };
    let ordinary = frame(0, Priority::NORMAL);
    let [one, two] = [1, 2].map(|n| frame(SLOT_BYTE + n, Priority::HIGHEST));
    let queue = Queue::of(&[ordinary]);
    queue.bring(vec![one]);
    let first = Between {
        queue,
        other: Queue::default(),
        arriving: Some([vec![two], vec![]]),
    };
    let second = Between {
        queue: Queue::of(&[]),
        other: Queue::default(),
        arriving: None,
    };
    let can = can::<2>();
    let (_tx, mut rx) = can.split::<_, 63, 8>([first, second]);
    assert_eq!(all_of(&mut rx, |_| {}), [SLOT_BYTE + 1, SLOT_BYTE + 2, 0]);
    assert!(can.health().iter().all(|bus| bus.rx.late == 0));
}

/// Each bus misses frames that the other one has.
#[test]
fn frames_that_only_the_bus_behind_has_pass_too() {
    let all = frames(&mut link(), 190);
    let without = |from: usize, missed: u8| {
        let frames = all[from..].iter().copied();
        let frames: Vec<_> = frames.filter(|frame| frame.byte % 7 != missed).collect();
        Queue::of(&frames)
    };
    let can = can::<2>();
    let (_tx, mut rx) = can.split::<_, 63, 8>([without(64, 2), without(0, 5)]);
    let got = all_of(&mut rx, |_| {});
    // up to there one bus is alone
    let expected: Vec<u8> = (0..190).filter(|n| *n >= 64 || n % 7 != 5).collect();
    assert_same(&got, &expected);

    // the first bus is ahead of both others, and none is alone from frame 30 on
    let can = self::can::<3>();
    let queues = [without(64, 2), without(0, 5), without(30, 3)];
    let (_tx, mut rx) = can.split::<_, 63, 8>(queues);
    let got = all_of(&mut rx, |_| {});
    let expected: Vec<u8> = (0..190).filter(|n| *n >= 30 || n % 7 != 5).collect();
    assert_same(&got, &expected);
}

/// The same frames, and those of each priority in the same order: only they have one.
#[track_caller]
fn assert_same(got: &[u8], expected: &[u8]) {
    for is_urgent in [false, true] {
        let of = |all: &[u8]| -> Vec<u8> {
            let all = all.iter().copied();
            all.filter(|n| (n / 50 % 2 == 1) == is_urgent).collect()
        };
        assert_eq!(of(got), of(expected), "{is_urgent}");
    }
}

#[test]
fn a_vote_waits_for_the_bus_behind() {
    let all = frames(&mut link(), 190);
    let queues = [&all[64..], &all[..], &all[..]].map(Queue::of);
    let can = can::<3>();
    let (_tx, mut rx) = can.split_voting::<Majority<Stop>, _, 63, 8>(queues);
    assert_eq!(all_of(&mut rx, |_| {}), (0..190).collect::<Vec<_>>());
    assert!(can.health().iter().all(|bus| bus.rx.differing == 0));
}

/// The bus ahead waits for the other one with its ordinary frames, but not with a slot that comes meanwhile.
#[test]
fn a_slot_passes_on_the_bus_that_waits() {
    let mut link = link();
    let all = frames(&mut link, 190);
    let slot = Frame {
        id: id(&mut link, SLOT),
        byte: SLOT_BYTE,
        at: 1000 + 190 * EVERY,
    };
    let ahead = Queue::of(&all[100..]);
    let slots = ahead.slots.clone();
    let can = can::<2>();
    let (_tx, mut rx) = can.split::<_, 63, 8>([ahead, Queue::of(&all)]);
    let got = all_of(&mut rx, |byte| {
        if byte == 10 {
            slots.borrow_mut().push_back(slot);
        }
    });
    let at = got.iter().position(|byte| *byte == SLOT_BYTE);
    assert!(at.is_some_and(|at| at <= 13), "{got:?}");
    let others: Vec<u8> = got.into_iter().filter(|byte| *byte != SLOT_BYTE).collect();
    assert_eq!(others, (0..190).collect::<Vec<_>>());
}

/// Without timestamps the queues hold up to 31 frames.
#[test]
fn queues_without_timestamps_work_as_before() {
    let all = frames(&mut link(), 30);
    for stamped in [[false, false], [true, false], [false, true]] {
        let can = can::<2>();
        let queues = stamped.map(|is_stamped| Queue {
            is_stamped,
            ..Queue::of(&all)
        });
        let (_tx, mut rx) = can.split::<_, 63, 8>(queues);
        let got = all_of(&mut rx, |_| {});
        assert_eq!(got, (0..30).collect::<Vec<_>>(), "{stamped:?}");
    }
}

/// The server was away for more blocks than are remembered. Then a slot passes the ordinary frames from before them, whose
/// time without the blocks is a guess.
#[test]
fn a_slot_makes_no_frame_late_after_many_blocks() {
    let now = Rc::new(Cell::new(0));
    let can = RedundantCan::<NoopRawMutex, _, _, 2>::new(
        [(); 2].map(|()| NoTx),
        ByHand(now.clone()),
        WINDOW,
    )
    .with_slots();
    let mut link = link();
    let mut all = Vec::new();
    for cycle in 0..12 {
        let start = cycle * 10_000;
        now.set(start);
        (&can).block_starts();
        now.set(start + 4500);
        (&can).block_ends();
        for n in 0..5 {
            all.push(Frame {
                id: id(&mut link, Priority::NORMAL),
                byte: all.len() as u8,
                at: start + 5000 + n * 1000,
            });
        }
    }
    let slot = Frame {
        id: id(&mut link, SLOT),
        byte: SLOT_BYTE,
        at: 111_000,
    };
    now.set(120_000);
    let queues = [(); 2].map(|()| {
        let queue = Queue::of(&all);
        queue.slots.borrow_mut().push_back(slot);
        queue
    });
    let (_tx, mut rx) = can.split::<_, 63, 8>(queues);
    let got = all_of(&mut rx, |_| {});
    let expected: Vec<u8> = std::iter::once(SLOT_BYTE).chain(0..60).collect();
    assert_eq!(got, expected);
    assert!(can.health().iter().all(|bus| bus.rx.late == 0));
}

/// A slot that only one bus brought hides the older ordinary frames behind it, while the other bus goes on.
#[test]
fn frames_behind_a_slot_are_not_late() {
    let mut other = CanTransmitter::new(CanNodeId::new(3).unwrap());
    let slot = Frame {
        id: id(&mut other, SLOT),
        byte: SLOT_BYTE,
        at: 1000 + 60 * EVERY,
    };
    let of = |link: &mut CanTransmitter<CanFraming>, first: u8, count: u8| -> Vec<Frame> {
        let frame = |n: u8| Frame {
            id: id(link, Priority::NORMAL),
            byte: first + n,
            at: 1000 + u64::from(n) * EVERY,
        };
        (0..count).map(frame).collect()
    };
    let behind = Queue::of(&of(&mut other, 100, 10));
    let slots = behind.slots.clone();
    let can = can::<2>();
    let queues = [Queue::of(&of(&mut link(), 0, 60)), behind];
    let (_tx, mut rx) = can.split::<_, 63, 8>(queues);
    let mut got = all_of(&mut rx, |byte| {
        if byte == 105 {
            slots.borrow_mut().push_back(slot);
        }
    });
    got.sort_unstable();
    let expected: Vec<u8> = (0..60).chain(100..110).chain([SLOT_BYTE]).collect();
    assert_eq!(got, expected);
    assert!(can.health().iter().all(|bus| bus.rx.late == 0));
}

/// The first bus misses all stops and slots. Its ordinary frames have no gap.
#[test]
fn a_stop_that_one_bus_brings_is_the_next_frame() {
    for priority in [Priority::HIGHEST, SLOT] {
        for is_swapped in [false, true] {
            let mut link = link();
            let all: Vec<Frame> = (0..60)
                .map(|byte| Frame {
                    id: id(&mut link, Priority::NORMAL),
                    byte,
                    at: 1000 + u64::from(byte) * EVERY,
                })
                .collect();
            let urgent = Frame {
                id: id(&mut link, priority),
                byte: SLOT_BYTE,
                at: 1000 + 60 * EVERY,
            };
            let other = Queue::of(&[]);
            let slots = other.slots.clone();
            let mut queues = [Queue::of(&all), other];
            if is_swapped {
                queues.reverse();
            }
            let can = can::<2>();
            let (_tx, mut rx) = can.split::<_, 63, 8>(queues);
            let got = all_of(&mut rx, |byte| {
                if byte == 10 {
                    slots.borrow_mut().push_back(urgent);
                }
            });
            let expected: Vec<u8> = (0..=10).chain([SLOT_BYTE]).chain(11..60).collect();
            assert_eq!(got, expected, "{priority:?} {is_swapped}");
        }
    }
}

/// A bus that is far ahead with its slots waits too, and hands them out in their order.
#[test]
fn slots_of_a_bus_ahead_keep_their_order() {
    let mut link = link();
    let all: Vec<Frame> = (0..20)
        .map(|byte| Frame {
            id: id(&mut link, SLOT),
            byte,
            at: 1000 + u64::from(byte) * 1000,
        })
        .collect();
    let queues = [&all[10..], &all[..]].map(|frames| {
        let queue = Queue::of(&[]);
        queue.slots.borrow_mut().extend(frames);
        queue
    });
    let can = can::<2>();
    let (_tx, mut rx) = can.split::<_, 63, 8>(queues);
    assert_eq!(all_of(&mut rx, |_| {}), (0..20).collect::<Vec<_>>());
    assert!(can.health().iter().all(|bus| bus.rx.late == 0));
}
