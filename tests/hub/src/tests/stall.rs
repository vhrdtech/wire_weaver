//! The hub decodes a device's introspection data off its own thread: a slow resolver (a cold snapshot read, a scan of
//! `CARGO_HOME`) never stops the hub's other devices. The hub runs on a current-thread runtime of its own, as in a
//! program that hosts it; the resolver's lookups wait at a [Gate] until the test opens it.

use std::thread::ThreadId;

use wire_weaver_client::snapshots::Resolver;
use wire_weaver_client::snapshots::gate::Gate;

use super::*;

/// A hub on a thread of its own with a current-thread runtime, resolving through `resolver`.
struct OwnThreadHub {
    dir: PathBuf,
    thread: ThreadId,
    shutdown: Shutdown,
    join: std::thread::JoinHandle<Exit>,
}

impl OwnThreadHub {
    fn start(name: &str, resolver: &'static Resolver) -> Self {
        let dir = runtime_dir(name);
        let bound = Bound::bind(HubConfig {
            runtime_dir: dir.clone(),
            idle_exit: Duration::from_secs(60),
            linger: Duration::from_secs(30),
            version: ww_hub::HUB_VERSION.into(),
            sync: true,
            sync_linger: Some(Duration::from_secs(30 * 60)),
            sync_options: wire_weaver_client::clock_sync::Options::default(),
            state_dir: None,
            adopt_attach: Duration::from_secs(5),
            resolver,
            captures: None,
            saves_exit_wait: Duration::from_millis(100),
        })
        .unwrap()
        .expect("no other hub in this dir");
        let shutdown = bound.shutdown_handle();
        let (started, thread) = std::sync::mpsc::channel();
        let join = std::thread::spawn(move || {
            let rt = tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build()
                .unwrap();
            started.send(std::thread::current().id()).unwrap();
            rt.block_on(bound.run())
        });
        OwnThreadHub {
            dir,
            thread: thread.recv().unwrap(),
            shutdown,
            join,
        }
    }

    fn socket(&self) -> String {
        self.dir
            .join(ww_local_socket::files::HUB_SOCKET)
            .display()
            .to_string()
    }

    /// A client of the device at `path` through the hub, resolving through the tests' resolver, not the gated one.
    async fn client(&self, path: &str, meta: &ClientMeta) -> Client {
        let (socket, key) = (self.socket(), format!("inproc:{path}"));
        let meta = meta.clone();
        Client::config(|c| {
            c.hub_device_at(socket.clone(), key.clone())
                .resolver(tests_common::resolver())
                .client_meta(meta.clone())
        })
        .connect()
        .await
        .expect("connect through the hub")
    }

    fn stop(self) {
        self.shutdown.shutdown();
        assert_eq!(self.join.join().unwrap(), Exit::Shutdown);
    }
}

fn device(path: &str) -> TestDevice {
    let server = server::Server {
        seen: Default::default(),
    };
    tests_common::start_device_with_facts(
        path,
        server,
        hub_api::HUB_TEST_FULL_GID,
        hub_api::HUB_TEST_WIRE_VERSION,
        tests_common::api!(server::api_impl),
        Default::default(),
    )
}

/// The resolver of the hub under test: the tests' sources, behind `gate`.
fn gated(gate: &Arc<Gate>) -> &'static Resolver {
    let resolver = Resolver::offline(&tests_common::test_workspace()).with_gate(gate.clone());
    Box::leak(Box::new(resolver))
}

/// The thread of the first lookup `gate` holds; the gate opens first when it is the hub's own, so nothing hangs.
async fn held_off(gate: &Arc<Gate>, hub: ThreadId) -> ThreadId {
    let waiting = gate.clone();
    let held = tokio::task::spawn_blocking(move || waiting.wait_held())
        .await
        .unwrap();
    if held == hub {
        gate.open();
        panic!("the hub resolves on its own thread: every device waits meanwhile");
    }
    held
}

/// While the hub decodes device A's introspection data (for its clock's steering and a claim), a resolver lookup is
/// held: A and another device B still answer calls through the hub, and the claim waits for the decode.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn decode_never_stops_the_hub() {
    let _ = tracing_subscriber::fmt::try_init();
    let (a_path, b_path) = ("hub/stall-a", "hub/stall-b");
    let (_a, _b) = (device(a_path), device(b_path));
    let gate = Arc::new(Gate::closed());
    let hub = Arc::new(OwnThreadHub::start("stall", gated(&gate)));
    let meta = ClientMeta::new().program("stall");

    // A's steering asks for its API as soon as the hub opens it: the decode waits at the gate
    let connecting = tokio::spawn({
        let (hub, meta) = (hub.clone(), meta.clone());
        async move { hub.client(a_path, &meta).await }
    });
    held_off(&gate, hub.thread).await;
    let a = connecting.await.unwrap();

    let socket = hub.socket();
    let program = HubClient::config(|c| {
        c.hub_api_at(socket.clone())
            .resolver(tests_common::resolver())
            .client_meta(meta.clone())
    })
    .connect()
    .await
    .unwrap();
    let claim = tokio::spawn(async move {
        program
            .claims()
            .claim(format!("inproc:{a_path}"), bus0(), "flashing".into(), None)
            .call()
            .await
    });

    let b = hub.client(b_path, &meta).await;
    assert_eq!(b.add(2, 3).call().await.unwrap(), 5);
    assert_eq!(a.add(1, 2).call().await.unwrap(), 3);

    gate.open();
    claim.await.unwrap().expect("claimed once A's API is known");
    assert!(
        !gate.threads().contains(&hub.thread),
        "the hub resolved on its own thread"
    );
    drop((a, b));
    Arc::into_inner(hub).expect("the only handle").stop();
}
