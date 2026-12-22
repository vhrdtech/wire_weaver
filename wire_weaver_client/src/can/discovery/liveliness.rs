//! Liveliness per role (CBUS-10): which nodes have to publish a role within its period, and which of them don't.
//!
//! It is apart from the heartbeats: a node whose application hangs may still send those, and one that is offline is
//! not flagged again for each of its roles.

use std::collections::BTreeMap;
use std::time::Duration;

use tokio::time::Instant;
use ww_chorus::ww_chorus_api::{GroupId, Membership, NodeId, NodeInfoOwned, UidHash};
use ww_si::Micros;
use ww_version::GlobalTypeId;

use super::DiscoveryEvent;

/// A deadline looked at this much after it passed says that the host stood still, not the nodes: they get a period
/// more. Messages of that time may not have reached the task yet.
const HOST_STALL: Duration = Duration::from_millis(20);

/// A role whose nodes publish within a period, `liveliness!(joint, within = 20 ms)` in the bus API.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RoleLiveliness {
    role: GlobalTypeId,
    within: Micros<u32>,
    groups: Vec<GroupId>,
}

impl RoleLiveliness {
    /// The nodes of the role whose trait has the id `role` publish one of its items every `within` or more often.
    pub fn new(role: GlobalTypeId, within: Micros<u32>) -> Self {
        RoleLiveliness {
            role,
            within,
            groups: vec![],
        }
    }

    /// The groups whose members serve the role: a member is watched before it published anything.
    pub fn groups(mut self, groups: &[GroupId]) -> Self {
        self.groups = groups.to_vec();
        self
    }

    fn within(&self) -> Duration {
        Duration::from_micros(u64::from(self.within.get()))
    }

    fn has_member(&self, memberships: &[Membership]) -> bool {
        memberships
            .iter()
            .any(|membership| self.groups.contains(&membership.group))
    }
}

/// A role that a node should publish and doesn't.
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub struct PublishMiss {
    /// The node.
    pub node: NodeId,
    /// The role, by its trait's id in the `ww_global` ledger.
    pub role: GlobalTypeId,
    /// The period the role declares.
    pub within: Micros<u32>,
    /// When the node published the role last. When it did not since it joined or restarted: when the host began to
    /// wait for it.
    pub since: Instant,
}

/// The nodes that have to publish, and since when they didn't.
#[derive(Debug, Default)]
pub(super) struct Liveliness {
    roles: Vec<RoleLiveliness>,
    /// Every node heard, one entry per node id at most
    nodes: BTreeMap<NodeId, WatchedNode>,
    /// The host hears nothing of the bus, see [Self::set_deaf]
    is_deaf: bool,
}

#[derive(Debug)]
struct WatchedNode {
    board: UidHash,
    online: bool,
    /// By the id of the role's trait, one entry per watched role at most
    roles: BTreeMap<u32, Watch>,
}

#[derive(Copy, Clone, Debug)]
struct Watch {
    /// The last publication, or the start of the wait for the first one
    since: Instant,
    /// The period counts from here: `since`, or later when the host itself missed something
    from: Instant,
    has_published: bool,
    is_missed: bool,
}

impl Watch {
    fn new(now: Instant) -> Self {
        Watch {
            since: now,
            from: now,
            has_published: false,
            is_missed: false,
        }
    }

    /// Waits a whole period from `now`, for a node that joined or restarted.
    fn restart(&mut self, now: Instant) {
        *self = Watch {
            has_published: self.has_published,
            ..Watch::new(now)
        };
    }
}

impl WatchedNode {
    /// Watches the roles of the node's groups. One it is in no group of, and never published, is watched no more.
    fn told_groups(&mut self, now: Instant, watched: &[RoleLiveliness], groups: &[Membership]) {
        for role in watched {
            let id = role.role.id.0;
            if role.has_member(groups) {
                self.roles.entry(id).or_insert_with(|| Watch::new(now));
            } else if self
                .roles
                .get(&id)
                .is_some_and(|watch| !watch.has_published)
            {
                self.roles.remove(&id);
            }
        }
    }
}

impl Liveliness {
    /// Watches `roles` too, each in the place of an earlier one of the same trait. `infos` are the node infos known.
    pub(super) fn watch(
        &mut self,
        now: Instant,
        roles: Vec<RoleLiveliness>,
        infos: &BTreeMap<NodeId, NodeInfoOwned>,
    ) {
        for role in roles {
            match self.roles.iter_mut().find(|known| known.role == role.role) {
                Some(known) => *known = role,
                None => self.roles.push(role),
            }
        }
        for (node, info) in infos {
            self.told_groups(now, *node, &info.groups);
        }
    }

    /// `node` came online as `board`. The same board is still expected to publish what it did before.
    pub(super) fn joined(&mut self, now: Instant, node: NodeId, board: UidHash) {
        let watched = self.nodes.entry(node).or_insert_with(|| WatchedNode {
            board,
            online: true,
            roles: BTreeMap::new(),
        });
        if watched.board != board {
            watched.board = board;
            watched.roles.clear();
        }
        watched.online = true;
        for watch in watched.roles.values_mut() {
            watch.restart(now);
        }
    }

    /// `node` started again: it gets a whole period for every role.
    pub(super) fn rebooted(&mut self, now: Instant, node: NodeId) {
        if let Some(watched) = self.nodes.get_mut(&node) {
            for watch in watched.roles.values_mut() {
                watch.restart(now);
            }
        }
    }

    /// `node` missed its heartbeats: none of its roles is flagged any more.
    pub(super) fn offline(&mut self, node: NodeId) {
        if let Some(watched) = self.nodes.get_mut(&node) {
            watched.online = false;
        }
    }

    /// `node` told the `groups` it is in.
    pub(super) fn told_groups(&mut self, now: Instant, node: NodeId, groups: &[Membership]) {
        if let Some(watched) = self.nodes.get_mut(&node) {
            watched.told_groups(now, &self.roles, groups);
        }
    }

    /// `node` published an item of `role`: the event when the role was missed.
    pub(super) fn published(
        &mut self,
        now: Instant,
        node: NodeId,
        role: GlobalTypeId,
    ) -> Option<DiscoveryEvent> {
        if !self.roles.iter().any(|watched| watched.role == role) {
            return None;
        }
        let watched = self.nodes.get_mut(&node).filter(|node| node.online)?;
        let published = Watch {
            has_published: true,
            ..Watch::new(now)
        };
        let before = watched.roles.insert(role.id.0, published)?;
        before.is_missed.then(|| DiscoveryEvent::PublishResumed {
            node,
            role,
            quiet_for: now.saturating_duration_since(before.since),
        })
    }

    /// The host missed messages: every node gets a whole period from `now`, as its publications may be among them.
    pub(super) fn host_missed_messages(&mut self, now: Instant) {
        for node in self.nodes.values_mut() {
            for watch in node.roles.values_mut() {
                watch.from = now;
            }
        }
    }

    /// The host hears nothing of the bus from now on (its hub went away), so no node's time runs out; or it hears it
    /// again, and every node gets a whole period from `now`. What was missed before stays so.
    #[cfg(feature = "hub")]
    pub(super) fn set_deaf(&mut self, now: Instant, is_deaf: bool) {
        self.is_deaf = is_deaf;
        if !is_deaf {
            self.host_missed_messages(now);
        }
    }

    /// The nodes whose time ran out at `now`, each once. Call it only when every message that came was taken.
    pub(super) fn poll(&mut self, now: Instant) -> Vec<DiscoveryEvent> {
        if self.is_deaf {
            return vec![];
        }
        let is_late = |at: Instant| now.saturating_duration_since(at) >= HOST_STALL;
        if self.poll_at().is_some_and(is_late) {
            self.host_missed_messages(now);
            return vec![];
        }
        let mut events = vec![];
        for (node, watched) in self.nodes.iter_mut().filter(|(_, node)| node.online) {
            for role in &self.roles {
                let Some(watch) = watched.roles.get_mut(&role.role.id.0) else {
                    continue;
                };
                if !watch.is_missed && now >= watch.from + role.within() {
                    watch.is_missed = true;
                    events.push(DiscoveryEvent::PublishMissed(miss(*node, role, watch)));
                }
            }
        }
        events
    }

    /// When the next node's time runs out, `None` when none is waited for.
    pub(super) fn poll_at(&self) -> Option<Instant> {
        if self.is_deaf {
            return None;
        }
        self.watches()
            .filter(|(_, _, watch)| !watch.is_missed)
            .map(|(_, role, watch)| watch.from + role.within())
            .min()
    }

    /// Every role a node should publish and doesn't, by node id.
    pub(super) fn missed(&self) -> Vec<PublishMiss> {
        self.watches()
            .filter(|(_, _, watch)| watch.is_missed)
            .map(|(node, role, watch)| miss(node, role, watch))
            .collect()
    }

    /// The watched roles of the nodes that are online.
    fn watches(&self) -> impl Iterator<Item = (NodeId, &RoleLiveliness, &Watch)> {
        let online = self.nodes.iter().filter(|(_, node)| node.online);
        online.flat_map(|(node, watched)| {
            self.roles.iter().filter_map(move |role| {
                let watch = watched.roles.get(&role.role.id.0)?;
                Some((*node, role, watch))
            })
        })
    }
}

fn miss(node: NodeId, role: &RoleLiveliness, watch: &Watch) -> PublishMiss {
    PublishMiss {
        node,
        role: role.role,
        within: role.within,
        since: watch.since,
    }
}

#[cfg(test)]
mod tests {
    use wire_weaver::shrink_wrap::UNib32;
    use ww_chorus::ww_chorus_api::Rank;

    use super::*;

    const NODE: NodeId = NodeId(UNib32(4));
    const BOARD: UidHash = UidHash(1);
    const ROLE: GlobalTypeId = GlobalTypeId::new(517);
    const PERIOD: Duration = Duration::from_millis(50);
    const LEG: GroupId = GroupId(2);

    fn millis(n: u64) -> Duration {
        Duration::from_millis(n)
    }

    fn role() -> RoleLiveliness {
        RoleLiveliness::new(ROLE, Micros::new(50_000)).groups(&[LEG])
    }

    fn in_group(group: GroupId) -> [Membership; 1] {
        let rank = Rank::new(0);
        [Membership { group, rank }]
    }

    /// A node that joined at the time returned, with the role watched.
    fn joined() -> (Liveliness, Instant) {
        let now = Instant::now();
        let mut liveliness = Liveliness::default();
        liveliness.watch(now, vec![role()], &BTreeMap::new());
        liveliness.joined(now, NODE, BOARD);
        (liveliness, now)
    }

    fn missed_since(since: Instant) -> DiscoveryEvent {
        DiscoveryEvent::PublishMissed(PublishMiss {
            node: NODE,
            role: ROLE,
            within: Micros::new(50_000),
            since,
        })
    }

    #[test]
    fn a_role_is_missed_once_and_cleared_by_its_next_publication() {
        let (mut liveliness, start) = joined();
        assert_eq!(liveliness.poll_at(), None, "nobody publishes yet");
        assert_eq!(liveliness.published(start, NODE, ROLE), None);
        let last = start + millis(40);
        assert_eq!(liveliness.published(last, NODE, ROLE), None);
        assert_eq!(liveliness.poll(last + millis(49)), []);
        assert_eq!(liveliness.poll_at(), Some(last + PERIOD));
        assert_eq!(liveliness.poll(last + PERIOD), [missed_since(last)]);
        assert_eq!(liveliness.poll(last + millis(500)), []);
        assert_eq!(liveliness.poll_at(), None);
        assert_eq!(liveliness.missed().len(), 1);
        let resumed = DiscoveryEvent::PublishResumed {
            node: NODE,
            role: ROLE,
            quiet_for: millis(700),
        };
        let event = liveliness.published(last + millis(700), NODE, ROLE);
        assert_eq!(event, Some(resumed));
        assert_eq!(liveliness.missed(), []);
        assert_eq!(liveliness.poll_at(), Some(last + millis(750)));
    }

    #[test]
    fn a_member_of_the_roles_group_is_watched_before_it_published() {
        let (mut liveliness, start) = joined();
        liveliness.told_groups(start, NODE, &in_group(GroupId(3)));
        assert_eq!(liveliness.poll_at(), None, "another role's group");
        liveliness.told_groups(start, NODE, &in_group(LEG));
        assert_eq!(liveliness.poll(start + PERIOD), [missed_since(start)]);
        // it left the group, and nothing says that it serves the role
        liveliness.told_groups(start, NODE, &[]);
        assert_eq!(liveliness.missed(), []);
    }

    #[test]
    fn publications_of_other_roles_and_unknown_nodes_count_for_nothing() {
        let (mut liveliness, start) = joined();
        let other = GlobalTypeId::new(518);
        assert_eq!(liveliness.published(start, NODE, other), None);
        let unknown = NodeId(UNib32(9));
        assert_eq!(liveliness.published(start, unknown, ROLE), None);
        assert_eq!(liveliness.poll_at(), None);
    }

    #[test]
    fn an_offline_node_is_not_flagged_and_is_expected_again_when_it_is_back() {
        let (mut liveliness, start) = joined();
        liveliness.published(start, NODE, ROLE);
        assert_eq!(liveliness.poll(start + PERIOD).len(), 1);
        liveliness.offline(NODE);
        assert_eq!(liveliness.missed(), []);
        assert_eq!(liveliness.poll_at(), None);
        let back = start + millis(5_000);
        liveliness.joined(back, NODE, BOARD);
        assert_eq!(liveliness.poll(back + PERIOD), [missed_since(back)]);
        // another board on its node id serves whatever it tells or publishes
        liveliness.joined(back + millis(60), NODE, UidHash(2));
        assert_eq!(liveliness.missed(), []);
        assert_eq!(liveliness.poll_at(), None);
    }

    #[test]
    fn a_restarted_node_gets_a_whole_period() {
        let (mut liveliness, start) = joined();
        liveliness.published(start, NODE, ROLE);
        let restart = start + millis(45);
        liveliness.rebooted(restart, NODE);
        assert_eq!(liveliness.poll(start + PERIOD), []);
        assert_eq!(liveliness.poll(restart + PERIOD), [missed_since(restart)]);
    }

    #[test]
    fn a_host_that_stood_still_does_not_blame_the_nodes() {
        let (mut liveliness, start) = joined();
        liveliness.published(start, NODE, ROLE);
        let awake = start + PERIOD + HOST_STALL;
        assert_eq!(liveliness.poll(awake), []);
        assert_eq!(liveliness.poll_at(), Some(awake + PERIOD));
        // the node was quiet since its publication all the same
        assert_eq!(liveliness.poll(awake + PERIOD), [missed_since(start)]);

        let (mut liveliness, start) = joined();
        liveliness.published(start, NODE, ROLE);
        let missed = start + millis(30);
        liveliness.host_missed_messages(missed);
        assert_eq!(liveliness.poll_at(), Some(missed + PERIOD));
    }

    #[cfg(feature = "hub")]
    #[test]
    fn a_deaf_host_blames_no_node_and_keeps_what_was_missed_before() {
        let (mut liveliness, start) = joined();
        liveliness.published(start, NODE, ROLE);
        liveliness.set_deaf(start + millis(10), true);
        assert_eq!(liveliness.poll_at(), None);
        assert_eq!(liveliness.poll(start + PERIOD), []);
        let hears = start + millis(5_000);
        liveliness.set_deaf(hears, false);
        assert_eq!(liveliness.poll_at(), Some(hears + PERIOD));
        assert_eq!(liveliness.poll(hears + PERIOD), [missed_since(start)]);
        liveliness.set_deaf(hears + millis(60), true);
        assert_eq!(liveliness.missed().len(), 1);
    }

    #[test]
    fn a_role_declared_again_takes_the_place_of_the_first() {
        let (mut liveliness, start) = joined();
        liveliness.published(start, NODE, ROLE);
        let longer = RoleLiveliness::new(ROLE, Micros::new(80_000));
        liveliness.watch(start, vec![longer], &BTreeMap::new());
        assert_eq!(liveliness.poll_at(), Some(start + millis(80)));
    }
}
