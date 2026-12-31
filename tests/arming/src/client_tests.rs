//! Programs that arm a level straight on the device, on tokio's paused clock.

use crate::device::{Device, HOST_A};
use crate::live::{Client, local, start};
use crate::requests::{self, A, LASER};
use lifecycle_api::Percent;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;
use tests_common::TestDevice;
use tokio::sync::Notify;
use tokio::time::sleep;
use wire_weaver::shrink_wrap::tail_bytes::TailBytesOwned;
use wire_weaver::shrink_wrap::{DeserializeShrinkWrapOwned, SerializeShrinkWrapOwned};
use wire_weaver_client::tap::{Dir, LinkEvent, Session, Tap, TapSource};
use wire_weaver_client::ww_self::{ApiLevelLocationOwned, SafeEvent, ValueOwned};
use wire_weaver_client::{
    ArmingLoss, ArmingLost, ClientConfig, DynResource, Error, MultiCall, PreparedCall,
    PreparedConnection, declared_safe,
};
use ww_arming::calls::{self, ArmArgsOwned, DisarmArgs, PingArgs};
use ww_arming::{ArmId, ArmState, End, Ended, Steps, TakeOwned};
use ww_client_server::{
    PathKind, PathKindOwned, RequestKindOwned, RequestOwned, err_seq, resource_path, timed,
};
use ww_si::Millis;

const MS: Duration = Duration::from_millis(1);

#[track_caller]
fn lost<T>(result: Result<T, Error>) -> ArmingLost {
    match result {
        Err(Error::ArmingLost(lost)) => *lost,
        Err(e) => panic!("{e:?} instead of a lost arming"),
        Ok(_) => panic!("the arming is not lost"),
    }
}

/// The device refused it at `site`: its error.
#[track_caller]
fn refused_at<T>(result: Result<T, Error>, site: u32) -> String {
    match result {
        Err(Error::Common(e)) => {
            assert_eq!(e.to_remote().err_seq(), site, "{e}");
            format!("{:?}", e.common())
        }
        // a refusal without a word about why, only its place
        Err(Error::RemoteError(e)) => {
            assert_eq!(e.err_seq(), site, "{e:?}");
            format!("{:?}", e.kind)
        }
        Err(e) => panic!("{e:?} instead of a refusal"),
        Ok(_) => panic!("not refused"),
    }
}

/// The link goes away for `gap`, and comes back.
async fn away_for(client: &Client, gap: Duration) {
    let disconnect = client.cmd.disconnect();
    disconnect.keep_streams().await.expect("disconnect");
    sleep(gap).await;
    client.cmd.reconnect().await.expect("reconnect");
}

async fn api(client: &Client) -> DynResource {
    let bundle = client.cmd.introspect().get().await.unwrap();
    DynResource::root(Arc::new(bundle.expect("the device tells its API")))
}

/// The steps and the safe values of the motor are done long after it.
const STOPPED: Duration = Duration::from_millis(1000);

async fn state(client: &Client) -> ArmState {
    let state = client.motor().arming().read_state().read().await;
    state.expect("the device shows it")
}

/// The way of a program that is done in order.
#[tokio::test(start_paused = true)]
async fn a_program_arms_works_and_disarms() {
    local(async {
        let (device, _) = start("arming/book");
        let machine = Client::connect(&device).await;
        // --8<-- [start:arm]
        let armed = machine
            .motor()
            .arm("conveyor")
            .auto_ping()
            .send()
            .await
            .unwrap();
        machine.motor().write_enabled(true).write().await.unwrap();
        // the work goes here
        armed.disarm(End::Closed).send().await.unwrap();
        // --8<-- [end:arm]
        let ArmState::Ended { by, end, .. } = state(&machine).await else {
            panic!("the level is still armed");
        };
        assert_eq!((by.as_str(), end.why), ("conveyor", Ended::Closed));
    })
    .await;
}

/// Its last ping is the last thing the device hears of it.
#[tokio::test(start_paused = true)]
async fn a_killed_program_leaves_safe_values() {
    local(async {
        let (device, _) = start("arming/killed");
        let program = Client::connect(&device).await;
        let armed = program.motor().arm("bench").auto_ping().send().await;
        let armed = armed.unwrap();
        assert_eq!(armed.time(), Millis::new(500), "the author's time");
        assert!(!armed.keeps_going());
        program.motor().write_enabled(true).write().await.unwrap();
        // many times the author's time
        sleep(5000 * MS).await;
        armed.check().unwrap();
        let ArmState::Armed { by, .. } = state(&program).await else {
            panic!("the client pings by itself");
        };
        assert_eq!(by.as_str(), "bench");

        // a dropped one tells the device: a killed program says nothing
        std::mem::forget(armed);
        program.cmd.disconnect().keep_streams().await.unwrap();
        sleep(1000 * MS).await;
        let viewer = Client::connect(&device).await;
        let ArmState::Ended { by, end, .. } = state(&viewer).await else {
            panic!("the level is still armed");
        };
        assert_eq!((by.as_str(), end.why), ("bench", Ended::TimeOver));
        assert_eq!((end.steps, end.failed.get().0), (Steps::Fine, 0));
    })
    .await;
}

#[tokio::test(start_paused = true)]
async fn a_program_that_lost_a_level_writes_nothing_there() {
    local(async {
        let (device, cut) = start("arming/lost");
        let program = Client::connect(&device).await;
        let armed = program.fan().arm("loop").time(Millis::new(400));
        let armed = armed.send().await.unwrap();
        assert_eq!(armed.ping_every(), 100 * MS);
        for _ in 0..10 {
            sleep(100 * MS).await;
            armed.alive().await.unwrap();
        }
        cut.store(true, Ordering::Relaxed);
        sleep(500 * MS).await;
        cut.store(false, Ordering::Relaxed);
        // no program is needed there, so the device would take the write
        let silent = lost(program.fan().write_on(true).write().await);
        assert!(
            matches!(silent.why(), ArmingLoss::Silent { .. }),
            "{silent:?}"
        );
        lost(armed.alive().await);
        // the levels beside it and reads go on
        program.fan().read_on().read().await.unwrap();
        // arming it again opens it
        let again = program.fan().arm("loop").send().await.unwrap();
        program.fan().write_on(true).write().await.unwrap();
        again.disarm(End::Closed).send().await.unwrap();
        // the lost one refuses for as long as its handle lives
        lost(program.fan().write_on(true).write().await);
        drop(armed);
        program.fan().write_on(true).write().await.unwrap();
    })
    .await;
}

#[tokio::test(start_paused = true)]
async fn an_end_says_how() {
    local(async {
        let (device, _) = start("arming/ends");
        let program = Client::connect(&device).await;
        let arm = || async { program.motor().arm("bench").send().await.unwrap() };
        let last = || async {
            match state(&program).await {
                ArmState::Ended { end, .. } => end.why,
                other => panic!("{other:?} instead of an end"),
            }
        };
        arm().await.disarm(End::Closed).send().await.unwrap();
        assert_eq!(last().await, Ended::Closed);
        sleep(1000 * MS).await;
        // a refused end counts as lost
        let refused = arm().await.disarm(End::Leave).send().await;
        assert!(refused.is_err(), "the motor needs a program");
        sleep(1000 * MS).await;
        assert_eq!(last().await, Ended::Lost);
        drop(arm().await);
        sleep(1000 * MS).await;
        assert_eq!(last().await, Ended::Lost);
        // a program has a level once
        let _armed = arm().await;
        let twice = program.motor().arm("bench").send().await;
        assert!(matches!(twice, Err(Error::User(_))), "{twice:?}");
    })
    .await;
}

/// The device ends an arming after 500 ms, and a ping goes out every 125 ms.
#[tokio::test(start_paused = true)]
async fn two_pings_lost_on_the_link_end_no_arming() {
    local(async {
        let (device, cut) = start("arming/two_lost");
        let program = Client::connect(&device).await;
        let armed = program.motor().arm("bench").auto_ping().send().await;
        let armed = armed.unwrap();
        assert_eq!(armed.ping_every(), 125 * MS);
        for _ in 0..3 {
            // the pings at 125 and 250 ms don't arrive, the one at 375 ms does
            cut.store(true, Ordering::Relaxed);
            sleep(350 * MS).await;
            cut.store(false, Ordering::Relaxed);
            sleep(150 * MS).await;
            armed.check().unwrap();
        }
        let ArmState::Armed { by, ago, .. } = state(&program).await else {
            panic!("the arming ended");
        };
        assert_eq!(by.as_str(), "bench");
        assert!(ago.get().0 >= 1500, "armed once: {ago:?}");
    })
    .await;
}

#[tokio::test(start_paused = true)]
async fn an_arming_goes_on_over_a_new_connection() {
    local(async {
        let (device, _) = start("arming/resume");
        let program = Client::connect(&device).await;
        let armed = program.motor().arm("bench").auto_ping().send().await;
        let armed = armed.unwrap();
        for _ in 0..3 {
            away_for(&program, 200 * MS).await;
            sleep(1000 * MS).await;
            armed.check().unwrap();
        }
        armed.alive().await.unwrap();
        program.motor().write_enabled(true).write().await.unwrap();
        armed.disarm(End::Closed).send().await.unwrap();
    })
    .await;
}

#[tokio::test(start_paused = true)]
async fn an_arming_is_lost_when_the_link_stays_away() {
    local(async {
        let (device, _) = start("arming/away");
        let program = Client::connect(&device).await;
        let armed = program.motor().arm("bench").auto_ping().send().await;
        let armed = armed.unwrap();
        away_for(&program, 700 * MS).await;
        let e = lost(program.motor().write_enabled(true).write().await);
        assert_eq!(e.level(), "motor");
        lost(armed.check());
        drop(armed);
        let ArmState::Ended { end, .. } = state(&program).await else {
            panic!("the level is still armed");
        };
        assert_eq!(end.why, Ended::TimeOver);
    })
    .await;
}

#[tokio::test(start_paused = true)]
async fn the_next_call_says_when_and_why() {
    local(async {
        let (device, cut) = start("arming/why");
        let program = Client::connect(&device).await;
        let armed = program.motor().arm("bench").send().await.unwrap();
        cut.store(true, Ordering::Relaxed);
        sleep(700 * MS).await;

        // the device can't be asked, the clock says it
        let e = lost(program.motor().write_enabled(true).write().await);
        assert_eq!(e.level(), "motor");
        assert!((200 * MS..300 * MS).contains(&e.ago()), "{:?}", e.ago());
        let ArmingLoss::Silent { time } = e.why() else {
            panic!("{e:?}");
        };
        assert_eq!(*time, Millis::new(500));
        assert!(
            e.to_string().starts_with("the arming of motor was lost "),
            "{e}"
        );

        // the device can, and has a record
        cut.store(false, Ordering::Relaxed);
        let e = lost(armed.alive().await);
        let ArmingLoss::Ended(end) = e.why() else {
            panic!("{e:?}");
        };
        assert_eq!(end.why, Ended::TimeOver);

        // other levels and reads go on, and arming the level again opens it
        program.fan().write_on(true).write().await.unwrap();
        program.motor().read_enabled().read().await.unwrap();
        sleep(STOPPED).await;
        let again = program.motor().arm("bench").send().await.unwrap();
        program.motor().write_enabled(true).write().await.unwrap();
        // the old handle can't end the new arming
        drop(armed);
        sleep(10 * MS).await;
        again.alive().await.unwrap();
    })
    .await;
}

/// An end that is never sent is no word, and neither is a dropped handle: see also [an_end_says_how].
#[tokio::test(start_paused = true)]
async fn only_the_programs_word_closes_an_arming() {
    local(async {
        let (device, _) = start("arming/word");
        let program = Client::connect(&device).await;
        let armed = program.motor().arm("bench").send().await.unwrap();
        drop(armed.disarm(End::Closed));
        sleep(STOPPED).await;
        let ArmState::Ended { end, .. } = state(&program).await else {
            panic!("the level is still armed");
        };
        assert_eq!(end.why, Ended::Lost);
    })
    .await;
}

#[tokio::test(start_paused = true)]
async fn one_program_has_a_level() {
    local(async {
        let (device, _) = start("arming/one");
        let first = Client::connect(&device).await;
        let motor = first.motor().arm("first").send().await.unwrap();
        // another program is told who has it; the device serves one connection at a time
        first.cmd.disconnect().keep_streams().await.unwrap();
        let second = Client::connect(&device).await;
        let armed = second.motor().arm("second").send().await;
        let e = refused_at(armed, err_seq::HOLD_IN_USE);
        assert!(e.contains("first"), "{e}");
        second.cmd.disconnect().keep_streams().await.unwrap();
        first.cmd.reconnect().await.unwrap();
        motor.alive().await.unwrap();

        // each element is a level of its own, and the last one has no place
        let axis = first.axis(0).arm("first").send().await.unwrap();
        let _other = first.axis(1).arm("first").send().await.unwrap();
        let none = first.axis(2).arm("first").send().await;
        refused_at(none, err_seq::HOLD_LEVEL);

        let left = axis.disarm(End::Leave).send().await;
        refused_at(left, err_seq::HOLD_LEAVE);
        let fan = first.fan().arm("first").send().await.unwrap();
        fan.disarm(End::Leave).send().await.unwrap();
        let fan = first.fan().arming().read_state().read().await.unwrap();
        let ArmState::Ended { end, .. } = fan else {
            panic!("{fan:?} instead of an end");
        };
        assert_eq!((end.why, end.kept), (Ended::Left, true));
    })
    .await;
}

/// All armings of a program have one id: the device can't tell the end of the old one from that of the new one.
#[tokio::test(start_paused = true)]
async fn an_old_handle_ends_no_new_arming() {
    local(async {
        let (device, _) = start("arming/old_handle");
        let program = Client::connect(&device).await;
        let arm = || async {
            let armed = program.fan().arm("bench").time(Millis::new(400));
            armed.send().await.unwrap()
        };
        for blocking in [false, true] {
            let old = arm().await;
            sleep(STOPPED).await;
            lost(old.check());
            let new = arm().await;
            let end = old.disarm(End::Leave);
            lost(match blocking {
                true => end.blocking_send(),
                false => end.send().await,
            });
            let fan = program.fan().arming().read_state().read().await.unwrap();
            assert!(matches!(fan, ArmState::Armed { .. }), "{fan:?}");
            new.alive().await.unwrap();
            new.disarm(End::Closed).send().await.unwrap();
            sleep(STOPPED).await;
        }
    })
    .await;
}

#[tokio::test(start_paused = true)]
async fn the_device_cuts_the_time() {
    local(async {
        let (device, _) = start("arming/time");
        let program = Client::connect(&device).await;
        for (asked, granted) in [(1, 10), (200, 200), (1000, 1000), (60_000, 1000)] {
            let armed = program.motor().arm("bench").time(Millis::new(asked));
            let armed = armed.send().await.unwrap();
            assert_eq!(armed.time(), Millis::new(granted), "asked for {asked}");
            drop(armed);
            sleep(STOPPED).await;
        }
    })
    .await;
}

#[tokio::test(start_paused = true)]
async fn the_dynamic_client_arms() {
    local(async {
        let (device, _) = start("arming/dynamic");
        let client = Client::connect(&device).await;
        let root = api(&client).await;
        let motor = root.child("motor").unwrap();
        assert!(motor.arming().is_some());
        let armed = motor.prepare_arm(&client.cmd, "bench").unwrap();
        let armed = armed.send().await.unwrap();
        let enabled = motor.child("enabled").unwrap();
        let off = ValueOwned::Bool(false);
        enabled.write(&client.cmd, &off).await.unwrap();
        assert!(enabled.prepare_arm(&client.cmd, "bench").is_err());

        sleep(700 * MS).await;
        lost(enabled.write(&client.cmd, &off).await);
        lost(armed.check());
    })
    .await;
}

/// A client without the snapshot of `ww_arming` has the name of the trait and no definition.
#[tokio::test(start_paused = true)]
async fn a_level_whose_trait_is_only_named_is_armed() {
    local(async {
        let (device, _) = start("arming/named");
        let client = Client::connect(&device).await;
        let mut bundle = client.cmd.introspect().get().await.unwrap().unwrap();
        for location in &mut bundle.traits {
            if let ApiLevelLocationOwned::InLine { level, .. } = location
                && level.trait_name == "Arming"
            {
                *location = ApiLevelLocationOwned::SkippedFullVersion {
                    crate_idx: level.crate_idx,
                    trait_name: "Arming".into(),
                    signature: vec![],
                };
            }
        }
        let motor = DynResource::root(Arc::new(bundle)).child("motor").unwrap();
        assert!(motor.arming().is_none(), "there is nothing to look into");
        assert!(motor.can_arm());
        let armed = motor.prepare_arm(&client.cmd, "bench").unwrap();
        armed.send().await.unwrap().check().unwrap();
        assert!(!motor.child("enabled").unwrap().can_arm());
    })
    .await;
}

/// A device may have levels that no program arms: here the level lacks the trait.
#[tokio::test(start_paused = true)]
async fn a_level_without_the_trait_is_not_armed() {
    local(async {
        let (device, _) = start("arming/without");
        let client = Client::connect(&device).await;
        let axis = api(&client).await.child("axis").unwrap();
        let brake = axis.index(0).unwrap().child("brake").unwrap();
        assert!(brake.arming().is_none());
        let Some(Error::User(e)) = brake.prepare_arm(&client.cmd, "bench").err() else {
            panic!("the brake is armed with its axis");
        };
        assert!(e.contains("can't be armed"), "{e}");
    })
    .await;
}

#[tokio::test(start_paused = true)]
async fn a_level_is_armed_by_a_promise() {
    local(async {
        let (device, _) = start("arming/promise");
        let program = Client::connect(&device).await;
        let mut arming = program.motor().arm("bench").promise("motor");
        while arming.is_waiting() {
            sleep(MS).await;
        }
        let armed = arming.take_ready().expect("armed");
        armed.alive().await.unwrap();
    })
    .await;
}

/// The messages of a link, as a recording has them.
#[derive(Clone, Default)]
pub(crate) struct Recording(Arc<Mutex<Vec<Vec<u8>>>>);

impl Recording {
    pub(crate) fn messages(&self) -> Vec<Vec<u8>> {
        self.0.lock().unwrap().clone()
    }
}

impl Tap for Recording {
    fn wants_frames(&self) -> bool {
        false
    }

    fn session(&mut self, _: &Session<'_>) {}

    fn frame(&mut self, _: Dir, _: &[u8]) {}

    fn message(&mut self, _: Dir, _: u8, bytes: &[u8]) {
        self.0.lock().unwrap().push(bytes.to_vec());
    }

    fn link_event(&mut self, _: &LinkEvent<'_>) {}
}

/// The arguments of `request`, when it is call `item` of the trait in the motor.
pub(crate) fn motor_call(request: &[u8], item: u32) -> Option<Vec<u8>> {
    let request = RequestOwned::from_ww_bytes_owned(request).ok()?;
    match (request.path_kind, request.kind) {
        (PathKindOwned::Absolute { path }, RequestKindOwned::Call { args })
            if path == resource_path([0, 0, item]) =>
        {
            Some(args.0)
        }
        _ => None,
    }
}

#[tokio::test(start_paused = true)]
async fn an_arming_never_shows_its_id() {
    local(async {
        let (device, _) = start("arming/secret");
        let sent = Arc::new(Mutex::new(None));
        let secret = sent.clone();
        device.filter_requests(move |request| {
            if let Some(args) = motor_call(request, calls::ARM) {
                *secret.lock().unwrap() = args.first_chunk::<8>().copied();
            }
            false
        });
        let recording = Recording::default();
        let tap = recording.clone();
        let config = ClientConfig::new()
            .in_process_path(device.path())
            .resolver(tests_common::resolver())
            .tap(TapSource::new(move || Box::new(tap.clone())));
        let program = PreparedConnection::<Client>::new(config).connect().await;
        let program = program.unwrap();
        let armed = program.motor().arm("bench").send().await.unwrap();
        armed.alive().await.unwrap();
        let mut shown = vec![format!("{armed:?}")];
        assert!(shown[0].contains("motor"), "{shown:?}");
        sleep(700 * MS).await;
        let e = lost(armed.alive().await);
        shown.extend([format!("{e:?}"), e.to_string()]);
        shown.push(format!("{:?}", state(&program).await));
        sleep(STOPPED).await;
        let again = program.motor().arm("bench").send().await.unwrap();
        let twice = program.motor().arm("bench").send().await;
        shown.push(format!("{:?}", twice.expect_err("armed already")));
        again.disarm(End::Closed).send().await.unwrap();

        let id = sent.lock().unwrap().expect("the device was asked");
        assert_ne!(id, [0; 8]);
        let number = u64::from_le_bytes(id);
        for text in shown {
            let text = text.to_lowercase();
            for id in [
                format!("{number}"),
                format!("{number:x}"),
                format!("{id:?}"),
            ] {
                assert!(!text.contains(&id), "{text}");
            }
        }
        let recorded = recording.0.lock().unwrap();
        assert!(!recorded.iter().any(|m| m.windows(8).any(|at| at == id)));
        // the calls are there, with zeros in its place
        for (item, count) in [(calls::ARM, 2), (calls::PING, 1), (calls::DISARM, 1)] {
            let calls: Vec<_> = recorded
                .iter()
                .filter_map(|m| motor_call(m, item))
                .collect();
            assert!(calls.len() >= count, "{} of item {item}", calls.len());
            assert!(calls.iter().all(|args| args.starts_with(&[0; 8])));
        }
    })
    .await;
}

/// Call `item` of the trait in the motor, past the library's own handles.
fn raw_call(client: &Client, item: u32) -> PreparedCall<TailBytesOwned, Error> {
    let id = ArmId::from_random(A);
    let args = match item {
        calls::ARM => ArmArgsOwned {
            id,
            take: TakeOwned {
                time: None,
                who: "bench".into(),
            },
        }
        .to_ww_bytes_owned(),
        calls::PING => PingArgs { id }.to_ww_bytes_owned(),
        _ => DisarmArgs {
            id,
            how: End::Closed,
        }
        .to_ww_bytes_owned(),
    };
    let path = resource_path([0, 0, item]);
    client
        .cmd
        .prepare_call(PathKind::absolute(&path), Ok(args.unwrap()), "")
}

/// The device refuses such a call too, see `engine_tests`: here it never gets one.
#[tokio::test(start_paused = true)]
async fn arming_calls_that_run_later_are_not_sent() {
    local(async {
        let (device, _) = start("arming/later");
        let client = Client::connect(&device).await;
        let sent = Arc::new(Mutex::new(0));
        let count = sent.clone();
        device.filter_requests(move |_| {
            *count.lock().unwrap() += 1;
            false
        });
        for item in [calls::ARM, calls::PING, calls::DISARM] {
            let at = raw_call(&client, item).at(timed::AT_ONCE).call().await;
            refused_at(at, err_seq::ARM_AT_ONCE);
        }
        let several = (
            raw_call(&client, calls::ARM),
            raw_call(&client, calls::PING),
        );
        refused_at(several.multi_call().await, err_seq::ARM_AT_ONCE);
        assert_eq!(*sent.lock().unwrap(), 0, "nothing was sent");

        // the library's own handle runs as it arrives, whatever its commander does
        let later = Client {
            cmd: client.cmd.at(timed::AT_ONCE),
        };
        let armed = later.motor().arm("bench").send().await.unwrap();
        armed.alive().await.unwrap();
        armed.disarm(End::Closed).send().await.unwrap();
        assert!(*sent.lock().unwrap() >= 3);
    })
    .await;
}

/// Sends what `asking` sends, and gives up once the device got it: the answer never reaches the program. The link takes
/// nothing more to the device from then on.
async fn unanswered<T>(
    device: &TestDevice,
    cut: &AtomicBool,
    asking: impl Future<Output = Result<T, Error>>,
) {
    let arrived = Arc::new(Notify::new());
    let notify = arrived.clone();
    device.filter_requests(move |_| {
        notify.notify_one();
        false
    });
    tokio::select! {
        biased;
        () = arrived.notified() => cut.store(true, Ordering::Relaxed),
        _ = asking => panic!("answered first"),
    }
    device.filter_requests(|_| false);
}

/// The device did what it was asked, and the program doesn't know: it asks again.
#[tokio::test(start_paused = true)]
async fn lost_answers_are_repeated_safely() {
    local(async {
        let (device, cut) = start("arming/answers");
        let program = Client::connect(&device).await;
        unanswered(&device, &cut, program.motor().arm("bench").send()).await;
        // the word that the program gave up is lost too
        sleep(10 * MS).await;
        cut.store(false, Ordering::Relaxed);
        let ArmState::Armed { .. } = state(&program).await else {
            panic!("the device got the call");
        };
        let armed = program.motor().arm("bench").send().await.unwrap();
        armed.alive().await.unwrap();

        unanswered(&device, &cut, armed.disarm(End::Closed).send()).await;
        sleep(10 * MS).await;
        cut.store(false, Ordering::Relaxed);
        sleep(STOPPED).await;
        let ArmState::Ended { end, .. } = state(&program).await else {
            panic!("the device got the call");
        };
        assert_eq!(end.why, Ended::Closed);

        // where its next word arrives, it ends as lost what it may have, and changes no end that was
        unanswered(&device, &cut, program.motor().arm("bench").send()).await;
        cut.store(false, Ordering::Relaxed);
        sleep(STOPPED).await;
        let ArmState::Ended { end, .. } = state(&program).await else {
            panic!("nobody has the level");
        };
        assert_eq!(end.why, Ended::Lost);
        let armed = program.motor().arm("bench").send().await.unwrap();
        unanswered(&device, &cut, armed.disarm(End::Closed).send()).await;
        cut.store(false, Ordering::Relaxed);
        sleep(STOPPED).await;
        let ArmState::Ended { end, .. } = state(&program).await else {
            panic!("nobody has the level");
        };
        assert_eq!(end.why, Ended::Closed);
        program.motor().arm("bench").send().await.unwrap();
    })
    .await;
}

/// The value the device writes to the laser when its arming ends as `how`.
fn laser_after(how: End) -> Vec<String> {
    let mut device = Device::connected();
    device
        .ask(HOST_A, |seq| {
            requests::arm_for(seq, LASER, A, "bench", None)
        })
        .granted();
    device
        .ask(HOST_A, |seq| requests::disarm(seq, LASER, A, how))
        .done()
        .unwrap();
    device.ran()
}

/// The declared text, worked out on the host, is what the handler on the device gets.
#[tokio::test(start_paused = true)]
async fn a_declared_text_is_what_the_device_writes() {
    local(async {
        let (device, _) = start("arming/declared");
        let client = Client::connect(&device).await;
        let laser = api(&client).await.child("laser").unwrap();
        let declared = declared_safe(&laser).unwrap();
        for (event, how) in [
            (SafeEvent::Lost, End::Lost),
            (SafeEvent::Closed, End::Closed),
        ] {
            let safe = declared.iter().find(|safe| safe.event == event);
            let safe = safe.expect("the laser declares it");
            assert_eq!(safe.property.path(), "laser.power");
            let value = safe.value.as_ref().expect("the text says it");
            let percent = Percent::from_ww_bytes_owned(&value.bytes).unwrap();
            assert_eq!(
                laser_after(how),
                [format!("laser.power {}", percent.get())],
                "{}",
                safe.text
            );
        }
    })
    .await;
}
