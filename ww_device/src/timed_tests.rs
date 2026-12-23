//! Requests at a shared time on the blocking server (API-66), with clocks set by hand. The async server runs them
//! against the real host event loop in `tests/staged`.

extern crate std;
use core::cell::Cell;
use core::time::Duration;
use std::format;
use std::string::String;
use std::vec::Vec;

use wire_weaver::WireWeaverApiBackend;
use wire_weaver::shrink_wrap::{
    DeserializeShrinkWrap, Error as ShrinkWrapError, RefBox, RefVec, SerializeShrinkWrap, UVlq32,
    UVlq32Backfill,
};
use ww_client_server::timed::{AtQueue, SharedTime};
use ww_client_server::ww_si::origins::UnixMicros;
use ww_client_server::{Event, EventKind, PathKind, Priority, Request, RequestKind, resource_path};
use ww_link::{FullVersion, Kind, Message};
use ww_version::Version;

use crate::blocking;
use crate::link::LinkEvent;
use crate::tests::{Host, Packets, config, get_device_info, link_setup};
use crate::timed::TimedRequests;
use crate::{DownReason, Instant};

const PACKET: usize = 16;
/// The shared time when the device's own clock is at 0, µs: far above it, so that a mix-up shows.
const EPOCH: u64 = 1_700_000_000_000_000;

/// Records the paths it is called with, answers `Written`.
#[derive(Default)]
struct Journal(Vec<u32>);

impl WireWeaverApiBackend for Journal {
    type Medium = ();

    fn process_bytes<'a>(
        &mut self,
        _origin: &wire_weaver::CallContext,
        _out: &mut wire_weaver::BlockingEventQueue<'_>,
        _medium: (),
        data: &[u8],
        scratch: &'a mut [u8],
    ) -> Result<&'a [u8], ShrinkWrapError> {
        let request = Request::from_ww_bytes(data)?.at_once()?;
        let PathKind::Absolute { path } = &request.path_kind else {
            panic!("an absolute path");
        };
        if !matches!(request.kind, RequestKind::Commit) {
            return Err(ShrinkWrapError::EnumFutureVersionOrMalformedData);
        }
        self.0.push(path.iter().next().expect("one level")?.get().0);
        Event {
            seq: UVlq32(request.seq.0),
            result: Ok(EventKind::Written),
        }
        .to_ww_bytes(scratch)
    }

    fn version(&self) -> FullVersion<'_> {
        FullVersion::new("test_api", Version::new(0, 3, 1))
    }
}

/// The shared time `us` after [EPOCH].
pub(crate) fn shared(us: u64) -> UnixMicros<u64> {
    UnixMicros::from_raw(EPOCH + us)
}

/// A commit at the path `[seq]`, to run at the shared time `at`.
pub(crate) fn commit_at(seq: u32, at: u64) -> Vec<u8> {
    let request = Request {
        seq: UVlq32Backfill(0),
        priority: Priority::NORMAL.to_wire(),
        context: Default::default(),
        path_kind: PathKind::Absolute {
            path: RefVec::Slice {
                slice: &resource_path([seq]),
            },
        },
        kind: RequestKind::At {
            t: shared(at),
            kind: RefBox::new(&RequestKind::Commit),
        },
    };
    let mut buf = [0; 64];
    let len = request.to_ww_bytes(&mut buf).unwrap().len();
    Request::set_seq(&mut buf[..len], seq).unwrap().to_vec()
}

fn host() -> Host {
    Host {
        tx_buf: [0; 16],
        rx_buf: [0; 512],
    }
}

/// The seqs and kinds of the answers in `sent`, taken out of it.
fn answers(sent: &mut Packets) -> Vec<String> {
    let messages = host().messages(&core::mem::take(&mut sent.0));
    let data = messages.iter().filter(|(kind, _)| *kind == Kind::Data2);
    data.map(|(_, event)| {
        let event = Event::from_ww_bytes(event).unwrap();
        match event.result {
            Ok(kind) => format!("{} {kind:?}", event.seq.0),
            Err(error) => format!("{} {:?}", event.seq.0, error.kind),
        }
    })
    .collect()
}

/// Sends each request in packets of its own.
fn send<'a, Q: TimedRequests>(
    server: &mut blocking::Server<'a, &'a mut Packets, (), Q>,
    now: Instant,
    backend: &mut Journal,
    requests: &[Vec<u8>],
) {
    for bytes in requests {
        for packet in host().packets(&[Message::Data { channel: 0, bytes }]) {
            assert_eq!(server.on_packet(now, &packet, backend), None);
        }
    }
}

fn link_up<'a, Q: TimedRequests>(
    server: &mut blocking::Server<'a, &'a mut Packets, (), Q>,
    now: Instant,
    backend: &mut Journal,
) {
    server.on_transport_up(now);
    let version = FullVersion::new("test_api", Version::new(0, 3, 0));
    let mut event = None;
    for packet in host().packets(&[get_device_info(), link_setup(version)]) {
        event = server.on_packet(now, &packet, backend).or(event);
    }
    assert_eq!(event, Some(LinkEvent::Up));
}

/// Flushes what the server holds back, and reads it.
fn flushed<'a, Q: TimedRequests>(
    server: &mut blocking::Server<'a, &'a mut Packets, (), Q>,
    now: Instant,
) -> Vec<String> {
    server.sink(now).sink.flush().unwrap();
    answers(server.sink_mut())
}

/// Buffers and a server on them, with the queue given.
macro_rules! server {
    ($server:ident, $($with_timed:tt)*) => {
        let mut tx_frame = [0u8; PACKET];
        let mut rx = crate::RxBuffer::<PACKET, 128>::new();
        let (mut scratch, mut event_scratch) = ([0u8; 128], [0u8; 128]);
        let mut sent = Packets::default();
        let mut $server = blocking::Server::new(
            config(),
            &mut sent,
            &mut tx_frame,
            rx.assembly_buf(PACKET),
            &mut scratch,
            &mut event_scratch,
        )$($with_timed)*;
    };
}

#[test]
fn runs_when_the_shared_time_comes() {
    let time = Cell::new(SharedTime::Locked(shared(0)));
    let mut queue = AtQueue::<4, 32>::new();
    server!(server, .with_timed(&mut queue, || time.get()));
    let mut backend = Journal::default();
    let start = Instant::from_millis(10);
    link_up(&mut server, start, &mut backend);
    flushed(&mut server, start);
    assert_eq!(server.timed_timeout(), None);

    send(
        &mut server,
        start,
        &mut backend,
        &[commit_at(1, 400), commit_at(2, 200)],
    );
    assert!(backend.0.is_empty());
    let queued = flushed(&mut server, start);
    assert_eq!(queued.len(), 2);
    assert!(queued[0].starts_with("1 Queued"), "{queued:?}");
    assert!(queued[1].starts_with("2 Queued"), "{queued:?}");

    // the earlier of the two, on the server's own clock
    let at = start + Duration::from_micros(200);
    assert_eq!(server.timed_timeout(), Some(at));
    time.set(SharedTime::Locked(shared(199)));
    server.poll_timed(at, &mut backend);
    assert!(backend.0.is_empty());
    assert_eq!(server.timed_timeout(), Some(at + Duration::from_micros(1)));

    time.set(SharedTime::Holdover(shared(200)));
    server.poll_timed(at, &mut backend);
    assert_eq!(backend.0, [2]);
    assert_eq!(flushed(&mut server, at), ["2 Written"]);

    // one that arrives late runs at once, after what was due before it
    time.set(SharedTime::Locked(shared(500)));
    send(&mut server, at, &mut backend, &[commit_at(3, 450)]);
    assert_eq!(backend.0, [2, 1, 3]);
    assert_eq!(flushed(&mut server, at), ["1 Written", "3 Written"]);
    assert_eq!(server.timed_timeout(), None);
}

#[test]
fn a_lost_clock_drops_what_waits() {
    let time = Cell::new(SharedTime::Locked(shared(0)));
    let mut queue = AtQueue::<1, 32>::new();
    server!(server, .with_timed(&mut queue, || time.get()));
    let mut backend = Journal::default();
    let start = Instant::from_millis(10);
    link_up(&mut server, start, &mut backend);
    send(
        &mut server,
        start,
        &mut backend,
        &[commit_at(1, 200), commit_at(2, 200)],
    );
    let refused = flushed(&mut server, start);
    assert_eq!(refused.last().unwrap(), "2 AtQueueFull");

    time.set(SharedTime::Free);
    server.poll_timed(start + Duration::from_micros(200), &mut backend);
    send(&mut server, start, &mut backend, &[commit_at(3, 200)]);
    assert_eq!(
        flushed(&mut server, start),
        ["1 ClockNotLocked", "3 ClockNotLocked"]
    );
    assert!(backend.0.is_empty());
}

#[test]
fn a_lost_link_takes_its_requests_along() {
    let time = Cell::new(SharedTime::Locked(shared(0)));
    let mut queue = AtQueue::<4, 32>::new();
    server!(server, .with_timed(&mut queue, || time.get()));
    let mut backend = Journal::default();
    let start = Instant::from_millis(10);
    link_up(&mut server, start, &mut backend);
    send(&mut server, start, &mut backend, &[commit_at(1, 200)]);
    assert!(server.timed_timeout().is_some());
    let down = server.on_transport_down();
    assert_eq!(down, Some(LinkEvent::Down(DownReason::Transport)));
    assert_eq!(server.timed_timeout(), None);

    link_up(&mut server, start, &mut backend);
    time.set(SharedTime::Locked(shared(300)));
    server.poll_timed(start, &mut backend);
    assert!(backend.0.is_empty());
}

/// Without a queue the request is the dispatcher's, as any kind it doesn't know.
#[test]
fn without_a_queue_the_dispatcher_gets_it() {
    server!(server,);
    let mut backend = Journal::default();
    let start = Instant::from_millis(10);
    link_up(&mut server, start, &mut backend);
    assert_eq!(server.timed_timeout(), None);
    assert_eq!(server.poll_timed(start, &mut backend), None);
    flushed(&mut server, start);
    send(&mut server, start, &mut backend, &[commit_at(1, 200)]);
    assert!(backend.0.is_empty());
    assert_eq!(flushed(&mut server, start), ["1 ResponseSerFailed"]);
}
