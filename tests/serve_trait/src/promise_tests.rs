//! The promise client of a local trait (CLT-102), on a runtime the tests step by hand.
use crate::levels::{LocalGauge, LocalPlant};
use futures_lite::stream;
use im_promise::{Failure, FollowEnd, Manual, Runtime, Settings, Wake};
use serve_trait_gauge_api::{Gauge, GaugePromises, Reading};
use serve_trait_levels_api::{
    ChannelDyn, ChannelIdx, DeskDyn, Level, PlantDyn, PlantError, PlantPromises, UnitDyn,
};
use std::sync::Arc;
use std::sync::atomic::{AtomicU32, Ordering};
use std::time::Duration;
use wire_weaver::call::{CallError, Error, ErrorKind, ItemStream, item_stream};
use wire_weaver::promise::Streamed;
use wire_weaver::{CallContext, Principal};

fn promises(gauge: impl Gauge + 'static) -> (GaugePromises, Manual) {
    let (runtime, manual) = Runtime::manual(Wake::None, Settings::default());
    (
        GaugePromises::new(Arc::new(gauge), runtime, CallContext::local()),
        manual,
    )
}

#[test]
fn calls_reads_writes_and_streams_answer_through_promises() {
    let (gauge, manual) = promises(LocalGauge::new(Reading(0)));
    let mut reading = gauge.reading();
    assert!(reading.is_waiting(), "nothing runs before the runtime does");
    manual.settle();
    assert_eq!(reading.take().map(|r| r.ok()), Some(Some(Reading(100))));

    let mut write = gauge.write_zero(Reading(1));
    manual.settle();
    assert!(matches!(write.take(), Some(Ok(()))));
    let mut zero = gauge.read_zero();
    let mut reading = gauge.reading();
    manual.settle();
    assert_eq!(zero.take().map(|r| r.ok()), Some(Some(Reading(1))));
    assert_eq!(reading.take().map(|r| r.ok()), Some(Some(Reading(99))));

    let mut readings = gauge.readings();
    manual.settle();
    let items: Vec<_> = readings.take(10).into_iter().map(Result::ok).collect();
    assert_eq!(items, [0, 1, 2].map(|n| Some(Reading(n))));
    assert_eq!(readings.ended(), Some(FollowEnd::Ended));
    assert_eq!(reading.name(), "GaugeApi::reading");
}

/// Fails each call's first try as unavailable, and the stream's open every time.
#[derive(Default)]
struct Flaky {
    tries: AtomicU32,
}

impl Flaky {
    fn first_fails(&self) -> Result<(), Error> {
        match self.tries.fetch_add(1, Ordering::Relaxed) % 2 {
            0 => Err(Error::new(ErrorKind::Unavailable, "not yet")),
            _ => Ok(()),
        }
    }
}

impl Gauge for Flaky {
    async fn reading(&self, _cx: &CallContext) -> Result<Reading, Error> {
        self.first_fails().map(|()| Reading(7))
    }

    async fn read_zero(&self, _cx: &CallContext) -> Result<Reading, Error> {
        self.first_fails().map(|()| Reading(0))
    }

    async fn write_zero(&self, _cx: &CallContext, _zero: Reading) -> Result<(), Error> {
        self.first_fails()
    }

    async fn readings(&self, _cx: &CallContext) -> Result<ItemStream<Reading>, Error> {
        Err(Error::new(ErrorKind::Denied, "no"))?;
        Ok(item_stream(stream::empty()))
    }
}

#[test]
fn read_effects_and_writes_retry_a_transient_error_and_a_failed_open_is_an_item() {
    let (gauge, manual) = promises(Flaky::default());
    let mut reading = gauge.reading();
    manual.advance(Duration::from_secs(10));
    assert_eq!(reading.take().map(|r| r.ok()), Some(Some(Reading(7))));
    let mut write = gauge.write_zero(Reading(3));
    manual.advance(Duration::from_secs(10));
    assert!(
        matches!(write.take(), Some(Ok(()))),
        "a write sets a value: tried again"
    );

    let mut readings = gauge.readings();
    manual.settle();
    let items = readings.take(10);
    assert!(
        matches!(&items[..], [Err(e)] if e.kind() == ErrorKind::Denied),
        "{items:?}"
    );
    assert_eq!(readings.ended(), Some(FollowEnd::Ended));
}

#[test]
fn a_promise_ends_with_the_last_try_failure() {
    struct Down;
    impl Gauge for Down {
        async fn reading(&self, _cx: &CallContext) -> Result<Reading, Error> {
            Err(Error::new(ErrorKind::Unavailable, "down"))
        }
        async fn read_zero(&self, _cx: &CallContext) -> Result<Reading, Error> {
            Err(Error::new(ErrorKind::Denied, "no"))
        }
        async fn write_zero(&self, _cx: &CallContext, _zero: Reading) -> Result<(), Error> {
            Err(Error::new(ErrorKind::Denied, "no"))
        }
        async fn readings(&self, _cx: &CallContext) -> Result<ItemStream<Reading>, Error> {
            Ok(item_stream(stream::empty()))
        }
    }
    let (gauge, manual) = promises(Down);
    let mut reading = gauge.reading();
    let mut zero = gauge.read_zero();
    manual.advance(Duration::from_secs(60));
    let tries = Settings::default().backoff.tries_max.get();
    assert!(
        matches!(reading.take(), Some(Err(Failure::Failed { attempts, .. })) if attempts == tries),
        "a transient error is tried up to the backoff's tries"
    );
    assert!(
        matches!(zero.take(), Some(Err(Failure::Failed { attempts: 1, .. }))),
        "a denied read is not tried again"
    );
}

#[test]
fn nested_levels_are_sub_clients_and_calls_carry_the_client_context() {
    const ASKER: Principal = Principal(7);
    let plant = Arc::new(LocalPlant::default());
    let (runtime, manual) = Runtime::manual(Wake::None, Settings::default());
    let cx = CallContext::local().with_principal(ASKER);
    let promises = PlantPromises::new(plant.clone(), runtime, cx);
    assert_eq!(promises.desk().context().principal, Some(ASKER));

    let mut ping = promises.desk().ping(Level(3));
    let mut gain = promises.unit(1).channel(ChannelIdx(1)).gain(Level(3));
    let mut refused = promises.unit(0).channel(ChannelIdx(0)).gain(Level(0));
    let mut zero = promises.gauge().read_zero();
    manual.settle();
    assert_eq!(ping.take().map(|r| r.ok()), Some(Some(Level(4))));
    assert_eq!(gain.take().map(|r| r.ok()), Some(Some(Level(6))));
    assert!(
        matches!(
            refused.take(),
            Some(Err(Failure::Failed {
                error: CallError::Api(PlantError::Refused),
                ..
            }))
        ),
        "the level's own error"
    );
    assert_eq!(zero.take().map(|r| r.ok()), Some(Some(Reading(0))));
    assert_eq!(
        *plant.desk.pinged_for.lock().expect("not poisoned"),
        [Some(ASKER)],
        "the call ran with the client's context"
    );

    let mut missing = promises.unit(9).id();
    manual.advance(Duration::from_secs(10));
    assert!(
        matches!(&missing.take(), Some(Err(Failure::Failed { error, .. })) if error.kind() == ErrorKind::BadIndex),
        "a missing element fails the call"
    );

    let mut ticks = promises.unit(1).ticks(Level(2));
    let mut refused = promises.unit(1).ticks(Level(0));
    manual.settle();
    assert_eq!(
        ticks
            .take(8)
            .into_iter()
            .map(|t| t.ok())
            .collect::<Vec<_>>(),
        [
            Some(Streamed::Opened(Level(2))),
            Some(Streamed::Item(Level(1))),
            Some(Streamed::Item(Level(2)))
        ],
        "the open's answer first, then the items"
    );
    assert_eq!(ticks.ended(), Some(FollowEnd::Ended));
    assert!(
        matches!(
            refused.take(8).as_slice(),
            [Err(CallError::Api(PlantError::Refused))]
        ),
        "a refused open is the one item"
    );
    let mut steps = promises.unit(1).steps(Level(2));
    let mut missing = promises.unit(9).steps(Level(2));
    manual.settle();
    let steps: Vec<_> = steps.take(8).into_iter().map(Result::ok).collect();
    assert_eq!(
        steps,
        [
            Some(Streamed::Opened(Level(1))),
            Some(Streamed::Item(Level(1))),
            Some(Streamed::Item(Level(2)))
        ],
        "an open without an error of its own"
    );
    assert!(matches!(missing.take(8).as_slice(), [Err(_)]));

    let mut both = promises.run(
        im_promise::Spec::read("plant.both"),
        |plant, cx| async move {
            let desk = plant.desk();
            let pinged = desk.ping(&cx, Level(1)).await.map_err(CallError::from)?;
            let unit = plant.unit(1)?;
            let channel = unit.channel(ChannelIdx(0))?;
            let gained = channel.gain(&cx, Level(5)).await?;
            Ok::<_, CallError<PlantError>>((pinged, gained))
        },
    );
    manual.settle();
    assert_eq!(
        both.take().map(|r| r.ok()),
        Some(Some((Level(2), Level(5)))),
        "two calls, one answer"
    );

    let other = promises.with_context(CallContext::local());
    let mut ping = other.desk().ping(Level(1));
    manual.settle();
    assert!(matches!(ping.take(), Some(Ok(_))));
    assert_eq!(
        plant.desk.pinged_for.lock().expect("not poisoned").last(),
        Some(&None),
        "with_context replaces the context"
    );
}
