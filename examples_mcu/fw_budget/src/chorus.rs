//! A Chorus node (CBUS-3) on Cortex-M0+ (`thumbv6m-none-eabi`) at `fw-z` and `fw-3`:
//!
//! - flash: `qemu-flash-chorus-link`, a joint board on CAN with a link session, against the same board with a node, with
//!   a node that holds requests for their shared time, with a node and no session, with a node in discovery (CBUS-2),
//!   and with one in the bus's time (CBUS-5);
//! - flash and static memory: the same board with the lock of a node (CBUS-26), against the one in discovery, and with
//!   the limits on the bus's time (CBUS-25), against the one in the bus's time; `qemu-flash-locked-board`, a server
//!   with six items that the lock guards, with and without it;
//! - flash and static memory: `qemu-flash-bus-caller`, a node in discovery without a session, against the same node with
//!   a task that asks 14 others (CLT-130);
//! - flash and static memory: `qemu-flash-redundant-can`, frames on two and on three CAN buses against one (TR-49), and
//!   the instructions per frame of `qemu-redundant-can`;
//! - instructions and stack of each step of `qemu-chorus`, which fails when a reply or the board's state is wrong. The
//!   Cortex-M0+ build runs on QEMU's Cortex-M3: the same instructions, though not the same cycles. It runs again with
//!   discovery, which adds a heartbeat and a roll call to each run, and with the bus's time, which adds its syncs.

use crate::steps::{TARGET, built, elf, steps};
use crate::{Filter, Res, parse_icount, qemu_icount, static_memory};
use std::path::Path;

const PROFILES: [&str; 2] = ["fw-z", "fw-3"];
const LINK_BIN: &str = "qemu-flash-chorus-link";
const LOCKED_BIN: &str = "qemu-flash-locked-board";
const RUN_BIN: &str = "qemu-chorus";
const CALLER_BIN: &str = "qemu-flash-bus-caller";
const REDUNDANT_BIN: &str = "qemu-flash-redundant-can";
const REDUNDANT_RUN_BIN: &str = "qemu-redundant-can";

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
        small_node(qemu_dir, profile)?;
        redundant_can(qemu_dir, profile)?;
        protection(qemu_dir, profile)?;
        if qemu {
            redundant_frames(root, qemu_dir, profile, qemu_host)?;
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

/// What a node takes that protects itself against other nodes: its lock (CBUS-26), and the limits on the time (CBUS-25).
fn protection(qemu_dir: &Path, profile: &str) -> Res<()> {
    println!("  {:<46} {:>9} {:>9}", "", "flash", "statics");
    for (what, bin, without, with) in [
        (
            "the lock in the node, with_lock",
            LINK_BIN,
            "chorus-discovery",
            "chorus-lock",
        ),
        (
            "the lock in a server, six items it guards",
            LOCKED_BIN,
            "locked-board",
            "locked-board-lock",
        ),
        (
            "limits on the bus's time",
            LINK_BIN,
            "chorus-bus-time",
            "chorus-time-limits",
        ),
    ] {
        let [flash, memory] = sizes(qemu_dir, profile, bin, without)?;
        let [more_flash, more_memory] = sizes(qemu_dir, profile, bin, with)?;
        let (flash, memory) = (more_flash - flash, more_memory - memory);
        println!("  {what:<46} {flash:>7} B {memory:>7} B");
    }
    Ok(())
}

/// What a node takes that sends every frame on several buses (TR-49).
fn redundant_can(qemu_dir: &Path, profile: &str) -> Res<()> {
    let [flash, memory] = sizes(qemu_dir, profile, REDUNDANT_BIN, "")?;
    println!("  {:<46} {:>9} {:>9}", "", "flash", "statics");
    for (what, feature) in [
        ("frames on two CAN buses instead of one", "redundant-can"),
        ("frames on three", "redundant-can-3"),
    ] {
        let [more_flash, more_memory] = sizes(qemu_dir, profile, REDUNDANT_BIN, feature)?;
        let (flash, memory) = (more_flash - flash, more_memory - memory);
        println!("  {what:<46} {flash:>7} B {memory:>7} B");
    }
    Ok(())
}

/// Instructions per frame on one CAN bus, on two and on three (TR-49), with the few of the simulated controllers.
fn redundant_frames(
    root: &Path,
    qemu_dir: &Path,
    profile: &str,
    qemu_host: Option<&str>,
) -> Res<()> {
    println!("  instructions per CAN frame:");
    for (buses, feature) in [
        ("one bus", "single-can"),
        ("two buses", "redundant-can"),
        ("three buses", "redundant-can-3"),
    ] {
        built(qemu_dir, profile, REDUNDANT_RUN_BIN, feature)?;
        let elf = elf(qemu_dir, profile, REDUNDANT_RUN_BIN);
        let text = qemu_icount(root, &elf, qemu_host)?;
        if !text.lines().any(|line| line == "redundant-can: ok") {
            return Err(format!("{} did not get to its end:\n{text}", elf.display()).into());
        }
        for cost in parse_icount(&text)? {
            let what = format!("{buses}, {}", cost.label);
            println!("  {what:<46} {:>7}", cost.warm / cost.ops);
        }
    }
    Ok(())
}

/// Flash and static memory of a bin.
fn sizes(qemu_dir: &Path, profile: &str, bin: &str, features: &str) -> Res<[i64; 2]> {
    let flash = built(qemu_dir, profile, bin, features)?;
    let memory = static_memory(&elf(qemu_dir, profile, bin))?;
    Ok([flash, memory.try_into()?])
}

/// What a node takes that asks others, and the same node without that.
fn small_node(qemu_dir: &Path, profile: &str) -> Res<()> {
    let sizes = |feature: &str| sizes(qemu_dir, profile, CALLER_BIN, feature);
    let [flash, memory] = sizes("chorus-discovery")?;
    let [flash_asking, memory_asking] = sizes("chorus-caller")?;
    println!("  {:<46} {:>9} {:>9}", "", "flash", "statics");
    for (what, flash, memory) in [
        ("image of a node in discovery, no session", flash, memory),
        (
            "a task that asks 14 nodes, with_caller",
            flash_asking - flash,
            memory_asking - memory,
        ),
        ("image of that node", flash_asking, memory_asking),
    ] {
        println!("  {what:<46} {flash:>7} B {memory:>7} B");
    }
    Ok(())
}
