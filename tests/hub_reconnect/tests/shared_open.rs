//! Several programs open one simulated USB device through the ww hub at the same time, and again while the hub is
//! closing it after the last one left (linger 0): the later ones wait for the hub's open, or for its close, and
//! share the device; none is told it is held by another program while the hub alone holds it. The hub is `hub_dev`,
//! started by the first client.

use std::path::PathBuf;

use hub_reconnect::client::Client;
use wire_weaver_client::hub::{HubClient, HubMode};
use wire_weaver_client::{ClientKind, ClientMeta};
use ww_hub_api::EventOwned;

const HUB_DEV: &str = env!("CARGO_BIN_EXE_hub_dev");
/// Clients opening the device at once in each round.
const CLIENTS_MAX: usize = 4;
/// Rounds of opening and leaving: each round's opens meet the close of the round before.
const ROUNDS_MAX: u32 = 20;
/// Rounds of opening directly after the hub closed the device.
const DIRECT_ROUNDS_MAX: u32 = 20;

/// A fresh runtime dir, in a child process with the environment the client finds the hub by
/// ([`hub_reconnect::in_child_with_env`]); `None` in the test's own process once the child passed.
fn setup(test: &str, name: &str) -> Option<PathBuf> {
    hub_reconnect::in_child_with_env(
        test,
        &format!("ww-shared-{name}"),
        &[
            (wire_weaver_client::hub::EXE_ENV, HUB_DEV),
            // a hub a failed test leaves behind goes soon
            (ww_hub::IDLE_EXIT_ENV, "5"),
            // the device closes as soon as its last client leaves
            (ww_hub::LINGER_ENV, "0"),
        ],
    )
}

async fn stop_hub() {
    if let Ok(hub) = HubClient::config(|c| c.hub_api().hub_reconnect(None))
        .connect()
        .await
    {
        let _ = hub.shutdown().call().await;
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn programs_opening_one_device_at_once_share_it() {
    let _ = tracing_subscriber::fmt::try_init();
    let Some(dir) = setup("programs_opening_one_device_at_once_share_it", "at-once") else {
        return;
    };
    let socket = dir.join("dev.sock");
    let (_device, _seen) = hub_reconnect::start_device_usb_sim(&socket);
    let path = socket.display().to_string();

    for round in 0..ROUNDS_MAX {
        let opens = (0..CLIENTS_MAX).map(|i| {
            let path = path.clone();
            tokio::spawn(async move {
                Client::config(|c| {
                    c.usb_sim_path(path.clone())
                        .resolver(tests_common::resolver())
                        .hub(HubMode::Required)
                        .client_meta(
                            ClientMeta::new()
                                .kind(ClientKind::Test)
                                .program(format!("opener-{i}")),
                        )
                })
                .connect()
                .await
                .map_err(|e| format!("round {round}, opener-{i}: {e:#}"))
            })
        });
        let mut clients = vec![];
        for open in opens {
            let client = open
                .await
                .expect("the open task")
                .unwrap_or_else(|e| panic!("{e}"));
            clients.push(client);
        }
        for (i, client) in clients.iter().enumerate() {
            let a = round * 100 + i as u32;
            assert_eq!(client.add(a, 1).call().await.expect("a call"), a + 1);
        }
        // all leave: the hub closes the device while the next round opens it
        drop(clients);
    }

    stop_hub().await;
    let _ = std::fs::remove_dir_all(&dir);
}

/// The hub tells its registry that a device is closed once it let the device go: a program that waited for that opens
/// it directly, and the hub's next open meets no hold of its own.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_device_told_closed_is_free() {
    let _ = tracing_subscriber::fmt::try_init();
    let Some(dir) = setup("a_device_told_closed_is_free", "closed") else {
        return;
    };
    let socket = dir.join("dev.sock");
    let (_device, _seen) = hub_reconnect::start_device_usb_sim(&socket);
    let path = socket.display().to_string();
    let open = async |mode| {
        Client::config(|c| {
            c.usb_sim_path(path.clone())
                .resolver(tests_common::resolver())
                .hub(mode)
                .client_meta(ClientMeta::new().kind(ClientKind::Test).program("opener"))
        })
        .connect()
        .await
    };
    // starts the hub, and keeps the device open until the registry is watched
    let first = open(HubMode::Required).await.expect("the hub starts");
    let watcher = HubClient::config(|c| c.hub_api().hub_reconnect(None))
        .connect()
        .await
        .expect("the hub API");
    let mut events = watcher
        .registry()
        .events()
        .call()
        .await
        .expect("the registry's events");
    let mut first = Some(first);

    for round in 0..DIRECT_ROUNDS_MAX {
        let through_hub = match first.take() {
            Some(first) => first,
            None => open(HubMode::Required)
                .await
                .unwrap_or_else(|e| panic!("round {round}, through the hub: {e:#}")),
        };
        drop(through_hub);
        while !matches!(
            events.recv().await.expect("the registry's events go on"),
            EventOwned::Closed { .. }
        ) {}
        let direct = open(HubMode::Direct)
            .await
            .unwrap_or_else(|e| panic!("round {round}, directly: {e:#}"));
        assert_eq!(
            direct.add(round, 1).call().await.expect("a call"),
            round + 1
        );
        direct.disconnect().asynch().await.expect("a clean close");
    }

    stop_hub().await;
    let _ = std::fs::remove_dir_all(&dir);
}
