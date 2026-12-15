//! An app moves the device it holds directly to the ww hub (CLT-97), as a `Gui` program, which refuses handovers
//! other programs ask for: a simulated USB device's live link goes over (CLT-44), a device on a local socket is let go
//! of and reopened by the hub (CLT-43). Either way the client stays, its calls are answered once and its counted
//! stream goes on. It moves the device back into its own process the same way, refused while another program uses
//! it through the hub. The hub is `hub_dev`, started by the move.

use std::path::{Path, PathBuf};
use std::time::Duration;

use hub_reconnect::client::Client;
use wire_weaver_client::hub::HubClient;
use wire_weaver_client::{
    ClientKind, ClientMeta, ConnectionEvent, ConnectionState, GapReason, MoveError,
    PositionedStream, Route,
};
use ww_hub_api::DeviceStateOwned;

const HUB_DEV: &str = env!("CARGO_BIN_EXE_hub_dev");
/// How long a tick may take to come: a hang detector, the outcome never depends on it.
const TICK_WAIT: Duration = Duration::from_secs(10);

/// A fresh runtime dir, in a child process with the environment the client finds the hub by
/// ([`hub_reconnect::in_child_with_env`]); `None` in the test's own process once the child passed.
fn setup(test: &str, name: &str) -> Option<PathBuf> {
    hub_reconnect::in_child_with_env(
        test,
        &format!("ww-move-{name}"),
        &[
            (wire_weaver_client::hub::EXE_ENV, HUB_DEV),
            // a hub a failed test leaves behind goes soon
            (ww_hub::IDLE_EXIT_ENV, "5"),
        ],
    )
}

fn mover() -> ClientMeta {
    ClientMeta::new().kind(ClientKind::Gui).program("mover")
}

fn route(client: &Client) -> Option<Route> {
    let state = client
        .cmd
        .connection_state()
        .expect("connected by connect()");
    match &*state.borrow() {
        ConnectionState::Connected { route, .. } => Some(*route),
        _ => None,
    }
}

/// Has the device emit `count` ticks and reads them: they go on from `next`, none lost or doubled.
async fn ticks_go_on(
    client: &Client,
    ticks: &mut PositionedStream<u32>,
    next: &mut u32,
    count: u32,
) {
    client.emit(count).call().await.expect("emit");
    for _ in 0..count {
        let tick = tokio::time::timeout(TICK_WAIT, ticks.recv())
            .await
            .expect("a tick comes")
            .expect("the stream goes on");
        assert_eq!(tick, *next, "ticks in order, none lost or doubled");
        *next += 1;
    }
}

async fn hub_entry(key: &str) -> ww_hub_api::DeviceEntryOwned {
    let hub = HubClient::config(|c| c.hub_api().hub_reconnect(None))
        .connect()
        .await
        .expect("the hub API");
    let devices = hub.registry().devices().call().await.unwrap();
    devices
        .into_iter()
        .find(|d| d.key == key)
        .unwrap_or_else(|| panic!("{key} in the hub"))
}

async fn stop_hub() {
    if let Ok(hub) = HubClient::config(|c| c.hub_api().hub_reconnect(None))
        .connect()
        .await
    {
        let _ = hub.shutdown().call().await;
    }
}

/// Every `add(a, 1000)` the device saw: each once.
fn adds_once(seen: &std::sync::Mutex<hub_reconnect::Seen>) -> Vec<u32> {
    let mut adds: Vec<u32> = seen
        .lock()
        .unwrap()
        .adds
        .iter()
        .filter(|(_, b)| *b == 1000)
        .map(|(a, _)| *a)
        .collect();
    let all = adds.len();
    adds.sort_unstable();
    adds.dedup();
    assert_eq!(adds.len(), all, "a call reached the device twice");
    adds
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn an_app_moves_its_usb_device_to_the_hub_live() {
    let _ = tracing_subscriber::fmt::try_init();
    let Some(dir) = setup("an_app_moves_its_usb_device_to_the_hub_live", "live") else {
        return;
    };
    let socket = dir.join("dev.sock");
    let (device, seen) = hub_reconnect::start_device_usb_sim(&socket);
    let key = wire_weaver_client::usb_sim::key_for(&socket);
    let client = Client::config(|c| {
        c.usb_sim_path(socket.display().to_string())
            .resolver(tests_common::resolver())
            .client_meta(mover())
    })
    .connect()
    .await
    .unwrap();
    assert_eq!(route(&client), Some(Route::Direct));
    let mut events = client.cmd.connection_events();
    let mut ticks = client.ticks().call().await.unwrap();
    let mut next = 0;
    ticks_go_on(&client, &mut ticks, &mut next, 5).await;

    // --8<-- [start:move_to_hub]
    // calls in flight while the link goes over
    let mut pending = vec![];
    for a in 1..=20 {
        pending.push((a, client.add(a, 1000).send().await.unwrap()));
    }
    client.cmd.move_to_hub().await.unwrap();
    // --8<-- [end:move_to_hub]
    for (a, p) in pending {
        assert_eq!(p.reply().await.unwrap(), a + 1000, "add({a}) answered");
    }
    assert_eq!(route(&client), Some(Route::Hub));
    assert_eq!(
        events.try_recv().unwrap(),
        ConnectionEvent::RouteChanged { route: Route::Hub },
        "the route's event, and no gap"
    );
    assert!(events.try_recv().is_err());
    ticks_go_on(&client, &mut ticks, &mut next, 5).await;
    assert_eq!(client.add(21, 1000).call().await.unwrap(), 1021);
    assert_eq!(adds_once(&seen), (1..=21).collect::<Vec<_>>());
    assert_eq!(
        device.link_events(),
        (1, 0),
        "the device's link never went down or set up again"
    );

    // the hub holds the device, this program goes on through it
    let entry = hub_entry(&key).await;
    assert_eq!((entry.state, entry.tunnels), (DeviceStateOwned::Open, 1));
    let held = wire_weaver_client::holders::holder_of(&key).expect("held");
    assert_eq!(held.mode, wire_weaver_client::holders::Mode::Hub);
    // through the hub already: nothing to do
    client.cmd.move_to_hub().await.unwrap();

    drop(client);
    stop_hub().await;
    let _ = std::fs::remove_dir_all(&dir);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn an_app_moves_its_device_to_the_hub_by_release_and_reopen() {
    let _ = tracing_subscriber::fmt::try_init();
    let Some(dir) = setup(
        "an_app_moves_its_device_to_the_hub_by_release_and_reopen",
        "release",
    ) else {
        return;
    };
    let socket = dir.join("dev.sock");
    let (_device, seen) = hub_reconnect::start_device_ipc(&socket);
    let key = format!("ipc:{}", socket.display());
    let client = connect_ipc(&socket).await;
    assert_eq!(route(&client), Some(Route::Direct));
    let mut events = client.cmd.connection_events();
    let mut ticks = client.ticks().call().await.unwrap();
    let mut next = 0;
    ticks_go_on(&client, &mut ticks, &mut next, 5).await;
    assert_eq!(client.add(1, 1000).call().await.unwrap(), 1001);

    client.cmd.move_to_hub().await.unwrap();
    assert_eq!(route(&client), Some(Route::Hub));
    let mut seen_events = vec![];
    while let Ok(e) = events.try_recv() {
        seen_events.push(e);
    }
    assert!(
        matches!(
            seen_events.as_slice(),
            [
                ConnectionEvent::Disconnected {
                    reason: GapReason::HandedToHub,
                    reconnecting: true
                },
                ConnectionEvent::Reconnected { resumed: 1, .. },
                ConnectionEvent::RouteChanged { route: Route::Hub },
            ]
        ),
        "{seen_events:#?}"
    );
    // the same stream, counted on from where it was
    ticks_go_on(&client, &mut ticks, &mut next, 5).await;
    assert_eq!(client.add(2, 1000).call().await.unwrap(), 1002);
    assert_eq!(adds_once(&seen), [1, 2]);

    let entry = hub_entry(&key).await;
    assert_eq!((entry.state, entry.tunnels), (DeviceStateOwned::Open, 1));
    assert!(
        wire_weaver_client::holders::holder_of(&key).is_none(),
        "nobody holds it directly any more"
    );

    drop(client);
    stop_hub().await;
    let _ = std::fs::remove_dir_all(&dir);
}

/// Every event `events` has now.
fn drain(events: &mut tokio::sync::broadcast::Receiver<ConnectionEvent>) -> Vec<ConnectionEvent> {
    let mut seen = vec![];
    while let Ok(e) = events.try_recv() {
        seen.push(e);
    }
    seen
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn an_app_moves_its_device_back_from_the_hub() {
    let _ = tracing_subscriber::fmt::try_init();
    let Some(dir) = setup("an_app_moves_its_device_back_from_the_hub", "back") else {
        return;
    };
    let socket = dir.join("dev.sock");
    let (_device, seen) = hub_reconnect::start_device_ipc(&socket);
    let key = format!("ipc:{}", socket.display());
    let client = connect_ipc(&socket).await;
    let mut ticks = client.ticks().call().await.unwrap();
    let mut next = 0;
    ticks_go_on(&client, &mut ticks, &mut next, 5).await;
    client.cmd.move_to_hub().await.unwrap();
    ticks_go_on(&client, &mut ticks, &mut next, 5).await;
    let mut events = client.cmd.connection_events();

    // --8<-- [start:move_to_direct]
    client.cmd.move_to_direct().await.unwrap();
    // --8<-- [end:move_to_direct]
    assert_eq!(route(&client), Some(Route::Direct));
    let seen_events = drain(&mut events);
    assert!(
        matches!(
            seen_events.as_slice(),
            [
                ConnectionEvent::Disconnected {
                    reason: GapReason::MovedFromHub,
                    reconnecting: true
                },
                ConnectionEvent::Reconnected { resumed: 1, .. },
                ConnectionEvent::RouteChanged {
                    route: Route::Direct
                },
            ]
        ),
        "{seen_events:#?}"
    );
    // the same stream, counted on from where it was
    ticks_go_on(&client, &mut ticks, &mut next, 5).await;
    assert_eq!(client.add(1, 1000).call().await.unwrap(), 1001);
    assert_eq!(adds_once(&seen), [1]);
    let held = wire_weaver_client::holders::holder_of(&key).expect("held directly");
    assert_eq!(held.mode, wire_weaver_client::holders::Mode::Direct);
    // directly already: nothing to do
    client.cmd.move_to_direct().await.unwrap();

    drop(client);
    stop_hub().await;
    let _ = std::fs::remove_dir_all(&dir);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn an_app_cant_move_a_device_back_that_another_program_uses() {
    let _ = tracing_subscriber::fmt::try_init();
    let Some(dir) = setup(
        "an_app_cant_move_a_device_back_that_another_program_uses",
        "in-use",
    ) else {
        return;
    };
    let socket = dir.join("dev.sock");
    let (_device, _seen) = hub_reconnect::start_device_ipc(&socket);
    let key = format!("ipc:{}", socket.display());
    let client = connect_ipc(&socket).await;
    let mut ticks = client.ticks().call().await.unwrap();
    let mut next = 0;
    client.cmd.move_to_hub().await.unwrap();
    // a second program, through the hub that holds the device now
    let other = Client::config(|c| {
        c.hub_device(key.clone())
            .resolver(tests_common::resolver())
            .client_meta(ClientMeta::new().kind(ClientKind::Cli).program("other"))
    })
    .connect()
    .await
    .unwrap();
    assert_eq!(hub_entry(&key).await.tunnels, 2);
    let mut events = client.cmd.connection_events();

    let refused = client.cmd.move_to_direct().await.unwrap_err();
    let MoveError::InUse(who) = &refused else {
        panic!("refused as in use: {refused:?}");
    };
    assert!(who.contains("other"), "names the other program: {who}");
    assert!(who.contains("Cli"), "names its kind: {who}");
    assert!(
        !who.contains("mover"),
        "its own tunnel isn't another program's: {who}"
    );
    // nothing moved: both go on through the hub
    assert_eq!(route(&client), Some(Route::Hub));
    assert!(drain(&mut events).is_empty(), "no gap");
    ticks_go_on(&client, &mut ticks, &mut next, 5).await;
    assert_eq!(other.add(2, 40).call().await.unwrap(), 42);
    let entry = hub_entry(&key).await;
    assert_eq!((entry.state, entry.tunnels), (DeviceStateOwned::Open, 2));

    drop(other);
    drop(client);
    stop_hub().await;
    let _ = std::fs::remove_dir_all(&dir);
}

async fn connect_ipc(socket: &Path) -> Client {
    Client::config(|c| {
        c.ipc_path(socket.display().to_string())
            .resolver(tests_common::resolver())
            .ipc_exclusive()
            .client_meta(mover())
    })
    .connect()
    .await
    .expect("connect to the device on its socket")
}
