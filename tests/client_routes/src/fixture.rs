//! The board serves every kind of route: asked directly, without a client.

use client_routes_api::{Mode, Reading, Sample};
use wire_weaver::prelude::*;
use wire_weaver::shrink_wrap::tail_bytes::TailBytes;
use wire_weaver::shrink_wrap::{Error as ShrinkWrapError, UVlq32, UVlq64};
use ww_client_server::builder::{RequestWriter, StreamKind};
use ww_client_server::observe::{ObserveEntry, ObserveMode, ObserveRequest};
use ww_client_server::stream::StreamCursor;
use ww_client_server::util::{Reply, RoutedKind, read_reply, read_routed};
use ww_client_server::{ResourceIndex, StreamSideband};
use ww_device::Instant;
use ww_si::{Micros, Millis};

use crate::device::{Board, Do};
use crate::harness::client::request;

/// The events a board sent.
#[derive(Default)]
struct Sent(Vec<Vec<u8>>);

impl EventOut for Sent {
    async fn send_with<F>(&mut self, mut ser: F) -> Result<(), SendError>
    where
        F: FnMut(&mut [u8]) -> Result<usize, ShrinkWrapError>,
    {
        let mut buf = [0; 512];
        let len = ser(&mut buf).map_err(SendError::Serialize)?;
        self.0.push(buf[..len].to_vec());
        Ok(())
    }
}

/// A board and what it sent.
struct Asked {
    board: Board,
    sent: Sent,
    now: u64,
}

impl Asked {
    fn new() -> Self {
        Self {
            board: Board::new(),
            sent: Sent::default(),
            now: 0,
        }
    }

    /// Sends a request, which must not fail when it has a number.
    async fn request(
        &mut self,
        seq: u32,
        path: &[ResourceIndex],
        kind: StreamKind,
        data: &impl SerializeShrinkWrap,
    ) {
        let mut buf = [0; 128];
        let mut wr =
            RequestWriter::to_stream(&mut buf, seq, Priority::NORMAL, path, &kind).unwrap();
        wr.data().write(data).unwrap();
        let request = wr.finish().unwrap().to_vec();
        let mut scratch = [0; 512];
        let origin = wire_weaver::CallContext::default();
        let reply = self
            .board
            .process_request_from(&origin, &request, &mut scratch, &mut self.sent, ())
            .await
            .unwrap();
        if seq != 0 {
            let (of, reply) = read_reply(reply).unwrap();
            assert!(of == seq && matches!(reply, Reply::Ran(_)), "{reply:?}");
        }
    }

    async fn open(&mut self, path: &[ResourceIndex], resume: Option<StreamCursor>, args: &[u8]) {
        let kind = StreamKind::Open {
            resume,
            max_age: None,
            raw: true,
        };
        self.request(1, path, kind, &TailBytes(args)).await;
    }

    async fn observe(&mut self, level: &[ResourceIndex], index: ResourceIndex, mode: ObserveMode) {
        let entries = [ObserveEntry { index, mode }];
        let request = ObserveRequest {
            entries: RefVec::Slice { slice: &entries },
            patch: true,
            budget: None,
        };
        self.request(1, level, StreamKind::Observe, &request).await;
    }

    async fn act(&mut self, what: Do) {
        let now = Instant::from_micros(self.now);
        self.board.act(what, now, &mut self.sent).await;
    }

    /// Lets 100 ms pass and gives what was sent since the last time, for `path`.
    async fn sent(&mut self, path: &[ResourceIndex]) -> Vec<(RoutedKind, Vec<u8>)> {
        for _ in 0..20 {
            self.now += 5_000;
            let now = Instant::from_micros(self.now);
            self.board.poll(now, &mut self.sent).await;
        }
        let events = std::mem::take(&mut self.sent.0);
        let of_path = events.iter().map(|event| {
            let routed = read_routed(event).expect("belongs to a route");
            assert!(
                routed
                    .path
                    .iter()
                    .map(Result::unwrap)
                    .eq(path.iter().copied())
            );
            let mut rest = routed.rest;
            let bytes = rest.read::<TailBytes>();
            (routed.kind, bytes.unwrap().0.to_vec())
        });
        of_path.collect()
    }
}

fn args(every: Millis<u16>) -> Vec<u8> {
    let mut buf = [0; 8];
    every.to_ww_bytes(&mut buf).unwrap().to_vec()
}

const SESSION: Option<StreamCursor> = Some(StreamCursor {
    session: UVlq32(7),
    pos: UVlq64(0),
});

#[tokio::test]
async fn the_board_serves_every_stream() {
    let mut asked = Asked::new();
    let every = args(Millis::new(10));
    let value = Reading::new(5);

    let path = request::readings::path();
    asked.open(&path, None, &every).await;
    asked.act(Do::Reading(value)).await;
    asked.act(Do::EndReadings).await;
    let kinds: Vec<_> = asked.sent(&path).await.into_iter().map(|e| e.0).collect();
    assert_eq!(kinds, [RoutedKind::Data, RoutedKind::Sideband]);

    let path = request::raw::path();
    asked.open(&path, None, &[]).await;
    asked.act(Do::Raw(vec![1, 2, 3])).await;
    assert_eq!(asked.sent(&path).await, [(RoutedKind::Data, vec![1, 2, 3])]);

    let path = request::channels::path(1u32);
    asked.open(&path, None, &[]).await;
    asked.act(Do::Channel(1, value)).await;
    assert_eq!(asked.sent(&path).await.len(), 1);

    let path = request::rx::path();
    asked.open(&path, None, &[]).await;
    asked.act(Do::Rx(vec![1])).await;
    asked.act(Do::LoseRx(4)).await;
    asked.act(Do::Rx(vec![2, 3])).await;
    let items = asked.sent(&path).await;
    assert!(items.iter().all(|(kind, _)| *kind == RoutedKind::Item));
    assert_eq!(items.len(), 2);

    let path = request::samples::path();
    asked.open(&path, None, &every).await;
    asked.act(Do::Samples(3)).await;
    let items = asked.sent(&path).await;
    assert!(items.len() >= 3, "{items:?}");
    let (kind, first) = &items[0];
    assert_eq!(*kind, RoutedKind::Item);
    let mut buf = [0; 16];
    let sample = Sample {
        nth: 0,
        value: Reading::new(0),
    };
    assert!(first.ends_with(sample.to_ww_bytes(&mut buf).unwrap()));

    let opened = ["readings", "raw", "channels", "rx", "samples"];
    assert_eq!(asked.board.handle.seen().opened, opened);
}

#[tokio::test]
async fn the_board_serves_every_observed_property() {
    let mut asked = Asked::new();
    let on_change = ObserveMode::OnChange {
        min: Micros::new(UNib32(1000)),
    };
    let samples = ObserveMode::Samples {
        every: Micros::new(UNib32(0)),
        max_age: Micros::new(UNib32(10_000)),
    };

    let [current] = request::current::path();
    let [mode] = request::mode::path();
    asked.observe(&[], mode, on_change).await;
    asked.sent(&[]).await;
    asked.act(Do::Mode(Mode::Run)).await;
    let updates = asked.sent(&[]).await;
    assert!(
        matches!(updates[..], [(RoutedKind::Update, _)]),
        "{updates:?}"
    );

    asked.observe(&[], current, samples).await;
    asked.sent(&[]).await;
    let taken = [1, 2, 3].map(Reading::new).to_vec();
    asked.act(Do::Current(taken)).await;
    let updates = asked.sent(&[]).await;
    assert!(!updates.is_empty() && updates.iter().all(|u| u.0 == RoutedKind::Update));

    let [axis, position] = request::axis::position::path(request::axis::path());
    asked.observe(&[axis], position, on_change).await;
    asked.sent(&[axis]).await;
    asked.act(Do::Position(-3)).await;
    asked.act(Do::Moving(true)).await;
    assert_eq!(asked.sent(&[axis]).await.len(), 1);
}

#[tokio::test]
async fn the_board_serves_every_sink() {
    let mut asked = Asked::new();
    let write = |pos| StreamKind::SinkWrite {
        units: None,
        pos: UVlq32(pos),
    };
    let path = request::image::path();
    asked.board.frees_image = false;
    asked.open(&path, SESSION, &[]).await;
    asked.request(0, &path, write(0), &TailBytes(&[1])).await;
    assert_eq!(asked.board.handle.seen().image, [1]);
    asked.act(Do::FreeImage(1)).await;
    let query = StreamSideband::Query {
        backfill: None,
        sent: UVlq64(1),
    };
    asked
        .request(0, &path, StreamKind::Sideband(query), &TailBytes(&[]))
        .await;
    asked.board.frees_image = true;
    asked.request(0, &path, write(1), &TailBytes(&[2])).await;
    assert_eq!(asked.board.handle.seen().image, [1, 2]);

    let path = request::points::path();
    asked.open(&path, SESSION, &[]).await;
    asked
        .request(0, &path, write(0), &TailBytes(&[1, 0, 2, 0]))
        .await;
    assert_eq!(asked.board.handle.seen().points.len(), 1);

    let path = request::log::path();
    asked
        .request(
            0,
            &path,
            StreamKind::Sideband(StreamSideband::Open),
            &TailBytes(&[]),
        )
        .await;
    let seen = asked.board.handle.seen().opened.clone();
    assert!(seen.contains(&"log"), "{seen:?}");
}
