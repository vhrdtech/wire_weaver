//! Hosts the ww hub and a simulated bench supply in one process, for `wire_weaver_py`'s pytest tests
//! (`examples/bench_supply_py`): no real hardware needed (TOOL-18, SRV-29, same pattern as
//! `tests/hub_pytest_device`).
//!
//! Run directly by a pytest fixture (`WW_RUNTIME_DIR` set to a private temp dir, killed at teardown): every
//! client connects with `connect(hub_device=DEVICE_KEY)`, never starting a hub of its own.

use bench_supply::{ChannelArms, DEVICE_KEY, DEVICE_PATH, Server, api_impl, serve_arming};
use wire_weaver_client::in_process;

// --8<-- [start:arms]
/// Who has armed which channel.
static ARMS: ChannelArms = ChannelArms::new(&api_impl::ARMING);
// --8<-- [end:arms]

fn main() {
    // registered in this process before the hub asks for it, reached as `inproc:bench-supply` (ww_hub's device.rs
    // config_for)
    let incoming = in_process::ws_device(DEVICE_PATH);
    let _device = std::thread::spawn(move || {
        let rt = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .expect("a runtime for the device");
        rt.block_on(serve_arming(
            Server::with_arms(&ARMS),
            incoming,
            std::future::pending(),
        ));
    });

    let config = ww_hub::HubConfig::from_env().expect("hub config from the environment");
    eprintln!(
        "bench_supply_hub_device: runtime dir {}, device {DEVICE_KEY}",
        config.runtime_dir.display()
    );
    match ww_hub::run_blocking_with(config) {
        Ok(exit) => eprintln!("bench_supply_hub_device: hub exited: {exit:?}"),
        Err(e) => {
            eprintln!("bench_supply_hub_device: {e}");
            std::process::exit(1);
        }
    }
}
