//! Typed common-error details against text ones (API-80): builds `mcu_qemu`'s `qemu-detail-text` and
//! `qemu-detail-typed` (servers of `flash_budget_api::RefuseText` and `RefuseTyped`, whose one call is always refused
//! with `InUse` and a detail) and prints what the typed detail costs over the text one.
//!
//! - flash and stack frames from the ELFs built for Cortex-M0+ (`thumbv6m-none-eabi`) at `fw-z` and `fw-3`: the
//!   whole image, and the dispatcher's own functions with their frame from `.stack_sizes`;
//! - instructions of one refusal and the stack it used (a painted stack's high-water mark) on a Cortex-M3 under
//!   QEMU, the core the other request budgets run on (QEMU has no Cortex-M0+ board).

use crate::{Filter, Res, cargo, flash_size, parse_icount, qemu_icount, uleb128};
use object::{Object, ObjectSection, ObjectSymbol};
use std::collections::BTreeMap;
use std::path::Path;

const FLASH_TARGET: &str = "thumbv6m-none-eabi";
const RUN_TARGET: &str = "thumbv7m-none-eabi";
const PROFILES: [&str; 2] = ["fw-z", "fw-3"];
/// The two servers: label, bin.
const BINS: [(&str, &str); 2] = [("text", "qemu-detail-text"), ("typed", "qemu-detail-typed")];
/// Functions of the dispatcher side whose size and frame are listed, by a part of their demangled name.
const FUNCTIONS: [&str; 4] = [
    "process_request_bytes",
    "common_error",
    "WriteDetail",
    "as_raw",
];

pub fn run(
    root: &Path,
    filter: &Filter,
    qemu_dir: &Path,
    qemu_host: Option<&str>,
    qemu: bool,
) -> Res<()> {
    for (profile, async_) in filter.pairs(&PROFILES) {
        let mode = if async_ { "use_async" } else { "sync" };
        println!("\n{profile}, {mode}: a refusal with a text detail against a typed one");
        flash_and_frames(qemu_dir, profile, async_)?;
        if qemu {
            instructions(root, qemu_dir, qemu_host, profile, async_)?;
        }
    }
    Ok(())
}

fn build(qemu_dir: &Path, target: &str, profile: &str, async_: bool, stack_sizes: bool) -> Res<()> {
    eprintln!("building the qemu-detail-* bins for {target} at {profile}, async {async_}");
    for (_, bin) in BINS {
        let mut one = cargo(qemu_dir);
        one.args([
            "rustc",
            "--profile",
            profile,
            "--target",
            target,
            "--bin",
            bin,
        ]);
        if async_ {
            one.args(["--features", "flash-async"]);
        }
        if stack_sizes {
            one.args(["--", "-Z", "emit-stack-sizes"]);
        }
        if !one.status()?.success() {
            return Err(format!("cargo build of {bin} failed").into());
        }
    }
    Ok(())
}

fn elf_of(qemu_dir: &Path, target: &str, profile: &str, bin: &str) -> std::path::PathBuf {
    qemu_dir.join("target").join(target).join(profile).join(bin)
}

/// Flash and stack frame of the dispatcher's functions by name, as `(flash, stack)` summed over the symbols found.
fn function_costs(elf: &Path) -> Res<BTreeMap<&'static str, (u64, u64)>> {
    let data = std::fs::read(elf)?;
    let file = object::File::parse(&*data)?;
    let mut stack: BTreeMap<u64, u64> = BTreeMap::new();
    if let Some(section) = file.section_by_name(".stack_sizes") {
        let bytes = section.data()?;
        let mut at = 0;
        while at + 4 <= bytes.len() {
            let addr = u32::from_le_bytes(bytes[at..at + 4].try_into()?) as u64 & !1;
            at += 4;
            let (size, n) = uleb128(&bytes[at..]).ok_or("bad .stack_sizes")?;
            at += n;
            stack.insert(addr, size);
        }
    }
    let mut out: BTreeMap<&'static str, (u64, u64)> = BTreeMap::new();
    for sym in file.symbols() {
        let Ok(name) = sym.name() else { continue };
        let name = format!("{:#}", rustc_demangle::demangle(name));
        for f in FUNCTIONS {
            if name.contains(f) && sym.size() > 0 {
                let e = out.entry(f).or_default();
                e.0 += sym.size();
                // the largest frame among them: they do not call each other recursively
                e.1 =
                    e.1.max(stack.get(&(sym.address() & !1)).copied().unwrap_or(0));
            }
        }
    }
    Ok(out)
}

fn flash_and_frames(qemu_dir: &Path, profile: &str, async_: bool) -> Res<()> {
    build(qemu_dir, FLASH_TARGET, profile, async_, true)?;
    let mut flash = Vec::new();
    let mut costs = Vec::new();
    for (_, bin) in BINS {
        let elf = elf_of(qemu_dir, FLASH_TARGET, profile, bin);
        flash.push(flash_size(&elf)?);
        costs.push(function_costs(&elf)?);
    }
    println!(
        "  {FLASH_TARGET} (Cortex-M0+): flash of the whole image, then flash and stack frame of the functions named"
    );
    println!(
        "  {:<42} {:>8} {:>8} {:>8}",
        "", "text", "typed", "typed-text"
    );
    println!(
        "  {:<42} {:>8} {:>8} {:>+8}",
        "flash of the image (B)",
        flash[0],
        flash[1],
        flash[1] as i64 - flash[0] as i64
    );
    for f in FUNCTIONS {
        let cell = |c: &BTreeMap<&str, (u64, u64)>| c.get(f).copied();
        let (a, b) = (cell(&costs[0]), cell(&costs[1]));
        let show = |v: Option<(u64, u64)>, stack: bool| match v {
            None => "-".to_string(),
            Some((fl, st)) => (if stack { st } else { fl }).to_string(),
        };
        let delta = |a: Option<(u64, u64)>, b: Option<(u64, u64)>, stack: bool| {
            let pick =
                |v: Option<(u64, u64)>| v.map_or(0, |(fl, st)| if stack { st } else { fl }) as i64;
            format!("{:+}", pick(b) - pick(a))
        };
        println!(
            "  {:<42} {:>8} {:>8} {:>8}",
            format!("flash of `{f}` (B)"),
            show(a, false),
            show(b, false),
            delta(a, b, false)
        );
        println!(
            "  {:<42} {:>8} {:>8} {:>8}",
            format!("stack frame of `{f}` (B)"),
            show(a, true),
            show(b, true),
            delta(a, b, true)
        );
    }
    Ok(())
}

fn instructions(
    root: &Path,
    qemu_dir: &Path,
    qemu_host: Option<&str>,
    profile: &str,
    async_: bool,
) -> Res<()> {
    build(qemu_dir, RUN_TARGET, profile, async_, false)?;
    let mut rows: Vec<(u64, u64, String, Option<u64>)> = Vec::new();
    for (_, bin) in BINS {
        let elf = elf_of(qemu_dir, RUN_TARGET, profile, bin);
        let text = qemu_icount(root, &elf, qemu_host)?;
        let costs = parse_icount(&text)?;
        let cost = costs.first().ok_or("no refusal measured")?;
        let line = |prefix: &str| {
            text.lines()
                .find_map(|l| l.strip_prefix(prefix))
                .and_then(|l| l.split_whitespace().next())
                .and_then(|n| n.parse::<u64>().ok())
        };
        let reply = text
            .lines()
            .find_map(|l| l.strip_prefix("refusal | "))
            .and_then(|l| l.split_once(" reply=").map(|(head, _)| head.to_string()))
            .unwrap_or_default();
        rows.push((
            cost.warm / cost.ops,
            line("stack bytes=").unwrap_or(0),
            reply,
            line("future bytes="),
        ));
    }
    println!("  {RUN_TARGET} (Cortex-M3 under QEMU):");
    println!(
        "  {:<42} {:>8} {:>8} {:>8}",
        "", "text", "typed", "typed-text"
    );
    println!(
        "  {:<42} {:>8} {:>8} {:>+8}",
        "instructions of one refusal, warm",
        rows[0].0,
        rows[1].0,
        rows[1].0 as i64 - rows[0].0 as i64
    );
    println!(
        "  {:<42} {:>8} {:>8} {:>+8}",
        "stack used by one refusal (B)",
        rows[0].1,
        rows[1].1,
        rows[1].1 as i64 - rows[0].1 as i64
    );
    if let (Some(a), Some(b)) = (rows[0].3, rows[1].3) {
        println!(
            "  {:<42} {:>8} {:>8} {:>+8}",
            "future of process_request_bytes (B)",
            a,
            b,
            b as i64 - a as i64
        );
    }
    println!(
        "  reply of the refusal: text {}; typed {}",
        rows[0].2, rows[1].2
    );
    Ok(())
}
