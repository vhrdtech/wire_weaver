//! The registry keys of a bus's nodes. A node's key is `can:<bus>:<unique id>`, 32 hex digits, and stays when the
//! node gets another node id. `can:<bus>:<node id>` names whoever has that node id now.

use std::collections::BTreeMap;
use std::fmt;
use std::sync::Arc;
use std::time::Duration;

use tracing::debug;
use wire_weaver_client::can::CanBus;
use wire_weaver_client::can::discovery::{Member, UniqueId, listen};
use ww_hub_api::{BusEntryOwned, BusNodeEntryOwned, DeviceEntryOwned, DeviceStateOwned};
use ww_si::Fixed;

use super::Bus;
use crate::Hub;
use crate::locked::Locked;

/// How long a bus is listened to for a board: a heartbeat period, with margin.
const HEAR: Duration = Duration::from_millis(1500);

/// A node by a registry key.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct CanKey {
    pub(crate) bus: String,
    pub(crate) board: Board,
}

/// Which node of a bus.
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub(crate) enum Board {
    /// Whoever has this node id
    Node(u8),
    /// The board with this unique id, at any node id
    Unique(UniqueId),
}

impl CanKey {
    /// `None` for a key that isn't a CAN node's.
    pub(crate) fn parse(key: &str) -> Option<CanKey> {
        let (bus, board) = key.strip_prefix("can:")?.rsplit_once(':')?;
        let mut unique_id = [0u8; 16];
        let board = match hex::decode_to_slice(board, &mut unique_id) {
            Ok(()) => Board::Unique(UniqueId(unique_id)),
            Err(_) => Board::Node(board.parse().ok()?),
        };
        Some(CanKey {
            bus: bus.to_owned(),
            board,
        })
    }

    fn with(&self, board: Board) -> CanKey {
        CanKey {
            bus: self.bus.clone(),
            board,
        }
    }
}

impl fmt::Display for CanKey {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self.board {
            Board::Node(node) => write!(f, "can:{}:{node}", self.bus),
            Board::Unique(id) => write!(f, "can:{}:{}", self.bus, hex::encode(id.0)),
        }
    }
}

/// The key the hub holds the device `key` by, so one board isn't held twice: a node of a bus programs share goes by
/// its unique id, once it told it, unless it is open or lent by its node id already. Any other key is kept.
pub(crate) fn device_key(hub: &Hub, key: String) -> String {
    let Some(parsed) = CanKey::parse(&key) else {
        return key;
    };
    let bus = hub.buses.find(&parsed.bus);
    let is_used =
        |key: &str| hub.state.locked().open.contains_key(key) || hub.lent_to(key).is_some();
    match parsed.board {
        Board::Node(node) => {
            let unique_id = bus.and_then(|bus| bus.board_at(node));
            match unique_id {
                Some(id) if !is_used(&key) => parsed.with(Board::Unique(id)).to_string(),
                _ => key,
            }
        }
        Board::Unique(id) => {
            let node = bus.and_then(|bus| bus.node_of(id));
            let by_node = node.map(|node| parsed.with(Board::Node(node)).to_string());
            match by_node {
                Some(by_node) if is_used(&by_node) => by_node,
                _ => parsed.to_string(),
            }
        }
    }
}

/// Whether `key` is a board's by its unique id.
pub(crate) fn is_board(key: &str) -> bool {
    CanKey::parse(key).is_some_and(|key| matches!(key.board, Board::Unique(_)))
}

/// The key to open the device `key` with now: a board's unique id becomes the node id it has at this moment, looked
/// for on the bus when no program shares it. `None` when no such board answers.
pub(crate) async fn opened_as(hub: &Arc<Hub>, key: &str) -> Option<String> {
    let Some(parsed) = CanKey::parse(key) else {
        return Some(key.to_owned());
    };
    let Board::Unique(id) = parsed.board else {
        return Some(key.to_owned());
    };
    let known = hub.buses.find(&parsed.bus).and_then(|bus| bus.node_of(id));
    let node = match known {
        Some(node) => node,
        None => find_board(&parsed.bus, id).await?,
    };
    Some(parsed.with(Board::Node(node)).to_string())
}

async fn find_board(bus: &str, id: UniqueId) -> Option<u8> {
    let can = CanBus::open_named(bus)
        .await
        .map_err(|e| debug!("ww hub: looking for a board on CAN bus {bus}: {e:#}"))
        .ok()?;
    let heard = listen(&can, HEAR, true).await;
    let node = heard.nodes.iter().find(|node| {
        let info = node.info.as_ref();
        node.member.online && info.is_some_and(|info| info.unique_id == id)
    })?;
    u8::try_from(node.member.node.0.0).ok()
}

/// The shared buses and their nodes, added to the registry's devices; a node that is open is there already.
pub(crate) fn add_to_registry(hub: &Hub, entries: &mut BTreeMap<String, DeviceEntryOwned>) {
    for bus in hub.buses.all() {
        let programs = bus.programs.locked().by_id.len();
        let mut entry = blank(bus.key(), DeviceStateOwned::Open);
        entry.tunnels = u32::try_from(programs).expect("a bus has at most 32 programs");
        entries.insert(entry.key.clone(), entry);
        for member in bus.discovery.roster() {
            let Ok(node) = u8::try_from(member.node.0.0) else {
                continue;
            };
            // as `ww list` names a board, which may have a USB port too
            let serial = bus.discovery.info(member.node);
            let serial = serial.map(|info| info.serial_text());
            let location = format!("CAN bus {}, node {node}", bus.name);
            let key = bus.key_of(&member);
            let by_node = format!("{}:{node}", bus.key());
            if key != by_node && entries.contains_key(&key) {
                // the hub's own holder of the link, which goes by the node id
                entries.remove(&by_node);
            }
            if let Some(open) = [&key, &by_node]
                .into_iter()
                .find(|k| entries.contains_key(*k))
            {
                if member.online
                    && let Some(entry) = entries.get_mut(open)
                {
                    entry.location = Some(location);
                    if let Some(serial) = serial {
                        entry.serial = serial;
                    }
                }
                continue;
            }
            if !member.online {
                continue;
            }
            let mut entry = blank(key.clone(), DeviceStateOwned::Present);
            entry.location = Some(location);
            entry.serial = serial.unwrap_or_default();
            entries.insert(key, entry);
        }
    }
}

fn blank(key: String, state: DeviceStateOwned) -> DeviceEntryOwned {
    DeviceEntryOwned {
        key,
        product: String::new(),
        serial: String::new(),
        api: None,
        state,
        tunnels: 0,
        location: None,
        label: None,
        api_hash: None,
        short_name: None,
        board: None,
    }
}

impl Bus {
    /// The board that has the node id `node` now, once it told its unique id.
    fn board_at(&self, node: u8) -> Option<UniqueId> {
        let members = self.discovery.roster().into_iter();
        members
            .filter(|member| member.online && member.node.0.0 == u32::from(node))
            .find_map(|member| member.unique_id)
    }

    /// The node id the board `id` has now. For a few seconds after a move the roster has it online at both: the one
    /// heard last counts.
    fn node_of(&self, id: UniqueId) -> Option<u8> {
        let members = self.discovery.roster().into_iter();
        let member = members
            .filter(|member| member.online && member.unique_id == Some(id))
            .max_by_key(|member| member.heard_at.raw())?;
        u8::try_from(member.node.0.0).ok()
    }

    fn key_of(&self, member: &Member) -> String {
        match member.unique_id {
            Some(id) => format!("{}:{}", self.key(), hex::encode(id.0)),
            None => format!("{}:{}", self.key(), member.node.0.0),
        }
    }

    /// Its entry in `Buses::list`.
    pub(super) fn entry(&self) -> BusEntryOwned {
        let programs = self.programs.locked().by_id.len();
        let members = self.discovery.roster().into_iter();
        let nodes = members.map(|member| BusNodeEntryOwned {
            key: self.key_of(&member),
            node: member.node,
            online: member.online,
            info: self.discovery.info(member.node),
        });
        BusEntryOwned {
            key: self.key(),
            name: self.name.clone(),
            programs: Fixed::new(u32::try_from(programs).expect("a bus has at most 32 programs")),
            own: self.own(),
            nodes: nodes.collect(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_can_key_names_its_bus_and_board() {
        let parse = |key: &str| CanKey::parse(key).map(|k| (k.bus, k.board));
        let node = |bus: &str, node| Some((bus.to_owned(), Board::Node(node)));
        assert_eq!(parse("can:ww_can@1M:16"), node("ww_can@1M", 16));
        assert_eq!(parse("can:vcan0:3"), node("vcan0", 3));
        assert_eq!(parse("usb:c0de:cafe:1"), None);
        assert_eq!(parse("can:vcan0"), None);
        let key = "can:vcan0:000102030405060708090a0b0c0d0eff";
        let mut id: [u8; 16] = std::array::from_fn(|i| i as u8);
        id[15] = 0xff;
        let board = Board::Unique(UniqueId(id));
        assert_eq!(parse(key), Some(("vcan0".to_owned(), board)));
        assert_eq!(CanKey::parse(key).unwrap().to_string(), key);
        let upper = key.replace("0eff", "0EFF");
        assert_eq!(CanKey::parse(&upper).unwrap().to_string(), key);
    }
}
