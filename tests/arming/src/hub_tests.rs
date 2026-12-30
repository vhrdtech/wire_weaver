//! Programs behind a ww hub. The device writes down each call of the trait `Arming` it gets, so no test asks the clock
//! whether the hub or the time ended an arming.

use crate::live::{Client, start_for_hub};
use futures_util::io::{AsyncReadExt, AsyncWriteExt};
use std::path::PathBuf;
use std::time::Duration;
use tests_common::TestDevice;
use tokio::sync::mpsc;
use wire_weaver::shrink_wrap::{DeserializeShrinkWrapOwned, UNib32};
use wire_weaver_client::hub::HubClient;
use wire_weaver_client::{ClientConfig, ClientMeta, PreparedConnection};
use ww_arming::calls::{self, DisarmArgs};
use ww_arming::{ArmState, Ended};
use ww_byte_stream::{Preamble, Target};
use ww_client_server::{PathKindOwned, RequestKindOwned, RequestOwned};
use ww_hub::{Bound, Exit, HubConfig, Shutdown};
use ww_hub_api::{TellError, TraitIdOwned};

/// Longer than anything here takes: only a test that hangs meets it.
const HANG: Duration = Duration::from_secs(10);

/// The motor, and the trait in it.
const MOTOR: u32 = 0;
const ARMING: u32 = 0;

struct Bench {
    _device: TestDevice,
    /// The calls of the trait in the motor that reached the device, as they came
    calls: mpsc::UnboundedReceiver<String>,
    dir: PathBuf,
    key: String,
    hub: tokio::task::JoinHandle<Exit>,
    shutdown: Shutdown,
}

/// The name of a call of the trait in the motor.
fn arming_call(bytes: &[u8]) -> Option<String> {
    let request = RequestOwned::from_ww_bytes_owned(bytes).ok()?;
    let (PathKindOwned::Absolute { path }, RequestKindOwned::Call { args }) =
        (request.path_kind, request.kind)
    else {
        return None;
    };
    let path: Vec<u32> = path.iter().map(|n| n.get().0).collect();
    match *path.strip_prefix(&[MOTOR, ARMING])? {
        [calls::ARM] => Some("arm".into()),
        [calls::PING] => Some("ping".into()),
        [calls::DISARM] => {
            let args = DisarmArgs::from_ww_bytes_owned(&args.0).ok()?;
            Some(format!("disarm {:?}", args.how))
        }
        _ => None,
    }
}

impl Bench {
    fn start(name: &str) -> Self {
        let path = format!("arming/hub-{name}");
        let device = start_for_hub(&path);
        let (tx, calls) = mpsc::unbounded_channel();
        device.filter_requests(move |bytes| {
            if let Some(call) = arming_call(bytes) {
                // a test that is over doesn't look any more
                _ = tx.send(call);
            }
            false
        });
        let dir = format!("ww-arming-{}-{name}", std::process::id());
        let dir = std::env::temp_dir().join(dir);
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let config = HubConfig {
            runtime_dir: dir.clone(),
            idle_exit: Duration::from_secs(60),
            linger: Duration::from_secs(30),
            version: "0.0.1".into(),
            sync: false,
            sync_linger: None,
            sync_options: Default::default(),
            adopt_attach: Duration::from_secs(5),
            state_dir: None,
            resolver: tests_common::resolver(),
            captures: None,
            saves_exit_wait: ww_hub::SAVES_EXIT_WAIT,
        };
        let bound = Bound::bind(config).unwrap();
        let bound = bound.expect("no other hub in this dir");
        Bench {
            _device: device,
            calls,
            dir,
            key: format!("inproc:{path}"),
            shutdown: bound.shutdown_handle(),
            hub: tokio::spawn(bound.run()),
        }
    }

    fn socket(&self) -> String {
        let socket = self.dir.join(ww_local_socket::files::HUB_SOCKET);
        socket.display().to_string()
    }

    async fn call(&mut self) -> String {
        let call = tokio::time::timeout(HANG, self.calls.recv()).await;
        call.expect("a call in time").expect("the device runs")
    }

    async fn stop(self) {
        self.shutdown.shutdown();
        self.hub.await.unwrap();
        let _ = std::fs::remove_dir_all(&self.dir);
    }
}

async fn connect(socket: String, key: String, name: &str) -> Client {
    let config = ClientConfig::new()
        .hub_device_at(socket, key)
        .resolver(tests_common::resolver())
        .client_meta(ClientMeta::new().program(name.to_string()));
    PreparedConnection::<Client>::new(config)
        .connect()
        .await
        .expect("connect through the hub")
}

/// The hub's own API.
async fn hub(socket: String) -> HubClient {
    HubClient::config(|c| c.hub_api_at(socket.clone()))
        .connect()
        .await
        .expect("connect to the hub API")
}

fn arming_trait() -> TraitIdOwned {
    TraitIdOwned {
        crate_id: "ww_arming".into(),
        name: "Arming".into(),
        wire: ww_arming::WIRE,
    }
}

/// A program on a runtime of its own arms the motor, pings and dies: its socket closes, and it says
/// nothing before.
fn arm_and_die(socket: String, key: String) {
    let program = std::thread::spawn(move || {
        let runtime = tokio::runtime::Builder::new_multi_thread()
            .worker_threads(1)
            .enable_all()
            .build()
            .unwrap();
        let program = runtime.block_on(async {
            let program = connect(socket, key, "killed").await;
            let armed = program.motor().arm("killed").send().await.expect("arm it");
            armed.alive().await.expect("a ping");
            (program, armed)
        });
        runtime.shutdown_background();
        // a dropped one ends by itself: a killed program says nothing
        std::mem::forget(program);
    });
    program.join().expect("the program armed the motor");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn the_hub_disarms_for_a_killed_program() {
    let mut bench = Bench::start("killed");
    let (socket, key) = (bench.socket(), bench.key.clone());
    let viewer = connect(socket.clone(), key.clone(), "viewer").await;
    tokio::task::spawn_blocking(move || arm_and_die(socket, key))
        .await
        .unwrap();
    assert_eq!(bench.call().await, "arm");
    assert_eq!(bench.call().await, "ping");
    assert_eq!(bench.call().await, "disarm Lost", "from the hub");
    let state = viewer.motor().arming().read_state().read().await.unwrap();
    let ArmState::Ended { by, end, .. } = state else {
        panic!("{state:?} instead of an end");
    };
    assert_eq!((by.as_str(), end.why), ("killed", Ended::Lost));
    bench.stop().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn the_hub_refuses_a_trait_it_does_not_know() {
    let bench = Bench::start("trait");
    let hub = hub(bench.socket()).await;
    let tell = |of| {
        let level = vec![UNib32(MOTOR)];
        let key = bench.key.clone();
        let tell = hub
            .armed()
            .tell(key, level, UNib32(ARMING), of, "p".into(), None);
        async move { tell.call().await.unwrap_err() }
    };
    let mut newer = arming_trait();
    newer.wire.line.0 += 1;
    let e = tell(newer).await;
    assert!(
        format!("{e:?}").contains(&format!("{:?}", TellError::UnknownTrait)),
        "{e:?}"
    );
    let e = tell(arming_trait()).await;
    assert!(
        format!("{e:?}").contains(&format!("{:?}", TellError::NotConnected)),
        "{e:?}"
    );
    bench.stop().await;
}

/// The levels the hub lists as armed, and a person who stops the program of one.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_person_disarms_through_the_hub() {
    let mut bench = Bench::start("person");
    let program = connect(bench.socket(), bench.key.clone(), "bench").await;
    let armed = program.motor().arm("bench").send().await.unwrap();
    let hub = hub(bench.socket()).await;
    let list = hub.armed().list(bench.key.clone()).call().await.unwrap();
    let [entry] = &list[..] else {
        panic!("{list:?} instead of one level");
    };
    assert_eq!(
        (entry.who.as_str(), &entry.path[..]),
        ("bench", &[UNib32(MOTOR)][..])
    );
    assert_eq!(entry.time.map(|time| time.get().0), Some(500));
    let id = entry.id;
    hub.armed()
        .disarm(bench.key.clone(), id)
        .call()
        .await
        .unwrap();
    assert_eq!(bench.call().await, "arm");
    assert_eq!(bench.call().await, "disarm Stopped", "by a person");
    armed.alive().await.expect_err("it was stopped");
    let list = hub.armed().list(bench.key.clone()).call().await.unwrap();
    assert!(list.is_empty(), "{list:?}");
    bench.stop().await;
}

/// A hub from before `Hub::armed` in front of `bench`'s: it passes tunnels on, and its own API has no such item.
/// Returns its socket, and the paths it was called at.
fn older_hub(bench: &Bench) -> (String, TestDevice, mpsc::UnboundedReceiver<Vec<u32>>) {
    let api = bench.dir.join("older-api.sock");
    // another server with the name of the hub's API: no call of a newer hub is there
    let server = tests_common::start_device_async_ipc(
        &api,
        crate::live::machine(),
        ww_hub_api::HUB_FULL_GID,
        ww_hub_api::HUB_WIRE_VERSION,
        tests_common::api!(crate::machine::async_impl),
    );
    let (tx, asked) = mpsc::unbounded_channel();
    server.filter_requests(move |bytes| {
        let request = RequestOwned::from_ww_bytes_owned(bytes).map(|r| (r.path_kind, r.kind));
        if let Ok((PathKindOwned::Absolute { path }, RequestKindOwned::Call { .. })) = request {
            _ = tx.send(path.iter().map(|n| n.get().0).collect());
        }
        false
    });
    let socket = bench.dir.join("older.sock");
    let listener = ww_local_socket::listen(&socket, true).unwrap();
    let newer = PathBuf::from(bench.socket());
    tokio::spawn(async move {
        while let Ok((stream, _)) = listener.accept().await {
            tokio::spawn(pass_on(stream, api.clone(), newer.clone()));
        }
    });
    (socket.display().to_string(), server, asked)
}

/// Passes a client on by what it came for: the hub's API to `api`, a device to the hub at `hub`.
async fn pass_on(client: ww_local_socket::Stream, api: PathBuf, hub: PathBuf) {
    let (mut from_client, mut to_client) = client.split();
    let Ok(mut preamble) = Preamble::read(&mut from_client).await else {
        return;
    };
    let server = match preamble.target {
        Target::Hub => {
            // the server in the older hub's place knows itself as the one device of its process
            preamble.target = Target::Device(String::new());
            api
        }
        _ => hub,
    };
    let (server, _) = ww_local_socket::connect(&server).await.unwrap();
    let (from_server, mut to_server) = server.split();
    to_server.write_all(&preamble.encode()).await.unwrap();
    let up = futures_util::io::copy(from_client, &mut to_server);
    let down = futures_util::io::copy(from_server, &mut to_client);
    // either side that leaves ends both
    tokio::select! { _ = up => {}, _ = down => {} }
}

/// The program arms the level and keeps it without the hub's help; the device alone ends it.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_program_arms_behind_an_older_hub() {
    let mut bench = Bench::start("older");
    let (socket, _server, mut asked) = older_hub(&bench);
    let program = connect(socket, bench.key.clone(), "bench").await;
    let armed = program.motor().arm("bench").send().await.unwrap();
    let path = tokio::time::timeout(HANG, asked.recv()).await;
    let path = path.expect("the hub is asked").unwrap();
    assert_eq!(path.last(), Some(&0), "Armed::tell");
    armed.alive().await.unwrap();
    assert_eq!(bench.call().await, "arm");
    assert_eq!(bench.call().await, "ping");
    let hub = hub(bench.socket()).await;
    let list = hub.armed().list(bench.key.clone()).call().await.unwrap();
    assert!(list.is_empty(), "nobody told it: {list:?}");
    armed.disarm(ww_arming::End::Closed).send().await.unwrap();
    assert_eq!(bench.call().await, "disarm Closed");
    bench.stop().await;
}

mod blocking_tests;
