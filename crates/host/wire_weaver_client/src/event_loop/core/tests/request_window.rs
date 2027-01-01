//! Requests in flight kept to the frames a device's receive FIFO holds (TR-37).

use super::send_order::{forward_sink, send, send_within};
use super::*;
use crate::event_loop::command::{ForwardTag, Forwarded};

/// Longer than the timeout of [send].
const LONG: Duration = Duration::from_secs(5);

/// A medium with frames of 8 bytes.
fn frames_of(request: &[u8]) -> usize {
    request.len().div_ceil(8)
}

/// A link to a device that takes `rx_frames` frames of requests at a time.
fn limited(now: Instant, rx_frames: u8) -> Pair {
    limited_with(now, rx_frames, false)
}

/// [limited], of a device that reads request contexts and so `Cancel` when `request_context`.
fn limited_with(now: Instant, rx_frames: u8, request_context: bool) -> Pair {
    let mut p = Pair::new();
    p.tx.set_frames_of(Some(frames_of));
    connect_until_link_setup_with(&mut p, now, rx_frames, request_context);
    let token = p.tx.token();
    p.feed_from_device(now, &Message::LinkReady { token });
    p
}

/// The last bytes of the requests sent since the last look, without pings.
fn requests(p: &mut Pair) -> Vec<u8> {
    p.take_sent()
        .into_iter()
        .filter(|sent| sent.kind == Kind::Data0)
        .map(|sent| *sent.payload.last().expect("not empty"))
        .collect()
}

#[test]
fn requests_wait_for_room_at_the_device() {
    let now = Instant::now();
    let mut p = limited(now, 2);
    let _waiting = [1, 2, 3, 4].map(|n| send(&mut p, now, Priority::NORMAL, n));
    assert_eq!(requests(&mut p), [1, 2]);
    reply(&mut p, now, 2, &[0]);
    assert_eq!(requests(&mut p), [3]);
    // the most urgent one gets the next room
    let _urgent = send(&mut p, now, Priority::URGENT, 5);
    assert!(requests(&mut p).is_empty());
    reply(&mut p, now, 1, &[0]);
    assert_eq!(requests(&mut p), [5]);
    // the seqs go on without gaps: 3 was the third request's, 4 the urgent one's
    reply(&mut p, now, 4, &[0]);
    assert_eq!(requests(&mut p), [4]);
}

#[test]
fn a_device_that_names_no_room_gets_all_requests() {
    let now = Instant::now();
    let mut p = limited(now, 0);
    let _waiting = [1, 2, 3, 4].map(|n| send(&mut p, now, Priority::NORMAL, n));
    assert_eq!(requests(&mut p), [1, 2, 3, 4]);
}

/// A request longer than the room goes once nothing else is in flight, and nothing goes next to it.
#[test]
fn a_long_request_goes_alone() {
    let now = Instant::now();
    let mut p = limited(now, 2);
    let _first = send(&mut p, now, Priority::NORMAL, 1);
    let (done_tx, _long) = oneshot::channel();
    p.cmd(
        now,
        Command::SendMessage {
            bytes: request_at(Priority::URGENT, &[2; 40]),
            done_tx: Some((done_tx.into(), Duration::from_secs(1))),
            trace: None,
        },
    );
    let _last = send(&mut p, now, Priority::NORMAL, 3);
    assert_eq!(requests(&mut p), [1]);
    reply(&mut p, now, 1, &[0]);
    assert_eq!(requests(&mut p), [2]);
    reply(&mut p, now, 2, &[0]);
    assert_eq!(requests(&mut p), [3]);
}

/// A request that timed out leaves its room, though its seq stays in use for a late answer.
#[test]
fn a_timed_out_request_gives_its_room_back() {
    let now = Instant::now();
    let mut p = limited(now, 1);
    let mut lost = send(&mut p, now, Priority::NORMAL, 1);
    let _next = send_within(&mut p, now, LONG, Priority::NORMAL, 2);
    assert_eq!(requests(&mut p), [1]);
    p.timers(now + Duration::from_secs(1));
    assert!(matches!(
        lost.try_recv().unwrap(),
        Err(crate::Error::Timeout)
    ));
    assert_eq!(requests(&mut p), [2]);
    assert_eq!(p.tx.in_flight(), 2);
}

/// A hub forwards a request with a timeout longer than any caller's. One that is lost on the way keeps the next one back
/// for a short time only, and its late answer still goes to who asked.
#[test]
fn a_lost_forwarded_request_gives_its_room_back() {
    let now = Instant::now();
    let mut p = limited(now, 1);
    let mut sink = forward_sink(&mut p, now);
    for n in [1, 2] {
        p.cmd(
            now,
            Command::Forward {
                bytes: request_at(Priority::NORMAL, &[1, n]),
                tag: ForwardTag::Answered(n.into()),
                timeout: Duration::from_secs(600),
                check: None,
            },
        );
    }
    assert_eq!(requests(&mut p), [1]);
    p.timers(now + Duration::from_millis(1900));
    assert!(requests(&mut p).is_empty());
    let later = now + Duration::from_secs(2);
    assert!(p.rx.poll_timeout().is_some_and(|at| at <= later));
    p.timers(later);
    assert_eq!(requests(&mut p), [2]);
    assert_eq!(p.tx.in_flight(), 2);
    reply(&mut p, later, 1, &[0]);
    assert!(matches!(
        sink.try_recv(),
        Ok(Forwarded::Reply { tag: 1, .. })
    ));
}

/// The caller of a request in flight goes away: the request may still lie in the device's FIFO, so the next one
/// waits until its own timeout. The seq stays in use for longer, and frees no room of a later request.
#[test]
fn a_dropped_caller_keeps_its_room_until_its_timeout() {
    let now = Instant::now();
    let mut p = limited_with(now, 1, true);
    let first = send(&mut p, now, Priority::NORMAL, 1);
    let _next = send_within(&mut p, now, LONG, Priority::NORMAL, 2);
    assert_eq!(requests(&mut p), [1]);
    drop(first);
    p.cmd(now, Command::CallerGone);
    assert_eq!(p.take_sent().len(), 1, "the Cancel only");
    p.timers(now + Duration::from_millis(900));
    assert!(requests(&mut p).is_empty());
    assert!(
        p.rx.poll_timeout()
            .is_some_and(|at| at <= now + Duration::from_secs(1))
    );
    p.timers(now + Duration::from_secs(1));
    assert_eq!(requests(&mut p), [2]);
    assert_eq!(p.tx.in_flight(), 2);
}

/// An answer that still comes, after the caller went away, frees the room and the seq at once.
#[test]
fn a_late_answer_gives_a_dropped_callers_room_back() {
    let now = Instant::now();
    let mut p = limited_with(now, 1, true);
    let first = send(&mut p, now, Priority::NORMAL, 1);
    let _next = send(&mut p, now, Priority::NORMAL, 2);
    drop(first);
    p.cmd(now, Command::CallerGone);
    assert_eq!(p.take_sent().len(), 2, "the request and its Cancel");
    reply(&mut p, now, 1, &[0]);
    assert_eq!(requests(&mut p), [2]);
    assert_eq!(p.tx.in_flight(), 1);
}

/// A timed request that the device keeps until its time is out of the FIFO.
#[test]
fn a_queued_request_gives_its_room_back() {
    let now = Instant::now();
    let mut p = limited(now, 1);
    let _waiting = [1, 2].map(|n| send(&mut p, now, Priority::NORMAL, n));
    assert_eq!(requests(&mut p), [1]);
    let queued = ww_client_server::Event {
        seq: wire_weaver::shrink_wrap::UVlq32(1),
        result: Ok(ww_client_server::EventKind::Queued {
            wait: ww_si::Millis::new(wire_weaver::shrink_wrap::UVlq32(100)),
        }),
    };
    let mut buf = [0u8; 32];
    let bytes =
        wire_weaver::shrink_wrap::SerializeShrinkWrap::to_ww_bytes(&queued, &mut buf).unwrap();
    p.feed_from_device(now, &Message::Data { channel: 2, bytes });
    assert_eq!(requests(&mut p), [2]);
}

/// The wait for room counts towards the timeout: the caller hears of it in time, and the request never goes out.
#[test]
fn a_waiting_request_times_out() {
    let now = Instant::now();
    let mut p = limited(now, 1);
    let _first = send_within(&mut p, now, LONG, Priority::NORMAL, 1);
    let mut late = send(&mut p, now, Priority::URGENT, 2);
    let _last = send_within(&mut p, now, LONG, Priority::NORMAL, 3);
    assert_eq!(requests(&mut p), [1]);
    let end = now + Duration::from_secs(1);
    assert!(p.tx.poll_timeout().is_some_and(|at| at <= end));
    p.timers(end);
    assert!(matches!(late.try_recv(), Ok(Err(crate::Error::Timeout))));
    assert!(requests(&mut p).is_empty());
    reply(&mut p, end, 1, &[0]);
    assert_eq!(requests(&mut p), [3]);
}

/// What was waited of the timeout is gone once the request goes out.
#[test]
fn a_request_that_waited_has_the_rest_of_its_timeout() {
    let now = Instant::now();
    let mut p = limited(now, 1);
    let _first = send_within(&mut p, now, LONG, Priority::NORMAL, 1);
    let mut second = send(&mut p, now, Priority::NORMAL, 2);
    reply(&mut p, now + Duration::from_millis(600), 1, &[0]);
    assert_eq!(requests(&mut p), [1, 2]);
    p.timers(now + Duration::from_millis(990));
    assert!(second.try_recv().is_err());
    p.timers(now + Duration::from_secs(1));
    assert!(matches!(second.try_recv(), Ok(Err(crate::Error::Timeout))));
}

/// A caller that gives up while its request waits: the device never sees it.
#[test]
fn a_waiting_request_without_a_caller_is_not_sent() {
    let now = Instant::now();
    let mut p = limited(now, 1);
    let _first = send(&mut p, now, Priority::NORMAL, 1);
    let dropped = send(&mut p, now, Priority::URGENT, 2);
    let _last = send(&mut p, now, Priority::NORMAL, 3);
    drop(dropped);
    p.cmd(now, Command::CallerGone);
    assert_eq!(requests(&mut p), [1]);
    reply(&mut p, now, 1, &[0]);
    assert_eq!(requests(&mut p), [3]);
}

/// A device that answers nothing: requests are refused at once from some number on, until others left the line.
#[test]
fn a_full_line_refuses_requests() {
    let now = Instant::now();
    let mut p = limited(now, 1);
    let _first = send_within(&mut p, now, LONG, Priority::NORMAL, 1);
    let mut waiting = vec![];
    let limit = loop {
        let mut done = send(&mut p, now, Priority::NORMAL, 2);
        match done.try_recv() {
            Ok(Err(crate::Error::TooManyWaiting { limit })) => break limit,
            Err(oneshot::error::TryRecvError::Empty) => waiting.push(done),
            other => panic!("neither waiting nor refused: {other:?}"),
        }
    };
    assert_eq!(waiting.len(), limit);
    assert_eq!(requests(&mut p), [1]);
    drop(waiting.pop());
    let mut next = send(&mut p, now, Priority::NORMAL, 3);
    assert!(matches!(
        next.try_recv(),
        Err(oneshot::error::TryRecvError::Empty)
    ));
}
