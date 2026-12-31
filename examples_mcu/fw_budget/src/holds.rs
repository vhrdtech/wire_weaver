//! Levels armed through the trait `Arming` (SRV-122), built for Cortex-M0+ at `fw-z` and `fw-3`: flash and static memory
//! of a whole board over the same board without a declaration. It has three levels in an API that also observes and
//! streams. `qemu-flash-holds-board` serves it with two async servers, `qemu-flash-holds-board-blocking` with one
//! blocking server. What a ping takes is in `arming.rs`.

use crate::steps::{TARGET, built, elf};
use crate::{Filter, Res, static_memory};
use std::path::Path;

const PROFILES: [&str; 2] = ["fw-z", "fw-3"];
const BOARD: &str = "qemu-flash-holds-board";
const BLOCKING_BOARD: &str = "qemu-flash-holds-board-blocking";

/// Bytes of one build.
#[derive(Clone, Copy)]
struct Size {
    flash: i64,
    ram: i64,
}

pub fn run(filter: &Filter, qemu_dir: &Path) -> Res<()> {
    for (profile, async_) in filter.pairs(&PROFILES) {
        let (mode, board, bin) = if async_ {
            ("use_async", "a board: 2 servers, observes, streams", BOARD)
        } else {
            ("sync", "a board: observes, streams", BLOCKING_BOARD)
        };
        println!("\n{TARGET} (Cortex-M0+), {profile}, {mode}");
        println!("  {board}");
        let size = |features: &str| size(qemu_dir, profile, bin, features);
        let none = size("")?;
        show(&arming(&size, none)?);
        if async_ {
            show(&[(
                "3 levels declared, with holds = false",
                size("holds-false")?,
                none,
            )]);
        }
    }
    println!("\n  first column flash, second static memory");
    Ok(())
}

/// What is weighed, with it and without it.
type Row = (&'static str, Size, Size);

/// The trait `Arming` (SRV-122) in the levels of a board.
fn arming(size: &dyn Fn(&str) -> Res<Size>, none: Size) -> Res<[Row; 3]> {
    let bare = size("arming-no-state")?;
    Ok([
        ("3 levels with the trait Arming", bare, none),
        (
            "  more for its observed property state",
            size("arming")?,
            bare,
        ),
        (
            "  more for a limit on a stuck send",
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
