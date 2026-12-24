//! What a board can't be made to do in `tests/client_routes`: a session it lost, one it knows from before, positions
//! nobody has.

extern crate std;

use core::pin::pin;
use core::task::{Context, Waker};
use std::vec::Vec;

use wire_weaver::shrink_wrap::tail_bytes::TailBytes;
use wire_weaver::shrink_wrap::{UVlq32, UVlq64};
use ww_client_server::resource_path;
use ww_client_server::util::{ser_stream_sideband_event, ser_value_event};
use ww_client_server::ww_si::Bytes;

use super::*;
use crate::client::pool::Pool;
use crate::client::route::{Round, run};
use crate::client::{Peer, Routes};
use crate::{Clock, Instant};

const GRANT: u32 = 64;

/// The answer of a board that is at `at` in `session`.
fn answer(session: u32, at: u64) -> Vec<u8> {
    let opened = Opened {
        session,
        oldest: at,
        live_from: at,
        resume_from: None,
    };
    let capacity = Some(Bytes::new(UVlq32(GRANT)));
    let mut buf = [0; 64];
    let bytes = opened
        .to_wire(&[])
        .with_capacity(capacity)
        .to_ww_bytes(&mut buf)
        .expect("an answer fits");
    bytes.to_vec()
}

fn ack(have: u64) -> StreamSideband {
    StreamSideband::Ack {
        backfill: None,
        have: UVlq64(have),
        grant: Bytes::new(UVlq32(GRANT)),
    }
}

/// A sender whose board has the sink open and granted all of its buffer.
fn open_sender(progress: &ProgressCell) -> Sender<4> {
    let mut sender = Sender::new();
    let cursor = sender.open(progress.begin());
    let opened = sender.opened(0, &answer(cursor.session.0, 0), progress);
    assert!(opened.is_ok(), "the board agrees");
    assert_eq!(
        sender.tx.on_sideband(&ack(0), 0),
        SinkSideband::Credit,
        "a grant"
    );
    sender
}

fn send(sender: &mut Sender<4>, len: usize) {
    let sent = sender.tx.next_new(len, len as u64);
    assert!(matches!(sent, Ok(Some(_))), "there is credit: {sent:?}");
}

#[test]
fn marks_go_around() {
    let mut marks = Marks::<3>::new();
    let item = |pos| SinkItem {
        pos,
        units: 1,
        len: 1,
    };
    marks.push(item(0), 1);
    marks.push(item(1), 1);
    marks.pop();
    marks.push(item(2), 1);
    marks.push(item(3), 1);
    assert!(!marks.has_room(1), "three are kept");
    let kept: Vec<_> = (0..4).map(|at| marks.item(at)).collect();
    assert_eq!(
        kept,
        [Some(item(1)), Some(item(2)), Some(item(3)), None],
        "oldest first"
    );
    assert_eq!(marks.take_popped(), 1, "one record to drop");
    assert_eq!(marks.take_popped(), 0, "it is told once");
    marks.clear();
    assert_eq!(marks.item(0), None, "nothing is left");
}

#[test]
fn no_marks_take_nothing() {
    let mut marks = Marks::<0>::new();
    let item = SinkItem {
        pos: 0,
        units: 1,
        len: 1,
    };
    assert!(!marks.has_room(1), "there is no place");
    marks.push(item, 1);
    marks.pop();
    assert_eq!(marks.item(0), None, "nothing was kept");
}

#[test]
fn a_framed_item_is_the_whole_message() {
    let path = resource_path([511; 8]);
    let data = [1, 2, 3, 4, 5];
    let send = SinkSend {
        at: 0,
        item: SinkItem {
            pos: u64::from(MAX_WINDOW) * 4 - 1,
            units: MAX_WINDOW,
            len: 5,
        },
    };
    let mut record = [0; SINK_HEAD_LEN + 5 + SINK_TAIL_LEN];
    let tag = Tag {
        opening: 7,
        units: 5,
    };
    record[..Tag::LEN].copy_from_slice(&tag.to_bytes());
    record[SINK_HEAD_LEN..][..data.len()].copy_from_slice(&data);

    let frame = Frame::credit(&path, &send).expect("the longest head fits");
    let range = frame.put(&mut record, data.len()).expect("it fits");
    let kind = StreamKind::SinkWrite {
        units: send.wire_units(),
        pos: send.wire_pos(),
    };
    let mut buf = [0; 128];
    let len = write_stream(&mut buf, 0, &path, &kind, &data).expect("it fits");
    assert_eq!(record[range], buf[..len], "of a credit sink");
    assert_eq!(Tag::read(&record), Some(tag), "the tag stays in front");

    let frame = Frame::plain(&path).expect("the longest head fits");
    let range = frame.put(&mut record, data.len()).expect("it fits");
    let kind = PlainKind::Write(&[]);
    let mut wr = RequestWriter::new(&mut buf, 0, Priority::NORMAL, &path, kind).expect("it fits");
    wr.data().write(&TailBytes(&data)).expect("it fits");
    let whole = wr.finish().expect("it fits");
    assert_eq!(record[range], *whole, "of a plain sink");
}

#[test]
fn openings_wrap() {
    let tag = |opening| Tag { opening, units: 1 };
    assert!(tag(1).is_before(2), "the one before");
    assert!(!tag(2).is_before(2), "the same");
    assert!(!tag(3).is_before(2), "the next one");
    assert!(tag(u32::MAX).is_before(0), "before the wrap");
}

#[test]
fn a_session_the_board_lost_is_told() {
    let progress = ProgressCell::new();
    let mut sender = open_sender(&progress);
    send(&mut sender, 10);
    assert_eq!(
        sender.tx.on_sideband(&ack(10), 1),
        SinkSideband::Credit,
        "it has them"
    );
    sender.lost(true);
    let cursor = sender.open(progress.get().opening);
    assert_eq!(cursor.pos.0, 10, "it goes on there");

    // the board was reset, and starts the session anew
    let opened = sender.opened(2_000, &answer(cursor.session.0, 0), &progress);
    assert!(opened.is_ok(), "the task closes the sink");
    assert_eq!(progress.get().broken, Some(Broken::SessionLost), "told");
    assert!(!sender.has_work(true, &progress.get()), "nothing goes out");
}

#[test]
fn a_session_from_before_a_reset_isnt_used() {
    let progress = ProgressCell::new();
    let mut sender = Sender::<4>::new();
    let opening = progress.begin();
    let first = sender.open(opening);
    let opened = sender.opened(0, &answer(first.session.0, 5_000), &progress);
    assert!(
        matches!(opened, Err(RouteEnd(End::Again))),
        "the board is ahead of a new session"
    );
    sender.lost(true);
    let second = sender.open(opening);
    assert_ne!(first.session, second.session, "another session");
    let opened = sender.opened(0, &answer(second.session.0, 0), &progress);
    assert!(opened.is_ok(), "it starts at 0");
    assert_eq!(progress.get().broken, None, "the task isn't told");
}

#[test]
fn a_position_nobody_sent_is_an_end() {
    let progress = ProgressCell::new();
    let mut sender = open_sender(&progress);
    send(&mut sender, 10);
    sender.lost(true);
    let cursor = sender.open(progress.get().opening);
    let opened = sender.opened(1, &answer(cursor.session.0, 11), &progress);
    assert!(opened.is_ok(), "the task closes the sink");
    assert_eq!(progress.get().broken, Some(Broken::SessionLost), "told");
}

#[test]
fn a_resend_of_what_is_no_longer_held_is_ignored() {
    let progress = ProgressCell::new();
    let mut sender = open_sender(&progress);
    send(&mut sender, 10);
    send(&mut sender, 10);
    _ = sender.tx.on_sideband(&ack(10), 1);
    let resend = |from| StreamSideband::Resend {
        from: UVlq64(from),
        grant: Bytes::new(UVlq32(GRANT)),
    };
    _ = sender.tx.on_sideband(&resend(0), 2);
    assert_eq!(sender.again(), None, "it was acknowledged");
    _ = sender.tx.on_sideband(&resend(10), 3);
    let again = sender.again().map(|send| send.item.pos);
    assert_eq!(again, Some(10), "it is still held");
}

#[test]
fn what_an_old_opening_says_isnt_heard() {
    let progress = ProgressCell::new();
    let old = progress.begin();
    let new = progress.begin();
    progress.change(old, |progress| progress.done = 9);
    assert_eq!(progress.get().done, 0, "of the task before");
    progress.change(new, |progress| progress.done = 1);
    assert_eq!(progress.get().done, 1, "of this task");
}

#[test]
fn only_records_of_older_openings_are_dropped() {
    let ring = RecordRing::<[u8; 256]>::new();
    let ring: &RecordRing = &ring;
    let mut writer = ring.writer().expect("it is free");
    for opening in [1, 1, 2] {
        let tag = Tag { opening, units: 1 }.to_bytes();
        let pushed = writer.push(ring.epoch(), &[&tag, &[0; 30]]);
        assert_eq!(pushed, Pushed::Stored, "there is room");
    }
    drop_old(ring, 2);
    assert_eq!(ring.len(), 1, "that of the new task stays");
}

struct NoClock;

impl Clock for NoClock {
    fn now(&self) -> Instant {
        Instant::from_micros(0)
    }

    fn wait_until(&self, _at: Instant) -> impl Future<Output = ()> {
        core::future::pending()
    }
}

type Pool1 = Peer<1, 8, NoClock>;

/// A sink of bytes with credit.
struct Image;

impl SinkOf for Image {
    type Item<'i> = TailBytes<'i>;
    type Flow = CreditSink;
    const IS_BYTES: bool = true;
}

type ReadZeros = fn(u64, &mut [u8]) -> usize;
type ImageFrom = SinkFrom<Image, ReadZeros, 64>;

fn image_from() -> ImageFrom {
    SinkFrom::new(|_, out| out.len())
}

const SEQ: u32 = 5;
const PATH: [u32; 1] = [2];

/// What `future` gives without waiting.
fn now<T>(future: impl Future<Output = T>) -> Option<T> {
    match pin!(future).poll(&mut Context::from_waker(Waker::noop())) {
        Poll::Ready(result) => Some(result),
        Poll::Pending => None,
    }
}

/// Sends the open that is due at `at_ms`; the board answers that it is at `have` in the session.
fn answer_open(list: &[&dyn Route], image: &ImageFrom, at_ms: u64, have: u64) {
    let at = at_ms * US_PER_MS;
    run::advance(list, at, true, &|_| Ok(()));
    let mut scratch = [0; 128];
    let asks = run::next_open(list, at, Some(SEQ), 128, &mut scratch).and_then(|(_, asks)| asks);
    let asks = asks.expect("an open is due");
    let session = image.source.lend().expect("nobody has it").0.session;
    let mut event = [0; 128];
    let event = ser_value_event(&mut event, SEQ, &answer(session, have)).expect("it fits");
    run::answered(list, at, asks.nth, asks.turn, event);
}

/// The loop sends all it has to say.
fn send_all(list: &[&dyn Route], at_ms: u64, len_max: usize) {
    let mut scratch = [0; 128];
    for _ in 0..100 {
        if run::next(
            list,
            &mut { Round::NEW },
            at_ms * US_PER_MS,
            len_max,
            &mut scratch,
        )
        .is_none()
        {
            return;
        }
    }
    panic!("it has something to say for ever");
}

fn sideband(list: &[&dyn Route], at_ms: u64, sideband: StreamSideband) {
    let mut event = [0; 64];
    let event = ser_stream_sideband_event(&mut event, 0, &resource_path(PATH), sideband)
        .expect("an event fits");
    assert!(
        run::receive(list, at_ms * US_PER_MS, event),
        "the sink is open"
    );
}

#[test]
fn a_board_that_closes_after_every_open_stalls_the_sink() {
    let (pool, image) = (Pool1::with_clock(NoClock), image_from());
    let list: [&dyn Route; 1] = [&image];
    let _routes = Routes::new(pool.shared(), &list);
    let path = resource_path(PATH);
    let mut feed = pool.caller().open_sink_from(&image, path, None).unwrap();
    assert_eq!(now(feed.send_until(10)), None, "it waits");
    for at in (0..30_000).step_by(1_000) {
        answer_open(&list, &image, at, 0);
        // a grant is no progress: each open brings one
        sideband(&list, at, ack(0));
        send_all(&list, at, 128);
        sideband(&list, at, StreamSideband::Close);
        assert_eq!(now(feed.send_until(10)), None, "it waits after {at} ms");
    }
    answer_open(&list, &image, 30_000, 0);
    sideband(&list, 30_000, StreamSideband::Close);
    assert_eq!(now(feed.send_until(10)), Some(Err(SinkError::Stalled)));
}

#[test]
fn a_board_that_is_always_ahead_stalls_the_sink() {
    let (pool, image) = (Pool1::with_clock(NoClock), image_from());
    let list: [&dyn Route; 1] = [&image];
    let _routes = Routes::new(pool.shared(), &list);
    let path = resource_path(PATH);
    let mut feed = pool.caller().open_sink_from(&image, path, None).unwrap();
    assert_eq!(now(feed.send_until(10)), None, "it waits");
    for at in (0..30_000).step_by(1_000) {
        answer_open(&list, &image, at, 5_000);
        assert_eq!(now(feed.send_until(10)), None, "it waits after {at} ms");
    }
    answer_open(&list, &image, 30_000, 5_000);
    assert_eq!(now(feed.send_until(10)), Some(Err(SinkError::Stalled)));
}

#[test]
fn closes_count_only_without_progress() {
    let is_again = |result| matches!(result, Err(RouteEnd(End::Again)));
    let progress = ProgressCell::new();
    let mut sender = open_sender(&progress);
    let opening = progress.get().opening;
    assert!(is_again(sender.reopen(0, &progress)), "nothing waits");
    assert!(is_again(sender.reopen(60_000, &progress)), "nor now");
    sender.lost(true);

    progress.change(opening, |progress| progress.until = 10);
    assert!(is_again(sender.reopen(60_000, &progress)), "it counts now");
    sender.lost(true);
    assert_eq!(sender.closes_since, Some(60_000), "kept over an open");
    // the link is lost
    sender.lost(true);
    assert!(is_again(sender.reopen(95_000, &progress)), "counted anew");
    sender.lost(true);

    let cursor = sender.open(opening);
    let opened = sender.opened(96_000, &answer(cursor.session.0, 0), &progress);
    assert!(opened.is_ok(), "the board agrees");
    _ = sender.tx.on_sideband(&ack(0), 96_000);
    send(&mut sender, 5);
    sender.lost(true);
    sender.closes_since = Some(95_000);
    let cursor = sender.open(opening);
    let opened = sender.opened(97_000, &answer(cursor.session.0, 5), &progress);
    assert!(opened.is_ok(), "the board has them");
    assert_eq!(sender.closes_since, None, "it goes on");
}

#[test]
fn a_head_without_room_for_data_ends_the_sink() {
    // the longest message of the board is too short, or the head is longer than its place
    for (path, len_max) in [([2; 8], 1), ([u32::MAX; 8], 128)] {
        let (pool, image) = (Pool1::with_clock(NoClock), image_from());
        let list: [&dyn Route; 1] = [&image];
        let _routes = Routes::new(pool.shared(), &list);
        let path = resource_path(path);
        let mut feed = pool.caller().open_sink_from(&image, path, None).unwrap();
        assert_eq!(now(feed.send_until(10)), None, "it waits");
        answer_open(&list, &image, 0, 0);
        send_all(&list, 0, len_max);
        assert_eq!(now(feed.send_until(10)), Some(Err(SinkError::TooLong)));
    }
}

#[test]
fn what_the_board_has_counts_after_the_end() {
    let (pool, image) = (Pool1::with_clock(NoClock), image_from());
    let list: [&dyn Route; 1] = [&image];
    let _routes = Routes::new(pool.shared(), &list);
    let path = resource_path(PATH);
    let mut feed = pool.caller().open_sink_from(&image, path, None).unwrap();
    assert_eq!(now(feed.send_until(10)), None, "it waits");
    image
        .progress
        .change(feed.opening, |progress| progress.done = 10);
    // the board comes back with another API
    run::advance(&list, 0, true, &|_| Err(Failure::Malformed));
    assert_eq!(now(feed.send_until(10)), Some(Ok(())), "it has them all");
    assert!(
        matches!(now(feed.send_until(11)), Some(Err(SinkError::Ended(_)))),
        "it gets no more"
    );
}

#[test]
fn a_flush_counts_what_the_board_has_after_the_end() {
    let pool = Pool1::with_clock(NoClock);
    let sink: Sink<Image, 256> = Sink::new();
    let list: [&dyn Route; 1] = [&sink];
    let _routes = Routes::new(pool.shared(), &list);
    let path = resource_path(PATH);
    let mut writer = pool.caller().open_sink(&sink, path, None).unwrap();
    assert_eq!(now(writer.send(&TailBytes(&[1, 2]))), Some(Ok(())));
    run::advance(&list, 0, true, &|_| Err(Failure::Malformed));
    assert!(
        matches!(now(writer.flush()), Some(Err(SinkError::Ended(_)))),
        "the board doesn't have it"
    );
    sink.progress
        .change(writer.opening, |progress| progress.done = 1);
    assert_eq!(now(writer.flush()), Some(Ok(())), "it has it");
}
