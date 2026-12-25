//! Claims on resources of devices (SRV-34): which program has which resource to itself, and whether a request of
//! another one is refused.
//!
//! What can be claimed comes from the device's API (`ww_self::Meta`, `#[claim(..)]`, `#[shares(..)]`, `#[label]`);
//! the hub never links it, it reads the device's introspection data. A claim belongs to an [Owner]: the program's
//! client instance (the instance id of its `ClientMeta`, CLT-41) as the principal it connected as, so that a
//! connection can't share a claim by sending someone else's instance id alone.

use std::collections::BTreeSet;

use tokio::time::Instant;
use wire_weaver::shrink_wrap::{SerializeShrinkWrap, UNib32, UVlq32};
use wire_weaver_client::ww_self::{ApiBundleOwned, ApiItemKindOwned, ApiLevelOwned, ClaimMode};
pub(crate) use ww_client_server::target::Access;
use ww_client_server::{Error, ErrorKind, Event};
use ww_error::{CommonError, DETAIL_TEXT_BYTES_MAX, Detail};
use ww_hub_api::{ClaimEntryOwned, ClaimErrorOwned, ClaimKind, ClientEntryOwned, ReleaseError};

use crate::holds::Standing;

/// Who a connection acts for. Today every connection is the local OS user the hub runs as (the socket lets no one
/// else in); remote peers (SRV-33) and their rights (SRV-37) get their own principals.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum Principal {
    LocalUser,
}

/// Holder of a claim: a client instance of a principal.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Owner {
    pub(crate) principal: Principal,
    pub(crate) instance: Instance,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum Instance {
    /// The instance id of the client's `ClientMeta`: shared by all connections of one client object
    Meta(u64),
    /// A client that sent no instance id: this one connection
    Connection(u32),
}

/// A resource by its path in a device's API, what claiming it means.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Resource {
    pub(crate) kind: ClaimKind,
    pub(crate) label: String,
    pub(crate) pins: BTreeSet<String>,
    pub(crate) peripherals: BTreeSet<String>,
}

impl Resource {
    /// The device's root: always claimable, exclusively.
    pub(crate) fn root() -> Self {
        Resource {
            kind: ClaimKind::Exclusive,
            label: String::new(),
            pins: BTreeSet::new(),
            peripherals: BTreeSet::new(),
        }
    }

    fn shares_with(&self, other: &Resource) -> bool {
        !self.pins.is_disjoint(&other.pins) || !self.peripherals.is_disjoint(&other.peripherals)
    }
}

fn kind_of(mode: ClaimMode) -> ClaimKind {
    match mode {
        ClaimMode::Exclusive => ClaimKind::Exclusive,
        ClaimMode::Shared => ClaimKind::Shared,
        ClaimMode::Observe => ClaimKind::Observe,
    }
}

/// The resource at `path` of the API in `bundle`: the root, or a `ww_impl!` (an element of a resource array with its
/// index, or the whole array without).
pub(crate) fn resolve(
    bundle: Option<&ApiBundleOwned>,
    path: &[u32],
) -> Result<Resource, Box<ClaimErrorOwned>> {
    if path.is_empty() {
        return Ok(Resource::root());
    }
    let bundle = bundle.ok_or(ClaimErrorOwned::ApiUnknown)?;
    let mut level: &ApiLevelOwned = &bundle.root;
    let mut rest = path;
    loop {
        let (id, after) = rest.split_first().ok_or(ClaimErrorOwned::BadPath)?;
        let item = level
            .items
            .iter()
            .find(|i| i.id.0 == *id)
            .ok_or(ClaimErrorOwned::BadPath)?;
        let (index, after) = match (item.is_array(), after.split_first()) {
            (true, Some((index, after))) => (Some(*index), after),
            _ => (None, after),
        };
        if !after.is_empty() {
            level = item
                .get_as_level(bundle)
                .map_err(|_| ClaimErrorOwned::BadPath)?;
            rest = after;
            continue;
        }
        if !matches!(item.kind, ApiItemKindOwned::Trait { .. }) {
            return Err(ClaimErrorOwned::NotClaimable.into());
        }
        let mode = item
            .claim_mode(bundle)
            .ok_or(ClaimErrorOwned::NotClaimable)?;
        let mut resource = Resource {
            kind: kind_of(mode),
            label: match (item.is_array(), index) {
                (true, None) => String::new(),
                _ => item.label(index).unwrap_or_default().to_string(),
            },
            pins: BTreeSet::new(),
            peripherals: BTreeSet::new(),
        };
        for shares in item.meta.iter().flat_map(|m| &m.shares) {
            // a whole array takes every element's
            let applies = match (shares.index, index) {
                (None, _) | (_, None) => true,
                (Some(i), Some(index)) => i.0 == index,
            };
            if applies {
                resource.pins.extend(shares.pins.iter().cloned());
                resource
                    .peripherals
                    .extend(shares.peripherals.iter().cloned());
            }
        }
        return Ok(resource);
    }
}

/// Where a request goes, as far as claims can tell.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum Target {
    /// The resource at this path and what is under it
    At(Vec<u32>),
    /// Several resources under this path (multi requests): everything below it
    Under(Vec<u32>),
    /// Unknown (a global path the hub can't place): anywhere on the device
    Anywhere,
}

impl Target {
    /// What `access` to this target is to claims (and to the per-peer rights of SRV-37): a call of an item whose
    /// effects are `read` alone (API-58, the API author's promise) is a read, so it stays open under an exclusive or
    /// shared claim as a property read does. Anything else, or without the device's model, stays as it is.
    pub(crate) fn access_seen(&self, access: Access, bundle: Option<&ApiBundleOwned>) -> Access {
        let (Access::Call, Target::At(path), Some(bundle)) = (access, self, bundle) else {
            return access;
        };
        let reads = bundle
            .item_chain(path)
            .and_then(|chain| chain.last().map(|(item, _)| item.effects().is_read()))
            .unwrap_or(false);
        if reads { Access::Read } else { access }
    }

    /// Whether the request reaches into the claimed resource at `claimed`.
    pub(crate) fn reaches(&self, claimed: &[u32]) -> bool {
        match self {
            Target::At(path) => path.starts_with(claimed),
            Target::Under(path) => path.starts_with(claimed) || claimed.starts_with(path),
            Target::Anywhere => true,
        }
    }
}

/// The answer to a refused request with `seq`: the common error `InUse { by }` (`ErrorKind::Common`), whatever the
/// item is. Every item can answer with a common error, so the hub needs neither the API's model nor the item's
/// error type to refuse a call, a write, a read or an open.
pub(crate) fn in_use_reply(by: &str, seq: u32) -> Vec<u8> {
    // `Claim::by` keeps it within the bound; a longer one is cut rather than refused
    let by = Detail::text(by);
    let event = Event {
        seq: UVlq32(seq),
        result: Err(Error::new(0, ErrorKind::Common(CommonError::InUse { by }))),
    };
    let mut buf = vec![0u8; 64];
    event
        .to_ww_bytes(&mut buf)
        .map(<[u8]>::to_vec)
        .unwrap_or_default()
}

/// A device lent out with a claim (SRV-32): how the hub held it before, so it opens it again when it is returned.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct Lend {
    /// The hub had the device open
    pub(crate) reopen: bool,
    /// ... and kept without clients (`Registry::take`)
    pub(crate) keep: bool,
}

#[derive(Debug)]
pub(crate) struct Claim {
    pub(crate) id: u32,
    pub(crate) key: String,
    pub(crate) path: Vec<u32>,
    pub(crate) resource: Resource,
    pub(crate) purpose: String,
    pub(crate) owner: Owner,
    pub(crate) holder: ClientEntryOwned,
    pub(crate) since_ms: u64,
    pub(crate) expires: Option<(Instant, u64)>,
    /// Lent out with it (`Claims::lend`)
    pub(crate) lend: Option<Lend>,
}

impl Claim {
    pub(crate) fn entry(&self) -> ClaimEntryOwned {
        ClaimEntryOwned {
            id: self.id,
            key: self.key.clone(),
            path: self.path.iter().map(|n| UNib32(*n)).collect(),
            kind: self.resource.kind,
            label: self.resource.label.clone(),
            purpose: self.purpose.clone(),
            holder: self.holder.clone(),
            since_ms: self.since_ms,
            expires_ms: self.expires.map(|(_, ms)| ms),
            lent: self.lend.is_some(),
        }
    }

    /// Who holds it, short enough for `CommonError::InUse { by }` ([DETAIL_TEXT_BYTES_MAX]).
    pub(crate) fn by(&self) -> String {
        let mut by = match (self.holder.program.is_empty(), self.holder.pid) {
            (true, 0) => format!("client {}", self.holder.id),
            (true, pid) => format!("pid {pid}"),
            (false, 0) => self.holder.program.clone(),
            (false, pid) => format!("{} pid {pid}", self.holder.program),
        };
        if by.len() > DETAIL_TEXT_BYTES_MAX {
            let mut end = DETAIL_TEXT_BYTES_MAX;
            while !by.is_char_boundary(end) {
                end -= 1;
            }
            by.truncate(end);
        }
        by
    }
}

/// Whether a claim at `path` would be at, above or under the level of a hold (SRV-118).
pub(crate) fn meets(held: &Standing, path: &[u32]) -> bool {
    let Some(level) = &held.path else {
        return true;
    };
    level.starts_with(path) || path.starts_with(level)
}

/// The hold of another program in the form a refused claim names: id 0, which no claim has.
pub(crate) fn hold_entry(held: &Standing, key: &str, holder: ClientEntryOwned) -> ClaimEntryOwned {
    let level = held.path.iter().flatten();
    ClaimEntryOwned {
        id: 0,
        key: key.to_owned(),
        path: level.map(|n| UNib32(*n)).collect(),
        kind: ClaimKind::Exclusive,
        label: String::new(),
        purpose: match held.who.as_str() {
            "" => "a hold".into(),
            who => format!("a hold of {who}"),
        },
        holder,
        since_ms: held.since.raw(),
        expires_ms: None,
        lent: false,
    }
}

/// Every claim the hub holds, on every device.
#[derive(Default)]
pub(crate) struct Claims {
    next_id: u32,
    list: Vec<Claim>,
}

/// A new claim, before it is taken.
pub(crate) struct NewClaim {
    pub(crate) key: String,
    pub(crate) path: Vec<u32>,
    pub(crate) resource: Resource,
    pub(crate) purpose: String,
    pub(crate) owner: Owner,
    pub(crate) holder: ClientEntryOwned,
    pub(crate) ttl_s: Option<u32>,
    /// A lend (`Claims::lend`): a root claim that closes the device
    pub(crate) lend: bool,
}

impl Claims {
    /// Drops the claims whose ttl ran out, returns them.
    pub(crate) fn expire(&mut self, now: Instant) -> Vec<Claim> {
        let (gone, kept) = std::mem::take(&mut self.list)
            .into_iter()
            .partition(|c| c.expires.is_some_and(|(at, _)| at <= now));
        self.list = kept;
        gone
    }

    /// Takes a claim, refused while another owner holds an overlapping one: the same resource (unless both are
    /// shared), one above or below it, or one sharing a pin or peripheral. The same owner may nest claims.
    pub(crate) fn claim(
        &mut self,
        new: NewClaim,
        now: Instant,
        now_ms: u64,
    ) -> Result<&Claim, Box<ClaimErrorOwned>> {
        for c in self
            .list
            .iter()
            .filter(|c| c.key == new.key && c.owner != new.owner)
        {
            let same = c.path == new.path;
            if same
                && c.resource.kind == ClaimKind::Shared
                && new.resource.kind == ClaimKind::Shared
            {
                continue;
            }
            if same {
                return Err(ClaimErrorOwned::InUse { claim: c.entry() }.into());
            }
            if c.path.starts_with(&new.path)
                || new.path.starts_with(&c.path)
                || c.resource.shares_with(&new.resource)
            {
                return Err(ClaimErrorOwned::Overlap { claim: c.entry() }.into());
            }
        }
        self.next_id = self.next_id.wrapping_add(1).max(1);
        let ttl = new.ttl_s.map(|s| {
            (
                now + std::time::Duration::from_secs(s.into()),
                now_ms + u64::from(s) * 1000,
            )
        });
        self.list.push(Claim {
            id: self.next_id,
            key: new.key,
            path: new.path,
            resource: new.resource,
            purpose: new.purpose,
            owner: new.owner,
            holder: new.holder,
            since_ms: now_ms,
            expires: ttl,
            lend: new.lend.then(Lend::default),
        });
        Ok(self.list.last().expect("just pushed"))
    }

    pub(crate) fn release(&mut self, owner: &Owner, id: u32) -> Result<Claim, ReleaseError> {
        let pos = self
            .list
            .iter()
            .position(|c| c.id == id)
            .ok_or(ReleaseError::UnknownClaim)?;
        if &self.list[pos].owner != owner {
            return Err(ReleaseError::NotHolder);
        }
        Ok(self.list.remove(pos))
    }

    /// Drops every claim of `owner` (its last connection closed), returns them.
    pub(crate) fn drop_owner(&mut self, owner: &Owner) -> Vec<Claim> {
        let (gone, kept) = std::mem::take(&mut self.list)
            .into_iter()
            .partition(|c| &c.owner == owner);
        self.list = kept;
        gone
    }

    pub(crate) fn on_device<'a>(&'a self, key: &'a str) -> impl Iterator<Item = &'a Claim> + 'a {
        self.list.iter().filter(move |c| c.key == key)
    }

    /// The claim that refuses `access` to `target` on device `key` by `owner`, `None` when it may go: calls and
    /// writes are refused at or under another owner's claim (a shared one lets its other holders through), reads,
    /// streams and observing only under an `observe` claim.
    pub(crate) fn refusing(
        &self,
        key: &str,
        owner: &Owner,
        target: &Target,
        access: Access,
    ) -> Option<&Claim> {
        let holds_shared = |c: &Claim| {
            self.list.iter().any(|own| {
                &own.owner == owner
                    && own.key == key
                    && own.path == c.path
                    && own.resource.kind == ClaimKind::Shared
            })
        };
        self.list.iter().find(|c| {
            c.key == key
                && &c.owner != owner
                && target.reaches(&c.path)
                && match access {
                    Access::Call | Access::Write => {
                        !(c.resource.kind == ClaimKind::Shared && holds_shared(c))
                    }
                    Access::Read | Access::Stream | Access::Observe | Access::Introspect => {
                        c.resource.kind == ClaimKind::Observe
                    }
                }
        })
    }

    pub(crate) fn any_on(&self, key: &str) -> bool {
        self.list.iter().any(|c| c.key == key)
    }

    /// The claim the device `key` is lent out with, if it is.
    pub(crate) fn lent(&self, key: &str) -> Option<&Claim> {
        self.list.iter().find(|c| c.key == key && c.lend.is_some())
    }

    /// Every claim a device is lent out with.
    pub(crate) fn lent_out(&self) -> impl Iterator<Item = &Claim> {
        self.list.iter().filter(|c| c.lend.is_some())
    }

    /// How the hub held the device before it lent it with claim `id`.
    pub(crate) fn set_lend(&mut self, id: u32, lend: Lend) {
        if let Some(c) = self
            .list
            .iter_mut()
            .find(|c| c.id == id && c.lend.is_some())
        {
            c.lend = Some(lend);
        }
    }

    /// Whether a program holds the whole device `key` (a claim on its root, a lend included): the hub doesn't steer
    /// its clock meanwhile (SRV-32, SRV-31).
    pub(crate) fn root_held(&self, key: &str) -> bool {
        self.list.iter().any(|c| c.key == key && c.path.is_empty())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn owner(n: u64) -> Owner {
        Owner {
            principal: Principal::LocalUser,
            instance: Instance::Meta(n),
        }
    }

    fn res(kind: ClaimKind, pins: &[&str]) -> Resource {
        Resource {
            kind,
            label: String::new(),
            pins: pins.iter().map(|p| p.to_string()).collect(),
            peripherals: BTreeSet::new(),
        }
    }

    fn new(o: u64, path: &[u32], resource: Resource, ttl_s: Option<u32>) -> NewClaim {
        NewClaim {
            key: "dev".into(),
            path: path.to_vec(),
            resource,
            purpose: "test".into(),
            owner: owner(o),
            holder: ClientEntryOwned {
                id: o as u32,
                pid: 0,
                program: format!("p{o}"),
                kind: String::new(),
                user: String::new(),
                host: String::new(),
                instance_id: o,
                since_ms: 0,
            },
            ttl_s,
            lend: false,
        }
    }

    fn take(c: &mut Claims, n: NewClaim) -> Result<u32, Box<ClaimErrorOwned>> {
        c.claim(n, Instant::now(), 0).map(|c| c.id)
    }

    /// Same resource, above, below, by pins; shared claims together; the same owner nests.
    #[test]
    fn overlaps() {
        let ex = || res(ClaimKind::Exclusive, &[]);
        let mut c = Claims::default();
        take(&mut c, new(1, &[3, 0], ex(), None)).unwrap();
        assert!(matches!(
            take(&mut c, new(2, &[3, 0], ex(), None)),
            Err(e) if matches!(*e, ClaimErrorOwned::InUse { .. })
        ));
        assert!(matches!(
            take(&mut c, new(2, &[3], ex(), None)),
            Err(e) if matches!(*e, ClaimErrorOwned::Overlap { .. })
        ));
        assert!(matches!(
            take(&mut c, new(2, &[3, 0, 1], ex(), None)),
            Err(e) if matches!(*e, ClaimErrorOwned::Overlap { .. })
        ));
        assert!(matches!(
            take(&mut c, new(2, &[], ex(), None)),
            Err(e) if matches!(*e, ClaimErrorOwned::Overlap { .. })
        ));
        // another element of the array is free, the same owner nests
        take(&mut c, new(2, &[3, 1], ex(), None)).unwrap();
        take(&mut c, new(1, &[3, 0, 2], ex(), None)).unwrap();

        // a UART and the bank of its pins
        take(
            &mut c,
            new(1, &[5], res(ClaimKind::Exclusive, &["PA9", "PA10"]), None),
        )
        .unwrap();
        assert!(matches!(
            take(
                &mut c,
                new(2, &[6], res(ClaimKind::Exclusive, &["PA0", "PA9"]), None)
            ),
            Err(e) if matches!(*e, ClaimErrorOwned::Overlap { .. })
        ));

        // shared: together, an exclusive one above it is refused
        let sh = || res(ClaimKind::Shared, &[]);
        take(&mut c, new(1, &[7], sh(), None)).unwrap();
        take(&mut c, new(2, &[7], sh(), None)).unwrap();
        assert!(matches!(
            take(&mut c, new(3, &[], ex(), None)),
            Err(e) if matches!(*e, ClaimErrorOwned::Overlap { .. })
        ));
    }

    /// Calls and writes at or under a claim are refused for others, reads and streams only under `observe`; a
    /// shared claim lets its holders through.
    #[test]
    fn requests_refused() {
        let mut c = Claims::default();
        take(
            &mut c,
            new(1, &[3, 0], res(ClaimKind::Exclusive, &[]), None),
        )
        .unwrap();
        take(&mut c, new(1, &[4], res(ClaimKind::Observe, &[]), None)).unwrap();
        take(&mut c, new(1, &[5], res(ClaimKind::Shared, &[]), None)).unwrap();
        take(&mut c, new(2, &[5], res(ClaimKind::Shared, &[]), None)).unwrap();
        let at = |p: &[u32]| Target::At(p.to_vec());
        let refused = |o: u64, t: &Target, a: Access| c.refusing("dev", &owner(o), t, a).is_some();

        assert!(refused(2, &at(&[3, 0, 1]), Access::Call));
        assert!(refused(2, &at(&[3, 0]), Access::Write));
        assert!(!refused(1, &at(&[3, 0, 1]), Access::Call));
        assert!(!refused(2, &at(&[3, 1, 1]), Access::Call));
        assert!(!refused(2, &at(&[3, 0, 1]), Access::Read));
        assert!(!refused(2, &at(&[3, 0, 1]), Access::Stream));
        // the method of the root isn't under the claim, a multi request over the array is
        assert!(!refused(2, &at(&[3]), Access::Call));
        assert!(refused(2, &Target::Under(vec![3]), Access::Write));
        assert!(refused(2, &Target::Anywhere, Access::Call));
        assert!(!refused(1, &Target::Anywhere, Access::Call));

        assert!(refused(2, &at(&[4, 1]), Access::Read));
        assert!(refused(2, &at(&[4, 1]), Access::Observe));

        assert!(!refused(2, &at(&[5, 0]), Access::Call));
        assert!(refused(3, &at(&[5, 0]), Access::Call));
        assert!(!refused(3, &at(&[5, 0]), Access::Read));
    }

    #[test]
    fn released_dropped_expired() {
        let mut c = Claims::default();
        let ex = || res(ClaimKind::Exclusive, &[]);
        let a = take(&mut c, new(1, &[1], ex(), None)).unwrap();
        assert_eq!(
            c.release(&owner(2), a).unwrap_err(),
            ReleaseError::NotHolder
        );
        c.release(&owner(1), a).unwrap();
        assert_eq!(
            c.release(&owner(1), a).unwrap_err(),
            ReleaseError::UnknownClaim
        );

        take(&mut c, new(1, &[1], ex(), None)).unwrap();
        take(&mut c, new(1, &[2], ex(), None)).unwrap();
        assert_eq!(c.drop_owner(&owner(1)).len(), 2);
        assert!(!c.any_on("dev"));

        let now = Instant::now();
        c.claim(new(1, &[1], ex(), Some(5)), now, 0).unwrap();
        assert!(c.expire(now).is_empty());
        assert_eq!(c.expire(now + std::time::Duration::from_secs(5)).len(), 1);
        take(&mut c, new(2, &[1], ex(), None)).unwrap();
    }

    /// A root claim holds the whole device (steering paused, SRV-32); a lend is one too, and says so.
    #[test]
    fn root_and_lent() {
        let mut c = Claims::default();
        let ex = || res(ClaimKind::Exclusive, &[]);
        take(&mut c, new(1, &[1], ex(), None)).unwrap();
        assert!(!c.root_held("dev"));
        assert!(c.lent("dev").is_none());
        // the root over another program's bus: refused
        assert!(take(&mut c, new(2, &[], ex(), None)).is_err());
        let mut lend = new(1, &[], Resource::root(), None);
        lend.lend = true;
        let id = take(&mut c, lend).unwrap();
        assert!(c.root_held("dev"));
        assert_eq!(c.lent("dev").map(|l| l.id), Some(id));
        assert!(c.lent("dev").unwrap().entry().lent);
        c.set_lend(
            id,
            Lend {
                reopen: true,
                keep: false,
            },
        );
        let gone = c.release(&owner(1), id).unwrap();
        assert_eq!(
            gone.lend,
            Some(Lend {
                reopen: true,
                keep: false
            })
        );
        assert!(!c.root_held("dev"));
    }

    #[test]
    fn by_fits_in_use() {
        let mut c = Claims::default();
        let mut n = new(1, &[1], res(ClaimKind::Exclusive, &[]), None);
        n.holder.program =
            "a program with a very long name indeed, longer than a detail's text".into();
        n.holder.pid = 4711;
        let claim = c.claim(n, Instant::now(), 0).unwrap();
        assert_eq!(
            claim.by(),
            "a program with a very long name indeed, longer than a detail's t"
        );
        assert_eq!(claim.by().len(), DETAIL_TEXT_BYTES_MAX);
    }

    /// A hold and a claim meet at one level, above and under it.
    #[test]
    fn a_claim_meets_a_hold() {
        let hold = |path: Option<Vec<u32>>| Standing {
            tunnel: 1,
            path,
            who: "bench".into(),
            since: ww_si::origins::UnixMillis::from_raw(7),
        };
        let held = hold(Some(vec![1, 2]));
        for path in [&[][..], &[1], &[1, 2], &[1, 2, 0]] {
            assert!(meets(&held, path), "{path:?}");
        }
        assert!(!meets(&held, &[1, 3]));
        assert!(!meets(&held, &[2]));
        assert!(meets(&hold(None), &[2]), "it can be any level");
        let holder = new(2, &[], Resource::root(), None).holder;
        let entry = hold_entry(&held, "dev", holder);
        assert_eq!((entry.id, entry.since_ms), (0, 7));
        assert_eq!(entry.purpose, "a hold of bench");
    }

    /// Taking a hold is a write at, above and under its level (SRV-118).
    #[test]
    fn taking_a_hold_is_a_write() {
        use crate::holds::tests::{TOKEN, hold, take as take_op};
        use ww_client_server::hold::HoldOpOwned;
        use ww_client_server::target::{Place, target};

        let mut c = Claims::default();
        let claimed = new(1, &[3, 0], res(ClaimKind::Exclusive, &[]), None);
        take(&mut c, claimed).unwrap();
        let refused = |by: u64, level: u32, op: HoldOpOwned| {
            let request = hold(1, level, op);
            let target = target(&request).unwrap();
            assert!(target.multi);
            let Place::Absolute(path) = target.place else {
                panic!("not an absolute path");
            };
            let place = Target::Under(path);
            c.refusing("dev", &owner(by), &place, target.access)
                .is_some()
        };
        assert!(refused(2, 3, take_op(TOKEN)));
        assert!(!refused(2, 4, take_op(TOKEN)), "another level");
        assert!(!refused(1, 3, take_op(TOKEN)), "its own claim");
        assert!(!refused(2, 3, HoldOpOwned::Describe), "only a question");
    }
}
