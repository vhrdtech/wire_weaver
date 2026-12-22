//! A Chorus node (CBUS-3) on Cortex-M0+ (`thumbv6m-none-eabi`) at `fw-z` and `fw-3`:
//!
//! - flash: `qemu-flash-chorus-link`, a joint board on CAN with a link session, against the same board with a node, with
//!   a node that holds requests for their shared time, with a node and no session, with a node in discovery (CBUS-2),
//!   and with one in the bus's time (CBUS-5);
//! - instructions and stack of each step of `qemu-chorus`, which fails when a reply or the board's state is wrong. The
//!   Cortex-M0+ build runs on QEMU's Cortex-M3: the same instructions, though not the same cycles. It runs again with
//!   discovery, which adds a heartbeat and a roll call to each run, and with the bus's time, which adds its syncs.

use crate::steps::{TARGET, built, elf, steps};
use crate::{Filter, Res};
use std::path::Path;

const PROFILES: [&str; 2] = ["fw-z", "fw-3"];
const LINK_BIN: &str = "qemu-flash-chorus-link";
const RUN_BIN: &str = "qemu-chorus";

pub fn run(
    root: &Path,
    filter: &Filter,
    qemu_dir: &Path,
    qemu_host: Option<&str>,
    qemu: bool,
) -> Res<()> {
    for (profile, async_) in filter.pairs(&PROFILES) {
        // `ww_device::Server` is async, and so is the board's server
        if !async_ {
            continue;
        }
        println!("\n{TARGET} (Cortex-M0+), {profile}, use_async");
        let session = built(qemu_dir, profile, LINK_BIN, "")?;
        let node = built(qemu_dir, profile, LINK_BIN, "chorus")?;
        let timed = built(qemu_dir, profile, LINK_BIN, "chorus-timed")?;
        let alone = built(qemu_dir, profile, LINK_BIN, "chorus-alone")?;
        let discovery = built(qemu_dir, profile, LINK_BIN, "chorus-discovery")?;
        let bus_time = built(qemu_dir, profile, LINK_BIN, "chorus-bus-time")?;
        for (what, bytes) in [
            ("image with a link session, no node", session),
            ("the node, with_chorus", node - session),
            ("requests at a shared time in the node", timed - node),
            ("image with the node, no session", alone),
            ("discovery in the node, with_discovery", discovery - node),
            ("the bus's time in the node, with_time", bus_time - node),
        ] {
            println!("  {what:<46} {bytes:>7} B");
        }
        if qemu {
            built(qemu_dir, profile, RUN_BIN, "chorus")?;
            let elf = elf(qemu_dir, profile, RUN_BIN);
            steps(root, &elf, qemu_host, "chorus: ok")?;
            println!("  with discovery:");
            built(qemu_dir, profile, RUN_BIN, "chorus-discovery")?;
            steps(root, &elf, qemu_host, "chorus: ok")?;
            println!("  with the bus's time:");
            built(qemu_dir, profile, RUN_BIN, "chorus-bus-time")?;
            steps(root, &elf, qemu_host, "chorus: ok")?;
        }
    }
    Ok(())
}
