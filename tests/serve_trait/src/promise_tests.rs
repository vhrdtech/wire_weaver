//! The promise client of a local trait (CLT-102), on a runtime the tests step by hand.
use crate::levels::LocalGauge;
use futures_lite::stream;
use im_promise::{Failure, FollowEnd, Manual, Runtime, Settings, Wake};
use serve_trait_gauge_api::{Gauge, GaugePromises, Reading};
use std::sync::Arc;
use std::sync::atomic::{AtomicU32, Ordering};
use std::time::Duration;
use wire_weaver::CallContext;
use wire_weaver::call::{Error, ErrorKind, ItemStream, item_stream};

fn promises(gauge: impl Gauge + 'static) -> (GaugePromises, Manual) {
    let (runtime, manual) = Runtime::manual(Wake::None, Settings::default());
    (GaugePromises::new(Arc::new(gauge), runtime), manual)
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
