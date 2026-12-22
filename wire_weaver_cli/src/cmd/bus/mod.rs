//! `ww bus`: buses of nodes that serve a bus API (`#[chorus_bus]`).

use crate::registry::{BoxFuture, CommandDef, Ran, Run};
use anyhow::Result;
use clap::{FromArgMatches, Subcommand};

mod budget;
pub(crate) use budget::bit_rates_text;

#[derive(Subcommand)]
enum BusCommand {
    Budget(budget::BudgetArgs),
}

/// `ww bus`.
fn command() -> clap::Command {
    BusCommand::augment_subcommands(clap::Command::new("bus"))
        .subcommand_required(true)
        .arg_required_else_help(true)
        .about("Buses of nodes that serve a bus API: the load of a CAN bus before any board exists")
}

fn run(run: Run<'_>) -> BoxFuture<'_, Result<Ran>> {
    Box::pin(async move {
        match BusCommand::from_arg_matches(&run.matches)? {
            BusCommand::Budget(args) => budget::budget(args),
        }
    })
}

inventory::submit! {
    CommandDef::new("bus", 35, command, run)
}
