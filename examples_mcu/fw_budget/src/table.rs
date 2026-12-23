//! A client's request table (CLT-118) on Cortex-M0+ (`thumbv6m-none-eabi`) at `fw-z` and `fw-3`: the image with
//! `ww_client_core`'s table against the same image with a plain array table written for firmware alone. Both run the
//! same script under QEMU, which fails when a table does its job differently. The shared table may cost
//! [OVER_PLAIN_MAX] bytes more at `fw-z`. The same two with a server in the image are for information.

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
        // for information; first, so that the images without a server are the ones QEMU runs below
        costs_more(qemu_dir, profile, "table-server")?;
        let more = costs_more(qemu_dir, profile, "")?;
        if profile == "fw-z" && more > OVER_PLAIN_MAX {
            over = Some(more);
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

/// Builds both images, prints their flash and gives back what the shared table costs more.
fn costs_more(qemu_dir: &Path, profile: &str, features: &str) -> Res<i64> {
    let shared = built(qemu_dir, profile, SHARED_BIN, features)?;
    let plain = built(qemu_dir, profile, PLAIN_BIN, features)?;
    let more = shared - plain;
    let with = if features.is_empty() {
        ""
    } else {
        " and a server"
    };
    for (what, bytes) in [
        ("the plain table", plain),
        ("ww_client_core's table", shared),
    ] {
        println!("  {:<46} {bytes:>7} B", format!("image with {what}{with}"));
    }
    println!("  {:<46} {more:>7} B", "the shared table costs more");
    Ok(more)
}
