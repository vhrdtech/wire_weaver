//! What the hub tells about the CAN nodes it opens (`can:<bus>:<node>`): product and API from the link, serial from
//! the node's info, read from that node alone once it is open. Until then a key's unique id stands for the serial.

use std::sync::Arc;
use std::time::Duration;

use tracing::debug;
use wire_weaver::shrink_wrap::UNib32;
use wire_weaver_client::DeviceApiInfo;
use wire_weaver_client::can::CanBus;
use wire_weaver_client::can::discovery::{NodeId, node_info};
use ww_hub_api::DeviceEntryOwned;

use crate::Hub;
use crate::bus::{Board, CanKey};
use crate::locked::Locked;

/// How long the hub waits for an open node's heartbeat and info: a heartbeat period and the answer, with margin.
const INFO_WAIT: Duration = Duration::from_secs(5);

/// A CAN node's registry fields.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) struct CanNode {
    /// The API's short name (API-81), else its crate's name.
    pub(crate) product: String,
    /// The node's serial, or its unique id in hex when it has none, once it answered.
    pub(crate) serial: String,
    /// `crate@version`.
    pub(crate) api: String,
    pub(crate) api_hash: String,
    pub(crate) short_name: Option<String>,
}

impl CanNode {
    /// Sets an entry's empty fields from these.
    pub(crate) fn fill(&self, entry: &mut DeviceEntryOwned) {
        if entry.product.is_empty() {
            entry.product.clone_from(&self.product);
        }
        if entry.serial.is_empty() {
            entry.serial.clone_from(&self.serial);
        }
        entry.api.get_or_insert_with(|| self.api.clone());
        entry.api_hash.get_or_insert_with(|| self.api_hash.clone());
        if entry.short_name.is_none() {
            entry.short_name.clone_from(&self.short_name);
        }
    }
}

/// Records what the link of the node `key` told, and reads its serial from it in the background: no-op for a key
/// that isn't a CAN node's.
pub(crate) fn opened(hub: &Arc<Hub>, key: &str, info: &DeviceApiInfo) {
    let Some(CanKey { bus, board }) = CanKey::parse(key) else {
        return;
    };
    let version = &info.user_api_version;
    let short_name = wire_weaver_client::load_by_hash(hub.resolver, &info.user_api_hash)
        .and_then(|bundle| bundle.short_name);
    let facts = CanNode {
        product: short_name
            .clone()
            .unwrap_or_else(|| version.crate_id.to_string()),
        serial: match board {
            Board::Unique(id) => hex::encode(id.0),
            Board::Node(_) => String::new(),
        },
        api: format!(
            "{}@{}.{}.{}",
            version.crate_id,
            version.version.major.0,
            version.version.minor.0,
            version.version.patch.0
        ),
        api_hash: info.user_api_hash.no_docs.to_string(),
        short_name,
    };
    hub.state.locked().can_nodes.insert(key.to_string(), facts);
    let Some(bus) = CanBus::find(&bus) else {
        return;
    };
    let (hub, key) = (hub.clone(), key.to_string());
    tokio::spawn(async move {
        let at = crate::bus::opened_as(&hub, &key).await;
        let Some(Board::Node(node)) = at.and_then(|at| CanKey::parse(&at)).map(|at| at.board)
        else {
            debug!("ww hub: {key} is on no node id now");
            return;
        };
        let Some(info) = node_info(&bus, NodeId(UNib32(u32::from(node))), INFO_WAIT).await else {
            debug!("ww hub: {key} told no node info");
            return;
        };
        // another board may have the node id by now
        if matches!(board, Board::Unique(id) if id != info.unique_id) {
            return;
        }
        if let Some(facts) = hub.state.locked().can_nodes.get_mut(&key) {
            facts.serial = info.serial_text();
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_node_fills_only_what_the_entry_lacks() {
        let node = CanNode {
            product: "joint".into(),
            serial: "1e00".into(),
            api: "joint_api@0.1.0".into(),
            api_hash: "abcd".into(),
            short_name: Some("joint".into()),
        };
        let mut entry = DeviceEntryOwned {
            key: "can:vcan0:3".into(),
            product: String::new(),
            serial: "given".into(),
            api: None,
            state: ww_hub_api::DeviceStateOwned::Open,
            tunnels: Default::default(),
            location: None,
            label: None,
            api_hash: None,
            short_name: None,
            board: None,
        };
        node.fill(&mut entry);
        assert_eq!(
            (entry.product.as_str(), entry.serial.as_str()),
            ("joint", "given")
        );
        assert_eq!(entry.api.as_deref(), Some("joint_api@0.1.0"));
        assert_eq!(entry.short_name.as_deref(), Some("joint"));
    }
}
