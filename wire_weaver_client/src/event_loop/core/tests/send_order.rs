//! The order in which waiting requests go out (CLT-52).

use super::*;
use crate::event_loop::command::{ForwardTag, Forwarded, TestProgress};
use crate::event_loop::core::send_queue::OVERTAKES_MAX;

pub(super) type Done = oneshot::Receiver<Result<Vec<u8>, crate::Error>>;

/// A request of `priority` whose last byte is `n`.
pub(super) fn send(p: &mut Pair, now: Instant, priority: Priority, n: u8) -> Done {
    send_within(p, now, Duration::from_secs(1), priority, n)
}

/// [send] with a timeout.
pub(super) fn send_within(
    p: &mut Pair,
    now: Instant,
    timeout: Duration,
    priority: Priority,
    n: u8,
) -> Done {
    let (done_tx, done_rx) = oneshot::channel();
    p.cmd(
        now,
        Command::SendMessage {
            bytes: request_at(priority, &[1, n]),
            done_tx: Some((done_tx.into(), timeout)),
            trace: None,
        },
    );
    done_rx
}

/// The last bytes of the requests sent since the last look.
fn sent(p: &mut Pair) -> Vec<u8> {
    let last = |sent: Sent| *sent.payload.last().expect("not empty");
    p.take_sent().into_iter().map(last).collect()
}

/// A link that takes one request at a time, with request 0 in flight.
fn busy(now: Instant) -> (Pair, Done) {
    let mut p = Pair::new();
    connect(&mut p, now);
    p.tx.max_seq = 1;
    let first = send(&mut p, now, Priority::NORMAL, 0);
    assert_eq!(sent(&mut p), [0]);
    (p, first)
}

#[test]
fn waiting_requests_go_out_by_priority() {
    let now = Instant::now();
    let (mut p, first) = busy(now);
    let mut waiting = vec![first];
    for (priority, n) in [
        (Priority::NORMAL, 1),
        (Priority::LOWEST, 2),
        (Priority::URGENT, 3),
        (Priority::NORMAL, 4),
        (Priority::URGENT, 5),
    ] {
        waiting.push(send(&mut p, now, priority, n));
    }
    assert!(sent(&mut p).is_empty());
    for next in [3, 5, 1, 4, 2] {
        reply(&mut p, now, 1, &[0]);
        assert_eq!(sent(&mut p), [next]);
    }
    reply(&mut p, now, 1, &[0]);
    assert_eq!(p.tx.in_flight(), 0);
    for mut done in waiting {
        assert!(done.try_recv().unwrap().is_ok());
    }
}

#[test]
fn a_low_priority_request_does_not_starve() {
    let now = Instant::now();
    let (mut p, _first) = busy(now);
    let _low = send(&mut p, now, Priority::LOWEST, 200);
    let mut order = vec![];
    let mut urgent = vec![];
    for n in 1..=OVERTAKES_MAX + 1 {
        urgent.push(send(&mut p, now, Priority::URGENT, n));
        reply(&mut p, now, 1, &[0]);
        order.extend(sent(&mut p));
    }
    assert_eq!(order.last(), Some(&200));
    assert_eq!(order.len(), usize::from(OVERTAKES_MAX) + 1);
}

/// A waiting request that turns out too long fails by itself: the seq it took goes to the next one.
#[test]
fn a_waiting_request_that_fails_does_not_stall_the_rest() {
    let now = Instant::now();
    let (mut p, _first) = busy(now);
    let (done_tx, mut too_long) = oneshot::channel();
    p.cmd(
        now,
        Command::SendMessage {
            bytes: request_at(Priority::URGENT, &[0; 600]), // the device takes 512
            done_tx: Some((done_tx.into(), Duration::from_secs(1))),
            trace: None,
        },
    );
    let _next = send(&mut p, now, Priority::NORMAL, 1);
    reply(&mut p, now, 1, &[0]);
    assert!(matches!(
        too_long.try_recv().unwrap(),
        Err(crate::Error::MessageTooBig { .. })
    ));
    assert_eq!(sent(&mut p), [1]);
}

#[test]
fn requests_held_during_link_setup_go_out_by_priority() {
    let now = Instant::now();
    let mut p = Pair::new();
    connect_until_link_setup(&mut p, now);
    let _held = [
        send(&mut p, now, Priority::NORMAL, 1),
        send(&mut p, now, Priority::URGENT, 2),
        send(&mut p, now, Priority::NORMAL, 3),
    ];
    let token = p.tx.token();
    p.feed_from_device(now, &Message::LinkReady { token });
    assert_eq!(sent(&mut p), [2, 1, 3]);
}

/// A loopback test and a request, both asked for during link setup: the request waits for the test's end.
#[test]
fn a_held_loopback_test_keeps_holding_requests() {
    let now = Instant::now();
    let mut p = Pair::new();
    connect_until_link_setup(&mut p, now);
    let (progress_tx, mut progress_rx) = mpsc::unbounded_channel();
    p.cmd(
        now,
        Command::LoopbackTest {
            test_duration: Duration::from_millis(100),
            packet_size: Some(20),
            params: Default::default(),
            progress_tx,
        },
    );
    let _held = send(&mut p, now, Priority::URGENT, 1);
    let token = p.tx.token();
    p.feed_from_device(now, &Message::LinkReady { token });
    assert!(matches!(
        progress_rx.try_recv(),
        Ok(TestProgress::TestStarted("loopback"))
    ));
    assert_eq!(kinds(&p.take_sent()), [Kind::Loopback]);
}

/// Tags of the program that goes away, and one of a program that stays.
const GONE: std::ops::RangeInclusive<u64> = 10..=19;
const STAYS: u64 = 20;

fn forward(p: &mut Pair, now: Instant, tag: ForwardTag, n: u8) {
    p.cmd(
        now,
        Command::Forward {
            bytes: request_at(Priority::NORMAL, &[1, n]),
            tag,
            timeout: Duration::from_secs(1),
            check: None,
        },
    );
}

pub(super) fn forward_sink(p: &mut Pair, now: Instant) -> mpsc::UnboundedReceiver<Forwarded> {
    let (sink_tx, sink) = mpsc::unbounded_channel();
    let sink_tx = Box::new(sink_tx);
    p.cmd(now, Command::ForwardSink { sink: sink_tx });
    sink
}

/// The tags of the forwarded requests that failed as not sent.
fn failed(sink: &mut mpsc::UnboundedReceiver<Forwarded>) -> Vec<u64> {
    let mut tags = vec![];
    while let Ok(forwarded) = sink.try_recv() {
        match forwarded {
            Forwarded::Failed {
                tag,
                error: crate::Error::Disconnected,
            } => tags.push(tag),
            Forwarded::Reply { .. } => {}
            other => panic!("{other:?}"),
        }
    }
    tags.sort_unstable();
    tags
}

/// What a gone program asked for and still waits never reaches the device, another program's does, and what is sent
/// after the news (the end of its hold) goes out behind both.
#[test]
fn waiting_requests_of_a_gone_program_are_not_sent() {
    let now = Instant::now();
    let (mut p, _first) = busy(now);
    let mut sink = forward_sink(&mut p, now);
    forward(&mut p, now, ForwardTag::Answered(*GONE.start()), 1);
    forward(&mut p, now, ForwardTag::Answered(STAYS), 2);
    forward(&mut p, now, ForwardTag::Answered(*GONE.end()), 3);
    p.cmd(now, Command::ForwardGone { tags: GONE });
    let _end = send(&mut p, now, Priority::NORMAL, 4);
    assert_eq!(failed(&mut sink), [*GONE.start(), *GONE.end()]);

    for next in [2, 4] {
        reply(&mut p, now, 1, &[0]);
        assert_eq!(sent(&mut p), [next]);
    }
    reply(&mut p, now, 1, &[0]);
    assert!(sent(&mut p).is_empty());
    assert_eq!(failed(&mut sink), [] as [u64; 0]);
}

/// Holds back requests of both programs, answered or not, while one goes: only its answered one is reported.
fn hold_back_a_gone_program(p: &mut Pair, now: Instant) {
    let mut sink = forward_sink(p, now);
    forward(p, now, ForwardTag::Answered(*GONE.start()), 1);
    forward(p, now, ForwardTag::Unanswered(*GONE.end()), 2);
    forward(p, now, ForwardTag::Unanswered(STAYS), 3);
    forward(p, now, ForwardTag::Answered(STAYS), 4);
    p.cmd(now, Command::ForwardGone { tags: GONE });
    assert_eq!(failed(&mut sink), [*GONE.start()]);
}

#[test]
fn requests_held_in_a_pause_go_with_their_program() {
    let now = Instant::now();
    let mut p = Pair::new();
    connect(&mut p, now);
    assert!(p.tx.pause(now), "the link is up");
    hold_back_a_gone_program(&mut p, now);
    let _end = send(&mut p, now, Priority::NORMAL, 5);

    p.tx.resume(now);
    p.settle(now);
    assert_eq!(sent(&mut p), [3, 4, 5]);
}

#[test]
fn requests_held_during_link_setup_go_with_their_program() {
    let now = Instant::now();
    let mut p = Pair::new();
    connect_until_link_setup(&mut p, now);
    hold_back_a_gone_program(&mut p, now);
    let _end = send(&mut p, now, Priority::NORMAL, 5);

    let token = p.tx.token();
    p.feed_from_device(now, &Message::LinkReady { token });
    assert_eq!(sent(&mut p), [3, 4, 5]);
}

/// A request the device has goes on: its answer still comes to the sink.
#[test]
fn a_sent_request_of_a_gone_program_is_answered() {
    let now = Instant::now();
    let mut p = Pair::new();
    connect(&mut p, now);
    let mut sink = forward_sink(&mut p, now);
    forward(&mut p, now, ForwardTag::Answered(*GONE.start()), 1);
    assert_eq!(sent(&mut p), [1]);
    p.cmd(now, Command::ForwardGone { tags: GONE });
    reply(&mut p, now, 1, &[0]);
    let answer = sink.try_recv().expect("the answer");
    assert!(
        matches!(answer, Forwarded::Reply { tag, last: true, .. } if tag == *GONE.start()),
        "{answer:?}"
    );
}
