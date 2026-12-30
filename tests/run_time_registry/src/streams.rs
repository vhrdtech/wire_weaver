//! Streams and observed properties of a registry: the server's side by hand, with a clock of the test, then through
//! real clients.

use std::collections::BTreeMap;
use std::sync::atomic::{AtomicU32, Ordering};

use wire_weaver::prelude::*;
use wire_weaver::shrink_wrap::option_any_vec::OptionAnyVec;
use wire_weaver::shrink_wrap::ref_box::RefBox;
use wire_weaver::shrink_wrap::series::Series;
use wire_weaver::shrink_wrap::tail_bytes::TailBytes;
use wire_weaver::{BlockingEventOut, CallContext, ConnectionId, SendError};
use wire_weaver_client::ww_numeric::NumericValue;
use wire_weaver_client::ww_self::ValueOwned;
use wire_weaver_client::{
    AckMode, Cause, DynObserver, DynPositionedStream, DynStreamOpen, StreamEvent,
};
use ww_client_server::observe::{
    ObserveEntry, ObserveGranted, ObserveMode, ObserveRefusal, ObserveRequest,
};
use ww_client_server::stream::{StreamCursor, StreamOpened, StreamStatus};
use ww_client_server::ww_si::{Fixed, Micros};
use ww_client_server::{
    Event, EventKind, PathKind, Priority, Request, RequestKind, ResourceIndex, StreamSideband,
};
use ww_quantity::DynQuantity;
use ww_registry::stream::{Stream, StreamSource};
use ww_registry::{
    CLIENTS_MAX, Cell, Celsius, Frozen, Instant, Limits, Millis, Refusal, SetupErrorKind, Shape,
    Source, Text, choice,
};
use ww_sketch::Sketch;

use crate::device::{Bench, refusal, registry, write_of};
use crate::sim_port::{Interrupt, SimPort};

/// What a poll sent.
#[derive(Debug, PartialEq)]
enum Sent {
    /// A batch: its item id, the position of the first item, the items lost before it, and the items.
    Batch(u32, u64, u64, Vec<u16>),
    /// The property of this id has this value.
    Value(u32, u16),
}

/// A link that keeps what it is given.
#[derive(Default)]
pub struct Link {
    pub messages: Vec<Vec<u8>>,
    /// It refuses every message.
    pub is_full: bool,
}

impl BlockingEventOut for Link {
    fn send_with_blocking<F>(&mut self, mut ser: F) -> Result<(), SendError>
    where
        F: FnMut(&mut [u8]) -> Result<usize, ShrinkWrapError>,
    {
        let mut message = vec![0; 256];
        let len = ser(&mut message)?;
        if self.is_full {
            return Err(SendError::Sink);
        }
        message.truncate(len);
        self.messages.push(message);
        Ok(())
    }
}

/// A registry with clients on connections of the test's choice, at a time of its choice.
struct Server {
    app: Frozen,
    link: Link,
    /// Bytes an answer may have.
    reply_len: usize,
}

impl Server {
    fn new(app: Frozen) -> Self {
        assert_eq!(app.error(), None);
        Server {
            app,
            link: Link::default(),
            reply_len: 256,
        }
    }

    /// The data of the answer to a request of `client`, or the name of the error.
    fn ask(&mut self, client: u32, path: &[u32], kind: RequestKind<'_>) -> Result<Vec<u8>, String> {
        let path = Vec::from_iter(path.iter().map(|id| ResourceIndex::new(UNib32(*id))));
        let request = Request {
            seq: UVlq32Backfill(1),
            priority: Priority::NORMAL.to_wire(),
            context: None,
            path_kind: PathKind::absolute(&path),
            kind,
        };
        let mut bytes = [0; 256];
        let bytes = request.to_ww_bytes(&mut bytes).expect("it fits");
        let origin = CallContext::new(1).with_connection(ConnectionId(client));
        let mut scratch = [0; 256];
        let reply = self
            .app
            .process_request(
                &origin,
                bytes,
                &mut scratch[..self.reply_len],
                &mut self.link,
            )
            .map_err(|error| format!("{error:?}"))?;
        match Event::from_ww_bytes(reply).expect("an event").result {
            Ok(EventKind::Value { data }) => Ok(data.as_slice().to_vec()),
            Ok(EventKind::Written) => Ok(vec![]),
            Ok(other) => panic!("no answer: {other:?}"),
            Err(error) => Err(format!("{:?}", error.kind)),
        }
    }

    /// Open the stream `id` for `client`: its session and where it starts.
    fn open(
        &mut self,
        client: u32,
        id: u32,
        resume: Option<StreamCursor>,
    ) -> Result<(u32, u64), String> {
        let open = RequestKind::StreamOpen {
            resume,
            max_age: None,
            raw: false,
            args: TailBytes(&[]),
        };
        let answer = self.ask(client, &[id], open)?;
        let opened = StreamOpened::from_ww_bytes(&answer).expect("an opened stream");
        Ok((opened.session.0, opened.live_from.0))
    }

    fn close(&mut self, client: u32, id: u32) {
        let sideband = StreamSideband::Close;
        let answer = self.ask(client, &[id], RequestKind::StreamSideband { sideband });
        assert_eq!(answer, Ok(vec![]));
    }

    /// Observe `modes`: the ids observed now and those refused.
    fn observe(
        &mut self,
        client: u32,
        modes: &[(u32, ObserveMode)],
        budget: Option<u32>,
    ) -> (Vec<u32>, Vec<(u32, ObserveRefusal)>) {
        let entries = Vec::from_iter(modes.iter().map(|(id, mode)| ObserveEntry {
            index: ResourceIndex::new(UNib32(*id)),
            mode: *mode,
        }));
        let request = ObserveRequest {
            entries: RefVec::Slice { slice: &entries },
            patch: false,
            budget: budget.map(|budget| Fixed::new(UNib32(budget))),
        };
        let cfg = RefBox::new(&request);
        let answer = self.ask(client, &[], RequestKind::Observe { cfg });
        let answer = answer.expect("granted");
        let granted = ObserveGranted::from_ww_bytes(&answer).expect("what was granted");
        let observed = granted.entries.iter().flatten();
        let refused = granted.refused.iter().flatten();
        (
            observed.map(|entry| entry.index.get().0).collect(),
            refused
                .map(|entry| (entry.index.get().0, entry.reason))
                .collect(),
        )
    }

    /// Poll at `ms`, the clients `gone` not being there anymore.
    fn poll_without(&mut self, ms: u64, gone: &[u32]) -> Vec<Sent> {
        let is_here = |connection: ConnectionId| !gone.contains(&connection.0);
        self.app
            .poll(Instant::from_millis(ms), is_here, &mut self.link);
        let messages = std::mem::take(&mut self.link.messages);
        messages.iter().map(|message| sent(message)).collect()
    }

    fn poll(&mut self, ms: u64) -> Vec<Sent> {
        self.poll_without(ms, &[])
    }
}

fn sent(message: &[u8]) -> Sent {
    let event = Event::from_ww_bytes(message).expect("an event");
    assert_eq!(event.seq.0, 0, "asked by nobody");
    match event.result.expect("no error") {
        EventKind::StreamItem { path, head, data } => {
            let path = Vec::from_iter(path.iter().map(|id| id.expect("an id").get().0));
            let items = Series::<u16>::from_ww_bytes(data.as_slice()).expect("a batch");
            assert_eq!(head.units, items.iter().count() as u64);
            Sent::Batch(path[0], head.pos, head.lost_units(), items.iter().collect())
        }
        EventKind::PropertyUpdate { path, data, .. } => {
            assert_eq!(path.iter().count(), 0, "the root level");
            let update = OptionAnyVec::new(data.as_slice()).expect("an update");
            for id in 0..16 {
                let value = update.iter().read_slot::<u16>(id).expect("a `u16`");
                if let Some(value) = value {
                    return Sent::Value(id, value);
                }
            }
            panic!("an update without a value");
        }
        other => panic!("not sent by a poll: {other:?}"),
    }
}

pub fn on_change(ms: u32) -> ObserveMode {
    ObserveMode::OnChange {
        min: Micros::new(UNib32(ms * 1000)),
    }
}

/// A batch waits for its time, unless the queue is half full; many items go in several events.
#[test]
fn batches_keep_to_their_rate() {
    static LEVEL: Stream<u16, 100> = Stream::new();
    let mut app = registry("tank");
    app.stream("level", &LEVEL).batched(Millis::new(20));
    let mut server = Server::new(app.freeze());

    assert!(!server.app.is_watched());
    assert_eq!(server.poll(1_000), []);
    let (_, from) = server.open(1, 0, None).expect("open");
    assert!(server.app.is_watched());
    assert_eq!(from, 0);
    assert!(LEVEL.push(1) && LEVEL.push(2));
    assert_eq!(server.poll(1_019), []);
    assert_eq!(server.poll(1_020), [Sent::Batch(0, 0, 0, vec![1, 2])]);
    assert!(LEVEL.push(3));
    assert_eq!(server.poll(1_039), []);
    assert_eq!(server.poll(1_040), [Sent::Batch(0, 2, 0, vec![3])]);
    assert!((0..50).all(|x| LEVEL.push(x)));
    assert_eq!(
        server.poll(1_041),
        [
            Sent::Batch(0, 3, 0, (0..32).collect()),
            Sent::Batch(0, 35, 0, (32..50).collect()),
        ]
    );
}

/// A full queue drops the new items. The next batch counts them, and one the link refuses is sent again.
#[test]
fn dropped_items_are_counted() {
    static LEVEL: Stream<u16, 4> = Stream::new();
    let mut app = registry("tank");
    app.stream("level", &LEVEL).batched(Millis::new(10));
    let mut server = Server::new(app.freeze());

    server.open(1, 0, None).expect("open");
    let queued = Vec::from_iter((1..=6).map(|x| LEVEL.push(x)));
    assert_eq!(queued, [true, true, true, true, false, false]);
    assert_eq!(LEVEL.dropped(), 2);
    server.link.is_full = true;
    assert_eq!(server.poll(10), []);
    server.link.is_full = false;
    assert_eq!(server.poll(11), [Sent::Batch(0, 0, 0, vec![1, 2, 3, 4])]);
    assert_eq!(server.poll(30), []);
    assert!(LEVEL.push(7));
    assert_eq!(server.poll(40), [Sent::Batch(0, 6, 2, vec![7])]);
}

/// Clients share the session of a stream, each gets it from where it joined. Without one the queue is emptied, and a
/// client that comes back is told what it missed.
#[test]
fn a_stream_has_many_clients() {
    static LEVEL: Stream<u16, 8> = Stream::new();
    let mut app = registry("tank");
    app.stream("level", &LEVEL).batched(Millis::new(0));
    let mut server = Server::new(app.freeze());
    let cursor = |session, pos| {
        Some(StreamCursor {
            session: UVlq32(session),
            pos: UVlq64(pos),
        })
    };

    let refused = server.open(1, 0, cursor(7, 3));
    assert_eq!(refused, Err("StreamNoSession".to_owned()));
    assert!(LEVEL.push(100), "before anybody listens");
    let (session, _) = server.open(1, 0, None).expect("open");
    assert!(LEVEL.push(1));
    assert_eq!(server.poll(1), [Sent::Batch(0, 0, 0, vec![1])]);
    assert_eq!(server.open(2, 0, None), Ok((session, 1)), "it joins");
    assert_eq!(server.open(2, 0, None), Ok((session, 1)), "twice");
    server.close(1, 0);
    assert!(LEVEL.push(2));
    assert_eq!(server.poll(2), [Sent::Batch(0, 1, 0, vec![2])]);
    server.close(2, 0);
    assert!(LEVEL.push(3) && LEVEL.push(4));
    assert_eq!(server.poll(3), []);
    assert_eq!(LEVEL.dropped(), 0, "nobody missed them");
    let status = server.ask(1, &[0], RequestKind::Read).expect("a status");
    let status = StreamStatus::from_ww_bytes(&status).expect("a status");
    assert!(!status.open);
    assert_eq!(status.next, UVlq64(4));
    assert_eq!(
        server.open(1, 0, cursor(session, 2)),
        Ok((session, 4)),
        "it missed two"
    );
    assert!(LEVEL.push(5));
    assert_eq!(server.poll(4), [Sent::Batch(0, 4, 0, vec![5])]);

    // a lost link ends it as a close does; the next client without a position starts a session
    assert_eq!(server.poll_without(5, &[1]), []);
    assert!(!server.app.is_watched());
    let (next, from) = server.open(3, 0, None).expect("open");
    assert_ne!(next, session);
    assert_eq!(from, 0);
}

/// One client more than there is room for is refused; the place of one that is gone is free again.
#[test]
fn a_client_too_many_is_refused() {
    static LEVEL: Stream<u16, 8> = Stream::new();
    static LIMIT: Cell<u16> = Cell::new(5);
    let mut app = registry("tank");
    app.stream("level", &LEVEL);
    app.property("limit", &LIMIT);
    let mut server = Server::new(app.freeze());

    let clients = u32::try_from(CLIENTS_MAX).expect("a few");
    for client in 1..=clients {
        server.open(client, 0, None).expect("open");
    }
    let overloaded = Err("Overloaded".to_owned());
    assert_eq!(server.open(clients + 1, 0, None), overloaded);
    server.observe(clients, &[(1, on_change(1))], None);
    server.poll_without(1, &[1]);
    server.open(clients + 1, 0, None).expect("open");
    // what a stream doesn't take is refused as for any item
    let write = RequestKind::Write {
        data: TailBytes(&[1, 0]),
    };
    let not_taken = "OperationNotSupported".to_owned();
    assert_eq!(server.ask(2, &[0], write), Err(not_taken.clone()));
    assert_eq!(server.open(2, 1, None), Err(not_taken), "a property");
    let deeper = server.ask(2, &[0, 0], RequestKind::Read);
    assert_eq!(deeper, Err("BadPath".to_owned()));
}

/// An observer gets the value at once, then the last one of each burst, at most once every `min`, also when the link
/// refused it first.
#[test]
fn the_last_value_always_arrives() {
    static LIMIT: Cell<u16> = Cell::new(5);
    let mut app = registry("tank");
    app.property("limit", &LIMIT);
    let mut server = Server::new(app.freeze());

    let limit = |value| [Sent::Value(0, value)];
    assert_eq!(server.observe(1, &[(0, on_change(10))], None).0, [0]);
    assert_eq!(server.poll(100), limit(5));
    for value in [6, 7, 8] {
        LIMIT.set(value);
    }
    assert_eq!(server.poll(109), []);
    assert_eq!(server.poll(110), limit(8));
    assert_eq!(server.poll(500), [], "it didn't change");
    LIMIT.set(9);
    server.link.is_full = true;
    assert_eq!(server.poll(501), []);
    server.link.is_full = false;
    assert_eq!(server.poll(502), limit(9));

    let every = Micros::new(UNib32(5_000));
    server.observe(1, &[(0, ObserveMode::Periodic { every })], None);
    assert_eq!(server.poll(600), limit(9));
    assert_eq!(server.poll(604), []);
    assert_eq!(server.poll(605), limit(9));

    // a request without entries stops it
    assert_eq!(server.observe(1, &[], None).0, [0; 0]);
    LIMIT.set(10);
    assert_eq!(server.poll(700), []);
    assert!(!server.app.is_watched());
}

/// The entries of a request may come in any order: each item gets the mode of its own entry, gaps between them stay.
#[test]
fn entries_come_in_any_order() {
    static LEVELS: [Cell<u16>; 5] = [const { Cell::new(0) }; 5];
    let mut app = registry("tank");
    for (name, level) in ["a", "b", "c", "d", "e"].into_iter().zip(&LEVELS) {
        app.property(name, level);
    }
    let mut server = Server::new(app.freeze());
    let slow = on_change(500);
    for request in [
        [(0, slow), (2, on_change(1)), (4, on_change(1))],
        [(4, on_change(1)), (0, slow), (2, on_change(1))],
    ] {
        assert_eq!(server.observe(1, &request, None), (vec![0, 2, 4], vec![]));
        let start = [0, 2, 4].map(|id| Sent::Value(id, LEVELS[0].get()));
        assert_eq!(server.poll(1_000), start);
        LEVELS.iter().for_each(|level| level.set(level.get() + 1));
        let now = LEVELS[0].get();
        assert_eq!(
            server.poll(1_100),
            [2, 4].map(|id| Sent::Value(id, now)),
            "0 waits for its longer time"
        );
        assert_eq!(server.poll(1_500), [Sent::Value(0, now)]);
        assert_eq!(server.observe(1, &[], None).0, [0; 0]);
    }
}

/// Each entry that can't be observed is refused with its reason, the others are. A refused request changes nothing.
#[test]
fn what_cannot_be_observed_is_refused() {
    static LIMIT: Cell<u16> = Cell::new(5);
    static NAME: Cell<Text<8>> = Cell::new(Text::new());
    static LEVEL: Stream<u16, 8> = Stream::new();
    let mut app = registry("tank");
    app.property("limit", &LIMIT);
    app.property("name", &NAME);
    app.stream("level", &LEVEL);
    app.method("reset", || LIMIT.set(5));
    app.property("other", &LIMIT);
    let mut server = Server::new(app.freeze());

    let samples = ObserveMode::Samples {
        every: Micros::new(UNib32(1_000)),
        max_age: Micros::new(UNib32(10_000)),
    };
    let (observed, refused) = server.observe(
        1,
        &[
            (0, on_change(1)),
            (0, on_change(2)),
            (1, samples),
            (2, on_change(1)),
            (77, on_change(1)),
        ],
        None,
    );
    assert_eq!(observed, [0]);
    assert_eq!(
        refused,
        [
            (0, ObserveRefusal::Duplicate),
            (1, ObserveRefusal::ModeNotSupported),
            (2, ObserveRefusal::NotObservable),
            (77, ObserveRefusal::NoSuchIndex),
        ]
    );
    let too_many = [(0, on_change(1)); 6].map(|(id, mode)| ObserveEntry {
        index: ResourceIndex::new(UNib32(id)),
        mode,
    });
    let too_many = ObserveRequest {
        entries: RefVec::Slice { slice: &too_many },
        patch: false,
        budget: None,
    };
    let cfg = RefBox::new(&too_many);
    let refused = server.ask(1, &[], RequestKind::Observe { cfg });
    assert_eq!(refused, Err("Overloaded".to_owned()));
    let cfg = RefBox::new(&too_many);
    let below = server.ask(1, &[0], RequestKind::Observe { cfg });
    assert_eq!(below, Err("BadPath".to_owned()));
    assert_eq!(server.poll(1), [Sent::Value(0, 5)], "still observed");
}

/// A property is asked for its revision only when an update may be due: a source may need its whole value for it.
#[test]
fn a_revision_is_asked_when_it_decides() {
    struct Counted {
        value: Cell<u16>,
        asked: AtomicU32,
    }
    impl Source for Counted {
        fn shape(&self) -> Shape {
            self.value.shape()
        }
        fn limits(&self) -> Limits {
            Source::limits(&self.value)
        }
        fn read(&self, value: &mut BufWriter<'_>) -> Result<(), Refusal> {
            self.value.read(value)
        }
        fn write(&self, value: &[u8], limits: &Limits) -> Result<(), Refusal> {
            self.value.write(value, limits)
        }
        fn revision(&self) -> u16 {
            self.asked.fetch_add(1, Ordering::Relaxed);
            self.value.revision()
        }
    }
    static LIMIT: Counted = Counted {
        value: Cell::new(5),
        asked: AtomicU32::new(0),
    };
    let asked = || LIMIT.asked.swap(0, Ordering::Relaxed);
    let mut app = registry("tank");
    app.source("limit", &LIMIT);
    let mut server = Server::new(app.freeze());

    server.observe(1, &[(0, on_change(100))], None);
    assert_eq!(server.poll(1), [Sent::Value(0, 5)]);
    asked();
    LIMIT.value.set(6);
    for ms in 2..=100 {
        assert_eq!(server.poll(ms), []);
    }
    assert_eq!(asked(), 0, "nothing was due");
    assert_eq!(server.poll(101), [Sent::Value(0, 6)]);
    assert!(asked() > 0);

    let every = Micros::new(UNib32(5_000));
    server.observe(1, &[(0, ObserveMode::Periodic { every })], None);
    assert_eq!(server.poll(200), [Sent::Value(0, 6)]);
    asked();
    assert_eq!(server.poll(201), []);
    assert_eq!(asked(), 0, "a period doesn't look at changes");
}

/// When the answer to a request doesn't fit, nothing of it is done: what was observed before stays.
#[test]
fn an_answer_too_long_changes_nothing() {
    static A: Cell<u16> = Cell::new(1);
    static B: Cell<u16> = Cell::new(2);
    let mut app = registry("tank");
    app.property("a", &A);
    for name in ["b", "c", "d", "e", "f", "g", "h"] {
        app.property(name, &B);
    }
    let mut server = Server::new(app.freeze());
    server.observe(1, &[(0, on_change(1))], None);
    assert_eq!(server.poll(1), [Sent::Value(0, 1)]);

    let entries = Vec::from_iter((1..8).map(|id| ObserveEntry {
        index: ResourceIndex::new(UNib32(id)),
        mode: on_change(1_000),
    }));
    let request = ObserveRequest {
        entries: RefVec::Slice { slice: &entries },
        patch: false,
        budget: Some(Fixed::new(UNib32(64))),
    };
    let ask = |server: &mut Server| {
        let cfg = RefBox::new(&request);
        server.ask(1, &[], RequestKind::Observe { cfg })
    };
    server.reply_len = 16;
    assert_eq!(ask(&mut server), Err("ResponseSerFailed".to_owned()));
    assert_eq!(server.poll(10), [], "nothing new is observed");
    A.set(3);
    assert_eq!(server.poll(20), [Sent::Value(0, 3)], "still observed");

    server.reply_len = 256;
    ask(&mut server).expect("it fits");
    let ids = Vec::from_iter(server.poll(30).into_iter().map(|sent| match sent {
        Sent::Value(id, 2) => id,
        other => panic!("another value: {other:?}"),
    }));
    assert_eq!(ids[0], 1, "the others are observed now");
    A.set(4);
    assert!(!server.poll(40).contains(&Sent::Value(0, 4)), "no longer");
}

/// Two properties that change all the time share the budget evenly, and both end with their last value.
#[test]
fn updates_keep_to_the_budget() {
    static A: Cell<u16> = Cell::new(0);
    static B: Cell<u16> = Cell::new(0);
    const BUDGET: u32 = 500;
    let mut app = registry("tank");
    app.property("a", &A);
    app.property("b", &B);
    let mut server = Server::new(app.freeze());

    server.observe(1, &[(0, on_change(1)), (1, on_change(1))], Some(BUDGET));
    let mut counts = [0u32; 2];
    let mut last = [0; 2];
    let mut poll = |server: &mut Server, ms| {
        for sent in server.poll(ms) {
            let Sent::Value(id, value) = sent else {
                panic!("a batch: {sent:?}");
            };
            counts[id as usize] += 1;
            last[id as usize] = value;
        }
    };
    for ms in 0..1_000 {
        A.set(ms as u16);
        B.set(ms as u16);
        poll(&mut server, ms);
    }
    for ms in 1_000..1_100 {
        poll(&mut server, ms);
    }
    assert_eq!(last, [999, 999]);
    // an update is 5 bytes at least
    let sent = counts[0] + counts[1];
    assert!((20..BUDGET / 4).contains(&sent), "{counts:?}");
    assert!(counts[0].abs_diff(counts[1]) <= 2, "{counts:?}");
}

/// One stream under two names is a mistake of the registration: its items would be shared out among the two.
#[test]
fn a_stream_has_one_name() {
    static LEVEL: Stream<u16, 8> = Stream::new();
    static OTHER: Stream<u16, 8> = Stream::new();
    let mut app = registry("tank");
    app.stream("level", &LEVEL);
    app.stream("other", &OTHER);
    assert_eq!(app.error(), None);
    app.stream("height", &LEVEL);
    let error = app.error().expect("a mistake");
    let expected = (SetupErrorKind::DuplicateStream, "height");
    assert_eq!((error.kind, error.item), expected);
    let text = "the stream of `height` has another name already";
    assert_eq!(error.to_string(), text);
}

/// A stream of texts or enums is a mistake of the registration.
#[test]
fn only_numbers_are_streamed() {
    choice! {
        /// What the tank does.
        pub enum Mode { Fill, Drain }
    }
    struct Modes;
    impl StreamSource for Modes {
        fn shape(&self) -> Shape {
            <Mode as ww_registry::Value>::SHAPE
        }
        fn waiting(&self, _len_max: usize) -> ww_registry::stream::Batch {
            Default::default()
        }
        fn write(&self, _items: usize, _batch: &mut BufWriter<'_>) -> Result<(), ShrinkWrapError> {
            Ok(())
        }
        fn remove(&self, _batch: ww_registry::stream::Batch) {}
        fn clear(&self) -> u32 {
            0
        }
        fn dropped(&self) -> u32 {
            0
        }
    }
    let mut app = registry("tank");
    app.stream("modes", &Modes);
    let error = app.error().expect("a mistake");
    assert_eq!(
        (error.kind, error.item),
        (SetupErrorKind::Unsupported, "modes")
    );
}

fn number(value: u16) -> ValueOwned {
    ValueOwned::Numeric(NumericValue::U16(value))
}

/// Open the stream `name` as `ww stream` does.
pub async fn stream(
    bench: &Bench,
    name: &str,
    resume: Option<StreamCursor>,
) -> DynPositionedStream {
    let stream = bench.root().child(name).expect("a known stream");
    let opened = stream
        .positioned_stream(bench.cmd(), &[], AckMode::OnReceive, resume)
        .await;
    match opened.expect("the stream opens") {
        DynStreamOpen::Open { stream, .. } => *stream,
        DynStreamOpen::Rejected(error) => panic!("rejected: {error:?}"),
    }
}

/// Observe every property on change, as `ww observe` does.
pub async fn observe(bench: &Bench) -> DynObserver {
    let properties = bench.root().observable_properties().expect("a level");
    let modes = BTreeMap::from_iter(properties.iter().map(|(id, ..)| (*id, on_change(0))));
    let observer = bench.root().observe(bench.cmd(), modes).await;
    observer.expect("they are observed")
}

/// Wait until the observer is told `value` of `name`.
pub async fn until(observer: &mut DynObserver, name: &str, value: &ValueOwned) {
    loop {
        let update = observer.recv().await.expect("an update");
        if update.values.iter().any(|(n, v)| n == name && v == value) {
            return;
        }
    }
}

/// Pushes faster than any link end up as items or as gaps, in order, and none is missing. The stream's unit comes
/// from the device.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_client_counts_every_item() {
    static FAST: Stream<u16, 16> = Stream::new();
    static TEMPERATURE: Stream<Celsius, 16> = Stream::new();
    const LAST: u16 = 5_000;

    let mut app = registry("oven");
    app.stream("fast", &FAST)
        .batched(Millis::new(1))
        .doc("As fast as it goes.");
    app.stream("temperature", &TEMPERATURE)
        .batched(Millis::new(1));
    let bench = Bench::start("streams", app.freeze()).await;
    let doc = &bench.root().bundle().root.items[0].docs;
    assert_eq!(*doc, ["As fast as it goes."]);

    let mut temperature = stream(&bench, "temperature", None).await;
    assert!(TEMPERATURE.push(21.5));
    let warm = temperature.recv().await.expect("an item");
    let warm = DynQuantity::from_value(&warm, temperature.ty(), bench.root().bundle());
    assert_eq!(warm.expect("a unit").to_string(), "21.5 °C");

    let mut fast = stream(&bench, "fast", None).await;
    for x in 0..LAST {
        FAST.push(x);
    }
    let mut pushed = u64::from(LAST);
    while !FAST.push(LAST) {
        pushed += 1;
        tokio::task::yield_now().await;
    }
    let (mut next, mut lost, mut before) = (0, 0, None);
    loop {
        match fast.recv_event().await.expect("an event") {
            StreamEvent::Item { pos, value, .. } => {
                assert_eq!(pos, next);
                next += 1;
                let ValueOwned::Numeric(NumericValue::U16(value)) = value else {
                    panic!("no `u16`: {value:?}");
                };
                assert!(before.is_none_or(|before| before < value), "{value}");
                before = Some(value);
                if value == LAST {
                    break;
                }
            }
            StreamEvent::Gap {
                at, units, cause, ..
            } => {
                assert_eq!((at, cause), (next, Cause::Device));
                next += units;
                lost += units;
            }
            other => panic!("not from the device: {other:?}"),
        }
    }
    assert_eq!(next, pushed + 1);
    assert_eq!(lost, u64::from(FAST.dropped()));
}

/// An observer gets the last value of a burst without anything in the firmware, on an async server too, and a value
/// out of range is refused while the property is observed.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_client_observes_cells() {
    static SPEED: Cell<u16> = Cell::new(1);
    static LIMIT: Cell<u16> = Cell::new(50);

    let mut app = registry("fan");
    app.property("speed", &SPEED).read_only();
    app.property("limit", &LIMIT).range(10..=90);
    let bench = Bench::start("observed", app.freeze()).await;
    let mut observer = observe(&bench).await;
    until(&mut observer, "speed", &number(1)).await;
    for speed in 2..=1_000 {
        SPEED.set(speed);
    }
    until(&mut observer, "speed", &number(1_000)).await;

    let refused = refusal(bench.cmd(), 1, write_of(91u16)).await;
    assert_eq!(refused, "PropertyDesFailed");
    assert_eq!(LIMIT.get(), 50);
    assert_eq!(refusal(bench.cmd(), 1, write_of(90u16)).await, "");
    let limit = bench.root().child("limit").expect("a known property");
    let written = limit.read(bench.cmd()).await.expect("a read");
    until(&mut observer, "limit", &written).await;
}

/// Clients of an async server that leave without a word are forgotten once the next one is there: more of them come
/// and go than there is room for at once.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn lost_clients_make_room() {
    static LEVEL: Stream<u16, 8> = Stream::new();
    static LIMIT: Cell<u16> = Cell::new(5);
    let mut app = registry("tank");
    app.stream("level", &LEVEL).batched(Millis::new(1));
    app.property("limit", &LIMIT);
    let mut bench = Bench::start("streams_lost", app.freeze()).await;
    for client in 0..=CLIENTS_MAX {
        let value = u16::try_from(client).expect("a few");
        let mut level = stream(&bench, "level", None).await;
        assert!(LEVEL.push(value), "there is room");
        // a poll sent it, and with that forgot the client before
        while level.recv().await.expect("an item") != number(value) {}
        let mut observer = observe(&bench).await;
        until(&mut observer, "limit", &number(5)).await;
        bench = bench.reconnect().await;
        // only now: with the link up they would tell the device
        drop((level, observer));
    }
}

/// On a sketch: a stream opened twice goes on in the newer handle, and a client that comes back with its position gets
/// the items it missed counted. Another one starts from now.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_client_comes_back() {
    static LEVEL: Stream<u16, 8> = Stream::new();
    static LIMIT: Cell<u16> = Cell::new(5);

    let mut app = Sketch::new("tank");
    app.stream("level", &LEVEL).batched(Millis::new(1));
    app.property("limit", &LIMIT);
    let path = "run_time_registry/streams_back";
    let app = app.start(SimPort::new(path));
    assert_eq!(app.error(), None);
    let _interrupt = Interrupt::start(|| assert!(ww_sketch::poll(), "nothing else polls"));

    let bench = Bench::connect(path).await;
    let mut first = stream(&bench, "level", None).await;
    assert!(LEVEL.push(1));
    assert_eq!(first.recv().await.expect("an item"), number(1));
    let mut second = stream(&bench, "level", None).await;
    assert_eq!(second.session(), first.session());
    assert!(LEVEL.push(2));
    assert_eq!(second.recv().await.expect("an item"), number(2));
    let cursor = second.cursor().expect("a position");
    let mut observer = observe(&bench).await;
    until(&mut observer, "limit", &number(5)).await;
    drop((first, second, observer, bench));

    assert!(LEVEL.push(3) && LEVEL.push(4));
    LIMIT.set(6);
    let bench = Bench::connect(path).await;
    let mut resumed = stream(&bench, "level", Some(cursor)).await;
    assert_eq!(resumed.session(), Some(cursor.session.0));
    assert!(LEVEL.push(9), "three items at most wait");
    let mut missed = 0;
    let at = loop {
        match resumed.recv_event().await.expect("an event") {
            StreamEvent::Item { pos, value, .. } if value == number(9) => break pos,
            StreamEvent::Item { .. } => missed += 1,
            StreamEvent::Gap { units, .. } => missed += units,
            StreamEvent::Resumed { .. } => {}
            other => panic!("not from the device: {other:?}"),
        }
    };
    assert_eq!((missed, at), (2, cursor.pos.0 + 2));
    let mut observer = observe(&bench).await;
    until(&mut observer, "limit", &number(6)).await;
    drop((resumed, observer, bench));

    let bench = Bench::connect(path).await;
    let mut fresh = stream(&bench, "level", None).await;
    assert!(LEVEL.push(10));
    assert_eq!(fresh.recv().await.expect("an item"), number(10));
    drop((fresh, bench));
}
