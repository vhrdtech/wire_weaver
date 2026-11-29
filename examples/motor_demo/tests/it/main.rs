//! The controller against the simulated motor, the demo device observed through the generated client, the command
//! line, and what the book shows of them, checked against `docs/generated/motor_demo/`.

mod book;
mod book_samples;
mod book_tiers;
mod cli;
mod controller;
mod observe;

use std::time::Duration;

use motor_demo::client::MotorDemo;
use motor_demo::device::{self, Medium, Options};
use motor_demo::host::LevelRequest;
use motor_demo::host::{Session, observe as subscribe};
use motor_demo::stats::{Level, Stats, Window, find};
use ww_client_server::observe::ObserveMode;

/// Runs `test` against a device on `medium`, both on this test's thread: on the paused clock the device's simulated
/// time follows the clock, so a run repeats itself on every PC.
async fn with_device<F: Future<Output = ()>>(
    medium: Medium,
    opts: Options,
    test: impl FnOnce(MotorDemo) -> F,
) {
    let (Medium::InProcess(path) | Medium::SimulatedUdp(path)) = &medium else {
        panic!("a test's device is in this process, not {medium:?}");
    };
    let path = path.clone();
    let local = tokio::task::LocalSet::new();
    let bound = device::bind(&medium).expect("registers");
    local.spawn_local(async move {
        bound.serve(opts).await.expect("the device serves");
    });
    local
        .run_until(async {
            let client = MotorDemo::config(|c| c.in_process_path(path.clone()).no_ww_usb())
                .connect()
                .await
                .expect("connects");
            test(client).await;
        })
        .await;
}

fn in_process(path: &str) -> Medium {
    Medium::InProcess(path.to_owned())
}

/// A request for the properties `names` of one level, each in `mode`.
fn request(names: &[&str], mode: ObserveMode, budget: Option<u32>) -> LevelRequest {
    let props: Vec<_> = names.iter().map(|n| find(n).expect("a property")).collect();
    LevelRequest {
        level: props[0].level,
        modes: props.iter().map(|p| (p.index, mode)).collect(),
        budget,
    }
}

/// A request for every property of a level, each in `mode`.
fn whole_level(level: Level, mode: ObserveMode, budget: Option<u32>) -> LevelRequest {
    LevelRequest {
        level,
        modes: level.props().map(|p| (p.index, mode)).collect(),
        budget,
    }
}

/// Counts the updates the device stamps from `from_ms` to `to_ms` of its time, running at `time_scale`.
async fn count(session: &Session, from_ms: u64, to_ms: u64, time_scale: f64) -> Stats {
    session.count_within(Window {
        from_us: from_ms * 1_000,
        to_us: to_ms * 1_000,
    });
    // past the window's end, so that its last update has arrived
    let real_ms = ((to_ms + 100) as f64 / time_scale) as u64;
    tokio::time::sleep(Duration::from_millis(real_ms)).await;
    session.take()
}

/// Observes `requests` and counts a window.
async fn observe_window(
    client: &MotorDemo,
    requests: &[LevelRequest],
    from_ms: u64,
    to_ms: u64,
    time_scale: f64,
) -> (Session, Stats) {
    let session = subscribe(client, requests).await.expect("observes");
    let stats = count(&session, from_ms, to_ms, time_scale).await;
    (session, stats)
}
