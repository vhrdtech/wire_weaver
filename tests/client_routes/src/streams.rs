//! Streams (CLT-127).

use std::time::Duration;

use board_sim::tasks::SimClock;
use client_routes_api::{PeriodError, Reading};
use tokio::task::LocalSet;
use ww_can_sim::{BitRate, Bus, BusConfig};
use ww_device::client::stream::{Missed, MissedBy, OpenError, StreamError};
use ww_device::client::{Peer, Route, RouteError, Stream};
use ww_si::Millis;

use crate::device::{Board, Do, WIRE};
use crate::harness::client::request;
use crate::harness::{on_can, on_line};

type Readings = Stream<request::readings::Open, 64>;

#[test]
fn a_plain_stream_on_a_line() {
    let clock = SimClock::default();
    let (peer, readings) = (Peer::with_clock(clock.clone()), Readings::new());
    let routes: [&dyn Route; 1] = [&readings];
    let mut on = on_line(&peer, &routes, &clock, WIRE, Board::new());
    let mut reader = on.thermo.readings(&readings, Millis::new(5000)).unwrap();
    assert_eq!(
        on.thermo.readings(&readings, Millis::new(1)).err(),
        Some(RouteError::InUse)
    );
    assert_eq!(on.world.run(reader.opened()), Ok(Millis::new(1000)));
    for n in 1..=3 {
        on.board.ask(Do::Reading(Reading::new(n)));
    }
    for n in 1..=3 {
        assert_eq!(on.world.run(reader.next()), Ok(Reading::new(n)));
    }
    assert_eq!(reader.try_next(), Ok(None));
    let at = Reading::new(7);
    assert_eq!(on.world.run(on.thermo.echo(at).call()), Ok(at));

    // a cut line: the loop opens it again
    on.line.set_cut(true);
    on.world.pass(Duration::from_millis(100));
    assert!(!reader.is_open());
    on.line.set_cut(false);
    on.world.pass(Duration::from_millis(2000));
    assert!(reader.is_open());
    on.board.ask(Do::Reading(Reading::new(4)));
    let missed = Missed {
        units: None,
        by: MissedBy::Link,
    };
    let first = on.world.run(reader.next());
    assert_eq!(first, Err(StreamError::Missed(missed)));
    assert_eq!(on.world.run(reader.next()), Ok(Reading::new(4)));

    drop(reader);
    on.world.pass(Duration::from_millis(100));
    assert_eq!(on.board.seen().opened, ["readings", "readings"]);
    assert_eq!(on.board.seen().closed, ["readings"]);

    // its static can be opened again
    let mut reader = on.thermo.readings(&readings, Millis::new(0)).unwrap();
    let refused = on.world.run(reader.opened());
    assert_eq!(refused, Err(OpenError::Api(PeriodError::Zero)));
}

#[test]
fn a_full_ring_drops_the_newest_and_counts() {
    let clock = SimClock::default();
    let (peer, readings) = (Peer::with_clock(clock.clone()), Readings::new());
    let routes: [&dyn Route; 1] = [&readings];
    let mut on = on_line(&peer, &routes, &clock, WIRE, Board::new());
    let mut reader = on.thermo.readings(&readings, Millis::new(10)).unwrap();
    on.world.run(reader.opened()).unwrap();
    const SENT: i16 = 40;
    for n in 0..SENT {
        on.board.ask(Do::Reading(Reading::new(n)));
    }
    on.world.pass(Duration::from_millis(100));
    let mut kept = 0;
    while let Some(value) = reader.try_next().unwrap() {
        assert_eq!(value, Reading::new(kept));
        kept += 1;
    }
    assert!((5..SENT).contains(&kept), "{kept}");
    on.board.ask(Do::Reading(Reading::new(SENT)));
    let missed = Missed {
        units: Some((SENT - kept) as u32),
        by: MissedBy::Ring,
    };
    let gap = on.world.run(reader.next());
    assert_eq!(gap, Err(StreamError::Missed(missed)));
    assert_eq!(on.world.run(reader.next()), Ok(Reading::new(SENT)));
}

#[tokio::test(start_paused = true)]
async fn a_plain_stream_on_can() {
    static READINGS: Readings = Stream::new();
    static ROUTES: [&dyn Route; 1] = [&READINGS];
    LocalSet::new()
        .run_until(async {
            let bus = Bus::new(BusConfig::classic(BitRate::M1));
            let (thermo, board) = on_can(&bus, &ROUTES, Board::new()).await;
            let mut reader = thermo.readings(&READINGS, Millis::new(10)).unwrap();
            assert_eq!(reader.opened().await, Ok(Millis::new(10)));
            for n in 1..=20 {
                board.ask(Do::Reading(Reading::new(n)));
                assert_eq!(reader.next().await, Ok(Reading::new(n)));
                let at = Reading::new(-n);
                assert_eq!(thermo.echo(at).call().await, Ok(at));
            }
        })
        .await;
}
