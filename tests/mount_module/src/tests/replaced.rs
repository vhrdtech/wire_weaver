//! What a program does when the module is replaced while its call is on its way: the code of `docs/advanced/mounts.md`.

use wire_weaver_client::MountView;

use super::clients::hub::Client as HubClient;
use super::*;

// --8<-- [start:switch_lamp]
/// Switches the hub's lamp, also when the module in the slot was replaced meanwhile.
async fn switch_lamp(view: &MountView, hub: &HubClient) -> Result<bool, Error> {
    match hub.lamp().toggle().call().await {
        // nothing ran: the call was built for the API that was there before
        Err(Error::MountChanged { .. }) => {}
        answer => return answer,
    }
    // reads which API is there now, or waits for the view that does so already
    view.learn().await?;
    // built anew: `IncompatibleResource` when the API there now has no such lamp
    hub.lamp().toggle().call().await
}
// --8<-- [end:switch_lamp]

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_program_calls_again_what_the_new_module_has() {
    let control = Arc::new(Mutex::new(Control::default()));
    let device = start("mount_module/replaced", control.clone());
    let tv = connect(&device).await;
    reload::load(&control, hub_module().0).await;
    let slot = tv.hub().unwrap();
    let view = slot.view_for(&HubClient::client_line()).await.unwrap();
    let hub = HubClient::on_mount(&view).unwrap();
    assert!(switch_lamp(&view, &hub).await.unwrap());

    // the TV has no lamp of its own, and never runs the call
    control.lock().unwrap().overtake = Some(Loaded::Tv(Box::new(TvModule::linked())));
    let other = switch_lamp(&view, &hub).await;
    assert!(control.lock().unwrap().overtake.is_none(), "it was sent");
    assert!(
        matches!(other, Err(Error::IncompatibleResource { .. })),
        "{other:?}"
    );

    // the hub is back, its lamp off: the same client calls it, once the view has seen it
    reload::load(&control, hub_module().0).await;
    view.learn().await.unwrap();
    assert!(switch_lamp(&view, &hub).await.unwrap());
}
