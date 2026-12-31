//! What a device's messages may grow on the host (CLT-126): each way is bounded, and a device past a bound that no
//! honest one reaches loses its link. The clock is tokio's, paused, and never advanced: only messages count.

use super::*;
use crate::client::positioned::{PositionedConfig, Shared};
use crate::event_loop::command::{
    ForwardSink, Forwarded, LoopbackParams, StreamOpenHook, TestProgress,
};
use crate::event_loop::event_queue::event_queue;
use crate::event_loop::event_queue::{EventReceiver, EventSender, bulk_queue, events_max};
use crate::{AckMode, DEFAULT_STREAM_QUEUE_BYTES, DEFAULT_WINDOW, Overrun, RawStreamEvent};
use wire_weaver::shrink_wrap::tail_bytes::TailBytes;
use wire_weaver::shrink_wrap::{RefVec, SerializeShrinkWrap, UVlq32, UVlq64};
use ww_client_server::{Event, EventKind, PathKindOwned, ResourceIndex, StreamSideband};
use ww_stream::{Opened, StreamHead};

const STREAM: u32 = 3;

fn path() -> Vec<ResourceIndex> {
    ww_client_server::resource_path([STREAM]).to_vec()
}

fn up() -> (Pair, Instant) {
    let now = now();
    let mut p = Pair::new();
    let mut connected = connect(&mut p, now);
    assert!(connected.try_recv().expect("answered").result.is_ok());
    (p, now)
}

/// The device sends an event with `seq`.
fn event(p: &mut Pair, now: Instant, seq: u32, kind: EventKind<'_>) {
    let event = Event {
        seq: UVlq32(seq),
        result: Ok(kind),
    };
    let mut buf = [0u8; 256];
    let bytes = event.to_ww_bytes(&mut buf).expect("fits");
    // not `feed_from_device`: a test may hold back what rx tells tx
    let mut scratch = [0u8; 256];
    let message = Message::Data { channel: 2, bytes };
    let (kind, message) = message.encode(&mut scratch).expect("fits");
    p.rx.handle(now, RxInput::Message { kind, message });
}

fn sideband(p: &mut Pair, now: Instant, sideband: StreamSideband) {
    let path = path();
    let path = RefVec::Slice { slice: &path };
    event(p, now, 0, EventKind::StreamSideband { path, sideband });
}

fn data(p: &mut Pair, now: Instant, data: &[u8]) {
    let path = path();
    let path = RefVec::Slice { slice: &path };
    let data = TailBytes(data);
    event(p, now, 0, EventKind::StreamData { path, data });
}

/// What rx told tx while tx waits in a write.
fn held(p: &mut Pair) -> Vec<ToTx> {
    std::iter::from_fn(|| p.rx.poll_output())
        .filter_map(|out| match out {
            RxOutput::ToTx(msg) => Some(msg),
            RxOutput::Exit => None,
        })
        .collect()
}

/// The error the event loop ended with.
fn overrun(p: &mut Pair) -> Overrun {
    assert!(p.rx_exited, "the link is up");
    let result = p.tx_exit.take().expect("tx exited too");
    match result.expect_err("an error").downcast() {
        Ok(crate::Error::DeviceOverrun(overrun)) => overrun,
        other => panic!("{other:?}"),
    }
}

fn listen(p: &mut Pair, now: Instant, queue: (EventSender, EventReceiver)) -> EventReceiver {
    let (registered_tx, _registered) = oneshot::channel();
    let listen = Command::OnStreamEvent {
        path_kind: Box::new(PathKindOwned::Absolute { path: path() }),
        stream_event_tx: queue.0,
        registered_tx,
        sink: None,
        mount: Default::default(),
    };
    p.cmd(now, listen);
    queue.1
}

#[tokio::test(start_paused = true)]
async fn sideband_of_a_stream_nobody_reads_ends_the_link() {
    let (mut p, now) = up();
    let _unread = listen(&mut p, now, event_queue(DEFAULT_STREAM_QUEUE_BYTES));
    let limit = events_max(DEFAULT_STREAM_QUEUE_BYTES, size_of::<RawStreamEvent>());
    // `Connected` took a place
    for _ in 1..limit {
        sideband(&mut p, now, StreamSideband::FrameSync);
    }
    p.settle(now);
    assert!(!p.rx_exited, "within the bound");
    for _ in 0..2 {
        sideband(&mut p, now, StreamSideband::FrameSync);
    }
    p.settle(now);
    let path = vec![STREAM];
    assert_eq!(overrun(&mut p), Overrun::StreamFlood { path, limit });
}

/// A device that delimits its frames with sideband, and a program that reads none of them for far longer than the
/// queue holds.
#[tokio::test(start_paused = true)]
async fn slow_reader_of_an_honest_device_keeps_the_link() {
    let (mut p, now) = up();
    let queue_bytes = 1024;
    let mut events = listen(&mut p, now, event_queue(queue_bytes));
    let limit = events_max(queue_bytes, size_of::<RawStreamEvent>());
    for _ in 0..limit {
        data(&mut p, now, &[7; 16]);
        sideband(&mut p, now, StreamSideband::FrameSync);
    }
    p.settle(now);
    assert!(!p.rx_exited && p.tx_exit.is_none(), "the link is up");
    assert!(events.dropped() >= (limit - queue_bytes / 16) as u64);

    // it reads again, and gets what comes from then on
    while events.try_recv().is_ok() {}
    data(&mut p, now, &[8]);
    let got: Vec<_> = std::iter::from_fn(|| events.try_recv().ok()).collect();
    assert_eq!(got.last(), Some(&RawStreamEvent::Data(vec![8])));
}

/// Introspection data comes through a queue that drops nothing.
#[tokio::test(start_paused = true)]
async fn introspection_data_past_its_total_ends_the_link() {
    let (mut p, now) = up();
    let mut events = listen(&mut p, now, bulk_queue(100));
    for _ in 0..10 {
        data(&mut p, now, &[0; 10]);
        while events.try_recv().is_ok() {}
    }
    p.settle(now);
    assert!(!p.rx_exited, "within the bound");
    data(&mut p, now, &[0]);
    p.settle(now);
    let path = vec![STREAM];
    assert_eq!(overrun(&mut p), Overrun::StreamFlood { path, limit: 100 });
}

fn echo(p: &mut Pair, now: Instant) {
    let echo = Message::DeviceLoopback {
        repeat: 0,
        seq: 9,
        data: &[0; 8],
    };
    let mut scratch = [0u8; 32];
    let (kind, message) = echo.encode(&mut scratch).expect("fits");
    p.rx.handle(now, RxInput::Message { kind, message });
}

#[tokio::test(start_paused = true)]
async fn loopback_answers_without_a_test_are_not_passed_on() {
    let (mut p, now) = up();
    for _ in 0..1000 {
        echo(&mut p, now);
    }
    assert!(held(&mut p).is_empty());
    assert!(!p.rx_exited);
}

#[tokio::test(start_paused = true)]
async fn loopback_answers_a_test_did_not_ask_for_end_the_link() {
    let (mut p, now) = up();
    let (progress_tx, _progress) = mpsc::unbounded_channel::<TestProgress>();
    let params = LoopbackParams::default();
    let window = params.batches_in_flight * params.rx_batch;
    let test = Command::LoopbackTest {
        test_duration: Duration::from_secs(1),
        packet_size: Some(16),
        params: Box::new(params),
        progress_tx,
    };
    p.cmd(now, test);
    // the first stage asks for one answer at a time
    for _ in 0..=window {
        echo(&mut p, now);
    }
    let passed_on = held(&mut p);
    let is_echo = |msg: &ToTx| matches!(msg, ToTx::Loopback { .. });
    assert!(passed_on.iter().all(is_echo), "nothing else is told");
    assert_eq!(passed_on.len(), 1);
    assert!(!p.rx_exited, "within the bound");
    echo(&mut p, now);
    p.settle(now);
    assert_eq!(overrun(&mut p), Overrun::Loopback { limit: window });
}

#[tokio::test(start_paused = true)]
async fn repeated_queued_is_told_once() {
    let (mut p, now) = up();
    let _answer = send_order::send(&mut p, now, Priority::NORMAL, 1);
    let queued = || EventKind::Queued {
        wait: ww_si::Millis::new(UVlq32(100)),
    };
    for _ in 0..1000 {
        event(&mut p, now, 1, queued());
    }
    assert!(matches!(held(&mut p)[..], [ToTx::Received(1)]));
}

/// An open reliable stream with this window.
fn reliable(p: &mut Pair, now: Instant, window: u32) -> std::sync::Arc<Shared> {
    let config = PositionedConfig {
        delivery: ww_self::Delivery::Reliable,
        ack_mode: AckMode::OnReceive,
        window,
        queue_bytes: DEFAULT_STREAM_QUEUE_BYTES,
        max_age_us: None,
        compression: false,
    };
    let shared = Shared::new(path(), config);
    let (done_tx, _done) = oneshot::channel();
    let hook = StreamOpenHook {
        shared: shared.clone(),
        resume: None,
        is_open: |_| true,
        raw_reopen: None,
    };
    let open = Command::OpenStream {
        bytes: request(&[1]),
        done_tx: done_tx.into(),
        timeout: Duration::from_secs(1),
        hook: Box::new(hook),
    };
    p.cmd(now, open);
    let opened = Opened {
        session: 1,
        oldest: 0,
        live_from: 0,
        resume_from: None,
    };
    let mut buf = [0u8; 64];
    let bytes = opened.to_wire(&[]).to_ww_bytes(&mut buf);
    let data = TailBytes(bytes.expect("fits"));
    event(p, now, 1, EventKind::Value { data });
    p.settle(now);
    assert!(shared.lock().attached, "the stream is open");
    p.take_sent();
    shared
}

#[tokio::test(start_paused = true)]
async fn repeated_queries_are_answered_once_while_a_write_waits() {
    let (mut p, now) = up();
    let _stream = reliable(&mut p, now, 1024);
    for _ in 0..1000 {
        let query = StreamSideband::Query {
            sent: UVlq64(0),
            backfill: None,
        };
        sideband(&mut p, now, query);
    }
    let answers = held(&mut p);
    assert!(matches!(answers[..], [ToTx::StreamAnswer(_)]));
    // tx goes on: the queries that came meanwhile get one answer
    for answer in answers {
        p.tx.handle(now, TxInput::FromRx(answer));
    }
    p.settle(now);
    assert_eq!(p.take_sent().len(), 2);
}

#[tokio::test(start_paused = true)]
async fn reliable_stream_past_its_window_ends_the_link() {
    let (mut p, now) = up();
    let stream = reliable(&mut p, now, 1024);
    let window = DEFAULT_WINDOW as usize;
    let item = [0; 128];
    let mut pos = 0;
    let mut send = |p: &mut Pair| {
        let path = path();
        let path = RefVec::Slice { slice: &path };
        let head = StreamHead::at(pos);
        let data = TailBytes(&item);
        event(p, now, 0, EventKind::StreamItem { path, head, data });
        pos += 1;
    };
    for _ in 0..window / item.len() {
        send(&mut p);
    }
    p.settle(now);
    assert!(!p.rx_exited, "within the bound");
    assert!(stream.lock().attached);
    send(&mut p);
    p.settle(now);
    let path = vec![STREAM];
    assert_eq!(overrun(&mut p), Overrun::ReliableWindow { path, window });
}

/// A forward sink that takes two messages, and says what overrun it heard of.
struct FullAfterTwo(u32, mpsc::UnboundedSender<Overrun>);

impl ForwardSink for FullAfterTwo {
    fn forward(&mut self, _: Forwarded) -> Result<(), Overrun> {
        self.0 += 1;
        match self.0 {
            ..=2 => Ok(()),
            _ => Err(Overrun::HubFlood { limit: 2 }),
        }
    }

    fn overrun(&mut self, overrun: &Overrun) {
        self.1.send(overrun.clone()).expect("the test listens");
    }
}

/// The hub's side (SRV-113): the sink's bound ends the link, for each kind of message, and the sink hears it.
#[tokio::test(start_paused = true)]
async fn device_that_overruns_the_forward_sink_loses_the_link() {
    let echo = |p: &mut Pair, now| {
        let mut buf = [0; 64];
        let echo = Message::DeviceLoopback {
            repeat: 0,
            seq: 1,
            data: &[],
        };
        let (kind, message) = echo.encode(&mut buf).expect("fits");
        p.rx.handle(now, RxInput::Message { kind, message });
    };
    let event = |p: &mut Pair, now| data(p, now, &[1]);
    let sends: [fn(&mut Pair, Instant); 2] = [event, echo];
    for send in sends {
        let (mut p, now) = up();
        let (heard_tx, mut heard) = mpsc::unbounded_channel();
        let sink = Box::new(FullAfterTwo(0, heard_tx));
        p.cmd(now, Command::ForwardSink { sink });
        for _ in 0..2 {
            send(&mut p, now);
        }
        p.settle(now);
        assert!(!p.rx_exited, "within the bound");
        send(&mut p, now);
        p.settle(now);
        let why = Overrun::HubFlood { limit: 2 };
        assert_eq!(overrun(&mut p), why);
        assert_eq!(heard.try_recv().ok(), Some(why.clone()));
        let error = crate::Error::DeviceOverrun(why.clone()).into();
        let gap = crate::GapReason::from_error(&error);
        assert_eq!(gap, crate::GapReason::DeviceOverrun(Some(why)));
    }
}
