//! `ww bus assign`: gives a board a node id.

use std::collections::BTreeSet;
use std::time::Duration;

use anyhow::{Result, anyhow, bail};
use clap::Args;
use console::style;
use shrink_wrap::UNib32;
use tokio::sync::broadcast::error::RecvError;
use tokio::time::{Instant, MissedTickBehavior, interval, sleep_until};
use wire_weaver_client::can::discovery::{
    BoardError, BusDiscovery, DiscoveryConfig, DiscoveryEvent, NodeId, UniqueId,
};
use wire_weaver_client::can::{FIRST_NODE, LAST_NODE};

use super::watch::silent_line;
use super::{listen_time, open_selected};
use crate::cmd::list::{LISTEN_MS_MAX, LISTEN_MS_MIN};
use crate::device::Selection;
use crate::registry::Ran;

/// Hex digits of a whole unique id.
const UNIQUE_ID_DIGITS: usize = 32;

/// Fewest digits a shortened unique id has.
const UNIQUE_ID_DIGITS_MIN: usize = 4;

/// How long the board has to be heard on its new id, from the request on: it listens there for a heartbeat period and a half first, and is
/// asked for its node info after.
const CONFIRM_MAX: Duration = Duration::from_secs(5);

/// How often the roster is looked at while waiting.
const POLL_PERIOD: Duration = Duration::from_millis(200);

/// Give a board a node id, by its unique id
///
/// The board keeps the id, also after a restart, until it is given another one. An id that another board on the bus has
/// is refused. A board without a node id yet, or one that is silent because another board has its id, takes one too.
///
/// UNIQUE_ID is what `ww bus ls` shows. Its first digits are enough when only one board heard has them.
///
/// Examples:
///
///   ww bus assign --can can0 1e0038 5
///   ww bus assign --can can0 1e0038000a5031544831352000000000 5
#[derive(Args)]
#[command(verbatim_doc_comment)]
pub(super) struct AssignArgs {
    /// The board's unique id: 32 hex digits, or the first 4 or more
    #[arg(value_parser = unique_id_digits)]
    unique_id: String,

    /// Its new node id
    #[arg(value_parser = clap::value_parser!(u8).range(i64::from(FIRST_NODE)..=i64::from(LAST_NODE)))]
    node: u8,

    /// How long to listen for the boards first: a silent board is heard every 2 seconds
    #[arg(long, value_name = "MS", default_value_t = 2500, value_parser = clap::value_parser!(u64).range(LISTEN_MS_MIN..=LISTEN_MS_MAX))]
    listen_ms: u64,
}

/// `ww bus assign`.
pub(super) async fn assign(args: AssignArgs, selection: &Selection) -> Result<Ran> {
    let node = NodeId(UNib32(u32::from(args.node)));
    let bus = open_selected(selection, "assign").await?;
    if bus.own().get() == args.node {
        bail!("node id {} is this PC's own on the bus", args.node);
    }
    let discovery = BusDiscovery::start(&bus, DiscoveryConfig::new());
    eprintln!(
        "Listening on {} for {} ms",
        crate::untrusted::escape(bus.name()),
        args.listen_ms
    );
    tokio::time::sleep(listen_time(args.listen_ms)).await;
    // it may have left the id it had to another host
    if bus.own().get() == args.node {
        bail!("node id {} is this PC's own on the bus", args.node);
    }

    let heard = boards(&discovery);
    let unique_id = resolve(&args.unique_id, &heard)?;
    let name = hex::encode(unique_id.0);
    let roster = discovery.roster();
    let holder = roster.iter().find(|m| m.node == node && m.online);
    if let Some(holder) = holder {
        match holder.unique_id {
            Some(id) if id == unique_id && holder.heartbeat.fixed => {
                println!("Board {name} has node id {} already", args.node);
                return Ok(Ran::DONE);
            }
            Some(id) if id == unique_id => {}
            Some(id) => bail!(
                "node id {} is taken by board {}: give {name} a free one, or that board another one first",
                args.node,
                hex::encode(id.0)
            ),
            None => bail!(
                "node id {} is taken by a board that doesn't tell its unique id",
                args.node
            ),
        }
    }
    if !heard.contains(&unique_id) {
        eprintln!("Board {name} was not heard, it is sent the id anyway");
    }

    let mut events = discovery.events();
    let deadline = Instant::now() + CONFIRM_MAX;
    let answer = discovery.set_node_id(unique_id, node).await;
    if let Some(e) = answer.err().and_then(|e| refused(&name, e)) {
        return Err(e);
    }
    let confirm = async {
        let mut poll = interval(POLL_PERIOD);
        poll.set_missed_tick_behavior(MissedTickBehavior::Delay);
        loop {
            tokio::select! {
                event = events.recv() => match event {
                    Ok(DiscoveryEvent::Silent(board))
                        if board.unique_id == unique_id && board.node == node =>
                    {
                        return Ok(Outcome::Silent(silent_line(&board)));
                    }
                    Ok(_) | Err(RecvError::Lagged(_)) => {}
                    Err(RecvError::Closed) => return Err(anyhow!("{}", discovery.stop_reason())),
                },
                _ = poll.tick() => {}
            }
            if has_id(&discovery, unique_id, node) {
                return Ok(Outcome::Taken);
            }
        }
    };
    let outcome = tokio::select! {
        outcome = confirm => outcome?,
        () = sleep_until(deadline) => Outcome::Unconfirmed,
    };
    let passed = match outcome {
        Outcome::Taken => {
            let node = style(args.node).bold();
            println!("Board {name} has node id {node} now, and keeps it");
            true
        }
        Outcome::Silent(line) => {
            println!("{line}");
            false
        }
        Outcome::Unconfirmed => {
            println!(
                "{}: board {name} was not heard as node {} in {} s. Check that it is on this bus and has power",
                style("Not confirmed").yellow(),
                args.node,
                CONFIRM_MAX.as_secs()
            );
            false
        }
    };
    Ok(Ran {
        passed,
        ..Ran::DONE
    })
}

/// Why the board gets no new id, for the person. `None` without an answer: a silent board can't tell why, so its
/// heartbeat or its report has to.
fn refused(name: &str, error: BoardError) -> Option<anyhow::Error> {
    match error {
        BoardError::NoAnswer => None,
        BoardError::Bus(e) => Some(anyhow!("sending the node id: {e}")),
        refusal => Some(anyhow!("board {name} keeps its node id: {refusal}")),
    }
}

/// What became of the board after it was sent its id.
enum Outcome {
    Taken,
    /// Another board has the id; what to print.
    Silent(String),
    Unconfirmed,
}

/// Whether the board is online as `node` and keeps that id.
fn has_id(discovery: &BusDiscovery, unique_id: UniqueId, node: NodeId) -> bool {
    let roster = discovery.roster();
    roster.iter().any(|member| {
        member.node == node
            && member.online
            && member.heartbeat.fixed
            && member.unique_id == Some(unique_id)
    })
}

/// The boards heard whose unique id is known, silent ones too.
fn boards(discovery: &BusDiscovery) -> BTreeSet<UniqueId> {
    let roster = discovery.roster();
    let silent = discovery.silent();
    let heard = roster.iter().filter_map(|member| member.unique_id);
    heard
        .chain(silent.iter().map(|board| board.unique_id))
        .collect()
}

/// Checks the digits of a unique id, a whole one or its start.
fn unique_id_digits(text: &str) -> Result<String, String> {
    if !text.bytes().all(|byte| byte.is_ascii_hexdigit()) {
        return Err("a unique id is hex digits, as `ww bus ls` shows it".to_owned());
    }
    if !(UNIQUE_ID_DIGITS_MIN..=UNIQUE_ID_DIGITS).contains(&text.len()) {
        return Err(format!(
            "{} digits: a unique id has {UNIQUE_ID_DIGITS}, and its first {UNIQUE_ID_DIGITS_MIN} or more are enough",
            text.len()
        ));
    }
    Ok(text.to_ascii_lowercase())
}

/// The board that `digits` name: a whole unique id, or the start of one of `heard`.
fn resolve(digits: &str, heard: &BTreeSet<UniqueId>) -> Result<UniqueId> {
    if digits.len() == UNIQUE_ID_DIGITS {
        let mut id = [0; UNIQUE_ID_DIGITS / 2];
        hex::decode_to_slice(digits, &mut id)?;
        return Ok(UniqueId(id));
    }
    let matching: Vec<UniqueId> = heard
        .iter()
        .copied()
        .filter(|id| hex::encode(id.0).starts_with(digits))
        .collect();
    let list = |ids: &[UniqueId]| -> String {
        let lines = ids.iter().map(|id| format!("\n  {}", hex::encode(id.0)));
        lines.collect()
    };
    match matching.as_slice() {
        [id] => Ok(*id),
        [] if heard.is_empty() => bail!(
            "no board was heard, so {digits} can't be completed: give all {UNIQUE_ID_DIGITS} digits of the unique id"
        ),
        [] => bail!(
            "no board heard has a unique id that starts with {digits}. The boards heard:{}",
            list(&heard.iter().copied().collect::<Vec<_>>())
        ),
        several => bail!(
            "{} boards have a unique id that starts with {digits}, give more digits:{}",
            several.len(),
            list(several)
        ),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn id(first: [u8; 3]) -> UniqueId {
        let mut id = [0; 16];
        id[..3].copy_from_slice(&first);
        UniqueId(id)
    }

    #[test]
    fn the_first_digits_find_the_one_board_that_has_them() {
        let (a, b) = (id([0x1e, 0x00, 0x38]), id([0x1e, 0x00, 0x42]));
        let heard = BTreeSet::from([a, b]);
        assert_eq!(resolve("1e0042", &heard).expect("one board"), b);
        let several = resolve("1e00", &heard).expect_err("two boards").to_string();
        assert!(several.contains("2 boards"), "{several}");
        let none = resolve("ff00", &heard).expect_err("no board").to_string();
        assert!(none.contains(&hex::encode(a.0)), "{none}");
        assert!(resolve("1e00", &BTreeSet::new()).is_err());
    }

    #[test]
    fn a_locked_board_is_told_with_what_to_do() {
        let told = |error| refused("1e0038", error).map(|e| e.to_string());
        assert_eq!(
            told(BoardError::Locked).as_deref(),
            Some("board 1e0038 keeps its node id: locked: press the button of the device")
        );
        assert_eq!(told(BoardError::NoAnswer), None, "its heartbeat tells");
        let closed = told(BoardError::Bus("closed".to_owned())).expect("an error");
        assert!(closed.starts_with("sending"), "{closed}");
    }

    #[test]
    fn a_whole_id_needs_no_board_heard() {
        let a = id([0x1e, 0x00, 0x38]);
        let resolved = resolve(&hex::encode(a.0), &BTreeSet::new());
        assert_eq!(resolved.expect("a whole id"), a);
    }

    #[test]
    fn a_unique_id_is_4_to_32_hex_digits() {
        assert_eq!(unique_id_digits("1E00"), Ok("1e00".to_owned()));
        for text in ["", "1e0", "1e0z", "0".repeat(33).as_str()] {
            assert!(unique_id_digits(text).is_err(), "{text:?}");
        }
    }
}
