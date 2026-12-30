//! Runs the units firmware budget (TEST-27) and prints one table: `ww_si::Fixed` against the plain fields it
//! replaces, each case in instructions (Cortex-M3 under QEMU, `qemu_icount`), flash and stack per function (from the
//! ELF's symbols and `.stack_sizes`), and, with `--cycles`, in core clock cycles on the STM32H725 (DWT `CYCCNT`).
//!
//! ```text
//! cargo run --release -- --elf [--targets T1,T2]     # plain against Fixed code per function, see elf_diff.rs
//! cargo run --release -- --flash [--targets T1,T2]   # flash of a server: floor and bytes per resource (TEST-30)
//! cargo run --release -- --attribute ELF [--gen GENERATED.rs] [--top N] [--sites PATTERN]   # bytes by inlined frame, see attribute.rs
//! cargo run --release -- --detail [--qemu-host HOST]   # a refusal with a text detail against a typed one (API-80)
//! cargo run --release -- --answers                       # a constant answer encoded per call against ready bytes (SRV-121)
//! cargo run --release -- --holds                         # holds on trait levels, and a device without a declaration (SRV-118)
//! cargo run --release -- --arming [--qemu-host HOST]   # levels armed through the trait Arming (SRV-122), after --holds too
//! cargo run --release -- --staged [--qemu-host HOST]   # staged properties, a commit and the queue of requests at a time (API-66)
//! cargo run --release -- --chorus [--qemu-host HOST]   # a Chorus node on CAN (CBUS-3)
//! cargo run --release -- --request-table [--qemu-host HOST]   # a client's request table (CLT-118)
//! cargo run --release -- --client [--qemu-host HOST]   # the client for firmware (CLT-14)
//! cargo run --release -- --guard                     # the no-float guard (TEST-33) alone: fails on a forbidden symbol
//! cargo run --release -- --flash [--guard-report]    # the flash budget, then the guard (`--guard-report`: never fails)
//! cargo run --release -- --queue-guard               # the event queue guard (SRV-66): fails on a part an async server doesn't use
//! cargo run --release -- --requests [--qemu-host HOST] [--cycles [--probe-host HOST]] # per request of a server (TEST-30)
//!     --profiles fw-z,fw-3 and --modes sync,use_async limit --flash and --requests to some of their builds;
//!     `--profiles fw-s` builds at opt-level "s" instead, which neither runs by default
//! cargo run --release -- --snapshot DIR [--tree PATH] [--stage DIR] [--boards B1,B2]   # bundle and firmware digests, see zero_cost.rs
//! cargo run --release -- --compare A B               # fails on any digest that differs (TEST-34)
//! cargo run --release -- [--profile fw-z|fw-3|fw-s] [--qemu-host HOST] [--cycles [--chip CHIP]] [--bin-dir DIR]
//! ```
//!
//! The bench is `examples_mcu/mcu_qemu/src/unit_budget.rs`: every case is `<group>: plain` and `<group>: Fixed`
//! (the first variant of a group is its baseline), every function under test `plain_<name>` / `fixed_<name>`.
//! `--profile` is a profile of `mcu_qemu/Cargo.toml` (`fw-z` is the shipped firmware's: fat LTO, one codegen unit,
//! `opt-level = "z"`; `fw-3` the same at 3). `--qemu-host HOST` runs QEMU there over ssh (this PC has no
//! `qemu-system-arm`): the ELF and `qemu_icount` are copied to `/tmp/ww-units-budget` on HOST, which needs cargo.
//! `--cycles` flashes the board behind the probe (`--probe VID:PID` or `PROBE_RS_PROBE` picks one), replacing its
//! firmware; `--no-qemu` skips the QEMU run on a PC without it.

mod answers;
mod arming;
mod attribute;
mod chorus;
mod client;
mod detail;
mod elf_diff;
mod flash;
mod holds;
mod no_f64_guard;
mod queue_guard;
mod requests;
mod staged;
mod steps;
mod table;
mod zero_cost;

use object::{Object, ObjectSection, ObjectSymbol};
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::process::{Command, ExitCode, Stdio};

pub type Res<T> = Result<T, Box<dyn std::error::Error>>;

const QEMU_BIN: &str = "qemu-unit-budget";
const CYCLES_BIN: &str = "stm32h725ig-unit-budget-cycles";
/// The Cortex-M cores of the ELF proof (`--elf`): M0/M0+, M4F/M7 and M33.
const ELF_TARGETS: [&str; 3] = [
    "thumbv6m-none-eabi",
    "thumbv7em-none-eabihf",
    "thumbv8m.main-none-eabihf",
];
/// The shipping opt-levels, as profiles of `mcu_qemu/Cargo.toml`.
const ELF_PROFILES: [&str; 2] = ["fw-z", "fw-3"];
/// Wall-clock seconds QEMU and the board run get before they are stopped.
const TIMEOUT_S: u32 = 300;

struct Args {
    profile: String,
    qemu_host: Option<String>,
    cycles: bool,
    /// `--cycles`: the PC the board's probe is on, reached over ssh; this PC when not given.
    probe_host: Option<String>,
    /// `--probe VID:PID`: the debug probe to use (probe-rs `--probe`); `PROBE_RS_PROBE` when not given.
    probe: Option<String>,
    /// `--no-qemu`: skip the QEMU instruction run (a PC without `qemu-system-arm`, for the board's cycles alone).
    no_qemu: bool,
    chip: String,
    /// Compare the plain and Fixed code in the ELFs of these targets and both profiles instead of running anything.
    elf: bool,
    /// The flash budget of a server (TEST-30, `flash.rs`) instead of the units budget.
    flash: bool,
    /// Instructions per request of a server (TEST-30, `requests.rs`) instead of the units budget.
    requests: bool,
    /// A refusal with a text detail against a typed one (API-80, `detail.rs`).
    detail: bool,
    /// A constant answer, encoded per call and made at build time (SRV-121, `answers.rs`).
    answers: bool,
    /// Holds on trait levels (SRV-118, `holds.rs`).
    holds: bool,
    /// Levels armed through the trait `Arming` (SRV-122, `arming.rs`).
    arming: bool,
    /// Staged properties, a commit and the queue of requests at a shared time (API-66, `staged.rs`).
    staged: bool,
    /// A Chorus node on CAN (CBUS-3, `chorus.rs`).
    chorus: bool,
    /// A client's request table (CLT-118, `table.rs`).
    request_table: bool,
    /// The blocking client for firmware (CLT-14, `client.rs`).
    client: bool,
    /// The no-float guard (TEST-33) alone, without the flash budget.
    guard: bool,
    /// `--flash` / `--guard`: the guard only reports, instead of failing the run when a build links what its group
    /// forbids.
    guard_report: bool,
    /// The event queue guard (SRV-66, `queue_guard.rs`) alone.
    queue_guard: bool,
    targets: Vec<String>,
    /// Attribute the bytes of this ELF to inlined frames (TEST-32) instead of running anything.
    attribute: Option<PathBuf>,
    generated: Option<PathBuf>,
    /// `--attribute`: also the call sites of the innermost functions whose name contains this.
    sites: Option<String>,
    top: usize,
    /// `--flash` / `--requests`: only these profiles and modes (`sync`, `use_async`); empty is all.
    profiles: Vec<String>,
    modes: Vec<String>,
    /// Write the zero-cost snapshot (TEST-34) of `tree` into this directory instead of running anything.
    snapshot: Option<PathBuf>,
    /// `--snapshot`: the checkout to snapshot; this repository when not given.
    tree: Option<PathBuf>,
    /// `--snapshot`: where the tree is copied to and built; one directory per checkout of this repository in the
    /// user's cache when not given.
    stage: Option<PathBuf>,
    /// `--snapshot`: only the builds of these boards; empty is all, `none` no firmware.
    boards: Vec<String>,
    /// Compare two zero-cost snapshots (TEST-34) instead of running anything.
    compare: Option<(PathBuf, PathBuf)>,
}

fn parse_args() -> Res<Args> {
    let mut args = Args {
        profile: "fw-z".into(),
        qemu_host: None,
        cycles: false,
        probe_host: None,
        probe: None,
        no_qemu: false,
        chip: "STM32H725IGKx".into(),
        elf: false,
        flash: false,
        requests: false,
        detail: false,
        answers: false,
        holds: false,
        arming: false,
        staged: false,
        chorus: false,
        request_table: false,
        client: false,
        guard: false,
        guard_report: false,
        queue_guard: false,
        targets: ELF_TARGETS.iter().map(|t| t.to_string()).collect(),
        attribute: None,
        generated: None,
        sites: None,
        top: 25,
        profiles: Vec::new(),
        modes: Vec::new(),
        snapshot: None,
        tree: None,
        stage: None,
        boards: Vec::new(),
        compare: None,
    };
    let mut it = std::env::args().skip(1);
    while let Some(a) = it.next() {
        let mut value = |name: &str| it.next().ok_or_else(|| format!("{name} needs a value"));
        match a.as_str() {
            "--profile" => args.profile = value("--profile")?,
            "--qemu-host" => args.qemu_host = Some(value("--qemu-host")?),
            "--chip" => args.chip = value("--chip")?,
            "--cycles" => args.cycles = true,
            "--probe-host" => args.probe_host = Some(value("--probe-host")?),
            "--probe" => args.probe = Some(value("--probe")?),
            "--no-qemu" => args.no_qemu = true,
            "--elf" => args.elf = true,
            "--flash" => {
                args.flash = true;
                args.targets = vec!["thumbv6m-none-eabi".into()];
            }
            "--attribute" => args.attribute = Some(value("--attribute")?.into()),
            "--gen" => args.generated = Some(value("--gen")?.into()),
            "--sites" => args.sites = Some(value("--sites")?),
            "--top" => args.top = value("--top")?.parse()?,
            "--requests" => args.requests = true,
            "--detail" => args.detail = true,
            "--answers" => args.answers = true,
            "--holds" => args.holds = true,
            "--arming" => args.arming = true,
            "--staged" => args.staged = true,
            "--chorus" => args.chorus = true,
            "--request-table" => args.request_table = true,
            "--client" => args.client = true,
            "--guard" => args.guard = true,
            "--guard-report" => args.guard_report = true,
            "--queue-guard" => args.queue_guard = true,
            "--profiles" => {
                args.profiles = value("--profiles")?
                    .split(',')
                    .map(str::to_string)
                    .collect()
            }
            "--snapshot" => args.snapshot = Some(value("--snapshot")?.into()),
            "--tree" => args.tree = Some(value("--tree")?.into()),
            "--stage" => args.stage = Some(value("--stage")?.into()),
            "--boards" => args.boards = value("--boards")?.split(',').map(str::to_string).collect(),
            "--compare" => {
                let a = value("--compare")?;
                let b = value("--compare")?;
                args.compare = Some((a.into(), b.into()));
            }
            "--modes" => args.modes = value("--modes")?.split(',').map(str::to_string).collect(),
            "--targets" => {
                args.targets = value("--targets")?.split(',').map(str::to_string).collect()
            }
            _ => return Err(format!("unknown argument {a}, see the top of src/main.rs").into()),
        }
    }
    Ok(args)
}

/// Which of the shipped profiles and server modes `--flash` and `--requests` build.
pub struct Filter {
    profiles: Vec<String>,
    modes: Vec<String>,
}

impl Filter {
    /// The `(profile, use_async)` pairs to build, of `profiles` and both modes.
    pub fn pairs(&self, profiles: &[&'static str]) -> Vec<(&'static str, bool)> {
        let mut pairs = Vec::new();
        for &profile in profiles {
            for (async_, mode) in [(false, "sync"), (true, "use_async")] {
                // `fw-s` only when asked for: it is the opt-level of some firmware (rePort), not of the budget
                let profile_ok = if self.profiles.is_empty() {
                    profile != "fw-s"
                } else {
                    self.profiles.iter().any(|p| p == profile)
                };
                let mode_ok = self.modes.is_empty() || self.modes.iter().any(|m| m == mode);
                if profile_ok && mode_ok {
                    pairs.push((profile, async_));
                }
            }
        }
        pairs
    }
}

impl Args {
    fn filter(&self) -> Filter {
        Filter {
            profiles: self.profiles.clone(),
            modes: self.modes.clone(),
        }
    }
}

fn main() -> ExitCode {
    match parse_args().and_then(|a| run(&a)) {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("error: {e}");
            ExitCode::FAILURE
        }
    }
}

/// `cargo` in `dir` with that project's own `rust-toolchain.toml` (the one this tool runs with is not passed down).
pub fn cargo(dir: &Path) -> Command {
    let mut cmd = Command::new("cargo");
    cmd.current_dir(dir).env_remove("RUSTUP_TOOLCHAIN");
    cmd
}

/// Runs `cmd`, its stderr passed through, and returns its stdout.
fn output(cmd: &mut Command) -> Res<String> {
    let out = cmd.stderr(Stdio::inherit()).output()?;
    if !out.status.success() {
        return Err(format!("{cmd:?} failed: {}", out.status).into());
    }
    Ok(String::from_utf8_lossy(&out.stdout).into_owned())
}

/// The disassembly of `elf` by the `llvm-objdump` of the pinned toolchain (its `llvm-tools` component), so a machine
/// needs no LLVM of its own; `demangle` writes Rust names out.
fn disassemble(elf: &Path, demangle: bool) -> Res<String> {
    let libdir = output(Command::new("rustc").args(["--print", "target-libdir"]))?;
    let objdump = Path::new(libdir.trim()).with_file_name("bin/llvm-objdump");
    if !objdump.exists() {
        return Err(format!(
            "no {}: `rustup component add llvm-tools`",
            objdump.display()
        )
        .into());
    }
    let mut cmd = Command::new(objdump);
    cmd.args(["-d", "--no-show-raw-insn"]);
    if demangle {
        cmd.arg("-C");
    }
    output(cmd.arg(elf))
}

/// Symbol size of `name` (demangled) in `elf`; `None` when the linker left it out.
pub fn flash_of_symbol(elf: &Path, name: &str) -> Option<u64> {
    let data = std::fs::read(elf).ok()?;
    let file = object::File::parse(&*data).ok()?;
    file.symbols()
        .find(|s| {
            s.name()
                .is_ok_and(|n| format!("{:#}", rustc_demangle::demangle(n)) == name)
        })
        .map(|s| s.size())
}

/// The symbols of `elf` whose demangled name contains one of `names`, as `(name, bytes)`.
pub(crate) fn matching_symbols(elf: &Path, names: &[&str]) -> Res<Vec<(String, u64)>> {
    let data = std::fs::read(elf)?;
    let file = object::File::parse(&*data)?;
    let mut found = Vec::new();
    for s in file.symbols() {
        let Ok(name) = s.name() else { continue };
        let name = format!("{:#}", rustc_demangle::demangle(name));
        if names.iter().any(|n| name.contains(n)) {
            found.push((name, s.size()));
        }
    }
    Ok(found)
}

/// Count and bytes of the symbols of `elf` whose demangled name contains one of `names` (used by `flash.rs`'s
/// checks).
pub(crate) fn symbols(elf: &Path, names: &[&str]) -> Res<(usize, u64)> {
    let found = matching_symbols(elf, names)?;
    Ok((found.len(), found.iter().map(|(_, b)| b).sum()))
}

/// Builds the bench for every core and profile and compares the plain and Fixed code of each pair (a differing pair is the
/// one worth measuring on a board).
fn run_elf(args: &Args, qemu_dir: &Path) -> Res<()> {
    let mut differing = 0;
    for target in &args.targets {
        for profile in ELF_PROFILES {
            eprintln!("building {QEMU_BIN} for {target} at profile {profile}");
            build_qemu_bin(qemu_dir, profile, "", target)?;
            let elf = qemu_dir
                .join("target")
                .join(target)
                .join(profile)
                .join(QEMU_BIN);
            let rows = elf_diff::print(&format!("{target}, profile {profile}"), &elf)?;
            differing += rows.iter().filter(|(_, v)| !v.identical()).count();
        }
    }
    println!(
        "\n{differing} pair(s) with different code: cycles on silicon are needed only for those; identical instructions cost identical cycles"
    );
    Ok(())
}

fn run(args: &Args) -> Res<()> {
    if let Some(elf) = &args.attribute {
        return attribute::print(
            elf,
            args.generated.as_deref(),
            args.top,
            args.sites.as_deref(),
        );
    }
    let root = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("..");
    if let Some((a, b)) = &args.compare {
        return zero_cost::compare(a, b);
    }
    if let Some(dir) = &args.snapshot {
        let tree = args.tree.clone().unwrap_or_else(|| root.join(".."));
        let stage = match &args.stage {
            Some(stage) => stage.clone(),
            None => zero_cost::default_stage(&root.join("..").canonicalize()?)?,
        };
        std::fs::create_dir_all(dir)?;
        let scope = zero_cost::Scope {
            tree: &tree,
            stage: &stage,
            boards: &args.boards,
        };
        return zero_cost::snapshot(dir, &scope);
    }
    let qemu_dir = root.join("mcu_qemu");
    if args.elf {
        return run_elf(args, &qemu_dir);
    }
    if args.guard {
        return no_f64_guard::run(&qemu_dir, !args.guard_report);
    }
    if args.queue_guard {
        return queue_guard::run(&qemu_dir);
    }
    if args.flash {
        flash::run(&args.targets, &args.filter(), &qemu_dir)?;
        return no_f64_guard::run(&qemu_dir, !args.guard_report);
    }
    if args.detail {
        return detail::run(
            &root,
            &args.filter(),
            &qemu_dir,
            args.qemu_host.as_deref(),
            !args.no_qemu,
        );
    }
    if args.answers {
        return answers::run(&args.filter(), &qemu_dir);
    }
    if args.holds {
        holds::run(&args.filter(), &qemu_dir)?;
    }
    if args.holds || args.arming {
        let bench = arming::Bench {
            root: &root,
            qemu_host: args.qemu_host.as_deref(),
            qemu: !args.no_qemu,
        };
        return arming::run(&bench, &args.filter());
    }
    if args.staged {
        return staged::run(
            &root,
            &args.filter(),
            &qemu_dir,
            args.qemu_host.as_deref(),
            !args.no_qemu,
        );
    }
    if args.chorus {
        return chorus::run(
            &root,
            &args.filter(),
            &qemu_dir,
            args.qemu_host.as_deref(),
            !args.no_qemu,
        );
    }
    if args.request_table {
        return table::run(
            &root,
            &args.filter(),
            &qemu_dir,
            args.qemu_host.as_deref(),
            !args.no_qemu,
        );
    }
    if args.client {
        return client::run(
            &root,
            &args.filter(),
            &qemu_dir,
            args.qemu_host.as_deref(),
            !args.no_qemu,
        );
    }
    if args.requests {
        let probe = args.cycles.then(|| requests::Probe {
            chip: &args.chip,
            host: args.probe_host.as_deref(),
            probe: args.probe.as_deref(),
        });
        return requests::run(
            &root,
            &args.filter(),
            &qemu_dir,
            args.qemu_host.as_deref(),
            !args.no_qemu,
            probe,
        );
    }
    eprintln!("building {QEMU_BIN} at profile {}", args.profile);
    let elf = qemu_dir
        .join("target/thumbv7m-none-eabi")
        .join(&args.profile)
        .join(QEMU_BIN);
    // the flash of a build with only the plain cases and one with only the Fixed ones, the whole image each
    let mut flash = Vec::new();
    for features in ["only-plain", "only-fixed", ""] {
        build_qemu_bin(&qemu_dir, &args.profile, features, "thumbv7m-none-eabi")?;
        flash.push(flash_size(&elf)?);
    }
    let funcs = functions(&elf)?;

    let instr = if args.no_qemu {
        Vec::new()
    } else {
        eprintln!("running {QEMU_BIN} under QEMU");
        let icount = qemu_icount(&root, &elf, args.qemu_host.as_deref())?;
        parse_icount(&icount)?
    };

    let cycles = if args.cycles {
        Some(board_cycles(
            &root,
            &args.chip,
            &args.profile,
            args.probe.as_deref(),
        )?)
    } else {
        None
    };

    println!("profile {} (Cortex-M3 under QEMU)", args.profile);
    print_cases(&instr, cycles.as_deref());
    println!(
        "\nflash of the whole image (code, read-only data, vector table): {} bytes with the plain cases only, {} with the Fixed cases only ({:+})",
        flash[0],
        flash[1],
        flash[1] as i64 - flash[0] as i64
    );
    print_functions(&funcs);
    Ok(())
}

/// Builds the QEMU bin with `features` and `-Z emit-stack-sizes`.
fn build_qemu_bin(dir: &Path, profile: &str, features: &str, target: &str) -> Res<()> {
    let mut cmd = cargo(dir);
    cmd.args([
        "rustc",
        "--profile",
        profile,
        "--target",
        target,
        "--bin",
        QEMU_BIN,
    ]);
    if !features.is_empty() {
        cmd.args(["--features", features]);
    }
    if !cmd
        .args(["--", "-Z", "emit-stack-sizes"])
        .status()?
        .success()
    {
        return Err("cargo rustc failed".into());
    }
    Ok(())
}

/// Bytes of the ELF that sit in flash: every allocated section that has contents (not `.bss`).
pub fn flash_size(elf: &Path) -> Res<u64> {
    allocated(elf, |s| s.kind() != object::SectionKind::UninitializedData)
}

/// Bytes of the ELF's statics: every allocated section that is written to. The stack is not in it.
pub fn static_memory(elf: &Path) -> Res<u64> {
    allocated(
        elf,
        |s| matches!(s.flags(), object::SectionFlags::Elf { sh_flags } if sh_flags & 1 != 0),
    )
}

/// The size of the allocated sections that `counts`.
fn allocated(elf: &Path, counts: impl Fn(&object::Section<'_, '_>) -> bool) -> Res<u64> {
    let data = std::fs::read(elf)?;
    let file = object::File::parse(&*data)?;
    Ok(file
        .sections()
        .filter(|s| {
            let alloc =
                matches!(s.flags(), object::SectionFlags::Elf { sh_flags } if sh_flags & 2 != 0);
            alloc && counts(s)
        })
        .map(|s| s.size())
        .sum())
}

/// What a case cost: cold run and warm run (the smallest of the others), for `ops` operations.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct Cost {
    pub label: String,
    pub ops: u64,
    pub cold: u64,
    pub warm: u64,
}

/// Instructions from `qemu_icount`'s output: the `bracket=N <label> run=R ops=K` lines the bin prints, then the
/// `bracket N: X instructions` lines the tool prints (N counts from 1).
pub(crate) fn parse_icount(text: &str) -> Res<Vec<Cost>> {
    let mut brackets: Vec<(String, u64, u64)> = Vec::new(); // label, run, ops
    let mut counts: BTreeMap<usize, u64> = BTreeMap::new();
    for line in text.lines() {
        if let Some(rest) = line.strip_prefix("bracket=") {
            let (_, rest) = rest.split_once(' ').ok_or("bad bracket line")?;
            let (label, rest) = rest.rsplit_once(" run=").ok_or("bad bracket line")?;
            let (run, ops) = rest.split_once(" ops=").ok_or("bad bracket line")?;
            brackets.push((label.into(), run.parse()?, ops.parse()?));
        } else if let Some(rest) = line.strip_prefix("bracket ") {
            let (n, rest) = rest.split_once(": ").ok_or("bad count line")?;
            let count = rest.strip_suffix(" instructions").ok_or("bad count line")?;
            counts.insert(n.parse()?, count.parse()?);
        }
    }
    if brackets.is_empty() || counts.len() != brackets.len() {
        return Err(format!(
            "{} bracket lines but {} counts, did QEMU run to the end?\n{text}",
            brackets.len(),
            counts.len()
        )
        .into());
    }
    let samples = brackets
        .into_iter()
        .enumerate()
        .map(|(i, (label, run, ops))| (label, ops, run, counts[&(i + 1)]));
    Ok(collect(samples))
}

/// Groups `(label, ops, run, value)` samples into one [Cost] per label, in first-seen order.
fn collect(samples: impl Iterator<Item = (String, u64, u64, u64)>) -> Vec<Cost> {
    let mut costs: Vec<Cost> = Vec::new();
    for (label, ops, run, value) in samples {
        let i = match costs.iter().position(|c| c.label == label) {
            Some(i) => i,
            None => {
                costs.push(Cost {
                    label,
                    ops,
                    cold: 0,
                    warm: u64::MAX,
                });
                costs.len() - 1
            }
        };
        if run == 0 {
            costs[i].cold = value;
        } else {
            costs[i].warm = costs[i].warm.min(value);
        }
    }
    costs
}

/// A core and a board that QEMU has with it.
pub(crate) struct Machine {
    cpu: &'static str,
    board: &'static str,
}

impl Machine {
    pub const CORTEX_M3: Self = Self {
        cpu: "cortex-m3",
        board: "lm3s6965evb",
    };
    pub const CORTEX_M7: Self = Self {
        cpu: "cortex-m7",
        board: "mps2-an500",
    };
}

/// Runs `qemu_icount` on the ELF on a Cortex-M3, here or on `host` over ssh.
pub(crate) fn qemu_icount(root: &Path, elf: &Path, host: Option<&str>) -> Res<String> {
    qemu_icount_on(root, elf, host, &Machine::CORTEX_M3, &[])
}

/// Runs `qemu_icount` on the ELF on `machine` with `options`, here or on `host` over ssh.
pub(crate) fn qemu_icount_on(
    root: &Path,
    elf: &Path,
    host: Option<&str>,
    machine: &Machine,
    options: &[&str],
) -> Res<String> {
    let args = [machine.cpu, machine.board];
    let mut limits = vec![
        "--max-insns=50000000".to_string(),
        format!("--timeout={TIMEOUT_S}"),
    ];
    limits.extend(options.iter().map(|option| option.to_string()));
    let Some(host) = host else {
        return output(
            cargo(&root.join("qemu_icount"))
                .args(["run", "-q", "--release", "--"])
                .args(args)
                .arg(elf)
                .args(&limits),
        );
    };
    let remote = "/tmp/ww-units-budget";
    output(Command::new("ssh").args([host, &format!("mkdir -p {remote}")]))?;
    output(
        Command::new("rsync")
            .args(["-az", "--exclude", "target"])
            .arg(root.join("qemu_icount"))
            .arg(elf)
            .arg(format!("{host}:{remote}/")),
    )?;
    let elf_name = elf
        .file_name()
        .and_then(|n| n.to_str())
        .ok_or("bad elf path")?;
    output(Command::new("ssh").arg(host).arg(format!(
        "cd {remote}/qemu_icount && cargo run -q --release -- {} ../{elf_name} {}",
        args.join(" "),
        limits.join(" ")
    )))
}

/// Cycles from the board: builds the cycles bin and runs it with probe-rs until it prints `done`.
fn board_cycles(root: &Path, chip: &str, profile: &str, probe: Option<&str>) -> Res<Vec<Cost>> {
    // the board's release profile is `fw-z`'s; the others change only its opt-level
    let opt_level = profile.strip_prefix("fw-").filter(|o| *o != "z");
    board_cycles_of(root, chip, CYCLES_BIN, opt_level, None, probe)
}

/// Cycles from the board, of `bin` of `usb_stm32h725ig` at its release profile (fat LTO, `opt-level = "z"`, the
/// shipped one) or at `opt_level` (`"3"`, built into a target dir of its own), run with probe-rs here or on
/// `probe_host` over ssh (the ELF is copied to `/tmp/ww-units-budget` there).
pub(crate) fn board_cycles_of(
    root: &Path,
    chip: &str,
    bin: &str,
    opt_level: Option<&str>,
    probe_host: Option<&str>,
    probe: Option<&str>,
) -> Res<Vec<Cost>> {
    let dir = root.join("usb_stm32h725ig");
    let target_dir = match opt_level {
        Some(o) => dir.join(format!("target/opt-{o}")),
        None => dir.join("target"),
    };
    eprintln!("building {bin} at opt-level {}", opt_level.unwrap_or("z"));
    let mut cmd = cargo(&dir);
    cmd.args(["build", "--release", "--bin", bin])
        .env("CARGO_TARGET_DIR", &target_dir);
    if let Some(o) = opt_level {
        cmd.env("CARGO_PROFILE_RELEASE_OPT_LEVEL", o);
    }
    if !cmd.status()?.success() {
        return Err("cargo build of the cycles bin failed".into());
    }
    let elf = target_dir.join("thumbv7em-none-eabihf/release").join(bin);
    eprintln!("running it on {chip}");
    let timeout = format!("{TIMEOUT_S}s");
    let probe_args: Vec<&str> = probe.map_or_else(Vec::new, |p| vec!["--probe", p]);
    let mut cmd = match probe_host {
        None => {
            let mut cmd = Command::new("timeout");
            // probe-rs installed with cargo lives in `~/.cargo/bin`, which a non-login shell may not have on PATH
            cmd.env("PATH", path_with_cargo_bin());
            cmd.args([&timeout, "probe-rs", "run", "--chip", chip]);
            cmd.args(probe_args);
            cmd.arg(elf);
            cmd
        }
        Some(host) => {
            let remote = "/tmp/ww-units-budget";
            output(Command::new("ssh").args([host, &format!("mkdir -p {remote}")]))?;
            output(
                Command::new("scp")
                    .arg("-q")
                    .arg(&elf)
                    .arg(format!("{host}:{remote}/{bin}")),
            )?;
            // ssh runs without the login profile: cargo's bin dir, where probe-rs is installed, isn't on PATH
            let mut cmd = Command::new("ssh");
            cmd.arg(host).arg(format!(
                "PATH=$HOME/.cargo/bin:$PATH timeout {timeout} probe-rs run --chip {chip} {} {remote}/{bin}",
                probe_args.join(" ")
            ));
            cmd
        }
    };
    // the bin idles in wfi after `done`, so `timeout` always ends probe-rs: its output counts once `done` is in it
    let out = cmd.stderr(Stdio::inherit()).output()?;
    let text = String::from_utf8_lossy(&out.stdout).into_owned();
    if !text
        .lines()
        .any(|l| l.contains("INFO ] done") || l.ends_with(" done"))
    {
        return Err(format!(
            "no result from the board in {TIMEOUT_S} s (is {chip} behind the probe?), probe-rs: {}",
            out.status
        )
        .into());
    }
    parse_cycles(&text)
}

/// `PATH` with `~/.cargo/bin` in front.
fn path_with_cargo_bin() -> std::ffi::OsString {
    let mut dirs: Vec<PathBuf> = Vec::new();
    if let Some(home) = std::env::var_os("HOME") {
        dirs.push(PathBuf::from(home).join(".cargo/bin"));
    }
    dirs.extend(std::env::split_paths(
        &std::env::var_os("PATH").unwrap_or_default(),
    ));
    std::env::join_paths(dirs).unwrap_or_default()
}

/// The defmt lines `<label> | ops=K cycles cold=C warm=W ..` of the cycles bin.
fn parse_cycles(text: &str) -> Res<Vec<Cost>> {
    let mut costs = Vec::new();
    for line in text.lines() {
        let Some((head, rest)) = line.split_once(" | ops=") else {
            continue;
        };
        // `0.001 INFO label` or `0.001 [INFO ] label`, as probe-rs versions print it
        let label = head
            .rsplit_once("INFO")
            .map_or(head, |(_, l)| l)
            .trim_start_matches([' ', ']'])
            .trim();
        let field = |name: &str| -> Res<u64> {
            let (_, after) = rest.split_once(name).ok_or("bad cycles line")?;
            let num: String = after.chars().take_while(char::is_ascii_digit).collect();
            Ok(num.parse()?)
        };
        costs.push(Cost {
            label: label.into(),
            ops: rest.split(' ').next().ok_or("bad cycles line")?.parse()?,
            cold: field("cold=")?,
            warm: field("warm=")?,
        });
    }
    if costs.is_empty() {
        return Err(format!("no cycles lines in the output:\n{text}").into());
    }
    Ok(costs)
}

/// Splits `"group: variant"`.
fn split_label(label: &str) -> (&str, &str) {
    label.split_once(": ").unwrap_or((label, ""))
}

fn print_cases(instr: &[Cost], cycles: Option<&[Cost]>) {
    if !instr.is_empty() {
        println!("\ninstructions per operation, warm run (the cold run in brackets)");
        print_table(instr);
    }
    if let Some(cycles) = cycles {
        println!(
            "\nDWT cycles per operation on the STM32H725 (540 MHz), warm run (cold in brackets)"
        );
        print_table(cycles);
    }
}

fn print_table(costs: &[Cost]) {
    println!(
        "{:<20} {:>22} {:>22} {:>9}",
        "case", "plain", "Fixed", "Fixed/plain"
    );
    let mut groups: Vec<&str> = Vec::new();
    for c in costs {
        let g = split_label(&c.label).0;
        if !groups.contains(&g) {
            groups.push(g);
        }
    }
    for g in groups {
        let variants: Vec<&Cost> = costs
            .iter()
            .filter(|c| split_label(&c.label).0 == g)
            .collect();
        let cell = |c: &Cost| {
            format!(
                "{:.1} ({:.1})",
                c.warm as f64 / c.ops as f64,
                c.cold as f64 / c.ops as f64
            )
        };
        let ratio = match variants[..] {
            [a, b] => format!("{:.2}x", b.warm as f64 / a.warm as f64),
            _ => String::new(),
        };
        let cells: Vec<String> = variants.iter().map(|c| cell(c)).collect();
        println!(
            "{:<20} {:>22} {:>22} {:>9}",
            g,
            cells.first().map_or("", |s| s),
            cells.get(1).map_or("", |s| s),
            ratio
        );
    }
}

/// Flash and stack frame of one function.
#[derive(Default, Clone, Copy)]
struct Func {
    flash: u64,
    stack: Option<u64>,
}

/// `unit_budget::plain_*` / `fixed_*` of the ELF: name (without the prefix) to `(plain, fixed)`; a function the
/// linker folded into its twin (identical code) has no symbol and shows as folded.
fn functions(elf: &Path) -> Res<BTreeMap<String, [Option<Func>; 2]>> {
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
    let mut out: BTreeMap<String, [Option<Func>; 2]> = BTreeMap::new();
    for sym in file.symbols() {
        let Ok(name) = sym.name() else { continue };
        let name = format!("{:#}", rustc_demangle::demangle(name));
        let Some((_, tail)) = name.rsplit_once("unit_budget::") else {
            continue;
        };
        let (side, key) = if let Some(k) = tail.strip_prefix("plain_") {
            (0, k)
        } else if let Some(k) = tail.strip_prefix("fixed_") {
            (1, k)
        } else {
            continue;
        };
        out.entry(key.into()).or_default()[side] = Some(Func {
            flash: sym.size(),
            stack: stack.get(&(sym.address() & !1)).copied(),
        });
    }
    Ok(out)
}

/// The value and the length of the LEB128 number at the start of `bytes`.
pub(crate) fn uleb128(bytes: &[u8]) -> Option<(u64, usize)> {
    let mut value = 0u64;
    for (i, b) in bytes.iter().enumerate() {
        value |= ((b & 0x7f) as u64) << (7 * i);
        if b & 0x80 == 0 {
            return Some((value, i + 1));
        }
    }
    None
}

fn print_functions(funcs: &BTreeMap<String, [Option<Func>; 2]>) {
    println!(
        "\nown code and stack frame per function of the full build (folded: the linker merged it with its twin; a callee outside the function is not counted)"
    );
    println!(
        "{:<20} {:>14} {:>14} {:>14} {:>14}",
        "function", "flash plain", "flash Fixed", "stack plain", "stack Fixed"
    );
    let cell = |f: Option<Func>, stack: bool| match f {
        None => "folded".to_string(),
        Some(f) if stack => f.stack.map_or("?".into(), |s| s.to_string()),
        Some(f) => f.flash.to_string(),
    };
    for (name, [plain, fixed]) in funcs {
        println!(
            "{:<20} {:>14} {:>14} {:>14} {:>14}",
            name,
            cell(*plain, false),
            cell(*fixed, false),
            cell(*plain, true),
            cell(*fixed, true)
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn icount_pairs_brackets_with_counts() {
        let text = "bracket=0 struct encode: plain run=0 ops=16\n\
                    bracket=1 struct encode: plain run=1 ops=16\n\
                    bracket=2 struct encode: Fixed run=0 ops=16\n\
                    bracket=3 struct encode: Fixed run=1 ops=16\n\
                    struct encode: plain | bytes=1 hash=2\n\
                    bracket 1: 100 instructions\nbracket 2: 90 instructions\n\
                    bracket 3: 120 instructions\nbracket 4: 95 instructions\n";
        let costs = parse_icount(text).unwrap();
        assert_eq!(costs.len(), 2);
        assert_eq!((costs[0].cold, costs[0].warm, costs[0].ops), (100, 90, 16));
        assert_eq!((costs[1].cold, costs[1].warm), (120, 95));
    }

    #[test]
    fn cycles_line_of_the_board() {
        let text = "0.001 INFO struct encode: Fixed | ops=16 cycles cold=900 warm=700 per op x10=437 | bytes=224 hash=5afa8c10\n";
        let costs = parse_cycles(text).unwrap();
        assert_eq!(costs[0].label, "struct encode: Fixed");
        assert_eq!((costs[0].ops, costs[0].cold, costs[0].warm), (16, 900, 700));
        let bracketed = "0.000030 [INFO ] call, no arguments or output | ops=1 cycles cold=4379 warm=3064 | bytes=2 hash=1f6ff212 (src/bin/dispatch_cycles.rs:102)\n";
        let costs = parse_cycles(bracketed).unwrap();
        assert_eq!(costs[0].label, "call, no arguments or output");
        assert_eq!((costs[0].cold, costs[0].warm), (4379, 3064));
    }

    #[test]
    fn leb128() {
        assert_eq!(uleb128(&[0x05]), Some((5, 1)));
        assert_eq!(uleb128(&[0xe5, 0x8e, 0x26]), Some((624485, 3)));
    }
}
