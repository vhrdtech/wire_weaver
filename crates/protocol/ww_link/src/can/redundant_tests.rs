use super::*;
use crate::can::{ALL, CanHeadBits};
use wire_weaver::Priority;

const A: usize = 0;
const B: usize = 1;
const C: usize = 2;

const M1: NonZeroU32 = NonZeroU32::new(1_000_000).unwrap();
const WINDOW: CopyWindow = CopyWindow::classic(M1);
const FIRST: Arrival = Arrival::First { gap: false };
const AFTER_GAP: Arrival = Arrival::First { gap: true };

fn us(at: u64) -> Instant {
    Instant::from_micros(at)
}

fn came(at: u64) -> CameAt {
    CameAt::exact(us(at))
}

fn id_of(source: u8, priority: Priority, count: u8) -> u32 {
    CanId {
        priority,
        head: CanHeadBits::default(),
        packed: false,
        destination: ALL,
        source,
        count: count % 64,
    }
    .to_raw()
}

/// Takes a frame of node 5 with one data byte.
fn take<const BUSES: usize, const N: usize>(
    copies: &mut CopyMatcher<BUSES, N>,
    bus: usize,
    count: u8,
    byte: u8,
    at: u64,
) -> Arrival {
    let frame = CopyFrame {
        bus,
        id: id_of(5, Priority::NORMAL, count),
        extended: true,
        data: &[byte],
    };
    assert_eq!(copies.look(&frame, came(at)), {
        let mut taken = CopyMatcher { ..*copies };
        taken.take(&frame, came(at))
    });
    copies.take(&frame, came(at))
}

#[test]
fn the_window_is_31_of_the_shortest_frames() {
    assert_eq!(WINDOW.sender(), Duration::from_micros(2077));
    assert_eq!(WINDOW.receiver(), Duration::from_micros(4154));
    let k125 = CopyWindow::classic(NonZeroU32::new(125_000).unwrap());
    assert_eq!(k125.sender(), Duration::from_micros(16_616));
    let fd = CopyWindow::fd(M1, NonZeroU32::new(8_000_000).unwrap());
    assert_eq!(fd.sender(), Duration::from_micros(1643));
}

#[test]
fn the_first_copy_passes_and_the_second_does_not() {
    let mut copies = CopyMatcher::<2, 32>::new(WINDOW);
    assert_eq!(take(&mut copies, A, 7, 1, 100), AFTER_GAP, "nothing before");
    assert_eq!(take(&mut copies, B, 7, 1, 130), Arrival::Copy);
    // the same setpoint again
    assert_eq!(take(&mut copies, B, 8, 1, 230), FIRST);
    assert_eq!(take(&mut copies, A, 8, 1, 231), Arrival::Copy);
    // double reception, on the bus that was first and on the other
    assert_eq!(take(&mut copies, A, 8, 1, 330), Arrival::Repeat);
    assert_eq!(take(&mut copies, B, 8, 1, 331), Arrival::Repeat);
    let [a, b] = copies.health();
    assert_eq!((a.missing, a.differing, a.late, a.works), (0, 0, 0, true));
    assert_eq!((b.missing, b.differing, b.late, b.works), (0, 0, 0, true));
}

#[test]
fn a_copy_counts_as_one_up_to_the_end_of_the_window() {
    for (after, arrival) in [
        (4153, Arrival::Copy),
        (4154, Arrival::Copy),
        (4155, AFTER_GAP),
    ] {
        let mut copies = CopyMatcher::<2, 32>::new(WINDOW);
        take(&mut copies, A, 7, 1, 1000);
        assert_eq!(take(&mut copies, B, 7, 1, 1000 + after), arrival, "{after}");
    }
}

/// A node sends stops, starts again and sends one, which has count 0 again. After two windows it is new, by either rule.
/// Before that it is lost when the last stop had the same count, and with a majority also when an earlier one did.
#[test]
fn the_first_stop_after_a_restart_is_new_after_the_window() {
    fn first_after<V: PassRule>(stops: u8, before: &[usize], after: u64) -> [Arrival; 3] {
        let mut copies = CopyMatcher::<3, 32, V>::with_rule(WINDOW);
        let mut take = |bus, count, at| {
            let frame = CopyFrame {
                bus,
                id: id_of(5, Priority::HIGHEST, count),
                extended: true,
                data: &[1],
            };
            copies.take(&frame, came(at))
        };
        for count in 0..stops {
            for bus in before {
                take(*bus, count, 1000 + 100 * u64::from(count));
            }
        }
        let last = 1000 + 100 * u64::from(stops - 1);
        [A, B, 2].map(|bus| take(bus, 0, last + after))
    }
    let is_lost = |taken: [Arrival; 3]| !taken.iter().any(|a| matches!(a, Arrival::First { .. }));
    let all = &[A, B, 2][..];
    for stops in [1, 2, 3, 40, 65] {
        // also when a bus missed those before
        for before in [all, &[B, 2]] {
            let first = first_after::<FirstCopy>(stops, before, 4155);
            assert_eq!(first, [AFTER_GAP, Arrival::Copy, Arrival::Copy], "{stops}");
            let voted = first_after::<Majority<GoOn>>(stops, before, 4155);
            assert_eq!(voted, [Arrival::Waits, AFTER_GAP, Arrival::Copy], "{stops}");
        }
        for after in [50, 2000] {
            let has_same_count = stops % 64 == 1;
            let first = first_after::<FirstCopy>(stops, all, after);
            assert_eq!(
                is_lost(first),
                has_same_count,
                "{stops}, {after}: {first:?}"
            );
            let voted = first_after::<Majority<GoOn>>(stops, all, after);
            let is_known = has_same_count || stops < 4;
            assert_eq!(is_lost(voted), is_known, "{stops}, {after}: {voted:?}");
        }
    }
}

#[test]
fn a_long_silence_forgets_everything() {
    let mut copies = CopyMatcher::<2, 32>::new(WINDOW);
    take(&mut copies, A, 7, 1, 1000);
    // the 32-bit times are equal again
    assert_eq!(take(&mut copies, B, 7, 1, 1000 + (1 << 32)), AFTER_GAP);
}

#[test]
fn counts_wrap_on_both_buses() {
    let mut copies = CopyMatcher::<2, 32>::new(WINDOW);
    for n in 0..500u64 {
        let (count, at) = ((n % 64) as u8, n * 80);
        let first = if n == 0 { AFTER_GAP } else { FIRST };
        assert_eq!(take(&mut copies, A, count, n as u8, at), first);
        // 10 frames behind
        if let Some(n) = n.checked_sub(10) {
            assert_eq!(
                take(&mut copies, B, (n % 64) as u8, n as u8, at + 1),
                Arrival::Copy
            );
        }
    }
    assert!(copies.health().iter().all(|bus| bus.missing == 0));
}

#[test]
fn a_frame_passed_by_a_later_one_is_late() {
    let mut copies = CopyMatcher::<2, 32>::new(WINDOW);
    take(&mut copies, A, 63, 1, 100);
    take(&mut copies, B, 63, 1, 100);
    // bus B alone missed 0
    assert_eq!(take(&mut copies, B, 1, 1, 200), AFTER_GAP);
    assert_eq!(take(&mut copies, A, 0, 1, 210), Arrival::Late);
    assert_eq!(take(&mut copies, A, 1, 1, 300), Arrival::Copy);
    assert_eq!(copies.health()[A].late, 1);
    assert_eq!(copies.health()[B].late, 0);
}

/// 40 frames to other nodes between two for this one: the second is no late one.
#[test]
fn a_jump_of_the_count_on_one_bus_is_no_step_back() {
    let mut copies = CopyMatcher::<2, 32>::new(WINDOW);
    take(&mut copies, A, 10, 1, 0);
    take(&mut copies, B, 10, 1, 1);
    // a stalled reader sees them together
    assert_eq!(take(&mut copies, A, 51, 1, 2), AFTER_GAP);
    assert_eq!(take(&mut copies, B, 51, 1, 3), Arrival::Copy);
    // the counts start anew
    assert_eq!(take(&mut copies, B, 12, 2, 4), AFTER_GAP);
    assert_eq!(take(&mut copies, A, 12, 2, 5), Arrival::Copy);
    assert!(copies.health().iter().all(|bus| bus.late == 0));
}

/// 64 frames later the count is the same, and a stalled reader sees both at one time.
#[test]
fn a_new_frame_with_the_same_count_is_no_copy() {
    let mut copies = CopyMatcher::<2, 63>::new(WINDOW);
    for n in 0..200u8 {
        let arrival = take(&mut copies, A, n % 64, n, 5000);
        assert!(matches!(arrival, Arrival::First { .. }), "{n}: {arrival:?}");
        if n % 2 == 0 {
            assert_eq!(take(&mut copies, B, n % 64, n, 5000), Arrival::Copy);
        }
    }
}

#[test]
fn a_silent_bus_and_other_bytes_are_counted() {
    let mut copies = CopyMatcher::<2, 32>::new(WINDOW);
    take(&mut copies, A, 0, 1, 0);
    assert!(!copies.health()[B].works, "never heard");
    take(&mut copies, B, 0, 1, 20);
    assert!(copies.health()[B].works);
    take(&mut copies, B, 1, 1, 100);
    take(&mut copies, A, 1, 2, 110);
    // with two copies nobody knows which one is right
    assert_eq!(copies.health().map(|bus| bus.differing), [1, 1]);
    // bus B is silent from here on
    for n in 2..5 {
        take(&mut copies, A, n, 1, u64::from(n) * 100);
    }
    assert!(copies.health()[B].works, "not known yet");
    copies.expire(us(6000));
    let [a, b] = copies.health();
    assert_eq!(
        (b.works, b.last_frame, b.missing),
        (false, Some(us(100)), 3)
    );
    assert_eq!((a.works, a.missing), (true, 0));
}

#[test]
fn a_node_on_one_bus_misses_no_copies() {
    let mut copies = CopyMatcher::<2, 32>::new(WINDOW);
    for n in 0..200u64 {
        take(&mut copies, A, (n % 64) as u8, 0, n * 100);
    }
    assert_eq!(copies.health()[B].missing, 0);
}

#[test]
fn nodes_and_priorities_have_counts_of_their_own() {
    let mut copies = CopyMatcher::<2, 32>::new(WINDOW);
    let mut take = |bus, source, priority, extended| {
        let id = id_of(source, priority, 3);
        let frame = CopyFrame {
            bus,
            id,
            extended,
            data: &[],
        };
        copies.take(&frame, came(10))
    };
    assert_eq!(take(A, 5, Priority::NORMAL, true), AFTER_GAP);
    assert_eq!(take(A, 6, Priority::NORMAL, true), AFTER_GAP);
    assert_eq!(take(B, 5, Priority::URGENT, true), AFTER_GAP);
    assert_eq!(take(B, 6, Priority::NORMAL, true), Arrival::Copy);
    // another protocol's frames say nothing about copies
    assert_eq!(take(B, 6, Priority::NORMAL, false), FIRST);
    assert_eq!(take(A, 6, Priority::NORMAL, false), FIRST);
}

/// A queue on each bus, by hand.
struct Queues<const BUSES: usize> {
    sender: CopySender<BUSES>,
    states: [CanQueueState; BUSES],
    now: u64,
}

impl<const BUSES: usize> Queues<BUSES> {
    fn new() -> Self {
        let state = CanQueueState {
            waiting: 0,
            on_bus: true,
            is_error_passive: None,
            times_off: 0,
            unsent_at_off: None,
        };
        Queues {
            sender: CopySender::new(WINDOW),
            states: [state; BUSES],
            now: 1000,
        }
    }

    /// Looks after `later`, and drops what has to be cancelled. Whether that is all, for each bus.
    fn look(&mut self, later: u64) -> [bool; BUSES] {
        self.now += later;
        let cancel = self.sender.look(us(self.now), self.states);
        for (state, cancel) in self.states.iter_mut().zip(cancel) {
            match cancel {
                Cancel::Nothing => {}
                Cancel::AllBut(newest) => {
                    assert!((1..=state.waiting).contains(&newest), "{newest} stay");
                    state.waiting = newest;
                }
                Cancel::All => state.waiting = 0,
            }
        }
        cancel.map(|cancel| cancel == Cancel::All)
    }

    /// Sends a frame, and says what became of it on each bus.
    fn send(&mut self) -> [Offer; BUSES] {
        self.look(0);
        self.sender.begin(us(self.now));
        let mut offers = [Offer::Wait; BUSES];
        // twice: a bus is skipped only once another one took the frame
        for bus in (0..BUSES).chain(0..BUSES) {
            if offers[bus] != Offer::Wait {
                continue;
            }
            let is_taken = offers.contains(&Offer::Queue);
            offers[bus] = (self.sender).offer(bus, us(self.now), self.states, is_taken);
            match offers[bus] {
                Offer::Queue => {
                    self.sender.queued(bus);
                    self.states[bus].waiting += 1;
                }
                Offer::Skip => self.sender.skipped(bus),
                Offer::Wait => {}
            }
        }
        offers
    }
}

#[test]
fn frames_that_are_given_up_show_nothing_of_a_bus() {
    let mut queues = Queues::<2>::new();
    assert_eq!(queues.send(), [Offer::Queue; 2]);
    queues.states[0].waiting = 0;
    assert_eq!(queues.look(100), [false; 2]);
    // the driver still counts it, as it wasn't sent
    queues.sender.given_up(1);
    assert_eq!(queues.look(5_000), [false; 2]);
    assert!(queues.sender.health()[1].works);
    // the next frame shows that the bus is stuck
    assert_eq!(queues.send(), [Offer::Queue; 2]);
    queues.states[0].waiting = 0;
    assert_eq!(queues.look(100), [false; 2]);
    assert_eq!(queues.look(5_000), [false, true]);
    // a frame for trial that is given up is none
    assert_eq!(queues.send(), [Offer::Queue; 2]);
    queues.sender.given_up(1);
    queues.states = queues.states.map(|s| CanQueueState { waiting: 0, ..s });
    assert_eq!(queues.look(100), [false; 2]);
    assert!(!queues.sender.health()[1].works);
    assert_eq!(queues.send(), [Offer::Queue; 2]);
    assert!(!queues.sender.health()[1].works, "another trial");
}

/// One look may come between two steps of another one, which goes by an earlier time then.
#[test]
fn a_look_within_another_one_changes_nothing() {
    let mut queues = Queues::<2>::new();
    assert_eq!(queues.send(), [Offer::Queue; 2]);
    queues.states[0].waiting = 0;
    let [first, second] = queues.states;
    let start = us(queues.now);
    queues.sender.follow(0, start, first);
    assert_eq!(queues.look(100), [false; 2]);
    queues.sender.follow(1, start, second);
    let cancel = queues.sender.take_stuck(1, start);
    assert_eq!(cancel, Cancel::Nothing, "in its window");
    assert_eq!(queues.look(1900), [false; 2]);
    assert_eq!(queues.look(100), [false, true]);
}

#[test]
fn a_stuck_bus_loses_its_frames_a_window_after_the_other_sent_them() {
    let mut queues = Queues::<2>::new();
    assert_eq!(queues.send(), [Offer::Queue; 2]);
    queues.states[0].waiting = 0;
    assert_eq!(queues.look(100), [false; 2]);
    assert_eq!(queues.look(1976), [false; 2]);
    assert_eq!(queues.look(1), [false, true]);
    // one frame for trial, no second one before it went out
    assert_eq!(queues.send(), [Offer::Queue; 2]);
    queues.states[0].waiting = 0;
    assert_eq!(queues.send(), [Offer::Queue, Offer::Skip]);
    queues.states = queues.states.map(|s| CanQueueState { waiting: 0, ..s });
    assert_eq!(queues.send(), [Offer::Queue; 2]);
    let [a, b] = queues.sender.health();
    assert!(a.works && b.works);
    assert_eq!((b.cancelled, b.skipped), (1, 1));
}

#[test]
fn two_stuck_buses_keep_their_frames() {
    let mut queues = Queues::<2>::new();
    queues.send();
    for _ in 0..100 {
        assert_eq!(queues.look(500), [false; 2]);
    }
}

/// Bus A holds a frame that bus B missed and sends nothing for `later`: whether B gets the next one.
fn joins(is_error_passive: Option<bool>, later: u64) -> bool {
    let mut queues = Queues::<2>::new();
    queues.states[B].on_bus = false;
    queues.states[B].times_off = 1;
    assert_eq!(queues.send(), [Offer::Queue, Offer::Skip]);
    queues.states[B].on_bus = true;
    queues.states[A].is_error_passive = is_error_passive;
    for _ in 0..later / 500 {
        queues.look(500);
    }
    queues.send()[B] == Offer::Queue
}

#[test]
fn frames_that_wait_for_higher_priorities_are_not_overtaken() {
    let window = u64::from(WINDOW.micros);
    // nobody acknowledges on bus A, or the driver can't tell
    for is_error_passive in [Some(true), None] {
        assert!(!joins(is_error_passive, 3 * window));
        assert!(joins(is_error_passive, 5 * window));
    }
    // others send there, for a while or for ever
    assert!(!joins(Some(false), 5 * window));
    assert!(!joins(Some(false), 30 * window));
    assert!(joins(Some(false), 35 * window));
}

/// The other bus always has frames waiting: the one that is back gets in all the same.
#[test]
fn a_bus_comes_back_beside_a_busy_one() {
    let mut queues = Queues::<2>::new();
    for _ in 0..3 {
        queues.send();
    }
    queues.states[1] = CanQueueState {
        waiting: 0,
        on_bus: false,
        is_error_passive: None,
        times_off: 1,
        unsent_at_off: Some(3),
    };
    assert_eq!(queues.send(), [Offer::Queue, Offer::Skip]);
    queues.states[1].on_bus = true;
    // bus A sends one frame for each new one, 3 always wait
    let mut waited = false;
    for _ in 0..1000 {
        queues.states[0].waiting = 3;
        queues.look(100);
        match queues.send()[1] {
            Offer::Skip => {}
            Offer::Wait => {
                waited = true;
                break;
            }
            Offer::Queue => panic!("it overtakes the frames that wait on bus A"),
        }
    }
    assert!(waited, "it is kept out for ever");
    // bus A sent all but this frame
    queues.states[0].waiting = 1;
    queues.look(100);
    let offer = queues.sender.offer(B, us(queues.now), queues.states, true);
    assert_eq!(offer, Offer::Queue);
}

/// The reader was away for 10 ms and doesn't know when the frames came.
#[test]
fn a_copy_that_waited_in_a_queue_is_one() {
    let mut copies = CopyMatcher::<2, 32>::new(WINDOW);
    let mut take = |bus, count, earliest, latest| {
        let id = id_of(5, Priority::NORMAL, count);
        let frame = CopyFrame {
            bus,
            id,
            extended: true,
            data: &[],
        };
        let [earliest, latest] = [us(earliest), us(latest)];
        copies.take(&frame, CameAt { earliest, latest })
    };
    assert_eq!(take(A, 0, 100, 100), AFTER_GAP);
    assert_eq!(take(A, 1, 200, 200), FIRST);
    assert_eq!(take(B, 0, 210, 10_000), Arrival::Copy);
    assert_eq!(take(B, 1, 210, 10_010), Arrival::Copy);
    assert_eq!(take(A, 2, 210, 10_020), FIRST);
    // bus B was behind, and the reader is back
    assert_eq!(take(B, 2, 10_100, 10_100), Arrival::Copy);
}

#[test]
fn three_buses_name_the_one_whose_copy_differs() {
    // the odd one comes first, in the middle and last
    for order in [[B, A, C], [A, B, C], [A, C, B]] {
        let mut copies = CopyMatcher::<3, 32>::new(WINDOW);
        for (n, bus) in order.into_iter().enumerate() {
            let arrival = take(&mut copies, bus, 0, u8::from(bus == B), n as u64);
            assert_eq!(arrival == AFTER_GAP, n == 0, "{arrival:?}");
        }
        let differing = copies.health().map(|bus| bus.differing);
        assert_eq!(differing, [0, 1, 0], "{order:?}");
    }
    // no two agree
    let mut copies = CopyMatcher::<3, 32>::new(WINDOW);
    for bus in [A, B, C] {
        take(&mut copies, bus, 0, bus as u8, 0);
    }
    assert_eq!(copies.health().map(|bus| bus.differing), [1, 1, 1]);
    // the third copy never came
    let mut copies = CopyMatcher::<3, 32>::new(WINDOW);
    take(&mut copies, A, 0, 0, 0);
    take(&mut copies, C, 0, 1, 0);
    copies.expire(us(9000));
    assert_eq!(copies.health().map(|bus| bus.differing), [1, 0, 1]);
}

/// A node on two of three buses misses nothing on the third.
#[test]
fn a_bus_misses_only_the_nodes_heard_on_it() {
    let mut copies = CopyMatcher::<3, 32>::new(WINDOW);
    for n in 0..200u64 {
        take(&mut copies, A, (n % 64) as u8, 0, n * 100);
        take(&mut copies, B, (n % 64) as u8, 0, n * 100 + 1);
    }
    assert_eq!(copies.health().map(|bus| bus.missing), [0; 3]);
}

/// The bus that brings it was silent before, so only the time tells.
#[test]
fn a_frame_behind_by_the_count_is_late_until_a_new_one_can_come() {
    for behind in [3, 5, 20, 31] {
        // 64 - behind of the shortest frames
        let end = u64::from(64 - behind) * 67;
        for (after, is_late) in [(end - 2, true), (end + 2, false)] {
            let mut copies = CopyMatcher::<2, 32>::new(WINDOW);
            take(&mut copies, A, 40, 1, 1000);
            let arrival = take(&mut copies, B, 40 - behind, 1, 1000 + after);
            assert_eq!(arrival == Arrival::Late, is_late, "{behind} {after}");
        }
    }
}

/// Bus B is out, and gets in again only when neither bus A nor bus C has a frame that it lacks.
#[test]
fn a_bus_that_is_back_overtakes_none_of_the_others() {
    let mut queues = Queues::<3>::new();
    assert_eq!(queues.send(), [Offer::Queue; 3]);
    queues.states[B] = CanQueueState {
        waiting: 0,
        on_bus: false,
        is_error_passive: None,
        times_off: 1,
        unsent_at_off: Some(1),
    };
    assert_eq!(queues.send(), [Offer::Queue, Offer::Skip, Offer::Queue]);
    queues.states[B].on_bus = true;
    queues.states[A].waiting = 0;
    queues.look(10);
    assert_eq!(queues.send(), [Offer::Queue, Offer::Skip, Offer::Queue]);
    queues.states[A].waiting = 0;
    queues.states[C].waiting = 0;
    queues.look(10);
    assert_eq!(queues.send(), [Offer::Queue; 3]);
}

/// A frame found no room on bus B in time and went out on bus A only. Those that wait on bus B are taken back all the
/// same.
#[test]
fn a_bus_that_missed_a_frame_keeps_no_stale_ones() {
    let mut queues = Queues::<2>::new();
    assert_eq!(queues.send(), [Offer::Queue; 2]);
    queues.sender.begin(us(queues.now));
    queues.sender.queued(A);
    queues.states[A].waiting = 2;
    // the next one: bus B is still full
    assert_eq!(queues.send(), [Offer::Queue, Offer::Skip]);
    queues.states[A].waiting = 0;
    assert_eq!(queues.look(10), [false; 2]);
    assert_eq!(queues.look(2077), [false, true]);
    assert_eq!(queues.send(), [Offer::Queue; 2]);
}

type Voting<V> = CopyMatcher<3, 32, Majority<V>>;

/// Takes a frame of node 5 with one data byte, with a [Majority].
fn vote<V>(copies: &mut Voting<V>, bus: usize, count: u8, byte: u8, at: u64) -> Arrival
where
    Majority<V>: PassRule,
{
    let frame = CopyFrame {
        bus,
        id: id_of(5, Priority::NORMAL, count),
        extended: true,
        data: &[byte],
    };
    copies.take(&frame, came(at))
}

/// A node that could not send left the frames of one bus unread. Then the sender began again with any count, and another
/// bus brought its new frames first.
#[test]
fn a_frame_that_waited_while_a_later_one_was_passed_on_is_late() {
    for later in [1_000_000, 1 << 31, (1 << 32) + 5] {
        for old in 0..64 {
            let mut copies = CopyMatcher::<2, 32>::new(WINDOW);
            assert_eq!(take(&mut copies, B, 5, 1, later), AFTER_GAP);
            let arrival = take(&mut copies, A, old, 2, 100);
            assert!(
                matches!(arrival, Arrival::Late | Arrival::Copy),
                "{old} of {later}: {arrival:?}"
            );
            assert_eq!(take(&mut copies, B, 6, 1, later + 100), FIRST, "{old}");
        }
    }
}

/// Without timestamps a frame came at any time since the queue was last empty, here 40 minutes: it may be new.
#[test]
fn a_frame_read_after_a_long_stall_is_new() {
    let mut copies = CopyMatcher::<2, 32>::new(WINDOW);
    assert_eq!(take(&mut copies, A, 5, 1, 1000), AFTER_GAP);
    let frame = CopyFrame {
        bus: A,
        id: id_of(5, Priority::NORMAL, 6),
        extended: true,
        data: &[1],
    };
    let at = CameAt {
        earliest: us(1100),
        latest: us(1000 + 40 * 60 * 1_000_000),
    };
    assert_eq!(copies.take(&frame, at), FIRST);
}

/// The other bus is behind: its frame 5 comes after frame 6 did on this one.
#[test]
fn a_frame_from_the_bus_ahead_is_new_though_it_came_first() {
    let mut copies = CopyMatcher::<2, 32>::new(WINDOW);
    assert_eq!(take(&mut copies, B, 5, 1, 10_000), AFTER_GAP);
    assert_eq!(take(&mut copies, A, 6, 1, 10_000 - 2077), FIRST);
}

#[test]
fn a_vote_leaves_out_a_frame_that_waited() {
    for old in 0..64 {
        let mut copies = Voting::<Stop>::with_rule(WINDOW);
        vote(&mut copies, B, 5, 1, 1_000_000);
        assert_eq!(vote(&mut copies, C, 5, 1, 1_000_010), AFTER_GAP);
        vote(&mut copies, A, old, 2, 100);
        assert!(
            !matches!(vote(&mut copies, C, old, 2, 110), Arrival::First { .. }),
            "{old}"
        );
    }
}

#[test]
fn two_equal_copies_outvote_the_third() {
    for wrong in [A, B, C] {
        let mut copies = Voting::<Stop>::with_rule(WINDOW);
        let [first, second] = [(wrong + 1) % 3, (wrong + 2) % 3];
        // the wrong copy comes first, second or last
        for (turn, order) in [
            [wrong, first, second],
            [first, wrong, second],
            [first, second, wrong],
        ]
        .into_iter()
        .enumerate()
        {
            let arrivals = order.map(|bus| {
                let byte = if bus == wrong { 9 } else { 1 };
                vote(&mut copies, bus, turn as u8, byte, 100 + turn as u64 * 200)
            });
            let pass = Arrival::First { gap: turn == 0 };
            let expected = match turn {
                2 => [Arrival::Waits, pass, Arrival::Copy],
                _ => [Arrival::Waits, Arrival::Waits, pass],
            };
            assert_eq!(arrivals, expected, "{wrong} {turn}");
        }
        let differing = copies.health().map(|bus| bus.differing);
        assert_eq!(differing[wrong], 3);
        assert_eq!(differing[first] + differing[second], 0);
    }
}

#[test]
fn with_two_buses_left_both_have_to_agree() {
    let mut copies = Voting::<GoOn>::with_rule(WINDOW);
    for count in 0..40 {
        let at = u64::from(count) * 1000;
        let is_wrong = count == 30;
        assert_eq!(vote(&mut copies, A, count, 1, at), Arrival::Waits);
        let arrival = vote(&mut copies, B, count, 1 + u8::from(is_wrong), at + 10);
        assert_eq!(arrival == Arrival::Waits, is_wrong, "{count}");
    }
}

#[test]
fn the_last_bus_goes_on_or_stops() {
    /// The first frame that B alone got through, and how many of 19.
    fn passed<V>() -> (Option<u8>, usize)
    where
        Majority<V>: PassRule,
    {
        let mut copies = Voting::<V>::with_rule(WINDOW);
        for bus in [A, B, C] {
            vote(&mut copies, bus, 0, 1, 0);
        }
        let (mut first, mut passed) = (None, 0);
        for count in 1..20 {
            let arrival = vote(&mut copies, B, count, 1, u64::from(count) * 1000);
            if matches!(arrival, Arrival::First { .. }) {
                first = first.or(Some(count));
                passed += 1;
            }
        }
        (first, passed)
    }
    assert_eq!(passed::<Stop>(), (None, 0));
    // the others are gone when the first frame they did not bring is two windows old
    assert_eq!(passed::<GoOn>(), (Some(6), 14));
}

#[test]
fn a_bus_that_is_back_votes_again_and_repeats_nothing() {
    let mut copies = Voting::<GoOn>::with_rule(WINDOW);
    for count in 0..10 {
        vote(&mut copies, A, count, 1, u64::from(count) * 1000);
    }
    // nothing came from the others so far: the first bus alone was believed
    assert_eq!(vote(&mut copies, A, 10, 1, 10_000), FIRST);
    assert_eq!(vote(&mut copies, B, 10, 1, 10_010), Arrival::Copy);
    assert_eq!(vote(&mut copies, C, 10, 1, 10_020), Arrival::Copy);
    assert_eq!(vote(&mut copies, A, 11, 1, 11_000), Arrival::Waits);
    assert_eq!(vote(&mut copies, B, 11, 1, 11_010), FIRST);
    assert_eq!(vote(&mut copies, C, 11, 1, 11_020), Arrival::Copy);
    assert_eq!(vote(&mut copies, A, 11, 1, 11_030), Arrival::Repeat);
}

#[test]
fn a_vote_after_a_later_frame_was_passed_on_is_late() {
    let mut copies = Voting::<Stop>::with_rule(WINDOW);
    for bus in [A, B, C] {
        vote(&mut copies, bus, 0, 1, 0);
    }
    // A brings wrong bytes, and C comes after the next frame
    assert_eq!(vote(&mut copies, A, 1, 9, 100), Arrival::Waits);
    assert_eq!(vote(&mut copies, B, 1, 1, 110), Arrival::Waits);
    assert_eq!(vote(&mut copies, A, 2, 1, 200), Arrival::Waits);
    assert_eq!(vote(&mut copies, B, 2, 1, 210), AFTER_GAP);
    assert_eq!(vote(&mut copies, C, 1, 1, 220), Arrival::Late);
    assert_eq!(vote(&mut copies, C, 2, 1, 230), Arrival::Copy);
    let health = copies.health();
    assert_eq!((health[C].late, health[A].differing), (1, 1));
    // a frame that began to come after a later one is not late while that one waits
    assert_eq!(vote(&mut copies, A, 4, 1, 300), Arrival::Waits);
    assert_eq!(vote(&mut copies, B, 3, 1, 310), Arrival::Waits);
    assert_eq!(vote(&mut copies, C, 3, 1, 320), FIRST);
    assert_eq!(vote(&mut copies, B, 4, 1, 330), FIRST);
    assert_eq!(vote(&mut copies, C, 4, 1, 340), Arrival::Copy);
}

/// Takes a frame of node 5 that came at `at`, exactly.
fn take_of<const BUSES: usize, V: PassRule>(
    copies: &mut CopyMatcher<BUSES, 63, V>,
    bus: usize,
    priority: Priority,
    n: u64,
    at: u64,
) -> Arrival {
    let frame = CopyFrame {
        bus,
        id: id_of(5, priority, (n % 64) as u8),
        extended: true,
        data: &n.to_le_bytes(),
    };
    copies.take(&frame, came(at))
}

/// The queue of the last bus is 64 frames behind, so its frames have the counts of those that the others bring.
#[test]
fn a_frame_64_behind_is_no_copy_of_the_one_with_its_count() {
    fn check<const BUSES: usize, V: PassRule>() {
        let mut copies = CopyMatcher::<BUSES, 63, V>::with_rule(WINDOW);
        let last = BUSES - 1;
        for n in 0..500 {
            for bus in 0..last {
                let arrival = take_of(&mut copies, bus, Priority::NORMAL, n, n * 100);
                assert_ne!(arrival, Arrival::Late, "{n}");
            }
            if let Some(old) = n.checked_sub(64) {
                let arrival = take_of(&mut copies, last, Priority::NORMAL, old, old * 100);
                assert_eq!(arrival, Arrival::Late, "{old}");
            }
        }
        let health = copies.health();
        assert!(health.iter().all(|bus| bus.differing == 0));
        assert_eq!(health[last].late, 500 - 64);
    }
    check::<2, FirstCopy>();
    check::<3, FirstCopy>();
    check::<3, Majority<GoOn>>();
    check::<3, Majority<Stop>>();
}

/// The sender changes the priority each 10 ms, longer than a frame is known.
#[test]
fn an_old_frame_of_a_silent_stream_does_not_pass() {
    let mut copies = CopyMatcher::<2, 63>::new(WINDOW);
    let of = |n: u64| match n / 100 % 2 {
        0 => Priority::NORMAL,
        _ => Priority::URGENT,
    };
    for n in 0..1000 {
        let arrival = take_of(&mut copies, A, of(n), n, n * 100);
        assert!(matches!(arrival, Arrival::First { .. }), "{n}: {arrival:?}");
        if let Some(old) = n.checked_sub(150) {
            let arrival = take_of(&mut copies, B, of(old), old, old * 100);
            assert_eq!(arrival, Arrival::Late, "{old}");
        }
    }
}

/// The reader gets ordinary frames 50 ms late and slots at once: the slots make no ordinary frame late, and no copy new.
#[test]
fn slots_that_pass_the_others_make_none_late() {
    let slot = Priority::saturating(6);
    let mut copies = CopyMatcher::<2, 63>::new(WINDOW);
    for n in 0..500 {
        let (at, now) = (n * 500, n * 500 + 50_000);
        for (bus, is_first) in [(A, true), (B, false)] {
            let arrival = take_of(&mut copies, bus, slot, n, now + bus as u64);
            let is_new = matches!(arrival, Arrival::First { .. });
            assert_eq!(is_new, is_first, "slot {n}: {arrival:?}");
        }
        // bus A misses some
        let is_missed = n % 7 == 3;
        if !is_missed {
            let arrival = take_of(&mut copies, A, Priority::NORMAL, n, at);
            assert!(matches!(arrival, Arrival::First { .. }), "{n}: {arrival:?}");
        }
        let arrival = take_of(&mut copies, B, Priority::NORMAL, n, at + 1);
        let is_new = matches!(arrival, Arrival::First { .. });
        assert_eq!(is_new, is_missed, "{n}: {arrival:?}");
    }
    assert!(copies.health().iter().all(|bus| bus.late == 0));
}

/// Bus A has no timestamps, and the reader is 50 ms behind.
#[test]
fn a_bus_without_timestamps_beside_one_with_them_loses_nothing() {
    let mut copies = CopyMatcher::<2, 63>::new(WINDOW);
    for n in 0..500u64 {
        let at = n * 500;
        let is_missed = n % 7 == 3;
        if !is_missed {
            let frame = CopyFrame {
                bus: A,
                id: id_of(5, Priority::NORMAL, (n % 64) as u8),
                extended: true,
                data: &n.to_le_bytes(),
            };
            let at = CameAt {
                earliest: us(0),
                latest: us(at + 50_000),
            };
            let arrival = copies.take(&frame, at);
            assert!(matches!(arrival, Arrival::First { .. }), "{n}: {arrival:?}");
        }
        let arrival = take_of(&mut copies, B, Priority::NORMAL, n, at);
        let is_new = matches!(arrival, Arrival::First { .. });
        assert_eq!(is_new, is_missed, "{n}: {arrival:?}");
    }
    assert!(copies.health().iter().all(|bus| bus.differing == 0));
}

/// Another bus still has the copy of a frame that this one would let go.
#[test]
fn a_frame_is_kept_while_its_copy_waits() {
    for (oldest, arrival) in [(60, Arrival::Copy), (5000, Arrival::Late)] {
        let mut copies = CopyMatcher::<2, 63>::new(WINDOW);
        take_of(&mut copies, A, Priority::NORMAL, 7, 50);
        let frame = CopyFrame {
            bus: A,
            id: id_of(5, Priority::URGENT, 0),
            extended: true,
            data: &[],
        };
        let at = came(5000);
        let found = copies.find_copy(&frame, at);
        copies.take_beside(&frame, at, found, us(oldest));
        assert_eq!(take_of(&mut copies, B, Priority::NORMAL, 7, 60), arrival);
    }
}

/// Bus A sends the first of two frames and leaves the bus with the second one unsent. Bus B, which lags, is the only one left
/// to send that.
#[test]
fn a_frame_that_a_lost_bus_did_not_send_stays_on_the_other() {
    let mut queues = Queues::<2>::new();
    assert_eq!(queues.send(), [Offer::Queue; 2]);
    assert_eq!(queues.send(), [Offer::Queue; 2]);
    queues.states[0].waiting = 1;
    assert_eq!(queues.look(100), [false; 2]);
    // its driver drops the second frame
    queues.states[0] = CanQueueState {
        waiting: 0,
        on_bus: false,
        is_error_passive: None,
        times_off: 1,
        unsent_at_off: Some(1),
    };
    for _ in 0..40 {
        assert_eq!(queues.look(100), [false; 2], "it takes back both frames");
    }
    assert_eq!(queues.states[1].waiting, 1, "only the frame that was sent");
    let health = queues.sender.health()[1];
    assert_eq!((health.cancelled, health.works), (1, false));
    // the bus goes on, with the later frames behind that one
    assert_eq!(queues.send()[1], Offer::Queue);
    assert!(!queues.sender.health()[1].works, "nothing went out");
    queues.states[1].waiting = 1;
    assert_eq!(queues.look(100), [false; 2]);
    assert!(queues.sender.health()[1].works);
}

/// Bus A sent the first of 4 frames and left. Then bus C sends `more` of them, or is out too.
#[test]
fn the_frames_are_taken_back_that_any_bus_sent() {
    for (more, is_c_out, all, waiting) in [
        // bus C still has the others, so it sends them
        (2, false, true, 0),
        (2, true, false, 2),
        (0, true, false, 3),
        (4, true, true, 0),
    ] {
        let mut queues = Queues::<3>::new();
        for _ in 0..4 {
            assert_eq!(queues.send(), [Offer::Queue; 3]);
        }
        let left = |unsent| CanQueueState {
            waiting: 0,
            on_bus: false,
            is_error_passive: None,
            times_off: 1,
            unsent_at_off: Some(unsent),
        };
        queues.states[A] = left(3);
        queues.states[C] = match is_c_out {
            true => left(4 - more),
            false => CanQueueState {
                waiting: 4 - more,
                ..queues.states[C]
            },
        };
        queues.look(100);
        let is_all = queues.look(2077)[B];
        let case = (more, is_c_out);
        assert_eq!(
            (is_all, queues.states[B].waiting),
            (all, waiting),
            "{case:?}"
        );
    }
}

/// Bus A is back for one frame, the trial, and sends it. Bus B has two later ones that bus A never got.
#[test]
fn the_frames_after_a_trial_stay_on_the_other_bus() {
    let mut queues = Queues::<2>::new();
    queues.states[A] = CanQueueState {
        waiting: 0,
        on_bus: false,
        is_error_passive: None,
        times_off: 1,
        unsent_at_off: Some(0),
    };
    assert_eq!(queues.send(), [Offer::Skip, Offer::Queue]);
    queues.states[A].on_bus = true;
    queues.states[B].waiting = 0;
    assert_eq!(queues.send(), [Offer::Queue; 2]);
    for _ in 0..2 {
        assert_eq!(queues.send(), [Offer::Skip, Offer::Queue]);
    }
    queues.states[A].waiting = 0;
    assert_eq!(queues.look(100), [false; 2]);
    assert_eq!(queues.look(2077), [false; 2]);
    assert_eq!(queues.states[B].waiting, 2);
}

/// Bus A sends a frame and leaves the bus before the next look. Its copy on bus B would come after receivers forgot it.
#[test]
fn a_frame_sent_right_before_a_bus_off_counts_as_sent() {
    // the count of the driver, how often the controller left the bus, and whether the copy is taken back
    let cases = [
        (Some(0), 1, true),
        (Some(1), 1, false),
        (None, 1, false),
        // the count is that of the second time
        (Some(0), 2, false),
    ];
    for (unsent_at_off, times_off, is_taken) in cases {
        for on_bus in [false, true] {
            let mut queues = Queues::<2>::new();
            assert_eq!(queues.send(), [Offer::Queue; 2]);
            queues.states[A] = CanQueueState {
                waiting: 0,
                on_bus,
                is_error_passive: None,
                times_off,
                unsent_at_off,
            };
            assert_eq!(queues.look(100), [false; 2], "within the window");
            let case = (unsent_at_off, times_off, on_bus);
            assert_eq!(queues.look(2077), [false, is_taken], "{case:?}");
            assert_eq!(queues.sender.health()[A].times_off, times_off);
        }
    }
}

/// The frames of four slots on each bus, the first one at `from`, 250 µs apart. The caller reads all queues after each.
fn slots<const N: usize>(copies: &mut CopyMatcher<2, N>, from: u64) {
    for slot in 0..4u8 {
        let at = from + 250 * u64::from(slot);
        for bus in [A, B] {
            let frame = CopyFrame {
                bus,
                id: id_of(20 + slot, Priority::saturating(6), (from / 10_000) as u8),
                extended: true,
                data: &[slot],
            };
            copies.take(&frame, came(at));
        }
        copies.all_read();
    }
}

/// Bus A sends two frames right before a block that is longer than a frame is known, and bus B sends them after it. No bus
/// brought an ordinary frame before that.
#[test]
fn copies_held_back_by_a_block_are_no_new_frames() {
    let mut copies = CopyMatcher::<2, 32>::new(WINDOW);
    assert_eq!(take(&mut copies, A, 7, 1, 1000), AFTER_GAP);
    assert_eq!(take(&mut copies, A, 8, 1, 1080), FIRST);
    slots(&mut copies, 1700);
    assert_eq!(take(&mut copies, B, 7, 1, 7600), Arrival::Copy);
    assert_eq!(take(&mut copies, B, 7, 1, 7680), Arrival::Repeat);
    assert_eq!(take(&mut copies, B, 8, 1, 7760), Arrival::Copy);
    let next = take(&mut copies, B, 9, 1, 7840);
    assert!(matches!(next, Arrival::First { .. }), "{next:?}");
    assert_eq!(take(&mut copies, A, 9, 1, 7841), Arrival::Copy);
    let health = copies.health();
    assert!(health.iter().all(|bus| (bus.late, bus.missing) == (0, 0)));
}

/// The same when bus A already brings later frames, and in every cycle.
#[test]
fn held_copies_behind_later_frames_are_no_new_ones() {
    let mut copies = CopyMatcher::<2, 32>::new(WINDOW);
    for cycle in 0..100u64 {
        let (start, count) = (cycle * 10_000, (cycle * 2 % 64) as u8);
        let first = take(&mut copies, A, count, 1, start + 1000);
        assert!(matches!(first, Arrival::First { .. }), "{cycle}: {first:?}");
        slots(&mut copies, start + 1700);
        let later = take(&mut copies, A, count + 1, 1, start + 7000);
        assert!(matches!(later, Arrival::First { .. }), "{cycle}: {later:?}");
        for (count, at) in [(count, 7100), (count + 1, 7200)] {
            let copy = take(&mut copies, B, count, 1, start + at);
            assert_eq!(copy, Arrival::Copy, "{cycle}");
        }
    }
    let health = copies.health();
    assert!(health.iter().all(|bus| (bus.late, bus.missing) == (0, 0)));
}

/// Just after two windows, with the blocks of a schedule: the count and the content are those of a frame before.
#[test]
fn a_new_frame_equal_to_one_before_a_block_passes() {
    let after = |brought: &[usize]| {
        let mut copies = CopyMatcher::<2, 32>::new(WINDOW);
        for bus in brought {
            take(&mut copies, *bus, 7, 1, 1000);
        }
        slots(&mut copies, 1700);
        assert!(copies.held > 0, "it saw the block");
        copies
    };
    let is_first = |arrival| matches!(arrival, Arrival::First { .. });
    const NEW: u64 = 1000 + 4155;
    for order in [[A, B], [B, A]] {
        // both buses brought the one before
        let mut copies = after(&[A, B]);
        assert!(is_first(take(&mut copies, order[0], 7, 1, NEW)));
        assert_eq!(take(&mut copies, order[1], 7, 1, NEW + 1), Arrival::Copy);
        // bus B missed it: the new one passes once, whichever bus is first
        let mut copies = after(&[A]);
        let taken = order.map(|bus| is_first(take(&mut copies, bus, 7, 1, NEW)));
        assert_eq!(taken, order.map(|bus| bus == A));
    }
    // other content
    assert!(is_first(take(&mut after(&[A]), B, 7, 2, NEW)));
    // the one case where it is lost: only the bus brings it that missed the one before
    assert_eq!(take(&mut after(&[A]), B, 7, 1, NEW), Arrival::Copy);
}

/// Time syncs have the priority of slots. A receiver of a bus with nothing else of that priority knows a frame for two
/// windows, as before.
#[test]
fn without_a_schedule_a_frame_is_known_for_two_windows() {
    let mut copies = CopyMatcher::<2, 32>::new(WINDOW);
    for n in 0..50u64 {
        let (start, count) = (n * 100_000, n as u8);
        assert!(matches!(
            take(&mut copies, A, count, 1, start),
            Arrival::First { .. }
        ));
        for bus in [A, B] {
            let sync = CopyFrame {
                bus,
                id: id_of(1, Priority::saturating(6), count),
                extended: true,
                data: &[],
            };
            copies.take(&sync, came(start + 1000));
        }
        copies.all_read();
        let (after, wanted) = match n % 2 {
            0 => (4154, Arrival::Copy),
            _ => (4155, AFTER_GAP),
        };
        assert_eq!(take(&mut copies, B, count, 1, start + after), wanted, "{n}");
        assert_eq!(copies.held, 0);
    }
}

/// Nothing but slots for a second: the time without ordinary frames is no block that long.
#[test]
fn a_bus_with_slots_alone_has_no_endless_block() {
    let window = u64::from(WINDOW.micros);
    let known = 2 * window + 2 * 8 * window;
    for (after, is_copy) in [(known, true), (known + 1, false)] {
        let mut copies = CopyMatcher::<2, 63>::new(WINDOW);
        let last = 1_000_000;
        take_of(&mut copies, B, Priority::NORMAL, 6, 0);
        for cycle in 0..100 {
            slots(&mut copies, cycle * 10_000 + 700);
        }
        assert_eq!(copies.held, WINDOW.micros * HELD_WINDOWS_MAX);
        take_of(&mut copies, A, Priority::NORMAL, 7, last);
        let arrival = take_of(&mut copies, B, Priority::NORMAL, 7, last + after);
        assert_eq!(arrival == Arrival::Copy, is_copy, "{after}: {arrival:?}");
    }
}
