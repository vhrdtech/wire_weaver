//! What the book shows of the bench supply, checked against `docs/generated/bench_supply/`: what the example
//! programs print, and the `ww` transcripts, the text `ww` prints, from the same device served in process.

use std::cell::Cell;
use std::rc::Rc;
use std::time::Duration;

use tokio::sync::oneshot;
use wire_weaver_cli::cmd::call::call;
use wire_weaver_cli::cmd::introspect::{IntrospectView, render};
use wire_weaver_client::{DynClient, in_process};

/// The URL a reader's simulated device serves at: `bench_supply_sim`'s default.
const SIM_URL: &str = "ws://127.0.0.1:8081/ww";

/// Runs `test` against a simulated bench supply at `path`, through the dynamic client `ww` and Python use.
async fn with_dyn_device<F: Future<Output = ()>>(path: &str, test: impl FnOnce(DynClient) -> F) {
    let local = tokio::task::LocalSet::new();
    let (stop_tx, stop_rx) = oneshot::channel::<()>();
    let incoming = in_process::ws_device(path);
    let device = local.spawn_local(bench_supply::simulated(incoming, async {
        _ = stop_rx.await;
    }));
    local
        .run_until(async {
            let config = wire_weaver_client::ClientConfig::new()
                .in_process_path(path.to_owned())
                .no_ww_usb();
            let host = DynClient::from_config(config)
                .connect()
                .await
                .expect("connects");
            test(host).await;
            _ = stop_tx.send(());
            device.await.expect("the device runs to its stop");
        })
        .await;
}

/// What `bench_supply_errors` prints against a simulated device that just started.
#[tokio::test(start_paused = true)]
async fn book_output_errors() {
    let printed = Rc::new(Cell::new(Vec::new()));
    let sink = printed.clone();
    crate::with_device("bench_supply/book_errors", |device| async move {
        let mut out = Vec::new();
        crate::errors_example::run(&device, &mut out)
            .await
            .expect("runs");
        sink.set(out);
    })
    .await;
    let printed = String::from_utf8(printed.take()).expect("prints text");
    book_outputs::check(
        "bench_supply/errors.txt",
        &format!("$ cargo run -p bench_supply --example bench_supply_errors\n{printed}"),
    );
}

/// What `bench_supply_arguments` prints against a simulated device that just started.
#[tokio::test(start_paused = true)]
async fn book_output_arguments() {
    let printed = Rc::new(Cell::new(Vec::new()));
    let sink = printed.clone();
    crate::with_device("bench_supply/book_arguments", |device| async move {
        let mut out = Vec::new();
        crate::arguments_example::run(&device, &mut out)
            .await
            .expect("runs");
        sink.set(out);
    })
    .await;
    let printed = String::from_utf8(printed.take()).expect("prints text");
    book_outputs::check(
        "bench_supply/arguments.txt",
        &format!("$ cargo run -p bench_supply --example bench_supply_arguments\n{printed}"),
    );
}

/// What `bench_supply_constants` prints against a simulated device that just started.
#[tokio::test(start_paused = true)]
async fn book_output_constants() {
    let printed = Rc::new(Cell::new(Vec::new()));
    let sink = printed.clone();
    crate::with_device("bench_supply/book_constants", |device| async move {
        let mut out = Vec::new();
        crate::constants_example::run(&device, &mut out)
            .await
            .expect("runs");
        sink.set(out);
    })
    .await;
    let printed = String::from_utf8(printed.take()).expect("prints text");
    book_outputs::check(
        "bench_supply/constants.txt",
        &format!("$ cargo run -p bench_supply --example bench_supply_constants\n{printed}"),
    );
}

/// What `bench_supply_multi` prints against a simulated device that just started.
#[tokio::test(start_paused = true)]
async fn book_output_multi() {
    let printed = Rc::new(Cell::new(Vec::new()));
    let sink = printed.clone();
    crate::with_device("bench_supply/book_multi", |device| async move {
        let mut out = Vec::new();
        crate::multi_example::run(&device, &mut out)
            .await
            .expect("runs");
        sink.set(out);
    })
    .await;
    let printed = String::from_utf8(printed.take()).expect("prints text");
    book_outputs::check(
        "bench_supply/multi.txt",
        &format!("$ cargo run -p bench_supply --example bench_supply_multi\n{printed}"),
    );
}

/// What `bench_supply_dump` prints: every property of the device, from its introspection data alone.
#[tokio::test(start_paused = true)]
async fn book_output_dump() {
    // the page shows how long ago the device started: connecting takes longer where the API isn't cached yet
    let connected = tokio::time::Instant::now() + Duration::from_secs(1);
    with_dyn_device("bench_supply/book_dump", |dev| async move {
        tokio::time::sleep_until(connected).await;
        let mut out = Vec::new();
        crate::dump_example::run(&dev, &mut out)
            .await
            .expect("runs");
        let printed = String::from_utf8(out).expect("prints text");
        book_outputs::check(
            "bench_supply/dump.txt",
            &format!("$ cargo run -p bench_supply --example bench_supply_dump\n{printed}"),
        );
    })
    .await;
}

/// What `bench_supply_json` prints: a rating in the forms of `ww_json`.
#[tokio::test(start_paused = true)]
async fn book_output_json() {
    with_dyn_device("bench_supply/book_json", |dev| async move {
        let mut out = Vec::new();
        crate::json_example::run(&dev, &mut out)
            .await
            .expect("runs");
        let printed = String::from_utf8(out).expect("prints text");
        book_outputs::check(
            "bench_supply/json.txt",
            &format!("$ cargo run -p bench_supply --example bench_supply_json\n{printed}"),
        );
    })
    .await;
}

/// `ww call` with the flattened struct's fields as arguments, and with a trailing argument left out.
#[tokio::test(start_paused = true)]
async fn book_output_call_arguments() {
    with_dyn_device("bench_supply/book_call_arguments", |dev| async move {
        let transcript = transcript(
            &dev,
            &[
                "'channel[0].set_limits(5000, 1000)'",
                "'channel[0].reset'",
                "'channel[0].voltage_limit'",
                "'channel[0].reset(true)'",
                "'channel[0].voltage_limit'",
            ],
        )
        .await;
        book_outputs::check("bench_supply/call_arguments.txt", &transcript);
    })
    .await;
}

/// `ww call` on a constant of the root and one of a channel.
#[tokio::test(start_paused = true)]
async fn book_output_call_constants() {
    with_dyn_device("bench_supply/book_call_constants", |dev| async move {
        let transcript = transcript(&dev, &["SERIAL", "'channel[1].RATING'"]).await;
        book_outputs::check("bench_supply/call_constants.txt", &transcript);
    })
    .await;
}

/// The transcript of `ww call` on each of `calls`, quoted as a shell takes them.
async fn transcript(dev: &DynClient, calls: &[&str]) -> String {
    let mut transcript = String::new();
    for what in calls {
        let printed = match call(dev, what.trim_matches('\'')).await {
            Ok(printed) => printed,
            Err(e) => format!("Error: {e:?}"),
        };
        transcript.push_str(&format!(
            "$ ww --websocket {SIM_URL} call {what}\n{printed}\n"
        ));
    }
    transcript
}

/// `ww introspect -d` of the bench supply.
#[tokio::test(start_paused = true)]
async fn book_output_introspect() {
    console::set_colors_enabled(false);
    with_dyn_device("bench_supply/book_introspect", |dev| async move {
        let view = IntrospectView {
            skip_docs: true,
            ..IntrospectView::default()
        };
        let tree = render(&dev, view).await.expect("renders");
        book_outputs::check(
            "bench_supply/introspect.txt",
            &format!("$ ww --websocket {SIM_URL} introspect -d\n{tree}"),
        );
    })
    .await;
}

/// `ww call` on a refusal: the device's own error and a common error, each as the `ww` binary prints it.
#[tokio::test(start_paused = true)]
async fn book_output_call_errors() {
    with_dyn_device("bench_supply/book_call", |dev| async move {
        let transcript = transcript(
            &dev,
            &[
                "'channel[0].set_output(true)'",
                "'channel[0].voltage_limit = 5000'",
                "'channel[0].current_limit = 1000'",
                "'channel[0].set_output(true)'",
                "'channel[0].voltage_limit = 6000'",
            ],
        )
        .await;
        book_outputs::check("bench_supply/call_errors.txt", &transcript);
    })
    .await;
}
