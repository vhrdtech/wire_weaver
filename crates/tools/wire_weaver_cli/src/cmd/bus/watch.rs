//! `ww bus watch`: what happens on a bus, as it happens.

use std::collections::BTreeMap;
use std::path::PathBuf;
use std::time::Duration;

use anyhow::{Result, anyhow};
use clap::{Args, ValueHint};
use console::style;
use tokio::sync::broadcast::error::RecvError;
use tokio::time::{Instant, MissedTickBehavior, interval};
use wire_weaver_client::can::discovery::{
    BusDiscovery, DiscoveryConfig, DiscoveryEvent, Member, NodeId, PublishMiss, SilentBoard,
};
use wire_weaver_client::ww_version::GlobalTypeId;

use super::api::BusApi;
use super::{API_ID, info_text, open_selected};
use crate::cmd::list::{host_text, member_state_text, moved_text, uptime_text};
use crate::device::Selection;
use crate::registry::Ran;
use crate::util::{QuitKey, StopSignal};

/// How often the roster is looked at for a changed mode or health: each node tells them once a second.
const POLL_PERIOD: Duration = Duration::from_millis(200);

/// Nodes that join, restart, go offline or change their mode or health, a line each until stopped
///
/// Each node that joins is asked for its node info. Every line starts with the time since the start. With --api, a node
/// that doesn't publish a role within the period the bus API declares (liveliness!) has a line too, and another when it
/// publishes again. Another host on the bus has a line when it comes, changes what it does and leaves. Stop it with q or
/// Ctrl+C.
///
/// Examples:
///
///   ww bus watch --can can0
///   ww bus watch --can can0 --api tests/chorus_bus_api
///   ww bus watch --can can0 --listen-only
#[derive(Args)]
#[command(verbatim_doc_comment)]
pub(super) struct WatchArgs {
    /// Folder of the crate that defines the bus API, to tell which nodes don't publish in time
    #[arg(id = API_ID, long = "api", value_name = "DIR", value_hint = ValueHint::DirPath)]
    api: Option<PathBuf>,

    /// Trait name, when the crate has more than one
    #[arg(long, value_name = "TRAIT", requires = API_ID)]
    name: Option<String>,

    /// Send nothing: only what the nodes tell by themselves
    #[arg(long)]
    listen_only: bool,
}

/// `ww bus watch`.
pub(super) async fn watch(args: WatchArgs, selection: &Selection) -> Result<Ran> {
    let api = match &args.api {
        Some(path) => Some(BusApi::load(path, args.name)?),
        None => None,
    };
    let liveliness = match &api {
        Some(api) => api.liveliness()?,
        None => vec![],
    };
    let mut stop = StopSignal::install();
    let bus = open_selected(selection, "watch").await?;
    let config = DiscoveryConfig::new().listen_only(args.listen_only);
    let (discovery, mut events) = BusDiscovery::start_with_events(&bus, config);
    discovery.watch_liveliness(liveliness);
    let quit_key = QuitKey::listen(&stop);
    eprintln!(
        "Watching {}, {} to stop",
        crate::untrusted::escape(bus.name()),
        match quit_key {
            Some(_) => "q or Ctrl+C",
            None => "Ctrl+C",
        }
    );
    let started = Instant::now();
    let lines_of = Lines {
        api: api.as_ref(),
        started,
    };
    let mut states = States::default();
    let mut poll = interval(POLL_PERIOD);
    poll.set_missed_tick_behavior(MissedTickBehavior::Delay);
    let run = async {
        loop {
            let lines = tokio::select! {
                event = events.recv() => match event {
                    Ok(event) => vec![lines_of.event_line(&event, &discovery.roster())],
                    Err(RecvError::Lagged(missed)) => vec![
                        style(format!("{missed} events missed: `ww bus ls` shows the bus as it is now"))
                            .yellow()
                            .to_string(),
                    ],
                    Err(RecvError::Closed) => return anyhow!("{}", discovery.stop_reason()),
                },
                _ = poll.tick() => states.changes(&discovery.roster()),
            };
            for line in lines {
                let at = format!("+{:.1} s", started.elapsed().as_secs_f64());
                println!("{} {line}", style(format!("{at:>10}")).dim());
            }
        }
    };
    match stop.guard(run).await {
        Some(e) => Err(e),
        None => Ok(Ran::DONE),
    }
}

/// The mode and health each online node told last, one entry per node id.
#[derive(Default)]
struct States(BTreeMap<NodeId, String>);

impl States {
    /// A line for every online node whose mode or health changed since the last call. A node that joined has no line
    /// here: its event has them.
    fn changes(&mut self, roster: &[Member]) -> Vec<String> {
        let changes = roster.iter().filter_map(|member| {
            let now = member.online.then(|| member_state_text(member));
            self.change(member.node, now)
        });
        changes.collect()
    }

    /// The line for `node`, whose state is `now`, `None` when it is offline.
    fn change(&mut self, node: NodeId, now: Option<String>) -> Option<String> {
        let Some(now) = now else {
            self.0.remove(&node);
            return None;
        };
        let before = self.0.insert(node, now.clone())?;
        (before != now).then(|| {
            let node = style(node.0.0).bold();
            format!("node {node} is {now}, was {before}")
        })
    }
}

/// What the lines need besides the event.
struct Lines<'a> {
    api: Option<&'a BusApi>,
    /// When the command started, which every line's time counts from
    started: Instant,
}

impl Lines<'_> {
    /// `imu`, or the trait's id when no bus API names it.
    fn role(&self, role: GlobalTypeId) -> String {
        let name = self.api.and_then(|api| api.role_name(role));
        name.map_or_else(|| format!("role {}", role.id.0), str::to_owned)
    }

    fn missed_line(&self, miss: &PublishMiss) -> String {
        let since = miss.since.saturating_duration_since(self.started);
        format!(
            "node {} {} {} since +{:.1} s, its period is {:?}",
            style(miss.node.0.0).bold(),
            style("doesn't publish").red(),
            self.role(miss.role),
            since.as_secs_f64(),
            Duration::from_micros(u64::from(miss.within.get()))
        )
    }

    fn event_line(&self, event: &DiscoveryEvent, roster: &[Member]) -> String {
        let id = |node: &NodeId| style(node.0.0).bold().to_string();
        let state = |node: &NodeId| {
            let member = roster.iter().find(|member| member.node == *node);
            member.map_or_else(String::new, |member| {
                let uptime = uptime_text(member.uptime.get());
                format!(": {}, up {uptime}", member_state_text(member))
            })
        };
        match event {
            DiscoveryEvent::Joined(node) => {
                format!(
                    "node {} {}{}",
                    id(node),
                    style("joined").green(),
                    state(node)
                )
            }
            DiscoveryEvent::Rebooted(node) => {
                let what = style("started again").yellow();
                format!("node {} {what}{}", id(node), state(node))
            }
            DiscoveryEvent::Offline(node) => {
                format!("node {} is {}", id(node), style("offline").red())
            }
            DiscoveryEvent::Info { node, info } => {
                format!("node {}: {}", id(node), info_text(info))
            }
            DiscoveryEvent::Conflict {
                node,
                unique_ids: [a, b],
            } => format!(
                "node {}: {}, {} and {}",
                id(node),
                style("two boards have this id").red(),
                hex::encode(a.0),
                hex::encode(b.0)
            ),
            DiscoveryEvent::Silent(board) => silent_line(board),
            DiscoveryEvent::Allocated { unique_id, node } => {
                format!(
                    "node {} given to board {}",
                    id(node),
                    hex::encode(unique_id.0)
                )
            }
            DiscoveryEvent::PublishMissed(miss) => self.missed_line(miss),
            DiscoveryEvent::PublishResumed {
                node,
                role,
                quiet_for,
            } => format!(
                "node {} publishes {} {}, after {:.1} s without",
                id(node),
                self.role(*role),
                style("again").green(),
                quiet_for.as_secs_f64()
            ),
            DiscoveryEvent::HostHeard(host) | DiscoveryEvent::HostChanged(host) => host_text(host),
            DiscoveryEvent::HostLeft(host) => {
                let gone = style("offline").red();
                format!("the other host, node {}, is {gone}", id(&host.node))
            }
            DiscoveryEvent::Allocates(true) => "this PC hands out the node ids".to_owned(),
            DiscoveryEvent::Allocates(false) => {
                "this PC hands out no node ids any more: another host does".to_owned()
            }
            DiscoveryEvent::OwnNodeMoved { from, to } => moved_text(*from, *to),
            DiscoveryEvent::OwnNodeShared(node) => format!(
                "node {}: {}, and no other node id is free",
                id(node),
                style("this PC and another host or a board have this id").red()
            ),
        }
    }
}

/// A board that is silent, and what makes it heard.
pub(super) fn silent_line(board: &SilentBoard) -> String {
    let unique_id = hex::encode(board.unique_id.0);
    format!(
        "board {unique_id} is {}: another board has its node id {}. Give it a free one: ww bus assign {unique_id} NODE",
        style("silent").red(),
        board.node.0.0
    )
}

#[cfg(test)]
mod tests {
    use shrink_wrap::UNib32;
    use wire_weaver_client::can::discovery::{HostId, OtherHost};
    use wire_weaver_client::ww_si::Micros;
    use wire_weaver_client::ww_si::origins::DeviceMicros;

    use super::super::api::tests::robot;
    use super::*;

    #[test]
    fn a_role_that_is_not_published_is_named_with_its_time() {
        let api = robot();
        let started = Instant::now();
        let node = NodeId(UNib32(5));
        let role = GlobalTypeId::new(518);
        let missed = DiscoveryEvent::PublishMissed(PublishMiss {
            node,
            role,
            within: Micros::new(100_000),
            since: started + Duration::from_millis(12_300),
        });
        let resumed = DiscoveryEvent::PublishResumed {
            node,
            role,
            quiet_for: Duration::from_millis(1_500),
        };
        let line = |api: Option<&BusApi>, event: &DiscoveryEvent| {
            let line = Lines { api, started }.event_line(event, &[]);
            console::strip_ansi_codes(&line).into_owned()
        };
        assert_eq!(
            line(Some(&api), &missed),
            "node 5 doesn't publish imu since +12.3 s, its period is 100ms"
        );
        assert_eq!(
            line(Some(&api), &resumed),
            "node 5 publishes imu again, after 1.5 s without"
        );
        assert_eq!(
            line(None, &resumed),
            "node 5 publishes role 518 again, after 1.5 s without"
        );
    }

    #[test]
    fn what_happens_between_hosts_is_told_in_plain_words() {
        let node = |id| NodeId(UNib32(id));
        let host = OtherHost {
            host: HostId(1),
            node: node(63),
            allocator: true,
            time_leader: false,
            starting: false,
            heard_at: DeviceMicros::from_raw(0),
        };
        let cases = [
            (
                DiscoveryEvent::HostHeard(host),
                "another host is on this bus as node 63: it hands out the node ids",
            ),
            (
                DiscoveryEvent::HostLeft(host),
                "the other host, node 63, is offline",
            ),
            (
                DiscoveryEvent::Allocates(true),
                "this PC hands out the node ids",
            ),
            (
                DiscoveryEvent::Allocates(false),
                "this PC hands out no node ids any more: another host does",
            ),
            (
                DiscoveryEvent::OwnNodeMoved {
                    from: node(63),
                    to: node(62),
                },
                "node id 63 is taken by another host or a board: this PC is node 62 now",
            ),
            (
                DiscoveryEvent::OwnNodeShared(node(63)),
                "node 63: this PC and another host or a board have this id, and no other node id is free",
            ),
        ];
        let lines = Lines {
            api: None,
            started: Instant::now(),
        };
        for (event, expected) in cases {
            let line = lines.event_line(&event, &[]);
            assert_eq!(console::strip_ansi_codes(&line), expected);
        }
    }

    #[test]
    fn a_node_has_a_line_when_its_state_changes_while_it_is_online() {
        let mut states = States::default();
        let node = NodeId(UNib32(3));
        let mut change = |now: Option<&str>| states.change(node, now.map(str::to_owned));
        assert_eq!(change(Some("operational, nominal")), None);
        assert_eq!(change(Some("operational, nominal")), None);
        let line = change(Some("operational, warning")).expect("a line");
        let line = console::strip_ansi_codes(&line).into_owned();
        assert_eq!(
            line,
            "node 3 is operational, warning, was operational, nominal"
        );
        // back after it was offline: the event says so
        assert_eq!(change(None), None);
        assert_eq!(change(Some("operational, nominal")), None);
    }
}
