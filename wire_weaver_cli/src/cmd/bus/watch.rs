//! `ww bus watch`: what happens on a bus, as it happens.

use std::collections::BTreeMap;
use std::time::Duration;

use anyhow::{Result, anyhow};
use clap::Args;
use console::style;
use tokio::sync::broadcast::error::RecvError;
use tokio::time::{Instant, MissedTickBehavior, interval};
use wire_weaver_client::can::discovery::{
    BusDiscovery, DiscoveryConfig, DiscoveryEvent, Member, NodeId, SilentBoard,
};

use super::{info_text, open_selected};
use crate::cmd::list::{member_state_text, uptime_text};
use crate::device::Selection;
use crate::registry::Ran;
use crate::util::{QuitKey, StopSignal};

/// How often the roster is looked at for a changed mode or health: each node tells them once a second.
const POLL_PERIOD: Duration = Duration::from_millis(200);

/// Nodes that join, restart, go offline or change their mode or health, a line each until stopped
///
/// Each node that joins is asked for its node info. Every line starts with the time since the start. Stop it with q or
/// Ctrl+C.
///
/// Examples:
///
///   ww bus watch --can can0
///   ww bus watch --can can0 --listen-only
#[derive(Args)]
#[command(verbatim_doc_comment)]
pub(super) struct WatchArgs {
    /// Send nothing: only what the heartbeats tell
    #[arg(long)]
    listen_only: bool,
}

/// `ww bus watch`.
pub(super) async fn watch(args: WatchArgs, selection: &Selection) -> Result<Ran> {
    let mut stop = StopSignal::install();
    let bus = open_selected(selection, "watch").await?;
    let discovery = BusDiscovery::start(&bus, DiscoveryConfig::new().listen_only(args.listen_only));
    let mut events = discovery.events();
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
    let mut states = States::default();
    let mut poll = interval(POLL_PERIOD);
    poll.set_missed_tick_behavior(MissedTickBehavior::Delay);
    let run = async {
        loop {
            let lines = tokio::select! {
                event = events.recv() => match event {
                    Ok(event) => vec![event_line(&event, &discovery.roster())],
                    Err(RecvError::Lagged(missed)) => vec![
                        style(format!("{missed} events missed: `ww bus ls` shows the bus as it is now"))
                            .yellow()
                            .to_string(),
                    ],
                    Err(RecvError::Closed) => {
                        let reason = bus.closed();
                        return reason.unwrap_or_else(|| "it stopped".to_owned());
                    }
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
        Some(reason) => Err(anyhow!("the CAN bus is closed: {reason}")),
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

fn event_line(event: &DiscoveryEvent, roster: &[Member]) -> String {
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
        DiscoveryEvent::Info { node, info } => format!("node {}: {}", id(node), info_text(info)),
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

    use super::*;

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
