//! The event queue guard (SRV-66): builds `qemu-media-one` (`examples_mcu/mcu_qemu/src/bin/media_one.rs`), an async
//! server on one medium in thread mode, and fails when its disassembly holds a part of the event queue it doesn't
//! use. An async server's queue has no blocking sink (`wire_weaver::NoSink`): no code names `BlockingMessageSink`,
//! and no function of `wire_weaver::context` calls through a register, as a `dyn` sink's call does, but for the one
//! call of the serializer in `push_dyn`. Its lock is
//! `wire_weaver::NoopRawMutex`: no exclusive load or store, no critical section, nothing masks interrupts but the
//! panic handler. `just queue-guard`, part of `just test`.

use crate::{Res, cargo, disassemble};
use std::path::Path;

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

const CHECKS: [Check; 2] = [
    Check {
        what: "blocking sink",
        find: blocking_sink,
    },
    Check {
        what: "lock",
        find: lock,
    },
];

/// `EventBuffer::push_dyn`, the one copy for all serializers of a firmware: it calls its serializer through a register.
const CALLS_A_SERIALIZER: &str = "::push_dyn";

/// Functions named after the blocking sink, and calls through a register in `wire_weaver::context`, without the one of
/// [CALLS_A_SERIALIZER].
fn blocking_sink(functions: &[Function]) -> Vec<String> {
    let mut found = Vec::new();
    for f in functions {
        if f.name.contains("BlockingMessageSink") {
            found.push(f.name.clone());
        } else if f.name.contains("wire_weaver::context::") {
            let allowed = usize::from(f.name.ends_with(CALLS_A_SERIALIZER));
            found.extend(
                f.instructions
                    .iter()
                    .filter(|i| is_register_call(i))
                    .skip(allowed)
                    .map(|i| format!("{}: {i}", f.name)),
            );
        }
    }
    found
}

/// Exclusive loads and stores, interrupts masked, and the critical section's functions, outside the panic handler.
fn lock(functions: &[Function]) -> Vec<String> {
    let mut found = Vec::new();
    for f in functions {
        if f.name.contains("critical_section") {
            found.push(f.name.clone());
        } else if !f.name.ends_with("rust_begin_unwind") {
            found.extend(
                f.instructions
                    .iter()
                    .filter(|i| is_lock_instruction(i))
                    .map(|i| format!("{}: {i}", f.name)),
            );
        }
    }
    found
}

/// `ldrex*` and `strex*`, an atomic's compare-and-swap, or `cpsid`, a critical section's start.
fn is_lock_instruction(instruction: &str) -> bool {
    instruction
        .split_whitespace()
        .next()
        .is_some_and(|m| m.starts_with("ldrex") || m.starts_with("strex") || m.starts_with("cpsid"))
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
    let text = disassemble(&elf, true)?;
    Ok(functions(&text))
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
    fn allows_one_call_of_a_serializer() {
        let mut functions = functions(
            "\
00000100 <<wire_weaver::context::EventBuffer<NoopRawMutex>>::push_dyn>:
     100:      \tblx\tr3
",
        );
        assert!(blocking_sink(&functions).is_empty());
        // a second one would be the sink's
        functions[0].instructions.push("blx\tr2".to_owned());
        assert_eq!(blocking_sink(&functions).len(), 1);
    }

    #[test]
    fn finds_a_lock() {
        let functions = functions(
            "\
00000100 <<spin::mutex::spin::SpinMutex<u8>>::try_lock>:
     100:      \tldrexb\tr2, [r0]
     104:      \tstrexb\tr3, r1, [r0]
00000200 <_critical_section_1_0_acquire>:
     200:      \tmrs\tr0, primask
00000300 <__rustc::rust_begin_unwind>:
     300:      \tcpsid\ti
00000400 <<wire_weaver::context::EventBuffer>::drain>:
     400:      \tbl\t0x300
",
        );
        let found = lock(&functions);
        assert_eq!(found.len(), 3, "{found:?}");
        assert!(lock(&functions[2..]).is_empty());
    }

    #[test]
    fn register_calls() {
        assert!(is_register_call("blx\tr3"));
        assert!(is_register_call("bx\tr12"));
        assert!(!is_register_call("bx\tlr"));
        assert!(!is_register_call("bl\t0x300"));
    }
}
