//! Sinks (CLT-129).

use std::time::Duration;

use board_sim::tasks::{SimClock, Task};
use client_routes_api::Point;
use tokio::task::LocalSet;
use wire_weaver::shrink_wrap::tail_bytes::TailBytes;
use ww_can_sim::{BitRate, Bus, BusConfig};
use ww_device::client::sink::SinkError;
use ww_device::client::{Peer, Route, RouteError, Sink, SinkFrom};

use crate::device::{Board, CREDIT, Do, WIRE};
use crate::harness::client::request;
use crate::harness::{on_can, on_line};

type Log = Sink<request::log::Sink, 256, 0>;
type Image = Sink<request::image::Sink, 256>;
type Points = Sink<request::points::Sink, 256>;
type ReadFlash = fn(u64, &mut [u8]) -> usize;
/// 31 bytes of data in a message.
type ImageFrom = SinkFrom<request::image::Sink, ReadFlash, 64>;

/// An image in simulated flash.
static FLASH: [u8; 1000] = {
    let mut image = [0; 1000];
    let mut at = 0;
    while at < image.len() {
        image[at] = (at % 251) as u8;
        at += 1;
    }
    image
};

fn read_flash(at: u64, out: &mut [u8]) -> usize {
    let rest = FLASH.get(at as usize..).unwrap_or(&[]);
    let len = rest.len().min(out.len());
    out[..len].copy_from_slice(&rest[..len]);
    len
}

fn image_from() -> ImageFrom {
    SinkFrom::new(read_flash)
}

/// A board that has room for more of `image` only when the test says so.
fn slow_board() -> Board {
    let mut board = Board::new();
    board.frees_image = false;
    board
}

fn ms(ms: u64) -> Duration {
    Duration::from_millis(ms)
}

#[test]
fn an_image_from_flash() {
    let clock = SimClock::default();
    let (peer, image) = (Peer::with_clock(clock.clone()), image_from());
    let routes: [&dyn Route; 1] = [&image];
    let mut on = on_line(&peer, &routes, &clock, WIRE, Board::new());
    let mut feed = on.thermo.image_from(&image).unwrap();
    assert_eq!(
        on.thermo.image_from(&image).err(),
        Some(RouteError::InUse),
        "one task has it"
    );
    assert_eq!(on.world.run(feed.send_until(300)), Ok(()));
    assert_eq!(feed.acked(), 300, "the board has a part");
    assert_eq!(on.world.run(feed.send_until(1000)), Ok(()));
    assert_eq!(on.board.seen().image, FLASH, "byte for byte");
    drop(feed);
    on.world.pass(ms(100));
    assert_eq!(on.board.seen().opened, ["image"]);
    assert_eq!(on.board.seen().closed, ["image"]);
}

#[test]
fn an_image_ends_before_it_should() {
    let clock = SimClock::default();
    let (peer, image) = (Peer::with_clock(clock.clone()), image_from());
    let routes: [&dyn Route; 1] = [&image];
    let mut on = on_line(&peer, &routes, &clock, WIRE, Board::new());
    let mut feed = on.thermo.image_from(&image).unwrap();
    let sent = on.world.run(feed.send_until(1001));
    assert_eq!(sent, Err(SinkError::SourceEnded));
}

#[test]
fn credit_bounds_what_is_sent() {
    let clock = SimClock::default();
    let (peer, image) = (Peer::with_clock(clock.clone()), image_from());
    let routes: [&dyn Route; 1] = [&image];
    let mut on = on_line(&peer, &routes, &clock, WIRE, slow_board());
    let mut feed = on.thermo.image_from(&image).unwrap();
    let mut task = [Task::new(feed.send_until(200))];
    on.world.settle_with(&mut task);
    on.world.pass(ms(5_000));
    let got = on.board.seen().image.len();
    assert!(
        (1..=CREDIT as usize).contains(&got),
        "no more than granted: {got}"
    );
    // it frees what it has, until all of it came
    for _ in 0..10 {
        on.board.ask(Do::FreeImage(CREDIT));
        on.world.pass(ms(1_500));
    }
    let [task] = task;
    assert_eq!(on.world.finish(task), Ok(()));
    assert_eq!(on.board.seen().image, FLASH[..200], "in order, once");
}

#[test]
fn a_board_that_takes_nothing_stalls_the_sink() {
    let clock = SimClock::default();
    let (peer, image) = (Peer::with_clock(clock.clone()), image_from());
    let routes: [&dyn Route; 1] = [&image];
    let mut on = on_line(&peer, &routes, &clock, WIRE, slow_board());
    let mut feed = on.thermo.image_from(&image).unwrap();
    {
        let mut task = [Task::new(feed.send_until(200))];
        on.world.settle_with(&mut task);
        on.world.pass(ms(29_000));
        on.world.settle_with(&mut task);
        assert_eq!(task[0].result, None, "it waits for 30 s");
        let [task] = task;
        assert_eq!(on.world.finish(task), Err(SinkError::Stalled));
    }
    drop(feed);
    on.world.pass(ms(100));
    assert_eq!(on.board.seen().closed, ["image"]);
}

#[test]
fn an_idle_sink_never_stalls() {
    let clock = SimClock::default();
    let (peer, image) = (Peer::with_clock(clock.clone()), Image::new());
    let routes: [&dyn Route; 1] = [&image];
    let mut on = on_line(&peer, &routes, &clock, WIRE, Board::new());
    let mut writer = on.thermo.image(&image).unwrap();
    on.world.pass(ms(40_000));
    assert_eq!(on.world.run(writer.send(&TailBytes(&[1, 2]))), Ok(()));
    assert_eq!(on.world.run(writer.flush()), Ok(()));
    on.world.pass(ms(40_000));
    assert_eq!(on.world.run(writer.send(&TailBytes(&[3]))), Ok(()));
    assert_eq!(on.world.run(writer.flush()), Ok(()));
    assert_eq!(on.board.seen().image, [1, 2, 3]);
}

#[test]
fn a_reconnect_in_the_middle_goes_on_at_the_boards_position() {
    let clock = SimClock::default();
    let (peer, image) = (Peer::with_clock(clock.clone()), image_from());
    let routes: [&dyn Route; 1] = [&image];
    let mut on = on_line(&peer, &routes, &clock, WIRE, slow_board());
    let mut feed = on.thermo.image_from(&image).unwrap();
    let mut task = [Task::new(feed.send_until(200))];
    on.world.settle_with(&mut task);
    on.world.pass(ms(100));
    let before = on.board.seen().image.len();
    assert!(before > 0, "it is in the middle");
    on.line.set_cut(true);
    on.world.pass(ms(100));
    on.line.set_cut(false);
    for _ in 0..10 {
        on.world.pass(ms(1_500));
        on.board.ask(Do::FreeImage(CREDIT));
    }
    let [task] = task;
    assert_eq!(on.world.finish(task), Ok(()));
    assert_eq!(on.board.seen().image, FLASH[..200], "no byte twice");
    assert_eq!(on.board.seen().opened, ["image"], "the same session");
}

#[test]
fn a_lost_acknowledgement() {
    let clock = SimClock::default();
    let (peer, image) = (Peer::with_clock(clock.clone()), Image::new());
    let routes: [&dyn Route; 1] = [&image];
    let mut on = on_line(&peer, &routes, &clock, WIRE, Board::new());
    let mut writer = on.thermo.image(&image).unwrap();
    assert_eq!(on.world.run(writer.send(&TailBytes(&[1; 40]))), Ok(()));
    assert_eq!(on.world.run(writer.flush()), Ok(()));

    on.line.hold();
    assert_eq!(on.world.run(writer.send(&TailBytes(&[2; 40]))), Ok(()));
    on.world.pass(ms(10));
    assert_eq!(on.board.seen().image.len(), 80, "the board has both");
    // what it said is lost with the link
    on.line.let_go();
    on.line.set_cut(true);
    on.world.pass(ms(100));
    on.line.set_cut(false);
    assert_eq!(on.world.run(writer.flush()), Ok(()));
    let came: Vec<u8> = [[1; 40], [2; 40]].concat();
    assert_eq!(on.board.seen().image, came, "nothing twice");
}

#[test]
fn a_lost_item_is_sent_again() {
    let clock = SimClock::default();
    let (peer, points) = (Peer::with_clock(clock.clone()), Points::new());
    let routes: [&dyn Route; 1] = [&points];
    let mut on = on_line(&peer, &routes, &clock, WIRE, Board::new());
    let mut writer = on.thermo.points(&points).unwrap();
    let point = |x| Point { x, y: -x };
    assert_eq!(on.world.run(writer.send(&point(0))), Ok(()));
    assert_eq!(on.world.run(writer.flush()), Ok(()));
    on.line.set_lost(true);
    assert_eq!(on.world.run(writer.send(&point(1))), Ok(()));
    on.world.pass(ms(5));
    on.line.set_lost(false);
    for x in 2..40 {
        assert_eq!(on.world.run(writer.send(&point(x))), Ok(()));
    }
    assert_eq!(on.world.run(writer.flush()), Ok(()));
    let sent: Vec<Point> = (0..40).map(point).collect();
    assert_eq!(on.board.seen().points, sent, "in order, once");
}

#[test]
fn an_item_the_board_cant_take() {
    let clock = SimClock::default();
    let (peer, image) = (Peer::with_clock(clock.clone()), Image::new());
    let routes: [&dyn Route; 1] = [&image];
    let mut on = on_line(&peer, &routes, &clock, WIRE, Board::new());
    let mut writer = on.thermo.image(&image).unwrap();
    let too_long = [0; CREDIT as usize + 1];
    assert_eq!(
        on.world.run(writer.send(&TailBytes(&[0; 256]))),
        Err(SinkError::TooLong),
        "longer than the ring"
    );
    assert_eq!(
        on.world.run(writer.send(&TailBytes(&[]))),
        Err(SinkError::BadUnits),
        "it has no position"
    );
    assert_eq!(on.world.run(writer.send(&TailBytes(&[1]))), Ok(()));
    assert_eq!(on.world.run(writer.send(&TailBytes(&too_long))), Ok(()));
    assert_eq!(on.world.run(writer.send(&TailBytes(&[2]))), Ok(()));
    assert_eq!(on.world.run(writer.flush()), Err(SinkError::TooLong));
    assert_eq!(on.world.run(writer.flush()), Ok(()), "it is told once");
    assert_eq!(on.board.seen().image, [1, 2], "the others came");
}

#[test]
fn a_credit_sink_starts_anew() {
    let clock = SimClock::default();
    let (peer, image) = (Peer::with_clock(clock.clone()), Image::new());
    let routes: [&dyn Route; 1] = [&image];
    let mut on = on_line(&peer, &routes, &clock, WIRE, slow_board());
    let mut writer = on.thermo.image(&image).unwrap();
    // the third one waits for credit
    for n in 1..=3 {
        assert_eq!(on.world.run(writer.send(&TailBytes(&[n; 32]))), Ok(()));
    }
    on.world.pass(ms(10));

    drop(writer);
    let mut writer = on.thermo.image(&image).unwrap();
    assert_eq!(on.world.run(writer.send(&TailBytes(&[4; 32]))), Ok(()));
    assert_eq!(on.world.run(writer.flush()), Ok(()));
    let came: Vec<u8> = [[1; 32], [2; 32], [4; 32]].concat();
    assert_eq!(on.board.seen().image, came, "nothing of the task before");
    assert_eq!(on.board.seen().opened, ["image", "image"]);
    assert_eq!(on.board.seen().closed, ["image"]);
}

#[test]
fn a_credit_sink_starts_anew_while_the_link_is_down() {
    let clock = SimClock::default();
    let (peer, image) = (Peer::with_clock(clock.clone()), Image::new());
    let routes: [&dyn Route; 1] = [&image];
    let mut on = on_line(&peer, &routes, &clock, WIRE, slow_board());
    let mut writer = on.thermo.image(&image).unwrap();
    for n in 1..=2 {
        assert_eq!(on.world.run(writer.send(&TailBytes(&[n; 32]))), Ok(()));
    }
    on.world.pass(ms(10));
    on.line.set_cut(true);
    on.world.pass(ms(100));

    drop(writer);
    let mut writer = on.thermo.image(&image).unwrap();
    // it is in the ring before the loop hears of the new task
    let mut first = Task::new(writer.send(&TailBytes(&[3; 32])));
    first.step();
    assert_eq!(first.result, Some(Ok(())), "there is room");
    drop(first);
    on.line.set_cut(false);
    assert_eq!(on.world.run(writer.flush()), Ok(()));
    let came: Vec<u8> = [[1; 32], [2; 32], [3; 32]].concat();
    assert_eq!(on.board.seen().image, came, "the first item stays");
}

#[test]
fn an_image_from_flash_starts_anew() {
    for is_down in [false, true] {
        let clock = SimClock::default();
        let (peer, image) = (Peer::with_clock(clock.clone()), image_from());
        let routes: [&dyn Route; 1] = [&image];
        let mut on = on_line(&peer, &routes, &clock, WIRE, Board::new());
        let mut feed = on.thermo.image_from(&image).unwrap();
        assert_eq!(on.world.run(feed.send_until(100)), Ok(()));
        on.line.set_cut(is_down);
        on.world.pass(ms(100));

        drop(feed);
        let mut feed = on.thermo.image_from(&image).unwrap();
        assert_eq!(feed.acked(), 0, "a new session");
        on.line.set_cut(false);
        assert_eq!(on.world.run(feed.send_until(50)), Ok(()));
        let came = [&FLASH[..100], &FLASH[..50]].concat();
        assert_eq!(on.board.seen().image, came, "link down: {is_down}");
    }
}

#[test]
fn a_plain_sink() {
    let clock = SimClock::default();
    let (peer, log) = (Peer::with_clock(clock.clone()), Log::new());
    let routes: [&dyn Route; 1] = [&log];
    let mut on = on_line(&peer, &routes, &clock, WIRE, Board::new());
    let mut writer = on.thermo.log(&log).unwrap();
    let items: Vec<Vec<u8>> = (0..20u8).map(|n| vec![n; usize::from(n)]).collect();
    for item in &items {
        assert_eq!(on.world.run(writer.send(&TailBytes(item))), Ok(()));
    }
    assert_eq!(on.world.run(writer.flush()), Ok(()));
    on.world.pass(ms(10));
    assert_eq!(on.board.seen().log, items, "more than the ring holds");

    // while the link is down they wait
    on.line.set_cut(true);
    on.world.pass(ms(100));
    assert!(!writer.is_open(), "the link is down");
    assert_eq!(on.world.run(writer.send(&TailBytes(&[7]))), Ok(()));
    on.line.set_cut(false);
    assert_eq!(on.world.run(writer.flush()), Ok(()));
    on.world.pass(ms(10));
    assert_eq!(on.board.seen().log.last(), Some(&vec![7]));
}

#[test]
fn a_plain_sink_starts_anew() {
    for is_down in [false, true] {
        let clock = SimClock::default();
        let (peer, log) = (Peer::with_clock(clock.clone()), Log::new());
        let routes: [&dyn Route; 1] = [&log];
        let mut on = on_line(&peer, &routes, &clock, WIRE, Board::new());
        let mut writer = on.thermo.log(&log).unwrap();
        assert_eq!(on.world.run(writer.send(&TailBytes(&[1]))), Ok(()));
        assert_eq!(on.world.run(writer.flush()), Ok(()));
        on.world.pass(ms(10));
        on.line.set_cut(is_down);
        on.world.pass(ms(100));

        // never sent: its task is gone before the loop looks
        let mut late = Task::new(writer.send(&TailBytes(&[2])));
        late.step();
        assert_eq!(late.result, Some(Ok(())), "there is room");
        drop(late);
        drop(writer);
        let mut writer = on.thermo.log(&log).unwrap();
        let mut first = Task::new(writer.send(&TailBytes(&[3])));
        first.step();
        assert_eq!(first.result, Some(Ok(())), "there is room");
        drop(first);
        on.line.set_cut(false);
        assert_eq!(on.world.run(writer.flush()), Ok(()));
        on.world.pass(ms(10));
        let came = [vec![1], vec![3]];
        assert_eq!(on.board.seen().log, came, "link down: {is_down}");
    }
}

#[tokio::test(start_paused = true)]
async fn an_image_from_flash_on_can() {
    static IMAGE: ImageFrom = SinkFrom::new(read_flash);
    static LOG: Log = Sink::new();
    static ROUTES: [&dyn Route; 2] = [&IMAGE, &LOG];
    LocalSet::new()
        .run_until(async {
            let bus = Bus::new(BusConfig::classic(BitRate::M1));
            let (thermo, board) = on_can(&bus, &ROUTES, Board::new()).await;
            let mut feed = thermo.image_from(&IMAGE).unwrap();
            let mut log = thermo.log(&LOG).unwrap();
            assert_eq!(log.send(&TailBytes(&[1, 2, 3])).await, Ok(()));
            assert_eq!(feed.send_until(1000).await, Ok(()));
            assert_eq!(log.flush().await, Ok(()));
            assert_eq!(board.seen().image, FLASH, "byte for byte");
            assert_eq!(board.seen().log, [[1, 2, 3]]);
        })
        .await;
}
