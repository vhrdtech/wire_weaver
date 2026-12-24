//! Observed properties (CLT-128).

use std::collections::BTreeSet;
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use board_sim::tasks::SimClock;
use client_routes_api::{Mode, Reading};
use embassy_futures::poll_once;
use tokio::task::LocalSet;
use wire_weaver::shrink_wrap::nib32::UNib32;
use ww_can_sim::{BitRate, Bus, BusConfig, Fault};
use ww_client_server::observe::ObserveMode;
use ww_device::client::observe::{ObserveError, ObserveRefused, Sample, SampleError};
use ww_device::client::{Observed, Peer, Route, RouteError, Samples};
use ww_si::{Micros, Overflow, Prefix, Rounding, Second};

use crate::device::{Board, Do, WIRE};
use crate::harness::{on_can, on_line};

/// Samples of one batch of the board.
const BATCH: i16 = 8;
const ALL: Micros<UNib32> = Micros::new(UNib32(0));
const AGE_MAX: Micros<UNib32> = Micros::new(UNib32(10_000));
const ON_CHANGE: ObserveMode = ObserveMode::OnChange {
    min: Micros::new(UNib32(1000)),
};
/// Longer than the board waits with an update.
const UPDATED: Duration = Duration::from_millis(30);

type Currents = Samples<Reading, 1024>;

/// A batch of samples that count up from `first`.
fn batch(first: i16) -> Do {
    Do::Current((first..first + BATCH).map(Reading::new).collect())
}

fn micros(t: Option<Second>) -> u32 {
    let t = t.expect("the board has a clock");
    t.to_in::<u32>(Prefix::Micro, Rounding::Truncate, Overflow::Wrap)
        .expect("a time in us")
}

/// Whether `batch` came whole: values that count up from `first`, 1 ms apart.
fn assert_batch(batch: &[Sample<Reading>], first: i16) {
    let start = micros(batch[0].t);
    for (nth, sample) in (0..).zip(batch) {
        assert_eq!(sample.value, Reading::new(first + nth));
        assert_eq!(micros(sample.t), start + nth as u32 * 1000);
    }
    assert_eq!(batch.len(), BATCH as usize);
}

#[test]
fn a_value_is_replaced_before_it_is_read() {
    let clock = SimClock::default();
    let (peer, position) = (Peer::with_clock(clock.clone()), Observed::new());
    let routes: [&dyn Route; 1] = [&position];
    let mut on = on_line(&peer, &routes, &clock, WIRE, Board::new());
    let axis = on.thermo.axis();
    let mut watch = axis.observe_position(&position, ON_CHANGE).unwrap();
    assert!(!watch.is_open());
    assert_eq!(watch.latest(), None);
    let again = on.thermo.axis().observe_position(&position, ON_CHANGE);
    assert_eq!(again.err(), Some(RouteError::InUse));
    // the board sends the value once at first
    assert_eq!(on.world.run(watch.changed()), Ok(0));
    assert!(watch.is_open());
    assert!(poll_once(watch.changed()).is_pending());

    for value in 1..=3 {
        on.board.ask(Do::Position(value));
        on.world.pass(UPDATED);
        assert_eq!(watch.latest(), Some(value));
    }
    assert_eq!(on.world.run(watch.changed()), Ok(3));
    assert!(poll_once(watch.changed()).is_pending());
    assert_eq!(watch.latest(), Some(3));
}

#[test]
fn each_property_of_a_level_is_asked_for_by_itself() {
    let clock = SimClock::default();
    let peer = Peer::with_clock(clock.clone());
    let (position, moving) = (Observed::new(), Observed::new());
    let routes: [&dyn Route; 2] = [&position, &moving];
    let mut on = on_line(&peer, &routes, &clock, WIRE, Board::new());
    let axis = on.thermo.axis();
    let mut at = axis.observe_position(&position, ON_CHANGE).unwrap();
    assert_eq!(on.world.run(at.changed()), Ok(0));
    let axis = on.thermo.axis();
    let mut is_moving = axis.observe_is_moving(&moving, ON_CHANGE).unwrap();
    assert_eq!(on.world.run(is_moving.changed()), Ok(false));

    // both in one update
    on.board.ask(Do::Position(-5));
    on.board.ask(Do::Moving(true));
    on.world.pass(UPDATED);
    assert_eq!(at.latest(), Some(-5));
    assert_eq!(is_moving.latest(), Some(true));

    // one stops, the other goes on
    drop(at);
    on.board.ask(Do::Moving(false));
    on.world.pass(UPDATED);
    assert_eq!(is_moving.latest(), Some(false));
    assert!(is_moving.is_open());
}

#[test]
fn a_property_is_observed_again_after_a_reconnect() {
    let clock = SimClock::default();
    let (peer, position) = (Peer::with_clock(clock.clone()), Observed::new());
    let routes: [&dyn Route; 1] = [&position];
    let mut on = on_line(&peer, &routes, &clock, WIRE, Board::new());
    let axis = on.thermo.axis();
    let mut watch = axis.observe_position(&position, ON_CHANGE).unwrap();
    assert_eq!(on.world.run(watch.changed()), Ok(0));

    on.line.set_cut(true);
    on.world.pass(Duration::from_millis(100));
    on.board.ask(Do::Position(9));
    on.world.pass(UPDATED);
    assert!(!watch.is_open());
    assert_eq!(watch.latest(), Some(0), "the old value stays");
    assert!(poll_once(watch.changed()).is_pending());

    on.line.set_cut(false);
    assert_eq!(on.world.run(watch.changed()), Ok(9));
    assert!(watch.is_open());
    on.board.ask(Do::Position(10));
    assert_eq!(on.world.run(watch.changed()), Ok(10));
}

#[test]
fn a_refused_property_says_why() {
    let clock = SimClock::default();
    let (peer, position) = (Peer::with_clock(clock.clone()), Observed::new());
    let routes: [&dyn Route; 1] = [&position];
    let mut on = on_line(&peer, &routes, &clock, WIRE, Board::new());
    // the board has no batches of it
    let samples = ObserveMode::Samples {
        every: ALL,
        max_age: AGE_MAX,
    };
    let axis = on.thermo.axis();
    let mut watch = axis.observe_position(&position, samples).unwrap();
    let refused = Err(ObserveError::Refused(ObserveRefused::Mode));
    assert_eq!(on.world.run(watch.changed()), refused);
    assert_eq!(on.world.run(watch.changed()), refused);
    assert!(!watch.is_open());

    drop(watch);
    let axis = on.thermo.axis();
    let mut watch = axis.observe_position(&position, ON_CHANGE).unwrap();
    assert_eq!(on.world.run(watch.changed()), Ok(0));
}

#[test]
fn a_batched_property_has_a_newest_value_too() {
    let clock = SimClock::default();
    let (peer, current) = (Peer::with_clock(clock.clone()), Observed::new());
    let routes: [&dyn Route; 1] = [&current];
    let mut on = on_line(&peer, &routes, &clock, WIRE, Board::new());
    let mut watch = on.thermo.observe_current(&current, ON_CHANGE).unwrap();
    assert_eq!(on.world.run(watch.changed()), Ok(Reading::new(0)));
    on.board.ask(batch(1));
    assert_eq!(on.world.run(watch.changed()), Ok(Reading::new(BATCH)));

    // of a batch the last sample
    drop(watch);
    let samples = ObserveMode::Samples {
        every: ALL,
        max_age: AGE_MAX,
    };
    let mut watch = on.thermo.observe_current(&current, samples).unwrap();
    on.world.pass(UPDATED);
    on.board.ask(batch(11));
    assert_eq!(on.world.run(watch.changed()), Ok(Reading::new(10 + BATCH)));
}

#[test]
fn every_sample_comes_beside_another_property() {
    let clock = SimClock::default();
    let peer = Peer::with_clock(clock.clone());
    let (currents, mode) = (Currents::new(), Observed::new());
    let routes: [&dyn Route; 2] = [&currents, &mode];
    let mut on = on_line(&peer, &routes, &clock, WIRE, Board::new());
    let mut reader = on.thermo.sample_current(&currents, ALL, AGE_MAX).unwrap();
    let mut watch = on.thermo.observe_mode(&mode, ON_CHANGE).unwrap();
    assert_eq!(on.world.run(watch.changed()), Ok(Mode::Idle));
    on.world.pass(UPDATED);
    assert!(reader.is_open());
    let again = on.thermo.sample_current(&currents, ALL, AGE_MAX);
    assert_eq!(again.err(), Some(RouteError::InUse));

    let mut read = |on: &mut crate::harness::OnLine<'_>, first| {
        let samples: Vec<_> = (0..BATCH)
            .map(|_| on.world.run(reader.next()).unwrap())
            .collect();
        assert_batch(&samples, first);
    };
    on.board.ask(batch(1));
    on.board.ask(Do::Mode(Mode::Run));
    read(&mut on, 1);
    // its slot is behind the one of the batch
    on.world.pass(UPDATED);
    assert_eq!(watch.latest(), Some(Mode::Run));

    // the loop asks for both again; samples taken without a link are gone
    on.board.ask(batch(11));
    on.world.pass(UPDATED);
    on.line.set_cut(true);
    on.world.pass(Duration::from_millis(100));
    on.board.ask(batch(21));
    on.world.pass(UPDATED);
    on.line.set_cut(false);
    on.world.pass(Duration::from_millis(2000));
    on.board.ask(batch(31));
    read(&mut on, 11);
    read(&mut on, 31);
    assert!(watch.is_open());
}

#[test]
fn a_full_ring_drops_the_newest_samples_and_counts_them() {
    const SENT: i16 = 5 * BATCH;
    let clock = SimClock::default();
    let peer = Peer::with_clock(clock.clone());
    let currents = Samples::<Reading, 64>::new();
    let routes: [&dyn Route; 1] = [&currents];
    let mut on = on_line(&peer, &routes, &clock, WIRE, Board::new());
    let mut reader = on.thermo.sample_current(&currents, ALL, AGE_MAX).unwrap();
    on.world.pass(UPDATED);
    for nth in 0..SENT / BATCH {
        on.board.ask(batch(nth * BATCH));
        on.world.pass(UPDATED);
    }
    let mut kept = 0;
    while let core::task::Poll::Ready(read) = poll_once(reader.next()) {
        assert_eq!(read.map(|sample| sample.value), Ok(Reading::new(kept)));
        kept += 1;
    }
    assert!((1..SENT).contains(&kept), "{kept} samples fit");
    on.board.ask(batch(SENT));
    let missed = SampleError::Missed((SENT - kept) as u32);
    assert_eq!(on.world.run(reader.next()), Err(missed));
    let next = on.world.run(reader.next()).unwrap();
    assert_eq!(next.value, Reading::new(SENT));
}

/// Another task opens a property without a turn of the loop between, with the link up or down.
fn reopen_a_property(is_cut: bool) {
    let clock = SimClock::default();
    let (peer, position) = (Peer::with_clock(clock.clone()), Observed::new());
    let routes: [&dyn Route; 1] = [&position];
    let mut on = on_line(&peer, &routes, &clock, WIRE, Board::new());
    let axis = on.thermo.axis();
    let mut watch = axis.observe_position(&position, ON_CHANGE).unwrap();
    assert_eq!(on.world.run(watch.changed()), Ok(0));
    // it isn't read
    on.board.ask(Do::Position(4));
    on.world.pass(UPDATED);
    if is_cut {
        on.line.set_cut(true);
        on.world.pass(Duration::from_millis(100));
    }

    drop(watch);
    let axis = on.thermo.axis();
    let mut watch = axis.observe_position(&position, ON_CHANGE).unwrap();
    assert!(!watch.is_open());
    assert_eq!(watch.latest(), None);
    assert!(poll_once(watch.changed()).is_pending());
    if is_cut {
        on.line.set_cut(false);
    }
    assert_eq!(on.world.run(watch.changed()), Ok(4));
    assert!(watch.is_open());
    on.board.ask(Do::Position(5));
    assert_eq!(on.world.run(watch.changed()), Ok(5));
}

#[test]
fn a_property_starts_anew() {
    reopen_a_property(false);
}

#[test]
fn a_property_starts_anew_while_the_link_is_down() {
    reopen_a_property(true);
}

/// As [reopen_a_property], for samples.
fn reopen_samples(is_cut: bool) {
    let clock = SimClock::default();
    let (peer, currents) = (Peer::with_clock(clock.clone()), Currents::new());
    let routes: [&dyn Route; 1] = [&currents];
    let mut on = on_line(&peer, &routes, &clock, WIRE, Board::new());
    let mut reader = on.thermo.sample_current(&currents, ALL, AGE_MAX).unwrap();
    on.world.pass(UPDATED);
    on.board.ask(batch(1));
    on.world.pass(UPDATED);
    let first = on.world.run(reader.next()).unwrap();
    assert_eq!(first.value, Reading::new(1));
    if is_cut {
        on.line.set_cut(true);
        on.world.pass(Duration::from_millis(100));
    }

    drop(reader);
    let mut reader = on.thermo.sample_current(&currents, ALL, AGE_MAX).unwrap();
    assert!(!reader.is_open());
    assert!(poll_once(reader.next()).is_pending());
    if is_cut {
        on.line.set_cut(false);
    }
    on.world.pass(Duration::from_millis(2000));
    assert!(reader.is_open());
    on.board.ask(batch(11));
    let samples: Vec<_> = (0..BATCH)
        .map(|_| on.world.run(reader.next()).unwrap())
        .collect();
    assert_batch(&samples, 11);
}

#[test]
fn samples_start_anew() {
    reopen_samples(false);
}

#[test]
fn samples_start_anew_while_the_link_is_down() {
    reopen_samples(true);
}

#[tokio::test(start_paused = true)]
async fn samples_on_can_with_lost_frames() {
    static CURRENTS: Currents = Samples::new();
    static POSITION: Observed<i32> = Observed::new();
    static ROUTES: [&dyn Route; 2] = [&CURRENTS, &POSITION];
    LocalSet::new()
        .run_until(async {
            let bus = Bus::new(BusConfig::classic(BitRate::M1));
            let senders = Arc::new(Mutex::new(BTreeSet::new()));
            let (seen, is_bad) = (senders.clone(), Arc::new(AtomicBool::new(false)));
            let (loses, lost) = (is_bad.clone(), Arc::new(AtomicU32::new(0)));
            let count = lost.clone();
            // the client loses every second frame of the board while the bus is bad
            bus.set_faults(move |attempt| {
                let mut seen = seen.lock().unwrap();
                seen.insert(attempt.sender);
                // the board is attached first
                let client = *seen.last()?;
                if !loses.load(Ordering::Relaxed) || attempt.sender == client {
                    return None;
                }
                let nth = count.fetch_add(1, Ordering::Relaxed);
                (nth % 2 == 0).then_some(Fault::Overrun(client))
            });
            let (thermo, board) = on_can(&bus, &ROUTES, Board::new()).await;
            assert_eq!(senders.lock().unwrap().len(), 2, "both nodes sent");
            let mut reader = thermo.sample_current(&CURRENTS, ALL, AGE_MAX).unwrap();
            let axis = thermo.axis();
            let mut watch = axis.observe_position(&POSITION, ON_CHANGE).unwrap();
            assert_eq!(watch.changed().await, Ok(0));
            tokio::time::sleep(UPDATED).await;
            assert!(reader.is_open());

            for (first, is_lost) in [(0, false), (10, true), (20, false), (30, true), (40, false)] {
                is_bad.store(is_lost, Ordering::Relaxed);
                board.ask(batch(first));
                tokio::time::sleep(UPDATED).await;
                is_bad.store(false, Ordering::Relaxed);
                if is_lost {
                    assert!(poll_once(reader.next()).is_pending());
                    continue;
                }
                let mut samples = vec![];
                for _ in 0..BATCH {
                    samples.push(reader.next().await.unwrap());
                }
                assert_batch(&samples, first);
            }
            assert!(lost.load(Ordering::Relaxed) > 0, "frames were lost");
            assert!(reader.is_open() && watch.is_open());
            board.ask(Do::Position(7));
            assert_eq!(watch.changed().await, Ok(7));
        })
        .await;
}
