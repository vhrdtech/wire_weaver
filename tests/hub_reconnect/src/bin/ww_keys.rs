//! `ww` with the generic commands only: what `tests/ww_keys.rs` runs.

fn main() -> anyhow::Result<()> {
    wire_weaver_cli::main(wire_weaver_cli::Program {
        name: "ww",
        version: env!("CARGO_PKG_VERSION"),
        hub: Default::default(),
    })
}
