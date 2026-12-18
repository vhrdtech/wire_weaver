//! A repeat connect, from another process (another resolver) on the same cache, takes the API it learned before from
//! the cache (CLT-99): nothing is put back from snapshots again.

use blinky::Blinky;
use std::path::{Path, PathBuf};
use wire_weaver_client::snapshots::Resolver;
use wire_weaver_client::{ClientConfig, DynClient};
use wire_weaver_client_benchmarks::sim;

/// A resolver of its own on the cache at `root`, as a new process of a host has.
fn resolver(root: &Path) -> &'static Resolver {
    let workspace = Path::new(env!("CARGO_MANIFEST_DIR"));
    Box::leak(Box::new(Resolver::offline(workspace).with_cache(root)))
}

fn scratch(name: &str) -> PathBuf {
    let root = std::env::temp_dir()
        .join("ww_learned_it")
        .join(format!("{name}_{}", std::process::id()));
    if root.exists() {
        std::fs::remove_dir_all(&root).expect("removing an earlier run's cache");
    }
    root
}

/// A generated client's own API: the second check of the config reads the record.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_repeat_connect_takes_the_clients_api_from_the_cache() {
    let path = "learned/client";
    let _device = sim::start(path, sim::HIGH_SPEED_PACKET_BYTES);
    let root = scratch("client");
    let mut runs = vec![];
    for _ in 0..2 {
        let resolver = resolver(&root);
        let client = Blinky::config(|c| {
            c.no_ww_usb()
                .in_process_path(path.to_owned())
                .resolver(resolver)
        })
        .connect()
        .await
        .expect("the device is up");
        client.disconnect().asynch().await.expect("disconnecting");
        runs.push(resolver.inline_runs());
    }
    assert_eq!(
        runs,
        [1, 0],
        "put-backs of the first and the repeat connect"
    );
    std::fs::remove_dir_all(&root).expect("removing the scratch cache");
}

/// A dynamic client learns the device's API: the repeat connect reads the record instead.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_repeat_connect_takes_the_devices_api_from_the_cache() {
    let path = "learned/device";
    let _device = sim::start(path, sim::HIGH_SPEED_PACKET_BYTES);
    let root = scratch("device");
    let mut runs = vec![];
    for _ in 0..2 {
        let resolver = resolver(&root);
        let client = DynClient::from_config(
            ClientConfig::new()
                .no_ww_usb()
                .in_process_path(path.to_owned())
                .resolver(resolver),
        )
        .connect()
        .await
        .expect("the device is up");
        assert!(
            client.device_introspect().is_some(),
            "the device's API is known"
        );
        client.disconnect().asynch().await.expect("disconnecting");
        runs.push(resolver.inline_runs());
    }
    assert_eq!(
        runs,
        [1, 0],
        "put-backs of the first and the repeat connect"
    );
    std::fs::remove_dir_all(&root).expect("removing the scratch cache");
}
