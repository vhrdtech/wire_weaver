//! A generated client commits `#[staged]` values of a module that is loaded again, or whose device restarts (SRV-129).

use std::sync::{Arc, Mutex};

use wire_weaver_client::{Error, MountView};
use ww_si::Fixed;

use super::{clients, connect, hash_of, wait_presence};
use crate::modules::Loaded;
use crate::staged::{Applied, Stage};
use crate::tv::{Control, start};

fn stage() -> (Loaded, Applied) {
    let applied = Applied::default();
    (
        Loaded::Stage(Box::new(Stage::linked(applied.clone()))),
        applied,
    )
}

/// Load the stage and wait until `view` knows it: the count of its loads.
async fn load(control: &Mutex<Control>, view: &MountView, old: Option<u8>) -> (Applied, u8) {
    let (module, applied) = stage();
    control.lock().unwrap().next = Some(Some(module));
    let mut status = view.status();
    let up = status
        .wait_for(|p| hash_of(p).is_some() && load_of(p) != old)
        .await
        .unwrap();
    let load = load_of(&up).expect("the slot counts its loads");
    (applied, load)
}

fn load_of(presence: &wire_weaver::ww_api::mount::MountPresenceOwned) -> Option<u8> {
    match presence {
        wire_weaver::ww_api::mount::MountPresenceOwned::Up { load, .. } => load.map(|load| load.0),
        _ => None,
    }
}

fn is_lost(answer: &Result<(), Error>) -> bool {
    matches!(answer, Err(Error::StagedLost { values, .. }) if values == &["voltage"])
}

/// What was staged before a reload is lost and named; what is staged after it is applied, whole and once.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_reload_loses_staged_values_and_says_so() {
    let control = Arc::new(Mutex::new(Control::default()));
    let device = start("mount_module/staged", control.clone());
    let tv = connect(&device).await;
    let line = clients::staged::Client::client_line();
    let view = tv.hub().unwrap().view_for(&line).await.unwrap();
    let (first, loaded) = load(&control, &view, None).await;
    let stage = clients::staged::Client::on_mount(&view).unwrap();
    let voltage = |mv| stage.write_voltage(Fixed::new(mv)).write();

    voltage(1000).await.unwrap();
    assert!(first.lock().unwrap().is_empty(), "it waits for the commit");
    stage.commit_staged().commit().await.unwrap();
    assert_eq!(*first.lock().unwrap(), [1000]);

    voltage(2000).await.unwrap();
    let (second, _) = load(&control, &view, Some(loaded)).await;
    let answer = stage.commit_staged().commit().await;
    assert!(is_lost(&answer), "{answer:?}");
    assert_eq!(*first.lock().unwrap(), [1000]);
    assert!(second.lock().unwrap().is_empty());

    voltage(3000).await.unwrap();
    stage.commit_staged().commit().await.unwrap();
    assert_eq!(*second.lock().unwrap(), [3000]);
    assert_eq!(stage.read_voltage().read().await.unwrap().get(), 3000);
}

/// The device restarts with the same module in its slot: the count of its loads is the one the value was staged in, and
/// the value is gone.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_restart_loses_staged_values_and_says_so() {
    let control = Arc::new(Mutex::new(Control::default()));
    let device = start("mount_module/staged_restart", control.clone());
    let tv = connect(&device).await;
    let line = clients::staged::Client::client_line();
    let view = tv.hub().unwrap().view_for(&line).await.unwrap();
    let (first, loaded) = load(&control, &view, None).await;
    let stage = clients::staged::Client::on_mount(&view).unwrap();
    let voltage = |mv| stage.write_voltage(Fixed::new(mv)).write();
    voltage(1000).await.unwrap();

    let disconnect = tv.cmd.disconnect();
    disconnect.keep_streams().await.expect("disconnected");
    drop(device);
    let (module, second) = self::stage();
    let control = Arc::new(Mutex::new(Control {
        next: Some(Some(module)),
        ..Control::default()
    }));
    let _device = start("mount_module/staged_restart", control.clone());
    tv.cmd.reconnect().await.expect("the device is back");
    wait_presence(&tv, true).await;
    let presence = tv.hub().unwrap().presence().read().await.unwrap();
    assert_eq!(load_of(&presence), Some(loaded), "nothing tells them apart");

    let answer = stage.commit_staged().commit().await;
    assert!(is_lost(&answer), "{answer:?}");
    assert!(first.lock().unwrap().is_empty());
    assert!(second.lock().unwrap().is_empty());

    // the view refuses requests until it has learned the API again
    view.learn().await.unwrap();
    voltage(3000).await.unwrap();
    stage.commit_staged().commit().await.unwrap();
    assert_eq!(*second.lock().unwrap(), [3000]);
}
