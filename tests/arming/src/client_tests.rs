//! Programs that arm a level straight on the device, on tokio's paused clock.

use crate::live::{Client, local, start};
use std::sync::atomic::Ordering;
use std::time::Duration;
use tokio::time::sleep;
use wire_weaver_client::{ArmingLoss, ArmingLost, Error};
use ww_arming::{ArmState, End, Ended, Steps};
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
