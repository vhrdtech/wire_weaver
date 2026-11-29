//! What the book shows of the dissector, checked against `docs/generated/dissector/`: what the example program
//! prints, and the `ww` transcript, the text `ww` prints, from the same device served in process.

use dissector::Dissector;
use tokio::sync::oneshot;
use wire_weaver_cli::cmd::call::call;
use wire_weaver_client::{ClientConfig, DynClient, in_process};

/// The URL a reader's simulated device serves at: `dissector_sim`'s default.
const SIM_URL: &str = "ws://127.0.0.1:8081/ww";

/// Runs `test` against a simulated dissector that just started, served at `path`.
async fn with_device<F: Future<Output = ()>>(path: &str, test: impl FnOnce() -> F) {
    let local = tokio::task::LocalSet::new();
    let (stop_tx, stop_rx) = oneshot::channel::<()>();
    let incoming = in_process::ws_device(path);
    let device = local.spawn_local(dissector::simulated(incoming, async {
        _ = stop_rx.await;
    }));
    local
        .run_until(async {
            test().await;
            _ = stop_tx.send(());
            device.await.expect("the device runs to its stop");
        })
        .await;
}

/// What `dissector_flows` prints.
#[tokio::test(start_paused = true)]
async fn book_output_flows() {
    const PATH: &str = "dissector/book_flows";
    with_device(PATH, || async {
        let device = Dissector::config(|c| c.in_process_path(PATH.to_owned()).no_ww_usb())
            .connect()
            .await
            .expect("connects");
        let mut out = Vec::new();
        crate::flows_example::run(&device, &mut out)
            .await
            .expect("runs");
        let printed = String::from_utf8(out).expect("prints text");
        book_outputs::check(
            "dissector/flows.txt",
            &format!("$ cargo run -p dissector --example dissector_flows\n{printed}"),
        );
    })
    .await;
}

/// `ww call` with a key in a path: a flow's key, a flow by its key, and a detector by its name.
#[tokio::test(start_paused = true)]
async fn book_output_call_keys() {
    const PATH: &str = "dissector/book_call_keys";
    with_device(PATH, || async {
        let config = ClientConfig::new()
            .in_process_path(PATH.to_owned())
            .no_ww_usb();
        let dev = DynClient::from_config(config)
            .connect()
            .await
            .expect("connects");
        let web = "flow[FlowKey { proto: Proto::Tcp, src: Endpoint { addr: [10, 0, 0, 1], port: Port(50000) }, \
                   dst: Endpoint { addr: [10, 0, 0, 2], port: Port(443) }, first_seen: Point { coord: 100 } }]";
        let mut transcript = String::new();
        for what in [
            "flow_keys.key[0]".to_owned(),
            format!("{web}.bytes"),
            "detector[DetectorName(\"uplink\")]".to_owned(),
        ] {
            let printed = match call(&dev, &what).await {
                Ok(printed) => printed,
                Err(e) => format!("Error: {e:?}"),
            };
            transcript.push_str(&format!("$ ww --websocket {SIM_URL} call '{what}'\n{printed}\n"));
        }
        book_outputs::check("dissector/call_keys.txt", &transcript);
    })
    .await;
}
