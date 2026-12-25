//! What `poll_properties` does with a message the link does not take: one refused by a busy link is sent later, one longer
//! than the link takes is dropped (SRV-118). The server is polled directly, with a sink that refuses.

use super::{new_server, server};
use wire_weaver::prelude::*;
use wire_weaver::{CallContext, EventWriter, MessageSink, SerializedEvent};
use ww_client_server::observe::{ObserveEntry, ObserveMode, ObserveRequest};
use ww_client_server::{Event, EventKind, PathKind, Request, RequestKind, resource_path};
use ww_si::Micros;

const SECOND: u64 = 1_000_000;
/// The pause after a refused send.
const PAUSE: u64 = 10_000;

/// Takes messages of up to `limit` bytes, none while busy.
struct Link {
    is_busy: bool,
    limit: usize,
    sent: Vec<Vec<u8>>,
}

impl MessageSink for Link {
    async fn send(&mut self, event: SerializedEvent<'_>) -> Result<(), ()> {
        if self.is_busy || event.bytes().len() > self.limit {
            return Err(());
        }
        self.sent.push(event.bytes().to_vec());
        Ok(())
    }

    fn max_message_len(&self) -> usize {
        self.limit
    }
}

struct Bench<'s> {
    server: server::Server,
    out: EventWriter<'s, Link>,
}

impl<'s> Bench<'s> {
    /// The title of player 5 is observed, and its first value was sent.
    fn new(scratch: &'s mut [u8]) -> Self {
        let link = Link {
            is_busy: false,
            limit: 64,
            sent: vec![],
        };
        let mut bench = Bench {
            server: new_server(),
            out: EventWriter::new(link, scratch),
        };
        bench.observe(&[0]);
        assert_eq!(bench.poll(0), (Ok(()), 1));
        assert_eq!(bench.next_wake(0), None);
        bench
    }

    /// Observe the properties `indices` of the playback of player 5.
    fn observe(&mut self, indices: &[u32]) {
        let entry = |&index: &u32| ObserveEntry {
            index: ww_client_server::ResourceIndex::new(UNib32(index)),
            mode: ObserveMode::OnChange {
                min: Micros::new(UNib32(1_000)),
            },
        };
        let entries: Vec<_> = indices.iter().map(entry).collect();
        let cfg = ObserveRequest {
            entries: RefVec::Slice { slice: &entries },
            patch: false,
            budget: None,
        };
        // media.players[5].playback
        let path = resource_path([1, 0, 5, 1]);
        let request = Request {
            seq: UVlq32Backfill(1),
            priority: ww_client_server::Priority::NORMAL.to_wire(),
            context: None,
            path_kind: PathKind::Absolute {
                path: RefVec::Slice { slice: &path },
            },
            kind: RequestKind::Observe {
                cfg: RefBox::new(&cfg),
            },
        };
        let mut buf = [0u8; 128];
        let request = request.to_ww_bytes(&mut buf).unwrap();
        let mut scratch = [0u8; 256];
        let origin = CallContext::new(1);
        let answer =
            self.server
                .process_request_from(&origin, request, &mut scratch, &mut self.out, ());
        let answer = futures_lite::future::block_on(answer).unwrap();
        let answer = Event::from_ww_bytes(answer).unwrap();
        assert!(answer.result.is_ok(), "{answer:?}");
    }

    fn set_title(&mut self, title: &str) {
        self.server.players[0].1 = title.into();
        self.server
            .mark_changed_media_players_playback_title(resource_path([5]));
    }

    /// One poll: its result and how many messages it sent.
    fn poll(&mut self, now: u64) -> (Result<(), wire_weaver::SendError>, usize) {
        let before = self.out.sink.sent.len();
        let mut buf = [0u8; 256];
        let poll = self
            .server
            .poll_properties(&mut self.out, (), now, &mut buf);
        let result = futures_lite::future::block_on(poll);
        (result, self.out.sink.sent.len() - before)
    }

    fn next_wake(&mut self, now: u64) -> Option<u64> {
        self.server.observe.next_wake(now)
    }

    /// The missed count of the last message, an update that carries `text`.
    fn last_missed(&self, text: &str) -> Option<u32> {
        let bytes = self.out.sink.sent.last().unwrap();
        let Ok(EventKind::PropertyUpdate { missed, .. }) =
            Event::from_ww_bytes(bytes).unwrap().result
        else {
            panic!("not an update: {bytes:?}");
        };
        let carried = text.is_empty() || bytes.windows(text.len()).any(|w| w == text.as_bytes());
        assert!(carried, "{bytes:?} without {text}");
        missed.map(|m| m.get().0)
    }
}

const REFUSED: Result<(), wire_weaver::SendError> = Err(wire_weaver::SendError::Sink);

/// A link that was busy gets the newest value once it takes messages again.
#[test]
fn busy_link_gets_the_newest_value_later() {
    let mut scratch = [0u8; 256];
    let mut b = Bench::new(&mut scratch);
    b.set_title("on");
    b.out.sink.is_busy = true;
    let now = SECOND;
    assert_eq!(b.poll(now), (REFUSED, 0));
    assert_eq!(b.next_wake(now), Some(now + PAUSE));
    b.set_title("off");
    b.out.sink.is_busy = false;
    assert_eq!(b.poll(now + PAUSE), (Ok(()), 1));
    b.last_missed("off");
    assert_eq!(b.next_wake(now + PAUSE), None);
}

/// The pause grows while the link is down, and a host that is back gets the newest value at once.
#[test]
fn host_that_is_back_gets_the_newest_value_at_once() {
    let mut scratch = [0u8; 256];
    let mut b = Bench::new(&mut scratch);
    b.set_title("on");
    b.out.sink.is_busy = true;
    let mut now = SECOND;
    for _ in 0..10 {
        assert_eq!(b.poll(now), (REFUSED, 0));
        now = b.next_wake(now).expect("tried again");
    }
    assert_eq!(b.poll(now), (REFUSED, 0));
    assert_eq!(b.next_wake(now), Some(now + SECOND), "the longest pause");
    b.set_title("off");
    b.out.sink.is_busy = false;
    b.server.observe.link_up();
    assert_eq!(b.next_wake(now), Some(now));
    assert_eq!(b.poll(now), (Ok(()), 1));
    b.last_missed("off");
}

/// A value longer than the link takes is refused once and counted once, then shorter ones go out.
#[test]
fn update_over_the_limit_is_dropped() {
    let mut scratch = [0u8; 256];
    let mut b = Bench::new(&mut scratch);
    b.set_title(&"long ".repeat(20));
    assert_eq!(b.poll(SECOND), (REFUSED, 0));
    b.set_title("short");
    assert_eq!(b.poll(2 * SECOND), (Ok(()), 1));
    assert_eq!(b.last_missed("short"), Some(1));
    assert_eq!(b.next_wake(2 * SECOND), None);

    // it is not tried again: only the count goes
    b.set_title(&"long ".repeat(20));
    assert_eq!(b.poll(3 * SECOND), (REFUSED, 0));
    assert_eq!(b.poll(4 * SECOND), (Ok(()), 1));
    assert_eq!(b.last_missed(""), Some(1));
    assert_eq!(b.next_wake(4 * SECOND), None);
}

/// A value longer than the link takes does not keep back the others of its level.
#[test]
fn value_beside_one_over_the_limit_is_sent() {
    let mut scratch = [0u8; 256];
    let mut b = Bench::new(&mut scratch);
    b.set_title(&"long ".repeat(20));
    // the first values of `title` and `is_paused`
    b.observe(&[0, 2]);
    let (mut refused, mut sent) = (0, 0);
    let mut now = SECOND;
    while b.next_wake(now) == Some(now) {
        let (result, n) = b.poll(now);
        refused += usize::from(result == REFUSED);
        sent += n;
        now += 1;
        assert!(refused + sent < 10, "sent again and again");
    }
    assert_eq!((refused, sent), (1, 1));
    assert_eq!(b.last_missed(""), Some(1), "the long one");
    assert_eq!(b.next_wake(now), None);
}

/// The end of a removed element is told once the link takes it, with a pause between the tries.
#[test]
fn refused_end_of_an_element_is_told_later() {
    let mut scratch = [0u8; 256];
    let mut b = Bench::new(&mut scratch);
    b.server.element_removed_media_players(resource_path([5]));
    b.out.sink.is_busy = true;
    let mut now = SECOND;
    assert_eq!(b.next_wake(now), Some(now), "at once");
    for pause in [PAUSE, 2 * PAUSE, 4 * PAUSE] {
        assert_eq!(b.poll(now), (REFUSED, 0));
        assert_eq!(b.next_wake(now), Some(now + pause));
        now += pause;
    }
    b.out.sink.is_busy = false;
    assert_eq!(b.poll(now), (Ok(()), 1));
    let closed = Event::from_ww_bytes(b.out.sink.sent.last().unwrap()).unwrap();
    assert!(
        matches!(closed.result, Ok(EventKind::StreamSideband { .. })),
        "{closed:?}"
    );
    assert_eq!(b.next_wake(now), None);
    assert_eq!(b.poll(now + PAUSE), (Ok(()), 0), "told once");
}
