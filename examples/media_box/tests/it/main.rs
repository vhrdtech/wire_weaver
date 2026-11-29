//! The media box as a reader runs it: the hub serves on a local socket, the box mounts it at its `hub` slot and as
//! the app `lights`, and clients reach the box in process. What the book shows is checked against
//! `docs/generated/media_box/`.

#[path = "../../examples/client.rs"]
#[expect(dead_code, reason = "main runs from cargo run, not here")]
mod client_example;

use std::path::PathBuf;
use std::time::Duration;

use media_box::client::{HubClient, MediaBoxClient};
use media_box::tv::BoxConfig;
use tokio::sync::oneshot;
use tokio::task::JoinHandle;
use wire_weaver::prelude::MaxLen;
use wire_weaver::ww_api::mount::{MountNameOwned, MountPresenceOwned};
use wire_weaver_cli::cmd::introspect::{IntrospectView, render};
use wire_weaver_client::{ClientConfig, DynClient, Error};
use wire_weaver_server::in_process::InProcessListener;
use ww_client_server::{ErrorKindOwned, ErrorOwned};

/// The URL the `media_box` example serves at.
const BOX_URL: &str = "ws://127.0.0.1:8090/";
/// How long a test waits for what must happen: a hang detector, never reached when the code works.
const SOON: Duration = Duration::from_secs(10);

/// A process of the example, run as a task until stopped.
struct Running {
    stop: Option<oneshot::Sender<()>>,
    task: JoinHandle<anyhow::Result<()>>,
}

impl Running {
    async fn stop(mut self) {
        _ = self.stop.take().expect("stopped once").send(());
        tokio::time::timeout(SOON, self.task)
            .await
            .expect("stops")
            .expect("runs")
            .expect("serves");
    }
}

/// A fresh socket path for the hub of test `name`.
fn hub_socket(name: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("ww-media-box-{name}-{}", std::process::id()));
    std::fs::create_dir_all(&dir).expect("makes the socket's directory");
    dir.join("hub.sock")
}

fn start_hub(socket: &std::path::Path) -> Running {
    let (stop, stopped) = oneshot::channel::<()>();
    let socket = socket.to_owned();
    let task = tokio::spawn(async move {
        media_box::hub::serve(&socket, async {
            _ = stopped.await;
        })
        .await
    });
    Running {
        stop: Some(stop),
        task,
    }
}

fn start_box(path: &str, config: BoxConfig) -> Running {
    let (stop, stopped) = oneshot::channel::<()>();
    let listener = InProcessListener::new(path, media_box::MESSAGE_LEN_MAX);
    let task = tokio::spawn(media_box::tv::serve(config, listener, async {
        _ = stopped.await;
    }));
    Running {
        stop: Some(stop),
        task,
    }
}

/// Whether the device answered `Unavailable`: nothing serves the slot.
fn is_unavailable<T>(result: &Result<T, Error>) -> bool {
    matches!(
        result,
        Err(Error::RemoteError(ErrorOwned {
            kind: ErrorKindOwned::Unavailable,
            ..
        }))
    )
}

fn config_for(path: &str) -> ClientConfig {
    ClientConfig::new()
        .in_process_path(path.to_owned())
        .no_ww_usb()
}

async fn connect(path: &str) -> MediaBoxClient {
    MediaBoxClient::config(|_| config_for(path))
        .connect()
        .await
        .expect("connects")
}

/// The book's run of `media_box_client`, against the hub and the box of the book.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn book_output_client() {
    let socket = hub_socket("client");
    let hub = start_hub(&socket);
    let path = "media_box/book_client";
    let config = BoxConfig {
        hub: Some(socket.clone()),
        apps: vec![("lights".to_owned(), socket)],
    };
    let tv = start_box(path, config);
    let client = connect(path).await;
    let mut out = Vec::new();
    tokio::time::timeout(SOON, client_example::run(&client, &mut out))
        .await
        .expect("runs to its end")
        .expect("every call succeeds");
    book_outputs::check(
        "media_box/client.txt",
        &format!(
            "$ cargo run -p media_box --example media_box_client\n{}",
            String::from_utf8(out).expect("UTF-8")
        ),
    );
    tv.stop().await;
    hub.stop().await;
}

/// `ww introspect` of the box shows the slots, never what is mounted in them.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn book_output_introspect() {
    console::set_colors_enabled(false);
    let path = "media_box/book_introspect";
    let tv = start_box(path, BoxConfig::default());
    let dev = DynClient::from_config(config_for(path))
        .connect()
        .await
        .expect("connects");
    let view = IntrospectView {
        skip_docs: true,
        ..IntrospectView::default()
    };
    let tree = render(&dev, view).await.expect("renders");
    book_outputs::check(
        "media_box/introspect.txt",
        &format!("$ ww --websocket {BOX_URL} introspect -d\n{tree}"),
    );
    tv.stop().await;
}

// --8<-- [start:empty_slot]
/// A call into a slot with no backend fails with `Unavailable`; the box's own items still answer.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_call_into_an_empty_slot_is_unavailable() {
    let path = "media_box/empty_slot";
    let tv = start_box(path, BoxConfig::default());
    let client = connect(path).await;
    let slot = client.hub().expect("the hub slot");
    let presence = slot.presence().read().await.expect("reads presence");
    assert!(matches!(presence, MountPresenceOwned::Absent));
    let view = slot
        .view_for(&HubClient::client_line())
        .await
        .expect("a view of an empty slot");
    let hub = HubClient::on_mount(&view).expect("a hub client");
    let toggle = hub.lamp().toggle().call().await;
    assert!(is_unavailable(&toggle), "{toggle:?}");
    client.read_volume().read().await.expect("the box answers");
    tv.stop().await;
}
// --8<-- [end:empty_slot]

/// An app slot is found by its name; the hub's API answers there too.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn an_app_by_name() {
    let socket = hub_socket("apps");
    let hub = start_hub(&socket);
    let path = "media_box/apps";
    let config = BoxConfig {
        hub: None,
        apps: vec![("lights".to_owned(), socket)],
    };
    let tv = start_box(path, config);
    let client = connect(path).await;
    let name = MountNameOwned(MaxLen::new("lights".to_owned()).expect("fits"));
    let lights = client
        .apps_by(&name)
        .await
        .expect("asks")
        .expect("the app is there");
    let view = lights
        .view_for(&HubClient::client_line())
        .await
        .expect("a view");
    let mut status = view.status();
    tokio::time::timeout(
        SOON,
        status.wait_for(|p| matches!(p, MountPresenceOwned::Up { .. })),
    )
    .await
    .expect("comes up")
    .expect("follows");
    let app = HubClient::on_mount(&view).expect("a hub client");
    assert!(app.lamp().toggle().call().await.expect("toggles"));
    let missing = MountNameOwned(MaxLen::new("radio".to_owned()).expect("fits"));
    assert!(client.apps_by(&missing).await.expect("asks").is_none());
    tv.stop().await;
    hub.stop().await;
}

/// The hub going away turns the slot `Absent`, and a call through it fails with `Unavailable`.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn the_hub_goes_away() {
    let socket = hub_socket("goes");
    let hub = start_hub(&socket);
    let path = "media_box/goes";
    let config = BoxConfig {
        hub: Some(socket),
        apps: vec![],
    };
    let tv = start_box(path, config);
    let client = connect(path).await;
    let view = client
        .hub()
        .expect("the hub slot")
        .view_for(&HubClient::client_line())
        .await
        .expect("a view");
    let mut status = view.status();
    tokio::time::timeout(
        SOON,
        status.wait_for(|p| matches!(p, MountPresenceOwned::Up { .. })),
    )
    .await
    .expect("comes up")
    .expect("follows");
    let lamp = HubClient::on_mount(&view).expect("a hub client");
    hub.stop().await;
    tokio::time::timeout(
        SOON,
        status.wait_for(|p| matches!(p, MountPresenceOwned::Absent)),
    )
    .await
    .expect("goes")
    .expect("follows");
    let gone = lamp.lamp().toggle().call().await;
    assert!(is_unavailable(&gone), "{gone:?}");
    tv.stop().await;
}
