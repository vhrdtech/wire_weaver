//! `ww bus ls`: the nodes on a bus.

use std::path::PathBuf;

use anyhow::Result;
use clap::{Args, ValueHint};
use wire_weaver_client::can::bus_client::Membership;
use wire_weaver_client::can::discovery::{self, HeardNode};

use super::api::BusApi;
use super::{API_ID, listen_time, open_selected, product};
use crate::cmd::hub::print_table;
use crate::cmd::list::{
    LISTEN_MS_MAX, LISTEN_MS_MIN, firmware_text, heard_to_the_end, member_state_text, uptime_text,
    warn_heard,
};
use crate::device::Selection;
use crate::registry::Ran;

/// The nodes on a CAN bus: state, uptime, groups, product, unique id, firmware and bus API version
///
/// Listens for the nodes' heartbeats, then asks all of them for their node info in one request. Boards that are silent
/// because another one has their node id are warned of; listen for 2.1 s or longer to hear all of them.
///
/// Examples:
///
///   ww bus ls --can can0
///   ww bus ls --can ww_can@1M/5M --api tests/chorus_bus_api
///   ww bus ls --can can0 --listen-only
#[derive(Args)]
#[command(verbatim_doc_comment)]
pub(super) struct LsArgs {
    /// Folder of the crate that defines the bus API, to show groups by name (leg[1]) instead of by number
    #[arg(id = API_ID, long = "api", value_name = "DIR", value_hint = ValueHint::DirPath)]
    api: Option<PathBuf>,

    /// Trait name, when the crate has more than one
    #[arg(long, value_name = "TRAIT", requires = API_ID)]
    name: Option<String>,

    /// How long to listen for heartbeats: each node sends one a second
    #[arg(long, value_name = "MS", default_value_t = 1500, value_parser = clap::value_parser!(u64).range(LISTEN_MS_MIN..=LISTEN_MS_MAX))]
    listen_ms: u64,

    /// Send nothing: only what the heartbeats tell
    #[arg(long)]
    listen_only: bool,

    /// One node per line, without table formatting
    #[arg(long)]
    plain: bool,
}

const HEADER: [&str; 8] = [
    "NODE",
    "STATE",
    "UPTIME",
    "GROUPS",
    "PRODUCT",
    "UNIQUE ID",
    "FIRMWARE",
    "BUS API",
];

/// `ww bus ls`.
pub(super) async fn ls(args: LsArgs, selection: &Selection) -> Result<Ran> {
    let api = match &args.api {
        Some(path) => Some(BusApi::load(path, args.name)?),
        None => None,
    };
    let bus = open_selected(selection, "ls").await?;
    let heard = discovery::listen(&bus, listen_time(args.listen_ms), !args.listen_only).await;
    warn_heard(&heard);
    if heard.nodes.is_empty() {
        heard_to_the_end(&heard)?;
        eprintln!(
            "No nodes heard on {} in {} ms",
            crate::untrusted::escape(bus.name()),
            args.listen_ms
        );
        return Ok(Ran::DONE);
    }
    let rows = heard.nodes.iter().map(|node| row(node, api.as_ref()));
    if args.plain {
        for row in rows {
            println!("{}", plain_line(&row));
        }
    } else {
        print_table(&HEADER, rows.map(Vec::from).collect());
    }
    heard_to_the_end(&heard)?;
    if args.listen_only {
        eprintln!("Heard only; without --listen-only each node is asked for the rest");
    }
    Ok(Ran::DONE)
}

fn row(heard: &HeardNode, api: Option<&BusApi>) -> [String; 8] {
    let member = &heard.member;
    let dash = || "-".to_owned();
    let (groups, product, unique_id, firmware, wire) = match &heard.info {
        Some(info) => (
            groups_text(&info.groups, api),
            product(info),
            hex::encode(info.unique_id.0),
            firmware_text(info),
            info.bus_wire.to_string(),
        ),
        None => (dash(), dash(), dash(), dash(), dash()),
    };
    [
        member.node.0.0.to_string(),
        member_state_text(member),
        uptime_text(member.uptime.get()),
        groups,
        product,
        unique_id,
        firmware,
        wire,
    ]
}

/// `leg[1] #2, spine #0`: each group with the node's rank in it, the group's number without the bus API.
fn groups_text(groups: &[Membership], api: Option<&BusApi>) -> String {
    if groups.is_empty() {
        return "-".to_owned();
    }
    let text = |member: &Membership| {
        let name = api.map_or_else(
            || member.group.0.to_string(),
            |api| api.group_name(member.group),
        );
        format!("{name} #{}", member.rank.get())
    };
    groups.iter().map(text).collect::<Vec<_>>().join(", ")
}

fn plain_line(row: &[String; 8]) -> String {
    let [
        node,
        state,
        uptime,
        groups,
        product,
        unique_id,
        firmware,
        wire,
    ] = row;
    format!(
        "{node} state=\"{state}\" uptime=\"{uptime}\" groups=\"{groups}\" product=\"{product}\" \
         unique_id={unique_id} firmware={firmware} bus_api={wire}"
    )
}

#[cfg(test)]
mod tests {
    use wire_weaver_client::can::bus_client::{GroupId, Rank};

    use super::super::api::tests::robot;
    use super::*;

    #[test]
    fn groups_show_by_name_with_the_bus_api() {
        let member = |group, rank| Membership {
            group: GroupId(group),
            rank: Rank::new(rank),
        };
        let groups = [member(1, 2), member(4, 0)];
        assert_eq!(groups_text(&groups, None), "1 #2, 4 #0");
        assert_eq!(groups_text(&groups, Some(&robot())), "leg[1] #2, spine #0");
        assert_eq!(groups_text(&[], None), "-");
    }
}
