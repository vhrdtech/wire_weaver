//! The shared bench as its programs see it: an in-process ww hub in a private runtime dir, the simulated fixture on
//! a local socket there, and the programs connected through the hub. The `*_example` modules are the examples whose
//! output the book shows, run here; their `main` only runs from `cargo run`.

mod book;

#[path = "../../examples/sweep.rs"]
#[expect(dead_code, reason = "main runs from cargo run, not here")]
mod sweep_example;

#[path = "../../examples/viewer.rs"]
#[expect(dead_code, reason = "main runs from cargo run, not here")]
mod viewer_example;

use std::path::PathBuf;
use std::time::Duration;

use shared_bench::SharedBench;
use shared_bench_api::{Bitrate, BusError, FrameId};
use wire_weaver::prelude::CommonErrorOwned;
use wire_weaver_client::{CallError, ClientKind, ClientMeta};
use ww_hub::client::HubClient;
use ww_hub::{Bound, Exit, HubConfig, Shutdown};

/// A hub with the simulated fixture, in a runtime dir of its own.
struct Bench {
    dir: PathBuf,
    key: String,
    shutdown: Shutdown,
    hub: tokio::task::JoinHandle<Exit>,
    stop_device: Option<tokio::sync::oneshot::Sender<()>>,
    device: Option<std::thread::JoinHandle<()>>,
}

/// One program: its hub client and its device client, one client instance.
struct Program {
    hub: HubClient,
    bench: SharedBench,
}

impl Bench {
    fn start(name: &str) -> Bench {
        let dir =
            std::env::temp_dir().join(format!("ww-shared-bench-{}-{name}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let socket = dir.join(shared_bench::SOCKET_NAME);
        let key = shared_bench::device_key(&socket);
        let (stop_device, stop) = tokio::sync::oneshot::channel::<()>();
        let (listening, ready) = std::sync::mpsc::channel();
        let device = std::thread::spawn(move || {
            let rt = tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build()
                .unwrap();
            rt.block_on(async {
                let listener = ww_local_socket::listen(&socket, true).unwrap();
                listening.send(()).unwrap();
                shared_bench::simulated(listener, async {
                    _ = stop.await;
                })
                .await;
            });
        });
        ready.recv().unwrap();
        let bound = Bound::bind(HubConfig {
            runtime_dir: dir.clone(),
            idle_exit: Duration::from_secs(60),
            linger: Duration::from_secs(30),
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
        .unwrap()
        .expect("no other hub in this dir");
        Bench {
            dir,
            key,
            shutdown: bound.shutdown_handle(),
            hub: tokio::spawn(bound.run()),
            stop_device: Some(stop_device),
            device: Some(device),
        }
    }

    fn socket(&self) -> String {
        self.dir
            .join(ww_local_socket::files::HUB_SOCKET)
            .display()
            .to_string()
    }

    /// A program named `name` connected through the hub, to its API and to the fixture.
    async fn program(&self, name: &str) -> Program {
        let meta = ClientMeta::new().program(name).kind(ClientKind::Cli);
        let socket = self.socket();
        let bench = SharedBench::config(|c| {
            c.hub_device_at(socket.clone(), self.key.clone())
                .client_meta(meta.clone())
        })
        .connect()
        .await
        .expect("connects to the fixture through the hub");
        let hub = HubClient::config(|c| c.hub_api_at(socket.clone()).client_meta(meta.clone()))
            .connect()
            .await
            .expect("connects to the hub");
        Program { hub, bench }
    }

    /// `p` claims bus 0 for a bit rate sweep; the claim's id.
    async fn claim_bus0(&self, p: &Program) -> u32 {
        p.hub
            .claims()
            .claim(
                self.key.clone(),
                shared_bench::bus_path(0),
                "bitrate sweep".into(),
                None,
            )
            .call()
            .await
            .expect("claims bus 0")
    }

    async fn stop(mut self) {
        self.shutdown.shutdown();
        assert_eq!(self.hub.await.unwrap(), Exit::Shutdown);
        _ = self.stop_device.take().unwrap().send(());
        self.device.take().unwrap().join().unwrap();
        let _ = std::fs::remove_dir_all(&self.dir);
    }
}

/// While one program holds bus 0, another one's sends there are refused by the hub, naming the holder; its reads of
/// `sent`, its sends on bus 1 and the supply stream go on. After the release, its sends go through.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_claim_keeps_others_off_one_bus() {
    let bench = Bench::start("claim");
    let sweep = bench.program("sweep").await;
    let other = bench.program("other").await;
    let claim = bench.claim_bus0(&sweep).await;

    // --8<-- [start:in_use]
    let refused = other.bench.bus(0).send(FrameId(1)).call().await;
    match refused.as_ref().err().and_then(CallError::common) {
        Some(CommonErrorOwned::InUse { by }) => {
            assert!(
                by.as_text().is_some_and(|by| by.starts_with("sweep")),
                "{by:?}"
            );
        }
        _ => panic!("expected InUse, got {refused:?}"),
    }
    // --8<-- [end:in_use]
    let refused = other
        .bench
        .bus(0)
        .write_bitrate(Bitrate::bounded(125))
        .write()
        .await;
    assert!(refused.is_err(), "a write under the claim is refused");
    assert_eq!(other.bench.bus(0).sent().call().await.unwrap().get(), 0);
    assert_eq!(
        other
            .bench
            .bus(1)
            .send(FrameId(1))
            .call()
            .await
            .unwrap()
            .get(),
        1
    );
    let mut supply = other.bench.supply().call().await.unwrap();
    supply.recv().await.expect("the supply streams");

    // the holder's own calls go through
    assert_eq!(
        sweep
            .bench
            .bus(0)
            .send(FrameId(1))
            .call()
            .await
            .unwrap()
            .get(),
        1
    );
    sweep.hub.claims().release(claim).call().await.unwrap();
    assert_eq!(
        other
            .bench
            .bus(0)
            .send(FrameId(1))
            .call()
            .await
            .unwrap()
            .get(),
        2
    );
    drop((sweep, other, supply));
    bench.stop().await;
}

/// An identifier over 11 bits is the API's own error, from the device.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_bad_frame_id_is_refused_by_the_device() {
    let bench = Bench::start("bad_id");
    let p = bench.program("sender").await;
    let err = p.bench.bus(1).send(FrameId(0x800)).call().await;
    assert!(
        matches!(err, Err(CallError::Device(BusError::BadId))),
        "{err:?}"
    );
    drop(p);
    bench.stop().await;
}
