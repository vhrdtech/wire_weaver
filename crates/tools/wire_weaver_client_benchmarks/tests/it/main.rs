//! The phases of a real connect, to a device in this process.

mod learned;

use std::collections::BTreeSet;

use blinky::Blinky;
use tracing_subscriber::layer::SubscriberExt;
use tracing_subscriber::util::SubscriberInitExt;
use wire_weaver_client::connect_spans as spans;
use wire_weaver_client_benchmarks::{sim, step_times};

/// A phase that stops being reported would leave a slow connect unexplained (`-v` of a device's command line).
#[tokio::test]
async fn a_connect_reports_its_phases() {
    let (layer, steps) = step_times();
    tracing_subscriber::registry().with(layer).init();
    let path = "connect_phases";
    let _device = sim::start(path, sim::HIGH_SPEED_PACKET_BYTES);

    let client = Blinky::config(|c| {
        c.no_ww_usb()
            .in_process_path(path.to_owned())
            .resolver(tests_common::resolver())
    })
    .connect()
    .await
    .expect("the device is up");

    let steps = steps.take();
    let names: Vec<_> = steps.iter().map(|(name, _)| *name).collect();
    let missing: BTreeSet<_> = [
        spans::VALIDATE,
        spans::SELECT,
        spans::LINK,
        spans::OPEN,
        spans::HANDSHAKE,
        spans::LEARN,
    ]
    .into_iter()
    .filter(|span| !names.contains(span))
    .collect();
    assert!(missing.is_empty(), "missing {missing:?} in {names:?}");
    assert_eq!(names.last(), Some(&spans::CONNECT));
    client.disconnect().asynch().await.expect("disconnecting");
}
