//! `ww udev`: meant to print a udev rule giving the user access to WireWeaver USB devices (Linux only). Not
//! implemented yet (TOOL-37): the command says so, the rule is written by hand (`docs/transport/usb.md`).

use crate::registry::{BoxFuture, CommandDef, Ran, Run};
use anyhow::{Result, bail};

/// `ww udev`.
fn command() -> clap::Command {
    clap::Command::new("udev")
        .about("Print a udev rule for WireWeaver USB devices (not implemented yet, TOOL-37)")
        .long_about(
            "Print a udev rule that gives your user access to WireWeaver USB devices, on Linux.\n\n\
             Not implemented yet (TOOL-37): the command stops with an error. Write the rule by hand,\n\
             as the USB page of the book shows.",
        )
}

fn run(_run: Run<'_>) -> BoxFuture<'_, Result<Ran>> {
    Box::pin(async move {
        bail!(
            "`ww udev` is not implemented yet (TOOL-37): write the rule by hand, see the USB page of the docs"
        )
    })
}

inventory::submit! {
    CommandDef::new("udev", 220, command, run)
}
