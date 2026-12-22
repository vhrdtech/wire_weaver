//! Batched properties observed by path (CLT-111).

use super::*;
use futures_lite::StreamExt;
use wire_weaver::CallContext;
use wire_weaver::by_path::{ByPath, PathOp, observable};
use wire_weaver::observe::{ObserveMode, ObserveProperty, Observed};

/// The samples of a batched property come one by one with their device times, each as the
/// bytes a read answers.
async fn by_path_gets_every_sample(variant: Variant) {
    let mut b = Bench::start(variant, "observe_batched/by_path", 512).await;
    let api = b.client.cmd.device_introspect().expect("introspection");
    let batched: Vec<_> = observable(&api.api_bundle, &[])
        .expect("the root")
        .iter()
        .map(|p| (p.index, p.batched))
        .collect();
    assert_eq!(batched, [(CURRENT, true), (READING, true), (MODE, false)]);
    let mode = ObserveMode::Samples {
        every: Micros::new(10),
        max_age: Micros::new(5_000),
    };
    let asked = [CURRENT, READING].map(|index| ObserveProperty { index, mode });
    let observation = b
        .client
        .cmd
        .request(&CallContext::local(), &[], PathOp::Observe(asked.to_vec()))
        .await
        .unwrap()
        .into_observation()
        .unwrap();
    assert_eq!(observation.granted, asked);
    assert_eq!(observation.refused, []);
    let mut updates = observation.updates;
    let t0 = (1u64 << 32) - 600;
    feed(&mut b, 30, t0, 40, 100).await;
    let (mut current, mut readings) = (vec![], vec![]);
    while current.len() < 30 || readings.len() < 30 {
        let item = tokio::time::timeout(Duration::from_secs(5), updates.next())
            .await
            .expect("a sample in time")
            .expect("goes on")
            .unwrap();
        match item {
            Observed::Value {
                index: CURRENT,
                t,
                value,
            } => current.push((full_us(t), i32::from_ww_bytes(&value).unwrap())),
            Observed::Value {
                index: READING,
                t,
                value,
            } => readings.push((full_us(t), Reading::from_ww_bytes(&value).unwrap())),
            other => panic!("{other:?}"),
        }
    }
    let expected = |i: i32| (t0 + i as u64 * 40, 100 + i);
    assert_eq!(current, (0..30).map(expected).collect::<Vec<_>>());
    let expected = (0..30).map(expected).map(|(t, v)| (t, reading(v)));
    assert_eq!(readings, expected.collect::<Vec<_>>());
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn by_path_gets_every_sample_sampler() {
    by_path_gets_every_sample(Variant::Sampler).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn by_path_gets_every_sample_cells() {
    by_path_gets_every_sample(Variant::Cells).await;
}
