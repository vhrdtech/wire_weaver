//! The hub decodes a device's introspection data off its own thread: a slow resolver (a cold snapshot read, a scan of
//! `CARGO_HOME`) never stops the hub's other devices. The hub runs on a current-thread runtime of its own, as in a
//! program that hosts it; the resolver's lookups wait at a [Gate] until the test opens it. A program's `connect()`
//! loads snapshots off its runtime's threads the same way (CLT-104).

use std::thread::ThreadId;

use wire_weaver_client::connect_spans;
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

/// Tells each time a connect enters its learning step ([connect_spans::LEARN]).
struct Learning(std::sync::mpsc::Sender<()>);

impl<S> tracing_subscriber::Layer<S> for Learning
where
    S: tracing::Subscriber + for<'a> tracing_subscriber::registry::LookupSpan<'a>,
{
    fn on_enter(&self, id: &tracing::span::Id, ctx: tracing_subscriber::layer::Context<'_, S>) {
        if ctx
            .metadata(id)
            .is_some_and(|m| m.name() == connect_spans::LEARN)
        {
            let _ = self.0.send(());
        }
    }
}

/// Connects the client `prepare` makes with a resolver on a current-thread runtime, the resolver's lookups held at a
/// closed gate. Once the first lookup is held and the connect learns the device's API, a task on the same
/// runtime must still run: the connect waits for the lookup without blocking its thread. Panics when a lookup ran on
/// the runtime's thread; a connect that blocks its thread instead hangs here.
fn connect_at_gate<C: WwClient + Send + 'static>(
    prepare: impl FnOnce(&'static Resolver) -> wire_weaver_client::PreparedConnection<C>,
) -> C {
    use tracing_subscriber::layer::SubscriberExt;
    use tracing_subscriber::util::SubscriberInitExt;

    let gate = Arc::new(Gate::closed());
    let resolver = gated(&gate);
    let runtime = std::thread::current().id();
    let (learning_tx, learning) = std::sync::mpsc::channel();
    let _traced = tracing_subscriber::registry()
        .with(Learning(learning_tx))
        .set_default();
    let (ping_tx, mut ping) = tokio::sync::mpsc::unbounded_channel::<()>();
    let (pong_tx, pong) = std::sync::mpsc::channel();
    let observer = std::thread::spawn({
        let gate = gate.clone();
        move || {
            let held = gate.wait_held();
            if held != runtime {
                learning
                    .recv()
                    .expect("the connect learns the device's API");
                ping_tx.send(()).expect("the runtime's task");
                pong.recv().expect("the runtime's answer");
            }
            gate.open();
            held
        }
    });
    let rt = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap();
    let connect = prepare(resolver).connect();
    let client = rt.block_on(async move {
        tokio::spawn(async move {
            while ping.recv().await.is_some() {
                let _ = pong_tx.send(());
            }
        });
        connect.await.expect("connected")
    });
    let held = observer.join().unwrap();
    assert_ne!(
        held, runtime,
        "the connect resolved on its runtime's thread"
    );
    assert!(
        !gate.threads().contains(&runtime),
        "the connect resolved on its runtime's thread"
    );
    client
}

/// A generated client's connect: its own API loads at the gate while the connect learns.
#[test]
fn connect_of_a_generated_client_never_stops_its_runtime() {
    let _device = device("hub/stall-generated");
    connect_at_gate(|resolver| {
        Client::config(|c| {
            c.in_process_path("hub/stall-generated".into())
                .resolver(resolver)
        })
    });
}

/// A dynamic client's connect: the device's API is looked up, then put back, at the gate.
#[test]
fn connect_of_a_dynamic_client_never_stops_its_runtime() {
    let _device = device("hub/stall-dynamic");
    connect_at_gate(|resolver| {
        wire_weaver_client::DynClient::from_config(
            ClientConfig::new()
                .in_process_path("hub/stall-dynamic".into())
                .resolver(resolver),
        )
    });
}

/// A client dropped on its current-thread runtime hands its disconnect over: waiting for the event loop, which runs on
/// the same thread, would block that thread until the wait's limit, 50 ms each time (CLT-115). The fastest of a few
/// drops counts, so a loaded PC does not fail it.
#[tokio::test]
async fn a_drop_on_the_runtime_of_its_connect_never_waits() {
    let _device = device("hub/stall-drop");
    let mut fastest = Duration::MAX;
    for _ in 0..5 {
        let client = Client::config(|c| {
            c.in_process_path("hub/stall-drop".into())
                .resolver(tests_common::resolver())
        })
        .connect()
        .await
        .expect("connected");
        assert_eq!(client.add(2, 3).call().await.unwrap(), 5);
        let start = std::time::Instant::now();
        drop(client);
        fastest = fastest.min(start.elapsed());
    }
    assert!(
        fastest < Duration::from_millis(25),
        "the fastest drop blocked its runtime for {fastest:?}"
    );
}
