//! What the book shows of the shared bench, checked against `docs/generated/shared_bench/`: what the example
//! programs print, run through an in-process hub.

/// What `shared_bench_sweep` prints on a fixture nobody else holds.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn book_output_sweep() {
    let bench = crate::Bench::start("book_sweep");
    let sweep = bench.program("shared_bench_sweep").await;
    let mut out = Vec::new();
    crate::sweep_example::run(&sweep.hub, &sweep.bench, &bench.key, &mut out)
        .await
        .expect("sweeps");
    book_outputs::check(
        "shared_bench/sweep.txt",
        &format!(
            "$ cargo run -p shared_bench --example shared_bench_sweep\n{}",
            String::from_utf8(out).unwrap()
        ),
    );
    drop(sweep);
    bench.stop().await;
}

/// What `shared_bench_viewer` prints while the sweep holds bus 0.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn book_output_viewer() {
    let bench = crate::Bench::start("book_viewer");
    let sweep = bench.program("shared_bench_sweep").await;
    bench.claim_bus0(&sweep).await;
    let viewer = bench.program("shared_bench_viewer").await;
    let mut out = Vec::new();
    crate::viewer_example::run(&viewer.hub, &viewer.bench, &bench.key, &mut out)
        .await
        .expect("views");
    book_outputs::check(
        "shared_bench/viewer.txt",
        &format!(
            "$ cargo run -p shared_bench --example shared_bench_viewer\n{}",
            String::from_utf8(out).unwrap()
        ),
    );
    drop((sweep, viewer));
    bench.stop().await;
}
