//! A device on w0 comes back with other firmware, whose `open` has the id `close` had before (`reconnect_design_api`):
//! what a clone of the client calls from then on reaches the device only where it still means the same (CLT-81).

use futures_util::future::poll_immediate;
use std::path::Path;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use tests_common::TestDevice;
use tests_common::locked::Locked;
use tokio::sync::broadcast;
use wire_weaver::prelude::*;
use wire_weaver::ww_version::{FullVersion, Version, WireVersion};
use wire_weaver_client::snapshots::Resolver;
use wire_weaver_client::{ClientConfig, ConnectionEvent, ConnectionState, Error, KeepTrying};
use ww_client_server::{Request, RequestKind};
use ww_si::Fixed;
use ww_si::prefix::Centi;
use ww_si::units::Ratio;

/// The methods the device ran, by the name they have in its firmware.
type Ran = Arc<Mutex<Vec<&'static str>>>;

/// The firmware of the design `$design`.
macro_rules! firmware {
    ($design:ident) => {
        mod $design {
            use super::*;

            pub struct Server(pub Ran);

            impl Server {
                async fn ping(&mut self, _cx: &mut Context<'_, impl EventOut>) -> RpcResult<()> {
                    self.0.locked().push("ping");
                    RpcResult::Ready(())
                }

                async fn open(&mut self, _cx: &mut Context<'_, impl EventOut>, _by: Fixed<Ratio, Centi, u8>) -> RpcResult<()> {
                    self.0.locked().push("open");
                    RpcResult::Ready(())
                }

                async fn close(&mut self, _cx: &mut Context<'_, impl EventOut>) -> RpcResult<()> {
                    self.0.locked().push("close");
                    RpcResult::Ready(())
                }
            }

            pub mod api_impl {
                wire_weaver::ww_codegen!(
                    reconnect_design_api :: $design :: Design for super::Server,
                    server = true, no_alloc = true, use_async = true, introspect = "no_docs",
                    method_model = "_=immediate",
                );
            }

            impl tests_common::TestProcessEventsAsync for Server {
                type Medium = ();

                async fn process_request_from<'a>(
                    &mut self,
                    origin: &wire_weaver::CallContext,
                    bytes: &[u8],
                    scratch: &'a mut [u8],
                    out: &mut impl EventOut,
                    medium: (),
                ) -> Result<&'a [u8], ShrinkWrapError> {
                    self.process_request_from(origin, bytes, scratch, out, medium).await
                }
            }
        }
    };
}

firmware!(before);
firmware!(after);

mod client {
    use wire_weaver_client::{ClientConfig, Commander, WwClient};

    pub struct Client {
        pub cmd: Commander,
    }

    impl WwClient for Client {
        fn default_config() -> ClientConfig {
            ClientConfig::default()
        }

        fn try_from_cmd(cmd: Commander) -> Result<Self, wire_weaver_client::Error> {
            Ok(Self { cmd })
        }
    }

    pub mod api_client {
        wire_weaver::ww_codegen!(
            reconnect_design_api :: before :: Design for super::Client,
            client = "std_client",
        );
    }
}

use client::Client;

#[derive(Clone, Copy)]
enum Design {
    Before,
    After,
}

/// How the device is reached: on the test's runtime, or by a hub.
#[derive(Clone, Copy)]
enum On {
    PausedClock,
    Hub,
}

/// A device with the firmware of `design`, and what it ran.
fn start(path: &str, design: Design, on: On) -> (TestDevice, Ran) {
    let _ = tracing_subscriber::fmt::try_init();
    let ran = Ran::default();
    let version = FullVersion::new("reconnect_design_api", Version::new(0, 1, 0));
    let wire = WireVersion::new(0, 0);
    macro_rules! start {
        ($design:ident) => {{
            let (server, api) = (
                $design::Server(ran.clone()),
                tests_common::api!($design::api_impl),
            );
            match on {
                On::PausedClock => {
                    tests_common::start_device_async_ws(path, server, version, wire, api)
                }
                On::Hub => tests_common::start_device_async(path, server, version, wire, api),
            }
        }};
    }
    let device = match design {
        Design::Before => start!(before),
        Design::After => start!(after),
    };
    (device, ran)
}

/// Knows no API but the client's own, so that it has to ask a device for another one.
pub(crate) fn unknowing(name: &str) -> &'static Resolver {
    let cache = std::env::temp_dir()
        .join("ww_tests_cache")
        .join(format!("{}-{name}", std::process::id()));
    Box::leak(Box::new(
        Resolver::offline(&tests_common::test_workspace()).with_cache(&cache),
    ))
}

async fn keep_trying(
    config: impl Fn(ClientConfig) -> ClientConfig,
    name: &str,
) -> (Client, broadcast::Receiver<ConnectionEvent>) {
    let client = Client::config(|c| {
        config(c)
            .resolver(unknowing(name))
            .keep_trying(KeepTrying::default())
    })
    .connect_keep_trying()
    .expect("the handle is made at once");
    let events = client.cmd.connection_events();
    // the state: on another thread it may have connected before the events were asked for
    let mut state = client.cmd.connection_state().expect("it keeps trying");
    let connected = state.wait_for(|state| matches!(state, ConnectionState::Connected { .. }));
    connected.await.expect("the connection goes on");
    (client, events)
}

pub(crate) async fn until(
    events: &mut broadcast::Receiver<ConnectionEvent>,
    is_it: impl Fn(&ConnectionEvent) -> bool,
) {
    while !is_it(&events.recv().await.expect("the connection's events")) {}
}

pub(crate) async fn is_gone(events: &mut broadcast::Receiver<ConnectionEvent>) {
    until(events, |e| {
        matches!(e, ConnectionEvent::Disconnected { .. })
    })
    .await;
}

pub(crate) async fn is_back(events: &mut broadcast::Receiver<ConnectionEvent>) {
    until(events, |e| matches!(e, ConnectionEvent::Reconnected { .. })).await;
}

/// Calls `close` and `ping` as soon as an attempt to connect starts, and again in the next one while the device isn't
/// there: what both answered in the attempt that found it.
async fn call_in_the_attempt(
    client: &Client,
    events: &mut broadcast::Receiver<ConnectionEvent>,
) -> (Result<(), Error>, Result<(), Error>) {
    loop {
        until(events, |e| matches!(e, ConnectionEvent::Connecting { .. })).await;
        match tokio::join!(client.close().call(), client.ping().call()) {
            (Err(Error::Disconnected | Error::EventLoopNotRunning), _) => {}
            answers => return answers,
        }
    }
}

fn clone_of(client: &Client) -> Client {
    Client {
        cmd: client.cmd.clone(),
    }
}

fn is_refused(answer: &Result<(), Error>) -> bool {
    matches!(answer, Err(Error::IncompatibleResource { .. }))
}

async fn run(test: impl Future<Output = ()>) {
    tokio::task::LocalSet::new().run_until(test).await
}

/// The link is up and the client asks for the new API: calls made then wait for it, the one whose id names another
/// method by now is refused, the other one runs.
#[tokio::test(start_paused = true)]
async fn a_call_while_the_new_api_is_learned() {
    run(async {
        const PATH: &str = "reconnect_design/learning";
        let (device, _) = start(PATH, Design::Before, On::PausedClock);
        let (client, mut events) =
            keep_trying(|c| c.in_process_path(PATH.to_owned()), "learning").await;
        let clone = clone_of(&client);
        drop(device);
        is_gone(&mut events).await;

        let (device, ran) = start(PATH, Design::After, On::PausedClock);
        device.hold_requests(true);
        // the first request asks for the API
        device.request_held().await;
        let (close, ping) = (clone.close(), clone.ping());
        let (mut close, mut ping) = (Box::pin(close.call()), Box::pin(ping.call()));
        // both are on their way before the device answers
        assert!(poll_immediate(&mut close).await.is_none());
        assert!(poll_immediate(&mut ping).await.is_none());
        device.hold_requests(false);

        let answer = close.await;
        assert!(is_refused(&answer), "{answer:?}");
        ping.await.expect("the same in both designs");
        assert_eq!(*ran.locked(), ["ping"]);
    })
    .await
}

/// The wait for the new API counts towards a call's timeout, and the call is never sent then.
#[tokio::test(start_paused = true)]
async fn a_waiting_call_times_out() {
    run(async {
        const PATH: &str = "reconnect_design/timeout";
        let (device, _) = start(PATH, Design::Before, On::PausedClock);
        let (client, mut events) =
            keep_trying(|c| c.in_process_path(PATH.to_owned()), "timeout").await;
        let clone = clone_of(&client);
        drop(device);
        is_gone(&mut events).await;

        let (device, ran) = start(PATH, Design::After, On::PausedClock);
        device.hold_requests(true);
        device.request_held().await;
        let ping = clone.ping().with_timeout(Duration::from_millis(10));
        let answer = ping.call().await;
        assert!(matches!(answer, Err(Error::Timeout)), "{answer:?}");
        device.hold_requests(false);
        is_back(&mut events).await;
        client
            .ping()
            .call()
            .await
            .expect("the same in both designs");
        assert_eq!(*ran.locked(), ["ping"], "the second one only");
    })
    .await
}

/// Calls made while the link comes up, before the client can know that the device has another API.
#[tokio::test(start_paused = true)]
async fn a_call_while_the_link_comes_up() {
    run(async {
        const PATH: &str = "reconnect_design/link_setup";
        let (device, _) = start(PATH, Design::Before, On::PausedClock);
        let (client, mut events) =
            keep_trying(|c| c.in_process_path(PATH.to_owned()), "link_setup").await;
        let clone = clone_of(&client);
        drop(device);
        is_gone(&mut events).await;

        let (_device, ran) = start(PATH, Design::After, On::PausedClock);
        let (close, ping) = call_in_the_attempt(&clone, &mut events).await;
        assert!(is_refused(&close), "{close:?}");
        ping.expect("the same in both designs");
        assert_eq!(*ran.locked(), ["ping"]);
    })
    .await
}

/// A call prepared on the API before and sent once the new one is known.
#[tokio::test(start_paused = true)]
async fn a_call_prepared_before_the_reconnect() {
    run(async {
        const PATH: &str = "reconnect_design/prepared";
        let (device, _) = start(PATH, Design::Before, On::PausedClock);
        let (client, mut events) =
            keep_trying(|c| c.in_process_path(PATH.to_owned()), "prepared").await;
        let (close, forgotten, ping) = (client.close(), client.close(), client.ping());
        drop(device);
        is_gone(&mut events).await;

        let (_device, ran) = start(PATH, Design::After, On::PausedClock);
        is_back(&mut events).await;
        let answer = close.call().await;
        assert!(is_refused(&answer), "{answer:?}");
        assert!(forgotten.call_forget().await.is_err());
        ping.call().await.expect("the same in both designs");
        assert_eq!(*ran.locked(), ["ping"]);
    })
    .await
}

/// `Commander::reconnect` learns the API the same way.
#[tokio::test(start_paused = true)]
async fn a_call_while_reconnecting_by_hand() {
    run(async {
        const PATH: &str = "reconnect_design/by_hand";
        let (device, _) = start(PATH, Design::Before, On::PausedClock);
        let client = Client::config(|c| {
            c.in_process_path(PATH.to_owned())
                .resolver(unknowing("by_hand"))
        })
        .connect()
        .await
        .expect("connect");
        let clone = clone_of(&client);
        let kept = client.cmd.disconnect().keep_streams().await;
        kept.expect("disconnect");
        drop(device);

        let (device, ran) = start(PATH, Design::After, On::PausedClock);
        device.hold_requests(true);
        let (reconnected, (close, ping)) = tokio::join!(client.cmd.reconnect(), async {
            device.request_held().await;
            let (close, ping) = (clone.close(), clone.ping());
            let (mut close, mut ping) = (Box::pin(close.call()), Box::pin(ping.call()));
            assert!(poll_immediate(&mut close).await.is_none());
            assert!(poll_immediate(&mut ping).await.is_none());
            device.hold_requests(false);
            tokio::join!(close, ping)
        });
        reconnected.expect("the same line");
        assert!(is_refused(&close), "{close:?}");
        ping.expect("the same in both designs");
        assert_eq!(*ran.locked(), ["ping"]);
    })
    .await
}

/// The device comes back with the same API: calls made meanwhile are its first requests.
#[tokio::test(start_paused = true)]
async fn the_same_api_holds_nothing() {
    run(async {
        const PATH: &str = "reconnect_design/same";
        let (device, _) = start(PATH, Design::Before, On::PausedClock);
        let (client, mut events) =
            keep_trying(|c| c.in_process_path(PATH.to_owned()), "same").await;
        drop(device);
        is_gone(&mut events).await;

        let (device, ran) = start(PATH, Design::Before, On::PausedClock);
        let asked = Arc::new(Mutex::new(Vec::new()));
        let requests = asked.clone();
        device.filter_requests(move |bytes| {
            let request = Request::from_ww_bytes(bytes).expect("a request");
            let is_call = matches!(request.kind, RequestKind::Call { .. });
            requests.locked().push(is_call);
            false
        });
        let (close, ping) = call_in_the_attempt(&client, &mut events).await;
        close.expect("the same API");
        ping.expect("the same API");
        assert_eq!(*asked.locked(), [true, true], "nothing but the calls");
        assert_eq!(*ran.locked(), ["close", "ping"]);
    })
    .await
}

fn bind(dir: &Path) -> (tokio::task::JoinHandle<ww_hub::Exit>, ww_hub::Shutdown) {
    let bound = ww_hub::Bound::bind(ww_hub::HubConfig {
        runtime_dir: dir.to_path_buf(),
        idle_exit: Duration::from_secs(60),
        linger: Duration::from_secs(30),
        version: ww_hub::HUB_VERSION.into(),
        sync: false,
        sync_linger: None,
        sync_options: Default::default(),
        adopt_attach: Duration::from_secs(5),
        state_dir: None,
        resolver: unknowing("hub"),
        captures: None,
        saves_exit_wait: ww_hub::SAVES_EXIT_WAIT,
    });
    let bound = bound.expect("bind").expect("no other hub in this dir");
    let shutdown = bound.shutdown_handle();
    (tokio::spawn(bound.run()), shutdown)
}

/// The device behind the hub comes back with other firmware while a clone calls.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn calls_through_the_hub() {
    const PATH: &str = "reconnect_design/hub";
    let (device, _) = start(PATH, Design::Before, On::Hub);
    let dir = std::env::temp_dir().join(format!("ww-reconnect-design-{}", std::process::id()));
    std::fs::create_dir_all(&dir).expect("a directory of the test's own");
    let socket = dir.join(ww_local_socket::files::HUB_SOCKET);
    let (hub, shutdown) = bind(&dir);
    let (client, mut events) = keep_trying(
        |c| c.hub_device_at(socket.display().to_string(), format!("inproc:{PATH}")),
        "behind_hub",
    )
    .await;
    let clone = clone_of(&client);
    drop(device);
    is_gone(&mut events).await;

    let (_device, ran) = start(PATH, Design::After, On::Hub);
    // one call after the other: the first that the link takes is on its way before the new API is asked for
    // the wait for the new API counts, and reading its snapshots takes long on a loaded PC
    const NO_HURRY: Duration = Duration::from_secs(25);
    let answer = loop {
        match clone.close().with_timeout(NO_HURRY).call().await {
            // no link yet
            Err(Error::Disconnected | Error::EventLoopNotRunning) => {
                tokio::task::yield_now().await;
            }
            answer => break answer,
        }
    };
    assert!(is_refused(&answer), "{answer:?}");
    let ping = clone.ping().with_timeout(NO_HURRY);
    ping.call().await.expect("the same in both designs");
    assert_eq!(*ran.locked(), ["ping"]);

    shutdown.shutdown();
    hub.await.expect("the hub ends");
    std::fs::remove_dir_all(&dir).expect("the test's own directory");
}

/// The device behind the hub goes while `connect()` asks it for its API: the client is made all the same, connects
/// again by itself once the device is back, and asks for the API again. On one thread, where the keeper always sees
/// the link go before the connect goes on.
#[tokio::test]
async fn the_first_learning_loses_the_link_through_the_hub() {
    const PATH: &str = "reconnect_design/first_learning";
    let (device, _) = start(PATH, Design::After, On::Hub);
    let dir = std::env::temp_dir().join(format!("ww-first-learning-{}", std::process::id()));
    std::fs::create_dir_all(&dir).expect("a directory of the test's own");
    let socket = dir.join(ww_local_socket::files::HUB_SOCKET);
    let (hub, shutdown) = bind(&dir);
    device.hold_requests(true);
    let connecting = tokio::spawn(
        Client::config(|c| {
            c.hub_device_at(socket.display().to_string(), format!("inproc:{PATH}"))
                .resolver(unknowing("first_learning"))
        })
        .connect(),
    );
    // the first request asks for the API
    device.request_held().await;
    drop(device);
    let client = connecting.await.expect("no panic").expect("connect");
    assert!(client.cmd.device_introspect().is_none(), "never answered");

    let mut state = client.cmd.connection_state().expect("a keeper");
    let gone = state.wait_for(|state| !matches!(state, ConnectionState::Connected { .. }));
    let gone = gone.await.expect("the keeper runs").clone();
    assert!(
        matches!(gone, ConnectionState::Connecting { .. }),
        "{gone:?}"
    );
    let (_device, ran) = start(PATH, Design::After, On::Hub);
    let back = state.wait_for(|state| matches!(state, ConnectionState::Connected { .. }));
    back.await.expect("the keeper runs");
    assert!(client.cmd.device_introspect().is_some(), "asked again");
    let answer = client.close().call().await;
    assert!(is_refused(&answer), "{answer:?}");
    client
        .ping()
        .call()
        .await
        .expect("the same in both designs");
    assert_eq!(*ran.locked(), ["ping"]);

    shutdown.shutdown();
    hub.await.expect("the hub ends");
    std::fs::remove_dir_all(&dir).expect("the test's own directory");
}
