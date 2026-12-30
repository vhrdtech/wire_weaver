//! Programs behind the hub whose connection was made by `connect_blocking()`.

use super::{Bench, Client, HANG, hub};
use wire_weaver::shrink_wrap::UNib32;
use wire_weaver_client::{ClientConfig, ClientMeta, PreparedConnection};
use ww_arming::End;
use ww_hub_api::ArmedEntryOwned;

/// Connects as [super::connect] does, on the thread that calls it.
fn connect_blocking(socket: String, key: String, name: &str) -> Client {
    let config = ClientConfig::new()
        .hub_device_at(socket, key)
        .resolver(tests_common::resolver())
        .client_meta(ClientMeta::new().program(name.to_string()));
    let client = PreparedConnection::<Client>::new(config).connect_blocking();
    client.expect("connect through the hub")
}

/// The one level the hub lists, once it knows it.
async fn listed(bench: &Bench) -> ArmedEntryOwned {
    let hub = hub(bench.socket()).await;
    let known = async {
        loop {
            let list = hub.armed().list(bench.key.clone()).call().await.unwrap();
            if let Some(entry) = list.into_iter().next() {
                return entry;
            }
            tokio::task::yield_now().await;
        }
    };
    let known = tokio::time::timeout(HANG, known).await;
    known.expect("the hub is told in time")
}

/// Made by `connect_blocking()`: the hub knows its level, and disarms it when the program dies.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn the_hub_disarms_for_a_killed_blocking_program() {
    let mut bench = Bench::start("blocking");
    let (socket, key) = (bench.socket(), bench.key.clone());
    let started = tokio::task::spawn_blocking(move || {
        let runtime = tokio::runtime::Builder::new_multi_thread()
            .worker_threads(1)
            .enable_all()
            .build()
            .unwrap();
        let guard = runtime.enter();
        let client = connect_blocking(socket, key, "script");
        let armed = client.motor().arm("script").auto_ping();
        let armed = armed.blocking_send().expect("arm it");
        drop(guard);
        (runtime, client, armed)
    });
    let (runtime, client, armed) = started.await.unwrap();
    assert_eq!(bench.call().await, "arm");
    assert_eq!(listed(&bench).await.who, "script");

    // a dropped one ends by itself: a killed program says nothing
    std::mem::forget((client, armed));
    runtime.shutdown_background();
    let mut last = bench.call().await;
    while last == "ping" {
        last = bench.call().await;
    }
    assert_eq!(last, "disarm Lost", "from the hub");
    bench.stop().await;
}

/// The motor has `#[claim]`: nobody else writes to it while the program has it armed.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_blocking_program_arms_with_the_claim() {
    let mut bench = Bench::start_described("blocking-claim");
    let (socket, key) = (bench.socket(), bench.key.clone());
    let (armed_tx, armed_rx) = tokio::sync::oneshot::channel();
    let (done, wait) = std::sync::mpsc::channel::<()>();
    let program = tokio::task::spawn_blocking(move || {
        let runtime = tokio::runtime::Builder::new_multi_thread()
            .worker_threads(1)
            .enable_all()
            .build()
            .unwrap();
        let _guard = runtime.enter();
        let client = connect_blocking(socket, key, "script");
        let armed = client.motor().arm("script").blocking_send();
        let armed = armed.expect("arm it");
        armed_tx.send(()).expect("the test waits");
        // it closes when the test has looked
        _ = wait.recv();
        armed.disarm(End::Closed).blocking_send().unwrap();
        drop(client);
    });
    armed_rx.await.expect("the program arms the motor");
    let hub = hub(bench.socket()).await;
    let claims = hub.claims().claims(bench.key.clone()).call().await.unwrap();
    let [claim] = claims.as_slice() else {
        panic!("one claim, not {claims:?}");
    };
    assert_eq!(
        (claim.path.as_slice(), &*claim.purpose),
        (&[UNib32(0)][..], "script")
    );
    let other = bench.program("other").await;
    let refused = other.motor().write_enabled(true).write().await;
    let e = format!("{:?}", refused.expect_err("the program has the claim"));
    assert!(e.contains("InUse"), "{e}");

    drop(done);
    program.await.unwrap();
    assert_eq!(bench.call().await, "arm", "no write of another program");
    assert_eq!(bench.call().await, "disarm Closed");
    bench.stop().await;
}
