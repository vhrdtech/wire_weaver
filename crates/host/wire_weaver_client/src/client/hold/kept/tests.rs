//! A program that pings by itself, and a device whose answers take a while, on tokio's paused clock.

use super::*;
use crate::{Armed, Commander};
use tokio::sync::mpsc;
use wire_weaver::shrink_wrap::{DeserializeShrinkWrapOwned, SerializeShrinkWrapOwned, UNib32};
use ww_arming::{Granted, NotArmed, calls};
use ww_client_server::{PathKind, RequestOwned, resource_path};

/// The time the device grants.
const TIME: Duration = Duration::from_millis(500);
/// How long it takes to answer: longer than a quarter of [TIME].
const LATE: Duration = Duration::from_millis(200);

/// The method of the trait `Arming` that a request calls.
fn method(request: &[u8]) -> u32 {
    let request = RequestOwned::from_ww_bytes_owned(request).unwrap();
    let PathKindOwned::Absolute { path } = request.path_kind else {
        panic!("a level is armed by its path");
    };
    path.last().expect("a method").get().0
}

/// What a device says that has the level armed.
fn answer(method: u32) -> Vec<u8> {
    if method == calls::ARM {
        let granted = Granted {
            time: Millis::new(UNib32(500)),
            keeps_going: false,
        };
        return granted.to_ww_bytes_owned().unwrap();
    }
    let done: Result<(), NotArmed> = Ok(());
    done.to_ww_bytes_owned().unwrap()
}

/// A level armed on a device that answers each call after [LATE], and the calls that reach the device from then on.
async fn armed() -> (Armed, Arc<Mutex<Vec<u32>>>) {
    let (tx, mut commands) = mpsc::channel(8);
    let seen = Arc::new(Mutex::new(vec![]));
    let calls = seen.clone();
    tokio::spawn(async move {
        while let Some(command) = commands.recv().await {
            let Command::SendMessage { bytes, done_tx, .. } = command else {
                continue;
            };
            let method = method(&bytes);
            calls.locked().push(method);
            let Some((done, _)) = done_tx else {
                continue;
            };
            tokio::spawn(async move {
                tokio::time::sleep(LATE).await;
                // nobody may wait for it any more
                _ = done.send(Ok(answer(method)));
            });
        }
    });
    let path = resource_path([0]);
    let commander = Commander::new(tx);
    let arm = commander.prepare_arm(PathKind::absolute(&path), UNib32(0), "bench");
    let armed = arm.send().await.expect("granted");
    assert_eq!(std::mem::take(&mut *seen.locked()), [calls::ARM]);
    (armed, seen)
}

#[tokio::test(start_paused = true)]
async fn an_answer_that_comes_after_the_next_ping_counts() {
    let (armed, seen) = armed().await;
    for _ in 0..20 {
        armed.alive().await.expect("each ping is answered");
    }
    assert!(seen.locked().iter().all(|call| *call == calls::PING));
}

/// The device may have the level armed for longer than the program thinks: a ping would keep the output on for a program
/// that gave it up.
#[tokio::test(start_paused = true)]
async fn no_ping_follows_a_loss_the_program_knows() {
    let (armed, seen) = armed().await;
    armed.alive().await.expect("armed");
    tokio::time::sleep(TIME + LATE).await;
    armed.check().expect_err("no ping for longer than the time");
    seen.locked().clear();
    for _ in 0..5 {
        armed.alive().await.expect_err("it stays lost");
    }
    let calls = seen.locked().clone();
    assert!(!calls.is_empty(), "the device hears of the end");
    assert!(calls.iter().all(|call| *call == calls::DISARM), "{calls:?}");
}
