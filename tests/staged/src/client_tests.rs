//! A generated and a dynamic client against the async server behind a link: commits, and requests at a shared time.
//!
//! Both ends run on tokio's paused clock, so a wait is exact and takes no time.

use crate::servers::{Applied, hosted};
use staged_api::{Duty, LimitError};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;
use tests_common::{Fate, TestDevice};
use tokio::time::Instant;
use wire_weaver::prelude::*;
use wire_weaver::ww_self::ValueOwned;
use wire_weaver_client::multi::MultiWrite;
use wire_weaver_client::{ClientConfig, DynClient, DynResource, Error};
use ww_client_server::timed::SharedTime;
use ww_client_server::{ErrorKindOwned, err_seq};
use ww_si::Fixed;
use ww_si::origins::UnixMicros;

use std_client::StdClient;

mod std_client {
    use wire_weaver_client::{ClientConfig, Commander, Error, WwClient};

    pub struct StdClient {
        pub cmd: Commander,
    }

    impl WwClient for StdClient {
        fn default_config() -> ClientConfig {
            ClientConfig::default()
        }

        fn try_from_cmd(cmd: Commander) -> Result<Self, Error> {
            Ok(Self { cmd })
        }
    }

    pub mod api_client {
        wire_weaver::ww_codegen!(
            staged_api :: Staged for super::StdClient,
            client = "std_client",
        );
    }
}

/// Shared time when a test starts, some moment in 2026.
const T0: u64 = 1_790_000_000_000_000;

/// Longer than the client's default timeout of a request.
const LATER: Duration = Duration::from_secs(5);

/// How far the device is from its shared clock, as a test sets it.
#[derive(Clone, Copy)]
enum Sync {
    Locked,
    Holdover,
    Free,
}

struct Bench {
    device: TestDevice,
    applied: Applied,
    started: Instant,
    sync: Arc<Mutex<Sync>>,
}

impl Bench {
    fn start(path: &str, clock: bool) -> Self {
        let (applied, started) = (Applied::default(), Instant::now());
        let sync = Arc::new(Mutex::new(Sync::Locked));
        let mut server = hosted::Server::new(applied.clone());
        if clock {
            let sync = sync.clone();
            server.clock = Some(Arc::new(move || {
                let now = UnixMicros::from_raw(T0 + started.elapsed().as_micros() as u64);
                match *sync.lock().unwrap_or_else(PoisonError::into_inner) {
                    Sync::Locked => SharedTime::Locked(now),
                    Sync::Holdover => SharedTime::Holdover(now),
                    Sync::Free => SharedTime::Free,
                }
            }));
        }
        let device = tests_common::start_device_async_udp(
            path,
            server,
            staged_api::STAGED_FULL_GID,
            staged_api::STAGED_WIRE_VERSION,
            tests_common::api!(hosted::api_impl),
            Box::new(|_| Fate::Deliver),
        );
        Bench {
            device,
            applied,
            started,
            sync,
        }
    }

    fn config(&self) -> ClientConfig {
        ClientConfig::new()
            .in_process_path(self.device.path())
            .resolver(tests_common::resolver())
    }

    async fn connect(&self) -> StdClient {
        StdClient::config(|_| self.config())
            .connect()
            .await
            .expect("connect")
    }

    fn set(&self, sync: Sync) {
        *self.sync.lock().unwrap_or_else(PoisonError::into_inner) = sync;
    }

    /// The shared time this long from now.
    fn after(&self, wait: Duration) -> UnixMicros<u64> {
        UnixMicros::from_raw(T0 + (self.started.elapsed() + wait).as_micros() as u64)
    }
}

/// Runs a test on a `LocalSet`, where the device's task is.
async fn local(test: impl Future<Output = ()>) {
    tokio::task::LocalSet::new().run_until(test).await;
}

/// `waited` is `expected`, up to the link's and the timers' own milliseconds.
fn assert_waited(since: Instant, expected: Duration) {
    let waited = since.elapsed();
    let late = waited.checked_sub(expected);
    assert!(
        late.is_some_and(|late| late < Duration::from_millis(50)),
        "{waited:?} instead of {expected:?}"
    );
}

fn refused_with(result: &Result<(), Error>, kind: &ErrorKindOwned, err_seq: u32) {
    let Err(Error::RemoteError(e)) = result else {
        panic!("{result:?} instead of {kind:?}");
    };
    assert_eq!(
        (format!("{:?}", e.kind), e.err_seq.0),
        (format!("{kind:?}"), err_seq)
    );
}

fn duty(percent: u8) -> Duty {
    Duty::try_new(percent).unwrap()
}

#[tokio::test(start_paused = true)]
async fn commits_the_api_or_one_level() {
    local(async {
        let bench = Bench::start("staged/commits", false);
        let client = bench.connect().await;
        // --8<-- [start:commit]
        client.leg(1).write_duty(duty(40)).write().await.unwrap();
        client.leg(0).write_duty(duty(30)).write().await.unwrap();
        client
            .write_voltage(Fixed::new(1200))
            .write()
            .await
            .unwrap();
        assert!(bench.applied.take().is_empty(), "applied before the commit");

        client.leg(1).commit_staged().commit().await.unwrap();
        assert_eq!(bench.applied.take(), ["leg[1].duty 40"]);
        client.commit_staged().commit().await.unwrap();
        assert_eq!(bench.applied.take(), ["voltage 1200", "leg[0].duty 30"]);
        // --8<-- [end:commit]
    })
    .await;
}

#[tokio::test(start_paused = true)]
async fn commit_answers_with_the_property_s_error() {
    local(async {
        let bench = Bench::start("staged/error", false);
        let client = bench.connect().await;
        client
            .write_voltage(Fixed::new(1200))
            .write()
            .await
            .unwrap();
        let staged = client.write_limit(Fixed::new(1000)).write().await;
        assert!(staged.is_ok(), "{staged:?}");
        let Err(Error::RemoteError(e)) = client.commit_staged().commit().await else {
            panic!("the limit is below the voltage");
        };
        let ErrorKindOwned::UserBytes(detail) = &e.kind else {
            panic!("{:?} instead of the limit's own error", e.kind);
        };
        assert_eq!(
            LimitError::from_ww_bytes(detail).unwrap(),
            LimitError::BelowVoltage
        );
        assert_eq!(bench.applied.take(), ["voltage 1200"]);
    })
    .await;
}

#[tokio::test(start_paused = true)]
async fn runs_at_its_time() {
    local(async {
        let bench = Bench::start("staged/at", true);
        let client = bench.connect().await;
        client
            .write_voltage(Fixed::new(1200))
            .write()
            .await
            .unwrap();
        // --8<-- [start:at]
        let (sent, t) = (Instant::now(), bench.after(LATER));
        let mut commit = client.commit_staged().at(t).send().await.unwrap();
        assert!(commit.queued().await);
        assert_waited(sent, Duration::ZERO);
        // known once, it stays
        assert!(commit.queued().await);
        // others are served while it waits
        assert_eq!(client.read_voltage().read().await.unwrap(), Fixed::new(0));
        assert!(bench.applied.take().is_empty(), "applied before its time");

        // longer than the request's timeout, which runs from its time
        commit.done().await.unwrap();
        assert_waited(sent, LATER);
        assert_eq!(bench.applied.take(), ["voltage 1200"]);
        // --8<-- [end:at]

        // a read samples at its time
        let sent = Instant::now();
        let read = client.read_voltage().at(bench.after(LATER)).read().await;
        assert_eq!(read.unwrap(), Fixed::new(1200));
        assert_waited(sent, LATER);
    })
    .await;
}

#[tokio::test(start_paused = true)]
async fn late_and_unanswered_ones_run() {
    local(async {
        let bench = Bench::start("staged/late", true);
        let client = bench.connect().await;
        client.write_voltage(Fixed::new(1)).write().await.unwrap();
        let late = UnixMicros::from_raw(T0 - 1);
        let mut commit = client.commit_staged().at(late).send().await.unwrap();
        assert!(!commit.queued().await, "its time passed already");
        commit.done().await.unwrap();
        assert_eq!(bench.applied.take(), ["voltage 1"]);

        client.write_voltage(Fixed::new(2)).write().await.unwrap();
        let commit = client.commit_staged().at(bench.after(LATER));
        commit.commit_forget().await.unwrap();
        tokio::time::sleep(LATER / 2).await;
        assert!(bench.applied.take().is_empty(), "applied before its time");
        tokio::time::sleep(LATER).await;
        assert_eq!(bench.applied.take(), ["voltage 2"]);
    })
    .await;
}

#[tokio::test(start_paused = true)]
async fn refused_without_a_locked_clock() {
    local(async {
        let bench = Bench::start("staged/clock", true);
        let client = bench.connect().await;
        client.write_voltage(Fixed::new(1)).write().await.unwrap();
        let commit = || client.commit_staged().at(bench.after(LATER));
        let waiting = commit().send().await.unwrap();
        for sync in [Sync::Holdover, Sync::Free] {
            bench.set(sync);
            let mut refused = commit().send().await.unwrap();
            assert!(!refused.queued().await);
            refused_with(
                &refused.done().await,
                &ErrorKindOwned::ClockNotLocked,
                err_seq::AT_CLOCK,
            );
        }
        // the one that waited has no time to run at any more
        refused_with(
            &waiting.done().await,
            &ErrorKindOwned::ClockNotLocked,
            err_seq::AT_CLOCK,
        );
        assert!(bench.applied.take().is_empty());

        // a device that keeps no timed requests
        let bench = Bench::start("staged/no_queue", false);
        let client = bench.connect().await;
        let commit = client.commit_staged().at(bench.after(LATER));
        let mut refused = commit.send().await.unwrap();
        assert!(!refused.queued().await);
        let refused = refused.done().await;
        assert!(matches!(refused, Err(Error::RemoteError(_))), "{refused:?}");
    })
    .await;
}

#[tokio::test(start_paused = true)]
async fn refused_when_the_queue_is_full() {
    local(async {
        let bench = Bench::start("staged/full", true);
        let client = bench.connect().await;
        let mut waiting = vec![];
        for _ in 0..tests_common::AT_SLOTS {
            let commit = client.commit_staged().at(bench.after(LATER));
            waiting.push(commit.send().await.unwrap());
        }
        let refused = client.commit_staged().at(bench.after(LATER)).commit().await;
        refused_with(&refused, &ErrorKindOwned::AtQueueFull, err_seq::AT_FULL);
        for commit in waiting {
            commit.done().await.unwrap();
        }
        // and has room again
        let commit = client.commit_staged().at(bench.after(LATER));
        commit.commit().await.unwrap();
    })
    .await;
}

#[tokio::test(start_paused = true)]
async fn multi_write_runs_at_one_time() {
    local(async {
        let bench = Bench::start("staged/multi", true);
        let client = bench.connect().await;
        let (sent, t) = (Instant::now(), bench.after(LATER));
        let ramp = |t| client.write_ramp(Fixed::new(7)).at(t);
        let voltage = |t| client.write_voltage(Fixed::new(8)).at(t);
        let (a, b) = (ramp(t), voltage(t)).multi_write().await.unwrap();
        assert!(a.is_ok() && b.is_ok(), "{a:?} {b:?}");
        assert_waited(sent, LATER);

        let apart = (ramp(t), voltage(bench.after(LATER))).multi_write().await;
        assert!(matches!(apart, Err(Error::MultiReq(_))), "{apart:?}");
        let untimed = client.write_voltage(Fixed::new(8));
        let apart = (ramp(t), untimed).multi_write().await;
        assert!(matches!(apart, Err(Error::MultiReq(_))), "{apart:?}");
    })
    .await;
}

#[tokio::test(start_paused = true)]
async fn dynamic_client_commits_at_a_time() {
    local(async {
        let bench = Bench::start("staged/dynamic", true);
        let client = DynClient::from_config(bench.config())
            .connect()
            .await
            .unwrap();
        let bundle = client.device_introspect().unwrap().api_bundle.clone();
        let root = DynResource::root(bundle);
        let delay = root.walk("delay[1]").unwrap();
        let leg = root.walk("leg[1]").unwrap();
        let enabled = root.walk("leg[1].enabled").unwrap();
        let cmd = client.cmd();
        enabled.write(cmd, &ValueOwned::Bool(true)).await.unwrap();

        leg.commit(cmd).await.unwrap();
        assert_eq!(bench.applied.take(), ["leg[1].enabled true"]);
        assert!(delay.commit(cmd).await.is_err(), "a property has no commit");

        enabled.write(cmd, &ValueOwned::Bool(false)).await.unwrap();
        let sent = Instant::now();
        root.commit(&cmd.at(bench.after(LATER))).await.unwrap();
        assert_waited(sent, LATER);
        assert_eq!(bench.applied.take(), ["leg[1].enabled false"]);
    })
    .await;
}

/// A hub (SRV-29) passes `Queued` and, under the same seq, the later answer to the client that asked.
///
/// On the real clock, for the hub's sockets are real: nothing here depends on how long a step takes.
#[tokio::test]
async fn through_a_hub() {
    local(async {
        let bench = Bench::start("staged/hub", true);
        let dir = std::env::temp_dir().join(format!("ww-staged-hub-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let hub = ww_hub::Bound::bind(ww_hub::HubConfig {
            runtime_dir: dir.clone(),
            idle_exit: Duration::from_secs(60),
            linger: Duration::from_secs(30),
            version: ww_hub::HUB_VERSION.into(),
            sync: false,
            sync_linger: None,
            sync_options: wire_weaver_client::clock_sync::Options::default(),
            state_dir: None,
            adopt_attach: Duration::from_secs(5),
            resolver: tests_common::resolver(),
            captures: None,
            saves_exit_wait: Duration::from_millis(100),
        })
        .unwrap()
        .expect("no other hub in this dir");
        let shutdown = hub.shutdown_handle();
        let hub = tokio::spawn(hub.run());
        let key = format!("inproc:{}", bench.device.path());
        let socket = dir.join(ww_local_socket::files::HUB_SOCKET);
        let socket = socket.display().to_string();
        let client = StdClient::config(|c| c.hub_device_at(socket.clone(), key.clone()))
            .connect()
            .await
            .expect("connect through the hub");

        client.leg(0).write_duty(duty(30)).write().await.unwrap();
        let mut commit = client
            .commit_staged()
            .at(bench.after(Duration::from_millis(200)))
            .send()
            .await
            .unwrap();
        assert!(commit.queued().await, "answered without waiting");
        commit.done().await.unwrap();
        assert_eq!(bench.applied.take(), ["leg[0].duty 30"]);

        drop(client);
        shutdown.shutdown();
        hub.await.unwrap();
        std::fs::remove_dir_all(&dir).unwrap();
    })
    .await;
}
