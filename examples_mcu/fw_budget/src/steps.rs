//! What `--staged`, `--chorus` and `--client` share: builds for Cortex-M0+, and a bench that prints the instructions and the stack
//! of each of its steps.

use crate::{Res, cargo, flash_size, parse_icount, qemu_icount};
use std::path::{Path, PathBuf};

pub const TARGET: &str = "thumbv6m-none-eabi";
/// Steps of a bench that only prepare the next one start with this.
const PREPARES: char = '(';

/// Where the build of `bin` is.
pub fn elf(qemu_dir: &Path, profile: &str, bin: &str) -> PathBuf {
    qemu_dir.join("target").join(TARGET).join(profile).join(bin)
}

/// Builds `bin` and returns its flash.
pub fn built(qemu_dir: &Path, profile: &str, bin: &str, features: &str) -> Res<i64> {
    eprintln!("building {bin} at {profile}, features {features:?}");
    let status = cargo(qemu_dir)
        .args(["build", "--profile", profile, "--target", TARGET])
        .args(["--bin", bin, "--features", features])
        .status()?;
    if !status.success() {
        return Err(format!("cargo build of {bin} failed").into());
    }
    Ok(flash_size(&elf(qemu_dir, profile, bin))?.try_into()?)
}

/// Runs the bench and prints its static memory and its steps; it got to its end when it prints `ok`.
pub fn steps(root: &Path, elf: &Path, qemu_host: Option<&str>, ok: &str) -> Res<()> {
    let text = qemu_icount(root, elf, qemu_host)?;
    if !text.lines().any(|line| line == ok) {
        return Err(format!("{} did not get to its end:\n{text}", elf.display()).into());
    }
    // `<word> <number> <label>` lines of the bench
    let numbers = |word: &'static str| {
        text.lines().filter_map(move |line| {
            let (number, label) = line.strip_prefix(word)?.trim_start().split_once(' ')?;
            Some((label, number.parse::<u64>().ok()?))
        })
    };
    for (what, bytes) in numbers("static ") {
        println!("  {:<46} {bytes:>7} B", format!("static memory, {what}"));
    }
    println!(
        "  {:<46} {:>7}   {:>5}",
        "through the link:", "instr.", "stack"
    );
    for cost in parse_icount(&text)? {
        if cost.label.starts_with(PREPARES) {
            continue;
        }
        let stack = numbers("stack ").find(|(label, _)| *label == cost.label);
        let (_, stack) = stack.ok_or_else(|| format!("no stack of {}", cost.label))?;
        println!("  {:<46} {:>7}   {stack:>5} B", cost.label, cost.warm);
    }
    Ok(())
}
