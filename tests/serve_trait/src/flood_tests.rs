//! A served reliable stream faster than its reader (SRV-115): the service waits for the reader, the link stays up
//! and nothing is lost, in both forms, plain and batched, directly and through the hub.

use crate::flood::{BLOCK_DATA_LEN, SESSION, Service, block, client::Client, reading, server};
use serve_trait_feed_api::flood::Reading;
use std::sync::Arc;
use std::time::Duration;
use tokio::sync::oneshot;
use tokio::task::LocalSet;
use wire_weaver_client::in_process::TokioClock;
use wire_weaver_client::{ClientConfig, DEFAULT_WINDOW, StreamEvent};
use wire_weaver_server::in_process::InProcessListener;
use wire_weaver_server::{Connection, Local, LocalConnection, Server};
use ww_hub::{Bound, HubConfig};

/// Long enough for everything that is on its way to arrive, on the paused clock.
pub(crate) const SETTLED: Duration = Duration::from_secs(5);

/// A window smaller than the default one.
pub(crate) const SMALL_WINDOW: u32 = 64 * 1024;

/// A window that fits what the hub queues for a client, so it drops nothing.
const HUB_WINDOW: u32 = 512 * 1024;

/// Sets up the server of a test: its limits, its hook.
pub(crate) trait Setup:
    FnOnce(Server<TokioClock>) -> Server<TokioClock> + Send + 'static
{
}

impl<F: FnOnce(Server<TokioClock>) -> Server<TokioClock> + Send + 'static> Setup for F {}

/// Serve `service` on `path` until the sender is dropped, through `Pumps`, by the server `set` up.
fn serve(path: &str, service: &Arc<Service>, set: impl Setup) -> oneshot::Sender<()> {
    tests_common::api!(server::api_impl).seed();
    let listener = InProcessListener::new(path, server::MESSAGE_LEN);
    let (stop, stopped) = oneshot::channel::<()>();
    let service = service.clone();
    tokio::spawn(async move {
        let make = move |connection: &Connection| server::Server::new(service.clone(), connection);
        set(Server::new(TokioClock::new()))
            .serve(server::link_config(), listener, make, async {
                let _ = stopped.await;
            })
            .await
            .expect("serve");
    });
    stop
}

/// [serve] on this thread, through `LocalPumps`.
fn serve_local(path: &str, service: &Arc<Service>, set: impl Setup) -> oneshot::Sender<()> {
    tests_common::api!(server::api_impl).seed();
    let listener = InProcessListener::new(path, server::MESSAGE_LEN);
    let (stop, stopped) = oneshot::channel::<()>();
    let service = service.clone();
    tokio::task::spawn_local(async move {
        let make = Local(move |connection: &LocalConnection| {
            server::LocalServer::new(service.clone(), connection)
        });
        set(Server::new(TokioClock::new()))
            .serve(server::link_config(), listener, make, async {
                let _ = stopped.await;
            })
            .await
            .expect("serve");
    });
    stop
}

async fn connected(to: impl Fn(ClientConfig) -> ClientConfig) -> Client {
    Client::config(|c| to(c).resolver(tests_common::resolver()))
        .connect()
        .await
        .expect("connect")
}

async fn connected_at(path: &str) -> Client {
    connected(|c| c.in_process_path(path.to_owned())).await
}

/// A reader that reads nothing holds a window of blocks at most and keeps its link, also for calls; reading on, it
/// gets every block in order.
async fn blocks_wait_for_their_reader(client: &Client, service: &Service) {
    let mut blocks = client.blocks().call().await.expect("opens");
    tokio::time::sleep(SETTLED).await;
    let window = u64::from(DEFAULT_WINDOW);
    let sent = service.blocks_end() * BLOCK_DATA_LEN as u64;
    assert!(
        (window / 2..=window + BLOCK_DATA_LEN as u64).contains(&sent),
        "{sent} bytes sent to a reader that reads nothing, its window is {window}"
    );
    client.ping().call().await.expect("a call beside it");
    tokio::time::sleep(SETTLED).await;
    assert_eq!(
        service.blocks_end() * BLOCK_DATA_LEN as u64,
        sent,
        "sent on"
    );

    let blocks_in_window = window / BLOCK_DATA_LEN as u64;
    for pos in 0..blocks_in_window * 2 {
        assert_eq!(blocks.recv().await.expect("a block"), block(pos));
    }
    client.ping().call().await.expect("the link stayed");
}

/// The same with batches and a smaller window.
async fn readings_wait_for_their_reader(client: &Client, service: &Service) {
    let open = client.readings().window(SMALL_WINDOW);
    let mut readings = open.call().await.expect("opens");
    tokio::time::sleep(SETTLED).await;
    let taken = service.readings_end();
    let sent = taken * size_of::<Reading>() as u64;
    // the batch that passed the window's end, and the one being filled
    let window = u64::from(SMALL_WINDOW);
    let max = window + 2 * server::MESSAGE_LEN as u64;
    assert!(
        (window / 2..=max).contains(&sent),
        "{sent} bytes sent to a reader that reads nothing, its window is {window}"
    );
    client.ping().call().await.expect("a call beside it");
    for pos in 0..taken * 3 {
        assert_eq!(readings.recv().await.expect("a reading"), reading(pos));
    }
    client.ping().call().await.expect("the link stayed");
}

/// A stream dropped in the middle goes on from its cursor, within a new window.
async fn a_resume_starts_a_new_window(client: &Client, service: &Service) {
    let open = client.blocks().window(SMALL_WINDOW);
    let mut blocks = open.call().await.expect("opens");
    for pos in 0..100 {
        assert_eq!(blocks.recv().await.expect("a block"), block(pos));
    }
    let cursor = blocks.cursor().expect("a session");
    assert_eq!((cursor.session.0, cursor.pos.0), (SESSION, 100));
    drop(blocks);
    tokio::time::sleep(SETTLED).await;

    let open = client.blocks_resume(cursor).window(SMALL_WINDOW);
    let mut blocks = open.call().await.expect("resumes");
    tokio::time::sleep(SETTLED).await;
    let sent = (service.blocks_end() - cursor.pos.0) * BLOCK_DATA_LEN as u64;
    assert!(
        sent <= u64::from(SMALL_WINDOW) + BLOCK_DATA_LEN as u64,
        "{sent} bytes sent after the resume"
    );
    let mut next = 100;
    while next < 300 {
        if let StreamEvent::Item { pos, value, .. } = blocks.recv_event().await.expect("an event") {
            assert_eq!((pos, value), (next, block(next)));
            next += 1;
        }
    }
}

/// Which pumps a test's server has.
#[derive(Clone, Copy)]
pub(crate) enum Form {
    Send,
    Local,
}

/// Runs `test` with a client connected to a server of `form` on `path`.
async fn flooded(form: Form, path: &str, test: impl AsyncFnOnce(&Client, &Service)) {
    flooded_by(form, path, |server| server, test).await;
}

/// [flooded] by the server `set` up.
pub(crate) async fn flooded_by(
    form: Form,
    path: &str,
    set: impl Setup,
    test: impl AsyncFnOnce(&Client, &Service),
) {
    let here = LocalSet::new();
    let run = here.run_until(async {
        let service = Arc::new(Service::default());
        let _stop = match form {
            Form::Send => serve(path, &service, set),
            Form::Local => serve_local(path, &service, set),
        };
        test(&connected_at(path).await, &service).await;
    });
    run.await;
}

#[tokio::test(start_paused = true)]
async fn a_slow_reader_holds_a_window_and_loses_nothing() {
    flooded(Form::Send, "flood/blocks", blocks_wait_for_their_reader).await;
}

#[tokio::test(start_paused = true)]
async fn a_slow_reader_of_a_local_server_holds_a_window_and_loses_nothing() {
    flooded(
        Form::Local,
        "flood/blocks_local",
        blocks_wait_for_their_reader,
    )
    .await;
}

#[tokio::test(start_paused = true)]
async fn batches_wait_for_their_reader() {
    flooded(Form::Send, "flood/readings", readings_wait_for_their_reader).await;
}

#[tokio::test(start_paused = true)]
async fn batches_of_a_local_server_wait_for_their_reader() {
    flooded(
        Form::Local,
        "flood/readings_local",
        readings_wait_for_their_reader,
    )
    .await;
}

#[tokio::test(start_paused = true)]
async fn a_resumed_stream_has_a_new_window() {
    flooded(Form::Send, "flood/resume", a_resume_starts_a_new_window).await;
}

#[tokio::test(start_paused = true)]
async fn a_resumed_stream_of_a_local_server_has_a_new_window() {
    flooded(
        Form::Local,
        "flood/resume_local",
        a_resume_starts_a_new_window,
    )
    .await;
}

/// The hub passes the reader's `Ack` on and takes none in its place: the service still waits for the reader. Its
/// sockets run on the wall clock, so nothing here waits for a time.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn through_the_hub_the_service_waits_for_the_reader() {
    let path = "flood/hub";
    let service = Arc::new(Service::default());
    let _stop = serve(path, &service, |server| server);
    let dir = std::env::temp_dir().join(format!("ww-flood-hub-{}", std::process::id()));
    std::fs::create_dir_all(&dir).expect("the hub's directory");
    let hub = Bound::bind(HubConfig {
        runtime_dir: dir.clone(),
        idle_exit: Duration::from_secs(60),
        linger: Duration::ZERO,
        version: ww_hub::HUB_VERSION.into(),
        sync: false,
        sync_linger: None,
        sync_options: Default::default(),
        state_dir: None,
        adopt_attach: Duration::from_secs(5),
        resolver: tests_common::resolver(),
        captures: None,
        saves_exit_wait: Duration::from_millis(100),
    })
    .expect("binds")
    .expect("no other hub in this directory");
    let shutdown = hub.shutdown_handle();
    let running = tokio::spawn(hub.run());
    let socket = dir.join(ww_local_socket::files::HUB_SOCKET);
    let socket = socket.display().to_string();
    let client = connected(|c| c.hub_device_at(socket.clone(), format!("inproc:{path}"))).await;

    let open = client.blocks().window(HUB_WINDOW);
    let mut blocks = open.call().await.expect("opens");
    let blocks_in_window = u64::from(HUB_WINDOW) / BLOCK_DATA_LEN as u64;
    // calls go on while the window fills, and after
    for _ in 0..blocks_in_window {
        client.ping().call().await.expect("a call beside it");
        let end = service.blocks_end();
        assert!(end <= blocks_in_window + 1, "{end} blocks sent");
    }
    for pos in 0..blocks_in_window * 4 {
        assert_eq!(blocks.recv().await.expect("a block"), block(pos));
    }
    client.ping().call().await.expect("the link stayed");
    drop((blocks, client));
    shutdown.shutdown();
    running.await.expect("the hub ends");
    let _ = std::fs::remove_dir_all(&dir);
}
