use std::time::Duration;

use wire_weaver_client::follow::{Bus, Follow, FollowError, usb_match};
use wire_weaver_client::{UsbId, UsbMatch};

use crate::{BootTarget, LOADER_PID, LOADER_VID, Loader, Mode, SimDevice, app_version, connect};

/// The whole CLT-21 sequence with an updater the client knows nothing of: app v1 → reboot(Updater) → the updater
/// under the same serial, found by its USB ids → v2 written → app v2 under the same serial.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn update_through_an_updater() {
    let _ = tracing_subscriber::fmt::try_init();
    let mut dev = SimDevice::start("L0ADER1", "sim node", Loader::with_app(1));
    assert_eq!(dev.booted().await, Mode::App(1));

    // the host knows the device by its serial number from listing it, before anything else
    let mut bus = dev.bus();
    let serial = {
        let listed = bus.list().await.unwrap();
        assert_eq!(listed.len(), 1);
        assert!(listed[0].api.is_some());
        listed[0].serials[0].clone()
    };

    let app = connect(&serial).await;
    assert_eq!(app_version(&app).await, 1);
    // --8<-- [start:reboot]
    app.boot().reboot(BootTarget::Updater).call().await.unwrap();
    drop(app);
    // --8<-- [end:reboot]

    // --8<-- [start:update]
    let follow = Follow::new(&serial);
    let timeout = Duration::from_secs(10);
    let found = follow
        .back(
            &mut bus,
            timeout,
            "no loader",
            usb_match(UsbMatch::id(UsbId::new(LOADER_VID, LOADER_PID))),
        )
        .await
        .unwrap();
    let loader = bus.open(&found).expect("the loader is there");
    loader.write(2);
    loader.boot();
    let back = follow.back_in_wire_weaver(&mut bus, timeout).await.unwrap();
    // --8<-- [end:update]
    assert_eq!(back.serials, std::slice::from_ref(&serial));
    assert_eq!(back.api.as_ref().unwrap().gid, "follow_reboot_api");
    assert_eq!(dev.booted().await, Mode::Updater);
    assert_eq!(dev.booted().await, Mode::App(2));

    let app = connect(&serial).await;
    assert_eq!(app_version(&app).await, 2);
}

/// A device that reboots into the app instead of the updater (old firmware ignoring the target, a typo in the host)
/// is reported with what is there instead.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn no_updater_reports_what_is_there() {
    let mut dev = SimDevice::start("NOUPD", "sim node", Loader::with_app(1));
    assert_eq!(dev.booted().await, Mode::App(1));
    let mut bus = dev.bus();
    let err = Follow::new(&dev.serial)
        .back(
            &mut bus,
            Duration::from_millis(300),
            "no loader",
            usb_match(UsbMatch::id(UsbId::new(LOADER_VID, LOADER_PID))),
        )
        .await
        .unwrap_err();
    assert!(
        matches!(
            err,
            FollowError::Timeout {
                what: "no loader",
                ..
            }
        ),
        "{err}"
    );
    let msg = err.to_string();
    assert!(msg.contains("no loader within"), "{msg}");
    assert!(msg.contains("api=follow_reboot_api@0.1.0"), "{msg}");
}

/// After the reboot request the updater stays on the bus for its delay: `left` waits until it is gone.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn left_waits_out_the_updater() {
    let loader = Loader::default();
    let mut dev = SimDevice::start("EMPTY", "sim node", loader.clone());
    assert_eq!(dev.booted().await, Mode::Updater, "nothing to boot");
    let mut bus = dev.bus();
    let follow = Follow::new(&dev.serial);
    let in_loader = usb_match(UsbMatch::id(UsbId::new(LOADER_VID, LOADER_PID)));
    loader.write(3);
    loader.boot();
    assert!(
        follow
            .left(&mut bus, Duration::from_secs(2), &in_loader)
            .await
            .unwrap()
    );
    assert!(
        !bus.list().await.unwrap().iter().any(&in_loader),
        "the loader is gone"
    );
    assert_eq!(dev.booted().await, Mode::App(3));
}

/// Rebooting the app into itself: `gone` tells the old run from the new one.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn follow_reboot_into_the_same_app() {
    let mut dev = SimDevice::start("SAME1", "sim node", Loader::with_app(5));
    assert_eq!(dev.booted().await, Mode::App(5));
    let mut bus = dev.bus();
    let app = connect(&dev.serial).await;
    app.boot().reboot(BootTarget::App).call().await.unwrap();
    drop(app);
    let follow = Follow::new(dev.serial.to_lowercase());
    follow.gone(&mut bus, Duration::from_secs(2)).await.unwrap();
    let back = follow
        .back_in_wire_weaver(&mut bus, Duration::from_secs(2))
        .await
        .unwrap();
    assert_eq!(back.serials, [dev.serial.clone()]);
    assert_eq!(dev.booted().await, Mode::App(5));
    let app = connect(&dev.serial).await;
    assert_eq!(app_version(&app).await, 5);
}
