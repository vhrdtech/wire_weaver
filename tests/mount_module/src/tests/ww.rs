//! `ww call` into a mount slot (TOOL-41): what is mounted there runs, through the slot and by the mounted API's types.

use wire_weaver_cli::cmd::call::call;
use wire_weaver_client::{ClientConfig, DynClient};

use super::*;

/// The TV as `ww` reaches it: by its introspection data alone.
async fn ww(device: &tests_common::TestDevice) -> DynClient {
    let config = ClientConfig::default().in_process_path(device.path());
    DynClient::from_config(config.resolver(tests_common::resolver()))
        .connect()
        .await
        .expect("connect")
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn ww_calls_what_is_mounted() {
    let control = Arc::new(Mutex::new(Control::default()));
    let device = start("mount_module/ww_call", control.clone());
    let ww = ww(&device).await;
    let empty = call(&ww, "hub.add(2, 3)").await.unwrap_err();
    let empty = format!("{empty:#}");
    assert!(empty.contains("nothing is mounted there"), "{empty}");

    reload::load(&control, hub_module().0).await;
    assert_eq!(call(&ww, "hub.add(2, 3)").await.unwrap(), "5");
    assert_eq!(call(&ww, "hub.api.lamp.toggle").await.unwrap(), "true");
    assert_eq!(call(&ww, "hub.lamp.on").await.unwrap(), "true");
    // the slot's own item and the device's
    assert!(call(&ww, "hub.presence").await.unwrap().contains("Up"));
    assert_eq!(call(&ww, "mute").await.unwrap(), "()");

    // another module: its own types, and the items of the one before are gone
    reload::load(&control, Loaded::Model(Box::new(model::module().0))).await;
    assert_eq!(call(&ww, "hub.duty_limit = 42").await.unwrap(), "()");
    let duty = call(&ww, "hub.duty_limit").await.unwrap();
    assert!(duty.contains("42"), "{duty}");
    assert!(call(&ww, "hub.add(2, 3)").await.is_err());
}

/// Its ids count from the root of the mounted API: on the device's own link they name another item, here the `mute` of
/// the TV around the slot.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_mounted_resource_is_refused_on_the_devices_own_link() {
    let control = Arc::new(Mutex::new(Control::default()));
    let device = start("mount_module/ww_own_link", control.clone());
    let ww = ww(&device).await;
    reload::load(&control, Loaded::Tv(Box::new(TvModule::linked()))).await;
    let bundle = ww.device_introspect().unwrap().api_bundle.clone();
    let walked = DynResource::root(bundle)
        .walk_mounted(ww.cmd(), "hub.mute")
        .await
        .unwrap();
    let refused = walked.resource.call(ww.cmd(), &[]).await.unwrap_err();
    assert!(refused.to_string().contains("mount slot"), "{refused}");
    let through = walked.cmd(ww.cmd());
    walked.resource.call(through, &[]).await.unwrap();
}
