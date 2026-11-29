//! The analyzer as a host sees it: the simulated device served over the in-process WebSocket, on tokio's paused
//! clock, so time moves only when both ends wait. The `*_example` modules are the examples whose output the book
//! shows; their `main` only runs from `cargo run`.

mod book;
mod positions;
mod stores;

#[path = "../../examples/edges.rs"]
#[expect(dead_code, reason = "main runs from cargo run, not here")]
mod edges_example;
#[path = "../../examples/record.rs"]
#[expect(dead_code, reason = "main runs from cargo run, not here")]
mod record_example;
#[path = "../../examples/resume.rs"]
#[expect(dead_code, reason = "main runs from cargo run, not here")]
mod resume_example;

use capture::Analyzer;
use capture_api::{Edge, StreamConfig};
use tokio::sync::oneshot;
use wire_weaver_client::in_process;
use wire_weaver_client::{Cause, PositionedStream, Run, StreamEvent};
use ww_si::{Fixed, Index};

/// Runs `test` against a simulated analyzer at `path`.
async fn with_device<F: Future<Output = ()>>(path: &str, test: impl FnOnce(Analyzer) -> F) {
    let local = tokio::task::LocalSet::new();
    let (stop_tx, stop_rx) = oneshot::channel::<()>();
    let device = local.spawn_local(capture::simulated(in_process::ws_device(path), async {
        _ = stop_rx.await;
    }));
    local
        .run_until(async {
            let host = Analyzer::config(|c| c.in_process_path(path.to_owned()).no_ww_usb())
                .connect()
                .await
                .expect("connects");
            test(host).await;
            _ = stop_tx.send(());
            device.await.expect("the device runs to its stop");
        })
        .await;
}

fn config(rate: u32) -> StreamConfig {
    StreamConfig {
        rate: Fixed::try_new(rate).unwrap(),
        trigger: Index::try_new(0).unwrap(),
    }
}

async fn next_item<T: wire_weaver::prelude::DeserializeShrinkWrapOwned>(
    s: &mut PositionedStream<T>,
) -> StreamEvent<T> {
    s.recv_event().await.expect("an event")
}

#[tokio::test(start_paused = true)]
async fn a_recording_arrives_complete_and_in_order() {
    with_device("capture/in_order", |host| async move {
        let (actual, mut samples) = host
            .samples(config(1_000_000))
            .call()
            .await
            .unwrap()
            .unwrap();
        assert_eq!(actual.rate.get(), 1_000_000);
        host.record(Fixed::try_new(300).unwrap())
            .call()
            .await
            .unwrap();
        let mut bytes = vec![];
        while bytes.len() < 300 {
            match next_item(&mut samples).await {
                StreamEvent::Item {
                    pos,
                    units,
                    run,
                    value,
                    ..
                } => {
                    assert_eq!((pos, run), (bytes.len() as u64, Run::Live));
                    assert_eq!(units, value.0.len() as u64);
                    bytes.extend(value.0);
                }
                ev => panic!("{ev:?}"),
            }
        }
        let expected: Vec<u8> = (0..300u32).map(|i| i.to_le_bytes()[0]).collect();
        assert_eq!(bytes, expected);
    })
    .await;
}

#[tokio::test(start_paused = true)]
async fn the_rate_is_the_nearest_one_below() {
    with_device("capture/rate", |host| async move {
        let (actual, _) = host
            .samples(config(10_000_000))
            .call()
            .await
            .unwrap()
            .unwrap();
        // 24 MHz divided by 3
        assert_eq!(actual.rate.get(), 8_000_000);
        let refused = host.samples(config(30_000_000)).call().await.unwrap();
        assert!(refused.is_err());
    })
    .await;
}

#[tokio::test(start_paused = true)]
async fn edges_past_the_device_limit_are_counted() {
    with_device("capture/edges", |host| async move {
        let mut edges = host.edges().call().await.unwrap();
        let (_, _samples) = host
            .samples(config(1_000_000))
            .call()
            .await
            .unwrap()
            .unwrap();
        // input 0 changes at every sample: 99 edges in 100 samples, 8 of them sent
        host.record(Fixed::try_new(100).unwrap())
            .call()
            .await
            .unwrap();
        for i in 0..capture::EDGES_PER_BURST_MAX as u64 {
            match next_item(&mut edges).await {
                StreamEvent::Item { pos, value, .. } => {
                    assert_eq!(pos, i);
                    assert_eq!(
                        value,
                        Edge {
                            at: Index::new(i as u32 + 1),
                            rising: i % 2 == 0
                        }
                    );
                }
                ev => panic!("{ev:?}"),
            }
        }
        // the next burst starts after the 91 lost: the host sees where, and how many
        host.record(Fixed::try_new(2).unwrap())
            .call()
            .await
            .unwrap();
        match next_item(&mut edges).await {
            StreamEvent::Gap {
                at, units, cause, ..
            } => assert_eq!((at, units, cause), (8, 91, Cause::Device)),
            ev => panic!("{ev:?}"),
        }
    })
    .await;
}

#[tokio::test(start_paused = true)]
async fn a_resumed_recording_backfills_what_the_host_missed() {
    with_device("capture/resume", |host| async move {
        let (_, mut samples) = host
            .samples(config(1_000_000))
            .call()
            .await
            .unwrap()
            .unwrap();
        host.record(Fixed::try_new(64).unwrap())
            .call()
            .await
            .unwrap();
        assert!(matches!(
            next_item(&mut samples).await,
            StreamEvent::Item { .. }
        ));
        let cursor = samples.cursor().expect("a cursor after an item");
        samples.close().await.unwrap();
        drop(samples);
        host.record(Fixed::try_new(128).unwrap())
            .call()
            .await
            .unwrap();
        let mut samples = host.samples_resume(cursor).call().await.unwrap();
        let mut total = 0;
        while total < 128 {
            match next_item(&mut samples).await {
                StreamEvent::Item { units, .. } => total += units,
                StreamEvent::Resumed { .. } | StreamEvent::BackfillDone => {}
                ev => panic!("{ev:?}"),
            }
        }
        assert_eq!(total, 128);
    })
    .await;
}

#[tokio::test(start_paused = true)]
async fn recording_before_opening_is_refused() {
    with_device("capture/not_open", |host| async move {
        let refused = host.record(Fixed::try_new(10).unwrap()).call().await;
        assert!(refused.is_err(), "{refused:?}");
    })
    .await;
}
