//! Programs behind a ww hub. The device writes down each call of the trait `Arming` it gets, and waits [PATIENCE] for a
//! ping: no time runs out in a test, so no test asks the clock whether the hub or the time ended an arming.

use crate::live::{Client, PATIENCE, Undescribed, start_described, start_for_hub};
use futures_util::io::{AsyncReadExt, AsyncWriteExt};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::Duration;
use tests_common::TestDevice;
use tokio::sync::{broadcast, mpsc};
use wire_weaver::shrink_wrap::{DeserializeShrinkWrapOwned, UNib32};
use wire_weaver_client::hub::HubClient;
use wire_weaver_client::{
    Armed, ArmingLoss, ClientConfig, ClientMeta, ConnectionEvent, DynClient, DynResource, Error,
    PreparedConnection,
};
use ww_arming::calls::{self, DisarmArgs};
use ww_arming::{ArmState, End, EndRecord, Ended};
use ww_byte_stream::{Preamble, Target};
use ww_client_server::{PathKindOwned, RequestKindOwned, RequestOwned};
use ww_hub::{Bound, CaptureHost, Exit, HubConfig, Shutdown};
use ww_hub_api::{ArmedEntryOwned, ArmedId, TellError, TraitIdOwned};

/// Longer than anything here takes: only a test that hangs meets it.
const HANG: Duration = Duration::from_secs(10);

/// The motor, and the trait in it.
const MOTOR: u32 = 0;
const ARMING: u32 = 0;
/// Its bridge.
const ENABLED: u32 = 1;

pub(crate) struct Bench {
    _device: TestDevice,
    /// The calls of the trait in the motor and the writes to its bridge that reached the device, as they came
    calls: mpsc::UnboundedReceiver<String>,
    dir: PathBuf,
    pub(crate) key: String,
    hub: tokio::task::JoinHandle<Exit>,
    shutdown: Shutdown,
}

/// The name of a call of the trait in the motor, or of a write to its bridge.
fn arming_call(bytes: &[u8]) -> Option<String> {
    let request = RequestOwned::from_ww_bytes_owned(bytes).ok()?;
    let PathKindOwned::Absolute { path } = request.path_kind else {
        return None;
    };
    let path: Vec<u32> = path.iter().map(|n| n.get().0).collect();
    let args = match request.kind {
        RequestKindOwned::Call { args } => args,
        RequestKindOwned::Write { .. } if path == [MOTOR, ENABLED] => return Some("write".into()),
        _ => return None,
    };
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

impl Bench {
    fn start(name: &str) -> Self {
        Self::start_with(name, start_for_hub)
    }

    /// The hub knows the API of the device.
    fn start_described(name: &str) -> Self {
        Self::start_with(name, start_described)
    }

    /// The hub records with `captures`, and `sent` gets the messages that reach the device.
    pub(crate) fn start_recorded(
        name: &str,
        captures: Arc<dyn CaptureHost>,
        sent: Arc<Mutex<Vec<Vec<u8>>>>,
    ) -> Self {
        Self::start_hub(name, start_for_hub, Some(captures), move |bytes| {
            sent.lock().unwrap().push(bytes.to_vec());
        })
    }

    fn start_with(name: &str, start: impl FnOnce(&str) -> TestDevice) -> Self {
        Self::start_hub(name, start, None, |_| {})
    }

    fn start_hub(
        name: &str,
        start: impl FnOnce(&str) -> TestDevice,
        captures: Option<Arc<dyn CaptureHost>>,
        seen: impl Fn(&[u8]) + Send + Sync + 'static,
    ) -> Self {
        let path = format!("arming/hub-{name}");
        let device = start(&path);
        let (tx, calls) = mpsc::unbounded_channel();
        device.filter_requests(move |bytes| {
            seen(bytes);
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
            captures,
            ..hub_config(&dir, "0.0.1")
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

    pub(crate) fn socket(&self) -> String {
        let socket = self.dir.join(ww_local_socket::files::HUB_SOCKET);
        socket.display().to_string()
    }

    pub(crate) async fn call(&mut self) -> String {
        let call = tokio::time::timeout(HANG, self.calls.recv()).await;
        call.expect("a call in time").expect("the device runs")
    }

    /// The next call that is no ping: a program gives as many of these as its answers take.
    async fn call_but_pings(&mut self) -> String {
        loop {
            let call = self.call().await;
            if call != "ping" {
                return call;
            }
        }
    }

    pub(crate) async fn program(&self, name: &str) -> Client {
        connect(self.socket(), self.key.clone(), name).await
    }

    /// One more program behind the hub, which knows the device's API.
    async fn dyn_program(&self, name: &str) -> DynClient {
        let config = ClientConfig::new()
            .hub_device_at(self.socket(), self.key.clone())
            .resolver(tests_common::resolver())
            .client_meta(ClientMeta::new().program(name.to_string()));
        let connected = DynClient::from_config(config).connect().await;
        connected.expect("connect through the hub")
    }

    /// The levels the hub lists as armed.
    async fn armed(&self, hub: &HubClient) -> Vec<ArmedEntryOwned> {
        hub.armed().list(self.key.clone()).call().await.unwrap()
    }

    /// The program pings until one of its pings is on the device.
    pub(crate) async fn ping(&mut self, armed: &Armed) {
        let mut call = std::pin::pin!(self.call());
        let call = loop {
            tokio::select! {
                call = &mut call => break call,
                _ = armed.alive() => tokio::task::yield_now().await,
            }
        };
        assert_eq!(call, "ping", "nothing before it");
    }

    /// Another hub takes the devices and the programs over.
    async fn hand_over(&mut self) {
        let next = Bound::take_over(hub_config(&self.dir, "9.0.0")).await;
        let next = next.unwrap().expect("took over");
        self.shutdown = next.shutdown_handle();
        let old = std::mem::replace(&mut self.hub, tokio::spawn(next.run()));
        assert_eq!(old.await.unwrap(), Exit::Handover);
    }

    pub(crate) async fn stop(self) {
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
pub(crate) async fn hub(socket: String) -> HubClient {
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
    let list = bench.armed(&hub).await;
    let [entry] = &list[..] else {
        panic!("{list:?} instead of one level");
    };
    assert_eq!(
        (entry.who.as_str(), &entry.path[..]),
        ("bench", &[UNib32(MOTOR)][..])
    );
    assert_eq!(entry.time.map(|time| time.get().0), Some(PATIENCE.get()));
    let id = entry.id;
    hub.armed()
        .disarm(bench.key.clone(), id)
        .call()
        .await
        .unwrap();
    assert_eq!(bench.call().await, "arm");
    assert_eq!(bench.call().await, "disarm Stopped", "by a person");
    armed.alive().await.expect_err("it was stopped");
    let list = bench.armed(&hub).await;
    assert!(list.is_empty(), "{list:?}");
    bench.stop().await;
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

/// What the device says of the end of the arming, once the program asked.
async fn end_of(armed: &Armed) -> EndRecord {
    let ended = async {
        loop {
            // without an answer in time it asks again
            if let Err(Error::ArmingLost(lost)) = armed.alive().await
                && let ArmingLoss::Ended(end) = lost.why()
            {
                break *end;
            }
            tokio::task::yield_now().await;
        }
    };
    tokio::time::timeout(HANG, ended).await.expect("an end")
}

/// The program hears what the device wrote down, and may arm the level again.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_stopped_program_hears_why() {
    let mut bench = Bench::start("stopped");
    let program = bench.program("bench").await;
    let armed = program.motor().arm("bench").send().await.unwrap();
    let hub = hub(bench.socket()).await;
    let id = bench.armed(&hub).await[0].id;
    let stop = hub.armed().disarm(bench.key.clone(), id).call().await;
    assert_eq!(bench.call().await, "arm");
    assert_eq!(bench.call_but_pings().await, "disarm Stopped");
    stop.unwrap();
    let heard = end_of(&armed).await;
    let state = program.motor().arming().read_state().read().await.unwrap();
    let ArmState::Ended { by, end, .. } = state else {
        panic!("{state:?} instead of an end");
    };
    assert_eq!((by.as_str(), end.why), ("bench", heard.why));
    assert_eq!(heard.why, Ended::Stopped);
    drop(armed);
    // no program gets the level before its safe values are written
    let is_safe = async {
        let done = |state| matches!(state, ArmState::Ended { end, .. } if end.done);
        while !done(program.motor().arming().read_state().read().await.unwrap()) {
            tokio::task::yield_now().await;
        }
    };
    tokio::time::timeout(HANG, is_safe).await.expect("safe");
    let again = program.motor().arm("bench").send().await.unwrap();
    assert_eq!(
        bench.call_but_pings().await,
        "arm",
        "nothing of the old one"
    );
    assert_eq!(bench.armed(&hub).await.len(), 1);
    drop(again);
    bench.stop().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn an_unknown_level_is_not_disarmed() {
    let mut bench = Bench::start("unknown");
    let program = bench.program("bench").await;
    let armed = program.motor().arm("p").without_claim().send().await;
    let armed = armed.unwrap();
    let hub = hub(bench.socket()).await;
    let entry = bench.armed(&hub).await.remove(0);
    assert_eq!(
        (entry.who.as_str(), entry.client.program.as_str()),
        ("p", "bench")
    );
    let other = ArmedId(entry.id.0 + 1);
    for (key, id) in [
        (bench.key.clone(), other),
        ("inproc:arming/none".into(), entry.id),
    ] {
        let stopped = hub.armed().disarm(key, id).call().await;
        let e = format!("{:?}", stopped.expect_err("no such level"));
        assert!(e.contains("UnknownId"), "{e}");
    }
    armed.disarm(End::Closed).send().await.unwrap();
    assert_eq!(bench.call().await, "arm");
    assert_eq!(bench.call().await, "disarm Closed", "no other end");
    bench.stop().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_viewer_that_leaves_disarms_nothing() {
    let mut bench = Bench::start("viewer");
    let program = bench.program("bench").await;
    let viewer = bench.program("viewer").await;
    let armed = program.motor().arm("bench").without_claim().send().await;
    let armed = armed.unwrap();
    viewer.cmd.disconnect().asynch().await.unwrap();
    // the hub heard of it: only the program is left
    let hub = hub(bench.socket()).await;
    let gone = async {
        while hub.registry().clients().call().await.unwrap().len() > 2 {
            tokio::task::yield_now().await;
        }
    };
    tokio::time::timeout(HANG, gone).await.expect("it left");
    // answered by the device's task, which took the leave first
    assert_eq!(bench.armed(&hub).await.len(), 1);
    armed.disarm(End::Closed).send().await.unwrap();
    assert_eq!(bench.call().await, "arm");
    assert_eq!(bench.call().await, "disarm Closed", "no other end");
    bench.stop().await;
}

/// The next hub knows nothing of the level until the program told it again: a claim that comes first keeps its pings
/// out no longer than that.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_handover_disarms_nothing() {
    let mut bench = Bench::start("handover");
    let program = bench.program("bench").await;
    let mut events = program.cmd.connection_events();
    let armed = program.motor().arm("bench").without_claim().send().await;
    let armed = armed.unwrap();
    assert_eq!(bench.call().await, "arm");

    bench.hand_over().await;
    reconnected(&mut events).await;
    let hub = hub(bench.socket()).await;
    let claims = hub.claims();
    let claim = claims.claim(bench.key.clone(), vec![], "calibration".into(), None);
    // refused when the program was faster
    _ = claim.call().await;
    bench.ping(&armed).await;
    bench.stop().await;
}

/// The next hub never saw the arm: the program tells it of the level, and a ping whose it is.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn the_next_hub_disarms_for_a_killed_program() {
    let mut bench = Bench::start("later");
    let runtime = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(1)
        .enable_all()
        .build()
        .unwrap();
    let (socket, key) = (bench.socket(), bench.key.clone());
    let program = runtime.spawn(async move {
        let program = connect(socket, key, "killed").await;
        let armed = program.motor().arm("killed").without_claim().send().await;
        (program, armed.expect("arm it"))
    });
    // never dropped, for a dropped one ends by itself: a killed program says nothing
    let (program, armed): &'static (Client, Armed) = Box::leak(Box::new(program.await.unwrap()));
    assert_eq!(bench.call().await, "arm");
    let mut events = program.cmd.connection_events();
    bench.hand_over().await;
    reconnected(&mut events).await;
    let hub = hub(bench.socket()).await;
    runtime.spawn(async move {
        loop {
            _ = armed.alive().await;
            tokio::task::yield_now().await;
        }
    });
    let is_listed = async {
        while bench.armed(&hub).await.is_empty() {
            tokio::task::yield_now().await;
        }
    };
    let listed = tokio::time::timeout(HANG, is_listed).await;
    listed.expect("the next hub has the level");
    runtime.shutdown_background();
    assert_eq!(bench.call_but_pings().await, "disarm Lost", "from the hub");
    bench.stop().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_claim_never_goes_over_an_armed_level() {
    let mut bench = Bench::start("over");
    let program = bench.program("bench").await;
    let armed = program.motor().arm("bench").without_claim().send().await;
    let armed = armed.unwrap();
    let hub = hub(bench.socket()).await;
    let claims = hub.claims();
    let key = bench.key.clone();
    let claim = || claims.claim(key.clone(), vec![], "calibration".into(), None);
    let lend = claims.lend(key.clone(), "update".into(), None);
    for refused in [claim().call().await, lend.call().await] {
        let e = format!("{:?}", refused.expect_err("the program has a level armed"));
        assert!(e.contains("InUse"), "{e}");
        assert!(e.contains("bench"), "it names the program: {e}");
    }
    armed.disarm(End::Closed).send().await.unwrap();
    assert_eq!(bench.call().await, "arm");
    assert_eq!(bench.call().await, "disarm Closed", "no other end");
    claim().call().await.expect("nobody has it armed any more");
    bench.stop().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_claim_stops_the_arm_of_another_program() {
    let mut bench = Bench::start("claim");
    let program = bench.program("bench").await;
    let hub = hub(bench.socket()).await;
    let claims = hub.claims();
    let claim = claims.claim(bench.key.clone(), vec![], "calibration".into(), None);
    let claim = claim.call().await.unwrap();
    for arm in [
        program.motor().arm("bench"),
        program.motor().arm("bench").without_claim(),
    ] {
        let e = format!("{:?}", arm.send().await.expect_err("claimed"));
        assert!(e.contains("InUse"), "{e}");
    }
    // who has the level is only a question
    program.motor().arming().read_state().read().await.unwrap();

    hub.claims().release(claim).call().await.unwrap();
    let armed = program.motor().arm("bench").send().await.unwrap();
    armed.disarm(End::Closed).send().await.unwrap();
    assert_eq!(bench.call().await, "arm", "the last one");
    assert_eq!(bench.call().await, "disarm Closed");
    bench.stop().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn ww_hub_disarms_only_after_a_yes() {
    use wire_weaver_cli::cmd::hub_armed::{armed, disarm};
    let mut bench = Bench::start("ww-disarm");
    let program = bench.program("bench").await;
    let hub = hub(bench.socket()).await;
    let key = bench.key.clone();
    let config = || ClientConfig::new().resolver(tests_common::resolver());
    let kept = program.motor().arm("program").without_claim().send().await;
    let kept = kept.unwrap();

    let levels = armed(&hub, &config, Some(&key)).await.unwrap();
    let [level] = &levels[..] else {
        panic!("{levels:?} instead of one level");
    };
    assert_eq!(
        (level.level.as_str(), level.program()),
        ("motor", "program".into())
    );
    let id = level.entry.id.0;

    let refused = disarm(&hub, &config, &key, id, &mut |_| Ok(false)).await;
    let e = refused.expect_err("not confirmed").to_string();
    assert!(e.contains("not confirmed"), "{e}");
    disarm(&hub, &config, &key, id, &mut |_| Ok(true))
        .await
        .unwrap();
    assert_eq!(bench.call().await, "arm");
    assert_eq!(bench.call().await, "disarm Stopped", "only after the yes");
    end_of(&kept).await;
    bench.stop().await;
}

/// What `ww hub replace` refuses over, naming who has the level.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn ww_names_who_a_replaced_hub_would_disturb() {
    use wire_weaver_cli::cmd::hub_armed::in_charge;
    let mut bench = Bench::start("ww-replace");
    let program = bench.program("bench").await;
    let hub = hub(bench.socket()).await;
    let config = || ClientConfig::new().resolver(tests_common::resolver());
    assert!(in_charge(&hub, &config).await.unwrap().is_empty());
    let armed = program.motor().arm("program").without_claim().send().await;
    let armed = armed.unwrap();
    let found = in_charge(&hub, &config).await.unwrap();
    let [line] = &found[..] else {
        panic!("{found:?} instead of one level");
    };
    assert!(
        line.contains("motor") && line.contains("program") && line.contains(&bench.key),
        "{line}"
    );
    armed.disarm(End::Closed).send().await.unwrap();
    assert_eq!(bench.call().await, "arm");
    assert_eq!(bench.call().await, "disarm Closed");
    bench.stop().await;
}

/// What `ww arm DEVICE motor -- CMD` is for: CMD writes the level it is protected on, which has `#[claim]`.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn the_program_under_ww_arm_writes_a_claimed_level() {
    let mut bench = Bench::start("ww-claim");
    let ww = bench.dyn_program("ww").await;
    let program = bench.program("program").await;
    let bundle = ww.device_introspect().expect("introspection");
    let walked = DynResource::root(bundle.api_bundle.clone())
        .walk_mounted(ww.cmd(), "motor")
        .await
        .expect("motor");
    let armed = wire_weaver_cli::cmd::arm::take(&walked.resource, ww.cmd(), "program", None);
    let armed = armed.await.expect("arm it");
    let written = program.motor().write_enabled(true).write().await;
    written.expect("no claim is in the way");
    armed
        .disarm(ww_arming::End::Closed)
        .send()
        .await
        .expect("disarmed");
    assert_eq!(bench.call().await, "arm");
    assert_eq!(bench.call_but_pings().await, "write");
    assert_eq!(bench.call_but_pings().await, "disarm Closed");
    bench.stop().await;
}

/// A hub from before `Hub::armed` in front of `bench`'s: it passes tunnels on, and its own API has no such item.
/// Returns its socket, and the paths it was called at.
fn older_hub(bench: &Bench) -> (String, TestDevice, mpsc::UnboundedReceiver<Vec<u32>>) {
    let api = bench.dir.join("older-api.sock");
    // another server with the name of the hub's API: no call of a newer hub is there
    let server = tests_common::start_device_async_ipc(
        &api,
        Undescribed(crate::live::machine()),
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
    let list = bench.armed(&hub).await;
    assert!(list.is_empty(), "nobody told it: {list:?}");
    armed.disarm(ww_arming::End::Closed).send().await.unwrap();
    assert_eq!(bench.call().await, "disarm Closed");
    bench.stop().await;
}

/// A hub that wasn't told of the level yet, as the next one right after a handover, refuses the pings for another
/// program's claim. The device never got them and the level is armed: no error for the program.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_ping_that_a_claim_keeps_out_is_no_loss() {
    let mut bench = Bench::start("kept-out");
    let (socket, _server, _asked) = older_hub(&bench);
    let program = connect(socket, bench.key.clone(), "bench").await;
    let armed = program.motor().arm("bench").without_claim().send().await;
    let armed = armed.unwrap();
    assert_eq!(bench.call().await, "arm");
    let hub = hub(bench.socket()).await;
    let claims = hub.claims();
    let claim = claims.claim(bench.key.clone(), vec![], "calibration".into(), None);
    let claim = claim.call().await.expect("the hub knows of no arming");

    armed.alive().await.expect("the level is armed");
    armed.check().expect("the level is armed");
    // another call does say who is in the way
    let refused = program.motor().write_enabled(true).write().await;
    let refused = format!("{:?}", refused.expect_err("claimed"));
    assert!(refused.contains("InUse"), "{refused}");

    claims.release(claim).call().await.unwrap();
    armed.alive().await.unwrap();
    assert_eq!(bench.call().await, "ping", "the first one that got through");
    armed.disarm(End::Closed).send().await.unwrap();
    assert_eq!(bench.call().await, "disarm Closed");
    bench.stop().await;
}

mod blocking_tests;
