//! What the book's Rust examples print, run against the simulated analyzer.

use std::io::Write;

/// Runs an example's `run` against a fresh simulated device and checks what it printed against
/// `docs/generated/capture/<name>.txt`.
macro_rules! book_output {
    ($test:ident, $module:ident, $name:literal) => {
        #[tokio::test(start_paused = true)]
        async fn $test() {
            let mut out = Vec::new();
            writeln!(out, "$ cargo run -p capture --example capture_{}", $name).unwrap();
            crate::with_device(concat!("capture/book_", $name), |host| async move {
                crate::$module::run(&host, &mut out).await.expect("runs");
                let text = String::from_utf8(out).expect("the examples write UTF-8");
                book_outputs::check(concat!("capture/", $name, ".txt"), &text);
            })
            .await;
        }
    };
}

book_output!(book_output_record, record_example, "record");
book_output!(book_output_edges, edges_example, "edges");
book_output!(book_output_resume, resume_example, "resume");
