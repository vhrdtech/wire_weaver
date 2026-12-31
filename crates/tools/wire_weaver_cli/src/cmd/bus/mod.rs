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
pub mod schedule;
mod watch;

pub(crate) use budget::bit_rates_text;

/// The clap id of `--api DIR`, the folder of the bus API. The device selection has an `api` of its own, a name, and
/// reads it from every command.
const API_ID: &str = "bus_api";

#[derive(Subcommand)]
enum BusCommand {
    Ls(ls::LsArgs),
    Watch(watch::WatchArgs),
    Call(call::CallArgs),
    Assign(assign::AssignArgs),
    Budget(budget::BudgetArgs),
    Schedule(schedule::ScheduleArgs),
    Decode(decode::DecodeArgs),
}

/// `ww bus`.
fn command() -> clap::Command {
    BusCommand::augment_subcommands(clap::Command::new("bus"))
        .subcommand_required(true)
        .arg_required_else_help(true)
        .about(
            "Buses of nodes that serve a bus API: who is on one, requests to all of them, node ids, the load \
             before any board exists, the cycle of the schedule, and a capture by name",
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
            BusCommand::Schedule(args) => schedule::schedule(args, run.selection()).await,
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

#[cfg(test)]
mod tests {
    use std::path::{Path, PathBuf};

    use super::*;

    /// `--api DIR` of a command is the folder of the bus API, and the device selection next to it reads its own `api`,
    /// given before the command, and `--can`.
    #[test]
    fn the_folder_of_the_bus_api_is_no_device_setting() {
        let commands: [(&[&str], bool); 7] = [
            (&["ls", "--api", "DIR", "--name", "Robot"], true),
            (&["call", "all", "joint.angle", "--api", "DIR"], true),
            (
                &["decode", "bus.log", "--api", "DIR", "--name", "Robot"],
                true,
            ),
            (&["watch", "--api", "DIR", "--name", "Robot"], true),
            (&["assign", "1e0038", "5"], false),
            (&["schedule", "--api", "DIR", "--name", "Robot"], true),
            (&["budget", "DIR"], false),
        ];
        let devices: [&[&str]; 2] = [&[], &["--api", "blinky_api"]];
        assert_eq!(commands.len(), command().get_subcommands().count());
        for (words, has_folder) in commands {
            for device in devices {
                let line = [&["ww", "--no-config"][..], device, &["bus"], words].concat();
                let line = [&line[..], &["--can", "loop@1M"]].concat();
                let matches = crate::cli::root_command()
                    .try_get_matches_from(&line)
                    .unwrap_or_else(|e| panic!("{line:?}: {e}"));

                let selection = Selection::resolve(&matches, false).expect("a selection");
                let bus = selection.can_bus();
                assert!(matches!(bus, Some(("loop@1M", None))), "{line:?}");
                assert_ne!(selection.get("api"), Some("DIR"), "{line:?}");
                if let Some(name) = device.last() {
                    assert_eq!(selection.get("api"), Some(*name), "{line:?}");
                }

                let (_, matches) = matches.subcommand().expect("ww bus");
                assert!(BusCommand::from_arg_matches(matches).is_ok(), "{line:?}");
                if has_folder {
                    let (_, matches) = matches.subcommand().expect("a command of ww bus");
                    let folder = matches.get_one::<PathBuf>(API_ID);
                    assert_eq!(folder.map(PathBuf::as_path), Some(Path::new("DIR")));
                }
            }
        }
    }
}
