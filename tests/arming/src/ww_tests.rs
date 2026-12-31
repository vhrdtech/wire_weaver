//! `ww arm`, `ww lifecycle test` and `ww lifecycle show`, as the functions `ww` runs, against levels that programs arm.

use crate::live::{local, machine};
use crate::machine::{AsyncMachine, Machine as _, async_impl};
use crate::requests::{FAN_ON, LASER_POWER, MOTOR, MOTOR_ON};
use lifecycle_api::Percent;
use std::collections::HashMap;
use std::time::Duration;
use tests_common::{ARM_PLACES, DeviceApi, Fate, TestDevice, TestProcessEventsAsync};
use tokio::time::sleep;
use wire_weaver::lifecycle::Levels;
use wire_weaver::prelude::*;
use wire_weaver::shrink_wrap::tail_bytes::TailBytes;
use wire_weaver::shrink_wrap::{
    DeserializeShrinkWrap, DeserializeShrinkWrapOwned, RefVec, SerializeShrinkWrap,
    SerializeShrinkWrapOwned, UNib32,
};
use wire_weaver::ww_version::{ApiHash, ApiHashPair};
use wire_weaver_cli::cmd::arm::{arm_while, take};
use wire_weaver_cli::cmd::lifecycle::{TestReport, show, test_level, text};
use wire_weaver_client::ww_self::{
    ApiBundleOwned, ApiItemKindOwned, ApiItemOwned, ApiLevelLocationOwned, compressed, signature,
};
use wire_weaver_client::{ClientConfig, DynClient, DynResource};
use ww_arming::{End, calls};
use ww_client_server::{Event, EventKind, PathKind, Request, RequestKind};
use ww_device::arming::Arms;

/// What is wrong with the outputs of a [Tested] machine.
#[derive(Clone, Copy, PartialEq)]
enum Bridge {
    Good,
    /// The motor ignores being switched off.
    StaysOn,
    /// The motor refuses to be switched on.
    Refuses,
}

/// A machine whose outputs read as they were last written, with this bridge.
struct Tested {
    machine: AsyncMachine,
    bridge: Bridge,
    /// The last value written to an output, by the name the machine logs it under
    outputs: HashMap<String, String>,
}

impl Tested {
    fn new(bridge: Bridge) -> Self {
        let mut machine = machine();
        machine.stand_still();
        Tested {
            machine,
            bridge,
            outputs: HashMap::new(),
        }
    }

    /// The bytes of the output at `path` as it is now, `None` for anything else.
    fn output(&mut self, path: &[u32]) -> Option<Vec<u8>> {
        for line in self.machine.ran() {
            if self.bridge == Bridge::StaysOn && line == "motor.enabled false" {
                continue;
            }
            if let Some((name, value)) = line.split_once(' ') {
                self.outputs.insert(name.to_owned(), value.to_owned());
            }
        }
        let now = |name: &str| self.outputs.get(name).map(String::as_str);
        let mut buf = [0; 8];
        let bytes = if path == MOTOR_ON {
            (now("motor.enabled") == Some("true")).to_ww_bytes(&mut buf)
        } else if path == FAN_ON {
            (now("fan.on") == Some("true")).to_ww_bytes(&mut buf)
        } else if path == LASER_POWER {
            let power = now("laser.power").unwrap_or("0");
            Percent::bounded(power.parse().expect("a number")).to_ww_bytes(&mut buf)
        } else {
            return None;
        };
        Some(bytes.expect("room for a value").to_vec())
    }
}

/// The path of a request to a resource named by its place.
fn path_of(request: &Request<'_>) -> Vec<u32> {
    let PathKind::Absolute { path } = &request.path_kind else {
        return vec![];
    };
    let ids = path.iter().map(|id| id.expect("a path").get().0);
    ids.collect()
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
        let mut request = Request::from_ww_bytes(bytes)?;
        let path = path_of(&request);
        if matches!(request.kind, RequestKind::Read)
            && let Some(value) = self.output(&path)
        {
            let mut answer = [0; 64];
            let answer = self
                .machine
                .process_request_from(origin, bytes, &mut answer, out, medium)
                .await?;
            let mut event = Event::from_ww_bytes(answer)?;
            event.result = Ok(EventKind::Value {
                data: TailBytes(&value),
            });
            return event.to_ww_bytes(scratch);
        }
        let is_write = matches!(request.kind, RequestKind::Write { .. });
        if self.bridge == Bridge::Refuses && is_write && path == MOTOR_ON {
            // no such property: any refusal will do
            request.path_kind = PathKind::Absolute {
                path: RefVec::Slice { slice: &[] },
            };
            let mut buf = [0; 64];
            let bytes = request.to_ww_bytes(&mut buf)?;
            return self
                .machine
                .process_request_from(origin, bytes, scratch, out, medium)
                .await;
        }
        self.machine
            .process_request_from(origin, bytes, scratch, out, medium)
            .await
    }

    async fn poll(&mut self, out: &mut impl EventOut, now_ms: u64) {
        self.machine.poll_observed(out, now_ms * 1000).await;
    }

    fn arms(&self) -> Option<&'static Arms<ARM_PLACES>> {
        Some(self.machine.arms_table())
    }

    fn levels(&mut self) -> Option<&mut dyn Levels> {
        Some(&mut self.machine)
    }
}

async fn start(path: &str, bridge: Bridge) -> (TestDevice, DynClient) {
    start_with(path, bridge, tests_common::api!(async_impl)).await
}

/// A machine that says it has the API `api`, and a connected client.
async fn start_with(path: &str, bridge: Bridge, api: DeviceApi) -> (TestDevice, DynClient) {
    let device = tests_common::start_device_async_udp(
        path,
        Tested::new(bridge),
        arming_api::MACHINE_FULL_GID,
        arming_api::MACHINE_WIRE_VERSION,
        api,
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

/// The API of the machine with `change` made to the item `name` of the trait `of`.
fn api_with(of: &str, name: &str, change: impl FnOnce(&mut ApiItemOwned)) -> DeviceApi {
    api_changed(|bundle| {
        let level = bundle.traits.iter_mut().find_map(|of_api| match of_api {
            ApiLevelLocationOwned::InLine { level, .. } if level.trait_name == of => Some(level),
            _ => None,
        });
        let items = &mut level.expect("the trait").items;
        let item = items.iter_mut().find(|item| item.ident == name);
        change(item.expect("the item"));
    })
}

/// The API of the machine with `change` made to it.
fn api_changed(change: impl FnOnce(&mut ApiBundleOwned)) -> DeviceApi {
    let bytes = compressed::bundle_bytes(&async_impl::WW_SELF_BYTES).expect("the API");
    let mut bundle = ApiBundleOwned::from_ww_bytes_owned(&bytes).expect("the API");
    change(&mut bundle);
    let bytes: &'static [u8] = bundle.to_ww_bytes_owned().expect("serializes").leak();
    let hash: &'static [u8] = signature::api_hash(bytes).to_vec().leak();
    DeviceApi {
        hash: ApiHashPair {
            no_docs: ApiHash::new(hash),
            with_docs: ApiHash::new(&[]),
        },
        ww_self_bytes: bytes,
    }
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
        let (_device, client) = start("arming/ww-pass", Bridge::Good).await;
        let report = run_test(&client, "motor", &[]).await;
        assert!(report.passed, "{report:?}");
        assert_eq!(report.checks.len(), 1);
        assert_eq!(report.checks[0].property, "motor.enabled");
        assert_eq!(report.checks[0].found.as_deref(), Some("false"));
        let views = show(&client, Some("motor")).await.expect("show");
        let last = views[0].last.as_ref().expect("it was armed");
        assert_eq!((last.event, last.who.as_str()), ("time over", "ww test"));
    })
    .await;
}

#[tokio::test(start_paused = true)]
async fn a_broken_safe_value_fails() {
    local(async {
        let (_device, client) = start("arming/ww-broken", Bridge::StaysOn).await;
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
        let (_device, client) = start("arming/ww-set", Bridge::Good).await;
        let report = run_test(&client, "laser", &[]).await;
        assert!(!report.passed, "{report:?}");
        let why = report.checks[0].why.clone().unwrap_or_default();
        assert!(why.contains("--set power=VALUE"), "{why}");

        let report = run_test(&client, "laser", &["power=50"]).await;
        assert!(report.passed, "{report:?}");
    })
    .await;
}

/// A value that only the firmware's code knows is read and shown, and proves nothing.
#[tokio::test(start_paused = true)]
async fn a_declared_text_that_can_not_be_worked_out_is_not_checked() {
    local(async {
        let api = api_with("Motor", "enabled", |item| {
            let safe = item.meta.as_mut().and_then(|meta| meta.safe.as_mut());
            safe.expect("a safe value").lost = Some("BRIDGE_OFF".into());
        });
        let (_device, client) = start_with("arming/ww-unknown", Bridge::Good, api).await;
        let report = run_test(&client, "motor", &["enabled=true"]).await;
        assert!(!report.passed, "{report:?}");
        assert!(report.problems.is_empty(), "{report:?}");
        let check = &report.checks[0];
        assert!(!check.checked && !check.kept, "{check:?}");
        assert_eq!(check.promised, "BRIDGE_OFF");
        assert_eq!(check.found.as_deref(), Some("false"));
        let shown = report.text().join("\n");
        assert!(shown.contains("not checked"), "{shown}");
        assert!(shown.contains("not proven:"), "{shown}");
        assert!(!shown.contains("passed"), "{shown}");
    })
    .await;
}

/// An output may need other values before it can be switched on: the error names the option for them.
#[tokio::test(start_paused = true)]
async fn an_output_that_refuses_to_switch_names_set() {
    local(async {
        let (_device, client) = start("arming/ww-refuses", Bridge::Refuses).await;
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
        let (_device, client) = start("arming/ww-no", Bridge::Good).await;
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
        let (_device, client) = start("arming/ww-show", Bridge::Good).await;
        let views = show(&client, None).await.expect("show");
        let paths: Vec<&str> = views.iter().map(|v| v.path.as_str()).collect();
        assert_eq!(
            paths,
            [
                "motor",
                "axis[0]",
                "axis[0].brake",
                "axis[0].lamp",
                "axis[1]",
                "axis[1].brake",
                "axis[1].lamp",
                "axis[2]",
                "axis[2].brake",
                "axis[2].lamp",
                "laser",
                "fan",
            ],
            "the trait Arming is no level of its own"
        );
        let shown = text(&views).join("\n");
        for expected in [
            "arming required, 500 ms, at most 1000 ms",
            "arming optional, 2000 ms, at most 2000 ms",
            "covered by the arming of axis[0], no safe values of its own",
            "needs no declaration: indication only",
            "values as the API declares them:",
            "on lost: enabled = false",
            "steps: ramps the speed down, at most 800 ms",
            "not armed",
            "not shown by this device: whether a person chose to keep the outputs on",
        ] {
            assert!(shown.contains(expected), "{expected}: {shown}");
        }

        let (level, cmd) = level(&client, "motor").await;
        let armed = take(&level, &cmd, "conveyor", None).await.expect("arm");
        let shown = text(&show(&client, Some("motor")).await.expect("show")).join("\n");
        assert!(shown.contains("armed by conveyor"), "{shown}");
        armed.disarm(End::Closed).send().await.expect("disarm");
        let shown = text(&show(&client, Some("motor")).await.expect("show")).join("\n");
        assert!(shown.contains("last: closed"), "{shown}");
        assert!(shown.contains("armed by conveyor,"), "{shown}");
    })
    .await;
}

/// The property `state` is optional: without it the tools say what isn't shown, and the test works all the same.
#[tokio::test(start_paused = true)]
async fn a_device_that_does_not_show_its_state_says_so() {
    /// `state` in the trait `Arming`
    const STATE: UNib32 = UNib32(3);
    local(async {
        let api = api_with("Motor", "arming", |item| {
            let ApiItemKindOwned::Trait { omitted, .. } = &mut item.kind else {
                panic!("not a trait");
            };
            *omitted = Some(vec![STATE]);
        });
        let (_device, client) = start_with("arming/ww-stateless", Bridge::Good, api).await;
        let shown = text(&show(&client, Some("motor")).await.expect("show")).join("\n");
        for expected in [
            "arming required, 500 ms, at most 1000 ms",
            "not shown by this device: who has the level",
            "on lost: enabled = false",
        ] {
            assert!(shown.contains(expected), "{expected}: {shown}");
        }
        assert!(!shown.contains("not armed"), "nobody knows: {shown}");

        let report = run_test(&client, "motor", &[]).await;
        assert!(report.passed, "{report:?}");
    })
    .await;
}

/// The firmware may leave the trait out of a level, as one with `holds = false` does everywhere: the tools say what its
/// levels do then, and drive nothing.
#[tokio::test(start_paused = true)]
async fn a_device_that_takes_no_arming_says_so() {
    local(async {
        let api = api_changed(|bundle| {
            for (name, of) in [("motor", "Motor"), ("fan", "Fan")] {
                let level = bundle.traits.iter().find_map(|of_api| match of_api {
                    ApiLevelLocationOwned::InLine { level, .. } if level.trait_name == of => {
                        Some(level)
                    }
                    _ => None,
                });
                let mut items = level.expect("the trait").items.iter();
                let arming = items
                    .find(|item| item.ident == "arming")
                    .expect("arming")
                    .id;
                let mut items = bundle.root.items.iter_mut();
                let mount = items.find(|item| item.ident == name).expect("the level");
                let ApiItemKindOwned::Trait { omitted, .. } = &mut mount.kind else {
                    panic!("{name} is not a trait");
                };
                *omitted = Some(vec![arming]);
            }
        });
        let (_device, client) = start_with("arming/ww-without", Bridge::Good, api).await;
        for path in ["motor", "fan"] {
            let (level, cmd) = level(&client, path).await;
            let refused = take(&level, &cmd, "program", None).await;
            let error = refused.expect_err("armed without the trait").to_string();
            assert!(error.contains("can't be armed"), "{path}: {error}");
        }
        let shown = text(&show(&client, None).await.expect("show")).join("\n");
        for expected in [
            "can't be armed on this device: it refuses what needs a program",
            "can't be armed on this device: it does nothing by itself",
        ] {
            assert!(shown.contains(expected), "{expected}: {shown}");
        }
        let mut confirm = |_: &str| -> anyhow::Result<bool> { panic!("nothing is driven") };
        let tested = test_level(&client, "motor", &[], &mut confirm, &mut |_| {}).await;
        let error = tested.expect_err("nothing to test").to_string();
        assert!(error.contains("there is no protection to test"), "{error}");
    })
    .await;
}

/// The level at `path`, and the link to it.
async fn level(client: &DynClient, path: &str) -> (DynResource, wire_weaver_client::Commander) {
    let bundle = client.device_introspect().expect("introspection");
    let walked = DynResource::root(bundle.api_bundle.clone())
        .walk_mounted(client.cmd(), path)
        .await
        .expect("the level");
    let cmd = walked.cmd(client.cmd()).clone();
    (walked.resource, cmd)
}

fn is_ping_of_the_motor(bytes: &[u8]) -> bool {
    let Ok(request) = Request::from_ww_bytes(bytes) else {
        return false;
    };
    path_of(&request) == [MOTOR, &[calls::PING]].concat()
}

/// Runs a program that takes many times the motor's time and exits with `code`. Gives how its arming ended.
async fn arming_ends_with(client: &DynClient, code: i32) -> &'static str {
    let (level, cmd) = level(client, "motor").await;
    let armed = take(&level, &cmd, "program", None).await.expect("arm");
    // pings a whole time apart from the arming would now be late, not at the same instant
    sleep(Duration::from_millis(1)).await;
    let program = async {
        sleep(Duration::from_secs(5)).await;
        Ok(code)
    };
    let mut notes = vec![];
    let exit = arm_while(armed, program, &mut |line| notes.push(line.to_owned()))
        .await
        .expect("the program ran");
    assert_eq!(exit, code);
    assert!(notes.is_empty(), "it was pinged all along: {notes:?}");
    let mut views = show(client, Some("motor")).await.expect("show");
    let last = views.remove(0).last.expect("an ended arming");
    assert_eq!(last.who, "program");
    last.event
}

#[tokio::test(start_paused = true)]
async fn two_lost_pings_do_not_lose_the_level() {
    local(async {
        let (device, client) = start("arming/ww-pings", Bridge::Good).await;
        let mut to_lose = 2;
        device.filter_requests(move |bytes| {
            let is_lost = to_lose > 0 && is_ping_of_the_motor(bytes);
            to_lose -= u32::from(is_lost);
            is_lost
        });
        assert_eq!(arming_ends_with(&client, 0).await, "closed");
    })
    .await;
}

#[tokio::test(start_paused = true)]
async fn a_program_that_succeeds_disarms_its_level() {
    local(async {
        let (_device, client) = start("arming/ww-closed", Bridge::Good).await;
        assert_eq!(arming_ends_with(&client, 0).await, "closed");
    })
    .await;
}

#[tokio::test(start_paused = true)]
async fn a_program_that_fails_loses_its_level() {
    local(async {
        let (_device, client) = start("arming/ww-lost", Bridge::Good).await;
        assert_eq!(arming_ends_with(&client, 3).await, "lost");
    })
    .await;
}

/// The program goes on when its level is lost, and the person hears of it once.
#[tokio::test(start_paused = true)]
async fn a_lost_level_is_told_once_and_the_program_runs_on() {
    local(async {
        let (device, client) = start("arming/ww-told", Bridge::Good).await;
        let (level, cmd) = level(&client, "motor").await;
        let armed = take(&level, &cmd, "program", None).await.expect("arm");
        device.filter_requests(is_ping_of_the_motor);
        let program = async {
            sleep(Duration::from_secs(5)).await;
            Ok(0)
        };
        let mut notes = vec![];
        let exit = arm_while(armed, program, &mut |line| notes.push(line.to_owned())).await;
        assert_eq!(exit.expect("the program ran"), 0);
        let [note] = &notes[..] else {
            panic!("{notes:?} instead of one note");
        };
        assert!(note.contains("runs on without protection"), "{note}");
        let views = show(&client, Some("motor")).await.expect("show");
        let last = views[0].last.as_ref().expect("an ended arming");
        assert_eq!(last.event, "time over");
    })
    .await;
}
