//! `ww call` through the forwarder: what the hub process serves runs, by the hub's types, and never an item of the TV.

use super::*;
use wire_weaver_cli::cmd::call::call;

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn ww_calls_the_hub_through_the_tv() {
    let socket = socket_path("ww-call");
    let tv = TvProcess::start("mounts/forwarder/ww-call");
    let ww = tv.client().await;
    tv.mount_hub(&socket);
    let empty = call(&ww, "hub.add(2, 3)").await.unwrap_err();
    let empty = format!("{empty:#}");
    assert!(empty.contains("nothing is mounted there"), "{empty}");

    let hub = HubProcess::start(&socket);
    tv.hub_up(true).await;
    assert_eq!(call(&ww, "hub.add(2, 3)").await.unwrap(), "5");
    assert_eq!(hub.hung.2.lock().unwrap().len(), 1, "it ran in the hub");
    assert_eq!(call(&ww, "hub.lamp.toggle").await.unwrap(), "true");
    assert_eq!(call(&ww, "hub.api.lamp.on").await.unwrap(), "true");
    // the slot's own item
    assert!(call(&ww, "hub.presence").await.unwrap().contains("Up"));
    hub.stop().await;
}
