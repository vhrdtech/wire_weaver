//! The order in which waiting requests go out (CLT-52).

use super::*;
use crate::event_loop::command::TestProgress;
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
