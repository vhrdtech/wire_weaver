//! `ww bus`: buses of nodes that serve a bus API (`#[chorus_bus]`): the nodes on one, requests to many of them at
//! once, their node ids, its load before any board exists, and what a capture of it says.

use std::time::Duration;

use anyhow::{Result, bail};
use clap::{FromArgMatches, Subcommand};
use tracing::level_filters::LevelFilter;
use wire_weaver_client::can::CanBus;
use wire_weaver_client::can::discovery::NodeInfoOwned;

use crate::cmd::list::{firmware_text, open_can, product_text};
use crate::device::Selection;
use crate::registry::{BoxFuture, CommandDef, Connection, GlobalFlags, Ran, Run};

mod api;
mod assign;
mod budget;
mod call;
mod decode;
mod ls;
mod watch;

pub(crate) use budget::bit_rates_text;

#[derive(Subcommand)]
enum BusCommand {
    Ls(ls::LsArgs),
    Watch(watch::WatchArgs),
    Call(call::CallArgs),
    Assign(assign::AssignArgs),
    Budget(budget::BudgetArgs),
    Decode(decode::DecodeArgs),
}

/// `ww bus`.
fn command() -> clap::Command {
    BusCommand::augment_subcommands(clap::Command::new("bus"))
        .subcommand_required(true)
        .arg_required_else_help(true)
        .about(
            "Buses of nodes that serve a bus API: who is on one, requests to all of them, node ids, the load \
             before any board exists, and a capture by name",
        )
}

fn run(run: Run<'_>) -> BoxFuture<'_, Result<Ran>> {
    Box::pin(async move {
        match BusCommand::from_arg_matches(&run.matches)? {
            BusCommand::Ls(args) => ls::ls(args, run.selection()).await,
            BusCommand::Watch(args) => watch::watch(args, run.selection()).await,
            BusCommand::Call(args) => call::call(args, run.selection()).await,
            BusCommand::Assign(args) => assign::assign(args, run.selection()).await,
            BusCommand::Budget(args) => budget::budget(args),
            BusCommand::Decode(args) => decode::decode(args),
        }
    })
}

inventory::submit! {
    CommandDef::new("bus", 35, command, run)
        .globals(&[
            ("", GlobalFlags::Device),
            ("budget", GlobalFlags::Neither),
            ("decode", GlobalFlags::Neither),
        ])
        .connection(|matches| {
            Ok(match matches.subcommand_name() {
                Some("budget" | "decode") => Connection::None,
                _ => Connection::SELECTION,
            })
        })
        .log_level(|_| LevelFilter::WARN)
}

/// Opens the bus that `--can` names, for the subcommand `command`.
async fn open_selected(selection: &Selection, command: &str) -> Result<CanBus> {
    match selection.can_bus() {
        None => bail!(
            "`ww bus {command}` needs a CAN bus: add --can BUS, such as --can can0. `ww list --can` shows the buses"
        ),
        Some((bus, Some(node))) => bail!(
            "`ww bus {command}` works on a whole bus, and --can {bus}:{0} names node {0} of it: use --can {bus}",
            node.get()
        ),
        Some((bus, None)) => open_can(bus).await,
    }
}

/// How long a command listens for `--listen-ms`.
fn listen_time(ms: u64) -> Duration {
    Duration::from_millis(ms)
}

/// `thermo_api, firmware 1.2.3, unique id 1e00..`: what a node told about itself.
fn info_text(info: &NodeInfoOwned) -> String {
    format!(
        "{}, firmware {}, unique id {}",
        product(info),
        firmware_text(info),
        hex::encode(info.unique_id.0)
    )
}

/// The product of a node, from the APIs this PC knows.
fn product(info: &NodeInfoOwned) -> String {
    let resolver = ww_snapshots::Resolver::global();
    product_text(info, |hash| {
        wire_weaver_client::product_by_hash(resolver, hash)
    })
}
