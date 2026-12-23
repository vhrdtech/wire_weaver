//! The blocking client for firmware (CLT-14) on Cortex-M0+ (`thumbv6m-none-eabi`) at `fw-z` and `fw-3`:
//!
//! - flash: `qemu-flash-client`, the bootloader of `examples/boot_loader` over packets and over a serial line, against
//!   an image without it, and in a board that serves too; and what one more method costs;
//! - instructions, stack and memory of each step of `qemu-client`, which fails when an answer is wrong. The Cortex-M0+
//!   build runs on QEMU's Cortex-M3: the same instructions, though not the same cycles.

use crate::steps::{TARGET, built, elf, steps};
use crate::{Filter, Res};
use std::path::Path;

const PROFILES: [&str; 2] = ["fw-z", "fw-3"];
const FLASH_BIN: &str = "qemu-flash-client";
const SERVER_BIN: &str = "qemu-flash-staged-link";
const RUN_BIN: &str = "qemu-client";

pub fn run(
    root: &Path,
    filter: &Filter,
    qemu_dir: &Path,
    qemu_host: Option<&str>,
    qemu: bool,
) -> Res<()> {
    for (profile, async_) in filter.pairs(&PROFILES) {
        // there is no async client yet
        if async_ {
            continue;
        }
        println!("\n{TARGET} (Cortex-M0+), {profile}");
        let none = built(qemu_dir, profile, FLASH_BIN, "client-none")?;
        let uart = built(qemu_dir, profile, FLASH_BIN, "client-uart")?;
        let server = built(qemu_dir, profile, SERVER_BIN, "")?;
        let both = built(qemu_dir, profile, FLASH_BIN, "client-server")?;
        let calls8 = built(qemu_dir, profile, FLASH_BIN, "client-calls8")?;
        let calls16 = built(qemu_dir, profile, FLASH_BIN, "client-calls16")?;
        // last, so that its ELF is there for `--attribute`
        let packets = built(qemu_dir, profile, FLASH_BIN, "")?;
        for (what, bytes) in [
            ("image without a client: runtime and panic", none),
            ("image of the bootloader, over packets", packets),
            ("image of the bootloader, over a UART", uart),
            ("client and bootloader, over packets", packets - none),
            ("the UART framing", uart - packets),
            ("image of a board that serves, link included", server),
            ("client and bootloader in that board", both - server),
            ("one more method", (calls16 - calls8) / 8),
        ] {
            println!("  {what:<46} {bytes:>7} B");
        }
        if qemu {
            built(qemu_dir, profile, RUN_BIN, "")?;
            let elf = elf(qemu_dir, profile, RUN_BIN);
            steps(root, &elf, qemu_host, "client: ok")?;
        }
    }
    Ok(())
}
