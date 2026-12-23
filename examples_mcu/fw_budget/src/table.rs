//! A client's request table (CLT-118) on Cortex-M0+ (`thumbv6m-none-eabi`) at `fw-z` and `fw-3`: the image with
//! `ww_client_core`'s table against the same image with a plain array table written for firmware alone. Both run the
//! same script under QEMU, which fails when a table does its job differently. The shared table may cost
//! [OVER_PLAIN_MAX] bytes more at `fw-z`.

use crate::steps::{TARGET, built, elf};
use crate::{Filter, Res, qemu_icount};
use std::path::Path;

const PROFILES: [&str; 2] = ["fw-z", "fw-3"];
const SHARED_BIN: &str = "qemu-flash-table-shared";
const PLAIN_BIN: &str = "qemu-flash-table-plain";
/// More than this and the table is split into a part for firmware and one for the PC.
const OVER_PLAIN_MAX: i64 = 1024;

pub fn run(
    root: &Path,
    filter: &Filter,
    qemu_dir: &Path,
    qemu_host: Option<&str>,
    qemu: bool,
) -> Res<()> {
    let mut over = None;
    for profile in PROFILES {
        if !filter.pairs(&[profile]).iter().any(|(_, async_)| !async_) {
            continue;
        }
        println!("\n{TARGET} (Cortex-M0+), {profile}");
        let shared = built(qemu_dir, profile, SHARED_BIN, "")?;
        let plain = built(qemu_dir, profile, PLAIN_BIN, "")?;
        for (what, bytes) in [
            ("image with the plain table", plain),
            ("image with ww_client_core's table", shared),
            ("the shared table costs more", shared - plain),
        ] {
            println!("  {what:<46} {bytes:>7} B");
        }
        if profile == "fw-z" && shared - plain > OVER_PLAIN_MAX {
            over = Some(shared - plain);
        }
        if qemu {
            for bin in [SHARED_BIN, PLAIN_BIN] {
                let text = qemu_icount(root, &elf(qemu_dir, profile, bin), qemu_host)?;
                if !text.lines().any(|line| line == "table: ok") {
                    return Err(format!("{bin} did its job differently:\n{text}").into());
                }
            }
            println!("  both answer the script alike under QEMU");
        }
    }
    match over {
        Some(bytes) => {
            Err(format!("the shared table costs {bytes} B more, over {OVER_PLAIN_MAX} B").into())
        }
        None => Ok(()),
    }
}
