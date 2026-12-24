//! Streams (CLT-127).

use std::collections::BTreeSet;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use board_sim::tasks::{SimClock, World};
use client_routes_api::{PeriodError, Reading, Sample};
use tokio::task::LocalSet;
use ww_can_sim::{BitRate, Bus, BusConfig, Fault};
use ww_device::client::stream::{Missed, MissedBy, OpenError, StreamError, StreamReader};
use ww_device::client::{Peer, Route, RouteError, Stream};
use ww_si::Millis;

use crate::device::{Board, Do, WIRE};
use crate::harness::client::request;
use crate::harness::{on_can, on_line};

type Readings = Stream<request::readings::Open, 64>;
type Rx = Stream<request::rx::Open, 64>;
/// Has room for about 11 samples; the board has at most 10 of them on their way once it sent one.
type Samples = Stream<request::samples::Open, 256>;

/// A cut that both sides notice.
const CUT: Duration = Duration::from_millis(100);
/// Long enough to have a link and its routes again.
const RECONNECT: Duration = Duration::from_millis(2000);

fn sample(nth: u32) -> Sample {
    Sample {
        nth,
        value: Reading::new(nth as i16),
    }
}

/// Units that a full ring had no room for.
fn dropped(units: u32) -> StreamError {
    StreamError::Missed(Missed {
        units: Some(units),
        by: MissedBy::Ring,
    })
}

fn missed<T>(units: u32, by: MissedBy) -> Result<T, StreamError> {
    Err(StreamError::Missed(Missed {
        units: Some(units),
        by,
    }))
}

/// The next bytes of `rx`.
fn next_rx(
    world: &mut World<'_>,
    reader: &mut StreamReader<'_, request::rx::Open>,
) -> Result<Vec<u8>, StreamError> {
    world.run(reader.next()).map(|bytes| bytes.0.to_vec())
}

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
    // told when the ring is empty, also without an item behind it
    let gap = loop {
        match reader.try_next() {
            Ok(value) => assert_eq!(value, Some(Reading::new(kept))),
            Err(gap) => break gap,
        }
        kept += 1;
    };
    assert!((5..SENT).contains(&kept), "{kept}");
    assert_eq!(gap, dropped((SENT - kept) as u32));
    assert_eq!(reader.try_next(), Ok(None));
    on.board.ask(Do::Reading(Reading::new(SENT)));
    assert_eq!(on.world.run(reader.next()), Ok(Reading::new(SENT)));

    // the last ones have no room, and the board ends the stream
    for n in 0..SENT {
        on.board.ask(Do::Reading(Reading::new(n)));
    }
    on.board.ask(Do::EndReadings);
    on.world.pass(Duration::from_millis(100));
    let mut kept = 0;
    let gap = loop {
        match on.world.run(reader.next()) {
            Ok(value) => assert_eq!(value, Reading::new(kept)),
            Err(gap) => break gap,
        }
        kept += 1;
    };
    assert!((5..SENT).contains(&kept), "{kept}");
    assert_eq!(gap, dropped((SENT - kept) as u32));
    let end = on.world.run(reader.next());
    assert_eq!(end, Err(StreamError::Ended(RouteError::Closed)));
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

#[test]
fn a_counted_stream_on_a_line() {
    let clock = SimClock::default();
    let (peer, rx) = (Peer::with_clock(clock.clone()), Rx::new());
    let routes: [&dyn Route; 1] = [&rx];
    let mut on = on_line(&peer, &routes, &clock, WIRE, Board::new());
    let mut reader = on.thermo.rx(&rx).unwrap();
    assert_eq!(on.thermo.rx(&rx).err(), Some(RouteError::InUse));
    on.world.run(reader.opened()).unwrap();
    on.board.ask(Do::Rx(vec![1, 2]));
    on.board.ask(Do::LoseRx(5));
    on.board.ask(Do::Rx(vec![3]));
    assert_eq!(next_rx(&mut on.world, &mut reader), Ok(vec![1, 2]));
    let gap = next_rx(&mut on.world, &mut reader);
    assert_eq!(gap, missed(5, MissedBy::Device));
    assert_eq!(next_rx(&mut on.world, &mut reader), Ok(vec![3]));

    drop(reader);
    on.world.pass(CUT);
    assert_eq!(on.board.seen().opened, ["rx"]);
    assert_eq!(on.board.seen().closed, ["rx"]);
}

#[test]
fn a_counted_stream_goes_on_after_a_cut() {
    let clock = SimClock::default();
    let (peer, rx) = (Peer::with_clock(clock.clone()), Rx::new());
    let routes: [&dyn Route; 1] = [&rx];
    let mut on = on_line(&peer, &routes, &clock, WIRE, Board::new());
    let mut reader = on.thermo.rx(&rx).unwrap();
    on.world.run(reader.opened()).unwrap();
    // the second time from a position past `u32`
    let far = 1 << 33;
    for (lost, told) in [(3, 3), (far, u32::MAX - 1), (4, 4)] {
        on.board.ask(Do::Rx(vec![1, 2]));
        assert_eq!(next_rx(&mut on.world, &mut reader), Ok(vec![1, 2]));
        on.line.set_cut(true);
        on.world.pass(CUT);
        assert!(!reader.is_open());
        on.board.ask(Do::LoseRx(lost));
        on.world.pass(CUT);
        on.line.set_cut(false);
        on.world.pass(RECONNECT);
        assert!(reader.is_open());
        let gap = next_rx(&mut on.world, &mut reader);
        assert_eq!(gap, missed(told, MissedBy::Device));
    }
    on.board.ask(Do::Rx(vec![9]));
    assert_eq!(next_rx(&mut on.world, &mut reader), Ok(vec![9]));
}

#[test]
fn a_full_ring_counts_the_units_of_a_counted_stream() {
    let clock = SimClock::default();
    let (peer, rx) = (Peer::with_clock(clock.clone()), Rx::new());
    let routes: [&dyn Route; 1] = [&rx];
    let mut on = on_line(&peer, &routes, &clock, WIRE, Board::new());
    let mut reader = on.thermo.rx(&rx).unwrap();
    on.world.run(reader.opened()).unwrap();
    const SENT: u8 = 40;
    for n in 0..SENT {
        on.board.ask(Do::Rx(vec![n; 4]));
    }
    on.world.pass(CUT);
    let mut kept = 0;
    let gap = loop {
        match reader.try_next() {
            Ok(bytes) => assert_eq!(bytes.unwrap().0, [kept; 4]),
            Err(gap) => break gap,
        }
        kept += 1;
    };
    assert!((5..SENT).contains(&kept), "{kept}");
    assert_eq!(gap, dropped(u32::from(SENT - kept) * 4));
    on.board.ask(Do::Rx(vec![SENT]));
    assert_eq!(next_rx(&mut on.world, &mut reader), Ok(vec![SENT]));

    // longer than the ring: told, and the next one is there
    on.board.ask(Do::Rx(vec![0; 100]));
    on.board.ask(Do::Rx(vec![1]));
    let too_long = next_rx(&mut on.world, &mut reader);
    assert_eq!(too_long, Err(StreamError::Malformed));
    assert_eq!(next_rx(&mut on.world, &mut reader), Ok(vec![1]));
}

#[test]
fn a_reliable_stream_on_a_line() {
    let clock = SimClock::default();
    let (peer, samples) = (Peer::with_clock(clock.clone()), Samples::new());
    let routes: [&dyn Route; 1] = [&samples];
    let mut on = on_line(&peer, &routes, &clock, WIRE, Board::new());
    let mut reader = on.thermo.samples(&samples, Millis::new(5)).unwrap();
    let in_use = on.thermo.samples(&samples, Millis::new(1)).err();
    assert_eq!(in_use, Some(RouteError::InUse));
    assert_eq!(on.world.run(reader.opened()), Ok(Millis::new(5)));
    // more than the board's store has room for: what is taken is acknowledged
    for nth in 0..100 {
        on.board.ask(Do::Samples(1));
        assert_eq!(on.world.run(reader.next()), Ok(sample(nth)));
    }
    on.world.pass(RECONNECT);
    assert_eq!(reader.try_next(), Ok(None));

    drop(reader);
    on.world.pass(CUT);
    assert_eq!(on.board.seen().opened, ["samples"]);
    assert_eq!(on.board.seen().closed, ["samples"]);
}

#[test]
fn a_full_ring_loses_nothing_of_a_reliable_stream() {
    let clock = SimClock::default();
    let (peer, samples) = (Peer::with_clock(clock.clone()), Samples::new());
    let routes: [&dyn Route; 1] = [&samples];
    let mut on = on_line(&peer, &routes, &clock, WIRE, Board::new());
    let mut reader = on.thermo.samples(&samples, Millis::new(5)).unwrap();
    on.world.run(reader.opened()).unwrap();
    const SENT: u32 = 25;
    for round in 0..3 {
        let first = round * SENT;
        on.board.ask(Do::Samples(SENT));
        on.world.pass(CUT);
        let mut nth = first;
        while let Some(value) = reader.try_next().unwrap() {
            assert_eq!(value, sample(nth));
            nth += 1;
        }
        assert!((5..SENT).contains(&(nth - first)), "{nth}");
        for nth in nth..first + SENT {
            assert_eq!(on.world.run(reader.next()), Ok(sample(nth)));
        }
    }
}

#[test]
fn a_reliable_stream_goes_on_after_a_cut() {
    let clock = SimClock::default();
    let (peer, samples) = (Peer::with_clock(clock.clone()), Samples::new());
    let routes: [&dyn Route; 1] = [&samples];
    let mut on = on_line(&peer, &routes, &clock, WIRE, Board::new());
    let mut reader = on.thermo.samples(&samples, Millis::new(5)).unwrap();
    on.world.run(reader.opened()).unwrap();
    on.board.ask(Do::Samples(3));
    for nth in 0..2 {
        assert_eq!(on.world.run(reader.next()), Ok(sample(nth)));
    }
    on.world.pass(CUT);

    // fewer than the ring has room for, then more
    let mut next = 2;
    for made in [4, 25] {
        on.line.set_cut(true);
        on.world.pass(CUT);
        assert!(!reader.is_open());
        on.board.ask(Do::Samples(made));
        on.world.pass(CUT);
        on.line.set_cut(false);
        on.world.pass(RECONNECT);
        assert!(reader.is_open());
        // the newest comes at once, the others beside it: each once, none missing
        let end = if next == 2 { 3 + made } else { next + made };
        let mut taken: Vec<_> = (next..end)
            .map(|_| on.world.run(reader.next()).unwrap().nth)
            .collect();
        if next == 2 {
            assert_eq!(taken[0], 2, "it was in the ring before the cut");
        }
        taken.sort_unstable();
        assert_eq!(taken, Vec::from_iter(next..end));
        next = end;
        on.world.pass(RECONNECT);
        assert_eq!(reader.try_next(), Ok(None));
    }
    on.board.ask(Do::Samples(1));
    assert_eq!(on.world.run(reader.next()), Ok(sample(next)));
}

#[test]
fn a_reliable_stream_past_u32() {
    let clock = SimClock::default();
    let (peer, samples) = (Peer::with_clock(clock.clone()), Samples::new());
    let routes: [&dyn Route; 1] = [&samples];
    let mut on = on_line(&peer, &routes, &clock, WIRE, Board::new());
    let mut reader = on.thermo.samples(&samples, Millis::new(5)).unwrap();
    on.world.run(reader.opened()).unwrap();
    on.board.ask(Do::LoseSamples(1 << 33));
    on.board.ask(Do::Samples(1));
    // a gap of more than a `u32` is told as the longest one
    let gap = on.world.run(reader.next());
    assert_eq!(gap, missed(u32::MAX - 1, MissedBy::Device));
    assert_eq!(on.world.run(reader.next()), Ok(sample(0)));
    // more than the store and the window have room for
    for nth in 1..60 {
        on.board.ask(Do::Samples(1));
        assert_eq!(on.world.run(reader.next()), Ok(sample(nth)));
    }
    on.line.set_cut(true);
    on.world.pass(CUT);
    on.line.set_cut(false);
    on.world.pass(RECONNECT);
    on.board.ask(Do::Samples(1));
    assert_eq!(on.world.run(reader.next()), Ok(sample(60)));
}

#[test]
fn samples_longer_than_the_ring_are_told_and_acknowledged() {
    let clock = SimClock::default();
    let samples = Stream::<request::samples::Open, 32>::new();
    let peer = Peer::with_clock(clock.clone());
    let routes: [&dyn Route; 1] = [&samples];
    let mut on = on_line(&peer, &routes, &clock, WIRE, Board::new());
    let mut reader = on.thermo.samples(&samples, Millis::new(5)).unwrap();
    on.world.run(reader.opened()).unwrap();
    // more than its window
    on.board.ask(Do::Samples(10));
    for _ in 0..10 {
        assert_eq!(on.world.run(reader.next()), Err(StreamError::Malformed));
    }
    on.world.pass(RECONNECT);
    assert_eq!(reader.try_next(), Ok(None));
}

#[test]
fn a_reliable_stream_the_board_refuses() {
    let clock = SimClock::default();
    let (peer, samples) = (Peer::with_clock(clock.clone()), Samples::new());
    let routes: [&dyn Route; 1] = [&samples];
    let mut on = on_line(&peer, &routes, &clock, WIRE, Board::new());
    let mut reader = on.thermo.samples(&samples, Millis::new(0)).unwrap();
    let refused = on.world.run(reader.opened());
    assert_eq!(refused, Err(OpenError::Api(PeriodError::Zero)));
    let ended = on.world.run(reader.next());
    assert_eq!(ended, Err(StreamError::Ended(RouteError::Own)));
}

#[test]
fn a_stream_the_loop_does_not_have() {
    let clock = SimClock::default();
    let (peer, rx, samples) = (Peer::with_clock(clock.clone()), Rx::new(), Samples::new());
    let routes: [&dyn Route; 0] = [];
    let mut on = on_line(&peer, &routes, &clock, WIRE, Board::new());
    let not_listed = StreamError::Ended(RouteError::NotListed);
    let mut reader = on.thermo.rx(&rx).unwrap();
    let ended = next_rx(&mut on.world, &mut reader);
    assert_eq!(ended, Err(not_listed.clone()));
    let mut reader = on.thermo.samples(&samples, Millis::new(5)).unwrap();
    assert_eq!(on.world.run(reader.next()), Err(not_listed));
}

/// The task drops a counted stream and opens it again before the loop saw either, with the link up or down.
#[test]
fn a_counted_stream_starts_anew() {
    for is_cut in [false, true] {
        let clock = SimClock::default();
        let (peer, rx) = (Peer::with_clock(clock.clone()), Rx::new());
        let routes: [&dyn Route; 1] = [&rx];
        let mut on = on_line(&peer, &routes, &clock, WIRE, Board::new());
        let mut reader = on.thermo.rx(&rx).unwrap();
        on.world.run(reader.opened()).unwrap();
        on.board.ask(Do::Rx(vec![1]));
        on.world.pass(CUT);
        on.line.set_cut(is_cut);
        if is_cut {
            on.world.pass(CUT);
        }

        drop(reader);
        let mut reader = on.thermo.rx(&rx).unwrap();
        on.line.set_cut(false);
        on.world.run(reader.opened()).unwrap();
        on.board.ask(Do::Rx(vec![2]));
        assert_eq!(next_rx(&mut on.world, &mut reader), Ok(vec![2]));
        assert_eq!(on.board.seen().opened, ["rx", "rx"], "cut: {is_cut}");
    }
}

/// As [a_counted_stream_starts_anew], with new arguments.
#[test]
fn a_reliable_stream_starts_anew() {
    for is_cut in [false, true] {
        let clock = SimClock::default();
        let (peer, samples) = (Peer::with_clock(clock.clone()), Samples::new());
        let routes: [&dyn Route; 1] = [&samples];
        let mut on = on_line(&peer, &routes, &clock, WIRE, Board::new());
        let mut reader = on.thermo.samples(&samples, Millis::new(5)).unwrap();
        on.world.run(reader.opened()).unwrap();
        on.board.ask(Do::Samples(3));
        assert_eq!(on.world.run(reader.next()), Ok(sample(0)));
        on.world.pass(CUT);
        on.line.set_cut(is_cut);
        if is_cut {
            on.world.pass(CUT);
        }

        drop(reader);
        let mut reader = on.thermo.samples(&samples, Millis::new(7)).unwrap();
        on.line.set_cut(false);
        assert_eq!(on.world.run(reader.opened()), Ok(Millis::new(7)));
        // acknowledged from its own start: more than the window and the store have room for
        for nth in 3..60 {
            on.board.ask(Do::Samples(1));
            assert_eq!(on.world.run(reader.next()), Ok(sample(nth)));
        }
        let opened = on.board.seen().opened.clone();
        assert_eq!(opened, ["samples", "samples"], "cut: {is_cut}");
    }
}

/// While the flag is set, the client loses every frame of the board.
fn lose_frames_of_board(bus: &Bus) -> Arc<AtomicBool> {
    let is_losing = Arc::new(AtomicBool::new(false));
    let flag = is_losing.clone();
    let mut senders = BTreeSet::new();
    bus.set_faults(move |attempt| {
        senders.insert(attempt.sender);
        // `on_can` attaches the board first
        let (board, client) = (*senders.first()?, *senders.last()?);
        let is_lost = flag.load(Ordering::Relaxed) && attempt.sender == board && board != client;
        is_lost.then_some(Fault::Overrun(client))
    });
    is_losing
}

#[tokio::test(start_paused = true)]
async fn a_counted_stream_on_can_tells_lost_frames() {
    static RX: Rx = Stream::new();
    static ROUTES: [&dyn Route; 1] = [&RX];
    LocalSet::new()
        .run_until(async {
            let bus = Bus::new(BusConfig::classic(BitRate::M1));
            let is_losing = lose_frames_of_board(&bus);
            let (thermo, board) = on_can(&bus, &ROUTES, Board::new()).await;
            let mut reader = thermo.rx(&RX).unwrap();
            reader.opened().await.unwrap();
            for n in 1..=5 {
                board.ask(Do::Rx(vec![n; 20]));
                assert_eq!(reader.next().await.unwrap().0, [n; 20]);
                is_losing.store(true, Ordering::Relaxed);
                board.ask(Do::Rx(vec![0; 3]));
                tokio::time::sleep(Duration::from_millis(20)).await;
                is_losing.store(false, Ordering::Relaxed);
                board.ask(Do::Rx(vec![n]));
                let gap = reader.next().await.map(|bytes| bytes.0.to_vec());
                assert_eq!(gap, missed(3, MissedBy::Link));
                assert_eq!(reader.next().await.unwrap().0, [n]);
            }
        })
        .await;
}

#[tokio::test(start_paused = true)]
async fn a_reliable_stream_on_can_gets_lost_frames_again() {
    static SAMPLES: Samples = Stream::new();
    static ROUTES: [&dyn Route; 1] = [&SAMPLES];
    LocalSet::new()
        .run_until(async {
            let bus = Bus::new(BusConfig::classic(BitRate::M1));
            let is_losing = lose_frames_of_board(&bus);
            let (thermo, board) = on_can(&bus, &ROUTES, Board::new()).await;
            let mut reader = thermo.samples(&SAMPLES, Millis::new(5)).unwrap();
            assert_eq!(reader.opened().await, Ok(Millis::new(5)));
            let mut next = 0;
            // with samples behind the lost ones, and without
            for behind in [4, 0, 1, 0, 15] {
                is_losing.store(true, Ordering::Relaxed);
                board.ask(Do::Samples(4));
                tokio::time::sleep(Duration::from_millis(20)).await;
                is_losing.store(false, Ordering::Relaxed);
                board.ask(Do::Samples(behind));
                for nth in next..next + 4 + behind {
                    assert_eq!(reader.next().await, Ok(sample(nth)));
                }
                next += 4 + behind;
            }
        })
        .await;
}
