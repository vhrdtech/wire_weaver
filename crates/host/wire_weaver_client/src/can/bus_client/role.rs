//! What a generated client names of a bus API: its roles and its groups.

use ww_chorus::ww_chorus_api::GroupId;
use ww_version::{CompactVersion, WireVersion};

use super::{BusClient, BusScope, BusTarget};

/// A role of a bus API: the requests its trait takes, at one [BusTarget]. Generated clients implement it on a type per
/// role, named after the trait.
pub trait BusRole: Sized {
    /// The trait, how a request names it.
    const TRAIT: CompactVersion;
    /// The role is in the bus API since this wire version, `None` for always.
    const SINCE: Option<WireVersion>;

    /// The requests of `scope`, one for [Self::TRAIT].
    fn with_scope(scope: BusScope) -> Self;
}

/// A group of a bus API, whose members serve one role. Generated clients implement it on a type per `group!`.
pub trait BusGroup {
    /// The role its members serve.
    type Role: BusRole;
    /// How many members it has.
    const MEMBERS: u8;

    /// The group's id.
    fn id(&self) -> GroupId;
}

impl BusClient {
    /// The requests of role `R` to `target`.
    pub fn role<R: BusRole>(&self, target: BusTarget) -> R {
        R::with_scope(self.scope::<R>(target))
    }

    /// The requests to the members of `group`.
    pub fn group<G: BusGroup>(&self, group: &G) -> G::Role {
        let scope = self.scope::<G::Role>(BusTarget::Group(group.id()));
        G::Role::with_scope(scope.members(G::MEMBERS))
    }

    fn scope<R: BusRole>(&self, target: BusTarget) -> BusScope {
        let scope = BusScope::new(self, target, R::TRAIT);
        match R::SINCE {
            Some(since) => scope.since(since),
            None => scope,
        }
    }
}
