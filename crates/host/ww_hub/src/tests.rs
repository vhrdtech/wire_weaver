use std::path::{Path, PathBuf};

use futures_util::io::{AsyncReadExt, AsyncWriteExt};
use ww_byte_stream::{Answer, Preamble, Status, Target};

use super::*;

pub(crate) fn runtime_dir(name: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("ww-hub-test-{}-{name}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

pub(crate) fn config(dir: &Path, idle_ms: u64) -> HubConfig {
    HubConfig {
        runtime_dir: dir.to_path_buf(),
        idle_exit: Duration::from_millis(idle_ms),
        linger: Duration::from_secs(30),
        version: HUB_VERSION.into(),
        sync: true,
        sync_linger: Some(Duration::from_secs(30 * 60)),
        sync_options: wire_weaver_client::clock_sync::Options::default(),
        adopt_attach: std::time::Duration::from_secs(5),
        state_dir: None,
        resolver: test_resolver(),
        captures: None,
        saves_exit_wait: crate::SAVES_EXIT_WAIT,
    }
}

/// [Resolver::offline] over the workspace: devices opened by these tests leave nothing on this machine.
fn test_resolver() -> &'static wire_weaver_client::snapshots::Resolver {
    static RESOLVER: std::sync::LazyLock<wire_weaver_client::snapshots::Resolver> =
        std::sync::LazyLock::new(|| {
            wire_weaver_client::snapshots::Resolver::offline(Path::new(env!("CARGO_MANIFEST_DIR")))
        });
    &RESOLVER
}

/// Starts a hub, returns its task and a shutdown handle once it listens.
async fn start(dir: &Path, idle_ms: u64) -> (tokio::task::JoinHandle<Exit>, Shutdown) {
    let bound = Bound::bind(config(dir, idle_ms))
        .unwrap()
        .expect("no other hub");
    let shutdown = bound.shutdown_handle();
    (tokio::spawn(bound.run()), shutdown)
}

async fn hello(dir: &Path, target: Target) -> (Answer, ww_local_socket::Stream) {
    hello_with(dir, Preamble::new(target)).await
}

async fn hello_with(dir: &Path, preamble: Preamble) -> (Answer, ww_local_socket::Stream) {
    let (stream, _) = ww_local_socket::connect(&dir.join(HUB_SOCKET))
        .await
        .unwrap();
    let (mut rx, mut tx) = stream.split();
    tx.write_all(&preamble.encode()).await.unwrap();
    let answer = Answer::read(&mut rx).await.unwrap();
    (answer, rx.reunite(tx).unwrap())
}

#[tokio::test]
async fn one_hub_per_user() {
    let dir = runtime_dir("one");
    let (first, shutdown) = start(&dir, 60_000).await;
    assert_eq!(
        serve(config(&dir, 60_000)).await.unwrap(),
        Exit::AlreadyRunning
    );
    shutdown.shutdown();
    assert_eq!(first.await.unwrap(), Exit::Shutdown);
    // the lock is free again
    let (second, shutdown) = start(&dir, 60_000).await;
    shutdown.shutdown();
    assert_eq!(second.await.unwrap(), Exit::Shutdown);
}

/// A CAN interface that only counts its closes.
struct ClosingInterface(Arc<std::sync::atomic::AtomicU32>);

impl wire_weaver_client::can::CanInterface for ClosingInterface {
    async fn send(&self, _: &wire_weaver_client::can::CanFrame) -> io::Result<()> {
        Ok(())
    }

    async fn receive(&self) -> io::Result<wire_weaver_client::can::CanFrame> {
        std::future::pending().await
    }

    fn take_rx_overflows(&self) -> u32 {
        0
    }

    fn is_fd(&self) -> bool {
        false
    }

    async fn close(&self) -> io::Result<()> {
        self.0.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        Ok(())
    }
}

/// The CAN buses of the hub's process are closed before it exits: their interfaces put the controllers back.
#[tokio::test]
async fn shutdown_closes_the_can_buses() {
    use wire_weaver_client::can::{CanBus, CanBusConfig};
    let dir = runtime_dir("can");
    let closes = Arc::default();
    let bus = CanBus::attach(
        "hub-test",
        ClosingInterface(Arc::clone(&closes)),
        CanBusConfig::new(),
    )
    .unwrap();
    let (hub, shutdown) = start(&dir, 60_000).await;
    shutdown.shutdown();
    assert_eq!(hub.await.unwrap(), Exit::Shutdown);
    assert_eq!(closes.load(std::sync::atomic::Ordering::Relaxed), 1);
    assert!(CanBus::find(bus.name()).is_none(), "closed");
}

#[tokio::test]
async fn hub_answers_preambles() {
    let dir = runtime_dir("answers");
    let (hub, shutdown) = start(&dir, 60_000).await;
    let (answer, _conn) = hello(&dir, Target::Hub).await;
    assert_eq!(answer.status, Status::Ok);
    assert_eq!(answer.hub_version, HUB_VERSION);
    let (answer, _) = hello(&dir, Target::Device("usb:c0de:cafe:1".into())).await;
    assert_eq!(answer.status, Status::UnknownDevice);
    shutdown.shutdown();
    assert_eq!(hub.await.unwrap(), Exit::Shutdown);
}

/// A client of another shrink_wrap generation is refused with `Versions`, one of the hub's own is served (EVO-23).
#[tokio::test]
async fn hub_serves_by_generation() {
    let dir = runtime_dir("generations");
    let (hub, shutdown) = start(&dir, 60_000).await;
    let own = crate::window::generations();
    let gens = |shrink_wrap| ww_byte_stream::Generations {
        framer: own.framer,
        link: own.link,
        shrink_wrap,
        api_model: own.api_model,
    };
    let preamble = |g| Preamble::new(Target::Hub).with_generations(g);
    let (answer, _conn) = hello_with(&dir, preamble(gens(own.shrink_wrap))).await;
    assert_eq!(answer.status, Status::Ok);
    let (answer, _) = hello_with(&dir, preamble(gens(own.shrink_wrap + 1))).await;
    assert_eq!(answer.status, Status::Versions);
    shutdown.shutdown();
    assert_eq!(hub.await.unwrap(), Exit::Shutdown);
}

/// A client that connected before the hub's first idle check is served, however long the hub took to get there:
/// it connects while the hub isn't running yet.
#[tokio::test]
async fn exits_when_idle_not_while_a_client_is_connected() {
    let dir = runtime_dir("idle");
    let bound = Bound::bind(config(&dir, 300))
        .unwrap()
        .expect("no other hub");
    let (stream, _) = ww_local_socket::connect(&dir.join(HUB_SOCKET))
        .await
        .unwrap();
    let (mut rx, mut tx) = stream.split();
    tx.write_all(&Preamble::new(Target::Hub).encode())
        .await
        .unwrap();
    // the hub's idle time runs from bind
    tokio::time::sleep(Duration::from_millis(400)).await;
    let hub = tokio::spawn(bound.run());
    let answer = Answer::read(&mut rx).await.unwrap();
    assert_eq!(answer.status, Status::Ok);
    let conn = rx.reunite(tx).unwrap();
    tokio::time::sleep(Duration::from_millis(800)).await;
    assert!(!hub.is_finished(), "a connected client keeps the hub up");
    let left = Instant::now();
    drop(conn);
    assert_eq!(hub.await.unwrap(), Exit::Idle);
    let waited = left.elapsed();
    assert!(waited >= Duration::from_millis(300), "{waited:?}");
    #[cfg(unix)]
    assert!(!dir.join(HUB_SOCKET).exists(), "socket file removed");
}

#[cfg(unix)]
#[tokio::test]
async fn stale_socket_file_replaced() {
    let dir = runtime_dir("stale");
    std::fs::write(dir.join(HUB_SOCKET), b"left over").unwrap();
    let (hub, shutdown) = start(&dir, 60_000).await;
    let (answer, _conn) = hello(&dir, Target::Hub).await;
    assert_eq!(answer.status, Status::Ok);
    shutdown.shutdown();
    hub.await.unwrap();
}

#[tokio::test]
async fn silent_or_bad_clients_are_dropped() {
    let dir = runtime_dir("bad");
    let (hub, shutdown) = start(&dir, 60_000).await;
    let (stream, _) = ww_local_socket::connect(&dir.join(HUB_SOCKET))
        .await
        .unwrap();
    let (mut rx, mut tx) = stream.split();
    tx.write_all(b"GET / HTTP/1.1\r\n\r\n").await.unwrap();
    let mut b = [0u8; 1];
    // closed without an answer (a reset, as the rest of the request is unread)
    match rx.read(&mut b).await {
        Ok(n) => assert_eq!(n, 0),
        Err(e) => assert_eq!(e.kind(), io::ErrorKind::ConnectionReset),
    }
    let (stream, _) = ww_local_socket::connect(&dir.join(HUB_SOCKET))
        .await
        .unwrap();
    let (mut rx, mut tx) = stream.split();
    tx.write_all(b"WWHB\x09").await.unwrap();
    tx.write_all(&[0; 3]).await.unwrap();
    let answer = Answer::read(&mut rx).await.unwrap();
    assert_eq!(answer.status, Status::PreambleVersion);
    shutdown.shutdown();
    hub.await.unwrap();
}

mod api {
    use super::*;
    use crate::client::HubClient;

    async fn connect(dir: &Path) -> HubClient {
        let path = dir.join(HUB_SOCKET).display().to_string();
        HubClient::config(|c| c.hub_api_at(path.clone()))
            .connect()
            .await
            .expect("connect to the hub API")
    }

    /// Not idle exit: a client's first connect takes longer than a short idle time (resolving snapshots), so with
    /// one the hub could be gone before it connects. `keep_holds_the_hub_past_its_idle_time` covers keep's timing.
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn info_clients_keep_shutdown() {
        let dir = runtime_dir("api");
        let (hub, _shutdown) = start(&dir, 60_000).await;
        let client = connect(&dir).await;

        let info = client.info().call().await.unwrap();
        assert_eq!(info.hub_version, HUB_VERSION);
        assert_eq!(info.pid, std::process::id());
        assert!(info.socket.ends_with(HUB_SOCKET), "{}", info.socket);

        let clients = client.registry().clients().call().await.unwrap();
        assert_eq!(clients.len(), 1, "{clients:?}");
        assert_eq!(clients[0].pid, std::process::id());
        assert!(
            !clients[0].program.is_empty(),
            "client metadata from link setup: {clients:?}"
        );

        // whatever is plugged into this PC: the call answers, every entry has a key
        let devices = client.registry().devices().call().await.unwrap();
        assert!(devices.iter().all(|d| !d.key.is_empty()), "{devices:?}");

        client.keep(5).call().await.unwrap();
        let status = client.status().call().await.unwrap();
        // seconds left, rounded up: 5 unless this call took over a second
        assert!(matches!(status.keep_left_s, Some(1..=5)), "{status:?}");
        assert_eq!(status.exits_in_s, None, "{status:?}");
        client.keep(0).call().await.unwrap();
        let status = client.status().call().await.unwrap();
        assert_eq!(status.keep_left_s, None, "{status:?}");
        client.disconnect().asynch().await.unwrap();

        let client = connect(&dir).await;
        client.shutdown().call().await.unwrap();
        assert_eq!(hub.await.unwrap(), Exit::Shutdown);
    }

    /// A program that knows nothing of the hub's API reads it from the hub itself, not from snapshots on this PC.
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn the_hub_sends_its_own_api() {
        let dir = runtime_dir("introspect");
        let (hub, shutdown) = start(&dir, 60_000).await;
        let config = wire_weaver_client::ClientConfig::new()
            .hub_api_at(dir.join(HUB_SOCKET).display().to_string())
            .resolver(test_resolver());
        let client = wire_weaver_client::DynClient::from_config(config)
            .connect()
            .await
            .expect("connect to the hub API");
        let api = client.cmd().introspect().download().await.unwrap();
        let api = api.expect("the hub sends introspection data");
        assert_eq!(api.root.trait_name, "Hub");
        client.disconnect().asynch().await.unwrap();
        shutdown.shutdown();
        hub.await.unwrap();
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn events_name_joining_clients() {
        let dir = runtime_dir("events");
        let (hub, shutdown) = start(&dir, 60_000).await;
        let watcher = connect(&dir).await;
        let mut events = watcher.registry().events().call().await.unwrap();
        let other = connect(&dir).await;
        let event = tokio::time::timeout(Duration::from_secs(2), events.recv())
            .await
            .expect("an event")
            .unwrap();
        assert!(
            matches!(event, ww_hub_api::EventOwned::ClientJoined { .. }),
            "{event:?}"
        );
        other.disconnect().asynch().await.unwrap();
        let event = tokio::time::timeout(Duration::from_secs(2), events.recv())
            .await
            .expect("an event")
            .unwrap();
        assert!(
            matches!(event, ww_hub_api::EventOwned::ClientLeft { .. }),
            "{event:?}"
        );
        shutdown.shutdown();
        hub.await.unwrap();
    }
}

/// Kept, the hub isn't idle until keep runs out, and its idle time counts from then; a connection or a later close
/// holds it the same way.
#[test]
fn keep_holds_the_hub_past_its_idle_time() {
    let t0 = Instant::now();
    let s = Duration::from_secs;
    let mut state = State::new(t0);
    assert_eq!(state.idle_for(t0 + s(2)), s(2));
    state.keep_until = Some(t0 + s(5));
    assert_eq!(state.idle_for(t0 + s(4)), Duration::ZERO);
    assert_eq!(state.idle_for(t0 + s(5)), Duration::ZERO);
    assert_eq!(state.idle_for(t0 + s(6)), s(1));
    state.connections = 1;
    assert_eq!(state.idle_for(t0 + s(10)), Duration::ZERO);
    state.connections = 0;
    state.last_active = t0 + s(8);
    assert_eq!(state.idle_for(t0 + s(10)), s(2));
}

/// A program that quits while its request for the device waits gets no claim: nothing would drop it.
#[tokio::test]
async fn no_claim_for_a_program_that_left_before_it_was_granted() {
    let dir = runtime_dir("claim-left");
    let bound = Bound::bind(config(&dir, 60_000)).unwrap().expect("no hub");
    let hub = bound.hub.clone();
    let key = "inproc:slow";
    let slot = hub.device_slot(key);
    for leaves in [true, false] {
        let id = hub.client_joined(None);
        // the device is busy, as while it opens
        let busy = slot.lock().await;
        let mut lend = std::pin::pin!(hub.lend(id, key.into(), "flashing".into(), None));
        let first = futures_lite::future::poll_once(lend.as_mut()).await;
        assert!(first.is_none(), "it waits for the device");
        if leaves {
            hub.client_left(id);
        }
        drop(busy);
        assert_eq!(lend.await.is_err(), leaves);
        assert_eq!(hub.claims_on(key).is_empty(), leaves);
    }
    drop(bound);
    let _ = std::fs::remove_dir_all(&dir);
}
