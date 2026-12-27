//! `ww lifecycle test`, `ww lifecycle show` and `ww hold`, as the functions `ww` runs, against this device.

use crate::server::{Server, api_impl};
use std::time::Duration;
use tests_common::{Fate, TestDevice, TestProcessEventsAsync};
use tokio::time::sleep;
use wire_weaver::lifecycle::Levels;
use wire_weaver::prelude::*;
use wire_weaver::shrink_wrap::{DeserializeShrinkWrap, RefVec, SerializeShrinkWrap};
use wire_weaver_cli::cmd::hold::{hold_while, take};
use wire_weaver_cli::cmd::lifecycle::{TestReport, show, test_level, text};
use wire_weaver_client::{ClientConfig, DynClient, DynResource, Error};
use ww_client_server::hold::{HoldEvent, HoldOp};
use ww_client_server::{ErrorKindOwned, PathKind, Request, RequestKind};
use ww_device::lifecycle::HoldTable;

/// What is wrong with the bridge of a [Tested] motor.
#[derive(Clone, Copy, PartialEq)]
enum Bridge {
    Good,
    /// Ignores being switched off.
    StaysOn,
    /// Refuses to be switched on.
    Refuses,
}

/// [Server] with this bridge.
struct Tested {
    server: Server,
    bridge: Bridge,
}

impl TestProcessEventsAsync for Tested {
    type Medium = ();

    async fn process_request_from<'a>(
        &mut self,
        origin: &wire_weaver::CallContext,
        bytes: &[u8],
        scratch: &'a mut [u8],
        out: &mut impl EventOut,
        medium: (),
    ) -> Result<&'a [u8], ShrinkWrapError> {
        // the only one byte written here is `motor.enabled`
        if let Ok(mut request) = Request::from_ww_bytes(bytes)
            && let RequestKind::Write { data } = &request.kind
        {
            match (self.bridge, data.0) {
                (Bridge::StaysOn, [0]) => return Ok(&[]),
                (Bridge::Refuses, [_]) => {
                    // no such property: any refusal will do
                    request.path_kind = PathKind::Absolute {
                        path: RefVec::Slice { slice: &[] },
                    };
                    let mut buf = [0; 64];
                    let bytes = request.to_ww_bytes(&mut buf)?;
                    return self
                        .server
                        .process_request_from(origin, bytes, scratch, out, medium)
                        .await;
                }
                _ => {}
            }
        }
        self.server
            .process_request_from(origin, bytes, scratch, out, medium)
            .await
    }

    fn holds(&self) -> Option<&'static dyn HoldTable> {
        self.server.holds
    }

    fn levels(&mut self) -> Option<&mut dyn Levels> {
        Some(&mut self.server)
    }
}

async fn start(path: &str, bridge: Bridge) -> (TestDevice, DynClient) {
    let server = Server::with_holds();
    start_tested(path, Tested { server, bridge }).await
}

/// A device with this server and a connected client.
pub(crate) async fn start_tested(
    path: &str,
    server: impl TestProcessEventsAsync<Medium = ()> + Send + 'static,
) -> (TestDevice, DynClient) {
    let device = tests_common::start_device_async_udp(
        path,
        server,
        lifecycle_api::BENCH_FULL_GID,
        lifecycle_api::BENCH_WIRE_VERSION,
        tests_common::api!(api_impl),
        Box::new(|_| Fate::Deliver),
    );
    let config = ClientConfig::new()
        .in_process_path(device.path())
        .resolver(tests_common::resolver());
    let client = DynClient::from_config(config)
        .connect()
        .await
        .expect("connect");
    (device, client)
}

/// Runs a test on a `LocalSet`, where the device's task is.
pub(crate) async fn local(test: impl Future<Output = ()>) {
    tokio::task::LocalSet::new().run_until(test).await;
}

async fn run_test(client: &DynClient, level: &str, set: &[&str]) -> TestReport {
    let set: Vec<String> = set.iter().map(|s| (*s).to_owned()).collect();
    test_level(client, level, &set, &mut |_| Ok(true), &mut |_| {})
        .await
        .expect("the test runs")
}

#[tokio::test(start_paused = true)]
async fn a_level_that_keeps_its_promise_passes() {
    local(async {
        let (_device, client) = start("lifecycle-ww-pass", Bridge::Good).await;
        let report = run_test(&client, "motor", &[]).await;
        assert!(report.passed, "{report:?}");
        assert_eq!(report.checks.len(), 1);
        assert_eq!(report.checks[0].property, "motor.enabled");
        assert_eq!(report.checks[0].found.as_deref(), Some("false"));
    })
    .await;
}

#[tokio::test(start_paused = true)]
async fn a_broken_safe_value_fails() {
    local(async {
        let (_device, client) = start("lifecycle-ww-broken", Bridge::StaysOn).await;
        let report = run_test(&client, "motor", &[]).await;
        assert!(!report.passed, "{report:?}");
        assert_eq!(report.checks[0].found.as_deref(), Some("true"));
        let why = report.checks[0].why.as_deref();
        assert_eq!(why, Some("the promise is broken"));
    })
    .await;
}

#[tokio::test(start_paused = true)]
async fn a_value_that_was_never_moved_proves_nothing() {
    local(async {
        let (_device, client) = start("lifecycle-ww-set", Bridge::Good).await;
        let report = run_test(&client, "supply[0]", &[]).await;
        assert!(!report.passed, "{report:?}");
        let why = report.checks[0].why.clone().unwrap_or_default();
        assert!(why.contains("--set voltage=VALUE"), "{why}");

        let report = run_test(&client, "supply[0]", &["voltage=3300"]).await;
        assert!(report.passed, "{report:?}");
    })
    .await;
}

/// An output may need other values before it can be switched on: the error names the option for them.
#[tokio::test(start_paused = true)]
async fn an_output_that_refuses_to_switch_names_set() {
    local(async {
        let (_device, client) = start("lifecycle-ww-refuses", Bridge::Refuses).await;
        let yes = &mut |_: &str| Ok(true);
        let refused = test_level(&client, "motor", &[], yes, &mut |_| {}).await;
        let error = format!("{:#}", refused.expect_err("refused"));
        assert!(error.contains("motor.enabled"), "{error}");
        assert!(error.contains("--set PROPERTY=VALUE"), "{error}");
    })
    .await;
}

#[tokio::test(start_paused = true)]
async fn nothing_is_driven_without_a_yes() {
    local(async {
        let (_device, client) = start("lifecycle-ww-no", Bridge::Good).await;
        let mut asked = String::new();
        let refused = test_level(
            &client,
            "motor",
            &[],
            &mut |question| {
                asked = question.to_owned();
                Ok(false)
            },
            &mut |_| {},
        )
        .await;
        let error = refused.expect_err("not confirmed").to_string();
        assert!(error.contains("nothing was changed"), "{error}");
        assert!(asked.contains("motor.enabled"), "{asked}");
        let views = show(&client, Some("motor")).await.expect("show");
        assert_eq!(views[0].holder, None);
        assert!(views[0].last.is_none(), "{views:?}");
    })
    .await;
}

#[tokio::test(start_paused = true)]
async fn show_lists_every_level() {
    local(async {
        let (_device, client) = start("lifecycle-ww-show", Bridge::Good).await;
        let views = show(&client, None).await.expect("show");
        let paths: Vec<&str> = views.iter().map(|v| v.path.as_str()).collect();
        assert_eq!(paths, ["motor", "supply[0]", "supply[1]", "led"]);
        let shown = text(&views).join("\n");
        for expected in [
            "hold required, 500 ms, at most 1000 ms",
            "hold optional, 2000 ms, at most 2000 ms",
            "needs no declaration: indication only",
            "on lost: enabled = false",
        ] {
            assert!(shown.contains(expected), "{expected}: {shown}");
        }
    })
    .await;
}

/// A small firmware refuses the holder's own values and describes none: the tools say so, and the hold works.
#[tokio::test(start_paused = true)]
async fn a_device_without_a_report_says_so() {
    local(async {
        let tested = Tested {
            server: Server::with_small_holds(),
            bridge: Bridge::StaysOn,
        };
        let (_device, client) = start_tested("lifecycle-ww-small", tested).await;
        let shown = text(&show(&client, Some("motor")).await.expect("show")).join("\n");
        for expected in [
            "values as the API declares them, the device describes none:",
            "on lost: enabled = false",
        ] {
            assert!(shown.contains(expected), "{expected}: {shown}");
        }

        let yes = &mut |_: &str| Ok(true);
        let refused = test_level(&client, "motor", &[], yes, &mut |_| {}).await;
        let error = format!("{:#}", refused.expect_err("nothing to compare with"));
        for expected in ["does not describe", "motor.enabled", "nothing was changed"] {
            assert!(error.contains(expected), "{expected}: {error}");
        }

        let bundle = client.device_introspect().expect("introspection");
        let motor = DynResource::root(bundle.api_bundle.clone())
            .walk_mounted(client.cmd(), "motor")
            .await
            .expect("motor");
        let hold = take(&motor.resource, client.cmd(), "program", None)
            .await
            .expect("take");
        let refused = hold.values(vec![]).send().await;
        let error = refused.expect_err("no values of a holder");
        assert!(
            matches!(&error, Error::RemoteError(e) if matches!(e.kind, ErrorKindOwned::OperationNotSupported)),
            "{error:?}"
        );
        assert!(hold.feed().send().await.is_ok(), "the hold stands");
    })
    .await;
}

#[tokio::test(start_paused = true)]
async fn two_lost_signs_of_life_do_not_lose_the_hold() {
    local(async {
        let (device, client) = start("lifecycle-ww-feeds", Bridge::Good).await;
        let bundle = client
            .device_introspect()
            .expect("introspection")
            .api_bundle
            .clone();
        let walked = DynResource::root(bundle)
            .walk_mounted(client.cmd(), "motor")
            .await
            .expect("motor");
        let cmd = walked.cmd(client.cmd()).clone();
        let hold = take(&walked.resource, &cmd, "program", None)
            .await
            .expect("take");
        let mut to_lose = 2;
        device.filter_requests(move |bytes| {
            let feed = Request::from_ww_bytes(bytes)
                .is_ok_and(|r| matches!(r.kind.hold(), Some(HoldOp::Feed { .. })));
            let lost = feed && to_lose > 0;
            to_lose -= u32::from(lost);
            lost
        });
        // signs a whole hold time apart from the take would now be late, not at the same instant
        sleep(Duration::from_millis(1)).await;
        let program = async {
            sleep(Duration::from_secs(5)).await;
            Ok(0)
        };
        let mut notes = vec![];
        hold_while(hold, program, &mut |line| notes.push(line.to_owned()))
            .await
            .expect("the program ran");
        assert!(notes.is_empty(), "{notes:?}");
        let about = walked
            .resource
            .prepare_hold(&cmd, "test")
            .expect("a level")
            .describe()
            .send()
            .await
            .expect("describe");
        assert_eq!(about.last.expect("ended").event, HoldEvent::Closed);
    })
    .await;
}

/// How the hold of the motor ends after a program that runs for some hold times and exits with `code`.
async fn hold_ends_with(path: &str, code: i32) -> HoldEvent {
    let (_device, client) = start(path, Bridge::Good).await;
    let bundle = client
        .device_introspect()
        .expect("introspection")
        .api_bundle
        .clone();
    let walked = DynResource::root(bundle)
        .walk_mounted(client.cmd(), "motor")
        .await
        .expect("motor");
    let cmd = walked.cmd(client.cmd()).clone();
    let hold = take(&walked.resource, &cmd, "program", None)
        .await
        .expect("take");
    let program = async {
        sleep(Duration::from_secs(5)).await;
        Ok(code)
    };
    let mut notes = vec![];
    let exit = hold_while(hold, program, &mut |line| notes.push(line.to_owned()))
        .await
        .expect("the program ran");
    assert_eq!(exit, code);
    assert!(notes.is_empty(), "the hold was fed all along: {notes:?}");
    let about = walked
        .resource
        .prepare_hold(&cmd, "test")
        .expect("a level")
        .describe()
        .send()
        .await
        .expect("describe");
    about.last.expect("an ended hold").event
}

#[tokio::test(start_paused = true)]
async fn a_program_that_succeeds_closes_its_hold() {
    local(async {
        let event = hold_ends_with("lifecycle-ww-closed", 0).await;
        assert_eq!(event, HoldEvent::Closed);
    })
    .await;
}

#[tokio::test(start_paused = true)]
async fn a_program_that_fails_loses_its_hold() {
    local(async {
        let event = hold_ends_with("lifecycle-ww-lost", 3).await;
        assert_eq!(event, HoldEvent::Lost);
    })
    .await;
}
