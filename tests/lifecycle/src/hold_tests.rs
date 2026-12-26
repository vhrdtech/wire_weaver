//! A program takes a hold, feeds it and loses it, through a link on tokio's paused clock.

use crate::server::{Server, api_impl};
use std::time::Duration;
use tests_common::{Fate, TestDevice};
use tokio::time::sleep;
use wire_weaver_client::{ClientConfig, Commander, Error, PreparedHold, WwClient};
use ww_client_server::hold::{HoldEnd, HoldEvent, HoldStateOwned};
use ww_client_server::{ErrorKindOwned, PathKind, err_seq, resource_path};
use ww_si::Millis;

struct Client {
    cmd: Commander,
}

impl WwClient for Client {
    fn default_config() -> ClientConfig {
        ClientConfig::default()
    }

    fn try_from_cmd(cmd: Commander) -> Result<Self, Error> {
        Ok(Self { cmd })
    }
}

mod api_client {
    wire_weaver::ww_codegen!(
        lifecycle_api :: Bench for super::Client,
        client = "std_client",
    );
}

impl Client {
    async fn connect(device: &TestDevice) -> Self {
        let config = |_| {
            ClientConfig::new()
                .in_process_path(device.path())
                .resolver(tests_common::resolver())
        };
        Client::config(config).connect().await.expect("connect")
    }

    fn hold_motor(&self, who: &str) -> PreparedHold {
        self.cmd
            .prepare_hold(PathKind::absolute(&resource_path([0])), who)
    }

    fn hold_output(&self, index: u32, who: &str) -> PreparedHold {
        self.cmd
            .prepare_hold(PathKind::absolute(&resource_path([1, index])), who)
    }
}

fn start(path: &str, server: Server) -> TestDevice {
    tests_common::start_device_async_udp(
        path,
        server,
        lifecycle_api::BENCH_FULL_GID,
        lifecycle_api::BENCH_WIRE_VERSION,
        tests_common::api!(api_impl),
        Box::new(|_| Fate::Deliver),
    )
}

/// Runs a test on a `LocalSet`, where the device's task is.
async fn local(test: impl Future<Output = ()>) {
    tokio::task::LocalSet::new().run_until(test).await;
}

/// The device refused it at `site`: its error.
#[track_caller]
fn refused_at<T>(result: Result<T, Error>, site: u32) -> String {
    let (at, kind) = match result {
        Err(Error::RemoteError(e)) => (e.err_seq.0, format!("{:?}", e.kind)),
        Err(Error::Common(e)) => (e.to_remote().err_seq(), format!("{:?}", e.common())),
        Err(e) => panic!("{e:?} instead of a refusal"),
        Ok(_) => panic!("not refused"),
    };
    assert_eq!(at, site, "{kind}");
    kind
}

fn ended(state: HoldStateOwned) -> (HoldEvent, String) {
    match state {
        HoldStateOwned::Ended { record } => (record.event, record.who),
        other => panic!("{other:?} instead of an ended hold"),
    }
}

#[tokio::test(start_paused = true)]
async fn a_hold_lasts_while_it_is_fed() {
    local(async {
        let device = start("lifecycle/fed", Server::with_holds());
        let client = Client::connect(&device).await;
        let hold = client.hold_motor("bench").take().await.unwrap();
        assert_eq!(hold.time(), Millis::new(500), "the author's time");
        for _ in 0..5 {
            sleep(Duration::from_millis(400)).await;
            let state = hold.feed().send().await.unwrap();
            assert!(matches!(state, HoldStateOwned::Held), "{state:?}");
        }
        sleep(Duration::from_millis(600)).await;
        let state = hold.feed().send().await.unwrap();
        assert_eq!(ended(state), (HoldEvent::Lost, "bench".into()));
    })
    .await;
}

#[tokio::test(start_paused = true)]
async fn one_program_holds_a_level() {
    local(async {
        let device = start("lifecycle/one", Server::with_holds());
        let a = Client::connect(&device).await;
        let hold = a.hold_motor("first").take().await.unwrap();
        // another program, while the first one's connection is gone: the device serves one at a time
        a.cmd.disconnect().keep_streams().await.unwrap();
        let b = Client::connect(&device).await;
        let e = refused_at(b.hold_motor("second").take().await, err_seq::HOLD_IN_USE);
        assert!(e.contains("first"), "{e}");
        b.cmd.disconnect().keep_streams().await.unwrap();
        a.cmd.reconnect().await.unwrap();
        // each output is a place of its own
        let output = a.hold_output(0, "second").take().await.unwrap();
        a.hold_output(1, "third").take().await.unwrap();
        refused_at(a.hold_output(2, "fourth").take().await, err_seq::HOLD_LEVEL);

        let state = hold.end(HoldEnd::Closed).send().await.unwrap();
        assert_eq!(ended(state), (HoldEvent::Closed, "first".into()));
        let state = output.end(HoldEnd::Leave).send().await.unwrap();
        assert_eq!(ended(state), (HoldEvent::Left, "second".into()));
        let hold = a.hold_motor("second").take().await.unwrap();
        refused_at(hold.end(HoldEnd::Leave).send().await, err_seq::HOLD_LEAVE);
    })
    .await;
}

#[tokio::test(start_paused = true)]
async fn the_device_cuts_the_time() {
    local(async {
        let device = start("lifecycle/time", Server::with_holds());
        let client = Client::connect(&device).await;
        for (asked, granted) in [(1, 10), (200, 200), (1000, 1000), (60_000, 1000)] {
            let hold = client.hold_motor("bench").time(Millis::new(asked));
            let hold = hold.take().await.unwrap();
            assert_eq!(hold.time(), Millis::new(granted), "asked for {asked}");
            hold.end(HoldEnd::Closed).send().await.unwrap();
        }
        let description = client.hold_motor("").describe().send().await.unwrap();
        let terms = description.terms.expect("the motor can be held");
        assert!(terms.required);
        assert!(description.holder.is_none());
    })
    .await;
}

#[tokio::test(start_paused = true)]
async fn a_device_without_holds_refuses_them() {
    local(async {
        let device = start("lifecycle/without", Server::without_holds());
        let client = Client::connect(&device).await;
        let Err(Error::RemoteError(e)) = client.hold_motor("bench").take().await else {
            panic!("not refused by the device");
        };
        assert!(
            matches!(e.kind, ErrorKindOwned::OperationNotSupported),
            "{e:?}"
        );
    })
    .await;
}
