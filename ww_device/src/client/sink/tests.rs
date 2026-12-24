//! What a board can't be made to do in `tests/client_routes`: a session it lost, one it knows from before, positions
//! nobody has.

extern crate std;

use std::vec::Vec;

use wire_weaver::shrink_wrap::tail_bytes::TailBytes;
use wire_weaver::shrink_wrap::{UVlq32, UVlq64};
use ww_client_server::resource_path;
use ww_client_server::ww_si::Bytes;

use super::*;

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
