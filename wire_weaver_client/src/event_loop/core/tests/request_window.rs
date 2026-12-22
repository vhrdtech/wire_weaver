//! Requests in flight kept to the frames a device's receive FIFO holds (TR-37).

use super::send_order::send;
use super::*;

/// A medium with frames of 8 bytes.
fn frames_of(request: &[u8]) -> usize {
    request.len().div_ceil(8)
}

/// A link to a device that takes `rx_frames` frames of requests at a time.
fn limited(now: Instant, rx_frames: u8) -> Pair {
    let mut p = Pair::new();
    p.tx.set_frames_of(Some(frames_of));
    connect_until_link_setup_with(&mut p, now, rx_frames);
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
    let _next = send(&mut p, now, Priority::NORMAL, 2);
    assert_eq!(requests(&mut p), [1]);
    p.timers(now + Duration::from_secs(1));
    assert!(matches!(
        lost.try_recv().unwrap(),
        Err(crate::Error::Timeout)
    ));
    assert_eq!(requests(&mut p), [2]);
    assert_eq!(p.tx.in_flight(), 2);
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
    p.feed_from_device(now, &Message::Data { channel: 0, bytes });
    assert_eq!(requests(&mut p), [2]);
}
