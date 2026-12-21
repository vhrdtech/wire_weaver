//! Staged properties, a commit and the queue of requests at a shared time (API-66), all built for Cortex-M0+
//! (`thumbv6m-none-eabi`) at `fw-z` and `fw-3`:
//!
//! - flash of one more property, plain (`qemu-flash-props8` / `16`) and staged (`qemu-flash-staged8` / `16`), and of
//!   eight staged ones against eight plain ones, which adds what every server with a commit pays once;
//! - flash of the queue: `qemu-flash-staged-link`, a server on its link, with and without `with_timed`;
//! - instructions and stack of each step of `qemu-staged`, the host's side and the firmware's in one image, which
//!   fails when an answer or an applied value is wrong. The Cortex-M0+ build runs on QEMU's Cortex-M3: the same
//!   instructions, though not the same cycles.

use crate::{Filter, Res, cargo, flash_size, parse_icount, qemu_icount};
use std::path::Path;

const TARGET: &str = "thumbv6m-none-eabi";
const PROFILES: [&str; 2] = ["fw-z", "fw-3"];
/// Servers of 8 and of 16 properties of one kind, and what they have more of.
const PAIRS: [(&str, &str); 2] = [
    ("qemu-flash-props", "property"),
    ("qemu-flash-staged", "staged property"),
];
/// Properties the larger one of a pair has more.
const EXTRA: i64 = 8;
const LINK_BIN: &str = "qemu-flash-staged-link";
const RUN_BIN: &str = "qemu-staged";
/// Steps of the bench that only prepare the next one start with this.
const PREPARES: char = '(';

pub fn run(
    root: &Path,
    filter: &Filter,
    qemu_dir: &Path,
    qemu_host: Option<&str>,
    qemu: bool,
) -> Res<()> {
    for (profile, async_) in filter.pairs(&PROFILES) {
        let mode = if async_ { "use_async" } else { "sync" };
        println!("\n{TARGET} (Cortex-M0+), {profile}, {mode}");
        let costs = properties(qemu_dir, profile, async_)?;
        for (what, bytes) in costs {
            println!("  {what:<46} {bytes:>7} B");
        }
        // the bench's server is the blocking one
        if async_ {
            continue;
        }
        println!(
            "  {:<46} {:>7} B",
            "the queue, with_timed",
            queue(qemu_dir, profile)?
        );
        if qemu {
            steps(root, qemu_dir, qemu_host, profile)?;
        }
    }
    Ok(())
}

/// Builds `bin` and returns its flash.
fn built(qemu_dir: &Path, profile: &str, bin: &str, features: &str) -> Res<i64> {
    eprintln!("building {bin} at {profile}, features {features:?}");
    let status = cargo(qemu_dir)
        .args(["build", "--profile", profile, "--target", TARGET])
        .args(["--bin", bin, "--features", features])
        .status()?;
    if !status.success() {
        return Err(format!("cargo build of {bin} failed").into());
    }
    let elf = qemu_dir.join("target").join(TARGET).join(profile).join(bin);
    Ok(flash_size(&elf)?.try_into()?)
}

fn properties(qemu_dir: &Path, profile: &str, async_: bool) -> Res<Vec<(String, i64)>> {
    let features = if async_ { "flash-async" } else { "" };
    let mut costs = Vec::new();
    let mut eights = Vec::new();
    for (bin, kind) in PAIRS {
        let fewer = built(qemu_dir, profile, &format!("{bin}8"), features)?;
        let more = built(qemu_dir, profile, &format!("{bin}16"), features)?;
        costs.push((
            format!("one more {kind}, read and write"),
            (more - fewer) / EXTRA,
        ));
        eights.push(fewer);
    }
    costs.push((
        "eight staged ones over eight plain ones".into(),
        eights[1] - eights[0],
    ));
    Ok(costs)
}

fn queue(qemu_dir: &Path, profile: &str) -> Res<i64> {
    let without = built(qemu_dir, profile, LINK_BIN, "")?;
    let with = built(qemu_dir, profile, LINK_BIN, "timed")?;
    Ok(with - without)
}

fn steps(root: &Path, qemu_dir: &Path, qemu_host: Option<&str>, profile: &str) -> Res<()> {
    built(qemu_dir, profile, RUN_BIN, "timed")?;
    let elf = qemu_dir
        .join("target")
        .join(TARGET)
        .join(profile)
        .join(RUN_BIN);
    let text = qemu_icount(root, &elf, qemu_host)?;
    if !text.lines().any(|line| line == "staged: ok") {
        return Err(format!("{RUN_BIN} did not get to its end:\n{text}").into());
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
