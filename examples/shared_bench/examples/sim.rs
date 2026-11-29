//! The shared bench fixture simulated on this PC: serves it on a local socket in the user's runtime dir until
//! Ctrl+C, and prints the key the ww hub knows it by. Programs then reach it through the hub with that key.
//!
//! `cargo run -p shared_bench --example shared_bench_sim`, or `-- PATH` for another socket.

use std::path::PathBuf;

use anyhow::Result;

fn main() -> Result<()> {
    let socket = match std::env::args_os().nth(1) {
        Some(path) => PathBuf::from(path),
        None => shared_bench::default_socket()?,
    };
    let rt = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()?;
    rt.block_on(async {
        // --8<-- [start:listen]
        let listener = ww_local_socket::listen(&socket, true)?;
        println!("shared bench at {}", shared_bench::device_key(&socket));
        shared_bench::simulated(listener, async {
            _ = tokio::signal::ctrl_c().await;
        })
        .await;
        // --8<-- [end:listen]
        Ok(())
    })
}
