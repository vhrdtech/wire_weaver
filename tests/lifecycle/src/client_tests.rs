//! What a client's hold does by itself: it feeds, goes on over a new connection, and says when and why it is lost.

use crate::server::{Server, api_impl};
use lifecycle_api::Voltage;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;
use tests_common::{Fate, TestDevice};
use tokio::time::sleep;
use wire_weaver_client::ww_self::ValueOwned;
use wire_weaver_client::{
    ClientConfig, Commander, DynResource, Error, Hold, HoldLoss, HoldLost, WwClient,
};
use ww_client_server::hold::{HoldEnd, HoldEvent, HoldRecordOwned, HoldStateOwned};
use ww_client_server::{PathKind, err_seq, resource_path};
use ww_si::Millis;

const MS: Duration = Duration::from_millis(1);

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

    /// The link goes away for `gap`, and comes back.
    async fn away_for(&self, gap: Duration) {
        let disconnect = self.cmd.disconnect();
        disconnect.keep_streams().await.expect("disconnect");
        sleep(gap).await;
        self.cmd.reconnect().await.expect("reconnect");
    }

    /// The last event at the motor, as the device tells it.
    async fn last_event(&self) -> HoldRecordOwned {
        let description = self.motor().hold("").describe().send().await.unwrap();
        assert!(description.holder.is_none(), "{description:?}");
        description.last.expect("something happened")
    }
}

/// A device with holds, and what makes it deaf to its host.
fn start(path: &str) -> (TestDevice, Arc<AtomicBool>) {
    let deaf = Arc::new(AtomicBool::new(false));
    let hears = deaf.clone();
    let device = tests_common::start_device_async_udp(
        path,
        Server::with_holds(),
        lifecycle_api::BENCH_FULL_GID,
        lifecycle_api::BENCH_WIRE_VERSION,
        tests_common::api!(api_impl),
        Box::new(move |_| {
            if hears.load(Ordering::Relaxed) {
                Fate::Drop
            } else {
                Fate::Deliver
            }
        }),
    );
    (device, deaf)
}

/// Runs a test on a `LocalSet`, where the device's task is.
async fn local(test: impl Future<Output = ()>) {
    tokio::task::LocalSet::new().run_until(test).await;
}

#[track_caller]
fn lost<T>(result: Result<T, Error>) -> HoldLost {
    match result {
        Err(Error::HoldLost(lost)) => *lost,
        Err(e) => panic!("{e:?} instead of a lost hold"),
        Ok(_) => panic!("the hold is not lost"),
    }
}

async fn is_held(hold: &Hold) -> bool {
    matches!(hold.feed().send().await, Ok(HoldStateOwned::Held))
}

#[tokio::test(start_paused = true)]
async fn the_client_feeds_by_itself() {
    local(async {
        let (device, _) = start("lifecycle/auto_feed");
        let client = Client::connect(&device).await;
        let hold = client.motor().hold("bench").auto_feed();
        let hold = hold.take().await.unwrap();
        // many times the hold time of 500 ms
        sleep(5000 * MS).await;
        hold.check().unwrap();
        assert!(is_held(&hold).await);
        client.motor().write_enabled(true).write().await.unwrap();
    })
    .await;
}

/// The device ends a hold after 500 ms, and a sign goes out every 125 ms.
#[tokio::test(start_paused = true)]
async fn two_signs_lost_on_the_link_end_no_hold() {
    local(async {
        let (device, deaf) = start("lifecycle/two_lost");
        let client = Client::connect(&device).await;
        let hold = client.motor().hold("bench").auto_feed();
        let hold = hold.take().await.unwrap();
        assert_eq!(hold.feed_every(), 125 * MS);
        for _ in 0..3 {
            // the signs at 125 and 250 ms don't arrive, the one at 375 ms does
            deaf.store(true, Ordering::Relaxed);
            sleep(350 * MS).await;
            deaf.store(false, Ordering::Relaxed);
            sleep(150 * MS).await;
            hold.check().unwrap();
        }
        let description = client.motor().hold("").describe().send().await.unwrap();
        assert_eq!(description.holder.as_deref(), Some("bench"));
        assert!(description.last.is_none(), "{description:?}");
    })
    .await;
}

#[tokio::test(start_paused = true)]
async fn a_hold_goes_on_over_a_new_connection() {
    local(async {
        let (device, _) = start("lifecycle/resume");
        let client = Client::connect(&device).await;
        let hold = client.motor().hold("bench").auto_feed();
        let hold = hold.take().await.unwrap();
        for _ in 0..3 {
            client.away_for(200 * MS).await;
            sleep(1000 * MS).await;
            hold.check().unwrap();
        }
        assert!(is_held(&hold).await);
        client.motor().write_enabled(true).write().await.unwrap();
        let state = hold.end(HoldEnd::Closed).send().await.unwrap();
        assert!(matches!(state, HoldStateOwned::Ended { .. }), "{state:?}");
    })
    .await;
}

#[tokio::test(start_paused = true)]
async fn a_hold_is_lost_when_the_link_stays_away() {
    local(async {
        let (device, _) = start("lifecycle/away");
        let client = Client::connect(&device).await;
        let hold = client.motor().hold("bench").auto_feed();
        let hold = hold.take().await.unwrap();
        client.away_for(700 * MS).await;
        let e = lost(client.motor().write_enabled(true).write().await);
        assert_eq!(e.level(), "motor");
        lost(hold.check());
        drop(hold);
        assert_eq!(client.last_event().await.event, HoldEvent::Lost);
    })
    .await;
}

#[tokio::test(start_paused = true)]
async fn the_next_call_says_when_and_why() {
    local(async {
        let (device, deaf) = start("lifecycle/why");
        let client = Client::connect(&device).await;
        let hold = client.motor().hold("bench").take().await.unwrap();
        deaf.store(true, Ordering::Relaxed);
        sleep(700 * MS).await;

        // the device can't be asked, the clock says it
        let e = lost(client.motor().write_enabled(true).write().await);
        assert_eq!(e.level(), "motor");
        assert!((200 * MS..300 * MS).contains(&e.ago()), "{:?}", e.ago());
        let HoldLoss::Silent { time } = e.why() else {
            panic!("{e:?}");
        };
        assert_eq!(*time, Millis::new(500));
        assert!(e.to_string().starts_with("the hold on motor was lost "));

        // the device can, and has a record
        deaf.store(false, Ordering::Relaxed);
        let e = lost(hold.alive().await);
        let HoldLoss::Ended(record) = e.why() else {
            panic!("{e:?}");
        };
        assert_eq!((record.event, &*record.who), (HoldEvent::Lost, "bench"));

        // other levels and reads go on, and taking the level again opens it
        client.led().write_on(true).write().await.unwrap();
        client.motor().read_enabled().read().await.unwrap();
        let again = client.motor().hold("bench").take().await.unwrap();
        client.motor().write_enabled(true).write().await.unwrap();
        // the old handle can't end the new hold
        drop(hold);
        sleep(10 * MS).await;
        assert!(is_held(&again).await);
    })
    .await;
}

#[tokio::test(start_paused = true)]
async fn only_the_programs_word_closes_a_hold() {
    local(async {
        let (device, _) = start("lifecycle/word");
        let client = Client::connect(&device).await;
        let hold = client.motor().hold("bench").take().await.unwrap();
        drop(hold);
        assert_eq!(client.last_event().await.event, HoldEvent::Lost);

        let hold = client.motor().hold("bench").take().await.unwrap();
        // an end that is never sent is no word
        drop(hold.end(HoldEnd::Closed));
        assert_eq!(client.last_event().await.event, HoldEvent::Lost);

        let hold = client.motor().hold("bench").take().await.unwrap();
        hold.end(HoldEnd::Closed).send().await.unwrap();
        assert_eq!(client.last_event().await.event, HoldEvent::Closed);
    })
    .await;
}

#[tokio::test(start_paused = true)]
async fn a_program_holds_a_level_once() {
    local(async {
        let (device, _) = start("lifecycle/twice");
        let client = Client::connect(&device).await;
        let hold = client.motor().hold("bench").take().await.unwrap();
        let twice = client.motor().hold("bench").take().await;
        assert!(matches!(twice, Err(Error::User(_))), "{twice:?}");
        let output = client.supply(1).hold("bench").take().await.unwrap();
        assert!(is_held(&hold).await && is_held(&output).await);

        // another program is told who has it
        client.cmd.disconnect().keep_streams().await.unwrap();
        let other = Client::connect(&device).await;
        let Err(Error::Common(e)) = other.motor().hold("other").take().await else {
            panic!("two programs hold the motor");
        };
        assert_eq!(e.to_remote().err_seq(), err_seq::HOLD_IN_USE);
        assert!(e.to_string().contains("bench"), "{e}");
    })
    .await;
}

#[tokio::test(start_paused = true)]
async fn held_writes_are_under_the_level() {
    local(async {
        let (device, _) = start("lifecycle/held_write");
        let client = Client::connect(&device).await;
        let hold = client.supply(1).hold("bench").take().await.unwrap();
        let zero = || Voltage::bounded(0);
        let write = client.supply(1).write_voltage(zero());
        let held = hold.held_write(write).unwrap();
        assert_eq!(held.path, resource_path([0]));
        let elsewhere = hold.held_write(client.supply(0).write_voltage(zero()));
        assert!(matches!(elsewhere, Err(Error::User(_))), "{elsewhere:?}");
    })
    .await;
}

#[tokio::test(start_paused = true)]
async fn the_dynamic_client_holds() {
    local(async {
        let (device, _) = start("lifecycle/dynamic");
        let client = Client::connect(&device).await;
        let bundle = client.cmd.introspect().get().await.unwrap().unwrap();
        let motor = DynResource::root(Arc::new(bundle)).child("motor").unwrap();
        let hold = motor.prepare_hold(&client.cmd, "bench").unwrap();
        let hold = hold.take().await.unwrap();
        let enabled = motor.child("enabled").unwrap();
        let off = ValueOwned::Bool(false);
        let held = enabled.held_write(&client.cmd, &hold, &off).unwrap();
        assert_eq!(held.path, resource_path([0]));
        assert!(enabled.prepare_hold(&client.cmd, "bench").is_err());

        sleep(700 * MS).await;
        lost(enabled.write(&client.cmd, &off).await);
    })
    .await;
}

/// All holds of a program have one token: the device can't tell the end of the old one from that of the new one.
#[tokio::test(start_paused = true)]
async fn an_old_handle_ends_no_new_hold() {
    local(async {
        let (device, _) = start("lifecycle/old_handle");
        let client = Client::connect(&device).await;
        let old = client.motor().hold("bench").take().await.unwrap();
        sleep(700 * MS).await;
        lost(old.check());
        let new = client.motor().hold("bench").take().await.unwrap();
        lost(old.end(HoldEnd::Closed).send().await);
        assert!(is_held(&new).await);
        new.end(HoldEnd::Closed).send().await.unwrap();
    })
    .await;
}

#[tokio::test(start_paused = true)]
async fn a_hold_is_taken_by_a_promise() {
    local(async {
        let (device, _) = start("lifecycle/promise");
        let client = Client::connect(&device).await;
        let mut taking = client.motor().hold("bench").take_promise("motor");
        while taking.is_waiting() {
            sleep(MS).await;
        }
        let hold = taking.take_ready().expect("taken");
        assert!(is_held(&hold).await);
    })
    .await;
}

#[tokio::test(start_paused = true)]
async fn a_hold_never_shows_its_token() {
    local(async {
        let (device, _) = start("lifecycle/token");
        let client = Client::connect(&device).await;
        let path = resource_path([0]);
        let hold = client.cmd.prepare_hold(PathKind::absolute(&path), "bench");
        let shown = format!("{:?}", hold.take().await.unwrap());
        assert!(shown.contains("motor"), "{shown}");
        assert!(!shown.to_lowercase().contains("token"), "{shown}");
    })
    .await;
}
