//! Holds on trait levels (SRV-118), `qemu-flash-holds` built for Cortex-M0+ at `fw-z` and `fw-3`: flash and static
//! memory of a server with one and with five levels that can be held, over the same server without a declaration. Both
//! the blocking and the async server. `qemu-flash-holds-board` is a whole board: three levels in an API that also
//! observes and streams, served by two async servers; `qemu-flash-holds-board-blocking` is the same board with one blocking server.
//! Both are also weighed with the trait `Arming` (SRV-122) in the levels; what a ping takes is in `arming.rs`.
//!
//! A firmware without a declaration leaves the feature `lifecycle` of `ww_device` off, so it has nothing of holds. The
//! first row says what the feature adds when it is on and no level is declared.

use crate::steps::{TARGET, built, elf};
use crate::{Filter, Res, static_memory};
use std::path::Path;

const PROFILES: [&str; 2] = ["fw-z", "fw-3"];
const BIN: &str = "qemu-flash-holds";
const BOARD: &str = "qemu-flash-holds-board";
const BLOCKING_BOARD: &str = "qemu-flash-holds-board-blocking";
/// Levels the larger server has more.
const EXTRA: i64 = 4;

/// Bytes of one build.
#[derive(Clone, Copy)]
struct Size {
    flash: i64,
    ram: i64,
}

pub fn run(filter: &Filter, qemu_dir: &Path) -> Res<()> {
    for (profile, async_) in filter.pairs(&PROFILES) {
        let (mode, server) = if async_ {
            ("use_async", "holds-async")
        } else {
            ("sync", "")
        };
        println!("\n{TARGET} (Cortex-M0+), {profile}, {mode}");
        let size = |features: &str| size(qemu_dir, profile, BIN, &format!("{server},{features}"));
        let none = size("")?;
        let unused = size("holds")?;
        println!(
            "  {:<48} {:>7} B {:>7} B",
            "no declaration, with the feature lifecycle",
            unused.flash - none.flash,
            unused.ram - none.ram
        );
        let none_five = size("holds-five")?;
        let one = size("holds-declared")?;
        let five = size("holds-declared,holds-five")?;
        let more = |of: fn(Size) -> i64| {
            let once = of(one) - of(none);
            (once, (of(five) - of(none_five) - once) / EXTRA)
        };
        let (flash, ram) = (more(|s| s.flash), more(|s| s.ram));
        println!(
            "  {:<48} {:>7} B {:>7} B",
            "one level that can be held", flash.0, ram.0
        );
        println!(
            "  {:<48} {:>7} B {:>7} B",
            "each level more", flash.1, ram.1
        );
        let no_values = size("holds-declared,holds-no-values")?;
        println!(
            "  {:<48} {:>7} B {:>7} B",
            "room for 64 bytes of the holder's values",
            one.flash - no_values.flash,
            one.ram - no_values.ram
        );
        if async_ {
            board(qemu_dir, profile)?;
        } else {
            blocking_board(qemu_dir, profile)?;
        }
    }
    println!("\n  first column flash, second static memory");
    Ok(())
}

/// Three levels in a server that observes and streams already, over two media, and what each option of it costs.
fn board(qemu_dir: &Path, profile: &str) -> Res<()> {
    let size = |features: &str| size(qemu_dir, profile, BOARD, features);
    let none = size("")?;
    let held = size("holds-declared")?;
    let rows = [
        (
            "a board: 3 levels, 2 servers, observes, streams",
            held,
            none,
        ),
        (
            "  of it, a holder's own values",
            held,
            size("holds-declared,holds-no-values")?,
        ),
        (
            "  of it, the detailed report",
            held,
            size("holds-declared,holds-no-report")?,
        ),
        (
            "  the board with SmallHolds, without both",
            size("holds-small")?,
            none,
        ),
        (
            "  more for choices of a person, stored",
            size("holds-declared,holds-choices")?,
            held,
        ),
        (
            "  more to show open holds and the last action",
            size("holds-declared,holds-shown")?,
            held,
        ),
        (
            "  the levels declared, with holds = false",
            size("holds-false")?,
            none,
        ),
    ];
    show(&rows);
    show(&arming(&size, none)?);
    Ok(())
}

/// The same board with one blocking server.
fn blocking_board(qemu_dir: &Path, profile: &str) -> Res<()> {
    let size = |features: &str| size(qemu_dir, profile, BLOCKING_BOARD, features);
    let none = size("")?;
    let rows = [
        (
            "a board: 3 levels, observes, streams",
            size("holds-declared")?,
            none,
        ),
        ("  the board with SmallHolds", size("holds-small")?, none),
    ];
    show(&rows);
    show(&arming(&size, none)?);
    Ok(())
}

/// What is weighed, with it and without it.
type Row = (&'static str, Size, Size);

/// The trait `Arming` (SRV-122) in the levels of a board in place of holds.
fn arming(size: &dyn Fn(&str) -> Res<Size>, none: Size) -> Res<[Row; 3]> {
    let bare = size("arming-no-state")?;
    Ok([
        ("  the board with the trait Arming instead", bare, none),
        (
            "    more for its observed property state",
            size("arming")?,
            bare,
        ),
        (
            "    more for a limit on a stuck send",
            size("arming-no-state,arming-send-limit")?,
            bare,
        ),
    ])
}

fn show(rows: &[Row]) {
    for (what, with, without) in rows {
        println!(
            "  {what:<48} {:>7} B {:>7} B",
            with.flash - without.flash,
            with.ram - without.ram
        );
    }
}

fn size(qemu_dir: &Path, profile: &str, bin: &str, features: &str) -> Res<Size> {
    let flash = built(qemu_dir, profile, bin, features)?;
    let ram = static_memory(&elf(qemu_dir, profile, bin))?.try_into()?;
    Ok(Size { flash, ram })
}
