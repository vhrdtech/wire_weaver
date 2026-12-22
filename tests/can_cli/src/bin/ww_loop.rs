//! `ww` with the `loop` bus of this crate registered: what TEST-48 runs.

inventory::submit! {
    wire_weaver_client::can::CanOpener::new(can_cli::PREFIX, can_cli::open, can_cli::list)
}

fn main() -> anyhow::Result<()> {
    wire_weaver_cli::main(wire_weaver_cli::Program {
        name: "ww",
        version: env!("CARGO_PKG_VERSION"),
        hub: Default::default(),
    })
}
