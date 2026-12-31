//! Whose answers a request waits for: the nodes of the roster that are in its target, and the roles the host learnt
//! that boards serve.

use std::collections::HashMap;

use ww_chorus::ww_chorus_api::{ApiHashBits, NodeId};
use ww_version::{GlobalTypeId, WireVersion};

use super::{BusTarget, Inner};
use crate::can::discovery::Member;

/// Facts kept: a bus has a few kinds of boards and roles, and past this a program has seen many other buses' worth.
/// All are forgotten then, and asked again when needed.
const FACTS_MAX: usize = 1024;

/// Which boards serve which roles, by the board's API hash in its heartbeats: boards with one API serve the same.
#[derive(Default)]
pub(super) struct RoleFacts(HashMap<(ApiHashBits, u32), bool>);

impl RoleFacts {
    pub(super) fn learn(&mut self, api: ApiHashBits, role: GlobalTypeId, serves: bool) {
        if self.0.len() >= FACTS_MAX {
            self.0.clear();
        }
        self.0.insert((api, role.id.0), serves);
    }

    fn serves(&self, api: ApiHashBits, role: GlobalTypeId) -> Option<bool> {
        self.0.get(&(api, role.id.0)).copied()
    }

    /// Whether a board serves any of `roles`, `None` when that depends on one it was not asked for yet.
    fn serves_any(&self, api: ApiHashBits, roles: &[GlobalTypeId]) -> Option<bool> {
        let mut unknown = false;
        for role in roles {
            match self.serves(api, *role) {
                Some(true) => return Some(true),
                Some(false) => {}
                None => unknown = true,
            }
        }
        (!unknown).then_some(false)
    }
}

/// A question to one board of a kind: does it serve `role`?
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub(super) struct Probe {
    pub(super) node: NodeId,
    pub(super) api: ApiHashBits,
    pub(super) role: GlobalTypeId,
}

struct Candidate {
    node: NodeId,
    /// `None` for a node discovery didn't hear.
    api: Option<ApiHashBits>,
    online: bool,
}

/// What a request does about a node.
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub(super) enum Standing {
    /// It isn't in the target.
    NotAsked,
    /// Online, and not known to be in the target or not to be.
    Unknown,
    /// Its answer is waited for.
    Asked,
    /// It is in the target and offline.
    Offline,
    /// It is in the target, built for an incompatible version of the bus API.
    Incompatible(WireVersion),
}

/// The nodes on the bus when a request was sent, without the ones that have their own connection.
pub(super) struct Roll<'a> {
    inner: &'a Inner,
    target: BusTarget,
    roles: &'a [GlobalTypeId],
    since: Option<WireVersion>,
    nodes: Vec<Candidate>,
}

impl<'a> Roll<'a> {
    pub(super) fn new(
        inner: &'a Inner,
        target: BusTarget,
        roles: &'a [GlobalTypeId],
        since: Option<WireVersion>,
    ) -> Self {
        let roster = inner.discovery.roster();
        // a board that took another node id is on the bus under that one
        let moved = |member: &Member| {
            let id = member.unique_id;
            !member.online && id.is_some() && roster.iter().any(|m| m.online && m.unique_id == id)
        };
        let mut nodes: Vec<Candidate> = roster
            .iter()
            .filter(|member| match target {
                BusTarget::Node(node) => member.node == node,
                BusTarget::All | BusTarget::Group(_) => !moved(member),
            })
            .map(|member| Candidate {
                node: member.node,
                api: Some(member.heartbeat.api_hash),
                online: member.online,
            })
            .collect();
        if let BusTarget::Node(node) = target
            && nodes.is_empty()
        {
            let (api, online) = (None, false);
            nodes.push(Candidate { node, api, online });
        }
        nodes.retain(|candidate| !inner.config.sessions.contains_key(&candidate.node));
        Roll {
            inner,
            target,
            roles,
            since,
            nodes,
        }
    }

    /// The wire version of the bus API `node` was built for, when it can't take the request.
    pub(super) fn incompatible(&self, node: NodeId) -> Option<WireVersion> {
        let theirs = self.inner.discovery.info(node)?.bus_wire;
        let same_line = theirs.same_line(&self.inner.config.wire);
        let has_item = self
            .since
            .is_none_or(|since| theirs.revision >= since.revision);
        (!same_line || !has_item).then_some(theirs)
    }

    /// Whether `node` is a member of the group the request is for, `None` before it told its node info.
    pub(super) fn is_member(&self, node: NodeId) -> Option<bool> {
        let BusTarget::Group(group) = self.target else {
            return Some(true);
        };
        let info = self.inner.discovery.info(node)?;
        Some(info.groups.iter().any(|member| member.group == group))
    }

    fn standing(&self, candidate: &Candidate) -> Standing {
        let in_target = match self.target {
            BusTarget::Node(_) => Some(true),
            BusTarget::Group(_) => self.is_member(candidate.node),
            BusTarget::All => candidate.api.and_then(|api| {
                let facts = self.inner.roles.lock().expect("not poisoned");
                facts.serves_any(api, self.roles)
            }),
        };
        match in_target {
            Some(false) => Standing::NotAsked,
            Some(true) => match self.incompatible(candidate.node) {
                Some(wire) => Standing::Incompatible(wire),
                // the only node asked: its heartbeats may be what is missing
                None if candidate.online || matches!(self.target, BusTarget::Node(_)) => {
                    Standing::Asked
                }
                None => Standing::Offline,
            },
            None if candidate.online => Standing::Unknown,
            None => Standing::NotAsked,
        }
    }

    pub(super) fn standings(&self) -> impl Iterator<Item = (NodeId, Standing)> {
        let nodes = self.nodes.iter();
        nodes.map(|candidate| (candidate.node, self.standing(candidate)))
    }

    /// Whether no node is in the target or may be.
    pub(super) fn is_empty(&self) -> bool {
        self.standings().all(|(_, s)| s == Standing::NotAsked)
    }

    /// Whether discovery hears any node, in the target or not. When it does, it knows who is on the bus.
    pub(super) fn has_online(&self) -> bool {
        self.nodes.iter().any(|candidate| candidate.online)
    }

    /// Whether every node in the target is incompatible, and there is one.
    pub(super) fn all_incompatible(&self) -> bool {
        let mut asked = self
            .standings()
            .filter(|(_, standing)| *standing != Standing::NotAsked)
            .peekable();
        asked.peek().is_some() && asked.all(|(_, s)| matches!(s, Standing::Incompatible(_)))
    }

    /// What to ask to find out who serves the roles: one board of each kind, for each role not known of it. Nothing
    /// for a request to a group or a node, which names its nodes.
    pub(super) fn probes(&self) -> Vec<Probe> {
        let mut probes: Vec<Probe> = Vec::new();
        if self.target != BusTarget::All {
            return probes;
        }
        let facts = self.inner.roles.lock().expect("not poisoned");
        for candidate in self.nodes.iter().filter(|candidate| candidate.online) {
            let Some(api) = candidate.api else { continue };
            if facts.serves_any(api, self.roles).is_some() {
                continue;
            }
            for role in self.roles {
                let known = facts.serves(api, *role).is_some();
                if !known && !probes.iter().any(|p| p.api == api && p.role == *role) {
                    probes.push(Probe {
                        node: candidate.node,
                        api,
                        role: *role,
                    });
                }
            }
        }
        probes
    }

    /// Notes the answer to `probe`.
    pub(super) fn learn(&self, probe: &Probe, serves: bool) {
        let mut facts = self.inner.roles.lock().expect("not poisoned");
        facts.learn(probe.api, probe.role, serves);
    }

    /// Whether an answer from `node` over Chorus counts: not from another node than the one asked, nor from one with
    /// its own connection.
    pub(super) fn may_answer(&self, node: NodeId) -> bool {
        let asked = match self.target {
            BusTarget::Node(asked) => asked == node,
            BusTarget::All | BusTarget::Group(_) => true,
        };
        asked && !self.inner.config.sessions.contains_key(&node)
    }

    /// Asks discovery to read the info of `node` again.
    pub(super) fn read_info(&self, node: NodeId) {
        self.inner.discovery.read_info(node);
    }

    /// Notes that `node` answered a request for a single role to every node, so that it serves the role.
    pub(super) fn answered(&self, node: NodeId) {
        let (BusTarget::All, [role]) = (self.target, self.roles) else {
            return;
        };
        let candidate = self.nodes.iter().find(|candidate| candidate.node == node);
        if let Some(api) = candidate.and_then(|candidate| candidate.api) {
            let mut facts = self.inner.roles.lock().expect("not poisoned");
            facts.learn(api, *role, true);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const ROLES: [GlobalTypeId; 2] = [GlobalTypeId::new(517), GlobalTypeId::new(518)];

    #[test]
    fn a_board_serves_one_of_the_roles_or_none_or_it_is_not_known() {
        let api = ApiHashBits(7);
        let mut facts = RoleFacts::default();
        assert_eq!(facts.serves_any(api, &ROLES), None);
        facts.learn(api, ROLES[0], false);
        assert_eq!(facts.serves_any(api, &ROLES), None, "518 is open");
        facts.learn(api, ROLES[1], false);
        assert_eq!(facts.serves_any(api, &ROLES), Some(false));
        facts.learn(api, ROLES[1], true);
        assert_eq!(facts.serves_any(api, &ROLES), Some(true));
        assert_eq!(facts.serves_any(ApiHashBits(8), &ROLES), None);
    }

    #[test]
    fn facts_stay_bounded() {
        let mut facts = RoleFacts::default();
        for api in 0..2000 {
            facts.learn(ApiHashBits(api), ROLES[0], true);
        }
        assert!(facts.0.len() <= FACTS_MAX);
        assert_eq!(facts.serves(ApiHashBits(1999), ROLES[0]), Some(true));
    }
}
