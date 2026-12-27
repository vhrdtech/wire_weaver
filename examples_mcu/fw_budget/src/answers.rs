//! A constant answer from bytes made at build time against the same one encoded on every call (SRV-121): builds
//! `mcu_qemu`'s `qemu-flash-answer-value` and `qemu-flash-answer-encoded`, servers of `flash_budget_api::Capable`, whose
//! one answer is a list of 16 structs with quantities, and prints their flash on Cortex-M0+ against
//! `qemu-flash-base-only`, the same server without that call.

use crate::{Filter, Res, cargo, flash_size};
use std::path::Path;

const TARGET: &str = "thumbv6m-none-eabi";
const PROFILES: [&str; 2] = ["fw-z", "fw-3"];
const BINS: [&str; 3] = [
    "qemu-flash-base-only",
    "qemu-flash-answer-value",
    "qemu-flash-answer-encoded",
];

pub fn run(filter: &Filter, qemu_dir: &Path) -> Res<()> {
    println!(
        "{TARGET} (Cortex-M0+): flash of the image, and what the constant answer adds to it (B)"
    );
    println!(
        "{:<18} {:>12} {:>16} {:>16} {:>8}",
        "", "without it", "encoded per call", "made at build", "saved"
    );
    for (profile, async_) in filter.pairs(&PROFILES) {
        let mode = if async_ { "use_async" } else { "sync" };
        let mut build = cargo(qemu_dir);
        build.args(["build", "--profile", profile, "--target", TARGET]);
        for bin in BINS {
            build.args(["--bin", bin]);
        }
        if async_ {
            build.args(["--features", "flash-async"]);
        }
        eprintln!("building the qemu-flash-answer-* bins at {profile}, {mode}");
        if !build.status()?.success() {
            return Err("cargo build of the qemu-flash-answer-* bins failed".into());
        }
        let dir = qemu_dir.join("target").join(TARGET).join(profile);
        let [base, value, encoded] = BINS.map(|bin| flash_size(&dir.join(bin)));
        let (base, value, encoded) = (base?, value?, encoded?);
        println!(
            "{:<18} {base:>12} {:>16} {:>16} {:>8}",
            format!("{profile}, {mode}"),
            format!("{value} (+{})", value - base),
            format!("{encoded} (+{})", encoded - base),
            value - encoded
        );
    }
    Ok(())
}
