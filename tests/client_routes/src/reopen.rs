//! A task that drops a route and opens it again before the loop saw either.

use std::time::Duration;

use board_sim::tasks::SimClock;
use client_routes_api::Reading;
use ww_device::client::{Peer, Route, Stream};
use ww_si::Millis;

use crate::device::{Board, Do, WIRE};
use crate::harness::client::request;
use crate::harness::on_line;

type Readings = Stream<request::readings::Open, 64>;

#[test]
fn a_plain_stream_starts_anew() {
    let clock = SimClock::default();
    let (peer, readings) = (Peer::with_clock(clock.clone()), Readings::new());
    let routes: [&dyn Route; 1] = [&readings];
    let mut on = on_line(&peer, &routes, &clock, WIRE, Board::new());
    let mut reader = on.thermo.readings(&readings, Millis::new(5)).unwrap();
    assert_eq!(on.world.run(reader.opened()), Ok(Millis::new(5)));
    on.board.ask(Do::Reading(Reading::new(1)));
    on.world.pass(Duration::from_millis(10));

    drop(reader);
    let mut reader = on.thermo.readings(&readings, Millis::new(7)).unwrap();
    assert_eq!(on.world.run(reader.opened()), Ok(Millis::new(7)));
    on.board.ask(Do::Reading(Reading::new(2)));
    assert_eq!(on.world.run(reader.next()), Ok(Reading::new(2)));
    assert_eq!(on.board.seen().opened, ["readings", "readings"]);
    assert_eq!(on.board.seen().closed, ["readings"]);
}

#[test]
fn a_plain_stream_starts_anew_while_the_link_is_down() {
    let clock = SimClock::default();
    let (peer, readings) = (Peer::with_clock(clock.clone()), Readings::new());
    let routes: [&dyn Route; 1] = [&readings];
    let mut on = on_line(&peer, &routes, &clock, WIRE, Board::new());
    let mut reader = on.thermo.readings(&readings, Millis::new(5)).unwrap();
    assert_eq!(on.world.run(reader.opened()), Ok(Millis::new(5)));
    on.board.ask(Do::Reading(Reading::new(1)));
    on.world.pass(Duration::from_millis(10));
    on.line.set_cut(true);
    on.world.pass(Duration::from_millis(100));

    drop(reader);
    let mut reader = on.thermo.readings(&readings, Millis::new(7)).unwrap();
    on.line.set_cut(false);
    assert_eq!(on.world.run(reader.opened()), Ok(Millis::new(7)));
    on.board.ask(Do::Reading(Reading::new(2)));
    assert_eq!(on.world.run(reader.next()), Ok(Reading::new(2)));
}
