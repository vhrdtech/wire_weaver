//! The pumps of a reliable stream against the host's receiver, through a link that loses messages on a seeded
//! schedule: every item arrives once and in order, and what waits for the reader stays within its window.

use std::collections::VecDeque;
use std::rc::Rc;
use std::task::Waker;
use std::time::Duration;

use super::*;
use crate::outbox::Outbox;
use crate::pump::{Kind, LocalPumps, PumpSetOps, Pumps};
use wire_weaver::shrink_wrap::UVlq32;
use ww_stream::Opened;
use ww_stream::rx::{Delivery, Receiver, Verdict};

const ID: PumpId = PumpId::new(1);
const SESSION: u32 = 5;
/// The host's window, more than what goes out before its first `Ack`.
const WINDOW: usize = 6_000;
/// The longest event.
const EVENT_LEN_MAX: usize = 256;
/// Items queued for the link at once.
const OUTBOX_EVENTS: usize = 4;
const STEP: Duration = Duration::from_millis(10);

/// An item of the service: its own position, so that the right value is known to come with its head.
type Value = u64;
type Items = Pin<Box<dyn Stream<Item = Result<Positioned<Value>, Error>> + Send>>;

/// Small seeded generator (xorshift64*), so a lossy run can be repeated.
struct Rng(u64);

impl Rng {
    fn chance(&mut self, percent: u64) -> bool {
        self.0 ^= self.0 >> 12;
        self.0 ^= self.0 << 25;
        self.0 ^= self.0 >> 27;
        (self.0.wrapping_mul(0x2545_f491_4f6c_dd1d) >> 32) % 100 < percent
    }
}

/// What goes to the host, in the order it was serialized; an event on the link is its index and its length.
#[derive(Debug, Clone)]
enum ToHost {
    Items(StreamHead, Vec<Value>),
    Sideband(StreamSideband),
}

#[derive(Clone, Default)]
struct Written(Arc<Mutex<Vec<ToHost>>>);

impl Written {
    fn write(&self, message: ToHost, len: usize, buf: &mut [u8]) -> Result<usize, ShrinkWrapError> {
        if buf.len() < len {
            return Err(ShrinkWrapError::OutOfBoundsWriteU8);
        }
        let mut written = locked(&self.0);
        buf[..4].copy_from_slice(&(written.len() as u32).to_le_bytes());
        written.push(message);
        Ok(len)
    }
}

/// How the service gives the items a resume asks for.
#[derive(Debug, Clone, Copy, PartialEq)]
enum Order {
    /// The backlog, then the new ones.
    BacklogFirst,
    /// The new ones between those of the backlog, from the newest on, as a device sends them.
    LiveBetween,
}

/// The service: items `0..end` made at once, the first `oldest` of them dropped by now.
struct Service {
    end: u64,
    oldest: u64,
    order: Order,
    /// Items the pumps took so far.
    taken: Arc<Mutex<u64>>,
}

fn item(pos: u64, run: Run) -> Positioned<Value> {
    Positioned::Item {
        pos,
        units: 1,
        t: None,
        clock_epoch: None,
        run,
        value: pos,
    }
}

impl Service {
    fn new(end: u64, order: Order) -> Self {
        Service {
            end,
            oldest: 0,
            order,
            taken: Arc::default(),
        }
    }

    /// The session and the items from `cursor`, or from the start.
    fn items(&self, cursor: Option<Cursor>) -> (Session, Items) {
        let from = cursor.map_or(0, |cursor| cursor.pos.max(self.oldest));
        let live_from = match cursor {
            None => 0,
            Some(_) => from + (self.end - from) / 2,
        };
        let backlog = (from..live_from).map(|pos| item(pos, Run::Backfill));
        let done = (from < live_from).then_some(Positioned::BackfillDone);
        let live = (live_from..self.end).map(|pos| item(pos, Run::Live));
        let items: Vec<_> = match self.order {
            Order::BacklogFirst => backlog.chain(done).chain(live).collect(),
            Order::LiveBetween => {
                let (mut backlog, mut live) = (backlog.chain(done), live);
                let mut items = vec![];
                loop {
                    let count = items.len();
                    items.extend(live.next());
                    items.extend(backlog.next());
                    if items.len() == count {
                        break items;
                    }
                }
            }
        };
        let session = Session {
            session: SESSION,
            oldest: self.oldest,
            live_from,
            resume_from: cursor.is_some().then_some(from),
            ended: None,
        };
        let taken = self.taken.clone();
        let items = futures_util::stream::iter(items).map(move |item| {
            *locked(&taken) += 1;
            Ok(item)
        });
        // a service that goes on: the end isn't sent
        (
            session,
            Box::pin(items.chain(futures_util::stream::pending())),
        )
    }
}

/// Both forms of the pumps.
trait Handle: Kind + Clone {
    fn add(&self, start: ReliableStart, session: &Session, items: Items, written: Written);
    fn add_batched(&self, start: ReliableStart, session: &Session, items: Items, written: Written);
    fn sideband(&self, sideband: &StreamSideband) -> Option<Resend>;
}

fn sideband_ser(
    written: Written,
) -> impl FnMut(&StreamSideband, &mut [u8]) -> Result<usize, ShrinkWrapError> + Clone {
    move |sideband, buf| written.write(ToHost::Sideband(*sideband), 8, buf)
}

/// The length of an event of `n` items.
fn event_len(n: usize) -> usize {
    12 + 24 * n
}

const SEAL: BatchSeal = BatchSeal {
    items_max: 32,
    max_age: Duration::from_millis(25),
};

macro_rules! handle {
    ($pumps:ty, $shared:ty) => {
        impl Handle for $pumps {
            fn add(&self, start: ReliableStart, session: &Session, items: Items, written: Written) {
                let sideband = sideband_ser(written.clone());
                let ser = {
                    let held = <$shared>::default();
                    move |head: &StreamHead, item: &Value, buf: &mut [u8]| {
                        let _ = &held;
                        written.write(ToHost::Items(*head, vec![*item]), event_len(1), buf)
                    }
                };
                self.add_reliable(start, session, items, ser, sideband);
            }

            fn add_batched(
                &self,
                start: ReliableStart,
                session: &Session,
                items: Items,
                written: Written,
            ) {
                let sideband = sideband_ser(written.clone());
                let ser = move |head: &StreamHead, items: &[Value], buf: &mut [u8]| {
                    let len = event_len(items.len());
                    written.write(ToHost::Items(*head, items.to_vec()), len, buf)
                };
                self.add_reliable_batched(start, session, items, SEAL, ser, sideband);
            }

            fn sideband(&self, sideband: &StreamSideband) -> Option<Resend> {
                self.on_sideband(&ID, sideband)
            }
        }
    };
}
handle!(Pumps, Arc<()>);
// what the local form is for: a serializer that is not `Send`
handle!(LocalPumps, Rc<()>);

struct Sim<H: Handle> {
    rng: Rng,
    /// Messages lost of 100, each way.
    loss: u64,
    set: H::Set,
    pumps: H,
    outbox: Outbox,
    buf: GrowBuffer,
    now: Instant,
    service: Service,
    is_batched: bool,
    written: Written,
    rx: Receiver,
    /// What the receiver accepted and the reader hasn't read, with each event's length.
    queue: VecDeque<(StreamHead, Vec<Value>, usize)>,
    /// The most bytes that waited, over what waited when the stream was opened.
    queued_max: usize,
    queued_at_open: usize,
    got: Vec<Value>,
    lost: Vec<(u64, u64)>,
    resends: usize,
    queries: usize,
}

impl<H: Handle> Sim<H> {
    fn new(seed: u64, loss: u64, service: Service, is_batched: bool) -> Self {
        let (set, pumps) = H::new_set();
        Sim {
            rng: Rng(seed.wrapping_mul(0x9e37_79b9_7f4a_7c15) | 1),
            loss,
            set,
            pumps,
            outbox: Outbox::new(OUTBOX_EVENTS),
            buf: GrowBuffer::new(EVENT_LEN_MAX),
            now: Instant::from_millis(0),
            service,
            is_batched,
            written: Written::default(),
            rx: Receiver::new(Delivery::Reliable).window(WINDOW as u32),
            queue: VecDeque::new(),
            queued_max: 0,
            queued_at_open: 0,
            got: vec![],
            lost: vec![],
            resends: 0,
            queries: 0,
        }
    }

    fn add(&mut self, start: ReliableStart, session: &Session, items: Items) {
        if self.is_batched {
            self.pumps
                .add_batched(start, session, items, self.written.clone());
        } else {
            self.pumps.add(start, session, items, self.written.clone());
        }
    }

    fn queued(&self) -> usize {
        self.queue.iter().map(|(_, _, len)| len).sum()
    }

    fn open(&mut self, cursor: Option<Cursor>) {
        let (session, items) = self.service.items(cursor);
        self.add(ID.into(), &session, items);
        let opened = Opened {
            session: session.session,
            oldest: session.oldest,
            live_from: session.live_from,
            resume_from: session.resume_from,
        };
        let at = cursor.map(|c| ww_stream::StreamCursor {
            session: UVlq32(c.session),
            pos: UVlq64(c.pos),
        });
        let (gaps, _) = self.rx.opened(at, &opened);
        self.lost.extend(gaps.iter().map(|g| (g.at, g.units)));
        self.queued_at_open = self.queued();
    }

    /// The link went down and came back: new pumps, resumed from the receiver's cursor.
    fn reconnect(&mut self) {
        let cursor = self.rx.cursor().expect("was open");
        self.rx.close();
        (self.set, self.pumps) = H::new_set();
        self.outbox = Outbox::new(OUTBOX_EVENTS);
        self.open(Some(Cursor {
            session: cursor.session.0,
            pos: cursor.pos.0,
        }));
    }

    /// The connection sends what its pumps give, `turns` outboxes at most.
    fn device_turn(&mut self, turns: usize) {
        self.set.start_added();
        let mut cx = Context::from_waker(Waker::noop());
        for _ in 0..turns {
            let pumped = self
                .set
                .poll_into(&mut cx, &self.outbox, &mut self.buf, self.now);
            while let Some(event) = self.outbox.pop() {
                let index = u32::from_le_bytes(event.event[..4].try_into().expect("4 bytes"));
                let message = locked(&self.written.0)[index as usize].clone();
                if !self.rng.chance(self.loss) {
                    self.host_takes(message, event.event.len());
                }
            }
            if !pumped.queued {
                break;
            }
        }
    }

    fn host_takes(&mut self, message: ToHost, len: usize) {
        let gaps = match message {
            ToHost::Items(head, items) => {
                assert_eq!(items[0], head.pos, "the item of its head");
                match self.rx.on_item(&head) {
                    Verdict::Accept { gaps, skip, .. } => {
                        self.queue
                            .push_back((head, items[skip as usize..].to_vec(), len));
                        let queued = self.queued() - self.queued_at_open.min(self.queued());
                        self.queued_max = self.queued_max.max(queued);
                        gaps
                    }
                    Verdict::Had { gaps, .. } => gaps,
                    _ => return,
                }
            }
            ToHost::Sideband(StreamSideband::Query { sent, backfill }) => {
                self.queries += 1;
                self.rx.on_query(sent.0, backfill.map(|b| b.0))
            }
            ToHost::Sideband(other) => panic!("unexpected {other:?}"),
        };
        self.lost.extend(gaps.iter().map(|g| (g.at, g.units)));
    }

    /// The reader reads `events`, the receiver answers.
    fn host_turn(&mut self, events: usize) {
        for _ in 0..events {
            let Some((head, items, len)) = self.queue.pop_front() else {
                break;
            };
            self.rx.delivered(&head, len);
            self.got.extend(items);
        }
        while let Some(sideband) = self.rx.poll(self.now.as_micros() / 1_000) {
            if self.rng.chance(self.loss) {
                continue;
            }
            if let Some(resend) = self.pumps.sideband(&sideband) {
                self.resends += 1;
                let (session, items) = self.service.items(Some(resend.cursor()));
                self.add(resend.into(), &session, items);
            }
        }
    }

    fn step(&mut self, events: usize) {
        self.device_turn(100);
        self.host_turn(events);
        self.now = self.now + STEP;
    }

    /// Run until the reader has everything, `events` read per step.
    fn run(&mut self, events: usize) {
        for _ in 0..20_000 {
            let lost: u64 = self.lost.iter().map(|(_, units)| units).sum();
            if self.got.len() as u64 + lost >= self.service.end {
                return;
            }
            self.step(events);
        }
        panic!("no progress: got {}, rx {:?}", self.got.len(), self.rx);
    }

    fn assert_all_once(&mut self, context: &str) {
        self.got.sort_unstable();
        let mut count = vec![0; self.service.end as usize];
        for item in &self.got {
            count[*item as usize] += 1;
        }
        let wrong: Vec<_> = count.iter().enumerate().filter(|(_, n)| **n != 1).collect();
        assert!(wrong.is_empty(), "{context}: item and times {wrong:?}");
        assert!(self.lost.is_empty(), "{context}: {:?}", self.lost);
        let bound = WINDOW + EVENT_LEN_MAX;
        assert!(self.queued_max <= bound, "{context}: {}", self.queued_max);
    }
}

/// Runs `test` with both forms, plain and batched.
macro_rules! every_form {
    ($test:ident) => {
        $test::<Pumps>(false);
        $test::<Pumps>(true);
        $test::<LocalPumps>(false);
        $test::<LocalPumps>(true);
    };
}

#[test]
fn a_reader_that_reads_nothing_stops_the_service() {
    fn test<H: Handle>(is_batched: bool) {
        let service = Service::new(100_000, Order::BacklogFirst);
        let mut sim = Sim::<H>::new(1, 0, service, is_batched);
        sim.open(None);
        for _ in 0..100 {
            sim.step(0);
        }
        let taken = *locked(&sim.service.taken);
        assert!(sim.queued() >= WINDOW, "the whole window is used");
        assert!(sim.queued() <= WINDOW + EVENT_LEN_MAX, "{}", sim.queued());
        for _ in 0..100 {
            sim.step(0);
        }
        assert_eq!(*locked(&sim.service.taken), taken, "not polled anymore");
        assert!(taken < 300, "{taken}");
        // reading goes on where it stopped
        sim.service.end = 2_000;
        for _ in 0..2_000 {
            sim.step(8);
        }
        assert!(sim.got.len() > 2_000);
        assert!(sim.got.iter().copied().eq(0..sim.got.len() as u64));
        assert_eq!(sim.resends, 0);
    }
    every_form!(test);
}

#[test]
fn everything_arrives_once_over_a_lossy_link() {
    fn test<H: Handle>(is_batched: bool) {
        for order in [Order::BacklogFirst, Order::LiveBetween] {
            for seed in 0..30 {
                let mut sim = Sim::<H>::new(seed, 10, Service::new(500, order), is_batched);
                sim.open(None);
                sim.run(8);
                let context = format!("{order:?} batched {is_batched} seed {seed}");
                assert!(sim.got.is_sorted(), "{context}: one run, in order");
                assert!(sim.resends > 0, "{context}: nothing was lost");
                sim.assert_all_once(&context);
            }
        }
    }
    every_form!(test);
}

#[test]
fn a_reconnect_in_the_middle_starts_a_new_window() {
    fn test<H: Handle>(is_batched: bool) {
        for order in [Order::BacklogFirst, Order::LiveBetween] {
            for seed in 0..30 {
                for loss in [0, 10] {
                    let mut sim = Sim::<H>::new(seed, loss, Service::new(600, order), is_batched);
                    sim.open(None);
                    // the receiver knows of one range it had before the backlog; a second reconnect within the backlog
                    // makes it two, and a batch packed anew over the second is not cut there
                    let reconnects = if is_batched { 1 } else { 3 };
                    for steps in [2 + seed % 5, 3, 5].into_iter().take(reconnects) {
                        for _ in 0..steps {
                            sim.step(3);
                        }
                        // the reader takes what came before the link went down
                        sim.host_turn(usize::MAX);
                        sim.reconnect();
                    }
                    sim.run(8);
                    sim.assert_all_once(&format!(
                        "{order:?} batched {is_batched} seed {seed} loss {loss}"
                    ));
                }
            }
        }
    }
    every_form!(test);
}

#[test]
fn a_lost_ack_is_asked_for() {
    fn test<H: Handle>(is_batched: bool) {
        let service = Service::new(1_000, Order::BacklogFirst);
        let mut sim = Sim::<H>::new(1, 0, service, is_batched);
        sim.open(None);
        for _ in 0..30 {
            sim.step(0);
        }
        let queries = sim.queries;
        // read everything; every Ack is lost for a second
        sim.loss = 100;
        for _ in 0..100 {
            sim.host_turn(usize::MAX);
            sim.now = sim.now + STEP;
        }
        sim.loss = 0;
        sim.run(8);
        assert!(sim.queries > queries, "asked with a Query");
        sim.assert_all_once("lost acks");
    }
    every_form!(test);
}

#[test]
fn items_the_service_dropped_are_told_as_lost() {
    fn test<H: Handle>(is_batched: bool) {
        let service = Service::new(400, Order::BacklogFirst);
        let mut sim = Sim::<H>::new(1, 0, service, is_batched);
        sim.open(None);
        sim.loss = 100;
        sim.device_turn(1);
        // what was lost on the link is asked for again, and the service has only some of it left
        sim.service.oldest = 3;
        sim.loss = 0;
        sim.run(8);
        assert_eq!(sim.lost, [(0, 3)]);
        assert!(sim.got.iter().copied().eq(3..400), "{:?}", sim.got);
    }
    every_form!(test);
}

#[test]
fn a_resume_that_failed_leaves_the_stream_going() {
    fn test<H: Handle>(is_batched: bool) {
        let service = Service::new(400, Order::BacklogFirst);
        let mut sim = Sim::<H>::new(1, 0, service, is_batched);
        sim.open(None);
        sim.device_turn(1);
        let resend = StreamSideband::Resend {
            from: UVlq64(0),
            grant: Bytes::new(UVlq32(WINDOW as u32)),
        };
        let held = sim.pumps.sideband(&resend).expect("in the window");
        let taken = *locked(&sim.service.taken);
        sim.device_turn(100);
        assert_eq!(*locked(&sim.service.taken), taken, "paused");
        drop(held);
        sim.device_turn(100);
        assert!(*locked(&sim.service.taken) > taken, "goes on");
    }
    every_form!(test);
}

#[test]
fn a_resend_of_a_closed_stream_adds_nothing() {
    let service = Service::new(400, Order::BacklogFirst);
    let mut sim = Sim::<Pumps>::new(1, 0, service, false);
    sim.open(None);
    sim.device_turn(1);
    let resend = StreamSideband::Resend {
        from: UVlq64(0),
        grant: Bytes::new(UVlq32(WINDOW as u32)),
    };
    let older = sim.pumps.sideband(&resend).expect("in the window");
    let later = sim.pumps.sideband(&resend).expect("in the window");
    let (session, items) = sim.service.items(Some(older.cursor()));
    sim.add(older.into(), &session, items);
    let taken = *locked(&sim.service.taken);
    sim.device_turn(1);
    assert_eq!(*locked(&sim.service.taken), taken, "the later one counts");
    sim.pumps.remove(ID);
    let (session, items) = sim.service.items(Some(later.cursor()));
    sim.add(later.into(), &session, items);
    sim.device_turn(1);
    assert_eq!(*locked(&sim.service.taken), taken, "closed meanwhile");
    assert!(!sim.pumps.status(&ID).open);
}
