//! The event queue guard (SRV-66): builds `qemu-media-one` (`examples_mcu/mcu_qemu/src/bin/media_one.rs`), an async
//! server on one medium, and fails when its disassembly holds a part of the event queue it doesn't use. An async
//! server's queue has no blocking sink (`wire_weaver::NoSink`): no code names `BlockingMessageSink`, and no function
//! of `wire_weaver::context` calls through a register, as a `dyn` sink's call does. `just queue-guard`, part of
//! `just test`.

use crate::{Res, cargo};
use std::path::Path;
use std::process::Command;

const BIN: &str = "qemu-media-one";
/// A core without compare-and-swap, where a lock takes a critical section, and one with it.
const TARGETS: [&str; 2] = ["thumbv6m-none-eabi", "thumbv7m-none-eabi"];
const PROFILES: [&str; 2] = ["fw-z", "fw-3"];

/// One function of the disassembly: its demangled name and its instructions' mnemonics and operands.
struct Function {
    name: String,
    instructions: Vec<String>,
}

/// A part of the queue an async firmware on one medium doesn't use, found in `functions`: one line per place.
struct Check {
    what: &'static str,
    find: fn(&[Function]) -> Vec<String>,
}

const CHECKS: [Check; 1] = [Check {
    what: "blocking sink",
    find: blocking_sink,
}];

/// Functions named after the blocking sink, and calls through a register in `wire_weaver::context`.
fn blocking_sink(functions: &[Function]) -> Vec<String> {
    let mut found = Vec::new();
    for f in functions {
        if f.name.contains("BlockingMessageSink") {
            found.push(f.name.clone());
        } else if f.name.contains("wire_weaver::context::") {
            found.extend(
                f.instructions
                    .iter()
                    .filter(|i| is_register_call(i))
                    .map(|i| format!("{}: {i}", f.name)),
            );
        }
    }
    found
}

/// `blx rN` or `bx rN`: a call or jump to an address in a register (`bx lr` returns).
fn is_register_call(instruction: &str) -> bool {
    let mut parts = instruction.split_whitespace();
    matches!(parts.next(), Some("blx" | "bx")) && parts.next().is_some_and(|r| r.starts_with('r'))
}

pub fn run(qemu_dir: &Path) -> Res<()> {
    println!("\nevent queue guard (SRV-66): {BIN}, an async server on one medium");
    let mut failing = 0;
    for target in TARGETS {
        for profile in PROFILES {
            let functions = build_and_disassemble(qemu_dir, target, profile)?;
            for check in &CHECKS {
                let found = (check.find)(&functions);
                if found.is_empty() {
                    println!("  {target}, {profile}: {}: not linked", check.what);
                } else {
                    failing += 1;
                    println!("  {target}, {profile}: {}: linked in", check.what);
                    for place in &found {
                        println!("    {place}");
                    }
                }
            }
        }
    }
    if failing > 0 {
        return Err(
            format!("{failing} build(s) link a part of the event queue they don't use").into(),
        );
    }
    Ok(())
}

fn build_and_disassemble(qemu_dir: &Path, target: &str, profile: &str) -> Res<Vec<Function>> {
    eprintln!("building {BIN} for {target} at {profile}");
    let mut cmd = cargo(qemu_dir);
    cmd.args([
        "build",
        "--profile",
        profile,
        "--target",
        target,
        "--features",
        "media",
        "--bin",
        BIN,
    ]);
    if !cmd.status()?.success() {
        return Err(format!("cargo build of {BIN} failed").into());
    }
    let elf = qemu_dir.join("target").join(target).join(profile).join(BIN);
    let out = Command::new("llvm-objdump")
        .args(["-d", "-C", "--no-show-raw-insn"])
        .arg(&elf)
        .output()?;
    if !out.status.success() {
        return Err("llvm-objdump failed".into());
    }
    Ok(functions(&String::from_utf8_lossy(&out.stdout)))
}

/// The functions of `llvm-objdump -d -C --no-show-raw-insn` output: a `<name>:` line, then `address: mnemonic
/// operands` lines.
fn functions(disassembly: &str) -> Vec<Function> {
    let mut functions: Vec<Function> = Vec::new();
    for line in disassembly.lines() {
        if let Some(name) = line
            .split_once(" <")
            .and_then(|(_, rest)| rest.strip_suffix(">:"))
        {
            functions.push(Function {
                name: name.to_owned(),
                instructions: Vec::new(),
            });
        } else if let (Some(f), Some((_, instruction))) =
            (functions.last_mut(), line.split_once(':'))
        {
            let instruction = instruction.trim();
            if !instruction.is_empty() {
                f.instructions.push(instruction.to_owned());
            }
        }
    }
    functions
}

#[cfg(test)]
mod tests {
    use super::*;

    const DISASSEMBLY: &str = "\
00000100 <<wire_weaver::context::QueueState<dyn wire_weaver::context::BlockingMessageSink + core::marker::Send>>::finish>:
     100:      \tblx\tr3
00000200 <<wire_weaver::context::EventBuffer>::drain>:
     200:      \tbl\t0x300
     204:      \tbx\tlr
";

    #[test]
    fn finds_the_blocking_sink() {
        let functions = functions(DISASSEMBLY);
        assert_eq!(functions.len(), 2);
        assert_eq!(functions[1].instructions, ["bl\t0x300", "bx\tlr"]);
        let found = blocking_sink(&functions);
        assert_eq!(found.len(), 1, "{found:?}");
        let clean: Vec<_> = functions.into_iter().skip(1).collect();
        assert!(blocking_sink(&clean).is_empty());
    }

    #[test]
    fn register_calls() {
        assert!(is_register_call("blx\tr3"));
        assert!(is_register_call("bx\tr12"));
        assert!(!is_register_call("bx\tlr"));
        assert!(!is_register_call("bl\t0x300"));
    }
}
