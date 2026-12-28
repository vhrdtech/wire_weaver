//! The waits of a node's frames (TR-50) against a controller made up here: a TX FIFO of three frames, a TX event FIFO
//! of three events and a 16-bit timestamp, as an STM32G0 has.

extern crate std;
use std::collections::VecDeque;
use std::vec::Vec;

use wire_weaver::Priority;
use wire_weaver::prelude::{RefVec, UNib32};
use ww_client_server::ww_si::{Count, Micros};
use ww_framer::can::CanHeadBits;
use ww_link::CanId;

use crate::Instant;
use crate::can::waits::{BUCKETS, Histogram, LevelWaits, Longest, ReportRoom, TxWaits};
use crate::can::{TxStamp, instant_of};

const FIFO: usize = 3;

fn at(us: u64) -> Instant {
    Instant::from_micros(us)
}

fn id_of(priority: Priority, count: u8) -> u32 {
    let id = CanId {
        priority,
        head: CanHeadBits::default(),
        packed: false,
        destination: 1,
        source: 2,
        count,
    };
    id.to_raw()
}

fn id(count: u8) -> u32 {
    id_of(Priority::NORMAL, count)
}

/// The controller, and the driver around it.
struct Fake {
    now: u64,
    /// The markers of the waiting frames, the oldest first.
    fifo: VecDeque<u8>,
    /// Markers and 16-bit stamps.
    events: VecDeque<(u8, u16)>,
    waits: TxWaits<8>,
    stamps: Vec<TxStamp>,
}

impl Fake {
    fn new() -> Self {
        Fake {
            now: 1_000_000,
            fifo: VecDeque::new(),
            events: VecDeque::new(),
            waits: TxWaits::new(),
            stamps: Vec::new(),
        }
    }

    fn pass(&mut self, us: u64) {
        self.now += us;
    }

    /// The interrupt.
    fn read_events(&mut self) {
        while let Some((marker, stamp)) = self.events.pop_front() {
            let started = instant_of(at(self.now), self.now as u16, stamp);
            self.stamps.extend(self.waits.started(marker, started));
        }
    }

    /// Queues a frame whose `send` was called `before` µs ago.
    fn send(&mut self, id: u32, mark: Option<u8>, before: u64) -> bool {
        self.read_events();
        let marker = self
            .waits
            .queued(id, mark, at(self.now - before), at(self.now));
        if self.fifo.len() == FIFO {
            self.waits.refused();
            return false;
        }
        assert!(!self.fifo.contains(&marker), "a marker names one frame");
        self.fifo.push_back(marker);
        true
    }

    /// The oldest frame starts now and is acknowledged. A full event FIFO loses its event.
    fn transmit(&mut self) {
        let marker = self.fifo.pop_front().expect("a frame waits");
        if self.events.len() < FIFO {
            self.events.push_back((marker, self.now as u16));
        }
    }

    fn cancel(&mut self) {
        self.fifo.clear();
        self.waits.cancelled();
    }

    /// Somebody looks at the numbers.
    fn look(&mut self) -> LevelWaits {
        self.read_events();
        if self.fifo.is_empty() {
            self.waits.idle(at(self.now));
        }
        self.waits.of(Priority::NORMAL)
    }

    /// The numbers once the controller has been idle for long enough.
    fn settled(&mut self) -> LevelWaits {
        self.look();
        self.pass(1000);
        self.look()
    }
}

/// Started, never sent, events lost.
fn counts(waits: LevelWaits) -> (u32, u32, u32) {
    (
        waits.started.get(),
        waits.never_sent.get(),
        waits.events_lost.get(),
    )
}

#[test]
fn the_buckets_start_at_powers_of_two() {
    let starts: [u32; BUCKETS] = core::array::from_fn(Histogram::start_of);
    assert_eq!(starts[..4], [0, 32, 64, 128]);
    assert_eq!(starts[BUCKETS - 1], 131_072);
    for (bucket, &start) in starts.iter().enumerate() {
        let next = starts.get(bucket + 1).copied().unwrap_or(u32::MAX);
        for wait in [start, next - 1] {
            let mut waits = TxWaits::<8>::new();
            let marker = waits.queued(id(0), None, at(0), at(0));
            waits.started(marker, at(u64::from(wait)));
            let filled = waits.of(Priority::NORMAL).in_controller.0;
            let expected: [u32; BUCKETS] = core::array::from_fn(|b| u32::from(b == bucket));
            assert_eq!(filled, expected, "{wait} us");
        }
    }
}

#[test]
fn a_wait_is_split_at_the_request_to_the_controller() {
    let mut fake = Fake::new();
    assert!(fake.send(id(0), None, 40));
    fake.pass(300);
    fake.transmit();
    fake.pass(100);
    let waits = fake.look();
    assert_eq!(counts(waits), (1, 0, 0));
    assert_eq!(waits.before.0[1], 1, "40 us");
    assert_eq!(waits.in_controller.0[4], 1, "300 us");
    let longest = Longest {
        id: id(0),
        before: Micros::new(40),
        in_controller: Micros::new(300),
    };
    assert_eq!(waits.longest, Some(longest));
}

#[test]
fn each_priority_has_its_own_numbers() {
    let mut fake = Fake::new();
    for (priority, wait) in [(Priority::HIGHEST, 10), (Priority::LOWEST, 2000)] {
        assert!(fake.send(id_of(priority, 0), None, 0));
        fake.pass(wait);
        fake.transmit();
        fake.read_events();
    }
    let longest = |priority| {
        fake.waits
            .of(priority)
            .longest
            .map(|l| l.in_controller.get())
    };
    assert_eq!(longest(Priority::HIGHEST), Some(10));
    assert_eq!(longest(Priority::LOWEST), Some(2000));
    assert_eq!(longest(Priority::NORMAL), None);
}

/// The interrupt is late: four frames went out and the event FIFO holds three events.
#[test]
fn a_lost_event_does_not_move_the_others() {
    let mut fake = Fake::new();
    for count in 0..3 {
        assert!(fake.send(id(count), None, 0));
    }
    // The fake reads the events as it queues, so the fourth marker is taken before the first frame goes out.
    let fourth = fake
        .waits
        .queued(id(3), Some(7), at(fake.now), at(fake.now));
    fake.fifo.push_back(fourth);
    for _ in 0..4 {
        fake.pass(100);
        fake.transmit();
    }
    let waits = fake.look();
    assert_eq!(
        counts(waits),
        (3, 0, 0),
        "nothing says yet that one is lost"
    );
    assert_eq!(
        waits.longest.map(|l| (l.id, l.in_controller.get())),
        Some((id(2), 300))
    );

    // the next frame's event does
    assert!(fake.send(id(4), None, 0));
    fake.pass(50);
    fake.transmit();
    let waits = fake.look();
    assert_eq!(counts(waits), (4, 0, 1));
    assert_eq!(
        waits.in_controller.0[1], 1,
        "50 us, not those of the lost one"
    );
    assert_eq!(fake.waits.take_marks_lost().get(), 1);
    assert_eq!(fake.waits.take_marks_lost().get(), 0);
    assert!(fake.stamps.is_empty());
}

#[test]
fn a_lost_event_in_the_middle_counts_at_the_next_one() {
    let mut fake = Fake::new();
    for count in 0..3 {
        assert!(fake.send(id(count), Some(count), 0));
    }
    for _ in 0..3 {
        fake.pass(100);
        fake.transmit();
    }
    assert!(fake.events.remove(1).is_some());
    assert_eq!(counts(fake.look()), (2, 0, 1));
    let stamps: Vec<_> = fake.stamps.iter().map(|s| (s.mark, s.started)).collect();
    let start = fake.now - 300;
    assert_eq!(stamps, [(0, at(start + 100)), (2, at(start + 300))]);
}

/// The event of the last frame is lost, and no later one tells of it.
#[test]
fn the_last_lost_event_counts_once_the_controller_was_idle() {
    let mut fake = Fake::new();
    assert!(fake.send(id(0), None, 0));
    fake.transmit();
    let late = fake.events.pop_front();
    assert_eq!(counts(fake.look()), (0, 0, 0), "it may still come");
    fake.pass(999);
    assert_eq!(counts(fake.look()), (0, 0, 0));
    fake.pass(1);
    assert_eq!(counts(fake.look()), (0, 0, 1));
    fake.events.extend(late);
    assert_eq!(counts(fake.look()), (0, 0, 1), "too late, it has no frame");
}

#[test]
fn markers_wrap_after_256_frames() {
    let mut fake = Fake::new();
    for round in 0..1000_u32 {
        let count = (round % 64) as u8;
        assert!(fake.send(id(count), Some(count), 0));
        assert!(fake.send(id(count), None, 0));
        fake.pass(20);
        fake.transmit();
        fake.pass(20);
        fake.transmit();
        fake.read_events();
        let stamp = fake.stamps.pop().expect("the marked one");
        assert_eq!((stamp.mark, stamp.started), (count, at(fake.now - 20)));
        assert!(fake.stamps.is_empty());
    }
    let waits = fake.look();
    assert_eq!(counts(waits), (2000, 0, 0));
    assert_eq!(
        (waits.in_controller.0[0], waits.in_controller.0[1]),
        (1000, 1000)
    );
}

/// No event comes for longer than the markers take to wrap.
#[test]
fn lost_events_alone_never_mix_up_markers() {
    let mut fake = Fake::new();
    for count in 0..300_u32 {
        assert!(fake.send(id((count % 64) as u8), None, 0));
        fake.transmit();
        fake.events.clear();
    }
    assert!(fake.send(id(0), None, 0));
    fake.pass(70);
    fake.transmit();
    let waits = fake.look();
    assert_eq!(counts(waits), (1, 0, 300));
    assert_eq!(waits.longest.map(|l| l.in_controller.get()), Some(70));
}

#[test]
fn a_refused_frame_leaves_nothing_behind() {
    let mut fake = Fake::new();
    for count in 0..3 {
        assert!(fake.send(id(count), None, 0));
    }
    for _ in 0..500 {
        assert!(!fake.send(id(3), None, 0), "no room");
    }
    fake.waits.given_up(id(3));
    for _ in 0..3 {
        fake.transmit();
    }
    assert_eq!(counts(fake.settled()), (3, 1, 0));
}

#[test]
fn frames_taken_back_count_once_they_went_out() {
    let mut fake = Fake::new();
    for count in 0..3 {
        assert!(fake.send(id(count), Some(count), 0));
    }
    // the first one is on the wire and gets through
    fake.transmit();
    fake.fifo.clear();
    fake.waits.taken_back();
    for count in 1..3 {
        assert!(fake.send(id(count), Some(count), 0));
        fake.transmit();
    }
    assert_eq!(counts(fake.settled()), (3, 0, 0));
    let marks: Vec<_> = fake.stamps.iter().map(|stamp| stamp.mark).collect();
    assert_eq!(marks, [0, 1, 2]);
    assert_eq!(fake.waits.take_marks_lost().get(), 0, "all came back");
}

#[test]
fn a_reset_after_a_cancellation_changes_no_reason() {
    let mut fake = Fake::new();
    assert!(fake.send(id(0), None, 0));
    fake.waits.taken_back();
    fake.waits.dropped();
    assert_eq!(counts(fake.settled()), (0, 0, 0), "it goes back");
    fake.fifo.clear();
    assert!(fake.send(id(1), None, 0));
    fake.waits.cancelled();
    fake.waits.taken_back();
    fake.fifo.clear();
    assert_eq!(counts(fake.settled()), (0, 1, 0), "it was given up");
}

#[test]
fn cancelled_frames_count_as_never_sent() {
    let mut fake = Fake::new();
    for count in 0..3 {
        assert!(fake.send(id(count), Some(count), 0));
    }
    fake.cancel();
    assert_eq!(counts(fake.look()), (0, 0, 0), "one may be on the wire");
    assert!(fake.send(id(3), None, 0));
    fake.transmit();
    assert_eq!(counts(fake.look()), (1, 3, 0));
    assert_eq!(
        fake.waits.take_marks_lost().get(),
        0,
        "they had no event to lose"
    );

    assert!(fake.send(id(4), None, 0));
    fake.cancel();
    assert_eq!(counts(fake.settled()), (1, 4, 0), "without a later frame");
}

/// The frame on the wire is cancelled and acknowledged all the same.
#[test]
fn a_cancelled_frame_that_got_through_counts_as_sent() {
    let mut fake = Fake::new();
    for count in 0..3 {
        assert!(fake.send(id(count), Some(count), 0));
    }
    let on_the_wire = fake.fifo.pop_front().expect("three wait");
    let stamp = fake.now as u16;
    fake.cancel();
    fake.pass(130);
    fake.events.push_back((on_the_wire, stamp));
    assert_eq!(counts(fake.settled()), (1, 2, 0));
    assert_eq!(fake.stamps.len(), 1, "its stamp is true");
}

/// On a single bus the frames stay in the controller over a bus-off and go out after it.
#[test]
fn a_wait_over_a_bus_off_is_longer_than_the_timestamp_counts() {
    let mut fake = Fake::new();
    assert!(fake.send(id(0), None, 0));
    // the 16-bit timestamp wraps three times
    fake.pass(200_000);
    fake.transmit();
    fake.pass(100);
    let waits = fake.look();
    assert_eq!(waits.longest.map(|l| l.in_controller.get()), Some(200_000));
    assert_eq!(waits.in_controller.0[BUCKETS - 1], 1);
}

#[test]
fn a_reset_controller_dropped_its_frames() {
    let mut fake = Fake::new();
    for count in 0..3 {
        assert!(fake.send(id(count), None, 0));
    }
    fake.transmit();
    fake.read_events();
    fake.fifo.clear();
    fake.waits.dropped();
    assert_eq!(counts(fake.look()), (1, 2, 0));
}

#[test]
fn a_reset_of_the_numbers_keeps_the_waiting_frames() {
    let mut fake = Fake::new();
    assert!(fake.send(id(0), None, 0));
    fake.transmit();
    fake.read_events();
    assert!(fake.send(id(1), None, 0));
    fake.waits.reset();
    assert_eq!(fake.waits.of(Priority::NORMAL), LevelWaits::NONE);
    fake.pass(500);
    fake.transmit();
    let waits = fake.look();
    assert_eq!(counts(waits), (1, 0, 0));
    assert_eq!(
        waits.longest.map(|l| (l.id, l.in_controller.get())),
        Some((id(1), 500))
    );
}

#[test]
fn an_event_of_no_frame_is_ignored() {
    let mut fake = Fake::new();
    fake.events.push_back((200, 0));
    assert_eq!(counts(fake.look()), (0, 0, 0));
    assert!(fake.stamps.is_empty());
}

#[test]
fn the_report_names_only_buckets_with_frames() {
    let mut fake = Fake::new();
    for wait in [10, 40, 50] {
        assert!(fake.send(id(5), None, 0));
        fake.pass(wait);
        fake.transmit();
        fake.read_events();
    }
    let mut room = ReportRoom::new();
    let waits = fake.look();
    let report = waits.report(&mut room);
    assert_eq!(report.started, Count::new(UNib32(3)));
    let longest = report.longest.expect("three went out");
    assert_eq!(longest.id.0, id(5).to_be_bytes());
    assert_eq!(longest.in_controller, Micros::new(UNib32(50)));
    let buckets = |list: &RefVec<'_, ww_chorus_api::WaitBucket>| -> Vec<(u32, u32)> {
        let buckets = list.iter().map(|b| b.expect("a slice"));
        buckets
            .map(|b| (b.from.get().0, b.frames.get().0))
            .collect()
    };
    assert_eq!(buckets(&report.in_controller), [(0, 1), (32, 2)]);
    assert_eq!(buckets(&report.before), [(0, 3)]);
}
