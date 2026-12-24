//! The way of a route through its stages, with a route that only writes down what the loop asks of it.

extern crate std;

use std::cell::RefCell as StdCell;
use std::future::Future;
use std::sync::Mutex as StdMutex;
use std::vec::Vec;

use wire_weaver::shrink_wrap::tail_bytes::TailBytes;
use wire_weaver::shrink_wrap::{RefVec, SerializeShrinkWrap, UVlq32};
use ww_client_server::util::ser_value_event;
use ww_client_server::{Event, EventKind};

use super::*;
use crate::client::Peer;
use crate::{Clock, Instant};

struct NoClock;

impl Clock for NoClock {
    fn now(&self) -> Instant {
        Instant::from_micros(0)
    }

    fn wait_until(&self, _at: Instant) -> impl Future<Output = ()> {
        std::future::pending()
    }
}

type Pool1 = Peer<1, 8, NoClock>;

/// What the loop asked of a route.
#[derive(Clone, Copy, Debug, PartialEq)]
enum Did {
    Open(u32),
    Opened,
    Close,
    Lost { is_kept: bool },
    Received(u8),
    Next,
}

/// Before the first open of a ticket.
const NEW: Did = Did::Lost { is_kept: false };

/// A route whose events are one byte; 0 is malformed.
struct Fake {
    door: Door,
    did: StdMutex<StdCell<Vec<Did>>>,
}

impl Fake {
    fn new() -> Self {
        Self {
            door: Door::new(),
            did: StdMutex::default(),
        }
    }

    fn note(&self, did: Did) {
        self.did.lock().unwrap().borrow_mut().push(did);
    }

    fn did(&self) -> Vec<Did> {
        self.did.lock().unwrap().take()
    }
}

impl sealed::Sealed for Fake {}

impl Route for Fake {
    fn door(&self) -> &Door {
        &self.door
    }

    fn write_open(
        &self,
        seq: u32,
        _path: &[ResourceIndex],
        out: &mut [u8],
    ) -> Result<usize, shrink_wrap::Error> {
        self.note(Did::Open(seq));
        if out.len() < 4 {
            return Err(shrink_wrap::Error::OutOfBoundsWriteU8);
        }
        Ok(4)
    }

    fn opened(&self, _now: u64, _value: &[u8]) -> Result<(), RouteEnd> {
        self.note(Did::Opened);
        Ok(())
    }

    fn write_close(
        &self,
        _path: &[ResourceIndex],
        _out: &mut [u8],
    ) -> Result<usize, shrink_wrap::Error> {
        self.note(Did::Close);
        Ok(2)
    }

    fn lost(&self, is_kept: bool) {
        self.note(Did::Lost { is_kept });
    }

    fn receive(&self, _now: u64, event: &mut Routed<'_>) -> Result<(), RouteEnd> {
        let byte = event.rest.read::<TailBytes<'_>>()?.0[0];
        self.note(Did::Received(byte));
        if byte == 0 {
            return Err(shrink_wrap::Error::OutOfBoundsReadU8.into());
        }
        Ok(())
    }

    fn has_work(&self) -> bool {
        false
    }

    fn next<'r>(
        &'r self,
        _now: u64,
        _path: &[ResourceIndex],
        _len_max: usize,
        _scratch: &mut [u8],
    ) -> Option<RouteMessage<'r>> {
        self.note(Did::Next);
        None
    }

    fn poll_timeout(&self) -> Option<u64> {
        None
    }
}

const SEQ: u32 = 5;

fn always(_since: Option<WireVersion>) -> Result<(), Failure> {
    Ok(())
}

fn open<'r>(fake: &'r Fake, pool: &'r Pool1) -> Result<Ticket<'r>, RouteError> {
    let path = RoutePath::new(resource_path([2, 300]));
    fake.door.open(pool, path, None, || Ok(()))
}

/// What the loop sends at `now`, with the route that waits for an answer.
fn step(list: &[&dyn Route], now: u64) -> Option<Option<(u8, u32)>> {
    let has_work = run::advance(list, now, true, &always);
    let mut scratch = [0; 32];
    let sent = run::next_open(list, now, Some(SEQ), 32, &mut scratch);
    assert_eq!(
        has_work,
        sent.is_some(),
        "it is announced before it is sent"
    );
    sent.map(|(_, asks)| asks.map(|asks| (asks.nth, asks.turn)))
}

/// Opens the route `nth` of `list`; the board agrees.
fn agree(list: &[&dyn Route]) {
    let (nth, turn) = step(list, 0).unwrap().unwrap();
    let mut buf = [0; 32];
    let answer = ser_value_event(&mut buf, SEQ, &[]).unwrap();
    run::answered(list, 0, nth, turn, answer);
}

fn event(path: [u32; 2], byte: u8) -> Vec<u8> {
    let path = resource_path(path);
    let kind = EventKind::StreamData {
        path: RefVec::Slice { slice: &path },
        data: TailBytes(&[byte]),
    };
    let event = Event {
        seq: UVlq32(0),
        result: Ok(kind),
    };
    let mut buf = [0; 64];
    event.to_ww_bytes(&mut buf).unwrap().to_vec()
}

#[test]
fn a_route_is_opened_read_and_closed() {
    let (pool, fake) = (Pool1::with_clock(NoClock), Fake::new());
    let list: [&dyn Route; 1] = [&fake];
    let _routes = Routes::new(pool.shared(), &list);
    assert_eq!(step(&list, 0), None);

    let ticket = open(&fake, &pool).unwrap();
    assert!(run::has_changed(&list));
    agree(&list);
    assert!(ticket.is_open() && !run::has_changed(&list));
    assert!(run::receive(&list, 0, &event([2, 300], 7)));
    assert!(!run::receive(&list, 0, &event([2, 301], 8)));
    let did = [NEW, Did::Open(SEQ), Did::Opened, Did::Received(7)];
    assert_eq!(fake.did(), did);

    drop(ticket);
    assert!(run::has_changed(&list));
    assert_eq!(step(&list, 0), Some(None));
    assert_eq!(fake.did(), [Did::Lost { is_kept: false }, Did::Close]);
    assert_eq!(step(&list, 0), None);
}

#[test]
fn it_is_opened_again_after_a_lost_link() {
    let (pool, fake) = (Pool1::with_clock(NoClock), Fake::new());
    let list: [&dyn Route; 1] = [&fake];
    let _routes = Routes::new(pool.shared(), &list);
    let ticket = open(&fake, &pool).unwrap();
    agree(&list);
    fake.did();
    run::lost(&list);
    assert!(!ticket.is_open());
    assert_eq!(ticket.end(), None);
    agree(&list);
    assert!(ticket.is_open());
    let reopened = [Did::Lost { is_kept: true }, Did::Open(SEQ), Did::Opened];
    assert_eq!(fake.did(), reopened);
}

#[test]
fn another_ticket_starts_anew_after_a_lost_link() {
    let (pool, fake) = (Pool1::with_clock(NoClock), Fake::new());
    let list: [&dyn Route; 1] = [&fake];
    let _routes = Routes::new(pool.shared(), &list);
    let first = open(&fake, &pool).unwrap();
    agree(&list);
    run::lost(&list);
    fake.did();
    drop(first);
    let _second = open(&fake, &pool).unwrap();
    agree(&list);
    assert_eq!(fake.did(), [NEW, Did::Open(SEQ), Did::Opened]);
}

#[test]
fn a_new_ticket_says_nothing_under_the_open_of_the_old_one() {
    let (pool, fake) = (Pool1::with_clock(NoClock), Fake::new());
    let list: [&dyn Route; 1] = [&fake];
    let _routes = Routes::new(pool.shared(), &list);
    let first = open(&fake, &pool).unwrap();
    agree(&list);
    fake.did();
    assert!(run::next(&list, &mut { Round::NEW }, 0, 32, &mut [0; 32]).is_none());
    assert_eq!(fake.did(), [Did::Next]);
    drop(first);
    let _second = open(&fake, &pool).unwrap();
    assert!(run::next(&list, &mut { Round::NEW }, 0, 32, &mut [0; 32]).is_none());
    assert_eq!(fake.did(), []);
}

#[test]
fn an_open_without_an_answer_is_sent_again() {
    let (pool, fake) = (Pool1::with_clock(NoClock), Fake::new());
    let list: [&dyn Route; 1] = [&fake];
    let _routes = Routes::new(pool.shared(), &list);
    let _ticket = open(&fake, &pool).unwrap();
    let (nth, turn) = step(&list, 0).unwrap().unwrap();
    assert!(!run::is_gone(&list, nth, turn));
    run::timed_out(&list, 1_000, nth, turn);
    let again = run::poll_timeout(&list, true).unwrap();
    assert_eq!(again, 501_000);
    assert_eq!(run::poll_timeout(&list, false), None);
    assert_eq!(step(&list, again / 2), None);
    assert!(step(&list, again).is_some());
}

#[test]
fn a_dropped_ticket_leaves_its_open_behind() {
    let (pool, fake) = (Pool1::with_clock(NoClock), Fake::new());
    let list: [&dyn Route; 1] = [&fake];
    let _routes = Routes::new(pool.shared(), &list);
    let first = open(&fake, &pool).unwrap();
    assert!(matches!(open(&fake, &pool), Err(RouteError::InUse)));
    let (nth, turn) = step(&list, 0).unwrap().unwrap();
    drop(first);
    let second = open(&fake, &pool).unwrap();
    // the board has to forget the first one
    assert_eq!(step(&list, 0), Some(None));
    assert!(run::is_gone(&list, nth, turn));
    let mut buf = [0; 32];
    let late = ser_value_event(&mut buf, SEQ, &[]).unwrap();
    run::answered(&list, 0, nth, turn, late);
    assert!(!second.is_open());
    agree(&list);
    assert!(second.is_open());
}

#[test]
fn a_malformed_event_ends_the_route() {
    let (pool, fake) = (Pool1::with_clock(NoClock), Fake::new());
    let list: [&dyn Route; 1] = [&fake];
    let _routes = Routes::new(pool.shared(), &list);
    let ticket = open(&fake, &pool).unwrap();
    agree(&list);
    assert!(run::receive(&list, 0, &event([2, 300], 0)));
    let malformed = RouteError::Refused(CallError::Malformed);
    assert_eq!(ticket.end(), Some(malformed));
    // the board still sends
    assert_eq!(step(&list, 0), Some(None));
    assert_eq!(step(&list, 0), None);
}

#[test]
fn an_item_the_board_lacks_ends_the_route() {
    let (pool, fake) = (Pool1::with_clock(NoClock), Fake::new());
    let list: [&dyn Route; 1] = [&fake];
    let _routes = Routes::new(pool.shared(), &list);
    let ticket = open(&fake, &pool).unwrap();
    let refuse = |_| Err(Failure::NotConnected);
    assert!(!run::advance(&list, 0, true, &refuse));
    assert!(ticket.end().is_some());
    assert_eq!(fake.did(), []);
}

#[test]
fn an_open_longer_than_the_message_ends_the_route() {
    let (pool, fake) = (Pool1::with_clock(NoClock), Fake::new());
    let list: [&dyn Route; 1] = [&fake];
    let _routes = Routes::new(pool.shared(), &list);
    let ticket = open(&fake, &pool).unwrap();
    run::advance(&list, 0, true, &always);
    assert!(run::next_open(&list, 0, Some(SEQ), 3, &mut [0; 32]).is_none());
    let end = ticket.end();
    assert!(
        matches!(end, Some(RouteError::Refused(CallError::TooLong { .. }))),
        "{end:?}"
    );
}

#[test]
#[should_panic(expected = "a route is in the list of one loop, once")]
fn a_route_is_in_one_list() {
    let (pool, fake) = (Pool1::with_clock(NoClock), Fake::new());
    let list: [&dyn Route; 2] = [&fake, &fake];
    Routes::new(pool.shared(), &list);
}

#[test]
fn a_close_goes_out_before_an_open_of_the_same_path() {
    let pool = Pool1::with_clock(NoClock);
    let (newer, older) = (Fake::new(), Fake::new());
    let list: [&dyn Route; 2] = [&newer, &older];
    let _routes = Routes::new(pool.shared(), &list);
    let first = open(&older, &pool).unwrap();
    agree(&list);
    drop(first);
    let _second = open(&newer, &pool).unwrap();
    // the board knows the path alone: a close behind the open would end the new one
    assert_eq!(step(&list, 0), Some(None));
    assert!(matches!(step(&list, 0), Some(Some((0, _)))));
}

#[test]
fn a_ticket_dropped_between_two_messages_isnt_opened() {
    let pool = Pool1::with_clock(NoClock);
    let (newer, older) = (Fake::new(), Fake::new());
    let list: [&dyn Route; 2] = [&newer, &older];
    let _routes = Routes::new(pool.shared(), &list);
    let first = open(&older, &pool).unwrap();
    agree(&list);
    let second = open(&newer, &pool).unwrap();
    assert!(run::advance(&list, 0, true, &always));
    drop((first, second));
    let mut scratch = [0; 32];
    let (_, asks) = run::next_open(&list, 0, Some(SEQ), 32, &mut scratch).unwrap();
    assert!(asks.is_none(), "the older one is closed");
    assert!(run::next_open(&list, 0, Some(SEQ), 32, &mut scratch).is_none());
    assert_eq!(newer.did(), [NEW]);
}

#[test]
fn a_ticket_dropped_after_an_unanswered_open_is_closed() {
    let (pool, fake) = (Pool1::with_clock(NoClock), Fake::new());
    let list: [&dyn Route; 1] = [&fake];
    let _routes = Routes::new(pool.shared(), &list);
    let ticket = open(&fake, &pool).unwrap();
    let (nth, turn) = step(&list, 0).unwrap().unwrap();
    run::timed_out(&list, 1_000, nth, turn);
    drop(ticket);
    // only the answer can have been lost
    assert_eq!(step(&list, 2_000), Some(None));
    assert_eq!(step(&list, 2_000), None);
}

/// A route that has something to send all the time.
struct Busy(Fake);

impl sealed::Sealed for Busy {}

impl Route for Busy {
    fn door(&self) -> &Door {
        &self.0.door
    }

    fn write_open(
        &self,
        seq: u32,
        path: &[ResourceIndex],
        out: &mut [u8],
    ) -> Result<usize, shrink_wrap::Error> {
        self.0.write_open(seq, path, out)
    }

    fn opened(&self, now: u64, value: &[u8]) -> Result<(), RouteEnd> {
        self.0.opened(now, value)
    }

    fn write_close(
        &self,
        path: &[ResourceIndex],
        out: &mut [u8],
    ) -> Result<usize, shrink_wrap::Error> {
        self.0.write_close(path, out)
    }

    fn lost(&self, is_kept: bool) {
        self.0.lost(is_kept);
    }

    fn receive(&self, _now: u64, _event: &mut Routed<'_>) -> Result<(), RouteEnd> {
        Err(RouteEnd(End::Again))
    }

    fn has_work(&self) -> bool {
        true
    }

    fn next<'r>(
        &'r self,
        _now: u64,
        _path: &[ResourceIndex],
        _len_max: usize,
        _scratch: &mut [u8],
    ) -> Option<RouteMessage<'r>> {
        self.0.note(Did::Next);
        Some(RouteMessage(Place::Scratch(1)))
    }

    fn poll_timeout(&self) -> Option<u64> {
        None
    }
}

#[test]
fn busy_routes_take_turns_and_let_the_loop_read() {
    let pool = Pool1::with_clock(NoClock);
    let (a, b) = (Busy(Fake::new()), Busy(Fake::new()));
    let list: [&dyn Route; 2] = [&a, &b];
    let routes = Routes::new(pool.shared(), &list);
    let _tickets = (open(&a.0, &pool).unwrap(), open(&b.0, &pool).unwrap());
    let mut scratch = [0; 32];
    for _ in 0..2 {
        run::advance(&list, 0, true, &always);
        agree(&list);
    }
    (a.0.did(), b.0.did());
    let mut round = routes.round().unwrap().get();
    let mut sent = 0;
    while run::next(&list, &mut round, 0, 32, &mut scratch).is_some() {
        sent += 1;
        assert!(sent <= SENT_IN_A_ROW_MAX, "the loop never reads");
    }
    let half = usize::from(SENT_IN_A_ROW_MAX / 2);
    assert_eq!((a.0.did().len(), b.0.did().len()), (half, half));
    round.start();
    assert!(run::next(&list, &mut round, 0, 32, &mut scratch).is_some());
}

#[test]
fn a_board_that_always_ends_a_route_gets_few_opens() {
    let (pool, busy) = (Pool1::with_clock(NoClock), Busy(Fake::new()));
    let list: [&dyn Route; 1] = [&busy];
    let _routes = Routes::new(pool.shared(), &list);
    let ticket = open(&busy.0, &pool).unwrap();
    agree(&list);
    assert!(run::receive(&list, 0, &event([2, 300], 1)));
    assert_eq!(ticket.end(), None, "its task isn't told");
    let again = run::poll_timeout(&list, true).unwrap();
    assert_eq!(again, 500_000);
    assert_eq!(step(&list, again - 1), None);
    assert!(matches!(step(&list, again), Some(Some(_))));
}

#[test]
fn every_task_hears_of_a_lost_link() {
    struct Woken(std::sync::atomic::AtomicUsize);
    impl std::task::Wake for Woken {
        fn wake(self: std::sync::Arc<Self>) {
            self.0.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        }
    }
    let pool = Pool1::with_clock(NoClock);
    let fakes: [Fake; 6] = core::array::from_fn(|_| Fake::new());
    let list: Vec<&dyn Route> = fakes.iter().map(|fake| fake as &dyn Route).collect();
    let _routes = Routes::new(pool.shared(), &list);
    let woken = std::sync::Arc::new(Woken(0.into()));
    let waker = woken.clone().into();
    let tickets: Vec<_> = fakes
        .iter()
        .map(|fake| open(fake, &pool).unwrap())
        .collect();
    for ticket in &tickets {
        ticket.park(&Context::from_waker(&waker));
    }
    // more tasks than the peer has places for
    run::lost(&list);
    assert_eq!(woken.0.load(std::sync::atomic::Ordering::Relaxed), 6);
}

#[test]
fn the_answer_to_an_old_open_doesnt_reach_the_new_ticket() {
    let (pool, fake) = (Pool1::with_clock(NoClock), Fake::new());
    let list: [&dyn Route; 1] = [&fake];
    let _routes = Routes::new(pool.shared(), &list);
    let first = open(&fake, &pool).unwrap();
    let (nth, turn) = step(&list, 0).unwrap().unwrap();
    drop(first);
    let second = open(&fake, &pool).unwrap();
    // before the loop looked at what the tasks did
    let mut buf = [0; 32];
    let answer = ser_value_event(&mut buf, SEQ, &[]).unwrap();
    run::answered(&list, 0, nth, turn, answer);
    assert!(!second.is_open());
    assert!(!fake.did().contains(&Did::Opened));
    assert_eq!(step(&list, 0), Some(None), "the old one is closed");
    agree(&list);
    assert!(second.is_open());
}
