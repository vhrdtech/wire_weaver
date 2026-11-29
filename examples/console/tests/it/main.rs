//! The console as a host sees it: the simulated device served in process on tokio's paused clock.

#[path = "../../examples/ratio.rs"]
#[expect(dead_code, reason = "main runs from cargo run, not here")]
mod ratio_example;

/// What `console_ratio` prints: every run's text arrives whole, compressed or raw, and the book shows the ratios.
#[tokio::test(start_paused = true)]
async fn book_output_ratio() {
    let mut out = Vec::new();
    tokio::task::LocalSet::new()
        .run_until(ratio_example::run("console/book_ratio", &mut out))
        .await
        .expect("runs");
    let printed = String::from_utf8(out).expect("prints text");
    book_outputs::check(
        "console/ratio.txt",
        &format!("$ cargo run -p console --example console_ratio\n{printed}"),
    );
}
