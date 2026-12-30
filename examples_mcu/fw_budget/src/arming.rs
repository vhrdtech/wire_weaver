//! What levels armed through the trait `Arming` (SRV-122) cost a firmware, on Cortex-M0+ and Cortex-M7 at `fw-z`, the
//! shipped profile, and `fw-3`, with the blocking and the async server. The images are those of `qemu_icount/arming_fw`:
//!
//! - flash and static memory of a board with three levels, with the trait and without it, the board of `--holds`;
//! - instructions, stack and the largest stack frame of each step of `arming-steps`, a program on its link with three
//!   levels, which fails when an answer or an output is wrong. QEMU counts instructions: a Cortex-M7 runs up to two of
//!   them in a cycle, and waits for its memory in others, so they are not cycles.
//!
//! It fails when a function in the path of a ping has a frame over [PING_FRAME_MAX]: pings come all the time, on top of
//! whatever the task has on its stack.

use crate::{
    Cost, Filter, Machine, Res, cargo, flash_size, parse_icount, qemu_icount_on, static_memory,
};
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

const PROFILES: [&str; 2] = ["fw-z", "fw-3"];
/// The cores, and QEMU's machine for the steps: its Cortex-M3 runs the instructions of a Cortex-M0+ build.
const CORES: [(&str, &str, Machine); 2] = [
    ("thumbv6m-none-eabi", "Cortex-M0+", Machine::CORTEX_M3),
    ("thumbv7em-none-eabihf", "Cortex-M7", Machine::CORTEX_M7),
];
const STEPS_BIN: &str = "arming-steps";
/// The largest stack frame a ping may need, in bytes.
const PING_FRAME_MAX: u64 = 1024;
const PING: &str = "ping";
const CHECK: &str = "the deadline check, 3 levels armed";
/// Pings a second of a program that has all three levels: the client library sends one each quarter of the 500 ms.
const PINGS_OF_CLIENT: u64 = 3 * 8;
/// Steps that only prepare the next one start with this.
const PREPARES: char = '(';

/// Where the images come from and where they run.
pub struct Bench<'a> {
    pub root: &'a Path,
    /// Where QEMU runs, this PC when `None`
    pub qemu_host: Option<&'a str>,
    /// False: only flash and static memory
    pub qemu: bool,
}

pub fn run(bench: &Bench<'_>, filter: &Filter) -> Res<()> {
    let mut over = Vec::new();
    for (target, core, machine) in CORES {
        for (profile, async_) in filter.pairs(&PROFILES) {
            let mode = if async_ { "use_async" } else { "sync" };
            println!("\narmed levels, {target} ({core}), {profile}, {mode}");
            let build = Build {
                dir: bench.root.join("qemu_icount/arming_fw"),
                target,
                profile,
                async_,
            };
            build.show_sizes()?;
            if !bench.qemu {
                continue;
            }
            let steps = build.steps(bench, &machine, "arming")?;
            let without = build.steps(bench, &machine, "")?;
            show_steps(&steps, &without, async_)?;
            let frame = &steps.largest_frame(PING)?;
            if frame.0 > PING_FRAME_MAX {
                over.push(format!(
                    "{} B of {}, {core} {profile} {mode}",
                    frame.0, frame.1
                ));
            }
        }
    }
    if !over.is_empty() {
        let over = over.join("; ");
        return Err(format!("a ping needs a frame over {PING_FRAME_MAX} B: {over}").into());
    }
    Ok(())
}

/// The images of one core, profile and server.
struct Build<'a> {
    dir: PathBuf,
    target: &'a str,
    profile: &'a str,
    async_: bool,
}

impl Build<'_> {
    fn elf(&self, bin: &str, features: &str) -> Res<PathBuf> {
        eprintln!(
            "building {bin} for {} at {}, features {features:?}",
            self.target, self.profile
        );
        let status = cargo(&self.dir)
            .args(["rustc", "--profile", self.profile, "--target", self.target])
            .args(["--bin", bin, "--features", features])
            .args(["--", "-Z", "emit-stack-sizes"])
            .status()?;
        if !status.success() {
            return Err(format!("cargo rustc of {bin} failed").into());
        }
        let out = self.dir.join("target").join(self.target);
        Ok(out.join(self.profile).join(bin))
    }

    /// Flash and static memory of the board without the trait, with it, and without its property `state`.
    fn show_sizes(&self) -> Res<()> {
        let bin = if self.async_ {
            "arming-board"
        } else {
            "arming-board-blocking"
        };
        let size = |features: &str| -> Res<(i64, i64)> {
            let elf = self.elf(bin, features)?;
            Ok((
                flash_size(&elf)?.try_into()?,
                static_memory(&elf)?.try_into()?,
            ))
        };
        let without = size("")?;
        let bare = size("arming-no-state")?;
        let with = size("arming")?;
        println!(
            "  {:<46} {:>9} {:>17}",
            "a board that observes and streams:", "flash", "static memory"
        );
        for (what, (flash, ram)) in [
            ("without arming", without),
            ("3 levels armed", with),
            (
                "  more than without",
                (with.0 - without.0, with.1 - without.1),
            ),
            (
                "  of it, the property state",
                (with.0 - bare.0, with.1 - bare.1),
            ),
        ] {
            println!("  {what:<46} {flash:>7} B {ram:>15} B");
        }
        Ok(())
    }

    fn steps(&self, bench: &Bench<'_>, machine: &Machine, features: &str) -> Res<Steps> {
        let server = if self.async_ { "use-async" } else { "" };
        let elf = self.elf(STEPS_BIN, &format!("{features},{server}"))?;
        let text = qemu_icount_on(bench.root, &elf, bench.qemu_host, machine, &["--frames"])?;
        if !text.lines().any(|line| line == "arming: ok") {
            return Err(format!("{} did not get to its end:\n{text}", elf.display()).into());
        }
        Steps::read(&text)
    }
}

/// What the steps of a run cost, by their label.
struct Steps {
    costs: Vec<Cost>,
    /// Bytes below the caller of each step
    stack: BTreeMap<String, u64>,
    /// The largest frame in each step, and whose it is
    frames: BTreeMap<String, (u64, String)>,
}

impl Steps {
    fn read(text: &str) -> Res<Self> {
        let mut labels = Vec::new();
        let mut stack = BTreeMap::new();
        let mut frames: BTreeMap<String, (u64, String)> = BTreeMap::new();
        for line in text.lines() {
            if let Some((_, rest)) = line
                .strip_prefix("bracket=")
                .and_then(|l| l.split_once(' '))
            {
                labels.extend(rest.split_once(" run=").map(|(label, _)| label.to_string()));
            } else if let Some((bytes, label)) = numbered(line, "stack ") {
                let most: &mut u64 = stack.entry(label.to_string()).or_default();
                *most = bytes.max(*most);
            } else if let Some(rest) = line.strip_prefix("frame ") {
                let (bracket, rest) = rest.split_once(": ").ok_or("bad frame line")?;
                let (bytes, name) = numbered(rest, "").ok_or("bad frame line")?;
                let label = bracket.parse::<usize>()?.checked_sub(1);
                let label = label
                    .and_then(|at| labels.get(at))
                    .ok_or("a frame of no step")?;
                let most = frames.entry(label.clone()).or_default();
                if bytes > most.0 {
                    *most = (bytes, plain_name(name));
                }
            }
        }
        Ok(Self {
            costs: parse_icount(text)?,
            stack,
            frames,
        })
    }

    fn cost(&self, label: &str) -> Res<&Cost> {
        let cost = self.costs.iter().find(|cost| cost.label == label);
        cost.ok_or_else(|| format!("no step {label}").into())
    }

    fn largest_frame(&self, label: &str) -> Res<&(u64, String)> {
        self.frames
            .get(label)
            .ok_or_else(|| format!("no frame of {label}").into())
    }

    fn show(&self) -> Res<()> {
        for cost in self
            .costs
            .iter()
            .filter(|cost| !cost.label.starts_with(PREPARES))
        {
            let (frame, name) = self.largest_frame(&cost.label)?;
            let stack = self
                .stack
                .get(&cost.label)
                .ok_or("a step without its stack")?;
            println!(
                "  {:<46} {:>7} {stack:>6} B {frame:>6} B  {name}",
                cost.label, cost.warm
            );
        }
        Ok(())
    }
}

fn show_steps(steps: &Steps, without: &Steps, async_: bool) -> Res<()> {
    println!(
        "  {:<46} {:>7} {:>8} {:>8}",
        "through the link:", "instr.", "stack", "largest frame"
    );
    steps.show()?;
    // the async server looks at the deadlines while it serves the ping
    let check = if async_ { 0 } else { steps.cost(CHECK)?.warm };
    let ping = steps.cost(PING)?.warm + check;
    println!(
        "  {:<46} {ping:>7} instructions a second",
        "one level pinged once a second"
    );
    println!(
        "  {:<46} {:>7} instructions a second",
        "3 levels, 8 pings a second each",
        ping * PINGS_OF_CLIENT
    );
    println!("  without arming:");
    without.show()
}

/// `<number> <rest>` after `prefix`.
fn numbered<'l>(line: &'l str, prefix: &str) -> Option<(u64, &'l str)> {
    let (number, rest) = line.strip_prefix(prefix)?.split_once(' ')?;
    Some((number.parse().ok()?, rest))
}

/// The last parts of a function's demangled name, without generic arguments and the trait it is of.
fn plain_name(name: &str) -> String {
    let mut plain = String::new();
    // for each open `<`: whether it is the type of `<Type as Trait>::function`, whose name stays
    let mut open: Vec<bool> = Vec::new();
    let mut rest = name;
    while let Some(c) = rest.chars().next() {
        let keeps = open.iter().all(|is_type| *is_type);
        if keeps && let Some(after) = rest.strip_prefix(" as ") {
            // the trait goes, up to the end of its `<Type as Trait>`
            let mut depth = 0;
            let end = after.find(|c| {
                depth += i32::from(c == '<') - i32::from(c == '>');
                depth < 0
            });
            rest = end.and_then(|end| after.get(end..)).unwrap_or_default();
            continue;
        }
        match c {
            '<' => open.push(plain.is_empty()),
            '>' => {
                open.pop();
            }
            _ if keeps => plain.push(c),
            _ => {}
        }
        rest = rest.get(c.len_utf8()..).unwrap_or_default();
    }
    let parts: Vec<&str> = plain
        .split("::")
        .filter(|part| !part.is_empty() && !part.starts_with('{'))
        .collect();
    let from = parts.len().saturating_sub(3);
    parts.get(from..).unwrap_or_default().join("::")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names_lose_their_generic_arguments() {
        for (name, plain) in [
            (
                "<ww_device::blocking::Core<..>>::run::<arming_steps::board::Board>",
                "blocking::Core::run",
            ),
            (
                "<ww_device::server::PollOutOfLine<..> as core::future::future::Future>::poll",
                "server::PollOutOfLine::poll",
            ),
            (
                "<ww_client_server::Request as shrink_wrap::traits::DeserializeShrinkWrap>::des_shrink_wrap",
                "ww_client_server::Request::des_shrink_wrap",
            ),
            (
                "arming_steps::device::serve::{closure#0}",
                "arming_steps::device::serve",
            ),
        ] {
            assert_eq!(plain_name(name), plain);
        }
    }

    #[test]
    fn a_step_has_its_stack_and_its_largest_frame() {
        let text = "bracket=0 ping run=0 ops=1\nstack 500 ping\nbracket=1 ping run=1 ops=1\nstack 480 ping\n\
                    arming: ok\nbracket 1: 90 instructions\nframe 1: 400 a::b\nframe 1: 8 c\n\
                    bracket 2: 70 instructions\nframe 2: 410 a::d";
        let steps = Steps::read(text).unwrap();
        assert_eq!(steps.cost("ping").unwrap().warm, 70);
        assert_eq!(steps.stack["ping"], 500);
        assert_eq!(
            steps.largest_frame("ping").unwrap(),
            &(410, "a::d".to_string())
        );
    }
}
