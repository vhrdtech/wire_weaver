//! Holds of programs behind a ww hub. The device writes down each hold request it gets, so no test asks the clock
//! whether the hub or the hold time ended a hold.

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use tests_common::TestDevice;
use tokio::sync::{broadcast, mpsc};
use wire_weaver::shrink_wrap::{DeserializeShrinkWrapOwned, SerializeShrinkWrapOwned, UNib32};
use wire_weaver_cli::cmd::hold::take;
use wire_weaver_client::hub::HubClient;
use wire_weaver_client::{
    ClientConfig, ClientMeta, Commander, ConnectionEvent, DynClient, DynResource, Error,
    PreparedConnection, PreparedHold, WwClient,
};
use ww_client_server::hold::{HoldEnd, HoldEvent, HoldOpOwned, HoldStateOwned};
use ww_client_server::{PathKind, RequestOwned, resource_path};
use ww_hub::{Bound, Exit, HubConfig, Shutdown};
use ww_hub_api::HoldId;

use crate::server::{Server, api_impl};

/// Longer than anything here takes: only a test that hangs meets it.
const HANG: Duration = Duration::from_secs(10);

/// A program that talks to the device through the hub.
struct Program {
    cmd: Commander,
}

impl WwClient for Program {
    fn default_config() -> ClientConfig {
        ClientConfig::new()
    }

    fn try_from_cmd(cmd: Commander) -> Result<Self, Error> {
        Ok(Self { cmd })
    }
}

impl Program {
    async fn connect(socket: String, key: String, name: &str) -> Self {
        let config = ClientConfig::new()
            .hub_device_at(socket, key)
            .resolver(tests_common::resolver())
            .client_meta(ClientMeta::new().program(name.to_string()));
        PreparedConnection::<Program>::new(config)
            .connect()
            .await
            .expect("connect through the hub")
    }

    fn motor(&self) -> PreparedHold {
        let path = resource_path([0]);
        self.cmd.prepare_hold(PathKind::absolute(&path), "program")
    }
}

/// The hold requests that reached the device, as they came.
struct Seen {
    requests: mpsc::UnboundedReceiver<String>,
    /// The device gets no hold request any more, they are only written down
    deaf: Arc<AtomicBool>,
}

impl Seen {
    async fn next(&mut self) -> String {
        tokio::time::timeout(HANG, self.requests.recv())
            .await
            .expect("a hold request in time")
            .expect("the device runs")
    }
}

fn start_device(path: &str) -> (TestDevice, Seen) {
    let device = tests_common::start_device_async(
        path,
        Server::with_holds(),
        lifecycle_api::BENCH_FULL_GID,
        lifecycle_api::BENCH_WIRE_VERSION,
        tests_common::api!(api_impl),
    );
    let (tx, requests) = mpsc::unbounded_channel();
    let deaf = Arc::new(AtomicBool::new(false));
    let seen = Seen {
        requests,
        deaf: deaf.clone(),
    };
    device.filter_requests(move |bytes| {
        if let Ok(request) = RequestOwned::from_ww_bytes_owned(bytes)
            && let Some(op) = request.kind.hold()
        {
            let name = match op {
                HoldOpOwned::Take { .. } => "take".to_string(),
                HoldOpOwned::Feed { .. } => "feed".to_string(),
                HoldOpOwned::End { how, .. } => format!("end {how:?}"),
                _ => return false,
            };
            // a test that is over doesn't look any more
            _ = tx.send(name);
            return deaf.load(Ordering::Relaxed);
        }
        false
    });
    (device, seen)
}

fn hub_config(dir: &Path, version: &str) -> HubConfig {
    HubConfig {
        runtime_dir: dir.to_path_buf(),
        idle_exit: Duration::from_secs(60),
        linger: Duration::from_secs(30),
        version: version.into(),
        sync: false,
        sync_linger: None,
        sync_options: Default::default(),
        adopt_attach: Duration::from_secs(5),
        state_dir: None,
        resolver: tests_common::resolver(),
        captures: None,
        saves_exit_wait: ww_hub::SAVES_EXIT_WAIT,
    }
}

struct Bench {
    _device: TestDevice,
    seen: Seen,
    dir: PathBuf,
    key: String,
    hub: tokio::task::JoinHandle<Exit>,
    shutdown: Shutdown,
}

impl Bench {
    fn start(name: &str) -> Self {
        let path = format!("lifecycle/hub-{name}");
        let (device, seen) = start_device(&path);
        let dir = format!("ww-lifecycle-{}-{name}", std::process::id());
        let dir = std::env::temp_dir().join(dir);
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let bound = Bound::bind(hub_config(&dir, "0.0.1")).unwrap();
        let bound = bound.expect("no other hub in this dir");
        Bench {
            _device: device,
            seen,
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

    async fn program(&self, name: &str) -> Program {
        Program::connect(self.socket(), self.key.clone(), name).await
    }

    /// The hub's own API.
    async fn hub(&self) -> HubClient {
        let socket = self.socket();
        HubClient::config(|c| c.hub_api_at(socket.clone()))
            .connect()
            .await
            .expect("connect to the hub API")
    }

    /// Another hub takes the devices and the programs over.
    async fn hand_over(&mut self) {
        let next = Bound::take_over(hub_config(&self.dir, "9.0.0")).await;
        let next = next.unwrap().expect("took over");
        let shutdown = std::mem::replace(&mut self.shutdown, next.shutdown_handle());
        drop(shutdown);
        let old = std::mem::replace(&mut self.hub, tokio::spawn(next.run()));
        assert_eq!(old.await.unwrap(), Exit::Handover);
    }

    async fn stop(self) {
        self.shutdown.shutdown();
        self.hub.await.unwrap();
        let _ = std::fs::remove_dir_all(&self.dir);
    }
}

async fn reconnected(events: &mut broadcast::Receiver<ConnectionEvent>) {
    let back = async {
        while !matches!(
            events.recv().await.expect("events open"),
            ConnectionEvent::Reconnected { .. }
        ) {}
    };
    tokio::time::timeout(HANG, back).await.expect("reconnected");
}

/// A program on a runtime of its own takes the hold and dies: its socket closes, and it says nothing before.
fn take_and_die(socket: String, key: String) {
    let program = std::thread::spawn(move || {
        let runtime = tokio::runtime::Builder::new_multi_thread()
            .worker_threads(1)
            .enable_all()
            .build()
            .unwrap();
        let program = runtime.block_on(async {
            let program = Program::connect(socket, key, "killed").await;
            let hold = program.motor().take().await.expect("take the hold");
            (program, hold)
        });
        runtime.shutdown_background();
        // a dropped hold ends by itself: a killed program says nothing
        std::mem::forget(program);
    });
    program.join().expect("the program took the hold");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_killed_program_loses_its_hold_while_a_viewer_stays() {
    let mut bench = Bench::start("killed");
    let viewer = bench.program("viewer").await;
    let (socket, key) = (bench.socket(), bench.key.clone());
    tokio::task::spawn_blocking(move || take_and_die(socket, key))
        .await
        .unwrap();
    assert_eq!(bench.seen.next().await, "take");
    assert_eq!(bench.seen.next().await, "end Lost", "from the hub");
    let level = viewer.motor().describe().send().await.unwrap();
    let last = level.last.expect("the hold ended");
    assert_eq!(
        (last.event, last.who.as_str()),
        (HoldEvent::Lost, "program")
    );
    bench.stop().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_viewer_that_leaves_ends_no_hold() {
    let mut bench = Bench::start("viewer");
    let program = bench.program("program").await;
    let viewer = bench.program("viewer").await;
    let hold = program.motor().take().await.unwrap();
    viewer.cmd.disconnect().asynch().await.unwrap();
    // the hub heard of it: only the program is left
    let hub = bench.hub().await;
    let gone = async {
        while hub.registry().clients().call().await.unwrap().len() > 2 {
            tokio::task::yield_now().await;
        }
    };
    tokio::time::timeout(HANG, gone).await.expect("it left");
    // answered by the device's task, which took the leave first
    let holds = hub.holds().list(bench.key.clone()).call().await.unwrap();
    assert_eq!(holds.len(), 1, "{holds:?}");
    // the answer may say that the time ran out on a slow PC: what counts is that the hub sent no end
    hold.end(HoldEnd::Closed).send().await.unwrap();
    assert_eq!(bench.seen.next().await, "take");
    assert_eq!(bench.seen.next().await, "end Closed", "no other end");
    bench.stop().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_handover_ends_no_hold() {
    let mut bench = Bench::start("handover");
    let program = bench.program("program").await;
    let mut events = program.cmd.connection_events();
    let hold = program.motor().take().await.unwrap();

    bench.hand_over().await;
    reconnected(&mut events).await;
    // the next hub knows of no hold yet: a claim that comes first doesn't keep the holder out
    let hub = bench.hub().await;
    let claim = hub
        .claims()
        .claim(bench.key.clone(), vec![], "calibration".into(), None);
    claim.call().await.unwrap();
    // the same hold through the next hub
    hold.feed().send().await.unwrap();
    assert_eq!(bench.seen.next().await, "take");
    assert_eq!(bench.seen.next().await, "feed", "no end before it");
    bench.stop().await;
}

/// The next hub never saw the take: the sign of life tells it whose hold it is.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_program_killed_after_a_handover_loses_its_hold() {
    let mut bench = Bench::start("later");
    let runtime = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(1)
        .enable_all()
        .build()
        .unwrap();
    let (socket, key) = (bench.socket(), bench.key.clone());
    let program = runtime.spawn(async move {
        let program = Program::connect(socket, key, "killed").await;
        let hold = program.motor().take().await.expect("take the hold");
        (program, hold)
    });
    let (program, hold) = program.await.unwrap();
    assert_eq!(bench.seen.next().await, "take");
    let mut events = program.cmd.connection_events();
    // from here on the device answers no hold request: the hold time may be over, and no test asks the clock
    bench.seen.deaf.store(true, Ordering::Relaxed);
    bench.hand_over().await;
    reconnected(&mut events).await;
    let feed = hold.feed();
    runtime.spawn(async move { feed.send().await });
    assert_eq!(bench.seen.next().await, "feed", "through the next hub");
    // a dropped hold ends by itself: a killed program says nothing
    std::mem::forget((program, hold));
    runtime.shutdown_background();
    assert_eq!(bench.seen.next().await, "end Lost", "from the hub");
    bench.stop().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_person_ends_a_holder() {
    let mut bench = Bench::start("person");
    let program = bench.program("holder").await;
    let hub = bench.hub().await;
    let key = bench.key.clone();
    let hold = program.motor().take().await.unwrap();

    let holds = hub.holds().list(key.clone()).call().await.unwrap();
    assert_eq!(holds.len(), 1, "{holds:?}");
    assert_eq!(holds[0].path, Some(vec![UNib32(0)]));
    assert_eq!(holds[0].who, "program");
    assert_eq!(holds[0].client.program, "holder");

    let id = holds[0].id;
    hub.holds().end(key.clone(), id).call().await.unwrap();
    assert_eq!(bench.seen.next().await, "take");
    assert_eq!(bench.seen.next().await, "end Lost");
    let state = hold.feed().send().await.unwrap();
    let HoldStateOwned::Ended { record } = state else {
        panic!("{state:?} instead of an ended hold");
    };
    assert_eq!(record.event, HoldEvent::Lost);
    let holds = hub.holds().list(key.clone()).call().await.unwrap();
    assert!(holds.is_empty(), "{holds:?}");
    for (key, id) in [(key, id), ("inproc:lifecycle/none".into(), HoldId(1))] {
        let ended = hub.holds().end(key, id).call().await;
        let e = format!("{:?}", ended.expect_err("no such hold"));
        assert!(e.contains("UnknownHold"), "{e}");
    }
    bench.stop().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn ww_hub_ends_a_hold_only_after_a_yes() {
    use wire_weaver_cli::cmd::hub_holds::{end_hold, holds};
    let mut bench = Bench::start("ww-end");
    let program = bench.program("program").await;
    let hub = bench.hub().await;
    let key = bench.key.clone();
    let config = || ClientConfig::new().resolver(tests_common::resolver());
    let hold = program.motor().take().await.unwrap();

    let held = holds(&hub, &config, Some(&key)).await.unwrap();
    assert_eq!(held.len(), 1, "{held:?}");
    assert_eq!(
        (held[0].level.as_str(), held[0].holder()),
        ("motor", "program".into())
    );
    let id = held[0].entry.id.0;

    let refused = end_hold(&hub, &config, &key, id, &mut |_| Ok(false)).await;
    let e = refused.expect_err("not confirmed").to_string();
    assert!(e.contains("not confirmed"), "{e}");
    end_hold(&hub, &config, &key, id, &mut |_| Ok(true))
        .await
        .unwrap();
    assert_eq!(bench.seen.next().await, "take");
    assert_eq!(bench.seen.next().await, "end Lost", "only after the yes");
    let state = hold.feed().send().await.unwrap();
    assert!(!matches!(state, HoldStateOwned::Held), "{state:?}");
    bench.stop().await;
}

/// The client of one more program behind the hub, which knows the device's API.
async fn dyn_program(bench: &Bench, name: &str) -> DynClient {
    let config = ClientConfig::new()
        .hub_device_at(bench.socket(), bench.key.clone())
        .resolver(tests_common::resolver())
        .client_meta(ClientMeta::new().program(name.to_string()));
    DynClient::from_config(config)
        .connect()
        .await
        .expect("connect through the hub")
}

/// What `ww hold DEVICE supply[0] -- CMD` is for: CMD writes the level it is protected on, which has `#[claim]`.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn the_program_under_ww_hold_writes_a_claimed_level() {
    let bench = Bench::start("ww-claim");
    let ww = dyn_program(&bench, "ww").await;
    let program = dyn_program(&bench, "program").await;
    let bundle = ww.device_introspect().expect("introspection");
    let walked = DynResource::root(bundle.api_bundle.clone())
        .walk_mounted(ww.cmd(), "supply[0]")
        .await
        .expect("supply[0]");
    let hold = take(&walked.resource, ww.cmd(), "program", None)
        .await
        .expect("take");

    let value = lifecycle_api::Voltage::bounded(3300)
        .to_ww_bytes_owned()
        .expect("serializes");
    // supply, its element, voltage
    let path = resource_path([1, 0, 0]);
    program
        .cmd()
        .prepare_write::<Error>(PathKind::absolute(&path), Ok(value), "voltage")
        .write()
        .await
        .expect("no claim is in the way");
    hold.end(HoldEnd::Closed).send().await.unwrap();
    bench.stop().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_claim_never_goes_over_a_hold() {
    let mut bench = Bench::start("over");
    let program = bench.program("holder").await;
    let hub = bench.hub().await;
    let key = bench.key.clone();
    let hold = program.motor().take().await.unwrap();
    let claims = hub.claims();
    let claim = || claims.claim(key.clone(), vec![], "calibration".into(), None);
    let lend = claims.lend(key.clone(), "update".into(), None);
    for refused in [claim().call().await, lend.call().await] {
        let e = format!("{:?}", refused.expect_err("the program has a hold"));
        assert!(e.contains("InUse") && e.contains("holder"), "{e}");
    }
    hold.feed().send().await.unwrap();
    hold.end(HoldEnd::Closed).send().await.unwrap();
    assert_eq!(bench.seen.next().await, "take");
    assert_eq!(bench.seen.next().await, "feed", "the hold goes on");
    assert_eq!(bench.seen.next().await, "end Closed");
    claim().call().await.expect("nobody holds it any more");
    bench.stop().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_claim_refuses_the_hold_of_another_program() {
    let mut bench = Bench::start("claim");
    let program = bench.program("program").await;
    let hub = bench.hub().await;
    let key = bench.key.clone();
    let claim = hub.claims().claim(key, vec![], "calibration".into(), None);
    let claim = claim.call().await.unwrap();
    let Err(e) = program.motor().take().await else {
        panic!("not refused");
    };
    let e = format!("{e:?}");
    assert!(e.contains("InUse"), "{e}");
    // what the level does is only a question
    program.motor().describe().send().await.unwrap();

    hub.claims().release(claim).call().await.unwrap();
    let hold = program.motor().take().await.unwrap();
    hold.end(HoldEnd::Closed).send().await.unwrap();
    assert_eq!(bench.seen.next().await, "take", "the second one");
    assert_eq!(bench.seen.next().await, "end Closed");
    bench.stop().await;
}
